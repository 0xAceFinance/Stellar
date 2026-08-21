use soroban_sdk::{vec, Env, Vec};

use crate::{math, CommonError};

#[test]
fn bps_of_basic_fractions() {
    assert_eq!(math::bps_of(10_000, 10_000), Ok(10_000));
    assert_eq!(math::bps_of(10_000, 5_000), Ok(5_000));
    assert_eq!(math::bps_of(10_000, 1), Ok(1));
    assert_eq!(math::bps_of(10_000, 0), Ok(0));
    assert_eq!(math::bps_of(0, 5_000), Ok(0));
}

/// Rounding direction is a security property. Down means the protocol never
/// hands out more than the arithmetic justifies.
#[test]
fn bps_of_rounds_down() {
    // 1 * 5000 / 10000 = 0.5 -> 0
    assert_eq!(math::bps_of(1, 5_000), Ok(0));
    // 3 * 3333 / 10000 = 0.9999 -> 0
    assert_eq!(math::bps_of(3, 3_333), Ok(0));
    // 7 * 1428 / 10000 = 0.9996 -> 0
    assert_eq!(math::bps_of(7, 1_428), Ok(0));
    // 99 * 5000 / 10000 = 49.5 -> 49
    assert_eq!(math::bps_of(99, 5_000), Ok(49));
}

#[test]
fn bps_of_rejects_out_of_range_bps() {
    assert_eq!(math::bps_of(100, 10_001), Err(CommonError::BpsOutOfRange));
    assert_eq!(math::bps_of(100, u32::MAX), Err(CommonError::BpsOutOfRange));
}

#[test]
fn bps_of_rejects_negative_value() {
    assert_eq!(math::bps_of(-1, 5_000), Err(CommonError::NegativeAmount));
}

#[test]
fn bps_of_overflow_is_typed_not_a_panic() {
    // i128::MAX * 10000 cannot be represented.
    assert_eq!(
        math::bps_of(i128::MAX, 10_000),
        Err(CommonError::MathOverflow)
    );
}

#[test]
fn checked_arithmetic_returns_typed_errors() {
    assert_eq!(math::add(1, 2), Ok(3));
    assert_eq!(math::add(i128::MAX, 1), Err(CommonError::MathOverflow));

    assert_eq!(math::sub(3, 1), Ok(2));
    assert_eq!(math::sub(i128::MIN, 1), Err(CommonError::MathUnderflow));

    assert_eq!(math::mul(3, 4), Ok(12));
    assert_eq!(math::mul(i128::MAX, 2), Err(CommonError::MathOverflow));

    assert_eq!(math::div(12, 4), Ok(3));
    assert_eq!(math::div(1, 0), Err(CommonError::DivideByZero));
}

#[test]
fn require_positive_rejects_zero_and_negative() {
    assert_eq!(math::require_positive(1), Ok(1));
    assert_eq!(
        math::require_positive(0),
        Err(CommonError::NonPositiveAmount)
    );
    assert_eq!(
        math::require_positive(-1),
        Err(CommonError::NonPositiveAmount)
    );
}

/// The Aquarius and Allbridge boundary. An unchecked `as` cast here turns a
/// negative amount into an enormous positive one.
#[test]
fn integer_width_conversions_are_checked() {
    assert_eq!(math::i128_to_u128(0), Ok(0u128));
    assert_eq!(math::i128_to_u128(1), Ok(1u128));
    assert_eq!(math::i128_to_u128(i128::MAX), Ok(i128::MAX as u128));
    assert_eq!(math::i128_to_u128(-1), Err(CommonError::IntegerConversion));

    assert_eq!(math::u128_to_i128(0), Ok(0));
    assert_eq!(math::u128_to_i128(i128::MAX as u128), Ok(i128::MAX));
    assert_eq!(
        math::u128_to_i128(i128::MAX as u128 + 1),
        Err(CommonError::IntegerConversion)
    );
    assert_eq!(
        math::u128_to_i128(u128::MAX),
        Err(CommonError::IntegerConversion)
    );
}

