use soroban_sdk::BytesN;

use super::{addr, advance_time, frame, setup};
use crate::{ownership, timelock, upgrade, CommonError};

fn hash(env: &soroban_sdk::Env, byte: u8) -> BytesN<32> {
    BytesN::from_array(env, &[byte; 32])
}

#[test]
fn storage_version_starts_at_zero_and_migrate_sets_it() {
    let (env, id) = setup();
    let owner = addr(&env);

    frame(&env, &id, || ownership::initialize_owner(&env, &owner)).unwrap();
    frame(&env, &id, || assert_eq!(upgrade::storage_version(&env), 0));

    assert_eq!(frame(&env, &id, || upgrade::migrate(&env)), Ok(()));
    frame(&env, &id, || {
        assert_eq!(upgrade::storage_version(&env), upgrade::STORAGE_VERSION);
    });
}

/// A migration hook that corrupts state when run twice is a migration hook that
/// will eventually be run twice.
#[test]
fn migrate_is_idempotent() {
    let (env, id) = setup();
    let owner = addr(&env);

    frame(&env, &id, || ownership::initialize_owner(&env, &owner)).unwrap();
    frame(&env, &id, || upgrade::migrate(&env)).unwrap();
    assert_eq!(frame(&env, &id, || upgrade::migrate(&env)), Ok(()));
    frame(&env, &id, || {
        assert_eq!(upgrade::storage_version(&env), upgrade::STORAGE_VERSION);
    });
}

#[test]
fn migrate_rejects_a_version_from_the_future() {
    let (env, id) = setup();
    let owner = addr(&env);

    frame(&env, &id, || ownership::initialize_owner(&env, &owner)).unwrap();
    frame(&env, &id, || {
        upgrade::force_storage_version(&env, upgrade::STORAGE_VERSION + 1)
    });
    assert_eq!(
        frame(&env, &id, || upgrade::migrate(&env)),
        Err(CommonError::StorageVersionMismatch)
    );
}

#[test]
fn queue_upgrade_records_the_hash() {
    let (env, id) = setup();
    let owner = addr(&env);
    let wasm = hash(&env, 0xAB);

    frame(&env, &id, || ownership::initialize_owner(&env, &owner)).unwrap();
    assert_eq!(
        frame(&env, &id, || upgrade::queue_upgrade(&env, &wasm)),
        Ok(())
    );
    frame(&env, &id, || {
        assert_eq!(upgrade::pending_upgrade(&env), Ok(wasm.clone()));
    });
}

#[test]
fn queue_upgrade_twice_is_rejected() {
    let (env, id) = setup();
    let owner = addr(&env);

    frame(&env, &id, || ownership::initialize_owner(&env, &owner)).unwrap();
    frame(&env, &id, || upgrade::queue_upgrade(&env, &hash(&env, 1))).unwrap();
    assert_eq!(
        frame(&env, &id, || upgrade::queue_upgrade(&env, &hash(&env, 2))),
        Err(CommonError::ActionAlreadyQueued)
    );
}

#[test]
fn pending_upgrade_with_nothing_queued_is_rejected() {
    let (env, id) = setup();
    let owner = addr(&env);

    env.as_contract(&id, || {
        ownership::initialize_owner(&env, &owner).unwrap();
        assert_eq!(
            upgrade::pending_upgrade(&env),
            Err(CommonError::NoActionQueued)
        );
    });
}

#[test]
fn cancel_upgrade_clears_the_queue() {
    let (env, id) = setup();
    let owner = addr(&env);
    let wasm = hash(&env, 3);

    frame(&env, &id, || ownership::initialize_owner(&env, &owner)).unwrap();
    frame(&env, &id, || upgrade::queue_upgrade(&env, &wasm)).unwrap();
    assert_eq!(frame(&env, &id, || upgrade::cancel_upgrade(&env)), Ok(()));
    frame(&env, &id, || {
        assert_eq!(
            upgrade::pending_upgrade(&env),
            Err(CommonError::NoActionQueued)
        );
    });
}

/// The gating checks, verified without performing the WASM swap itself.
/// `check_upgrade_ready` is the whole guard that `execute_upgrade` runs before
/// touching `update_current_contract_wasm`; separating it is what makes the
/// guard testable without a compiled artifact on disk.
#[test]
fn upgrade_gating_enforces_delay_window_and_hash() {
    let (env, id) = setup();
    let owner = addr(&env);
    let wasm = hash(&env, 4);
    let other = hash(&env, 5);

    frame(&env, &id, || ownership::initialize_owner(&env, &owner)).unwrap();
    frame(&env, &id, || upgrade::queue_upgrade(&env, &wasm)).unwrap();

    // Too early.
    frame(&env, &id, || {
        assert_eq!(
            upgrade::check_upgrade_ready(&env, &wasm),
            Err(CommonError::TimelockNotElapsed)
        );
    });

    advance_time(&env, timelock::MIN_DELAY_SECONDS);

    frame(&env, &id, || {
        // Right time, wrong hash.
        assert_eq!(
            upgrade::check_upgrade_ready(&env, &other),
            Err(CommonError::ActionHashMismatch)
        );
        // Right time, right hash.
        assert_eq!(upgrade::check_upgrade_ready(&env, &wasm), Ok(()));
    });
}

#[test]
fn upgrade_expires_after_the_execution_window() {
    let (env, id) = setup();
    let owner = addr(&env);
    let wasm = hash(&env, 6);

    frame(&env, &id, || ownership::initialize_owner(&env, &owner)).unwrap();
    frame(&env, &id, || upgrade::queue_upgrade(&env, &wasm)).unwrap();

    advance_time(
        &env,
        timelock::MIN_DELAY_SECONDS + timelock::EXECUTION_WINDOW_SECONDS + 1,
    );
    frame(&env, &id, || {
        assert_eq!(
            upgrade::check_upgrade_ready(&env, &wasm),
            Err(CommonError::TimelockExpired)
        );
    });
}

/// There must be no path that swaps WASM without passing the timelock.
#[test]
fn upgrade_cannot_be_readied_without_queueing() {
    let (env, id) = setup();
    let owner = addr(&env);

    env.as_contract(&id, || {
        ownership::initialize_owner(&env, &owner).unwrap();
        assert_eq!(
            upgrade::check_upgrade_ready(&env, &hash(&env, 7)),
            Err(CommonError::NoActionQueued)
        );
    });
}
