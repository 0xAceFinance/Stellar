#![no_std]
//! `fort-swap-router` — swap, then split.
//!
//! A user arrives holding something other than the base asset. One transaction
//! swaps it and fans the proceeds across many protocols by basis points, with
//! every output landing directly with the user. The router holds nothing when a
//! call returns.
//!
//! # Where it differs from `fort-vault`
//!
//! The vault splits an amount it already has. This one cannot: the total is not
//! known until the swap returns, so entries carry **proportions** rather than
//! amounts, and the swap's own `min_out` is the floor on the whole operation —
//! the only place a bad price is catchable before it has been split eight ways.
//!
//! # Invariants enforced here
//!
//! - **I1 statelessness** — every path ends with `assert_zero_balances`.
//! - **I2 direct delivery** — split legs name the user as beneficiary.
//! - **I4 no stranded input** — whatever the swap did not consume goes back to
//!   the user, with an event. The EVM build missed this on two adapters.
//! - **I5 allowlisting** — the swap venue and its entry point are allowlisted by
//!   the adapter (`soroswap-adapter` uses `fort_common::allowlist`, two levels);
//!   the adapters themselves are allowlisted by this contract's registry.
//! - **I6 no caller-inflated amounts** — the amount reaching the swap is the
//!   measured balance the router pulled, never a figure from `AdapterParams`.
//! - **I8 slippage bounds** — a floor on the swap and a floor on every leg.
//! - **I11 registry consistency** — key list and entry map mutate together.
//! - **I12 no dust** — basis points must sum to exactly 10000 and the remainder
//!   goes to the last entry, so dispatched amounts sum to the net exactly.
//!
//! # Duplication with `fort-vault`, stated rather than hidden
//!
//! `registry` and `fee` mirror the vault's. Two separately deployed contracts
//! cannot share storage-bound code — the keys, the error type and the events all
//! differ — so the choice was duplication or a generic parameterised over three
//! of those. The duplication is honest about what it is; a shared abstraction
//! here would have to be re-read twice to answer "what does this contract do".

use fort_common::{math, ownership, pause, sweep, ttl, upgrade, CommonError};
use fort_interfaces::{Action, AdapterParams, FortAdapterClient, ProtocolInfo, ValueKind};
use soroban_sdk::token::TokenClient;
use soroban_sdk::{contract, contractimpl, Address, BytesN, Env, Symbol, Vec};

mod error;
mod events;
mod fee;
mod registry;
mod storage;
mod types;

pub use error::SwapRouterError;
pub use fee::MAX_FEE_BPS;
pub use types::{SplitEntry, SwapLeg};

use events::{Dispatched, InputRefunded, Rescued, SwappedAndSplit};
use storage::SwapKey;

/// Maximum split entries in one call.
///
/// Same footprint reasoning as the vault's cap (ADR-020): `tx_max_footprint_entries`
/// is 400 and each leg costs a registry read, two balance reads, a transfer and
/// whatever the adapter's backend touches. One lower than the vault's ten,
/// because the swap leg is itself a full adapter call with a venue behind it.
pub const MAX_ENTRIES: u32 = 9;

/// Converts a `fort-common` error, preserving its numeric code (ADR-019).
pub(crate) fn map_common(e: CommonError) -> SwapRouterError {
    SwapRouterError::from(e)
}

#[contract]
pub struct FortSwapRouter;

#[contractimpl]
impl FortSwapRouter {
    // ---------------------------------------------------------------- setup

    pub fn initialize(
        env: Env,
        owner: Address,
        base_asset: Address,
        fee_recipient: Address,
    ) -> Result<(), SwapRouterError> {
        if env.storage().instance().has(&SwapKey::FsBaseAsset) {
            return Err(SwapRouterError::AlreadyInitialized);
        }
        ownership::initialize_owner(&env, &owner).map_err(map_common)?;

        env.storage()
            .instance()
            .set(&SwapKey::FsBaseAsset, &base_asset);
        env.storage()
            .instance()
            .set(&SwapKey::FsFeeRecipient, &fee_recipient);
        ttl::extend_instance(&env);
        Ok(())
    }

