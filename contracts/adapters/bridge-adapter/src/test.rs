extern crate std;

use fort_interfaces::{
    Action, AdapterError, AdapterParams, AmountSource, AuthClass, BridgeParams, ValueKind,
};
use fort_testkit::{balance, mint, register_token, MockBridge, MockBridgeClient};
use soroban_sdk::testutils::Address as _;
use soroban_sdk::{Address, BytesN, Env};

use crate::{BridgeAdapter, BridgeAdapterClient};

const DEST_CHAIN: u32 = 2;

struct F {
    env: Env,
    owner: Address,
    adapter: Address,
    client: BridgeAdapterClient<'static>,
    bridge: Address,
    caller: Address,
    user: Address,
    usdc: Address,
    admin: Address,
}

fn setup() -> F {
    let env = Env::default();
    env.mock_all_auths_allowing_non_root_auth();

    let admin = Address::generate(&env);
    let owner = Address::generate(&env);
    let caller = Address::generate(&env);
    let user = Address::generate(&env);
    let usdc = register_token(&env, &admin);

    let bridge = env.register(MockBridge, ());
    MockBridgeClient::new(&env, &bridge).init();

    let adapter = env.register(BridgeAdapter, ());
    let client = BridgeAdapterClient::new(&env, &adapter);
    client.initialize(&owner, &caller);
    client.allow_bridge(&bridge);

    F {
        env,
        owner,
        adapter,
        client,
        bridge,
        caller,
        user,
        usdc,
        admin,
    }
}

fn bytes32(env: &Env, seed: u8) -> BytesN<32> {
    BytesN::from_array(env, &[seed; 32])
}

fn params(f: &F, bridge: &Address, gas: AmountSource, fee: AmountSource) -> AdapterParams {
    AdapterParams::Bridge(BridgeParams {
        bridge: bridge.clone(),
        dest_chain: DEST_CHAIN,
        recipient: bytes32(&f.env, 0xAA),
        receive_token: bytes32(&f.env, 0xBB),
        gas,
        fee,
    })
}

fn default_params(f: &F) -> AdapterParams {
    params(f, &f.bridge, AmountSource::Bps(0), AmountSource::Bps(0))
}

/// The adapter holds the input, as the router would have transferred it.
fn fund_adapter(f: &F, amount: i128) {
    mint(&f.env, &f.usdc, &f.adapter, amount);
}

#[test]
fn caps_declare_actor_only_and_bridge() {
    let f = setup();
    let caps = f.client.caps();
    // No receiver parameter exists on this chain, so the adapter must act as
    // itself — Class B (ADR-003).
    assert_eq!(caps.auth_class, AuthClass::ActorOnly);
    assert!(caps.actions.contains(Action::Bridge));
}

/// The happy path, and the point of the whole adapter: value leaves and the
/// outcome says so honestly instead of echoing the input back.
#[test]
fn a_bridge_reports_no_output_on_this_chain() {
    let f = setup();
    fund_adapter(&f, 1_000);

    let out = f.client.execute(
        &f.caller,
        &Action::Bridge,
        &f.usdc,
        &1_000,
        &f.user,
        &0,
        &default_params(&f),
    );

    assert_eq!(out.kind, ValueKind::None);
    assert_eq!(out.amount_out, 0, "nothing was produced here");
    // Value left, and nothing stayed behind.
    assert_eq!(balance(&f.env, &f.usdc, &f.adapter), 0);
    assert_eq!(balance(&f.env, &f.usdc, &f.bridge), 1_000);
    assert_eq!(balance(&f.env, &f.usdc, &f.user), 0);

    let sent = MockBridgeClient::new(&f.env, &f.bridge).sent();
    assert_eq!(sent.len(), 1);
    let msg = sent.get(0).unwrap();
    assert_eq!(msg.amount, 1_000u128);
    assert_eq!(msg.destination_chain_id, DEST_CHAIN);
    assert_eq!(msg.sender, f.adapter, "the adapter is the sender, Class B");
}

