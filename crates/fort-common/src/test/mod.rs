//! Test harness for `fort-common`.
//!
//! These are library functions, not contract entry points, so they need a
//! contract context to reach storage and `current_contract_address`. Rather than
//! wrap every function in a throwaway contract method, tests register one empty
//! contract and run assertions inside `env.as_contract`, which gives the same
//! host context with none of the boilerplate.

use soroban_sdk::testutils::{Address as _, Ledger as _};
use soroban_sdk::{contract, contractimpl, Address, Env};

mod allowlist;
mod deadline;
mod math;
mod ownership;
mod pause;
mod sweep;
mod timelock;
mod ttl;
mod upgrade;

#[contract]
pub struct Harness;

#[contractimpl]
impl Harness {}

/// Registers the harness and mocks all authorization.
///
/// Auth *shape* is asserted in the contract crates, where there is a real auth
/// tree to assert against. Here the concern is logic, so auth is mocked out of
/// the way — with one deliberate exception in the ownership suite, which turns
/// mocking off to prove `require_auth` is actually reached.
pub fn setup() -> (Env, Address) {
    let env = Env::default();
    env.mock_all_auths();
    let id = env.register(Harness, ());
    (env, id)
}

/// Same, without mocked auth.
pub fn setup_unmocked() -> (Env, Address) {
    let env = Env::default();
    let id = env.register(Harness, ());
    (env, id)
}

/// A fresh random address.
pub fn addr(env: &Env) -> Address {
    Address::generate(env)
}

/// Runs one owner-gated call in its own invocation frame.
///
/// Soroban permits `require_auth` for a given address **at most once per
/// frame**; a second call in the same frame is `Error(Auth, ExistingValue)` —
/// "frame is already authorized". In production every contract entry point is
/// its own frame, so one owner-gated primitive per entry point is the natural
/// shape and the limit is invisible. It only bites here, where a test drives
/// several admin operations in sequence.
///
/// See DECISIONS.md ADR-017 for what this means for contract authors.
pub fn frame<T>(env: &Env, id: &Address, f: impl FnOnce() -> T) -> T {
    env.as_contract(id, f)
}

/// Moves the ledger timestamp forward by `seconds`.
pub fn advance_time(env: &Env, seconds: u64) {
    let now = env.ledger().timestamp();
    env.ledger().set_timestamp(now + seconds);
}
