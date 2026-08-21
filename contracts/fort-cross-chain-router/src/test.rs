extern crate std;

use bridge_adapter::{BridgeAdapter, BridgeAdapterClient};
use fort_interfaces::{AmountSource, BridgeParams};
use fort_testkit::{balance, mint, register_token, MockBridge, MockBridgeClient};
use soroban_sdk::testutils::{Address as _, Ledger as _};
use soroban_sdk::{Address, BytesN, Env};

use crate::{
    DepositStatus, FortCrossChainRouter, FortCrossChainRouterClient, RouterError, WithdrawStatus,
    REFUND_DELAY_LEDGERS,
};

const FOREVER: u64 = u64::MAX;

struct F {
    env: Env,
    client: FortCrossChainRouterClient<'static>,
    router: Address,
    owner: Address,
    keeper: Address,
    user: Address,
    usdc: Address,
    bridge: Address,
}

fn setup() -> F {
    let env = Env::default();
    env.mock_all_auths_allowing_non_root_auth();

    let admin = Address::generate(&env);
    let owner = Address::generate(&env);
    let keeper = Address::generate(&env);
    let user = Address::generate(&env);

    let usdc = register_token(&env, &admin);

    let bridge = env.register(MockBridge, ());
    MockBridgeClient::new(&env, &bridge).init();

    let router = env.register(FortCrossChainRouter, ());

    let adapter = env.register(BridgeAdapter, ());
    let adapter_client = BridgeAdapterClient::new(&env, &adapter);
    adapter_client.initialize(&owner, &router);
    adapter_client.allow_bridge(&bridge);

    let client = FortCrossChainRouterClient::new(&env, &router);
    client.initialize(&owner, &keeper, &adapter);

    F {
        env,
        client,
        router,
        owner,
        keeper,
        user,
        usdc,
        bridge,
    }
}

fn bridge_params(f: &F) -> BridgeParams {
    BridgeParams {
        bridge: f.bridge.clone(),
        dest_chain: 2,
        recipient: BytesN::from_array(&f.env, &[9u8; 32]),
        receive_token: BytesN::from_array(&f.env, &[8u8; 32]),
        gas: AmountSource::Bps(0),
        fee: AmountSource::Bps(0),
    }
}

/// The destination the fixture's sender always names. `bridge_params` mirrors
/// it, so a test that wants a hostile keeper changes one field and nothing else.
fn recipient(f: &F) -> BytesN<32> {
    BytesN::from_array(&f.env, &[9u8; 32])
}

fn receive_token(f: &F) -> BytesN<32> {
    BytesN::from_array(&f.env, &[8u8; 32])
}

fn deposit(f: &F, amount: i128) -> BytesN<32> {
    mint(&f.env, &f.usdc, &f.user, amount);
    f.client.deposit(
        &f.user,
        &f.usdc,
        &amount,
        &2,
        &recipient(f),
        &receive_token(f),
    )
}

fn past_the_delay(f: &F) {
    let now = f.env.ledger().sequence();
    f.env
        .ledger()
        .set_sequence_number(now + REFUND_DELAY_LEDGERS);
}

#[test]
fn version_is_one() {
    let f = setup();
    assert_eq!(f.client.version(), 1);
}

// ------------------------------------------------------------------ ids

#[test]
fn every_request_gets_a_distinct_id() {
    // The per-sender nonce is this contract's own and monotonic, so the same
    // sender asking twice cannot collide. NM-010 was a caller-chosen nonce.
    let f = setup();
    let a = deposit(&f, 100);
    let b = deposit(&f, 100);
    assert_ne!(a, b);
}

#[test]
fn two_senders_do_not_collide() {
    let f = setup();
    let other = Address::generate(&f.env);
    mint(&f.env, &f.usdc, &other, 100);

    let a = deposit(&f, 100);
    let b = f.client.deposit(
        &other,
        &f.usdc,
        &100,
        &2,
        &recipient(&f),
        &receive_token(&f),
    );
    assert_ne!(a, b);
}

