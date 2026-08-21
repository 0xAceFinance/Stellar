//! The swap leg: its floor, its pinned output, and what happens to leftovers.

use super::*;

/// The happy path. One swap through the real Soroswap adapter, one destination,
/// output to the user.
#[test]
fn a_swap_then_a_single_split_reaches_the_user() {
    let f = Fixture::new(10_000);
    let v = f.add_sep56(p_alpha(), 10_000);
    f.fund_user(1_000);

    let net = f.client.swap_and_split(
        &f.user,
        &f.xlm,
        &1_000,
        &leg(&f, 1_000),
        &one(sep56_entry(p_alpha(), 10_000, &v, 1_000), &f.env),
        &FOREVER,
    );

    assert_eq!(net, 1_000);
    assert_eq!(v.shares(&f.user), 1_000);
    // I1 on every token the call touched, and on both hops.
    assert_eq!(f.usdc_balance(&f.router), 0);
    assert_eq!(f.xlm_balance(&f.router), 0);
    assert_eq!(f.xlm_balance(&f.user), 0);
    assert_eq!(f.usdc_balance(&f.swap_adapter), 0);
    assert_eq!(f.xlm_balance(&f.swap_adapter), 0);
    assert_eq!(f.usdc_balance(&v.adapter), 0);
}

/// I8. The swap's floor is the only place a bad price is catchable before it has
/// been split across every entry.
#[test]
fn the_swap_floor_is_enforced_before_anything_is_split() {
    let f = Fixture::new(5_000); // the DEX pays half
    let v = f.add_sep56(p_alpha(), 10_000);
    f.fund_user(1_000);

    let r = f.client.try_swap_and_split(
        &f.user,
        &f.xlm,
        &1_000,
        &leg(&f, 1_000),
        &one(sep56_entry(p_alpha(), 10_000, &v, 0), &f.env),
        &FOREVER,
    );
    assert!(r.is_err());
    // Nothing downstream ran, and the user still holds their input.
    assert_eq!(v.shares(&f.user), 0);
    assert_eq!(f.xlm_balance(&f.user), 1_000);
}

/// The swap's output is **pinned** to the base asset and to `Token`, not
/// declared by the caller. A position credited to the router would fund nothing,
/// and the balance delta measuring it would read zero.
///
/// Reaching that check needs an adapter that answers `Position` on a swap leg,
/// which no real one does — so a hostile adapter, deliberately.
#[test]
fn a_swap_producing_a_position_is_refused() {
    let f = Fixture::new(10_000);
    let v = f.add_sep56(p_alpha(), 10_000);
    let bad = f.add_hostile(
        p_beta(),
        &f.usdc,
        HostileBehaviour::LieAboutPosition(10_000),
    );
    let _ = bad;
    f.fund_user(1_000);

    let mut l = leg(&f, 0);
    l.protocol = p_beta();
    l.params = AdapterParams::None;

    let r = f.client.try_swap_and_split(
        &f.user,
        &f.xlm,
        &1_000,
        &l,
        &one(sep56_entry(p_alpha(), 10_000, &v, 0), &f.env),
        &FOREVER,
    );
    assert_eq!(r, Err(Ok(E::SwapMustProduceBaseAsset)));
}

/// A swap leg that produces the wrong token is caught by the same check — the
/// router names what it needs rather than believing what it is told.
///
/// The real adapter reports the token it actually swapped into, so this is
/// reached by pointing the leg's path at something other than the base asset.
#[test]
fn a_swap_producing_the_wrong_token_is_refused() {
    let f = Fixture::new(10_000);
    let v = f.add_sep56(p_alpha(), 10_000);
    let wrong = f.out_token(&f.admin);
    f.fund_user(1_000);

    let mut l = leg(&f, 0);
    l.params = AdapterParams::Soroswap(SoroswapParams {
        router: f.dex.clone(),
        path: vec![&f.env, f.xlm.clone(), wrong.clone()],
        deadline: FOREVER,
    });

    let r = f.client.try_swap_and_split(
        &f.user,
        &f.xlm,
        &1_000,
        &l,
        &one(sep56_entry(p_alpha(), 10_000, &v, 0), &f.env),
        &FOREVER,
    );
    assert_eq!(r, Err(Ok(E::SwapMustProduceBaseAsset)));
    assert_eq!(f.xlm_balance(&f.user), 1_000);
}

/// **I4, the case it exists for.** A swap adapter that spends part of its input
/// and hands the rest back. The router must return that to the user, not keep it
/// — the EVM build left exactly this stranded on two adapters.
///
/// A hostile adapter, deliberately: `soroswap-adapter` passes the full amount to
/// the DEX, so a partial spend is not something it can be configured into. The
/// router's guarantee is that it returns whatever comes back regardless of which
/// adapter produced it, and that is what is asserted here.
#[test]
fn input_the_swap_did_not_consume_goes_back_to_the_user() {
    let f = Fixture::new(10_000);
    let v = f.add_sep56(p_alpha(), 10_000);
    // Spends 60%, returns 40% to the router, and reports only what it spent.
    f.add_hostile(p_beta(), &f.usdc, HostileBehaviour::RefundInput(6_000));
    f.fund_user(1_000);

    let mut l = leg(&f, 600);
    l.protocol = p_beta();
    l.params = AdapterParams::None;

    let net = f.client.swap_and_split(
        &f.user,
        &f.xlm,
        &1_000,
        &l,
        &one(sep56_entry(p_alpha(), 10_000, &v, 600), &f.env),
        &FOREVER,
    );

    assert_eq!(net, 600, "only what the swap actually produced is split");
    assert_eq!(v.shares(&f.user), 600);
    // The 40% it did not use is back with the user, not sitting in the router.
    assert_eq!(f.xlm_balance(&f.user), 400);
    assert_eq!(f.xlm_balance(&f.router), 0);
}

