#![no_std]
//! `exit-executor` — one-shot exit from a leveraged Blend position.
//!
//! ```text
//! blend-flashloan-adapter ──▶ pool.flash_loan(from = user, asset = COLLATERAL)
//!                                │ receiver converts the collateral ──▶ debt asset, to user
//!                                ▼
//!   settlement, netted per token, once:
//!     debt asset:  Repay(D)                       ──▶ −D  pulled from the user
//!     collateral:  WithdrawCollateral(C) + Repay(C) ──▶  0  never moves
//! ```
//!
//! # The collateral is what gets flashed, and that is the whole design
//!
//! An exit modelled on the EVM build would flash the *debt* asset, repay, pull
//! the collateral out, convert it, and repay the flash. That sequence cannot
//! exist here. Blend nets the request batch **once, after the callback**
//! (RESEARCH.md §12.1), so the withdrawn collateral does not exist until after
//! the only moment the conversion could run. The dependency is circular.
//!
//! Flashing the collateral breaks the circle: the conversion input is in hand
//! when the callback fires, and the collateral leg — withdraw `C`, repay the
//! flash `C` — nets to exactly zero. The user never touches the collateral token,
//! and no allowance is needed for it.
//!
//! # What the user grants
//!
//! One allowance, on the debt asset, for exactly the debt the position carries,
//! granted immediately before the call and cleared immediately after. The size
//! is read from the pool rather than taken from the caller, so an exit cannot be
//! made to approve more than it owes. See `docs/auth-model.md`.
//!
//! # Surplus
//!
//! The conversion delivers to the user, and settlement takes only the debt. What
//! the collateral was worth above the debt is already in the user's wallet before
//! this contract returns — it is never held here, so there is nothing to forget
//! to forward.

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
    contract, contracterror, contractevent, contractimpl, contracttype, vec, Address, Env, Map, Vec,
};

/// Errors owned by this contract. Codes 550–599, per the map in `fort-common`.
#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum ExitError {
    AlreadyInitialized = 550,
    NotInitialized = 551,
    Paused = 552,
    DeadlinePassed = 553,
    /// `params.mode` is not [`FlashMode::Close`]. Opening is `leverage-executor`'s
    /// job.
    WrongMode = 554,
    /// The position carries no debt, or no collateral, so there is nothing to
    /// unwind.
    NothingToExit = 555,
    /// The conversion floor is below the debt settlement will pull. The exit
    /// would fail at the transfer with nothing to attribute it to.
    FloorBelowDebt = 556,
    /// The adapter reported something other than a debt reduction.
    UnexpectedOutcome = 557,
    /// The position still carries debt in the exited asset.
    DebtNotCleared = 558,
    /// The allowance granted for settlement did not read back as zero.
    AllowanceNotCleared = 559,
    /// The executor kept a balance it should have returned.
    ResidualBalance = 560,
    NonPositiveAmount = 561,
    MathError = 562,
}

impl From<CommonError> for ExitError {
    fn from(e: CommonError) -> Self {
        match e {
            CommonError::AlreadyInitialized => ExitError::AlreadyInitialized,
            CommonError::NotInitialized => ExitError::NotInitialized,
            CommonError::Paused => ExitError::Paused,
            CommonError::DeadlineExpired => ExitError::DeadlinePassed,
            CommonError::ResidualBalance => ExitError::ResidualBalance,
            CommonError::NegativeAmount | CommonError::NonPositiveAmount => {
                ExitError::NonPositiveAmount
            }
            _ => ExitError::MathError,
        }
    }
}

/// Blend's `Positions`. Mirrored rather than imported so this contract does not
/// depend on an adapter crate at build time.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Positions {
    pub supply: Map<Address, i128>,
    pub collateral: Map<Address, i128>,
    pub liabilities: Map<Address, i128>,
}

#[soroban_sdk::contractclient(name = "BlendPoolClient")]
pub trait BlendPool {
    fn get_positions(env: Env, address: Address) -> Positions;
}

#[contracttype]
#[derive(Clone)]
enum Key {
    /// The `blend-flashloan-adapter` this executor drives. `Address`.
    Adapter,
}

#[contract]
pub struct ExitExecutor;

#[contractimpl]
impl ExitExecutor {
    pub fn initialize(env: Env, owner: Address, adapter: Address) -> Result<(), ExitError> {
        if env.storage().instance().has(&Key::Adapter) {
            return Err(ExitError::AlreadyInitialized);
        }
        ownership::initialize_owner(&env, &owner)?;
        env.storage().instance().set(&Key::Adapter, &adapter);
        ttl::extend_instance(&env);
        Ok(())
    }

    pub fn adapter(env: Env) -> Result<Address, ExitError> {
        env.storage()
            .instance()
            .get(&Key::Adapter)
            .ok_or(ExitError::NotInitialized)
    }

