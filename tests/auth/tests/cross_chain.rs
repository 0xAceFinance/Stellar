//! `fort-cross-chain-router` — four different authorizers, one contract.
//!
//! | entry point | who signs | why that party and no other |
//! |---|---|---|
//! | `deposit` | the sender | their funds move into escrow |
//! | `request_withdraw` | the user | they are committing to a withdrawal |
//! | `bridge_deposit` / `fail_deposit` / `begin_fulfill` / `fulfill_withdraw` | keeper **or** owner | operational, and the owner is the override |
//! | `claim_withdraw` / `cancel_withdraw` | the **recorded** user | the caller is not named in the signature at all |
//! | `refund_deposit` | nobody | permissionless by design — see below |
//! | `set_keeper`, `rescue` | owner | |
//!
//! Two rows are worth more than the others.
//!
//! **`claim_withdraw` takes no caller argument.** There is nothing to name, so
//! there is nothing to get wrong: the contract reads the request, finds the user
//! recorded in it, and requires *that* address's authorization. A design that
//! took a `caller` and compared it would have a second way to be wrong.
//!
//! **`refund_deposit` is permissionless on purpose.** It moves escrowed funds to
//! the recorded sender and nowhere else, and it is time-gated. Requiring a
//! signature would let a keeper strand a refund by declining to sign; leaving it
//! open lets anyone push the funds home. That is a deliberate choice, so it is
//! tested as one rather than left to look like an omission.

use fort_auth::*;
use soroban_sdk::testutils::{Ledger as _, MockAuth, MockAuthInvoke};
use soroban_sdk::{BytesN, IntoVal};

const AMOUNT: i128 = 1_000;

fn ccr(s: &Strict) -> fort_cross_chain_router::FortCrossChainRouterClient<'static> {
    fort_cross_chain_router::FortCrossChainRouterClient::new(&s.env, &s.ccr)
}

/// Deposits under mocked auth, returning the request id — the fixture for the
/// keeper-path tests below.
fn escrowed_deposit(s: &Strict) -> BytesN<32> {
    s.fund(&s.usdc, &s.user, AMOUNT);
    s.env.mock_all_auths_allowing_non_root_auth();
    let id = ccr(s).deposit(
        &s.user,
        &s.usdc,
        &AMOUNT,
        &2,
        &s.recipient(),
        &s.receive_token(),
    );
    s.env.set_auths(&[]);
    id
}

// ------------------------------------------------------------------- sender

#[test]
fn a_deposit_needs_the_senders_signature_on_the_escrow_transfer() {
    let s = Strict::new();
    s.fund(&s.usdc, &s.user, AMOUNT);

    let r = ccr(&s)
        .mock_auths(&[MockAuth {
            address: &s.user,
            invoke: &MockAuthInvoke {
                contract: &s.ccr,
                fn_name: "deposit",
                args: (
                    s.user.clone(),
                    s.usdc.clone(),
                    AMOUNT,
                    2u32,
                    s.recipient(),
                    s.receive_token(),
                )
                    .into_val(&s.env),
                sub_invokes: &[MockAuthInvoke {
                    contract: &s.usdc,
                    fn_name: "transfer",
                    args: transfer_args(&s.env, &s.user, &s.ccr, AMOUNT),
                    sub_invokes: &[],
                }],
            },
        }])
        .try_deposit(
            &s.user,
            &s.usdc,
            &AMOUNT,
            &2,
            &s.recipient(),
            &s.receive_token(),
        );

    assert!(r.is_ok());
    assert_eq!(s.balance(&s.usdc, &s.ccr), AMOUNT, "held in escrow");
    assert_eq!(s.balance(&s.usdc, &s.user), 0);
}

#[test]
fn a_third_party_cannot_deposit_someone_elses_funds() {
    let s = Strict::new();
    s.fund(&s.usdc, &s.user, AMOUNT);

    let r = ccr(&s)
        .mock_auths(&[MockAuth {
            address: &s.attacker,
            invoke: &MockAuthInvoke {
                contract: &s.ccr,
                fn_name: "deposit",
                args: (
                    s.user.clone(),
                    s.usdc.clone(),
                    AMOUNT,
                    2u32,
                    s.recipient(),
                    s.receive_token(),
                )
                    .into_val(&s.env),
                sub_invokes: &[MockAuthInvoke {
                    contract: &s.usdc,
                    fn_name: "transfer",
                    args: transfer_args(&s.env, &s.user, &s.ccr, AMOUNT),
                    sub_invokes: &[],
                }],
            },
        }])
        .try_deposit(
            &s.user,
            &s.usdc,
            &AMOUNT,
            &2,
            &s.recipient(),
            &s.receive_token(),
        );

    assert!(r.is_err());
    assert_eq!(s.balance(&s.usdc, &s.user), AMOUNT);
}

// ------------------------------------------------------------------- keeper

