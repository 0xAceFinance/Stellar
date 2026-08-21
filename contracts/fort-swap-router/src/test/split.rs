//! The BPS split: I12, per-leg floors, and the ADR-023 output forms.

use super::*;

/// Two real SEP-56 venues to split into.
fn three_way(f: &Fixture) -> (Venue, Venue) {
    let a = f.add_sep56(p_alpha(), 10_000);
    let b = f.add_sep56(p_beta(), 10_000);
    (a, b)
}

/// I12. Parts sum to the net exactly, with the remainder on the last entry.
#[test]
fn the_split_sums_to_the_net_exactly() {
    let f = Fixture::new(10_000);
    let (a, b) = three_way(&f);
    f.fund_user(1_000);

    // 3333 / 6667 over 1_000 leaves a remainder that must not vanish.
    let entries = vec![
        &f.env,
        sep56_entry(p_alpha(), 3_333, &a, 0),
        sep56_entry(p_beta(), 6_667, &b, 0),
    ];
    let net = f
        .client
        .swap_and_split(&f.user, &f.xlm, &1_000, &leg(&f, 1_000), &entries, &FOREVER);

    let got_a = a.shares(&f.user);
    let got_b = b.shares(&f.user);
    assert_eq!(got_a + got_b, net, "no dust may be created or destroyed");
    assert_eq!(got_a, 333);
    assert_eq!(got_b, 667, "the remainder lands on the last entry");
    assert_eq!(f.usdc_balance(&f.router), 0);
}

/// A bps share that rounds to zero against a small swap output is refused by
/// the router, not by the adapter. ADR-042.
///
/// The sibling of the vault's `an_entry_whose_share_rounds_to_zero_is_refused_
/// by_the_vault`: here the shares are basis points rather than weights, and the
/// output being split is measured rather than given, so the caller cannot know
/// in advance that a leg will empty. `1 bps` of a net of `99` is zero.
#[test]
fn a_bps_share_that_rounds_to_zero_is_refused_by_the_router() {
    let f = Fixture::new(10_000);
    let (a, b) = three_way(&f);
    f.fund_user(99);

    let entries = vec![
        &f.env,
        sep56_entry(p_alpha(), 1, &a, 0),
        sep56_entry(p_beta(), 9_999, &b, 0),
    ];

    assert_eq!(
        f.client
            .try_swap_and_split(&f.user, &f.xlm, &99, &leg(&f, 99), &entries, &FOREVER),
        Err(Ok(E::EntryRoundsToZero))
    );

    // I3, and I1: the swap is rolled back with the split.
    assert_eq!(f.usdc_balance(&f.router), 0);
    assert_eq!(a.shares(&f.user), 0);
    assert_eq!(b.shares(&f.user), 0);
}

/// Phase 5 acceptance: basis points not summing to 10000.
#[test]
fn a_distribution_that_does_not_sum_to_10000_is_refused() {
    let f = Fixture::new(10_000);
    let (a, b) = three_way(&f);
    f.fund_user(1_000);

    for (x, y) in [(5_000u32, 4_000u32), (5_000, 6_000)] {
        let entries = vec![
            &f.env,
            sep56_entry(p_alpha(), x, &a, 0),
            sep56_entry(p_beta(), y, &b, 0),
        ];
        assert_eq!(
            f.client
                .try_swap_and_split(&f.user, &f.xlm, &1_000, &leg(&f, 0), &entries, &FOREVER),
            Err(Ok(E::BpsSumMismatch))
        );
    }
    // Refused before the swap, so the user still holds their input.
    assert_eq!(f.xlm_balance(&f.user), 1_000);
}

#[test]
fn an_empty_entry_list_is_refused() {
    let f = Fixture::new(10_000);
    f.fund_user(1_000);

    let empty = Vec::<SplitEntry>::new(&f.env);
    assert_eq!(
        f.client
            .try_swap_and_split(&f.user, &f.xlm, &1_000, &leg(&f, 0), &empty, &FOREVER),
        Err(Ok(E::EmptyInput))
    );
}

#[test]
fn more_entries_than_the_cap_are_refused() {
    let f = Fixture::new(10_000);
    let (a, _) = three_way(&f);
    f.fund_user(1_000);

    let mut many = Vec::<SplitEntry>::new(&f.env);
    for _ in 0..(crate::MAX_ENTRIES + 1) {
        many.push_back(sep56_entry(p_alpha(), 1, &a, 0));
    }
    assert_eq!(
        f.client
            .try_swap_and_split(&f.user, &f.xlm, &1_000, &leg(&f, 0), &many, &FOREVER),
        Err(Ok(E::TooManyEntries))
    );
}

