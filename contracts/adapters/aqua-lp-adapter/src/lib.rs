#![no_std]
//! `aqua-lp-adapter` — liquidity and rewards on the Aquarius AMM.
//!
//! Class B (ActorOnly). `deposit(user, …)`, `withdraw(user, …)` and
//! `claim(user, …)` have **no receiver parameter**: the actor pays and the actor
//! is paid. So the adapter acts as itself and sweeps to the beneficiary
//! afterwards, which is the one path ADR-003 allows for this class.
//!
//! # The allowlist key is the pair, not the index
//!
//! This is the finding that makes the adapter's guard non-obvious. `pool_index`
//! looks like a pool id and is not one — it is a *configuration* hash covering
//! type, fee tier and parameters, and the same value appears against different
//! token pairs (RESEARCH.md §10.3):
//!
//! ```text
//! b2e02fcf…b7f0  constant_product  [native, USDC]
//! b2e02fcf…b7f0  constant_product  [native, Solv BTC]
//! ```
//!
//! Allowlisting `b2e02fcf…` alone would permit native/Solv BTC the moment anyone
//! permitted native/USDC — invariant I5 defeated by a key choice. So the key is
//! `sha256(sorted_tokens ‖ pool_index)`. See ADR-014.
//!
//! A registered key is checked **and** the pool is confirmed to exist for those
//! exact tokens through `get_pools`, because an allowlist entry can outlive the
//! pool it was written for.
//!
//! # Tokens must be sorted, and this adapter will not sort them
//!
//! The live router answers an unsorted vector with `Error(Contract, #2002)` —
//! observed directly against testnet. The adapter *rejects* an unsorted vector
//! rather than sorting it, because the sort order is part of the identity the
//! allowlist key commits to. Sorting on the caller's behalf would mean the key
//! checked and the call made could differ.
//!
//! # `u128` at the boundary
//!
//! Aquarius is unsigned throughout; FORTRESS is `i128`. Every crossing goes
//! through `math::i128_to_u128` / `u128_to_i128`, so a value that cannot be
//! represented is a typed error rather than a wrap.
//!
//! # One pool, several tokens, one `Outcome`
//!
//! A withdrawal pays out *every* token in the pool, and [`Outcome`] names one.
//! The adapter sweeps all of them to the beneficiary and reports the one
//! [`AquaLpParams::measured`] names — that is the token `min_out` bounds. The
//! others are still delivered; they are simply not what the call promised.

#![allow(clippy::too_many_arguments)]

use fort_common::{math, ownership, ttl};
use fort_interfaces::base;
use fort_interfaces::{
    Action, AdapterCaps, AdapterError, AdapterParams, AquaLpParams, AuthClass, FortAdapter,
    Outcome, ValueKind,
};
use soroban_sdk::auth::{ContractContext, InvokerContractAuthEntry, SubContractInvocation};
use soroban_sdk::token::TokenClient;
use soroban_sdk::xdr::ToXdr;
use soroban_sdk::{
    contract, contractevent, contractimpl, contracttype, vec, Address, Bytes, BytesN, Env, IntoVal,
    Map, Symbol, Val, Vec,
};

/// Maximum tokens in a pool this adapter will touch.
///
/// Aquarius stableswap pools go to four. The cap bounds the sweep, which is the
/// part that has to succeed after every other leg already has.
pub const MAX_POOL_TOKENS: u32 = 4;

/// The router surface this adapter uses.
///
/// Read from the deployed mainnet router `CBQDHNBF…6QUK` on 2026-08-11. The
/// router has since grown concentrated pools and gauges; these five signatures
/// are unchanged from what RESEARCH.md §6.3 recorded.
#[soroban_sdk::contractclient(name = "AquaRouterClient")]
pub trait AquaRouter {
    fn deposit(
        env: Env,
        user: Address,
        tokens: Vec<Address>,
        pool_index: BytesN<32>,
        desired_amounts: Vec<u128>,
        min_shares: u128,
    ) -> (Vec<u128>, u128);
    fn withdraw(
        env: Env,
        user: Address,
        tokens: Vec<Address>,
        pool_index: BytesN<32>,
        share_amount: u128,
        min_amounts: Vec<u128>,
    ) -> Vec<u128>;
    fn claim(env: Env, user: Address, tokens: Vec<Address>, pool_index: BytesN<32>) -> u128;
    fn share_id(env: Env, tokens: Vec<Address>, pool_index: BytesN<32>) -> Address;
    fn get_pools(env: Env, tokens: Vec<Address>) -> Map<BytesN<32>, Address>;
}

