extern crate std;

use fort_interfaces::FlashConversion;
use fort_testkit::{
    balance, mint, register_token, BlendFlashLoan, BlendRequest, MockBlendPool, MockBlendPoolClient,
};
use soroban_sdk::testutils::Address as _;
use soroban_sdk::token::TokenClient;
use soroban_sdk::{vec, Address, Env, Symbol};

use crate::{BlendFlashReceiver, BlendFlashReceiverClient, FlashPlan, ReceiverError};

/// Blend `RequestType::SupplyCollateral`.
const SUPPLY_COLLATERAL: u32 = 2;

#[allow(dead_code)]
struct F {
    env: Env,
    client: BlendFlashReceiverClient<'static>,
    receiver: Address,
    pool: Address,
    pool_client: MockBlendPoolClient<'static>,
    initiator: Address,
    user: Address,
    usdc: Address,
    admin: Address,
}

fn setup() -> F {
    let env = Env::default();
    env.mock_all_auths_allowing_non_root_auth();

    let admin = Address::generate(&env);
    let owner = Address::generate(&env);
    // A plain address stands in for `blend-flashloan-adapter`. What the receiver
    // enforces about its initiator is identity, not implementation.
    let initiator = Address::generate(&env);
    let user = Address::generate(&env);

    let usdc = register_token(&env, &admin);

    let pool = env.register(MockBlendPool, ());
    let pool_client = MockBlendPoolClient::new(&env, &pool);
    pool_client.init(&10_000);

    let receiver = env.register(BlendFlashReceiver, ());
    let client = BlendFlashReceiverClient::new(&env, &receiver);
    client.initialize(&owner, &initiator);
    client.allow(&pool, &Symbol::new(&env, "flash_loan"));

    F {
        env,
        client,
        receiver,
        pool,
        pool_client,
        initiator,
        user,
        usdc,
        admin,
    }
}

/// A no-conversion plan: debt and collateral are the same asset, so the callback
/// forwards what it borrowed.
fn plan(f: &F, amount: i128) -> FlashPlan {
    FlashPlan {
        pool: f.pool.clone(),
        from: f.user.clone(),
        asset: f.usdc.clone(),
        amount,
        deliver: f.usdc.clone(),
        min_out: amount,
        swap: FlashConversion::None,
    }
}

#[test]
fn version_is_one() {
    let f = setup();
    assert_eq!(f.client.version(), 1);
}

#[test]
fn a_callback_without_an_active_operation_is_refused() {
    let f = setup();

    let err = f
        .client
        .try_exec_op(&f.user, &f.usdc, &100, &0)
        .err()
        .unwrap()
        .unwrap();
    assert_eq!(err, ReceiverError::NoActivePlan);
}

#[test]
fn arming_twice_is_refused() {
    let f = setup();
    f.client.arm(&plan(&f, 100));

    let err = f.client.try_arm(&plan(&f, 100)).err().unwrap().unwrap();
    assert_eq!(err, ReceiverError::AlreadyArmed);
}

#[test]
fn an_unlisted_pool_cannot_be_armed() {
    let f = setup();
    let mut p = plan(&f, 100);
    p.pool = Address::generate(&f.env);

    assert!(f.client.try_arm(&p).is_err());
}

#[test]
fn disarm_clears_the_plan() {
    let f = setup();
    f.client.arm(&plan(&f, 100));
    assert!(f.client.is_armed());

    f.client.disarm();
    assert!(!f.client.is_armed());
}

#[test]
fn a_non_positive_amount_cannot_be_armed() {
    let f = setup();
    let err = f.client.try_arm(&plan(&f, 0)).err().unwrap().unwrap();
    assert_eq!(err, ReceiverError::AmountMismatch);
}

#[test]
fn the_callback_arguments_are_checked_field_by_field() {
    // `exec_op` carries no nonce (RESEARCH.md §12.1), so every field it does
    // carry has to be the guard.
    let cases: [(&str, u32); 4] = [
        ("borrower", ReceiverError::BorrowerMismatch as u32),
        ("asset", ReceiverError::AssetMismatch as u32),
        ("amount", ReceiverError::AmountMismatch as u32),
        ("fee", ReceiverError::UnexpectedFee as u32),
    ];

    for (field, expected) in cases {
        let f = setup();
        f.client.arm(&plan(&f, 100));

        let stranger = Address::generate(&f.env);
        let other_token = register_token(&f.env, &f.admin);

        let err = match field {
            "borrower" => f.client.try_exec_op(&stranger, &f.usdc, &100, &0),
            "asset" => f.client.try_exec_op(&f.user, &other_token, &100, &0),
            "amount" => f.client.try_exec_op(&f.user, &f.usdc, &99, &0),
            _ => f.client.try_exec_op(&f.user, &f.usdc, &100, &1),
        }
        .err()
        .unwrap()
        .unwrap();

        assert_eq!(err as u32, expected, "field {field}");
    }
}

#[test]
fn a_consumed_plan_cannot_be_replayed() {
    let f = setup();
    f.client.arm(&plan(&f, 100));
    mint(&f.env, &f.usdc, &f.receiver, 100);

    f.client.exec_op(&f.user, &f.usdc, &100, &0);
    assert!(!f.client.is_armed());

    let err = f
        .client
        .try_exec_op(&f.user, &f.usdc, &100, &0)
        .err()
        .unwrap()
        .unwrap();
    assert_eq!(err, ReceiverError::NoActivePlan);
}

