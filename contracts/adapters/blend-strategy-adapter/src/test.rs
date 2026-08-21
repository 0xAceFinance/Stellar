extern crate std;

use fort_interfaces::{
    Action, AdapterError, AdapterParams, AmountSource, AuthClass, BlendOp, BlendStrategyParams,
};
use fort_testkit::{balance, mint, register_token, MockBlendPool, MockBlendPoolClient};
use soroban_sdk::testutils::Address as _;
use soroban_sdk::{vec, Address, Env, Vec};

use crate::{
    BlendStrategyAdapter, BlendStrategyAdapterClient, MAX_OPS, REQ_BORROW, REQ_REPAY,
    REQ_SUPPLY_COLLATERAL, REQ_WITHDRAW_COLLATERAL,
};

struct F {
    env: Env,
    owner: Address,
    adapter: Address,
    client: BlendStrategyAdapterClient<'static>,
    pool: Address,
    vault: Address,
    user: Address,
    usdc: Address,
    /// A second reserve, so borrowing against one asset and collateralising
    /// another is expressible — which is the normal shape of a leveraged position.
    eurc: Address,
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
    let eurc = register_token(&env, &admin);

    let pool = env.register(MockBlendPool, ());
    MockBlendPoolClient::new(&env, &pool).init(&rate_bps);
    // The pool pays out borrows and collateral withdrawals from its own holdings.
    mint(&env, &usdc, &pool, 1_000_000);
    mint(&env, &eurc, &pool, 1_000_000);

    let adapter = env.register(BlendStrategyAdapter, ());
    let client = BlendStrategyAdapterClient::new(&env, &adapter);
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
        eurc,
        admin,
    }
}

fn op(request_type: u32, asset: &Address, amount: AmountSource) -> BlendOp {
    BlendOp {
        request_type,
        asset: asset.clone(),
        amount,
    }
}

fn params(pool: &Address, ops: Vec<BlendOp>) -> AdapterParams {
    AdapterParams::BlendStrategy(BlendStrategyParams {
        pool: pool.clone(),
        ops,
    })
}

/// The adapter holds the input, as the vault or executor would have transferred it.
fn fund_adapter(f: &F, token: &Address, amount: i128) {
    mint(&f.env, token, &f.adapter, amount);
}

fn collateral(f: &F, of: &Address, asset: &Address) -> i128 {
    MockBlendPoolClient::new(&f.env, &f.pool)
        .get_positions(of)
        .collateral
        .get(asset.clone())
        .unwrap_or(0)
}

fn debt(f: &F, of: &Address, asset: &Address) -> i128 {
    MockBlendPoolClient::new(&f.env, &f.pool)
        .get_positions(of)
        .liabilities
        .get(asset.clone())
        .unwrap_or(0)
}

#[test]
fn caps_declare_direct_receiver_and_the_four_obligation_actions() {
    let f = setup(10_000);
    let caps = f.client.caps();
    assert_eq!(caps.auth_class, AuthClass::DirectReceiver);
    for a in [
        Action::SupplyCollateral,
        Action::WithdrawCollateral,
        Action::Borrow,
        Action::Repay,
    ] {
        assert!(caps.actions.contains(a));
    }
    // Plain supply and withdraw belong to `blend-supply-adapter`.
    assert!(!caps.actions.contains(Action::Supply));
    assert!(!caps.actions.contains(Action::Withdraw));
}

// -------------------------------------------------------------- position side

/// Collateral is internal accounting, exactly like a plain supply. The adapter
/// reports `Position` so a caller knows not to look for a token.
#[test]
fn supply_collateral_credits_the_user_and_reports_a_position() {
    let f = setup(10_000);
    fund_adapter(&f, &f.usdc, 1_000);

    let out = f.client.execute(
        &f.vault,
        &Action::SupplyCollateral,
        &f.usdc,
        &1_000,
        &f.user,
        &1_000,
        &params(
            &f.pool,
            vec![
                &f.env,
                op(REQ_SUPPLY_COLLATERAL, &f.usdc, AmountSource::FromInput),
            ],
        ),
    );

    assert_eq!(out.kind, fort_interfaces::ValueKind::Position);
    assert_eq!(out.token_out, f.usdc);
    assert_eq!(out.amount_out, 1_000);
    assert_eq!(collateral(&f, &f.user, &f.usdc), 1_000);
    // The obligation is the user's, never the adapter's (ADR-004).
    assert_eq!(collateral(&f, &f.adapter, &f.usdc), 0);
    assert_eq!(balance(&f.env, &f.usdc, &f.adapter), 0);
}

