extern crate std;

use fort_interfaces::{
    Action, AdapterError, AdapterParams, AquaLpParams, AuthClass, Outcome, ValueKind,
};
use fort_testkit::{balance, mint, register_token, MockAquaRouter, MockAquaRouterClient};
use soroban_sdk::testutils::Address as _;
use soroban_sdk::{vec, Address, BytesN, Env, Vec};

use crate::{AquaLpAdapter, AquaLpAdapterClient};

struct F {
    env: Env,
    owner: Address,
    client: AquaLpAdapterClient<'static>,
    adapter: Address,
    router: Address,
    router_client: MockAquaRouterClient<'static>,
    caller: Address,
    user: Address,
    /// Sorted, as the router demands.
    tokens: Vec<Address>,
    token_a: Address,
    token_b: Address,
    share: Address,
    index: BytesN<32>,
}

/// Aquarius rejects an unsorted vector with error 2002, so a test that built one
/// by accident would fail for the wrong reason.
fn sorted_pair(env: &Env, admin: &Address) -> (Address, Address) {
    let x = register_token(env, admin);
    let y = register_token(env, admin);
    if x < y {
        (x, y)
    } else {
        (y, x)
    }
}

fn setup(rate_bps: u32) -> F {
    let env = Env::default();
    env.mock_all_auths_allowing_non_root_auth();

    let owner = Address::generate(&env);
    let caller = Address::generate(&env);
    let user = Address::generate(&env);

    let router = env.register(MockAquaRouter, ());
    let router_client = MockAquaRouterClient::new(&env, &router);
    router_client.init(&rate_bps);

    // The router administers every token, because depositing mints shares and
    // claiming mints the reward token.
    let (token_a, token_b) = sorted_pair(&env, &router);
    let share = register_token(&env, &router);
    let tokens = vec![&env, token_a.clone(), token_b.clone()];
    let index = BytesN::from_array(&env, &[7u8; 32]);
    router_client.register_pool(&tokens, &index, &share);

    let adapter = env.register(AquaLpAdapter, ());
    let client = AquaLpAdapterClient::new(&env, &adapter);
    client.initialize(&owner, &caller, &router);
    client.allow_pool(&tokens, &index);

    F {
        env,
        owner,
        client,
        adapter,
        router,
        router_client,
        caller,
        user,
        tokens,
        token_a,
        token_b,
        share,
        index,
    }
}

fn params(f: &F, measured: &Address) -> AdapterParams {
    AdapterParams::AquaLp(AquaLpParams {
        pool_index: f.index.clone(),
        tokens: f.tokens.clone(),
        measured: measured.clone(),
    })
}

/// The caller has already transferred the input, as the interface requires.
fn fund_adapter(f: &F, token: &Address, amount: i128) {
    mint(&f.env, token, &f.adapter, amount);
}

fn add(f: &F, amount: i128, min_out: i128) -> Outcome {
    f.client.execute(
        &f.caller,
        &Action::AddLiquidity,
        &f.token_a,
        &amount,
        &f.user,
        &min_out,
        &params(f, &f.token_a),
    )
}

#[test]
fn version_is_one() {
    let f = setup(10_000);
    assert_eq!(f.client.version(), 1);
}

#[test]
fn caps_declare_actor_only_and_three_actions() {
    let f = setup(10_000);
    let caps = f.client.caps();
    // No receiver parameter anywhere on this venue.
    assert_eq!(caps.auth_class, AuthClass::ActorOnly);
    assert_eq!(
        caps.actions,
        vec![
            &f.env,
            Action::AddLiquidity,
            Action::RemoveLiquidity,
            Action::ClaimRewards
        ]
    );
}

#[test]
fn adding_liquidity_delivers_shares_to_the_beneficiary() {
    let f = setup(10_000);
    fund_adapter(&f, &f.token_a, 1_000);

    let outcome = add(&f, 1_000, 1_000);

    assert_eq!(outcome.kind, ValueKind::Token);
    assert_eq!(outcome.token_out, f.share);
    assert_eq!(outcome.amount_out, 1_000);

    // Class B: the adapter received the shares and swept them.
    assert_eq!(balance(&f.env, &f.share, &f.user), 1_000);
    assert_eq!(balance(&f.env, &f.share, &f.adapter), 0);
    assert_eq!(balance(&f.env, &f.token_a, &f.adapter), 0);
}

#[test]
fn a_pool_that_under_delivers_shares_reverts() {
    let f = setup(8_000);
    fund_adapter(&f, &f.token_a, 1_000);

    // The router's own `min_shares` floor fires first; either way nothing lands.
    assert!(f
        .client
        .try_execute(
            &f.caller,
            &Action::AddLiquidity,
            &f.token_a,
            &1_000,
            &f.user,
            &1_000,
            &params(&f, &f.token_a),
        )
        .is_err());
    assert_eq!(balance(&f.env, &f.share, &f.user), 0);
}

