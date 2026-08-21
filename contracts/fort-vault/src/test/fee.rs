use super::deposit::set_fee;
use super::*;
use fort_common::timelock;

#[test]
fn fee_defaults_to_zero_and_takes_nothing() {
    let f = Fixture::new();
    let v = f.add_sep56(p_alpha(), 10_000);
    f.fund_user(1_000);

    assert_eq!(f.client.fee_bps(), 0);
    f.client.deposit(
        &f.user,
        &one(sep56_entry(p_alpha(), 1_000, &v, 0), &f.env),
        &FOREVER,
    );

    assert_eq!(f.usdc_balance(&f.fee_recipient), 0);
}

#[test]
fn a_fee_change_requires_the_full_delay() {
    let f = Fixture::new();
    f.client.queue_fee_change(&100);
    assert_eq!(f.client.pending_fee_bps(), 100);
    // Not applied yet.
    assert_eq!(f.client.fee_bps(), 0);

    f.env
        .ledger()
        .set_timestamp(timelock::MIN_DELAY_SECONDS - 1);
    assert_eq!(
        f.client.try_execute_fee_change(),
        Err(Ok(E::TimelockNotElapsed))
    );

    f.env.ledger().set_timestamp(timelock::MIN_DELAY_SECONDS);
    f.client.execute_fee_change();
    assert_eq!(f.client.fee_bps(), 100);
}

#[test]
fn a_fee_change_expires_after_the_execution_window() {
    let f = Fixture::new();
    f.client.queue_fee_change(&100);

    f.env
        .ledger()
        .set_timestamp(timelock::MIN_DELAY_SECONDS + timelock::EXECUTION_WINDOW_SECONDS + 1);
    assert_eq!(
        f.client.try_execute_fee_change(),
        Err(Ok(E::TimelockExpired))
    );
    assert_eq!(f.client.fee_bps(), 0);
}

#[test]
fn the_fee_cap_is_enforced_at_queue_time() {
    let f = Fixture::new();
    assert_eq!(
        f.client.try_queue_fee_change(&(crate::MAX_FEE_BPS + 1)),
        Err(Ok(E::FeeTooHigh))
    );
    // Exactly at the cap is allowed.
    f.client.queue_fee_change(&crate::MAX_FEE_BPS);
}

#[test]
fn only_one_fee_change_may_be_pending() {
    let f = Fixture::new();
    f.client.queue_fee_change(&100);
    assert_eq!(
        f.client.try_queue_fee_change(&200),
        Err(Ok(E::ActionAlreadyQueued))
    );
}

#[test]
fn cancelling_frees_the_queue() {
    let f = Fixture::new();
    f.client.queue_fee_change(&100);
    f.client.cancel_fee_change();

    assert_eq!(
        f.client.try_pending_fee_bps(),
        Err(Ok(E::NoFeeChangeQueued))
    );
    // And a different value can now be queued.
    f.client.queue_fee_change(&200);
    assert_eq!(f.client.pending_fee_bps(), 200);
}

#[test]
fn executing_with_nothing_queued_is_rejected() {
    let f = Fixture::new();
    assert_eq!(
        f.client.try_execute_fee_change(),
        Err(Ok(E::NoFeeChangeQueued))
    );
    assert_eq!(
        f.client.try_cancel_fee_change(),
        Err(Ok(E::NoFeeChangeQueued))
    );
}

/// Every fee taken emits. The EVM build missed this on one router, which broke
/// off-chain reconciliation for everything that went through it.
#[test]
fn a_fee_is_transferred_and_the_net_reaches_the_protocol() {
    let f = Fixture::new();
    let v = f.add_sep56(p_alpha(), 10_000);
    set_fee(&f, 250); // 2.5%
    f.fund_user(10_000);

    let net = f.client.deposit(
        &f.user,
        &one(sep56_entry(p_alpha(), 10_000, &v, 0), &f.env),
        &FOREVER,
    );

    assert_eq!(net, 9_750);
    assert_eq!(f.usdc_balance(&f.fee_recipient), 250);
    assert_eq!(v.shares(&f.user), 9_750);
    assert_eq!(f.usdc_balance(&f.vault), 0);
}

/// A fee that rounds to zero must not move value or claim it did.
#[test]
fn a_fee_rounding_to_zero_takes_nothing() {
    let f = Fixture::new();
    let v = f.add_sep56(p_alpha(), 10_000);
    set_fee(&f, 1); // 0.01% of 100 is 0.01 -> 0
    f.fund_user(100);

    let net = f.client.deposit(
        &f.user,
        &one(sep56_entry(p_alpha(), 100, &v, 0), &f.env),
        &FOREVER,
    );

    assert_eq!(net, 100);
    assert_eq!(f.usdc_balance(&f.fee_recipient), 0);
    assert_eq!(f.usdc_balance(&f.vault), 0);
}

#[test]
fn the_fee_recipient_can_be_changed() {
    let f = Fixture::new();
    let fresh = Address::generate(&f.env);
    f.client.set_fee_recipient(&fresh);
    assert_eq!(f.client.fee_recipient(), fresh);
}

/// Pointing fees at the vault would break the zero-residual assertion that ends
/// every deposit, so it is refused rather than discovered later.
#[test]
fn the_vault_cannot_be_its_own_fee_recipient() {
    let f = Fixture::new();
    assert_eq!(
        f.client.try_set_fee_recipient(&f.vault),
        Err(Ok(E::InvalidAddress))
    );
}
