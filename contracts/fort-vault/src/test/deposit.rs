use super::*;

#[test]
fn single_entry_deposit_delivers_to_the_user() {
    let f = Fixture::new();
    let v = f.add_sep56(p_alpha(), 10_000);
    f.fund_user(1_000);

    let entries = one(sep56_entry(p_alpha(), 1_000, &v, 1_000), &f.env);
    let net = f.client.deposit(&f.user, &entries, &FOREVER);

    assert_eq!(net, 1_000);
    // I2: the shares landed with the user, not the vault and not the adapter.
    assert_eq!(v.shares(&f.user), 1_000);
    assert_eq!(v.shares(&f.vault), 0);
    assert_eq!(v.shares(&v.adapter), 0);
    // I1: the vault kept nothing.
    assert_eq!(f.usdc_balance(&f.vault), 0);
    assert_eq!(f.usdc_balance(&v.adapter), 0);
    assert_eq!(f.usdc_balance(&f.user), 0);
}

/// Three legs, three separate venues, so "each leg dispatched" is a fact about
/// three independent share balances rather than one aggregate.
#[test]
fn three_entry_split_dispatches_each_leg() {
    let f = Fixture::new();
    let a = f.add_sep56(p_alpha(), 10_000);
    let b = f.add_sep56(p_beta(), 10_000);
    let c = f.add_sep56(p_gamma(), 10_000);
    f.fund_user(600);

    let entries = vec![
        &f.env,
        sep56_entry(p_alpha(), 100, &a, 100),
        sep56_entry(p_beta(), 200, &b, 200),
        sep56_entry(p_gamma(), 300, &c, 300),
    ];
    f.client.deposit(&f.user, &entries, &FOREVER);

    assert_eq!(a.shares(&f.user), 100);
    assert_eq!(b.shares(&f.user), 200);
    assert_eq!(c.shares(&f.user), 300);
    assert_eq!(f.usdc_balance(&f.vault), 0);
}

/// Invariant I12. With a fee taking a non-divisible slice, the parts must still
/// sum to the net exactly — no dust left in the vault.
#[test]
fn split_leaves_no_dust_under_a_fee() {
    let f = Fixture::new();
    // One venue behind three keys: the shares accumulate in one balance, which
    // is what makes the conservation check a single number.
    let v = f.add_sep56(p_alpha(), 10_000);
    f.attach_sep56(p_beta(), &v.vault);
    f.attach_sep56(p_gamma(), &v.vault);

    // 133 bps of 1_001 = 13 (rounded down), net 988, split three ways.
    set_fee(&f, 133);
    f.fund_user(1_001);

    let entries = vec![
        &f.env,
        sep56_entry(p_alpha(), 334, &v, 0),
        sep56_entry(p_beta(), 333, &v, 0),
        sep56_entry(p_gamma(), 334, &v, 0),
    ];
    let net = f.client.deposit(&f.user, &entries, &FOREVER);

    assert_eq!(net, 1_001 - 13);
    // Everything dispatched reached the user as shares.
    assert_eq!(v.shares(&f.user), net);
    assert_eq!(f.usdc_balance(&f.vault), 0);
    assert_eq!(f.usdc_balance(&f.fee_recipient), 13);
}

/// The pathological split: one unit per entry, which is the smallest amount a
/// leg can carry and still be dispatchable. Nothing is lost on the way.
#[test]
fn one_unit_per_entry_conserves_exactly() {
    let f = Fixture::new();
    let v = f.add_sep56(p_alpha(), 10_000);
    f.attach_sep56(p_beta(), &v.vault);
    f.attach_sep56(p_gamma(), &v.vault);
    f.fund_user(3);

    let entries = vec![
        &f.env,
        sep56_entry(p_alpha(), 1, &v, 0),
        sep56_entry(p_beta(), 1, &v, 0),
        sep56_entry(p_gamma(), 1, &v, 0),
    ];
    // 3 units across three equal weights is one each: every leg is fundable and
    // the whole thing settles.
    f.client.deposit(&f.user, &entries, &FOREVER);

    assert_eq!(v.shares(&f.user), 3);
    assert_eq!(f.usdc_balance(&f.vault), 0);
}

