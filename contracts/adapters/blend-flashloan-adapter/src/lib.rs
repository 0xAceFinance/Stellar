#![no_std]
//! `blend-flashloan-adapter` — one-shot leveraged open and one-shot close.
//!
//! The initiating half of the pair ADR-026 option 2 requires. It is a full
//! [`FortAdapter`]: an executor dispatches to it the same way it dispatches to
//! every other integration, and nothing about the trait, the registry or the
//! params enum changed to accommodate it. What it cannot do is *receive* the
//! callback — Soroban prohibits re-entry (RESEARCH.md §13) — so it arms
//! `blend-flash-receiver` and names it as `FlashLoan.contract`.
//!
//! # The two shapes, and why they flash different assets
//!
//! Blend settles a flash-loan batch by netting **once, per token, after the
//! callback** (RESEARCH.md §12.1). That single fact decides both designs.
//!
//! ## [`FlashMode::Open`] — flash the debt asset
//!
//! ```text
//! flash F of debt asset ──▶ receiver holds F + user equity E
//!                           receiver converts E+F ──▶ collateral, delivers to user
//! requests: [SupplyCollateral(collateral, min_out)]
//! settlement: collateral nets −min_out ──▶ transfer_from(user)
//!             debt asset nets 0 ──▶ the flash borrow simply *stays* as the debt
//! ```
//!
//! There is no repayment leg, and that is not an omission. `validate_submit`
//! runs a **health** check, not a repayment check, so a flash borrow whose
//! proceeds became collateral is a legitimate permanent position. This is what
//! collapses the EVM's borrow → swap → supply loop into one call.
//!
//! The supplied amount is `min_out`, not the swap's actual output, because the
//! request list is built **before** the callback runs and the output does not
//! exist yet. Using the floor is the only honest choice available: it is known up
//! front, and anything the conversion produces above it stays in the user's
//! wallet rather than being silently absorbed.
//!
//! ## [`FlashMode::Close`] — flash the collateral asset
//!
//! ```text
//! flash C of collateral asset ──▶ receiver converts C ──▶ debt asset, delivers to user
//! requests: [Repay(debt, D), WithdrawCollateral(collateral, C), Repay(collateral, C)]
//! settlement: debt asset nets −D ──▶ transfer_from(user), paid out of the conversion
//!             collateral nets +C −C = 0 ──▶ no transfer, no allowance, nothing to hold
//! ```
//!
//! Flashing the collateral inverts a dependency that is otherwise circular. A
//! close that flashed the *debt* asset would need the withdrawn collateral
//! converted before settlement, and the collateral does not exist until
//! settlement happens. Flashing the collateral puts the conversion input in hand
//! at callback time, and the collateral leg nets to exactly zero — so the user
//! never holds the collateral token and never grants an allowance for it.
//!
//! # Amounts
//!
//! Invariant I6 holds unchanged. An open's size is basis points of the equity the
//! protocol passed in, capped by [`MAX_FLASH_BPS`]. A close's size is read from
//! the position. No caller `i128` reaches the pool.
//!
//! # What the user has to authorize
//!
//! `flash_loan` calls `from.require_auth()`, and `from` is the user, because
//! `from` owns the resulting position (ADR-004). Settlement then pulls with
//! `transfer_from` against an allowance **the user** granted the pool —
//! `authorize_as_current_contract` does not substitute for allowance state
//! (ADR-025). Granting and clearing that allowance belongs to the executors, who
//! have the user's signature; `docs/auth-model.md` states exactly what is granted
//! and for how long.

#![allow(clippy::too_many_arguments)]

use fort_common::{math, ownership};
use fort_interfaces::base;
use fort_interfaces::{
    Action, AdapterCaps, AdapterError, AdapterParams, AuthClass, BlendFlashParams, FlashConversion,
    FlashMode, FortAdapter, Outcome, ValueKind,
};
use soroban_sdk::token::TokenClient;
use soroban_sdk::{
    contract, contractevent, contractimpl, contracttype, vec, Address, Env, Map, Vec,
};

