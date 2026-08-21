//! Per-entry-point resource measurement — Phase 9, tier 5.
//!
//! Run with the table printed:
//!
//! ```text
//! cargo test -p fort-budget --test entry_points -- --nocapture
//! ```
//!
//! # What this tier asks that tier 6 of Phase 6 did not
//!
//! `step_cost.rs` measures the *marginal* cost of one leg, which is what the
//! `MAX_STEPS` cap is derived from. It says nothing about what any particular
//! entry point costs, so a regression in `withdraw`, in the cross-chain
//! settlement path or in the flash-loan executors is invisible to it.
//!
//! This suite measures **every user-facing entry point, once each, against a
//! committed ceiling**. The ceilings are the consts below, each carrying the
//! figure it was derived from, and they are restated in
//! `docs/resource-budget.md`; a change that makes a call more expensive than
//! its ceiling fails here, which is what "CI fails on regression" means in the
//! phase brief.
//!
//! # What each measurement is
//!
//! `Env::cost_estimate().resources()` reports the **last top-level
//! invocation**, so each figure is one call — the fixture's wiring, funding and
//! seeding are not in it, as long as the measured call is the last thing run.
//!
//! Every measurement runs on a **fresh fixture**: a first-time user, on entries
//! that do not exist yet. That is the expensive direction for footprint and
//! writes, and the honest one for a ceiling.
//!
//! # Three caveats, carried over from `step_cost.rs` because they still hold
//!
//! 1. **Instruction counts are a floor.** These contracts are registered
//!    natively, not as Wasm, so VM instantiation and Wasm reads are missing
//!    from the figure. An instruction ceiling here therefore catches a
//!    regression against that floor; it cannot prove the call fits under
//!    `tx_max_instructions`, and nothing below claims it does.
//! 2. **Footprint and write counts are trustworthy.** They are real storage
//!    accesses against the test host's ledger, and they are what the binding
//!    network limits are expressed in (RESEARCH.md §2).
//! 3. **Authorization is mocked here.** Signature verification is charged at
//!    the transaction level, not inside the invocation, so it does not belong
//!    in these numbers — the auth *tree* is tier 3's subject, not this one's.
//!
//! # Two more, specific to this suite
//!
//! 4. The fee column comes from the SDK's snapshot of mainnet fee rates and
//!    moves when the network settings move. It is printed for the operations
//!    document and **never asserted**.
//! 5. The test host enforces `InvocationResourceLimits::mainnet()` on every
//!    invocation by default (`soroban_sdk::testutils::cost_estimate`), so a
//!    call that blew a per-invocation network limit would panic here rather
//!    than report a number. Every figure below is therefore already inside
//!    those limits — for the part of the cost this harness can meter, which
//!    caveat 1 says is not all of it.

use fort_auth::{key_blend, key_sep56, key_soroswap, Levered, Strict, FOREVER};
use fort_budget::{Ceiling, Table};
use fort_interfaces::ValueKind;
use fort_strategy_executor::{OutputTarget, StepAmount};
use soroban_sdk::{vec, Address, Vec};

const AMOUNT: i128 = 1_000;
const EQUITY: i128 = 1_000;
const MIN_COLLATERAL: i128 = 2_000;

const fn ceiling(footprint: u32, write_entries: u32, instructions: i64) -> Ceiling {
    Ceiling {
        footprint,
        write_entries,
        instructions,
    }
}

// ----------------------------------------------------------------- ceilings
//
// Recorded in docs/resource-budget.md. Raising one is a deliberate act with a
// note in that document, not something a refactor does quietly.
//
// Each is the measured figure plus a fixed slack: **+2 footprint entries, +2
// written entries, and instructions rounded up to the next 500,000**. Tight
// enough that one extra storage entry or one extra external call trips it,
// loose enough that a harmless reordering does not.
//
// The instruction ceiling is a regression detector against the native floor,
// not evidence that the call fits under `tx_max_instructions`. The native
// harness under-counts CPU (caveat 1 above), so no ceiling here can prove a
// network-limit fit; that argument is made from footprint in
// docs/resource-budget.md, and settled for real only by tier 9.

