use super::{addr, frame, setup};
use crate::{ownership, pause, CommonError};

#[test]
fn starts_unpaused() {
    let (env, id) = setup();
    frame(&env, &id, || {
        assert!(!pause::is_paused(&env));
        assert_eq!(pause::when_not_paused(&env), Ok(()));
    });
}

#[test]
fn pause_blocks_the_guard() {
    let (env, id) = setup();
    let owner = addr(&env);

    frame(&env, &id, || ownership::initialize_owner(&env, &owner)).unwrap();
    assert_eq!(frame(&env, &id, || pause::pause(&env)), Ok(()));

    frame(&env, &id, || {
        assert!(pause::is_paused(&env));
        assert_eq!(pause::when_not_paused(&env), Err(CommonError::Paused));
    });
}

#[test]
fn unpause_restores_the_guard() {
    let (env, id) = setup();
    let owner = addr(&env);

    frame(&env, &id, || ownership::initialize_owner(&env, &owner)).unwrap();
    frame(&env, &id, || pause::pause(&env)).unwrap();
    assert_eq!(frame(&env, &id, || pause::unpause(&env)), Ok(()));

    frame(&env, &id, || {
        assert!(!pause::is_paused(&env));
        assert_eq!(pause::when_not_paused(&env), Ok(()));
    });
}

/// A double pause is a typed error rather than a silent no-op. During an
/// incident the event log is the record of what happened, and a no-op that emits
/// nothing makes that record lie by omission.
#[test]
fn pausing_while_paused_is_rejected() {
    let (env, id) = setup();
    let owner = addr(&env);

    frame(&env, &id, || ownership::initialize_owner(&env, &owner)).unwrap();
    frame(&env, &id, || pause::pause(&env)).unwrap();

    assert_eq!(
        frame(&env, &id, || pause::pause(&env)),
        Err(CommonError::Paused)
    );
}

#[test]
fn unpausing_while_unpaused_is_rejected() {
    let (env, id) = setup();
    let owner = addr(&env);

    frame(&env, &id, || ownership::initialize_owner(&env, &owner)).unwrap();
    assert_eq!(
        frame(&env, &id, || pause::unpause(&env)),
        Err(CommonError::NotPaused)
    );
}

#[test]
fn pause_cycles_cleanly() {
    let (env, id) = setup();
    let owner = addr(&env);

    frame(&env, &id, || ownership::initialize_owner(&env, &owner)).unwrap();
    for _ in 0..3 {
        frame(&env, &id, || pause::pause(&env)).unwrap();
        frame(&env, &id, || pause::unpause(&env)).unwrap();
    }
    frame(&env, &id, || assert!(!pause::is_paused(&env)));
}

/// Pause must not block the path that lifts it, or the pause becomes the
/// incident.
#[test]
fn admin_recovery_still_works_while_paused() {
    let (env, id) = setup();
    let owner = addr(&env);
    let next = addr(&env);

    frame(&env, &id, || ownership::initialize_owner(&env, &owner)).unwrap();
    frame(&env, &id, || pause::pause(&env)).unwrap();

    // Ownership handover remains available under pause.
    frame(&env, &id, || ownership::propose_owner(&env, &next)).unwrap();
    frame(&env, &id, || ownership::accept_owner(&env)).unwrap();
    frame(&env, &id, || pause::unpause(&env)).unwrap();

    frame(&env, &id, || {
        assert!(!pause::is_paused(&env));
        assert_eq!(ownership::owner(&env), Ok(next.clone()));
    });
}

/// The guard every user entry point passes through extends the instance.
///
/// This is the whole of the fix `tests/storage` forced: before it,
/// `extend_instance` was reached only from admin paths, so a contract carrying
/// nothing but user traffic let its instance age out and every user afterwards
/// paid to restore it. Asserted here at the unit level as well as end to end,
/// because it is one line and one line is easy to lose.
#[test]
fn the_guard_extends_the_instance() {
    use crate::ttl;
    use soroban_sdk::testutils::storage::Instance as _;
    use soroban_sdk::testutils::Ledger as _;

    let (env, id) = setup();
    frame(&env, &id, || {
        env.storage()
            .instance()
            .set(&crate::CommonKey::FcPaused, &false);
        ttl::extend_instance(&env);
    });

    // Down to just under the 30-day threshold — extension is conditional on
    // being below it, so advancing by the threshold itself would prove nothing.
    let elapsed = ttl::INSTANCE_BUMP_LEDGERS - ttl::INSTANCE_THRESHOLD_LEDGERS + 1;
    env.ledger().with_mut(|l| {
        l.sequence_number += elapsed;
        l.timestamp += u64::from(elapsed) * 5;
    });

    frame(&env, &id, || {
        let before = env.storage().instance().get_ttl();
        assert!(before < ttl::INSTANCE_BUMP_LEDGERS);

        assert_eq!(pause::when_not_paused(&env), Ok(()));

        let after = env.storage().instance().get_ttl();
        assert!(
            after >= ttl::INSTANCE_BUMP_LEDGERS - 1,
            "the guard must return the instance to the bump: {before} -> {after}"
        );
    });
}
