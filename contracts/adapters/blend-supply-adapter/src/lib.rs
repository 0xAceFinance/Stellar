#![no_std]
//! `blend-supply-adapter` — supply to and withdraw from a Blend v2 pool.
//!
//! Class A (DirectReceiver): Blend's `submit` takes `from`, `spender` and `to`
//! separately, so output reaches the user without the adapter holding it.
//!
//! # Two things about Blend that shape this adapter
//!
//! **`from` is the position owner.** Per ADR-004 it is always the end user,
//! never the adapter. An adapter as `from` would pool every user's collateral in
//! one contract, where one user's borrow could liquidate another's deposit.
//!
//! **A supply produces no token.** Blend positions are internal accounting read
//! through `get_positions`, not transferable bTokens. So this adapter cannot be
//! verified by a token balance delta the way a swap can — it measures the
//! *position* delta instead, which is the same discipline applied to the right
//! quantity. See the note on [`BlendSupplyAdapter::execute`].
//!
//! # Authorization
//!
//! Blend pulls the supplied tokens with `transfer(spender, pool, amount)`, made
//! by the **pool**, not by this adapter. Contract-invoker auth only covers a
//! contract's *direct* invocations (RESEARCH.md §4), so the adapter has to
//! authorize that sub-invocation explicitly with
//! `authorize_as_current_contract`. Without it the transfer is unauthorized and
//! the call traps.

// `FortAdapter::execute` takes eight arguments by design; the trait carries the
// same allow. The lint fires again on each macro-generated impl and client.
#![allow(clippy::too_many_arguments)]

use fort_common::{math, ownership};
use fort_interfaces::base;
use fort_interfaces::{
    Action, AdapterCaps, AdapterError, AdapterParams, AuthClass, FortAdapter, Outcome, ValueKind,
};
use soroban_sdk::auth::{ContractContext, InvokerContractAuthEntry, SubContractInvocation};
use soroban_sdk::{
    contract, contractimpl, contracttype, symbol_short, vec, Address, Env, IntoVal, Map, Symbol,
    Val, Vec,
};

/// Blend `RequestType` discriminants, from the deployed enum (RESEARCH.md §6.1).
pub const REQ_SUPPLY: u32 = 0;
pub const REQ_WITHDRAW: u32 = 1;

/// Mirrors Blend's `Request`.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Request {
    pub request_type: u32,
    pub address: Address,
    pub amount: i128,
}

/// Blend's `Positions`.
///
/// All three maps use `u32` reserve index keys — NOT asset addresses. Blend v2
/// stores positions by the reserve's index in the pool (from `get_reserve_list`).
/// This matches the deployed pool's actual return type from `get_positions`.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Positions {
    pub supply: Map<u32, i128>,
    pub collateral: Map<u32, i128>,
    pub liabilities: Map<u32, i128>,
}

/// Partial mirror of Blend's ReserveConfig — only the fields we need.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReserveConfig {
    pub index: u32,
    pub decimals: u32,
    pub c_factor: u32,
    pub l_factor: u32,
    pub util: u32,
    pub max_util: u32,
    pub r_base: u32,
    pub r_one: u32,
    pub r_two: u32,
    pub r_three: u32,
    pub reactivity: u32,
    pub supply_cap: i128,
    pub enabled: bool,
}

/// Partial mirror of Blend's ReserveData.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReserveData {
    pub b_rate: i128,
    pub b_supply: i128,
    pub backstop_credit: i128,
    pub d_rate: i128,
    pub d_supply: i128,
    pub ir_mod: i128,
    pub last_time: u64,
}

/// Blend's Reserve return type from `get_reserve`.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Reserve {
    pub asset: Address,
    pub config: ReserveConfig,
    pub data: ReserveData,
    pub scalar: i128,
}

/// Client for the pool.
///
/// `submit` returns `Positions`, but this adapter ignores the return and reads
/// `get_positions` itself — ADR-007: a backend's word is a hint, never the
/// measurement.
#[soroban_sdk::contractclient(name = "BlendPoolClient")]
pub trait BlendPool {
    fn submit(
        env: Env,
        from: Address,
        spender: Address,
        to: Address,
        requests: Vec<Request>,
    ) -> Positions;
    fn get_positions(env: Env, address: Address) -> Positions;
    fn get_reserve(env: Env, asset: Address) -> Reserve;
}

