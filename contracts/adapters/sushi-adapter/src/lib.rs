#![no_std]
//! `sushi-adapter` — swaps through Sushi v3, a genuine Uniswap v3 port.
//!
//! The second adapter behind `Action::Swap`, selected by [`AdapterParams`].
//! ADR-022: Sushi alone is roughly five times Soroswap's TVL and is unreachable
//! through the Soroswap aggregator, whose `Protocol` enum is closed at
//! `{Soroswap, Phoenix, Aqua, Comet}`.
//!
//! Class A (DirectReceiver). `swap` takes `recipient` separately from `sender`,
//! so output reaches the beneficiary without this contract holding it.
//!
//! # The pool is derived, never named
//!
//! [`SushiParams`] carries no pool address. The factory is allowlisted by
//! address **and** entry point, and the pool comes from
//! `get_pool(token_a, token_b, fee)`. Sushi's pool identity is genuine — unlike
//! Aquarius's `pool_index`, which is a configuration hash that collides across
//! token pairs (ADR-014) — so deriving is strictly safer than accepting: there is
//! no address a caller can substitute.
//!
//! `get_pool` returns `Option<Address>`, and an absent pool is a typed error
//! rather than a trap.
//!
//! # This venue enforces nothing, so the adapter enforces everything
//!
//! Sushi's `swap` has **no `min_out` and no `deadline`**. That is not an
//! oversight in the port; it is Uniswap v3's design, where slippage is a price
//! bound and deadlines belong to the periphery. Consequently:
//!
//! - `min_out` is enforced here, by the beneficiary's balance delta across the
//!   call. Nothing else will.
//! - a deadline comes from `fort_common::deadline`, not from the venue.
//! - `sqrt_price_limit_x96` is passed through from params. It bounds a trade
//!   rather than sizing one, so invariant I6 is untouched, and the delta check
//!   means a mis-specified limit costs a worse or failed swap, never a loss.
//!
//! # `SwapResult` is signed, and the signs are the pool's
//!
//! `amount0` and `amount1` are deltas from the **pool's** point of view:
//! positive is what the pool took in, negative is what it paid out. Reading them
//! as absolute amounts would silently invert a leg. The adapter ignores them
//! entirely for verification and measures the beneficiary's balance instead
//! (ADR-007) — the return value is used for nothing but the event.
//!
//! # Oracle hints come from the pool
//!
//! `swap` takes `hints: OracleHints { checkpoint, checkpoint_min, slot }`, whose
//! semantics are internal to the pool's TWAP checkpointing. The deployed pool
//! exposes `get_oracle_hints()`, so the adapter reads them immediately before
//! the swap rather than inventing a struct it does not understand. A caller
//! cannot supply them, which also removes them as an attack surface.

#![allow(clippy::too_many_arguments)]

use fort_common::{allowlist, math, ownership, ttl};
use fort_interfaces::base;
use fort_interfaces::{
    Action, AdapterCaps, AdapterError, AdapterParams, AuthClass, FortAdapter, Outcome, SushiParams,
    ValueKind,
};
use soroban_sdk::auth::{ContractContext, InvokerContractAuthEntry, SubContractInvocation};
use soroban_sdk::token::TokenClient;
use soroban_sdk::{
    contract, contractevent, contractimpl, contracttype, vec, Address, Env, IntoVal, Symbol, Val,
    Vec, U256,
};

/// The factory entry point this adapter is permitted to call.
///
/// Invariant I5, two-level. A factory also exposes `create_pool`,
/// `set_default_router`, `set_protocol_fee`, `upgrade_pool`, `migrate_pool` and
/// `disable_upgrades_permanently`; allowlisting the address without pinning the
/// entry point would put all of those in reach.
pub fn factory_entry_point(env: &Env) -> Symbol {
    Symbol::new(env, "get_pool")
}

/// Mirrors the deployed `OracleHints`.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OracleHints {
    pub checkpoint: u32,
    pub checkpoint_min: u32,
    pub slot: u128,
}