// -------------------------------------------------------------- deposits

#[test]
fn a_deposit_escrows_without_touching_the_bridge() {
    let f = setup();
    let id = deposit(&f, 1_000);

    let record = f.client.deposit_request(&id);
    assert_eq!(record.status, DepositStatus::Pending);
    assert_eq!(record.amount, 1_000);

    assert_eq!(balance(&f.env, &f.usdc, &f.router), 1_000);
    assert_eq!(f.client.escrowed(&f.usdc), 1_000);
    // Nothing left for the bridge yet — that is what makes a refund possible.
    assert_eq!(balance(&f.env, &f.usdc, &f.bridge), 0);
}

#[test]
fn bridging_moves_the_funds_and_clears_the_escrow() {
    let f = setup();
    let id = deposit(&f, 1_000);

    f.client
        .bridge_deposit(&f.keeper, &id, &bridge_params(&f), &FOREVER);

    assert_eq!(
        f.client.deposit_request(&id).status,
        DepositStatus::Completed
    );
    assert_eq!(f.client.escrowed(&f.usdc), 0);
    assert_eq!(balance(&f.env, &f.usdc, &f.router), 0);
    assert_eq!(balance(&f.env, &f.usdc, &f.bridge), 1_000);
}

#[test]
fn a_completed_deposit_cannot_be_bridged_twice() {
    let f = setup();
    let id = deposit(&f, 1_000);
    f.client
        .bridge_deposit(&f.keeper, &id, &bridge_params(&f), &FOREVER);

    let err = f
        .client
        .try_bridge_deposit(&f.keeper, &id, &bridge_params(&f), &FOREVER)
        .err()
        .unwrap()
        .unwrap();
    assert_eq!(err, RouterError::IllegalTransition);
}

#[test]
fn a_completed_deposit_cannot_be_failed_or_refunded() {
    // Once the bridge has the funds this chain has nothing left to give.
    let f = setup();
    let id = deposit(&f, 1_000);
    f.client
        .bridge_deposit(&f.keeper, &id, &bridge_params(&f), &FOREVER);

    assert_eq!(
        f.client
            .try_fail_deposit(&f.keeper, &id)
            .err()
            .unwrap()
            .unwrap(),
        RouterError::IllegalTransition
    );
    assert_eq!(
        f.client.try_refund_deposit(&id).err().unwrap().unwrap(),
        RouterError::IllegalTransition
    );
}

// ----------------------------------------------------------- refund delay

#[test]
fn the_refund_delay_is_actually_enforced() {
    // NM-004 / NM-010: the EVM version declared the constant and never checked
    // it. This is the check.
    let f = setup();
    let id = deposit(&f, 1_000);
    f.client.fail_deposit(&f.keeper, &id);

    let err = f.client.try_refund_deposit(&id).err().unwrap().unwrap();
    assert_eq!(err, RouterError::RefundTooEarly);
    assert_eq!(f.client.escrowed(&f.usdc), 1_000);
}

#[test]
fn a_refund_lands_exactly_on_the_boundary_ledger() {
    let f = setup();
    let id = deposit(&f, 1_000);
    let refundable_at = f.client.fail_deposit(&f.keeper, &id);

    // One ledger short.
    f.env.ledger().set_sequence_number(refundable_at - 1);
    assert_eq!(
        f.client.try_refund_deposit(&id).err().unwrap().unwrap(),
        RouterError::RefundTooEarly
    );

    // Exactly on it.
    f.env.ledger().set_sequence_number(refundable_at);
    assert_eq!(f.client.refund_deposit(&id), 1_000);
}

#[test]
fn a_refund_returns_the_funds_and_clears_the_escrow() {
    let f = setup();
    let id = deposit(&f, 1_000);
    f.client.fail_deposit(&f.keeper, &id);
    past_the_delay(&f);

    f.client.refund_deposit(&id);

    assert_eq!(
        f.client.deposit_request(&id).status,
        DepositStatus::Refunded
    );
    assert_eq!(balance(&f.env, &f.usdc, &f.user), 1_000);
    assert_eq!(f.client.escrowed(&f.usdc), 0);
}

