#![no_std]
//! `blend-strategy-adapter` — collateral and debt against a Blend v2 pool.
//!
//! Class A (DirectReceiver): `submit(from, spender, to, …)` names the receiver,
//! so anything the pool pays out reaches the user without the adapter holding
//! it. Sibling of `blend-supply-adapter`, which owns plain supply and withdraw;
//! this one owns the four requests that create or unwind an *obligation* —
//! `SupplyCollateral`, `WithdrawCollateral`, `Borrow`, `Repay`.
//!
//! # Both output forms, in one adapter
//!
//! This is the adapter that makes ADR-023 earn its keep. Two of its four actions
//! produce a position and two produce a token:
//!
//! | action              | what actually happens        | [`ValueKind`] |
//! |---------------------|------------------------------|---------------|
//! | `SupplyCollateral`  | collateral map goes up       | `Position`    |
//! | `Repay`             | liabilities map goes down    | `Position`    |
//! | `Borrow`            | tokens paid to the user      | `Token`       |
//! | `WithdrawCollateral`| tokens paid to the user      | `Token`       |
//!
//! A caller applying one uniform balance-delta rule would verify half of these
//! against a balance that never moves. The adapter reports which it produced and
//! measures the matching quantity itself.
//!
//! # A batch, not a single request
//!
//! [`BlendStrategyParams::ops`] is a list because Blend evaluates account health
//! **once, at the end of `submit`**. Supplying collateral and borrowing against
//! it in one call succeeds where two sequential calls would leave the account
//! momentarily unhealthy in between. So mixed batches are allowed, and `action`
//! selects which of the resulting changes is the one `min_out` bounds.
//!
//! # Amounts are described, never supplied
//!
//! Invariant I6: [`AmountSource`] carries no `i128` from the caller. Every figure
//! reaching the pool is derived from the `amount` argument the protocol itself
//! passed in, or from the adapter's own balance. See ADR-005.
//!
//! # Authorization
//!
//! Identical to `blend-supply-adapter`, and required for the same reason: the
//! pool pulls with `transfer(spender, pool, amount)`, a call made by the **pool**,
//! so contract-invoker auth does not reach it (RESEARCH.md §4). Every op that
//! pushes tokens gets its own scoped `authorize_as_current_contract` grant.
//! Proven necessary by `blend-supply-adapter`'s `test_auth`.

// `FortAdapter::execute` takes eight arguments by design; the trait carries the
// same allow. The lint fires again on each macro-generated impl and client.
#![allow(clippy::too_many_arguments)]

use fort_common::{math, ownership};
use fort_interfaces::base;
use fort_interfaces::{
    Action, AdapterCaps, AdapterError, AdapterParams, AmountSource, AuthClass, BlendOp,
    FortAdapter, Outcome, ValueKind,
};
use soroban_sdk::auth::{ContractContext, InvokerContractAuthEntry, SubContractInvocation};
use soroban_sdk::token::TokenClient;
use soroban_sdk::{
    contract, contractimpl, contracttype, vec, Address, Env, IntoVal, Map, Symbol, Val, Vec,
};

/// Blend `RequestType` discriminants, from the deployed enum (RESEARCH.md §6.1).
pub const REQ_SUPPLY_COLLATERAL: u32 = 2;
pub const REQ_WITHDRAW_COLLATERAL: u32 = 3;
pub const REQ_BORROW: u32 = 4;
pub const REQ_REPAY: u32 = 5;

/// Maximum ops in one call.
///
/// Bounded by the pool's own `max_positions = 6` (RESEARCH.md §10.1), not by a
/// resource estimate: a user cannot hold more than six positions counting supply,
/// collateral and debt, so a batch touching more distinct positions than that
/// cannot succeed no matter how much budget it is given. Rejecting it here costs
/// one comparison instead of a failed `submit`.
pub const MAX_OPS: u32 = 6;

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
/// stores positions by the reserve's index in the pool (from `get_reserve`).
/// This matches the deployed pool's actual return type from `get_positions`.
///
/// All three maps are declared because a `#[contracttype]` struct decodes
/// strictly — a mirror missing a field the pool returns fails at the XDR
/// boundary. This adapter genuinely reads all three.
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
/// `submit` returns `Positions`, and this adapter ignores that return and calls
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

/// Which map an action moves, and in which direction.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Measure {
    /// Collateral going up.
    CollateralGain,
    /// Liabilities going down. Measured as a reduction, so a repay that clears
    /// less debt than `min_out` is caught the same way under-delivery is.
    DebtReduction,
    /// A token arriving in the beneficiary's wallet.
    TokenGain,
}

#[contract]
pub struct BlendStrategyAdapter;

