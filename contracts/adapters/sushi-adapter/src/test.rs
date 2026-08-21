extern crate std;

use fort_interfaces::{
    Action, AdapterError, AdapterParams, AuthClass, Outcome, SushiParams, ValueKind,
};
use fort_testkit::{
    balance, mint, register_token, MockSushiFactory, MockSushiFactoryClient, MockSushiPool,
    MockSushiPoolClient,
};
use soroban_sdk::testutils::Address as _;
use soroban_sdk::{vec, Address, Env, Symbol, U256};

use crate::{SushiAdapter, SushiAdapterClient};

/// The USDC/XLM tier that exists on mainnet (RESEARCH.md §11.1).
const FEE: u32 = 500;

struct F {
    env: Env,
    owner: Address,
    client: SushiAdapterClient<'static>,
    adapter: Address,
    factory: Address,
    factory_client: MockSushiFactoryClient<'static>,
    pool: Address,
    pool_client: MockSushiPoolClient<'static>,
    caller: Address,
    user: Address,
    usdc: Address,
    xlm: Address,
}

fn setup(rate_bps: u32) -> F {
    let env = Env::default();
    env.mock_all_auths_allowing_non_root_auth();

    let owner = Address::generate(&env);
    let caller = Address::generate(&env);
    let user = Address::generate(&env);

    let pool = env.register(MockSushiPool, ());
    // The pool mints the output token, so it administers both.
    let usdc = register_token(&env, &pool);
    let xlm = register_token(&env, &pool);

    let pool_client = MockSushiPoolClient::new(&env, &pool);
    pool_client.init(&usdc, &xlm, &FEE, &rate_bps);

    let factory = env.register(MockSushiFactory, ());
    let factory_client = MockSushiFactoryClient::new(&env, &factory);
    factory_client.register(&usdc, &xlm, &FEE, &pool);

    let adapter = env.register(SushiAdapter, ());
    let client = SushiAdapterClient::new(&env, &adapter);
    client.initialize(&owner, &caller);
    client.allow_factory(&factory);

    F {
        env,
        owner,
        client,
        adapter,
        factory,
        factory_client,
        pool,
        pool_client,
        caller,
        user,
        usdc,
        xlm,
    }
}

fn limit(f: &F) -> U256 {
    // Any non-zero bound. The adapter does not interpret it; the pool does.
    U256::from_u32(&f.env, 79_228_162)
}

fn params(f: &F, token_out: &Address, fee: u32) -> AdapterParams {
    AdapterParams::Sushi(SushiParams {
        factory: f.factory.clone(),
        token_out: token_out.clone(),
        fee,
        sqrt_price_limit_x96: limit(f),
    })
}

/// The caller has already transferred the input, as the interface requires.
fn fund_adapter(f: &F, amount: i128) {
    mint(&f.env, &f.usdc, &f.adapter, amount);
}

fn swap(f: &F, amount: i128, min_out: i128) -> Outcome {
    f.client.execute(
        &f.caller,
        &Action::Swap,
        &f.usdc,
        &amount,
        &f.user,
        &min_out,
        &params(f, &f.xlm, FEE),
    )
}

#[test]
fn version_is_one() {
    let f = setup(10_000);
    assert_eq!(f.client.version(), 1);
}

#[test]
fn caps_declare_direct_receiver_and_swap_only() {
    let f = setup(10_000);
    let caps = f.client.caps();
    // `recipient` is a parameter distinct from `sender`.
    assert_eq!(caps.auth_class, AuthClass::DirectReceiver);
    assert_eq!(caps.actions, vec![&f.env, Action::Swap]);
}

#[test]
fn a_swap_delivers_straight_to_the_beneficiary() {
    let f = setup(10_000);
    fund_adapter(&f, 1_000);

    let outcome = swap(&f, 1_000, 1_000);

    assert_eq!(outcome.kind, ValueKind::Token);
    assert_eq!(outcome.token_out, f.xlm);
    assert_eq!(outcome.amount_out, 1_000);

    assert_eq!(balance(&f.env, &f.xlm, &f.user), 1_000);
    // Class A: the output never passed through this contract.
    assert_eq!(balance(&f.env, &f.xlm, &f.adapter), 0);
    assert_eq!(balance(&f.env, &f.usdc, &f.adapter), 0);
}

