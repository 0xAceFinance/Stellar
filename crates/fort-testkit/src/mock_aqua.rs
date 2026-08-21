//! A mock Aquarius AMM router.
//!
//! Faithful in the four respects that shape the adapter, every one of them read
//! from the deployed router (RESEARCH.md §6.3, §10.3, and a re-read on
//! 2026-08-11 that confirmed these signatures are unchanged even though the
//! router has since grown concentrated pools and gauges):
//!
//! 1. **`u128` throughout.** Amounts and shares are unsigned. FORTRESS is `i128`
//!    everywhere, so every crossing is a checked conversion the adapter has to
//!    get right — a mock using `i128` would have hidden the one arithmetic
//!    hazard this venue actually has.
//! 2. **Token vectors must be sorted by contract address.** The live router
//!    answers an unsorted vector with `Error(Contract, #2002)`. The mock panics
//!    on the same condition, so an adapter that forgets to check fails here too.
//! 3. **`pool_index` is a configuration hash, not an identity** (ADR-014). Two
//!    different token pairs can carry the same index, so this mock is keyed on
//!    `(tokens, pool_index)` together — never on the index alone.
//! 4. **The actor is also the recipient.** `deposit(user, …)` pulls from `user`
//!    and mints shares to `user`; there is no receiver parameter. That is what
//!    makes the adapter Class B and forces the sweep.
//!
//! The share token is a real SAC, so shares are genuinely transferable — the
//! fact ADR-013 hung the Class B design on.

use soroban_sdk::token::{StellarAssetClient, TokenClient};
use soroban_sdk::{contract, contractimpl, contracttype, Address, BytesN, Env, Map, Vec};

#[contracttype]
#[derive(Clone)]
enum Key {
    /// `(tokens, pool_index)` -> share token. Keyed on the pair, per ADR-014.
    Pool(Vec<Address>, BytesN<32>),
    /// Reserves per pool, in `tokens` order.
    Reserves(Vec<Address>, BytesN<32>),
    /// Pending reward for a user in a pool.
    Reward(Address, Vec<Address>, BytesN<32>),
    /// Every `pool_index` registered against a token vector.
    Registry(Vec<Address>),
    Rate,
    Fail,
}

/// Aquarius error codes, from the live router (RESEARCH.md §6.3).
pub const ERR_TOKENS_NOT_SORTED: u32 = 2002;
pub const ERR_POOL_NOT_FOUND: u32 = 301;

#[contract]
pub struct MockAquaRouter;

#[contractimpl]
impl MockAquaRouter {
    /// `rate_bps` scales shares minted against value deposited, so a test can
    /// make the pool under-deliver.
    pub fn init(env: Env, rate_bps: u32) {
        env.storage().instance().set(&Key::Rate, &rate_bps);
        env.storage().instance().set(&Key::Fail, &false);
    }

    pub fn set_failing(env: Env, failing: bool) {
        env.storage().instance().set(&Key::Fail, &failing);
    }

    /// Registers a pool. `share` must be a SAC this router administers, because
    /// depositing mints and withdrawing burns.
    pub fn register_pool(env: Env, tokens: Vec<Address>, pool_index: BytesN<32>, share: Address) {
        Self::require_sorted(&tokens);
        env.storage()
            .persistent()
            .set(&Key::Pool(tokens.clone(), pool_index.clone()), &share);

        let mut reserves: Vec<u128> = Vec::new(&env);
        for _ in tokens.iter() {
            reserves.push_back(0);
        }
        env.storage().persistent().set(
            &Key::Reserves(tokens.clone(), pool_index.clone()),
            &reserves,
        );

        let mut registry: Vec<BytesN<32>> = env
            .storage()
            .persistent()
            .get(&Key::Registry(tokens.clone()))
            .unwrap_or_else(|| Vec::new(&env));
        if !registry.contains(&pool_index) {
            registry.push_back(pool_index);
        }
        env.storage()
            .persistent()
            .set(&Key::Registry(tokens), &registry);
    }

    /// Credits a claimable reward, standing in for emissions accrual.
    pub fn set_reward(
        env: Env,
        user: Address,
        tokens: Vec<Address>,
        pool_index: BytesN<32>,
        amount: u128,
    ) {
        env.storage()
            .persistent()
            .set(&Key::Reward(user, tokens, pool_index), &amount);
    }

    /// The live router rejects an unsorted vector with `Error(Contract, #2002)`,
    /// observed directly against testnet in RESEARCH.md §6.3.
    fn require_sorted(tokens: &Vec<Address>) {
        if tokens.len() < 2 {
            return;
        }
        for i in 1..tokens.len() {
            let prev = tokens.get(i - 1).unwrap();
            let cur = tokens.get(i).unwrap();
            if prev >= cur {
                panic!("mock aqua router: TokensNotSorted (2002)");
            }
        }
    }

    fn share_of(env: &Env, tokens: &Vec<Address>, pool_index: &BytesN<32>) -> Address {
        env.storage()
            .persistent()
            .get(&Key::Pool(tokens.clone(), pool_index.clone()))
            .unwrap_or_else(|| panic!("mock aqua router: PoolNotFound (301)"))
    }

    pub fn share_id(env: Env, tokens: Vec<Address>, pool_index: BytesN<32>) -> Address {
        Self::require_sorted(&tokens);
        Self::share_of(&env, &tokens, &pool_index)
    }

