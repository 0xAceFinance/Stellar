//! `fort-swap-router` tests.
//!
//! # What drives these tests
//!
//! The swap leg runs through the real `soroswap-adapter` over `MockSoroswapRouter`,
//! and the destination legs through the real `sep56-vault-adapter` and
//! `blend-supply-adapter` over their venue mocks. Every mock here stands in for a
//! venue that is not ours; nothing stands in for a FORTRESS contract.
//!
//! That matters more here than anywhere else in the workspace: Soroswap is Class
//! B — the `to` argument is the **payer** as well as the recipient (ADR-024,
//! RESEARCH.md §12.2) — so a stand-in adapter that simply paid whoever it was
//! told would agree with the router about a delivery the real chain cannot make.
//!
//! [`Fixture::add_hostile`] is the exception, used only where the check under
//! test exists because an adapter can misreport its own work.

extern crate std;

use blend_supply_adapter::{BlendSupplyAdapter, BlendSupplyAdapterClient};
use fort_interfaces::{AdapterParams, PoolParams, SoroswapParams, ValueKind, VaultParams};
use fort_testkit::hostile_adapter::{HostileAdapter, HostileAdapterClient, HostileBehaviour};
use fort_testkit::{
    balance, mint, register_token, MockBlendPool, MockBlendPoolClient, MockSep56Vault,
    MockSep56VaultClient, MockSoroswapRouter, MockSoroswapRouterClient,
};
use sep56_vault_adapter::{Sep56VaultAdapter, Sep56VaultAdapterClient};
use soroban_sdk::testutils::{Address as _, Ledger as _};
use soroban_sdk::{symbol_short, vec, Address, Env, Symbol, Vec};

use crate::{FortSwapRouter, FortSwapRouterClient, SplitEntry, SwapLeg, SwapRouterError};

mod access;
mod conservation;
mod split;
mod swap;

/// A far-future deadline for tests that are not about deadlines.
pub const FOREVER: u64 = u64::MAX;

pub struct Fixture {
    pub env: Env,
    pub router: Address,
    pub client: FortSwapRouterClient<'static>,
    pub owner: Address,
    pub user: Address,
    pub fee_recipient: Address,
    /// Base asset: what the swap must produce and what the splits consume.
    pub usdc: Address,
    /// What the user arrives holding.
    pub xlm: Address,
    pub admin: Address,
    /// The real `soroswap-adapter` registered under `p_swap()`.
    pub swap_adapter: Address,
    /// The `MockSoroswapRouter` behind it.
    pub dex: Address,
}

impl Fixture {
    /// `swap_rate_bps` scales the DEX's output against its input.
    pub fn new(swap_rate_bps: u32) -> Self {
        let env = Env::default();
        // Permissive rather than `mock_all_auths`: the venue mocks mint their
        // own output, and a SAC admin's auth is not tied to the root invocation.
        env.mock_all_auths_allowing_non_root_auth();

        let admin = Address::generate(&env);
        let owner = Address::generate(&env);
        let user = Address::generate(&env);
        let fee_recipient = Address::generate(&env);

        let usdc = register_token(&env, &admin);
        let xlm = register_token(&env, &admin);

        let router = env.register(FortSwapRouter, ());
        let client = FortSwapRouterClient::new(&env, &router);
        client.initialize(&owner, &usdc, &fee_recipient);

        // The DEX pays out of its own mint, into whichever pair it is told to
        // pull to — the mock is faithful about `to` being the payer.
        let pair = Address::generate(&env);
        let dex = env.register(MockSoroswapRouter, ());
        MockSoroswapRouterClient::new(&env, &dex).init(&swap_rate_bps, &pair);

        let swap_adapter = env.register(soroswap_adapter::SoroswapAdapter, ());
        let sa = soroswap_adapter::SoroswapAdapterClient::new(&env, &swap_adapter);
        sa.initialize(&owner, &router);
        sa.allow_router(&dex);
        client.register_protocol(&p_swap(), &swap_adapter);

        Self {
            env,
            router,
            client,
            owner,
            user,
            fee_recipient,
            usdc,
            xlm,
            admin,
            swap_adapter,
            dex,
        }
    }

    /// Registers a real `sep56-vault-adapter` under `key`, over a fresh mock
    /// SEP-56 vault denominated in the base asset.
    pub fn add_sep56(&self, key: Symbol, rate_bps: u32) -> Venue {
        let vault = self.env.register(MockSep56Vault, ());
        MockSep56VaultClient::new(&self.env, &vault).init(&self.usdc, &rate_bps);

        let adapter = self.env.register(Sep56VaultAdapter, ());
        let client = Sep56VaultAdapterClient::new(&self.env, &adapter);
        client.initialize(&self.owner, &self.router);
        client.allow_vault(&vault);
        self.client.register_protocol(&key, &adapter);

        Venue {
            env: self.env.clone(),
            adapter,
            vault,
        }
    }

