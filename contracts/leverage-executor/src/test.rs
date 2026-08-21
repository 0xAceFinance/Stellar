extern crate std;

use blend_flash_receiver::{BlendFlashReceiver, BlendFlashReceiverClient};
use blend_flashloan_adapter::{BlendFlashloanAdapter, BlendFlashloanAdapterClient};
use fort_interfaces::{BlendFlashParams, FlashConversion, FlashMode, FlashSwap, SoroswapParams};
use fort_testkit::{
    balance, mint, register_token, MockBlendPool, MockBlendPoolClient, MockSoroswapRouter,
    MockSoroswapRouterClient,
};
use soroban_sdk::testutils::{Address as _, Ledger as _};
use soroban_sdk::token::TokenClient;
use soroban_sdk::{vec, Address, Env, Symbol};
use soroswap_adapter::{SoroswapAdapter, SoroswapAdapterClient};

use crate::{LeverageError, LeverageExecutor, LeverageExecutorClient};

const FOREVER: u64 = u64::MAX;

#[allow(dead_code)]
pub struct F {
    pub env: Env,
    pub client: LeverageExecutorClient<'static>,
    pub executor: Address,
    pub pool: Address,
    pub pool_client: MockBlendPoolClient<'static>,
    pub receiver: Address,
    pub adapter: Address,
    pub swap_adapter: Address,
    pub router: Address,
    pub owner: Address,
    pub user: Address,
    pub usdc: Address,
    pub xlm: Address,
}

/// The whole Phase 7 wiring, in the order it has to be built.
///
/// Note the two adapter instances. `base::init_caller` binds an adapter to
/// exactly one caller, so the swap adapter the *receiver* drives is a separate
/// deployment from any an executor drives. That is a consequence of ADR-026
/// option 2, not an accident of the test.
pub fn setup(swap_rate_bps: u32) -> F {
    let env = Env::default();
    env.mock_all_auths_allowing_non_root_auth();

    let admin = Address::generate(&env);
    let owner = Address::generate(&env);
    let user = Address::generate(&env);
    let pair = Address::generate(&env);

    let usdc = register_token(&env, &admin);
    let xlm = register_token(&env, &admin);

    let pool = env.register(MockBlendPool, ());
    let pool_client = MockBlendPoolClient::new(&env, &pool);
    pool_client.init(&10_000);

    let router = env.register(MockSoroswapRouter, ());
    MockSoroswapRouterClient::new(&env, &router).init(&swap_rate_bps, &pair);

    // Registered before the receiver so the receiver can be initialised against
    // the adapter, and the adapter against the receiver, without a cycle: the
    // receiver's address is known once it is registered, and `initialize` runs
    // afterwards.
    let receiver = env.register(BlendFlashReceiver, ());
    let adapter = env.register(BlendFlashloanAdapter, ());
    let executor = env.register(LeverageExecutor, ());

    let swap_adapter = env.register(SoroswapAdapter, ());
    let swap_client = SoroswapAdapterClient::new(&env, &swap_adapter);
    swap_client.initialize(&owner, &receiver);
    swap_client.allow_router(&router);

    let receiver_client = BlendFlashReceiverClient::new(&env, &receiver);
    receiver_client.initialize(&owner, &adapter);
    receiver_client.allow(&pool, &Symbol::new(&env, "flash_loan"));
    receiver_client.allow(&swap_adapter, &Symbol::new(&env, "execute"));

    let adapter_client = BlendFlashloanAdapterClient::new(&env, &adapter);
    adapter_client.initialize(&owner, &executor, &receiver);
    adapter_client.allow_pool(&pool);

    let client = LeverageExecutorClient::new(&env, &executor);
    client.initialize(&owner, &adapter);

    F {
        env,
        client,
        executor,
        pool,
        pool_client,
        receiver,
        adapter,
        swap_adapter,
        router,
        owner,
        user,
        usdc,
        xlm,
    }
}

/// USDC debt, XLM collateral, converted through the router.
pub fn open_params(f: &F, flash_bps: u32) -> BlendFlashParams {
    BlendFlashParams {
        pool: f.pool.clone(),
        mode: FlashMode::Open,
        debt_asset: f.usdc.clone(),
        collateral_asset: f.xlm.clone(),
        flash_bps,
        swap: FlashConversion::Swap(FlashSwap {
            adapter: f.swap_adapter.clone(),
            params: SoroswapParams {
                router: f.router.clone(),
                path: vec![&f.env, f.usdc.clone(), f.xlm.clone()],
                deadline: FOREVER,
            },
        }),
    }
}

