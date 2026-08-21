//! `fort-vault` tests.
//!
//! # What drives these tests
//!
//! Every leg runs through a **real adapter** — `sep56-vault-adapter` for a
//! token-issuing venue, `blend-supply-adapter` for a position venue — over the
//! venue mocks in `fort-testkit`, which are written against the interfaces
//! recorded in `RESEARCH.md` from the deployed contracts. The vault is never
//! tested against a stand-in adapter that agrees with it by construction: two
//! mocks can agree about `ValueKind`, about who owns a position, and about
//! whether a leg takes an input transfer, while a real adapter disagrees with
//! all three. `test::blend` was written after exactly that happened.
//!
//! [`Fixture::add_hostile`] is the single exception, and it is not a shortcut:
//! a real adapter measures its own work and reports what it measured, so no
//! configuration of one produces a *false report*. The vault's balance-delta
//! check exists for false reports, and `fort_testkit::hostile_adapter` is the
//! only thing that can produce one. Each call site says which trust it breaks.

extern crate std;

use blend_supply_adapter::{BlendSupplyAdapter, BlendSupplyAdapterClient};
use fort_interfaces::{AdapterParams, PoolParams, ValueKind, VaultParams};
use fort_testkit::hostile_adapter::{HostileAdapter, HostileAdapterClient, HostileBehaviour};
use fort_testkit::{
    balance, mint, register_token, MockBlendPool, MockBlendPoolClient, MockSep56Vault,
    MockSep56VaultClient,
};
use sep56_vault_adapter::{Sep56VaultAdapter, Sep56VaultAdapterClient};
use soroban_sdk::testutils::{Address as _, Ledger as _};
use soroban_sdk::{symbol_short, vec, Address, Env, Symbol, Vec};

use crate::{DepositEntry, FortVault, FortVaultClient, VaultError};

mod access;
mod auth;
mod blend;
mod deposit;
mod fee;
mod kind;
mod rebalance;
mod registry;
mod withdraw;

/// A far-future deadline for tests that are not about deadlines.
pub const FOREVER: u64 = u64::MAX;

pub struct Fixture {
    pub env: Env,
    pub vault: Address,
    pub client: FortVaultClient<'static>,
    pub owner: Address,
    pub user: Address,
    pub fee_recipient: Address,
    pub usdc: Address,
    pub admin: Address,
}

impl Fixture {
    pub fn new() -> Self {
        let env = Env::default();
        // Permissive rather than `mock_all_auths`: an adapter authorizes its own
        // sub-invocations as the current contract, and the hostile adapter mints
        // its output token, neither of which is tied to the root invocation.
        // Logic tests are not the place auth is asserted anyway — `test::auth`
        // turns mocking off entirely and checks the real tree.
        env.mock_all_auths_allowing_non_root_auth();

        let admin = Address::generate(&env);
        let owner = Address::generate(&env);
        let user = Address::generate(&env);
        let fee_recipient = Address::generate(&env);

        let usdc = register_token(&env, &admin);
        let vault = env.register(FortVault, ());
        let client = FortVaultClient::new(&env, &vault);
        client.initialize(&owner, &usdc, &fee_recipient);

        Self {
            env,
            vault,
            client,
            owner,
            user,
            fee_recipient,
            usdc,
            admin,
        }
    }

    /// Registers a real `sep56-vault-adapter` under `key`, over a fresh mock
    /// SEP-56 vault denominated in USDC.
    ///
    /// `rate_bps` scales what the venue issues against what it is given, in both
    /// directions — 10_000 is par, 5_000 makes it under-deliver, 0 makes it pay
    /// nothing. That is the venue misbehaving, which is a different thing from
    /// the adapter misreporting; see [`Fixture::add_hostile`].
    pub fn add_sep56(&self, key: Symbol, rate_bps: u32) -> Venue {
        let vault = self.env.register(MockSep56Vault, ());
        MockSep56VaultClient::new(&self.env, &vault).init(&self.usdc, &rate_bps);
        let adapter = self.attach_sep56(key, &vault);
        Venue {
            env: self.env.clone(),
            adapter,
            vault,
        }
    }

    /// A second adapter over an **existing** mock vault, so two registry keys
    /// can share one venue and one share balance.
    pub fn attach_sep56(&self, key: Symbol, venue: &Address) -> Address {
        let adapter = self.env.register(Sep56VaultAdapter, ());
        let client = Sep56VaultAdapterClient::new(&self.env, &adapter);
        // The adapter serves this vault and no one else — how it must be
        // deployed, not test scaffolding.
        client.initialize(&self.owner, &self.vault);
        client.allow_vault(venue);
        self.client.register_protocol(&key, &adapter);
        adapter
    }

