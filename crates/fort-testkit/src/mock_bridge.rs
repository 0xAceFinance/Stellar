//! A mock Allbridge Core bridge.
//!
//! Faithful to the `swap_and_bridge` signature read from the deployed mainnet
//! contract in RESEARCH.md §6.4, in the respects an adapter can get wrong:
//!
//! 1. `sender.require_auth()`, and the token pull is a real `transfer` **made by
//!    the bridge** — so an adapter acting as sender must authorize that
//!    sub-invocation as the current contract.
//! 2. Amounts are `u128`, not `i128`. The conversion is the adapter's problem
//!    and this mock will not paper over it.
//! 3. **Nothing comes back.** Value leaves; there is no output on this chain to
//!    measure. That is the whole reason `ValueKind::None` exists.
//!
//! It records every message so a test can assert what was sent — above all the
//! nonce, which is the field the adapter must derive rather than accept.

// `swap_and_bridge` takes ten arguments. That is Allbridge's shape, read from
// the deployed contract, not a choice available to a mock of it — and the lint
// fires again on each macro-generated client and spec function.
#![allow(clippy::too_many_arguments)]

use soroban_sdk::token::TokenClient;
use soroban_sdk::{contract, contractimpl, contracttype, Address, BytesN, Env, Vec, U256};

/// One recorded send.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Sent {
    pub sender: Address,
    pub token: Address,
    pub amount: u128,
    pub recipient: BytesN<32>,
    pub destination_chain_id: u32,
    pub receive_token: BytesN<32>,
    pub nonce: U256,
    pub gas_amount: u128,
    pub fee_token_amount: u128,
}

#[contracttype]
#[derive(Clone)]
enum Key {
    Log,
    Fail,
    /// Makes the bridge pull less than it was told, standing in for a backend
    /// that silently short-changes the caller.
    ShortPullBps,
}

#[contract]
pub struct MockBridge;

#[contractimpl]
impl MockBridge {
    pub fn init(env: Env) {
        env.storage().instance().set(&Key::Fail, &false);
        env.storage().instance().set(&Key::ShortPullBps, &10_000u32);
        env.storage()
            .instance()
            .set(&Key::Log, &Vec::<Sent>::new(&env));
    }

    pub fn set_failing(env: Env, failing: bool) {
        env.storage().instance().set(&Key::Fail, &failing);
    }

    /// Below 10_000 the bridge takes less than the amount it was given, leaving
    /// a residual in the adapter.
    pub fn set_short_pull_bps(env: Env, bps: u32) {
        env.storage().instance().set(&Key::ShortPullBps, &bps);
    }

    pub fn sent(env: Env) -> Vec<Sent> {
        env.storage()
            .instance()
            .get(&Key::Log)
            .unwrap_or_else(|| Vec::new(&env))
    }

    pub fn swap_and_bridge(
        env: Env,
        sender: Address,
        token: Address,
        amount: u128,
        recipient: BytesN<32>,
        destination_chain_id: u32,
        receive_token: BytesN<32>,
        nonce: U256,
        gas_amount: u128,
        fee_token_amount: u128,
    ) {
        if env.storage().instance().get(&Key::Fail).unwrap_or(false) {
            panic!("mock bridge: backend failure");
        }
        sender.require_auth();

        let bps: u32 = env
            .storage()
            .instance()
            .get(&Key::ShortPullBps)
            .unwrap_or(10_000);
        let pulled = (amount as i128).saturating_mul(i128::from(bps)) / 10_000;
        if pulled > 0 {
            let here = env.current_contract_address();
            // Pulls from `sender`. This is the leg needing the adapter's
            // invoker-contract authorization.
            TokenClient::new(&env, &token).transfer(&sender, &here, &pulled);
        }

        let mut log = Self::sent(env.clone());
        log.push_back(Sent {
            sender,
            token,
            amount,
            recipient,
            destination_chain_id,
            receive_token,
            nonce,
            gas_amount,
            fee_token_amount,
        });
        env.storage().instance().set(&Key::Log, &log);
    }
}