/// The honest boundary of I4: the router guarantees **its own** zero residual.
///
/// Input left inside an *adapter* is invisible from here — the router can only
/// measure what it holds. That case is the adapter's own `assert_no_residual`,
/// which every real adapter in this workspace calls and which the hostile
/// adapter deliberately does not, so the gap is reachable and documented rather
/// than assumed shut.
#[test]
fn input_stranded_inside_an_adapter_is_the_adapters_own_assertion_to_catch() {
    let f = Fixture::new(10_000);
    let v = f.add_sep56(p_alpha(), 10_000);
    let keeper = f.add_hostile(p_beta(), &f.usdc, HostileBehaviour::KeepInput);
    f.fund_user(1_000);

    let mut l = leg(&f, 1_000);
    l.protocol = p_beta();
    l.params = AdapterParams::None;

    f.client.swap_and_split(
        &f.user,
        &f.xlm,
        &1_000,
        &l,
        &one(sep56_entry(p_alpha(), 10_000, &v, 1_000), &f.env),
        &FOREVER,
    );

    // The router is clean, which is all it can promise …
    assert_eq!(f.xlm_balance(&f.router), 0);
    // … and the input is sitting in the adapter, which a real one would have
    // refused to end the call holding.
    assert_eq!(f.xlm_balance(&keeper), 1_000);
}

/// A DEX outage takes the whole call down and leaves the user whole.
#[test]
fn a_failing_dex_reverts_the_whole_call() {
    let f = Fixture::new(10_000);
    let v = f.add_sep56(p_alpha(), 10_000);
    f.fund_user(1_000);
    f.set_dex_failing(true);

    let r = f.client.try_swap_and_split(
        &f.user,
        &f.xlm,
        &1_000,
        &leg(&f, 0),
        &one(sep56_entry(p_alpha(), 10_000, &v, 0), &f.env),
        &FOREVER,
    );
    assert!(r.is_err());
    assert_eq!(f.xlm_balance(&f.user), 1_000);
    assert_eq!(v.shares(&f.user), 0);
    assert_eq!(f.xlm_balance(&f.router), 0);
}

/// Swapping the base asset for itself has nothing to measure and nothing to do.
#[test]
fn swapping_the_base_asset_for_itself_is_refused() {
    let f = Fixture::new(10_000);
    let v = f.add_sep56(p_alpha(), 10_000);
    mint(&f.env, &f.usdc, &f.user, 1_000);

    let r = f.client.try_swap_and_split(
        &f.user,
        &f.usdc,
        &1_000,
        &leg(&f, 0),
        &one(sep56_entry(p_alpha(), 10_000, &v, 0), &f.env),
        &FOREVER,
    );
    assert_eq!(r, Err(Ok(E::InvalidAddress)));
}

#[test]
fn an_expired_deadline_is_refused() {
    let f = Fixture::new(10_000);
    let v = f.add_sep56(p_alpha(), 10_000);
    f.fund_user(1_000);
    f.env.ledger().with_mut(|l| l.timestamp = 1_000);

    let r = f.client.try_swap_and_split(
        &f.user,
        &f.xlm,
        &1_000,
        &leg(&f, 0),
        &one(sep56_entry(p_alpha(), 10_000, &v, 0), &f.env),
        &999,
    );
    assert_eq!(r, Err(Ok(E::DeadlineExpired)));
    assert_eq!(f.xlm_balance(&f.user), 1_000);
}

#[test]
fn a_non_positive_input_is_refused() {
    let f = Fixture::new(10_000);
    let v = f.add_sep56(p_alpha(), 10_000);

    let r = f.client.try_swap_and_split(
        &f.user,
        &f.xlm,
        &0,
        &leg(&f, 0),
        &one(sep56_entry(p_alpha(), 10_000, &v, 0), &f.env),
        &FOREVER,
    );
    assert_eq!(r, Err(Ok(E::NonPositiveAmount)));
}

#[test]
fn an_unknown_or_disabled_swap_protocol_is_refused() {
    let f = Fixture::new(10_000);
    let v = f.add_sep56(p_alpha(), 10_000);
    f.fund_user(1_000);

    let mut unknown = leg(&f, 0);
    unknown.protocol = symbol_short!("nope");
    assert_eq!(
        f.client.try_swap_and_split(
            &f.user,
            &f.xlm,
            &1_000,
            &unknown,
            &one(sep56_entry(p_alpha(), 10_000, &v, 0), &f.env),
            &FOREVER
        ),
        Err(Ok(E::UnknownProtocol))
    );

    f.client.set_protocol_enabled(&p_swap(), &false);
    assert_eq!(
        f.client.try_swap_and_split(
            &f.user,
            &f.xlm,
            &1_000,
            &leg(&f, 0),
            &one(sep56_entry(p_alpha(), 10_000, &v, 0), &f.env),
            &FOREVER
        ),
        Err(Ok(E::ProtocolDisabled))
    );
}

#[test]
fn swap_and_split_is_blocked_while_paused() {
    let f = Fixture::new(10_000);
    let v = f.add_sep56(p_alpha(), 10_000);
    f.fund_user(1_000);
    f.client.pause();

    assert_eq!(
        f.client.try_swap_and_split(
            &f.user,
            &f.xlm,
            &1_000,
            &leg(&f, 0),
            &one(sep56_entry(p_alpha(), 10_000, &v, 0), &f.env),
            &FOREVER
        ),
        Err(Ok(E::Paused))
    );
}