    /// The asset every split entry is funded in, and what the swap must produce.
    pub fn base_asset(env: Env) -> Result<Address, SwapRouterError> {
        env.storage()
            .instance()
            .get(&SwapKey::FsBaseAsset)
            .ok_or(SwapRouterError::NotInitialized)
    }

    // ------------------------------------------------------------- registry

    pub fn register_protocol(
        env: Env,
        protocol: Symbol,
        adapter: Address,
    ) -> Result<(), SwapRouterError> {
        let owner = Self::auth_owner(&env)?;
        registry::register(&env, &owner, &protocol, &adapter)
    }

    pub fn remove_protocol(env: Env, protocol: Symbol) -> Result<(), SwapRouterError> {
        let owner = Self::auth_owner(&env)?;
        registry::remove(&env, &owner, &protocol)
    }

    pub fn set_protocol_enabled(
        env: Env,
        protocol: Symbol,
        enabled: bool,
    ) -> Result<(), SwapRouterError> {
        let owner = Self::auth_owner(&env)?;
        registry::set_enabled(&env, &owner, &protocol, enabled)
    }

    pub fn protocols(env: Env) -> Vec<Symbol> {
        registry::keys(&env)
    }

    pub fn protocol(env: Env, protocol: Symbol) -> Result<ProtocolInfo, SwapRouterError> {
        registry::get(&env, &protocol)
    }

    // ------------------------------------------------------------------ fee

    pub fn fee_bps(env: Env) -> u32 {
        fee::fee_bps(&env)
    }

    pub fn fee_recipient(env: Env) -> Result<Address, SwapRouterError> {
        fee::fee_recipient(&env)
    }

    pub fn pending_fee_bps(env: Env) -> Result<u32, SwapRouterError> {
        env.storage()
            .instance()
            .get(&SwapKey::FsPendingFeeBps)
            .ok_or(SwapRouterError::NoFeeChangeQueued)
    }

    pub fn queue_fee_change(env: Env, new_bps: u32) -> Result<(), SwapRouterError> {
        // `timelock::queue` authorizes the owner itself — one require_auth per
        // frame, ADR-017.
        let owner = ownership::owner(&env).map_err(map_common)?;
        fee::queue_fee_change(&env, &owner, new_bps)
    }

    pub fn execute_fee_change(env: Env) -> Result<(), SwapRouterError> {
        let owner = Self::auth_owner(&env)?;
        fee::execute_fee_change(&env, &owner)
    }

    pub fn cancel_fee_change(env: Env) -> Result<(), SwapRouterError> {
        fee::cancel_fee_change(&env)
    }

    pub fn set_fee_recipient(env: Env, recipient: Address) -> Result<(), SwapRouterError> {
        let owner = Self::auth_owner(&env)?;
        fee::set_fee_recipient(&env, &owner, &recipient)
    }

    // ---------------------------------------------------------------- admin

    pub fn owner(env: Env) -> Result<Address, SwapRouterError> {
        ownership::owner(&env).map_err(map_common)
    }

    pub fn propose_owner(env: Env, new_owner: Address) -> Result<(), SwapRouterError> {
        ownership::propose_owner(&env, &new_owner).map_err(map_common)
    }

    pub fn accept_owner(env: Env) -> Result<(), SwapRouterError> {
        ownership::accept_owner(&env).map_err(map_common)
    }

    pub fn pause(env: Env) -> Result<(), SwapRouterError> {
        pause::pause(&env).map_err(map_common)
    }

    pub fn unpause(env: Env) -> Result<(), SwapRouterError> {
        pause::unpause(&env).map_err(map_common)
    }

    pub fn is_paused(env: Env) -> bool {
        pause::is_paused(&env)
    }

    pub fn queue_upgrade(env: Env, wasm_hash: BytesN<32>) -> Result<(), SwapRouterError> {
        upgrade::queue_upgrade(&env, &wasm_hash).map_err(map_common)
    }

    pub fn execute_upgrade(env: Env, wasm_hash: BytesN<32>) -> Result<(), SwapRouterError> {
        upgrade::execute_upgrade(&env, &wasm_hash).map_err(map_common)
    }

