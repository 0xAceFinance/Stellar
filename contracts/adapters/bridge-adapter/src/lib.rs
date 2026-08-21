#![no_std]
//! `bridge-adapter` — send value to another chain through Allbridge Core.
//!
//! Class B (ActorOnly): `swap_and_bridge(sender, …)` has no receiver parameter
//! on this chain. The adapter acts as `sender` and the recipient is named in
//! destination-chain bytes.
//!
//! # The output is nothing, and that is a real answer
//!
//! Every other adapter produces a token or a position. This one produces
//! **neither** — value leaves the chain, and there is nothing on this side to
//! measure. It reports [`ValueKind::None`], which is exactly the case ADR-023
//! added that variant for.
//!
//! `fort-vault` rejects `None` at its entry points, and that is correct rather
//! than a limitation: a vault leg that produces nothing has taken a fee for no
//! delivery. Bridging is driven by `fort-cross-chain-router`, which escrows and
//! tracks a destination-chain claim, not by the split-deposit router.
//!
//! So `min_out` cannot be enforced here by measurement. What the adapter can
//! guarantee — and does — is that the exact amount it was given is what left,
//! that nothing stayed behind, and that the identifier under which it left could
//! not have been chosen by the caller.
//!
//! # The nonce is derived, never accepted
//!
//! `swap_and_bridge` takes `nonce: U256` from its caller. A caller-controlled
//! nonce is a replay and id-collision surface — the EVM audit's NM-004 / NM-010
//! class — so [`BridgeParams`] has no field for one and the adapter builds it
//! from three things a caller cannot influence:
//!
//! 1. a **per-sender counter**, so one sender cannot repeat an id;
//! 2. the **sender's own address bytes**, so two senders cannot collide;
//! 3. a **network discriminator** from the ledger, so the same sender and
//!    counter on two networks do not produce the same id.
//!
//! See ADR-011.
//!
//! # Authorization
//!
//! `sender.require_auth()`, and the adapter is the sender. The bridge pulls the
//! token itself, so — as with Blend and SEP-56 — the adapter authorizes that
//! sub-invocation explicitly (RESEARCH.md §4).

// `FortAdapter::execute` takes eight arguments by design; the trait carries the
// same allow. The lint fires again on each macro-generated impl and client.
#![allow(clippy::too_many_arguments)]

use fort_common::{math, ownership, ttl};
use fort_interfaces::base;
use fort_interfaces::{
    Action, AdapterCaps, AdapterError, AdapterParams, AmountSource, AuthClass, FortAdapter,
    Outcome, ValueKind,
};
use soroban_sdk::auth::{ContractContext, InvokerContractAuthEntry, SubContractInvocation};
use soroban_sdk::token::TokenClient;
use soroban_sdk::xdr::ToXdr;
use soroban_sdk::{
    contract, contractimpl, contracttype, vec, Address, BytesN, Env, IntoVal, Symbol, Val, Vec,
    U256,
};

/// Storage owned by this adapter.
#[contracttype]
#[derive(Clone)]
pub enum BridgeKey {
    /// Monotonic per-sender counter feeding the nonce. `u64`.
    ///
    /// `Fb` prefix for the same XDR-collision reason as `Fa`, `Fc` and `Fv`: a
    /// `#[contracttype]` enum encodes by variant name.
    FbNonce(Address),
}

/// The Allbridge Core surface this adapter uses (RESEARCH.md §6.4).
#[soroban_sdk::contractclient(name = "AllbridgeClient")]
pub trait AllbridgeCore {
    fn swap_and_bridge(
        env: Env,
        sender: Address,
        token: Address,
        amount: u128,
        recipient: BytesN<32>,
        destination_chain_id: u32,
        receive_token: BytesN<32>,
        nonce: U256,
        gas_amount: u128,
        fee_token_amount: u128,
    );
}

#[contract]
pub struct BridgeAdapter;

#[contractimpl]
impl BridgeAdapter {
    /// `caller` is the router or executor this adapter serves; `owner`
    /// administers the allowlist of bridge contracts it may touch.
    pub fn initialize(env: Env, owner: Address, caller: Address) -> Result<(), AdapterError> {
        base::init_caller(&env, &caller)?;
        ownership::initialize_owner(&env, &owner).map_err(|_| AdapterError::AlreadyInitialized)?;
        Ok(())
    }

