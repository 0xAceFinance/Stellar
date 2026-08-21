//! Vault events.
//!
//! Typed `#[contractevent]` structs — `env.events().publish` is deprecated as of
//! soroban-sdk 27. See `fort_common::events` for the reasoning.
//!
//! Every fee collection emits. The EVM build missed this on one router, which
//! broke off-chain reconciliation for the paths that went through it.

use fort_interfaces::ValueKind;
use soroban_sdk::{contractevent, Address, Symbol};

/// A user deposited. `total` is gross, `fee` was taken from it, and `net` was
/// what actually reached the protocols.
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Deposited {
    #[topic]
    pub user: Address,
    pub total: i128,
    pub fee: i128,
    pub net: i128,
    pub entries: u32,
}

/// One leg reached one protocol.
///
/// `output_kind` is on the event deliberately: it says whether `amount_out` is
/// something the vault measured or something the adapter asserted. Reading an
/// incident timeline without that distinction means treating two very different
/// numbers as one.
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Dispatched {
    #[topic]
    pub user: Address,
    #[topic]
    pub protocol: Symbol,
    pub amount_in: i128,
    pub output_kind: ValueKind,
    pub token_out: Address,
    pub amount_out: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Withdrawn {
    #[topic]
    pub user: Address,
    pub entries: u32,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Rebalanced {
    #[topic]
    pub user: Address,
    #[topic]
    pub from_protocol: Symbol,
    #[topic]
    pub to_protocol: Symbol,
    pub amount_in: i128,
    pub intermediate: i128,
    pub amount_out: i128,
}

/// Emitted on **every** fee taken, without exception.
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FeeCollected {
    #[topic]
    pub user: Address,
    #[topic]
    pub recipient: Address,
    pub amount: i128,
    pub bps: u32,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FeeChangeQueued {
    #[topic]
    pub owner: Address,
    pub current_bps: u32,
    pub pending_bps: u32,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FeeChanged {
    #[topic]
    pub owner: Address,
    pub previous_bps: u32,
    pub new_bps: u32,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FeeRecipientChanged {
    #[topic]
    pub owner: Address,
    pub recipient: Address,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProtocolRegistered {
    #[topic]
    pub owner: Address,
    #[topic]
    pub protocol: Symbol,
    pub adapter: Address,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProtocolRemoved {
    #[topic]
    pub owner: Address,
    #[topic]
    pub protocol: Symbol,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProtocolStatusChanged {
    #[topic]
    pub owner: Address,
    #[topic]
    pub protocol: Symbol,
    pub enabled: bool,
}

/// Stranded tokens recovered by the owner.
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Rescued {
    #[topic]
    pub owner: Address,
    #[topic]
    pub token: Address,
    pub to: Address,
    pub amount: i128,
}
