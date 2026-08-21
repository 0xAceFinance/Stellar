//! Tier 7 — a **state machine**, walked by random actors.
//!
//! Every other tier calls one entry point and checks what happened. This one
//! runs a sequence of arbitrary operations by arbitrary actors against one
//! long-lived deployment, and re-checks the whole invariant set **after every
//! single step**. The difference matters: a contract can satisfy every
//! single-call test and still drift, because drift needs history.
//!
//! # The four checks, run after each step
//!
//! 1. **I1 / I4 — nothing is stranded.** No FORTRESS contract holds any of the
//!    three tokens in play. Checked over the adapters too, not only the
//!    routers: a stuck input sits in an adapter.
//! 2. **★ Value is conserved.** Every venue in this world pays 1:1 and no fee
//!    is configured, so the sum over every actor of
//!    `USDC + XLM + SEP-56 shares + Blend position` must equal exactly what has
//!    been minted into the world. This is the check the rest of the suite
//!    cannot make: a leak of one unit per operation is invisible to any
//!    single-call assertion and unmistakable here.
//! 3. **I11 — the registry map and key list agree.** Registry mutations are
//!    interleaved with user traffic, which is the ordering a single-purpose
//!    registry test never produces.
//! 4. **Pause blocks user entry points.** Asserted as a live probe against the
//!    contract's actual pause state, not against the model's opinion of it.
//!
//! # Why the operations are allowed to fail
//!
//! A generated step frequently asks for something illegal — withdrawing shares
//! the actor does not hold, depositing while paused, removing a protocol that
//! is not registered. Those are executed with `try_*` and their failure is
//! ignored **on purpose**: the property is that the invariants hold whether the
//! step succeeded or was refused, and a refusal that quietly moved value would
//! fail check 2 exactly as a bad success would.

use fort_integration::{key_blend, key_sep56, key_soroswap, World, FOREVER};
use fort_interfaces::{Action, AdapterParams, PoolParams, SoroswapParams, ValueKind, VaultParams};
use fort_invariant::Lcg;
use fort_strategy_executor::{FortStrategyExecutorClient, OutputTarget, Step, StepAmount};
use fort_swap_router::{FortSwapRouterClient, SplitEntry, SwapLeg};
use fort_vault::{DepositEntry, FortVaultClient, RebalanceEntry, WithdrawEntry};
use soroban_sdk::testutils::Address as _;
use soroban_sdk::{vec, Address, Symbol, Vec};

/// Steps per run. Long enough that ordering matters; short enough that the
/// whole tier stays in seconds.
const STEPS: u32 = 60;

/// Actors, none of them privileged. Every one of them can call every user entry
/// point, and the invariants are indifferent to which one did.
const ACTORS: usize = 3;

/// A key the world does not pre-register, so registry operations have something
/// of their own to churn.
const SPARE_KEYS: [&str; 2] = ["spare_a", "spare_b"];

struct Sim {
    w: World,
    actors: std::vec::Vec<Address>,
    rng: Lcg,
    /// Every unit ever minted into this world. Check 2's right-hand side.
    minted: i128,
    /// How many times each operation actually **succeeded**.
    ///
    /// A generated step is allowed to be refused, which means a suite like this
    /// can quietly degrade into one where nothing ever happens — every deposit
    /// skipped for want of a balance, every withdrawal for want of shares — and
    /// still pass every invariant. `every_operation_succeeds_at_least_once`
    /// reads this and fails if any operation was never once carried out.
    succeeded: std::collections::BTreeMap<&'static str, u32>,
}

impl Sim {
    fn new(seed: u64) -> Self {
        // 1:1 everywhere. Conservation is only a meaningful check when the
        // venues are not allowed to invent or destroy value themselves.
        let w = World::new(10_000, 10_000);
        // The host's auth recorder, not the network, is what runs out of budget
        // over a long sequence — see `fort_property::unmeter` and
        // `tests/budget/tests/step_cost.rs`. Real limits are tier 5's subject.
        let mut budget = w.env.cost_estimate().budget();
        budget.reset_unlimited();

        let mut actors = std::vec::Vec::new();
        for _ in 0..ACTORS {
            actors.push(Address::generate(&w.env));
        }

        Sim {
            w,
            actors,
            rng: Lcg::new(seed),
            minted: 0,
            succeeded: std::collections::BTreeMap::new(),
        }
    }

    fn record(&mut self, op: &'static str) {
        *self.succeeded.entry(op).or_default() += 1;
    }

