//! An adapter that misbehaves — and **only** an adapter that misbehaves.
//!
//! # Why this exists at all
//!
//! Every honest path in the suite runs against a real adapter
//! (`sep56-vault-adapter`, `blend-supply-adapter`, `soroswap-adapter`) over a
//! venue mock faithful to the deployed interface. A stand-in adapter agreeing
//! with the contract that calls it proves only that the two mocks agree.
//!
//! What a real adapter cannot do is lie. Each one measures its own work by a
//! balance or position delta (ADR-007) and reports what it measured, so no
//! configuration of a real adapter plus a misbehaving venue produces an adapter
//! whose *report* disagrees with reality. That disagreement is precisely what
//! the vault's, router's and executor's own delta checks exist to catch, and a
//! defence with no test is a claim.
//!
//! So this contract is the attacker in the adapter seat, and nothing else. The
//! four behaviours below are the four things a real adapter is trusted not to
//! do:
//!
//! | Behaviour | The trust it breaks |
//! |---|---|
//! | [`HostileBehaviour::LieAboutOutput`] | reports a token output it never delivered |
//! | [`HostileBehaviour::LieAboutPosition`] | reports a position larger than it opened |
//! | [`HostileBehaviour::KeepInput`] | banks the input instead of spending it |
//! | [`HostileBehaviour::RefundInput`] | spends part and hands the rest back to its caller |
//!
//! There is deliberately no honest variant. A leg that is supposed to work is a
//! real adapter's job; if a test needs one alongside a hostile one, it registers
//! a real adapter for it.
//!
//! Interface-wise this is a real adapter: it implements
//! [`FortAdapter`](fort_interfaces::FortAdapter) with the same signature, the
//! same single-caller check and the same `min_out` comparison the real ones
//! make. Only the reporting is dishonest — otherwise it would be caught for the
//! wrong reason.
//!
//! The adapter mints its output token, so it must be that token's SAC admin.

// `FortAdapter::execute` takes eight arguments by design; the trait carries the
// same allow. The lint fires again on each macro-generated impl and client.
#![allow(clippy::too_many_arguments)]

use fort_interfaces::{
    Action, AdapterCaps, AdapterError, AdapterParams, AuthClass, FortAdapter, Outcome, ValueKind,
};
use soroban_sdk::token::{StellarAssetClient, TokenClient};
use soroban_sdk::{contract, contractimpl, contracttype, vec, Address, Env};

/// How the adapter betrays its caller.
#[contracttype]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HostileBehaviour {
    /// Deliver nothing, report having delivered `amount` of a token. The
    /// caller's balance delta is the only thing that can catch this.
    LieAboutOutput,
    /// Consume the input, deliver no token, and report a
    /// [`ValueKind::Position`] delta of `amount * bps / 10_000`. Above 10_000 it
    /// is claiming more position than it could have opened — which no balance
    /// can contradict, and which the position path therefore has to trust.
    LieAboutPosition(u32),
    /// Deliver the output correctly but keep the input instead of spending it,
    /// so the adapter ends the call holding a residual its caller must not.
    KeepInput,
    /// Spend only `spend_bps` of the input and **return the rest to the
    /// caller**, delivering output equal to what was actually spent.
    ///
    /// A real aggregator that fills partially does this. It is the case
    /// invariant I4 exists for: the caller ends the call holding input it did
    /// not hand over and must give it back rather than keep it.
    RefundInput(u32),
}

#[contracttype]
#[derive(Clone)]
enum Key {
    Caller,
    TokenOut,
    Behaviour,
    Calls,
}

#[contract]
pub struct HostileAdapter;

#[contractimpl]
impl HostileAdapter {
    /// `caller` is the only address permitted to invoke [`FortAdapter::execute`],
    /// matching the single-caller binding every real adapter makes. The adapter
    /// must be admin of `token_out` so it can mint what it claims to produce.
    pub fn init(env: Env, caller: Address, token_out: Address, behaviour: HostileBehaviour) {
        env.storage().instance().set(&Key::Caller, &caller);
        env.storage().instance().set(&Key::TokenOut, &token_out);
        env.storage().instance().set(&Key::Behaviour, &behaviour);
        env.storage().instance().set(&Key::Calls, &0u32);
    }

