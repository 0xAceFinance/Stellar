//! I1, I4 and I8 swept over real contracts.
//!
//! Slower than `math.rs` — every case builds an `Env` and eleven contracts — so
//! the counts are smaller. They are still sweeps: each case is a different
//! split, a different amount and a different venue rate, and a failure names its
//! index.

use fort_integration::{key_blend, key_sep56, World, FOREVER};
use fort_interfaces::{AdapterParams, PoolParams, ValueKind, VaultParams};
use fort_invariant::Lcg;
use fort_vault::{DepositEntry, FortVaultClient};
use soroban_sdk::{vec, Vec};

/// Env-backed cases are ~100× the cost of a pure-arithmetic one, so these sweep
/// tens rather than thousands. Still enough to cross every rounding boundary the
/// split arithmetic has.
const CASES: u32 = 40;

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

/// A two-leg deposit whose amounts sum to exactly `total`.
fn entries(w: &World, blend_share: i128, sep56_share: i128) -> Vec<DepositEntry> {
    vec![
        &w.env,
        DepositEntry {
            protocol: key_blend(&w.env),
            amount: blend_share,
            output_kind: ValueKind::Position,
            token_out: w.usdc.clone(),
            min_out: 1,
            params: blend_params(w),
        },
        DepositEntry {
            protocol: key_sep56(&w.env),
            amount: sep56_share,
            output_kind: ValueKind::Token,
            token_out: w.sep56_share.clone(),
            min_out: 1,
            params: sep56_params(w),
        },
    ]
}

#[test]
fn i1_i4_a_deposit_never_strands_value_in_any_contract() {
    // The invariants are runtime-asserted inside each contract, but only over
    // the tokens that contract knew about. This sweeps the *whole* set across
    // eleven contracts, for arbitrary splits and amounts.
    let mut rng = Lcg::new(11);

    for case in 0..CASES {
        let w = World::new(10_000, 10_000);
        let total = i128::from(rng.range(2, 1_000_000));
        // Any split, including the degenerate ends.
        let blend_share = i128::from(rng.range(1, (total - 1) as u32));
        let sep56_share = total - blend_share;

        w.mint(&w.usdc, &w.user, total);
        FortVaultClient::new(&w.env, &w.vault).deposit(
            &w.user,
            &entries(&w, blend_share, sep56_share),
            &FOREVER,
        );

        assert_eq!(
            w.blend_supply(&w.user, &w.usdc),
            blend_share,
            "case {case}: total={total} blend={blend_share}"
        );
        assert_eq!(
            w.balance(&w.sep56_share, &w.user),
            sep56_share,
            "case {case}: total={total} sep56={sep56_share}"
        );
        assert_eq!(
            w.balance(&w.usdc, &w.user),
            0,
            "case {case}: user kept base asset"
        );
        w.assert_nothing_stranded();
    }
}

#[test]
fn i1_i4_a_failed_deposit_strands_nothing_either() {
    // The harder half. A revert is supposed to leave no trace, and a contract
    // that stranded value only on the failure path would never show up in a
    // happy-path sweep.
    let mut rng = Lcg::new(12);

    for case in 0..CASES {
        let w = World::new(10_000, 10_000);
        let total = i128::from(rng.range(2, 1_000_000));
        let blend_share = i128::from(rng.range(1, (total - 1) as u32));
        let sep56_share = total - blend_share;

        w.mint(&w.usdc, &w.user, total);
        let mut es = entries(&w, blend_share, sep56_share);
        // Make the second leg unsatisfiable, after the first has already
        // succeeded inside the same call.
        let mut last = es.get(1).unwrap();
        last.min_out = total * 1_000;
        es.set(1, last);

        let res = FortVaultClient::new(&w.env, &w.vault).try_deposit(&w.user, &es, &FOREVER);
        assert!(
            res.is_err(),
            "case {case}: unsatisfiable floor was accepted"
        );

        // I3, and then I1/I4 over the wreckage.
        assert_eq!(w.blend_supply(&w.user, &w.usdc), 0, "case {case}");
        assert_eq!(w.balance(&w.usdc, &w.user), total, "case {case}");
        w.assert_nothing_stranded();
    }
}

