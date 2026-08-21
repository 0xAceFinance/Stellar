//! TTL policy.
//!
//! Soroban archives ledger entries when their TTL runs out. Persistent and
//! instance entries can be restored; **temporary entries are gone forever**
//! (RESEARCH.md §3). An archived entry a user needs to reach their funds is a
//! fund-loss bug, so extension is not an optimisation — it is part of custody.
//!
//! One function per storage class, so a call site cannot pick the wrong
//! threshold. Every number below derives from the live network settings measured
//! in RESEARCH.md §2.

use soroban_sdk::{Env, IntoVal, Val};

/// 86_400 / 5s close time.
pub const LEDGERS_PER_DAY: u32 = 17_280;

/// Network floor for persistent entries: 120_960 ledgers, ~7 days.
pub const NETWORK_MIN_PERSISTENT_TTL: u32 = 120_960;
/// Network floor for temporary entries: 720 ledgers, ~1 hour.
pub const NETWORK_MIN_TEMPORARY_TTL: u32 = 720;
/// Network ceiling for any entry: 3_110_400 ledgers, ~180 days.
pub const NETWORK_MAX_ENTRY_TTL: u32 = 3_110_400;

/// Extend instance storage to 90 days when it drops below 30.
pub const INSTANCE_BUMP_LEDGERS: u32 = 90 * LEDGERS_PER_DAY;
/// Threshold below which [`extend_instance`] bumps.
pub const INSTANCE_THRESHOLD_LEDGERS: u32 = 30 * LEDGERS_PER_DAY;

/// Extend persistent storage to 120 days when it drops below 60.
///
/// Longer than instance because these entries are per-user. Someone who deposits
/// and returns four months later must still find their record. Phase 8's
/// cross-chain requests are the case that forces this.
pub const PERSISTENT_BUMP_LEDGERS: u32 = 120 * LEDGERS_PER_DAY;
/// Threshold below which [`extend_persistent`] bumps.
pub const PERSISTENT_THRESHOLD_LEDGERS: u32 = 60 * LEDGERS_PER_DAY;

/// Temporary entries live one transaction. The network floor is the whole
/// policy — nothing user-owned is ever stored here.
pub const TEMPORARY_TTL_LEDGERS: u32 = NETWORK_MIN_TEMPORARY_TTL;

/// Extends the contract instance and its code.
///
/// Called at the top of every entry point that touches instance storage.
pub fn extend_instance(env: &Env) {
    env.storage()
        .instance()
        .extend_ttl(INSTANCE_THRESHOLD_LEDGERS, INSTANCE_BUMP_LEDGERS);
}

/// Extends one persistent entry.
///
/// Call on every read **and** every write. A record that is only ever read would
/// otherwise age out under an owner who keeps checking it.
///
/// The entry must exist: extending a missing key traps at the host level.
pub fn extend_persistent<K>(env: &Env, key: &K)
where
    K: IntoVal<Env, Val>,
{
    env.storage().persistent().extend_ttl(
        key,
        PERSISTENT_THRESHOLD_LEDGERS,
        PERSISTENT_BUMP_LEDGERS,
    );
}

/// Extends a persistent entry **if it exists**, and does nothing if it does not.
///
/// The read-path companion to [`extend_persistent`]. A read of an absent key is
/// legitimate — the registry key list and the adapter venue list both answer
/// with an empty `Vec` before anything is registered — but extending a missing
/// key traps at the host level, so a read path cannot call `extend_persistent`
/// unconditionally.
///
/// # Why read paths have to extend at all
///
/// Protocol 23 restores an archived entry automatically when a transaction
/// touches it, so an under-extended entry is not lost. It is worse than lost in
/// one specific way: the restoration lands in **some user's** transaction as an
/// extra ledger write plus a rent bump, against a footprint budget that
/// RESEARCH.md §2 identifies as the binding constraint, and the restored entry
/// comes back with only the network minimum TTL — about seven days — so it
/// re-archives almost immediately and the next user pays again.
///
/// An entry read on a hot path and extended only by an owner operation is
/// therefore a recurring tax on whoever happens to call next. `tests/storage`
/// asserts every such entry stays at the policy bump under ordinary traffic.
pub fn touch_persistent<K>(env: &Env, key: &K)
where
    K: IntoVal<Env, Val>,
{
    if env.storage().persistent().has(key) {
        extend_persistent(env, key);
    }
}

/// Extends one temporary entry to [`TEMPORARY_TTL_LEDGERS`].
pub fn extend_temporary<K>(env: &Env, key: &K)
where
    K: IntoVal<Env, Val>,
{
    env.storage()
        .temporary()
        .extend_ttl(key, TEMPORARY_TTL_LEDGERS, TEMPORARY_TTL_LEDGERS);
}

// Compile-time guards on the policy above. A bump below the network minimum is
// rejected by the host at runtime and a bump above the maximum is silently
// clamped; both are better caught by the build than by a testnet deploy.
const _: () = assert!(PERSISTENT_BUMP_LEDGERS >= NETWORK_MIN_PERSISTENT_TTL);
const _: () = assert!(PERSISTENT_BUMP_LEDGERS <= NETWORK_MAX_ENTRY_TTL);
const _: () = assert!(INSTANCE_BUMP_LEDGERS <= NETWORK_MAX_ENTRY_TTL);
const _: () = assert!(TEMPORARY_TTL_LEDGERS >= NETWORK_MIN_TEMPORARY_TTL);
const _: () = assert!(TEMPORARY_TTL_LEDGERS <= NETWORK_MAX_ENTRY_TTL);

// A threshold at or above the bump would extend on every single touch: correct
// but wasteful. Below it, extension amortises.
const _: () = assert!(PERSISTENT_THRESHOLD_LEDGERS < PERSISTENT_BUMP_LEDGERS);
const _: () = assert!(INSTANCE_THRESHOLD_LEDGERS < INSTANCE_BUMP_LEDGERS);

// 86_400 seconds / 5s close time.
const _: () = assert!(LEDGERS_PER_DAY == 17_280);