/// An under-crediting pool is caught against the collateral delta, not against a
/// token balance that was never going to move.
#[test]
fn supply_collateral_enforces_min_out_against_the_collateral_delta() {
    let f = setup(5_000);
    fund_adapter(&f, &f.usdc, 1_000);

    let r = f.client.try_execute(
        &f.vault,
        &Action::SupplyCollateral,
        &f.usdc,
        &1_000,
        &f.user,
        &1_000,
        &params(
            &f.pool,
            vec![
                &f.env,
                op(REQ_SUPPLY_COLLATERAL, &f.usdc, AmountSource::FromInput),
            ],
        ),
    );
    assert_eq!(r, Err(Ok(AdapterError::SlippageExceeded)));
}

/// A repay produces nothing at all in token terms — what it produces is *less
/// debt*. Measured as a reduction, so under-repayment fails the same way
/// under-delivery does.
#[test]
fn repay_reduces_debt_and_reports_a_position() {
    let f = setup(10_000);

    // Open a debt first.
    fund_adapter(&f, &f.usdc, 1_000);
    f.client.execute(
        &f.vault,
        &Action::SupplyCollateral,
        &f.usdc,
        &1_000,
        &f.user,
        &1_000,
        &params(
            &f.pool,
            vec![
                &f.env,
                op(REQ_SUPPLY_COLLATERAL, &f.usdc, AmountSource::FromInput),
            ],
        ),
    );
    f.client.execute(
        &f.vault,
        &Action::Borrow,
        &f.eurc,
        &400,
        &f.user,
        &400,
        &params(
            &f.pool,
            vec![&f.env, op(REQ_BORROW, &f.eurc, AmountSource::FromInput)],
        ),
    );
    assert_eq!(debt(&f, &f.user, &f.eurc), 400);

    // Now repay half of it.
    fund_adapter(&f, &f.eurc, 200);
    let out = f.client.execute(
        &f.vault,
        &Action::Repay,
        &f.eurc,
        &200,
        &f.user,
        &200,
        &params(
            &f.pool,
            vec![&f.env, op(REQ_REPAY, &f.eurc, AmountSource::FromInput)],
        ),
    );

    assert_eq!(out.kind, fort_interfaces::ValueKind::Position);
    assert_eq!(out.amount_out, 200, "the output is the debt cleared");
    assert_eq!(debt(&f, &f.user, &f.eurc), 200);
    assert_eq!(balance(&f.env, &f.eurc, &f.adapter), 0);
}

// ----------------------------------------------------------------- token side

/// A borrow does pay a real token, straight to the user. Class A: the adapter
/// names the beneficiary as `to` and never holds the proceeds.
#[test]
fn borrow_pays_the_user_directly_and_reports_a_token() {
    let f = setup(10_000);
    fund_adapter(&f, &f.usdc, 1_000);
    f.client.execute(
        &f.vault,
        &Action::SupplyCollateral,
        &f.usdc,
        &1_000,
        &f.user,
        &1_000,
        &params(
            &f.pool,
            vec![
                &f.env,
                op(REQ_SUPPLY_COLLATERAL, &f.usdc, AmountSource::FromInput),
            ],
        ),
    );

    let out = f.client.execute(
        &f.vault,
        &Action::Borrow,
        &f.eurc,
        &400,
        &f.user,
        &400,
        &params(
            &f.pool,
            vec![&f.env, op(REQ_BORROW, &f.eurc, AmountSource::FromInput)],
        ),
    );

    assert_eq!(out.kind, fort_interfaces::ValueKind::Token);
    assert_eq!(out.token_out, f.eurc);
    assert_eq!(balance(&f.env, &f.eurc, &f.user), 400);
    assert_eq!(balance(&f.env, &f.eurc, &f.adapter), 0);
    assert_eq!(debt(&f, &f.user, &f.eurc), 400);
}