#[test]
fn a_refund_cannot_be_taken_twice() {
    let f = setup();
    let id = deposit(&f, 1_000);
    f.client.fail_deposit(&f.keeper, &id);
    past_the_delay(&f);
    f.client.refund_deposit(&id);

    assert_eq!(
        f.client.try_refund_deposit(&id).err().unwrap().unwrap(),
        RouterError::IllegalTransition
    );
}

#[test]
fn a_pending_deposit_cannot_be_refunded_without_being_failed_first() {
    let f = setup();
    let id = deposit(&f, 1_000);
    past_the_delay(&f);

    assert_eq!(
        f.client.try_refund_deposit(&id).err().unwrap().unwrap(),
        RouterError::IllegalTransition
    );
}

// ------------------------------------------------- withdraw state machine

fn requested(f: &F, amount: i128) -> BytesN<32> {
    f.client.request_withdraw(&f.user, &f.usdc, &amount)
}

#[test]
fn the_happy_path_is_request_lock_fulfil_claim() {
    let f = setup();
    let id = requested(&f, 500);
    assert_eq!(
        f.client.withdraw_request(&id).status,
        WithdrawStatus::Requested
    );

    f.client.begin_fulfill(&f.keeper, &id);
    assert_eq!(
        f.client.withdraw_request(&id).status,
        WithdrawStatus::Fulfilling
    );

    mint(&f.env, &f.usdc, &f.keeper, 480);
    f.client.fulfill_withdraw(&f.keeper, &id, &480);
    assert_eq!(
        f.client.withdraw_request(&id).status,
        WithdrawStatus::Fulfilled
    );
    assert_eq!(f.client.pending_withdraw_balance(&f.usdc), 480);

    assert_eq!(f.client.claim_withdraw(&id), 480);
    assert_eq!(
        f.client.withdraw_request(&id).status,
        WithdrawStatus::Claimed
    );
    assert_eq!(balance(&f.env, &f.usdc, &f.user), 480);
    assert_eq!(f.client.pending_withdraw_balance(&f.usdc), 0);
}

#[test]
fn cancelling_after_fulfilment_begins_is_refused() {
    // NM-017. The race is closed by `Fulfilling` existing at all: cancellation
    // is legal only from `Requested`, and the lock is taken before any funds
    // move.
    let f = setup();
    let id = requested(&f, 500);
    f.client.begin_fulfill(&f.keeper, &id);

    let err = f.client.try_cancel_withdraw(&id).err().unwrap().unwrap();
    assert_eq!(err, RouterError::LockedForFulfilment);
}

#[test]
fn cancelling_after_funds_are_committed_is_refused() {
    let f = setup();
    let id = requested(&f, 500);
    f.client.begin_fulfill(&f.keeper, &id);
    mint(&f.env, &f.usdc, &f.keeper, 500);
    f.client.fulfill_withdraw(&f.keeper, &id, &500);

    assert_eq!(
        f.client.try_cancel_withdraw(&id).err().unwrap().unwrap(),
        RouterError::LockedForFulfilment
    );
}

#[test]
fn cancelling_before_anyone_commits_works() {
    let f = setup();
    let id = requested(&f, 500);
    f.client.cancel_withdraw(&id);
    assert_eq!(
        f.client.withdraw_request(&id).status,
        WithdrawStatus::Cancelled
    );
}

#[test]
fn a_cancelled_request_cannot_be_locked_or_fulfilled() {
    let f = setup();
    let id = requested(&f, 500);
    f.client.cancel_withdraw(&id);

    assert_eq!(
        f.client
            .try_begin_fulfill(&f.keeper, &id)
            .err()
            .unwrap()
            .unwrap(),
        RouterError::IllegalTransition
    );
    assert_eq!(
        f.client
            .try_fulfill_withdraw(&f.keeper, &id, &500)
            .err()
            .unwrap()
            .unwrap(),
        RouterError::IllegalTransition
    );
}