/// I8 on the second level: a leg that under-delivers fails even though the swap
/// itself cleared its floor.
#[test]
fn a_leg_below_its_own_floor_is_refused() {
    let f = Fixture::new(10_000);
    let a = f.add_sep56(p_alpha(), 5_000);
    f.fund_user(1_000);

    let r = f.client.try_swap_and_split(
        &f.user,
        &f.xlm,
        &1_000,
        &leg(&f, 1_000),
        &one(sep56_entry(p_alpha(), 10_000, &a, 1_000), &f.env),
        &FOREVER,
    );
    assert!(r.is_err());
    assert_eq!(a.shares(&f.user), 0);
    assert_eq!(f.usdc_balance(&f.router), 0);
}

/// An adapter that reports more than it delivered is caught by the router's own
/// balance-delta measurement (ADR-007).
///
/// **Hostile adapter, deliberately** — a real adapter reports the delta it
/// measured, so its report and reality cannot come apart, and this check would
/// have nothing to catch.
#[test]
fn a_lying_token_adapter_is_caught() {
    let f = Fixture::new(10_000);
    let a = f.out_token(&f.admin);
    f.add_hostile(p_alpha(), &a, HostileBehaviour::LieAboutOutput);
    f.fund_user(1_000);

    let r = f.client.try_swap_and_split(
        &f.user,
        &f.xlm,
        &1_000,
        &leg(&f, 1_000),
        &one(entry(p_alpha(), 10_000, &a, 1), &f.env),
        &FOREVER,
    );
    assert_eq!(r, Err(Ok(E::OutputBelowMinimum)));
}

// ------------------------------------------------------------- ADR-023 forms

/// A position leg settles with no token delta, exactly as in the vault.
#[test]
fn a_position_leg_settles_without_a_token_delta() {
    let f = Fixture::new(10_000);
    let v = f.add_blend(p_alpha(), 10_000);
    f.fund_user(1_000);

    let net = f.client.swap_and_split(
        &f.user,
        &f.xlm,
        &1_000,
        &leg(&f, 1_000),
        &one(blend_entry(p_alpha(), 10_000, &v, 1_000), &f.env),
        &FOREVER,
    );

    assert_eq!(net, 1_000);
    assert_eq!(v.position(&f.user), 1_000, "the value is in the venue");
    assert_eq!(f.usdc_balance(&f.user), 0, "nothing lands in the wallet");
    assert_eq!(f.usdc_balance(&f.router), 0);
    assert_eq!(f.usdc_balance(&v.adapter), 0);
}

#[test]
fn a_position_leg_requires_a_positive_min_out() {
    let f = Fixture::new(10_000);
    let v = f.add_blend(p_alpha(), 10_000);
    f.fund_user(1_000);

    assert_eq!(
        f.client.try_swap_and_split(
            &f.user,
            &f.xlm,
            &1_000,
            &leg(&f, 1_000),
            &one(blend_entry(p_alpha(), 10_000, &v, 0), &f.env),
            &FOREVER
        ),
        Err(Ok(E::PositionRequiresMinOut))
    );
    assert_eq!(v.position(&f.user), 0);
}

#[test]
fn a_declared_form_the_adapter_disagrees_with_is_refused() {
    let f = Fixture::new(10_000);
    let v = f.add_sep56(p_alpha(), 10_000);
    f.fund_user(1_000);

    let mut e = sep56_entry(p_alpha(), 10_000, &v, 1_000);
    e.output_kind = ValueKind::Position; // the adapter reports Token

    assert_eq!(
        f.client.try_swap_and_split(
            &f.user,
            &f.xlm,
            &1_000,
            &leg(&f, 1_000),
            &one(e, &f.env),
            &FOREVER
        ),
        Err(Ok(E::OutputKindMismatch))
    );
}

#[test]
fn a_leg_producing_nothing_is_refused() {
    let f = Fixture::new(10_000);
    let v = f.add_sep56(p_alpha(), 10_000);
    f.fund_user(1_000);

    let mut e = sep56_entry(p_alpha(), 10_000, &v, 0);
    e.output_kind = ValueKind::None;

    assert_eq!(
        f.client.try_swap_and_split(
            &f.user,
            &f.xlm,
            &1_000,
            &leg(&f, 0),
            &one(e, &f.env),
            &FOREVER
        ),
        Err(Ok(E::UnsupportedEntryKind))
    );
}
