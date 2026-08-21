//! `swap_and_split` under generated basis-point distributions — I8 and I12
//! where they actually meet.
//!
//! The vault splits by *weights*; the router splits by *basis points*, over the
//! **output of a swap it has just measured**. That is the harder case, and the
//! one worth generating input for: the amount being split is not a number the
//! caller supplied, it is a balance delta, so a distribution that conserves
//! perfectly in `math.rs` still has to conserve against a figure nobody chose.
//!
//! Two properties, and the second is the one with teeth:
//!
//! 1. **Conservation across the distribution.** Whatever the swap produced,
//!    the split entries between them receive exactly that, with the remainder
//!    on the last entry and nothing left in the router.
//! 2. **The distribution is checked before the swap runs.** A distribution that
//!    cannot sum to 10,000 must be refused with the user's funds untouched —
//!    not discovered after they have already paid for a swap. The source says
//!    this is deliberate ("a distribution that cannot sum correctly should not
//!    cost the user a swap first"); this asserts it for arbitrary broken
//!    distributions rather than one hand-picked pair.

use fort_common::math;
use fort_integration::{key_sep56, key_soroswap, World, FOREVER};
use fort_interfaces::{AdapterParams, SoroswapParams, ValueKind, VaultParams};
use fort_property::{env_config, unmeter};
use fort_swap_router::{FortSwapRouterClient, SplitEntry, SwapLeg};
use proptest::prelude::*;
use soroban_sdk::{vec, Vec};

const CASES: u32 = 40;

fn sep56_params(w: &World) -> AdapterParams {
    AdapterParams::Sep56Vault(VaultParams {
        vault: w.sep56.clone(),
    })
}

fn swap_leg(w: &World, min_out: i128) -> SwapLeg {
    SwapLeg {
        protocol: key_soroswap(&w.env),
        min_out,
        params: AdapterParams::Soroswap(SoroswapParams {
            router: w.router.clone(),
            path: vec![&w.env, w.xlm.clone(), w.usdc.clone()],
            deadline: FOREVER,
        }),
    }
}

/// One split leg into the SEP-56 venue, which issues transferable shares — so
/// what each entry received is readable as a balance rather than inferred.
fn sep56_split(w: &World, bps: u32) -> SplitEntry {
    SplitEntry {
        protocol: key_sep56(&w.env),
        bps,
        output_kind: ValueKind::Token,
        token_out: w.sep56_share.clone(),
        min_out: 1,
        params: sep56_params(w),
    }
}

/// A distribution of `n` parts summing to 10,000, each at least 1,000.
///
/// The floor is not squeamishness about zero parts — it is that a split entry
/// receiving zero cannot satisfy its own `min_out`, so a zero-part
/// distribution tests the router's *rejection* path, which `math.rs` already
/// covers exhaustively and cheaply. Here the interest is in what happens when
/// every leg is live.
fn live_distribution(n: usize) -> impl Strategy<Value = std::vec::Vec<u32>> {
    proptest::collection::vec(1_000u32..=8_000u32, n..=n).prop_map(move |raw| {
        let sum: u32 = raw.iter().sum();
        let mut parts: std::vec::Vec<u32> = raw
            .iter()
            .map(|r| ((u64::from(*r) * 10_000) / u64::from(sum)) as u32)
            .collect();
        // Remainder to the last, exactly as the contract does it.
        let assigned: u32 = parts.iter().take(n - 1).sum();
        let last = parts.len() - 1;
        parts[last] = 10_000 - assigned;
        parts
    })
}