#[test]
fn fulfilling_without_locking_first_is_refused() {
    let f = setup();
    let id = requested(&f, 500);
    mint(&f.env, &f.usdc, &f.keeper, 500);

    assert_eq!(
        f.client
            .try_fulfill_withdraw(&f.keeper, &id, &500)
            .err()
            .unwrap()
            .unwrap(),
        RouterError::IllegalTransition
    );
}

#[test]
fn claiming_before_fulfilment_is_refused() {
    let f = setup();
    let id = requested(&f, 500);

    assert_eq!(
        f.client.try_claim_withdraw(&id).err().unwrap().unwrap(),
        RouterError::IllegalTransition
    );
    f.client.begin_fulfill(&f.keeper, &id);
    assert_eq!(
        f.client.try_claim_withdraw(&id).err().unwrap().unwrap(),
        RouterError::IllegalTransition
    );
}

#[test]
fn a_claim_cannot_be_taken_twice() {
    let f = setup();
    let id = requested(&f, 500);
    f.client.begin_fulfill(&f.keeper, &id);
    mint(&f.env, &f.usdc, &f.keeper, 500);
    f.client.fulfill_withdraw(&f.keeper, &id, &500);
    f.client.claim_withdraw(&id);

    assert_eq!(
        f.client.try_claim_withdraw(&id).err().unwrap().unwrap(),
        RouterError::IllegalTransition
    );
}

#[test]
fn locking_twice_is_refused() {
    let f = setup();
    let id = requested(&f, 500);
    f.client.begin_fulfill(&f.keeper, &id);

    assert_eq!(
        f.client
            .try_begin_fulfill(&f.keeper, &id)
            .err()
            .unwrap()
            .unwrap(),
        RouterError::IllegalTransition
    );
}

#[test]
fn an_unknown_request_is_a_typed_error() {
    let f = setup();
    let ghost = BytesN::from_array(&f.env, &[1u8; 32]);
    assert_eq!(
        f.client
            .try_withdraw_request(&ghost)
            .err()
            .unwrap()
            .unwrap(),
        RouterError::UnknownRequest
    );
    assert_eq!(
        f.client.try_deposit_request(&ghost).err().unwrap().unwrap(),
        RouterError::UnknownRequest
    );
}

// ------------------------------------------------------------- accounting

#[test]
fn rescue_cannot_take_escrowed_funds() {
    let f = setup();
    deposit(&f, 1_000);

    assert_eq!(f.client.rescuable(&f.usdc), 0);
    assert_eq!(
        f.client
            .try_rescue(&f.usdc, &f.owner, &1)
            .err()
            .unwrap()
            .unwrap(),
        RouterError::BalanceIsSpokenFor
    );
}

#[test]
fn rescue_cannot_take_a_committed_withdrawal() {
    // The accumulator the port prompt names explicitly.
    let f = setup();
    let id = requested(&f, 500);
    f.client.begin_fulfill(&f.keeper, &id);
    mint(&f.env, &f.usdc, &f.keeper, 500);
    f.client.fulfill_withdraw(&f.keeper, &id, &500);

    assert_eq!(f.client.rescuable(&f.usdc), 0);
    assert!(f.client.try_rescue(&f.usdc, &f.owner, &1).is_err());
}

#[test]
fn rescue_takes_strays_and_nothing_else() {
    let f = setup();
    deposit(&f, 1_000);
    // Sent here by mistake — spoken for by nobody.
    mint(&f.env, &f.usdc, &f.router, 250);

    assert_eq!(f.client.rescuable(&f.usdc), 250);
    f.client.rescue(&f.usdc, &f.owner, &250);

    assert_eq!(balance(&f.env, &f.usdc, &f.owner), 250);
    // The escrow is untouched and the deposit is still refundable.
    assert_eq!(f.client.escrowed(&f.usdc), 1_000);
    assert_eq!(balance(&f.env, &f.usdc, &f.router), 1_000);
}