/// Mirrors the deployed `SwapResult`. Signs are the pool's.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SwapResult {
    pub amount0: i128,
    pub amount1: i128,
    pub liquidity: u128,
    pub sqrt_price_x96: U256,
    pub tick: i32,
}

/// The factory surface this adapter uses.
#[soroban_sdk::contractclient(name = "SushiFactoryClient")]
pub trait SushiFactory {
    fn get_pool(env: Env, token_a: Address, token_b: Address, fee: u32) -> Option<Address>;
}

/// The pool surface this adapter uses.
///
/// `swap_prefunded` is deliberately absent: it requires the pool to have
/// authorized a router through `set_router_authorized`, which FORTRESS is not
/// and should not become.
#[soroban_sdk::contractclient(name = "SushiPoolClient")]
pub trait SushiPool {
    fn swap(
        env: Env,
        sender: Address,
        recipient: Address,
        zero_for_one: bool,
        amount_specified: i128,
        sqrt_price_limit_x96: U256,
        hints: OracleHints,
    ) -> SwapResult;
    fn token0(env: Env) -> Address;
    fn token1(env: Env) -> Address;
    fn get_oracle_hints(env: Env) -> OracleHints;
}

#[contract]
pub struct SushiAdapter;
#[contractimpl]
impl SushiAdapter {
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

    /// `caller` is the vault, swap router or executor this adapter serves;
    /// `owner` administers the factory allowlist.
    pub fn initialize(env: Env, owner: Address, caller: Address) -> Result<(), AdapterError> {
        base::init_caller(&env, &caller)?;
        ownership::initialize_owner(&env, &owner).map_err(|_| AdapterError::AlreadyInitialized)?;
        ttl::extend_instance(&env);
        Ok(())
    }

    /// Owner-gated. Permits `get_pool` on `factory` — that entry point only.
    pub fn allow_factory(env: Env, factory: Address) -> Result<(), AdapterError> {
        allowlist::allow(&env, &factory, &factory_entry_point(&env))
            .map_err(|_| AdapterError::VenueNotAllowed)
    }

    /// Owner-gated.
    pub fn revoke_factory(env: Env, factory: Address) -> Result<(), AdapterError> {
        allowlist::revoke_target(&env, &factory).map_err(|_| AdapterError::VenueNotAllowed)
    }

    pub fn factories(env: Env) -> Vec<Address> {
        allowlist::targets(&env)
    }

    pub fn factory_allowed(env: Env, factory: Address) -> bool {
        allowlist::is_allowed(&env, &factory, &factory_entry_point(&env))
    }

    pub fn authorized_caller(env: Env) -> Result<Address, AdapterError> {
        base::authorized_caller(&env)
    }

    /// Storage-layout version.
    pub fn version(_env: Env) -> u32 {
        1
    }

    /// Authorizes the `transfer(adapter → pool, amount)` the **pool** makes on
    /// this adapter's behalf.
    ///
    /// Scoped to exactly this token, this pool and this amount, for this
    /// invocation only — no standing allowance, so invariant I7 holds by
    /// construction rather than by remembering to revoke.
    fn authorize_pull(env: &Env, pool: &Address, token: &Address, amount: i128) {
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
}

#[contractimpl]
impl FortAdapter for SushiAdapter {
    fn caps(env: Env) -> AdapterCaps {
        AdapterCaps {
            // `recipient` is a parameter distinct from `sender`.
            auth_class: AuthClass::DirectReceiver,
            actions: vec![&env, Action::Swap],
            version: 1,
        }
    }

    /// # Verification
    ///
    /// The beneficiary's balance delta across the pool call, and nothing else.
    /// `SwapResult` is ignored (ADR-007), which here is more than the usual
    /// caution: its amounts are signed from the pool's perspective, so a caller
    /// that trusted them would have to get the sign convention right as well as
    /// the honesty question.
    ///
    /// Measuring on the beneficiary rather than on this adapter is safe because
    /// the pool pays `recipient` directly, and the delta spans this call alone —
    /// a balance the beneficiary already held is never counted as output.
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
        if action != Action::Swap {
            return Err(AdapterError::UnsupportedAction);
        }

