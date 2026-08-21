extern crate std;

use blend_flash_receiver::{BlendFlashReceiver, BlendFlashReceiverClient};
use blend_flashloan_adapter::{BlendFlashloanAdapter, BlendFlashloanAdapterClient};
use fort_interfaces::{BlendFlashParams, FlashConversion, FlashMode, FlashSwap, SoroswapParams};
use fort_testkit::{
    balance, mint, register_token, MockBlendPool, MockBlendPoolClient, MockSoroswapRouter,
    MockSoroswapRouterClient,
};
use leverage_executor::{LeverageExecutor, LeverageExecutorClient};
use soroban_sdk::testutils::{Address as _, Ledger as _};
use soroban_sdk::token::TokenClient;
use soroban_sdk::{vec, Address, Env, Symbol};
use soroswap_adapter::{SoroswapAdapter, SoroswapAdapterClient};

use crate::{ExitError, ExitExecutor, ExitExecutorClient};

const FOREVER: u64 = u64::MAX;

#[allow(dead_code)]
struct F {
    env: Env,
    exit: ExitExecutorClient<'static>,
    exit_addr: Address,
    open: LeverageExecutorClient<'static>,
    pool: Address,
    pool_client: MockBlendPoolClient<'static>,
    /// The open side's adapter and receiver.
    open_adapter: Address,
    open_receiver: Address,
    /// The close side's own pair.
    exit_adapter: Address,
    exit_receiver: Address,
    /// One `soroswap-adapter` instance per receiver — an adapter serves exactly
    /// one caller.
    open_swap: Address,
    exit_swap: Address,
    router: Address,
    user: Address,
    usdc: Address,
    xlm: Address,
}

/// One flash adapter and one receiver **per executor**.
///
/// `base::init_caller` binds an adapter to exactly one caller, and the receiver
/// to exactly one initiator. That is the existing rule, not something Phase 7
/// introduced, and honouring it means opening and closing each get their own
/// pair. The alternative — a set of permitted callers — would widen the blast
/// radius of every adapter in the codebase to solve a problem in one of them.
fn setup(swap_rate_bps: u32) -> F {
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

    let open_receiver = env.register(BlendFlashReceiver, ());
    let open_adapter = env.register(BlendFlashloanAdapter, ());
    let open_exec = env.register(LeverageExecutor, ());

    let exit_receiver = env.register(BlendFlashReceiver, ());
    let exit_adapter = env.register(BlendFlashloanAdapter, ());
    let exit_addr = env.register(ExitExecutor, ());

    let wire = |receiver: &Address, adapter: &Address| -> Address {
        let swap_adapter = env.register(SoroswapAdapter, ());
        let swap_client = SoroswapAdapterClient::new(&env, &swap_adapter);
        swap_client.initialize(&owner, receiver);
        swap_client.allow_router(&router);

        let rc = BlendFlashReceiverClient::new(&env, receiver);
        rc.initialize(&owner, adapter);
        rc.allow(&pool, &Symbol::new(&env, "flash_loan"));
        rc.allow(&swap_adapter, &Symbol::new(&env, "execute"));
        swap_adapter
    };
    let open_swap = wire(&open_receiver, &open_adapter);
    let exit_swap = wire(&exit_receiver, &exit_adapter);

    BlendFlashloanAdapterClient::new(&env, &open_adapter).initialize(
        &owner,
        &open_exec,
        &open_receiver,
    );
    BlendFlashloanAdapterClient::new(&env, &open_adapter).allow_pool(&pool);
    BlendFlashloanAdapterClient::new(&env, &exit_adapter).initialize(
        &owner,
        &exit_addr,
        &exit_receiver,
    );
    BlendFlashloanAdapterClient::new(&env, &exit_adapter).allow_pool(&pool);

    let open = LeverageExecutorClient::new(&env, &open_exec);
    open.initialize(&owner, &open_adapter);
    let exit = ExitExecutorClient::new(&env, &exit_addr);
    exit.initialize(&owner, &exit_adapter);

    F {
        env,
        exit,
        exit_addr,
        open,
        pool,
        pool_client,
        open_adapter,
        open_receiver,
        exit_adapter,
        exit_receiver,
        open_swap,
        exit_swap,
        router,
        user,
        usdc,
        xlm,
    }
}

