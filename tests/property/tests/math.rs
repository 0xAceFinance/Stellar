//! I12 and the basis-point family, as properties over generated input.
//!
//! Every assertion here is about `fort_common::math`, which is the one module
//! every contract's value arithmetic goes through. A defect in it is a defect
//! in the vault, the router, the executor and both flash executors at once.
//!
//! # What each property is defending
//!
//! - **Exact conservation.** `sum(parts) == total`, with no dust left behind
//!   and none conjured. A split that sums to *more* than its input pays out
//!   money the protocol does not have; one that sums to less strands it.
//! - **Floor rounding everywhere but the remainder.** Rounding direction is a
//!   security property (`math.rs` says so): down means the protocol never hands
//!   out more than the arithmetic justifies. Asserted as arithmetic — a part
//!   must satisfy `part * denominator <= value * numerator` — not inferred from
//!   how the function behaves at the endpoints. The endpoint-only version of
//!   this check is exactly what let a round-up mutant survive in the invariant
//!   tier's first mutation run.
//! - **Total order preserved.** More basis points, or more value, never yields
//!   less output.

use fort_common::math;
use fort_property::{amount, bps_parts, math_config, to_vec_i128, to_vec_u32, weights};
use proptest::prelude::*;
use soroban_sdk::Env;

// ------------------------------------------------------------- split_by_weights

proptest! {
    #![proptest_config(math_config())]

    /// I12, the vault's form: parts sum to the input exactly.
    #[test]
    fn split_by_weights_conserves_the_total(
        total in amount(),
        w in (1usize..=6usize).prop_flat_map(weights),
    ) {
        let env = Env::default();
        let parts = math::split_by_weights(&env, total, &to_vec_i128(&env, &w))
            .expect("a positive total and non-negative weights split");

        let sum: i128 = parts.iter().sum();
        prop_assert_eq!(sum, total, "parts {:?} do not sum to {}", w, total);
        prop_assert_eq!(parts.len() as usize, w.len());
    }

    /// No part is negative — including the remainder, which is the one part not
    /// computed from its own weight.
    ///
    /// The module's own doc argues this holds because every other part rounds
    /// down, so `sum(others) <= total`. This is that argument tested rather
    /// than trusted.
    #[test]
    fn split_by_weights_never_produces_a_negative_part(
        total in amount(),
        w in (1usize..=6usize).prop_flat_map(weights),
    ) {
        let env = Env::default();
        let parts = math::split_by_weights(&env, total, &to_vec_i128(&env, &w)).unwrap();
        for (i, p) in parts.iter().enumerate() {
            prop_assert!(p >= 0, "part {i} is negative: {p}");
        }
    }

    /// Every part but the last is the **floor** of its proportional share.
    ///
    /// Stated as integer arithmetic across the whole range, so a round-up in
    /// the middle of the range is caught — an endpoint check would not look
    /// there.
    #[test]
    fn split_by_weights_rounds_every_part_down(
        total in amount(),
        w in (2usize..=6usize).prop_flat_map(weights),
    ) {
        let env = Env::default();
        let parts = math::split_by_weights(&env, total, &to_vec_i128(&env, &w)).unwrap();
        let weight_sum: i128 = w.iter().sum();

        for (i, weight) in w.iter().enumerate().take(w.len() - 1) {
            let part = parts.get(i as u32).unwrap();
            let exact = total.checked_mul(*weight).expect("no overflow in the generated range");
            prop_assert!(
                part * weight_sum <= exact,
                "part {i} = {part} exceeds its exact share {exact}/{weight_sum}"
            );
            prop_assert!(
                (part + 1) * weight_sum > exact,
                "part {i} = {part} is more than one below its exact share"
            );
        }
    }

    /// A zero weight yields a zero part.
    ///
    /// Legal input, and the case a sum-only check cannot see: a split that
    /// silently redistributed zero-weight entries would still conserve the
    /// total while paying the wrong people.
    #[test]
    fn split_by_weights_gives_a_zero_weight_nothing(
        total in amount(),
        w in weights(4),
        zero_at in 0usize..3usize,
    ) {
        let mut w = w;
        w[zero_at] = 0;
        // Keep the vector fundable: the filter in `weights` applies to the
        // generated value, not to this mutation.
        prop_assume!(w.iter().any(|&x| x > 0));

        let env = Env::default();
        let parts = math::split_by_weights(&env, total, &to_vec_i128(&env, &w)).unwrap();
        // The last part carries the remainder, so it is exempt: a zero weight
        // in the last position still receives whatever the others rounded away.
        prop_assume!(zero_at < w.len() - 1);
        prop_assert_eq!(
            parts.get(zero_at as u32).unwrap(),
            0,
            "a zero weight was paid something"
        );
    }

    /// All-zero weights are refused rather than dividing by zero.
    #[test]
    fn split_by_weights_refuses_a_zero_weight_sum(total in amount(), n in 1usize..=6usize) {
        let env = Env::default();
        let zeros = std::vec![0i128; n];
        prop_assert!(math::split_by_weights(&env, total, &to_vec_i128(&env, &zeros)).is_err());
    }

    /// A negative total is refused, in every arity.
    #[test]
    fn split_by_weights_refuses_a_negative_total(
        total in i128::MIN..0i128,
        w in (1usize..=6usize).prop_flat_map(weights),
    ) {
        let env = Env::default();
        prop_assert!(math::split_by_weights(&env, total, &to_vec_i128(&env, &w)).is_err());
    }
}