#[test]
fn the_two_accumulators_do_not_reach_into_each_other() {
    let f = setup();
    deposit(&f, 1_000);

    let id = requested(&f, 500);
    f.client.begin_fulfill(&f.keeper, &id);
    mint(&f.env, &f.usdc, &f.keeper, 500);
    f.client.fulfill_withdraw(&f.keeper, &id, &500);

    assert_eq!(f.client.escrowed(&f.usdc), 1_000);
    assert_eq!(f.client.pending_withdraw_balance(&f.usdc), 500);
    assert_eq!(balance(&f.env, &f.usdc, &f.router), 1_500);
    assert_eq!(f.client.rescuable(&f.usdc), 0);

    // A claim reduces only its own accumulator.
    f.client.claim_withdraw(&id);
    assert_eq!(f.client.escrowed(&f.usdc), 1_000);
    assert_eq!(f.client.pending_withdraw_balance(&f.usdc), 0);
}

#[test]
fn a_refund_does_not_touch_the_pending_withdraw_balance() {
    let f = setup();
    let dep = deposit(&f, 1_000);

    let wid = requested(&f, 500);
    f.client.begin_fulfill(&f.keeper, &wid);
    mint(&f.env, &f.usdc, &f.keeper, 500);
    f.client.fulfill_withdraw(&f.keeper, &wid, &500);

    f.client.fail_deposit(&f.keeper, &dep);
    past_the_delay(&f);
    f.client.refund_deposit(&dep);

    assert_eq!(f.client.pending_withdraw_balance(&f.usdc), 500);
    assert_eq!(balance(&f.env, &f.usdc, &f.router), 500);
    // The user can still claim what was committed to them.
    assert_eq!(f.client.claim_withdraw(&wid), 500);
}

// ------------------------------------------------------------------ roles

#[test]
fn a_stranger_cannot_act_as_keeper() {
    let f = setup();
    let id = deposit(&f, 1_000);
    let stranger = Address::generate(&f.env);

    assert_eq!(
        f.client
            .try_bridge_deposit(&stranger, &id, &bridge_params(&f), &FOREVER)
            .err()
            .unwrap()
            .unwrap(),
        RouterError::NotKeeper
    );
    assert_eq!(
        f.client
            .try_fail_deposit(&stranger, &id)
            .err()
            .unwrap()
            .unwrap(),
        RouterError::NotKeeper
    );
}

#[test]
fn the_owner_overrides_the_keeper() {
    // A lost or compromised keeper key would otherwise freeze every in-flight
    // request permanently, and the funds with them.
    let f = setup();
    let id = deposit(&f, 1_000);

    f.client
        .bridge_deposit(&f.owner, &id, &bridge_params(&f), &FOREVER);
    assert_eq!(
        f.client.deposit_request(&id).status,
        DepositStatus::Completed
    );
}

#[test]
fn the_keeper_rotates_and_the_old_one_stops_working() {
    let f = setup();
    let next = Address::generate(&f.env);
    f.client.set_keeper(&next);
    assert_eq!(f.client.keeper(), next);

    let id = deposit(&f, 1_000);
    assert_eq!(
        f.client
            .try_fail_deposit(&f.keeper, &id)
            .err()
            .unwrap()
            .unwrap(),
        RouterError::NotKeeper
    );
    f.client.fail_deposit(&next, &id);
}

#[test]
fn only_the_recorded_user_can_claim_or_cancel() {
    let f = setup();
    let id = requested(&f, 500);
    f.client.begin_fulfill(&f.keeper, &id);
    mint(&f.env, &f.usdc, &f.keeper, 500);
    f.client.fulfill_withdraw(&f.keeper, &id, &500);

    // The record names the user; a claim pays them and nobody else. The auth
    // requirement is on the recorded address, not on whoever called.
    f.env.mock_auths(&[]);
    assert!(f.client.try_claim_withdraw(&id).is_err());
}