#[contracttype]
#[derive(Clone)]
enum Key {
    /// The Aquarius router. `Address`.
    Router,
    /// Permitted `(sorted_tokens, pool_index)` keys. `Vec<BytesN<32>>`.
    Pools,
}

#[contract]
pub struct AquaLpAdapter;
#[contractimpl]
impl AquaLpAdapter {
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

    /// `caller` is the vault or executor this adapter serves; `router` is the
    /// Aquarius router, fixed at initialisation because there is exactly one.
    pub fn initialize(
        env: Env,
        owner: Address,
        caller: Address,
        router: Address,
    ) -> Result<(), AdapterError> {
        base::init_caller(&env, &caller)?;
        ownership::initialize_owner(&env, &owner).map_err(|_| AdapterError::AlreadyInitialized)?;
        env.storage().instance().set(&Key::Router, &router);
        ttl::extend_instance(&env);
        Ok(())
    }
    pub fn router(env: Env) -> Result<Address, AdapterError> {
        env.storage()
            .instance()
            .get(&Key::Router)
            .ok_or(AdapterError::NotInitialized)
    }

    pub fn authorized_caller(env: Env) -> Result<Address, AdapterError> {
        base::authorized_caller(&env)
    }

    /// Owner-gated. Permits one pool, identified by **both** its token vector and
    /// its configuration hash.
    ///
    /// Rejects an unsorted vector here as well as at call time, so a key that
    /// could never match a legal call cannot be stored in the first place.
    pub fn allow_pool(
        env: Env,
        tokens: Vec<Address>,
        pool_index: BytesN<32>,
    ) -> Result<(), AdapterError> {
        Self::auth_owner(&env)?;
        Self::require_sorted(&tokens)?;

        let key = Self::pool_key(&env, &tokens, &pool_index);
        let mut pools = Self::pool_keys(&env);
        if !pools.contains(&key) {
            pools.push_back(key.clone());
            env.storage().persistent().set(&Key::Pools, &pools);
            ttl::extend_persistent(&env, &Key::Pools);
        }
        PoolAllowed {
            pool_index,
            key,
            tokens: tokens.len(),
        }
        .publish(&env);
        Ok(())
    }

    /// Owner-gated.
    pub fn revoke_pool(
        env: Env,
        tokens: Vec<Address>,
        pool_index: BytesN<32>,
    ) -> Result<(), AdapterError> {
        Self::auth_owner(&env)?;
        let key = Self::pool_key(&env, &tokens, &pool_index);
        let mut pools = Self::pool_keys(&env);
        let idx = pools
            .first_index_of(&key)
            .ok_or(AdapterError::VenueNotAllowed)?;
        pools.remove(idx);
        env.storage().persistent().set(&Key::Pools, &pools);
        ttl::extend_persistent(&env, &Key::Pools);
        Ok(())
    }

    pub fn pools(env: Env) -> Vec<BytesN<32>> {
        Self::pool_keys(&env)
    }

    /// Whether this exact `(tokens, pool_index)` pair is permitted.
    pub fn pool_allowed(env: Env, tokens: Vec<Address>, pool_index: BytesN<32>) -> bool {
        Self::pool_keys(&env).contains(Self::pool_key(&env, &tokens, &pool_index))
    }

    /// Storage-layout version.
    pub fn version(_env: Env) -> u32 {
        1
    }

    fn auth_owner(env: &Env) -> Result<(), AdapterError> {
        let owner = ownership::owner(env).map_err(|_| AdapterError::NotInitialized)?;
        owner.require_auth();
        Ok(())
    }

    fn pool_keys(env: &Env) -> Vec<BytesN<32>> {
        env.storage()
            .persistent()
            .get(&Key::Pools)
            .unwrap_or_else(|| Vec::new(env))
    }