#[test]
fn withdraw_collateral_pays_the_user_and_reports_a_token() {
    let f = setup(10_000);
    fund_adapter(&f, &f.usdc, 1_000);
    f.client.execute(
        &f.vault,
        &Action::SupplyCollateral,
        &f.usdc,
        &1_000,
        &f.user,
        &1_000,
        &params(
            &f.pool,
            vec![
                &f.env,
                op(REQ_SUPPLY_COLLATERAL, &f.usdc, AmountSource::FromInput),
            ],
        ),
    );

    let out = f.client.execute(
        &f.vault,
        &Action::WithdrawCollateral,
        &f.usdc,
        &600,
        &f.user,
        &600,
        &params(
            &f.pool,
            vec![
                &f.env,
                op(REQ_WITHDRAW_COLLATERAL, &f.usdc, AmountSource::FromInput),
            ],
        ),
    );

    assert_eq!(out.kind, fort_interfaces::ValueKind::Token);
    assert_eq!(balance(&f.env, &f.usdc, &f.user), 600);
    assert_eq!(collateral(&f, &f.user, &f.usdc), 400);
}

// --------------------------------------------------------------------- batches

/// The reason `ops` is a list: Blend checks account health once, at the end of
/// `submit`. Collateralising and borrowing in one call succeeds where two
/// sequential calls would be unhealthy in between.
///
/// Declared as `Borrow`, so the borrowed **token** is what `min_out` bounds.
#[test]
fn a_collateralise_and_borrow_batch_is_measured_on_the_borrow() {
    let f = setup(10_000);
    fund_adapter(&f, &f.usdc, 1_000);

    let out = f.client.execute(
        &f.vault,
        &Action::Borrow,
        &f.usdc,
        &1_000,
        &f.user,
        &400,
        &params(
            &f.pool,
            vec![
                &f.env,
                op(REQ_SUPPLY_COLLATERAL, &f.usdc, AmountSource::FromInput),
                op(REQ_BORROW, &f.eurc, AmountSource::Bps(4_000)),
            ],
        ),
    );

    assert_eq!(out.kind, fort_interfaces::ValueKind::Token);
    assert_eq!(out.token_out, f.eurc);
    assert_eq!(out.amount_out, 400, "40% of the input, borrowed");
    assert_eq!(collateral(&f, &f.user, &f.usdc), 1_000);
    assert_eq!(balance(&f.env, &f.eurc, &f.user), 400);
    assert_eq!(balance(&f.env, &f.usdc, &f.adapter), 0);
}

/// The identical batch declared as `SupplyCollateral` is measured on the
/// collateral instead — and reports a `Position`. The op list did not change;
/// what the call promised did.
#[test]
fn the_same_batch_declared_differently_is_measured_differently() {
    let f = setup(10_000);
    fund_adapter(&f, &f.usdc, 1_000);

    let out = f.client.execute(
        &f.vault,
        &Action::SupplyCollateral,
        &f.usdc,
        &1_000,
        &f.user,
        &1_000,
        &params(
            &f.pool,
            vec![
                &f.env,
                op(REQ_SUPPLY_COLLATERAL, &f.usdc, AmountSource::FromInput),
                op(REQ_BORROW, &f.eurc, AmountSource::Bps(4_000)),
            ],
        ),
    );

    assert_eq!(out.kind, fort_interfaces::ValueKind::Position);
    assert_eq!(out.token_out, f.usdc);
    assert_eq!(out.amount_out, 1_000);
}

/// A batch that never performs the declared action is refused rather than
/// measured against a quantity nothing in it moves.
#[test]
fn a_batch_that_does_not_perform_the_declared_action_is_refused() {
    let f = setup(10_000);
    fund_adapter(&f, &f.usdc, 1_000);

    let r = f.client.try_execute(
        &f.vault,
        &Action::Borrow, // claims a borrow …
        &f.usdc,
        &1_000,
        &f.user,
        &1,
        &params(
            &f.pool,
            // … but only supplies collateral.
            vec![
                &f.env,
                op(REQ_SUPPLY_COLLATERAL, &f.usdc, AmountSource::FromInput),
            ],
        ),
    );
    assert_eq!(r, Err(Ok(AdapterError::WrongParams)));
}

// --------------------------------------------------------------- amount source

/// `Full` hands over whatever the adapter is holding without the caller naming a
/// figure — invariant I6, and how an executor chains legs.
#[test]
fn amount_source_full_uses_the_adapters_own_balance() {
    let f = setup(10_000);
    fund_adapter(&f, &f.usdc, 777);

    let out = f.client.execute(
        &f.vault,
        &Action::SupplyCollateral,
        &f.usdc,
        // The caller's figure is deliberately wrong; `Full` must ignore it.
        &1,
        &f.user,
        &777,
        &params(
            &f.pool,
            vec![
                &f.env,
                op(REQ_SUPPLY_COLLATERAL, &f.usdc, AmountSource::Full),
            ],
        ),
    );

    assert_eq!(out.amount_out, 777);
    assert_eq!(balance(&f.env, &f.usdc, &f.adapter), 0);
}

