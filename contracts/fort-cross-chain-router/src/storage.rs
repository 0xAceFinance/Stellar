//! Storage keys, the two protected accumulators, and the TTL policy.
//!
//! # Why there is no per-user index
//!
//! A `Vec<BytesN<32>>` of a user's request ids would grow without bound, and
//! every touch would read and write the whole vector — a footprint cost that
//! rises with a user's history, against `tx_max_disk_read_entries = 200`. Worse,
//! it would be a second place the truth lives.
//!
//! Requests are keyed by id alone. A user learns their id from the event emitted
//! when they created the request; the id is also derivable off-chain from
//! `(sender, nonce, network)`. Nothing on-chain needs to enumerate them.
//!
//! # TTL is custody here, not housekeeping
//!
//! A request record is a long-lived per-user persistent entry. If it archives
//! before the user claims, the funds behind it are stranded — the accumulators
//! still count them, and nothing can release them. So every read *and* every
//! write extends the entry, and `fort_common::ttl::PERSISTENT_BUMP_LEDGERS` is
//! 120 days for exactly this reason.

use fort_common::{math, ttl, CommonError};
use soroban_sdk::{contracttype, Address, BytesN, Env};

use crate::error::RouterError;
use crate::types::{DepositRequest, WithdrawRequest};

#[contracttype]
#[derive(Clone)]
pub enum Key {
    /// The `bridge-adapter` this router drives. `Address`.
    Adapter,
    /// The keeper. Separate from the owner, rotatable. `Address`.
    Keeper,
    /// Per-sender counter feeding the request id. `u64`.
    Nonce(Address),
    /// Outbound request by id.
    Deposit(BytesN<32>),
    /// Inbound request by id.
    Withdraw(BytesN<32>),
    /// Escrowed against outbound requests, per token. `i128`.
    ///
    /// Rescue may not touch this: it is money a sender put in and has not yet
    /// seen bridged or refunded.
    Escrowed(Address),
    /// Committed against inbound requests, per token. `i128`.
    ///
    /// Rescue and refund may not touch this. It is the accumulator the port
    /// prompt names explicitly.
    PendingWithdraw(Address),
}

pub fn adapter(env: &Env) -> Result<Address, RouterError> {
    env.storage()
        .instance()
        .get(&Key::Adapter)
        .ok_or(RouterError::NotInitialized)
}

pub fn keeper(env: &Env) -> Result<Address, RouterError> {
    env.storage()
        .instance()
        .get(&Key::Keeper)
        .ok_or(RouterError::NotInitialized)
}

pub fn set_keeper(env: &Env, keeper: &Address) {
    env.storage().instance().set(&Key::Keeper, keeper);
    ttl::extend_instance(env);
}

/// Consumes one counter value for `sender`.
pub fn next_nonce(env: &Env, sender: &Address) -> u64 {
    let key = Key::Nonce(sender.clone());
    let current: u64 = env.storage().persistent().get(&key).unwrap_or(0);
    let next = current.saturating_add(1);
    env.storage().persistent().set(&key, &next);
    ttl::extend_persistent(env, &key);
    current
}

// ------------------------------------------------------------------ requests

pub fn get_deposit(env: &Env, id: &BytesN<32>) -> Result<DepositRequest, RouterError> {
    let key = Key::Deposit(id.clone());
    let record: DepositRequest = env
        .storage()
        .persistent()
        .get(&key)
        .ok_or(RouterError::UnknownRequest)?;
    // Extended on **read**, not only on write. A user who checks their request
    // for months and then claims must still find it.
    ttl::extend_persistent(env, &key);
    Ok(record)
}

pub fn put_deposit(env: &Env, id: &BytesN<32>, record: &DepositRequest) {
    let key = Key::Deposit(id.clone());
    env.storage().persistent().set(&key, record);
    ttl::extend_persistent(env, &key);
}

