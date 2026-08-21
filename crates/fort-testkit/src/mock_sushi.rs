//! A mock Sushi v3 factory and pool.
//!
//! Every signature here was read from the deployed mainnet pool
//! `CDNHCFJ6LGPV4OWZL2SAQPFQHAUFFVMWGBZFVPA5Z5HTL4A6RWEZYNM4` and factory
//! `CD3KRKGDRVWPXVB3VXLUMQKMX6XZ6Q2H334IVZD4XXNAMKSRVQL5GLYF` on 2026-08-11
//! (RESEARCH.md §11.1). Faithful in the four respects that shape the adapter:
//!
//! 1. **`swap` has no `min_out` and no `deadline`.** Slippage is a price limit,
//!    the Uniswap v3 way. A mock that enforced a minimum would have hidden the
//!    fact that the adapter is the *only* thing bounding the trade.
//! 2. **`recipient` is a separate parameter from `sender`.** Output goes
//!    straight to the beneficiary — Class A, no sweep for the primary output.
//! 3. **Signed `SwapResult`.** `amount0`/`amount1` are deltas from the *pool's*
//!    point of view: positive is what the pool received, negative is what it
//!    paid out. An adapter reading them as absolute amounts would be wrong, and
//!    this mock returns the real signs so that mistake fails a test.
//! 4. **The pool supplies its own oracle hints.** `get_oracle_hints()` exists on
//!    the deployed contract, so an adapter never has to invent an `OracleHints`
//!    it does not understand.
//!
//! The pull is a real `transfer(sender → pool)` made by the **pool**, so an
//! adapter acting as `sender` must authorize that sub-invocation as the current
//! contract.

use soroban_sdk::token::{StellarAssetClient, TokenClient};
use soroban_sdk::{contract, contractimpl, contracttype, Address, Env, Map, U256};

/// Mirrors the deployed `OracleHints`.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OracleHints {
    pub checkpoint: u32,
    pub checkpoint_min: u32,
    pub slot: u128,
}

/// Mirrors the deployed `Slot0`.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Slot0 {
    pub sqrt_price_x96: U256,
    pub tick: i32,
}

/// Mirrors the deployed `SwapResult`.
///
/// Signs are from the pool's perspective, as in Uniswap v3.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SwapResult {
    pub amount0: i128,
    pub amount1: i128,
    pub liquidity: u128,
    pub sqrt_price_x96: U256,
    pub tick: i32,
}

#[contracttype]
#[derive(Clone)]
enum FKey {
    /// `(token_a, token_b, fee)` -> pool.
    Pool(Address, Address, u32),
}

#[contract]
pub struct MockSushiFactory;

#[contractimpl]
impl MockSushiFactory {
    /// Registers a pool under both token orderings, because the real factory
    /// answers `get_pool(a, b, fee)` and `get_pool(b, a, fee)` alike.
    pub fn register(env: Env, token_a: Address, token_b: Address, fee: u32, pool: Address) {
        env.storage()
            .persistent()
            .set(&FKey::Pool(token_a.clone(), token_b.clone(), fee), &pool);
        env.storage()
            .persistent()
            .set(&FKey::Pool(token_b, token_a, fee), &pool);
    }

    /// `Option<Address>` — the real signature. A missing pool is `None`, not a
    /// panic, so an adapter has to handle it rather than trap.
    pub fn get_pool(env: Env, token_a: Address, token_b: Address, fee: u32) -> Option<Address> {
        env.storage()
            .persistent()
            .get(&FKey::Pool(token_a, token_b, fee))
    }
}

#[contracttype]
#[derive(Clone)]
enum PKey {
    Token0,
    Token1,
    Fee,
    Rate,
    Fail,
    Hints,
}

#[contract]
pub struct MockSushiPool;

#[contractimpl]
impl MockSushiPool {
    /// `rate_bps` scales output against input, so a test can force the adapter's
    /// own `min_out` check to fire — which is the only check there is.
    pub fn init(env: Env, token0: Address, token1: Address, fee: u32, rate_bps: u32) {
        env.storage().instance().set(&PKey::Token0, &token0);
        env.storage().instance().set(&PKey::Token1, &token1);
        env.storage().instance().set(&PKey::Fee, &fee);
        env.storage().instance().set(&PKey::Rate, &rate_bps);
        env.storage().instance().set(&PKey::Fail, &false);
        env.storage().instance().set(
            &PKey::Hints,
            &OracleHints {
                checkpoint: 7,
                checkpoint_min: 3,
                slot: 11,
            },
        );
    }

