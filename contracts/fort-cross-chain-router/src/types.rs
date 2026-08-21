//! Request records and their state machines.
//!
//! Both machines are written out as explicit enums with one legal predecessor
//! per transition, because the EVM audit's NM-017 was a race that existed
//! precisely because "being fulfilled" was not a state — it was the absence of
//! one.

use soroban_sdk::{contracttype, Address, BytesN};

/// Outbound: funds leave this chain.
///
/// ```text
///   Pending ──bridge_deposit──▶ Completed
///      │
///      └──── fail_deposit ────▶ Failed ──refund_deposit──▶ Refunded
///                                          (after REFUND_DELAY)
/// ```
///
/// `Completed` and `Refunded` are terminal. There is no path from `Completed`
/// back: once the bridge has the funds, this chain has nothing left to give.
#[contracttype]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DepositStatus {
    /// Escrowed here, not yet handed to the bridge.
    Pending,
    /// The bridge took exactly the escrowed amount, verified by balance delta.
    Completed,
    /// The operator determined the bridge will not take it. Funds are still
    /// escrowed and the refund clock is running.
    Failed,
    /// Returned to the sender.
    Refunded,
}

/// Inbound: funds arrive for a user.
///
/// ```text
///   Requested ──begin_fulfill──▶ Fulfilling ──fulfill──▶ Fulfilled ──claim──▶ Claimed
///       │                             │                      │
///       └──cancel──▶ Cancelled        └── cancel REFUSED ─────┘
/// ```
///
/// `Fulfilling` exists for one reason: to make cancellation illegal from the
/// moment a keeper commits funds. The EVM version had no such state, so a cancel
/// racing a fulfil could take the escrow twice — finding NM-017.
#[contracttype]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WithdrawStatus {
    /// The user has asked. Nothing is committed.
    Requested,
    /// A keeper has committed to fulfilling. **Cancellation is locked out from
    /// here on.**
    Fulfilling,
    /// Funds are in the router, earmarked for this user and nobody else.
    Fulfilled,
    /// The user took them.
    Claimed,
    /// Withdrawn before anyone committed.
    Cancelled,
}

/// One outbound request.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DepositRequest {
    pub sender: Address,
    pub token: Address,
    pub amount: i128,
    pub dest_chain: u32,
    /// Where the value lands on the far chain, in that chain's address bytes.
    ///
    /// Recorded here, at the sender's request, and **not** taken from the
    /// keeper's `BridgeParams` at bridge time — finding NM-101. The keeper
    /// chooses how to bridge; the sender chooses where to.
    pub recipient: BytesN<32>,
    /// What the sender expects to receive on the far chain.
    pub receive_token: BytesN<32>,
    pub status: DepositStatus,
    /// Ledger sequence at creation. The refund delay is measured from here, and
    /// it is stamped once so a later change of policy cannot move it.
    pub created_ledger: u32,
}

/// One inbound request.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WithdrawRequest {
    pub user: Address,
    pub token: Address,
    /// What the user asked for. `fulfilled` is what a keeper actually committed,
    /// which may legitimately differ once bridge fees are known.
    pub amount: i128,
    pub fulfilled: i128,
    pub status: WithdrawStatus,
    pub created_ledger: u32,
}
