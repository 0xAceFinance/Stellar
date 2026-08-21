//! Rebalancing between two real SEP-56 venues.
//!
//! Both legs run through `sep56-vault-adapter`: the source redeems shares into
//! the base asset held by the vault, and the target deposits that asset into a
//! second venue with the new shares going to the user. Moving *out of* a
//! position venue is a different question, and `test::kind` settles it — the
//! vault refuses it outright (ADR-028).

use super::*;

struct Pair {
    f: Fixture,
    from: Venue,
    to: Venue,
}

/// `from_rate` scales what the source venue pays out; `to_rate` what the target
/// issues. `shares` are seeded on the user, and the source venue is funded so it
/// can actually pay the redemption.
fn pair(from_rate: u32, to_rate: u32, shares: i128) -> Pair {
    let f = Fixture::new();
    let from = f.add_sep56(p_alpha(), from_rate);
    let to = f.add_sep56(p_beta(), to_rate);

    from.seed_shares(&f.user, shares);
    mint(&f.env, &f.usdc, &from.vault, shares);

    Pair { f, from, to }
}

fn mk(p: &Pair, amount: i128, min_intermediate: i128, min_out: i128) -> crate::RebalanceEntry {
    crate::RebalanceEntry {
        from_protocol: p_alpha(),
        to_protocol: p_beta(),
        from_input_kind: ValueKind::Token,
        token_in: p.from.vault.clone(),
        amount,
        min_intermediate,
        to_output_kind: ValueKind::Token,
        token_out: p.to.vault.clone(),
        min_out,
        from_params: p.from.params(),
        to_params: p.to.params(),
    }
}

#[test]
fn rebalance_moves_a_position_between_protocols() {
    let p = pair(10_000, 10_000, 1_000);
    let entries = vec![&p.f.env, mk(&p, 1_000, 1_000, 1_000)];
    p.f.client.rebalance(&p.f.user, &entries, &FOREVER);

    assert_eq!(
        p.to.shares(&p.f.user),
        1_000,
        "the new position is the user's"
    );
    assert_eq!(p.from.shares(&p.f.user), 0, "the old one is gone");
    // I1: nothing left behind on either leg, in either token.
    assert_eq!(p.f.usdc_balance(&p.f.vault), 0);
    assert_eq!(p.f.usdc_balance(&p.from.adapter), 0);
    assert_eq!(p.f.usdc_balance(&p.to.adapter), 0);
    assert_eq!(p.to.shares(&p.f.vault), 0);
}

/// The redeem leg funds the deposit leg, so it carries its own minimum. The EVM
/// build omitted slippage on one of these two legs at one point.
#[test]
fn the_redeem_leg_enforces_min_intermediate() {
    let p = pair(5_000, 10_000, 1_000);
    let entries = vec![&p.f.env, mk(&p, 1_000, 1_000, 0)];
    assert!(p
        .f
        .client
        .try_rebalance(&p.f.user, &entries, &FOREVER)
        .is_err());

    assert_eq!(p.from.shares(&p.f.user), 1_000, "the position is intact");
    assert_eq!(p.to.shares(&p.f.user), 0);
    assert_eq!(p.f.usdc_balance(&p.f.vault), 0);
}

/// And the deposit leg carries its own.
#[test]
fn the_deposit_leg_enforces_min_out() {
    let p = pair(10_000, 5_000, 1_000);
    let entries = vec![&p.f.env, mk(&p, 1_000, 1_000, 1_000)];
    assert!(p
        .f
        .client
        .try_rebalance(&p.f.user, &entries, &FOREVER)
        .is_err());

    assert_eq!(p.from.shares(&p.f.user), 1_000);
    assert_eq!(p.to.shares(&p.f.user), 0);
    assert_eq!(p.f.usdc_balance(&p.f.vault), 0);
}

#[test]
fn rebalancing_to_the_same_protocol_is_rejected() {
    let p = pair(10_000, 10_000, 100);

    let mut e = mk(&p, 100, 0, 0);
    e.to_protocol = p_alpha();
    assert_eq!(
        p.f.client
            .try_rebalance(&p.f.user, &vec![&p.f.env, e], &FOREVER),
        Err(Ok(E::RebalanceToSameProtocol))
    );
}

#[test]
fn rebalance_rejects_empty_and_non_positive() {
    let p = pair(10_000, 10_000, 100);

    let empty = Vec::<crate::RebalanceEntry>::new(&p.f.env);
    assert_eq!(
        p.f.client.try_rebalance(&p.f.user, &empty, &FOREVER),
        Err(Ok(E::EmptyInput))
    );

    let e = mk(&p, 0, 0, 0);
    assert_eq!(
        p.f.client
            .try_rebalance(&p.f.user, &vec![&p.f.env, e], &FOREVER),
        Err(Ok(E::NonPositiveEntryAmount))
    );
}

#[test]
fn rebalance_is_blocked_while_paused() {
    let p = pair(10_000, 10_000, 100);
    p.f.client.pause();

    let entries = vec![&p.f.env, mk(&p, 100, 0, 0)];
    assert_eq!(
        p.f.client.try_rebalance(&p.f.user, &entries, &FOREVER),
        Err(Ok(E::Paused))
    );
}
