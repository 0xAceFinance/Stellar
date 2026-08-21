//! The position-venue path — ADR-023.
//!
//! Every test here fails, or passes for the wrong reason, against a vault that
//! assumes each backend yields a transferable output token. That assumption held
//! for as long as the only adapters were swaps and share-issuing vaults, and
//! broke the moment a real one was built against Blend, whose supply credits
//! internal accounting and puts nothing in a wallet.
//!
//! So the position side runs against `blend-supply-adapter` and a faithful pool,
//! and the token side against `sep56-vault-adapter`. The one exception is
//! `a_lying_position_adapter_is_not_caught_by_the_vault`, which needs an adapter
//! that misreports and says so.

use super::*;

/// A position leg completes with no token ever reaching the user.
///
/// The old uniform check would have called `balance(user, token_out)` before and
/// after and found it unchanged, because nothing is supposed to change — the
/// value is inside the venue.
#[test]
fn a_position_leg_settles_with_no_token_delta() {
    let f = Fixture::new();
    let v = f.add_blend(p_alpha(), 10_000);
    f.fund_user(1_000);

    let net = f.client.deposit(
        &f.user,
        &one(blend_entry(p_alpha(), 1_000, &v, 1_000), &f.env),
        &FOREVER,
    );

    assert_eq!(net, 1_000);
    // The value is in the venue, credited to the user — and to nobody else.
    assert_eq!(v.position(&f.user), 1_000);
    assert_eq!(v.position(&v.adapter), 0);
    assert_eq!(v.position(&f.vault), 0);
    // Nothing came back to the wallet, and that is the correct outcome.
    assert_eq!(f.usdc_balance(&f.user), 0);
    // I1 still holds.
    assert_eq!(f.usdc_balance(&f.vault), 0);
    assert_eq!(f.usdc_balance(&v.adapter), 0);
}

/// The regression pin: declaring a token output against a position venue is
/// refused outright rather than checked against a balance that cannot move.
#[test]
fn declaring_a_token_output_against_a_position_venue_is_refused() {
    let f = Fixture::new();
    let v = f.add_blend(p_alpha(), 10_000);
    f.fund_user(1_000);

    let e = DepositEntry {
        output_kind: ValueKind::Token,
        ..blend_entry(p_alpha(), 1_000, &v, 1_000)
    };
    assert_eq!(
        f.client.try_deposit(&f.user, &one(e, &f.env), &FOREVER),
        Err(Ok(E::OutputKindMismatch))
    );
    assert_eq!(v.position(&f.user), 0);
}

/// And the other direction, which is the one that matters for safety: an adapter
/// cannot answer `Position` to a leg the caller declared as `Token` and so opt
/// itself out of the balance-delta check.
#[test]
fn an_adapter_cannot_declare_a_position_to_escape_measurement() {
    let f = Fixture::new();
    let v = f.add_sep56(p_alpha(), 10_000);
    f.fund_user(1_000);

    let e = DepositEntry {
        output_kind: ValueKind::Position,
        ..sep56_entry(p_alpha(), 1_000, &v, 1_000)
    };
    assert_eq!(
        f.client.try_deposit(&f.user, &one(e, &f.env), &FOREVER),
        Err(Ok(E::OutputKindMismatch))
    );
}

/// `min_out` is the only bound on a leg the vault cannot measure, so zero is not
/// an acceptable value for it. Rejected before the adapter is even called.
#[test]
fn a_position_leg_requires_a_positive_min_out() {
    let f = Fixture::new();
    let v = f.add_blend(p_alpha(), 10_000);
    f.fund_user(1_000);

    assert_eq!(
        f.client.try_deposit(
            &f.user,
            &one(blend_entry(p_alpha(), 1_000, &v, 0), &f.env),
            &FOREVER
        ),
        Err(Ok(E::PositionRequiresMinOut))
    );
    // Rejected before dispatch, not after: the venue never saw the call, and the
    // user's funds never left.
    assert_eq!(v.position(&f.user), 0);
    assert_eq!(f.usdc_balance(&f.user), 1_000);
}

/// An under-crediting position venue is still caught. The measurement is the
/// adapter's; the bound is the caller's.
#[test]
fn a_position_leg_is_bounded_by_min_out() {
    let f = Fixture::new();
    let v = f.add_blend(p_alpha(), 5_000);
    f.fund_user(1_000);

    assert!(f
        .client
        .try_deposit(
            &f.user,
            &one(blend_entry(p_alpha(), 1_000, &v, 1_000), &f.env),
            &FOREVER
        )
        .is_err());
    assert_eq!(v.position(&f.user), 0);
    assert_eq!(f.usdc_balance(&f.vault), 0);
}

