extern crate std;

use fort_interfaces::{Action, AdapterError, AdapterParams, AuthClass, PoolParams, ValueKind};
use fort_testkit::{balance, mint, register_token, MockBlendPool, MockBlendPoolClient};
use soroban_sdk::testutils::Address as _;
use soroban_sdk::{vec, Address, Env};

use crate::{BlendSupplyAdapter, BlendSupplyAdapterClient};

struct F {
    env: Env,
    owner: Address,
    adapter: Address,
    client: BlendSupplyAdapterClient<'static>,
    pool: Address,
    vault: Address,
    user: Address,
    usdc: Address,
    admin: Address,
}

fn setup(rate_bps: u32) -> F {
    let env = Env::default();
    env.mock_all_auths_allowing_non_root_auth();

    let admin = Address::generate(&env);
    let owner = Address::generate(&env);
    let vault = Address::generate(&env);
    let user = Address::generate(&env);
    let usdc = register_token(&env, &admin);

    let pool = env.register(MockBlendPool, ());
    MockBlendPoolClient::new(&env, &pool).init(&rate_bps);

    let adapter = env.register(BlendSupplyAdapter, ());
    let client = BlendSupplyAdapterClient::new(&env, &adapter);
    client.initialize(&owner, &vault);
    client.allow_pool(&pool);

    F {
        env,
        owner,
        adapter,
        client,
        pool,
        vault,
        user,
        usdc,
        admin,
    }
}

fn params(pool: &Address) -> AdapterParams {
    AdapterParams::BlendSupply(PoolParams { pool: pool.clone() })
}

/// The adapter holds the input, as the vault would have transferred it.
fn fund_adapter(f: &F, amount: i128) {
    mint(&f.env, &f.usdc, &f.adapter, amount);
}

#[test]
fn caps_declare_direct_receiver() {
    let f = setup(10_000);
    let caps = f.client.caps();
    assert_eq!(caps.auth_class, AuthClass::DirectReceiver);
    assert!(caps.actions.contains(Action::Supply));
    assert!(caps.actions.contains(Action::Withdraw));
}

/// The happy path, and the one that proves `authorize_as_current_contract`
/// works: the pool pulls tokens from the adapter, which only succeeds because
/// the adapter authorized that sub-invocation.
#[test]
fn supply_credits_the_users_position_and_keeps_nothing() {
    let f = setup(10_000);
    fund_adapter(&f, 1_000);

    let out = f.client.execute(
        &f.vault,
        &Action::Supply,
        &f.usdc,
        &1_000,
        &f.user,
        &1_000,
        &params(&f.pool),
    );

    assert_eq!(out.amount_out, 1_000);
    // Reported as a position, so a caller knows not to look for a token — and
    // knows this number is the adapter's measurement, not its own (ADR-023).
    assert_eq!(out.kind, ValueKind::Position);
    // The position belongs to the user, not the adapter (ADR-004).
    let pos = MockBlendPoolClient::new(&f.env, &f.pool).get_positions(&f.user);
    assert_eq!(pos.supply.get(f.usdc.clone()).unwrap_or(0), 1_000);
    assert_eq!(
        MockBlendPoolClient::new(&f.env, &f.pool)
            .get_positions(&f.adapter)
            .supply
            .get(f.usdc.clone())
            .unwrap_or(0),
        0,
        "the adapter must never own the position"
    );
    // Residual assertion.
    assert_eq!(balance(&f.env, &f.usdc, &f.adapter), 0);
}

/// A supply produces no token, so `min_out` is measured against the position
/// delta. An under-delivering pool must still be caught.
#[test]
fn supply_enforces_min_out_against_the_position_delta() {
    let f = setup(5_000); // credits half
    fund_adapter(&f, 1_000);

    let r = f.client.try_execute(
        &f.vault,
        &Action::Supply,
        &f.usdc,
        &1_000,
        &f.user,
        &1_000,
        &params(&f.pool),
    );
    assert_eq!(r, Err(Ok(AdapterError::SlippageExceeded)));
}

#[test]
fn withdraw_pays_the_user_directly() {
    let f = setup(10_000);
    fund_adapter(&f, 1_000);
    f.client.execute(
        &f.vault,
        &Action::Supply,
        &f.usdc,
        &1_000,
        &f.user,
        &0,
        &params(&f.pool),
    );

    let out = f.client.execute(
        &f.vault,
        &Action::Withdraw,
        &f.usdc,
        &400,
        &f.user,
        &400,
        &params(&f.pool),
    );

    assert_eq!(out.amount_out, 400);
    // A withdraw does pay a real token, so this leg is measurable by the caller.
    assert_eq!(out.kind, ValueKind::Token);
    // I2: it went to the user, not through the adapter.
    assert_eq!(balance(&f.env, &f.usdc, &f.user), 400);
    assert_eq!(balance(&f.env, &f.usdc, &f.adapter), 0);
}

#[test]
fn an_unauthorized_caller_is_rejected_with_a_typed_error() {
    let f = setup(10_000);
    fund_adapter(&f, 1_000);
    let attacker = Address::generate(&f.env);

    let r = f.client.try_execute(
        &attacker,
        &Action::Supply,
        &f.usdc,
        &1_000,
        &f.user,
        &0,
        &params(&f.pool),
    );
    assert_eq!(r, Err(Ok(AdapterError::UnauthorizedCaller)));
}