    pub fn owner(env: Env) -> Result<Address, ExitError> {
        Ok(ownership::owner(&env)?)
    }

    pub fn propose_owner(env: Env, new_owner: Address) -> Result<(), ExitError> {
        Ok(ownership::propose_owner(&env, &new_owner)?)
    }

    pub fn accept_owner(env: Env) -> Result<(), ExitError> {
        Ok(ownership::accept_owner(&env)?)
    }

    pub fn pause(env: Env) -> Result<(), ExitError> {
        Ok(pause::pause(&env)?)
    }

    pub fn unpause(env: Env) -> Result<(), ExitError> {
        Ok(pause::unpause(&env)?)
    }

    pub fn is_paused(env: Env) -> bool {
        pause::is_paused(&env)
    }

    /// Storage-layout version.
    pub fn version(_env: Env) -> u32 {
        1
    }

    /// The debt and collateral an exit would act on. Read-only.
    ///
    /// Exposed because a caller has to choose `min_out` against the debt, and
    /// guessing it is how an exit fails at the settlement transfer instead of at
    /// a typed error.
    pub fn preview(
        env: Env,
        user: Address,
        pool: Address,
        debt_asset: Address,
        collateral_asset: Address,
    ) -> (i128, i128) {
        let p = BlendPoolClient::new(&env, &pool).get_positions(&user);
        (
            p.liabilities.get(debt_asset).unwrap_or(0),
            p.collateral.get(collateral_asset).unwrap_or(0),
        )
    }

    /// Unwinds the whole position in one transaction.
    ///
    /// `min_out` is the floor on what the conversion must produce, and it must
    /// cover the debt in full — settlement pulls the debt in one go. Returns the
    /// debt cleared.
    pub fn close(
        env: Env,
        user: Address,
        params: BlendFlashParams,
        min_out: i128,
        deadline_ledger: u64,
    ) -> Result<i128, ExitError> {
        user.require_auth();
        pause::when_not_paused(&env)?;
        deadline::require_not_expired(&env, deadline_ledger)?;

        if params.mode != FlashMode::Close {
            return Err(ExitError::WrongMode);
        }
        math::require_positive(min_out)?;

        let (debt, collateral) = Self::preview(
            env.clone(),
            user.clone(),
            params.pool.clone(),
            params.debt_asset.clone(),
            params.collateral_asset.clone(),
        );
        if debt <= 0 || collateral <= 0 {
            return Err(ExitError::NothingToExit);
        }
        if min_out < debt {
            return Err(ExitError::FloorBelowDebt);
        }

        let adapter = Self::adapter(env.clone())?;
        let here = env.current_contract_address();
        let debt_token = TokenClient::new(&env, &params.debt_asset);

        // Exactly the debt, read from the pool. A caller cannot inflate it.
        debt_token.approve(&user, &params.pool, &debt, &env.ledger().sequence());

        // No input transfer: `FlashMode::Close` puts nothing in. The position
        // pays for its own unwind out of the collateral.
        let outcome = FortAdapterClient::new(&env, &adapter).execute(
            &here,
            &Action::FlashLoan,
            &params.debt_asset,
            &0,
            &user,
            &min_out,
            &AdapterParams::BlendFlash(params.clone()),
        );

        if outcome.kind != ValueKind::Position || outcome.token_out != params.debt_asset {
            return Err(ExitError::UnexpectedOutcome);
        }

        // Measured against the pool, not against what the adapter said. A partial
        // exit is a different thing from a failed one, and it must not be
        // reported as success.
        let (debt_after, _) = Self::preview(
            env.clone(),
            user.clone(),
            params.pool.clone(),
            params.debt_asset.clone(),
            params.collateral_asset.clone(),
        );
        if debt_after != 0 {
            return Err(ExitError::DebtNotCleared);
        }

        debt_token.approve(&user, &params.pool, &0, &0);
        if debt_token.allowance(&user, &params.pool) != 0 {
            return Err(ExitError::AllowanceNotCleared);
        }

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

        Closed {
            user,
            pool: params.pool,
            debt_asset: params.debt_asset,
            collateral_asset: params.collateral_asset,
            debt_cleared: debt,
            collateral_released: collateral,
        }
        .publish(&env);

        Ok(debt)
    }

    /// Owner-gated. Last-resort recovery.
    pub fn rescue(env: Env, token: Address, to: Address, amount: i128) -> Result<(), ExitError> {
        ownership::require_owner(&env)?;
        math::require_positive(amount)?;
        TokenClient::new(&env, &token).transfer(&env.current_contract_address(), &to, &amount);
        Ok(())
    }
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Closed {
    #[topic]
    pub user: Address,
    #[topic]
    pub pool: Address,
    pub debt_asset: Address,
    pub collateral_asset: Address,
    pub debt_cleared: i128,
    pub collateral_released: i128,
}

#[cfg(test)]
mod test;
