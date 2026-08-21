#![no_std]
//! `blend-flash-receiver` — the callback half of a Blend flash loan.
//!
//! # Why this contract exists at all
//!
//! Soroban runs cross-contract calls in `ContractReentryMode::Prohibited`: a
//! contract already on the call stack cannot be re-entered, **not even by a
//! callback it deliberately arranged** (RESEARCH.md §13). The EVM flash-loan
//! idiom — one contract that both initiates the loan and receives `exec_op` — is
//! therefore not expressible here. `A → pool.flash_loan → A.exec_op` is a
//! re-entry of `A` and fails with `Error(Context, InvalidAction)`.
//!
//! Blend's `FlashLoan { contract, asset, amount }` naming the callback contract
//! as a *parameter* rather than defaulting to the caller is not flexibility. It
//! is the mechanism that makes the split mandatory. ADR-026 chose option 2:
//! `blend-flashloan-adapter` keeps its [`fort_interfaces::FortAdapter`] shape and
//! initiates; this contract receives. Nothing about what an adapter *is* changed.
//!
//! # The commitment has to be pushed, not pulled
//!
//! The two guards are the ones the port prompt's Phase 7 task 1 asks for: the
//! caller must be the lending protocol, and a per-invocation commitment stored
//! transiently at entry must match what the callback presents.
//!
//! What the prompt could not anticipate is that **this contract cannot read the
//! commitment from the initiator.** Reading another contract's storage means
//! calling it, and the initiator is on the call stack — re-entry again. So the
//! commitment travels the only direction that is open: the initiator [`arm`]s
//! this contract *before* opening the loan, while this contract is not yet on the
//! stack. [`exec_op`] consumes the plan and deletes it.
//!
//! That also makes the guard stronger than the derived hash ADR-026 settled for.
//! `exec_op(caller, token, amount, fee)` carries no nonce, so a commitment that
//! had to survive an opaque round trip could only be
//! `sha256(domain ‖ from ‖ asset ‖ amount)` — forgeable by anyone who can predict
//! those four values. Here the whole plan is held locally, so the callback's
//! arguments are checked against it field by field, and the plan is single-use.
//!
//! # Guard 1 is `require_auth`, and that is not a shortcut
//!
//! Soroban has no `msg.sender`. What it has is the rule that *"all the
//! `require_auth` calls made on behalf of the **direct invoker** contract address
//! are considered to be authorized"* (RESEARCH.md §4). So `plan.pool.require_auth()`
//! succeeds **only** when the pool is the immediate caller. A contract further up
//! the stack, or an attacker calling [`exec_op`] directly, cannot satisfy it.
//! That is precisely the "caller must be the lending protocol" check, expressed
//! in the one primitive Soroban gives for it.
//!
//! # What it does with the money
//!
//! Exactly one optional conversion, then delivery to the borrower. The receiver
//! runs with the pool on the call stack, which is the least inspectable frame in
//! the system; a general step engine here would be a second strategy executor
//! with none of the second one's guards. One swap covers both shapes —
//! debt → collateral on open, collateral → debt on close.
//!
//! Delivery goes to `plan.from`, the position owner, because Blend settles the
//! request batch by netting per token and pulling with `transfer_from` against
//! **`from`'s** allowance (RESEARCH.md §12.1). Funds left here would settle
//! nothing.
//!
//! # Why no pool call happens in here
//!
//! The pool is on the stack for the whole callback, so `pool.submit` from inside
//! [`exec_op`] would be a re-entry of the *pool*. Every lending leg — supply
//! collateral, borrow, repay, withdraw collateral — rides in the `requests`
//! vector the initiator passes to `flash_loan`, and is settled by the pool after
//! this function returns. Only non-pool work happens here.

use fort_common::{allowlist, math, ownership, sweep, ttl, CommonError};
use fort_interfaces::{
    Action, AdapterParams, FlashConversion, FlashSwap, FortAdapterClient, ValueKind,
};
use soroban_sdk::token::TokenClient;
use soroban_sdk::{
    contract, contracterror, contractevent, contractimpl, contracttype, vec, Address, Env, Symbol,
    Vec,
};