#[test]
fn bridging_a_deposit_is_the_keepers_to_authorize() {
    let s = Strict::new();
    let id = escrowed_deposit(&s);
    let params = s.bridge_params();

    let r = ccr(&s)
        .mock_auths(&[MockAuth {
            address: &s.keeper,
            invoke: &MockAuthInvoke {
                contract: &s.ccr,
                fn_name: "bridge_deposit",
                args: (s.keeper.clone(), id.clone(), params.clone(), FOREVER).into_val(&s.env),
                sub_invokes: &[],
            },
        }])
        .try_bridge_deposit(&s.keeper, &id, &params, &FOREVER);

    assert!(r.is_ok(), "the keeper may bridge");
    assert_eq!(
        s.balance(&s.usdc, &s.ccr),
        0,
        "the escrow left for the bridge"
    );
}

/// The owner is the keeper's override, deliberately: a keeper key that is lost
/// or unresponsive must not freeze escrowed user funds in place.
#[test]
fn the_owner_may_act_in_the_keepers_place() {
    let s = Strict::new();
    let id = escrowed_deposit(&s);
    let params = s.bridge_params();

    let r = ccr(&s)
        .mock_auths(&[MockAuth {
            address: &s.owner,
            invoke: &MockAuthInvoke {
                contract: &s.ccr,
                fn_name: "bridge_deposit",
                args: (s.owner.clone(), id.clone(), params.clone(), FOREVER).into_val(&s.env),
                sub_invokes: &[],
            },
        }])
        .try_bridge_deposit(&s.owner, &id, &params, &FOREVER);

    assert!(r.is_ok(), "the owner overrides the keeper role");
}

/// And nobody else, however well-formed their signature.
#[test]
fn a_stranger_cannot_bridge_or_fail_a_deposit() {
    let s = Strict::new();
    let id = escrowed_deposit(&s);
    let params = s.bridge_params();

    let bridged = ccr(&s)
        .mock_auths(&[MockAuth {
            address: &s.attacker,
            invoke: &MockAuthInvoke {
                contract: &s.ccr,
                fn_name: "bridge_deposit",
                args: (s.attacker.clone(), id.clone(), params.clone(), FOREVER).into_val(&s.env),
                sub_invokes: &[],
            },
        }])
        .try_bridge_deposit(&s.attacker, &id, &params, &FOREVER);
    assert!(bridged.is_err());

    let failed = ccr(&s)
        .mock_auths(&[MockAuth {
            address: &s.attacker,
            invoke: &MockAuthInvoke {
                contract: &s.ccr,
                fn_name: "fail_deposit",
                args: (s.attacker.clone(), id.clone()).into_val(&s.env),
                sub_invokes: &[],
            },
        }])
        .try_fail_deposit(&s.attacker, &id);
    assert!(failed.is_err());

    // The escrow is untouched by either attempt.
    assert_eq!(s.balance(&s.usdc, &s.ccr), AMOUNT);
}

/// A keeper signing *the keeper's own name* on a call whose `caller` argument
/// names someone else does not help either: the argument is what is authorized.
#[test]
fn a_keeper_signature_does_not_cover_a_call_naming_another_caller() {
    let s = Strict::new();
    let id = escrowed_deposit(&s);
    let params = s.bridge_params();

    let r = ccr(&s)
        .mock_auths(&[MockAuth {
            address: &s.keeper,
            invoke: &MockAuthInvoke {
                contract: &s.ccr,
                fn_name: "bridge_deposit",
                // The keeper signs, but the call names the attacker as caller.
                args: (s.attacker.clone(), id.clone(), params.clone(), FOREVER).into_val(&s.env),
                sub_invokes: &[],
            },
        }])
        .try_bridge_deposit(&s.attacker, &id, &params, &FOREVER);

    assert!(r.is_err(), "the caller argument is checked, not inferred");
    assert_eq!(s.balance(&s.usdc, &s.ccr), AMOUNT);
}

// ------------------------------------------------------- the recorded party

/// `claim_withdraw` names nobody. The contract reads the request and requires
/// the **recorded** user's authorization, so an attacker's signature — on a call
/// they are perfectly entitled to make — moves nothing.
#[test]
fn only_the_recorded_user_can_claim_a_fulfilled_withdrawal() {
    let s = Strict::new();
    let id = fulfilled_withdrawal(&s);

    let stolen = ccr(&s)
        .mock_auths(&[MockAuth {
            address: &s.attacker,
            invoke: &MockAuthInvoke {
                contract: &s.ccr,
                fn_name: "claim_withdraw",
                args: (id.clone(),).into_val(&s.env),
                sub_invokes: &[],
            },
        }])
        .try_claim_withdraw(&id);
    assert!(
        stolen.is_err(),
        "the claimant is the record, not the caller"
    );
    assert_eq!(s.balance(&s.usdc, &s.attacker), 0);

    let claimed = ccr(&s)
        .mock_auths(&[MockAuth {
            address: &s.user,
            invoke: &MockAuthInvoke {
                contract: &s.ccr,
                fn_name: "claim_withdraw",
                args: (id.clone(),).into_val(&s.env),
                sub_invokes: &[],
            },
        }])
        .try_claim_withdraw(&id);
    assert!(claimed.is_ok());
    assert_eq!(s.balance(&s.usdc, &s.user), AMOUNT);
}