proptest! {
    #![proptest_config(env_config(CASES))]

    /// Whatever the swap produced, the split distributes it exactly.
    #[test]
    fn a_split_distributes_the_whole_swap_output(
        amount_in in 10_000i128..=1_000_000i128,
        swap_rate in 5_000u32..=20_000u32,
        parts_bps in (1usize..=3usize).prop_flat_map(live_distribution),
    ) {
        let w = World::new(swap_rate, 10_000);
        unmeter(&w.env);
        w.mint(&w.xlm, &w.user, amount_in);

        let mut entries = Vec::new(&w.env);
        for bps in &parts_bps {
            entries.push_back(sep56_split(&w, *bps));
        }

        let net = FortSwapRouterClient::new(&w.env, &w.swap_router).swap_and_split(
            &w.user,
            &w.xlm,
            &amount_in,
            &swap_leg(&w, 1),
            &entries,
            &FOREVER,
        );

        // The swap output is the mock's rate applied to the input, and the
        // router splits precisely that — no fee is configured here, so net is
        // the whole of it.
        let expected_out = amount_in * i128::from(swap_rate) / 10_000;
        prop_assert_eq!(net, expected_out, "the router split something other than what it swapped");

        // I12 over the distribution: the venue holds the whole net, and the
        // parts are the contract's own split of it.
        let credited = w.balance(&w.sep56_share, &w.user);
        prop_assert_eq!(
            credited,
            net,
            "the user received {} of a net {}",
            credited,
            net
        );
        let parts = math::split_with_remainder_to_last(
            &w.env,
            net,
            &fort_property::to_vec_u32(&w.env, &parts_bps),
        )
        .unwrap();
        let sum: i128 = parts.iter().sum();
        prop_assert_eq!(sum, net);

        // The input is gone and nothing of it stayed behind.
        prop_assert_eq!(w.balance(&w.xlm, &w.user), 0);
        w.assert_nothing_stranded();
    }

    /// A distribution that does not sum to 10,000 costs the user nothing.
    ///
    /// Generated broken rather than hand-picked: over by one, under by one, and
    /// anything in between.
    #[test]
    fn a_broken_distribution_is_refused_before_the_swap_runs(
        amount_in in 10_000i128..=1_000_000i128,
        parts_bps in (2usize..=3usize).prop_flat_map(live_distribution),
        delta in prop_oneof![Just(-1i64), Just(1i64), 2i64..=900i64],
    ) {
        let mut broken = parts_bps.clone();
        let last = broken.len() - 1;
        let adjusted = i64::from(broken[last]) + delta;
        prop_assume!((0..=10_000).contains(&adjusted));
        broken[last] = adjusted as u32;
        prop_assume!(broken.iter().map(|b| u64::from(*b)).sum::<u64>() != 10_000);

        let w = World::new(10_000, 10_000);
        unmeter(&w.env);
        w.mint(&w.xlm, &w.user, amount_in);

        let mut entries = Vec::new(&w.env);
        for bps in &broken {
            entries.push_back(sep56_split(&w, *bps));
        }

        let r = FortSwapRouterClient::new(&w.env, &w.swap_router).try_swap_and_split(
            &w.user,
            &w.xlm,
            &amount_in,
            &swap_leg(&w, 1),
            &entries,
            &FOREVER,
        );

        prop_assert!(r.is_err(), "a distribution summing to {} was accepted",
            broken.iter().map(|b| u64::from(*b)).sum::<u64>());
        prop_assert_eq!(
            w.balance(&w.xlm, &w.user),
            amount_in,
            "a refused split still cost the user their input"
        );
        prop_assert_eq!(w.balance(&w.sep56_share, &w.user), 0);
        w.assert_nothing_stranded();
    }

    /// I8 on the swap leg: the floor is the boundary, in both directions.
    ///
    /// The router measures the swap by a balance delta rather than trusting the
    /// adapter's report, so this is also a check that the delta and the floor
    /// are compared on the same figure.
    #[test]
    fn the_swap_floor_is_exactly_the_boundary(
        amount_in in 10_000i128..=1_000_000i128,
        swap_rate in 5_000u32..=20_000u32,
    ) {
        let expected_out = amount_in * i128::from(swap_rate) / 10_000;
        prop_assume!(expected_out > 0);

        {
            let w = World::new(swap_rate, 10_000);
            w.mint(&w.xlm, &w.user, amount_in);
            let entries = vec![&w.env, sep56_split(&w, 10_000)];
            let r = FortSwapRouterClient::new(&w.env, &w.swap_router).try_swap_and_split(
                &w.user,
                &w.xlm,
                &amount_in,
                &swap_leg(&w, expected_out),
                &entries,
                &FOREVER,
            );
            prop_assert!(r.is_ok(), "a swap paying exactly {expected_out} was refused that floor");
            w.assert_nothing_stranded();
        }

        {
            let w = World::new(swap_rate, 10_000);
            w.mint(&w.xlm, &w.user, amount_in);
            let entries = vec![&w.env, sep56_split(&w, 10_000)];
            let r = FortSwapRouterClient::new(&w.env, &w.swap_router).try_swap_and_split(
                &w.user,
                &w.xlm,
                &amount_in,
                &swap_leg(&w, expected_out + 1),
                &entries,
                &FOREVER,
            );
            prop_assert!(r.is_err(), "a swap paying {expected_out} satisfied a higher floor");
            prop_assert_eq!(w.balance(&w.xlm, &w.user), amount_in);
            w.assert_nothing_stranded();
        }
    }
}
