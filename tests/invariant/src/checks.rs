//! Property checkers, parameterised over the implementation under test.
//!
//! # Why these return `Result` instead of asserting
//!
//! A property test that never fails is indistinguishable from a property test
//! that cannot fail. The I12 generator is the case in point: it builds splits
//! from sorted cut-points, so the weights sum to 10_000 *structurally*. Had it
//! instead derived the last weight as `10_000 - sum(others)`, the "sums to
//! exactly its total" property would have been guaranteed by the generator
//! rather than tested — a green test proving nothing, in the tier whose whole
//! job is catching that.
//!
//! The countermeasure is to make the checkers reusable and non-panicking, so the
//! same check can be run two ways:
//!
//! - against the real implementation, where it **must pass**;
//! - against a deliberately broken one, where it **must fail**.
//!
//! `tests/mutants.rs` does the second. A checker that cannot kill its mutants is
//! a checker with no teeth, and now that is itself a test failure.

use fort_common::{math, CommonError};
use soroban_sdk::{Env, Vec};

use crate::Lcg;

/// The shape of `math::split_with_remainder_to_last`, so a mutant can stand in.
pub type SplitFn = fn(&Env, i128, &Vec<u32>) -> Result<Vec<i128>, CommonError>;

/// The shape of `math::bps_of`.
pub type BpsFn = fn(i128, u32) -> Result<i128, CommonError>;

fn to_vec(env: &Env, parts: &[u32]) -> Vec<u32> {
    let mut v = Vec::new(env);
    for p in parts {
        v.push_back(*p);
    }
    v
}

/// I12: a split sums to exactly its total, keeps every part non-negative, and
/// returns one part per weight.
pub fn split_is_exact(split: SplitFn, cases: u32, seed: u64) -> Result<(), alloc::string::String> {
    use alloc::format;
    let env = Env::default();
    let mut rng = Lcg::new(seed);

    for case in 0..cases {
        // Same reasoning as `bps_is_bounded`: the interesting totals are the
        // ones a uniform draw almost never produces.
        let total = match case {
            0 => 0,
            1 => 1,
            2 => 2,
            3 => i128::MAX / 10_000,
            _ => rng.amount(),
        };
        let n = rng.range(1, 8);
        let parts = rng.bps_split(n);

        let out = match split(&env, total, &to_vec(&env, &parts)) {
            Ok(out) => out,
            Err(e) => {
                return Err(format!(
                    "case {case}: total={total} parts={parts:?} refused a valid split: {e:?}"
                ))
            }
        };

        if out.len() != n {
            return Err(format!(
                "case {case}: expected {n} parts, got {}",
                out.len()
            ));
        }
        let mut sum: i128 = 0;
        for (i, part) in out.iter().enumerate() {
            if part < 0 {
                return Err(format!("case {case}: part {i} is negative ({part})"));
            }
            sum += part;
        }
        if sum != total {
            return Err(format!(
                "case {case}: parts sum to {sum}, not {total} — parts={parts:?}"
            ));
        }
    }
    Ok(())
}

/// The precondition: weights that do not sum to 10_000 must always be refused.
pub fn split_rejects_bad_weights(
    split: SplitFn,
    cases: u32,
    seed: u64,
) -> Result<(), alloc::string::String> {
    use alloc::format;
    let env = Env::default();
    let mut rng = Lcg::new(seed);

    for case in 0..cases {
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
        if sum == 10_000 {
            continue;
        }

        if split(&env, rng.amount(), &to_vec(&env, &parts)).is_ok() {
            return Err(format!(
                "case {case}: accepted weights summing to {sum}: {parts:?}"
            ));
        }
    }
    Ok(())
}

/// A fraction of a value is never larger than the value, and the endpoints are
/// exact.
pub fn bps_is_bounded(bps: BpsFn, cases: u32, seed: u64) -> Result<(), alloc::string::String> {
    use alloc::format;
    let mut rng = Lcg::new(seed);

    for case in 0..cases {
        // Boundary coverage is forced, not left to chance.
        //
        // A uniform draw over 0..=10_000 hits an endpoint about once in ten
        // thousand cases, so a bug that only shows at 0% or 100% survives a
        // sweep of any realistic size. `bps_rounds_up` did exactly that until
        // these four cases were pinned — see `tests/mutants.rs`.
        let value = match case {
            0..=3 => 0,
            4..=7 => 1,
            _ => rng.amount(),
        };
        let weight = match case % 4 {
            0 => 0,
            1 => 10_000,
            2 => 1,
            _ if case < 12 => 9_999,
            _ => rng.below(10_001),
        };

        match bps(value, weight) {
            Ok(part) => {
                if part < 0 {
                    return Err(format!("case {case}: negative part {part}"));
                }
                if part > value {
                    return Err(format!(
                        "case {case}: {weight}bps of {value} gave {part}, larger than the input"
                    ));
                }
                if weight == 10_000 && part != value {
                    return Err(format!("case {case}: 100% of {value} gave {part}"));
                }
                if weight == 0 && part != 0 {
                    return Err(format!("case {case}: 0% of {value} gave {part}"));
                }
                // The rounding direction itself, stated as arithmetic rather
                // than inferred from the endpoints. `part` must be the FLOOR of
                // `value * weight / 10_000`: rounding down is a security
                // property — the protocol never hands out more than the
                // arithmetic justifies — so a check that only looked at the
                // endpoints would miss a scheme that rounds up in the middle.
                //
                // Skipped where the exact product cannot be represented; the
                // overflow guard is a separate property.
                if let Some(exact) = value.checked_mul(i128::from(weight)) {
                    let scaled = part.checked_mul(10_000);
                    match scaled {
                        Some(scaled) if scaled > exact => {
                            return Err(format!(
                                "case {case}: {weight}bps of {value} gave {part}, \
                                 which is above the floor"
                            ))
                        }
                        Some(scaled) if exact - scaled >= 10_000 => {
                            return Err(format!(
                                "case {case}: {weight}bps of {value} gave {part}, \
                                 more than one unit below the floor"
                            ))
                        }
                        _ => {}
                    }
                }
            }
            Err(CommonError::MathOverflow) => {}
            Err(e) => return Err(format!("case {case}: unexpected error {e:?}")),
        }
    }
    Ok(())
}

/// More basis points never gives less.
pub fn bps_is_monotonic(bps: BpsFn, cases: u32, seed: u64) -> Result<(), alloc::string::String> {
    use alloc::format;
    let mut rng = Lcg::new(seed);

    for case in 0..cases {
        // Bounded so `value * 10_000` cannot overflow — monotonicity is a claim
        // about the arithmetic, not about the overflow guard.
        let value = i128::from(rng.range(0, 1_000_000));
        let a = rng.below(10_001);
        let b = rng.below(10_001);
        let (low, high) = if a <= b { (a, b) } else { (b, a) };

        let part_low = bps(value, low).map_err(|e| format!("case {case}: {e:?}"))?;
        let part_high = bps(value, high).map_err(|e| format!("case {case}: {e:?}"))?;
        if part_low > part_high {
            return Err(format!(
                "case {case}: {low}bps of {value} = {part_low} exceeds {high}bps = {part_high}"
            ));
        }
    }
    Ok(())
}

/// The real implementations, named so `mutants.rs` can sit them beside the
/// broken ones.
pub const REAL_SPLIT: SplitFn = math::split_with_remainder_to_last;
pub const REAL_BPS: BpsFn = math::bps_of;
