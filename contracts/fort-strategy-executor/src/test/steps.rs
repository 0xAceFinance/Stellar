//! Step semantics: chaining, bounds, forms, and the failure cases.

use super::*;

/// Two swap steps chained by a live balance read — the shape the whole contract
/// exists for, through the real Soroswap adapter on both legs.
#[test]
fn steps_chain_through_the_executors_live_balance() {
    let f = Fixture::new();
    let mid = f.token();
    let out = f.token();
    f.add_swap(p_a());
    f.add_swap(p_b());
    f.fund_user(1_000);

    let steps = vec![
        &f.env,
        step(&f, p_a(), &f.usdc, StepAmount::Full, &mid, 1_000),
        terminal(&f, p_b(), &mid, StepAmount::Full, &out, 1_000),
    ];
    let n = f
        .client
        .execute_strategy(&f.user, &f.usdc, &1_000, &steps, &none(&f.env), &FOREVER);

    assert_eq!(n, 2);
    assert_eq!(balance(&f.env, &out, &f.user), 1_000);
    // I1: the executor kept none of the three tokens it touched.
    assert_eq!(f.usdc_balance(&f.executor), 0);
    assert_eq!(balance(&f.env, &mid, &f.executor), 0);
    assert_eq!(balance(&f.env, &out, &f.executor), 0);
}

/// A step that under-produces shrinks the next leg rather than failing it. This
/// is why steps read balances instead of naming figures.
#[test]
fn a_short_step_shrinks_the_next_one_instead_of_breaking_it() {
    let f = Fixture::new();
    let mid = f.token();
    let out = f.token();
    // The first leg prices at half, against a DEX of its own.
    let (_, half_dex) = f.add_swap_at(p_a(), 5_000);
    f.add_swap(p_b());
    f.fund_user(1_000);

    let mut first = step(&f, p_a(), &f.usdc, StepAmount::Full, &mid, 500);
    first.params = swap_params(&f, &half_dex, &f.usdc, &mid);

    let steps = vec![
        &f.env,
        first,
        terminal(&f, p_b(), &mid, StepAmount::Full, &out, 500),
    ];
    f.client
        .execute_strategy(&f.user, &f.usdc, &1_000, &steps, &none(&f.env), &FOREVER);

    assert_eq!(balance(&f.env, &out, &f.user), 500);
}

#[test]
fn a_bps_step_takes_a_fraction_of_the_live_balance() {
    let f = Fixture::new();
    let out = f.token();
    f.add_swap(p_a());
    f.fund_user(1_000);

    let steps = vec![
        &f.env,
        terminal(&f, p_a(), &f.usdc, StepAmount::Bps(2_500), &out, 250),
    ];
    f.client
        .execute_strategy(&f.user, &f.usdc, &1_000, &steps, &none(&f.env), &FOREVER);

    assert_eq!(balance(&f.env, &out, &f.user), 250);
    // The untouched 750 comes back in the sweep, not stranded.
    assert_eq!(f.usdc_balance(&f.user), 750);
}

#[test]
fn a_fixed_step_larger_than_the_live_balance_is_refused() {
    let f = Fixture::new();
    let out = f.token();
    f.add_swap(p_a());
    f.fund_user(1_000);

    let steps = vec![
        &f.env,
        terminal(&f, p_a(), &f.usdc, StepAmount::Fixed(1_001), &out, 0),
    ];
    assert_eq!(
        f.client
            .try_execute_strategy(&f.user, &f.usdc, &1_000, &steps, &none(&f.env), &FOREVER),
        Err(Ok(E::InsufficientStepBalance))
    );
}

/// **I3.** A step failing mid-sequence reverts the whole strategy, including
/// the steps that had already succeeded.
#[test]
fn a_mid_sequence_failure_reverts_everything() {
    let f = Fixture::new();
    let mid = f.token();
    let out = f.token();
    f.add_swap(p_a());
    let (_, broken_dex) = f.add_swap_at(p_b(), 10_000);
    MockSoroswapRouterClient::new(&f.env, &broken_dex).set_failing(&true);
    f.fund_user(1_000);

    let mut second = terminal(&f, p_b(), &mid, StepAmount::Full, &out, 0);
    second.params = swap_params(&f, &broken_dex, &mid, &out);

    let steps = vec![
        &f.env,
        step(&f, p_a(), &f.usdc, StepAmount::Full, &mid, 1_000),
        second,
    ];
    let r =
        f.client
            .try_execute_strategy(&f.user, &f.usdc, &1_000, &steps, &none(&f.env), &FOREVER);

    assert!(r.is_err());
    // The first step's effects are gone: the user still holds the seed, and the
    // intermediate token was never issued.
    assert_eq!(f.usdc_balance(&f.user), 1_000);
    assert_eq!(balance(&f.env, &mid, &f.user), 0);
    assert_eq!(balance(&f.env, &mid, &f.executor), 0);
}