#[test]
fn require_bps_sum_enforces_exactly_ten_thousand() {
    let env = Env::default();

    assert_eq!(math::require_bps_sum(&vec![&env, 10_000u32]), Ok(()));
    assert_eq!(math::require_bps_sum(&vec![&env, 5_000u32, 5_000]), Ok(()));
    assert_eq!(
        math::require_bps_sum(&vec![&env, 3_333u32, 3_333, 3_334]),
        Ok(())
    );

    assert_eq!(
        math::require_bps_sum(&vec![&env, 5_000u32, 4_999]),
        Err(CommonError::BpsSumMismatch)
    );
    assert_eq!(
        math::require_bps_sum(&vec![&env, 5_000u32, 5_001]),
        Err(CommonError::BpsSumMismatch)
    );
    assert_eq!(
        math::require_bps_sum(&Vec::<u32>::new(&env)),
        Err(CommonError::EmptyInput)
    );
}

#[test]
fn split_assigns_remainder_to_last() {
    let env = Env::default();

    // 100 split 3333/3333/3334 -> 33/33/34, sums to 100 exactly.
    let parts =
        math::split_with_remainder_to_last(&env, 100, &vec![&env, 3_333u32, 3_333, 3_334]).unwrap();
    assert_eq!(parts, vec![&env, 33i128, 33, 34]);

    // The pathological case: 1 unit across three ways. First two get nothing,
    // the last gets the whole thing. No dust is created and nothing is lost.
    let parts =
        math::split_with_remainder_to_last(&env, 1, &vec![&env, 3_333u32, 3_333, 3_334]).unwrap();
    assert_eq!(parts, vec![&env, 0i128, 0, 1]);

    // A single entry takes everything.
    let parts = math::split_with_remainder_to_last(&env, 777, &vec![&env, 10_000u32]).unwrap();
    assert_eq!(parts, vec![&env, 777i128]);

    // Zero total is legal and produces zeros.
    let parts = math::split_with_remainder_to_last(&env, 0, &vec![&env, 5_000u32, 5_000]).unwrap();
    assert_eq!(parts, vec![&env, 0i128, 0]);
}

#[test]
fn split_rejects_bad_input() {
    let env = Env::default();

    assert_eq!(
        math::split_with_remainder_to_last(&env, 100, &Vec::<u32>::new(&env)),
        Err(CommonError::EmptyInput)
    );
    assert_eq!(
        math::split_with_remainder_to_last(&env, 100, &vec![&env, 5_000u32, 4_000]),
        Err(CommonError::BpsSumMismatch)
    );
    assert_eq!(
        math::split_with_remainder_to_last(&env, -1, &vec![&env, 10_000u32]),
        Err(CommonError::NegativeAmount)
    );
}

/// Invariant I12, as a property rather than a handful of examples: for any total
/// and any valid split, the parts sum to the total exactly, and none is negative.
#[test]
fn split_conserves_total_exactly_property() {
    let env = Env::default();

    // Deterministic sweep rather than a random one: same coverage, no dependency,
    // and a failure reproduces without a seed.
    let totals: [i128; 12] = [
        0,
        1,
        2,
        3,
        7,
        99,
        100,
        10_001,
        999_999,
        1_000_000_007,
        i128::MAX / 10_000,
        i128::MAX / 10_001,
    ];

    let splits: [&[u32]; 8] = [
        &[10_000],
        &[5_000, 5_000],
        &[3_333, 3_333, 3_334],
        &[1, 9_999],
        &[9_999, 1],
        &[2_500, 2_500, 2_500, 2_500],
        &[1, 1, 1, 9_997],
        &[1_111, 2_222, 3_333, 3_334],
    ];

    for total in totals {
        for split in splits {
            let mut bps = Vec::<u32>::new(&env);
            for b in split {
                bps.push_back(*b);
            }

            let parts = math::split_with_remainder_to_last(&env, total, &bps)
                .expect("valid split must succeed");

            assert_eq!(parts.len(), bps.len(), "one part per entry");

            let mut sum: i128 = 0;
            for p in parts.iter() {
                assert!(
                    p >= 0,
                    "no part may be negative: total={} part={}",
                    total,
                    p
                );
                sum = sum.checked_add(p).expect("sum must not overflow");
            }
            assert_eq!(sum, total, "parts must sum to total exactly (I12)");
        }
    }
}

