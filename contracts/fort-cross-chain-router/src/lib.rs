#![no_std]
//! `fort-cross-chain-router` — async cross-chain deposit and withdrawal.
//!
//! The only contract in the system that holds user funds across transactions.
//! Everything else is stateless by construction; this one cannot be, because a
//! bridge is asynchronous and somebody has to hold the money in between. That
//! single fact is what every guard here exists to contain.
//!
//! # Two accumulators, and what they forbid
//!
//! The router's token balance is not the router's money. It is the sum of
//!
//! ```text
//!   escrowed[token]          outbound funds a sender put in, not yet bridged or refunded
//! + pending_withdraw[token]  inbound funds a keeper committed to a named user
//! + everything else          strays, dust, tokens sent here by mistake
//! ```
//!
//! and only the third is rescuable. `storage::unspoken_for` is that subtraction,
//! written once. Rescue reads it; refund pays out of `escrowed` and can never
//! reach `pending_withdraw`; a claim pays out of `pending_withdraw` and can never
//! reach `escrowed`. Every subtraction on either accumulator goes through one
//! guarded `debit`, so an underflow is a typed error rather than a trap.
//!
//! # The refund delay is enforced, not merely declared
//!
//! The EVM version declared `REFUND_DELAY = 24 hours` and never checked it —
//! findings NM-004 / NM-010. Here [`REFUND_DELAY_LEDGERS`] is compared against
//! `created_ledger`, which is stamped when the request is made, so a later change
//! of policy cannot move a deadline that already exists.
//!
//! # `Fulfilling` is a state, and that is the NM-017 fix
//!
//! The EVM race existed because "being fulfilled" was not represented: a cancel
//! and a fulfil could both see a live request. [`begin_fulfill`] moves the
//! request to `Fulfilling` **before** any funds move, and cancellation is legal
//! only from `Requested`. The race is not mitigated, it is unrepresentable.
//!
//! # Request ids
//!
//! `sha256(domain ‖ sender ‖ nonce ‖ network_id)`. The nonce is a per-sender
//! counter this contract owns, never a caller's value — the EVM's caller-supplied
//! `nonce: U256` was the id-collision surface NM-010 describes, and ADR-011
//! already removed it from `bridge-adapter` for the same reason. The network id
//! is in there so an id minted on testnet cannot be replayed as a mainnet id.
//!
//! Collision is checked anyway before writing. "Should be unreachable" is
//! precisely what the finding said about the EVM version.
//!
//! # TTL
//!
//! Request records are long-lived per-user persistent entries, and an archived
//! record is stranded funds: the accumulators still count them and nothing can
//! release them. Every read *and* write extends. See `storage.rs`.
//!
//! # SAC clawback and freeze
//!
//! USDC on Stellar has `auth_revocable: true` and `clawback_enabled: false`
//! (RESEARCH.md §5). Clawback is off, so the issuer cannot take escrowed funds.
//! Freeze is **on**: the issuer can freeze a trustline, and a frozen router or
//! user trustline makes transfers in or out fail. For the seven adapters that
//! hold nothing across transactions this is bounded; here it is not, because
//! this contract holds balances. A freeze during the escrow window strands funds
//! until it lifts. Nothing in this contract can prevent that, and pretending
//! otherwise would be worse than recording it.

use fort_common::{deadline, math, ownership, pause, ttl, upgrade, CommonError};
use fort_interfaces::{Action, AdapterParams, BridgeParams, FortAdapterClient, ValueKind};
use soroban_sdk::token::TokenClient;
use soroban_sdk::xdr::ToXdr;
use soroban_sdk::{contract, contractimpl, Address, Bytes, BytesN, Env, Symbol};

mod error;
mod events;
mod storage;
mod types;

pub use error::RouterError;
pub use types::{DepositRequest, DepositStatus, WithdrawRequest, WithdrawStatus};

use events::{
    DepositBridged, DepositFailed, DepositRefunded, DepositRequested, KeeperRotated, Rescued,
    WithdrawCancelled, WithdrawClaimed, WithdrawFulfilled, WithdrawLocked, WithdrawRequested,
};

