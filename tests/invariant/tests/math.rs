//! I12 and the arithmetic underneath it, swept densely.
//!
//! Every test here is pure `fort-common` against a bare `Env`, so a case costs
//! almost nothing and the sweeps can be large. A failure reports its case index;
//! re-running reproduces it exactly.

use fort_common::math;
use fort_invariant::checks::{
    bps_is_bounded, bps_is_monotonic, split_is_exact, split_rejects_bad_weights, REAL_BPS,
    REAL_SPLIT,
};
use fort_invariant::Lcg;
use soroban_sdk::{Env, Vec};

/// Cases per sweep. Large enough to walk the interesting corners, small enough
/// that the whole tier stays under a second.
const CASES: u32 = 5_000;

fn to_vec(env: &Env, parts: &[u32]) -> Vec<u32> {
    let mut v = Vec::new(env);
    for p in parts {
        v.push_back(*p);
    }
    v
}

#[test]
fn i12_a_split_sums_to_exactly_its_total() {
    // The invariant itself, and the non-negativity and shape claims alongside
    // it. Defined once in `checks` so `tests/mutants.rs` can run the same check
    // against deliberately broken implementations and prove it has teeth.
    split_is_exact(REAL_SPLIT, CASES, 1).unwrap();
}

#[test]
fn i12_a_zero_weight_receives_exactly_zero() {
    // A zero-bps entry must not pick up the remainder by accident, and must not
    // be silently dropped either.
    let env = Env::default();
    let mut rng = Lcg::new(3);

    for case in 0..1_000 {
        let total = rng.amount();
        // Two real weights and a zero, with the zero never last so the
        // remainder cannot legitimately land on it.
        let parts = [0u32, 3_333, 6_667];
        let split = math::split_with_remainder_to_last(&env, total, &to_vec(&env, &parts)).unwrap();

        assert_eq!(split.get(0).unwrap(), 0, "case {case}: total={total}");
        let sum: i128 = split.iter().sum();
        assert_eq!(sum, total, "case {case}");
    }
}

#[test]
fn a_split_that_does_not_sum_to_ten_thousand_is_always_refused() {
    // The precondition. If this silently accepted, I12 would hold on paper while
    // the money went somewhere else.
    split_rejects_bad_weights(REAL_SPLIT, CASES, 4).unwrap();
}

#[test]
fn bps_of_never_exceeds_its_input_and_rounds_down() {
    // Bounded by its input, exact at both endpoints, and — the property that
    // took a surviving mutant to find — always the FLOOR, never a rounding-up
    // scheme that pays out more than the arithmetic justifies.
    bps_is_bounded(REAL_BPS, CASES, 5).unwrap();
}

#[test]
fn bps_of_is_monotonic_in_its_weight() {
    // More basis points never gives less. A rounding scheme that broke this
    // would let a smaller share pay more than a larger one.
    bps_is_monotonic(REAL_BPS, CASES, 6).unwrap();
}

#[test]
fn a_negative_total_is_always_refused() {
    let env = Env::default();
    let mut rng = Lcg::new(7);

    for case in 0..1_000 {
        let total = -rng.amount();
        let n = rng.range(1, 5);
        let parts = rng.bps_split(n);
        let res = math::split_with_remainder_to_last(&env, total, &to_vec(&env, &parts));
        assert!(res.is_err(), "case {case}: accepted total={total}");
    }
}

#[test]
fn checked_arithmetic_never_wraps() {
    // `overflow-checks = true` makes a bare `+` trap in release, but a trap is
    // an untyped panic a caller cannot distinguish. These return typed errors,
    // and the property is that they never return a *wrong answer*.
    let mut rng = Lcg::new(8);

    for case in 0..CASES {
        let a = rng.amount();
        let b = rng.amount();

        if let Ok(sum) = math::add(a, b) {
            assert!(sum >= a, "case {case}: {a} + {b} = {sum} went backwards");
        }
        if let Ok(diff) = math::sub(a, b) {
            assert!(diff <= a, "case {case}: {a} - {b} = {diff} grew");
        }
        if let Ok(product) = math::mul(a, b) {
            if a > 0 && b > 0 {
                assert!(product >= a, "case {case}: {a} * {b} = {product} shrank");
            }
        }
    }
}