#[test]
fn removing_liquidity_sweeps_every_token_not_only_the_measured_one() {
    // The property that makes `measured` necessary: a withdrawal pays out the
    // whole pool, and `Outcome` names one token.
    let f = setup(10_000);
    fund_adapter(&f, &f.token_a, 1_000);
    add(&f, 1_000, 1_000);

    // Funded *after* the first call, not before: the sweep returns every pool
    // token the adapter holds, so a token pre-funded for a later leg would have
    // gone back to the beneficiary. That is I1 working, not a quirk.
    fund_adapter(&f, &f.token_b, 1_000);
    f.client.execute(
        &f.caller,
        &Action::AddLiquidity,
        &f.token_b,
        &1_000,
        &f.user,
        &1_000,
        &params(&f, &f.token_b),
    );

    let shares = balance(&f.env, &f.share, &f.user);
    assert!(shares > 0);
    // The caller transfers the shares in, as the interface requires.
    soroban_sdk::token::TokenClient::new(&f.env, &f.share).transfer(&f.user, &f.adapter, &shares);

    let outcome = f.client.execute(
        &f.caller,
        &Action::RemoveLiquidity,
        &f.share,
        &shares,
        &f.user,
        &1,
        &params(&f, &f.token_a),
    );

    assert_eq!(outcome.token_out, f.token_a);
    assert!(outcome.amount_out > 0);
    // Both underlying tokens reached the user, not just the measured one.
    assert!(balance(&f.env, &f.token_a, &f.user) > 0);
    assert!(balance(&f.env, &f.token_b, &f.user) > 0);
    assert_eq!(balance(&f.env, &f.token_a, &f.adapter), 0);
    assert_eq!(balance(&f.env, &f.token_b, &f.adapter), 0);
    assert_eq!(balance(&f.env, &f.share, &f.adapter), 0);
}

#[test]
fn removing_liquidity_requires_the_share_token_as_input() {
    let f = setup(10_000);
    fund_adapter(&f, &f.token_a, 1_000);

    let err = f
        .client
        .try_execute(
            &f.caller,
            &Action::RemoveLiquidity,
            &f.token_a, // not the share token
            &1_000,
            &f.user,
            &1,
            &params(&f, &f.token_a),
        )
        .err()
        .unwrap()
        .unwrap();
    assert_eq!(err, AdapterError::WrongParams);
}

#[test]
fn a_measured_token_outside_the_pool_is_refused() {
    let f = setup(10_000);
    let stranger_token = register_token(&f.env, &f.router);

    let err = f
        .client
        .try_execute(
            &f.caller,
            &Action::RemoveLiquidity,
            &f.share,
            &100,
            &f.user,
            &1,
            &params(&f, &stranger_token),
        )
        .err()
        .unwrap()
        .unwrap();
    assert_eq!(err, AdapterError::WrongParams);
}

#[test]
fn claiming_rewards_delivers_them_to_the_beneficiary() {
    let f = setup(10_000);
    f.router_client
        .set_reward(&f.adapter, &f.tokens, &f.index, &500);

    let outcome = f.client.execute(
        &f.caller,
        &Action::ClaimRewards,
        &f.token_a,
        &0, // output-only: nothing goes in
        &f.user,
        &1,
        &params(&f, &f.token_a),
    );

    assert_eq!(outcome.amount_out, 500);
    assert_eq!(balance(&f.env, &f.token_a, &f.user), 500);
    assert_eq!(balance(&f.env, &f.token_a, &f.adapter), 0);
}

#[test]
fn an_empty_claim_is_a_typed_error_not_a_silent_success() {
    let f = setup(10_000);
    let err = f
        .client
        .try_execute(
            &f.caller,
            &Action::ClaimRewards,
            &f.token_a,
            &0,
            &f.user,
            &1,
            &params(&f, &f.token_a),
        )
        .err()
        .unwrap()
        .unwrap();
    assert_eq!(err, AdapterError::ZeroOutput);
}

#[test]
fn allowlisting_one_pair_does_not_permit_another_sharing_the_pool_index() {
    // ADR-014, as a regression test. `pool_index` is a CONFIGURATION hash, not an
    // identity — live data showed b2e02fcf… against both [native, USDC] and
    // [native, Solv BTC]. Keying the allowlist on the index alone would let one
    // permit the other.
    let f = setup(10_000);

    let (other_a, other_b) = sorted_pair(&f.env, &f.router);
    let other_share = register_token(&f.env, &f.router);
    let other_tokens = vec![&f.env, other_a.clone(), other_b.clone()];
    // Same index, different pair — exactly the live collision.
    f.router_client
        .register_pool(&other_tokens, &f.index, &other_share);

    assert!(f.client.pool_allowed(&f.tokens, &f.index));
    assert!(!f.client.pool_allowed(&other_tokens, &f.index));

    mint(&f.env, &other_a, &f.adapter, 1_000);
    let err = f
        .client
        .try_execute(
            &f.caller,
            &Action::AddLiquidity,
            &other_a,
            &1_000,
            &f.user,
            &1,
            &AdapterParams::AquaLp(AquaLpParams {
                pool_index: f.index.clone(),
                tokens: other_tokens,
                measured: other_a.clone(),
            }),
        )
        .err()
        .unwrap()
        .unwrap();
    assert_eq!(err, AdapterError::VenueNotAllowed);
}

