#![no_std]
//! `fort-strategy-executor` — ordered multi-step execution, atomically.
//!
//! A strategy is a list of [`Step`]s run in order inside one transaction.
//! Intermediate outputs stay with the executor and fund later steps; terminal
//! outputs go to the user; anything still held at the end is swept back. Either
//! the whole list succeeds or the transaction reverts (I3) — Soroban gives that
//! for free, and it is the reason this contract can hold value mid-call at all.
//!
//! # Steps chain by live balance reads
//!
//! A step never names a figure the previous step was *supposed* to produce. It
//! reads what is actually there ([`StepAmount`]). A quote that came in low
//! shrinks every downstream leg rather than failing one of them for insufficient
//! balance — which is what makes a strategy composable with venues that quote.
//!
//! # The cap is 20, and the reason is not what the EVM design assumed
//!
//! `docs/resource-budget.md` measures a step at **7 ledger reads and 3 writes —
//! but only when it touches a venue no earlier step touched.** Footprint is
//! charged per *distinct entry*, not per access, so twenty legs into one pool
//! cost the same footprint as one. The binding limit allows ~55 distinct-venue
//! steps; [`MAX_STEPS`] is 20 because the measured instruction count is a floor
//! (the harness registers contracts natively, not as Wasm) and nothing in the
//! suite executes above five distinct venues. A cap justified by extrapolation
//! should not sit at the extrapolated edge.
//!
//! # Invariants enforced here
//!
//! - **I1 statelessness** — the final sweep plus `assert_zero_balances` over
//!   every token the strategy could have touched.
//! - **I3 atomicity** — one transaction; a failing step reverts everything.
//! - **I4 complete sweep** — the sweep set is built from every `token_in`, every
//!   `token_out`, and the caller's extra list, deduplicated, **before** the
//!   first step runs.
//! - **I8 slippage bounds** — every step carries its own floor.
//! - **I11 registry consistency** — key list and entry map mutate together.
//!
//! # Delta verification, and why the EVM's NM-014 cannot happen here
//!
//! The EVM build snapshotted balances once, up front, and for a token first seen
//! mid-sequence fell back to an *absolute* balance — so a token the user already
//! held was counted as strategy output. This contract snapshots **per step**,
//! immediately after transferring the input and immediately before the call, and
//! measures the delta across that call alone. A first-seen token is not a special
//! case because there is no shared snapshot for it to be missing from. That is a
//! stronger fix than snapshotting every token up front, which is what the port
//! prompt proposed.

use fort_common::{math, ownership, pause, sweep, ttl, upgrade, CommonError};
use fort_interfaces::{Action, AdapterParams, FortAdapterClient, ProtocolInfo, ValueKind};
use soroban_sdk::token::TokenClient;
use soroban_sdk::{contract, contractimpl, Address, BytesN, Env, Symbol, Vec};

mod error;
mod events;
mod registry;
mod storage;
mod types;

pub use error::ExecutorError;
pub use types::{OutputTarget, Seed, Step, StepAmount};

use events::{Rescued, StepExecuted, StrategyExecuted, Swept};

/// Maximum steps in one strategy.
///
/// Derived in `docs/resource-budget.md` from measured footprint, deliberately
/// short of the ~55 the limits allow. Raising it is a decision that document
/// records, not something a refactor does.
pub const MAX_STEPS: u32 = 20;

/// Maximum distinct tokens a strategy may name.
///
/// The real footprint driver. Each token costs the executor a balance entry, the
/// user another, and the sweep touches both. Bounded so the final sweep cannot
/// be the thing that runs out of budget after every step has already succeeded.
pub const MAX_TOKENS: u32 = 12;

pub(crate) fn map_common(e: CommonError) -> ExecutorError {
    ExecutorError::from(e)
}

#[contract]
pub struct FortStrategyExecutor;

#[contractimpl]
impl FortStrategyExecutor {
    // ---------------------------------------------------------------- setup

    pub fn initialize(env: Env, owner: Address) -> Result<(), ExecutorError> {
        ownership::initialize_owner(&env, &owner).map_err(map_common)?;
        ttl::extend_instance(&env);
        Ok(())
    }

    // ------------------------------------------------------------- registry

    pub fn register_protocol(
        env: Env,
        protocol: Symbol,
        adapter: Address,
    ) -> Result<(), ExecutorError> {
        let owner = Self::auth_owner(&env)?;
        registry::register(&env, &owner, &protocol, &adapter)
    }