#[contractimpl]
impl BlendStrategyAdapter {
    /// `caller` is the vault or executor this adapter serves; `owner`
    /// administers the pool allowlist.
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

    /// The request discriminant an action is measured against, and how.
    fn classify(action: Action) -> Option<(u32, Measure)> {
        match action {
            Action::SupplyCollateral => Some((REQ_SUPPLY_COLLATERAL, Measure::CollateralGain)),
            Action::Repay => Some((REQ_REPAY, Measure::DebtReduction)),
            Action::Borrow => Some((REQ_BORROW, Measure::TokenGain)),
            Action::WithdrawCollateral => Some((REQ_WITHDRAW_COLLATERAL, Measure::TokenGain)),
            _ => None,
        }
    }

    /// Whether an op pushes tokens *into* the pool, and therefore needs the
    /// adapter to authorize the pool's pull.
    fn pushes_tokens(request_type: u32) -> bool {
        matches!(request_type, REQ_SUPPLY_COLLATERAL | REQ_REPAY)
    }

    /// Turns a described amount into a concrete one.
    ///
    /// `Full` reads the adapter's own balance, which is how an executor hands
    /// over "whatever the previous leg produced" without ever naming a figure.
    fn resolve(env: &Env, source: &AmountSource, asset: &Address, input: i128) -> i128 {
        match source {
            AmountSource::FromInput => input,
            AmountSource::Bps(bps) => math::bps_of(input, *bps).unwrap_or(0),
            AmountSource::Full => {
                TokenClient::new(env, asset).balance(&env.current_contract_address())
            }
        }
    }

    /// Authorizes the `transfer(adapter → pool, amount)` the **pool** makes on
    /// this adapter's behalf.
    ///
    /// Scoped to exactly this token, this recipient and this amount, for this
    /// invocation only — no standing allowance, so invariant I7 holds by
    /// construction rather than by remembering to revoke.
    fn authorize_pulls(env: &Env, pool: &Address, requests: &Vec<Request>) {
        let mut grants: Vec<InvokerContractAuthEntry> = vec![env];
        for req in requests.iter() {
            if !Self::pushes_tokens(req.request_type) {
                continue;
            }
            let args: Vec<Val> = vec![
                env,
                env.current_contract_address().into_val(env),
                pool.into_val(env),
                req.amount.into_val(env),
            ];
            grants.push_back(InvokerContractAuthEntry::Contract(SubContractInvocation {
                context: ContractContext {
                    contract: req.address.clone(),
                    fn_name: Symbol::new(env, "transfer"),
                    args,
                },
                sub_invocations: vec![env],
            }));
        }
        if !grants.is_empty() {
            env.authorize_as_current_contract(grants);
        }
    }

    fn collateral(env: &Env, pool: &Address, user: &Address, asset: &Address) -> i128 {
        // Blend v2 positions are keyed by reserve index (u32), not asset address.
        // Query the reserve to get its index, then look up in the positions map.
        let reserve = BlendPoolClient::new(env, pool).get_reserve(asset);
        let index = reserve.config.index;
        BlendPoolClient::new(env, pool)
            .get_positions(user)
            .collateral
            .get(index)
            .unwrap_or(0)
    }

    fn debt(env: &Env, pool: &Address, user: &Address, asset: &Address) -> i128 {
        // Blend v2 positions are keyed by reserve index (u32), not asset address.
        let reserve = BlendPoolClient::new(env, pool).get_reserve(asset);
        let index = reserve.config.index;
        BlendPoolClient::new(env, pool)
            .get_positions(user)
            .liabilities
            .get(index)
            .unwrap_or(0)
    }
}

#[contractimpl]
impl FortAdapter for BlendStrategyAdapter {
    fn caps(env: Env) -> AdapterCaps {
        AdapterCaps {
            auth_class: AuthClass::DirectReceiver,
            actions: vec![
                &env,
                Action::SupplyCollateral,
                Action::WithdrawCollateral,
                Action::Borrow,
                Action::Repay,
            ],
            version: 1,
        }
    }