#[contract]
pub struct BlendSupplyAdapter;

#[contractimpl]
impl BlendSupplyAdapter {
    /// `caller` is the vault or executor this adapter serves; `owner` administers
    /// the pool allowlist.
    pub fn initialize(env: Env, owner: Address, caller: Address) -> Result<(), AdapterError> {
        base::init_caller(&env, &caller)?;
        ownership::initialize_owner(&env, &owner).map_err(|_| AdapterError::AlreadyInitialized)?;
        Ok(())
    }

    /// Owner-gated. Permits this adapter to interact with `pool`.
    pub fn allow_pool(env: Env, pool: Address) -> Result<(), AdapterError> {
        Self::auth_owner(&env)?;
        base::allow_venue(&env, &pool)
    }

    /// Owner-gated.
    pub fn revoke_pool(env: Env, pool: Address) -> Result<(), AdapterError> {
        Self::auth_owner(&env)?;
        base::revoke_venue(&env, &pool)
    }

    /// The one contract permitted to invoke this adapter.
    ///
    /// A view, added in Phase 11 for `scripts/verify_deployment.sh`. The binding
    /// is the single most error-prone fact in a deployment — a venue reachable
    /// from three contracts needs three adapter instances, and one bound to the
    /// wrong caller passes every other check and fails on the first user call.
    /// A deployment invariant that cannot be read cannot be verified.
    pub fn caller(env: Env) -> Result<Address, AdapterError> {
        base::authorized_caller(&env)
    }

    /// The address that administers this adapter's allowlist.
    ///
    /// A view, added in Phase 11 alongside `caller()` and for the same reason
    /// (ADR-037): `scripts/verify_deployment.sh` has to read the owner off the
    /// chain rather than trust the deploy script's variable. The value was
    /// always stored — `initialize` takes it — but nothing exposed it, so the
    /// one check that would catch an adapter initialized by the wrong key was
    /// the one check that could not be made.
    pub fn owner(env: Env) -> Result<Address, AdapterError> {
        ownership::owner(&env).map_err(|_| AdapterError::NotInitialized)
    }

    pub fn pools(env: Env) -> Vec<Address> {
        base::venues(&env)
    }

    pub fn authorized_caller(env: Env) -> Result<Address, AdapterError> {
        base::authorized_caller(&env)
    }

    fn auth_owner(env: &Env) -> Result<(), AdapterError> {
        let owner = ownership::owner(env).map_err(|_| AdapterError::NotInitialized)?;
        owner.require_auth();
        Ok(())
    }

    /// Authorizes the `transfer(adapter → pool, amount)` that the **pool** makes
    /// on this adapter's behalf.
    ///
    /// Scoped to exactly this token, this recipient and this amount, for this
    /// invocation only. That is what replaces EVM approve-then-revoke: there is
    /// no standing allowance to forget to revoke, so invariant I7 holds by
    /// construction rather than by discipline.
    fn authorize_pull(env: &Env, token: &Address, pool: &Address, amount: i128) {
        let args: Vec<Val> = vec![
            env,
            env.current_contract_address().into_val(env),
            pool.into_val(env),
            amount.into_val(env),
        ];
        env.authorize_as_current_contract(vec![
            env,
            InvokerContractAuthEntry::Contract(SubContractInvocation {
                context: ContractContext {
                    contract: token.clone(),
                    fn_name: Symbol::new(env, "transfer"),
                    args,
                },
                sub_invocations: vec![env],
            }),
        ]);
    }

    fn supplied(env: &Env, pool: &Address, user: &Address, asset: &Address) -> i128 {
        // Blend v2 positions are keyed by reserve index (u32), not asset address.
        // Query the reserve to get its index, then look up in the positions map.
        let reserve = BlendPoolClient::new(env, pool).get_reserve(asset);
        let index = reserve.config.index;
        BlendPoolClient::new(env, pool)
            .get_positions(user)
            .supply
            .get(index)
            .unwrap_or(0)
    }
}