/// An adapter that reports more than it delivered is caught by the executor's
/// own per-step delta (ADR-007).
///
/// **Hostile adapter, deliberately.** A real adapter reports the delta it
/// measured itself, so its report and reality cannot come apart — and this check
/// would have nothing to catch.
#[test]
fn an_adapter_reporting_a_false_amount_is_caught() {
    let f = Fixture::new();
    let out = f.token();
    f.add_hostile(p_a(), &out, HostileBehaviour::LieAboutOutput);
    f.fund_user(1_000);

    let steps = vec![
        &f.env,
        bare_step(
            p_a(),
            Action::Swap,
            &f.usdc,
            StepAmount::Full,
            &out,
            1,
            OutputTarget::User,
        ),
    ];
    assert_eq!(
        f.client
            .try_execute_strategy(&f.user, &f.usdc, &1_000, &steps, &none(&f.env), &FOREVER),
        Err(Ok(E::OutputBelowMinimum))
    );
}

/// `token_out == token_in`, which the EVM audit called out. The per-step delta
/// handles it because it spans one call, so a pre-existing balance of the same
/// token cannot be mistaken for output.
///
/// A real swap adapter refuses this outright — `soroswap-adapter` rejects a path
/// whose ends are the same token — so the case is reached with an adapter that
/// does not, and the assertion is about the executor's measurement rather than
/// the adapter's validation.
#[test]
fn a_step_whose_output_token_equals_its_input_is_measured_correctly() {
    let f = Fixture::new();
    // Pays out usdc against a usdc input, and keeps the input: the delivery and
    // the pre-existing balance are both in the same token, which is the whole
    // point of measuring a delta over one call.
    let adapter = f.add_hostile(p_a(), &f.usdc, HostileBehaviour::KeepInput);
    f.fund_user(1_000);
    // The user already holds more of the same token elsewhere — under the EVM's
    // absolute-balance fallback this is exactly what got miscounted.
    mint(&f.env, &f.usdc, &f.user, 5_000);

    let steps = vec![
        &f.env,
        bare_step(
            p_a(),
            Action::Swap,
            &f.usdc,
            StepAmount::Full,
            &f.usdc,
            1_000,
            OutputTarget::User,
        ),
    ];
    f.client
        .execute_strategy(&f.user, &f.usdc, &1_000, &steps, &none(&f.env), &FOREVER);

    // 5_000 kept + 1_000 delivered: the floor was met by the delta alone, not by
    // the balance that was already there.
    assert_eq!(f.usdc_balance(&f.user), 6_000);
    assert_eq!(f.usdc_balance(&f.executor), 0);
    assert_eq!(f.usdc_balance(&adapter), 1_000, "the input it banked");
}

/// A token repeated across three steps. Each step measures its own delta, so
/// nothing double-counts.
#[test]
fn a_token_repeated_across_three_steps_is_not_double_counted() {
    let f = Fixture::new();
    let out = f.token();
    f.add_swap(p_a());
    f.fund_user(900);

    let steps = vec![
        &f.env,
        step(&f, p_a(), &f.usdc, StepAmount::Fixed(300), &out, 300),
        step(&f, p_a(), &f.usdc, StepAmount::Fixed(300), &out, 300),
        terminal(&f, p_a(), &f.usdc, StepAmount::Fixed(300), &out, 300),
    ];
    f.client
        .execute_strategy(&f.user, &f.usdc, &900, &steps, &none(&f.env), &FOREVER);

    // Two steps banked to the executor and were swept; one went straight out.
    assert_eq!(balance(&f.env, &out, &f.user), 900);
    assert_eq!(balance(&f.env, &out, &f.executor), 0);
}

