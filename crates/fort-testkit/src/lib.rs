//! `fort-testkit` — mocks and helpers for the test suite.
//!
//! Not `no_std`: only ever a dev-dependency, never in a deployed artifact.
//!
//! The mocks exist to make failure modes reachable. A mock that only does the
//! happy path tests nothing the real backend wouldn't have told us anyway; each
//! one here can be told to under-deliver, deliver nothing, lie about what it
//! delivered, or keep the tokens.
//!
//! # What is mocked, and what is not
//!
//! Everything here stands in for a **venue** — Blend, Soroswap, a SEP-56 vault,
//! Aquarius, Sushi, a bridge — that is not ours to deploy in a test. Each is
//! written against the interface recorded in `RESEARCH.md` from the deployed
//! contract, and each module's header names the respects in which it is faithful
//! and the respects in which it is not.
//!
//! FORTRESS's own contracts are never mocked. A vault test drives a real
//! `sep56-vault-adapter` or `blend-supply-adapter`; a router test drives a real
//! `soroswap-adapter`. The one exception is [`hostile_adapter`], which exists
//! because a real adapter cannot misreport its own work, and misreporting is the
//! thing the callers' delta checks are built to catch.

pub mod hostile_adapter;
pub mod hostile_token;
pub mod mock_aqua;
pub mod mock_blend;
pub mod mock_bridge;
pub mod mock_sep56;
pub mod mock_soroswap;
pub mod mock_sushi;
pub mod token;

pub use hostile_adapter::{HostileAdapter, HostileAdapterClient, HostileBehaviour};
pub use hostile_token::{HostileToken, HostileTokenClient, TokenBehaviour};
pub use mock_aqua::{MockAquaRouter, MockAquaRouterClient};
pub use mock_blend::{
    FlashLoan as BlendFlashLoan, MockBlendPool, MockBlendPoolClient, ReentrantBorrower,
    ReentrantBorrowerClient, Request as BlendRequest,
};
pub use mock_bridge::{MockBridge, MockBridgeClient, Sent as BridgeSent};
pub use mock_sep56::{MockSep56Vault, MockSep56VaultClient};
pub use mock_soroswap::{MockSoroswapRouter, MockSoroswapRouterClient};
pub use mock_sushi::{
    MockSushiFactory, MockSushiFactoryClient, MockSushiPool, MockSushiPoolClient,
    OracleHints as SushiOracleHints, SwapResult as SushiSwapResult,
};
pub use token::{balance, mint, register_token};