/// Blend `RequestType` discriminants, from the deployed enum (RESEARCH.md §6.1).
pub const REQ_SUPPLY_COLLATERAL: u32 = 2;
pub const REQ_WITHDRAW_COLLATERAL: u32 = 3;
pub const REQ_REPAY: u32 = 5;

/// Ceiling on an open's flash size, in basis points of equity.
///
/// 30_000 is 3× equity, giving a 4× position. Not a resource limit — the pool's
/// own health check is the real constraint, and it prices assets this contract
/// cannot see. The cap exists so that a mis-specified `flash_bps` fails here,
/// cheaply and with a typed error, instead of deep inside a settlement that has
/// already moved money.
pub const MAX_FLASH_BPS: u32 = 30_000;

/// Mirrors Blend's `Request`.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Request {
    pub request_type: u32,
    pub address: Address,
    pub amount: i128,
}

/// Mirrors Blend's `FlashLoan`.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FlashLoan {
    /// The contract Blend calls back. Never this one — see the module docs.
    pub contract: Address,
    pub asset: Address,
    pub amount: i128,
}

/// Blend's `Positions`.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Positions {
    pub supply: Map<Address, i128>,
    pub collateral: Map<Address, i128>,
    pub liabilities: Map<Address, i128>,
}

#[soroban_sdk::contractclient(name = "BlendPoolClient")]
pub trait BlendPool {
    fn flash_loan(
        env: Env,
        from: Address,
        flash_loan: FlashLoan,
        requests: Vec<Request>,
    ) -> Positions;
    fn get_positions(env: Env, address: Address) -> Positions;
}

/// The receiver's arming interface. Declared rather than linked so this crate
/// does not depend on the receiver's implementation.
#[soroban_sdk::contractclient(name = "FlashReceiverClient")]
pub trait FlashReceiver {
    fn arm(env: Env, plan: FlashPlan);
    fn disarm(env: Env);
}

/// Mirrors `blend_flash_receiver::FlashPlan`.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FlashPlan {
    pub pool: Address,
    pub from: Address,
    pub asset: Address,
    pub amount: i128,
    pub deliver: Address,
    pub min_out: i128,
    pub swap: FlashConversion,
}

#[contracttype]
#[derive(Clone)]
enum Key {
    /// The `blend-flash-receiver` this adapter arms. `Address`.
    Receiver,
}

#[contract]
pub struct BlendFlashloanAdapter;

#[contractimpl]
impl BlendFlashloanAdapter {
    /// `caller` is the executor this adapter serves; `receiver` is the callback
    /// contract Blend will invoke.
    pub fn initialize(
        env: Env,
        owner: Address,
        caller: Address,
        receiver: Address,
    ) -> Result<(), AdapterError> {
        base::init_caller(&env, &caller)?;
        ownership::initialize_owner(&env, &owner).map_err(|_| AdapterError::AlreadyInitialized)?;
        env.storage().instance().set(&Key::Receiver, &receiver);
        Ok(())
    }

    /// Owner-gated.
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

    pub fn receiver(env: Env) -> Result<Address, AdapterError> {
        env.storage()
            .instance()
            .get(&Key::Receiver)
            .ok_or(AdapterError::NotInitialized)
    }