/// **Task 5.** Output-only actions take no input transfer.
///
/// The hostile adapter is what makes this observable: it accepts the `amount` of
/// zero the executor passes for an output-only action (see the constraint pinned
/// below) and still delivers, so what the assertion measures is the executor's
/// behaviour — no transfer out, the seed untouched and swept home.
#[test]
fn an_output_only_step_transfers_no_input() {
    let f = Fixture::new();
    let out = f.inert_token();
    let adapter = f.add_hostile(p_a(), &out, HostileBehaviour::KeepInput);
    f.fund_user(1_000);

    let mut borrow = bare_step(
        p_a(),
        Action::Borrow, // takes_input() is false
        &f.usdc,
        StepAmount::Full,
        &out,
        0,
        OutputTarget::User,
    );
    borrow.min_out = 0;

    let steps = vec![&f.env, borrow];
    f.client
        .execute_strategy(&f.user, &f.usdc, &1_000, &steps, &none(&f.env), &FOREVER);

    // The adapter was handed nothing — it holds none of the seed — and the seed
    // came back to the user.
    assert_eq!(f.usdc_balance(&adapter), 0, "no input was transferred");
    assert_eq!(f.usdc_balance(&f.user), 1_000);
    assert_eq!(f.usdc_balance(&f.executor), 0);
}

/// **A constraint worth naming, and the reason this suite runs on real adapters.**
///
/// The executor passes `amount = 0` for any action where `takes_input()` is
/// false, because there is nothing to transfer. But `amount` is also the only
/// figure an adapter has to *size* the action with: `blend-strategy-adapter`
/// derives every op from it (`AmountSource::FromInput`, `Bps`) or from its own
/// balance (`Full`), and its balance for a borrow is zero. So a borrow of a
/// specific size is not expressible through `execute_strategy` at all — the real
/// adapter refuses with `AmountConversion` before touching the pool.
///
/// A stand-in adapter accepted the zero and reported a plausible borrow, so the
/// old version of this suite showed a working leveraged step that the deployed
/// pair cannot perform. Sizing an output-only action needs a separate channel —
/// a dedicated `StepAmount` for it, or the figure carried in `params` — and that
/// is a design change, not a test fix. Pinned here so it cannot be forgotten or
/// rediscovered by a user.
#[test]
fn an_output_only_step_cannot_size_itself_through_a_real_adapter() {
    let f = Fixture::new();
    let v = f.add_blend_strategy(p_a(), &f.usdc);
    f.fund_user(1_000);

    let mut borrow = terminal(&f, p_a(), &f.usdc, StepAmount::Fixed(400), &f.usdc, 400);
    borrow.action = Action::Borrow;
    borrow.params = v.strategy_params(blend_strategy_adapter::REQ_BORROW);

    let r = f.client.try_execute_strategy(
        &f.user,
        &f.usdc,
        &1_000,
        &vec![&f.env, borrow],
        &none(&f.env),
        &FOREVER,
    );
    assert!(r.is_err(), "the adapter has no amount to borrow against");
    // Nothing happened: no debt, and the seed is back with the user.
    assert_eq!(v.debt(&f.user), 0);
    assert_eq!(f.usdc_balance(&f.user), 1_000);
    assert_eq!(f.usdc_balance(&f.executor), 0);
}

// ------------------------------------------------------------- ADR-023 forms

/// **ADR-004.** A position credited to the executor would pool every user's
/// collateral in one address.
#[test]
fn a_position_step_targeting_the_executor_is_refused() {
    let f = Fixture::new();
    let v = f.add_blend(p_a(), 10_000, &f.usdc);
    f.fund_user(1_000);

    let mut s = step(&f, p_a(), &f.usdc, StepAmount::Full, &f.usdc, 1_000);
    s.action = Action::Supply;
    s.output_kind = ValueKind::Position; // output_to is Executor
    s.params = v.params();

    assert_eq!(
        f.client.try_execute_strategy(
            &f.user,
            &f.usdc,
            &1_000,
            &vec![&f.env, s],
            &none(&f.env),
            &FOREVER
        ),
        Err(Ok(E::PositionMustTargetUser))
    );
    assert_eq!(v.position(&f.executor), 0);
}

#[test]
fn a_position_step_targeting_the_user_settles() {
    let f = Fixture::new();
    let v = f.add_blend(p_a(), 10_000, &f.usdc);
    f.fund_user(1_000);

    let mut s = terminal(&f, p_a(), &f.usdc, StepAmount::Full, &f.usdc, 1_000);
    s.action = Action::Supply;
    s.output_kind = ValueKind::Position;
    s.params = v.params();

    f.client.execute_strategy(
        &f.user,
        &f.usdc,
        &1_000,
        &vec![&f.env, s],
        &none(&f.env),
        &FOREVER,
    );
    assert_eq!(v.position(&f.user), 1_000, "the value is in the venue");
    assert_eq!(f.usdc_balance(&f.user), 0);
    assert_eq!(f.usdc_balance(&f.executor), 0);
}

