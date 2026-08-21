//! Deadline checks.
//!
//! Stellar has no public mempool in the EVM sense, but ordering is still by
//! ledger close and a transaction can sit unincluded. Deadlines remain
//! mandatory on every value-converting path.

use soroban_sdk::Env;

use crate::CommonError;

/// Rejects a deadline that has already passed.
///
/// The boundary is inclusive: `deadline == now` is still valid. Ledgers close
/// every 5s, so an exclusive boundary would reject transactions that arrived
/// exactly on time for no benefit.
pub fn require_not_expired(env: &Env, deadline: u64) -> Result<(), CommonError> {
    if deadline < env.ledger().timestamp() {
        return Err(CommonError::DeadlineExpired);
    }
    Ok(())
}