/// Errors owned by this contract. Codes 770–779, per the map in `fort-common`.
#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum ReceiverError {
    /// `exec_op` ran with nothing armed, or the plan was already consumed.
    NoActivePlan = 770,
    /// The callback's `caller` is not the borrower the plan names.
    BorrowerMismatch = 771,
    /// The callback's `token` is not the asset the plan names.
    AssetMismatch = 772,
    /// The callback's `amount` is not the amount the plan names.
    AmountMismatch = 773,
    /// Blend's fee is a hardcoded zero (RESEARCH.md §12.1). Anything else means
    /// this is not the counterparty this contract was built against.
    UnexpectedFee = 774,
    /// A plan is already armed. Arming is single-shot per transaction.
    AlreadyArmed = 775,
    /// The swap leg did not produce the asset the plan promised to deliver.
    DeliveryMismatch = 776,
    /// Less reached the borrower than the plan's floor.
    SlippageExceeded = 777,
    /// Caller is not the initiator this receiver serves.
    UnauthorizedInitiator = 778,
    /// The receiver kept a balance it should have delivered.
    ResidualBalance = 779,
}

impl From<CommonError> for ReceiverError {
    fn from(_: CommonError) -> Self {
        // Only reachable from `assert_zero_balances` and the allowlist checks,
        // both of which are already distinguishable by which call site failed.
        ReceiverError::ResidualBalance
    }
}

/// What [`arm`] records and [`exec_op`] is held to.
///
/// Every field is a thing the callback's own arguments are checked against, or a
/// thing the callback needs and cannot ask anyone for.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FlashPlan {
    /// The pool permitted to drive the callback. Guard 1.
    pub pool: Address,
    /// The position owner. Blend passes this as the callback's `caller`.
    pub from: Address,
    /// The flashed asset.
    pub asset: Address,
    /// The flashed amount.
    pub amount: i128,
    /// What the borrower must end up holding — the same as `asset` when there is
    /// no conversion.
    pub deliver: Address,
    /// Floor on what reaches the borrower, measured by balance delta.
    pub min_out: i128,
    pub swap: FlashConversion,
}

#[contracttype]
#[derive(Clone)]
enum Key {
    /// The one contract permitted to arm this receiver. `Address`.
    Initiator,
    /// The live plan. **Temporary** storage: it must not survive the transaction,
    /// and ADR-012 restricts temporary storage to exactly this — the
    /// intra-transaction flash-loan commitment guard, deleted before the call
    /// returns.
    Armed,
}

#[contract]
pub struct BlendFlashReceiver;

#[contractimpl]
impl BlendFlashReceiver {
    /// `initiator` is the `blend-flashloan-adapter` this receiver serves.
    pub fn initialize(env: Env, owner: Address, initiator: Address) -> Result<(), ReceiverError> {
        if env.storage().instance().has(&Key::Initiator) {
            return Err(ReceiverError::AlreadyArmed);
        }
        ownership::initialize_owner(&env, &owner).map_err(|_| ReceiverError::AlreadyArmed)?;
        env.storage().instance().set(&Key::Initiator, &initiator);
        ttl::extend_instance(&env);
        Ok(())
    }

    pub fn initiator(env: Env) -> Result<Address, ReceiverError> {
        Self::configured_initiator(&env)
    }

    pub fn owner(env: Env) -> Result<Address, ReceiverError> {
        ownership::owner(&env).map_err(|_| ReceiverError::UnauthorizedInitiator)
    }

    /// Owner-gated. Permits `entry_point` on `target`.
    ///
    /// Two-level, target **and** entry point — Phase 7 task 2, and a MEDIUM
    /// finding on the EVM side that came from allowlisting an address and then
    /// letting any function on it be called. Both the pool and the swap adapter
    /// go through this.
    pub fn allow(env: Env, target: Address, entry_point: Symbol) -> Result<(), ReceiverError> {
        allowlist::allow(&env, &target, &entry_point).map_err(ReceiverError::from)
    }