/// How long a failed deposit must sit before it can be refunded.
///
/// 24 hours at the measured 5-second close time (RESEARCH.md §2), matching the
/// EVM constant. The delay exists so that a bridge which is merely slow is not
/// refunded out from under itself, producing a double spend across two chains.
pub const REFUND_DELAY_LEDGERS: u32 = 17_280;

/// Domain separator for request ids. Keeps an id from this contract from ever
/// colliding with a hash minted for another purpose.
pub const ID_DOMAIN: &str = "fort-cross-chain-router:request:v1";

pub(crate) fn map_common(e: CommonError) -> RouterError {
    RouterError::from(e)
}

#[contract]
pub struct FortCrossChainRouter;

#[contractimpl]
impl FortCrossChainRouter {
    // ---------------------------------------------------------------- setup

    pub fn initialize(
        env: Env,
        owner: Address,
        keeper: Address,
        adapter: Address,
    ) -> Result<(), RouterError> {
        if env.storage().instance().has(&storage::Key::Adapter) {
            return Err(RouterError::AlreadyInitialized);
        }
        ownership::initialize_owner(&env, &owner).map_err(map_common)?;
        env.storage()
            .instance()
            .set(&storage::Key::Adapter, &adapter);
        storage::set_keeper(&env, &keeper);
        ttl::extend_instance(&env);
        Ok(())
    }

    pub fn adapter(env: Env) -> Result<Address, RouterError> {
        storage::adapter(&env)
    }

    pub fn keeper(env: Env) -> Result<Address, RouterError> {
        storage::keeper(&env)
    }

    /// Owner-gated. The keeper is a separate role from the owner and rotates
    /// independently; the owner retains every keeper power as an override.
    pub fn set_keeper(env: Env, next: Address) -> Result<(), RouterError> {
        Self::auth_owner(&env)?;
        let previous = storage::keeper(&env)?;
        storage::set_keeper(&env, &next);
        KeeperRotated { previous, next }.publish(&env);
        Ok(())
    }

    pub fn owner(env: Env) -> Result<Address, RouterError> {
        ownership::owner(&env).map_err(map_common)
    }

    pub fn propose_owner(env: Env, new_owner: Address) -> Result<(), RouterError> {
        ownership::propose_owner(&env, &new_owner).map_err(map_common)
    }

    pub fn accept_owner(env: Env) -> Result<(), RouterError> {
        ownership::accept_owner(&env).map_err(map_common)
    }

    pub fn pause(env: Env) -> Result<(), RouterError> {
        pause::pause(&env).map_err(map_common)
    }

    pub fn unpause(env: Env) -> Result<(), RouterError> {
        pause::unpause(&env).map_err(map_common)
    }

    pub fn is_paused(env: Env) -> bool {
        pause::is_paused(&env)
    }

    pub fn queue_upgrade(env: Env, wasm_hash: BytesN<32>) -> Result<(), RouterError> {
        upgrade::queue_upgrade(&env, &wasm_hash).map_err(map_common)
    }

    pub fn execute_upgrade(env: Env, wasm_hash: BytesN<32>) -> Result<(), RouterError> {
        upgrade::execute_upgrade(&env, &wasm_hash).map_err(map_common)
    }

    /// Storage-layout version.
    pub fn version(_env: Env) -> u32 {
        1
    }

    // ------------------------------------------------------- outbound: deposit