#[test]
fn the_adapter_is_the_only_thing_bounding_the_trade() {
    // Sushi's `swap` has no `min_out`. The pool will happily return 60% and say
    // nothing; the balance delta is what catches it.
    let f = setup(6_000);
    fund_adapter(&f, 1_000);

    let err = f
        .client
        .try_execute(
            &f.caller,
            &Action::Swap,
            &f.usdc,
            &1_000,
            &f.user,
            &1_000,
            &params(&f, &f.xlm, FEE),
        )
        .err()
        .unwrap()
        .unwrap();
    assert_eq!(err, AdapterError::SlippageExceeded);
    assert_eq!(balance(&f.env, &f.xlm, &f.user), 0);
}

#[test]
fn a_worse_price_within_the_floor_still_settles() {
    let f = setup(9_000);
    fund_adapter(&f, 1_000);

    let outcome = swap(&f, 1_000, 900);
    assert_eq!(outcome.amount_out, 900);
    assert_eq!(balance(&f.env, &f.xlm, &f.user), 900);
}

#[test]
fn the_direction_is_read_from_the_pool_not_from_the_caller() {
    // Swapping the other way round must work without the caller saying so, and
    // must move the other token.
    let f = setup(10_000);
    mint(&f.env, &f.xlm, &f.adapter, 500);

    let outcome = f.client.execute(
        &f.caller,
        &Action::Swap,
        &f.xlm,
        &500,
        &f.user,
        &500,
        &params(&f, &f.usdc, FEE),
    );

    assert_eq!(outcome.token_out, f.usdc);
    assert_eq!(balance(&f.env, &f.usdc, &f.user), 500);
    assert_eq!(balance(&f.env, &f.xlm, &f.adapter), 0);
}

#[test]
fn a_pool_that_does_not_trade_the_pair_is_refused() {
    // The factory answers, but with a pool whose token0/token1 disagree.
    let f = setup(10_000);
    let stranger = register_token(&f.env, &f.pool);
    f.factory_client.register(&f.usdc, &stranger, &FEE, &f.pool);
    mint(&f.env, &f.usdc, &f.adapter, 1_000);

    let err = f
        .client
        .try_execute(
            &f.caller,
            &Action::Swap,
            &f.usdc,
            &1_000,
            &f.user,
            &1,
            &params(&f, &stranger, FEE),
        )
        .err()
        .unwrap()
        .unwrap();
    assert_eq!(err, AdapterError::VenueNotAllowed);
}

#[test]
fn an_unknown_fee_tier_is_refused() {
    // `get_pool` returns `Option`, and the 100 and 10000 tiers really are absent
    // for USDC/XLM on mainnet.
    let f = setup(10_000);
    fund_adapter(&f, 1_000);

    let err = f
        .client
        .try_execute(
            &f.caller,
            &Action::Swap,
            &f.usdc,
            &1_000,
            &f.user,
            &1,
            &params(&f, &f.xlm, 10_000),
        )
        .err()
        .unwrap()
        .unwrap();
    assert_eq!(err, AdapterError::VenueNotAllowed);
}

#[test]
fn an_unlisted_factory_is_refused() {
    let f = setup(10_000);
    fund_adapter(&f, 1_000);

    let err = f
        .client
        .try_execute(
            &f.caller,
            &Action::Swap,
            &f.usdc,
            &1_000,
            &f.user,
            &1,
            &AdapterParams::Sushi(SushiParams {
                factory: Address::generate(&f.env),
                token_out: f.xlm.clone(),
                fee: FEE,
                sqrt_price_limit_x96: limit(&f),
            }),
        )
        .err()
        .unwrap()
        .unwrap();
    assert_eq!(err, AdapterError::VenueNotAllowed);
}

#[test]
fn the_factory_allowlist_pins_the_entry_point() {
    // I5, two-level. A factory also exposes create_pool, set_default_router,
    // set_protocol_fee, upgrade_pool and disable_upgrades_permanently.
    let f = setup(10_000);
    assert!(f.client.factory_allowed(&f.factory));

    f.client.revoke_factory(&f.factory);
    assert!(!f.client.factory_allowed(&f.factory));

    fund_adapter(&f, 1_000);
    assert!(f
        .client
        .try_execute(
            &f.caller,
            &Action::Swap,
            &f.usdc,
            &1_000,
            &f.user,
            &1,
            &params(&f, &f.xlm, FEE),
        )
        .is_err());
}