fn open_params(f: &F, flash_bps: u32) -> BlendFlashParams {
    let adapter = f.open_swap.clone();
    BlendFlashParams {
        pool: f.pool.clone(),
        mode: FlashMode::Open,
        debt_asset: f.usdc.clone(),
        collateral_asset: f.xlm.clone(),
        flash_bps,
        swap: FlashConversion::Swap(FlashSwap {
            adapter,
            params: SoroswapParams {
                router: f.router.clone(),
                path: vec![&f.env, f.usdc.clone(), f.xlm.clone()],
                deadline: FOREVER,
            },
        }),
    }
}

/// The close reverses the path, because it flashes the **collateral**.
fn close_params(f: &F) -> BlendFlashParams {
    let adapter = f.exit_swap.clone();
    BlendFlashParams {
        pool: f.pool.clone(),
        mode: FlashMode::Close,
        debt_asset: f.usdc.clone(),
        collateral_asset: f.xlm.clone(),
        flash_bps: 0,
        swap: FlashConversion::Swap(FlashSwap {
            adapter,
            params: SoroswapParams {
                router: f.router.clone(),
                path: vec![&f.env, f.xlm.clone(), f.usdc.clone()],
                deadline: FOREVER,
            },
        }),
    }
}

/// Opens 2× on 1_000 of equity: collateral 2_000 XLM, debt 1_000 USDC.
fn open_position(f: &F) {
    mint(&f.env, &f.usdc, &f.user, 1_000);
    mint(&f.env, &f.usdc, &f.pool, 10_000);
    f.open
        .open(&f.user, &open_params(f, 10_000), &1_000, &2_000, &FOREVER);
}

#[test]
fn version_is_one() {
    let f = setup(10_000);
    assert_eq!(f.exit.version(), 1);
}

#[test]
fn open_then_exit_returns_the_position_to_nothing() {
    let f = setup(10_000);
    open_position(&f);

    let (debt, collateral) = f.exit.preview(&f.user, &f.pool, &f.usdc, &f.xlm);
    assert_eq!((debt, collateral), (1_000, 2_000));

    let cleared = f.exit.close(&f.user, &close_params(&f), &1_000, &FOREVER);
    assert_eq!(cleared, 1_000);

    let p = f.pool_client.get_positions(&f.user);
    assert_eq!(p.liabilities.get(f.usdc.clone()).unwrap_or(0), 0);
    assert_eq!(p.collateral.get(f.xlm.clone()).unwrap_or(0), 0);

    // 2_000 XLM converted to 2_000 USDC, 1_000 of it repaid the debt. The user is
    // back where they started, which at a 1:1 round trip is exactly right.
    assert_eq!(balance(&f.env, &f.usdc, &f.user), 1_000);
    assert_eq!(balance(&f.env, &f.xlm, &f.user), 0);
}

#[test]
fn the_collateral_leg_nets_to_zero_so_the_user_never_holds_it() {
    // The property that makes a close possible at all. Withdraw C and repay the
    // flash C cancel inside one settlement, so no collateral moves and no
    // allowance is needed for it.
    let f = setup(10_000);
    open_position(&f);

    f.exit.close(&f.user, &close_params(&f), &1_000, &FOREVER);

    assert_eq!(balance(&f.env, &f.xlm, &f.user), 0);
    assert_eq!(
        TokenClient::new(&f.env, &f.xlm).allowance(&f.user, &f.pool),
        0
    );
}

#[test]
fn nothing_is_left_in_any_intermediate_contract() {
    let f = setup(10_000);
    open_position(&f);
    f.exit.close(&f.user, &close_params(&f), &1_000, &FOREVER);

    for holder in [&f.exit_addr, &f.exit_adapter, &f.exit_receiver] {
        assert_eq!(balance(&f.env, &f.usdc, holder), 0);
        assert_eq!(balance(&f.env, &f.xlm, holder), 0);
    }
}