    /// Escrows `amount` and records an outbound request. Returns its id.
    ///
    /// The bridge is **not** called here. Handing funds to a bridge is the one
    /// irreversible step in the flow, and separating it from the user's deposit
    /// is what gives `Failed`/`Refunded` anything to act on: while a request is
    /// `Pending` the funds are still here and still the sender's.
    pub fn deposit(
        env: Env,
        sender: Address,
        token: Address,
        amount: i128,
        dest_chain: u32,
        recipient: BytesN<32>,
        receive_token: BytesN<32>,
    ) -> Result<BytesN<32>, RouterError> {
        sender.require_auth();
        pause::when_not_paused(&env).map_err(map_common)?;
        math::require_positive(amount).map_err(map_common)?;

        let id = Self::derive_id(&env, &sender);
        // Unreachable by construction — the nonce is monotonic and this contract
        // owns it. Checked because NM-010 was exactly a collision nobody thought
        // reachable.
        if storage::deposit_exists(&env, &id) || storage::withdraw_exists(&env, &id) {
            return Err(RouterError::RequestIdCollision);
        }

        // Finding NM-102. What is escrowed is what **arrived**, measured, not
        // what the sender asked to send.
        //
        // `token` is a caller-supplied argument: any asset at all can enter this
        // contract's accounting, chosen per call, with no owner in the loop. A
        // fee-on-transfer or rebasing asset delivers less than it was handed,
        // and crediting the requested figure would make `escrowed` claim more
        // than the router holds — which is not a rounding annoyance but the
        // solvency equation of the one custodial contract in the protocol:
        //
        //     balance == escrowed + pending_withdraw
        //
        // Downstream, an over-credited escrow makes the refund transfer trap for
        // want of funds, so the sender's money would be stuck with no path out.
        let here = env.current_contract_address();
        let client = TokenClient::new(&env, &token);
        let before = client.balance(&here);
        client.transfer(&sender, &here, &amount);
        let received = math::sub(client.balance(&here), before).map_err(map_common)?;
        // A token that delivered nothing gets no record: an escrow of zero is
        // not a request, it is a storage entry an attacker made us write.
        math::require_positive(received).map_err(map_common)?;

        storage::credit_escrow(&env, &token, received)?;

        storage::put_deposit(
            &env,
            &id,
            &DepositRequest {
                sender: sender.clone(),
                token: token.clone(),
                amount: received,
                dest_chain,
                recipient: recipient.clone(),
                receive_token: receive_token.clone(),
                status: DepositStatus::Pending,
                created_ledger: env.ledger().sequence(),
            },
        );

        DepositRequested {
            id: id.clone(),
            sender,
            token,
            // What was escrowed, which is what a refund will return and what a
            // bridge will be handed — not the figure the caller asked for.
            amount: received,
            dest_chain,
            recipient,
            receive_token,
        }
        .publish(&env);
        Ok(id)
    }

    /// Keeper-gated. Hands a pending deposit to the bridge.
    ///
    /// # Verification
    ///
    /// The router's own balance must fall by **exactly** the escrowed amount.
    /// The adapter also checks this on its side, and both checks are worth
    /// having: the adapter proves the bridge did not take more than it was
    /// handed, and this proves the router handed over what it said it did.
    /// Whether the value arrives on the far chain is not knowable from here, and
    /// nothing in this function pretends otherwise.
    pub fn bridge_deposit(
        env: Env,
        caller: Address,
        id: BytesN<32>,
        params: BridgeParams,
        deadline_ledger: u64,
    ) -> Result<(), RouterError> {
        Self::auth_keeper(&env, &caller)?;
        pause::when_not_paused(&env).map_err(map_common)?;
        deadline::require_not_expired(&env, deadline_ledger).map_err(map_common)?;

        let mut record = storage::get_deposit(&env, &id)?;
        if record.status != DepositStatus::Pending {
            return Err(RouterError::IllegalTransition);
        }

        // Finding NM-101. The destination is the **sender's**, recorded when
        // they escrowed. Everything else in `BridgeParams` — which bridge, how
        // the gas and fee are split — is the keeper's operational choice, and
        // those cannot move value anywhere the sender did not name.
        //
        // Without this comparison every other check in this function still
        // passes for a hostile keeper: the balance falls by exactly the
        // escrowed amount, the bridge is allowlisted by the adapter, and the
        // outcome is `ValueKind::None`. The funds simply arrive somewhere else.
        if params.recipient != record.recipient
            || params.receive_token != record.receive_token
            || params.dest_chain != record.dest_chain
        {
            return Err(RouterError::BridgeDestinationMismatch);
        }

        let adapter = storage::adapter(&env)?;
        let here = env.current_contract_address();
        let token = TokenClient::new(&env, &record.token);
        let before = token.balance(&here);

        token.transfer(&here, &adapter, &record.amount);
        let outcome = FortAdapterClient::new(&env, &adapter).execute(
            &here,
            &Action::Bridge,
            &record.token,
            &record.amount,
            &record.sender,
            // The adapter refuses a positive floor, because nothing on this
            // chain could honour it.
            &0,
            &AdapterParams::Bridge(params),
        );
        if outcome.kind != ValueKind::None {
            return Err(RouterError::UnexpectedOutcome);
        }

        let spent = math::sub(before, token.balance(&here)).map_err(map_common)?;
        if spent != record.amount {
            return Err(RouterError::BridgeAmountMismatch);
        }

        storage::debit_escrow(&env, &record.token, record.amount)?;
        record.status = DepositStatus::Completed;
        storage::put_deposit(&env, &id, &record);

        DepositBridged {
            id,
            sender: record.sender,
            token: record.token,
            amount: record.amount,
        }
        .publish(&env);
        Ok(())
    }

