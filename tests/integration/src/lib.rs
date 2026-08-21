//! Shared fixture for the cross-contract journey tests.
//!
//! # What this tier is for, and what it is not
//!
//! Every contract already has unit tests that drive it against mocks. Those
//! prove each contract does what it says. They cannot prove that two contracts
//! agree about what they said — a vault and an adapter can each be internally
//! consistent and still disagree about which token a `Position` output is
//! denominated in, or whether a leg takes an input transfer.
//!
//! So this crate wires the **real** contracts together and drives them the way a
//! user would. The only fakes are the backends at the far edge: `MockBlendPool`
//! and `MockSoroswapRouter`, which stand in for venues that are not ours.
//!
//! # The assertion every journey ends with
//!
//! [`World::assert_nothing_stranded`] — every FORTRESS contract holds zero of
//! every token the journey touched. Invariants I1 and I4 are runtime-asserted
//! inside each contract, but only over the tokens *that contract* knew about. A
//! journey spanning four contracts can strand value in a gap none of them can
//! see alone, and this is the check for that gap.

use fort_testkit::{
    register_token, MockBlendPool, MockBlendPoolClient, MockSep56Vault, MockSep56VaultClient,
    MockSoroswapRouter, MockSoroswapRouterClient,
};
use soroban_sdk::testutils::Address as _;
use soroban_sdk::token::{StellarAssetClient, TokenClient};
use soroban_sdk::{vec, Address, Env, Symbol, Vec};

pub const FOREVER: u64 = u64::MAX;

/// Registry keys, shared so a journey names the same protocol every contract
/// registered.
pub fn key_blend(env: &Env) -> Symbol {
    Symbol::new(env, "blend")
}

pub fn key_soroswap(env: &Env) -> Symbol {
    Symbol::new(env, "soroswap")
}

pub fn key_sep56(env: &Env) -> Symbol {
    Symbol::new(env, "sep56")
}

/// Every deployed contract in one place, plus the two mock venues.
pub struct World {
    pub env: Env,

    pub owner: Address,
    pub user: Address,
    pub fee_recipient: Address,

    pub usdc: Address,
    pub xlm: Address,

    /// `MockBlendPool`, standing in for Blend v2.
    pub pool: Address,
    pub pool_client: MockBlendPoolClient<'static>,
    /// `MockSoroswapRouter`.
    pub router: Address,
    pub pair: Address,
    /// A SEP-56 vault — the second *yield* venue.
    ///
    /// A swap adapter cannot stand in for one: the vault dispatches
    /// `Action::Supply` for a deposit leg, and `soroswap-adapter` supports only
    /// `Action::Swap`. Two yield venues that measure differently — Blend pays a
    /// `Position`, a SEP-56 vault pays transferable shares — is what makes a
    /// split deposit worth testing.
    pub sep56: Address,
    pub sep56_share: Address,

    pub vault: Address,
    pub swap_router: Address,
    pub executor: Address,

    /// One adapter instance per caller — `base::init_caller` binds an adapter to
    /// exactly one, so the vault, the swap router and the executor each get
    /// their own. That is not test scaffolding; it is how these must be
    /// deployed.
    pub vault_blend: Address,
    pub vault_soroswap: Address,
    pub swap_blend: Address,
    pub swap_soroswap: Address,
    pub exec_blend: Address,
    pub exec_soroswap: Address,
    pub vault_sep56: Address,
    pub swap_sep56: Address,
}

impl World {
    /// `swap_rate_bps` scales the Soroswap mock's output; `pool_rate_bps` scales
    /// what Blend credits.
    pub fn new(swap_rate_bps: u32, pool_rate_bps: u32) -> Self {
        let env = Env::default();
        env.mock_all_auths_allowing_non_root_auth();

        let owner = Address::generate(&env);
        let user = Address::generate(&env);
        let fee_recipient = Address::generate(&env);
        let pair = Address::generate(&env);

        // The mocks mint output, so they administer the tokens.
        let minter = Address::generate(&env);
        let usdc = register_token(&env, &minter);
        let xlm = register_token(&env, &minter);

        let pool = env.register(MockBlendPool, ());
        let pool_client = MockBlendPoolClient::new(&env, &pool);
        pool_client.init(&pool_rate_bps);

        let router = env.register(MockSoroswapRouter, ());
        MockSoroswapRouterClient::new(&env, &router).init(&swap_rate_bps, &pair);

        let sep56 = env.register(MockSep56Vault, ());
        MockSep56VaultClient::new(&env, &sep56).init(&usdc, &10_000);
        let sep56_share = sep56.clone();

        let vault = env.register(fort_vault::FortVault, ());
        let swap_router = env.register(fort_swap_router::FortSwapRouter, ());
        let executor = env.register(fort_strategy_executor::FortStrategyExecutor, ());

        let mut w = World {
            env,
            owner,
            user,
            fee_recipient,
            usdc,
            xlm,
            pool,
            pool_client,
            router,
            pair,
            sep56,
            sep56_share,
            vault,
            swap_router,
            executor,
            vault_blend: Address::generate(&Env::default()),
            vault_soroswap: Address::generate(&Env::default()),
            swap_blend: Address::generate(&Env::default()),
            swap_soroswap: Address::generate(&Env::default()),
            exec_blend: Address::generate(&Env::default()),
            exec_soroswap: Address::generate(&Env::default()),
            vault_sep56: Address::generate(&Env::default()),
            swap_sep56: Address::generate(&Env::default()),
        };

        w.vault_blend = w.blend_adapter_for(&w.vault.clone());
        w.vault_soroswap = w.soroswap_adapter_for(&w.vault.clone());
        w.swap_blend = w.blend_adapter_for(&w.swap_router.clone());
        w.swap_soroswap = w.soroswap_adapter_for(&w.swap_router.clone());
        w.exec_blend = w.blend_adapter_for(&w.executor.clone());
        w.exec_soroswap = w.soroswap_adapter_for(&w.executor.clone());
        w.vault_sep56 = w.sep56_adapter_for(&w.vault.clone());
        w.swap_sep56 = w.sep56_adapter_for(&w.swap_router.clone());

        w.wire();
        w
    }

