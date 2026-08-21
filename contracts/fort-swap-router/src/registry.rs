//! Protocol registry.
//!
//! Invariant I11: the key list and the entry map never disagree. Every mutation
//! touches both, and `remove` drops the key from the list in the same call that
//! deletes the entry.

use fort_common::ttl;
use fort_interfaces::ProtocolInfo;
use soroban_sdk::{Address, Env, Symbol, Vec};

use crate::events::{ProtocolRegistered, ProtocolRemoved, ProtocolStatusChanged};
use crate::storage::SwapKey;
use crate::SwapRouterError;

/// Owner-gated. Registers `adapter` under `key`, enabled.
pub fn register(
    env: &Env,
    owner: &Address,
    key: &Symbol,
    adapter: &Address,
) -> Result<(), SwapRouterError> {
    let entry_key = SwapKey::FsProtocol(key.clone());
    if env.storage().persistent().has(&entry_key) {
        return Err(SwapRouterError::ProtocolExists);
    }

    let info = ProtocolInfo {
        adapter: adapter.clone(),
        enabled: true,
    };
    env.storage().persistent().set(&entry_key, &info);
    ttl::extend_persistent(env, &entry_key);

    let mut keys = keys(env);
    if !keys.contains(key) {
        keys.push_back(key.clone());
        env.storage().persistent().set(&SwapKey::FsProtocols, &keys);
        ttl::extend_persistent(env, &SwapKey::FsProtocols);
    }

    ProtocolRegistered {
        owner: owner.clone(),
        protocol: key.clone(),
        adapter: adapter.clone(),
    }
    .publish(env);
    Ok(())
}

/// Owner-gated. Deletes the entry and drops the key from the list together.
pub fn remove(env: &Env, owner: &Address, key: &Symbol) -> Result<(), SwapRouterError> {
    let entry_key = SwapKey::FsProtocol(key.clone());
    if !env.storage().persistent().has(&entry_key) {
        return Err(SwapRouterError::UnknownProtocol);
    }

    env.storage().persistent().remove(&entry_key);

    let mut keys = keys(env);
    if let Some(idx) = keys.first_index_of(key) {
        keys.remove(idx);
        env.storage().persistent().set(&SwapKey::FsProtocols, &keys);
        ttl::extend_persistent(env, &SwapKey::FsProtocols);
    }

    ProtocolRemoved {
        owner: owner.clone(),
        protocol: key.clone(),
    }
    .publish(env);
    Ok(())
}

/// Owner-gated. Disabling keeps the registration so an operator can stop new
/// dispatches without losing the adapter address, then re-enable without
/// re-entering it.
pub fn set_enabled(
    env: &Env,
    owner: &Address,
    key: &Symbol,
    enabled: bool,
) -> Result<(), SwapRouterError> {
    let entry_key = SwapKey::FsProtocol(key.clone());
    let mut info: ProtocolInfo = env
        .storage()
        .persistent()
        .get(&entry_key)
        .ok_or(SwapRouterError::UnknownProtocol)?;

    info.enabled = enabled;
    env.storage().persistent().set(&entry_key, &info);
    ttl::extend_persistent(env, &entry_key);

    ProtocolStatusChanged {
        owner: owner.clone(),
        protocol: key.clone(),
        enabled,
    }
    .publish(env);
    Ok(())
}

/// Registry entry, or [`SwapRouterError::UnknownProtocol`].
pub fn get(env: &Env, key: &Symbol) -> Result<ProtocolInfo, SwapRouterError> {
    let entry_key = SwapKey::FsProtocol(key.clone());
    let info: ProtocolInfo = env
        .storage()
        .persistent()
        .get(&entry_key)
        .ok_or(SwapRouterError::UnknownProtocol)?;
    ttl::extend_persistent(env, &entry_key);
    Ok(info)
}

/// Registry entry, rejecting a disabled protocol. The dispatch path uses this.
pub fn get_enabled(env: &Env, key: &Symbol) -> Result<ProtocolInfo, SwapRouterError> {
    let info = get(env, key)?;
    if !info.enabled {
        return Err(SwapRouterError::ProtocolDisabled);
    }
    Ok(info)
}

/// Every registered key.
pub fn keys(env: &Env) -> Vec<Symbol> {
    let list = env
        .storage()
        .persistent()
        .get(&SwapKey::FsProtocols)
        .unwrap_or_else(|| Vec::new(env));
    ttl::touch_persistent(env, &SwapKey::FsProtocols);
    list
}
