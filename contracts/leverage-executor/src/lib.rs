#![no_std]
//! `leverage-executor` — one-shot leveraged open.
//!
//! The user signs once. Equity goes in, a leveraged Blend position comes out,
//! and nothing is left anywhere it can be stranded.
//!
//! ```text
//! user equity E ──▶ executor ──▶ blend-flashloan-adapter
//!                                   │ arms blend-flash-receiver
//!                                   ▼
//!                                pool.flash_loan(from = user, contract = receiver)
//!                                   │ receiver converts E + F ──▶ collateral, to user
//!                                   ▼
//!                                settlement: SupplyCollateral pulls from the user
//! ```
//!
//! # This contract's whole job is the allowance
//!
//! Everything else is composition the adapter already owns. What only this
//! contract can do is grant the allowance settlement needs, because
//! `handle_transfer_with_allowance` pulls with `transfer_from` against an
//! allowance **the user** granted the pool (RESEARCH.md §12.1), and
//! `authorize_as_current_contract` does not substitute for allowance state
//! (ADR-025). A contract cannot approve on a user's behalf. Only the signature at
//! the root of this transaction can.
//!
//! So the allowance is granted here, immediately before the call, and **cleared
//! here immediately after, in the same transaction**.
//!
//! An expiring allowance alone would not be enough. `expiration_ledger` is a
//! *ledger*, and a ledger holds many transactions — an allowance set to expire at
//! the current ledger is still live for every other transaction in it. Clearing
//! it explicitly, and asserting it reads zero, closes a window that a shorter
//! expiry cannot. Invariant I7 is about there being no standing allowance; this
//! leaves none at all.
//!
//! # Why leverage does not need a loop
//!
//! The flash borrow is never repaid — it *becomes* the position's debt. Blend
//! health-checks rather than demands repayment, so one call does what the EVM
//! build needed a bounded borrow → swap → supply loop for. See
//! `blend-flashloan-adapter`'s module docs and ADR-026.

//!
//! # This contract is not upgradeable, deliberately
//!
//! Finding NM-104. `fort-vault`, `fort-swap-router`, `fort-strategy-executor` and
//! `fort-cross-chain-router` each carry `queue_upgrade` / `execute_upgrade` behind
//! the shared timelock. This one does not, and neither does `exit-executor`.
//!
//! The reason is the allowance. These are the only two contracts that ask a user
//! to grant a standing spending authorization (ADR-025), and an upgradeable
//! contract holding one is the exact shape of the single HIGH finding still open
//! on the EVM side. Removing the upgrade path removes that power entirely rather
//! than bounding it with a delay.
//!
//! The cost is that a defect here cannot be patched in place. The remedy is
//! `pause`, deploy a replacement, and re-point whatever references it — an
//! operator needs to know that **before** an incident, not during one, which is
//! why it is written here and in `audit/THREAT-MODEL.md` rather than left to be
//! discovered.

use fort_common::{deadline, math, ownership, pause, sweep, ttl, CommonError};
use fort_interfaces::{
    Action, AdapterParams, BlendFlashParams, FlashMode, FortAdapterClient, ValueKind,
};
use soroban_sdk::token::TokenClient;
use soroban_sdk::{
    contract, contracterror, contractevent, contractimpl, contracttype, vec, Address, Env, Vec,
};

/// Errors owned by this contract. Codes 500–549, per the map in `fort-common`.
#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum LeverageError {
    AlreadyInitialized = 500,
    NotInitialized = 501,
    Paused = 502,
    DeadlinePassed = 503,
    /// Equity, or the collateral floor, was not positive.
    NonPositiveAmount = 504,
    /// `params.mode` is not [`FlashMode::Open`]. Closing is `exit-executor`'s job.
    WrongMode = 505,
    /// The adapter reported something other than a collateral position.
    UnexpectedOutcome = 506,
    /// Less collateral was credited than the caller's floor.
    OutputBelowMinimum = 507,
    /// The allowance granted for settlement did not read back as zero.
    AllowanceNotCleared = 508,
    /// The executor kept a balance it should have returned.
    ResidualBalance = 509,
    MathError = 510,
}

impl From<CommonError> for LeverageError {
    fn from(e: CommonError) -> Self {
        match e {
            CommonError::AlreadyInitialized => LeverageError::AlreadyInitialized,
            CommonError::NotInitialized => LeverageError::NotInitialized,
            CommonError::Paused => LeverageError::Paused,
            CommonError::DeadlineExpired => LeverageError::DeadlinePassed,
            CommonError::ResidualBalance => LeverageError::ResidualBalance,
            CommonError::NegativeAmount | CommonError::NonPositiveAmount => {
                LeverageError::NonPositiveAmount
            }
            _ => LeverageError::MathError,
        }
    }
}

#[contracttype]
#[derive(Clone)]
enum Key {
    /// The `blend-flashloan-adapter` this executor drives. `Address`.
    Adapter,
}

#[contract]
pub struct LeverageExecutor;

#[contractimpl]
impl LeverageExecutor {
    pub fn initialize(env: Env, owner: Address, adapter: Address) -> Result<(), LeverageError> {
        if env.storage().instance().has(&Key::Adapter) {
            return Err(LeverageError::AlreadyInitialized);
        }
        ownership::initialize_owner(&env, &owner)?;
        env.storage().instance().set(&Key::Adapter, &adapter);
        ttl::extend_instance(&env);
        Ok(())
    }