        let SushiParams {
            factory,
            token_out,
            fee,
            sqrt_price_limit_x96,
        } = match params {
            AdapterParams::Sushi(p) => p,
            _ => return Err(AdapterError::WrongParams),
        };
        if token_out == token_in {
            return Err(AdapterError::WrongParams);
        }
        math::require_positive(amount).map_err(|_| AdapterError::AmountConversion)?;

        allowlist::require_allowed(&env, &factory, &factory_entry_point(&env))
            .map_err(|_| AdapterError::VenueNotAllowed)?;

        // Derived, not accepted. There is no pool address a caller can name.
        let pool = SushiFactoryClient::new(&env, &factory)
            .get_pool(&token_in, &token_out, &fee)
            .ok_or(AdapterError::VenueNotAllowed)?;

        let pool_client = SushiPoolClient::new(&env, &pool);

        // The direction is read from the pool, never taken from the caller. A
        // caller-supplied `zero_for_one` that disagreed with the token pair would
        // swap the wrong way round with the adapter's own funds.
        let token0 = pool_client.token0();
        let token1 = pool_client.token1();
        let zero_for_one = if token_in == token0 && token_out == token1 {
            true
        } else if token_in == token1 && token_out == token0 {
            false
        } else {
            // The factory answered with a pool that does not trade this pair.
            return Err(AdapterError::VenueNotAllowed);
        };

        // The pool's own hints. Reading them here removes both a guess and an
        // attack surface — there is nothing for a caller to put here.
        let hints = pool_client.get_oracle_hints();

        let out_token = TokenClient::new(&env, &token_out);
        let before = out_token.balance(&beneficiary);

        Self::authorize_pull(&env, &pool, &token_in, amount);
        let result = pool_client.swap(
            &env.current_contract_address(), // sender: this adapter holds the input
            &beneficiary,                    // recipient: output never touches this contract
            &zero_for_one,
            &amount,
            &sqrt_price_limit_x96,
            &hints,
        );

        // The only bound on this trade. The venue applied none.
        let produced = math::sub(out_token.balance(&beneficiary), before)
            .map_err(|_| AdapterError::ZeroOutput)?;
        if produced <= 0 {
            return Err(AdapterError::ZeroOutput);
        }
        if produced < min_out {
            return Err(AdapterError::SlippageExceeded);
        }

        // I1. A v3 pool can consume less than `amount_specified` when the price
        // limit binds, and the remainder would otherwise sit here.
        let in_token = TokenClient::new(&env, &token_in);
        let here = env.current_contract_address();
        let unspent = in_token.balance(&here);
        if unspent > 0 {
            in_token.transfer(&here, &beneficiary, &unspent);
        }
        base::assert_no_residual(&env, &vec![&env, token_in.clone(), token_out.clone()])?;

        Executed {
            caller,
            beneficiary,
            pool,
            token_in,
            token_out: token_out.clone(),
            fee,
            zero_for_one,
            amount_in: amount,
            produced,
            unspent,
            tick: result.tick,
        }
        .publish(&env);

        Ok(Outcome {
            kind: ValueKind::Token,
            token_out,
            amount_out: produced,
        })
    }
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Executed {
    #[topic]
    pub caller: Address,
    #[topic]
    pub beneficiary: Address,
    pub pool: Address,
    pub token_in: Address,
    pub token_out: Address,
    pub fee: u32,
    pub zero_for_one: bool,
    pub amount_in: i128,
    pub produced: i128,
    /// Non-zero when the price limit bound before the whole input was consumed.
    /// Worth an event field: it is the difference between a partial fill and a
    /// bug, and only the pool knows which.
    pub unspent: i128,
    pub tick: i32,
}

#[cfg(test)]
mod test;