// ------------------------------------------------------------------- rejection

#[test]
fn plain_supply_and_withdraw_request_types_are_refused() {
    let f = setup(10_000);
    fund_adapter(&f, &f.usdc, 1_000);

    for bad in [0u32, 1u32] {
        let r = f.client.try_execute(
            &f.vault,
            &Action::SupplyCollateral,
            &f.usdc,
            &1_000,
            &f.user,
            &1,
            &params(
                &f.pool,
                vec![&f.env, op(bad, &f.usdc, AmountSource::FromInput)],
            ),
        );
        assert_eq!(
            r,
            Err(Ok(AdapterError::WrongParams)),
            "request type {bad} belongs to blend-supply-adapter"
        );
    }
}

#[test]
fn an_unsupported_action_is_refused() {
    let f = setup(10_000);
    let r = f.client.try_execute(
        &f.vault,
        &Action::Swap,
        &f.usdc,
        &1_000,
        &f.user,
        &1,
        &params(
            &f.pool,
            vec![
                &f.env,
                op(REQ_SUPPLY_COLLATERAL, &f.usdc, AmountSource::FromInput),
            ],
        ),
    );
    assert_eq!(r, Err(Ok(AdapterError::UnsupportedAction)));
}

#[test]
fn the_wrong_params_variant_is_refused() {
    let f = setup(10_000);
    let r = f.client.try_execute(
        &f.vault,
        &Action::SupplyCollateral,
        &f.usdc,
        &1_000,
        &f.user,
        &1,
        &AdapterParams::None,
    );
    assert_eq!(r, Err(Ok(AdapterError::WrongParams)));
}

#[test]
fn an_empty_or_oversized_batch_is_refused() {
    let f = setup(10_000);
    fund_adapter(&f, &f.usdc, 10_000);

    let empty = f.client.try_execute(
        &f.vault,
        &Action::SupplyCollateral,
        &f.usdc,
        &1_000,
        &f.user,
        &1,
        &params(&f.pool, Vec::new(&f.env)),
    );
    assert_eq!(empty, Err(Ok(AdapterError::WrongParams)));

    let mut too_many = Vec::new(&f.env);
    for _ in 0..(MAX_OPS + 1) {
        too_many.push_back(op(REQ_SUPPLY_COLLATERAL, &f.usdc, AmountSource::Bps(100)));
    }
    let over = f.client.try_execute(
        &f.vault,
        &Action::SupplyCollateral,
        &f.usdc,
        &1_000,
        &f.user,
        &1,
        &params(&f.pool, too_many),
    );
    assert_eq!(over, Err(Ok(AdapterError::WrongParams)));
}

#[test]
fn a_non_positive_amount_is_refused() {
    let f = setup(10_000);
    let r = f.client.try_execute(
        &f.vault,
        &Action::SupplyCollateral,
        &f.usdc,
        &0,
        &f.user,
        &1,
        &params(
            &f.pool,
            vec![
                &f.env,
                op(REQ_SUPPLY_COLLATERAL, &f.usdc, AmountSource::FromInput),
            ],
        ),
    );
    assert_eq!(r, Err(Ok(AdapterError::AmountConversion)));
}

#[test]
fn an_unauthorized_caller_is_refused() {
    let f = setup(10_000);
    let stranger = Address::generate(&f.env);
    let r = f.client.try_execute(
        &stranger,
        &Action::SupplyCollateral,
        &f.usdc,
        &1_000,
        &f.user,
        &1,
        &params(
            &f.pool,
            vec![
                &f.env,
                op(REQ_SUPPLY_COLLATERAL, &f.usdc, AmountSource::FromInput),
            ],
        ),
    );
    assert_eq!(r, Err(Ok(AdapterError::UnauthorizedCaller)));
}