    pub fn set_failing(env: Env, failing: bool) {
        env.storage().instance().set(&PKey::Fail, &failing);
    }

    pub fn token0(env: Env) -> Address {
        env.storage().instance().get(&PKey::Token0).unwrap()
    }

    pub fn token1(env: Env) -> Address {
        env.storage().instance().get(&PKey::Token1).unwrap()
    }

    pub fn fee(env: Env) -> u32 {
        env.storage().instance().get(&PKey::Fee).unwrap()
    }

    /// The pool's own hints. An adapter reads these rather than inventing them.
    pub fn get_oracle_hints(env: Env) -> OracleHints {
        env.storage().instance().get(&PKey::Hints).unwrap()
    }

    pub fn slot0(env: Env) -> Slot0 {
        Slot0 {
            sqrt_price_x96: U256::from_u32(&env, 1),
            tick: 0,
        }
    }

    /// `swap(sender, recipient, zero_for_one, amount_specified, sqrt_price_limit_x96, hints)`.
    ///
    /// No `min_out`, no `deadline` — exactly like the deployed pool. The only
    /// thing that stops a bad trade here is the caller.
    pub fn swap(
        env: Env,
        sender: Address,
        recipient: Address,
        zero_for_one: bool,
        amount_specified: i128,
        sqrt_price_limit_x96: U256,
        _hints: OracleHints,
    ) -> SwapResult {
        if env.storage().instance().get(&PKey::Fail).unwrap_or(false) {
            panic!("mock sushi pool: backend failure");
        }
        sender.require_auth();

        // A zero limit is not a legal v3 bound. Rejecting it here is what makes
        // "the adapter must supply one" testable.
        if sqrt_price_limit_x96 == U256::from_u32(&env, 0) {
            panic!("mock sushi pool: SPL");
        }
        if amount_specified <= 0 {
            panic!("mock sushi pool: AS");
        }

        let token0: Address = env.storage().instance().get(&PKey::Token0).unwrap();
        let token1: Address = env.storage().instance().get(&PKey::Token1).unwrap();
        let (token_in, token_out) = if zero_for_one {
            (token0, token1)
        } else {
            (token1, token0)
        };

        let here = env.current_contract_address();
        // Pulls from `sender`, made by the pool — the leg needing the adapter's
        // invoker-contract authorization.
        TokenClient::new(&env, &token_in).transfer(&sender, &here, &amount_specified);

        let rate: i128 = i128::from(
            env.storage()
                .instance()
                .get::<_, u32>(&PKey::Rate)
                .unwrap_or(10_000),
        );
        let out = amount_specified.saturating_mul(rate) / 10_000;
        if out > 0 {
            // Paid to `recipient`, which is how output reaches the user without
            // the adapter ever holding it.
            StellarAssetClient::new(&env, &token_out).mint(&recipient, &out);
        }

        // Signed from the pool's point of view: it received `amount_specified`
        // of the input and paid out `out`.
        let (amount0, amount1) = if zero_for_one {
            (amount_specified, -out)
        } else {
            (-out, amount_specified)
        };
        SwapResult {
            amount0,
            amount1,
            liquidity: 1_000_000,
            sqrt_price_x96: U256::from_u32(&env, 1),
            tick: 0,
        }
    }

    /// Present so a test can prove the adapter does **not** reach for it: the
    /// prefunded path requires the pool to have authorized a router
    /// (`set_router_authorized`), which FORTRESS is not.
    pub fn quote_exact_input(env: Env, _zero_for_one: bool, amount_in: i128) -> i128 {
        let rate: i128 = i128::from(
            env.storage()
                .instance()
                .get::<_, u32>(&PKey::Rate)
                .unwrap_or(10_000),
        );
        amount_in.saturating_mul(rate) / 10_000
    }

    /// Unused by the adapter; here so the mock's surface does not imply the pool
    /// is simpler than it is.
    pub fn positions(env: Env) -> Map<Address, i128> {
        Map::new(&env)
    }
}
