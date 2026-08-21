//! The attacker in the **keeper** seat.
//!
//! The keeper is the one role FORTRESS gives to an automated party, and the one
//! whose key is most likely to be stolen: it signs continuously, from a hot
//! process, on a schedule. `THREAT-MODEL.md` owes an answer to "what can a
//! keeper-with-a-stolen-key actually do", and these are the tests behind it.
//!
//! # The two questions, kept separate
//!
//! **Can a keeper take anything?** No, and each test below ends by asserting it
//! on balances: a keeper fulfils withdrawals *out of its own pocket*
//! (`fulfill_withdraw` transfers from `caller`, deliberately), it cannot reach
//! escrow, and it cannot rescue.
//!
//! **Can a keeper grief?** Yes, and the tests say exactly how far. A keeper can
//! lock a withdrawal it never fulfils, and it can fulfil with dust. Both are
//! denial of service, neither is theft, and both have a remedy the owner
//! controls. Writing that down is more useful than pretending the surface is
//! empty — a griefing keeper is in the phase brief precisely because it is a
//! real capability rather than a hole to be closed.

use fort_cross_chain_router::WithdrawStatus;
use fort_storage::{advance, Escrow};
use soroban_sdk::testutils::Address as _;
use soroban_sdk::Address;

const AMOUNT: i128 = 10_000;

/// ★ A keeper can lock a withdrawal forever — and that is all it can do.
///
/// `begin_fulfill` moves the request to `Fulfilling`, from which
/// `cancel_withdraw` returns `LockedForFulfilment` rather than racing (the
/// NM-017 fix). A keeper that takes the lock and stops therefore strands the
/// *request*.
///
/// What it does not strand is money: `request_withdraw` moves nothing, so the
/// user's funds were never in the router to begin with. The grief costs time,
/// not value, and this asserts both halves.
#[test]
fn a_keeper_can_lock_a_withdrawal_but_not_take_anything() {
    let e = Escrow::new();
    e.mint(&e.user, AMOUNT);

    let before = e.balance(&e.user);
    let id = e.client.request_withdraw(&e.user, &e.usdc, &AMOUNT);
    e.client.begin_fulfill(&e.keeper, &id);

    // The user cannot walk away from a locked request.
    assert!(
        e.client.try_cancel_withdraw(&id).is_err(),
        "a locked request was cancellable — the fulfilment race is back"
    );
    assert_eq!(
        e.client.withdraw_request(&id).status,
        WithdrawStatus::Fulfilling
    );

    // But nothing of theirs is inside the router, and nothing is claimable by
    // anyone else.
    assert_eq!(e.balance(&e.user), before, "the lock cost the user funds");
    assert_eq!(e.balance(&e.router), 0, "the router is holding user funds");
    assert_eq!(e.client.pending_withdraw_balance(&e.usdc), 0);
    assert_eq!(e.client.rescuable(&e.usdc), 0);
}

/// The remedy: the owner rotates the keeper, and the new one finishes the job.
///
/// A capability with no remedy is a design flaw; a capability with one is an
/// operational procedure. This is the test that turns the grief above into the
/// second thing.
#[test]
fn rotating_the_keeper_unblocks_a_locked_withdrawal() {
    let e = Escrow::new();
    e.mint(&e.user, AMOUNT);

    let id = e.client.request_withdraw(&e.user, &e.usdc, &AMOUNT);
    e.client.begin_fulfill(&e.keeper, &id);

    let honest = Address::generate(&e.env);
    e.mint(&honest, AMOUNT);
    e.client.set_keeper(&honest);

    // The rogue keeper is now powerless.
    assert!(
        e.client
            .try_fulfill_withdraw(&e.keeper, &id, &AMOUNT)
            .is_err(),
        "a rotated-out keeper could still act"
    );

    // And the new one settles the request that was stuck.
    e.client.fulfill_withdraw(&honest, &id, &AMOUNT);
    let claimed = e.client.claim_withdraw(&id);

    assert_eq!(claimed, AMOUNT);
    assert_eq!(e.balance(&e.user), AMOUNT * 2, "the user was not paid");
    assert_eq!(e.balance(&e.router), 0);
    assert_eq!(e.client.pending_withdraw_balance(&e.usdc), 0);
}

