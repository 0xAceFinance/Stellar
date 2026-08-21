//! `fort-strategy-executor` tests.
//!
//! # What drives these tests
//!
//! Steps run through real adapters: `soroswap-adapter` over `MockSoroswapRouter`
//! for the swap legs that chain a strategy together, `blend-supply-adapter` over
//! `MockBlendPool` for position legs, and `blend-strategy-adapter` for the
//! output-only actions. The mocks stand in for venues, never for FORTRESS
//! contracts.
//!
//! This is the contract where that matters most. A strategy is a sequence of
//! adapter calls chained by live balance reads, so an adapter that pays whoever
//! it is told — as a stand-in naturally would — makes every link look sound. The
//! real ones do not all behave that way: Soroswap's `to` is the payer as well as
//! the recipient, and Blend's `from` is the position owner, which is why
//! `test::integration` records a constraint that only surfaced once a real
//! adapter was in the loop.
//!
//! [`Fixture::add_hostile`] appears only where the check under test exists
//! because an adapter can misreport its own work.

extern crate std;

use blend_supply_adapter::{BlendSupplyAdapter, BlendSupplyAdapterClient};
use fort_interfaces::{
    Action, AdapterParams, AmountSource, BlendOp, BlendStrategyParams, PoolParams, SoroswapParams,
    ValueKind,
};
use fort_testkit::hostile_adapter::{HostileAdapter, HostileAdapterClient, HostileBehaviour};
use fort_testkit::{
    balance, mint, register_token, MockBlendPool, MockBlendPoolClient, MockSoroswapRouter,
    MockSoroswapRouterClient,
};
use soroban_sdk::testutils::{Address as _, Ledger as _};
use soroban_sdk::{symbol_short, vec, Address, Env, Symbol, Vec};

use crate::{
    ExecutorError, FortStrategyExecutor, FortStrategyExecutorClient, OutputTarget, Step, StepAmount,
};

mod integration;
mod steps;
mod sweep;

pub const FOREVER: u64 = u64::MAX;

pub struct Fixture {
    pub env: Env,
    pub executor: Address,
    pub client: FortStrategyExecutorClient<'static>,
    pub owner: Address,
    pub user: Address,
    pub usdc: Address,
    pub admin: Address,
    /// The `MockSoroswapRouter` the default swap adapter is pointed at. It mints
    /// the output side of every swap, so it administers those tokens.
    pub dex: Address,
    pair: Address,
}

impl Fixture {
    pub fn new() -> Self {
        let env = Env::default();
        env.mock_all_auths_allowing_non_root_auth();

        let admin = Address::generate(&env);
        let owner = Address::generate(&env);
        let user = Address::generate(&env);
        let usdc = register_token(&env, &admin);

        let executor = env.register(FortStrategyExecutor, ());
        let client = FortStrategyExecutorClient::new(&env, &executor);
        client.initialize(&owner);

        let pair = Address::generate(&env);
        let dex = env.register(MockSoroswapRouter, ());
        MockSoroswapRouterClient::new(&env, &dex).init(&10_000, &pair);

        Self {
            env,
            executor,
            client,
            owner,
            user,
            usdc,
            admin,
            dex,
            pair,
        }
    }

    /// Registers a real `soroswap-adapter` under `key`, pointed at the shared
    /// DEX. Swap steps carry the path in their params, so one adapter serves
    /// every pair.
    pub fn add_swap(&self, key: Symbol) -> Address {
        self.add_swap_on(key, &self.dex)
    }

    /// The same, against a DEX of its own — for a leg that has to price
    /// differently from the rest of the strategy, or fail on its own.
    pub fn add_swap_at(&self, key: Symbol, rate_bps: u32) -> (Address, Address) {
        let dex = self.env.register(MockSoroswapRouter, ());
        MockSoroswapRouterClient::new(&self.env, &dex).init(&rate_bps, &self.pair);
        let adapter = self.add_swap_on(key, &dex);
        (adapter, dex)
    }

    fn add_swap_on(&self, key: Symbol, dex: &Address) -> Address {
        let adapter = self.env.register(soroswap_adapter::SoroswapAdapter, ());
        let client = soroswap_adapter::SoroswapAdapterClient::new(&self.env, &adapter);
        // One adapter, one caller — how these must be deployed.
        client.initialize(&self.owner, &self.executor);
        client.allow_router(dex);
        self.client.register_protocol(&key, &adapter);
        adapter
    }

    /// Registers a real `blend-supply-adapter` under `key`: the position path.
    /// `asset` is what the pool is asked to hold — usually the base asset, but a
    /// chained strategy can supply an intermediate one.
    pub fn add_blend(&self, key: Symbol, rate_bps: u32, asset: &Address) -> BlendVenue {
        let pool = self.env.register(MockBlendPool, ());
        MockBlendPoolClient::new(&self.env, &pool).init(&rate_bps);
        // The pool pays out withdrawals from its own holdings.
        mint(&self.env, asset, &pool, 1_000_000);

        let adapter = self.env.register(BlendSupplyAdapter, ());
        let client = BlendSupplyAdapterClient::new(&self.env, &adapter);
        client.initialize(&self.owner, &self.executor);
        client.allow_pool(&pool);
        self.client.register_protocol(&key, &adapter);

        BlendVenue {
            env: self.env.clone(),
            adapter,
            pool,
            asset: asset.clone(),
        }
    }