    /// `sha256(token_0 ‖ … ‖ token_n ‖ pool_index)`. ADR-014.
    fn pool_key(env: &Env, tokens: &Vec<Address>, pool_index: &BytesN<32>) -> BytesN<32> {
        let mut buf = Bytes::new(env);
        for token in tokens.iter() {
            buf.append(&token.to_xdr(env));
        }
        buf.append(&Bytes::from_array(env, &pool_index.to_array()));
        env.crypto().sha256(&buf).into()
    }

    /// Strictly ascending by contract address.
    ///
    /// Strict, not merely non-descending: a repeated token would make the
    /// desired-amounts vector ambiguous about which slot an amount lands in.
    fn require_sorted(tokens: &Vec<Address>) -> Result<(), AdapterError> {
        if tokens.len() < 2 || tokens.len() > MAX_POOL_TOKENS {
            return Err(AdapterError::WrongParams);
        }
        for i in 1..tokens.len() {
            let prev = tokens.get(i - 1).ok_or(AdapterError::WrongParams)?;
            let cur = tokens.get(i).ok_or(AdapterError::WrongParams)?;
            if prev >= cur {
                return Err(AdapterError::WrongParams);
            }
        }
        Ok(())
    }

    /// Authorizes a `transfer(adapter → dest, amount)` that a downstream contract
    /// makes on this adapter's behalf, scoped to one token and one amount.
    ///
    /// Used for standalone pulls (e.g. by the router itself). For pulls nested
    /// inside a pool call, use the sub-invocation structure in
    /// `authorize_pool_deposit` / `authorize_pool_withdraw` instead.
    #[allow(dead_code)]
    fn authorize_pull(env: &Env, dest: &Address, token: &Address, amount: i128) {
        let args: Vec<Val> = vec![
            env,
            env.current_contract_address().into_val(env),
            dest.into_val(env),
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

    /// Authorizes the `burn(adapter, amount)` the router makes when withdrawing.
    fn authorize_burn(env: &Env, share: &Address, amount: i128) {
        let args: Vec<Val> = vec![
            env,
            env.current_contract_address().into_val(env),
            amount.into_val(env),
        ];
        env.authorize_as_current_contract(vec![
            env,
            InvokerContractAuthEntry::Contract(SubContractInvocation {
                context: ContractContext {
                    contract: share.clone(),
                    fn_name: Symbol::new(env, "burn"),
                    args,
                },
                sub_invocations: vec![env],
            }),
        ]);
    }

    /// Authorizes the pool's `deposit(user, desired_amounts, min_shares)` call
    /// that the router dispatches to. The pool does `user.require_auth()` where
    /// `user` is this adapter — but the adapter is not the direct caller (the
    /// router is), so implicit invoker auth does not apply. This entry covers
    /// that auth check.
    ///
    /// The token transfers the pool makes (`token.transfer(adapter, pool, amt)`)
    /// are **sub-invocations** of the pool deposit — Soroban's auth framework
    /// requires the auth tree to mirror the call tree.
    ///
    /// The pool address is passed in directly to avoid a redundant `get_pools`
    /// cross-contract call (budget optimization).
    fn authorize_pool_deposit(
        env: &Env,
        pool: &Address,
        tokens: &Vec<Address>,
        desired: &Vec<u128>,
        min_shares: u128,
    ) {
        // Build sub-invocations: one token.transfer per token in the vector.
        let mut transfer_subs: Vec<InvokerContractAuthEntry> = Vec::new(env);
        for i in 0..tokens.len() {
            let token = tokens.get(i).unwrap();
            let amt_u128 = desired.get(i).unwrap_or(0);
            let amt_i128 = amt_u128 as i128;
            let transfer_args: Vec<Val> = vec![
                env,
                env.current_contract_address().into_val(env),
                pool.into_val(env),
                amt_i128.into_val(env),
            ];
            transfer_subs.push_back(InvokerContractAuthEntry::Contract(SubContractInvocation {
                context: ContractContext {
                    contract: token,
                    fn_name: Symbol::new(env, "transfer"),
                    args: transfer_args,
                },
                sub_invocations: vec![env],
            }));
        }

        let args: Vec<Val> = vec![
            env,
            env.current_contract_address().into_val(env),
            desired.into_val(env),
            min_shares.into_val(env),
        ];
        env.authorize_as_current_contract(vec![
            env,
            InvokerContractAuthEntry::Contract(SubContractInvocation {
                context: ContractContext {
                    contract: pool.clone(),
                    fn_name: Symbol::new(env, "deposit"),
                    args,
                },
                sub_invocations: transfer_subs,
            }),
        ]);
    }

    /// Authorizes the pool's `withdraw(user, share_amount, min_amounts)` call.
    /// Same reason as `authorize_pool_deposit` — the router is the direct
    /// caller of the pool, not this adapter.
    fn authorize_pool_withdraw(env: &Env, pool: &Address, shares: u128, min_amounts: &Vec<u128>) {
        let args: Vec<Val> = vec![
            env,
            env.current_contract_address().into_val(env),
            shares.into_val(env),
            min_amounts.into_val(env),
        ];
        env.authorize_as_current_contract(vec![
            env,
            InvokerContractAuthEntry::Contract(SubContractInvocation {
                context: ContractContext {
                    contract: pool.clone(),
                    fn_name: Symbol::new(env, "withdraw"),
                    args,
                },
                sub_invocations: vec![env],
            }),
        ]);
    }

    /// Moves this adapter's whole balance of `token` to `to`. Returns what moved.
    fn sweep(env: &Env, token: &Address, to: &Address) -> i128 {
        let here = env.current_contract_address();
        let client = TokenClient::new(env, token);
        let held = client.balance(&here);
        if held > 0 {
            client.transfer(&here, to, &held);
        }
        held
    }
}

#[contractimpl]
impl FortAdapter for AquaLpAdapter {
    fn caps(env: Env) -> AdapterCaps {
        AdapterCaps {
            // No receiver parameter anywhere on this venue. The sweep is not an
            // implementation detail, it is the class.
            auth_class: AuthClass::ActorOnly,
            actions: vec![
                &env,
                Action::AddLiquidity,
                Action::RemoveLiquidity,
                Action::ClaimRewards,
            ],
            version: 1,
        }
    }

    /// # Verification
    ///
    /// Measured by this adapter's **own** balance delta across the router call,
    /// then swept. Measuring on the adapter rather than on the beneficiary is
    /// deliberate and matches `soroswap-adapter`: the beneficiary may already
    /// hold the token, and a delta on their balance would count what they came
    /// in with. The router's return values are ignored (ADR-007).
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

        let AquaLpParams {
            pool_index,
            tokens,
            measured,
        } = match params {
            AdapterParams::AquaLp(p) => p,
            _ => return Err(AdapterError::WrongParams),
        };
        Self::require_sorted(&tokens)?;
        if !Self::pool_allowed(env.clone(), tokens.clone(), pool_index.clone()) {
            return Err(AdapterError::VenueNotAllowed);
        }

        let router = Self::router(env.clone())?;
        let here = env.current_contract_address();
        let client = AquaRouterClient::new(&env, &router);

        // Single get_pools call — reused for existence check, pool address
        // resolution, and authorize_pool_deposit. Each call crosses into the
        // router contract and deserializes the full Map, so consolidating saves
        // significant CPU budget.
        let pools_map = client.get_pools(&tokens);
        let pool = pools_map
            .get(pool_index.clone())
            .ok_or(AdapterError::VenueNotAllowed)?;
        let share = client.share_id(&tokens, &pool_index);

        // Everything this call could end up holding, assembled before the call so
        // the sweep set cannot be derived from what happened to work (I4).
        let mut touched: Vec<Address> = vec![&env, share.clone()];
        for token in tokens.iter() {
            if !touched.contains(&token) {
                touched.push_back(token);
            }
        }

        let (out_token, produced) = match action {
            Action::AddLiquidity => {
                math::require_positive(amount).map_err(|_| AdapterError::AmountConversion)?;
                // Verify token_in is part of this pool.
                if !tokens.contains(&token_in) {
                    return Err(AdapterError::WrongParams);
                }

                // Balanced deposit: use the adapter's actual balance of EACH
                // pool token as desired_amounts. The executor transfers all
                // pool tokens it holds to the adapter before calling execute,
                // so the adapter may hold multiple tokens. This enables
                // constant-product pools that require both sides.
                let mut desired: Vec<u128> = Vec::new(&env);
                for i in 0..tokens.len() {
                    let t = tokens.get(i).ok_or(AdapterError::WrongParams)?;
                    let bal = TokenClient::new(&env, &t).balance(&here);
                    let bal_u128 = if bal > 0 {
                        math::i128_to_u128(bal).map_err(|_| AdapterError::AmountConversion)?
                    } else {
                        0
                    };
                    desired.push_back(bal_u128);
                }
                let floor =
                    math::i128_to_u128(min_out).map_err(|_| AdapterError::AmountConversion)?;

                let before = TokenClient::new(&env, &share).balance(&here);
                // authorize_pool_deposit now includes the token transfers as
                // sub-invocations of pool.deposit — matching the actual call tree.
                Self::authorize_pool_deposit(&env, &pool, &tokens, &desired, floor);
                client.deposit(&here, &tokens, &pool_index, &desired, &floor);
                let gained = math::sub(TokenClient::new(&env, &share).balance(&here), before)
                    .map_err(|_| AdapterError::ZeroOutput)?;

                (share.clone(), gained)
            }
            Action::RemoveLiquidity => {
                math::require_positive(amount).map_err(|_| AdapterError::AmountConversion)?;
                if token_in != share {
                    return Err(AdapterError::WrongParams);
                }
                if !tokens.contains(&measured) {
                    return Err(AdapterError::WrongParams);
                }
                let slot = tokens
                    .first_index_of(&measured)
                    .ok_or(AdapterError::WrongParams)?;

                // The router's own floor as well as the adapter's, on the same
                // token. Two independent checks, the way `soroswap-adapter`
                // bounds a swap.
                let mut floors: Vec<u128> = Vec::new(&env);
                for i in 0..tokens.len() {
                    floors.push_back(if i == slot {
                        math::i128_to_u128(min_out).map_err(|_| AdapterError::AmountConversion)?
                    } else {
                        0
                    });
                }
                let shares =
                    math::i128_to_u128(amount).map_err(|_| AdapterError::AmountConversion)?;

                let before = TokenClient::new(&env, &measured).balance(&here);
                Self::authorize_burn(&env, &share, amount);
                Self::authorize_pool_withdraw(&env, &pool, shares, &floors);
                client.withdraw(&here, &tokens, &pool_index, &shares, &floors);
                let gained = math::sub(TokenClient::new(&env, &measured).balance(&here), before)
                    .map_err(|_| AdapterError::ZeroOutput)?;

                (measured.clone(), gained)
            }
            Action::ClaimRewards => {
                // Output-only: nothing was transferred in, so nothing is owed
                // back if the claim is empty.
                if !touched.contains(&measured) {
                    touched.push_back(measured.clone());
                }
                let before = TokenClient::new(&env, &measured).balance(&here);
                client.claim(&here, &tokens, &pool_index);
                let gained = math::sub(TokenClient::new(&env, &measured).balance(&here), before)
                    .map_err(|_| AdapterError::ZeroOutput)?;

                (measured.clone(), gained)
            }
            _ => return Err(AdapterError::UnsupportedAction),
        };

        if produced <= 0 {
            return Err(AdapterError::ZeroOutput);
        }
        if produced < min_out {
            return Err(AdapterError::SlippageExceeded);
        }

        // Class B. Everything the pool paid out goes to the beneficiary — not
        // only the measured token, because a withdrawal produces all of them.
        for token in touched.iter() {
            Self::sweep(&env, &token, &beneficiary);
        }
        base::assert_no_residual(&env, &touched)?;

        Executed {
            caller,
            beneficiary,
            pool_index,
            action,
            token_out: out_token.clone(),
            amount_in: amount,
            produced,
        }
        .publish(&env);

        Ok(Outcome {
            kind: ValueKind::Token,
            token_out: out_token,
            amount_out: produced,
        })
    }
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PoolAllowed {
    #[topic]
    pub pool_index: BytesN<32>,
    pub key: BytesN<32>,
    pub tokens: u32,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Executed {
    #[topic]
    pub caller: Address,
    #[topic]
    pub beneficiary: Address,
    pub pool_index: BytesN<32>,
    pub action: Action,
    pub token_out: Address,
    pub amount_in: i128,
    pub produced: i128,
}

#[cfg(test)]
mod test;