/// `fort-vault::deposit`, one leg into Blend. Measured 21 / 6 / 1,134,767.
const VAULT_DEPOSIT_1: Ceiling = ceiling(23, 8, 1_500_000);
/// `fort-vault::deposit`, two legs across two venues — the fan-out case.
/// Measured 30 / 9 / 2,085,990.
const VAULT_DEPOSIT_2: Ceiling = ceiling(32, 11, 2_500_000);
/// `fort-vault::withdraw`, redeeming SEP-56 shares. Measured 18 / 4 / 1,015,730.
const VAULT_WITHDRAW: Ceiling = ceiling(20, 6, 1_500_000);
/// `fort-vault::rebalance`, SEP-56 out and Blend in — two legs in one call.
/// Measured 27 / 7 / 1,820,840.
const VAULT_REBALANCE: Ceiling = ceiling(29, 9, 2_000_000);
/// `fort-swap-router::swap_and_split`, one swap and one split leg.
/// Measured 34 / 10 / 2,854,196.
const SWAP_AND_SPLIT: Ceiling = ceiling(36, 12, 3_000_000);
/// `fort-strategy-executor::execute_strategy`, three steps across two venues.
/// Measured 37 / 11 / 4,346,148.
const EXECUTE_STRATEGY: Ceiling = ceiling(39, 13, 4_500_000);
/// `fort-cross-chain-router::deposit` — escrow in, nothing bridged yet.
/// Measured 18 / 6 / 611,873.
///
/// **Raised deliberately in Phase 10** from 500,000 instructions, and this gate
/// is what forced the note: findings NM-101 and NM-102 added two recorded
/// destination fields and a measured balance delta around the escrow transfer,
/// taking the call from 480,782 to 611,873 instructions and its write bytes
/// from 1,188 to 1,312. Footprint and write *entries* did not move. The cost
/// buys the sender the right to name where their money goes and the router the
/// right to believe its own accounting; see docs/resource-budget.md.
const CCR_DEPOSIT: Ceiling = ceiling(20, 8, 1_000_000);
/// `fort-cross-chain-router::bridge_deposit` — the irreversible step.
/// Measured 23 / 8 / 1,212,591 (was 1,203,121 before the NM-101 destination
/// comparison, which is three field comparisons and nothing else).
const CCR_BRIDGE_DEPOSIT: Ceiling = ceiling(25, 10, 1_500_000);
/// `fort-cross-chain-router::request_withdraw` — a record, no value.
/// Measured 10 / 3 / 201,161.
const CCR_REQUEST_WITHDRAW: Ceiling = ceiling(12, 5, 500_000);
/// `fort-cross-chain-router::begin_fulfill` — the NM-017 lock, and the cheapest
/// state transition in the protocol. Measured 7 / 2 / 144,075.
const CCR_BEGIN_FULFILL: Ceiling = ceiling(9, 4, 500_000);
/// `fort-cross-chain-router::fulfill_withdraw` — the keeper commits funds.
/// Measured 15 / 5 / 408,298.
const CCR_FULFILL_WITHDRAW: Ceiling = ceiling(17, 7, 500_000);
/// `fort-cross-chain-router::claim_withdraw` — the user takes them.
/// Measured 14 / 5 / 393,141.
const CCR_CLAIM_WITHDRAW: Ceiling = ceiling(16, 7, 500_000);
/// `leverage-executor::open` — flash loan, swap, collateral and debt in one
/// call, and **the most expensive entry point in the workspace**.
/// Measured 47 / 14 / 3,910,442.
const LEVERAGE_OPEN: Ceiling = ceiling(49, 16, 4_000_000);
/// `exit-executor::close` — the same machinery, unwinding.
/// Measured 43 / 11 / 3,694,114.
const EXIT_CLOSE: Ceiling = ceiling(45, 13, 4_000_000);
/// Owner path: registering a protocol writes the map entry and the key list.
/// Measured 8 / 3 / 171,788.
const ADMIN_REGISTER_PROTOCOL: Ceiling = ceiling(10, 5, 500_000);
/// Owner path: queueing a fee change writes one timelock entry.
/// Measured 6 / 2 / 141,991.
const ADMIN_QUEUE_FEE: Ceiling = ceiling(8, 4, 500_000);
/// Owner path: pausing writes the instance and nothing else.
/// Measured 6 / 2 / 127,359.
const ADMIN_PAUSE: Ceiling = ceiling(8, 4, 500_000);

