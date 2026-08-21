//! Timelocked WASM upgrade.
//!
//! The EVM audit's one open HIGH finding is that a single key can replace
//! contract code instantly while holding standing user authorization on a
//! lending protocol. Soroban's native upgrade has the same shape, so the fix is
//! the same: route it through [`crate::timelock`] and emit at every stage.
//!
//! An upgrade admin can still replace the contract. The timelock does not remove
//! that power; it bounds it, by guaranteeing observers a fixed window in which
//! to exit. That trade-off belongs in `docs/auth-model.md`, stated plainly.

use soroban_sdk::{BytesN, Env};

use crate::events::{Migrated, UpgradeExecuted, UpgradeQueued};
use crate::{ownership, timelock, ttl, CommonError, CommonKey};

/// Bumped by any change to storage key shapes. Checked by [`migrate`].
pub const STORAGE_VERSION: u32 = 1;

/// Owner-gated. Queues an upgrade to `wasm_hash` through the timelock.
///
/// The WASM hash *is* the action hash, so the timelock's hash check and the
/// upgrade's identity check are the same check. There is no way to queue one
/// artifact and execute another.
pub fn queue_upgrade(env: &Env, wasm_hash: &BytesN<32>) -> Result<(), CommonError> {
    timelock::queue(env, wasm_hash)?;
    let owner = ownership::owner(env)?;
    UpgradeQueued {
        owner,
        wasm_hash: wasm_hash.clone(),
    }
    .publish(env);
    Ok(())
}

/// The complete guard that [`execute_upgrade`] runs before touching the WASM.
///
/// Read-only and separable so the guard is testable without a compiled artifact
/// on disk, and so callers can check readiness without consuming the queue.
pub fn check_upgrade_ready(env: &Env, wasm_hash: &BytesN<32>) -> Result<(), CommonError> {
    timelock::check(env, wasm_hash)
}

/// Owner-gated. Verifies the timelock, then replaces the contract WASM.
///
/// The `update_current_contract_wasm` call takes effect at the end of the
/// current invocation, so the event below is emitted by the old code — which is
/// what makes it observable at all.
pub fn execute_upgrade(env: &Env, wasm_hash: &BytesN<32>) -> Result<(), CommonError> {
    let owner = ownership::owner(env)?;
    owner.require_auth();

    timelock::consume(env, wasm_hash)?;
    UpgradeExecuted {
        owner,
        wasm_hash: wasm_hash.clone(),
    }
    .publish(env);
    env.deployer()
        .update_current_contract_wasm(wasm_hash.clone());
    Ok(())
}

/// Owner-gated. Cancels a queued upgrade.
pub fn cancel_upgrade(env: &Env) -> Result<(), CommonError> {
    timelock::cancel(env)
}

/// Hash of the queued upgrade, if any.
pub fn pending_upgrade(env: &Env) -> Result<BytesN<32>, CommonError> {
    timelock::queued_hash(env)
}

/// Post-upgrade migration hook.
///
/// Idempotent by construction: already being at [`STORAGE_VERSION`] is a
/// success, not an error. A migration that corrupts state when run twice is a
/// migration that will eventually be run twice.
///
/// A stored version *above* [`STORAGE_VERSION`] means this binary is older than
/// the data it was pointed at, and it refuses rather than guessing.
pub fn migrate(env: &Env) -> Result<(), CommonError> {
    let owner = ownership::owner(env)?;
    owner.require_auth();

    let current = storage_version(env);
    if current > STORAGE_VERSION {
        return Err(CommonError::StorageVersionMismatch);
    }
    if current == STORAGE_VERSION {
        return Ok(());
    }

    // Per-version migration steps land here as the layout evolves. There is
    // nothing to move between version 0 and version 1: 0 means "never
    // migrated", and every key in use was introduced at version 1.

    env.storage()
        .instance()
        .set(&CommonKey::FcStorageVersion, &STORAGE_VERSION);
    ttl::extend_instance(env);
    Migrated {
        owner,
        from_version: current,
        to_version: STORAGE_VERSION,
    }
    .publish(env);
    Ok(())
}

/// Storage version currently recorded on-chain. Zero means never migrated.
pub fn storage_version(env: &Env) -> u32 {
    env.storage()
        .instance()
        .get(&CommonKey::FcStorageVersion)
        .unwrap_or(0)
}

/// Test-only: plant a storage version to exercise the mismatch branch.
#[cfg(test)]
pub fn force_storage_version(env: &Env, version: u32) {
    env.storage()
        .instance()
        .set(&CommonKey::FcStorageVersion, &version);
}
