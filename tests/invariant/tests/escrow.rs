//! Tier 7, the escrowing half — the cross-chain router's accounting, walked as
//! a state machine.
//!
//! `fort-cross-chain-router` is the **one contract that deliberately holds user
//! funds**, so I1 does not apply to it and the invariant that replaces I1 has
//! to be stated precisely. Three coupled facts, and the bugs live between them:
//!
//! ```text
//!   router's actual token balance  ==  escrowed  +  pending_withdraw
//!            escrowed              ==  Σ amount    over deposits in {Pending, Failed}
//!        pending_withdraw          ==  Σ fulfilled over withdraws in {Fulfilled}
//! ```
//!
//! Every accumulator here is a *second* record of something the request states
//! already imply. Pass B of the audit brief calls that a coupled-state pair,
//! and the failure mode is always the same shape: a transition updates one side
//! and not the other. A single-call test cannot see it, because after one call
//! both sides are trivially right. It takes a sequence — a deposit failed and
//! refunded while a withdrawal is mid-fulfilment — and that is what this walks.
//!
//! # The transitions it can generate
//!
//! Outbound: `deposit` → `bridge_deposit` | `fail_deposit` → `refund_deposit`.
//! Inbound: `request_withdraw` → `begin_fulfill` → `fulfill_withdraw` →
//! `claim_withdraw`, or `cancel_withdraw` from `Requested` only.
//!
//! Illegal transitions are generated deliberately and their rejection ignored —
//! what matters is that a *refused* transition leaves the accounting exactly
//! where it was. A cancel racing a fulfilment (finding NM-017) is precisely
//! this, and the lock that fixed it is what the sequence is trying to defeat.

use fort_cross_chain_router::{DepositStatus, WithdrawStatus};
use fort_invariant::Lcg;
use fort_storage::{advance, Escrow};
use soroban_sdk::testutils::Address as _;
use soroban_sdk::{Address, BytesN};

const STEPS: u32 = 120;
const ACTORS: usize = 3;

/// `REFUND_DELAY_LEDGERS` is 17,280 — a day. A refund is only reachable after
/// it, so the machine advances the ledger sometimes; without that, the refund
/// branch would never be taken and the suite would silently cover four
/// transitions instead of five.
const REFUND_DELAY: u32 = fort_cross_chain_router::REFUND_DELAY_LEDGERS;

struct Sim {
    e: Escrow,
    actors: std::vec::Vec<Address>,
    rng: Lcg,
    deposits: std::vec::Vec<BytesN<32>>,
    withdraws: std::vec::Vec<BytesN<32>>,
    /// Everything ever minted into this world, including to the keeper —
    /// `fulfill_withdraw` moves the keeper's own funds, deliberately, so the
    /// keeper is part of the conservation sum rather than outside it.
    minted: i128,
}

impl Sim {
    fn new(seed: u64) -> Self {
        let e = Escrow::new();
        let mut budget = e.env.cost_estimate().budget();
        budget.reset_unlimited();

        let mut actors = std::vec::Vec::new();
        for _ in 0..ACTORS {
            actors.push(Address::generate(&e.env));
        }

        Sim {
            e,
            actors,
            rng: Lcg::new(seed),
            deposits: std::vec::Vec::new(),
            withdraws: std::vec::Vec::new(),
            minted: 0,
        }
    }

    fn actor(&mut self) -> Address {
        let i = self.rng.below(self.actors.len() as u32) as usize;
        self.actors[i].clone()
    }

    // ------------------------------------------------------------ the checks