// ------------------------------------------------------------------ helpers

/// Re-arms mocked authorization.
///
/// `Strict` and its `fund`/`seed_*` helpers deliberately leave the host with
/// **no** signatures supplied — that is tier 3's whole point. This tier is not
/// about signatures, so every measured call is armed immediately before it.
fn armed(env: &soroban_sdk::Env) {
    env.mock_all_auths_allowing_non_root_auth();
}

fn vault(s: &Strict) -> fort_vault::FortVaultClient<'static> {
    fort_vault::FortVaultClient::new(&s.env, &s.vault)
}

fn router(s: &Strict) -> fort_swap_router::FortSwapRouterClient<'static> {
    fort_swap_router::FortSwapRouterClient::new(&s.env, &s.swap_router)
}

fn exec(s: &Strict) -> fort_strategy_executor::FortStrategyExecutorClient<'static> {
    fort_strategy_executor::FortStrategyExecutorClient::new(&s.env, &s.executor)
}

fn ccr(s: &Strict) -> fort_cross_chain_router::FortCrossChainRouterClient<'static> {
    fort_cross_chain_router::FortCrossChainRouterClient::new(&s.env, &s.ccr)
}

fn swap_leg(s: &Strict) -> fort_swap_router::SwapLeg {
    fort_swap_router::SwapLeg {
        protocol: key_soroswap(&s.env),
        min_out: 1,
        params: s.soroswap_params(&s.xlm, &s.usdc),
    }
}

fn split_entries(s: &Strict) -> Vec<fort_swap_router::SplitEntry> {
    vec![
        &s.env,
        fort_swap_router::SplitEntry {
            protocol: key_sep56(&s.env),
            bps: 10_000,
            output_kind: ValueKind::Token,
            token_out: s.sep56.clone(),
            min_out: 1,
            params: s.sep56_params(),
        },
    ]
}

fn share_withdraw(s: &Strict, amount: i128) -> Vec<fort_vault::WithdrawEntry> {
    vec![
        &s.env,
        fort_vault::WithdrawEntry {
            protocol: key_sep56(&s.env),
            input_kind: ValueKind::Token,
            token_in: s.sep56.clone(),
            amount,
            output_kind: ValueKind::Token,
            token_out: s.usdc.clone(),
            min_out: 1,
            params: s.sep56_params(),
        },
    ]
}

fn share_to_blend(s: &Strict, amount: i128) -> Vec<fort_vault::RebalanceEntry> {
    vec![
        &s.env,
        fort_vault::RebalanceEntry {
            from_protocol: key_sep56(&s.env),
            to_protocol: key_blend(&s.env),
            from_input_kind: ValueKind::Token,
            token_in: s.sep56.clone(),
            amount,
            min_intermediate: 1,
            to_output_kind: ValueKind::Position,
            token_out: s.usdc.clone(),
            min_out: 1,
            from_params: s.sep56_params(),
            to_params: s.blend_params(),
        },
    ]
}

// -------------------------------------------------------- the user-facing tier