#[test]
fn a_stranger_cannot_drive_the_callback() {
    // Guard 1. `plan.pool.require_auth()` is auto-satisfied only for the direct
    // invoker (RESEARCH.md §4). With nothing mocked, a caller that is not the
    // pool cannot satisfy it — and no signature exists that would let it, because
    // the pool is a contract.
    let f = setup();
    f.client.arm(&plan(&f, 100));
    mint(&f.env, &f.usdc, &f.receiver, 100);

    f.env.mock_auths(&[]);
    assert!(f.client.try_exec_op(&f.user, &f.usdc, &100, &0).is_err());
}

#[test]
fn only_the_initiator_can_arm() {
    let f = setup();
    f.env.mock_auths(&[]);
    assert!(f.client.try_arm(&plan(&f, 100)).is_err());
}

#[test]
fn a_delivery_the_plan_did_not_promise_is_refused() {
    let f = setup();
    let xlm = register_token(&f.env, &f.admin);

    let mut p = plan(&f, 100);
    // No conversion, but the plan claims a different asset comes out.
    p.deliver = xlm;
    f.client.arm(&p);
    mint(&f.env, &f.usdc, &f.receiver, 100);

    let err = f
        .client
        .try_exec_op(&f.user, &f.usdc, &100, &0)
        .err()
        .unwrap()
        .unwrap();
    assert_eq!(err, ReceiverError::DeliveryMismatch);
}

#[test]
fn a_flash_loan_opens_and_settles_within_one_call() {
    // The end-to-end shape, driven by the pool rather than by the test: the pool
    // sends the asset, calls back, and settles by pulling the collateral leg from
    // the borrower's allowance.
    let f = setup();

    mint(&f.env, &f.usdc, &f.pool, 10_000);
    // The user's equity, forwarded here by the initiator before the loan opens.
    // The callback works from its whole balance, so equity and flash convert and
    // travel together.
    mint(&f.env, &f.usdc, &f.receiver, 500);
    f.client.arm(&plan(&f, 1_000));

    // The allowance the settlement needs. Only the user can grant it (ADR-025).
    TokenClient::new(&f.env, &f.usdc).approve(
        &f.user,
        &f.pool,
        &1_500,
        &(f.env.ledger().sequence() + 1),
    );

    f.pool_client.flash_loan(
        &f.user,
        &BlendFlashLoan {
            contract: f.receiver.clone(),
            asset: f.usdc.clone(),
            amount: 1_000,
        },
        &vec![
            &f.env,
            BlendRequest {
                request_type: SUPPLY_COLLATERAL,
                address: f.usdc.clone(),
                amount: 1_500,
            },
        ],
    );

    // The borrow became collateral. That is a leveraged open in one call, and it
    // is only legal because Blend health-checks rather than demanding repayment.
    let positions = f.pool_client.get_positions(&f.user);
    assert_eq!(positions.collateral.get(f.usdc.clone()).unwrap_or(0), 1_500);
    assert_eq!(
        positions.liabilities.get(f.usdc.clone()).unwrap_or(0),
        1_000
    );

    // I1: the conduit kept nothing, and the plan is gone.
    assert_eq!(balance(&f.env, &f.usdc, &f.receiver), 0);
    assert!(!f.client.is_armed());
}

#[test]
fn the_pool_refuses_a_flash_loan_that_backs_nothing() {
    // The health check, not a repayment check. A borrow that becomes collateral
    // passes; one that becomes nothing does not.
    let f = setup();

    mint(&f.env, &f.usdc, &f.pool, 10_000);
    f.client.arm(&plan(&f, 1_000));

    let res = f.pool_client.try_flash_loan(
        &f.user,
        &BlendFlashLoan {
            contract: f.receiver.clone(),
            asset: f.usdc.clone(),
            amount: 1_000,
        },
        &vec![&f.env],
    );
    assert!(res.is_err());
}

#[test]
fn the_allowlist_is_two_level() {
    // Phase 7 task 2. Allowlisting an address without pinning the entry point was
    // a MEDIUM finding on the EVM side.
    let f = setup();
    let other: Symbol = Symbol::new(&f.env, "submit");
    f.client.allow(&f.pool, &other);

    f.client.revoke(&f.pool, &Symbol::new(&f.env, "flash_loan"));
    // The target survives, but the entry point the plan needs does not.
    assert!(f.client.try_arm(&plan(&f, 100)).is_err());
}

#[test]
fn the_pool_cannot_be_called_from_inside_the_callback() {
    // The second consequence of the re-entry ban, and the one that decides where
    // every lending leg has to live. The pool is on the call stack for the whole
    // of `exec_op`, so `pool.submit` from within the callback re-enters the
    // *pool* and fails exactly as a self-callback would.
    //
    // This is why `blend-flashloan-adapter` puts SupplyCollateral, Repay and
    // WithdrawCollateral in the `requests` vector rather than calling the pool
    // from the receiver.
    let f = setup();
    mint(&f.env, &f.usdc, &f.pool, 10_000);

    let borrower = f.env.register(fort_testkit::ReentrantBorrower, ());
    fort_testkit::ReentrantBorrowerClient::new(&f.env, &borrower).init(&f.pool);

    let res = f.pool_client.try_flash_loan(
        &f.user,
        &BlendFlashLoan {
            contract: borrower.clone(),
            asset: f.usdc.clone(),
            amount: 1_000,
        },
        &vec![&f.env],
    );
    assert!(res.is_err());
}