    pub fn remove_protocol(env: Env, protocol: Symbol) -> Result<(), ExecutorError> {
        let owner = Self::auth_owner(&env)?;
        registry::remove(&env, &owner, &protocol)
    }

    pub fn set_protocol_enabled(
        env: Env,
        protocol: Symbol,
        enabled: bool,
    ) -> Result<(), ExecutorError> {
        let owner = Self::auth_owner(&env)?;
        registry::set_enabled(&env, &owner, &protocol, enabled)
    }

    pub fn protocols(env: Env) -> Vec<Symbol> {
        registry::keys(&env)
    }

    pub fn protocol(env: Env, protocol: Symbol) -> Result<ProtocolInfo, ExecutorError> {
        registry::get(&env, &protocol)
    }

    // ---------------------------------------------------------------- admin

    pub fn owner(env: Env) -> Result<Address, ExecutorError> {
        ownership::owner(&env).map_err(map_common)
    }

    pub fn propose_owner(env: Env, new_owner: Address) -> Result<(), ExecutorError> {
        ownership::propose_owner(&env, &new_owner).map_err(map_common)
    }

    pub fn accept_owner(env: Env) -> Result<(), ExecutorError> {
        ownership::accept_owner(&env).map_err(map_common)
    }

    pub fn pause(env: Env) -> Result<(), ExecutorError> {
        pause::pause(&env).map_err(map_common)
    }

    pub fn unpause(env: Env) -> Result<(), ExecutorError> {
        pause::unpause(&env).map_err(map_common)
    }

    pub fn is_paused(env: Env) -> bool {
        pause::is_paused(&env)
    }

    pub fn queue_upgrade(env: Env, wasm_hash: BytesN<32>) -> Result<(), ExecutorError> {
        upgrade::queue_upgrade(&env, &wasm_hash).map_err(map_common)
    }

    pub fn execute_upgrade(env: Env, wasm_hash: BytesN<32>) -> Result<(), ExecutorError> {
        upgrade::execute_upgrade(&env, &wasm_hash).map_err(map_common)
    }

    pub fn rescue(
        env: Env,
        token: Address,
        to: Address,
        amount: i128,
    ) -> Result<(), ExecutorError> {
        let owner = Self::auth_owner(&env)?;
        math::require_positive(amount).map_err(map_common)?;
        TokenClient::new(&env, &token).transfer(&env.current_contract_address(), &to, &amount);
        Rescued {
            owner,
            token,
            to,
            amount,
        }
        .publish(&env);
        Ok(())
    }

    // ------------------------------------------------------------- strategy

    /// Runs `steps` in order, then returns everything left to the user.
    ///
    /// `seed_token` and `seed_amount` are what the user puts in — pulled once, up
    /// front, so the first step has something to read. `extra_sweep` names tokens
    /// the caller expects to appear that no step declares: an adapter that pays a
    /// reward in a third asset, for instance.
    pub fn execute_strategy(
        env: Env,
        user: Address,
        seed_token: Address,
        seed_amount: i128,
        steps: Vec<Step>,
        extra_sweep: Vec<Address>,
        deadline: u64,
    ) -> Result<u32, ExecutorError> {
        user.require_auth();
        pause::when_not_paused(&env).map_err(map_common)?;
        fort_common::deadline::require_not_expired(&env, deadline).map_err(map_common)?;

        if steps.is_empty() {
            return Err(map_common(CommonError::EmptyInput));
        }
        if steps.len() > MAX_STEPS {
            return Err(ExecutorError::TooManySteps);
        }
        math::require_positive(seed_amount).map_err(map_common)?;

        // I4, built before anything runs. Every token the strategy could
        // conceivably hold, deduplicated: the seed, every input, every declared
        // output, and whatever the caller adds. A sweep set assembled *after*
        // the steps would be a sweep set derived from what happened to work.
        let mut tokens: Vec<Address> = Vec::new(&env);
        Self::note(&mut tokens, &seed_token)?;
        for s in steps.iter() {
            Self::note(&mut tokens, &s.token_in)?;
            Self::note(&mut tokens, &s.token_out)?;
        }
        for t in extra_sweep.iter() {
            Self::note(&mut tokens, &t)?;
        }

        let here = env.current_contract_address();
        TokenClient::new(&env, &seed_token).transfer(&user, &here, &seed_amount);

        for (i, step) in steps.iter().enumerate() {
            Self::run_step(&env, &user, i as u32, &step)?;
        }

        // I4 and I1. Everything left goes back to the user, then the executor
        // asserts it holds none of it.
        for token in tokens.iter() {
            let client = TokenClient::new(&env, &token);
            let held = client.balance(&here);
            if held > 0 {
                client.transfer(&here, &user, &held);
                Swept {
                    user: user.clone(),
                    token: token.clone(),
                    amount: held,
                }
                .publish(&env);
            }
        }
        sweep::assert_zero_balances(&env, &tokens).map_err(map_common)?;

        StrategyExecuted {
            user,
            steps: steps.len(),
            tokens: tokens.len(),
        }
        .publish(&env);

        Ok(steps.len())
    }

