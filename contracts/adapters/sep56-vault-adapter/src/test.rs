extern crate std;

use fort_interfaces::{Action, AdapterError, AdapterParams, AuthClass, ValueKind, VaultParams};
use fort_testkit::{balance, mint, register_token, MockSep56Vault, MockSep56VaultClient};
use soroban_sdk::testutils::Address as _;
use soroban_sdk::{Address, Env};

use crate::{Sep56VaultAdapter, Sep56VaultAdapterClient};

struct F {
    env: Env,
    owner: Address,
    adapter: Address,
    client: Sep56VaultAdapterClient<'static>,
    vault: Address,
    caller: Address,
    user: Address,
    usdc: Address,
    admin: Address,
}

fn setup(rate_bps: u32) -> F {
    let env = Env::default();
    env.mock_all_auths_allowing_non_root_auth();

    let admin = Address::generate(&env);
    let owner = Address::generate(&env);
    let caller = Address::generate(&env);
    let user = Address::generate(&env);
    let usdc = register_token(&env, &admin);

    let vault = env.register(MockSep56Vault, ());
    MockSep56VaultClient::new(&env, &vault).init(&usdc, &rate_bps);
    // The vault pays the underlying out on a redeem from its own holdings.
    mint(&env, &usdc, &vault, 1_000_000);

    let adapter = env.register(Sep56VaultAdapter, ());
    let client = Sep56VaultAdapterClient::new(&env, &adapter);
    client.initialize(&owner, &caller);
    client.allow_vault(&vault);

    F {
        env,
        owner,
        adapter,
        client,
        vault,
        caller,
        user,
        usdc,
        admin,
    }
}

fn params(vault: &Address) -> AdapterParams {
    AdapterParams::Sep56Vault(VaultParams {
        vault: vault.clone(),
    })
}

/// The adapter holds the input, as the caller would have transferred it.
fn fund_adapter(f: &F, token: &Address, amount: i128) {
    mint(&f.env, token, &f.adapter, amount);
}

fn shares(f: &F, of: &Address) -> i128 {
    MockSep56VaultClient::new(&f.env, &f.vault).balance(of)
}

#[test]
fn caps_declare_direct_receiver() {
    let f = setup(10_000);
    let caps = f.client.caps();
    assert_eq!(caps.auth_class, AuthClass::DirectReceiver);
    assert!(caps.actions.contains(Action::Supply));
    assert!(caps.actions.contains(Action::Withdraw));
}

/// The happy path. Shares are issued straight to the user, and the adapter keeps
/// neither them nor the underlying.
#[test]
fn a_deposit_issues_shares_to_the_user() {
    let f = setup(10_000);
    fund_adapter(&f, &f.usdc, 1_000);

    let out = f.client.execute(
        &f.caller,
        &Action::Supply,
        &f.usdc,
        &1_000,
        &f.user,
        &1_000,
        &params(&f.vault),
    );

    // Unlike the Blend adapters, this really is a token — a caller can and
    // should verify it by balance delta (ADR-023).
    assert_eq!(out.kind, ValueKind::Token);
    // The vault is its own share token, so that address is the output token.
    assert_eq!(out.token_out, f.vault);
    assert_eq!(out.amount_out, 1_000);
    assert_eq!(shares(&f, &f.user), 1_000);
    assert_eq!(shares(&f, &f.adapter), 0, "the adapter holds no shares");
    assert_eq!(balance(&f.env, &f.usdc, &f.adapter), 0);
}

#[test]
fn a_deposit_enforces_min_out_against_the_shares_issued() {
    let f = setup(5_000); // issues half
    fund_adapter(&f, &f.usdc, 1_000);

    let r = f.client.try_execute(
        &f.caller,
        &Action::Supply,
        &f.usdc,
        &1_000,
        &f.user,
        &1_000,
        &params(&f.vault),
    );
    assert_eq!(r, Err(Ok(AdapterError::SlippageExceeded)));
}