/// **The honest limit of the position path, written down as a test.**
///
/// A position adapter that overstates the delta is *not* caught here. There is
/// no balance to contradict it and the venue's accounting is only reachable
/// through the adapter itself. What holds the leg up is the owner-gated registry
/// that admitted the adapter and the adapter's own before/after measurement
/// (ADR-007) — not anything the vault can check.
///
/// This is the one place a hostile adapter is the point rather than a
/// convenience: a real one reports the position delta it measured, so it cannot
/// overstate, and the gap being pinned here would be invisible. Stating it as a
/// passing test rather than a comment means it cannot quietly stop being true —
/// if a future change claims to verify positions, this test breaks and someone
/// has to explain how.
#[test]
fn a_lying_position_adapter_is_not_caught_by_the_vault() {
    let f = Fixture::new();
    f.add_hostile(
        p_alpha(),
        &f.usdc,
        HostileBehaviour::LieAboutPosition(20_000),
    );
    f.fund_user(1_000);

    // Claims twice the position it could possibly have opened, and is believed.
    f.client.deposit(
        &f.user,
        &one(position_entry(p_alpha(), 1_000, &f.usdc, 2_000), &f.env),
        &FOREVER,
    );

    assert_eq!(f.usdc_balance(&f.user), 0);
}

/// `ValueKind::None` exists on the interface for executors — a repay produces
/// nothing. A vault leg that produces nothing has taken a fee for no delivery,
/// so it is refused rather than accepted with no check attached.
#[test]
fn a_leg_that_produces_nothing_is_rejected() {
    let f = Fixture::new();
    let v = f.add_sep56(p_alpha(), 10_000);
    f.fund_user(1_000);

    let e = DepositEntry {
        output_kind: ValueKind::None,
        ..sep56_entry(p_alpha(), 1_000, &v, 0)
    };
    assert_eq!(
        f.client.try_deposit(&f.user, &one(e, &f.env), &FOREVER),
        Err(Ok(E::UnsupportedEntryKind))
    );
}

// ------------------------------------------------------------------ withdraw

/// The withdraw-side half of the same assumption, and the more dangerous half.
///
/// Redeeming a Blend position means `token_in` is the *denomination asset* — the
/// user's spendable USDC — not a position token. Transferring it to the adapter
/// would hand over the user's own balance having redeemed nothing. So a position
/// input transfers nothing; the backend debits the position under the user's
/// authorization.
#[test]
fn a_position_withdraw_moves_no_token_from_the_user() {
    let f = Fixture::new();
    let v = f.add_blend(p_alpha(), 10_000);
    // A position to redeem out of, and a spendable balance that must survive the
    // call untouched.
    f.fund_user(500);
    f.client.deposit(
        &f.user,
        &one(blend_entry(p_alpha(), 500, &v, 500), &f.env),
        &FOREVER,
    );
    mint(&f.env, &f.usdc, &f.user, 100);

    let e = crate::WithdrawEntry {
        protocol: p_alpha(),
        input_kind: ValueKind::Position,
        token_in: f.usdc.clone(),
        amount: 500,
        output_kind: ValueKind::Token,
        token_out: f.usdc.clone(),
        min_out: 500,
        params: v.params(),
    };
    f.client.withdraw(&f.user, &vec![&f.env, e], &FOREVER);

    assert_eq!(f.usdc_balance(&f.user), 600, "100 kept plus 500 redeemed");
    assert_eq!(v.position(&f.user), 0);
    assert_eq!(f.usdc_balance(&f.vault), 0);
}

/// The same entry described as a token input is what the vault used to do to
/// every withdraw: it tries to move 500 of a balance the user holds 100 of.
#[test]
fn the_same_withdraw_described_as_a_token_input_fails() {
    let f = Fixture::new();
    let v = f.add_blend(p_alpha(), 10_000);
    f.fund_user(500);
    f.client.deposit(
        &f.user,
        &one(blend_entry(p_alpha(), 500, &v, 500), &f.env),
        &FOREVER,
    );
    mint(&f.env, &f.usdc, &f.user, 100);

    let e = crate::WithdrawEntry {
        protocol: p_alpha(),
        input_kind: ValueKind::Token,
        token_in: f.usdc.clone(),
        amount: 500,
        output_kind: ValueKind::Token,
        token_out: f.usdc.clone(),
        min_out: 500,
        params: v.params(),
    };
    assert!(f
        .client
        .try_withdraw(&f.user, &vec![&f.env, e], &FOREVER)
        .is_err());
    assert_eq!(f.usdc_balance(&f.user), 100);
    assert_eq!(v.position(&f.user), 500, "the position is untouched");
}