    fn blend_adapter_for(&self, caller: &Address) -> Address {
        let id = self
            .env
            .register(blend_supply_adapter::BlendSupplyAdapter, ());
        let client = blend_supply_adapter::BlendSupplyAdapterClient::new(&self.env, &id);
        client.initialize(&self.owner, caller);
        client.allow_pool(&self.pool);
        id
    }

    fn soroswap_adapter_for(&self, caller: &Address) -> Address {
        let id = self.env.register(soroswap_adapter::SoroswapAdapter, ());
        let client = soroswap_adapter::SoroswapAdapterClient::new(&self.env, &id);
        client.initialize(&self.owner, caller);
        client.allow_router(&self.router);
        id
    }

    fn sep56_adapter_for(&self, caller: &Address) -> Address {
        let id = self
            .env
            .register(sep56_vault_adapter::Sep56VaultAdapter, ());
        let client = sep56_vault_adapter::Sep56VaultAdapterClient::new(&self.env, &id);
        client.initialize(&self.owner, caller);
        client.allow_vault(&self.sep56);
        id
    }

    fn wire(&self) {
        let blend = key_blend(&self.env);
        let soroswap = key_soroswap(&self.env);

        let vault = fort_vault::FortVaultClient::new(&self.env, &self.vault);
        vault.initialize(&self.owner, &self.usdc, &self.fee_recipient);
        vault.register_protocol(&blend, &self.vault_blend);
        vault.register_protocol(&soroswap, &self.vault_soroswap);
        vault.register_protocol(&key_sep56(&self.env), &self.vault_sep56);

        let sr = fort_swap_router::FortSwapRouterClient::new(&self.env, &self.swap_router);
        sr.initialize(&self.owner, &self.usdc, &self.fee_recipient);
        sr.register_protocol(&blend, &self.swap_blend);
        sr.register_protocol(&soroswap, &self.swap_soroswap);
        sr.register_protocol(&key_sep56(&self.env), &self.swap_sep56);

        let ex = fort_strategy_executor::FortStrategyExecutorClient::new(&self.env, &self.executor);
        ex.initialize(&self.owner);
        ex.register_protocol(&blend, &self.exec_blend);
        ex.register_protocol(&soroswap, &self.exec_soroswap);
    }

    pub fn mint(&self, token: &Address, to: &Address, amount: i128) {
        StellarAssetClient::new(&self.env, token).mint(to, &amount);
    }

    pub fn balance(&self, token: &Address, of: &Address) -> i128 {
        TokenClient::new(&self.env, token).balance(of)
    }

    /// Every FORTRESS contract in the world. Deliberately includes the adapters:
    /// an adapter that kept an input is the stuck-balance finding class, and it
    /// would not show up in a check that only looked at the top-level contracts.
    pub fn fortress_contracts(&self) -> Vec<Address> {
        vec![
            &self.env,
            self.vault.clone(),
            self.swap_router.clone(),
            self.executor.clone(),
            self.vault_blend.clone(),
            self.vault_soroswap.clone(),
            self.swap_blend.clone(),
            self.swap_soroswap.clone(),
            self.exec_blend.clone(),
            self.exec_soroswap.clone(),
            self.vault_sep56.clone(),
            self.swap_sep56.clone(),
        ]
    }

    /// I1 and I4, across the whole journey rather than one call.
    pub fn assert_nothing_stranded(&self) {
        for holder in self.fortress_contracts().iter() {
            for token in [&self.usdc, &self.xlm] {
                let held = self.balance(token, &holder);
                assert_eq!(
                    held, 0,
                    "contract {holder:?} stranded {held} of a token the journey touched"
                );
            }
        }
    }

    /// The user's Blend supply position, which is not a token and cannot be
    /// read from a balance.
    pub fn blend_supply(&self, of: &Address, asset: &Address) -> i128 {
        self.pool_client
            .get_positions(of)
            .supply
            .get(asset.clone())
            .unwrap_or(0)
    }
}
