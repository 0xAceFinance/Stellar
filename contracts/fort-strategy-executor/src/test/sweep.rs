//! The complete sweep — invariant I4, which the EVM build got wrong twice.

use super::*;

/// The sweep set is built from every token the strategy names, **before** the
/// first step runs. A set assembled afterwards would be a set derived from what
/// happened to work.
#[test]
fn every_token_the_strategy_names_comes_back() {
    let f = Fixture::new();
    let mid = f.token();
    let out = f.token();
    // The first step banks to the executor and the second only spends part of
    // it, so `mid` is left over — the classic incomplete-sweep case.
    f.add_swap(p_a());
    f.add_swap(p_b());
    f.fund_user(1_000);

    let steps = vec![
        &f.env,
        step(&f, p_a(), &f.usdc, StepAmount::Full, &mid, 1_000),
        terminal(&f, p_b(), &mid, StepAmount::Bps(6_000), &out, 600),
    ];
    f.client
        .execute_strategy(&f.user, &f.usdc, &1_000, &steps, &none(&f.env), &FOREVER);

    assert_eq!(balance(&f.env, &out, &f.user), 600);
    // The 40% of `mid` nobody spent is with the user, not the executor.
    assert_eq!(balance(&f.env, &mid, &f.user), 400);
    assert_eq!(balance(&f.env, &mid, &f.executor), 0);
    assert_eq!(f.usdc_balance(&f.executor), 0);
}

/// A token no step declares — a reward paid in a third asset — is swept when the
/// caller names it, and stranded when they do not. The `extra_sweep` list is the
/// escape hatch for exactly this, and its absence is visible rather than silent.
#[test]
fn the_extra_sweep_list_covers_tokens_no_step_declares() {
    let f = Fixture::new();
    let out = f.token();
    let reward = f.inert_token();
    f.add_swap(p_a());
    f.fund_user(1_000);

    // Something lands in the executor that no step named.
    mint(&f.env, &reward, &f.executor, 77);

    let steps = vec![
        &f.env,
        terminal(&f, p_a(), &f.usdc, StepAmount::Full, &out, 0),
    ];
    f.client.execute_strategy(
        &f.user,
        &f.usdc,
        &1_000,
        &steps,
        &vec![&f.env, reward.clone()],
        &FOREVER,
    );

    assert_eq!(balance(&f.env, &reward, &f.user), 77);
    assert_eq!(balance(&f.env, &reward, &f.executor), 0);
}

/// The unswept residual is not silently kept: it is simply outside the declared
/// set, and this test pins that boundary so nobody later mistakes the sweep for
/// unconditional.
#[test]
fn a_token_outside_the_declared_set_is_not_swept() {
    let f = Fixture::new();
    let out = f.token();
    let stray = f.inert_token();
    f.add_swap(p_a());
    f.fund_user(1_000);
    mint(&f.env, &stray, &f.executor, 5);

    let steps = vec![
        &f.env,
        terminal(&f, p_a(), &f.usdc, StepAmount::Full, &out, 0),
    ];
    f.client
        .execute_strategy(&f.user, &f.usdc, &1_000, &steps, &none(&f.env), &FOREVER);

    // Still in the executor, recoverable only by `rescue`. Naming it in
    // `extra_sweep` is what a caller does about this.
    assert_eq!(balance(&f.env, &stray, &f.executor), 5);
}

#[test]
fn more_tokens_than_the_cap_are_refused() {
    let f = Fixture::new();
    let out = f.token();
    f.add_swap(p_a());
    f.fund_user(1_000);

    let mut extra = Vec::<Address>::new(&f.env);
    for _ in 0..crate::MAX_TOKENS {
        extra.push_back(f.inert_token());
    }
    let steps = vec![
        &f.env,
        terminal(&f, p_a(), &f.usdc, StepAmount::Full, &out, 0),
    ];
    assert_eq!(
        f.client
            .try_execute_strategy(&f.user, &f.usdc, &1_000, &steps, &extra, &FOREVER),
        Err(Ok(E::TooManyTokens))
    );
}

/// The owner can recover what the sweep set did not cover.
#[test]
fn rescue_recovers_a_stranded_token() {
    let f = Fixture::new();
    let stray = f.inert_token();
    mint(&f.env, &stray, &f.executor, 42);

    f.client.rescue(&stray, &f.owner, &42);
    assert_eq!(balance(&f.env, &stray, &f.owner), 42);
    assert_eq!(balance(&f.env, &stray, &f.executor), 0);
}