    fn check(&self, step: u32, what: &str) {
        let escrowed = self.e.client.escrowed(&self.e.usdc);
        let pending = self.e.client.pending_withdraw_balance(&self.e.usdc);
        let held = self.e.balance(&self.e.router);

        // 1 — the two accumulators account for every unit the router holds.
        //
        // Greater than would mean funds nobody has a claim on; less than would
        // mean claims the router cannot honour. Either is a solvency failure,
        // which is why this is an equality and not a bound.
        assert_eq!(
            held,
            escrowed + pending,
            "step {step} ({what}): router holds {held} against escrowed {escrowed} \
             + pending {pending}"
        );

        // 2 — `escrowed` is exactly the open deposits, recomputed from the
        // request records rather than trusted.
        let mut open: i128 = 0;
        for id in &self.deposits {
            let r = self.e.client.deposit_request(id);
            if matches!(r.status, DepositStatus::Pending | DepositStatus::Failed) {
                open += r.amount;
            }
        }
        assert_eq!(
            escrowed, open,
            "step {step} ({what}): escrowed {escrowed} against {open} in open deposits"
        );

        // 3 — `pending_withdraw` is exactly the unclaimed fulfilments.
        let mut unclaimed: i128 = 0;
        for id in &self.withdraws {
            let r = self.e.client.withdraw_request(id);
            if matches!(r.status, WithdrawStatus::Fulfilled) {
                unclaimed += r.fulfilled;
            }
        }
        assert_eq!(
            pending, unclaimed,
            "step {step} ({what}): pending {pending} against {unclaimed} unclaimed"
        );

        // 4 — nothing is rescuable that belongs to somebody. The contract
        // computes this itself; the point of re-deriving it here is that the
        // two derivations must agree at every point in the sequence, not only
        // at the end of a happy path.
        let rescuable = self.e.client.rescuable(&self.e.usdc);
        assert_eq!(
            rescuable,
            held - escrowed - pending,
            "step {step} ({what}): {rescuable} reported rescuable out of user funds"
        );
        assert_eq!(
            rescuable, 0,
            "step {step} ({what}): the router holds {rescuable} nobody has accounted for"
        );

        // 5 — value conservation across the whole world.
        let mut total = held;
        for a in &self.actors {
            total += self.e.balance(a);
        }
        total += self.e.balance(&self.e.keeper);
        total += self.e.balance(&self.e.bridge);
        assert_eq!(
            total, self.minted,
            "step {step} ({what}): {total} in the world of {} ever minted",
            self.minted
        );
    }

    // -------------------------------------------------------- the operations