// ---------------------------------------------------------------- the nonce

/// ADR-011. Two sends from the same adapter must not carry the same id, or the
/// destination chain cannot tell them apart — the EVM audit's NM-004 class.
#[test]
fn each_send_carries_a_distinct_derived_nonce() {
    let f = setup();

    fund_adapter(&f, 500);
    f.client.execute(
        &f.caller,
        &Action::Bridge,
        &f.usdc,
        &500,
        &f.user,
        &0,
        &default_params(&f),
    );
    fund_adapter(&f, 500);
    f.client.execute(
        &f.caller,
        &Action::Bridge,
        &f.usdc,
        &500,
        &f.user,
        &0,
        &default_params(&f),
    );

    let sent = MockBridgeClient::new(&f.env, &f.bridge).sent();
    assert_eq!(sent.len(), 2);
    assert_ne!(
        sent.get(0).unwrap().nonce,
        sent.get(1).unwrap().nonce,
        "a repeated id is a replayable cross-chain message"
    );
}

/// The counter is monotonic and readable, so an operator can reconcile against
/// destination-chain arrivals without replaying anything.
#[test]
fn the_nonce_counter_advances_once_per_send() {
    let f = setup();
    assert_eq!(f.client.nonce_counter(&f.adapter), 0);

    fund_adapter(&f, 100);
    f.client.execute(
        &f.caller,
        &Action::Bridge,
        &f.usdc,
        &100,
        &f.user,
        &0,
        &default_params(&f),
    );
    assert_eq!(f.client.nonce_counter(&f.adapter), 1);
}

/// There is nowhere in `BridgeParams` for a caller to put a nonce. This test
/// exists to make that structural, so adding a field later fails a test rather
/// than passing review.
#[test]
fn bridge_params_expose_no_nonce_field() {
    let f = setup();
    let AdapterParams::Bridge(p) = default_params(&f) else {
        panic!("expected the bridge variant")
    };
    // Every caller-supplied field, enumerated. A nonce among them would not
    // compile against this destructuring.
    let BridgeParams {
        bridge: _,
        dest_chain: _,
        recipient: _,
        receive_token: _,
        gas: _,
        fee: _,
    } = p;
}

// ------------------------------------------------------------- gas and fee

/// Invariant I6: gas and fee are *described*, so no caller `i128` reaches the
/// bridge. Here they are basis points of the amount being bridged.
#[test]
fn gas_and_fee_are_derived_from_the_amount() {
    let f = setup();
    fund_adapter(&f, 1_000);

    f.client.execute(
        &f.caller,
        &Action::Bridge,
        &f.usdc,
        &1_000,
        &f.user,
        &0,
        &params(
            &f,
            &f.bridge,
            AmountSource::Bps(500),  // 5%
            AmountSource::Bps(1_00), // 1%
        ),
    );

    let msg = MockBridgeClient::new(&f.env, &f.bridge)
        .sent()
        .get(0)
        .unwrap();
    assert_eq!(msg.gas_amount, 50u128);
    assert_eq!(msg.fee_token_amount, 10u128);
}

// ------------------------------------------------------------------ refusal

/// `min_out` cannot be enforced from this chain, so accepting one would be a
/// promise the adapter has no way to keep. Refused rather than quietly ignored.
#[test]
fn a_positive_min_out_is_refused_rather_than_ignored() {
    let f = setup();
    fund_adapter(&f, 1_000);

    let r = f.client.try_execute(
        &f.caller,
        &Action::Bridge,
        &f.usdc,
        &1_000,
        &f.user,
        &1, // any bound at all
        &default_params(&f),
    );
    assert_eq!(r, Err(Ok(AdapterError::WrongParams)));
    assert_eq!(balance(&f.env, &f.usdc, &f.adapter), 1_000);
}

