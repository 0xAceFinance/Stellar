extern crate std;

use blend_flash_receiver::{BlendFlashReceiver, BlendFlashReceiverClient};
use fort_interfaces::{
    Action, AdapterError, AdapterParams, AuthClass, BlendFlashParams, FlashConversion, FlashMode,
    FlashSwap, SoroswapParams, ValueKind,
};
use fort_testkit::{
    mint, register_token, MockBlendPool, MockBlendPoolClient, MockSoroswapRouter,
    MockSoroswapRouterClient,
};
use soroban_sdk::testutils::Address as _;
use soroban_sdk::{vec, Address, Env, Symbol};
use soroswap_adapter::{SoroswapAdapter, SoroswapAdapterClient};

use crate::{BlendFlashloanAdapter, BlendFlashloanAdapterClient, MAX_FLASH_BPS};

const FOREVER: u64 = u64::MAX;

#[allow(dead_code)]
struct F {
    env: Env,
    owner: Address,
    client: BlendFlashloanAdapterClient<'static>,
    adapter: Address,
    receiver: Address,
    swap_adapter: Address,
    router: Address,
    pool: Address,
    pool_client: MockBlendPoolClient<'static>,
    caller: Address,
    user: Address,
    usdc: Address,
    xlm: Address,
}

fn setup() -> F {
    let env = Env::default();
    env.mock_all_auths_allowing_non_root_auth();

    let admin = Address::generate(&env);
    let owner = Address::generate(&env);
    // The executor this adapter serves. A plain address: what the adapter
    // enforces is identity.
    let caller = Address::generate(&env);
    let user = Address::generate(&env);
    let pair = Address::generate(&env);

    let usdc = register_token(&env, &admin);
    let xlm = register_token(&env, &admin);

    let pool = env.register(MockBlendPool, ());
    let pool_client = MockBlendPoolClient::new(&env, &pool);
    pool_client.init(&10_000);

    let router = env.register(MockSoroswapRouter, ());
    MockSoroswapRouterClient::new(&env, &router).init(&10_000, &pair);

    let receiver = env.register(BlendFlashReceiver, ());
    let adapter = env.register(BlendFlashloanAdapter, ());

    let swap_adapter = env.register(SoroswapAdapter, ());
    let swap_client = SoroswapAdapterClient::new(&env, &swap_adapter);
    swap_client.initialize(&owner, &receiver);
    swap_client.allow_router(&router);

    let rc = BlendFlashReceiverClient::new(&env, &receiver);
    rc.initialize(&owner, &adapter);
    rc.allow(&pool, &Symbol::new(&env, "flash_loan"));
    rc.allow(&swap_adapter, &Symbol::new(&env, "execute"));

    let client = BlendFlashloanAdapterClient::new(&env, &adapter);
    client.initialize(&owner, &caller, &receiver);
    client.allow_pool(&pool);

    F {
        env,
        owner,
        client,
        adapter,
        receiver,
        swap_adapter,
        router,
        pool,
        pool_client,
        caller,
        user,
        usdc,
        xlm,
    }
}

fn params(f: &F, mode: FlashMode, flash_bps: u32) -> BlendFlashParams {
    let path = match mode {
        FlashMode::Open => vec![&f.env, f.usdc.clone(), f.xlm.clone()],
        FlashMode::Close => vec![&f.env, f.xlm.clone(), f.usdc.clone()],
    };
    BlendFlashParams {
        pool: f.pool.clone(),
        mode,
        debt_asset: f.usdc.clone(),
        collateral_asset: f.xlm.clone(),
        flash_bps,
        swap: FlashConversion::Swap(FlashSwap {
            adapter: f.swap_adapter.clone(),
            params: SoroswapParams {
                router: f.router.clone(),
                path,
                deadline: FOREVER,
            },
        }),
    }
}

/// The caller has already transferred the input, as the interface requires.
fn fund(f: &F, equity: i128) {
    mint(&f.env, &f.usdc, &f.adapter, equity);
    mint(&f.env, &f.usdc, &f.pool, 10_000);
}

fn open(f: &F, equity: i128, min_out: i128, flash_bps: u32) -> fort_interfaces::Outcome {
    f.client.execute(
        &f.caller,
        &Action::FlashLoan,
        &f.usdc,
        &equity,
        &f.user,
        &min_out,
        &AdapterParams::BlendFlash(params(f, FlashMode::Open, flash_bps)),
    )
}