/// A leg whose share of the split rounds to zero is refused, and it takes the
/// whole deposit down with it.
///
/// 133 bps off 1_001 leaves 988 to split by weights 1 and 1_000; the first leg's
/// share floors to zero. The stand-in adapter this suite used to run against
/// accepted that and reported a zero-value success, so the deposit settled with
/// one leg silently skipped. A real adapter refuses a non-positive amount, which
/// is the honest outcome: the caller asked for two positions and can have two or
/// none.
#[test]
fn a_leg_starved_to_zero_by_the_split_reverts_the_deposit() {
    let f = Fixture::new();
    let v = f.add_sep56(p_alpha(), 10_000);
    f.attach_sep56(p_beta(), &v.vault);
    set_fee(&f, 133);
    f.fund_user(1_001);

    let entries = vec![
        &f.env,
        sep56_entry(p_alpha(), 1, &v, 0),
        sep56_entry(p_beta(), 1_000, &v, 0),
    ];
    assert!(f.client.try_deposit(&f.user, &entries, &FOREVER).is_err());

    // I3: nothing partial survived, fee included.
    assert_eq!(f.usdc_balance(&f.user), 1_001);
    assert_eq!(f.usdc_balance(&f.fee_recipient), 0);
    assert_eq!(v.shares(&f.user), 0);
    assert_eq!(f.usdc_balance(&f.vault), 0);
}

#[test]
fn min_out_breach_reverts_the_whole_deposit() {
    let f = Fixture::new();
    // The venue issues half the shares it should.
    let v = f.add_sep56(p_alpha(), 5_000);
    f.fund_user(1_000);

    let entries = one(sep56_entry(p_alpha(), 1_000, &v, 1_000), &f.env);
    let r = f.client.try_deposit(&f.user, &entries, &FOREVER);
    assert!(r.is_err());

    // I3: nothing partial survived. The user still holds their deposit.
    assert_eq!(f.usdc_balance(&f.user), 1_000);
    assert_eq!(f.usdc_balance(&f.vault), 0);
    assert_eq!(v.shares(&f.user), 0);
}

/// ADR-007. The adapter claims it delivered; the vault measures and disagrees.
///
/// **Hostile adapter, deliberately.** No real adapter can produce this: each one
/// reports the delta it measured itself, so the report and the reality cannot
/// come apart. The vault's own measurement exists for the case where the adapter
/// is not the honest party, and this is the only way to reach it.
#[test]
fn an_adapter_lying_about_output_is_caught_by_the_balance_delta() {
    let f = Fixture::new();
    let out = f.out_token(&f.admin);
    f.add_hostile(p_alpha(), &out, HostileBehaviour::LieAboutOutput);
    f.fund_user(1_000);

    let entries = one(entry(p_alpha(), 1_000, &out, 1_000), &f.env);
    assert_eq!(
        f.client.try_deposit(&f.user, &entries, &FOREVER),
        Err(Ok(E::OutputBelowMinimum))
    );
    assert_eq!(f.usdc_balance(&f.user), 1_000);
}

/// A venue that issues nothing fails the leg even with a zero floor.
///
/// The floor is the caller's bound, but it is not the only one: a real adapter
/// treats a zero delta as a failed call regardless of what was asked for, so
/// "deposited and got nothing, and that was fine" is not an expressible outcome.
#[test]
fn a_venue_that_issues_nothing_fails_the_leg_even_with_a_zero_floor() {
    let f = Fixture::new();
    let v = f.add_sep56(p_alpha(), 0);
    f.fund_user(1_000);

    let entries = one(sep56_entry(p_alpha(), 1_000, &v, 0), &f.env);
    assert!(f.client.try_deposit(&f.user, &entries, &FOREVER).is_err());

    assert_eq!(v.shares(&f.user), 0);
    assert_eq!(f.usdc_balance(&f.user), 1_000, "the deposit came back");
    assert_eq!(f.usdc_balance(&f.vault), 0);
}

