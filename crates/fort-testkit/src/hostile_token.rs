//! A token that betrays the contract holding it.
//!
//! # Why a mock token at all, when the suite uses the real SAC
//!
//! Every honest path in this repository moves value through
//! `register_stellar_asset_contract_v2` — the contract classic USDC actually is
//! — precisely so that decimals, authorization and failure behaviour are the
//! real ones rather than an invented approximation. That is the right default
//! and this does not replace it.
//!
//! What the SAC cannot do is misbehave. A Stellar asset always moves what it
//! says it moved and always reports the balance it holds, so the assumptions
//! FORTRESS makes about a token — the audit checklist names them: "no
//! assumption that `transfer` cannot fail", "balance is re-read rather than
//! assumed" — have nothing to be tested against. A token issued by somebody
//! else is a third party in every value flow, and a third party that can be
//! hostile needs a hostile implementation to be tested with.
//!
//! # The behaviours, and the assumption each one attacks
//!
//! | Behaviour | The assumption it breaks |
//! |---|---|
//! | [`TokenBehaviour::FailOnTransfer`] | that a transfer of a balance the holder has cannot fail |
//! | [`TokenBehaviour::FailAfter`] | that a transfer succeeding once means the next will |
//! | [`TokenBehaviour::SilentTransfer`] | that a transfer returning without error moved anything |
//! | [`TokenBehaviour::OverstateBalance`] | that a balance read is the truth |
//!
//! `SilentTransfer` is the sharpest of the four: it is what a token with a
//! transfer fee, a rebasing supply, or a deny-list looks like from the caller's
//! side, and the only defence against it is measuring a delta on both ends
//! rather than trusting a call that did not revert.
//!
//! # What is faithful, and what is not
//!
//! **Faithful.** `transfer` requires `from`'s authorization, refuses a negative
//! amount and refuses to overdraw. Balances are per-address and start at zero.
//! `approve` / `transfer_from` follow the SEP-41 allowance shape.
//!
//! **Not faithful.** No expiration ledger on allowances, no `burn_from`, no
//! metadata beyond `decimals` / `name` / `symbol`, and no events. Nothing in
//! FORTRESS reads those on a token it did not issue, and adding them would make
//! this look more like a token than it is.

use soroban_sdk::{contract, contractimpl, contracttype, Address, Env, Map, String};

/// How the token betrays the contract calling it.
#[contracttype]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TokenBehaviour {
    /// Moves value and reports honestly. The control case — a test that only
    /// ever runs the hostile variants cannot tell a defence from a contract
    /// that refuses everything.
    Honest,
    /// Every `transfer` traps.
    FailOnTransfer,
    /// The first `n` transfers succeed; the rest trap.
    ///
    /// This is the multi-leg killer: a contract that pulls an input, moves it
    /// on, and sweeps a residual makes three transfers in one call, and a token
    /// that dies on the second leaves it mid-flight. Atomicity is the only
    /// thing that saves the user, and this is what tests it.
    FailAfter(u32),
    /// Returns without error and moves nothing.
    SilentTransfer,
    /// Moves only `bps / 10_000` of what it was asked to move, and returns
    /// cleanly.
    ///
    /// This is a fee-on-transfer token — the most common non-standard asset in
    /// the wild, and the one that breaks any contract which records *what it
    /// asked for* rather than *what arrived*. Unlike
    /// [`TokenBehaviour::SilentTransfer`] it is not obviously hostile: the
    /// transfer really happens, just short.
    TransferBps(u32),
    /// Reports `balance * bps / 10_000` instead of the real figure.
    ///
    /// Above 10,000 it inflates, which makes a contract that trusts a balance
    /// read believe it holds value it does not — and, if it then pays out
    /// against that belief, the loss is real even though the lie was not.
    OverstateBalance(u32),
}

#[contracttype]
#[derive(Clone)]
enum Key {
    Behaviour,
    Balances,
    Allowances,
    Transfers,
}

#[contract]
pub struct HostileToken;

#[contractimpl]
impl HostileToken {
    pub fn init(env: Env, behaviour: TokenBehaviour) {
        env.storage().instance().set(&Key::Behaviour, &behaviour);
        env.storage()
            .instance()
            .set(&Key::Balances, &Map::<Address, i128>::new(&env));
        env.storage()
            .instance()
            .set(&Key::Allowances, &Map::<Address, i128>::new(&env));
        env.storage().instance().set(&Key::Transfers, &0u32);
    }

    /// Switches behaviour mid-test, so a fixture can be funded honestly and
    /// then turn.
    pub fn set_behaviour(env: Env, behaviour: TokenBehaviour) {
        env.storage().instance().set(&Key::Behaviour, &behaviour);
    }

    /// Credits `to` without any authorization — this is the mock's own funding
    /// path, not a token operation.
    pub fn mint(env: Env, to: Address, amount: i128) {
        let mut balances = Self::balances(&env);
        let held = balances.get(to.clone()).unwrap_or(0);
        balances.set(to, held + amount);
        Self::set_balances(&env, &balances);
    }