pub fn deposit_exists(env: &Env, id: &BytesN<32>) -> bool {
    env.storage().persistent().has(&Key::Deposit(id.clone()))
}

pub fn get_withdraw(env: &Env, id: &BytesN<32>) -> Result<WithdrawRequest, RouterError> {
    let key = Key::Withdraw(id.clone());
    let record: WithdrawRequest = env
        .storage()
        .persistent()
        .get(&key)
        .ok_or(RouterError::UnknownRequest)?;
    ttl::extend_persistent(env, &key);
    Ok(record)
}

pub fn put_withdraw(env: &Env, id: &BytesN<32>, record: &WithdrawRequest) {
    let key = Key::Withdraw(id.clone());
    env.storage().persistent().set(&key, record);
    ttl::extend_persistent(env, &key);
}

pub fn withdraw_exists(env: &Env, id: &BytesN<32>) -> bool {
    env.storage().persistent().has(&Key::Withdraw(id.clone()))
}

// ------------------------------------------------------------- accumulators

/// Both accumulators go through these two functions and nowhere else, so every
/// subtraction is underflow-guarded in one place rather than at each call site.
fn read(env: &Env, key: &Key) -> i128 {
    let value = env.storage().persistent().get(key).unwrap_or(0);
    // Read-side extension: an accumulator is read by every settlement path and
    // written only when a balance actually moves, so a token with quiet traffic
    // would let its accumulator age out while the requests it accounts for stay
    // live. See `ttl::touch_persistent`.
    ttl::touch_persistent(env, key);
    value
}

fn credit(env: &Env, key: Key, amount: i128) -> Result<i128, RouterError> {
    let next = math::add(read(env, &key), amount).map_err(RouterError::from)?;
    env.storage().persistent().set(&key, &next);
    ttl::extend_persistent(env, &key);
    Ok(next)
}

fn debit(env: &Env, key: Key, amount: i128) -> Result<i128, RouterError> {
    let current = read(env, &key);
    if amount > current {
        // Not an overflow trap but a typed error: an accumulator going negative
        // means the contract's idea of who owns what has already diverged from
        // reality, and the caller deserves to be told which one.
        return Err(RouterError::AccountingUnderflow);
    }
    let next = current
        .checked_sub(amount)
        .ok_or(RouterError::AccountingUnderflow)?;
    env.storage().persistent().set(&key, &next);
    ttl::extend_persistent(env, &key);
    Ok(next)
}

pub fn escrowed(env: &Env, token: &Address) -> i128 {
    read(env, &Key::Escrowed(token.clone()))
}

pub fn credit_escrow(env: &Env, token: &Address, amount: i128) -> Result<i128, RouterError> {
    credit(env, Key::Escrowed(token.clone()), amount)
}

pub fn debit_escrow(env: &Env, token: &Address, amount: i128) -> Result<i128, RouterError> {
    debit(env, Key::Escrowed(token.clone()), amount)
}

pub fn pending_withdraw(env: &Env, token: &Address) -> i128 {
    read(env, &Key::PendingWithdraw(token.clone()))
}

pub fn credit_pending(env: &Env, token: &Address, amount: i128) -> Result<i128, RouterError> {
    credit(env, Key::PendingWithdraw(token.clone()), amount)
}

pub fn debit_pending(env: &Env, token: &Address, amount: i128) -> Result<i128, RouterError> {
    debit(env, Key::PendingWithdraw(token.clone()), amount)
}

/// What the owner may rescue: the router's balance minus everything that belongs
/// to somebody.
///
/// This is the whole of the "rescue cannot take escrowed funds" property, in one
/// expression, so there is one thing to audit rather than a rule repeated at
/// each call site.
pub fn unspoken_for(env: &Env, token: &Address, balance: i128) -> Result<i128, CommonError> {
    let spoken_for = math::add(escrowed(env, token), pending_withdraw(env, token))?;
    math::sub(balance, spoken_for)
}
