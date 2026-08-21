//! Do the property checkers have teeth?
//!
//! Every test in `math.rs` is green. That is only evidence of anything if the
//! same checks would go **red** against an implementation that is actually
//! wrong. This file supplies wrong implementations and asserts each one dies.
//!
//! # The failure mode this exists to prevent
//!
//! A generator that guarantees the property it is meant to test. The I12
//! generator builds weights from sorted cut-points, so they sum to 10_000 by
//! construction — if it had instead derived the last weight as
//! `10_000 - sum(others)`, "sums to exactly its total" would have been true of
//! every input by construction, and the test would have passed against a
//! completely broken split. Green, and worthless.
//!
//! There is no way to inspect a test and see that it has this problem. There is
//! a way to demonstrate it does not: break the subject and watch the test
//! notice. Each mutant below is a bug someone could plausibly write.
//!
//! A surviving mutant is a test failure here, which is the point.

extern crate alloc;

use alloc::string::String;
use fort_common::{math, CommonError};
use fort_invariant::checks::{
    bps_is_bounded, bps_is_monotonic, split_is_exact, split_rejects_bad_weights, BpsFn, SplitFn,
    REAL_BPS, REAL_SPLIT,
};
use soroban_sdk::{Env, Vec};

const CASES: u32 = 2_000;

/// Asserts a mutant is caught, and says which one if it is not.
fn must_die(name: &str, outcome: Result<(), String>) {
    assert!(
        outcome.is_err(),
        "MUTANT SURVIVED: `{name}` is a broken implementation and the property \
         check passed against it. The check has no teeth."
    );
}

// ------------------------------------------------------------------ mutants

/// Each part rounds down independently and nobody absorbs the remainder.
///
/// The most natural way to write a split, and exactly the dust bug I12 exists
/// to forbid.
fn split_naive(env: &Env, total: i128, weights: &Vec<u32>) -> Result<Vec<i128>, CommonError> {
    math::require_bps_sum(weights)?;
    let mut out = Vec::new(env);
    for w in weights.iter() {
        out.push_back(math::bps_of(total, w)?);
    }
    Ok(out)
}

/// Rounds the last part *up* to cover the remainder, and then some.
///
/// Sums to more than the total, which is the direction that actually pays out
/// money the protocol does not have.
fn split_overshoot(env: &Env, total: i128, weights: &Vec<u32>) -> Result<Vec<i128>, CommonError> {
    let mut out = split_naive(env, total, weights)?;
    if let Some(last) = out.last() {
        let idx = out.len() - 1;
        out.set(idx, last + 1);
    }
    Ok(out)
}

/// Silently drops a zero-weight entry instead of returning zero for it.
///
/// The sum still matches; the caller's entry list no longer lines up with the
/// result, which is how a downstream loop pairs the wrong amount with the wrong
/// protocol.
fn split_drops_zero_weights(
    env: &Env,
    total: i128,
    weights: &Vec<u32>,
) -> Result<Vec<i128>, CommonError> {
    let full = REAL_SPLIT(env, total, weights)?;
    let mut out = Vec::new(env);
    for (i, part) in full.iter().enumerate() {
        if weights.get(i as u32).unwrap_or(0) == 0 {
            continue;
        }
        out.push_back(part);
    }
    Ok(out)
}

/// Skips the precondition and splits whatever it is given.
fn split_without_precondition(
    env: &Env,
    total: i128,
    weights: &Vec<u32>,
) -> Result<Vec<i128>, CommonError> {
    let mut out = Vec::new(env);
    let mut assigned = 0i128;
    for (i, w) in weights.iter().enumerate() {
        if i as u32 == weights.len() - 1 {
            out.push_back(total - assigned);
        } else {
            let part = math::bps_of(total, w)?;
            assigned += part;
            out.push_back(part);
        }
    }
    Ok(out)
}

/// Rounds up instead of down, so a fraction can exceed the whole.
fn bps_rounds_up(value: i128, bps: u32) -> Result<i128, CommonError> {
    let exact = REAL_BPS(value, bps)?;
    if exact == value {
        Ok(exact)
    } else {
        Ok(exact + 1)
    }
}

/// Inverts the weight, so more basis points gives less.
fn bps_inverted(value: i128, bps: u32) -> Result<i128, CommonError> {
    REAL_BPS(value, 10_000 - bps.min(10_000))
}

// -------------------------------------------------------------------- tests

#[test]
fn the_real_split_survives_every_check() {
    // The control. If this ever fails, the mutants below prove nothing.
    split_is_exact(REAL_SPLIT, CASES, 101).expect("the real split must pass its own checks");
    split_rejects_bad_weights(REAL_SPLIT, CASES, 102)
        .expect("the real split must enforce its precondition");
}

#[test]
fn a_split_that_leaves_dust_is_caught() {
    must_die(
        "split_naive",
        split_is_exact(split_naive as SplitFn, CASES, 101),
    );
}

#[test]
fn a_split_that_pays_out_too_much_is_caught() {
    must_die(
        "split_overshoot",
        split_is_exact(split_overshoot as SplitFn, CASES, 101),
    );
}

#[test]
fn a_split_that_drops_an_entry_is_caught() {
    // The one a sum-only check would miss: the total is right and the shape is
    // wrong. Caught by asserting one part per weight.
    must_die(
        "split_drops_zero_weights",
        split_is_exact(split_drops_zero_weights as SplitFn, CASES, 101),
    );
}

#[test]
fn a_split_that_skips_its_precondition_is_caught() {
    must_die(
        "split_without_precondition",
        split_rejects_bad_weights(split_without_precondition as SplitFn, CASES, 102),
    );
}

#[test]
fn the_real_bps_survives_every_check() {
    bps_is_bounded(REAL_BPS, CASES, 103).expect("bps_of must stay within its input");
    bps_is_monotonic(REAL_BPS, CASES, 104).expect("bps_of must be monotonic");
}

#[test]
fn rounding_a_fraction_up_is_caught() {
    must_die(
        "bps_rounds_up",
        bps_is_bounded(bps_rounds_up as BpsFn, CASES, 103),
    );
}

#[test]
fn a_non_monotonic_weighting_is_caught() {
    must_die(
        "bps_inverted",
        bps_is_monotonic(bps_inverted as BpsFn, CASES, 104),
    );
}

#[test]
fn the_generator_can_produce_weights_that_violate_the_precondition() {
    // The generator's own honesty check. `split_rejects_bad_weights` perturbs a
    // weight and expects a refusal — if the perturbation never actually broke
    // the sum, that test would pass vacuously against anything.
    //
    // Proven by the mutant above: `split_without_precondition` accepts bad
    // weights, and the check kills it. A vacuous generator could not have.
    use fort_invariant::Lcg;
    let mut rng = Lcg::new(102);
    let mut perturbed = 0;

    for _ in 0..500 {
        let n = rng.range(1, 6);
        let mut parts = rng.bps_split(n);
        let idx = rng.below(n) as usize;
        let delta = rng.range(1, 500);
        if parts[idx] >= delta {
            parts[idx] -= delta;
        } else {
            parts[idx] += delta;
        }
        let sum: u32 = parts.iter().sum();
        if sum != 10_000 {
            perturbed += 1;
        }
    }

    assert!(
        perturbed > 400,
        "the perturbation produced only {perturbed}/500 genuinely-invalid weight vectors; \
         `split_rejects_bad_weights` is mostly skipping its cases"
    );
}