/// I1 as a runtime assertion: an adapter that banks the input leaves the vault
/// clean, and the residual is the adapter's own problem.
///
/// **Hostile adapter, deliberately.** A real adapter asserts it holds nothing
/// before it returns (`base::assert_no_residual`), so it cannot bank an input.
/// This pins down what the *vault* guarantees on its own — that it strands
/// nothing regardless of what the adapter does with what it was handed.
#[test]
fn an_adapter_keeping_the_input_does_not_strand_tokens_in_the_vault() {
    let f = Fixture::new();
    let out = f.out_token(&f.admin);
    let adapter = f.add_hostile(p_alpha(), &out, HostileBehaviour::KeepInput);
    f.fund_user(1_000);

    let entries = one(entry(p_alpha(), 1_000, &out, 1_000), &f.env);
    f.client.deposit(&f.user, &entries, &FOREVER);

    assert_eq!(f.usdc_balance(&f.vault), 0);
    assert_eq!(f.usdc_balance(&adapter), 1_000);
}

#[test]
fn a_failing_venue_reverts_everything() {
    let f = Fixture::new();
    let good = f.add_sep56(p_alpha(), 10_000);
    let bad = f.add_sep56(p_beta(), 10_000);
    bad.set_failing(true);
    f.fund_user(1_000);

    let entries = vec![
        &f.env,
        sep56_entry(p_alpha(), 500, &good, 0),
        sep56_entry(p_beta(), 500, &bad, 0),
    ];
    assert!(f.client.try_deposit(&f.user, &entries, &FOREVER).is_err());

    // I3: the first leg did not survive the second leg's failure.
    assert_eq!(f.usdc_balance(&f.user), 1_000);
    assert_eq!(good.shares(&f.user), 0);
}

#[test]
fn token_out_mismatch_is_rejected() {
    let f = Fixture::new();
    let v = f.add_sep56(p_alpha(), 10_000);
    let other = f.out_token(&f.admin);
    f.fund_user(1_000);

    // The entry declares `other`; the adapter produces the venue's shares.
    let e = DepositEntry {
        token_out: other,
        ..sep56_entry(p_alpha(), 1_000, &v, 0)
    };
    assert_eq!(
        f.client.try_deposit(&f.user, &one(e, &f.env), &FOREVER),
        Err(Ok(E::TokenOutMismatch))
    );
}

#[test]
fn empty_entry_list_is_rejected() {
    let f = Fixture::new();
    let entries = Vec::<DepositEntry>::new(&f.env);
    assert_eq!(
        f.client.try_deposit(&f.user, &entries, &FOREVER),
        Err(Ok(E::EmptyInput))
    );
}

#[test]
fn over_cap_entry_list_is_rejected() {
    let f = Fixture::new();
    let v = f.add_sep56(p_alpha(), 10_000);
    f.fund_user(1_000);

    let mut entries = Vec::<DepositEntry>::new(&f.env);
    for _ in 0..(crate::MAX_ENTRIES + 1) {
        entries.push_back(sep56_entry(p_alpha(), 1, &v, 0));
    }
    assert_eq!(
        f.client.try_deposit(&f.user, &entries, &FOREVER),
        Err(Ok(E::TooManyEntries))
    );
}

