extern crate std;

use fort_interfaces::{Action, AdapterError, AdapterParams, AuthClass, SoroswapParams, ValueKind};
use fort_testkit::{balance, mint, register_token, MockSoroswapRouter, MockSoroswapRouterClient};
use soroban_sdk::testutils::{Address as _, Ledger as _};
use soroban_sdk::{vec, Address, Env, Vec};

use crate::{SoroswapAdapter, SoroswapAdapterClient, MAX_PATH};

const FOREVER: u64 = u64::MAX;

struct F {
    env: Env,
    owner: Address,
    adapter: Address,
    client: SoroswapAdapterClient<'static>,
    router: Address,
    pair: Address,
    caller: Address,
    user: Address,
    usdc: Address,
    xlm: Address,
    admin: Address,
}

fn setup(rate_bps: u32) -> F {
    let env = Env::default();
    env.mock_all_auths_allowing_non_root_auth();

    let admin = Address::generate(&env);
    let owner = Address::generate(&env);
    let caller = Address::generate(&env);
    let user = Address::generate(&env);
    let pair = Address::generate(&env);

    let usdc = register_token(&env, &admin);
    let xlm = register_token(&env, &admin);

    let router = env.register(MockSoroswapRouter, ());
    MockSoroswapRouterClient::new(&env, &router).init(&rate_bps, &pair);

    let adapter = env.register(SoroswapAdapter, ());
    let client = SoroswapAdapterClient::new(&env, &adapter);
    client.initialize(&owner, &caller);
    client.allow_router(&router);

    F {
        env,
        owner,
        adapter,
        client,
        router,
        pair,
        caller,
        user,
        usdc,
        xlm,
        admin,
    }
}

fn path(f: &F, a: &Address, b: &Address) -> Vec<Address> {
    vec![&f.env, a.clone(), b.clone()]
}

fn params(_f: &F, router: &Address, p: Vec<Address>, deadline: u64) -> AdapterParams {
    AdapterParams::Soroswap(SoroswapParams {
        router: router.clone(),
        path: p,
        deadline,
    })
}

fn default_params(f: &F) -> AdapterParams {
    let p = path(f, &f.usdc, &f.xlm);
    params(f, &f.router, p, FOREVER)
}

/// The adapter holds the input, as the caller would have transferred it.
fn fund_adapter(f: &F, amount: i128) {
    mint(&f.env, &f.usdc, &f.adapter, amount);
}

/// **Class B, not Class A** — the finding that shaped this adapter (ADR-024).
///
/// The router's signature names a `to`, which reads like a receiver. It is the
/// payer. Declaring `DirectReceiver` here would mean passing the beneficiary and
/// asking the router to pull funds they are not holding.
#[test]
fn caps_declare_actor_only_because_to_is_the_payer() {
    let f = setup(10_000);
    let caps = f.client.caps();
    assert_eq!(caps.auth_class, AuthClass::ActorOnly);
    assert!(caps.actions.contains(Action::Swap));
}

/// The happy path: the adapter pays, the adapter receives, the adapter sweeps.
#[test]
fn a_swap_delivers_the_output_to_the_beneficiary() {
    let f = setup(10_000);
    fund_adapter(&f, 1_000);

    let out = f.client.execute(
        &f.caller,
        &Action::Swap,
        &f.usdc,
        &1_000,
        &f.user,
        &1_000,
        &default_params(&f),
    );

    assert_eq!(out.kind, ValueKind::Token);
    assert_eq!(out.token_out, f.xlm);
    assert_eq!(out.amount_out, 1_000);
    // Delivered by the sweep, since the venue paid the adapter (I2 via ADR-003).
    assert_eq!(balance(&f.env, &f.xlm, &f.user), 1_000);
    // The input went to the pair, and nothing stayed behind.
    assert_eq!(balance(&f.env, &f.usdc, &f.pair), 1_000);
    assert_eq!(balance(&f.env, &f.usdc, &f.adapter), 0);
    assert_eq!(balance(&f.env, &f.xlm, &f.adapter), 0);
}

/// The measurement is the adapter's own balance delta, taken *before* the sweep.
/// A beneficiary already holding the output token must not distort it.
#[test]
fn a_beneficiarys_existing_balance_does_not_distort_the_measurement() {
    let f = setup(10_000);
    fund_adapter(&f, 1_000);
    mint(&f.env, &f.xlm, &f.user, 5_000); // unrelated holdings

    let out = f.client.execute(
        &f.caller,
        &Action::Swap,
        &f.usdc,
        &1_000,
        &f.user,
        &1_000,
        &default_params(&f),
    );

    assert_eq!(
        out.amount_out, 1_000,
        "measured, not inferred from the user"
    );
    assert_eq!(balance(&f.env, &f.xlm, &f.user), 6_000);
}