    /// Registers a real `blend-supply-adapter` under `key`: the position path.
    pub fn add_blend(&self, key: Symbol, rate_bps: u32) -> BlendVenue {
        let pool = self.env.register(MockBlendPool, ());
        MockBlendPoolClient::new(&self.env, &pool).init(&rate_bps);

        let adapter = self.env.register(BlendSupplyAdapter, ());
        let client = BlendSupplyAdapterClient::new(&self.env, &adapter);
        client.initialize(&self.owner, &self.router);
        client.allow_pool(&pool);
        self.client.register_protocol(&key, &adapter);

        BlendVenue {
            env: self.env.clone(),
            adapter,
            pool,
            asset: self.usdc.clone(),
        }
    }

    /// Registers an adapter that **misreports its own work** under `key`. Only
    /// for the checks that exist because an adapter can lie.
    pub fn add_hostile(
        &self,
        key: Symbol,
        token_out: &Address,
        behaviour: HostileBehaviour,
    ) -> Address {
        let adapter = self.env.register(HostileAdapter, ());
        HostileAdapterClient::new(&self.env, &adapter).init(&self.router, token_out, &behaviour);
        self.client.register_protocol(&key, &adapter);
        adapter
    }

    /// The DEX starts failing — an outage on the venue, not a lie by an adapter.
    pub fn set_dex_failing(&self, failing: bool) {
        MockSoroswapRouterClient::new(&self.env, &self.dex).set_failing(&failing);
    }

    pub fn fund_user(&self, amount: i128) {
        mint(&self.env, &self.xlm, &self.user, amount);
    }

    pub fn usdc_balance(&self, of: &Address) -> i128 {
        balance(&self.env, &self.usdc, of)
    }

    pub fn xlm_balance(&self, of: &Address) -> i128 {
        balance(&self.env, &self.xlm, of)
    }

    pub fn out_token(&self, admin: &Address) -> Address {
        register_token(&self.env, admin)
    }
}

/// A real `sep56-vault-adapter` and the mock SEP-56 vault behind it. The vault
/// is its own share token, so [`Venue::vault`] is both the venue and `token_out`.
pub struct Venue {
    env: Env,
    pub adapter: Address,
    pub vault: Address,
}

impl Venue {
    pub fn params(&self) -> AdapterParams {
        AdapterParams::Sep56Vault(VaultParams {
            vault: self.vault.clone(),
        })
    }

    pub fn shares(&self, of: &Address) -> i128 {
        MockSep56VaultClient::new(&self.env, &self.vault).balance(of)
    }
}

/// A real `blend-supply-adapter` and the mock Blend pool behind it.
pub struct BlendVenue {
    env: Env,
    pub adapter: Address,
    pub pool: Address,
    asset: Address,
}

impl BlendVenue {
    pub fn params(&self) -> AdapterParams {
        AdapterParams::BlendSupply(PoolParams {
            pool: self.pool.clone(),
        })
    }

    pub fn position(&self, of: &Address) -> i128 {
        MockBlendPoolClient::new(&self.env, &self.pool)
            .get_positions(of)
            .supply
            .get(self.asset.clone())
            .unwrap_or(0)
    }
}

/// The swap leg, with a floor. `xlm → usdc` through the allowlisted DEX.
pub fn leg(f: &Fixture, min_out: i128) -> SwapLeg {
    SwapLeg {
        protocol: p_swap(),
        min_out,
        params: AdapterParams::Soroswap(SoroswapParams {
            router: f.dex.clone(),
            path: vec![&f.env, f.xlm.clone(), f.usdc.clone()],
            deadline: FOREVER,
        }),
    }
}

/// A token-output split entry with no venue parameters — for the hostile adapter,
/// which takes none.
pub fn entry(protocol: Symbol, bps: u32, token_out: &Address, min_out: i128) -> SplitEntry {
    SplitEntry {
        protocol,
        bps,
        output_kind: ValueKind::Token,
        token_out: token_out.clone(),
        min_out,
        params: AdapterParams::None,
    }
}

/// A split leg into a SEP-56 venue: shares out, so a token output.
pub fn sep56_entry(protocol: Symbol, bps: u32, v: &Venue, min_out: i128) -> SplitEntry {
    SplitEntry {
        params: v.params(),
        ..entry(protocol, bps, &v.vault, min_out)
    }
}

/// A split leg into a Blend pool: a position, denominated in the base asset.
pub fn blend_entry(protocol: Symbol, bps: u32, v: &BlendVenue, min_out: i128) -> SplitEntry {
    SplitEntry {
        output_kind: ValueKind::Position,
        params: v.params(),
        ..entry(protocol, bps, &v.asset, min_out)
    }
}

pub fn one(e: SplitEntry, env: &Env) -> Vec<SplitEntry> {
    vec![env, e]
}

pub fn p_swap() -> Symbol {
    symbol_short!("swap")
}
pub fn p_alpha() -> Symbol {
    symbol_short!("alpha")
}
pub fn p_beta() -> Symbol {
    symbol_short!("beta")
}

pub type E = SwapRouterError;
pub use soroban_sdk::testutils::Ledger as LedgerTestutils;