    /// Recovers stranded tokens. The router accounts no user balance across
    /// transactions (I1), so anything here arrived by accident.
    pub fn rescue(
        env: Env,
        token: Address,
        to: Address,
        amount: i128,
    ) -> Result<(), SwapRouterError> {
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

    // ------------------------------------------------------- swap and split

    /// Swaps `amount_in` of `token_in` into the base asset, then splits the
    /// proceeds across `entries` by basis points.
    ///
    /// Returns the net that reached the protocols — the swap output after the
    /// fee.
    ///
    /// # The order matters
    ///
    /// Fee comes off the **swap output**, not off the input. Taking it off the
    /// input would charge a user for a swap that then failed its slippage floor,
    /// and would make the fee a function of a token the router does not price.
    pub fn swap_and_split(
        env: Env,
        user: Address,
        token_in: Address,
        amount_in: i128,
        swap: SwapLeg,
        entries: Vec<SplitEntry>,
        deadline: u64,
    ) -> Result<i128, SwapRouterError> {
        user.require_auth();
        Self::guard(&env, deadline, entries.len())?;
        math::require_positive(amount_in).map_err(map_common)?;

        let base = Self::base_asset(env.clone())?;
        if token_in == base {
            // Nothing to swap. The vault already does split-only deposits, and
            // routing them through here would run a swap leg that must return
            // its own input — unmeasurable by a delta on one balance.
            return Err(map_common(CommonError::InvalidAddress));
        }

        // I12, checked before anything moves: a distribution that cannot sum
        // correctly should not cost the user a swap first.
        let mut bps_parts: Vec<u32> = Vec::new(&env);
        for e in entries.iter() {
            bps_parts.push_back(e.bps);
            Self::require_routable(e.output_kind)?;
        }
        math::require_bps_sum(&bps_parts).map_err(map_common)?;

        let here = env.current_contract_address();
        let in_token = TokenClient::new(&env, &token_in);
        let base_token = TokenClient::new(&env, &base);

        // Pull the input, then measure. I6: what reaches the swap is the
        // measured balance, never a caller's figure.
        in_token.transfer(&user, &here, &amount_in);
        let held = in_token.balance(&here);

        // ---- the swap leg -------------------------------------------------
        // Beneficiary is the router, deliberately: the proceeds fund the split,
        // and routing them via the user would need a second signature
        // mid-transaction.
        let swap_info = registry::get_enabled(&env, &swap.protocol)?;
        let before = base_token.balance(&here);

        in_token.transfer(&here, &swap_info.adapter, &held);
        let outcome = FortAdapterClient::new(&env, &swap_info.adapter).execute(
            &here,
            &Action::Swap,
            &token_in,
            &held,
            &here,
            &swap.min_out,
            &swap.params,
        );

        // Pinned, not caller-declared — see `SwapLeg`.
        if outcome.kind != ValueKind::Token {
            return Err(SwapRouterError::SwapMustProduceBaseAsset);
        }
        if outcome.token_out != base {
            return Err(SwapRouterError::SwapMustProduceBaseAsset);
        }

        let swapped = math::sub(base_token.balance(&here), before).map_err(map_common)?;
        if swapped < swap.min_out {
            return Err(SwapRouterError::OutputBelowMinimum);
        }

        // ---- fee, then split ----------------------------------------------
        let fee_taken = fee::collect(&env, &user, &base, swapped)?;
        let net = math::sub(swapped, fee_taken).map_err(map_common)?;

        let parts =
            math::split_with_remainder_to_last(&env, net, &bps_parts).map_err(map_common)?;

        let mut touched: Vec<Address> = Vec::new(&env);
        touched.push_back(base.clone());
        touched.push_back(token_in.clone());

        for (i, entry) in entries.iter().enumerate() {
            let amount = parts
                .get(i as u32)
                .ok_or(SwapRouterError::SplitLengthMismatch)?;
            // A legal bps share of a small measured output can still be zero,
            // and the fee comes off before the split. ADR-042.
            if amount <= 0 {
                return Err(SwapRouterError::EntryRoundsToZero);
            }
            let info = registry::get_enabled(&env, &entry.protocol)?;
            Self::dispatch(
                &env,
                &info,
                &user,
                &entry.protocol,
                &base,
                amount,
                entry.output_kind,
                &entry.token_out,
                entry.min_out,
                &entry.params,
            )?;
            if !touched.contains(&entry.token_out) {
                touched.push_back(entry.token_out.clone());
            }
        }

        // ---- I4: nothing of the user's stays here --------------------------
        Self::refund_input(&env, &user, &token_in)?;

        sweep::assert_zero_balances(&env, &touched).map_err(map_common)?;

        SwappedAndSplit {
            user,
            token_in,
            amount_in,
            swapped,
            fee: fee_taken,
            net,
            entries: entries.len(),
        }
        .publish(&env);

        Ok(net)
    }

    // -------------------------------------------------------------- helpers

    fn auth_owner(env: &Env) -> Result<Address, SwapRouterError> {
        let owner = ownership::owner(env).map_err(map_common)?;
        owner.require_auth();
        Ok(owner)
    }

    fn guard(env: &Env, deadline: u64, len: u32) -> Result<(), SwapRouterError> {
        pause::when_not_paused(env).map_err(map_common)?;
        fort_common::deadline::require_not_expired(env, deadline).map_err(map_common)?;
        if len == 0 {
            return Err(map_common(CommonError::EmptyInput));
        }
        if len > MAX_ENTRIES {
            return Err(SwapRouterError::TooManyEntries);
        }
        Ok(())
    }

    /// See `fort_vault`'s equivalent: `None` is expressible on the interface for
    /// executors, and is not routable here because a leg that produces nothing
    /// has taken a fee for no delivery.
    fn require_routable(kind: ValueKind) -> Result<(), SwapRouterError> {
        if kind == ValueKind::None {
            return Err(SwapRouterError::UnsupportedEntryKind);
        }
        Ok(())
    }

    /// Returns whatever the swap did not consume.
    ///
    /// Invariant I4. A swap adapter is supposed to spend its whole input, but
    /// "supposed to" is what the EVM build relied on, and it left dust on two
    /// adapters. Measured and returned rather than assumed away.
    fn refund_input(env: &Env, user: &Address, token_in: &Address) -> Result<(), SwapRouterError> {
        let here = env.current_contract_address();
        let token = TokenClient::new(env, token_in);
        let left = token.balance(&here);
        if left > 0 {
            token.transfer(&here, user, &left);
            InputRefunded {
                user: user.clone(),
                token: token_in.clone(),
                amount: left,
            }
            .publish(env);
        }
        Ok(())
    }

    /// Transfers a share to the adapter and invokes it, verifying independently.
    ///
    /// The two verification strategies are the vault's, for the same reasons —
    /// see ADR-023. A `Token` output is measured on the beneficiary's balance; a
    /// `Position` output cannot be measured from here at all, so the balance
    /// read is skipped and `min_out` must be positive.
    #[allow(clippy::too_many_arguments)]
    fn dispatch(
        env: &Env,
        info: &ProtocolInfo,
        user: &Address,
        protocol: &Symbol,
        base: &Address,
        amount: i128,
        output_kind: ValueKind,
        token_out: &Address,
        min_out: i128,
        params: &AdapterParams,
    ) -> Result<i128, SwapRouterError> {
        let measured = output_kind == ValueKind::Token;
        if !measured && min_out <= 0 {
            return Err(SwapRouterError::PositionRequiresMinOut);
        }

        if amount > 0 {
            TokenClient::new(env, base).transfer(
                &env.current_contract_address(),
                &info.adapter,
                &amount,
            );
        }

        let out_token = TokenClient::new(env, token_out);
        let before = if measured { out_token.balance(user) } else { 0 };

        let outcome = FortAdapterClient::new(env, &info.adapter).execute(
            &env.current_contract_address(),
            &Action::Supply,
            base,
            &amount,
            user,
            &min_out,
            params,
        );

        if outcome.kind != output_kind {
            return Err(SwapRouterError::OutputKindMismatch);
        }
        if outcome.token_out != *token_out {
            return Err(SwapRouterError::TokenOutMismatch);
        }

        let delivered = if measured {
            math::sub(out_token.balance(user), before).map_err(map_common)?
        } else {
            outcome.amount_out
        };
        if delivered < min_out {
            return Err(SwapRouterError::OutputBelowMinimum);
        }

        Dispatched {
            user: user.clone(),
            protocol: protocol.clone(),
            amount_in: amount,
            output_kind,
            token_out: token_out.clone(),
            amount_out: delivered,
        }
        .publish(env);

        Ok(delivered)
    }
}

#[cfg(test)]
mod test;