/// Slippage is bounded twice — the router takes `amount_out_min` natively, and
/// the adapter re-checks against its own measurement. The second is the one that
/// counts (ADR-007).
#[test]
fn a_swap_below_min_out_is_refused() {
    let f = setup(5_000); // returns half
    fund_adapter(&f, 1_000);

    let r = f.client.try_execute(
        &f.caller,
        &Action::Swap,
        &f.usdc,
        &1_000,
        &f.user,
        &1_000,
        &default_params(&f),
    );
    assert!(
        r.is_err(),
        "the router rejects it before the adapter re-checks"
    );
    assert_eq!(balance(&f.env, &f.xlm, &f.user), 0);
}

#[test]
fn a_router_returning_nothing_is_refused() {
    let f = setup(0);
    fund_adapter(&f, 1_000);

    let r = f.client.try_execute(
        &f.caller,
        &Action::Swap,
        &f.usdc,
        &1_000,
        &f.user,
        &0,
        &default_params(&f),
    );
    assert_eq!(r, Err(Ok(AdapterError::ZeroOutput)));
}

// ----------------------------------------------------- path validation (I5/I8)

/// The EVM build panicked on empty swap data. Every malformed path here is a
/// typed error.
#[test]
fn an_empty_or_single_element_path_is_a_typed_error_not_a_panic() {
    let f = setup(10_000);
    fund_adapter(&f, 1_000);

    for p in [Vec::new(&f.env), vec![&f.env, f.usdc.clone()]] {
        let r = f.client.try_execute(
            &f.caller,
            &Action::Swap,
            &f.usdc,
            &1_000,
            &f.user,
            &0,
            &params(&f, &f.router, p, FOREVER),
        );
        assert_eq!(r, Err(Ok(AdapterError::WrongParams)));
    }
}

#[test]
fn an_over_long_path_is_refused() {
    let f = setup(10_000);
    fund_adapter(&f, 1_000);

    let mut p = Vec::new(&f.env);
    p.push_back(f.usdc.clone());
    for _ in 0..MAX_PATH {
        p.push_back(f.xlm.clone());
    }
    let r = f.client.try_execute(
        &f.caller,
        &Action::Swap,
        &f.usdc,
        &1_000,
        &f.user,
        &0,
        &params(&f, &f.router, p, FOREVER),
    );
    assert_eq!(r, Err(Ok(AdapterError::WrongParams)));
}

/// A path that does not start at the token the adapter was handed would swap
/// something it is not holding.
#[test]
fn a_path_not_starting_at_token_in_is_refused() {
    let f = setup(10_000);
    fund_adapter(&f, 1_000);

    let p = path(&f, &f.xlm, &f.usdc);
    let r = f.client.try_execute(
        &f.caller,
        &Action::Swap,
        &f.usdc, // says usdc, path starts at xlm
        &1_000,
        &f.user,
        &0,
        &params(&f, &f.router, p, FOREVER),
    );
    assert_eq!(r, Err(Ok(AdapterError::WrongParams)));
}

/// Phase 5 acceptance: input token equal to output token. A round trip has
/// nothing to produce and cannot be measured by a delta on one balance.
#[test]
fn a_swap_ending_where_it_started_is_refused() {
    let f = setup(10_000);
    fund_adapter(&f, 1_000);

    let p = path(&f, &f.usdc, &f.usdc);
    let r = f.client.try_execute(
        &f.caller,
        &Action::Swap,
        &f.usdc,
        &1_000,
        &f.user,
        &0,
        &params(&f, &f.router, p, FOREVER),
    );
    assert_eq!(r, Err(Ok(AdapterError::WrongParams)));
}

#[test]
fn an_expired_deadline_is_refused_before_the_router_is_called() {
    let f = setup(10_000);
    fund_adapter(&f, 1_000);
    f.env.ledger().with_mut(|l| l.timestamp = 1_000);

    let p = path(&f, &f.usdc, &f.xlm);
    let r = f.client.try_execute(
        &f.caller,
        &Action::Swap,
        &f.usdc,
        &1_000,
        &f.user,
        &0,
        &params(&f, &f.router, p, 999),
    );
    assert_eq!(r, Err(Ok(AdapterError::SlippageExceeded)));
    assert_eq!(balance(&f.env, &f.usdc, &f.adapter), 1_000);
}

// ------------------------------------------------------- two-level allowlist

