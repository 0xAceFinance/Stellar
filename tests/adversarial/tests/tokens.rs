//! The attacker in the **token** seat.
//!
//! FORTRESS routes assets it did not issue. The audit checklist states the two
//! assumptions that makes load-bearing — "no assumption that `transfer` cannot
//! fail" and "balance is re-read rather than assumed" — and until now nothing
//! could test them, because the real Stellar Asset Contract cannot misbehave.
//! `fort_testkit::hostile_token` can.
//!
//! # What each test claims, and why the claim is about balances
//!
//! A reverting call is not a passing test here. A token that makes a deposit
//! fail *after* the vault has pulled the input has cost the user their funds
//! even though the error looks correct, so every test below ends by asserting
//! where the value actually is — read through `truth()`, the token's real
//! ledger, never through the `balance` it is currently reporting.

use fort_adversarial::{Hostile, HostileInput, FOREVER};
use fort_testkit::TokenBehaviour;
use soroban_sdk::vec;

const AMOUNT: i128 = 10_000;

/// Control: with an honest token the flow works.
///
/// Without this, every test below would pass against a vault that refused
/// everything, and the suite would be proving nothing.
#[test]
fn an_honest_token_deposits_normally() {
    let h = Hostile::new();
    h.fund(&h.user, AMOUNT);

    let entries = vec![&h.env, h.entry(AMOUNT, 1)];
    h.vault_client().deposit(&h.user, &entries, &FOREVER);

    assert_eq!(h.shares(&h.user), AMOUNT, "the venue issued no shares");
    assert_eq!(h.truth(&h.user), 0);
    h.assert_nothing_stranded("honest deposit");
}

/// A token that refuses every transfer cannot cost the user anything.
///
/// The first thing `deposit` does is pull the input. If that traps, nothing
/// downstream has run — but the assertion is on the balance, because "the call
/// failed" and "the user still has their money" are different claims and only
/// the second one matters.
#[test]
fn a_token_that_refuses_transfers_takes_nothing() {
    let h = Hostile::new();
    h.fund(&h.user, AMOUNT);
    h.token_client
        .set_behaviour(&TokenBehaviour::FailOnTransfer);

    let entries = vec![&h.env, h.entry(AMOUNT, 1)];
    let r = h.vault_client().try_deposit(&h.user, &entries, &FOREVER);

    assert!(
        r.is_err(),
        "a deposit of a token that cannot move succeeded"
    );
    assert_eq!(
        h.truth(&h.user),
        AMOUNT,
        "the user lost funds to a token that never moved them"
    );
    assert_eq!(h.shares(&h.user), 0, "shares were issued for nothing");
    h.assert_nothing_stranded("refused transfer");
}

/// ★ A token that dies on the **second** transfer.
///
/// This is the one a single-transfer test cannot reach. A deposit makes at
/// least two moves — the vault pulls the input, then the adapter hands it to
/// the venue — so a token that succeeds once and fails once leaves the value
/// sitting in a FORTRESS contract if anything about the call is non-atomic.
///
/// Soroban gives atomicity at the host level, and this is the test that says
/// so out loud: the failure must roll the first transfer back too, not merely
/// stop the second.
#[test]
fn a_token_that_dies_mid_flow_leaves_nothing_behind() {
    let h = Hostile::new();
    h.fund(&h.user, AMOUNT);
    h.token_client.set_behaviour(&TokenBehaviour::FailAfter(1));

    let entries = vec![&h.env, h.entry(AMOUNT, 1)];
    let r = h.vault_client().try_deposit(&h.user, &entries, &FOREVER);

    assert!(r.is_err(), "a deposit survived its token failing mid-flow");
    assert_eq!(
        h.truth(&h.user),
        AMOUNT,
        "the first transfer was not rolled back — the user's funds are stranded"
    );
    h.assert_nothing_stranded("token failed mid-flow");
}