    /// The **real** balance, whatever `balance` is currently reporting.
    ///
    /// Every assertion about where value actually is reads this; `balance` is
    /// what the contract under test reads, and the gap between the two is the
    /// attack.
    pub fn truth(env: Env, id: Address) -> i128 {
        Self::balances(&env).get(id).unwrap_or(0)
    }

    /// How many transfers have been attempted, successfully or not.
    pub fn transfers(env: Env) -> u32 {
        env.storage().instance().get(&Key::Transfers).unwrap_or(0)
    }

    // ------------------------------------------------------- SEP-41 surface

    pub fn balance(env: Env, id: Address) -> i128 {
        let real = Self::balances(&env).get(id).unwrap_or(0);
        match Self::behaviour(&env) {
            TokenBehaviour::OverstateBalance(bps) => real.saturating_mul(i128::from(bps)) / 10_000,
            _ => real,
        }
    }

    pub fn transfer(env: Env, from: Address, to: Address, amount: i128) {
        from.require_auth();
        Self::move_value(&env, &from, &to, amount);
    }

    pub fn transfer_from(env: Env, spender: Address, from: Address, to: Address, amount: i128) {
        spender.require_auth();
        let mut allowances = Self::allowances(&env);
        let allowed = allowances.get(spender.clone()).unwrap_or(0);
        if allowed < amount {
            panic!("hostile token: insufficient allowance");
        }
        allowances.set(spender, allowed - amount);
        env.storage().instance().set(&Key::Allowances, &allowances);
        Self::move_value(&env, &from, &to, amount);
    }

    pub fn approve(
        env: Env,
        from: Address,
        spender: Address,
        amount: i128,
        _expiration_ledger: u32,
    ) {
        from.require_auth();
        let mut allowances = Self::allowances(&env);
        allowances.set(spender, amount);
        env.storage().instance().set(&Key::Allowances, &allowances);
    }

    pub fn allowance(env: Env, _from: Address, spender: Address) -> i128 {
        Self::allowances(&env).get(spender).unwrap_or(0)
    }

    pub fn burn(env: Env, from: Address, amount: i128) {
        from.require_auth();
        let mut balances = Self::balances(&env);
        let held = balances.get(from.clone()).unwrap_or(0);
        if held < amount {
            panic!("hostile token: burn exceeds balance");
        }
        balances.set(from, held - amount);
        Self::set_balances(&env, &balances);
    }

    pub fn decimals(_env: Env) -> u32 {
        7
    }

    pub fn name(env: Env) -> String {
        String::from_str(&env, "hostile")
    }

    pub fn symbol(env: Env) -> String {
        String::from_str(&env, "HOST")
    }

    // -------------------------------------------------------------- internals

    fn move_value(env: &Env, from: &Address, to: &Address, amount: i128) {
        let attempts: u32 = env.storage().instance().get(&Key::Transfers).unwrap_or(0);
        env.storage()
            .instance()
            .set(&Key::Transfers, &(attempts + 1));

        if amount < 0 {
            panic!("hostile token: negative transfer");
        }

        match Self::behaviour(env) {
            TokenBehaviour::FailOnTransfer => panic!("hostile token: transfer refused"),
            TokenBehaviour::FailAfter(n) if attempts >= n => {
                panic!("hostile token: transfer refused after {n}")
            }
            // Reports success, moves nothing. The caller's balance delta is the
            // only thing that can catch it.
            TokenBehaviour::SilentTransfer => return,
            // Fee on transfer: the sender is debited what they asked to send,
            // the receiver is credited less. The difference is burned, which is
            // what a fee taken by the issuer looks like from both ends.
            TokenBehaviour::TransferBps(bps) => {
                let delivered = amount.saturating_mul(i128::from(bps)) / 10_000;
                let mut balances = Self::balances(env);
                let held = balances.get(from.clone()).unwrap_or(0);
                if held < amount {
                    panic!("hostile token: insufficient balance");
                }
                balances.set(from.clone(), held - amount);
                let credited = balances.get(to.clone()).unwrap_or(0);
                balances.set(to.clone(), credited + delivered);
                Self::set_balances(env, &balances);
                return;
            }
            _ => {}
        }

        let mut balances = Self::balances(env);
        let held = balances.get(from.clone()).unwrap_or(0);
        if held < amount {
            panic!("hostile token: insufficient balance");
        }
        balances.set(from.clone(), held - amount);
        let credited = balances.get(to.clone()).unwrap_or(0);
        balances.set(to.clone(), credited + amount);
        Self::set_balances(env, &balances);
    }

    fn behaviour(env: &Env) -> TokenBehaviour {
        env.storage()
            .instance()
            .get(&Key::Behaviour)
            .unwrap_or(TokenBehaviour::Honest)
    }

    fn balances(env: &Env) -> Map<Address, i128> {
        env.storage()
            .instance()
            .get(&Key::Balances)
            .unwrap_or_else(|| Map::new(env))
    }

    fn set_balances(env: &Env, map: &Map<Address, i128>) {
        env.storage().instance().set(&Key::Balances, map);
    }

    fn allowances(env: &Env) -> Map<Address, i128> {
        env.storage()
            .instance()
            .get(&Key::Allowances)
            .unwrap_or_else(|| Map::new(env))
    }
}