/// I5, level one: an unlisted router.
#[test]
fn an_unlisted_router_is_refused() {
    let f = setup(10_000);
    fund_adapter(&f, 1_000);

    let rogue = f.env.register(MockSoroswapRouter, ());
    MockSoroswapRouterClient::new(&f.env, &rogue).init(&10_000, &f.pair);

    let p = path(&f, &f.usdc, &f.xlm);
    let r = f.client.try_execute(
        &f.caller,
        &Action::Swap,
        &f.usdc,
        &1_000,
        &f.user,
        &0,
        &params(&f, &rogue, p, FOREVER),
    );
    assert_eq!(r, Err(Ok(AdapterError::VenueNotAllowed)));
}

#[test]
fn a_revoked_router_is_refused() {
    let f = setup(10_000);
    fund_adapter(&f, 1_000);
    assert!(f.client.router_allowed(&f.router));

    f.client.revoke_router(&f.router);
    assert!(!f.client.router_allowed(&f.router));

    let r = f.client.try_execute(
        &f.caller,
        &Action::Swap,
        &f.usdc,
        &1_000,
        &f.user,
        &0,
        &default_params(&f),
    );
    assert_eq!(r, Err(Ok(AdapterError::VenueNotAllowed)));
}

/// I5, level two: the allowlist permits **one** entry point on the router, not
/// the router as a whole. A router exposes liquidity and admin functions this
/// adapter must never reach.
#[test]
fn only_the_swap_entry_point_is_permitted_on_a_listed_router() {
    let f = setup(10_000);
    // The allowlist lives in the adapter's own storage, so the read has to
    // happen inside its frame.
    f.env.as_contract(&f.adapter, || {
        let eps = fort_common::allowlist::entry_points(&f.env, &f.router);
        assert_eq!(
            eps.len(),
            1,
            "exactly one entry point, not a blanket permit"
        );
        assert_eq!(eps.get(0).unwrap(), crate::swap_entry_point(&f.env));
        assert!(
            !fort_common::allowlist::is_allowed(
                &f.env,
                &f.router,
                &soroban_sdk::Symbol::new(&f.env, "add_liquidity")
            ),
            "listing a router must not permit its whole surface"
        );
    });
}

// ------------------------------------------------------------------ rejection

#[test]
fn an_unauthorized_caller_is_refused() {
    let f = setup(10_000);
    let stranger = Address::generate(&f.env);
    let r = f.client.try_execute(
        &stranger,
        &Action::Swap,
        &f.usdc,
        &1_000,
        &f.user,
        &0,
        &default_params(&f),
    );
    assert_eq!(r, Err(Ok(AdapterError::UnauthorizedCaller)));
}

#[test]
fn an_unsupported_action_is_refused() {
    let f = setup(10_000);
    let r = f.client.try_execute(
        &f.caller,
        &Action::Supply,
        &f.usdc,
        &1_000,
        &f.user,
        &0,
        &default_params(&f),
    );
    assert_eq!(r, Err(Ok(AdapterError::UnsupportedAction)));
}

#[test]
fn the_wrong_params_variant_is_refused() {
    let f = setup(10_000);
    let r = f.client.try_execute(
        &f.caller,
        &Action::Swap,
        &f.usdc,
        &1_000,
        &f.user,
        &0,
        &AdapterParams::None,
    );
    assert_eq!(r, Err(Ok(AdapterError::WrongParams)));
}

#[test]
fn a_non_positive_amount_is_refused() {
    let f = setup(10_000);
    let r = f.client.try_execute(
        &f.caller,
        &Action::Swap,
        &f.usdc,
        &0,
        &f.user,
        &0,
        &default_params(&f),
    );
    assert_eq!(r, Err(Ok(AdapterError::AmountConversion)));
}

#[test]
fn a_failing_router_takes_nothing_with_it() {
    let f = setup(10_000);
    fund_adapter(&f, 1_000);
    MockSoroswapRouterClient::new(&f.env, &f.router).set_failing(&true);

    let r = f.client.try_execute(
        &f.caller,
        &Action::Swap,
        &f.usdc,
        &1_000,
        &f.user,
        &0,
        &default_params(&f),
    );
    assert!(r.is_err());
    assert_eq!(balance(&f.env, &f.usdc, &f.adapter), 1_000);
    assert_eq!(balance(&f.env, &f.xlm, &f.user), 0);
}

#[test]
fn double_initialize_is_refused() {
    let f = setup(10_000);
    let r = f.client.try_initialize(&f.admin, &f.caller);
    assert_eq!(r, Err(Ok(AdapterError::AlreadyInitialized)));
}

#[test]
fn the_authorized_caller_and_router_list_are_readable() {
    let f = setup(10_000);
    assert_eq!(f.client.authorized_caller(), f.caller);
    assert!(f.client.routers().contains(f.router.clone()));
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