#[test]
fn split_by_weights_is_proportional_and_exact() {
    let env = Env::default();

    // Equal weights split evenly.
    let parts = math::split_by_weights(&env, 100, &vec![&env, 1i128, 1]).unwrap();
    assert_eq!(parts, vec![&env, 50i128, 50]);

    // Weights need not be normalised; only their ratio matters.
    let parts = math::split_by_weights(&env, 100, &vec![&env, 300i128, 100]).unwrap();
    assert_eq!(parts, vec![&env, 75i128, 25]);

    // The remainder lands on the last entry: 100/3 each rounds to 33, and the
    // final entry absorbs the leftover unit.
    let parts = math::split_by_weights(&env, 100, &vec![&env, 1i128, 1, 1]).unwrap();
    assert_eq!(parts, vec![&env, 33i128, 33, 34]);

    // A zero weight is legitimate and yields nothing.
    let parts = math::split_by_weights(&env, 100, &vec![&env, 0i128, 1]).unwrap();
    assert_eq!(parts, vec![&env, 0i128, 100]);

    // One entry takes everything.
    let parts = math::split_by_weights(&env, 77, &vec![&env, 5i128]).unwrap();
    assert_eq!(parts, vec![&env, 77i128]);
}

#[test]
fn split_by_weights_rejects_bad_input() {
    let env = Env::default();

    assert_eq!(
        math::split_by_weights(&env, 100, &Vec::<i128>::new(&env)),
        Err(CommonError::EmptyInput)
    );
    assert_eq!(
        math::split_by_weights(&env, -1, &vec![&env, 1i128]),
        Err(CommonError::NegativeAmount)
    );
    assert_eq!(
        math::split_by_weights(&env, 100, &vec![&env, -1i128, 2]),
        Err(CommonError::NegativeAmount)
    );
    // All-zero weights have no meaningful proportion.
    assert_eq!(
        math::split_by_weights(&env, 100, &vec![&env, 0i128, 0]),
        Err(CommonError::NonPositiveAmount)
    );
}

/// Invariant I12 for the weight-based split. This is the one the vault's dust
/// test depends on, so it gets the same treatment as its BPS sibling.
#[test]
fn split_by_weights_conserves_total_exactly_property() {
    let env = Env::default();

    let totals: [i128; 10] = [0, 1, 2, 3, 7, 99, 100, 10_001, 999_999, 1_000_000_007];
    let weight_sets: [&[i128]; 8] = [
        &[1],
        &[1, 1],
        &[1, 1, 1],
        &[1, 999_999],
        &[999_999, 1],
        &[0, 1, 0, 1],
        &[7, 11, 13, 17],
        &[1_000_000, 1, 1, 1],
    ];

    for total in totals {
        for ws in weight_sets {
            let mut weights = Vec::<i128>::new(&env);
            for w in ws {
                weights.push_back(*w);
            }

            let parts =
                math::split_by_weights(&env, total, &weights).expect("valid split must succeed");
            assert_eq!(parts.len(), weights.len(), "one part per weight");

            let mut sum: i128 = 0;
            for p in parts.iter() {
                assert!(
                    p >= 0,
                    "no part may be negative: total={} part={}",
                    total,
                    p
                );
                sum = sum.checked_add(p).expect("sum must not overflow");
            }
            assert_eq!(sum, total, "parts must sum to total exactly (I12)");
        }
    }
}