#[test]
fn a_zero_price_limit_is_rejected_by_the_venue() {
    // The adapter passes the bound through; the pool is what knows a zero limit
    // is not a legal v3 bound. The test pins that the adapter does not silently
    // substitute one.
    let f = setup(10_000);
    fund_adapter(&f, 1_000);

    assert!(f
        .client
        .try_execute(
            &f.caller,
            &Action::Swap,
            &f.usdc,
            &1_000,
            &f.user,
            &1,
            &AdapterParams::Sushi(SushiParams {
                factory: f.factory.clone(),
                token_out: f.xlm.clone(),
                fee: FEE,
                sqrt_price_limit_x96: U256::from_u32(&f.env, 0),
            }),
        )
        .is_err());
}

#[test]
fn swapping_a_token_for_itself_is_refused() {
    let f = setup(10_000);
    fund_adapter(&f, 1_000);

    let err = f
        .client
        .try_execute(
            &f.caller,
            &Action::Swap,
            &f.usdc,
            &1_000,
            &f.user,
            &1,
            &params(&f, &f.usdc, FEE),
        )
        .err()
        .unwrap()
        .unwrap();
    assert_eq!(err, AdapterError::WrongParams);
}

#[test]
fn a_failing_pool_reverts_the_whole_call() {
    let f = setup(10_000);
    fund_adapter(&f, 1_000);
    f.pool_client.set_failing(&true);

    assert!(f
        .client
        .try_execute(
            &f.caller,
            &Action::Swap,
            &f.usdc,
            &1_000,
            &f.user,
            &1,
            &params(&f, &f.xlm, FEE),
        )
        .is_err());
    // I3. The input is still where it was.
    assert_eq!(balance(&f.env, &f.usdc, &f.adapter), 1_000);
    assert_eq!(balance(&f.env, &f.xlm, &f.user), 0);
}

#[test]
fn an_unauthorized_caller_is_refused() {
    let f = setup(10_000);
    fund_adapter(&f, 1_000);
    let stranger = Address::generate(&f.env);

    let err = f
        .client
        .try_execute(
            &stranger,
            &Action::Swap,
            &f.usdc,
            &1_000,
            &f.user,
            &1,
            &params(&f, &f.xlm, FEE),
        )
        .err()
        .unwrap()
        .unwrap();
    assert_eq!(err, AdapterError::UnauthorizedCaller);
}

#[test]
fn an_unsupported_action_is_refused() {
    let f = setup(10_000);
    let err = f
        .client
        .try_execute(
            &f.caller,
            &Action::AddLiquidity,
            &f.usdc,
            &1_000,
            &f.user,
            &1,
            &params(&f, &f.xlm, FEE),
        )
        .err()
        .unwrap()
        .unwrap();
    assert_eq!(err, AdapterError::UnsupportedAction);
}

#[test]
fn the_wrong_params_variant_is_refused() {
    let f = setup(10_000);
    let err = f
        .client
        .try_execute(
            &f.caller,
            &Action::Swap,
            &f.usdc,
            &1_000,
            &f.user,
            &1,
            &AdapterParams::None,
        )
        .err()
        .unwrap()
        .unwrap();
    assert_eq!(err, AdapterError::WrongParams);
}

#[test]
fn a_non_positive_amount_is_refused() {
    let f = setup(10_000);
    let err = f
        .client
        .try_execute(
            &f.caller,
            &Action::Swap,
            &f.usdc,
            &0,
            &f.user,
            &1,
            &params(&f, &f.xlm, FEE),
        )
        .err()
        .unwrap()
        .unwrap();
    assert_eq!(err, AdapterError::AmountConversion);
}

#[test]
fn double_initialize_is_refused() {
    let f = setup(10_000);
    let other = Address::generate(&f.env);
    assert!(f.client.try_initialize(&other, &other).is_err());
}

#[test]
fn the_entry_point_symbol_is_get_pool() {
    let f = setup(10_000);
    assert_eq!(
        crate::factory_entry_point(&f.env),
        Symbol::new(&f.env, "get_pool")
    );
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