#[test]
fn i8_a_floor_above_what_the_venue_pays_always_fails() {
    // Slippage bounds, swept over venue rates rather than asserted at one.
    let mut rng = Lcg::new(13);

    for case in 0..CASES {
        // A venue that pays out less than it was given.
        let pool_rate = rng.range(1_000, 9_999);
        let w = World::new(10_000, pool_rate);
        let amount = i128::from(rng.range(1_000, 100_000));
        w.mint(&w.usdc, &w.user, amount);

        // What the venue will actually credit, computed the way the mock does.
        let credited = amount * i128::from(pool_rate) / 10_000;

        let res = FortVaultClient::new(&w.env, &w.vault).try_deposit(
            &w.user,
            &vec![
                &w.env,
                DepositEntry {
                    protocol: key_blend(&w.env),
                    amount,
                    output_kind: ValueKind::Position,
                    token_out: w.usdc.clone(),
                    // One unit above what the venue will pay. The tightest
                    // possible breach is the one worth testing.
                    min_out: credited + 1,
                    params: blend_params(&w),
                },
            ],
            &FOREVER,
        );

        assert!(
            res.is_err(),
            "case {case}: rate={pool_rate} amount={amount} credited={credited} \
             accepted a floor of {}",
            credited + 1
        );
        assert_eq!(w.balance(&w.usdc, &w.user), amount, "case {case}");
        w.assert_nothing_stranded();
    }
}

#[test]
fn i8_a_floor_exactly_at_what_the_venue_pays_always_succeeds() {
    // The other side of the boundary. A floor check that was off by one would
    // pass the test above and fail this one.
    let mut rng = Lcg::new(14);

    for case in 0..CASES {
        let pool_rate = rng.range(1_000, 10_000);
        let w = World::new(10_000, pool_rate);
        let amount = i128::from(rng.range(1_000, 100_000));
        w.mint(&w.usdc, &w.user, amount);

        let credited = amount * i128::from(pool_rate) / 10_000;
        if credited <= 0 {
            continue;
        }

        FortVaultClient::new(&w.env, &w.vault).deposit(
            &w.user,
            &vec![
                &w.env,
                DepositEntry {
                    protocol: key_blend(&w.env),
                    amount,
                    output_kind: ValueKind::Position,
                    token_out: w.usdc.clone(),
                    min_out: credited,
                    params: blend_params(&w),
                },
            ],
            &FOREVER,
        );

        assert_eq!(
            w.blend_supply(&w.user, &w.usdc),
            credited,
            "case {case}: rate={pool_rate} amount={amount}"
        );
        w.assert_nothing_stranded();
    }
}

#[test]
fn i8_a_position_leg_with_a_zero_floor_is_always_refused() {
    // The vault cannot measure a position, so `min_out` is the only bound on the
    // leg. A zero floor would make it unbounded, and "the adapter said it
    // worked" is not a bound. Swept because the check must not depend on the
    // amount.
    let mut rng = Lcg::new(15);

    for case in 0..CASES {
        let w = World::new(10_000, 10_000);
        let amount = i128::from(rng.range(1, 1_000_000));
        w.mint(&w.usdc, &w.user, amount);

        let res = FortVaultClient::new(&w.env, &w.vault).try_deposit(
            &w.user,
            &vec![
                &w.env,
                DepositEntry {
                    protocol: key_blend(&w.env),
                    amount,
                    output_kind: ValueKind::Position,
                    token_out: w.usdc.clone(),
                    min_out: 0,
                    params: blend_params(&w),
                },
            ],
            &FOREVER,
        );
        assert_eq!(
            res.err().unwrap().unwrap(),
            fort_vault::VaultError::PositionRequiresMinOut,
            "case {case}: amount={amount}"
        );
        w.assert_nothing_stranded();
    }
}