// ------------------------------------------------------------------- ttl

#[test]
fn a_request_survives_a_long_ledger_advance() {
    // The archival case. An archived record is stranded funds: the accumulator
    // still counts them and nothing can release them.
    let f = setup();
    let id = requested(&f, 500);
    f.client.begin_fulfill(&f.keeper, &id);
    mint(&f.env, &f.usdc, &f.keeper, 500);
    f.client.fulfill_withdraw(&f.keeper, &id, &500);

    // Well past the 7-day network minimum for persistent entries, and past the
    // 60-day extension threshold, but inside the 120-day bump every touch
    // applies.
    let now = f.env.ledger().sequence();
    f.env
        .ledger()
        .set_sequence_number(now + 90 * fort_common::ttl::LEDGERS_PER_DAY);

    assert_eq!(
        f.client.withdraw_request(&id).status,
        WithdrawStatus::Fulfilled
    );
    assert_eq!(f.client.claim_withdraw(&id), 500);
    assert_eq!(balance(&f.env, &f.usdc, &f.user), 500);
}

// ----------------------------------------------------------------- pause

#[test]
fn a_paused_router_accepts_nothing_new_but_still_lets_users_out() {
    let f = setup();
    let id = requested(&f, 500);
    f.client.begin_fulfill(&f.keeper, &id);
    mint(&f.env, &f.usdc, &f.keeper, 500);
    f.client.fulfill_withdraw(&f.keeper, &id, &500);

    f.client.pause();

    mint(&f.env, &f.usdc, &f.user, 100);
    assert_eq!(
        f.client
            .try_deposit(
                &f.user,
                &f.usdc,
                &100,
                &2,
                &recipient(&f),
                &receive_token(&f)
            )
            .err()
            .unwrap()
            .unwrap(),
        RouterError::Paused
    );

    // A claim is not gated on pause. Freezing a user's own committed funds is
    // the failure mode a pause is supposed to prevent, not cause.
    assert_eq!(f.client.claim_withdraw(&id), 500);
}

#[test]
fn a_paused_router_still_refunds() {
    let f = setup();
    let id = deposit(&f, 1_000);
    f.client.fail_deposit(&f.keeper, &id);
    past_the_delay(&f);
    f.client.pause();

    assert_eq!(f.client.refund_deposit(&id), 1_000);
}

// ------------------------------------------------------------- validation

#[test]
fn non_positive_amounts_are_refused() {
    let f = setup();
    assert_eq!(
        f.client
            .try_deposit(&f.user, &f.usdc, &0, &2, &recipient(&f), &receive_token(&f))
            .err()
            .unwrap()
            .unwrap(),
        RouterError::NonPositiveAmount
    );
    assert_eq!(
        f.client
            .try_request_withdraw(&f.user, &f.usdc, &0)
            .err()
            .unwrap()
            .unwrap(),
        RouterError::NonPositiveAmount
    );
}

#[test]
fn an_expired_deadline_stops_a_bridge_call() {
    let f = setup();
    let id = deposit(&f, 1_000);
    f.env.ledger().set_timestamp(1_000);

    assert_eq!(
        f.client
            .try_bridge_deposit(&f.keeper, &id, &bridge_params(&f), &999)
            .err()
            .unwrap()
            .unwrap(),
        RouterError::DeadlinePassed
    );
    // Still refundable — nothing moved.
    assert_eq!(f.client.escrowed(&f.usdc), 1_000);
}

#[test]
fn double_initialize_is_refused() {
    let f = setup();
    let other = Address::generate(&f.env);
    assert_eq!(
        f.client
            .try_initialize(&other, &other, &other)
            .err()
            .unwrap()
            .unwrap(),
        RouterError::AlreadyInitialized
    );
}