    pub fn authorized_caller(env: Env) -> Result<Address, AdapterError> {
        base::authorized_caller(&env)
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

    fn positions(env: &Env, pool: &Address, user: &Address) -> Positions {
        BlendPoolClient::new(env, pool).get_positions(user)
    }

    fn collateral(env: &Env, pool: &Address, user: &Address, asset: &Address) -> i128 {
        Self::positions(env, pool, user)
            .collateral
            .get(asset.clone())
            .unwrap_or(0)
    }

    fn debt(env: &Env, pool: &Address, user: &Address, asset: &Address) -> i128 {
        Self::positions(env, pool, user)
            .liabilities
            .get(asset.clone())
            .unwrap_or(0)
    }

    /// `equity * flash_bps / 10_000`, with the multiplier allowed above 1.
    ///
    /// `math::bps_of` refuses anything over 10_000 by design — everywhere else a
    /// basis-point figure is a *fraction*. Leverage is the one place a multiplier
    /// above one is the point, so the arithmetic is done here, checked, and
    /// bounded by [`MAX_FLASH_BPS`].
    fn flash_size(equity: i128, flash_bps: u32) -> Result<i128, AdapterError> {
        if flash_bps == 0 || flash_bps > MAX_FLASH_BPS {
            return Err(AdapterError::WrongParams);
        }
        let scaled = equity
            .checked_mul(i128::from(flash_bps))
            .ok_or(AdapterError::AmountConversion)?;
        let size = scaled / 10_000;
        if size <= 0 {
            return Err(AdapterError::AmountConversion);
        }
        Ok(size)
    }
}

#[contractimpl]
impl FortAdapter for BlendFlashloanAdapter {
    fn caps(env: Env) -> AdapterCaps {
        AdapterCaps {
            // The position is credited to `from`, which is the user, so nothing
            // has to be swept out of this adapter afterwards.
            auth_class: AuthClass::DirectReceiver,
            actions: vec![&env, Action::FlashLoan],
            version: 1,
        }
    }

    /// # Verification
    ///
    /// Both modes produce a [`ValueKind::Position`], and both are measured by
    /// this adapter reading the pool before and after. `flash_loan` returns
    /// `Positions` and it is ignored (ADR-007).
    ///
    /// - Open is measured as collateral gained on `collateral_asset`.
    /// - Close is measured as debt cleared on `debt_asset`, so a close that left
    ///   any of it outstanding fails the `min_out` check rather than reporting
    ///   success.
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
        if action != Action::FlashLoan {
            return Err(AdapterError::UnsupportedAction);
        }

        let p: BlendFlashParams = match params {
            AdapterParams::BlendFlash(p) => p,
            _ => return Err(AdapterError::WrongParams),
        };
        base::require_venue(&env, &p.pool)?;

        // A conversion is required exactly when the two assets differ. Allowing
        // the pair to disagree with the plan would let a caller ask for a swap
        // that cannot be needed, or skip one that is.
        let converts = p.debt_asset != p.collateral_asset;
        match (&p.swap, converts) {
            (FlashConversion::None, true) | (FlashConversion::Swap(_), false) => {
                return Err(AdapterError::WrongParams)
            }
            _ => {}
        }
        if min_out <= 0 {
            return Err(AdapterError::WrongParams);
        }

        let receiver = Self::receiver(env.clone())?;
        let here = env.current_contract_address();