#[test]
fn a_withdraw_input_of_none_is_rejected() {
    let f = Fixture::new();
    let v = f.add_blend(p_alpha(), 10_000);

    let e = crate::WithdrawEntry {
        protocol: p_alpha(),
        input_kind: ValueKind::None,
        token_in: f.usdc.clone(),
        amount: 500,
        output_kind: ValueKind::Token,
        token_out: f.usdc.clone(),
        min_out: 0,
        params: v.params(),
    };
    assert_eq!(
        f.client.try_withdraw(&f.user, &vec![&f.env, e], &FOREVER),
        Err(Ok(E::UnsupportedEntryKind))
    );
}

// ----------------------------------------------------------------- rebalance

/// The redeem leg's form is pinned, not caller-declared: leg 2 spends its
/// proceeds, so they have to arrive as spendable base asset. A source venue that
/// answers with a position has funded nothing, and the vault's balance delta
/// would read zero while the adapter reported success.
///
/// Reaching that check needs an adapter that answers `Position` to a leg
/// declared `Token`, which is a misreport — so a hostile adapter, deliberately.
#[test]
fn the_redeem_leg_must_return_a_token_not_a_position() {
    let f = Fixture::new();
    let position = f.out_token(&f.admin);
    let to = f.add_sep56(p_beta(), 10_000);
    f.add_hostile(
        p_alpha(),
        &f.usdc,
        HostileBehaviour::LieAboutPosition(10_000),
    );

    mint(&f.env, &position, &f.user, 1_000);

    let e = crate::RebalanceEntry {
        from_protocol: p_alpha(),
        to_protocol: p_beta(),
        from_input_kind: ValueKind::Token,
        token_in: position.clone(),
        amount: 1_000,
        min_intermediate: 1_000,
        to_output_kind: ValueKind::Token,
        token_out: to.vault.clone(),
        min_out: 1_000,
        from_params: AdapterParams::None,
        to_params: to.params(),
    };
    assert_eq!(
        f.client.try_rebalance(&f.user, &vec![&f.env, e], &FOREVER),
        Err(Ok(E::OutputKindMismatch))
    );
    assert_eq!(balance(&f.env, &position, &f.user), 1_000);
}

/// Moving out of a position venue is **refused**, and refused before anything
/// moves.
///
/// This test used to assert the opposite, and passed, because the stand-in
/// adapter it ran against paid out whoever was named as beneficiary. A real
/// position-based adapter reads that same argument as the *position owner*
/// (ADR-004), and a rebalance names the **vault** there so the proceeds can fund
/// the deposit leg — so the redeem would debit an empty vault position.
///
/// The integration tier caught it against a real `blend-supply-adapter`
/// (`fort_integration::rebalancing_out_of_a_position_input_is_refused_up_front`).
/// ADR-028 resolved it as out of scope, so the vault now says so up front with a
/// typed error instead of failing deep inside an adapter.
#[test]
fn a_rebalance_cannot_start_from_a_position_venue() {
    let f = Fixture::new();
    let from = f.add_blend(p_alpha(), 10_000);
    let to = f.add_sep56(p_beta(), 10_000);

    let e = crate::RebalanceEntry {
        from_protocol: p_alpha(),
        to_protocol: p_beta(),
        from_input_kind: ValueKind::Position,
        token_in: f.usdc.clone(),
        amount: 1_000,
        min_intermediate: 1_000,
        to_output_kind: ValueKind::Token,
        token_out: to.vault.clone(),
        min_out: 1_000,
        from_params: from.params(),
        to_params: to.params(),
    };
    let err = f
        .client
        .try_rebalance(&f.user, &vec![&f.env, e], &FOREVER)
        .err()
        .unwrap()
        .unwrap();
    assert_eq!(err, VaultError::RebalanceFromPositionUnsupported);

    // Nothing moved, including the leg that would have succeeded.
    assert_eq!(to.shares(&f.user), 0);
    assert_eq!(f.usdc_balance(&f.vault), 0);
}
