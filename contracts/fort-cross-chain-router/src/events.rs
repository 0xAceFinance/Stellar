//! Events.
//!
//! Every state change emits one, and every event carries the request `id` as a
//! topic — because the id is the only handle a user has. There is no on-chain
//! index of a user's requests (see `storage.rs`), so the event log *is* the
//! index, and an unindexed event would strand the record it describes.

use soroban_sdk::{contractevent, Address, BytesN};

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DepositRequested {
    #[topic]
    pub id: BytesN<32>,
    #[topic]
    pub sender: Address,
    pub token: Address,
    pub amount: i128,
    pub dest_chain: u32,
    /// Carried so the event log — which is the only index of requests
    /// (ADR-027 D2) — records the destination the sender chose, and a keeper
    /// bridging elsewhere is visible off-chain as well as refused on-chain.
    pub recipient: BytesN<32>,
    pub receive_token: BytesN<32>,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DepositBridged {
    #[topic]
    pub id: BytesN<32>,
    #[topic]
    pub sender: Address,
    pub token: Address,
    pub amount: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DepositFailed {
    #[topic]
    pub id: BytesN<32>,
    #[topic]
    pub sender: Address,
    /// The earliest ledger a refund may be taken. Published so a sender does not
    /// have to re-derive the policy.
    pub refundable_at: u32,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DepositRefunded {
    #[topic]
    pub id: BytesN<32>,
    #[topic]
    pub sender: Address,
    pub token: Address,
    pub amount: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WithdrawRequested {
    #[topic]
    pub id: BytesN<32>,
    #[topic]
    pub user: Address,
    pub token: Address,
    pub amount: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WithdrawLocked {
    #[topic]
    pub id: BytesN<32>,
    #[topic]
    pub keeper: Address,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WithdrawFulfilled {
    #[topic]
    pub id: BytesN<32>,
    #[topic]
    pub keeper: Address,
    pub token: Address,
    pub amount: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WithdrawClaimed {
    #[topic]
    pub id: BytesN<32>,
    #[topic]
    pub user: Address,
    pub token: Address,
    pub amount: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WithdrawCancelled {
    #[topic]
    pub id: BytesN<32>,
    #[topic]
    pub user: Address,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct KeeperRotated {
    #[topic]
    pub previous: Address,
    #[topic]
    pub next: Address,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Rescued {
    #[topic]
    pub owner: Address,
    pub token: Address,
    pub to: Address,
    pub amount: i128,
    /// What remained rescuable afterwards. On the event so an operator can see
    /// the protected balance without a second call.
    pub still_rescuable: i128,
}
