//! A four-step strategy across three real adapters — Phase 6's integration case.
//!
//! `swap → swap → supply → swap`, with every leg running against a real adapter
//! and a faithful venue mock: `soroswap-adapter` over `MockSoroswapRouter` and
//! `blend-supply-adapter` over `MockBlendPool`. A stand-in on both sides would
//! agree with itself about `ValueKind` and about who owns a position; the real
//! adapters do not have to, and the constraint recorded at the bottom of this
//! file is what that disagreement produced.

use super::*;

/// The loop the phase names, end to end.
///
/// 1. **swap** usdc into an intermediate asset — banked with the executor
/// 2. **swap** 40% of it into a second asset — still banked, chained by a live
///    balance read
/// 3. **supply** the remaining intermediate into Blend — a real position,
///    credited to the user (ADR-004)
/// 4. **swap** the banked second asset into a tail token, out to the user
#[test]
fn a_four_step_strategy_runs_through_real_adapters() {
    let f = Fixture::new();
    let mid = f.token();
    let second = f.token();
    let tail = f.token();

    f.add_swap(p_b());
    f.add_swap(p_c());
    let blend = f.add_blend(p_a(), 10_000, &mid);
    f.fund_user(1_000);

    // 1. usdc -> mid, banked with the executor.
    let s1 = step(&f, p_b(), &f.usdc, StepAmount::Full, &mid, 1_000);
    // 2. 40% of mid -> second, still banked.
    let s2 = step(&f, p_c(), &mid, StepAmount::Bps(4_000), &second, 400);
    // 3. The remaining `mid` into Blend as a position, to the user.
    let mut s3 = terminal(&f, p_a(), &mid, StepAmount::Full, &mid, 600);
    s3.action = Action::Supply;
    s3.output_kind = ValueKind::Position;
    s3.params = blend.params();
    // 4. The banked `second` out to the user as `tail`.
    let s4 = terminal(&f, p_c(), &second, StepAmount::Full, &tail, 400);

    let steps = vec![&f.env, s1, s2, s3, s4];
    // The test host records the full auth tree, and four real adapter calls
    // exhaust the recorder's own budget long before the network's. It is a
    // harness cost, not a network one — `tests/budget` measures the real draw.
    f.env.cost_estimate().budget().reset_unlimited();
    let n = f
        .client
        .execute_strategy(&f.user, &f.usdc, &1_000, &steps, &none(&f.env), &FOREVER);

    assert_eq!(n, 4);

    // The Blend position is the **user's**, never the executor's — the property
    // a stand-in adapter could have agreed with itself about.
    assert_eq!(blend.position(&f.user), 600);
    assert_eq!(blend.position(&f.executor), 0);
    assert_eq!(blend.position(&blend.adapter), 0);

    // The token tail reached the user.
    assert_eq!(balance(&f.env, &tail, &f.user), 400);

    // I1: the executor kept none of the four tokens it touched.
    assert_eq!(f.usdc_balance(&f.executor), 0);
    assert_eq!(balance(&f.env, &mid, &f.executor), 0);
    assert_eq!(balance(&f.env, &second, &f.executor), 0);
    assert_eq!(balance(&f.env, &tail, &f.executor), 0);
}

/// **A constraint worth naming.** A Blend withdraw cannot bank its proceeds with
/// the executor.
///
/// `blend-supply-adapter` passes `beneficiary` as **both** `from` and `to` in
/// `submit`, because `from` is the position owner (ADR-004) and `to` is where
/// payouts land. Naming the executor as beneficiary therefore asks the pool to
/// debit a position the executor does not own — it finds nothing and the adapter
/// returns `ZeroOutput`.
///
/// So an executor cannot interpose on a venue that uses one address for both
/// roles: proceeds from Blend go to the user, and a strategy wanting to redeploy
/// them needs a second signature. This is the same shape as the vault's
/// rebalance leg-1 problem, and Blend does not offer the vault's way out.
///
/// Discovered by the four-step test above failing with `Error(Contract, #604)`
/// rather than by reasoning about it, which is why it is pinned here.
#[test]
fn a_blend_withdraw_cannot_bank_its_proceeds_with_the_executor() {
    let f = Fixture::new();
    let blend = f.add_blend(p_a(), 10_000, &f.usdc);
    f.fund_user(1_000);

    // Open a position owned by the user.
    let mut supply = terminal(&f, p_a(), &f.usdc, StepAmount::Fixed(600), &f.usdc, 600);
    supply.action = Action::Supply;
    supply.output_kind = ValueKind::Position;
    supply.params = blend.params();
    f.client.execute_strategy(
        &f.user,
        &f.usdc,
        &1_000,
        &vec![&f.env, supply],
        &none(&f.env),
        &FOREVER,
    );
    assert_eq!(blend.position(&f.user), 600);

    // Now try to withdraw it into the executor.
    let mut withdraw = step(&f, p_a(), &f.usdc, StepAmount::Fixed(1), &f.usdc, 1);
    withdraw.action = Action::Withdraw;
    withdraw.params = blend.params();

    mint(&f.env, &f.usdc, &f.user, 10);
    let r = f.client.try_execute_strategy(
        &f.user,
        &f.usdc,
        &10,
        &vec![&f.env, withdraw],
        &none(&f.env),
        &FOREVER,
    );
    assert!(
        r.is_err(),
        "the executor owns no Blend position, so there is nothing to redeem"
    );
    assert_eq!(blend.position(&f.user), 600, "and the user's is untouched");
}

/// The same supply leg mis-declared as a token output. The real adapter reports
/// `Position`, and the executor refuses rather than measuring a balance that
/// cannot move.
#[test]
fn mis_declaring_the_blend_leg_is_refused_by_the_real_adapter() {
    let f = Fixture::new();
    let blend = f.add_blend(p_a(), 10_000, &f.usdc);
    f.fund_user(1_000);

    // Declared Token; the adapter will say Position.
    let mut supply = terminal(&f, p_a(), &f.usdc, StepAmount::Fixed(600), &f.usdc, 600);
    supply.action = Action::Supply;
    supply.params = blend.params();

    assert_eq!(
        f.client.try_execute_strategy(
            &f.user,
            &f.usdc,
            &1_000,
            &vec![&f.env, supply],
            &none(&f.env),
            &FOREVER
        ),
        Err(Ok(E::OutputKindMismatch))
    );
    assert_eq!(f.usdc_balance(&f.user), 1_000);
}
