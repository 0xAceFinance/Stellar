//! Adapters, reached directly rather than through the contract they serve.
//!
//! Every adapter stores one authorized caller and requires that address's
//! authorization. Under mocked auth that check is untestable in the way that
//! matters: the host will happily produce the vault's "signature" for anyone.
//! With mocking off, the question becomes the real one — **can a signature
//! stand in for being the vault?** It cannot, and that is what makes the
//! single-caller binding a security boundary rather than a convention.
//!
//! This is also where the deployment rule from `tests/integration` gets its
//! authorization half: one adapter instance per caller, because an instance
//! shared between the vault and the executor would answer to whichever of them
//! called it, and neither could bound the other.

use fort_auth::*;
use fort_interfaces::Action;
use soroban_sdk::testutils::{MockAuth, MockAuthInvoke};
use soroban_sdk::IntoVal;

const AMOUNT: i128 = 1_000;

/// A user who funds the adapter and signs a perfectly-formed `execute` naming
/// the vault as caller still gets nothing: `caller.require_auth()` is a check on
/// the vault's authorization, and a user cannot produce it.
#[test]
fn a_user_cannot_drive_the_vaults_adapter_by_naming_the_vault() {
    let s = Strict::new();
    // The adapter holds the input, exactly as it would mid-call.
    s.fund(&s.usdc, &s.vault_sep56, AMOUNT);

    let client = sep56_vault_adapter::Sep56VaultAdapterClient::new(&s.env, &s.vault_sep56);
    let args = (
        s.vault.clone(),
        Action::Supply,
        s.usdc.clone(),
        AMOUNT,
        s.attacker.clone(),
        1i128,
        s.sep56_params(),
    )
        .into_val(&s.env);

    let r = client
        .mock_auths(&[MockAuth {
            // The attacker signs. The call names the vault.
            address: &s.attacker,
            invoke: &MockAuthInvoke {
                contract: &s.vault_sep56,
                fn_name: "execute",
                args,
                sub_invokes: &[],
            },
        }])
        .try_execute(
            &s.vault,
            &Action::Supply,
            &s.usdc,
            &AMOUNT,
            &s.attacker,
            &1,
            &s.sep56_params(),
        );

    assert!(r.is_err(), "no signature substitutes for being the vault");
    assert_eq!(s.shares(&s.attacker), 0);
    assert_eq!(
        s.balance(&s.usdc, &s.vault_sep56),
        AMOUNT,
        "and nothing moved"
    );
}

/// Naming *themselves* as caller does not help either — then the adapter's
/// stored-caller check refuses before authorization is even consulted.
#[test]
fn naming_yourself_as_caller_is_refused_by_the_binding() {
    let s = Strict::new();
    s.fund(&s.usdc, &s.vault_sep56, AMOUNT);

    let client = sep56_vault_adapter::Sep56VaultAdapterClient::new(&s.env, &s.vault_sep56);
    let args = (
        s.attacker.clone(),
        Action::Supply,
        s.usdc.clone(),
        AMOUNT,
        s.attacker.clone(),
        1i128,
        s.sep56_params(),
    )
        .into_val(&s.env);

    let r = client
        .mock_auths(&[MockAuth {
            address: &s.attacker,
            invoke: &MockAuthInvoke {
                contract: &s.vault_sep56,
                fn_name: "execute",
                args,
                sub_invokes: &[],
            },
        }])
        .try_execute(
            &s.attacker,
            &Action::Supply,
            &s.usdc,
            &AMOUNT,
            &s.attacker,
            &1,
            &s.sep56_params(),
        );

    assert_eq!(
        r,
        Err(Ok(fort_interfaces::AdapterError::UnauthorizedCaller)),
        "the binding answers before authorization does"
    );
    assert_eq!(s.shares(&s.attacker), 0);
}

/// The same for a Blend adapter, where the prize is larger: a position opened
/// against the caller's own name using someone else's funds.
#[test]
fn a_stranger_cannot_open_a_position_through_the_vaults_blend_adapter() {
    let s = Strict::new();
    s.fund(&s.usdc, &s.vault_blend, AMOUNT);

    let client = blend_supply_adapter::BlendSupplyAdapterClient::new(&s.env, &s.vault_blend);
    let args = (
        s.vault.clone(),
        Action::Supply,
        s.usdc.clone(),
        AMOUNT,
        s.attacker.clone(),
        1i128,
        s.blend_params(),
    )
        .into_val(&s.env);

    let r = client
        .mock_auths(&[MockAuth {
            address: &s.attacker,
            invoke: &MockAuthInvoke {
                contract: &s.vault_blend,
                fn_name: "execute",
                args,
                sub_invokes: &[],
            },
        }])
        .try_execute(
            &s.vault,
            &Action::Supply,
            &s.usdc,
            &AMOUNT,
            &s.attacker,
            &1,
            &s.blend_params(),
        );

    assert!(r.is_err());
    assert_eq!(s.blend_supply(&s.attacker), 0);
}