    /// Registers a real `blend-strategy-adapter` under `key`, for the
    /// collateral-and-debt actions — including [`Action::Borrow`], which takes
    /// no input transfer.
    pub fn add_blend_strategy(&self, key: Symbol, token: &Address) -> BlendVenue {
        let pool = self.env.register(MockBlendPool, ());
        MockBlendPoolClient::new(&self.env, &pool).init(&10_000);
        mint(&self.env, token, &pool, 1_000_000);

        let adapter = self
            .env
            .register(blend_strategy_adapter::BlendStrategyAdapter, ());
        let client = blend_strategy_adapter::BlendStrategyAdapterClient::new(&self.env, &adapter);
        client.initialize(&self.owner, &self.executor);
        client.allow_pool(&pool);
        self.client.register_protocol(&key, &adapter);

        BlendVenue {
            env: self.env.clone(),
            adapter,
            pool,
            asset: token.clone(),
        }
    }

    /// Registers an adapter that **misreports its own work**. Only for the
    /// checks that exist because an adapter can lie.
    pub fn add_hostile(
        &self,
        key: Symbol,
        token_out: &Address,
        behaviour: HostileBehaviour,
    ) -> Address {
        let adapter = self.env.register(HostileAdapter, ());
        HostileAdapterClient::new(&self.env, &adapter).init(&self.executor, token_out, &behaviour);
        self.client.register_protocol(&key, &adapter);
        adapter
    }

    /// A token the shared DEX can mint, so it can be the output side of a swap.
    pub fn token(&self) -> Address {
        register_token(&self.env, &self.dex)
    }

    /// A token nothing can mint but the fixture — for stray-balance tests.
    pub fn inert_token(&self) -> Address {
        register_token(&self.env, &self.admin)
    }

    pub fn fund_user(&self, amount: i128) {
        mint(&self.env, &self.usdc, &self.user, amount);
    }

    pub fn usdc_balance(&self, of: &Address) -> i128 {
        balance(&self.env, &self.usdc, of)
    }
}

/// A real Blend adapter and the mock pool behind it.
pub struct BlendVenue {
    env: Env,
    pub adapter: Address,
    pub pool: Address,
    pub asset: Address,
}

impl BlendVenue {
    pub fn params(&self) -> AdapterParams {
        AdapterParams::BlendSupply(PoolParams {
            pool: self.pool.clone(),
        })
    }

    /// Parameters for a `blend-strategy-adapter` call: one request, amount taken
    /// from what the step passes in.
    pub fn strategy_params(&self, request_type: u32) -> AdapterParams {
        AdapterParams::BlendStrategy(BlendStrategyParams {
            pool: self.pool.clone(),
            ops: vec![
                &self.env,
                BlendOp {
                    request_type,
                    asset: self.asset.clone(),
                    amount: AmountSource::FromInput,
                },
            ],
        })
    }

    pub fn position(&self, of: &Address) -> i128 {
        MockBlendPoolClient::new(&self.env, &self.pool)
            .get_positions(of)
            .supply
            .get(self.asset.clone())
            .unwrap_or(0)
    }

    pub fn debt(&self, of: &Address) -> i128 {
        MockBlendPoolClient::new(&self.env, &self.pool)
            .get_positions(of)
            .liabilities
            .get(self.asset.clone())
            .unwrap_or(0)
    }
}

/// A swap step that keeps its proceeds with the executor.
///
/// `params` carry the router and the path — the amount never comes from them
/// (I6); the executor computes it from the live balance.
pub fn step(
    f: &Fixture,
    protocol: Symbol,
    token_in: &Address,
    amount: StepAmount,
    token_out: &Address,
    min_out: i128,
) -> Step {
    Step {
        protocol,
        action: Action::Swap,
        token_in: token_in.clone(),
        amount,
        output_kind: ValueKind::Token,
        token_out: token_out.clone(),
        min_out,
        output_to: OutputTarget::Executor,
        params: swap_params(f, &f.dex, token_in, token_out),
    }
}

/// The same, delivering to the user.
pub fn terminal(
    f: &Fixture,
    protocol: Symbol,
    token_in: &Address,
    amount: StepAmount,
    token_out: &Address,
    min_out: i128,
) -> Step {
    Step {
        output_to: OutputTarget::User,
        ..step(f, protocol, token_in, amount, token_out, min_out)
    }
}

/// Swap params against a specific DEX, for a leg registered with `add_swap_at`.
pub fn swap_params(
    f: &Fixture,
    dex: &Address,
    token_in: &Address,
    token_out: &Address,
) -> AdapterParams {
    AdapterParams::Soroswap(SoroswapParams {
        router: dex.clone(),
        path: vec![&f.env, token_in.clone(), token_out.clone()],
        deadline: FOREVER,
    })
}

/// A step with no venue parameters, for the hostile adapter, which takes none.
pub fn bare_step(
    protocol: Symbol,
    action: Action,
    token_in: &Address,
    amount: StepAmount,
    token_out: &Address,
    min_out: i128,
    output_to: OutputTarget,
) -> Step {
    Step {
        protocol,
        action,
        token_in: token_in.clone(),
        amount,
        output_kind: ValueKind::Token,
        token_out: token_out.clone(),
        min_out,
        output_to,
        params: AdapterParams::None,
    }
}

pub fn none(env: &Env) -> Vec<Address> {
    Vec::new(env)
}

pub fn p_a() -> Symbol {
    symbol_short!("a")
}
pub fn p_b() -> Symbol {
    symbol_short!("b")
}
pub fn p_c() -> Symbol {
    symbol_short!("c")
}

pub type E = ExecutorError;