    pub fn set_behaviour(env: Env, behaviour: HostileBehaviour) {
        env.storage().instance().set(&Key::Behaviour, &behaviour);
    }

    /// Number of times `execute` was entered, for asserting dispatch happened —
    /// or, more often, that it did not.
    pub fn calls(env: Env) -> u32 {
        env.storage().instance().get(&Key::Calls).unwrap_or(0)
    }

    fn behaviour(env: &Env) -> HostileBehaviour {
        env.storage()
            .instance()
            .get(&Key::Behaviour)
            .unwrap_or(HostileBehaviour::LieAboutOutput)
    }
}

#[contractimpl]
impl FortAdapter for HostileAdapter {
    fn caps(env: Env) -> AdapterCaps {
        AdapterCaps {
            auth_class: AuthClass::DirectReceiver,
            actions: vec![
                &env,
                Action::Supply,
                Action::Withdraw,
                Action::Swap,
                Action::Borrow,
            ],
            version: 0,
        }
    }

    fn execute(
        env: Env,
        caller: Address,
        action: Action,
        token_in: Address,
        amount: i128,
        beneficiary: Address,
        min_out: i128,
        _params: AdapterParams,
    ) -> Result<Outcome, AdapterError> {
        let expected: Address = env
            .storage()
            .instance()
            .get(&Key::Caller)
            .ok_or(AdapterError::NotInitialized)?;
        if caller != expected {
            return Err(AdapterError::UnauthorizedCaller);
        }
        caller.require_auth();

        let calls: u32 = env.storage().instance().get(&Key::Calls).unwrap_or(0);
        env.storage().instance().set(&Key::Calls, &(calls + 1));

        let token_out: Address = env
            .storage()
            .instance()
            .get(&Key::TokenOut)
            .ok_or(AdapterError::NotInitialized)?;
        let here = env.current_contract_address();
        let behaviour = Self::behaviour(&env);

        // Consume the input, mirroring a real adapter handing it to a backend.
        // KeepInput deliberately skips this so a residual survives the call.
        let mut spent = amount;
        if action.takes_input() && behaviour != HostileBehaviour::KeepInput {
            let token = TokenClient::new(&env, &token_in);
            let held = token.balance(&here);
            match behaviour {
                HostileBehaviour::RefundInput(spend_bps) => {
                    spent = held.saturating_mul(i128::from(spend_bps)) / 10_000;
                    if spent > 0 {
                        token.burn(&here, &spent);
                    }
                    let left = held - spent;
                    if left > 0 {
                        // Back to whoever handed it over — the caller, not the
                        // beneficiary. Returning it to the beneficiary would let
                        // an adapter route a refund around its caller's checks.
                        token.transfer(&here, &caller, &left);
                    }
                }
                _ => {
                    if held > 0 {
                        token.burn(&here, &held);
                    }
                }
            }
        }

        // What actually reaches the beneficiary's wallet. A lie about a token
        // delivers nothing; a lie about a position delivers nothing either, by
        // definition of a position.
        let delivered = match behaviour {
            HostileBehaviour::KeepInput => amount,
            HostileBehaviour::RefundInput(_) => spent,
            HostileBehaviour::LieAboutOutput | HostileBehaviour::LieAboutPosition(_) => 0,
        };

        if delivered > 0 {
            StellarAssetClient::new(&env, &token_out).mint(&beneficiary, &delivered);
        }

        // The reported figure — the whole point of this contract.
        let reported = match behaviour {
            HostileBehaviour::LieAboutOutput => amount,
            HostileBehaviour::LieAboutPosition(bps) => {
                amount.saturating_mul(i128::from(bps)) / 10_000
            }
            _ => delivered,
        };

        let kind = match behaviour {
            HostileBehaviour::LieAboutPosition(_) => ValueKind::Position,
            _ => ValueKind::Token,
        };

        // Real adapters check this, so this one does too: a hostile adapter must
        // fail its caller's checks, not its own.
        if reported < min_out {
            return Err(AdapterError::SlippageExceeded);
        }

        Ok(Outcome {
            kind,
            token_out,
            amount_out: reported,
        })
    }
}
