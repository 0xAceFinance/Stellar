//! A mock Soroswap router.
//!
//! Faithful to `soroswap/core`'s router in the one respect that shaped the
//! adapter, and which the signature actively hides:
//!
//! ```text
//! to.require_auth();
//! TokenClient::new(&e, &path.get(0).unwrap()).transfer(&to, &pair, &amounts.get(0).unwrap());
//! ```
//!
//! **`to` is the payer as well as the recipient.** The mock pulls from `to` and
//! pays `to`, so an adapter that passed a beneficiary it is not holding funds
//! for would fail here exactly as it would on-chain. A mock that took funds from
//! its invoker would have hidden the very thing worth testing.
//!
//! The pull is a real `transfer` made by the router, with the pair as
//! destination, so an adapter acting as `to` must authorize that sub-invocation
//! as the current contract.

use soroban_sdk::token::{StellarAssetClient, TokenClient};
use soroban_sdk::{contract, contractimpl, contracttype, Address, Env, Map, Vec};

#[contracttype]
#[derive(Clone)]
enum Key {
    Rate,
    Fail,
    Pairs,
    /// Address standing in for a pair when no explicit one is registered.
    DefaultPair,
}

#[contract]
pub struct MockSoroswapRouter;

#[contractimpl]
impl MockSoroswapRouter {
    /// `rate_bps` scales output against input, so a test can force a slippage
    /// breach. `default_pair` receives the pulled input, standing in for the
    /// first pair contract in the path.
    ///
    /// The router must be admin of every output token it is asked to produce.
    pub fn init(env: Env, rate_bps: u32, default_pair: Address) {
        env.storage().instance().set(&Key::Rate, &rate_bps);
        env.storage().instance().set(&Key::Fail, &false);
        env.storage()
            .instance()
            .set(&Key::DefaultPair, &default_pair);
        env.storage()
            .instance()
            .set(&Key::Pairs, &Map::<Address, Address>::new(&env));
    }

    pub fn set_failing(env: Env, failing: bool) {
        env.storage().instance().set(&Key::Fail, &failing);
    }

    /// Registers the pair `router_pair_for` should answer for `token_a`.
    ///
    /// Lets a test point the adapter at one pair while the router pulls to
    /// another — which is what a wrong authorization looks like from the
    /// outside.
    pub fn set_pair(env: Env, token_a: Address, pair: Address) {
        let mut pairs: Map<Address, Address> = env
            .storage()
            .instance()
            .get(&Key::Pairs)
            .unwrap_or_else(|| Map::new(&env));
        pairs.set(token_a, pair);
        env.storage().instance().set(&Key::Pairs, &pairs);
    }

    pub fn router_pair_for(env: Env, token_a: Address, _token_b: Address) -> Address {
        let pairs: Map<Address, Address> = env
            .storage()
            .instance()
            .get(&Key::Pairs)
            .unwrap_or_else(|| Map::new(&env));
        pairs
            .get(token_a)
            .unwrap_or_else(|| env.storage().instance().get(&Key::DefaultPair).unwrap())
    }

    pub fn swap_exact_tokens_for_tokens(
        env: Env,
        amount_in: i128,
        amount_out_min: i128,
        path: Vec<Address>,
        to: Address,
        deadline: u64,
    ) -> Vec<i128> {
        if env.storage().instance().get(&Key::Fail).unwrap_or(false) {
            panic!("mock soroswap router: backend failure");
        }
        if env.ledger().timestamp() > deadline {
            panic!("mock soroswap router: expired deadline");
        }
        // The real router authorizes `to`, and `to` is who pays.
        to.require_auth();

        let token_in = path.get(0).unwrap();
        let token_out = path.get(path.len() - 1).unwrap();
        let pair = Self::router_pair_for(env.clone(), token_in.clone(), token_out.clone());

        // Pulls FROM `to`. This is the leg needing the adapter's
        // invoker-contract authorization.
        TokenClient::new(&env, &token_in).transfer(&to, &pair, &amount_in);

        let rate: i128 = i128::from(
            env.storage()
                .instance()
                .get::<_, u32>(&Key::Rate)
                .unwrap_or(10_000),
        );
        let out = amount_in.saturating_mul(rate) / 10_000;
        if out < amount_out_min {
            panic!("mock soroswap router: insufficient output amount");
        }
        if out > 0 {
            // Paid to `to` — the same address that funded it.
            StellarAssetClient::new(&env, &token_out).mint(&to, &out);
        }

        let mut amounts = Vec::new(&env);
        amounts.push_back(amount_in);
        amounts.push_back(out);
        amounts
    }
}