    /// Owner-gated.
    pub fn allow_bridge(env: Env, bridge: Address) -> Result<(), AdapterError> {
        Self::auth_owner(&env)?;
        base::allow_venue(&env, &bridge)
    }

    /// Owner-gated.
    pub fn revoke_bridge(env: Env, bridge: Address) -> Result<(), AdapterError> {
        Self::auth_owner(&env)?;
        base::revoke_venue(&env, &bridge)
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

    pub fn bridges(env: Env) -> Vec<Address> {
        base::venues(&env)
    }

    pub fn authorized_caller(env: Env) -> Result<Address, AdapterError> {
        base::authorized_caller(&env)
    }

    /// The next counter value for `sender`, without consuming it.
    ///
    /// Readable so an operator can reconcile against destination-chain events
    /// during an incident without replaying anything.
    pub fn nonce_counter(env: Env, sender: Address) -> u64 {
        env.storage()
            .persistent()
            .get(&BridgeKey::FbNonce(sender))
            .unwrap_or(0)
    }

    fn auth_owner(env: &Env) -> Result<(), AdapterError> {
        let owner = ownership::owner(env).map_err(|_| AdapterError::NotInitialized)?;
        owner.require_auth();
        Ok(())
    }

    /// Consumes one counter value and builds the nonce from it.
    ///
    /// The three inputs are laid into the four 64-bit words of a `U256`:
    ///
    /// ```text
    ///   hi_hi  network discriminator   ledger-derived, differs per network
    ///   hi_lo  sender bytes            first 8 bytes of the sender address
    ///   lo_hi  sender bytes            next 8 bytes
    ///   lo_lo  counter                 monotonic, per sender
    /// ```
    ///
    /// Counter alone would collide across senders; sender alone would repeat;
    /// both together would still repeat across networks, which is what makes a
    /// cross-chain message replayable on a second deployment. All three, and the
    /// id is unique in the only three dimensions that can vary.
    fn derive_nonce(env: &Env, sender: &Address) -> U256 {
        let key = BridgeKey::FbNonce(sender.clone());
        let counter: u64 = env.storage().persistent().get(&key).unwrap_or(0);
        let next = counter.saturating_add(1);
        env.storage().persistent().set(&key, &next);
        ttl::extend_persistent(env, &key);

        let bytes = sender.to_xdr(env);
        let mut hi_lo: u64 = 0;
        let mut lo_hi: u64 = 0;
        for i in 0..8u32 {
            hi_lo = (hi_lo << 8) | u64::from(bytes.get(i).unwrap_or(0));
            lo_hi = (lo_hi << 8) | u64::from(bytes.get(i + 8).unwrap_or(0));
        }

        // The network passphrase hash is fixed per network, so its first word is
        // a stable discriminator that no caller can influence.
        let net = env.ledger().network_id();
        let mut hi_hi: u64 = 0;
        for i in 0..8u32 {
            hi_hi = (hi_hi << 8) | u64::from(net.get(i).unwrap_or(0));
        }

        U256::from_parts(env, hi_hi, hi_lo, lo_hi, next)
    }

    /// Turns a described amount into a concrete one. Invariant I6.
    fn resolve(env: &Env, source: &AmountSource, token: &Address, input: i128) -> i128 {
        match source {
            AmountSource::FromInput => input,
            AmountSource::Bps(bps) => math::bps_of(input, *bps).unwrap_or(0),
            AmountSource::Full => {
                TokenClient::new(env, token).balance(&env.current_contract_address())
            }
        }
    }

    /// `i128` to `u128`, refusing rather than wrapping.
    ///
    /// Allbridge's amounts are unsigned and FORTRESS's are signed. A negative
    /// value cannot arrive here — `require_positive` runs first — but the
    /// conversion is still checked, because "cannot happen" is how wrapping bugs
    /// get written.
    fn to_u128(value: i128) -> Result<u128, AdapterError> {
        u128::try_from(value).map_err(|_| AdapterError::AmountConversion)
    }

    /// Authorizes the `transfer(adapter → bridge, amount)` the **bridge** makes
    /// on this adapter's behalf.
    fn authorize_pull(env: &Env, token: &Address, bridge: &Address, amount: i128) {
        let args: Vec<Val> = vec![
            env,
            env.current_contract_address().into_val(env),
            bridge.into_val(env),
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
}

#[contractimpl]
impl FortAdapter for BridgeAdapter {
    fn caps(env: Env) -> AdapterCaps {
        AdapterCaps {
            auth_class: AuthClass::ActorOnly,
            actions: vec![&env, Action::Bridge],
            version: 1,
        }
    }

    /// # Verification, and its honest limit
    ///
    /// There is no output on this chain to measure, so the usual balance-delta
    /// check has nothing to check. What is asserted instead:
    ///
    /// - the adapter's balance of the bridged token **drops by exactly the
    ///   amount handed over**, so the bridge cannot take more than it was given;
    /// - the adapter holds **nothing** when the call returns, so a partial
    ///   send cannot be left sitting in it;
    /// - the nonce was derived, so the message id is not caller-chosen.
    ///
    /// Whether the value arrives at the far end is a property of the bridge and
    /// of the destination chain. No amount of local assertion can establish it,
    /// and `fort-cross-chain-router` is where that claim is tracked.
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
        if action != Action::Bridge {
            return Err(AdapterError::UnsupportedAction);
        }

        let p = match params {
            AdapterParams::Bridge(p) => p,
            _ => return Err(AdapterError::WrongParams),
        };
        base::require_venue(&env, &p.bridge)?;
        math::require_positive(amount).map_err(|_| AdapterError::AmountConversion)?;

        // `min_out` is unenforceable from this chain, so accepting a bound the
        // adapter cannot honour would be worse than refusing it. The caller is
        // told plainly rather than quietly reassured.
        if min_out > 0 {
            return Err(AdapterError::WrongParams);
        }

        let gas = Self::resolve(&env, &p.gas, &token_in, amount);
        let fee = Self::resolve(&env, &p.fee, &token_in, amount);
        if gas < 0 || fee < 0 {
            return Err(AdapterError::AmountConversion);
        }

        let token = TokenClient::new(&env, &token_in);
        let here = env.current_contract_address();
        let before = token.balance(&here);
        if before < amount {
            // The caller is meant to have transferred the input already. Failing
            // here rather than at the bridge keeps the error typed.
            return Err(AdapterError::AmountConversion);
        }

        let nonce = Self::derive_nonce(&env, &here);

        Self::authorize_pull(&env, &token_in, &p.bridge, amount);
        AllbridgeClient::new(&env, &p.bridge).swap_and_bridge(
            &here, // sender: no receiver parameter exists on this chain
            &token_in,
            &Self::to_u128(amount)?,
            &p.recipient,
            &p.dest_chain,
            &p.receive_token,
            &nonce,
            &Self::to_u128(gas)?,
            &Self::to_u128(fee)?,
        );

        // Exactly what was handed over, and no more.
        let spent = before
            .checked_sub(token.balance(&here))
            .ok_or(AdapterError::ResidualBalance)?;
        if spent != amount {
            return Err(AdapterError::ResidualBalance);
        }

        base::assert_no_residual(&env, &vec![&env, token_in.clone()])?;

        Bridged {
            caller,
            beneficiary,
            bridge: p.bridge,
            token: token_in.clone(),
            amount,
            dest_chain: p.dest_chain,
            recipient: p.recipient,
            nonce,
        }
        .publish(&env);

        Ok(Outcome {
            // Nothing exists on this chain to have produced. Reported honestly
            // rather than echoing the input as if it came back (ADR-023).
            kind: ValueKind::None,
            token_out: token_in,
            amount_out: 0,
        })
    }
}

/// Emitted on every send.
///
/// `nonce` is on the event deliberately: it is the only handle an operator has
/// for matching a destination-chain arrival back to the transaction that caused
/// it, and it is the one field the caller could not have chosen.
#[soroban_sdk::contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Bridged {
    #[topic]
    pub caller: Address,
    #[topic]
    pub beneficiary: Address,
    pub bridge: Address,
    pub token: Address,
    pub amount: i128,
    pub dest_chain: u32,
    pub recipient: BytesN<32>,
    pub nonce: U256,
}

#[cfg(test)]
mod test;
