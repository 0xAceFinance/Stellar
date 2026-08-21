//! Storage keys owned by `fort-common`.
//!
//! One enum for the whole crate. Contracts define their own key enum in their own
//! module, and the two cannot collide: a Soroban storage key is the XDR encoding
//! of the value, and two distinct `#[contracttype]` enums from different crates
//! encode their variants by *name*, not by ordinal. `CommonKey::Owner` and some
//! contract's `DataKey::Owner` would collide, which is why every key here carries
//! a `Fc` prefix.
//!
//! # Durability
//!
//! | Key | Class | Why |
//! |---|---|---|
//! | `FcOwner`, `FcPendingOwner` | instance | small, fixed size, needed by every admin call |
//! | `FcPaused` | instance | read by every user entry point |
//! | `FcStorageVersion` | instance | read on upgrade |
//! | `FcDelay`, `FcQueued` | instance | at most one pending action |
//! | `FcAllowTargets`, `FcAllowEntries` | persistent | grows with integrations; instance storage must stay bounded |

// `clippy::enum_variant_names` fires on the shared `Fc` prefix, and is wrong here.
//
// A `#[contracttype]` enum encodes to XDR by variant *name*, so `CommonKey::Owner`
// and some contract's `DataKey::Owner` would produce the identical storage key and
// silently overwrite one another. The prefix is what keeps this crate's keys in
// their own namespace, and dropping it would be a data-corruption bug.
//
// Suppressed at module scope rather than on the enum because the lint fires on the
// macro's expanded output, which an item-level attribute does not reach.
#![allow(clippy::enum_variant_names)]

use soroban_sdk::{contracttype, Address, BytesN};

#[contracttype]
#[derive(Clone)]
pub enum CommonKey {
    /// Current owner. `Address`.
    FcOwner,
    /// Proposed owner awaiting acceptance. `Address`.
    FcPendingOwner,
    /// Pause flag. `bool`.
    FcPaused,
    /// Storage layout version. `u32`.
    FcStorageVersion,
    /// Configured timelock delay in seconds. `u64`.
    FcDelay,
    /// The single pending timelocked action. [`QueuedAction`].
    FcQueued,
    /// Every allowlisted target address. `Vec<Address>`.
    FcAllowTargets,
    /// Entry points permitted on one target. `Vec<Symbol>`.
    FcAllowEntries(Address),
}

/// A queued timelocked action.
///
/// `expires_at` is stored rather than derived so that changing
/// [`crate::timelock::EXECUTION_WINDOW_SECONDS`] in a future build cannot
/// retroactively extend or shorten a window someone is already relying on.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct QueuedAction {
    /// Hash identifying the action. The caller decides what it commits to.
    pub hash: BytesN<32>,
    /// Ledger timestamp at which the action becomes executable.
    pub ready_at: u64,
    /// Ledger timestamp after which the action can no longer be executed.
    pub expires_at: u64,
}