pub fn fund(f: &F, equity: i128, pool_liquidity: i128) {
    mint(&f.env, &f.usdc, &f.user, equity);
    mint(&f.env, &f.usdc, &f.pool, pool_liquidity);
}

#[test]
fn version_is_one() {
    let f = setup(10_000);
    assert_eq!(f.client.version(), 1);
}

#[test]
fn one_call_opens_a_leveraged_position() {
    let f = setup(10_000);
    fund(&f, 1_000, 10_000);

    // 1× equity flashed, so the position is 2× equity against 1× debt.
    let credited = f
        .client
        .open(&f.user, &open_params(&f, 10_000), &1_000, &2_000, &FOREVER);

    assert_eq!(credited, 2_000);

    let p = f.pool_client.get_positions(&f.user);
    assert_eq!(p.collateral.get(f.xlm.clone()).unwrap_or(0), 2_000);
    // The flash borrow was never repaid. It *is* the debt — which is the whole
    // reason this is one call rather than a loop.
    assert_eq!(p.liabilities.get(f.usdc.clone()).unwrap_or(0), 1_000);

    // The user put in equity and holds neither leg afterwards.
    assert_eq!(balance(&f.env, &f.usdc, &f.user), 0);
    assert_eq!(balance(&f.env, &f.xlm, &f.user), 0);
}

#[test]
fn nothing_is_left_in_any_intermediate_contract() {
    // I1, across all four contracts the flow touches.
    let f = setup(10_000);
    fund(&f, 1_000, 10_000);
    f.client
        .open(&f.user, &open_params(&f, 10_000), &1_000, &2_000, &FOREVER);

    for holder in [&f.executor, &f.adapter, &f.receiver, &f.swap_adapter] {
        assert_eq!(balance(&f.env, &f.usdc, holder), 0);
        assert_eq!(balance(&f.env, &f.xlm, holder), 0);
    }
}

#[test]
fn the_settlement_allowance_does_not_survive_the_call() {
    // Invariant I7. An `expiration_ledger` alone would leave the allowance live
    // for every other transaction in the same ledger; this clears it outright.
    let f = setup(10_000);
    fund(&f, 1_000, 10_000);
    f.client
        .open(&f.user, &open_params(&f, 10_000), &1_000, &2_000, &FOREVER);

    assert_eq!(
        TokenClient::new(&f.env, &f.xlm).allowance(&f.user, &f.pool),
        0
    );
}

#[test]
fn conversion_surplus_stays_with_the_user() {
    // The request list is built before the callback, so the collateral leg can
    // only name the floor. Anything above it must reach the user rather than be
    // absorbed.
    let f = setup(12_000); // 20% better than quoted
    fund(&f, 1_000, 10_000);

    f.client
        .open(&f.user, &open_params(&f, 10_000), &1_000, &2_000, &FOREVER);

    // 2_000 in produced 2_400 out; 2_000 was supplied as collateral.
    assert_eq!(balance(&f.env, &f.xlm, &f.user), 400);
    let p = f.pool_client.get_positions(&f.user);
    assert_eq!(p.collateral.get(f.xlm.clone()).unwrap_or(0), 2_000);
}

#[test]
fn a_conversion_below_the_floor_reverts_the_whole_open() {
    let f = setup(8_000); // 20% worse than quoted
    fund(&f, 1_000, 10_000);

    let res = f
        .client
        .try_open(&f.user, &open_params(&f, 10_000), &1_000, &2_000, &FOREVER);
    assert!(res.is_err());

    // I3. Nothing partial survives: no position, and the equity is still the
    // user's.
    let p = f.pool_client.get_positions(&f.user);
    assert_eq!(p.collateral.get(f.xlm.clone()).unwrap_or(0), 0);
    assert_eq!(balance(&f.env, &f.usdc, &f.user), 1_000);
}

#[test]
fn an_over_leveraged_open_is_refused_by_the_pool() {
    // The health check is the real constraint on leverage, and it lives in the
    // pool. 3× equity flashed against 4× collateral is 75% LTV; the mock's
    // ceiling is 90%, so this passes — 3× against a *falling* conversion does
    // not.
    let f = setup(5_000);
    fund(&f, 1_000, 10_000);

    let res = f
        .client
        .try_open(&f.user, &open_params(&f, 30_000), &1_000, &2_000, &FOREVER);
    assert!(res.is_err());
}