    fn actor(&mut self) -> Address {
        // Off `actors.len()`, not off `ACTORS`: the single-actor run replaces
        // the vector, and reading the constant here would index past its end.
        let i = self.rng.below(self.actors.len() as u32) as usize;
        self.actors[i].clone()
    }

    fn vault(&self) -> FortVaultClient<'static> {
        FortVaultClient::new(&self.w.env, &self.w.vault)
    }

    fn blend_params(&self) -> AdapterParams {
        AdapterParams::BlendSupply(PoolParams {
            pool: self.w.pool.clone(),
        })
    }

    fn sep56_params(&self) -> AdapterParams {
        AdapterParams::Sep56Vault(VaultParams {
            vault: self.w.sep56.clone(),
        })
    }

    fn soroswap_params(&self, from: &Address, to: &Address) -> AdapterParams {
        AdapterParams::Soroswap(SoroswapParams {
            router: self.w.router.clone(),
            path: vec![&self.w.env, from.clone(), to.clone()],
            deadline: FOREVER,
        })
    }

    // ------------------------------------------------------------ the checks

    /// What an actor is worth, counting every form their value can take.
    ///
    /// A position is not a balance (ADR-023), so it has to be read from the
    /// pool rather than from a token — which is the whole reason a naive
    /// "sum the balances" conservation check would be wrong here.
    fn value_of(&self, who: &Address) -> i128 {
        self.w.balance(&self.w.usdc, who)
            + self.w.balance(&self.w.xlm, who)
            + self.w.balance(&self.w.sep56_share, who)
            + self.w.blend_supply(who, &self.w.usdc)
    }

    fn check(&self, step: u32, what: &str) {
        // 1 — I1 and I4, over every FORTRESS contract and every token.
        for holder in self.w.fortress_contracts().iter() {
            for token in [&self.w.usdc, &self.w.xlm, &self.w.sep56_share] {
                let held = self.w.balance(token, &holder);
                assert_eq!(
                    held, 0,
                    "step {step} ({what}): {holder:?} is holding {held} — I1/I4 broken"
                );
            }
        }

        // 2 — value conserved. Every venue pays 1:1 and no fee is configured,
        // so the actors between them must still hold everything ever minted.
        let total: i128 = self.actors.iter().map(|a| self.value_of(a)).sum();
        assert_eq!(
            total, self.minted,
            "step {step} ({what}): actors hold {total} of {} ever minted — \
             value was created or destroyed",
            self.minted
        );
        // The fee recipient is not an actor, and with no fee configured it must
        // never receive anything. A fee taken without one being set is the
        // quietest possible leak.
        assert_eq!(
            self.w.balance(&self.w.usdc, &self.w.fee_recipient),
            0,
            "step {step} ({what}): the fee recipient was paid with no fee configured"
        );

        // 3 — I11: every listed key resolves, and no key is listed twice.
        let vault = self.vault();
        let listed = vault.protocols();
        for (i, key) in listed.iter().enumerate() {
            assert!(
                listed.first_index_of(key.clone()) == Some(i as u32),
                "step {step} ({what}): key {key:?} is listed twice"
            );
            assert!(
                vault.try_protocol(&key).is_ok(),
                "step {step} ({what}): {key:?} is in the key list with no entry — \
                 the map and the list have come apart"
            );
        }

        // 4 — pause blocks user entry points, probed live.
        if vault.is_paused() {
            let probe = self.actors[0].clone();
            let entries = vec![
                &self.w.env,
                DepositEntry {
                    protocol: key_blend(&self.w.env),
                    amount: 1,
                    output_kind: ValueKind::Position,
                    token_out: self.w.usdc.clone(),
                    min_out: 1,
                    params: self.blend_params(),
                },
            ];
            assert!(
                vault.try_deposit(&probe, &entries, &FOREVER).is_err(),
                "step {step} ({what}): a paused vault accepted a deposit"
            );
        }
    }

    // -------------------------------------------------------- the operations

    fn mint(&mut self) -> &'static str {
        let who = self.actor();
        let amount = i128::from(self.rng.range(1, 100_000));
        self.w.mint(&self.w.usdc, &who, amount);
        self.minted += amount;
        self.record("mint");
        "mint"
    }

    fn deposit(&mut self) -> &'static str {
        let who = self.actor();
        let held = self.w.balance(&self.w.usdc, &who);
        if held < 2 {
            return "deposit (skipped: no balance)";
        }
        let total = i128::from(self.rng.range(2, held.min(50_000) as u32));
        let first = (total / 2).max(1);
        let entries = vec![
            &self.w.env,
            DepositEntry {
                protocol: key_blend(&self.w.env),
                amount: first,
                output_kind: ValueKind::Position,
                token_out: self.w.usdc.clone(),
                min_out: 1,
                params: self.blend_params(),
            },
            DepositEntry {
                protocol: key_sep56(&self.w.env),
                amount: total - first,
                output_kind: ValueKind::Token,
                token_out: self.w.sep56_share.clone(),
                min_out: 1,
                params: self.sep56_params(),
            },
        ];
        if self.vault().try_deposit(&who, &entries, &FOREVER).is_ok() {
            self.record("deposit");
        }
        "deposit"
    }

    fn withdraw(&mut self) -> &'static str {
        let who = self.actor();
        let shares = self.w.balance(&self.w.sep56_share, &who);
        if shares < 1 {
            return "withdraw (skipped: no shares)";
        }
        let amount = i128::from(self.rng.range(1, shares.min(50_000) as u32));
        let entries = vec![
            &self.w.env,
            WithdrawEntry {
                protocol: key_sep56(&self.w.env),
                input_kind: ValueKind::Token,
                token_in: self.w.sep56_share.clone(),
                amount,
                output_kind: ValueKind::Token,
                token_out: self.w.usdc.clone(),
                min_out: 1,
                params: self.sep56_params(),
            },
        ];
        if self.vault().try_withdraw(&who, &entries, &FOREVER).is_ok() {
            self.record("withdraw");
        }
        "withdraw"
    }

    fn rebalance(&mut self) -> &'static str {
        let who = self.actor();
        let shares = self.w.balance(&self.w.sep56_share, &who);
        if shares < 1 {
            return "rebalance (skipped: no shares)";
        }
        let amount = i128::from(self.rng.range(1, shares.min(50_000) as u32));
        let entries = vec![
            &self.w.env,
            RebalanceEntry {
                from_protocol: key_sep56(&self.w.env),
                to_protocol: key_blend(&self.w.env),
                from_input_kind: ValueKind::Token,
                token_in: self.w.sep56_share.clone(),
                amount,
                min_intermediate: 1,
                to_output_kind: ValueKind::Position,
                token_out: self.w.usdc.clone(),
                min_out: 1,
                from_params: self.sep56_params(),
                to_params: self.blend_params(),
            },
        ];
        if self.vault().try_rebalance(&who, &entries, &FOREVER).is_ok() {
            self.record("rebalance");
        }
        "rebalance"
    }

    fn swap_and_split(&mut self) -> &'static str {
        let who = self.actor();
        let held = self.w.balance(&self.w.xlm, &who);
        if held < 1 {
            return "swap_and_split (skipped: no XLM)";
        }
        let amount = i128::from(self.rng.range(1, held.min(50_000) as u32));
        let leg = SwapLeg {
            protocol: key_soroswap(&self.w.env),
            min_out: 1,
            params: self.soroswap_params(&self.w.xlm.clone(), &self.w.usdc.clone()),
        };
        let entries = vec![
            &self.w.env,
            SplitEntry {
                protocol: key_sep56(&self.w.env),
                bps: 10_000,
                output_kind: ValueKind::Token,
                token_out: self.w.sep56_share.clone(),
                min_out: 1,
                params: self.sep56_params(),
            },
        ];
        if FortSwapRouterClient::new(&self.w.env, &self.w.swap_router)
            .try_swap_and_split(&who, &self.w.xlm, &amount, &leg, &entries, &FOREVER)
            .is_ok()
        {
            self.record("swap_and_split");
        }
        "swap_and_split"
    }

    fn strategy(&mut self) -> &'static str {
        let who = self.actor();
        let held = self.w.balance(&self.w.usdc, &who);
        if held < 2 {
            return "strategy (skipped: no balance)";
        }
        let seed = i128::from(self.rng.range(2, held.min(50_000) as u32));
        // USDC → XLM, paid to the actor. At a 1:1 venue this moves value
        // between two of the four forms `value_of` counts, which is exactly the
        // motion a conservation check should be indifferent to.
        let steps = vec![
            &self.w.env,
            Step {
                protocol: key_soroswap(&self.w.env),
                action: Action::Swap,
                token_in: self.w.usdc.clone(),
                amount: StepAmount::Full,
                output_kind: ValueKind::Token,
                token_out: self.w.xlm.clone(),
                min_out: 1,
                output_to: OutputTarget::User,
                params: self.soroswap_params(&self.w.usdc.clone(), &self.w.xlm.clone()),
            },
        ];
        let extra = Vec::<Address>::new(&self.w.env);
        if FortStrategyExecutorClient::new(&self.w.env, &self.w.executor)
            .try_execute_strategy(&who, &self.w.usdc, &seed, &steps, &extra, &FOREVER)
            .is_ok()
        {
            self.record("strategy");
        }
        "strategy"
    }

    fn pause(&mut self) -> &'static str {
        if self.vault().try_pause().is_ok() {
            self.record("pause");
        }
        "pause"
    }

    fn unpause(&mut self) -> &'static str {
        if self.vault().try_unpause().is_ok() {
            self.record("unpause");
        }
        "unpause"
    }

    fn registry_op(&mut self) -> &'static str {
        let key = Symbol::new(
            &self.w.env,
            SPARE_KEYS[self.rng.below(SPARE_KEYS.len() as u32) as usize],
        );
        let vault = self.vault();
        match self.rng.below(3) {
            0 => {
                if vault
                    .try_register_protocol(&key, &self.w.vault_blend)
                    .is_ok()
                {
                    self.record("register_protocol");
                }
                "register_protocol"
            }
            1 => {
                if vault.try_remove_protocol(&key).is_ok() {
                    self.record("remove_protocol");
                }
                "remove_protocol"
            }
            _ => {
                let enabled = self.rng.below(2) == 0;
                if vault.try_set_protocol_enabled(&key, &enabled).is_ok() {
                    self.record("set_protocol_enabled");
                }
                "set_protocol_enabled"
            }
        }
    }

    /// One step, chosen by weight. Mints are frequent so the actors rarely run
    /// dry; pause is rare, because a world that is paused half the time stops
    /// exercising anything else.
    fn step(&mut self) -> &'static str {
        match self.rng.below(100) {
            0..=17 => self.mint(),
            18..=37 => self.deposit(),
            38..=52 => self.withdraw(),
            53..=64 => self.rebalance(),
            65..=76 => self.swap_and_split(),
            77..=88 => self.strategy(),
            89..=93 => self.registry_op(),
            94..=96 => self.pause(),
            _ => self.unpause(),
        }
    }
}