/// A multi-entry deposit at realistic depth completes and leaves nothing behind.
///
/// Six rather than [`crate::MAX_ENTRIES`]: the test host records the full auth
/// tree under `mock_all_auths_allowing_non_root_auth`, and that recorder runs
/// out of its own budget around eight entries. It is a harness cost, not a
/// network one — `per_entry_cost_scales_linearly` shows the real CPU draw
/// against a 400M ceiling. The cap's *enforcement* is tested by
/// `over_cap_entry_list_is_rejected`; what cannot be exercised here is a live
/// call at exactly the cap, and `tests/budget` settles that.
#[test]
fn a_six_entry_deposit_completes_cleanly() {
    let f = Fixture::new();
    let v = f.add_sep56(p_alpha(), 10_000);
    f.fund_user(1_000);

    let mut entries = Vec::<DepositEntry>::new(&f.env);
    for _ in 0..6 {
        entries.push_back(sep56_entry(p_alpha(), 10, &v, 0));
    }
    f.env.cost_estimate().budget().reset_unlimited();
    f.client.deposit(&f.user, &entries, &FOREVER);

    assert_eq!(f.usdc_balance(&f.vault), 0);
    assert_eq!(v.shares(&f.user), 60);
}

#[test]
fn non_positive_entry_amount_is_rejected() {
    let f = Fixture::new();
    let v = f.add_sep56(p_alpha(), 10_000);
    f.fund_user(1_000);

    for bad in [0i128, -1] {
        let entries = one(sep56_entry(p_alpha(), bad, &v, 0), &f.env);
        assert_eq!(
            f.client.try_deposit(&f.user, &entries, &FOREVER),
            Err(Ok(E::NonPositiveEntryAmount))
        );
    }
}

#[test]
fn an_expired_deadline_is_rejected() {
    let f = Fixture::new();
    let v = f.add_sep56(p_alpha(), 10_000);
    f.fund_user(1_000);

    f.env.ledger().set_timestamp(1_000);
    let entries = one(sep56_entry(p_alpha(), 1_000, &v, 0), &f.env);
    assert_eq!(
        f.client.try_deposit(&f.user, &entries, &999),
        Err(Ok(E::DeadlineExpired))
    );
}

#[test]
fn deposit_is_blocked_while_paused() {
    let f = Fixture::new();
    let v = f.add_sep56(p_alpha(), 10_000);
    f.fund_user(1_000);
    f.client.pause();

    let entries = one(sep56_entry(p_alpha(), 1_000, &v, 0), &f.env);
    assert_eq!(
        f.client.try_deposit(&f.user, &entries, &FOREVER),
        Err(Ok(E::Paused))
    );

    f.client.unpause();
    f.client.deposit(&f.user, &entries, &FOREVER);
}

/// I1 across a spread of shapes: whatever the split, and **whether or not the
/// deposit settles**, the vault ends empty.
///
/// Some of these shapes starve a leg to zero once the fee is taken and the real
/// adapter refuses them (see `a_leg_starved_to_zero_by_the_split_reverts_the_deposit`).
/// That is not a reason to drop the shape — a failed deposit is exactly when a
/// router is most likely to strand something, so the outcome is left open and
/// the invariant is asserted either way.
#[test]
fn vault_balance_is_zero_after_every_deposit_shape() {
    let shapes: [&[i128]; 6] = [
        &[1],
        &[1, 1],
        &[7, 11, 13],
        &[1, 999_999],
        &[999_999, 1],
        &[3, 3, 3, 3, 3],
    ];

    for (i, amounts) in shapes.iter().enumerate() {
        let f = Fixture::new();
        let v = f.add_sep56(p_alpha(), 10_000);
        set_fee(&f, (i as u32) * 97);

        let total: i128 = amounts.iter().sum();
        f.fund_user(total);

        let mut entries = Vec::<DepositEntry>::new(&f.env);
        for a in amounts.iter() {
            entries.push_back(sep56_entry(p_alpha(), *a, &v, 0));
        }
        let settled = f.client.try_deposit(&f.user, &entries, &FOREVER).is_ok();

        assert_eq!(f.usdc_balance(&f.vault), 0, "shape {i} left a residual");
        assert_eq!(v.shares(&f.vault), 0, "shape {i} kept output");
        if !settled {
            // I3: a refused deposit returns everything, fee included.
            assert_eq!(f.usdc_balance(&f.user), total, "shape {i} lost the input");
            assert_eq!(f.usdc_balance(&f.fee_recipient), 0, "shape {i} kept a fee");
        }
    }
}

