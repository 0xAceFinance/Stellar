//! Tier 2 of the Phase 9 matrix — cross-contract flows and full user journeys.
//!
//! Each test drives real FORTRESS contracts against each other. Nothing here is
//! reachable from a single crate's unit tests, because every one of these
//! crosses a boundary where two contracts have to agree about something neither
//! can check alone.

use fort_integration::{key_blend, key_sep56, key_soroswap, World, FOREVER};
use fort_interfaces::{AdapterParams, PoolParams, SoroswapParams, ValueKind, VaultParams};
use fort_strategy_executor::{FortStrategyExecutorClient, OutputTarget, Step, StepAmount};
use fort_swap_router::{FortSwapRouterClient, SplitEntry, SwapLeg};
use fort_vault::{DepositEntry, FortVaultClient, RebalanceEntry, WithdrawEntry};
use soroban_sdk::{vec, Address, Env, Vec};

fn blend_params(w: &World) -> AdapterParams {
    AdapterParams::BlendSupply(PoolParams {
        pool: w.pool.clone(),
    })
}

fn sep56_params(w: &World) -> AdapterParams {
    AdapterParams::Sep56Vault(VaultParams {
        vault: w.sep56.clone(),
    })
}

fn swap_params(w: &World, from: &Address, to: &Address) -> AdapterParams {
    AdapterParams::Soroswap(SoroswapParams {
        router: w.router.clone(),
        path: vec![&w.env, from.clone(), to.clone()],
        deadline: FOREVER,
    })
}

// ---------------------------------------------------------------- vault

#[test]
fn a_deposit_splits_across_two_protocols_and_strands_nothing() {
    let w = World::new(10_000, 10_000);
    w.mint(&w.usdc, &w.user, 1_000);

    let entries: Vec<DepositEntry> = vec![
        &w.env,
        // A position output: Blend credits internal accounting, nothing lands in
        // a wallet, and the vault must not try to measure a balance delta.
        DepositEntry {
            protocol: key_blend(&w.env),
            amount: 600,
            output_kind: ValueKind::Position,
            token_out: w.usdc.clone(),
            min_out: 1,
            params: blend_params(&w),
        },
        // A token output through a different adapter in the same call: a SEP-56
        // vault pays transferable shares. The two legs measure completely
        // differently — one a position delta read from the venue, one a balance
        // delta on the user — and the vault has to get both right in one
        // transaction.
        DepositEntry {
            protocol: key_sep56(&w.env),
            amount: 400,
            output_kind: ValueKind::Token,
            token_out: w.sep56_share.clone(),
            min_out: 1,
            params: sep56_params(&w),
        },
    ];

    FortVaultClient::new(&w.env, &w.vault).deposit(&w.user, &entries, &FOREVER);

    assert_eq!(w.blend_supply(&w.user, &w.usdc), 600);
    assert_eq!(w.balance(&w.sep56_share, &w.user), 400);
    assert_eq!(w.balance(&w.usdc, &w.user), 0);
    w.assert_nothing_stranded();
}

#[test]
fn a_full_lifecycle_deposit_then_withdraw_returns_the_user_whole() {
    // Two entry points on the vault, two adapters, two venues that measure
    // completely differently, one transaction each.
    let w = World::new(10_000, 10_000);
    w.mint(&w.usdc, &w.user, 1_000);
    let vault = FortVaultClient::new(&w.env, &w.vault);

    vault.deposit(
        &w.user,
        &vec![
            &w.env,
            DepositEntry {
                protocol: key_blend(&w.env),
                amount: 600,
                output_kind: ValueKind::Position,
                token_out: w.usdc.clone(),
                min_out: 1,
                params: blend_params(&w),
            },
            DepositEntry {
                protocol: key_sep56(&w.env),
                amount: 400,
                output_kind: ValueKind::Token,
                token_out: w.sep56_share.clone(),
                min_out: 1,
                params: sep56_params(&w),
            },
        ],
        &FOREVER,
    );
    assert_eq!(w.blend_supply(&w.user, &w.usdc), 600);
    assert_eq!(w.balance(&w.sep56_share, &w.user), 400);
    assert_eq!(w.balance(&w.usdc, &w.user), 0);

    // Redeem the Blend position. A position input transfers nothing — there is
    // no token to move — and the venue debits the user directly.
    vault.withdraw(
        &w.user,
        &vec![
            &w.env,
            WithdrawEntry {
                protocol: key_blend(&w.env),
                input_kind: ValueKind::Position,
                token_in: w.usdc.clone(),
                amount: 600,
                output_kind: ValueKind::Token,
                token_out: w.usdc.clone(),
                min_out: 1,
                params: blend_params(&w),
            },
        ],
        &FOREVER,
    );

    assert_eq!(w.blend_supply(&w.user, &w.usdc), 0);
    assert_eq!(w.balance(&w.usdc, &w.user), 600);
    assert_eq!(w.balance(&w.sep56_share, &w.user), 400);
    w.assert_nothing_stranded();
}