#[test]
fn version_is_one() {
    let f = setup();
    assert_eq!(f.client.version(), 1);
}

#[test]
fn caps_declare_flash_loan_only() {
    let f = setup();
    let caps = f.client.caps();
    assert_eq!(caps.auth_class, AuthClass::DirectReceiver);
    assert_eq!(caps.actions, vec![&f.env, Action::FlashLoan]);
}

#[test]
fn the_receiver_is_configured_at_initialization() {
    let f = setup();
    assert_eq!(f.client.receiver(), f.receiver);
    assert_eq!(f.client.authorized_caller(), f.caller);
}

#[test]
fn double_initialize_is_refused() {
    let f = setup();
    let other = Address::generate(&f.env);
    assert!(f.client.try_initialize(&other, &other, &other).is_err());
}

#[test]
fn an_open_reports_a_collateral_position() {
    let f = setup();
    fund(&f, 1_000);

    // The user grants what settlement will pull.
    soroban_sdk::token::TokenClient::new(&f.env, &f.xlm).approve(
        &f.user,
        &f.pool,
        &2_000,
        &(f.env.ledger().sequence() + 1),
    );

    let outcome = open(&f, 1_000, 2_000, 10_000);
    assert_eq!(outcome.kind, ValueKind::Position);
    assert_eq!(outcome.token_out, f.xlm);
    assert_eq!(outcome.amount_out, 2_000);
}

#[test]
fn an_unauthorized_caller_is_refused() {
    let f = setup();
    fund(&f, 1_000);
    let stranger = Address::generate(&f.env);

    let err = f
        .client
        .try_execute(
            &stranger,
            &Action::FlashLoan,
            &f.usdc,
            &1_000,
            &f.user,
            &2_000,
            &AdapterParams::BlendFlash(params(&f, FlashMode::Open, 10_000)),
        )
        .err()
        .unwrap()
        .unwrap();
    assert_eq!(err, AdapterError::UnauthorizedCaller);
}

#[test]
fn an_unsupported_action_is_refused() {
    let f = setup();
    let err = f
        .client
        .try_execute(
            &f.caller,
            &Action::Swap,
            &f.usdc,
            &1_000,
            &f.user,
            &2_000,
            &AdapterParams::BlendFlash(params(&f, FlashMode::Open, 10_000)),
        )
        .err()
        .unwrap()
        .unwrap();
    assert_eq!(err, AdapterError::UnsupportedAction);
}

#[test]
fn the_wrong_params_variant_is_refused() {
    let f = setup();
    let err = f
        .client
        .try_execute(
            &f.caller,
            &Action::FlashLoan,
            &f.usdc,
            &1_000,
            &f.user,
            &2_000,
            &AdapterParams::None,
        )
        .err()
        .unwrap()
        .unwrap();
    assert_eq!(err, AdapterError::WrongParams);
}

#[test]
fn an_unlisted_pool_is_refused() {
    let f = setup();
    let mut p = params(&f, FlashMode::Open, 10_000);
    p.pool = Address::generate(&f.env);

    let err = f
        .client
        .try_execute(
            &f.caller,
            &Action::FlashLoan,
            &f.usdc,
            &1_000,
            &f.user,
            &2_000,
            &AdapterParams::BlendFlash(p),
        )
        .err()
        .unwrap()
        .unwrap();
    assert_eq!(err, AdapterError::VenueNotAllowed);
}

#[test]
fn a_revoked_pool_stops_working() {
    let f = setup();
    fund(&f, 1_000);
    f.client.revoke_pool(&f.pool);

    assert!(f
        .client
        .try_execute(
            &f.caller,
            &Action::FlashLoan,
            &f.usdc,
            &1_000,
            &f.user,
            &2_000,
            &AdapterParams::BlendFlash(params(&f, FlashMode::Open, 10_000)),
        )
        .is_err());
}

#[test]
fn a_token_in_disagreeing_with_the_debt_asset_is_refused() {
    let f = setup();
    fund(&f, 1_000);

    let err = f
        .client
        .try_execute(
            &f.caller,
            &Action::FlashLoan,
            &f.xlm, // not the debt asset
            &1_000,
            &f.user,
            &2_000,
            &AdapterParams::BlendFlash(params(&f, FlashMode::Open, 10_000)),
        )
        .err()
        .unwrap()
        .unwrap();
    assert_eq!(err, AdapterError::WrongParams);
}

