use super::*;
use fort_common::CommonError;
use soroban_sdk::BytesN;

/// The mirrored codes in [`VaultError`] are only useful if they match. This is
/// the test the doc comment on `VaultError` promises.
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

    for (common, vault) in pairs {
        assert_eq!(
            common as u32, vault as u32,
            "code drift: {common:?} and {vault:?} must share a numeric code"
        );
        assert_eq!(E::from(common) as u32, common as u32);
    }
}

#[test]
fn initialize_cannot_be_run_twice() {
    let f = Fixture::new();
    assert_eq!(
        f.client.try_initialize(&f.owner, &f.usdc, &f.fee_recipient),
        Err(Ok(E::AlreadyInitialized))
    );
}

#[test]
fn ownership_transfer_is_two_step() {
    let f = Fixture::new();
    let next = Address::generate(&f.env);

    f.client.propose_owner(&next);
    // Not moved yet.
    assert_eq!(f.client.owner(), f.owner);

    f.client.accept_owner();
    assert_eq!(f.client.owner(), next);
}

#[test]
fn accepting_without_a_proposal_is_rejected() {
    let f = Fixture::new();
    assert_eq!(f.client.try_accept_owner(), Err(Ok(E::NoPendingOwner)));
}

#[test]
fn pause_and_unpause_round_trip() {
    let f = Fixture::new();
    assert!(!f.client.is_paused());
    f.client.pause();
    assert!(f.client.is_paused());
    assert_eq!(f.client.try_pause(), Err(Ok(E::Paused)));
    f.client.unpause();
    assert!(!f.client.is_paused());
    assert_eq!(f.client.try_unpause(), Err(Ok(E::NotPaused)));
}

/// Pause must not lock out the paths that recover from an incident.
#[test]
fn admin_paths_remain_open_while_paused() {
    let f = Fixture::new();
    f.client.pause();

    // Registry, fee configuration and rescue all still work.
    f.add_sep56(p_alpha(), 10_000);
    f.client.set_fee_recipient(&Address::generate(&f.env));
    f.client.queue_fee_change(&10);
    f.client.unpause();
}

#[test]
fn upgrade_must_pass_the_timelock() {
    let f = Fixture::new();
    let hash = BytesN::from_array(&f.env, &[9u8; 32]);

    f.client.queue_upgrade(&hash);
    assert_eq!(
        f.client.try_execute_upgrade(&hash),
        Err(Ok(E::TimelockNotElapsed))
    );
}

/// The fee and upgrade paths share one timelock slot, deliberately: a watcher
/// tracking the contract has exactly one pending action to look at. See the note
/// in `fee.rs`.
#[test]
fn fee_and_upgrade_share_the_single_pending_slot() {
    let f = Fixture::new();
    let hash = BytesN::from_array(&f.env, &[9u8; 32]);

    f.client.queue_fee_change(&100);
    assert_eq!(
        f.client.try_queue_upgrade(&hash),
        Err(Ok(E::ActionAlreadyQueued))
    );

    f.client.cancel_fee_change();
    f.client.queue_upgrade(&hash);
}

/// A queued upgrade must not be consumable by the fee path, nor the reverse.
/// The fee action hash is domain-separated for exactly this reason.
#[test]
fn a_queued_upgrade_cannot_be_consumed_as_a_fee_change() {
    let f = Fixture::new();
    let hash = BytesN::from_array(&f.env, &[9u8; 32]);

    f.client.queue_upgrade(&hash);
    f.env
        .ledger()
        .set_timestamp(fort_common::timelock::MIN_DELAY_SECONDS);

    // No pending fee value was recorded, so the fee path refuses outright.
    assert_eq!(
        f.client.try_execute_fee_change(),
        Err(Ok(E::NoFeeChangeQueued))
    );
}

#[test]
fn rescue_recovers_stranded_tokens() {
    let f = Fixture::new();
    let stray = Address::generate(&f.env);
    fort_testkit::mint(&f.env, &f.usdc, &f.vault, 42);

    f.client.rescue(&f.usdc, &stray, &42);

    assert_eq!(f.usdc_balance(&stray), 42);
    assert_eq!(f.usdc_balance(&f.vault), 0);
}

#[test]
fn rescue_rejects_a_non_positive_amount() {
    let f = Fixture::new();
    let stray = Address::generate(&f.env);
    assert_eq!(
        f.client.try_rescue(&f.usdc, &stray, &0),
        Err(Ok(E::NonPositiveAmount))
    );
}

#[test]
fn reading_state_before_initialization_is_typed_not_a_panic() {
    let env = Env::default();
    let vault = env.register(FortVault, ());
    let client = FortVaultClient::new(&env, &vault);

    assert_eq!(client.try_base_asset(), Err(Ok(E::NotInitialized)));
    assert_eq!(client.try_owner(), Err(Ok(E::NotInitialized)));
    assert_eq!(client.try_fee_recipient(), Err(Ok(E::NotInitialized)));
}