    /// Keeper-gated. Marks a pending deposit as failed, starting the refund
    /// clock. The funds have not moved and are still escrowed.
    pub fn fail_deposit(env: Env, caller: Address, id: BytesN<32>) -> Result<u32, RouterError> {
        Self::auth_keeper(&env, &caller)?;

        let mut record = storage::get_deposit(&env, &id)?;
        if record.status != DepositStatus::Pending {
            return Err(RouterError::IllegalTransition);
        }
        record.status = DepositStatus::Failed;
        storage::put_deposit(&env, &id, &record);

        let refundable_at = record.created_ledger.saturating_add(REFUND_DELAY_LEDGERS);
        DepositFailed {
            id,
            sender: record.sender,
            refundable_at,
        }
        .publish(&env);
        Ok(refundable_at)
    }

    /// Returns a failed deposit to its sender, once the delay has elapsed.
    ///
    /// Callable by anyone: the funds can only go to the recorded sender, so
    /// there is nothing to gain by calling it for someone else, and requiring
    /// the sender would strand funds if they lost access to the key that made
    /// the request but not the account.
    pub fn refund_deposit(env: Env, id: BytesN<32>) -> Result<i128, RouterError> {
        let mut record = storage::get_deposit(&env, &id)?;
        if record.status != DepositStatus::Failed {
            return Err(RouterError::IllegalTransition);
        }

        // The check the EVM version declared and never made.
        let refundable_at = record.created_ledger.saturating_add(REFUND_DELAY_LEDGERS);
        if env.ledger().sequence() < refundable_at {
            return Err(RouterError::RefundTooEarly);
        }

        // Out of escrow only. A refund cannot reach a balance committed to
        // somebody's withdrawal.
        storage::debit_escrow(&env, &record.token, record.amount)?;
        record.status = DepositStatus::Refunded;
        storage::put_deposit(&env, &id, &record);

        TokenClient::new(&env, &record.token).transfer(
            &env.current_contract_address(),
            &record.sender,
            &record.amount,
        );

        DepositRefunded {
            id,
            sender: record.sender,
            token: record.token,
            amount: record.amount,
        }
        .publish(&env);
        Ok(record.amount)
    }

    pub fn deposit_request(env: Env, id: BytesN<32>) -> Result<DepositRequest, RouterError> {
        storage::get_deposit(&env, &id)
    }

    // ------------------------------------------------------ inbound: withdraw

    /// Records a user's intent to withdraw. Nothing moves.
    pub fn request_withdraw(
        env: Env,
        user: Address,
        token: Address,
        amount: i128,
    ) -> Result<BytesN<32>, RouterError> {
        user.require_auth();
        pause::when_not_paused(&env).map_err(map_common)?;
        math::require_positive(amount).map_err(map_common)?;

        let id = Self::derive_id(&env, &user);
        if storage::deposit_exists(&env, &id) || storage::withdraw_exists(&env, &id) {
            return Err(RouterError::RequestIdCollision);
        }

        storage::put_withdraw(
            &env,
            &id,
            &WithdrawRequest {
                user: user.clone(),
                token: token.clone(),
                amount,
                fulfilled: 0,
                status: WithdrawStatus::Requested,
                created_ledger: env.ledger().sequence(),
            },
        );

        WithdrawRequested {
            id: id.clone(),
            user,
            token,
            amount,
        }
        .publish(&env);
        Ok(id)
    }

