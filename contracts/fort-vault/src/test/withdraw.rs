//! The withdraw path, against a real `sep56-vault-adapter`.
//!
//! A SEP-56 vault is its own share token, so a redemption is a genuine two-token
//! movement: the shares go from the user to the adapter, the adapter redeems
//! them, and the underlying is paid straight to the user. The position-input
//! case — where there is no token to move at all — is `test::blend` and
//! `test::kind`.

use super::*;

/// Sets up a venue and gives the user shares to redeem, without routing a
/// deposit first: this file is about the way out.
fn funded(rate_bps: u32, shares: i128) -> (Fixture, Venue) {
    let f = Fixture::new();
    let v = f.add_sep56(p_alpha(), rate_bps);
    v.seed_shares(&f.user, shares);
    // The venue pays the underlying out of its own holdings.
    mint(&f.env, &f.usdc, &v.vault, shares);
    (f, v)
}

fn redeem(v: &Venue, usdc: &Address, amount: i128, min_out: i128) -> crate::WithdrawEntry {
    crate::WithdrawEntry {
        protocol: p_alpha(),
        input_kind: ValueKind::Token,
        token_in: v.vault.clone(),
        amount,
        output_kind: ValueKind::Token,
        token_out: usdc.clone(),
        min_out,
        params: v.params(),
    }
}

#[test]
fn withdraw_returns_the_base_asset_to_the_user() {
    let (f, v) = funded(10_000, 500);

    let entries = vec![&f.env, redeem(&v, &f.usdc, 500, 500)];
    f.client.withdraw(&f.user, &entries, &FOREVER);

    assert_eq!(f.usdc_balance(&f.user), 500);
    assert_eq!(v.shares(&f.user), 0, "the shares were burned");
    // I1 on both hops: neither the vault nor the adapter kept a share or a coin.
    assert_eq!(v.shares(&f.vault), 0);
    assert_eq!(v.shares(&v.adapter), 0);
    assert_eq!(f.usdc_balance(&f.vault), 0);
    assert_eq!(f.usdc_balance(&v.adapter), 0);
}

#[test]
fn withdraw_enforces_min_out() {
    // The venue pays half of what the shares are nominally worth.
    let (f, v) = funded(5_000, 500);

    let entries = vec![&f.env, redeem(&v, &f.usdc, 500, 500)];
    assert!(f.client.try_withdraw(&f.user, &entries, &FOREVER).is_err());

    // Nothing partial survived: the shares are back with the user, unburned.
    assert_eq!(v.shares(&f.user), 500);
    assert_eq!(f.usdc_balance(&f.user), 0);
}

#[test]
fn withdraw_rejects_empty_and_over_cap_and_non_positive() {
    let (f, v) = funded(10_000, 500);

    let empty = Vec::<crate::WithdrawEntry>::new(&f.env);
    assert_eq!(
        f.client.try_withdraw(&f.user, &empty, &FOREVER),
        Err(Ok(E::EmptyInput))
    );

    let mut too_many = Vec::<crate::WithdrawEntry>::new(&f.env);
    for _ in 0..(crate::MAX_ENTRIES + 1) {
        too_many.push_back(redeem(&v, &f.usdc, 1, 0));
    }
    assert_eq!(
        f.client.try_withdraw(&f.user, &too_many, &FOREVER),
        Err(Ok(E::TooManyEntries))
    );

    assert_eq!(
        f.client
            .try_withdraw(&f.user, &vec![&f.env, redeem(&v, &f.usdc, 0, 0)], &FOREVER),
        Err(Ok(E::NonPositiveEntryAmount))
    );
}

/// The share token is not a second name for something else: naming the
/// underlying as `token_in` on a redeem is refused by the adapter, because a
/// SEP-56 vault *is* its share token and any other address is forgeable.
#[test]
fn redeeming_against_the_wrong_token_in_is_refused() {
    let (f, v) = funded(10_000, 500);

    let mut e = redeem(&v, &f.usdc, 500, 0);
    e.token_in = f.usdc.clone();
    assert!(f
        .client
        .try_withdraw(&f.user, &vec![&f.env, e], &FOREVER)
        .is_err());
    assert_eq!(v.shares(&f.user), 500, "the shares are untouched");
}

#[test]
fn withdraw_is_blocked_while_paused() {
    let (f, v) = funded(10_000, 100);
    f.client.pause();

    let entries = vec![&f.env, redeem(&v, &f.usdc, 100, 0)];
    assert_eq!(
        f.client.try_withdraw(&f.user, &entries, &FOREVER),
        Err(Ok(E::Paused))
    );
}