#[test]
fn an_unlisted_or_revoked_pool_is_refused() {
    let f = setup(10_000);
    fund_adapter(&f, &f.usdc, 1_000);

    let other = f.env.register(MockBlendPool, ());
    MockBlendPoolClient::new(&f.env, &other).init(&10_000);
    let unlisted = f.client.try_execute(
        &f.vault,
        &Action::SupplyCollateral,
        &f.usdc,
        &1_000,
        &f.user,
        &1,
        &params(
            &other,
            vec![
                &f.env,
                op(REQ_SUPPLY_COLLATERAL, &f.usdc, AmountSource::FromInput),
            ],
        ),
    );
    assert_eq!(unlisted, Err(Ok(AdapterError::VenueNotAllowed)));

    f.client.revoke_pool(&f.pool);
    let revoked = f.client.try_execute(
        &f.vault,
        &Action::SupplyCollateral,
        &f.usdc,
        &1_000,
        &f.user,
        &1,
        &params(
            &f.pool,
            vec![
                &f.env,
                op(REQ_SUPPLY_COLLATERAL, &f.usdc, AmountSource::FromInput),
            ],
        ),
    );
    assert_eq!(revoked, Err(Ok(AdapterError::VenueNotAllowed)));
}

#[test]
fn a_failing_pool_takes_nothing_with_it() {
    let f = setup(10_000);
    fund_adapter(&f, &f.usdc, 1_000);
    MockBlendPoolClient::new(&f.env, &f.pool).set_failing(&true);

    let r = f.client.try_execute(
        &f.vault,
        &Action::SupplyCollateral,
        &f.usdc,
        &1_000,
        &f.user,
        &1,
        &params(
            &f.pool,
            vec![
                &f.env,
                op(REQ_SUPPLY_COLLATERAL, &f.usdc, AmountSource::FromInput),
            ],
        ),
    );
    assert!(r.is_err());
    assert_eq!(collateral(&f, &f.user, &f.usdc), 0);
}

/// The pool's own `max_positions` (RESEARCH.md §10.1) is a hard cap on strategy
/// depth. It caps a leverage loop long before the transaction resource limits do,
/// and an adapter that assumed otherwise would build batches the pool rejects.
#[test]
fn the_pools_position_cap_is_a_real_ceiling() {
    let f = setup(10_000);
    MockBlendPoolClient::new(&f.env, &f.pool).set_max_positions(&1);
    fund_adapter(&f, &f.usdc, 1_000);

    // One position is fine.
    f.client.execute(
        &f.vault,
        &Action::SupplyCollateral,
        &f.usdc,
        &1_000,
        &f.user,
        &1_000,
        &params(
            &f.pool,
            vec![
                &f.env,
                op(REQ_SUPPLY_COLLATERAL, &f.usdc, AmountSource::FromInput),
            ],
        ),
    );

    // A second, in a different asset, is not.
    fund_adapter(&f, &f.eurc, 500);
    let r = f.client.try_execute(
        &f.vault,
        &Action::SupplyCollateral,
        &f.eurc,
        &500,
        &f.user,
        &1,
        &params(
            &f.pool,
            vec![
                &f.env,
                op(REQ_SUPPLY_COLLATERAL, &f.eurc, AmountSource::FromInput),
            ],
        ),
    );
    assert!(r.is_err(), "the pool caps positions at max_positions");
}

/// Obligations are per-user. Two users through one adapter must not pool.
#[test]
fn obligations_are_per_user_not_pooled() {
    let f = setup(10_000);
    let other = Address::generate(&f.env);

    fund_adapter(&f, &f.usdc, 1_000);
    f.client.execute(
        &f.vault,
        &Action::SupplyCollateral,
        &f.usdc,
        &1_000,
        &f.user,
        &1_000,
        &params(
            &f.pool,
            vec![
                &f.env,
                op(REQ_SUPPLY_COLLATERAL, &f.usdc, AmountSource::FromInput),
            ],
        ),
    );

    fund_adapter(&f, &f.usdc, 300);
    f.client.execute(
        &f.vault,
        &Action::SupplyCollateral,
        &f.usdc,
        &300,
        &other,
        &300,
        &params(
            &f.pool,
            vec![
                &f.env,
                op(REQ_SUPPLY_COLLATERAL, &f.usdc, AmountSource::FromInput),
            ],
        ),
    );

    assert_eq!(collateral(&f, &f.user, &f.usdc), 1_000);
    assert_eq!(collateral(&f, &other, &f.usdc), 300);
    assert_eq!(collateral(&f, &f.adapter, &f.usdc), 0);
}

#[test]
fn double_initialize_is_refused() {
    let f = setup(10_000);
    let r = f.client.try_initialize(&f.admin, &f.vault);
    assert_eq!(r, Err(Ok(AdapterError::AlreadyInitialized)));
}

#[test]
fn the_authorized_caller_is_readable() {
    let f = setup(10_000);
    assert_eq!(f.client.authorized_caller(), f.vault);
    assert!(f.client.pools().contains(f.pool.clone()));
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
