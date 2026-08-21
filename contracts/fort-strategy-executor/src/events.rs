//! Strategy executor events.

use fort_interfaces::ValueKind;
use soroban_sdk::{contractevent, Address, Symbol};

/// A whole strategy completed.
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StrategyExecuted {
    #[topic]
    pub user: Address,
    pub steps: u32,
    /// Distinct tokens swept at the end. The number that actually drives
    /// footprint — see `docs/resource-budget.md`.
    pub tokens: u32,
}

/// One step ran.
///
/// `output_kind` distinguishes a figure the executor measured from one the
/// adapter asserted (ADR-023).
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StepExecuted {
    #[topic]
    pub user: Address,
    #[topic]
    pub protocol: Symbol,
    pub index: u32,
    pub token_in: Address,
    pub amount_in: i128,
    pub output_kind: ValueKind,
    pub token_out: Address,
    pub amount_out: i128,
}

/// A token returned to the user by the final sweep.
///
/// Emitted per token with a non-zero balance. Invariant I4: the EVM build's
/// incomplete sweep is the finding this contract closes by construction, and a
/// silent sweep would hide whether it worked.
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Swept {
    #[topic]
    pub user: Address,
    #[topic]
    pub token: Address,
    pub amount: i128,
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