    /// Keeper-gated. Locks the request against cancellation.
    ///
    /// **This is the NM-017 fix.** It moves the request out of `Requested`
    /// before the keeper commits any funds, so a cancel racing a fulfil finds a
    /// state cancellation is not legal from. The lock is taken first and costs
    /// nothing to take.
    pub fn begin_fulfill(env: Env, caller: Address, id: BytesN<32>) -> Result<(), RouterError> {
        Self::auth_keeper(&env, &caller)?;
        pause::when_not_paused(&env).map_err(map_common)?;

        let mut record = storage::get_withdraw(&env, &id)?;
        if record.status != WithdrawStatus::Requested {
            return Err(RouterError::IllegalTransition);
        }
        record.status = WithdrawStatus::Fulfilling;
        storage::put_withdraw(&env, &id, &record);

        WithdrawLocked { id, keeper: caller }.publish(&env);
        Ok(())
    }

    /// Keeper-gated. Moves `amount` of the token into the router and earmarks it
    /// for this request alone.
    ///
    /// `amount` may differ from what the user asked for — bridge fees are not
    /// known when the intent is recorded — so what is claimable is what was
    /// actually committed, recorded separately from what was requested.
    pub fn fulfill_withdraw(
        env: Env,
        caller: Address,
        id: BytesN<32>,
        amount: i128,
    ) -> Result<(), RouterError> {
        Self::auth_keeper(&env, &caller)?;
        pause::when_not_paused(&env).map_err(map_common)?;
        math::require_positive(amount).map_err(map_common)?;

        let mut record = storage::get_withdraw(&env, &id)?;
        if record.status != WithdrawStatus::Fulfilling {
            return Err(RouterError::IllegalTransition);
        }

        // Out of the keeper's own balance, not the router's. A keeper that has
        // not actually received the bridged funds cannot mark a request
        // fulfilled by moving money that is already here — which would be
        // stealing from `escrowed`.
        TokenClient::new(&env, &record.token).transfer(
            &caller,
            env.current_contract_address(),
            &amount,
        );
        storage::credit_pending(&env, &record.token, amount)?;

        record.fulfilled = amount;
        record.status = WithdrawStatus::Fulfilled;
        storage::put_withdraw(&env, &id, &record);

        WithdrawFulfilled {
            id,
            keeper: caller,
            token: record.token,
            amount,
        }
        .publish(&env);
        Ok(())
    }

    /// The user takes what was committed to them.
    pub fn claim_withdraw(env: Env, id: BytesN<32>) -> Result<i128, RouterError> {
        let mut record = storage::get_withdraw(&env, &id)?;
        // Not `require_auth` on any caller: only the recorded user may claim,
        // and the check is on identity as well as signature.
        record.user.require_auth();
        if record.status != WithdrawStatus::Fulfilled {
            return Err(RouterError::IllegalTransition);
        }

        let amount = record.fulfilled;
        storage::debit_pending(&env, &record.token, amount)?;
        record.status = WithdrawStatus::Claimed;
        storage::put_withdraw(&env, &id, &record);

        TokenClient::new(&env, &record.token).transfer(
            &env.current_contract_address(),
            &record.user,
            &amount,
        );

        WithdrawClaimed {
            id,
            user: record.user,
            token: record.token,
            amount,
        }
        .publish(&env);
        Ok(amount)
    }

    /// Cancels a withdrawal that nobody has committed to.
    ///
    /// Legal **only** from `Requested`. From `Fulfilling` or `Fulfilled` this
    /// returns [`RouterError::LockedForFulfilment`] rather than racing.
    pub fn cancel_withdraw(env: Env, id: BytesN<32>) -> Result<(), RouterError> {
        let mut record = storage::get_withdraw(&env, &id)?;
        record.user.require_auth();

        match record.status {
            WithdrawStatus::Requested => {}
            WithdrawStatus::Fulfilling | WithdrawStatus::Fulfilled => {
                return Err(RouterError::LockedForFulfilment)
            }
            _ => return Err(RouterError::IllegalTransition),
        }
        record.status = WithdrawStatus::Cancelled;
        storage::put_withdraw(&env, &id, &record);

        WithdrawCancelled {
            id,
            user: record.user,
        }
        .publish(&env);
        Ok(())
    }