    /// Owner-gated.
    pub fn revoke(env: Env, target: Address, entry_point: Symbol) -> Result<(), ReceiverError> {
        allowlist::revoke(&env, &target, &entry_point).map_err(ReceiverError::from)
    }

    pub fn allowed_targets(env: Env) -> Vec<Address> {
        allowlist::targets(&env)
    }

    /// Records the plan the next [`exec_op`] will be held to.
    ///
    /// Called by the initiator immediately before `pool.flash_loan`, while this
    /// contract is not yet on the call stack. Rejects an existing plan rather
    /// than overwriting: two live plans in one transaction would mean one
    /// callback could satisfy the other's guard.
    pub fn arm(env: Env, plan: FlashPlan) -> Result<(), ReceiverError> {
        let initiator = Self::configured_initiator(&env)?;
        initiator.require_auth();

        if env.storage().temporary().has(&Key::Armed) {
            return Err(ReceiverError::AlreadyArmed);
        }
        allowlist::require_allowed(&env, &plan.pool, &Symbol::new(&env, "flash_loan"))
            .map_err(ReceiverError::from)?;
        if let FlashConversion::Swap(ref s) = plan.swap {
            allowlist::require_allowed(&env, &s.adapter, &Symbol::new(&env, "execute"))
                .map_err(ReceiverError::from)?;
        }
        math::require_positive(plan.amount).map_err(|_| ReceiverError::AmountMismatch)?;

        env.storage().temporary().set(&Key::Armed, &plan);
        ttl::extend_temporary(&env, &Key::Armed);

        Armed {
            initiator,
            pool: plan.pool,
            from: plan.from,
            asset: plan.asset,
            amount: plan.amount,
        }
        .publish(&env);
        Ok(())
    }

    /// Clears an armed plan without running it.
    ///
    /// The initiator calls this if it decides not to open the loan after all.
    /// Without it a plan could sit armed for the rest of the transaction, and the
    /// next `flash_loan` in the same transaction would find it.
    pub fn disarm(env: Env) -> Result<(), ReceiverError> {
        let initiator = Self::configured_initiator(&env)?;
        initiator.require_auth();
        env.storage().temporary().remove(&Key::Armed);
        Ok(())
    }

    /// Whether a plan is currently armed. Read-only.
    pub fn is_armed(env: Env) -> bool {
        env.storage().temporary().has(&Key::Armed)
    }