/// A bridge that takes less than it was given leaves a residual. Caught, because
/// the alternative is stranded user funds sitting in an adapter.
#[test]
fn a_bridge_that_under_pulls_is_caught() {
    let f = setup();
    fund_adapter(&f, 1_000);
    MockBridgeClient::new(&f.env, &f.bridge).set_short_pull_bps(&9_000);

    let r = f.client.try_execute(
        &f.caller,
        &Action::Bridge,
        &f.usdc,
        &1_000,
        &f.user,
        &0,
        &default_params(&f),
    );
    assert_eq!(r, Err(Ok(AdapterError::ResidualBalance)));
}

#[test]
fn an_input_the_adapter_does_not_hold_is_refused() {
    let f = setup();
    // Funded with less than the call claims.
    fund_adapter(&f, 10);

    let r = f.client.try_execute(
        &f.caller,
        &Action::Bridge,
        &f.usdc,
        &1_000,
        &f.user,
        &0,
        &default_params(&f),
    );
    assert_eq!(r, Err(Ok(AdapterError::AmountConversion)));
}

#[test]
fn an_unlisted_or_revoked_bridge_is_refused() {
    let f = setup();
    fund_adapter(&f, 1_000);

    let rogue = f.env.register(MockBridge, ());
    MockBridgeClient::new(&f.env, &rogue).init();
    let unlisted = f.client.try_execute(
        &f.caller,
        &Action::Bridge,
        &f.usdc,
        &1_000,
        &f.user,
        &0,
        &params(&f, &rogue, AmountSource::Bps(0), AmountSource::Bps(0)),
    );
    assert_eq!(unlisted, Err(Ok(AdapterError::VenueNotAllowed)));

    f.client.revoke_bridge(&f.bridge);
    let revoked = f.client.try_execute(
        &f.caller,
        &Action::Bridge,
        &f.usdc,
        &1_000,
        &f.user,
        &0,
        &default_params(&f),
    );
    assert_eq!(revoked, Err(Ok(AdapterError::VenueNotAllowed)));
}

#[test]
fn an_unauthorized_caller_is_refused() {
    let f = setup();
    let stranger = Address::generate(&f.env);
    let r = f.client.try_execute(
        &stranger,
        &Action::Bridge,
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
    let f = setup();
    let r = f.client.try_execute(
        &f.caller,
        &Action::Swap,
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
    let f = setup();
    let r = f.client.try_execute(
        &f.caller,
        &Action::Bridge,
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
    let f = setup();
    let r = f.client.try_execute(
        &f.caller,
        &Action::Bridge,
        &f.usdc,
        &0,
        &f.user,
        &0,
        &default_params(&f),
    );
    assert_eq!(r, Err(Ok(AdapterError::AmountConversion)));
}

#[test]
fn a_failing_bridge_takes_nothing_with_it() {
    let f = setup();
    fund_adapter(&f, 1_000);
    MockBridgeClient::new(&f.env, &f.bridge).set_failing(&true);

    let r = f.client.try_execute(
        &f.caller,
        &Action::Bridge,
        &f.usdc,
        &1_000,
        &f.user,
        &0,
        &default_params(&f),
    );
    assert!(r.is_err());
    assert_eq!(balance(&f.env, &f.usdc, &f.adapter), 1_000);
    assert_eq!(MockBridgeClient::new(&f.env, &f.bridge).sent().len(), 0);
}

#[test]
fn double_initialize_is_refused() {
    let f = setup();
    let r = f.client.try_initialize(&f.admin, &f.caller);
    assert_eq!(r, Err(Ok(AdapterError::AlreadyInitialized)));
}

#[test]
fn the_authorized_caller_and_bridge_list_are_readable() {
    let f = setup();
    assert_eq!(f.client.authorized_caller(), f.caller);
    assert!(f.client.bridges().contains(f.bridge.clone()));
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
