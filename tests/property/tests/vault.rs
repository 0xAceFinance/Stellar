//! I1, I4 and I12 as properties of the **vault**, driven end to end.
//!
//! `math.rs` proves the split arithmetic conserves value. That is not the same
//! claim as "a deposit conserves value": between the two sit a fee, a token
//! transfer, a registry lookup, two adapters and two venues, each of which can
//! lose a unit the arithmetic never saw.
//!
//! So every case here generates an amount, a split across two real venues, a
//! venue rate and a protocol fee, runs an actual `deposit`, and asserts:
//!
//! - **I1 / I4** — no FORTRESS contract holds anything afterwards. Asserted
//!   over *eleven* contracts, including the adapters, because a stuck input
//!   sits in an adapter and the vault's own runtime sweep cannot see it.
//! - **I12** — what the venues credited sums to the net exactly, and the
//!   remainder landed on the last entry rather than evaporating.
//! - **The fee is the arithmetic and nothing more** — `bps_of(total, fee_bps)`,
//!   to the unit, and the user's own balance falls by exactly the total.
//!
//! Every failure shrinks to the smallest amount and split that reproduces it.

use fort_common::math;
use fort_integration::{key_blend, key_sep56, World, FOREVER};
use fort_interfaces::{AdapterParams, PoolParams, ValueKind, VaultParams};
use fort_property::{env_config, venue_amount};
use fort_vault::{DepositEntry, FortVaultClient};
use proptest::prelude::*;
use soroban_sdk::testutils::Ledger as _;
use soroban_sdk::{vec, Vec};

/// Env-backed cases build eleven contracts each. 48 different amounts, splits,
/// rates and fees is a wide net for the cost; the shrinker is what turns any
/// one of them into a readable failure.
const CASES: u32 = 48;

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

fn two_leg(w: &World, blend: i128, sep56: i128) -> Vec<DepositEntry> {
    vec![
        &w.env,
        DepositEntry {
            protocol: key_blend(&w.env),
            amount: blend,
            output_kind: ValueKind::Position,
            token_out: w.usdc.clone(),
            min_out: 1,
            params: blend_params(w),
        },
        DepositEntry {
            protocol: key_sep56(&w.env),
            amount: sep56,
            output_kind: ValueKind::Token,
            token_out: w.sep56_share.clone(),
            min_out: 1,
            params: sep56_params(w),
        },
    ]
}

/// Applies a protocol fee through the timelock, the way an owner would.
fn set_fee(w: &World, bps: u32) {
    if bps == 0 {
        return;
    }
    let vault = FortVaultClient::new(&w.env, &w.vault);
    vault.queue_fee_change(&bps);
    w.env
        .ledger()
        .set_timestamp(w.env.ledger().timestamp() + fort_common::timelock::MIN_DELAY_SECONDS);
    vault.execute_fee_change();
}

