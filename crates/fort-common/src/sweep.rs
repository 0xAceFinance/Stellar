//! Residual sweeps.
//!
//! Invariants I1 and I4. The EVM audit found stranded balances wherever an
//! output token never appeared as an input token, so the sweep list was built
//! from the wrong set. The countermeasure is one deduplicating helper that
//! callers hand *every* token they touched, plus a runtime assertion that the
//! contract holds none of them afterwards.
//!
//! The assertion is deliberately a runtime check, not only a test. A sweep that
//! silently misses a token is exactly the bug this exists to prevent, and tests
//! only cover the token sets someone thought to enumerate.

use soroban_sdk::{token::TokenClient, Address, Env, Vec};

use crate::CommonError;

/// Transfers the current contract's entire balance of `token` to `receiver`.
///
/// A zero balance is a no-op, not an error: a strategy that legitimately
/// produced none of some token must not revert at sweep time. Returns the amount
/// swept.
pub fn sweep(env: &Env, token: &Address, receiver: &Address) -> Result<i128, CommonError> {
    let here = env.current_contract_address();
    let balance = TokenClient::new(env, token).balance(&here);

    if balance < 0 {
        // A SEP-41 balance cannot legitimately be negative. Rather than trust
        // it, refuse — a token reporting nonsense is a token to stop touching.
        return Err(CommonError::NegativeAmount);
    }
    if balance > 0 {
        TokenClient::new(env, token).transfer(&here, receiver, &balance);
    }
    Ok(balance)
}

/// Sweeps each token in `tokens`, deduplicating first.
///
/// Deduplication is required because a repeated token would sweep a zero balance
/// on the second pass — harmless, but the balance read is not free against
/// `tx_max_disk_read_entries` (200, RESEARCH.md §2). The returned vector has one
/// entry per *distinct* token, in first-seen order.
pub fn sweep_many(
    env: &Env,
    tokens: &Vec<Address>,
    receiver: &Address,
) -> Result<Vec<i128>, CommonError> {
    let mut seen: Vec<Address> = Vec::new(env);
    let mut swept: Vec<i128> = Vec::new(env);

    for token in tokens.iter() {
        if seen.contains(&token) {
            continue;
        }
        seen.push_back(token.clone());
        swept.push_back(sweep(env, &token, receiver)?);
    }

    Ok(swept)
}

/// Asserts the current contract holds zero of every token in `tokens`.
///
/// Returns [`CommonError::ResidualBalance`] on the first non-zero balance.
pub fn assert_zero_balances(env: &Env, tokens: &Vec<Address>) -> Result<(), CommonError> {
    let here = env.current_contract_address();

    for token in tokens.iter() {
        if TokenClient::new(env, &token).balance(&here) != 0 {
            return Err(CommonError::ResidualBalance);
        }
    }
    Ok(())
}