    // ---------------------------------------------------- multi-seed strategy

    /// Same as [`Self::execute_strategy`] but pulls **multiple** seed tokens from
    /// the user before running any step.
    ///
    /// # Why this exists
    ///
    /// A constant-product LP deposit (Aquarius) requires both pool tokens present
    /// in the executor before the `AddLiquidity` step runs. The existing
    /// `execute_strategy` pulls exactly one seed token, which forces a prior swap
    /// step — but routing a Soroswap swap through the executor exceeds the 100M
    /// CPU instruction budget (~105M measured). Splitting into a direct Soroswap
    /// call (~35M) followed by this multi-seed entry point (~55M) keeps both
    /// transactions comfortably within limits.
    ///
    /// # Invariants
    ///
    /// Identical to `execute_strategy`: I1, I3, I4, I8, I11. The only difference
    /// is pulling N tokens instead of 1 before step execution begins.
    ///
    /// # Seeds
    ///
    /// Each [`Seed`] names a token and an amount. All are pulled from the user in
    /// one pass before the first step reads any balance. The sweep set includes
    /// every seed token, so nothing can be stranded.
    pub fn execute_strategy_multi_seed(
        env: Env,
        user: Address,
        seeds: Vec<Seed>,
        steps: Vec<Step>,
        extra_sweep: Vec<Address>,
        deadline: u64,
    ) -> Result<u32, ExecutorError> {
        user.require_auth();
        pause::when_not_paused(&env).map_err(map_common)?;
        fort_common::deadline::require_not_expired(&env, deadline).map_err(map_common)?;

        if steps.is_empty() {
            return Err(map_common(CommonError::EmptyInput));
        }
        if steps.len() > MAX_STEPS {
            return Err(ExecutorError::TooManySteps);
        }
        if seeds.is_empty() {
            return Err(map_common(CommonError::EmptyInput));
        }

        // I4: sweep set assembled before anything moves.
        let mut tokens: Vec<Address> = Vec::new(&env);
        for seed in seeds.iter() {
            math::require_positive(seed.amount).map_err(map_common)?;
            Self::note(&mut tokens, &seed.token)?;
        }
        for s in steps.iter() {
            Self::note(&mut tokens, &s.token_in)?;
            Self::note(&mut tokens, &s.token_out)?;
        }
        for t in extra_sweep.iter() {
            Self::note(&mut tokens, &t)?;
        }

        // Pull every seed from the user in one pass.
        let here = env.current_contract_address();
        for seed in seeds.iter() {
            TokenClient::new(&env, &seed.token).transfer(&user, &here, &seed.amount);
        }

        // Run steps — identical logic to execute_strategy.
        for (i, step) in steps.iter().enumerate() {
            Self::run_step(&env, &user, i as u32, &step)?;
        }

        // I4 + I1: sweep everything back, then assert zero.
        for token in tokens.iter() {
            let client = TokenClient::new(&env, &token);
            let held = client.balance(&here);
            if held > 0 {
                client.transfer(&here, &user, &held);
                Swept {
                    user: user.clone(),
                    token: token.clone(),
                    amount: held,
                }
                .publish(&env);
            }
        }
        sweep::assert_zero_balances(&env, &tokens).map_err(map_common)?;

        StrategyExecuted {
            user,
            steps: steps.len(),
            tokens: tokens.len(),
        }
        .publish(&env);

        Ok(steps.len())
    }

    // -------------------------------------------------------------- helpers

    fn auth_owner(env: &Env) -> Result<Address, ExecutorError> {
        let owner = ownership::owner(env).map_err(map_common)?;
        owner.require_auth();
        Ok(owner)
    }

