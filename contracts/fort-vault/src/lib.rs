#![no_std]
//! `fort-vault` — the split-deposit router.
//!
//! A user splits one deposit across many protocols in a single transaction, and
//! every output token lands directly with the user. The vault holds nothing when
//! a call returns.
//!
//! # Invariants enforced here
//!
//! - **I1 statelessness** — every user entry point ends with
//!   `assert_zero_balances`, a runtime check rather than a test-only belief.
//! - **I2 direct delivery** — `beneficiary` is the user, passed through to the
//!   adapter, which either names it as the backend's receiver or sweeps to it.
//! - **I6 no caller-inflated amounts** — [`AdapterParams`] carries no raw `i128`.
//! - **I8 slippage bounds** — every leg carries `min_out`. For a token output it
//!   is verified against the beneficiary's balance delta, not the adapter's
//!   word. For a position output there is no balance to diff, so the bound is
//!   enforced by the adapter and the vault requires it to be positive; see
//!   ADR-023 and [`fort_interfaces::ValueKind`].
//! - **I11 registry consistency** — key list and entry map mutate together.
//! - **I12 no dust** — the net total is split by weight with the remainder
//!   assigned to the last entry, so dispatched amounts sum exactly.
//!
//! # One owner-gated primitive per entry point
//!
//! Soroban allows `require_auth` for an address at most once per frame
//! (DECISIONS.md ADR-017). Each admin entry point below therefore authorizes the
//! owner exactly once and calls at most one owner-gated `fort-common` primitive.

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

pub use error::VaultError;
pub use fee::MAX_FEE_BPS;
pub use types::{DepositEntry, RebalanceEntry, WithdrawEntry};

use events::{Deposited, Dispatched, Rebalanced, Rescued, Withdrawn};
use storage::VaultKey;

/// Maximum entries in one call.
///
/// Provisional. `tx_max_footprint_entries` is 400 and `tx_max_disk_read_entries`
/// is 200 (RESEARCH.md §2); each entry costs a registry read, two balance reads,
/// a transfer, and whatever the adapter's backend touches — a Blend `submit`
/// alone reaches the pool instance, the user's positions, and a reserve entry per
/// asset. Ten leaves headroom for the deepest backend we have measured.
///
/// Phase 6 replaces this with a number derived from a committed budget
/// benchmark. It is a cap, not an estimate of what fits.
pub const MAX_ENTRIES: u32 = 10;

/// Converts a `fort-common` error, preserving its numeric code.
///
/// See [`VaultError`] for why the codes are mirrored rather than collapsed.
pub(crate) fn map_common(e: CommonError) -> VaultError {
    VaultError::from(e)
}

#[contract]
pub struct FortVault;

#[contractimpl]
impl FortVault {
    // ---------------------------------------------------------------- setup

    /// One-time initialisation. Guarded by the owner slot, so it cannot be
    /// re-run to seize the contract.
    pub fn initialize(
        env: Env,
        owner: Address,
        base_asset: Address,
        fee_recipient: Address,
    ) -> Result<(), VaultError> {
        if env.storage().instance().has(&VaultKey::FvBaseAsset) {
            return Err(VaultError::AlreadyInitialized);
        }
        ownership::initialize_owner(&env, &owner).map_err(map_common)?;

        env.storage()
            .instance()
            .set(&VaultKey::FvBaseAsset, &base_asset);
        env.storage()
            .instance()
            .set(&VaultKey::FvFeeRecipient, &fee_recipient);
        ttl::extend_instance(&env);
        Ok(())
    }

    /// The asset this vault routes.
    pub fn base_asset(env: Env) -> Result<Address, VaultError> {
        env.storage()
            .instance()
            .get(&VaultKey::FvBaseAsset)
            .ok_or(VaultError::NotInitialized)
    }

    // ------------------------------------------------------------- registry

    pub fn register_protocol(
        env: Env,
        protocol: Symbol,
        adapter: Address,
    ) -> Result<(), VaultError> {
        let owner = Self::auth_owner(&env)?;
        registry::register(&env, &owner, &protocol, &adapter)
    }

    pub fn remove_protocol(env: Env, protocol: Symbol) -> Result<(), VaultError> {
        let owner = Self::auth_owner(&env)?;
        registry::remove(&env, &owner, &protocol)
    }