    pub fn withdraw_request(env: Env, id: BytesN<32>) -> Result<WithdrawRequest, RouterError> {
        storage::get_withdraw(&env, &id)
    }

    // ---------------------------------------------------------- accounting

    pub fn escrowed(env: Env, token: Address) -> i128 {
        storage::escrowed(&env, &token)
    }

    /// The accumulator the port prompt names. Rescue and refund cannot reduce
    /// it; only a claim can.
    pub fn pending_withdraw_balance(env: Env, token: Address) -> i128 {
        storage::pending_withdraw(&env, &token)
    }

    /// What an owner could rescue right now.
    pub fn rescuable(env: Env, token: Address) -> Result<i128, RouterError> {
        let balance = TokenClient::new(&env, &token).balance(&env.current_contract_address());
        storage::unspoken_for(&env, &token, balance).map_err(map_common)
    }

    /// Owner-gated. Recovers tokens that belong to nobody.
    ///
    /// Bounded by [`Self::rescuable`], so escrowed funds and committed
    /// withdrawals are out of reach by arithmetic rather than by policy.
    pub fn rescue(env: Env, token: Address, to: Address, amount: i128) -> Result<(), RouterError> {
        let owner = Self::auth_owner(&env)?;
        math::require_positive(amount).map_err(map_common)?;

        let here = env.current_contract_address();
        let client = TokenClient::new(&env, &token);
        let available =
            storage::unspoken_for(&env, &token, client.balance(&here)).map_err(map_common)?;
        if amount > available {
            return Err(RouterError::BalanceIsSpokenFor);
        }

        client.transfer(&here, &to, &amount);

        let still_rescuable =
            storage::unspoken_for(&env, &token, client.balance(&here)).map_err(map_common)?;
        Rescued {
            owner,
            token,
            to,
            amount,
            still_rescuable,
        }
        .publish(&env);
        Ok(())
    }

    // -------------------------------------------------------------- helpers

    fn auth_owner(env: &Env) -> Result<Address, RouterError> {
        let owner = ownership::owner(env).map_err(map_common)?;
        owner.require_auth();
        Ok(owner)
    }

    /// The keeper, **or** the owner acting as an override.
    ///
    /// `caller` is named rather than inferred, because `require_auth` cannot be
    /// attempted and recovered from — a "try keeper, else owner" would have to
    /// call it twice, and the second call in the same frame fails with
    /// `Error(Auth, ExistingValue)` regardless of who signed. Naming the caller
    /// makes the check a comparison first and an authorization second, which is
    /// the same shape `fort_interfaces::base::require_caller` uses.
    ///
    /// The owner override matters: a keeper key that is lost or compromised
    /// would otherwise freeze every in-flight request permanently, and the funds
    /// with them.
    fn auth_keeper(env: &Env, caller: &Address) -> Result<(), RouterError> {
        let keeper = storage::keeper(env)?;
        let owner = ownership::owner(env).map_err(map_common)?;
        if *caller != keeper && *caller != owner {
            return Err(RouterError::NotKeeper);
        }
        caller.require_auth();
        Ok(())
    }

    /// `sha256(domain ‖ sender ‖ nonce ‖ network_id)`.
    ///
    /// Every component is either this contract's own or the network's. Nothing
    /// a caller supplies reaches it, which is what removes the collision surface
    /// NM-010 describes.
    fn derive_id(env: &Env, sender: &Address) -> BytesN<32> {
        let nonce = storage::next_nonce(env, sender);

        let mut buf = Bytes::new(env);
        buf.append(&Bytes::from_slice(env, ID_DOMAIN.as_bytes()));
        buf.append(&sender.clone().to_xdr(env));
        buf.append(&Bytes::from_array(env, &nonce.to_be_bytes()));
        // Distinguishes an id minted here from the same (sender, nonce) minted
        // on another network.
        buf.append(&Bytes::from_array(
            env,
            &env.ledger().network_id().to_array(),
        ));
        env.crypto().sha256(&buf).into()
    }

    /// Exposed so an integrator can recompute an id off-chain rather than
    /// scraping it from an event.
    pub fn id_domain(env: Env) -> Symbol {
        Symbol::new(&env, "request_v1")
    }
}

#[cfg(test)]
mod test;