// ------------------------------------------------- NM-101 regression tests
//
// Phase 10, finding NM-101. Before the fix, `deposit` recorded only the
// destination *chain*, and `bridge_deposit` took the recipient, the receive
// token and the chain from keeper-supplied `BridgeParams` without comparing any
// of them to the request. A keeper could therefore send an escrowed deposit to
// an address of its own choosing, on a chain the sender never asked for, and
// every existing check still passed: the router's balance fell by exactly the
// escrowed amount, the bridge was allowlisted, and the adapter reported
// `ValueKind::None`.
//
// Each test below fails on the pre-fix code — the calls succeed — and the
// assertion that catches it is on where the value went, not on the error.

/// The recipient the sender named is the recipient the bridge is given.
#[test]
fn a_keeper_cannot_redirect_a_deposit_to_another_recipient() {
    let f = setup();
    let id = deposit(&f, 1_000);

    let mut hostile = bridge_params(&f);
    hostile.recipient = BytesN::from_array(&f.env, &[0xAA; 32]);

    assert_eq!(
        f.client
            .try_bridge_deposit(&f.keeper, &id, &hostile, &FOREVER)
            .err(),
        Some(Ok(RouterError::BridgeDestinationMismatch)),
        "a keeper redirected an escrowed deposit to its own recipient"
    );

    // Nothing moved, and the request is still bridgeable to the right place.
    assert_eq!(balance(&f.env, &f.usdc, &f.router), 1_000);
    assert_eq!(f.client.escrowed(&f.usdc), 1_000);
    assert_eq!(
        f.client.deposit_request(&id).status,
        DepositStatus::Pending,
        "a refused bridge attempt consumed the request"
    );
    assert!(MockBridgeClient::new(&f.env, &f.bridge).sent().is_empty());
}

/// The chain the sender named is the chain the bridge is given.
#[test]
fn a_keeper_cannot_send_a_deposit_to_a_different_chain() {
    let f = setup();
    let id = deposit(&f, 1_000);

    let mut hostile = bridge_params(&f);
    hostile.dest_chain = 99;

    assert_eq!(
        f.client
            .try_bridge_deposit(&f.keeper, &id, &hostile, &FOREVER)
            .err(),
        Some(Ok(RouterError::BridgeDestinationMismatch)),
        "a keeper bridged to a chain the sender never asked for"
    );
    assert_eq!(f.client.escrowed(&f.usdc), 1_000);
}

/// And the token the sender expects to receive on the far side.
#[test]
fn a_keeper_cannot_swap_the_receive_token() {
    let f = setup();
    let id = deposit(&f, 1_000);

    let mut hostile = bridge_params(&f);
    hostile.receive_token = BytesN::from_array(&f.env, &[0xBB; 32]);

    assert_eq!(
        f.client
            .try_bridge_deposit(&f.keeper, &id, &hostile, &FOREVER)
            .err(),
        Some(Ok(RouterError::BridgeDestinationMismatch)),
        "a keeper changed what the sender receives on the far chain"
    );
    assert_eq!(f.client.escrowed(&f.usdc), 1_000);
}

/// The matching case still works, and the bridge is handed exactly what the
/// sender named.
///
/// Without this, the three tests above are satisfied by a router that refuses
/// every bridge attempt.
#[test]
fn a_matching_bridge_call_still_goes_through_with_the_senders_destination() {
    let f = setup();
    let id = deposit(&f, 1_000);

    f.client
        .bridge_deposit(&f.keeper, &id, &bridge_params(&f), &FOREVER);

    let sent = MockBridgeClient::new(&f.env, &f.bridge).sent();
    assert_eq!(sent.len(), 1);
    let leg = sent.get(0).unwrap();
    assert_eq!(leg.recipient, BytesN::from_array(&f.env, &[9u8; 32]));
    assert_eq!(leg.destination_chain_id, 2);
    assert_eq!(leg.receive_token, BytesN::from_array(&f.env, &[8u8; 32]));
    assert_eq!(f.client.escrowed(&f.usdc), 0);
}