    /// Registers a real `blend-supply-adapter` under `key`, over a mock Blend
    /// pool. This is the position path: nothing lands in a wallet.
    pub fn add_blend(&self, key: Symbol, rate_bps: u32) -> BlendVenue {
        let pool = self.env.register(MockBlendPool, ());
        MockBlendPoolClient::new(&self.env, &pool).init(&rate_bps);

        let adapter = self.env.register(BlendSupplyAdapter, ());
        let client = BlendSupplyAdapterClient::new(&self.env, &adapter);
        client.initialize(&self.owner, &self.vault);
        client.allow_pool(&pool);
        self.client.register_protocol(&key, &adapter);

        BlendVenue {
            env: self.env.clone(),
            adapter,
            pool,
            asset: self.usdc.clone(),
        }
    }

    /// Registers an adapter that **misreports its own work** under `key`.
    ///
    /// Only for the checks that exist because an adapter can lie. A real adapter
    /// cannot be configured to lie, and a test that needs a working leg
    /// registers a real one.
    pub fn add_hostile(
        &self,
        key: Symbol,
        token_out: &Address,
        behaviour: HostileBehaviour,
    ) -> Address {
        let adapter = self.env.register(HostileAdapter, ());
        HostileAdapterClient::new(&self.env, &adapter).init(&self.vault, token_out, &behaviour);
        self.client.register_protocol(&key, &adapter);
        adapter
    }

    /// A token the hostile adapter is admin of, so it can mint what it claims.
    pub fn out_token(&self, adapter_admin: &Address) -> Address {
        register_token(&self.env, adapter_admin)
    }

    pub fn fund_user(&self, amount: i128) {
        mint(&self.env, &self.usdc, &self.user, amount);
    }

    pub fn usdc_balance(&self, of: &Address) -> i128 {
        balance(&self.env, &self.usdc, of)
    }
}

/// A real `sep56-vault-adapter` and the mock SEP-56 vault behind it.
///
/// A SEP-56 vault is its own share token, so [`Venue::vault`] is both the venue
/// address a leg names in its params and the `token_out` a deposit leg declares.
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

    /// Shares held by `of`. The vault's own SEP-41 balance.
    pub fn shares(&self, of: &Address) -> i128 {
        MockSep56VaultClient::new(&self.env, &self.vault).balance(of)
    }

    /// Credits shares without a deposit, so a redeem test can start from one.
    pub fn seed_shares(&self, to: &Address, amount: i128) {
        MockSep56VaultClient::new(&self.env, &self.vault).seed_shares(to, &amount);
    }

    /// The venue itself starts failing — an outage, not a lie.
    pub fn set_failing(&self, failing: bool) {
        MockSep56VaultClient::new(&self.env, &self.vault).set_failing(&failing);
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

    /// The supply position `of` holds, denominated in the base asset. Reachable
    /// only through the pool — there is no token to weigh.
    pub fn position(&self, of: &Address) -> i128 {
        MockBlendPoolClient::new(&self.env, &self.pool)
            .get_positions(of)
            .supply
            .get(self.asset.clone())
            .unwrap_or(0)
    }

    /// Kept alongside [`Venue::set_failing`] so both venue classes offer the
    /// same knobs to a test that needs an outage on either side.
    #[allow(dead_code)]
    pub fn set_failing(&self, failing: bool) {
        MockBlendPoolClient::new(&self.env, &self.pool).set_failing(&failing);
    }
}

/// Builds a token-output deposit entry with sensible defaults.
pub fn entry(protocol: Symbol, amount: i128, token_out: &Address, min_out: i128) -> DepositEntry {
    DepositEntry {
        protocol,
        amount,
        output_kind: ValueKind::Token,
        token_out: token_out.clone(),
        min_out,
        params: AdapterParams::None,
    }
}

/// The same, for a venue that credits a position instead of paying a token.
pub fn position_entry(
    protocol: Symbol,
    amount: i128,
    token_out: &Address,
    min_out: i128,
) -> DepositEntry {
    DepositEntry {
        output_kind: ValueKind::Position,
        ..entry(protocol, amount, token_out, min_out)
    }
}

/// A deposit leg into a SEP-56 venue: shares out, so a token output, and the
/// share token is the venue itself.
pub fn sep56_entry(protocol: Symbol, amount: i128, v: &Venue, min_out: i128) -> DepositEntry {
    DepositEntry {
        params: v.params(),
        ..entry(protocol, amount, &v.vault, min_out)
    }
}

/// A deposit leg into a Blend pool: a position, denominated in the base asset.
pub fn blend_entry(protocol: Symbol, amount: i128, v: &BlendVenue, min_out: i128) -> DepositEntry {
    DepositEntry {
        params: v.params(),
        ..position_entry(protocol, amount, &v.asset, min_out)
    }
}

/// One-entry deposit list.
pub fn one(e: DepositEntry, env: &Env) -> Vec<DepositEntry> {
    vec![env, e]
}

pub fn p_alpha() -> Symbol {
    symbol_short!("alpha")
}
pub fn p_beta() -> Symbol {
    symbol_short!("beta")
}
pub fn p_gamma() -> Symbol {
    symbol_short!("gamma")
}

/// Re-exported so submodules do not each need the import list.
pub use soroban_sdk::testutils::Ledger as LedgerTestutils;
pub type E = VaultError;