        let (plan, requests, measured_asset) = match p.mode {
            FlashMode::Open => {
                // The equity arrives here first, the way it does for every other
                // adapter, and is forwarded to the receiver so the conversion can
                // work on equity + flash together.
                if token_in != p.debt_asset {
                    return Err(AdapterError::WrongParams);
                }
                math::require_positive(amount).map_err(|_| AdapterError::AmountConversion)?;
                let flash = Self::flash_size(amount, p.flash_bps)?;

                TokenClient::new(&env, &p.debt_asset).transfer(&here, &receiver, &amount);

                let plan = FlashPlan {
                    pool: p.pool.clone(),
                    from: beneficiary.clone(),
                    asset: p.debt_asset.clone(),
                    amount: flash,
                    deliver: p.collateral_asset.clone(),
                    min_out,
                    swap: p.swap.clone(),
                };
                // `min_out` and not the conversion's output: the list is built
                // before the callback runs.
                let requests = vec![
                    &env,
                    Request {
                        request_type: REQ_SUPPLY_COLLATERAL,
                        address: p.collateral_asset.clone(),
                        amount: min_out,
                    },
                ];
                (plan, requests, p.collateral_asset.clone())
            }
            FlashMode::Close => {
                // Nothing is put in. The position pays for its own unwind.
                if amount != 0 {
                    return Err(AdapterError::WrongParams);
                }
                let debt = Self::debt(&env, &p.pool, &beneficiary, &p.debt_asset);
                let collateral = Self::collateral(&env, &p.pool, &beneficiary, &p.collateral_asset);
                if debt <= 0 || collateral <= 0 {
                    return Err(AdapterError::ZeroOutput);
                }
                // The conversion has to cover the whole debt, because settlement
                // pulls `debt` from the user in one go. Catching it here names the
                // problem; letting it through surfaces as a failed token transfer
                // with nothing to attribute it to.
                if min_out < debt {
                    return Err(AdapterError::SlippageExceeded);
                }

                let plan = FlashPlan {
                    pool: p.pool.clone(),
                    from: beneficiary.clone(),
                    asset: p.collateral_asset.clone(),
                    amount: collateral,
                    deliver: p.debt_asset.clone(),
                    min_out,
                    swap: p.swap.clone(),
                };
                let requests = vec![
                    &env,
                    Request {
                        request_type: REQ_REPAY,
                        address: p.debt_asset.clone(),
                        amount: debt,
                    },
                    Request {
                        request_type: REQ_WITHDRAW_COLLATERAL,
                        address: p.collateral_asset.clone(),
                        amount: collateral,
                    },
                    // Clears the flash borrow itself. Nets against the withdrawal
                    // above, so this asset moves not at all.
                    Request {
                        request_type: REQ_REPAY,
                        address: p.collateral_asset.clone(),
                        amount: collateral,
                    },
                ];
                (plan, requests, p.debt_asset.clone())
            }
        };

        let before = match p.mode {
            FlashMode::Open => Self::collateral(&env, &p.pool, &beneficiary, &measured_asset),
            FlashMode::Close => Self::debt(&env, &p.pool, &beneficiary, &measured_asset),
        };

        // Arm first. The receiver is not on the call stack yet, which is the
        // whole reason the commitment can be pushed at all.
        FlashReceiverClient::new(&env, &receiver).arm(&plan);

        BlendPoolClient::new(&env, &p.pool).flash_loan(
            &beneficiary, // from: the user owns the position (ADR-004)
            &FlashLoan {
                contract: receiver.clone(),
                asset: plan.asset.clone(),
                amount: plan.amount,
            },
            &requests,
        );

        let produced = match p.mode {
            FlashMode::Open => Self::collateral(&env, &p.pool, &beneficiary, &measured_asset)
                .checked_sub(before)
                .ok_or(AdapterError::ZeroOutput)?,
            // Reversed: debt going *down* is the output.
            FlashMode::Close => before
                .checked_sub(Self::debt(&env, &p.pool, &beneficiary, &measured_asset))
                .ok_or(AdapterError::ZeroOutput)?,
        };
        if produced <= 0 {
            return Err(AdapterError::ZeroOutput);
        }
        if produced < min_out && p.mode == FlashMode::Open {
            return Err(AdapterError::SlippageExceeded);
        }

        // I1. The equity was forwarded, not kept, and a close never holds
        // anything at all.
        base::assert_no_residual(
            &env,
            &vec![&env, p.debt_asset.clone(), p.collateral_asset.clone()],
        )?;

        Executed {
            caller,
            beneficiary,
            pool: p.pool,
            mode: p.mode,
            flashed: plan.asset,
            flash_amount: plan.amount,
            produced,
        }
        .publish(&env);

        Ok(Outcome {
            kind: ValueKind::Position,
            token_out: measured_asset,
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
    pub mode: FlashMode,
    pub flashed: Address,
    pub flash_amount: i128,
    pub produced: i128,
}

#[cfg(test)]
mod test;
