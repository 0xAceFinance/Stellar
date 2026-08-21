//! The property tier — Phase 9, tier 6.
//!
//! # Why `proptest` and not the SDK's arbitrary support
//!
//! The phase brief says to use the SDK's arbitrary support if it exists and
//! `proptest` otherwise. It exists — `soroban_sdk::testutils::arbitrary` gives
//! every contract type a `Prototype` implementing `arbitrary::Arbitrary` — but
//! it is built for `cargo-fuzz`, whose runner is libFuzzer and whose driver
//! needs a nightly toolchain. This workspace pins stable 1.96.0
//! (`rust-toolchain.toml`, enforced as a CI failure by `rust-version`), so a
//! `cargo-fuzz` target could not be built by the same command that builds
//! everything else, and a suite CI cannot run is a suite that rots.
//!
//! `proptest` runs under plain `cargo test`, shrinks a failing case to a
//! minimal one, and prints the seed to reproduce it. That is the trade, and it
//! is recorded as ADR-032. The `fuzz/` directory stays empty until there is a
//! nightly job to run it from; nothing here pretends to be continuous fuzzing.
//!
//! # How this tier differs from `tests/invariant`
//!
//! `tests/invariant` sweeps with a hand-written LCG at fixed seeds: fast,
//! deterministic, and it proved its worth when a surviving mutant showed a
//! 5,000-case uniform sweep missing an endpoint bug ~9,999 times out of 10,000.
//! That is exactly what this tier adds:
//!
//! - **Shrinking.** A failure arrives as the smallest input that still fails,
//!   not as case #3,712 of a sweep.
//! - **Boundary bias, deliberately.** [`amount`] and [`weights`] mix explicit
//!   endpoint values into the distribution rather than trusting a uniform draw
//!   to land on one.
//! - **Structural generation.** Whole step sequences, split distributions and
//!   registry operation sequences are generated, not just scalars.
//!
//! Neither replaces the other. The LCG sweeps stay because they also drive the
//! mutation harness, which needs a check that can be called twice.

use proptest::prelude::*;
use soroban_sdk::{Env, Vec};

/// Proptest configuration for a pure-arithmetic property.
///
/// Cheap enough to run thousands of cases; the default 256 is left behind
/// deliberately, because the rounding boundaries these properties care about
/// are sparse in the input space.
pub fn math_config() -> ProptestConfig {
    ProptestConfig {
        cases: 2_048,
        ..ProptestConfig::default()
    }
}

/// Proptest configuration for a property that builds an `Env` and eleven
/// contracts per case.
///
/// Those cost ~100× an arithmetic case, so the count is small. Each case still
/// covers a different amount, split and venue rate, and a failure shrinks to
/// the smallest input that reproduces it — which is what makes 32 cases here
/// worth more than 32 cases of a fixed sweep.
pub fn env_config(cases: u32) -> ProptestConfig {
    ProptestConfig {
        cases,
        // An env-backed failure is expensive to re-run and the shrunk case is
        // what gets read, so let it work harder before giving up.
        max_shrink_iters: 512,
        ..ProptestConfig::default()
    }
}

/// A value amount, biased toward the boundaries.
///
/// A uniform draw over a wide range essentially never produces 1, 2, or a value
/// one away from a rounding step, and those are where split and BPS arithmetic
/// breaks. So the endpoints are mixed in explicitly rather than hoped for.
pub fn amount() -> impl Strategy<Value = i128> {
    prop_oneof![
        // The degenerate end, where a split has nothing to divide.
        5 => 1i128..=8i128,
        // Ordinary user amounts, 7 decimals.
        10 => 1i128..=1_000_000_000i128,
        // Large but still far from any overflow — an amount times 10,000 must
        // stay inside i128 for the BPS paths.
        3 => 1_000_000_000i128..=1_000_000_000_000_000i128,
    ]
}

/// An amount small enough to fund and move through the venue mocks without
/// their fixed liquidity running out.
pub fn venue_amount() -> impl Strategy<Value = i128> {
    prop_oneof![
        3 => 1i128..=8i128,
        10 => 1i128..=100_000i128,
    ]
}

/// Split weights: `n` non-negative values, at least one of them positive.
///
/// Zero weights are legal input (`split_by_weights` documents a zero weight
/// yielding a zero part), and they are the case a sum-only check misses — a
/// split that drops zero-weight entries can still sum correctly.
pub fn weights(n: usize) -> impl Strategy<Value = std::vec::Vec<i128>> {
    proptest::collection::vec(
        prop_oneof![
            2 => Just(0i128),
            1 => Just(1i128),
            6 => 1i128..=1_000_000i128,
        ],
        n..=n,
    )
    .prop_filter("at least one positive weight", |w| w.iter().any(|&x| x > 0))
}

/// A basis-point distribution over `n` parts that sums to exactly 10,000.
///
/// Built from sorted cut points rather than by normalising, so a part of 0 and
/// a part of 10,000 both occur naturally — the two ends `require_bps_sum` has
/// to accept and the split has to handle.
pub fn bps_parts(n: usize) -> impl Strategy<Value = std::vec::Vec<u32>> {
    proptest::collection::vec(0u32..=10_000u32, n.saturating_sub(1)).prop_map(move |mut cuts| {
        cuts.sort_unstable();
        let mut parts = std::vec::Vec::with_capacity(n);
        let mut prev = 0u32;
        for c in cuts {
            parts.push(c - prev);
            prev = c;
        }
        parts.push(10_000 - prev);
        parts
    })
}

/// Removes the test host's own metering limit for the rest of this `Env`.
///
/// # Why this is not cheating
///
/// The limit being lifted is the **test host's** CPU/memory budget, and what
/// exhausts it is the host's auth *recorder* — a bookkeeping structure with no
/// on-chain counterpart, which `tests/budget/tests/step_cost.rs` documents
/// hitting `Error(Budget, ExceededLimit)` at six distinct venues. A property
/// that generates three split legs runs into it while the real transaction it
/// models is nowhere near any network limit.
///
/// Resource limits that *do* exist on-chain are asserted in tier 5, per entry
/// point, against committed ceilings. Nothing here is relied on to prove a call
/// fits; this only stops a harness artefact from deciding what the generator is
/// allowed to explore.
pub fn unmeter(env: &Env) {
    let mut budget = env.cost_estimate().budget();
    budget.reset_unlimited();
}

/// A Rust slice into a Soroban `Vec`.
pub fn to_vec_i128(env: &Env, values: &[i128]) -> Vec<i128> {
    let mut out = Vec::new(env);
    for v in values {
        out.push_back(*v);
    }
    out
}

/// A Rust slice into a Soroban `Vec`.
pub fn to_vec_u32(env: &Env, values: &[u32]) -> Vec<u32> {
    let mut out = Vec::new(env);
    for v in values {
        out.push_back(*v);
    }
    out
}