#[test]
fn an_unsorted_token_vector_is_refused_rather_than_sorted() {
    // Sorting on the caller's behalf would mean the key checked and the call made
    // could differ.
    let f = setup(10_000);
    let reversed = vec![&f.env, f.token_b.clone(), f.token_a.clone()];

    assert!(f.client.try_allow_pool(&reversed, &f.index).is_err());

    let err = f
        .client
        .try_execute(
            &f.caller,
            &Action::AddLiquidity,
            &f.token_a,
            &1_000,
            &f.user,
            &1,
            &AdapterParams::AquaLp(AquaLpParams {
                pool_index: f.index.clone(),
                tokens: reversed,
                measured: f.token_a.clone(),
            }),
        )
        .err()
        .unwrap()
        .unwrap();
    assert_eq!(err, AdapterError::WrongParams);
}

#[test]
fn an_allowlisted_key_whose_pool_does_not_exist_is_refused() {
    // An allowlist entry can outlive the pool it was written for.
    let f = setup(10_000);
    let (a, b) = sorted_pair(&f.env, &f.router);
    let ghost = vec![&f.env, a.clone(), b.clone()];
    f.client.allow_pool(&ghost, &f.index);

    mint(&f.env, &a, &f.adapter, 1_000);
    let err = f
        .client
        .try_execute(
            &f.caller,
            &Action::AddLiquidity,
            &a,
            &1_000,
            &f.user,
            &1,
            &AdapterParams::AquaLp(AquaLpParams {
                pool_index: f.index.clone(),
                tokens: ghost,
                measured: a.clone(),
            }),
        )
        .err()
        .unwrap()
        .unwrap();
    assert_eq!(err, AdapterError::VenueNotAllowed);
}

#[test]
fn a_revoked_pool_stops_working() {
    let f = setup(10_000);
    fund_adapter(&f, &f.token_a, 1_000);
    f.client.revoke_pool(&f.tokens, &f.index);

    assert!(!f.client.pool_allowed(&f.tokens, &f.index));
    assert!(f
        .client
        .try_execute(
            &f.caller,
            &Action::AddLiquidity,
            &f.token_a,
            &1_000,
            &f.user,
            &1,
            &params(&f, &f.token_a),
        )
        .is_err());
}

#[test]
fn an_unauthorized_caller_is_refused() {
    let f = setup(10_000);
    let stranger = Address::generate(&f.env);

    let err = f
        .client
        .try_execute(
            &stranger,
            &Action::AddLiquidity,
            &f.token_a,
            &1_000,
            &f.user,
            &1,
            &params(&f, &f.token_a),
        )
        .err()
        .unwrap()
        .unwrap();
    assert_eq!(err, AdapterError::UnauthorizedCaller);
}

#[test]
fn the_wrong_params_variant_is_refused() {
    let f = setup(10_000);
    let err = f
        .client
        .try_execute(
            &f.caller,
            &Action::AddLiquidity,
            &f.token_a,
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
fn an_unsupported_action_is_refused() {
    let f = setup(10_000);
    let err = f
        .client
        .try_execute(
            &f.caller,
            &Action::Swap,
            &f.token_a,
            &1_000,
            &f.user,
            &1,
            &params(&f, &f.token_a),
        )
        .err()
        .unwrap()
        .unwrap();
    assert_eq!(err, AdapterError::UnsupportedAction);
}

#[test]
fn an_input_token_outside_the_pool_is_refused() {
    let f = setup(10_000);
    let stranger_token = register_token(&f.env, &f.router);
    mint(&f.env, &stranger_token, &f.adapter, 1_000);

    let err = f
        .client
        .try_execute(
            &f.caller,
            &Action::AddLiquidity,
            &stranger_token,
            &1_000,
            &f.user,
            &1,
            &params(&f, &f.token_a),
        )
        .err()
        .unwrap()
        .unwrap();
    assert_eq!(err, AdapterError::WrongParams);
}

#[test]
fn double_initialize_is_refused() {
    let f = setup(10_000);
    let other = Address::generate(&f.env);
    assert!(f.client.try_initialize(&other, &other, &other).is_err());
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
