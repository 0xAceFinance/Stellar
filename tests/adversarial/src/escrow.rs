//! The cross-chain router with a **hostile base asset**.
//!
//! `fort_storage::Escrow` wires the router against an ordinary Stellar asset,
//! which is right for the accounting tier: it asks whether the arithmetic holds
//! when the token behaves. This fixture asks the other question — whether it
//! holds when the token does not.
//!
//! That matters more here than anywhere else in the protocol. The router is the
//! one contract that custodies funds between transactions, so its solvency is
//! an equation rather than a sweep:
//!
//! ```text
//!     router balance  ==  escrowed + pending_withdraw
//! ```
//!
//! and `token` is a **caller-supplied argument** on `deposit`. Any asset at all
//! can enter that equation, chosen per call, with no owner in the loop.

use fort_testkit::{HostileToken, HostileTokenClient};
use soroban_sdk::testutils::{Address as _, Ledger as _};
use soroban_sdk::{Address, BytesN, Env};

pub struct HostileEscrow {
    pub env: Env,
    pub owner: Address,
    pub keeper: Address,
    pub user: Address,
    pub router: Address,
    pub token: Address,
    pub token_client: HostileTokenClient<'static>,
    pub client: fort_cross_chain_router::FortCrossChainRouterClient<'static>,
}

impl HostileEscrow {
    pub fn new() -> Self {
        let env = Env::default();
        env.mock_all_auths_allowing_non_root_auth();

        let owner = Address::generate(&env);
        let keeper = Address::generate(&env);
        let user = Address::generate(&env);

        let token = env.register(HostileToken, ());
        let token_client = HostileTokenClient::new(&env, &token);
        token_client.init(&fort_testkit::TokenBehaviour::Honest);

        let bridge = env.register(fort_testkit::MockBridge, ());
        fort_testkit::MockBridgeClient::new(&env, &bridge).init();

        let router = env.register(fort_cross_chain_router::FortCrossChainRouter, ());
        let adapter = env.register(bridge_adapter::BridgeAdapter, ());
        let ac = bridge_adapter::BridgeAdapterClient::new(&env, &adapter);
        ac.initialize(&owner, &router);
        ac.allow_bridge(&bridge);

        let client = fort_cross_chain_router::FortCrossChainRouterClient::new(&env, &router);
        client.initialize(&owner, &keeper, &adapter);

        Self {
            env,
            owner,
            keeper,
            user,
            router,
            token,
            token_client,
            client,
        }
    }

    pub fn fund(&self, to: &Address, amount: i128) {
        self.token_client.mint(to, &amount);
    }

    /// The **real** balance, read past whatever the token reports.
    pub fn truth(&self, of: &Address) -> i128 {
        self.token_client.truth(of)
    }

    pub fn recipient(&self) -> BytesN<32> {
        BytesN::from_array(&self.env, &[9u8; 32])
    }

    pub fn receive_token(&self) -> BytesN<32> {
        BytesN::from_array(&self.env, &[8u8; 32])
    }

    pub fn deposit(&self, sender: &Address, amount: i128) -> BytesN<32> {
        self.client.deposit(
            sender,
            &self.token,
            &amount,
            &2,
            &self.recipient(),
            &self.receive_token(),
        )
    }

    pub fn past_the_refund_delay(&self) {
        let now = self.env.ledger().sequence();
        self.env
            .ledger()
            .set_sequence_number(now + fort_cross_chain_router::REFUND_DELAY_LEDGERS + 1);
    }
}

impl Default for HostileEscrow {
    fn default() -> Self {
        Self::new()
    }
}
