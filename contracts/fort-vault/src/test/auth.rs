//! Authorization tests.
//!
//! Every other suite mocks auth away to test logic. This one does not: it
//! asserts the *shape* of the tree a user actually signs, and that removing any
//! required sub-authorization makes the call fail.
//!
//! Soroban's auth model is where a ported EVM design hides its bugs, so these
//! assertions are about structure, not just outcomes.

use super::*;
use fort_testkit::mint;
use soroban_sdk::testutils::{AuthorizedFunction, AuthorizedInvocation, MockAuth, MockAuthInvoke};
use soroban_sdk::{IntoVal, Symbol};

/// Builds a vault with one real `sep56-vault-adapter` over a mock SEP-56 vault.
///
/// The venue mints its own shares in its own bookkeeping, so no SAC admin
/// appears anywhere — every authorization in the trees below is one the vault
/// genuinely requires, and the adapter's own `authorize_as_current_contract`
/// pull is where a real one puts it rather than where a stand-in would.
fn strict() -> (Fixture, Venue) {
    let f = Fixture::new();
    let v = f.add_sep56(p_alpha(), 10_000);
    f.fund_user(1_000);
    (f, v)
}

/// The tree a user signs for a one-entry deposit.
///
/// Root is `deposit` authorized by the user. Beneath it sits the token transfer
/// that moves the deposit into the vault — the user's funds cannot move without
/// that leg being in the signed tree.
#[test]
fn deposit_requires_the_user_to_authorize_the_transfer() {
    let (f, v) = strict();
    let entries = one(sep56_entry(p_alpha(), 1_000, &v, 0), &f.env);

    f.env.set_auths(&[]);
    let r = f
        .client
        .mock_auths(&[MockAuth {
            address: &f.user,
            invoke: &MockAuthInvoke {
                contract: &f.vault,
                fn_name: "deposit",
                args: (f.user.clone(), entries.clone(), FOREVER).into_val(&f.env),
                sub_invokes: &[MockAuthInvoke {
                    contract: &f.usdc,
                    fn_name: "transfer",
                    args: (f.user.clone(), f.vault.clone(), 1_000i128).into_val(&f.env),
                    sub_invokes: &[],
                }],
            },
        }])
        .try_deposit(&f.user, &entries, &FOREVER);

    assert!(r.is_ok(), "a correctly signed tree must succeed");
    assert_eq!(f.usdc_balance(&f.user), 0);
}

/// Remove the transfer sub-invocation and the same call must fail. This is what
/// proves the transfer really is part of what the user signs, rather than
/// something the vault can do on its own authority.
#[test]
fn deposit_fails_when_the_transfer_sub_invocation_is_not_authorized() {
    let (f, v) = strict();
    let entries = one(sep56_entry(p_alpha(), 1_000, &v, 0), &f.env);

    f.env.set_auths(&[]);
    let r = f
        .client
        .mock_auths(&[MockAuth {
            address: &f.user,
            invoke: &MockAuthInvoke {
                contract: &f.vault,
                fn_name: "deposit",
                args: (f.user.clone(), entries.clone(), FOREVER).into_val(&f.env),
                // No sub_invokes: the root is signed, the transfer is not.
                sub_invokes: &[],
            },
        }])
        .try_deposit(&f.user, &entries, &FOREVER);

    assert!(r.is_err(), "an unsigned transfer leg must not go through");
    assert_eq!(f.usdc_balance(&f.user), 1_000);
}

/// A third party cannot deposit on someone else's behalf, even holding a
/// perfectly-formed entry list. The `user` argument is authorized, not asserted.
#[test]
fn a_third_party_cannot_deposit_for_a_user() {
    let (f, v) = strict();
    let attacker = Address::generate(&f.env);
    let entries = one(sep56_entry(p_alpha(), 1_000, &v, 0), &f.env);

    f.env.set_auths(&[]);
    let r = f
        .client
        .mock_auths(&[MockAuth {
            // The attacker signs, naming the victim as `user`.
            address: &attacker,
            invoke: &MockAuthInvoke {
                contract: &f.vault,
                fn_name: "deposit",
                args: (f.user.clone(), entries.clone(), FOREVER).into_val(&f.env),
                sub_invokes: &[],
            },
        }])
        .try_deposit(&f.user, &entries, &FOREVER);

    assert!(
        r.is_err(),
        "attacker's signature must not authorize the user"
    );
    assert_eq!(f.usdc_balance(&f.user), 1_000);
}

