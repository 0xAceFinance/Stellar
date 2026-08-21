//! Emergency pause.
//!
//! Pause halts user entry points only. Admin recovery paths — rescue, ownership
//! transfer, unpause — stay reachable while paused, or the pause becomes the
//! incident.

use soroban_sdk::Env;

use crate::events::{ContractPaused, ContractUnpaused};
use crate::{ownership, ttl, CommonError, CommonKey};

/// Owner-gated. Fails with [`CommonError::Paused`] if already paused.
///
/// A double pause is an error rather than a no-op because during an incident the
/// event log is the record of what happened, and a silent no-op makes that
/// record lie by omission.
pub fn pause(env: &Env) -> Result<(), CommonError> {
    let owner = ownership::owner(env)?;
    owner.require_auth();

    if is_paused(env) {
        return Err(CommonError::Paused);
    }
    env.storage().instance().set(&CommonKey::FcPaused, &true);
    ttl::extend_instance(env);
    ContractPaused { owner }.publish(env);
    Ok(())
}

/// Owner-gated. Fails with [`CommonError::NotPaused`] if not paused.
pub fn unpause(env: &Env) -> Result<(), CommonError> {
    let owner = ownership::owner(env)?;
    owner.require_auth();

    if !is_paused(env) {
        return Err(CommonError::NotPaused);
    }
    env.storage().instance().set(&CommonKey::FcPaused, &false);
    ttl::extend_instance(env);
    ContractUnpaused { owner }.publish(env);
    Ok(())
}

/// Current pause state. Defaults to unpaused when unset.
pub fn is_paused(env: &Env) -> bool {
    env.storage()
        .instance()
        .get(&CommonKey::FcPaused)
        .unwrap_or(false)
}

/// Guard for user entry points.
///
/// Extends the instance on the way through, because this is the one call every
/// user entry point in every contract already makes, and the pause flag it reads
/// lives in instance storage.
///
/// Before this, `extend_instance` was reached only from admin paths — fee
/// changes, ownership, pause, upgrade — so a contract carrying nothing but user
/// traffic let its instance age out after 90 days. Under protocol 23 that is not
/// fatal: the next transaction restores it automatically. It is, however, an
/// extra ledger write and a rent bump charged to whichever **user** happens to
/// arrive first, and the restored instance comes back at the network minimum TTL
/// (~7 days), so the charge recurs weekly for as long as no admin touches the
/// contract. Found by `tests/storage`; asserted there and in
/// `test::pause::the_guard_extends_the_instance`.
pub fn when_not_paused(env: &Env) -> Result<(), CommonError> {
    if is_paused(env) {
        return Err(CommonError::Paused);
    }
    ttl::extend_instance(env);
    Ok(())
}
