//! Vault ↔ `blend-supply-adapter`, end to end.
//!
//! This is the integration that was blocked. The vault could not route to a
//! position-based venue at all: a supply leg was checked against a token balance
//! that never moves, and a withdraw leg tried to transfer a position token that
//! does not exist. Both are the same assumption — that every backend yields a
//! transferable output token — and ADR-023 is what removed it.
//!
//! Everything below runs against the real adapter and a Blend pool mock faithful
//! to `submit`/`get_positions`. This file was the first to do so; the rest of
//! the suite now does too, for the reason it found: two mocks can agree about
//! `ValueKind` while the real adapter disagrees with both.

use super::*;
use blend_supply_adapter::{BlendSupplyAdapter, BlendSupplyAdapterClient};
use fort_interfaces::PoolParams;
use fort_testkit::{MockBlendPool, MockBlendPoolClient};

struct Wired {
    f: Fixture,
    pool: Address,
    adapter: Address,
}

/// Registers a real Blend adapter against a mock pool, under the vault.
fn wire(rate_bps: u32) -> Wired {
    let f = Fixture::new();

    let pool = f.env.register(MockBlendPool, ());
    MockBlendPoolClient::new(&f.env, &pool).init(&rate_bps);

    let adapter = f.env.register(BlendSupplyAdapter, ());
    let client = BlendSupplyAdapterClient::new(&f.env, &adapter);
    // The adapter serves this vault and no one else.
    client.initialize(&f.owner, &f.vault);
    client.allow_pool(&pool);

    f.client.register_protocol(&p_alpha(), &adapter);

    Wired { f, pool, adapter }
}

fn blend_params(pool: &Address) -> AdapterParams {
    AdapterParams::BlendSupply(PoolParams { pool: pool.clone() })
}

fn position(w: &Wired, of: &Address) -> i128 {
    MockBlendPoolClient::new(&w.f.env, &w.pool)
        .get_positions(of)
        .supply
        .get(w.f.usdc.clone())
        .unwrap_or(0)
}

/// A deposit routed all the way into a Blend position, with no token issued
/// anywhere along the path.
#[test]
fn a_deposit_reaches_a_blend_position() {
    let w = wire(10_000);
    w.f.fund_user(1_000);

    let mut e = position_entry(p_alpha(), 1_000, &w.f.usdc, 1_000);
    e.params = blend_params(&w.pool);

    let net = w.f.client.deposit(&w.f.user, &one(e, &w.f.env), &FOREVER);

    assert_eq!(net, 1_000);
    // The value is in the venue, credited to the user — ADR-004, and the reason
    // the vault has no balance to diff.
    assert_eq!(position(&w, &w.f.user), 1_000);
    assert_eq!(position(&w, &w.adapter), 0, "the adapter owns no position");
    assert_eq!(position(&w, &w.f.vault), 0, "nor does the vault");
    // I1 on both hops.
    assert_eq!(w.f.usdc_balance(&w.f.vault), 0);
    assert_eq!(w.f.usdc_balance(&w.adapter), 0);
    assert_eq!(w.f.usdc_balance(&w.f.user), 0);
}

/// An under-crediting pool is caught, and the bound is the caller's `min_out`
/// even though the measurement is the adapter's.
#[test]
fn an_under_crediting_pool_fails_the_leg() {
    let w = wire(5_000);
    w.f.fund_user(1_000);

    let mut e = position_entry(p_alpha(), 1_000, &w.f.usdc, 1_000);
    e.params = blend_params(&w.pool);

    assert!(w
        .f
        .client
        .try_deposit(&w.f.user, &one(e, &w.f.env), &FOREVER)
        .is_err());
    assert_eq!(position(&w, &w.f.user), 0);
    assert_eq!(w.f.usdc_balance(&w.f.vault), 0);
}

/// And back out again. `token_in` is USDC — the asset the position is
/// denominated in — and the vault transfers none of it: the pool debits the
/// position under the user's own authorization.
#[test]
fn a_withdraw_redeems_a_blend_position_without_moving_a_token_in() {
    let w = wire(10_000);
    w.f.fund_user(1_000);

    let mut supply = position_entry(p_alpha(), 1_000, &w.f.usdc, 1_000);
    supply.params = blend_params(&w.pool);
    w.f.client
        .deposit(&w.f.user, &one(supply, &w.f.env), &FOREVER);
    assert_eq!(w.f.usdc_balance(&w.f.user), 0, "nothing spendable is held");

    let e = crate::WithdrawEntry {
        protocol: p_alpha(),
        input_kind: ValueKind::Position,
        token_in: w.f.usdc.clone(),
        amount: 400,
        output_kind: ValueKind::Token,
        token_out: w.f.usdc.clone(),
        min_out: 400,
        params: blend_params(&w.pool),
    };
    w.f.client.withdraw(&w.f.user, &vec![&w.f.env, e], &FOREVER);

    assert_eq!(w.f.usdc_balance(&w.f.user), 400);
    assert_eq!(position(&w, &w.f.user), 600);
    assert_eq!(w.f.usdc_balance(&w.f.vault), 0);
    assert_eq!(w.f.usdc_balance(&w.adapter), 0);
}

/// The same withdraw described the way the vault used to describe every
/// withdraw. There is no position token to move, so the transfer would take the
/// user's spendable balance instead — and here they have none, so it fails
/// outright rather than quietly.
#[test]
fn describing_that_withdraw_as_a_token_input_fails() {
    let w = wire(10_000);
    w.f.fund_user(1_000);

    let mut supply = position_entry(p_alpha(), 1_000, &w.f.usdc, 1_000);
    supply.params = blend_params(&w.pool);
    w.f.client
        .deposit(&w.f.user, &one(supply, &w.f.env), &FOREVER);

    let e = crate::WithdrawEntry {
        protocol: p_alpha(),
        input_kind: ValueKind::Token,
        token_in: w.f.usdc.clone(),
        amount: 400,
        output_kind: ValueKind::Token,
        token_out: w.f.usdc.clone(),
        min_out: 400,
        params: blend_params(&w.pool),
    };
    assert!(w
        .f
        .client
        .try_withdraw(&w.f.user, &vec![&w.f.env, e], &FOREVER)
        .is_err());
    assert_eq!(position(&w, &w.f.user), 1_000, "the position is untouched");
}

/// Declaring the supply leg as a token output is refused by the vault, and the
/// refusal comes from the vault and the real adapter disagreeing — not from a
/// mock configured to disagree.
#[test]
fn declaring_the_supply_leg_as_a_token_output_is_refused() {
    let w = wire(10_000);
    w.f.fund_user(1_000);

    let mut e = entry(p_alpha(), 1_000, &w.f.usdc, 1_000);
    e.params = blend_params(&w.pool);

    assert_eq!(
        w.f.client
            .try_deposit(&w.f.user, &one(e, &w.f.env), &FOREVER),
        Err(Ok(E::OutputKindMismatch))
    );
    assert_eq!(position(&w, &w.f.user), 0);
}