#[test]
fn an_unlisted_pool_is_rejected() {
    let f = setup(10_000);
    fund_adapter(&f, 1_000);
    let rogue = f.env.register(MockBlendPool, ());
    MockBlendPoolClient::new(&f.env, &rogue).init(&10_000);

    let r = f.client.try_execute(
        &f.vault,
        &Action::Supply,
        &f.usdc,
        &1_000,
        &f.user,
        &0,
        &params(&rogue),
    );
    assert_eq!(r, Err(Ok(AdapterError::VenueNotAllowed)));
}

#[test]
fn a_revoked_pool_stops_working() {
    let f = setup(10_000);
    fund_adapter(&f, 1_000);
    f.client.revoke_pool(&f.pool);

    let r = f.client.try_execute(
        &f.vault,
        &Action::Supply,
        &f.usdc,
        &1_000,
        &f.user,
        &0,
        &params(&f.pool),
    );
    assert_eq!(r, Err(Ok(AdapterError::VenueNotAllowed)));
    assert_eq!(f.client.pools().len(), 0);
}

#[test]
fn the_wrong_params_variant_is_rejected() {
    let f = setup(10_000);
    fund_adapter(&f, 1_000);

    let r = f.client.try_execute(
        &f.vault,
        &Action::Supply,
        &f.usdc,
        &1_000,
        &f.user,
        &0,
        &AdapterParams::None,
    );
    assert_eq!(r, Err(Ok(AdapterError::WrongParams)));
}

#[test]
fn an_unsupported_action_is_rejected() {
    let f = setup(10_000);
    fund_adapter(&f, 1_000);

    let r = f.client.try_execute(
        &f.vault,
        &Action::Borrow,
        &f.usdc,
        &1_000,
        &f.user,
        &0,
        &params(&f.pool),
    );
    assert_eq!(r, Err(Ok(AdapterError::UnsupportedAction)));
}

#[test]
fn a_non_positive_amount_is_rejected() {
    let f = setup(10_000);
    for bad in [0i128, -1] {
        let r = f.client.try_execute(
            &f.vault,
            &Action::Supply,
            &f.usdc,
            &bad,
            &f.user,
            &0,
            &params(&f.pool),
        );
        assert_eq!(r, Err(Ok(AdapterError::AmountConversion)));
    }
}

#[test]
fn a_pool_crediting_nothing_is_rejected() {
    let f = setup(0); // credits zero
    fund_adapter(&f, 1_000);

    let r = f.client.try_execute(
        &f.vault,
        &Action::Supply,
        &f.usdc,
        &1_000,
        &f.user,
        &0,
        &params(&f.pool),
    );
    assert_eq!(r, Err(Ok(AdapterError::ZeroOutput)));
}

#[test]
fn a_failing_pool_reverts_the_call() {
    let f = setup(10_000);
    fund_adapter(&f, 1_000);
    MockBlendPoolClient::new(&f.env, &f.pool).set_failing(&true);

    let r = f.client.try_execute(
        &f.vault,
        &Action::Supply,
        &f.usdc,
        &1_000,
        &f.user,
        &0,
        &params(&f.pool),
    );
    assert!(r.is_err());
}

#[test]
fn initialize_cannot_run_twice() {
    let f = setup(10_000);
    let other = Address::generate(&f.env);
    assert_eq!(
        f.client.try_initialize(&other, &other),
        Err(Ok(AdapterError::AlreadyInitialized))
    );
}

#[test]
fn the_authorized_caller_is_the_configured_vault() {
    let f = setup(10_000);
    assert_eq!(f.client.authorized_caller(), f.vault);
}

/// Two users supplying through the same adapter keep separate positions. This is
/// what ADR-004 is protecting: if the adapter were `from`, both would land in
/// one pooled position.
#[test]
fn positions_are_per_user_not_pooled() {
    let f = setup(10_000);
    let other = Address::generate(&f.env);
    let _ = f.admin;

    fund_adapter(&f, 600);
    f.client.execute(
        &f.vault,
        &Action::Supply,
        &f.usdc,
        &600,
        &f.user,
        &0,
        &params(&f.pool),
    );
    fund_adapter(&f, 400);
    f.client.execute(
        &f.vault,
        &Action::Supply,
        &f.usdc,
        &400,
        &other,
        &0,
        &params(&f.pool),
    );

    let c = MockBlendPoolClient::new(&f.env, &f.pool);
    assert_eq!(
        c.get_positions(&f.user)
            .supply
            .get(f.usdc.clone())
            .unwrap_or(0),
        600
    );
    assert_eq!(
        c.get_positions(&other)
            .supply
            .get(f.usdc.clone())
            .unwrap_or(0),
        400
    );
    assert_eq!(balance(&f.env, &f.usdc, &f.adapter), 0);
}

#[test]
fn venue_allowlist_survives_multiple_pools() {
    let f = setup(10_000);
    let second = f.env.register(MockBlendPool, ());
    MockBlendPoolClient::new(&f.env, &second).init(&10_000);
    f.client.allow_pool(&second);
    assert_eq!(f.client.pools().len(), 2);

    f.client.revoke_pool(&f.pool);
    assert_eq!(f.client.pools(), vec![&f.env, second]);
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