/// ★ A token that returns cleanly and moves nothing — against the **vault**.
///
/// The most dangerous of the four, because nothing errors: every call succeeds
/// and no balance changes. What this test found is worth stating plainly rather
/// than asserting away.
///
/// **`fort-vault` does not re-measure its own pull.** `deposit` calls
/// `token.transfer(user → vault)` and then splits `total`, the figure the
/// caller asked for, rather than a measured delta. Under a silent token the
/// deposit therefore runs to completion having moved nothing, and the venue
/// issues shares against value it never received.
///
/// That is a real asymmetry, and it is a defensible one: **the vault's base
/// asset is owner-configured at `initialize`.** Reaching this state requires an
/// owner who set a hostile asset as the protocol's base, which is the
/// compromised-owner branch of `THREAT-MODEL.md` and is bounded by the
/// timelock, not by a balance check. The contract whose input token is chosen
/// *by the caller* — `fort-swap-router` — does re-measure, and
/// `the_router_measures_its_pull_rather_than_trusting_it` is the test for that.
///
/// So what this asserts is the claim that holds regardless: **no FORTRESS
/// contract keeps anything, and the user loses nothing.** The loss under a
/// silent token falls on the venue that issued shares, not on the protocol or
/// its users.
#[test]
fn a_silent_token_cannot_take_anything_from_a_user_or_strand_it() {
    let h = Hostile::new();
    h.fund(&h.user, AMOUNT);
    h.token_client
        .set_behaviour(&TokenBehaviour::SilentTransfer);

    let entries = vec![&h.env, h.entry(AMOUNT, 1)];
    let _ = h.vault_client().try_deposit(&h.user, &entries, &FOREVER);

    assert_eq!(
        h.truth(&h.user),
        AMOUNT,
        "a token that moves nothing still cost the user something"
    );
    h.assert_nothing_stranded("silent transfer");
}

/// ★ The router measures what it pulled instead of trusting the request.
///
/// `token_in` here is caller-supplied — any address, per call, with no owner in
/// the loop — so the router re-reads its own balance after the pull and swaps
/// the measured figure:
///
/// ```text
/// in_token.transfer(&user, &here, &amount_in);
/// let held = in_token.balance(&here);      // <- the defence
/// ```
///
/// Under a silent token that reads zero, so nothing is swapped, nothing is
/// split, and the call cannot claim an output it never had. This is the
/// difference between "the transfer did not revert" and "the value arrived",
/// and it is the whole reason I6 is written as a measurement rather than as
/// trust in a return value.
#[test]
fn the_router_measures_its_pull_rather_than_trusting_it() {
    let h = HostileInput::new();
    h.token_in_client.mint(&h.user, &AMOUNT);
    h.token_in_client
        .set_behaviour(&TokenBehaviour::SilentTransfer);

    let r = h.router_client().try_swap_and_split(
        &h.user,
        &h.token_in,
        &AMOUNT,
        &h.swap_leg(1),
        &h.split(),
        &FOREVER,
    );

    assert!(r.is_err(), "the router swapped an input that never arrived");
    assert_eq!(
        h.shares(&h.user),
        0,
        "shares were issued against a pull of nothing"
    );
    assert_eq!(
        h.truth(&h.user),
        AMOUNT,
        "the user's real balance moved under a token that moves nothing"
    );
}

/// The same defence, stated as the positive case: an honest token of the same
/// shape goes through.
///
/// Without it, the test above is satisfied by a router that refuses every token
/// it did not issue.
#[test]
fn the_router_accepts_an_honest_caller_supplied_token() {
    let h = HostileInput::new();
    h.token_in_client.mint(&h.user, &AMOUNT);

    let net = h.router_client().swap_and_split(
        &h.user,
        &h.token_in,
        &AMOUNT,
        &h.swap_leg(1),
        &h.split(),
        &FOREVER,
    );

    assert_eq!(net, AMOUNT, "a 1:1 swap produced something else");
    assert_eq!(h.shares(&h.user), AMOUNT);
    assert_eq!(h.truth(&h.user), 0, "the input did not leave the user");
}

/// A token that inflates every balance it reports.
///
/// The vault reads balances to measure deltas and to assert it holds nothing at
/// the end (I1). A token reporting double makes both readings wrong in the same
/// direction, and the sweep is what has to catch it: a vault that "holds"
/// value it cannot account for must refuse rather than proceed.
#[test]
fn a_token_that_inflates_balances_cannot_extract_value() {
    let h = Hostile::new();
    h.fund(&h.user, AMOUNT);
    h.token_client
        .set_behaviour(&TokenBehaviour::OverstateBalance(20_000));

    let entries = vec![&h.env, h.entry(AMOUNT, 1)];
    let r = h.vault_client().try_deposit(&h.user, &entries, &FOREVER);

    // Whatever the vault decided, the real ledger must show the attacker gained
    // nothing: either the deposit went through honestly (real value moved, real
    // shares issued) or it was refused and the user still holds their funds.
    let real_user = h.truth(&h.user);
    let shares = h.shares(&h.user);
    if r.is_ok() {
        assert_eq!(
            real_user + shares,
            AMOUNT,
            "an inflated balance turned {AMOUNT} into {} of value",
            real_user + shares
        );
    } else {
        assert_eq!(real_user, AMOUNT, "a refused deposit still cost the user");
    }
    h.assert_nothing_stranded("inflated balances");
}

