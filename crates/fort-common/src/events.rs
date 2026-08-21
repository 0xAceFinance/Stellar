//! Events.
//!
//! Standing rule: every state change and every value movement emits. The EVM
//! audit found fee paths that moved value silently, which broke off-chain
//! reconciliation — the kind of gap nobody notices until they need the history.
//!
//! # Why these are typed structs
//!
//! `env.events().publish(...)` is deprecated as of soroban-sdk 27 in favour of
//! `#[contractevent]`. The port prompt predates that and specifies the old call.
//! Typed events are the better shape regardless: the topic list and payload
//! schema are declared once, checked by the compiler, and exported in the
//! contract spec, so an indexer can discover them rather than being told.
//!
//! # Topic scheme
//!
//! Each event carries a fixed topic derived from its struct name in snake case,
//! then the fields marked `#[topic]`. The acting address is always a topic, so an
//! integrator can filter by actor without decoding every payload.
//!
//! `tx_max_contract_events_size_bytes` is 16_384 (RESEARCH.md §2), which is a
//! real constraint for a multi-step strategy emitting per step. Payloads here
//! stay small deliberately.

use soroban_sdk::{contractevent, Address, BytesN, Symbol};

// -- ownership -------------------------------------------------------------

/// The initial owner was set. Emitted exactly once in a contract's lifetime.
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OwnerInitialized {
    #[topic]
    pub owner: Address,
}

/// Step 1 of a two-step transfer. Ownership has **not** moved.
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OwnerProposed {
    #[topic]
    pub owner: Address,
    pub proposed: Address,
}

/// Step 2. Ownership has moved.
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OwnerAccepted {
    #[topic]
    pub owner: Address,
    pub previous: Address,
}

/// A pending proposal was withdrawn by the current owner.
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OwnerProposalCancelled {
    #[topic]
    pub owner: Address,
    pub cancelled: Address,
}

// -- pause -----------------------------------------------------------------

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ContractPaused {
    #[topic]
    pub owner: Address,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ContractUnpaused {
    #[topic]
    pub owner: Address,
}

// -- timelock --------------------------------------------------------------

/// An action entered the timelock. `ready_at` and `expires_at` are published so
/// observers can compute their exit window without reading contract storage.
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ActionQueued {
    #[topic]
    pub owner: Address,
    pub hash: BytesN<32>,
    pub ready_at: u64,
    pub expires_at: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ActionCancelled {
    #[topic]
    pub owner: Address,
    pub hash: BytesN<32>,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DelaySet {
    #[topic]
    pub owner: Address,
    pub delay_seconds: u64,
}

// -- upgrade ---------------------------------------------------------------

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UpgradeQueued {
    #[topic]
    pub owner: Address,
    pub wasm_hash: BytesN<32>,
}

/// Emitted by the **old** code, immediately before the WASM is replaced. The new
/// code never gets the chance to announce its own arrival, which is precisely
/// why this must be emitted here.
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UpgradeExecuted {
    #[topic]
    pub owner: Address,
    pub wasm_hash: BytesN<32>,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Migrated {
    #[topic]
    pub owner: Address,
    pub from_version: u32,
    pub to_version: u32,
}

// -- allowlist -------------------------------------------------------------

/// `target` is a topic as well as `owner`: operators audit allowlists by target,
/// not by who changed them.
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EntryPointAllowed {
    #[topic]
    pub owner: Address,
    #[topic]
    pub target: Address,
    pub entry_point: Symbol,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EntryPointRevoked {
    #[topic]
    pub owner: Address,
    #[topic]
    pub target: Address,
    pub entry_point: Symbol,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TargetRevoked {
    #[topic]
    pub owner: Address,
    #[topic]
    pub target: Address,
}