#[test]
fn a_non_positive_min_out_is_refused() {
    let f = setup();
    fund(&f, 1_000);

    let err = f
        .client
        .try_execute(
            &f.caller,
            &Action::FlashLoan,
            &f.usdc,
            &1_000,
            &f.user,
            &0,
            &AdapterParams::BlendFlash(params(&f, FlashMode::Open, 10_000)),
        )
        .err()
        .unwrap()
        .unwrap();
    assert_eq!(err, AdapterError::WrongParams);
}

#[test]
fn leverage_outside_the_cap_is_refused() {
    let f = setup();
    fund(&f, 1_000);

    for bps in [0, MAX_FLASH_BPS + 1] {
        let err = f
            .client
            .try_execute(
                &f.caller,
                &Action::FlashLoan,
                &f.usdc,
                &1_000,
                &f.user,
                &2_000,
                &AdapterParams::BlendFlash(params(&f, FlashMode::Open, bps)),
            )
            .err()
            .unwrap()
            .unwrap();
        assert_eq!(err, AdapterError::WrongParams, "flash_bps {bps}");
    }
}

#[test]
fn a_close_that_is_handed_an_input_is_refused() {
    // `FlashMode::Close` puts nothing in. An amount here means the caller has
    // misunderstood which side pays, and the equity would be stranded.
    let f = setup();
    fund(&f, 1_000);

    let err = f
        .client
        .try_execute(
            &f.caller,
            &Action::FlashLoan,
            &f.usdc,
            &1_000,
            &f.user,
            &1_000,
            &AdapterParams::BlendFlash(params(&f, FlashMode::Close, 0)),
        )
        .err()
        .unwrap()
        .unwrap();
    assert_eq!(err, AdapterError::WrongParams);
}

#[test]
fn closing_an_empty_position_is_refused() {
    let f = setup();

    let err = f
        .client
        .try_execute(
            &f.caller,
            &Action::FlashLoan,
            &f.usdc,
            &0,
            &f.user,
            &1_000,
            &AdapterParams::BlendFlash(params(&f, FlashMode::Close, 0)),
        )
        .err()
        .unwrap()
        .unwrap();
    assert_eq!(err, AdapterError::ZeroOutput);
}

#[test]
fn a_conversion_that_disagrees_with_the_asset_pair_is_refused() {
    let f = setup();
    fund(&f, 1_000);

    // Two different assets, but no conversion declared.
    let mut p = params(&f, FlashMode::Open, 10_000);
    p.swap = FlashConversion::None;
    let err = f
        .client
        .try_execute(
            &f.caller,
            &Action::FlashLoan,
            &f.usdc,
            &1_000,
            &f.user,
            &2_000,
            &AdapterParams::BlendFlash(p),
        )
        .err()
        .unwrap()
        .unwrap();
    assert_eq!(err, AdapterError::WrongParams);

    // One asset, but a conversion declared anyway.
    let mut p = params(&f, FlashMode::Open, 10_000);
    p.collateral_asset = f.usdc.clone();
    let err = f
        .client
        .try_execute(
            &f.caller,
            &Action::FlashLoan,
            &f.usdc,
            &1_000,
            &f.user,
            &2_000,
            &AdapterParams::BlendFlash(p),
        )
        .err()
        .unwrap()
        .unwrap();
    assert_eq!(err, AdapterError::WrongParams);
}

#[test]
fn the_adapter_cannot_be_its_own_receiver() {
    // ADR-026, stated as a test. An adapter configured to call itself back fails
    // the moment it tries — which is the whole reason this contract and
    // `blend-flash-receiver` are two contracts and not one.
    let f = setup();
    let owner = Address::generate(&f.env);
    let self_referential = f.env.register(BlendFlashloanAdapter, ());
    let client = BlendFlashloanAdapterClient::new(&f.env, &self_referential);
    client.initialize(&owner, &f.caller, &self_referential);
    client.allow_pool(&f.pool);

    mint(&f.env, &f.usdc, &self_referential, 1_000);
    mint(&f.env, &f.usdc, &f.pool, 10_000);

    assert!(client
        .try_execute(
            &f.caller,
            &Action::FlashLoan,
            &f.usdc,
            &1_000,
            &f.user,
            &2_000,
            &AdapterParams::BlendFlash(params(&f, FlashMode::Open, 10_000)),
        )
        .is_err());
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
    let f = setup();
    assert_eq!(f.client.owner(), f.owner);
}