/// A token that turns hostile **between** two user calls.
///
/// A protocol that only survives tokens which were hostile from the start has
/// not survived much: a real issuer freezing an account, or adding a fee, does
/// it to a position that already exists. The claim is that a deposit made under
/// an honest token is not retroactively damaged — the shares are still the
/// user's, and the vault still holds nothing.
#[test]
fn a_token_that_turns_hostile_later_cannot_reach_a_settled_position() {
    let h = Hostile::new();
    h.fund(&h.user, AMOUNT);

    let entries = vec![&h.env, h.entry(AMOUNT, 1)];
    h.vault_client().deposit(&h.user, &entries, &FOREVER);
    let settled = h.shares(&h.user);
    assert_eq!(settled, AMOUNT);

    h.token_client
        .set_behaviour(&TokenBehaviour::FailOnTransfer);

    // The withdrawal cannot complete — the venue has to pay the user in a token
    // that now refuses to move — but nothing about the failure may consume the
    // user's shares.
    let out = vec![
        &h.env,
        fort_vault::WithdrawEntry {
            protocol: h.key(),
            input_kind: fort_interfaces::ValueKind::Token,
            token_in: h.sep56.clone(),
            amount: settled,
            output_kind: fort_interfaces::ValueKind::Token,
            token_out: h.token.clone(),
            min_out: 1,
            params: h.params(),
        },
    ];
    let r = h.vault_client().try_withdraw(&h.user, &out, &FOREVER);

    assert!(
        r.is_err(),
        "a withdrawal paid out in a token that cannot move"
    );
    assert_eq!(
        h.shares(&h.user),
        settled,
        "a failed withdrawal burned the user's shares"
    );
    h.assert_nothing_stranded("token turned hostile after settlement");
}

// ------------------------------------------------ NM-102 regression tests
//
// Phase 10, finding NM-102. `fort-cross-chain-router` is the one contract that
// custodies user funds, and its solvency rests on a single equation:
//
//     router balance  ==  escrowed + pending_withdraw
//
// `deposit` used to credit `escrowed` with the amount the sender *asked* to
// escrow rather than the amount that *arrived*. Against a fee-on-transfer
// token — the most common non-standard asset there is — those differ, and the
// accumulator then claims more than the contract holds. Every downstream
// consequence follows from that one gap: the refund transfer traps for want of
// funds, `rescuable` goes negative, and the tier-7 invariant that the whole
// escrow tier is built on stops holding.

use fort_adversarial::escrow::HostileEscrow;

/// A fee-on-transfer token cannot make the router claim more than it holds.
#[test]
fn escrow_records_what_arrived_not_what_was_asked_for() {
    let h = HostileEscrow::new();
    h.fund(&h.user, 10_000);
    // 1% taken by the issuer on every transfer.
    h.token_client
        .set_behaviour(&fort_testkit::TokenBehaviour::TransferBps(9_900));

    let id = h.deposit(&h.user.clone(), 10_000);

    let held = h.truth(&h.router);
    let escrowed = h.client.escrowed(&h.token);
    assert_eq!(
        escrowed, held,
        "escrowed {escrowed} against a real balance of {held} — the router is \
         accounting for value it never received"
    );
    assert_eq!(
        h.client.deposit_request(&id).amount,
        held,
        "the request records more than arrived, so the refund cannot be paid"
    );
    assert_eq!(h.client.rescuable(&h.token), 0);
}

/// And the refund of such a deposit actually pays out.
///
/// This is the consequence the accounting gap produces: a refund is a transfer
/// of the recorded amount, and a recorded amount larger than the balance is a
/// transfer that traps — user funds stuck in the contract with no path out.
#[test]
fn a_short_deposit_can_still_be_refunded_in_full() {
    let h = HostileEscrow::new();
    h.fund(&h.user, 10_000);
    h.token_client
        .set_behaviour(&fort_testkit::TokenBehaviour::TransferBps(9_900));

    let id = h.deposit(&h.user.clone(), 10_000);
    let escrowed = h.client.escrowed(&h.token);

    h.client.fail_deposit(&h.keeper, &id);
    h.past_the_refund_delay();
    let refunded = h.client.refund_deposit(&id);

    assert_eq!(refunded, escrowed, "the refund did not return the escrow");
    assert_eq!(h.truth(&h.router), 0, "the router kept part of a refund");
    assert_eq!(h.client.escrowed(&h.token), 0);
}