    /// Adds a token to the sweep set if it is not already there.
    fn note(set: &mut Vec<Address>, token: &Address) -> Result<(), ExecutorError> {
        if !set.contains(token) {
            if set.len() >= MAX_TOKENS {
                return Err(ExecutorError::TooManyTokens);
            }
            set.push_back(token.clone());
        }
        Ok(())
    }

    /// Resolves a step's amount against what the executor actually holds.
    fn resolve(env: &Env, amount: StepAmount, token_in: &Address) -> Result<i128, ExecutorError> {
        let held = TokenClient::new(env, token_in).balance(&env.current_contract_address());
        let want = match amount {
            StepAmount::Full => held,
            StepAmount::Bps(bps) => math::bps_of(held, bps).map_err(map_common)?,
            StepAmount::Fixed(v) => v,
        };
        if want <= 0 {
            return Err(ExecutorError::NonPositiveStepAmount);
        }
        if want > held {
            return Err(ExecutorError::InsufficientStepBalance);
        }
        Ok(want)
    }

    /// One step: resolve, transfer, snapshot, call, verify.
    fn run_step(env: &Env, user: &Address, index: u32, step: &Step) -> Result<(), ExecutorError> {
        if step.output_kind == ValueKind::None {
            return Err(ExecutorError::UnsupportedStepKind);
        }
        // ADR-004. A position credited to this contract would pool every user's
        // collateral in one address, where one user's borrow could liquidate
        // another's deposit.
        if step.output_kind == ValueKind::Position && step.output_to != OutputTarget::User {
            return Err(ExecutorError::PositionMustTargetUser);
        }

        let here = env.current_contract_address();
        let info = registry::get_enabled(env, &step.protocol)?;

        let measured = step.output_kind == ValueKind::Token;
        if !measured && step.min_out <= 0 {
            return Err(ExecutorError::PositionRequiresMinOut);
        }

        let beneficiary = match step.output_to {
            OutputTarget::Executor => here.clone(),
            OutputTarget::User => user.clone(),
        };

        // Output-only actions receive nothing from the caller (task 5), so no
        // amount is resolved and no transfer happens.
        let amount = if step.action.takes_input() {
            let a = Self::resolve(env, step.amount, &step.token_in)?;
            TokenClient::new(env, &step.token_in).transfer(&here, &info.adapter, &a);

            // LP deposits on constant-product pools need BOTH tokens. If this is
            // an AddLiquidity step with AquaLpParams, also transfer any other
            // pool tokens the executor holds to the adapter. The adapter then
            // uses its own balance of each to fill all slots in desired_amounts.
            if step.action == Action::AddLiquidity {
                if let AdapterParams::AquaLp(ref lp) = step.params {
                    for token in lp.tokens.iter() {
                        if token != step.token_in {
                            let held = TokenClient::new(env, &token).balance(&here);
                            if held > 0 {
                                TokenClient::new(env, &token).transfer(&here, &info.adapter, &held);
                            }
                        }
                    }
                }
            }

            a
        } else {
            0
        };

        // Snapshot *after* the input transfer and *immediately before* the call.
        // This is the NM-014 fix: the delta spans this call alone, so a token
        // first seen at this step has no shared snapshot to be missing from and
        // a balance the user already held is never counted as output.
        let out_token = TokenClient::new(env, &step.token_out);
        let before = if measured {
            out_token.balance(&beneficiary)
        } else {
            0
        };

        let outcome = FortAdapterClient::new(env, &info.adapter).execute(
            &here,
            &step.action,
            &step.token_in,
            &amount,
            &beneficiary,
            &step.min_out,
            &step.params,
        );

        if outcome.kind != step.output_kind {
            return Err(ExecutorError::OutputKindMismatch);
        }
        if outcome.token_out != step.token_out {
            return Err(ExecutorError::TokenOutMismatch);
        }

        let delivered = if measured {
            math::sub(out_token.balance(&beneficiary), before).map_err(map_common)?
        } else {
            outcome.amount_out
        };
        if delivered < step.min_out {
            return Err(ExecutorError::OutputBelowMinimum);
        }

        StepExecuted {
            user: user.clone(),
            protocol: step.protocol.clone(),
            index,
            token_in: step.token_in.clone(),
            amount_in: amount,
            output_kind: step.output_kind,
            token_out: step.token_out.clone(),
            amount_out: delivered,
        }
        .publish(env);

        Ok(())
    }
}

#[cfg(test)]
mod test;