/// The three contracts a user calls directly, and every entry point on them
/// that moves value.
#[test]
fn user_entry_points_stay_within_their_ceilings() {
    let mut t = Table::new();

    // deposit, one leg.
    {
        let s = Strict::new();
        s.fund(&s.usdc, &s.user, AMOUNT);
        let e = vec![&s.env, s.blend_entry(AMOUNT, 1)];
        armed(&s.env);
        t.measure(
            "fort-vault::deposit (1 leg)",
            &s.env,
            VAULT_DEPOSIT_1,
            || vault(&s).deposit(&s.user, &e, &FOREVER),
        );
    }

    // deposit, two legs across two venues. The fan-out case: distinct venues
    // are what cost footprint (docs/resource-budget.md), not step count.
    {
        let s = Strict::new();
        s.fund(&s.usdc, &s.user, AMOUNT * 2);
        let e = vec![&s.env, s.blend_entry(AMOUNT, 1), s.sep56_entry(AMOUNT, 1)];
        armed(&s.env);
        t.measure(
            "fort-vault::deposit (2 legs)",
            &s.env,
            VAULT_DEPOSIT_2,
            || vault(&s).deposit(&s.user, &e, &FOREVER),
        );
    }

    // withdraw: shares in, base asset out.
    {
        let s = Strict::new();
        s.seed_shares(&s.user, AMOUNT);
        let e = share_withdraw(&s, AMOUNT);
        armed(&s.env);
        t.measure("fort-vault::withdraw", &s.env, VAULT_WITHDRAW, || {
            vault(&s).withdraw(&s.user, &e, &FOREVER)
        });
    }

    // rebalance: two legs, two venues, one signature.
    {
        let s = Strict::new();
        s.seed_shares(&s.user, AMOUNT);
        let e = share_to_blend(&s, AMOUNT);
        armed(&s.env);
        t.measure("fort-vault::rebalance", &s.env, VAULT_REBALANCE, || {
            vault(&s).rebalance(&s.user, &e, &FOREVER)
        });
    }

    // swap_and_split: a DEX leg plus a deployment leg.
    {
        let s = Strict::new();
        s.fund(&s.xlm, &s.user, AMOUNT);
        let (l, e) = (swap_leg(&s), split_entries(&s));
        armed(&s.env);
        t.measure(
            "fort-swap-router::swap_and_split",
            &s.env,
            SWAP_AND_SPLIT,
            || router(&s).swap_and_split(&s.user, &s.xlm, &AMOUNT, &l, &e, &FOREVER),
        );
    }

    // execute_strategy: swap, then supply the proceeds. Two steps, two venues.
    {
        let s = Strict::new();
        s.fund(&s.usdc, &s.user, AMOUNT);
        let steps = vec![
            &s.env,
            s.swap_step(&s.usdc, &s.xlm, StepAmount::Full, 1, OutputTarget::Executor),
            s.swap_step(&s.xlm, &s.usdc, StepAmount::Full, 1, OutputTarget::Executor),
            s.blend_step(StepAmount::Full, 1),
        ];
        let extra = Vec::<Address>::new(&s.env);
        armed(&s.env);
        t.measure(
            "fort-strategy-executor::execute_strategy (3 steps)",
            &s.env,
            EXECUTE_STRATEGY,
            || exec(&s).execute_strategy(&s.user, &s.usdc, &AMOUNT, &steps, &extra, &FOREVER),
        );
    }

    t.print();
    t.assert_within_ceilings();
}

// ----------------------------------------------------------- the cross-chain tier

/// The escrowing contract, measured along its whole lifecycle rather than at
/// one point: each transition is a separate transaction a user or keeper pays
/// for, so each needs its own ceiling.
#[test]
fn cross_chain_entry_points_stay_within_their_ceilings() {
    let mut t = Table::new();

    // deposit — value in, escrowed.
    {
        let s = Strict::new();
        s.fund(&s.usdc, &s.user, AMOUNT);
        armed(&s.env);
        t.measure(
            "fort-cross-chain-router::deposit",
            &s.env,
            CCR_DEPOSIT,
            || {
                ccr(&s).deposit(
                    &s.user,
                    &s.usdc,
                    &AMOUNT,
                    &2,
                    &s.recipient(),
                    &s.receive_token(),
                )
            },
        );
    }

    // bridge_deposit — the irreversible step, keeper-gated.
    {
        let s = Strict::new();
        s.fund(&s.usdc, &s.user, AMOUNT);
        armed(&s.env);
        let id = ccr(&s).deposit(
            &s.user,
            &s.usdc,
            &AMOUNT,
            &2,
            &s.recipient(),
            &s.receive_token(),
        );
        let p = s.bridge_params();
        armed(&s.env);
        t.measure(
            "fort-cross-chain-router::bridge_deposit",
            &s.env,
            CCR_BRIDGE_DEPOSIT,
            || ccr(&s).bridge_deposit(&s.keeper, &id, &p, &FOREVER),
        );
    }

    // request_withdraw — a record and nothing else.
    {
        let s = Strict::new();
        armed(&s.env);
        t.measure(
            "fort-cross-chain-router::request_withdraw",
            &s.env,
            CCR_REQUEST_WITHDRAW,
            || ccr(&s).request_withdraw(&s.user, &s.usdc, &AMOUNT),
        );
    }

    // begin_fulfill — the lock that makes cancel-vs-fulfil unambiguous.
    {
        let s = Strict::new();
        armed(&s.env);
        let id = ccr(&s).request_withdraw(&s.user, &s.usdc, &AMOUNT);
        armed(&s.env);
        t.measure(
            "fort-cross-chain-router::begin_fulfill",
            &s.env,
            CCR_BEGIN_FULFILL,
            || ccr(&s).begin_fulfill(&s.keeper, &id),
        );
    }

    // fulfill_withdraw — the keeper's own funds are committed.
    {
        let s = Strict::new();
        s.fund(&s.usdc, &s.keeper, AMOUNT);
        armed(&s.env);
        let id = ccr(&s).request_withdraw(&s.user, &s.usdc, &AMOUNT);
        ccr(&s).begin_fulfill(&s.keeper, &id);
        armed(&s.env);
        t.measure(
            "fort-cross-chain-router::fulfill_withdraw",
            &s.env,
            CCR_FULFILL_WITHDRAW,
            || ccr(&s).fulfill_withdraw(&s.keeper, &id, &AMOUNT),
        );
    }

    // claim_withdraw — the user takes what was committed.
    {
        let s = Strict::new();
        s.fund(&s.usdc, &s.keeper, AMOUNT);
        armed(&s.env);
        let id = ccr(&s).request_withdraw(&s.user, &s.usdc, &AMOUNT);
        ccr(&s).begin_fulfill(&s.keeper, &id);
        ccr(&s).fulfill_withdraw(&s.keeper, &id, &AMOUNT);
        armed(&s.env);
        t.measure(
            "fort-cross-chain-router::claim_withdraw",
            &s.env,
            CCR_CLAIM_WITHDRAW,
            || ccr(&s).claim_withdraw(&id),
        );
    }

    t.print();
    t.assert_within_ceilings();
}