// ------------------------------------------------- split_with_remainder_to_last

proptest! {
    #![proptest_config(math_config())]

    /// I12, the router's form: a BPS distribution summing to 10,000 splits its
    /// input exactly.
    #[test]
    fn bps_split_conserves_the_total(
        total in amount(),
        parts_bps in (1usize..=6usize).prop_flat_map(bps_parts),
    ) {
        let env = Env::default();
        let parts =
            math::split_with_remainder_to_last(&env, total, &to_vec_u32(&env, &parts_bps))
                .expect("a distribution summing to 10,000 splits");

        let sum: i128 = parts.iter().sum();
        prop_assert_eq!(sum, total);
        prop_assert_eq!(parts.len() as usize, parts_bps.len());
        for p in parts.iter() {
            prop_assert!(p >= 0);
        }
    }

    /// Every part but the last equals `bps_of` its own share — the remainder
    /// goes to the last entry and nowhere else.
    #[test]
    fn bps_split_puts_the_remainder_on_the_last_entry(
        total in amount(),
        parts_bps in (2usize..=6usize).prop_flat_map(bps_parts),
    ) {
        let env = Env::default();
        let parts =
            math::split_with_remainder_to_last(&env, total, &to_vec_u32(&env, &parts_bps))
                .unwrap();

        let mut assigned = 0i128;
        for (i, bps) in parts_bps.iter().enumerate().take(parts_bps.len() - 1) {
            let expected = math::bps_of(total, *bps).unwrap();
            prop_assert_eq!(parts.get(i as u32).unwrap(), expected);
            assigned += expected;
        }
        prop_assert_eq!(parts.get(parts_bps.len() as u32 - 1).unwrap(), total - assigned);
    }

    /// A distribution that does not sum to 10,000 is refused — over **and**
    /// under. Over is the dangerous direction: it pays out more than the input.
    #[test]
    fn bps_split_refuses_a_distribution_that_does_not_sum_to_ten_thousand(
        total in amount(),
        parts_bps in (1usize..=6usize).prop_flat_map(bps_parts),
        delta in prop_oneof![Just(-1i64), Just(1i64), 2i64..=5_000i64],
    ) {
        let mut bad = parts_bps.clone();
        let last = bad.len() - 1;
        let adjusted = i64::from(bad[last]) + delta;
        prop_assume!((0..=10_000).contains(&adjusted));
        bad[last] = adjusted as u32;
        prop_assume!(bad.iter().map(|&b| u64::from(b)).sum::<u64>() != 10_000);

        let env = Env::default();
        prop_assert!(
            math::split_with_remainder_to_last(&env, total, &to_vec_u32(&env, &bad)).is_err(),
            "a distribution summing to {} was accepted",
            bad.iter().map(|&b| u64::from(b)).sum::<u64>()
        );
    }
}