/// A redeem returns the underlying, straight to the user. The caller moved the
/// shares to the adapter first, which is why the adapter is `owner`.
#[test]
fn a_redeem_returns_the_underlying_to_the_user() {
    let f = setup(10_000);
    MockSep56VaultClient::new(&f.env, &f.vault).seed_shares(&f.adapter, &400);

    let out = f.client.execute(
        &f.caller,
        &Action::Withdraw,
        &f.vault, // token_in IS the vault: it is its own share token
        &400,
        &f.user,
        &400,
        &params(&f.vault),
    );

    assert_eq!(out.kind, ValueKind::Token);
    assert_eq!(out.token_out, f.usdc);
    assert_eq!(balance(&f.env, &f.usdc, &f.user), 400);
    assert_eq!(shares(&f, &f.adapter), 0, "no shares left behind");
    assert_eq!(balance(&f.env, &f.usdc, &f.adapter), 0);
}

#[test]
fn a_redeem_enforces_min_out_against_the_underlying_returned() {
    let f = setup(5_000);
    MockSep56VaultClient::new(&f.env, &f.vault).seed_shares(&f.adapter, &400);

    let r = f.client.try_execute(
        &f.caller,
        &Action::Withdraw,
        &f.vault,
        &400,
        &f.user,
        &400,
        &params(&f.vault),
    );
    assert_eq!(r, Err(Ok(AdapterError::SlippageExceeded)));
}

// ------------------------------------------------------------ identity checks

/// The vault is the authority on what it holds. A caller naming the wrong
/// underlying is refused rather than discovering the mistake at redemption.
#[test]
fn depositing_an_asset_the_vault_does_not_hold_is_refused() {
    let f = setup(10_000);
    let eurc = register_token(&f.env, &f.admin);
    fund_adapter(&f, &eurc, 1_000);

    let r = f.client.try_execute(
        &f.caller,
        &Action::Supply,
        &eurc, // not what query_asset() answers
        &1_000,
        &f.user,
        &1,
        &params(&f.vault),
    );
    assert_eq!(r, Err(Ok(AdapterError::WrongParams)));
}

/// A SEP-56 vault *is* its share token, so any other address named as the
/// redeem input is a second, forgeable name for one the adapter already knows.
#[test]
fn redeeming_with_a_share_token_that_is_not_the_vault_is_refused() {
    let f = setup(10_000);
    let impostor = register_token(&f.env, &f.admin);
    MockSep56VaultClient::new(&f.env, &f.vault).seed_shares(&f.adapter, &400);

    let r = f.client.try_execute(
        &f.caller,
        &Action::Withdraw,
        &impostor,
        &400,
        &f.user,
        &1,
        &params(&f.vault),
    );
    assert_eq!(r, Err(Ok(AdapterError::WrongParams)));
}

// ------------------------------------------------------------------ rejection

/// Conforming to an open standard is not a trust credential. Anyone can deploy
/// something that answers to SEP-56, so the allowlist is what makes "any SEP-56
/// vault" safe.
#[test]
fn an_unlisted_or_revoked_vault_is_refused() {
    let f = setup(10_000);
    fund_adapter(&f, &f.usdc, 1_000);

    let rogue = f.env.register(MockSep56Vault, ());
    MockSep56VaultClient::new(&f.env, &rogue).init(&f.usdc, &10_000);
    let unlisted = f.client.try_execute(
        &f.caller,
        &Action::Supply,
        &f.usdc,
        &1_000,
        &f.user,
        &1,
        &params(&rogue),
    );
    assert_eq!(unlisted, Err(Ok(AdapterError::VenueNotAllowed)));

    f.client.revoke_vault(&f.vault);
    let revoked = f.client.try_execute(
        &f.caller,
        &Action::Supply,
        &f.usdc,
        &1_000,
        &f.user,
        &1,
        &params(&f.vault),
    );
    assert_eq!(revoked, Err(Ok(AdapterError::VenueNotAllowed)));
}

#[test]
fn an_unauthorized_caller_is_refused() {
    let f = setup(10_000);
    let stranger = Address::generate(&f.env);
    let r = f.client.try_execute(
        &stranger,
        &Action::Supply,
        &f.usdc,
        &1_000,
        &f.user,
        &1,
        &params(&f.vault),
    );
    assert_eq!(r, Err(Ok(AdapterError::UnauthorizedCaller)));
}