    pub fn set_protocol_enabled(
        env: Env,
        protocol: Symbol,
        enabled: bool,
    ) -> Result<(), VaultError> {
        let owner = Self::auth_owner(&env)?;
        registry::set_enabled(&env, &owner, &protocol, enabled)
    }

    pub fn protocols(env: Env) -> Vec<Symbol> {
        registry::keys(&env)
    }

    pub fn protocol(env: Env, protocol: Symbol) -> Result<ProtocolInfo, VaultError> {
        registry::get(&env, &protocol)
    }

    // ------------------------------------------------------------------ fee

    pub fn fee_bps(env: Env) -> u32 {
        fee::fee_bps(&env)
    }

    pub fn fee_recipient(env: Env) -> Result<Address, VaultError> {
        fee::fee_recipient(&env)
    }

    pub fn pending_fee_bps(env: Env) -> Result<u32, VaultError> {
        env.storage()
            .instance()
            .get(&VaultKey::FvPendingFeeBps)
            .ok_or(VaultError::NoFeeChangeQueued)
    }

    pub fn queue_fee_change(env: Env, new_bps: u32) -> Result<(), VaultError> {
        // `timelock::queue` authorizes the owner itself — one require_auth.
        let owner = ownership::owner(&env).map_err(map_common)?;
        fee::queue_fee_change(&env, &owner, new_bps)
    }

    pub fn execute_fee_change(env: Env) -> Result<(), VaultError> {
        let owner = Self::auth_owner(&env)?;
        fee::execute_fee_change(&env, &owner)
    }

    pub fn cancel_fee_change(env: Env) -> Result<(), VaultError> {
        // `timelock::cancel` authorizes the owner itself.
        fee::cancel_fee_change(&env)
    }

    pub fn set_fee_recipient(env: Env, recipient: Address) -> Result<(), VaultError> {
        let owner = Self::auth_owner(&env)?;
        fee::set_fee_recipient(&env, &owner, &recipient)
    }

    // ---------------------------------------------------------------- admin

    pub fn owner(env: Env) -> Result<Address, VaultError> {
        ownership::owner(&env).map_err(map_common)
    }

    pub fn propose_owner(env: Env, new_owner: Address) -> Result<(), VaultError> {
        ownership::propose_owner(&env, &new_owner).map_err(map_common)
    }

    pub fn accept_owner(env: Env) -> Result<(), VaultError> {
        ownership::accept_owner(&env).map_err(map_common)
    }

    pub fn pause(env: Env) -> Result<(), VaultError> {
        pause::pause(&env).map_err(map_common)
    }

    pub fn unpause(env: Env) -> Result<(), VaultError> {
        pause::unpause(&env).map_err(map_common)
    }

    pub fn is_paused(env: Env) -> bool {
        pause::is_paused(&env)
    }

    pub fn queue_upgrade(env: Env, wasm_hash: BytesN<32>) -> Result<(), VaultError> {
        upgrade::queue_upgrade(&env, &wasm_hash).map_err(map_common)
    }

    pub fn execute_upgrade(env: Env, wasm_hash: BytesN<32>) -> Result<(), VaultError> {
        upgrade::execute_upgrade(&env, &wasm_hash).map_err(map_common)
    }