/// Queues, matures and applies a fee change.
/// A leg whose share of the *net* rounds to zero is refused by the vault, not
/// by the adapter.
///
/// Found by the property tier, which generated `total = 353, fee = 198 bps`
/// with weights `[1, 352]`: the fee takes 6, leaving 347, and the small leg is
/// allocated `347 * 1 / 353 = 0`. Before ADR-042 the vault dispatched that zero
/// and the adapter refused it with `AdapterError::AmountConversion` — a
/// guaranteed revert, raised by the wrong contract, naming an amount the caller
/// never passed.
///
/// The entry amounts are legal on their own: `1` is positive, and
/// `NonPositiveEntryAmount` never fires. It is the fee-then-split arithmetic
/// that empties the leg.
#[test]
fn an_entry_whose_share_rounds_to_zero_is_refused_by_the_vault() {
    let f = Fixture::new();
    let v = f.add_sep56(p_alpha(), 10_000);
    f.attach_sep56(p_beta(), &v.vault);

    set_fee(&f, 198);
    f.fund_user(353);

    let entries = vec![
        &f.env,
        sep56_entry(p_alpha(), 1, &v, 0),
        sep56_entry(p_beta(), 352, &v, 0),
    ];

    assert_eq!(
        f.client.try_deposit(&f.user, &entries, &FOREVER),
        Err(Ok(E::EntryRoundsToZero))
    );

    // I3: the transfer and the fee are rolled back with everything else.
    assert_eq!(f.usdc_balance(&f.user), 353);
    assert_eq!(f.usdc_balance(&f.vault), 0);
    assert_eq!(f.usdc_balance(&f.fee_recipient), 0);
}

/// The same shape one unit larger, where the share does *not* round away, still
/// works — so the guard rejects the empty leg and nothing else.
#[test]
fn a_share_of_exactly_one_unit_still_dispatches() {
    let f = Fixture::new();
    let v = f.add_sep56(p_alpha(), 10_000);
    f.attach_sep56(p_beta(), &v.vault);

    // No fee: weights are applied to the whole total, so the small leg keeps
    // its unit.
    f.fund_user(353);
    let entries = vec![
        &f.env,
        sep56_entry(p_alpha(), 1, &v, 0),
        sep56_entry(p_beta(), 352, &v, 0),
    ];
    let net = f.client.deposit(&f.user, &entries, &FOREVER);

    assert_eq!(net, 353);
    assert_eq!(v.shares(&f.user), 353);
    assert_eq!(f.usdc_balance(&f.vault), 0);
}

pub fn set_fee(f: &Fixture, bps: u32) {
    if bps == 0 {
        return;
    }
    f.client.queue_fee_change(&bps);
    f.env
        .ledger()
        .set_timestamp(f.env.ledger().timestamp() + fort_common::timelock::MIN_DELAY_SECONDS);
    f.client.execute_fee_change();
}

/// Cost probe. Not an assertion about the network — the test host records auth
/// trees, which the real one does not — but it shows how per-entry cost scales
/// through a real adapter, and it is what set [`crate::MAX_ENTRIES`].
#[test]
fn per_entry_cost_scales_linearly() {
    for n in [1u32, 2, 3, 4] {
        let f = Fixture::new();
        let v = f.add_sep56(p_alpha(), 10_000);
        f.fund_user(1_000);

        let mut entries = Vec::<DepositEntry>::new(&f.env);
        for _ in 0..n {
            entries.push_back(sep56_entry(p_alpha(), 10, &v, 0));
        }
        f.env.cost_estimate().budget().reset_unlimited();
        f.client.deposit(&f.user, &entries, &FOREVER);

        let cpu = f.env.cost_estimate().budget().cpu_instruction_cost();
        std::println!("entries={n} cpu={cpu}");
        assert!(
            cpu < 400_000_000,
            "n={n} exceeded tx_max_instructions (400M)"
        );
    }
}