/// The tier, at four seeds.
///
/// Different seeds are different *orderings*, which is the variable that
/// matters here — not different amounts, which tier 6 covers far more densely.
#[test]
fn arbitrary_operation_sequences_preserve_every_invariant() {
    for seed in [1u64, 7, 19, 4_242] {
        let mut sim = Sim::new(seed);
        sim.check(0, "setup");
        for step in 1..=STEPS {
            let what = sim.step();
            sim.check(step, what);
        }
    }
}

/// The same machine, but every actor is the *same* actor.
///
/// Value conservation is easy to satisfy accidentally when funds move between
/// distinct accounts. One account depositing, withdrawing and rebalancing
/// against itself repeatedly is where a rounding direction that favours the
/// caller compounds into a real gain.
#[test]
fn one_actor_churning_against_itself_gains_nothing() {
    let mut sim = Sim::new(31);
    sim.actors = std::vec![sim.actors[0].clone()];

    sim.w.mint(&sim.w.usdc, &sim.actors[0].clone(), 1_000_000);
    sim.minted += 1_000_000;

    sim.check(0, "setup");
    for step in 1..=STEPS {
        let what = sim.step();
        sim.check(step, what);
    }

    // Stated again at the end, in the form that matters: a churn cannot leave
    // the actor holding more than was minted to them.
    let held = sim.value_of(&sim.actors[0].clone());
    assert!(
        held <= sim.minted,
        "an actor churning against itself ended with {held} of {} minted",
        sim.minted
    );
}

/// Every operation the machine can generate actually happens, at least once.
///
/// A generated step is allowed to be refused — that is the design — but a suite
/// where *every* step is refused passes all four invariant checks while testing
/// nothing. The escrow half of this tier found exactly that failure in its own
/// first draft (`Refunded` was reached zero times), so both halves now assert
/// their own coverage.
#[test]
fn every_operation_succeeds_at_least_once() {
    let mut totals: std::collections::BTreeMap<&'static str, u32> =
        std::collections::BTreeMap::new();
    for seed in [1u64, 7, 19, 4_242] {
        let mut sim = Sim::new(seed);
        for _ in 1..=STEPS {
            sim.step();
        }
        for (op, n) in &sim.succeeded {
            *totals.entry(op).or_default() += n;
        }
    }

    for op in [
        "mint",
        "deposit",
        "withdraw",
        "rebalance",
        "swap_and_split",
        "strategy",
        "register_protocol",
        "remove_protocol",
        "set_protocol_enabled",
        "pause",
        "unpause",
    ] {
        assert!(
            totals.get(op).copied().unwrap_or(0) > 0,
            "`{op}` never once succeeded across every seed — the sequence is \
             covering less than it appears to. Succeeded: {totals:?}"
        );
    }
}