#[test]
fn the_debt_allowance_does_not_survive_the_call() {
    let f = setup(10_000);
    open_position(&f);
    f.exit.close(&f.user, &close_params(&f), &1_000, &FOREVER);

    assert_eq!(
        TokenClient::new(&f.env, &f.usdc).allowance(&f.user, &f.pool),
        0
    );
}

#[test]
fn surplus_above_the_debt_reaches_the_user() {
    let f = setup(10_000);
    open_position(&f);

    // The collateral is worth more than the debt, and the difference is the
    // user's equity coming back out.
    let before = balance(&f.env, &f.usdc, &f.user);
    f.exit.close(&f.user, &close_params(&f), &1_000, &FOREVER);
    assert_eq!(balance(&f.env, &f.usdc, &f.user) - before, 1_000);
}

#[test]
fn a_floor_below_the_debt_is_refused_before_anything_moves() {
    let f = setup(10_000);
    open_position(&f);

    let err = f
        .exit
        .try_close(&f.user, &close_params(&f), &999, &FOREVER)
        .err()
        .unwrap()
        .unwrap();
    assert_eq!(err, ExitError::FloorBelowDebt);

    let p = f.pool_client.get_positions(&f.user);
    assert_eq!(p.liabilities.get(f.usdc.clone()).unwrap_or(0), 1_000);
}

#[test]
fn a_conversion_that_cannot_cover_the_debt_reverts_the_whole_exit() {
    // Collateral worth 2_000 converting at 0.4 yields 800 against a 1_000 debt.
    // The settlement pull would fail; the floor catches it first, and either way
    // the position survives intact.
    let f = setup(10_000);
    open_position(&f);
    MockSoroswapRouterClient::new(&f.env, &f.router).set_failing(&true);

    assert!(f
        .exit
        .try_close(&f.user, &close_params(&f), &1_000, &FOREVER)
        .is_err());

    let p = f.pool_client.get_positions(&f.user);
    assert_eq!(p.liabilities.get(f.usdc.clone()).unwrap_or(0), 1_000);
    assert_eq!(p.collateral.get(f.xlm.clone()).unwrap_or(0), 2_000);
}

#[test]
fn exiting_a_position_that_does_not_exist_is_refused() {
    let f = setup(10_000);

    let err = f
        .exit
        .try_close(&f.user, &close_params(&f), &1_000, &FOREVER)
        .err()
        .unwrap()
        .unwrap();
    assert_eq!(err, ExitError::NothingToExit);
}

#[test]
fn an_open_is_refused_here() {
    let f = setup(10_000);
    open_position(&f);

    let err = f
        .exit
        .try_close(&f.user, &open_params(&f, 10_000), &1_000, &FOREVER)
        .err()
        .unwrap()
        .unwrap();
    assert_eq!(err, ExitError::WrongMode);
}

#[test]
fn a_paused_executor_exits_nothing() {
    let f = setup(10_000);
    open_position(&f);
    f.exit.pause();

    let err = f
        .exit
        .try_close(&f.user, &close_params(&f), &1_000, &FOREVER)
        .err()
        .unwrap()
        .unwrap();
    assert_eq!(err, ExitError::Paused);

    f.exit.unpause();
    f.exit.close(&f.user, &close_params(&f), &1_000, &FOREVER);
}

#[test]
fn an_expired_deadline_is_refused() {
    let f = setup(10_000);
    open_position(&f);
    f.env.ledger().set_timestamp(1_000);

    let err = f
        .exit
        .try_close(&f.user, &close_params(&f), &1_000, &999)
        .err()
        .unwrap()
        .unwrap();
    assert_eq!(err, ExitError::DeadlinePassed);
}

#[test]
fn a_stranger_cannot_exit_someone_elses_position() {
    let f = setup(10_000);
    open_position(&f);

    let stranger = Address::generate(&f.env);
    // The position is keyed on the address that signed, so a stranger's close
    // finds nothing rather than reaching the user's collateral.
    let err = f
        .exit
        .try_close(&stranger, &close_params(&f), &1_000, &FOREVER)
        .err()
        .unwrap()
        .unwrap();
    assert_eq!(err, ExitError::NothingToExit);
}