/// **One instance per caller, stated as an authorization fact.** The executor's
/// adapter refuses the vault, and the vault's refuses the executor — even though
/// both are FORTRESS contracts and both are legitimate callers of *an* adapter.
#[test]
fn an_adapter_bound_to_one_contract_refuses_another() {
    let s = Strict::new();
    s.fund(&s.usdc, &s.exec_blend, AMOUNT);

    let client = blend_supply_adapter::BlendSupplyAdapterClient::new(&s.env, &s.exec_blend);
    let r = client.try_execute(
        &s.vault, // a real FORTRESS contract, and the wrong one
        &Action::Supply,
        &s.usdc,
        &AMOUNT,
        &s.user,
        &1,
        &s.blend_params(),
    );

    assert_eq!(
        r,
        Err(Ok(fort_interfaces::AdapterError::UnauthorizedCaller)),
        "an adapter serves exactly one caller"
    );
    assert_eq!(s.blend_supply(&s.user), 0);
}

/// The venue allowlist is authorization's companion, not a substitute. Reached
/// the only way it can be — **through the vault**, because being the bound
/// caller is not something a test can sign for — an unlisted venue is refused
/// even though every signature in the tree is correct.
#[test]
fn a_correctly_signed_deposit_still_cannot_reach_an_unlisted_venue() {
    let s = Strict::new();
    let rogue = s.env.register(fort_testkit::MockSep56Vault, ());
    fort_testkit::MockSep56VaultClient::new(&s.env, &rogue).init(&s.usdc, &10_000);
    s.fund(&s.usdc, &s.user, AMOUNT);

    let entry = fort_vault::DepositEntry {
        token_out: rogue.clone(),
        params: fort_interfaces::AdapterParams::Sep56Vault(fort_interfaces::VaultParams {
            vault: rogue.clone(),
        }),
        ..s.sep56_entry(AMOUNT, 1)
    };
    let entries = soroban_sdk::vec![&s.env, entry];

    let r = fort_vault::FortVaultClient::new(&s.env, &s.vault)
        .mock_auths(&[MockAuth {
            address: &s.user,
            invoke: &MockAuthInvoke {
                contract: &s.vault,
                fn_name: "deposit",
                args: (s.user.clone(), entries.clone(), FOREVER).into_val(&s.env),
                sub_invokes: &[MockAuthInvoke {
                    contract: &s.usdc,
                    fn_name: "transfer",
                    args: transfer_args(&s.env, &s.user, &s.vault, AMOUNT),
                    sub_invokes: &[],
                }],
            },
        }])
        .try_deposit(&s.user, &entries, &FOREVER);

    assert!(
        r.is_err(),
        "I5: the target is allowlisted by the owner, not chosen by the caller"
    );
    // The user's funds came back rather than reaching a venue nobody vetted.
    assert_eq!(s.balance(&s.usdc, &s.user), AMOUNT);
    assert_eq!(s.balance(&s.usdc, &s.vault), 0);
}

/// A sanity check that the tests above fail for the right reason: the same call,
/// from the contract the adapter is bound to, works.
#[test]
fn the_bound_caller_itself_succeeds() {
    let s = Strict::new();
    s.fund(&s.usdc, &s.user, AMOUNT);

    // Through the vault, which is the only way to be the vault.
    let entries = soroban_sdk::vec![&s.env, s.sep56_entry(AMOUNT, 1)];
    let r = fort_vault::FortVaultClient::new(&s.env, &s.vault)
        .mock_auths(&[MockAuth {
            address: &s.user,
            invoke: &MockAuthInvoke {
                contract: &s.vault,
                fn_name: "deposit",
                args: (s.user.clone(), entries.clone(), FOREVER).into_val(&s.env),
                sub_invokes: &[MockAuthInvoke {
                    contract: &s.usdc,
                    fn_name: "transfer",
                    args: transfer_args(&s.env, &s.user, &s.vault, AMOUNT),
                    sub_invokes: &[],
                }],
            },
        }])
        .try_deposit(&s.user, &entries, &FOREVER);

    assert!(r.is_ok());
    assert_eq!(s.shares(&s.user), AMOUNT);
}