/// The same for cancellation: a request is the user's to withdraw, and nobody
/// else's to cancel.
#[test]
fn only_the_recorded_user_can_cancel_their_request() {
    let s = Strict::new();
    let id = requested_withdrawal(&s);

    let r = ccr(&s)
        .mock_auths(&[MockAuth {
            address: &s.attacker,
            invoke: &MockAuthInvoke {
                contract: &s.ccr,
                fn_name: "cancel_withdraw",
                args: (id.clone(),).into_val(&s.env),
                sub_invokes: &[],
            },
        }])
        .try_cancel_withdraw(&id);
    assert!(r.is_err());

    let ok = ccr(&s)
        .mock_auths(&[MockAuth {
            address: &s.user,
            invoke: &MockAuthInvoke {
                contract: &s.ccr,
                fn_name: "cancel_withdraw",
                args: (id.clone(),).into_val(&s.env),
                sub_invokes: &[],
            },
        }])
        .try_cancel_withdraw(&id);
    assert!(ok.is_ok());
}

#[test]
fn requesting_a_withdrawal_is_the_users_to_authorize() {
    let s = Strict::new();

    let stolen = ccr(&s)
        .mock_auths(&[MockAuth {
            address: &s.attacker,
            invoke: &MockAuthInvoke {
                contract: &s.ccr,
                fn_name: "request_withdraw",
                args: (s.user.clone(), s.usdc.clone(), AMOUNT).into_val(&s.env),
                sub_invokes: &[],
            },
        }])
        .try_request_withdraw(&s.user, &s.usdc, &AMOUNT);
    assert!(stolen.is_err(), "nobody may commit a user to a withdrawal");

    let ok = ccr(&s)
        .mock_auths(&[MockAuth {
            address: &s.user,
            invoke: &MockAuthInvoke {
                contract: &s.ccr,
                fn_name: "request_withdraw",
                args: (s.user.clone(), s.usdc.clone(), AMOUNT).into_val(&s.env),
                sub_invokes: &[],
            },
        }])
        .try_request_withdraw(&s.user, &s.usdc, &AMOUNT);
    assert!(ok.is_ok());
}

// ------------------------------------------------------------ by design open

/// **Permissionless, and tested as a decision rather than left as an omission.**
///
/// A refund pays the *recorded sender* out of escrow after a time gate. Nothing
/// about it is a matter of judgement, so requiring anyone's signature would only
/// create a party who can withhold it. The attacker below can push a refund —
/// and the money goes to the user, not to them.
#[test]
fn anyone_may_push_a_refund_and_it_pays_the_recorded_sender() {
    let s = Strict::new();
    let id = escrowed_deposit(&s);

    // The keeper marks it failed, then the delay elapses.
    s.env.mock_all_auths_allowing_non_root_auth();
    ccr(&s).fail_deposit(&s.keeper, &id);
    s.env.set_auths(&[]);
    let now = s.env.ledger().sequence();
    s.env
        .ledger()
        .with_mut(|l| l.sequence_number = now + fort_cross_chain_router::REFUND_DELAY_LEDGERS + 1);

    // No signature at all is supplied — not the attacker's, not anyone's.
    let refunded = ccr(&s).try_refund_deposit(&id);

    assert!(refunded.is_ok(), "a refund needs no authorization");
    assert_eq!(
        s.balance(&s.usdc, &s.user),
        AMOUNT,
        "and it pays the sender"
    );
    assert_eq!(s.balance(&s.usdc, &s.attacker), 0);
    assert_eq!(s.balance(&s.usdc, &s.ccr), 0);
}

// ------------------------------------------------------------------ helpers

/// A withdrawal request in `Requested` state, owned by the user.
fn requested_withdrawal(s: &Strict) -> BytesN<32> {
    s.env.mock_all_auths_allowing_non_root_auth();
    let id = ccr(s).request_withdraw(&s.user, &s.usdc, &AMOUNT);
    s.env.set_auths(&[]);
    id
}

/// The same, driven through to `Fulfilled` by the keeper out of the keeper's own
/// balance — which is how the router insists the funds actually arrived.
fn fulfilled_withdrawal(s: &Strict) -> BytesN<32> {
    let id = requested_withdrawal(s);
    s.fund(&s.usdc, &s.keeper, AMOUNT);
    s.env.mock_all_auths_allowing_non_root_auth();
    ccr(s).begin_fulfill(&s.keeper, &id);
    ccr(s).fulfill_withdraw(&s.keeper, &id, &AMOUNT);
    s.env.set_auths(&[]);
    id
}
