#![no_std]
//! `soroswap-adapter` — swap one token for another through the Soroswap router.
//!
//! # Class B, and why that was not obvious
//!
//! The router's signature *looks* like it names a receiver:
//!
//! ```text
//! swap_exact_tokens_for_tokens(amount_in, amount_out_min, path, to, deadline)
//! ```
//!
//! It does not. Reading `soroswap/core`:
//!
//! ```text
//! to.require_auth();
//! TokenClient::new(&e, &path.get(0).unwrap()).transfer(&to, &pair, &amounts.get(0).unwrap());
//! ```
//!
//! **`to` funds the swap as well as receiving it.** There is no separate payer
//! anywhere in the chain. An adapter that passed `to = beneficiary` — the
//! reading the signature invites — would ask the router to pull the input from a
//! user who is not holding it, because this adapter is. So the adapter is `to`,
//! and it **sweeps** the output to the beneficiary afterwards. Invariant I2 is
//! satisfied by the sweep, not by the venue. See ADR-024 and RESEARCH.md §12.2.
//!
//! # Router, not aggregator
//!
//! The Soroswap *aggregator* would give multi-venue routing, and ADR-024 gives
//! it up on purpose. Authorizing its token pull means naming exact arguments,
//! including a per-leg amount produced by its internal split arithmetic — which
//! this adapter would have to reproduce exactly and keep bug-compatible across
//! their upgrades. One router, one path, one amount this adapter chose itself.
//!
//! # Two-level allowlist
//!
//! Invariant I5. The router is allowlisted by **address and entry point**, using
//! `fort_common::allowlist` rather than the single-address venue list the Blend
//! adapters use. The difference is warranted here: those adapters call one known
//! function on a pool, while a router is a general-purpose contract with a wide
//! surface, and permitting an address without saying which of its functions is
//! permitted is most of an allowlist's value thrown away.
//!
//! # Authorization
//!
//! The pull is `transfer(adapter → pair)` made by the **router**, and the pair is
//! two frames below this adapter, so contract-invoker authorization does not
//! reach it (RESEARCH.md §4). The adapter resolves the pair with
//! `router_pair_for` and authorizes exactly that transfer, for exactly this
//! amount, for this invocation only.

// `FortAdapter::execute` takes eight arguments by design; the trait carries the
// same allow. The lint fires again on each macro-generated impl and client.
#![allow(clippy::too_many_arguments)]

use fort_common::{allowlist, deadline, math, ownership};
use fort_interfaces::base;
use fort_interfaces::{
    Action, AdapterCaps, AdapterError, AdapterParams, AuthClass, FortAdapter, Outcome, ValueKind,
};
use soroban_sdk::auth::{ContractContext, InvokerContractAuthEntry, SubContractInvocation};
use soroban_sdk::token::TokenClient;
use soroban_sdk::{contract, contractimpl, vec, Address, Env, IntoVal, Symbol, Val, Vec};

/// The router entry point this adapter is permitted to call.
///
/// A `Symbol` is capped at 32 characters; this is 28.
pub fn swap_entry_point(env: &Env) -> Symbol {
    Symbol::new(env, "swap_exact_tokens_for_tokens")
}

/// Longest token path accepted.
///
/// Each hop is a pair contract the transaction has to touch, and footprint —
/// not CPU — is the binding constraint (RESEARCH.md §2). Four covers
/// `A → B → C → D`, beyond which a router is doing something a caller should
/// have split into two legs.
pub const MAX_PATH: u32 = 4;

/// The Soroswap router surface this adapter uses.
///
/// `swap_exact_tokens_for_tokens` returns `Result<Vec<i128>, …>` on the contract;
/// declared here as the success type, so a router error traps rather than being
/// silently absorbed. The return is ignored regardless — the adapter measures
/// (ADR-007).
#[soroban_sdk::contractclient(name = "SoroswapRouterClient")]
pub trait SoroswapRouter {
    fn swap_exact_tokens_for_tokens(
        env: Env,
        amount_in: i128,
        amount_out_min: i128,
        path: Vec<Address>,
        to: Address,
        deadline: u64,
    ) -> Vec<i128>;

    fn router_pair_for(env: Env, token_a: Address, token_b: Address) -> Address;
}

#[contract]
pub struct SoroswapAdapter;

#[contractimpl]
impl SoroswapAdapter {
    /// `caller` is the vault, swap router or executor this adapter serves;
    /// `owner` administers the router allowlist.
    pub fn initialize(env: Env, owner: Address, caller: Address) -> Result<(), AdapterError> {
        base::init_caller(&env, &caller)?;
        ownership::initialize_owner(&env, &owner).map_err(|_| AdapterError::AlreadyInitialized)?;
        Ok(())
    }

    /// Owner-gated. Permits `swap_exact_tokens_for_tokens` on `router`.
    ///
    /// Only that entry point. A router exposes liquidity management and
    /// admin functions too, and none of them is something this adapter should be
    /// able to reach.
    ///
    /// No `auth_owner` call here: `allowlist::allow` authorizes the owner
    /// itself. Soroban permits `require_auth` for an address at most once per
    /// frame, so doing both raises `Error(Auth, ExistingValue)` — ADR-017. One
    /// owner-gated primitive per entry point, and this is it.
    pub fn allow_router(env: Env, router: Address) -> Result<(), AdapterError> {
        allowlist::allow(&env, &router, &swap_entry_point(&env))
            .map_err(|_| AdapterError::VenueNotAllowed)
    }