#[test]
fn a_rebalance_moves_a_position_from_a_sep56_vault_into_blend() {
    // *** A gap this tier recorded, now closed. ***
    //
    // `rebalance` needs a redeem leg whose proceeds land in the VAULT, and only
    // a TOKEN input can do that — a position input asks the venue to debit
    // `beneficiary`, which is the vault, and it holds no position (see
    // `rebalancing_out_of_a_position_input_is_refused_up_front`).
    //
    // A token input needs the position token to be transferable. It used to be
    // untestable here because `MockSep56Vault` answered `balance` but not
    // `transfer` — a fixture limitation, not a contract one: ADR-021 established
    // that Upshift's real SEP-56 vaults ARE full SEP-41 tokens. The mock now
    // implements the transfer the real vaults have, and the path is exercisable.
    let w = World::new(10_000, 10_000);
    w.mint(&w.usdc, &w.user, 1_000);
    let vault = FortVaultClient::new(&w.env, &w.vault);

    vault.deposit(
        &w.user,
        &vec![
            &w.env,
            DepositEntry {
                protocol: key_sep56(&w.env),
                amount: 1_000,
                output_kind: ValueKind::Token,
                token_out: w.sep56_share.clone(),
                min_out: 1,
                params: sep56_params(&w),
            },
        ],
        &FOREVER,
    );
    assert_eq!(w.balance(&w.sep56_share, &w.user), 1_000);

    vault.rebalance(
        &w.user,
        &vec![
            &w.env,
            RebalanceEntry {
                from_protocol: key_sep56(&w.env),
                to_protocol: key_blend(&w.env),
                from_input_kind: ValueKind::Token,
                token_in: w.sep56_share.clone(),
                amount: 500,
                min_intermediate: 500,
                to_output_kind: ValueKind::Position,
                token_out: w.usdc.clone(),
                min_out: 500,
                from_params: sep56_params(&w),
                to_params: blend_params(&w),
            },
        ],
        &FOREVER,
    );

    // Half the shares are gone, and the value is now a Blend position owned by
    // the user — never by the vault or an adapter.
    assert_eq!(w.balance(&w.sep56_share, &w.user), 500);
    assert_eq!(w.blend_supply(&w.user, &w.usdc), 500);
    assert_eq!(w.blend_supply(&w.vault, &w.usdc), 0);
    assert_eq!(
        w.balance(&w.usdc, &w.user),
        0,
        "nothing detoured via a wallet"
    );
    w.assert_nothing_stranded();
}

