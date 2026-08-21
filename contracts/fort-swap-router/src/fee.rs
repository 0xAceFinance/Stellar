//! Timelocked deposit fee.
//!
//! Bounds, window and one-pending-action semantics come from
//! `fort_common::timelock`, so the fee inherits the same guarantees as an
//! upgrade rather than reimplementing them.
//!
//! # One pending admin action, of any kind
//!
//! `fort_common::timelock` holds a single queued action, and both the fee and
//! the upgrade path use it. An operator therefore cannot have a fee change and
//! an upgrade pending simultaneously. That is deliberate: a watcher tracking the
//! contract has exactly one thing to look at, and "what is currently pending?"
//! has an unambiguous answer. Cancel one to queue the other.

use fort_common::{math, timelock, ttl, CommonError};
use soroban_sdk::{Address, Bytes, BytesN, Env};

use crate::events::{FeeChangeQueued, FeeChanged, FeeCollected, FeeRecipientChanged};
use crate::storage::SwapKey;
use crate::SwapRouterError;

/// Hard ceiling on the fee: 5%, matching the vault and the EVM build.
pub const MAX_FEE_BPS: u32 = 500;

/// Domain-separates the fee action hash from any other timelocked action, so a
/// queued upgrade can never be consumed by the fee path or vice versa.
const FEE_DOMAIN: &[u8] = b"fort-swap-router:set_fee_bps:";

/// Current fee in basis points. Defaults to zero.
pub fn fee_bps(env: &Env) -> u32 {
    env.storage()
        .instance()
        .get(&SwapKey::FsFeeBps)
        .unwrap_or(0)
}

/// Configured fee recipient.
pub fn fee_recipient(env: &Env) -> Result<Address, SwapRouterError> {
    env.storage()
        .instance()
        .get(&SwapKey::FsFeeRecipient)
        .ok_or(SwapRouterError::NotInitialized)
}

/// Commitment hash for a fee change to `bps`.
fn action_hash(env: &Env, bps: u32) -> BytesN<32> {
    let mut payload = Bytes::from_slice(env, FEE_DOMAIN);
    payload.extend_from_slice(&bps.to_be_bytes());
    env.crypto().sha256(&payload).into()
}

/// Owner-gated. Queues a fee change through the shared timelock.
///
/// The cap is checked here, at queue time, so an out-of-range value never enters
/// the queue and an observer watching the pending action sees only values that
/// could actually be applied.
pub fn queue_fee_change(env: &Env, owner: &Address, new_bps: u32) -> Result<(), SwapRouterError> {
    if new_bps > MAX_FEE_BPS {
        return Err(SwapRouterError::FeeTooHigh);
    }

    timelock::queue(env, &action_hash(env, new_bps)).map_err(super::map_common)?;

    env.storage()
        .instance()
        .set(&SwapKey::FsPendingFeeBps, &new_bps);
    ttl::extend_instance(env);

    FeeChangeQueued {
        owner: owner.clone(),
        current_bps: fee_bps(env),
        pending_bps: new_bps,
    }
    .publish(env);
    Ok(())
}

/// Owner-gated. Applies a matured fee change.
pub fn execute_fee_change(env: &Env, owner: &Address) -> Result<(), SwapRouterError> {
    let pending: u32 = env
        .storage()
        .instance()
        .get(&SwapKey::FsPendingFeeBps)
        .ok_or(SwapRouterError::NoFeeChangeQueued)?;

    // Re-check the cap at execution. The constant could have been lowered by an
    // upgrade between queue and execute, and the queued value must not outlive
    // the rule it was checked against.
    if pending > MAX_FEE_BPS {
        return Err(SwapRouterError::FeeTooHigh);
    }

    timelock::consume(env, &action_hash(env, pending)).map_err(super::map_common)?;

    let previous = fee_bps(env);
    env.storage().instance().set(&SwapKey::FsFeeBps, &pending);
    env.storage().instance().remove(&SwapKey::FsPendingFeeBps);
    ttl::extend_instance(env);

    FeeChanged {
        owner: owner.clone(),
        previous_bps: previous,
        new_bps: pending,
    }
    .publish(env);
    Ok(())
}

/// Owner-gated. Clears a queued fee change.
pub fn cancel_fee_change(env: &Env) -> Result<(), SwapRouterError> {
    if !env.storage().instance().has(&SwapKey::FsPendingFeeBps) {
        return Err(SwapRouterError::NoFeeChangeQueued);
    }
    timelock::cancel(env).map_err(super::map_common)?;
    env.storage().instance().remove(&SwapKey::FsPendingFeeBps);
    ttl::extend_instance(env);
    Ok(())
}

/// Owner-gated. Sets where fees are sent.
///
/// Not timelocked: redirecting fee income cannot touch user funds, and an
/// operator who has lost control of the recipient needs to move faster than a
/// twelve-hour delay allows.
pub fn set_fee_recipient(
    env: &Env,
    owner: &Address,
    recipient: &Address,
) -> Result<(), SwapRouterError> {
    if *recipient == env.current_contract_address() {
        // Sending fees to the router itself would break the zero-residual
        // assertion at the end of every call.
        return Err(super::map_common(CommonError::InvalidAddress));
    }
    env.storage()
        .instance()
        .set(&SwapKey::FsFeeRecipient, recipient);
    ttl::extend_instance(env);

    FeeRecipientChanged {
        owner: owner.clone(),
        recipient: recipient.clone(),
    }
    .publish(env);
    Ok(())
}

/// Computes the fee on `total` and, if non-zero, transfers it and emits.
///
/// Returns the fee taken. Emitting unconditionally-on-nonzero rather than
/// unconditionally keeps the log free of no-op entries while still guaranteeing
/// that no value moves silently.
pub fn collect(
    env: &Env,
    user: &Address,
    base_asset: &Address,
    total: i128,
) -> Result<i128, SwapRouterError> {
    let bps = fee_bps(env);
    if bps == 0 {
        return Ok(0);
    }

    let fee = math::bps_of(total, bps).map_err(super::map_common)?;
    if fee == 0 {
        return Ok(0);
    }

    let recipient = fee_recipient(env)?;
    soroban_sdk::token::TokenClient::new(env, base_asset).transfer(
        &env.current_contract_address(),
        &recipient,
        &fee,
    );

    FeeCollected {
        user: user.clone(),
        recipient,
        amount: fee,
        bps,
    }
    .publish(env);

    Ok(fee)
}
