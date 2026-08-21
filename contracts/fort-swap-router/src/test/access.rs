//! Fees, ownership, and the error-code mirror.

use super::*;
use fort_common::CommonError;
use soroban_sdk::IntoVal;

/// The fee comes off the **swap output**, not the input.
///
/// Taking it off the input would charge a user for a swap that then failed its
/// floor, and would denominate the fee in a token this contract does not price.
#[test]
fn the_fee_is_taken_from_the_swap_output() {
    let f = Fixture::new(10_000);
    let a = f.add_sep56(p_alpha(), 10_000);
    f.fund_user(1_000);

    f.client.queue_fee_change(&100); // 1%
    f.env.ledger().with_mut(|l| l.timestamp += 60 * 60 * 24);
    f.client.execute_fee_change();

    let net = f.client.swap_and_split(
        &f.user,
        &f.xlm,
        &1_000,
        &leg(&f, 1_000),
        &one(sep56_entry(p_alpha(), 10_000, &a, 0), &f.env),
        &FOREVER,
    );

    assert_eq!(net, 990);
    assert_eq!(f.usdc_balance(&f.fee_recipient), 10);
    assert_eq!(a.shares(&f.user), 990);
    assert_eq!(f.usdc_balance(&f.router), 0);
}

#[test]
fn the_fee_is_capped() {
    let f = Fixture::new(10_000);
    assert_eq!(
        f.client.try_queue_fee_change(&(crate::MAX_FEE_BPS + 1)),
        Err(Ok(E::FeeTooHigh))
    );
}

#[test]
fn the_fee_recipient_may_not_be_the_router() {
    let f = Fixture::new(10_000);
    // It would break the zero-residual assertion at the end of every call.
    assert_eq!(
        f.client.try_set_fee_recipient(&f.router),
        Err(Ok(E::InvalidAddress))
    );
}

#[test]
fn registry_mutation_is_owner_gated() {
    let f = Fixture::new(10_000);
    let stranger = Address::generate(&f.env);
    // Never registered, so it is only ever an address here.
    let adapter = f.env.register(Sep56VaultAdapter, ());

    f.env.set_auths(&[]);
    let r = f
        .client
        .mock_auths(&[soroban_sdk::testutils::MockAuth {
            address: &stranger,
            invoke: &soroban_sdk::testutils::MockAuthInvoke {
                contract: &f.router,
                fn_name: "register_protocol",
                args: (p_beta(), adapter.clone()).into_val(&f.env),
                sub_invokes: &[],
            },
        }])
        .try_register_protocol(&p_beta(), &adapter);
    assert!(r.is_err(), "a non-owner must not register a protocol");
}

#[test]
fn double_initialize_is_refused() {
    let f = Fixture::new(10_000);
    assert_eq!(
        f.client.try_initialize(&f.owner, &f.usdc, &f.fee_recipient),
        Err(Ok(E::AlreadyInitialized))
    );
}

#[test]
fn the_base_asset_is_readable() {
    let f = Fixture::new(10_000);
    assert_eq!(f.client.base_asset(), f.usdc);
    assert!(f.client.protocols().contains(p_swap()));
}

/// ADR-019: a `fort-common` condition keeps its numeric code here, so
/// `Error(Contract, #20)` means "paused" whichever layer raised it.
#[test]
fn common_error_codes_are_mirrored_exactly() {
    let pairs: [(CommonError, E); 24] = [
        (CommonError::AlreadyInitialized, E::AlreadyInitialized),
        (CommonError::NotInitialized, E::NotInitialized),
        (CommonError::NoPendingOwner, E::NoPendingOwner),
        (CommonError::Paused, E::Paused),
        (CommonError::NotPaused, E::NotPaused),
        (CommonError::ActionAlreadyQueued, E::ActionAlreadyQueued),
        (CommonError::NoActionQueued, E::NoActionQueued),
        (CommonError::ActionHashMismatch, E::ActionHashMismatch),
        (CommonError::TimelockNotElapsed, E::TimelockNotElapsed),
        (CommonError::TimelockExpired, E::TimelockExpired),
        (CommonError::DelayOutOfBounds, E::DelayOutOfBounds),
        (
            CommonError::StorageVersionMismatch,
            E::StorageVersionMismatch,
        ),
        (CommonError::MathOverflow, E::MathOverflow),
        (CommonError::MathUnderflow, E::MathUnderflow),
        (CommonError::DivideByZero, E::DivideByZero),
        (CommonError::BpsOutOfRange, E::BpsOutOfRange),
        (CommonError::BpsSumMismatch, E::BpsSumMismatch),
        (CommonError::IntegerConversion, E::IntegerConversion),
        (CommonError::NonPositiveAmount, E::NonPositiveAmount),
        (CommonError::NegativeAmount, E::NegativeAmount),
        (CommonError::ResidualBalance, E::ResidualBalance),
        (CommonError::InvalidAddress, E::InvalidAddress),
        (CommonError::DeadlineExpired, E::DeadlineExpired),
        (CommonError::EmptyInput, E::EmptyInput),
    ];
    for (c, s) in pairs {
        assert_eq!(c as u32, s as u32, "code drifted for {c:?}");
    }
}