#[test]
fn the_wrong_params_variant_is_refused() {
    let f = setup(10_000);
    let r = f.client.try_execute(
        &f.caller,
        &Action::Supply,
        &f.usdc,
        &1_000,
        &f.user,
        &1,
        &AdapterParams::None,
    );
    assert_eq!(r, Err(Ok(AdapterError::WrongParams)));
}

#[test]
fn an_unsupported_action_is_refused() {
    let f = setup(10_000);
    let r = f.client.try_execute(
        &f.caller,
        &Action::Borrow,
        &f.usdc,
        &1_000,
        &f.user,
        &1,
        &params(&f.vault),
    );
    assert_eq!(r, Err(Ok(AdapterError::UnsupportedAction)));
}

#[test]
fn a_non_positive_amount_is_refused() {
    let f = setup(10_000);
    let r = f.client.try_execute(
        &f.caller,
        &Action::Supply,
        &f.usdc,
        &0,
        &f.user,
        &1,
        &params(&f.vault),
    );
    assert_eq!(r, Err(Ok(AdapterError::AmountConversion)));
}

#[test]
fn a_vault_issuing_nothing_is_refused() {
    let f = setup(0); // issues no shares at all
    fund_adapter(&f, &f.usdc, 1_000);

    let r = f.client.try_execute(
        &f.caller,
        &Action::Supply,
        &f.usdc,
        &1_000,
        &f.user,
        &0,
        &params(&f.vault),
    );
    assert_eq!(r, Err(Ok(AdapterError::ZeroOutput)));
}

#[test]
fn a_failing_vault_takes_nothing_with_it() {
    let f = setup(10_000);
    fund_adapter(&f, &f.usdc, 1_000);
    MockSep56VaultClient::new(&f.env, &f.vault).set_failing(&true);

    let r = f.client.try_execute(
        &f.caller,
        &Action::Supply,
        &f.usdc,
        &1_000,
        &f.user,
        &1,
        &params(&f.vault),
    );
    assert!(r.is_err());
    assert_eq!(shares(&f, &f.user), 0);
}

/// Shares belong to whoever deposited, never pooled in the adapter.
#[test]
fn shares_are_per_user_not_pooled() {
    let f = setup(10_000);
    let other = Address::generate(&f.env);

    fund_adapter(&f, &f.usdc, 1_000);
    f.client.execute(
        &f.caller,
        &Action::Supply,
        &f.usdc,
        &1_000,
        &f.user,
        &1_000,
        &params(&f.vault),
    );

    fund_adapter(&f, &f.usdc, 250);
    f.client.execute(
        &f.caller,
        &Action::Supply,
        &f.usdc,
        &250,
        &other,
        &250,
        &params(&f.vault),
    );

    assert_eq!(shares(&f, &f.user), 1_000);
    assert_eq!(shares(&f, &other), 250);
    assert_eq!(shares(&f, &f.adapter), 0);
}

#[test]
fn double_initialize_is_refused() {
    let f = setup(10_000);
    let r = f.client.try_initialize(&f.admin, &f.caller);
    assert_eq!(r, Err(Ok(AdapterError::AlreadyInitialized)));
}

#[test]
fn the_authorized_caller_and_vault_list_are_readable() {
    let f = setup(10_000);
    assert_eq!(f.client.authorized_caller(), f.caller);
    assert!(f.client.vaults().contains(f.vault.clone()));
}

/// The owner is readable off the chain, not merely stored.
///
/// `scripts/verify_deployment.sh` checks that every deployed adapter is
/// administered by the key the manifest names. Until Phase 11's first real
/// deployment there was no `owner()` view to check it with: the value went in
/// through `initialize` and nothing could read it back, so the one check that
/// would catch an adapter initialized by the wrong key was the one check that
/// could not be made. This test fails to compile if that accessor is removed.
#[test]
fn the_owner_is_readable_for_deployment_verification() {
    let f = setup(10_000);
    assert_eq!(f.client.owner(), f.owner);
}
