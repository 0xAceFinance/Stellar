//! Generic queue / check / consume / cancel timelock.
//!
//! Mirrors the EVM fee-timelock semantics: a delay bounded by a configurable
//! minimum and maximum, an execution window after which a queued action expires,
//! and at most one pending action at a time.
//!
//! The window matters as much as the delay. Without it a queued action stays
//! executable forever, so a key compromised months later still holds a loaded
//! gun. This module also gates upgrades — see [`crate::upgrade`] — which is the
//! countermeasure to the one HIGH finding still open on the EVM side.

use soroban_sdk::{BytesN, Env};

use crate::events::{ActionCancelled, ActionQueued, DelaySet};
use crate::{ownership, ttl, CommonError, CommonKey, QueuedAction};

/// Ledger close time is 5s (RESEARCH.md §2), so delays are expressed in seconds
/// against `env.ledger().timestamp()` rather than in ledger counts.
pub const MIN_DELAY_SECONDS: u64 = 12 * 60 * 60;
/// Upper bound on a configurable delay: 7 days.
pub const MAX_DELAY_SECONDS: u64 = 7 * 24 * 60 * 60;
/// How long a matured action stays executable before it expires: 48 hours.
pub const EXECUTION_WINDOW_SECONDS: u64 = 48 * 60 * 60;

/// Owner-gated. Queues `action_hash`. Fails with
/// [`CommonError::ActionAlreadyQueued`] if one is already pending.
pub fn queue(env: &Env, action_hash: &BytesN<32>) -> Result<(), CommonError> {
    let owner = ownership::owner(env)?;
    owner.require_auth();

    if env.storage().instance().has(&CommonKey::FcQueued) {
        return Err(CommonError::ActionAlreadyQueued);
    }

    let now = env.ledger().timestamp();
    let ready_at = now
        .checked_add(delay(env))
        .ok_or(CommonError::MathOverflow)?;
    let expires_at = ready_at
        .checked_add(EXECUTION_WINDOW_SECONDS)
        .ok_or(CommonError::MathOverflow)?;

    let action = QueuedAction {
        hash: action_hash.clone(),
        ready_at,
        expires_at,
    };
    env.storage().instance().set(&CommonKey::FcQueued, &action);
    ttl::extend_instance(env);
    ActionQueued {
        owner,
        hash: action.hash.clone(),
        ready_at: action.ready_at,
        expires_at: action.expires_at,
    }
    .publish(env);
    Ok(())
}

/// Validates that `action_hash` is queued and currently executable, **without**
/// clearing it.
///
/// Split out from [`consume`] so a caller can gate on readiness before doing
/// work that must not happen against a stale queue entry, and so a failed check
/// never destroys a legitimately pending action.
pub fn check(env: &Env, action_hash: &BytesN<32>) -> Result<(), CommonError> {
    let action: QueuedAction = env
        .storage()
        .instance()
        .get(&CommonKey::FcQueued)
        .ok_or(CommonError::NoActionQueued)?;

    if action.hash != *action_hash {
        return Err(CommonError::ActionHashMismatch);
    }

    let now = env.ledger().timestamp();
    if now < action.ready_at {
        return Err(CommonError::TimelockNotElapsed);
    }
    if now > action.expires_at {
        return Err(CommonError::TimelockExpired);
    }
    Ok(())
}

/// [`check`], then clear the slot so the action cannot execute twice.
///
/// Nothing is cleared when the check fails, so a wrong-hash attempt cannot be
/// used to wipe a pending action.
pub fn consume(env: &Env, action_hash: &BytesN<32>) -> Result<(), CommonError> {
    check(env, action_hash)?;
    env.storage().instance().remove(&CommonKey::FcQueued);
    ttl::extend_instance(env);
    Ok(())
}

/// Owner-gated. Clears the pending action and emits an event.
pub fn cancel(env: &Env) -> Result<(), CommonError> {
    let owner = ownership::owner(env)?;
    owner.require_auth();

    let action: QueuedAction = env
        .storage()
        .instance()
        .get(&CommonKey::FcQueued)
        .ok_or(CommonError::NoActionQueued)?;

    env.storage().instance().remove(&CommonKey::FcQueued);
    ttl::extend_instance(env);
    ActionCancelled {
        owner,
        hash: action.hash,
    }
    .publish(env);
    Ok(())
}

/// Owner-gated. Rejects values outside
/// [`MIN_DELAY_SECONDS`]..=[`MAX_DELAY_SECONDS`], both inclusive.
///
/// This does **not** affect an action already queued: `ready_at` and
/// `expires_at` are stamped at queue time. Otherwise an owner could queue, then
/// shorten the delay, and execute early — which would make the timelock
/// decorative.
pub fn set_delay(env: &Env, delay_seconds: u64) -> Result<(), CommonError> {
    let owner = ownership::owner(env)?;
    owner.require_auth();

    if !(MIN_DELAY_SECONDS..=MAX_DELAY_SECONDS).contains(&delay_seconds) {
        return Err(CommonError::DelayOutOfBounds);
    }

    env.storage()
        .instance()
        .set(&CommonKey::FcDelay, &delay_seconds);
    ttl::extend_instance(env);
    DelaySet {
        owner,
        delay_seconds,
    }
    .publish(env);
    Ok(())
}

/// Configured delay, defaulting to [`MIN_DELAY_SECONDS`] when unset.
pub fn delay(env: &Env) -> u64 {
    env.storage()
        .instance()
        .get(&CommonKey::FcDelay)
        .unwrap_or(MIN_DELAY_SECONDS)
}

/// Ledger timestamp at which the pending action becomes executable.
pub fn ready_at(env: &Env) -> Result<u64, CommonError> {
    let action: QueuedAction = env
        .storage()
        .instance()
        .get(&CommonKey::FcQueued)
        .ok_or(CommonError::NoActionQueued)?;
    Ok(action.ready_at)
}

/// Hash of the pending action.
pub fn queued_hash(env: &Env) -> Result<BytesN<32>, CommonError> {
    let action: QueuedAction = env
        .storage()
        .instance()
        .get(&CommonKey::FcQueued)
        .ok_or(CommonError::NoActionQueued)?;
    Ok(action.hash)
}