    /// `(pool_index -> pool address)` for a token pair. The adapter uses this to
    /// prove the pool exists for *these* tokens, which is the ADR-014 check.
    pub fn get_pools(env: Env, tokens: Vec<Address>) -> Map<BytesN<32>, Address> {
        Self::require_sorted(&tokens);
        let mut out: Map<BytesN<32>, Address> = Map::new(&env);
        let registry: Vec<BytesN<32>> = env
            .storage()
            .persistent()
            .get(&Key::Registry(tokens.clone()))
            .unwrap_or_else(|| Vec::new(&env));
        for idx in registry.iter() {
            if let Some(share) = env
                .storage()
                .persistent()
                .get::<_, Address>(&Key::Pool(tokens.clone(), idx.clone()))
            {
                out.set(idx, share);
            }
        }
        out
    }

    pub fn get_reserves(env: Env, tokens: Vec<Address>, pool_index: BytesN<32>) -> Vec<u128> {
        Self::require_sorted(&tokens);
        env.storage()
            .persistent()
            .get(&Key::Reserves(tokens, pool_index))
            .unwrap_or_else(|| Vec::new(&env))
    }

    /// `deposit(user, tokens, pool_index, desired_amounts, min_shares)`.
    ///
    /// `user` pays **and** receives. No receiver parameter — the fact that makes
    /// the adapter Class B.
    pub fn deposit(
        env: Env,
        user: Address,
        tokens: Vec<Address>,
        pool_index: BytesN<32>,
        desired_amounts: Vec<u128>,
        min_shares: u128,
    ) -> (Vec<u128>, u128) {
        if env.storage().instance().get(&Key::Fail).unwrap_or(false) {
            panic!("mock aqua router: backend failure");
        }
        Self::require_sorted(&tokens);
        user.require_auth();

        let share = Self::share_of(&env, &tokens, &pool_index);
        let here = env.current_contract_address();
        if desired_amounts.len() != tokens.len() {
            panic!("mock aqua router: BadFee (302)");
        }

        let mut reserves = Self::get_reserves(env.clone(), tokens.clone(), pool_index.clone());
        let mut total: u128 = 0;
        for (i, token) in tokens.iter().enumerate() {
            let want = desired_amounts.get(i as u32).unwrap();
            if want == 0 {
                continue;
            }
            // Pulls from `user`, made by the router — the leg an adapter acting
            // as `user` must authorize as the current contract.
            TokenClient::new(&env, &token).transfer(&user, &here, &(want as i128));
            let current = reserves.get(i as u32).unwrap_or(0);
            reserves.set(i as u32, current + want);
            total += want;
        }
        env.storage().persistent().set(
            &Key::Reserves(tokens.clone(), pool_index.clone()),
            &reserves,
        );

        let rate: u128 = u128::from(
            env.storage()
                .instance()
                .get::<_, u32>(&Key::Rate)
                .unwrap_or(10_000),
        );
        let minted = total * rate / 10_000;
        if minted < min_shares {
            panic!("mock aqua router: InMinNotSatisfied (2005)");
        }
        if minted > 0 {
            StellarAssetClient::new(&env, &share).mint(&user, &(minted as i128));
        }

        (desired_amounts, minted)
    }

    /// `withdraw(user, tokens, pool_index, share_amount, min_amounts)`.
    ///
    /// Burns the caller's shares and pays out every token in the pool.
    pub fn withdraw(
        env: Env,
        user: Address,
        tokens: Vec<Address>,
        pool_index: BytesN<32>,
        share_amount: u128,
        min_amounts: Vec<u128>,
    ) -> Vec<u128> {
        if env.storage().instance().get(&Key::Fail).unwrap_or(false) {
            panic!("mock aqua router: backend failure");
        }
        Self::require_sorted(&tokens);
        user.require_auth();

        let share = Self::share_of(&env, &tokens, &pool_index);
        let here = env.current_contract_address();
        TokenClient::new(&env, &share).burn(&user, &(share_amount as i128));

        let mut reserves = Self::get_reserves(env.clone(), tokens.clone(), pool_index.clone());
        let total: u128 = {
            let mut t = 0u128;
            for r in reserves.iter() {
                t += r;
            }
            t
        };
        let mut paid: Vec<u128> = Vec::new(&env);
        for (i, token) in tokens.iter().enumerate() {
            let reserve = reserves.get(i as u32).unwrap_or(0);
            let amount = reserve
                .checked_mul(share_amount)
                .and_then(|v| v.checked_div(total))
                .unwrap_or(0);
            if let Some(floor) = min_amounts.get(i as u32) {
                if amount < floor {
                    panic!("mock aqua router: OutMinNotSatisfied (2006)");
                }
            }
            if amount > 0 {
                TokenClient::new(&env, &token).transfer(&here, &user, &(amount as i128));
                reserves.set(i as u32, reserve - amount);
            }
            paid.push_back(amount);
        }
        env.storage()
            .persistent()
            .set(&Key::Reserves(tokens, pool_index), &reserves);

        paid
    }

    /// `claim(user, tokens, pool_index) -> u128`. Pays in the first token of the
    /// pool, standing in for the AQUA emission token.
    pub fn claim(env: Env, user: Address, tokens: Vec<Address>, pool_index: BytesN<32>) -> u128 {
        Self::require_sorted(&tokens);
        user.require_auth();

        let key = Key::Reward(user.clone(), tokens.clone(), pool_index);
        let amount: u128 = env.storage().persistent().get(&key).unwrap_or(0);
        if amount > 0 {
            env.storage().persistent().set(&key, &0u128);
            let reward_token = tokens.get(0).unwrap();
            StellarAssetClient::new(&env, &reward_token).mint(&user, &(amount as i128));
        }
        amount
    }
}