    /// Blend's `moderc3156` callback.
    ///
    /// # Order of operations, and why
    ///
    /// The plan is loaded and **deleted before anything external is touched**.
    /// A conversion leg calls out to a swap adapter, and an adapter that came
    /// back into this contract would otherwise find the same plan still armed.
    /// Consuming first makes the plan single-use by construction rather than by
    /// the re-entry ban happening to hold.
    pub fn exec_op(
        env: Env,
        caller: Address,
        token: Address,
        amount: i128,
        fee: i128,
    ) -> Result<(), ReceiverError> {
        let plan: FlashPlan = env
            .storage()
            .temporary()
            .get(&Key::Armed)
            .ok_or(ReceiverError::NoActivePlan)?;
        env.storage().temporary().remove(&Key::Armed);

        // Guard 1. Auto-satisfied only for the direct invoker (RESEARCH.md §4),
        // so this is "the caller is the lending protocol" and nothing else can
        // pass it.
        plan.pool.require_auth();

        // Guard 2, field by field. `caller` is Blend's `from`, not the pool.
        if caller != plan.from {
            return Err(ReceiverError::BorrowerMismatch);
        }
        if token != plan.asset {
            return Err(ReceiverError::AssetMismatch);
        }
        if amount != plan.amount {
            return Err(ReceiverError::AmountMismatch);
        }
        // Blend v2 passes `&0` as a literal. A non-zero fee means the contract on
        // the other end is not the one this was written against, and its
        // repayment arithmetic is unknown.
        if fee != 0 {
            return Err(ReceiverError::UnexpectedFee);
        }

        let here = env.current_contract_address();
        let delivered_token = TokenClient::new(&env, &plan.deliver);
        let before = delivered_token.balance(&plan.from);

        // Everything held, not the flashed amount.
        //
        // On an open the initiator forwards the user's equity here before the
        // loan is arranged, so this balance is equity + flash and the conversion
        // has to cover both. Reading it rather than being told it is the same
        // discipline `StepAmount::Full` applies in the strategy executor: the leg
        // works from what is actually present.
        let held = TokenClient::new(&env, &plan.asset).balance(&here);
        if held < amount {
            return Err(ReceiverError::AmountMismatch);
        }

        match plan.swap {
            FlashConversion::None => {
                if plan.deliver != plan.asset {
                    return Err(ReceiverError::DeliveryMismatch);
                }
                TokenClient::new(&env, &plan.asset).transfer(&here, &plan.from, &held);
            }
            FlashConversion::Swap(FlashSwap { adapter, params }) => {
                // The path is the swap's own declaration of what it does. Checking
                // both ends here means a mis-specified path fails before any value
                // moves, rather than after the adapter has spent it.
                if params.path.first() != Some(plan.asset.clone())
                    || params.path.last() != Some(plan.deliver.clone())
                {
                    return Err(ReceiverError::DeliveryMismatch);
                }

                TokenClient::new(&env, &plan.asset).transfer(&here, &adapter, &held);
                let outcome = FortAdapterClient::new(&env, &adapter).execute(
                    &here,
                    &Action::Swap,
                    &plan.asset,
                    &held,
                    // The borrower receives directly. Value that stopped here
                    // would have to be forwarded, and a forward is a place to
                    // lose it.
                    &plan.from,
                    &plan.min_out,
                    &AdapterParams::Soroswap(params),
                );
                if outcome.kind != ValueKind::Token || outcome.token_out != plan.deliver {
                    return Err(ReceiverError::DeliveryMismatch);
                }
            }
        }

        // Measured, not taken from the adapter's word (ADR-007). This is also the
        // only slippage floor on the conversion — the pool's netting will pull a
        // fixed amount from the borrower moments from now, and a short delivery
        // shows up there as a failed transfer with no explanation.
        let produced = math::sub(delivered_token.balance(&plan.from), before)
            .map_err(|_| ReceiverError::SlippageExceeded)?;
        if produced < plan.min_out {
            return Err(ReceiverError::SlippageExceeded);
        }

        // I1. The receiver is a conduit; holding anything after a callback is the
        // stuck-balance finding class in a new location.
        let mut touched: Vec<Address> = vec![&env, plan.asset.clone()];
        if plan.deliver != plan.asset {
            touched.push_back(plan.deliver.clone());
        }
        sweep::assert_zero_balances(&env, &touched).map_err(ReceiverError::from)?;

        Executed {
            pool: plan.pool,
            from: plan.from,
            asset: plan.asset,
            amount,
            delivered: plan.deliver,
            produced,
        }
        .publish(&env);
        Ok(())
    }

    /// Storage-layout version.
    pub fn version(_env: Env) -> u32 {
        1
    }

    fn configured_initiator(env: &Env) -> Result<Address, ReceiverError> {
        env.storage()
            .instance()
            .get(&Key::Initiator)
            .ok_or(ReceiverError::UnauthorizedInitiator)
    }
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Armed {
    #[topic]
    pub initiator: Address,
    #[topic]
    pub from: Address,
    pub pool: Address,
    pub asset: Address,
    pub amount: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Executed {
    #[topic]
    pub pool: Address,
    #[topic]
    pub from: Address,
    pub asset: Address,
    pub amount: i128,
    pub delivered: Address,
    pub produced: i128,
}

#[cfg(test)]
mod test;