    fn mint(&mut self) -> &'static str {
        let who = if self.rng.below(4) == 0 {
            self.e.keeper.clone()
        } else {
            self.actor()
        };
        let amount = i128::from(self.rng.range(1, 100_000));
        self.e.mint(&who, amount);
        self.minted += amount;
        "mint"
    }

    fn deposit(&mut self) -> &'static str {
        let who = self.actor();
        let held = self.e.balance(&who);
        if held < 1 {
            return "deposit (skipped: no balance)";
        }
        let amount = i128::from(self.rng.range(1, held.min(50_000) as u32));
        if let Ok(Ok(id)) = self.e.client.try_deposit(
            &who,
            &self.e.usdc,
            &amount,
            &2,
            &self.e.recipient(),
            &self.e.receive_token(),
        ) {
            self.deposits.push(id);
        }
        "deposit"
    }

    fn a_deposit(&mut self) -> Option<BytesN<32>> {
        if self.deposits.is_empty() {
            return None;
        }
        let i = self.rng.below(self.deposits.len() as u32) as usize;
        Some(self.deposits[i].clone())
    }

    fn bridge_deposit(&mut self) -> &'static str {
        let Some(id) = self.a_deposit() else {
            return "bridge_deposit (skipped: none)";
        };
        let params = self.e.bridge_params();
        let _ = self
            .e
            .client
            .try_bridge_deposit(&self.e.keeper.clone(), &id, &params, &u64::MAX);
        "bridge_deposit"
    }

    fn fail_deposit(&mut self) -> &'static str {
        let Some(id) = self.a_deposit() else {
            return "fail_deposit (skipped: none)";
        };
        let _ = self.e.client.try_fail_deposit(&self.e.keeper.clone(), &id);
        "fail_deposit"
    }

    fn refund_deposit(&mut self) -> &'static str {
        let Some(id) = self.a_deposit() else {
            return "refund_deposit (skipped: none)";
        };
        let _ = self.e.client.try_refund_deposit(&id);
        "refund_deposit"
    }

    fn request_withdraw(&mut self) -> &'static str {
        let who = self.actor();
        let amount = i128::from(self.rng.range(1, 50_000));
        if let Ok(Ok(id)) = self
            .e
            .client
            .try_request_withdraw(&who, &self.e.usdc, &amount)
        {
            self.withdraws.push(id);
        }
        "request_withdraw"
    }

    fn a_withdraw(&mut self) -> Option<BytesN<32>> {
        if self.withdraws.is_empty() {
            return None;
        }
        let i = self.rng.below(self.withdraws.len() as u32) as usize;
        Some(self.withdraws[i].clone())
    }

    fn begin_fulfill(&mut self) -> &'static str {
        let Some(id) = self.a_withdraw() else {
            return "begin_fulfill (skipped: none)";
        };
        let _ = self.e.client.try_begin_fulfill(&self.e.keeper.clone(), &id);
        "begin_fulfill"
    }

    fn fulfill_withdraw(&mut self) -> &'static str {
        let Some(id) = self.a_withdraw() else {
            return "fulfill_withdraw (skipped: none)";
        };
        let keeper_holds = self.e.balance(&self.e.keeper);
        if keeper_holds < 1 {
            return "fulfill_withdraw (skipped: keeper has nothing)";
        }
        // Deliberately not the requested amount: bridge fees mean what is
        // committed differs from what was asked for, and the accounting has to
        // follow the committed figure.
        let amount = i128::from(self.rng.range(1, keeper_holds.min(50_000) as u32));
        let _ = self
            .e
            .client
            .try_fulfill_withdraw(&self.e.keeper.clone(), &id, &amount);
        "fulfill_withdraw"
    }

    fn claim_withdraw(&mut self) -> &'static str {
        let Some(id) = self.a_withdraw() else {
            return "claim_withdraw (skipped: none)";
        };
        let _ = self.e.client.try_claim_withdraw(&id);
        "claim_withdraw"
    }

    fn cancel_withdraw(&mut self) -> &'static str {
        let Some(id) = self.a_withdraw() else {
            return "cancel_withdraw (skipped: none)";
        };
        let _ = self.e.client.try_cancel_withdraw(&id);
        "cancel_withdraw"
    }

    fn pause(&mut self) -> &'static str {
        let _ = self.e.client.try_pause();
        "pause"
    }

    fn unpause(&mut self) -> &'static str {
        let _ = self.e.client.try_unpause();
        "unpause"
    }

    /// Moves the ledger far enough that a failed deposit becomes refundable.
    fn wait(&mut self) -> &'static str {
        advance(&self.e.env, REFUND_DELAY + 1);
        "wait"
    }

    fn step(&mut self) -> &'static str {
        match self.rng.below(100) {
            0..=11 => self.mint(),
            12..=23 => self.deposit(),
            24..=31 => self.bridge_deposit(),
            32..=39 => self.fail_deposit(),
            40..=47 => self.refund_deposit(),
            48..=59 => self.request_withdraw(),
            60..=68 => self.begin_fulfill(),
            69..=78 => self.fulfill_withdraw(),
            79..=86 => self.claim_withdraw(),
            87..=91 => self.cancel_withdraw(),
            92..=95 => self.wait(),
            96..=97 => self.pause(),
            _ => self.unpause(),
        }
    }
}

/// The accounting holds through arbitrary interleavings, at four seeds.
#[test]
fn escrow_accounting_survives_arbitrary_interleavings() {
    for seed in [3u64, 11, 23, 909] {
        let mut sim = Sim::new(seed);
        sim.check(0, "setup");
        for step in 1..=STEPS {
            let what = sim.step();
            sim.check(step, what);
        }
    }
}

