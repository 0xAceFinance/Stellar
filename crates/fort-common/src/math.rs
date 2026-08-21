//! Checked arithmetic and basis-point helpers.
//!
//! `overflow-checks = true` is set in the release profile, so a plain `+` traps
//! rather than wraps. These helpers exist anyway, because a trap is an untyped
//! panic a caller cannot distinguish from any other failure. Every arithmetic
//! path returns a typed error instead.

use soroban_sdk::{Env, Vec};

use crate::CommonError;

/// Basis-point denominator.
pub const BPS_DENOMINATOR: u32 = 10_000;

/// `value * bps / 10_000`, rounding **down**.
///
/// Rounding direction is a security property, not a style choice: down means the
/// protocol never hands out more than the arithmetic justifies.
pub fn bps_of(value: i128, bps: u32) -> Result<i128, CommonError> {
    if value < 0 {
        return Err(CommonError::NegativeAmount);
    }
    if bps > BPS_DENOMINATOR {
        return Err(CommonError::BpsOutOfRange);
    }
    let scaled = value
        .checked_mul(i128::from(bps))
        .ok_or(CommonError::MathOverflow)?;
    Ok(scaled / i128::from(BPS_DENOMINATOR))
}

/// Asserts a set of basis-point values sums to exactly [`BPS_DENOMINATOR`].
pub fn require_bps_sum(bps_parts: &Vec<u32>) -> Result<(), CommonError> {
    if bps_parts.is_empty() {
        return Err(CommonError::EmptyInput);
    }
    let mut sum: u32 = 0;
    for bps in bps_parts.iter() {
        if bps > BPS_DENOMINATOR {
            return Err(CommonError::BpsOutOfRange);
        }
        sum = sum.checked_add(bps).ok_or(CommonError::MathOverflow)?;
    }
    if sum != BPS_DENOMINATOR {
        return Err(CommonError::BpsSumMismatch);
    }
    Ok(())
}

/// Splits `total` across `bps_parts`, assigning the remainder to the **last**
/// entry so the parts sum to `total` exactly.
///
/// Invariant I12. Rounding each part independently leaves dust behind; the last
/// entry absorbing the remainder is what makes the sum exact.
///
/// The last part is computed as `total - sum(others)` rather than from its own
/// basis points. Since every other part rounds down, `sum(others) <= total`, so
/// the remainder is always non-negative — the property test asserts this across
/// the input space rather than trusting the argument.
pub fn split_with_remainder_to_last(
    env: &Env,
    total: i128,
    bps_parts: &Vec<u32>,
) -> Result<Vec<i128>, CommonError> {
    if total < 0 {
        return Err(CommonError::NegativeAmount);
    }
    require_bps_sum(bps_parts)?;

    let n = bps_parts.len();
    let mut parts = Vec::new(env);
    let mut assigned: i128 = 0;

    for i in 0..n.saturating_sub(1) {
        let bps = bps_parts.get(i).ok_or(CommonError::EmptyInput)?;
        let part = bps_of(total, bps)?;
        assigned = assigned
            .checked_add(part)
            .ok_or(CommonError::MathOverflow)?;
        parts.push_back(part);
    }

    let last = total
        .checked_sub(assigned)
        .ok_or(CommonError::MathUnderflow)?;
    parts.push_back(last);

    Ok(parts)
}

/// Splits `total` in proportion to `weights`, assigning the remainder to the
/// **last** entry so the parts sum to `total` exactly.
///
/// The weight-based sibling of [`split_with_remainder_to_last`]. The vault needs
/// this one: its deposit entries carry amounts, and after a fee is taken off the
/// top the net has to be redistributed in the original proportions. Converting
/// amounts to basis points first would round twice and lose precision.
///
/// Weights must be non-negative and sum to more than zero. A zero weight yields
/// a zero part, which is legitimate.
///
/// Same I12 guarantee: `sum(parts) == total`, exactly, and no part is negative.
pub fn split_by_weights(
    env: &Env,
    total: i128,
    weights: &Vec<i128>,
) -> Result<Vec<i128>, CommonError> {
    if total < 0 {
        return Err(CommonError::NegativeAmount);
    }
    if weights.is_empty() {
        return Err(CommonError::EmptyInput);
    }

    let mut weight_sum: i128 = 0;
    for w in weights.iter() {
        if w < 0 {
            return Err(CommonError::NegativeAmount);
        }
        weight_sum = weight_sum.checked_add(w).ok_or(CommonError::MathOverflow)?;
    }
    if weight_sum == 0 {
        return Err(CommonError::NonPositiveAmount);
    }

    let n = weights.len();
    let mut parts = Vec::new(env);
    let mut assigned: i128 = 0;

    for i in 0..n.saturating_sub(1) {
        let w = weights.get(i).ok_or(CommonError::EmptyInput)?;
        // total * w / weight_sum, rounding down.
        let scaled = total.checked_mul(w).ok_or(CommonError::MathOverflow)?;
        let part = scaled / weight_sum;
        assigned = assigned
            .checked_add(part)
            .ok_or(CommonError::MathOverflow)?;
        parts.push_back(part);
    }

    let last = total
        .checked_sub(assigned)
        .ok_or(CommonError::MathUnderflow)?;
    parts.push_back(last);

    Ok(parts)
}

/// Checked addition with a typed error.
pub fn add(a: i128, b: i128) -> Result<i128, CommonError> {
    a.checked_add(b).ok_or(CommonError::MathOverflow)
}

/// Checked subtraction with a typed error.
pub fn sub(a: i128, b: i128) -> Result<i128, CommonError> {
    a.checked_sub(b).ok_or(CommonError::MathUnderflow)
}

/// Checked multiplication with a typed error.
pub fn mul(a: i128, b: i128) -> Result<i128, CommonError> {
    a.checked_mul(b).ok_or(CommonError::MathOverflow)
}

/// Checked division with a typed error on a zero divisor.
pub fn div(a: i128, b: i128) -> Result<i128, CommonError> {
    if b == 0 {
        return Err(CommonError::DivideByZero);
    }
    a.checked_div(b).ok_or(CommonError::MathOverflow)
}

/// Rejects zero and negative amounts.
pub fn require_positive(amount: i128) -> Result<i128, CommonError> {
    if amount <= 0 {
        return Err(CommonError::NonPositiveAmount);
    }
    Ok(amount)
}

/// `i128` to `u128`, rejecting negatives.
///
/// Aquarius and Allbridge take `u128` while the token interface and the rest of
/// FORTRESS use `i128` (RESEARCH.md §6.3, §6.4). An unchecked `as` cast at that
/// boundary turns a negative into an enormous positive, silently. Both
/// directions go through these functions, always.
pub fn i128_to_u128(value: i128) -> Result<u128, CommonError> {
    if value < 0 {
        return Err(CommonError::IntegerConversion);
    }
    Ok(value as u128)
}

/// `u128` to `i128`, rejecting values above `i128::MAX`.
pub fn u128_to_i128(value: u128) -> Result<i128, CommonError> {
    if value > i128::MAX as u128 {
        return Err(CommonError::IntegerConversion);
    }
    Ok(value as i128)
}