    /// Recovers stranded tokens.
    ///
    /// The vault accounts no user balance across transactions — I1 guarantees it
    /// holds nothing when a call returns — so anything here arrived by accident
    /// and is rescuable. A contract that *did* escrow would need this path to
    /// exclude the escrowed amount; the cross-chain router is the one that will.
    pub fn rescue(env: Env, token: Address, to: Address, amount: i128) -> Result<(), VaultError> {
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

    // ------------------------------------------------------------- deposits

    /// Splits one deposit across many protocols.
    ///
    /// The user authorizes once, at this entry point. Everything below runs
    /// inside that signature's auth tree.
    pub fn deposit(
        env: Env,
        user: Address,
        entries: Vec<DepositEntry>,
        deadline: u64,
    ) -> Result<i128, VaultError> {
        user.require_auth();
        Self::guard(&env, deadline, entries.len())?;

        let base = Self::base_asset(env.clone())?;
        let token = TokenClient::new(&env, &base);
        let here = env.current_contract_address();

        // Total and per-entry weights in one pass.
        let mut total: i128 = 0;
        let mut weights: Vec<i128> = Vec::new(&env);
        for e in entries.iter() {
            if e.amount <= 0 {
                return Err(VaultError::NonPositiveEntryAmount);
            }
            total = math::add(total, e.amount).map_err(map_common)?;
            weights.push_back(e.amount);
        }

        // Pull the whole amount once. One transfer instead of one per entry:
        // fewer ledger writes, and the auth tree the user signs is simpler to
        // read.
        token.transfer(&user, &here, &total);

        let fee_taken = fee::collect(&env, &user, &base, total)?;
        let net = math::sub(total, fee_taken).map_err(map_common)?;

        // I12: parts sum to `net` exactly, remainder on the last entry.
        let parts = math::split_by_weights(&env, net, &weights).map_err(map_common)?;

        let mut touched: Vec<Address> = Vec::new(&env);
        touched.push_back(base.clone());

        for (i, entry) in entries.iter().enumerate() {
            Self::require_routable(entry.output_kind)?;
            let amount = parts.get(i as u32).ok_or(VaultError::SplitLengthMismatch)?;
            // The entry's own amount was checked above; this is its *share of
            // the net*, which a fee can round away entirely. ADR-042.
            if amount <= 0 {
                return Err(VaultError::EntryRoundsToZero);
            }
            let info = registry::get_enabled(&env, &entry.protocol)?;
            Self::dispatch(
                &env,
                &info,
                &user,
                &entry.protocol,
                Action::Supply,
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

        // I1, as a runtime assertion.
        sweep::assert_zero_balances(&env, &touched).map_err(map_common)?;

        Deposited {
            user,
            total,
            fee: fee_taken,
            net,
            entries: entries.len(),
        }
        .publish(&env);

        Ok(net)
    }

    // ------------------------------------------------------------ withdraws

    /// Redeems positions back to the user.
    ///
    /// A *transferable* position token moves from the user straight to the
    /// adapter — it never touches the vault, so there is nothing for the vault
    /// to strand. A *venue-internal* position has no such token, and the vault
    /// transfers nothing: the backend debits the position under the user's own
    /// authorization. Moving `token_in` in that case would take the user's
    /// spendable balance and hand it to the adapter having redeemed nothing.
    pub fn withdraw(
        env: Env,
        user: Address,
        entries: Vec<WithdrawEntry>,
        deadline: u64,
    ) -> Result<(), VaultError> {
        user.require_auth();
        Self::guard(&env, deadline, entries.len())?;

        let mut touched: Vec<Address> = Vec::new(&env);

        for entry in entries.iter() {
            if entry.amount <= 0 {
                return Err(VaultError::NonPositiveEntryAmount);
            }
            Self::require_routable(entry.input_kind)?;
            Self::require_routable(entry.output_kind)?;
            let info = registry::get_enabled(&env, &entry.protocol)?;

            if entry.input_kind == ValueKind::Token {
                TokenClient::new(&env, &entry.token_in).transfer(
                    &user,
                    &info.adapter,
                    &entry.amount,
                );
            }

            Self::invoke(
                &env,
                &info,
                &user,
                &entry.protocol,
                Action::Withdraw,
                &entry.token_in,
                entry.amount,
                entry.output_kind,
                &entry.token_out,
                entry.min_out,
                &entry.params,
            )?;

            for t in [&entry.token_in, &entry.token_out] {
                if !touched.contains(t) {
                    touched.push_back(t.clone());
                }
            }
        }

        sweep::assert_zero_balances(&env, &touched).map_err(map_common)?;

        Withdrawn {
            user,
            entries: entries.len(),
        }
        .publish(&env);
        Ok(())
    }

    // ----------------------------------------------------------- rebalances

    /// Redeems out of one protocol and deposits into another.
    ///
    /// Both legs carry a minimum. The redeem leg's output funds the deposit leg,
    /// so a bad price on either is a loss — the EVM version omitted the second
    /// one at one point.
    pub fn rebalance(
        env: Env,
        user: Address,
        entries: Vec<RebalanceEntry>,
        deadline: u64,
    ) -> Result<(), VaultError> {
        user.require_auth();
        Self::guard(&env, deadline, entries.len())?;

        let base = Self::base_asset(env.clone())?;
        let here = env.current_contract_address();
        let base_token = TokenClient::new(&env, &base);

        let mut touched: Vec<Address> = Vec::new(&env);
        touched.push_back(base.clone());

        for entry in entries.iter() {
            if entry.amount <= 0 {
                return Err(VaultError::NonPositiveEntryAmount);
            }
            if entry.from_protocol == entry.to_protocol {
                return Err(VaultError::RebalanceToSameProtocol);
            }
            Self::require_routable(entry.from_input_kind)?;
            Self::require_routable(entry.to_output_kind)?;
            // Refused here rather than discovered inside the adapter. See
            // `VaultError::RebalanceFromPositionUnsupported` and ADR-028: the
            // redeem leg needs the vault as payee and the user as position
            // owner, and `execute` has one address for both.
            if entry.from_input_kind == ValueKind::Position {
                return Err(VaultError::RebalanceFromPositionUnsupported);
            }

            let from = registry::get_enabled(&env, &entry.from_protocol)?;
            let to = registry::get_enabled(&env, &entry.to_protocol)?;

            // Leg 1: redeem into the vault. The beneficiary is the vault here,
            // deliberately — the proceeds have to be re-deployed, and routing
            // them via the user would need a second signature.
            let before = base_token.balance(&here);
            if entry.from_input_kind == ValueKind::Token {
                TokenClient::new(&env, &entry.token_in).transfer(
                    &user,
                    &from.adapter,
                    &entry.amount,
                );
            }

            let redeemed = FortAdapterClient::new(&env, &from.adapter).execute(
                &here,
                &Action::Withdraw,
                &entry.token_in,
                &entry.amount,
                &here,
                &entry.min_intermediate,
                &entry.from_params,
            );

            // The redeem leg's output is pinned rather than caller-declared: leg
            // 2 spends it, so it has to be spendable base asset sitting in the
            // vault. A position credited to the vault would fund nothing, and
            // the balance delta below would silently read zero.
            if redeemed.kind != ValueKind::Token {
                return Err(VaultError::OutputKindMismatch);
            }
            if redeemed.token_out != base {
                return Err(VaultError::TokenOutMismatch);
            }

            let intermediate = math::sub(base_token.balance(&here), before).map_err(map_common)?;
            if intermediate < entry.min_intermediate {
                return Err(VaultError::OutputBelowMinimum);
            }

            // Leg 2: deploy into the target, output to the user.
            Self::dispatch(
                &env,
                &to,
                &user,
                &entry.to_protocol,
                Action::Supply,
                &base,
                intermediate,
                entry.to_output_kind,
                &entry.token_out,
                entry.min_out,
                &entry.to_params,
            )?;

            for t in [&entry.token_in, &entry.token_out] {
                if !touched.contains(t) {
                    touched.push_back(t.clone());
                }
            }

            Rebalanced {
                user: user.clone(),
                from_protocol: entry.from_protocol.clone(),
                to_protocol: entry.to_protocol.clone(),
                amount_in: entry.amount,
                intermediate,
                amount_out: entry.min_out,
            }
            .publish(&env);
        }

        sweep::assert_zero_balances(&env, &touched).map_err(map_common)?;
        Ok(())
    }

    // -------------------------------------------------------------- helpers

    /// Owner auth for entry points whose `fort-common` call does not authorize
    /// on its own. Exactly one `require_auth` per entry point — ADR-017.
    fn auth_owner(env: &Env) -> Result<Address, VaultError> {
        let owner = ownership::owner(env).map_err(map_common)?;
        owner.require_auth();
        Ok(owner)
    }

    fn guard(env: &Env, deadline: u64, len: u32) -> Result<(), VaultError> {
        pause::when_not_paused(env).map_err(map_common)?;
        fort_common::deadline::require_not_expired(env, deadline).map_err(map_common)?;
        if len == 0 {
            return Err(map_common(CommonError::EmptyInput));
        }
        if len > MAX_ENTRIES {
            return Err(VaultError::TooManyEntries);
        }
        Ok(())
    }

    /// Rejects a form this contract has no way to route.
    ///
    /// [`ValueKind::None`] is expressible on the interface because an executor
    /// will need it — a repay produces nothing, and neither does the outbound
    /// leg of a bridge. It is not routable *here*: every vault entry point takes
    /// value in and is accountable for value coming back, and a leg that
    /// produces nothing turns a fee into a payment for no delivery. Refused
    /// rather than quietly accepted with no check attached.
    fn require_routable(kind: ValueKind) -> Result<(), VaultError> {
        if kind == ValueKind::None {
            return Err(VaultError::UnsupportedEntryKind);
        }
        Ok(())
    }

    /// Transfers the input to the adapter and invokes it.
    ///
    /// Takes an already-resolved [`ProtocolInfo`] rather than re-reading the
    /// registry. Each read is a persistent ledger entry against a 400-entry
    /// footprint budget (RESEARCH.md §2), and reading the same key twice in one
    /// call buys nothing.
    ///
    /// The input here is always the base asset, so it is always a token. The
    /// position-input case belongs to `withdraw` and `rebalance`, which decide
    /// whether to transfer before they get here.
    #[allow(clippy::too_many_arguments)]
    fn dispatch(
        env: &Env,
        info: &ProtocolInfo,
        user: &Address,
        protocol: &Symbol,
        action: Action,
        token_in: &Address,
        amount: i128,
        output_kind: ValueKind,
        token_out: &Address,
        min_out: i128,
        params: &AdapterParams,
    ) -> Result<i128, VaultError> {
        if action.takes_input() && amount > 0 {
            TokenClient::new(env, token_in).transfer(
                &env.current_contract_address(),
                &info.adapter,
                &amount,
            );
        }

        Self::invoke(
            env,
            info,
            user,
            protocol,
            action,
            token_in,
            amount,
            output_kind,
            token_out,
            min_out,
            params,
        )
    }

    /// Calls the adapter and verifies the result as strictly as the venue allows.
    ///
    /// # Two verification strategies, chosen by declared form
    ///
    /// **[`ValueKind::Token`]** — the adapter's `amount_out` is a hint. What
    /// counts is the beneficiary's balance delta measured across the call, which
    /// is also what makes `token_out == token_in` safe: a delta cannot be
    /// confused with a pre-existing balance.
    ///
    /// **[`ValueKind::Position`]** — there is no balance to diff. Blend credits
    /// internal accounting; `TokenClient::balance` on the denomination asset
    /// would report a number that has nothing to do with the position and the
    /// leg would fail a check it could never pass. So the vault does not read a
    /// balance at all — which also keeps two entries off the footprint budget —
    /// and `min_out` is enforced against the adapter's own measurement.
    ///
    /// That second path is weaker, and pretending otherwise would be the actual
    /// bug. Three things hold it up: the adapter must measure the position
    /// before and after rather than trust the backend (ADR-007), `min_out` must
    /// be positive so the leg is bounded by something the *caller* stated, and
    /// the adapter had to be admitted by the owner-gated registry in the first
    /// place. The declared-vs-reported check below is what stops an adapter
    /// selecting this path for itself.
    #[allow(clippy::too_many_arguments)]
    fn invoke(
        env: &Env,
        info: &ProtocolInfo,
        user: &Address,
        protocol: &Symbol,
        action: Action,
        token_in: &Address,
        amount: i128,
        output_kind: ValueKind,
        token_out: &Address,
        min_out: i128,
        params: &AdapterParams,
    ) -> Result<i128, VaultError> {
        let measured = output_kind == ValueKind::Token;
        if !measured && min_out <= 0 {
            return Err(VaultError::PositionRequiresMinOut);
        }

        let out_token = TokenClient::new(env, token_out);
        let before = if measured { out_token.balance(user) } else { 0 };

        let outcome = FortAdapterClient::new(env, &info.adapter).execute(
            &env.current_contract_address(),
            &action,
            token_in,
            &amount,
            user,
            &min_out,
            params,
        );

        // Checked before anything else: it decides which of the two checks below
        // is meaningful, so an adapter that disagrees about the form has already
        // invalidated the rest.
        if outcome.kind != output_kind {
            return Err(VaultError::OutputKindMismatch);
        }
        if outcome.token_out != *token_out {
            return Err(VaultError::TokenOutMismatch);
        }

        let delivered = if measured {
            math::sub(out_token.balance(user), before).map_err(map_common)?
        } else {
            outcome.amount_out
        };
        if delivered < min_out {
            return Err(VaultError::OutputBelowMinimum);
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