#[test]
fn leverage_above_the_cap_is_refused_before_anything_moves() {
    let f = setup(10_000);
    fund(&f, 1_000, 10_000);

    let res = f.client.try_open(
        &f.user,
        &open_params(&f, blend_flashloan_adapter::MAX_FLASH_BPS + 1),
        &1_000,
        &2_000,
        &FOREVER,
    );
    assert!(res.is_err());
    assert_eq!(balance(&f.env, &f.usdc, &f.user), 1_000);
}

#[test]
fn a_close_is_refused_here() {
    let f = setup(10_000);
    fund(&f, 1_000, 10_000);

    let mut params = open_params(&f, 10_000);
    params.mode = FlashMode::Close;

    let err = f
        .client
        .try_open(&f.user, &params, &1_000, &2_000, &FOREVER)
        .err()
        .unwrap()
        .unwrap();
    assert_eq!(err, LeverageError::WrongMode);
}

#[test]
fn non_positive_amounts_are_refused() {
    let f = setup(10_000);
    fund(&f, 1_000, 10_000);

    let p = open_params(&f, 10_000);
    assert_eq!(
        f.client
            .try_open(&f.user, &p, &0, &2_000, &FOREVER)
            .err()
            .unwrap()
            .unwrap(),
        LeverageError::NonPositiveAmount
    );
    assert_eq!(
        f.client
            .try_open(&f.user, &p, &1_000, &0, &FOREVER)
            .err()
            .unwrap()
            .unwrap(),
        LeverageError::NonPositiveAmount
    );
}

#[test]
fn an_expired_deadline_is_refused() {
    let f = setup(10_000);
    fund(&f, 1_000, 10_000);
    f.env.ledger().set_timestamp(1_000);

    let err = f
        .client
        .try_open(&f.user, &open_params(&f, 10_000), &1_000, &2_000, &999)
        .err()
        .unwrap()
        .unwrap();
    assert_eq!(err, LeverageError::DeadlinePassed);
}

#[test]
fn a_paused_executor_opens_nothing() {
    let f = setup(10_000);
    fund(&f, 1_000, 10_000);
    f.client.pause();

    let err = f
        .client
        .try_open(&f.user, &open_params(&f, 10_000), &1_000, &2_000, &FOREVER)
        .err()
        .unwrap()
        .unwrap();
    assert_eq!(err, LeverageError::Paused);

    f.client.unpause();
    f.client
        .open(&f.user, &open_params(&f, 10_000), &1_000, &2_000, &FOREVER);
}

#[test]
fn an_unlisted_pool_is_refused() {
    let f = setup(10_000);
    fund(&f, 1_000, 10_000);

    let mut params = open_params(&f, 10_000);
    params.pool = Address::generate(&f.env);

    assert!(f
        .client
        .try_open(&f.user, &params, &1_000, &2_000, &FOREVER)
        .is_err());
}

#[test]
fn a_missing_conversion_between_two_assets_is_refused() {
    // The pair and the plan have to agree. A caller cannot ask for a conversion
    // that cannot be needed, or skip one that is.
    let f = setup(10_000);
    fund(&f, 1_000, 10_000);

    let mut params = open_params(&f, 10_000);
    params.swap = FlashConversion::None;

    assert!(f
        .client
        .try_open(&f.user, &params, &1_000, &2_000, &FOREVER)
        .is_err());
}

#[test]
fn the_adapter_refuses_a_caller_that_is_not_the_executor() {
    // The adapter serves exactly one caller. Reaching it directly skips the
    // allowance the settlement needs, so the check is not cosmetic.
    let f = setup(10_000);
    fund(&f, 1_000, 10_000);

    let stranger = Address::generate(&f.env);
    let adapter_client = BlendFlashloanAdapterClient::new(&f.env, &f.adapter);

    assert!(adapter_client
        .try_execute(
            &stranger,
            &fort_interfaces::Action::FlashLoan,
            &f.usdc,
            &1_000,
            &f.user,
            &2_000,
            &fort_interfaces::AdapterParams::BlendFlash(open_params(&f, 10_000)),
        )
        .is_err());
}