    /// # Verification
    ///
    /// The measured quantity follows `action`, never the op list: a batch that
    /// supplies collateral *and* borrows is measured on whichever of the two the
    /// caller said it was doing, and `min_out` bounds that one. The other legs
    /// still happen — they are simply not what this call promised.
    ///
    /// Every measurement is a before/after read of the pool by this adapter.
    /// `submit` returns `Positions` and it is ignored (ADR-007).
    fn execute(
        env: Env,
        caller: Address,
        action: Action,
        // Unused: every asset this adapter touches is named by an op, because a
        // batch can span several. `amount` still carries the input figure that
        // `AmountSource` derives from.
        _token_in: Address,
        amount: i128,
        beneficiary: Address,
        min_out: i128,
        params: AdapterParams,
    ) -> Result<Outcome, AdapterError> {
        base::require_caller(&env, &caller)?;

        let (pool, ops) = match params {
            AdapterParams::BlendStrategy(p) => (p.pool, p.ops),
            _ => return Err(AdapterError::WrongParams),
        };
        base::require_venue(&env, &pool)?;

        let (want, measure) = Self::classify(action).ok_or(AdapterError::UnsupportedAction)?;
        if ops.is_empty() || ops.len() > MAX_OPS {
            return Err(AdapterError::WrongParams);
        }

        // Build the concrete request list, and find the op the caller is being
        // held to. `amount` may legitimately be zero for a borrow — the input is
        // not what is being borrowed — so it is only required positive when some
        // op actually derives from it.
        let mut requests: Vec<Request> = vec![&env];
        let mut touched: Vec<Address> = vec![&env];
        let mut measured: Option<Address> = None;

        for op in ops.iter() {
            let BlendOp {
                request_type,
                asset,
                amount: source,
            } = op;

            if !matches!(
                request_type,
                REQ_SUPPLY_COLLATERAL | REQ_WITHDRAW_COLLATERAL | REQ_BORROW | REQ_REPAY
            ) {
                // Plain supply and withdraw belong to `blend-supply-adapter`.
                // Refusing them here keeps one venue behaviour in one place.
                return Err(AdapterError::WrongParams);
            }
            if source == AmountSource::FromInput || matches!(source, AmountSource::Bps(_)) {
                math::require_positive(amount).map_err(|_| AdapterError::AmountConversion)?;
            }

            let resolved = Self::resolve(&env, &source, &asset, amount);
            if resolved <= 0 {
                return Err(AdapterError::AmountConversion);
            }

            if request_type == want && measured.is_none() {
                measured = Some(asset.clone());
            }
            if !touched.contains(&asset) {
                touched.push_back(asset.clone());
            }
            requests.push_back(Request {
                request_type,
                address: asset,
                amount: resolved,
            });
        }

        // A batch that never performs the action it claims is a mis-declaration,
        // not a no-op: `min_out` would be measured against a quantity nothing in
        // the batch moves.
        let measured = measured.ok_or(AdapterError::WrongParams)?;

        let token = TokenClient::new(&env, &measured);
        let before = match measure {
            Measure::CollateralGain => Self::collateral(&env, &pool, &beneficiary, &measured),
            Measure::DebtReduction => Self::debt(&env, &pool, &beneficiary, &measured),
            Measure::TokenGain => token.balance(&beneficiary),
        };

        Self::authorize_pulls(&env, &pool, &requests);
        BlendPoolClient::new(&env, &pool).submit(
            &beneficiary,                    // from: the user owns the obligation (ADR-004)
            &env.current_contract_address(), // spender: this adapter holds the tokens
            &beneficiary,                    // to: anything paid out goes to the user
            &requests,
        );

        let produced = match measure {
            Measure::CollateralGain => Self::collateral(&env, &pool, &beneficiary, &measured)
                .checked_sub(before)
                .ok_or(AdapterError::ZeroOutput)?,
            // Reversed on purpose: debt going *down* is the output.
            Measure::DebtReduction => before
                .checked_sub(Self::debt(&env, &pool, &beneficiary, &measured))
                .ok_or(AdapterError::ZeroOutput)?,
            Measure::TokenGain => token
                .balance(&beneficiary)
                .checked_sub(before)
                .ok_or(AdapterError::ZeroOutput)?,
        };

        if produced == 0 {
            return Err(AdapterError::ZeroOutput);
        }
        if produced < min_out {
            return Err(AdapterError::SlippageExceeded);
        }

        // Includes any asset the batch touched, not only the measured one — a
        // repay refund arrives in a different asset than the leg being measured.
        base::assert_no_residual(&env, &touched)?;

        Executed {
            caller,
            beneficiary,
            pool,
            asset: measured.clone(),
            ops: requests.len(),
            amount_in: amount,
            produced,
        }
        .publish(&env);

        Ok(Outcome {
            kind: match measure {
                Measure::TokenGain => ValueKind::Token,
                _ => ValueKind::Position,
            },
            // For a position measure this is the asset the obligation is
            // denominated in, not a token that was delivered — `kind` is what
            // says which (ADR-023).
            token_out: measured,
            amount_out: produced,
        })
    }
}

#[soroban_sdk::contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Executed {
    #[topic]
    pub caller: Address,
    #[topic]
    pub beneficiary: Address,
    pub pool: Address,
    pub asset: Address,
    pub ops: u32,
    pub amount_in: i128,
    pub produced: i128,
}

#[cfg(test)]
mod test;
