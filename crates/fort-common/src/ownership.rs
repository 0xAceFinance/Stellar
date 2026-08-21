//! Two-step ownership transfer.
//!
//! Single-call ownership transfer is banned across this codebase. A typo in a
//! one-call `transfer_ownership` is unrecoverable; propose/accept makes the
//! incoming owner prove it can sign before it holds anything.
//!
//! Authorization failures do not appear in the return type. `require_auth`
//! traps at the host level, so an unauthorized caller never reaches a `Result`.

use soroban_sdk::{Address, Env};

use crate::events::{OwnerAccepted, OwnerInitialized, OwnerProposalCancelled, OwnerProposed};
use crate::{ttl, CommonError, CommonKey};

/// Sets the initial owner. Fails with [`CommonError::AlreadyInitialized`] if an
/// owner is already stored, so this can never be re-run to seize the contract.
pub fn initialize_owner(env: &Env, owner: &Address) -> Result<(), CommonError> {
    if env.storage().instance().has(&CommonKey::FcOwner) {
        return Err(CommonError::AlreadyInitialized);
    }
    env.storage().instance().set(&CommonKey::FcOwner, owner);
    ttl::extend_instance(env);
    OwnerInitialized {
        owner: owner.clone(),
    }
    .publish(env);
    Ok(())
}

/// Returns the current owner.
pub fn owner(env: &Env) -> Result<Address, CommonError> {
    env.storage()
        .instance()
        .get(&CommonKey::FcOwner)
        .ok_or(CommonError::NotInitialized)
}

/// Requires that the current owner authorized this invocation.
///
/// Returns [`CommonError::NotInitialized`] when no owner is set. When an owner
/// is set but has not authorized, `require_auth` traps and this never returns.
pub fn require_owner(env: &Env) -> Result<(), CommonError> {
    owner(env)?.require_auth();
    Ok(())
}

/// Step 1, owner-gated. Records `new_owner` as pending and emits an event.
///
/// A second proposal replaces the first, which is the cancel-and-repropose path
/// collapsed into one call.
pub fn propose_owner(env: &Env, new_owner: &Address) -> Result<(), CommonError> {
    let current = owner(env)?;
    current.require_auth();

    if *new_owner == current {
        return Err(CommonError::InvalidAddress);
    }

    env.storage()
        .instance()
        .set(&CommonKey::FcPendingOwner, new_owner);
    ttl::extend_instance(env);
    OwnerProposed {
        owner: current,
        proposed: new_owner.clone(),
    }
    .publish(env);
    Ok(())
}

/// Step 2. Callable only by the pending owner, whose auth is required.
pub fn accept_owner(env: &Env) -> Result<(), CommonError> {
    let pending = pending_owner(env)?;
    pending.require_auth();

    let previous = owner(env)?;

    env.storage().instance().set(&CommonKey::FcOwner, &pending);
    env.storage().instance().remove(&CommonKey::FcPendingOwner);
    ttl::extend_instance(env);
    OwnerAccepted {
        owner: pending.clone(),
        previous: previous.clone(),
    }
    .publish(env);
    Ok(())
}

/// Owner-gated. Clears a pending proposal without transferring.
pub fn cancel_proposal(env: &Env) -> Result<(), CommonError> {
    let current = owner(env)?;
    current.require_auth();

    let pending = pending_owner(env)?;
    env.storage().instance().remove(&CommonKey::FcPendingOwner);
    ttl::extend_instance(env);
    OwnerProposalCancelled {
        owner: current,
        cancelled: pending,
    }
    .publish(env);
    Ok(())
}

/// Returns the pending owner, or [`CommonError::NoPendingOwner`].
pub fn pending_owner(env: &Env) -> Result<Address, CommonError> {
    env.storage()
        .instance()
        .get(&CommonKey::FcPendingOwner)
        .ok_or(CommonError::NoPendingOwner)
}
