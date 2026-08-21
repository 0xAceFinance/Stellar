//! The sweep and **stateful invariant** tiers — Phase 9, tiers 6 and 7.
//!
//! # What lives here, and what moved
//!
//! When this crate was written it held the whole of tier 6, on the reasoning
//! that `proptest` was not vendored and adding it would put a network fetch on
//! the critical path of `cargo test`. Tier 6 is now `tests/property`, built on
//! `proptest` pinned to `=1.11.0` — ADR-032 records why, and what the change
//! bought: shrinking, deliberate boundary bias, and generated *structures*
//! rather than generated scalars.
//!
//! What stayed is what a shrinking framework does not do better:
//!
//! - **The LCG sweeps** (`math.rs`, `flows.rs`). A failure is reproducible from
//!   its case index alone, with no seed to record and no
//!   `.proptest-regressions` file to keep in sync.
//! - **The mutation harness** (`mutants.rs`). It needs a check that can be
//!   called twice — once against the real function and once against a
//!   deliberately broken one — which is why the checks in [`checks`] return
//!   `Result` instead of asserting.
//! - **The stateful suites** (`stateful.rs`, `escrow.rs`), which are tier 7 and
//!   the reason this crate is still the right home for the generator: a state
//!   machine is walked, not sampled, and each step's invariant check is what
//!   the tier is about.
//!
//! # What is asserted
//!
//! - **I1** statelessness — no contract holds anything after a user call
//! - **I4** no trapped funds — every residual swept
//! - **I8** slippage bounds — a floor is honoured or the call fails
//! - **I11** registry consistency — the map and the key list agree
//! - **I12** no dust — a split sums to exactly its total
//!
//! and, in the stateful tier, the two that only a *sequence* can break: value
//! is neither created nor destroyed across a run of arbitrary operations by
//! arbitrary actors, and the cross-chain router's escrow accounting equals what
//! it is actually holding after every transition.

extern crate alloc;

pub mod checks;

/// A deterministic linear congruential generator.
///
/// Numerical Recipes' constants. Not cryptographic and not trying to be: this
/// exists to walk an input space in a fixed order, so that case 4_211 is the
/// same case on every machine and every run.
pub struct Lcg(u64);

impl Lcg {
    pub fn new(seed: u64) -> Self {
        // A zero seed would stick at zero for the first draw; offset it.
        Lcg(seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1))
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        self.0
    }

    /// Uniform in `[0, bound)`. `bound == 0` yields 0.
    pub fn below(&mut self, bound: u32) -> u32 {
        if bound == 0 {
            return 0;
        }
        (self.next_u64() >> 16) as u32 % bound
    }

    /// Uniform in `[low, high]`.
    pub fn range(&mut self, low: u32, high: u32) -> u32 {
        debug_assert!(low <= high);
        low + self.below(high - low + 1)
    }

    /// A positive `i128` biased towards small values, with occasional very large
    /// ones — the shape that finds overflow bugs rather than just arithmetic
    /// ones.
    pub fn amount(&mut self) -> i128 {
        let magnitude = self.below(6);
        let base = i128::from(self.range(1, 10_000));
        match magnitude {
            0 => base,
            1 => base * 1_000,
            2 => base * 1_000_000,
            3 => base * 1_000_000_000,
            4 => base * 1_000_000_000_000,
            // Large enough that a careless `value * bps` overflows `i128`.
            _ => base * 1_000_000_000_000_000_000,
        }
    }

    /// A basis-point split of `n` parts summing to **exactly** 10_000.
    ///
    /// Built by drawing `n - 1` cut points and taking the gaps, so the sum is
    /// exact by construction rather than by a corrective final term — otherwise
    /// the generator would be encoding the very property under test.
    pub fn bps_split(&mut self, n: u32) -> alloc::vec::Vec<u32> {
        use alloc::vec;
        use alloc::vec::Vec;
        if n <= 1 {
            return vec![10_000];
        }
        let mut cuts: Vec<u32> = (0..n - 1).map(|_| self.below(10_001)).collect();
        cuts.sort_unstable();

        let mut parts = Vec::with_capacity(n as usize);
        let mut previous = 0;
        for cut in cuts {
            parts.push(cut - previous);
            previous = cut;
        }
        parts.push(10_000 - previous);
        parts
    }
}
