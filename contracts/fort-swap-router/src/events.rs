//! Swap-router events.
//!
//! Typed `#[contractevent]` structs — `env.events().publish` is deprecated as of
//! soroban-sdk 27.
//!
//! Every fee collection emits, without exception. The EVM build missed this on
//! one router and broke off-chain reconciliation for every path through it.

use fort_interfaces::ValueKind;
use soroban_sdk::{contractevent, Address, Symbol};

/// One `swap_and_split` completed.
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SwappedAndSplit {
    #[topic]
    pub user: Address,
    pub token_in: Address,
    pub amount_in: i128,
    /// Base asset the swap actually delivered, measured by the router.
    pub swapped: i128,
    pub fee: i128,
    pub net: i128,
    pub entries: u32,
}

/// One split leg reached one protocol.
///
/// `output_kind` says whether `amount_out` is something the router measured or
/// something the adapter asserted — see ADR-023. Two different numbers wearing
/// the same field name is how an incident timeline misleads.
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

/// Input the swap did not consume, returned to the user.
///
/// Emitted whenever it is non-zero. Invariant I4: the EVM version left this
/// stranded on two adapters, so a silent return would hide exactly the bug this
/// contract exists to not repeat.
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InputRefunded {
    #[topic]
    pub user: Address,
    pub token: Address,
    pub amount: i128,
}

/// Emitted on **every** fee taken.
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