    pub fn adapter(env: Env) -> Result<Address, LeverageError> {
        env.storage()
            .instance()
            .get(&Key::Adapter)
            .ok_or(LeverageError::NotInitialized)
    }

    pub fn owner(env: Env) -> Result<Address, LeverageError> {
        Ok(ownership::owner(&env)?)
    }

    pub fn propose_owner(env: Env, new_owner: Address) -> Result<(), LeverageError> {
        Ok(ownership::propose_owner(&env, &new_owner)?)
    }

    pub fn accept_owner(env: Env) -> Result<(), LeverageError> {
        Ok(ownership::accept_owner(&env)?)
    }

    pub fn pause(env: Env) -> Result<(), LeverageError> {
        Ok(pause::pause(&env)?)
    }

    pub fn unpause(env: Env) -> Result<(), LeverageError> {
        Ok(pause::unpause(&env)?)
    }

    pub fn is_paused(env: Env) -> bool {
        pause::is_paused(&env)
    }

    /// Storage-layout version.
    pub fn version(_env: Env) -> u32 {
        1
    }

    /// Opens a leveraged position in one transaction.
    ///
    /// `equity` is what the user puts in. `min_collateral` is both the slippage
    /// floor on the conversion **and** the amount supplied as collateral — the
    /// request list is built before the conversion runs, so the floor is the only
    /// figure available (see the adapter's module docs). Anything the conversion
    /// produces above it stays in the user's wallet.
    ///
    /// Returns the collateral the pool actually credited.
    pub fn open(
        env: Env,
        user: Address,
        params: BlendFlashParams,
        equity: i128,
        min_collateral: i128,
        deadline_ledger: u64,
    ) -> Result<i128, LeverageError> {
        user.require_auth();
        pause::when_not_paused(&env)?;
        deadline::require_not_expired(&env, deadline_ledger)?;

        if params.mode != FlashMode::Open {
            return Err(LeverageError::WrongMode);
        }
        math::require_positive(equity)?;
        math::require_positive(min_collateral)?;

        let adapter = Self::adapter(env.clone())?;
        let here = env.current_contract_address();
        let collateral = TokenClient::new(&env, &params.collateral_asset);

        // Settlement pulls exactly `min_collateral` of the collateral asset from
        // the user. Nothing more is granted, and the grant does not outlive the
        // next few lines.
        collateral.approve(
            &user,
            &params.pool,
            &min_collateral,
            &env.ledger().sequence(),
        );

        // Equity travels user → executor → adapter, the same route every other
        // adapter's input takes.
        let debt_token = TokenClient::new(&env, &params.debt_asset);
        debt_token.transfer(&user, &here, &equity);
        debt_token.transfer(&here, &adapter, &equity);

        let outcome = FortAdapterClient::new(&env, &adapter).execute(
            &here,
            &Action::FlashLoan,
            &params.debt_asset,
            &equity,
            &user,
            &min_collateral,
            &AdapterParams::BlendFlash(params.clone()),
        );

        if outcome.kind != ValueKind::Position || outcome.token_out != params.collateral_asset {
            return Err(LeverageError::UnexpectedOutcome);
        }
        if outcome.amount_out < min_collateral {
            return Err(LeverageError::OutputBelowMinimum);
        }

        // Clear, then verify. An allowance is state; leaving it to expire leaves
        // it usable for the rest of the ledger.
        collateral.approve(&user, &params.pool, &0, &0);
        if collateral.allowance(&user, &params.pool) != 0 {
            return Err(LeverageError::AllowanceNotCleared);
        }

        // I1 and I4. The executor is a router; a conversion that overshot leaves
        // its surplus with the user, not here.
        let touched: Vec<Address> = if params.debt_asset == params.collateral_asset {
            vec![&env, params.debt_asset.clone()]
        } else {
            vec![
                &env,
                params.debt_asset.clone(),
                params.collateral_asset.clone(),
            ]
        };
        sweep::sweep_many(&env, &touched, &user)?;
        sweep::assert_zero_balances(&env, &touched)?;

        Opened {
            user,
            pool: params.pool,
            debt_asset: params.debt_asset,
            collateral_asset: params.collateral_asset,
            equity,
            flash_bps: params.flash_bps,
            collateral_credited: outcome.amount_out,
        }
        .publish(&env);

        Ok(outcome.amount_out)
    }

    /// Owner-gated. Last-resort recovery for a token that reached this contract
    /// outside a normal flow.
    pub fn rescue(
        env: Env,
        token: Address,
        to: Address,
        amount: i128,
    ) -> Result<(), LeverageError> {
        ownership::require_owner(&env)?;
        math::require_positive(amount)?;
        TokenClient::new(&env, &token).transfer(&env.current_contract_address(), &to, &amount);
        Ok(())
    }
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Opened {
    #[topic]
    pub user: Address,
    #[topic]
    pub pool: Address,
    pub debt_asset: Address,
    pub collateral_asset: Address,
    pub equity: i128,
    pub flash_bps: u32,
    pub collateral_credited: i128,
}

#[cfg(test)]
mod test;