/// The recorded tree after a successful deposit, asserted structurally.
///
/// This is the diagram in `docs/auth-model.md` expressed as an assertion, so the
/// documentation cannot drift from the implementation without a test failing.
#[test]
fn the_recorded_auth_tree_has_the_documented_shape() {
    let f = Fixture::new();
    let v = f.add_sep56(p_alpha(), 10_000);
    f.fund_user(1_000);

    let entries = one(sep56_entry(p_alpha(), 1_000, &v, 0), &f.env);
    f.client.deposit(&f.user, &entries, &FOREVER);

    let auths = f.env.auths();
    let (addr, invocation) = auths
        .first()
        .expect("the user must appear in the auth tree");
    assert_eq!(addr, &f.user, "the root authorizer is the user");

    match &invocation.function {
        AuthorizedFunction::Contract((contract, fn_name, _)) => {
            assert_eq!(contract, &f.vault);
            assert_eq!(fn_name, &Symbol::new(&f.env, "deposit"));
        }
        other => panic!("expected a contract invocation at the root, got {other:?}"),
    }

    // The transfer of the user's funds hangs off that root, not beside it.
    assert!(
        contains_transfer(&f, invocation),
        "the token transfer must be a sub-invocation of the signed root"
    );
}

fn contains_transfer(f: &Fixture, node: &AuthorizedInvocation) -> bool {
    if let AuthorizedFunction::Contract((contract, fn_name, _)) = &node.function {
        if contract == &f.usdc && fn_name == &Symbol::new(&f.env, "transfer") {
            return true;
        }
    }
    node.sub_invocations
        .iter()
        .any(|child| contains_transfer(f, child))
}

/// Admin entry points authorize the owner, not the caller.
#[test]
fn a_non_owner_cannot_register_a_protocol() {
    let f = Fixture::new();
    // Never registered, so it is only ever an address here.
    let adapter = f.env.register(Sep56VaultAdapter, ());
    let attacker = Address::generate(&f.env);

    f.env.set_auths(&[]);
    let r = f
        .client
        .mock_auths(&[MockAuth {
            address: &attacker,
            invoke: &MockAuthInvoke {
                contract: &f.vault,
                fn_name: "register_protocol",
                args: (p_alpha(), adapter.clone()).into_val(&f.env),
                sub_invokes: &[],
            },
        }])
        .try_register_protocol(&p_alpha(), &adapter);

    assert!(r.is_err());
    assert_eq!(f.client.protocols().len(), 0);
}

#[test]
fn a_non_owner_cannot_pause() {
    let f = Fixture::new();
    let attacker = Address::generate(&f.env);

    f.env.set_auths(&[]);
    let r = f
        .client
        .mock_auths(&[MockAuth {
            address: &attacker,
            invoke: &MockAuthInvoke {
                contract: &f.vault,
                fn_name: "pause",
                args: ().into_val(&f.env),
                sub_invokes: &[],
            },
        }])
        .try_pause();

    assert!(r.is_err());
    assert!(!f.client.is_paused());
}

/// Only the *pending* owner can accept, not the current one.
#[test]
fn the_current_owner_cannot_accept_its_own_proposal() {
    let f = Fixture::new();
    let next = Address::generate(&f.env);
    f.client.propose_owner(&next);

    f.env.set_auths(&[]);
    let r = f
        .client
        .mock_auths(&[MockAuth {
            address: &f.owner,
            invoke: &MockAuthInvoke {
                contract: &f.vault,
                fn_name: "accept_owner",
                args: ().into_val(&f.env),
                sub_invokes: &[],
            },
        }])
        .try_accept_owner();

    assert!(r.is_err());
    assert_eq!(f.client.owner(), f.owner);
}

/// Share tokens move from the user directly to the adapter, so the user must
/// authorize that transfer too.
#[test]
fn withdraw_requires_the_user_to_authorize_the_position_transfer() {
    let f = Fixture::new();
    let v = f.add_sep56(p_alpha(), 10_000);
    v.seed_shares(&f.user, 500);
    mint(&f.env, &f.usdc, &v.vault, 500);

    let entries = vec![
        &f.env,
        crate::WithdrawEntry {
            protocol: p_alpha(),
            input_kind: fort_interfaces::ValueKind::Token,
            token_in: v.vault.clone(),
            amount: 500,
            output_kind: fort_interfaces::ValueKind::Token,
            token_out: f.usdc.clone(),
            min_out: 0,
            params: v.params(),
        },
    ];

    f.env.set_auths(&[]);
    let r = f
        .client
        .mock_auths(&[MockAuth {
            address: &f.user,
            invoke: &MockAuthInvoke {
                contract: &f.vault,
                fn_name: "withdraw",
                args: (f.user.clone(), entries.clone(), FOREVER).into_val(&f.env),
                sub_invokes: &[],
            },
        }])
        .try_withdraw(&f.user, &entries, &FOREVER);

    assert!(r.is_err(), "the share transfer must be signed");
    assert_eq!(v.shares(&f.user), 500);
}