    /// Owner-gated. `allowlist::revoke_target` authorizes the owner itself —
    /// see [`Self::allow_router`].
    pub fn revoke_router(env: Env, router: Address) -> Result<(), AdapterError> {
        allowlist::revoke_target(&env, &router).map_err(|_| AdapterError::VenueNotAllowed)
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

    pub fn routers(env: Env) -> Vec<Address> {
        allowlist::targets(&env)
    }

    /// Whether `router` may be called for a swap.
    pub fn router_allowed(env: Env, router: Address) -> bool {
        let ep = swap_entry_point(&env);
        allowlist::is_allowed(&env, &router, &ep)
    }

    pub fn authorized_caller(env: Env) -> Result<Address, AdapterError> {
        base::authorized_caller(&env)
    }

    /// Authorizes the `transfer(adapter → pair, amount)` the **router** makes on
    /// this adapter's behalf.
    ///
    /// The pair is resolved from the router rather than taken from the caller:
    /// an attacker-named "pair" would otherwise be an address this adapter had
    /// just authorized itself to pay.
    fn authorize_pull(env: &Env, token: &Address, pair: &Address, amount: i128) {
        let args: Vec<Val> = vec![
            env,
            env.current_contract_address().into_val(env),
            pair.into_val(env),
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
impl FortAdapter for SoroswapAdapter {
    fn caps(env: Env) -> AdapterCaps {
        AdapterCaps {
            // Not DirectReceiver. See the module docs — `to` is the payer.
            auth_class: AuthClass::ActorOnly,
            actions: vec![&env, Action::Swap],
            version: 1,
        }
    }

    /// # Verification
    ///
    /// The adapter receives the output itself, measures its **own** balance
    /// delta across the router call, then sweeps that exact amount to the
    /// beneficiary. Measuring before the sweep rather than on the beneficiary is
    /// deliberate: the beneficiary may hold the output token already, and a
    /// delta on their balance would also capture anything else that moved in the
    /// same transaction.
    ///
    /// `min_out` is enforced twice over — once by the router, which takes
    /// `amount_out_min` natively, and once here against the measurement. The
    /// second is the one that counts (ADR-007).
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

        let p = match params {
            AdapterParams::Soroswap(p) => p,
            _ => return Err(AdapterError::WrongParams),
        };

        // I5, both levels. A typed error either way, so a misconfiguration is
        // distinguishable from a rejected swap.
        allowlist::require_allowed(&env, &p.router, &swap_entry_point(&env))
            .map_err(|_| AdapterError::VenueNotAllowed)?;

        // An empty or single-element path is a typed error, never an index
        // panic — the EVM build panicked on empty swap data.
        if p.path.len() < 2 || p.path.len() > MAX_PATH {
            return Err(AdapterError::WrongParams);
        }
        let first = p.path.get(0).ok_or(AdapterError::WrongParams)?;
        let second = p.path.get(1).ok_or(AdapterError::WrongParams)?;
        let last = p
            .path
            .get(p.path.len() - 1)
            .ok_or(AdapterError::WrongParams)?;

        if first != token_in {
            return Err(AdapterError::WrongParams);
        }
        if last == token_in {
            // A swap that ends where it started cannot be measured by a balance
            // delta and has nothing to produce. Refused rather than silently
            // returning the input.
            return Err(AdapterError::WrongParams);
        }

        deadline::require_not_expired(&env, p.deadline)
            .map_err(|_| AdapterError::SlippageExceeded)?;
        math::require_positive(amount).map_err(|_| AdapterError::AmountConversion)?;

        let here = env.current_contract_address();
        let client = SoroswapRouterClient::new(&env, &p.router);
        let out_token = TokenClient::new(&env, &last);
        let before = out_token.balance(&here);

        // Only the first hop pulls from `to`; pairs chain to each other after
        // that, so one authorization covers the whole path.
        let pair = client.router_pair_for(&first, &second);
        Self::authorize_pull(&env, &token_in, &pair, amount);

        client.swap_exact_tokens_for_tokens(
            &amount,
            &min_out,
            &p.path,
            &here, // `to` is this adapter: it pays, so it must also receive
            &p.deadline,
        );

        let produced = out_token
            .balance(&here)
            .checked_sub(before)
            .ok_or(AdapterError::ZeroOutput)?;

        if produced == 0 {
            return Err(AdapterError::ZeroOutput);
        }
        if produced < min_out {
            return Err(AdapterError::SlippageExceeded);
        }

        // The sweep that makes this Class B adapter satisfy I2.
        out_token.transfer(&here, &beneficiary, &produced);

        base::assert_no_residual(&env, &vec![&env, token_in.clone(), last.clone()])?;

        Swapped {
            caller,
            beneficiary,
            router: p.router,
            token_in,
            token_out: last.clone(),
            amount_in: amount,
            produced,
        }
        .publish(&env);

        Ok(Outcome {
            kind: ValueKind::Token,
            token_out: last,
            amount_out: produced,
        })
    }
}

#[soroban_sdk::contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Swapped {
    #[topic]
    pub caller: Address,
    #[topic]
    pub beneficiary: Address,
    pub router: Address,
    pub token_in: Address,
    pub token_out: Address,
    pub amount_in: i128,
    pub produced: i128,
}

#[cfg(test)]
mod test;