// ---------------------------------------------------------------------- bps_of

proptest! {
    #![proptest_config(math_config())]

    /// `bps_of` never exceeds its input, and never goes negative.
    #[test]
    fn bps_of_is_bounded_by_its_input(value in amount(), bps in 0u32..=10_000u32) {
        let out = math::bps_of(value, bps).unwrap();
        prop_assert!(out >= 0, "bps_of({value}, {bps}) = {out} is negative");
        prop_assert!(out <= value, "bps_of({value}, {bps}) = {out} exceeds its input");
    }

    /// Floor rounding, as arithmetic rather than as endpoint behaviour.
    ///
    /// `out` is the floor iff `out * 10_000 <= value * bps < (out + 1) * 10_000`.
    /// A round-up anywhere in the range fails this, including in the middle
    /// where no endpoint check looks.
    #[test]
    fn bps_of_rounds_down_everywhere(value in amount(), bps in 0u32..=10_000u32) {
        let out = math::bps_of(value, bps).unwrap();
        let exact = value.checked_mul(i128::from(bps)).expect("in range");
        prop_assert!(out * 10_000 <= exact, "bps_of({value}, {bps}) rounded up");
        prop_assert!((out + 1) * 10_000 > exact, "bps_of({value}, {bps}) rounded too far down");
    }

    /// Monotonic in the rate: more basis points is never less value.
    #[test]
    fn bps_of_is_monotonic_in_bps(value in amount(), a in 0u32..=10_000u32, b in 0u32..=10_000u32) {
        let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
        prop_assert!(math::bps_of(value, lo).unwrap() <= math::bps_of(value, hi).unwrap());
    }

    /// Monotonic in the value: more input is never less output.
    #[test]
    fn bps_of_is_monotonic_in_value(a in amount(), b in amount(), bps in 0u32..=10_000u32) {
        let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
        prop_assert!(math::bps_of(lo, bps).unwrap() <= math::bps_of(hi, bps).unwrap());
    }

    /// Out-of-range rates and negative values are typed errors, not saturating
    /// behaviour.
    #[test]
    fn bps_of_refuses_out_of_range_input(value in amount(), over in 10_001u32..=u32::MAX) {
        prop_assert!(math::bps_of(value, over).is_err());
        prop_assert!(math::bps_of(-value, 5_000).is_err());
    }

    /// The two ends are exact, not approximate: 0 bps is nothing and 10,000 bps
    /// is everything. A fee path that lost a unit at full rate would be a
    /// rounding bug nobody notices until it is a balance mismatch.
    #[test]
    fn bps_of_is_exact_at_both_ends(value in amount()) {
        prop_assert_eq!(math::bps_of(value, 0).unwrap(), 0);
        prop_assert_eq!(math::bps_of(value, 10_000).unwrap(), value);
    }
}

// -------------------------------------------------------------- require_bps_sum

proptest! {
    #![proptest_config(math_config())]

    /// Accepts exactly the distributions that sum to 10,000.
    #[test]
    fn require_bps_sum_accepts_only_an_exact_distribution(
        parts_bps in (1usize..=8usize).prop_flat_map(bps_parts),
    ) {
        let env = Env::default();
        prop_assert!(math::require_bps_sum(&to_vec_u32(&env, &parts_bps)).is_ok());
    }

    /// And rejects an empty one, which would otherwise mean "split nothing
    /// across nobody" and reach the split loop with a length of zero.
    #[test]
    fn require_bps_sum_rejects_an_empty_distribution(_unit in Just(())) {
        let env = Env::default();
        prop_assert!(math::require_bps_sum(&to_vec_u32(&env, &[])).is_err());
    }
}
