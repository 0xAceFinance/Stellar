//! Conservation and zero residuals, swept across the input space.
//!
//! # Why this is a deterministic sweep and not a fuzzer
//!
//! Phase 5 asks for a fuzz test over swap amounts and BPS distributions. Whether
//! `soroban_sdk`'s `Arbitrary` derive is available, and behind which feature
//! flag, is on RESEARCH.md's `## UNVERIFIED` list — and the standing rule is that
//! no code is written against that list. So this sweeps the same input space
//! deterministically instead: every case runs on every CI run, and a failure
//! names the exact inputs rather than a seed.
//!
//! A property-based harness is a Phase 9 deliverable and is tracked there. This
//! is not a substitute for one; it is the part that can be written honestly now.
//!
//! # The two properties
//!
//! 1. **Conservation.** What the destinations received sums to exactly the net,
//!    and the net plus the fee is exactly what the swap produced. No dust is
//!    created or destroyed anywhere in the chain (I12).
//! 2. **Zero residuals.** The router holds nothing of any token it touched when
//!    the call returns (I1), and the user keeps nothing of the input (I4).

use super::*;

/// Amounts chosen to exercise rounding: primes, powers of ten, values just off a
/// clean division, and the smallest amount that can be split at all.
const AMOUNTS: [i128; 12] = [
    2, 3, 7, 99, 100, 101, 997, 1_000, 1_001, 9_999, 10_000, 1_000_003,
];

/// Distributions summing to exactly 10000, including maximally uneven ones where
/// the remainder is largest.
const SPLITS: [(u32, u32); 9] = [
    (5_000, 5_000),
    (1, 9_999),
    (9_999, 1),
    (3_333, 6_667),
    (6_667, 3_333),
    (2_500, 7_500),
    (1_234, 8_766),
    (7_777, 2_223),
    (10, 9_990),
];

/// Fee levels, including zero and the cap.
const FEES: [u32; 3] = [0, 37, crate::MAX_FEE_BPS];

#[test]
fn value_is_conserved_and_nothing_is_stranded() {
    for fee_bps in FEES {
        for amount in AMOUNTS {
            for (bps_a, bps_b) in SPLITS {
                check(amount, bps_a, bps_b, fee_bps);
            }
        }
    }
}

fn check(amount: i128, bps_a: u32, bps_b: u32, fee_bps: u32) {
    let f = Fixture::new(10_000); // swap is 1:1 so `swapped == amount`
    let a = f.add_sep56(p_alpha(), 10_000);
    let b = f.add_sep56(p_beta(), 10_000);
    f.fund_user(amount);

    if fee_bps > 0 {
        f.client.queue_fee_change(&fee_bps);
        f.env.ledger().with_mut(|l| l.timestamp += 60 * 60 * 24);
        f.client.execute_fee_change();
    }

    let entries = vec![
        &f.env,
        sep56_entry(p_alpha(), bps_a, &a, 0),
        sep56_entry(p_beta(), bps_b, &b, 0),
    ];
    let ctx = (amount, bps_a, bps_b, fee_bps);
    let outcome =
        f.client
            .try_swap_and_split(&f.user, &f.xlm, &amount, &leg(&f, 0), &entries, &FOREVER);

    // A leg whose share of the split floors to zero has nothing to deposit, and
    // a real adapter refuses a non-positive amount rather than reporting a
    // zero-value success. That is a legitimate outcome of these inputs, not a
    // gap in the sweep: the properties below still have to hold, so the check
    // splits on the outcome rather than assuming one.
    let Ok(Ok(net)) = outcome else {
        assert_eq!(
            f.xlm_balance(&f.user),
            amount,
            "a refused call must leave the user whole; case {ctx:?}"
        );
        assert_eq!(
            f.usdc_balance(&f.fee_recipient),
            0,
            "a refused call must not take a fee; case {ctx:?}"
        );
        assert_no_residuals(&f, &a, &b, ctx);
        return;
    };

    // --- property 1: conservation ----------------------------------------
    let fee = f.usdc_balance(&f.fee_recipient);
    assert_eq!(
        net + fee,
        amount,
        "net + fee must equal what the swap produced; case {ctx:?}"
    );

    let got_a = a.shares(&f.user);
    let got_b = b.shares(&f.user);
    assert_eq!(
        got_a + got_b,
        net,
        "the split must sum to the net exactly; case {ctx:?}"
    );

    // The remainder lands on the last entry, never on the first, and never
    // vanishes. `bps_of` rounds down, so the first part is the floor.
    let expected_a = amount_of(net, bps_a);
    assert_eq!(
        got_a, expected_a,
        "first part must round down; case {ctx:?}"
    );
    assert_eq!(
        got_b,
        net - expected_a,
        "the last entry absorbs the remainder; case {ctx:?}"
    );
    assert!(got_b >= 0, "no part may be negative; case {ctx:?}");

    // --- property 2: zero residuals --------------------------------------
    assert_no_residuals(&f, &a, &b, ctx);
    assert_eq!(
        f.xlm_balance(&f.user),
        0,
        "the whole input must be consumed or refunded; case {ctx:?}"
    );
}

/// I1 and I4 over every contract in the chain — the router and all three
/// adapters — in every token the call touched.
fn assert_no_residuals(f: &Fixture, a: &Venue, b: &Venue, ctx: (i128, u32, u32, u32)) {
    assert_eq!(f.usdc_balance(&f.router), 0, "base residual; case {ctx:?}");
    assert_eq!(f.xlm_balance(&f.router), 0, "input residual; case {ctx:?}");
    assert_eq!(a.shares(&f.router), 0, "output residual a; case {ctx:?}");
    assert_eq!(b.shares(&f.router), 0, "output residual b; case {ctx:?}");
    for (label, adapter) in [
        ("a", &a.adapter),
        ("b", &b.adapter),
        ("swap", &f.swap_adapter),
    ] {
        assert_eq!(
            f.usdc_balance(adapter),
            0,
            "{label} adapter kept the base asset; case {ctx:?}"
        );
        assert_eq!(
            f.xlm_balance(adapter),
            0,
            "{label} adapter kept the input; case {ctx:?}"
        );
    }
}

/// `value * bps / 10_000`, rounding down — mirrors `fort_common::math::bps_of`.
fn amount_of(value: i128, bps: u32) -> i128 {
    value * i128::from(bps) / 10_000
}