#[test]
fn a_position_step_requires_a_positive_min_out() {
    let f = Fixture::new();
    let v = f.add_blend(p_a(), 10_000, &f.usdc);
    f.fund_user(1_000);

    let mut s = terminal(&f, p_a(), &f.usdc, StepAmount::Full, &f.usdc, 0);
    s.action = Action::Supply;
    s.output_kind = ValueKind::Position;
    s.params = v.params();

    assert_eq!(
        f.client.try_execute_strategy(
            &f.user,
            &f.usdc,
            &1_000,
            &vec![&f.env, s],
            &none(&f.env),
            &FOREVER
        ),
        Err(Ok(E::PositionRequiresMinOut))
    );
}

#[test]
fn a_step_declaring_a_form_the_adapter_disagrees_with_is_refused() {
    let f = Fixture::new();
    let out = f.token();
    f.add_swap(p_a());
    f.fund_user(1_000);

    let mut s = terminal(&f, p_a(), &f.usdc, StepAmount::Full, &out, 1_000);
    s.output_kind = ValueKind::Position; // the adapter reports Token

    assert_eq!(
        f.client.try_execute_strategy(
            &f.user,
            &f.usdc,
            &1_000,
            &vec![&f.env, s],
            &none(&f.env),
            &FOREVER
        ),
        Err(Ok(E::OutputKindMismatch))
    );
}

// ------------------------------------------------------------------ bounds

#[test]
fn zero_steps_are_refused() {
    let f = Fixture::new();
    f.fund_user(1_000);
    assert_eq!(
        f.client.try_execute_strategy(
            &f.user,
            &f.usdc,
            &1_000,
            &Vec::<Step>::new(&f.env),
            &none(&f.env),
            &FOREVER
        ),
        Err(Ok(E::EmptyInput))
    );
}

#[test]
fn more_steps_than_the_cap_are_refused() {
    let f = Fixture::new();
    let out = f.token();
    f.add_swap(p_a());
    f.fund_user(1_000);

    let mut many = Vec::<Step>::new(&f.env);
    for _ in 0..(crate::MAX_STEPS + 1) {
        many.push_back(step(&f, p_a(), &f.usdc, StepAmount::Bps(1), &out, 0));
    }
    assert_eq!(
        f.client
            .try_execute_strategy(&f.user, &f.usdc, &1_000, &many, &none(&f.env), &FOREVER),
        Err(Ok(E::TooManySteps))
    );
}

#[test]
fn an_unregistered_or_disabled_adapter_is_refused() {
    let f = Fixture::new();
    let out = f.token();
    f.add_swap(p_a());
    f.fund_user(1_000);

    let unknown = vec![
        &f.env,
        terminal(&f, p_c(), &f.usdc, StepAmount::Full, &out, 0),
    ];
    assert_eq!(
        f.client
            .try_execute_strategy(&f.user, &f.usdc, &1_000, &unknown, &none(&f.env), &FOREVER),
        Err(Ok(E::UnknownProtocol))
    );

    f.client.set_protocol_enabled(&p_a(), &false);
    let disabled = vec![
        &f.env,
        terminal(&f, p_a(), &f.usdc, StepAmount::Full, &out, 0),
    ];
    assert_eq!(
        f.client
            .try_execute_strategy(&f.user, &f.usdc, &1_000, &disabled, &none(&f.env), &FOREVER),
        Err(Ok(E::ProtocolDisabled))
    );
}

#[test]
fn an_expired_deadline_and_a_pause_are_both_refused() {
    let f = Fixture::new();
    let out = f.token();
    f.add_swap(p_a());
    f.fund_user(1_000);
    let steps = vec![
        &f.env,
        terminal(&f, p_a(), &f.usdc, StepAmount::Full, &out, 0),
    ];

    f.env.ledger().with_mut(|l| l.timestamp = 1_000);
    assert_eq!(
        f.client
            .try_execute_strategy(&f.user, &f.usdc, &1_000, &steps, &none(&f.env), &999),
        Err(Ok(E::DeadlineExpired))
    );

    f.client.pause();
    assert_eq!(
        f.client
            .try_execute_strategy(&f.user, &f.usdc, &1_000, &steps, &none(&f.env), &FOREVER),
        Err(Ok(E::Paused))
    );
}

#[test]
fn a_non_positive_seed_is_refused() {
    let f = Fixture::new();
    let out = f.token();
    f.add_swap(p_a());
    let steps = vec![
        &f.env,
        terminal(&f, p_a(), &f.usdc, StepAmount::Full, &out, 0),
    ];
    assert_eq!(
        f.client
            .try_execute_strategy(&f.user, &f.usdc, &0, &steps, &none(&f.env), &FOREVER),
        Err(Ok(E::NonPositiveAmount))
    );
}