#[test]
fn rebalancing_out_of_a_position_input_is_refused_up_front() {
    // *** Found by this tier, now a documented boundary. ***
    //
    // `rebalance` sets `beneficiary = vault` on the redeem leg, because the
    // proceeds have to fund the deposit leg (fort-vault, leg 1). A Blend adapter
    // passes `from = beneficiary` into `submit`, because ADR-004 says the
    // position owner is whoever the caller named. Both are individually correct
    // and neither crate's unit tests can see the other.
    //
    // Together they mean a rebalance out of a POSITION input asks the pool to
    // debit the *vault's* position, which is empty — so it fails with
    // `ZeroOutput` rather than moving the user's funds somewhere wrong. The
    // failure is safe; the capability is simply missing.
    //
    // A `WithdrawEntry` with a position input works fine, because there
    // `beneficiary` is the user and both roles coincide. Only the rebalance
    // shape needs the two to differ, and `FortAdapter::execute` has one address
    // for both.
    //
    // Resolved as out of scope (ADR-028): the vault now refuses it up front with
    // a typed error, rather than letting it fail deep inside an adapter with a
    // `ZeroOutput` that says nothing about why.
    let w = World::new(10_000, 10_000);
    w.mint(&w.usdc, &w.user, 1_000);
    let vault = FortVaultClient::new(&w.env, &w.vault);

    vault.deposit(
        &w.user,
        &vec![
            &w.env,
            DepositEntry {
                protocol: key_blend(&w.env),
                amount: 1_000,
                output_kind: ValueKind::Position,
                token_out: w.usdc.clone(),
                min_out: 1,
                params: blend_params(&w),
            },
        ],
        &FOREVER,
    );

    let res = vault.try_rebalance(
        &w.user,
        &vec![
            &w.env,
            RebalanceEntry {
                from_protocol: key_blend(&w.env),
                to_protocol: key_sep56(&w.env),
                from_input_kind: ValueKind::Position,
                token_in: w.usdc.clone(),
                amount: 500,
                min_intermediate: 1,
                to_output_kind: ValueKind::Token,
                token_out: w.sep56_share.clone(),
                min_out: 1,
                from_params: blend_params(&w),
                to_params: sep56_params(&w),
            },
        ],
        &FOREVER,
    );
    assert_eq!(
        res.err().unwrap().unwrap(),
        fort_vault::VaultError::RebalanceFromPositionUnsupported
    );

    // The important half: the user's position is untouched and nothing leaked.
    assert_eq!(w.blend_supply(&w.user, &w.usdc), 1_000);
    w.assert_nothing_stranded();
}

// ---------------------------------------------------------- swap router

#[test]
fn a_swap_router_deposit_converts_then_splits_into_two_venues() {
    // swap-router → adapter → venue, then swap-router → adapter → venue again,
    // with a basis-point split in between. The swap output is the *input* to the
    // split, so a router that measured it wrong would silently over- or
    // under-fund every downstream leg.
    let w = World::new(10_000, 10_000);
    w.mint(&w.xlm, &w.user, 1_000);

    FortSwapRouterClient::new(&w.env, &w.swap_router).swap_and_split(
        &w.user,
        &w.xlm,
        &1_000,
        &SwapLeg {
            protocol: key_soroswap(&w.env),
            min_out: 1_000,
            params: swap_params(&w, &w.xlm, &w.usdc),
        },
        &vec![
            &w.env,
            SplitEntry {
                protocol: key_blend(&w.env),
                bps: 7_500,
                output_kind: ValueKind::Position,
                token_out: w.usdc.clone(),
                min_out: 1,
                params: blend_params(&w),
            },
            SplitEntry {
                protocol: key_sep56(&w.env),
                bps: 2_500,
                output_kind: ValueKind::Token,
                token_out: w.sep56_share.clone(),
                min_out: 1,
                params: sep56_params(&w),
            },
        ],
        &FOREVER,
    );

    // 1_000 XLM in, 1_000 USDC out, split 75/25.
    assert_eq!(w.blend_supply(&w.user, &w.usdc), 750);
    assert_eq!(w.balance(&w.sep56_share, &w.user), 250);
    w.assert_nothing_stranded();
}

// ------------------------------------------------------ strategy executor

#[test]
fn the_executor_chains_two_adapters_by_live_balance() {
    // Step 2 reads what step 1 actually produced rather than what it was
    // supposed to produce. That is the property the executor exists for, and it
    // only shows up when two different adapters are in the chain.
    let w = World::new(10_000, 10_000);
    w.mint(&w.usdc, &w.user, 1_000);

    FortStrategyExecutorClient::new(&w.env, &w.executor).execute_strategy(
        &w.user,
        &w.usdc,
        &1_000,
        &vec![
            &w.env,
            // Buy XLM with the seed, keeping the proceeds in the executor.
            Step {
                protocol: key_soroswap(&w.env),
                action: fort_interfaces::Action::Swap,
                token_in: w.usdc.clone(),
                amount: StepAmount::Full,
                output_kind: ValueKind::Token,
                token_out: w.xlm.clone(),
                min_out: 1,
                output_to: OutputTarget::Executor,
                params: swap_params(&w, &w.usdc, &w.xlm),
            },
            // Sell it all back, reading the live balance rather than assuming
            // 1_000.
            Step {
                protocol: key_soroswap(&w.env),
                action: fort_interfaces::Action::Swap,
                token_in: w.xlm.clone(),
                amount: StepAmount::Full,
                output_kind: ValueKind::Token,
                token_out: w.usdc.clone(),
                min_out: 1,
                output_to: OutputTarget::User,
                params: swap_params(&w, &w.xlm, &w.usdc),
            },
        ],
        &vec![&w.env],
        &FOREVER,
    );

    assert_eq!(w.balance(&w.usdc, &w.user), 1_000);
    w.assert_nothing_stranded();
}