proptest! {
    #![proptest_config(env_config(CASES))]

    /// The whole deposit path conserves value, for any amount and any split.
    ///
    /// The fee is generated too, and it is the interesting variable: it is
    /// taken off the top and the *net* is what gets split, so a fee of 1 bp on
    /// an amount of 3 is where the two roundings meet.
    #[test]
    fn a_deposit_conserves_value_and_strands_nothing(
        total in venue_amount(),
        blend_bps in 1u32..=9_999u32,
        // Bounded by `fort_vault::MAX_FEE_BPS`, which is 500 — the generator
        // ran past it on its first outing and the vault refused with
        // `FeeTooHigh`, which is the cap doing its job. The cap itself is
        // asserted in the vault's own unit tier; here the range is legal input
        // so the property is about arithmetic, not about the guard.
        fee_bps in prop_oneof![
            3 => Just(0u32),
            5 => 1u32..=fort_vault::MAX_FEE_BPS,
        ],
    ) {
        // At least one unit each side, so both legs are real legs.
        prop_assume!(total >= 2);
        let blend_share = (total * i128::from(blend_bps) / 10_000).max(1).min(total - 1);
        let sep56_share = total - blend_share;

        // ...and still real *after the fee*, which is a different claim. The
        // shares above are weights against the gross total; the fee comes off
        // the top and the **net** is what gets split, so a weight of 1 against
        // a total of 353 with a 198 bps fee is allocated `347 * 1 / 353 = 0`.
        //
        // The vault now refuses that entry outright (`EntryRoundsToZero`,
        // ADR-042) — this property is about the arithmetic of a deposit that
        // goes through, and the refusal has its own tests in the vault's unit
        // tier. Assuming it away here is what keeps the two claims separate,
        // rather than hiding one inside the other.
        let net_after_fee = total - math::bps_of(total, fee_bps).unwrap();
        prop_assume!(net_after_fee * blend_share / total >= 1);
        prop_assume!(net_after_fee * sep56_share / total >= 1);

        let w = World::new(10_000, 10_000);
        set_fee(&w, fee_bps);
        w.mint(&w.usdc, &w.user, total);

        let net = FortVaultClient::new(&w.env, &w.vault)
            .deposit(&w.user, &two_leg(&w, blend_share, sep56_share), &FOREVER);

        // The fee is the arithmetic, to the unit.
        let expected_fee = math::bps_of(total, fee_bps).unwrap();
        prop_assert_eq!(net, total - expected_fee, "net is not total minus the fee");
        prop_assert_eq!(
            w.balance(&w.usdc, &w.fee_recipient),
            expected_fee,
            "the fee recipient received something other than the fee"
        );

        // I12, end to end: the venues hold the net between them, exactly.
        let credited_blend = w.blend_supply(&w.user, &w.usdc);
        let credited_sep56 = w.balance(&w.sep56_share, &w.user);
        prop_assert_eq!(
            credited_blend + credited_sep56,
            net,
            "venues credited {} + {} against a net of {}",
            credited_blend,
            credited_sep56,
            net
        );

        // The split is the weight split of the *net*, not of the total: the
        // remainder belongs to the last entry.
        let parts = math::split_by_weights(
            &w.env,
            net,
            &fort_property::to_vec_i128(&w.env, &[blend_share, sep56_share]),
        )
        .unwrap();
        prop_assert_eq!(credited_blend, parts.get(0).unwrap());
        prop_assert_eq!(credited_sep56, parts.get(1).unwrap());

        // The user paid exactly what they asked to pay.
        prop_assert_eq!(w.balance(&w.usdc, &w.user), 0);

        // I1 and I4, across every contract the journey touched.
        w.assert_nothing_stranded();
    }

    /// A venue that under-delivers is refused, and one that meets the floor is
    /// accepted — **I8, stated as an equivalence rather than as one direction**.
    ///
    /// A test that only proves "a bad rate reverts" is satisfied by a contract
    /// that reverts on everything. What makes the bound meaningful is that the
    /// call goes through the moment the output reaches the floor, and not
    /// before.
    #[test]
    fn a_slippage_floor_is_exactly_the_boundary(
        amount in 100i128..=100_000i128,
        rate in 5_000u32..=15_000u32,
    ) {
        let expected = amount * i128::from(rate) / 10_000;
        prop_assume!(expected > 0);

        // At the floor: accepted.
        {
            let w = World::new(10_000, rate);
            w.mint(&w.usdc, &w.user, amount);
            let entries = vec![
                &w.env,
                DepositEntry {
                    protocol: key_blend(&w.env),
                    amount,
                    output_kind: ValueKind::Position,
                    token_out: w.usdc.clone(),
                    min_out: expected,
                    params: blend_params(&w),
                },
            ];
            let r = FortVaultClient::new(&w.env, &w.vault)
                .try_deposit(&w.user, &entries, &FOREVER);
            prop_assert!(
                r.is_ok(),
                "a venue paying exactly {expected} was refused a floor of {expected}"
            );
            w.assert_nothing_stranded();
        }

        // One unit above the floor: refused, and nothing moved.
        {
            let w = World::new(10_000, rate);
            w.mint(&w.usdc, &w.user, amount);
            let entries = vec![
                &w.env,
                DepositEntry {
                    protocol: key_blend(&w.env),
                    amount,
                    output_kind: ValueKind::Position,
                    token_out: w.usdc.clone(),
                    min_out: expected + 1,
                    params: blend_params(&w),
                },
            ];
            let r = FortVaultClient::new(&w.env, &w.vault)
                .try_deposit(&w.user, &entries, &FOREVER);
            prop_assert!(
                r.is_err(),
                "a venue paying {expected} satisfied a floor of {}",
                expected + 1
            );
            prop_assert_eq!(
                w.balance(&w.usdc, &w.user),
                amount,
                "a refused deposit still moved the user's funds"
            );
            w.assert_nothing_stranded();
        }
    }

    /// Withdrawing everything that was deposited returns it, for any amount —
    /// and leaves nothing behind on the way back out.
    ///
    /// The round trip is where a rounding direction chosen for one leg can be
    /// wrong for the other: deposit rounds the protocol's way, and so must the
    /// redemption.
    #[test]
    fn a_deposit_and_full_withdrawal_round_trips(amount in 2i128..=100_000i128) {
        let w = World::new(10_000, 10_000);
        w.mint(&w.usdc, &w.user, amount);

        let deposit = vec![
            &w.env,
            DepositEntry {
                protocol: key_sep56(&w.env),
                amount,
                output_kind: ValueKind::Token,
                token_out: w.sep56_share.clone(),
                min_out: 1,
                params: sep56_params(&w),
            },
        ];
        let vault = FortVaultClient::new(&w.env, &w.vault);
        vault.deposit(&w.user, &deposit, &FOREVER);

        let shares = w.balance(&w.sep56_share, &w.user);
        prop_assert!(shares > 0, "a deposit of {amount} issued no shares");

        let withdraw = vec![
            &w.env,
            fort_vault::WithdrawEntry {
                protocol: key_sep56(&w.env),
                input_kind: ValueKind::Token,
                token_in: w.sep56_share.clone(),
                amount: shares,
                output_kind: ValueKind::Token,
                token_out: w.usdc.clone(),
                min_out: 1,
                params: sep56_params(&w),
            },
        ];
        vault.withdraw(&w.user, &withdraw, &FOREVER);

        prop_assert_eq!(
            w.balance(&w.usdc, &w.user),
            amount,
            "a round trip at a 1:1 venue did not return the deposit"
        );
        prop_assert_eq!(w.balance(&w.sep56_share, &w.user), 0);
        w.assert_nothing_stranded();
    }
}