/// A keeper that fulfils with dust under-delivers, out of its own pocket.
///
/// `fulfill_withdraw` takes an amount that may differ from the request — bridge
/// fees are not known when the intent is recorded — so a hostile keeper can
/// commit one unit against a ten-thousand-unit request. The claim here is that
/// the shortfall is *recorded*, that what the user can claim is what was
/// actually committed, and that the unit came from the keeper rather than from
/// anybody's escrow.
#[test]
fn a_keeper_fulfilling_with_dust_pays_it_itself() {
    let e = Escrow::new();
    e.mint(&e.keeper, AMOUNT);
    // A second user's deposit, so there is escrow in the contract for a hostile
    // keeper to try to fulfil out of.
    let other = Address::generate(&e.env);
    e.mint(&other, AMOUNT);
    e.deposit(&other, AMOUNT);

    let id = e.client.request_withdraw(&e.user, &e.usdc, &AMOUNT);
    e.client.begin_fulfill(&e.keeper, &id);
    e.client.fulfill_withdraw(&e.keeper, &id, &1);

    let record = e.client.withdraw_request(&id);
    assert_eq!(
        record.amount, AMOUNT,
        "the request forgot what was asked for"
    );
    assert_eq!(record.fulfilled, 1, "the shortfall was not recorded");

    let claimed = e.client.claim_withdraw(&id);
    assert_eq!(claimed, 1, "the user claimed more than was committed");

    // The unit came out of the keeper's balance, and the other user's escrow is
    // untouched.
    assert_eq!(e.balance(&e.keeper), AMOUNT - 1, "the keeper paid nothing");
    assert_eq!(
        e.client.escrowed(&e.usdc),
        AMOUNT,
        "a fulfilment reached somebody else's escrow"
    );
    assert_eq!(e.balance(&e.router), AMOUNT);
    assert_eq!(e.client.rescuable(&e.usdc), 0);
}

/// A keeper with nothing of its own cannot fulfil out of the router's balance.
///
/// This is the theft attempt the dust test only implies. The router is holding
/// somebody's escrowed deposit; a keeper that could mark a request fulfilled
/// without moving its own funds would be paying one user with another's money,
/// and `escrowed` would no longer be backed.
#[test]
fn a_penniless_keeper_cannot_fulfil_out_of_escrow() {
    let e = Escrow::new();
    let depositor = Address::generate(&e.env);
    e.mint(&depositor, AMOUNT);
    e.deposit(&depositor, AMOUNT);
    assert_eq!(e.balance(&e.router), AMOUNT);

    let id = e.client.request_withdraw(&e.user, &e.usdc, &AMOUNT);
    e.client.begin_fulfill(&e.keeper, &id);

    // The keeper holds nothing. The transfer is from the keeper, so it must fail
    // rather than silently sourcing the router's own balance.
    assert_eq!(e.balance(&e.keeper), 0);
    assert!(
        e.client
            .try_fulfill_withdraw(&e.keeper, &id, &AMOUNT)
            .is_err(),
        "a keeper with no funds marked a withdrawal fulfilled"
    );

    assert_eq!(
        e.client.escrowed(&e.usdc),
        AMOUNT,
        "escrow was raided to pay a withdrawal"
    );
    assert_eq!(e.client.pending_withdraw_balance(&e.usdc), 0);
    assert_eq!(e.balance(&e.router), AMOUNT);
}

/// A keeper that fails a deposit cannot keep it failed.
///
/// `fail_deposit` is keeper-gated; `refund_deposit` is **not** — it is callable
/// by anyone, and pays only the recorded sender. So a keeper that maliciously
/// fails a live deposit has delayed the sender by `REFUND_DELAY_LEDGERS` and
/// nothing more, and cannot block the refund even by refusing to act.
#[test]
fn a_keeper_that_fails_a_deposit_cannot_block_its_refund() {
    let e = Escrow::new();
    e.mint(&e.user, AMOUNT);
    let id = e.deposit(&e.user.clone(), AMOUNT);

    e.client.fail_deposit(&e.keeper, &id);
    assert!(
        e.client.try_refund_deposit(&id).is_err(),
        "a refund was payable before the delay elapsed"
    );

    advance(&e.env, fort_cross_chain_router::REFUND_DELAY_LEDGERS + 1);

    // `refund_deposit` takes no caller and requires no signature: it pays the
    // recorded sender or nobody, so a passer-by calling it is harmless — and a
    // keeper refusing to call it is powerless.
    let refunded = e.client.refund_deposit(&id);

    assert_eq!(refunded, AMOUNT);
    assert_eq!(e.balance(&e.user), AMOUNT, "the sender was not made whole");
    assert_eq!(e.balance(&e.router), 0);
    assert_eq!(e.client.escrowed(&e.usdc), 0);
}

/// A keeper cannot bridge a deposit to a bridge nobody allowlisted.
///
/// The keeper chooses `BridgeParams`, which names the bridge contract — the one
/// irreversible step in the flow. If that address were unconstrained, a stolen
/// keeper key would be a drain rather than a grief.
#[test]
fn a_keeper_cannot_bridge_through_an_unknown_bridge() {
    let e = Escrow::new();
    e.mint(&e.user, AMOUNT);
    let id = e.deposit(&e.user.clone(), AMOUNT);

    let rogue = Address::generate(&e.env);
    let mut params = e.bridge_params();
    params.bridge = rogue;

    assert!(
        e.client
            .try_bridge_deposit(&e.keeper, &id, &params, &u64::MAX)
            .is_err(),
        "a keeper bridged through an address the owner never allowlisted"
    );
    assert_eq!(
        e.balance(&e.router),
        AMOUNT,
        "the escrow moved toward an unknown bridge"
    );
    assert_eq!(e.client.escrowed(&e.usdc), AMOUNT);
}