// ------------------------------------------------------------- the levered tier

/// The two flash-loan entry points — the most expensive calls in the
/// workspace, and the ones whose budget matters most: a leveraged position that
/// cannot be closed because closing it exceeds a network limit is a liquidation
/// waiting to happen.
#[test]
fn leverage_entry_points_stay_within_their_ceilings() {
    let mut t = Table::new();

    {
        let l = Levered::new();
        l.fund(&l.usdc, &l.user, EQUITY);
        let p = l.open_params(10_000);
        armed(&l.env);
        t.measure("leverage-executor::open", &l.env, LEVERAGE_OPEN, || {
            leverage_executor::LeverageExecutorClient::new(&l.env, &l.open_exec).open(
                &l.user,
                &p,
                &EQUITY,
                &MIN_COLLATERAL,
                &FOREVER,
            )
        });
    }

    {
        let l = Levered::new();
        l.fund(&l.usdc, &l.user, EQUITY);
        let open = l.open_params(10_000);
        armed(&l.env);
        leverage_executor::LeverageExecutorClient::new(&l.env, &l.open_exec).open(
            &l.user,
            &open,
            &EQUITY,
            &MIN_COLLATERAL,
            &FOREVER,
        );
        let p = l.close_params();
        let debt = l.debt(&l.user);
        armed(&l.env);
        t.measure("exit-executor::close", &l.env, EXIT_CLOSE, || {
            exit_executor::ExitExecutorClient::new(&l.env, &l.exit_exec)
                .close(&l.user, &p, &debt, &FOREVER)
        });
    }

    t.print();
    t.assert_within_ceilings();
}

// --------------------------------------------------------------- the owner tier

/// Admin paths are cheap, and that is the point of measuring them: an owner
/// operation that starts touching user-scale state has changed shape, and a
/// ceiling is how that gets noticed.
#[test]
fn admin_entry_points_stay_within_their_ceilings() {
    let mut t = Table::new();
    let s = Strict::new();

    let fresh_key = soroban_sdk::Symbol::new(&s.env, "extra");
    armed(&s.env);
    t.measure(
        "fort-vault::register_protocol",
        &s.env,
        ADMIN_REGISTER_PROTOCOL,
        || vault(&s).register_protocol(&fresh_key, &s.vault_blend),
    );

    armed(&s.env);
    t.measure(
        "fort-vault::queue_fee_change",
        &s.env,
        ADMIN_QUEUE_FEE,
        || vault(&s).queue_fee_change(&50),
    );

    armed(&s.env);
    t.measure("fort-vault::pause", &s.env, ADMIN_PAUSE, || {
        vault(&s).pause()
    });

    t.print();
    t.assert_within_ceilings();
}