/// The machine reaches **every** state of both lifecycles.
///
/// Without this, the suite could pass while covering four transitions instead
/// of nine, and nothing would say so. It is not a hypothetical: the first
/// version of `wait` advanced the ledger by a quarter of `REFUND_DELAY_LEDGERS`
/// per call, and `Refunded` was reached **zero** times across all four seeds —
/// the refund branch, which is the one carrying an audit finding the EVM build
/// declared and never checked, was silently untested. This is the assertion
/// that caught it, so it stays.
#[test]
fn the_machine_reaches_every_state_of_both_lifecycles() {
    use std::collections::BTreeSet;

    let mut seen: BTreeSet<&str> = BTreeSet::new();
    for seed in [3u64, 11, 23, 909] {
        let mut sim = Sim::new(seed);
        for _ in 1..=STEPS {
            sim.step();
        }
        for id in &sim.deposits {
            seen.insert(match sim.e.client.deposit_request(id).status {
                DepositStatus::Pending => "deposit:Pending",
                DepositStatus::Completed => "deposit:Completed",
                DepositStatus::Failed => "deposit:Failed",
                DepositStatus::Refunded => "deposit:Refunded",
            });
        }
        for id in &sim.withdraws {
            seen.insert(match sim.e.client.withdraw_request(id).status {
                WithdrawStatus::Requested => "withdraw:Requested",
                WithdrawStatus::Fulfilling => "withdraw:Fulfilling",
                WithdrawStatus::Fulfilled => "withdraw:Fulfilled",
                WithdrawStatus::Claimed => "withdraw:Claimed",
                WithdrawStatus::Cancelled => "withdraw:Cancelled",
            });
        }
    }

    for state in [
        "deposit:Pending",
        "deposit:Completed",
        "deposit:Failed",
        "deposit:Refunded",
        "withdraw:Requested",
        "withdraw:Fulfilling",
        "withdraw:Fulfilled",
        "withdraw:Claimed",
        "withdraw:Cancelled",
    ] {
        assert!(
            seen.contains(state),
            "no generated sequence ever reached {state} — the suite is covering \
             fewer transitions than it appears to. Reached: {seen:?}"
        );
    }
}

/// Every request ends in a terminal state or an explainable open one, and a
/// terminal state never moves again.
///
/// The sequence above is free to leave requests half-finished; this asserts
/// that the ones it *did* finish stayed finished — a `Claimed` withdrawal that
/// a later `claim_withdraw` pays twice is the double-spend this rules out, and
/// it needs a run long enough to call `claim` on the same id more than once.
#[test]
fn a_terminal_request_never_pays_twice() {
    let mut sim = Sim::new(77);
    for step in 1..=STEPS {
        let what = sim.step();
        sim.check(step, what);
    }

    // Replay every terminal transition against every recorded id. All must be
    // refused, and the accounting must be untouched afterwards.
    let ids: std::vec::Vec<BytesN<32>> = sim.withdraws.clone();
    for id in &ids {
        let record = sim.e.client.withdraw_request(id);
        if matches!(record.status, WithdrawStatus::Claimed) {
            assert!(
                sim.e.client.try_claim_withdraw(id).is_err(),
                "a claimed withdrawal was claimable again"
            );
            assert!(
                sim.e.client.try_cancel_withdraw(id).is_err(),
                "a claimed withdrawal was cancellable"
            );
        }
    }

    let deposits: std::vec::Vec<BytesN<32>> = sim.deposits.clone();
    for id in &deposits {
        let record = sim.e.client.deposit_request(id);
        if matches!(record.status, DepositStatus::Refunded) {
            assert!(
                sim.e.client.try_refund_deposit(id).is_err(),
                "a refunded deposit was refundable again"
            );
        }
        if matches!(record.status, DepositStatus::Completed) {
            let params = sim.e.bridge_params();
            assert!(
                sim.e
                    .client
                    .try_bridge_deposit(&sim.e.keeper.clone(), id, &params, &u64::MAX)
                    .is_err(),
                "a bridged deposit was bridgeable again"
            );
        }
    }

    sim.check(STEPS + 1, "terminal replay");
}