#[contractimpl]
impl FortAdapter for BlendSupplyAdapter {
    fn caps(env: Env) -> AdapterCaps {
        AdapterCaps {
            auth_class: AuthClass::DirectReceiver,
            actions: vec![&env, Action::Supply, Action::Withdraw],
            version: 1,
        }
    }

    /// # Verification
    ///
    /// A **supply** produces no transferable token, so `min_out` is checked
    /// against the increase in the user's Blend position, read from the pool
    /// before and after. A **withdraw** does pay out a token, so it is checked
    /// against the beneficiary's token balance delta.
    ///
    /// Either way the measurement is the adapter's own, not the pool's report.
    fn execute(
        env: Env,
        caller: Address,
        action: Action,
        token_in: Address,
        amount: i128,
        beneficiary: Address,
        min_out: i128,
        params: AdapterParams,
    ) -> Result<Outcome, AdapterError> {
        base::require_caller(&env, &caller)?;

        let pool = match params {
            AdapterParams::BlendSupply(p) => p.pool,
            _ => return Err(AdapterError::WrongParams),
        };
        base::require_venue(&env, &pool)?;
        math::require_positive(amount).map_err(|_| AdapterError::AmountConversion)?;

        let client = BlendPoolClient::new(&env, &pool);
        let token = soroban_sdk::token::TokenClient::new(&env, &token_in);

        let (kind, produced) = match action {
            Action::Supply => {
                let before = Self::supplied(&env, &pool, &beneficiary, &token_in);

                Self::authorize_pull(&env, &token_in, &pool, amount);
                client.submit(
                    &beneficiary,                    // from: the user owns the position (ADR-004)
                    &env.current_contract_address(), // spender: this adapter holds the tokens
                    &beneficiary,                    // to: anything paid out goes to the user
                    &vec![
                        &env,
                        Request {
                            request_type: REQ_SUPPLY,
                            address: token_in.clone(),
                            amount,
                        },
                    ],
                );

                let after = Self::supplied(&env, &pool, &beneficiary, &token_in);
                // A position, not a token. Reported as such so the caller skips
                // a balance check that would measure nothing — and so it knows
                // this number is the adapter's word, not its own measurement.
                (
                    ValueKind::Position,
                    after.checked_sub(before).ok_or(AdapterError::ZeroOutput)?,
                )
            }
            Action::Withdraw => {
                let before = token.balance(&beneficiary);

                client.submit(
                    &beneficiary,
                    &env.current_contract_address(),
                    &beneficiary,
                    &vec![
                        &env,
                        Request {
                            request_type: REQ_WITHDRAW,
                            address: token_in.clone(),
                            amount,
                        },
                    ],
                );

                // A withdraw does pay out a real token, so this leg is
                // measurable by the caller too.
                (
                    ValueKind::Token,
                    token
                        .balance(&beneficiary)
                        .checked_sub(before)
                        .ok_or(AdapterError::ZeroOutput)?,
                )
            }
            _ => return Err(AdapterError::UnsupportedAction),
        };

        if produced == 0 {
            return Err(AdapterError::ZeroOutput);
        }
        if produced < min_out {
            return Err(AdapterError::SlippageExceeded);
        }

        base::assert_no_residual(&env, &vec![&env, token_in.clone()])?;

        Supplied {
            caller,
            beneficiary,
            pool,
            asset: token_in.clone(),
            amount_in: amount,
            produced,
        }
        .publish(&env);

        Ok(Outcome {
            kind,
            // For a supply this is the asset the position is denominated in, not
            // a token that was delivered — `kind` is what says which. Before
            // `kind` existed this field was the only thing a caller had, and
            // `token_out == token_in` read as "the input came back", which is
            // exactly the misreading ADR-023 removes.
            token_out: token_in,
            amount_out: produced,
        })
    }
}

#[soroban_sdk::contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Supplied {
    #[topic]
    pub caller: Address,
    #[topic]
    pub beneficiary: Address,
    pub pool: Address,
    pub asset: Address,
    pub amount_in: i128,
    pub produced: i128,
}

// Keeps `symbol_short!` available for future actions without a warning today.
#[allow(dead_code)]
const _MODULE: Symbol = symbol_short!("blendsup");

#[cfg(test)]
mod test;
#[cfg(test)]
mod test_auth;