#[test]
fn a_quote_that_comes_in_low_shrinks_every_downstream_leg() {
    // The reason steps chain by balance and not by a promised figure. At 80% the
    // first leg produces 800, and the second must work on 800 rather than fail
    // for insufficient balance trying to spend 1_000.
    let w = World::new(8_000, 10_000);
    w.mint(&w.usdc, &w.user, 1_000);

    FortStrategyExecutorClient::new(&w.env, &w.executor).execute_strategy(
        &w.user,
        &w.usdc,
        &1_000,
        &vec![
            &w.env,
            Step {
                protocol: key_soroswap(&w.env),
                action: fort_interfaces::Action::Swap,
                token_in: w.usdc.clone(),
                amount: StepAmount::Full,
                output_kind: ValueKind::Token,
                token_out: w.xlm.clone(),
                min_out: 1,
                output_to: OutputTarget::Executor,
                params: swap_params(&w, &w.usdc, &w.xlm),
            },
            Step {
                protocol: key_blend(&w.env),
                action: fort_interfaces::Action::Supply,
                token_in: w.xlm.clone(),
                amount: StepAmount::Full,
                output_kind: ValueKind::Position,
                token_out: w.xlm.clone(),
                min_out: 1,
                output_to: OutputTarget::User,
                params: blend_params(&w),
            },
        ],
        &vec![&w.env],
        &FOREVER,
    );

    // 1_000 -> 800 -> supplied as 800. Nothing failed, and nothing was left over.
    assert_eq!(w.blend_supply(&w.user, &w.xlm), 800);
    w.assert_nothing_stranded();
}

// --------------------------------------------------------------- atomicity

#[test]
fn a_failing_leg_reverts_every_other_leg_in_the_same_call() {
    // I3 across contracts. The first entry would succeed on its own; the second
    // asks for more than the venue will give. Neither may land.
    let w = World::new(10_000, 10_000);
    w.mint(&w.usdc, &w.user, 1_000);

    let res = FortVaultClient::new(&w.env, &w.vault).try_deposit(
        &w.user,
        &vec![
            &w.env,
            DepositEntry {
                protocol: key_blend(&w.env),
                amount: 600,
                output_kind: ValueKind::Position,
                token_out: w.usdc.clone(),
                min_out: 1,
                params: blend_params(&w),
            },
            DepositEntry {
                protocol: key_sep56(&w.env),
                amount: 400,
                output_kind: ValueKind::Token,
                token_out: w.sep56_share.clone(),
                // Unreachable: 400 in cannot make 10_000 out.
                min_out: 10_000,
                params: sep56_params(&w),
            },
        ],
        &FOREVER,
    );
    assert!(res.is_err());

    // The first leg did not survive the second's failure.
    assert_eq!(w.blend_supply(&w.user, &w.usdc), 0);
    assert_eq!(w.balance(&w.usdc, &w.user), 1_000);
    w.assert_nothing_stranded();
}

#[test]
fn one_adapter_instance_cannot_be_driven_by_another_contract() {
    // Why the fixture deploys an adapter per caller rather than sharing one.
    // Sharing would let any registered caller drive another's adapter, and the
    // adapter is what holds funds mid-call.
    let w = World::new(10_000, 10_000);
    let client = blend_supply_adapter::BlendSupplyAdapterClient::new(&w.env, &w.vault_blend);
    assert_eq!(client.authorized_caller(), w.vault);

    let res = client.try_execute(
        &w.swap_router,
        &fort_interfaces::Action::Supply,
        &w.usdc,
        &100,
        &w.user,
        &1,
        &blend_params(&w),
    );
    assert!(res.is_err());
}

/// Not a journey — a guard on the fixture itself. If this ever fails, every
/// `assert_nothing_stranded` above has been checking an empty set.
#[test]
fn the_fixture_knows_about_every_fortress_contract() {
    let w = World::new(10_000, 10_000);
    assert_eq!(w.fortress_contracts().len(), 11);
    let _: Env = w.env.clone();
}
