//! Two-level allowlist: target address **and** permitted entry point.
//!
//! Invariant I5. The EVM audit found that an address-only allowlist is
//! insufficient — raw caller-supplied calldata forwarded to an allowlisted
//! target lets the caller pick *which function* runs there. Allowlisting the
//! address of a router that also exposes `set_admin` allowlists `set_admin`.
//!
//! One shared primitive is the point. Per-adapter allowlists are how the
//! entry-point check gets forgotten on adapter number six.
//!
//! Both structures are persistent, not instance: the list grows with
//! integrations and instance storage must stay bounded.

use soroban_sdk::{Address, Env, Symbol, Vec};

use crate::events::{EntryPointAllowed, EntryPointRevoked, TargetRevoked};
use crate::{ownership, ttl, CommonError, CommonKey};

/// Owner-gated. Permits `entry_point` on `target`.
pub fn allow(env: &Env, target: &Address, entry_point: &Symbol) -> Result<(), CommonError> {
    let owner = ownership::owner(env)?;
    owner.require_auth();

    let key = CommonKey::FcAllowEntries(target.clone());
    let mut entries: Vec<Symbol> = env
        .storage()
        .persistent()
        .get(&key)
        .unwrap_or_else(|| Vec::new(env));

    if !entries.contains(entry_point) {
        entries.push_back(entry_point.clone());
        env.storage().persistent().set(&key, &entries);
        ttl::extend_persistent(env, &key);
    }

    let mut all = targets(env);
    if !all.contains(target) {
        all.push_back(target.clone());
        env.storage()
            .persistent()
            .set(&CommonKey::FcAllowTargets, &all);
        ttl::extend_persistent(env, &CommonKey::FcAllowTargets);
    }

    EntryPointAllowed {
        owner,
        target: target.clone(),
        entry_point: entry_point.clone(),
    }
    .publish(env);
    Ok(())
}

/// Owner-gated. Revokes a single entry point on `target`.
///
/// Removing the last entry point also drops the target from the list, keeping
/// list and map in agreement (invariant I11). Without that, the list slowly
/// fills with targets that permit nothing.
pub fn revoke(env: &Env, target: &Address, entry_point: &Symbol) -> Result<(), CommonError> {
    let owner = ownership::owner(env)?;
    owner.require_auth();

    let key = CommonKey::FcAllowEntries(target.clone());
    let mut entries: Vec<Symbol> = env
        .storage()
        .persistent()
        .get(&key)
        .ok_or(CommonError::TargetNotAllowed)?;

    let idx = entries
        .first_index_of(entry_point)
        .ok_or(CommonError::EntryPointNotAllowed)?;
    entries.remove(idx);

    if entries.is_empty() {
        env.storage().persistent().remove(&key);
        remove_target_from_list(env, target);
    } else {
        env.storage().persistent().set(&key, &entries);
        ttl::extend_persistent(env, &key);
    }

    EntryPointRevoked {
        owner,
        target: target.clone(),
        entry_point: entry_point.clone(),
    }
    .publish(env);
    Ok(())
}

/// Owner-gated. Revokes every entry point on `target`.
pub fn revoke_target(env: &Env, target: &Address) -> Result<(), CommonError> {
    let owner = ownership::owner(env)?;
    owner.require_auth();

    let key = CommonKey::FcAllowEntries(target.clone());
    if !env.storage().persistent().has(&key) {
        return Err(CommonError::TargetNotAllowed);
    }

    env.storage().persistent().remove(&key);
    remove_target_from_list(env, target);

    TargetRevoked {
        owner,
        target: target.clone(),
    }
    .publish(env);
    Ok(())
}

/// The check every external call must pass.
///
/// [`CommonError::TargetNotAllowed`] and [`CommonError::EntryPointNotAllowed`]
/// are distinct because the difference matters to whoever is diagnosing a failed
/// integration at three in the morning.
pub fn require_allowed(
    env: &Env,
    target: &Address,
    entry_point: &Symbol,
) -> Result<(), CommonError> {
    let key = CommonKey::FcAllowEntries(target.clone());
    let entries: Vec<Symbol> = env
        .storage()
        .persistent()
        .get(&key)
        .ok_or(CommonError::TargetNotAllowed)?;

    if !entries.contains(entry_point) {
        return Err(CommonError::EntryPointNotAllowed);
    }
    ttl::extend_persistent(env, &key);
    Ok(())
}

/// Non-failing query.
pub fn is_allowed(env: &Env, target: &Address, entry_point: &Symbol) -> bool {
    require_allowed(env, target, entry_point).is_ok()
}

/// All allowlisted targets.
pub fn targets(env: &Env) -> Vec<Address> {
    env.storage()
        .persistent()
        .get(&CommonKey::FcAllowTargets)
        .unwrap_or_else(|| Vec::new(env))
}

/// Entry points permitted on `target`.
pub fn entry_points(env: &Env, target: &Address) -> Vec<Symbol> {
    env.storage()
        .persistent()
        .get(&CommonKey::FcAllowEntries(target.clone()))
        .unwrap_or_else(|| Vec::new(env))
}

fn remove_target_from_list(env: &Env, target: &Address) {
    let mut all = targets(env);
    if let Some(idx) = all.first_index_of(target) {
        all.remove(idx);
        env.storage()
            .persistent()
            .set(&CommonKey::FcAllowTargets, &all);
        ttl::extend_persistent(env, &CommonKey::FcAllowTargets);
    }
}
