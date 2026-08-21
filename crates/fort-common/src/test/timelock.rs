use soroban_sdk::testutils::Ledger as _;
use soroban_sdk::BytesN;

use super::{addr, advance_time, frame, setup};
use crate::{ownership, timelock, CommonError};

fn hash(env: &soroban_sdk::Env, byte: u8) -> BytesN<32> {
    BytesN::from_array(env, &[byte; 32])
}

#[test]
fn queue_then_consume_after_delay() {
    let (env, id) = setup();
    let owner = addr(&env);
    let h = hash(&env, 1);

    env.as_contract(&id, || {
        ownership::initialize_owner(&env, &owner).unwrap();
        assert_eq!(timelock::queue(&env, &h), Ok(()));

        advance_time(&env, timelock::MIN_DELAY_SECONDS);
        assert_eq!(timelock::consume(&env, &h), Ok(()));

        // Consuming clears the slot, so the action cannot execute twice.
        assert_eq!(
            timelock::consume(&env, &h),
            Err(CommonError::NoActionQueued)
        );
    });
}

#[test]
fn consume_before_delay_is_rejected() {
    let (env, id) = setup();
    let owner = addr(&env);
    let h = hash(&env, 2);

    env.as_contract(&id, || {
        ownership::initialize_owner(&env, &owner).unwrap();
        timelock::queue(&env, &h).unwrap();

        // One second short of ready.
        advance_time(&env, timelock::MIN_DELAY_SECONDS - 1);
        assert_eq!(
            timelock::consume(&env, &h),
            Err(CommonError::TimelockNotElapsed)
        );
    });
}

#[test]
fn consume_at_exactly_ready_at_is_allowed() {
    let (env, id) = setup();
    let owner = addr(&env);
    let h = hash(&env, 3);

    env.as_contract(&id, || {
        ownership::initialize_owner(&env, &owner).unwrap();
        timelock::queue(&env, &h).unwrap();
        let ready = timelock::ready_at(&env).unwrap();

        env.ledger().set_timestamp(ready);
        assert_eq!(timelock::consume(&env, &h), Ok(()));
    });
}

#[test]
fn consume_after_window_is_rejected() {
    let (env, id) = setup();
    let owner = addr(&env);
    let h = hash(&env, 4);

    env.as_contract(&id, || {
        ownership::initialize_owner(&env, &owner).unwrap();
        timelock::queue(&env, &h).unwrap();

        advance_time(
            &env,
            timelock::MIN_DELAY_SECONDS + timelock::EXECUTION_WINDOW_SECONDS + 1,
        );
        assert_eq!(
            timelock::consume(&env, &h),
            Err(CommonError::TimelockExpired)
        );
    });
}

#[test]
fn consume_at_exactly_expiry_is_allowed() {
    let (env, id) = setup();
    let owner = addr(&env);
    let h = hash(&env, 5);

    env.as_contract(&id, || {
        ownership::initialize_owner(&env, &owner).unwrap();
        timelock::queue(&env, &h).unwrap();
        let ready = timelock::ready_at(&env).unwrap();

        env.ledger()
            .set_timestamp(ready + timelock::EXECUTION_WINDOW_SECONDS);
        assert_eq!(timelock::consume(&env, &h), Ok(()));
    });
}

#[test]
fn double_queue_is_rejected() {
    let (env, id) = setup();
    let owner = addr(&env);
    let a = hash(&env, 6);
    let b = hash(&env, 7);

    frame(&env, &id, || ownership::initialize_owner(&env, &owner)).unwrap();
    frame(&env, &id, || timelock::queue(&env, &a)).unwrap();
    assert_eq!(
        frame(&env, &id, || timelock::queue(&env, &b)),
        Err(CommonError::ActionAlreadyQueued)
    );
}

/// The guard that stops a queued upgrade being swapped for a different one at
/// execution time.
#[test]
fn consuming_a_different_hash_is_rejected() {
    let (env, id) = setup();
    let owner = addr(&env);
    let queued = hash(&env, 8);
    let other = hash(&env, 9);

    env.as_contract(&id, || {
        ownership::initialize_owner(&env, &owner).unwrap();
        timelock::queue(&env, &queued).unwrap();
        advance_time(&env, timelock::MIN_DELAY_SECONDS);

        assert_eq!(
            timelock::consume(&env, &other),
            Err(CommonError::ActionHashMismatch)
        );
        // The real action survives the failed attempt.
        assert_eq!(timelock::consume(&env, &queued), Ok(()));
    });
}

#[test]
fn consume_with_nothing_queued_is_rejected() {
    let (env, id) = setup();
    let owner = addr(&env);
    let h = hash(&env, 10);

    env.as_contract(&id, || {
        ownership::initialize_owner(&env, &owner).unwrap();
        assert_eq!(
            timelock::consume(&env, &h),
            Err(CommonError::NoActionQueued)
        );
    });
}

#[test]
fn cancel_removes_the_queued_action() {
    let (env, id) = setup();
    let owner = addr(&env);
    let h = hash(&env, 11);

    frame(&env, &id, || ownership::initialize_owner(&env, &owner)).unwrap();
    frame(&env, &id, || timelock::queue(&env, &h)).unwrap();
    assert_eq!(frame(&env, &id, || timelock::cancel(&env)), Ok(()));

    advance_time(&env, timelock::MIN_DELAY_SECONDS);
    frame(&env, &id, || {
        assert_eq!(
            timelock::consume(&env, &h),
            Err(CommonError::NoActionQueued)
        );
    });

    // And the slot is free again.
    assert_eq!(frame(&env, &id, || timelock::queue(&env, &h)), Ok(()));
}

#[test]
fn cancel_with_nothing_queued_is_rejected() {
    let (env, id) = setup();
    let owner = addr(&env);

    env.as_contract(&id, || {
        ownership::initialize_owner(&env, &owner).unwrap();
        assert_eq!(timelock::cancel(&env), Err(CommonError::NoActionQueued));
    });
}

#[test]
fn delay_bounds_are_enforced() {
    let (env, id) = setup();
    let owner = addr(&env);

    frame(&env, &id, || ownership::initialize_owner(&env, &owner)).unwrap();

    assert_eq!(
        frame(&env, &id, || timelock::set_delay(
            &env,
            timelock::MIN_DELAY_SECONDS - 1
        )),
        Err(CommonError::DelayOutOfBounds)
    );
    assert_eq!(
        frame(&env, &id, || timelock::set_delay(
            &env,
            timelock::MAX_DELAY_SECONDS + 1
        )),
        Err(CommonError::DelayOutOfBounds)
    );

    // Both bounds are inclusive.
    assert_eq!(
        frame(&env, &id, || timelock::set_delay(
            &env,
            timelock::MIN_DELAY_SECONDS
        )),
        Ok(())
    );
    assert_eq!(
        frame(&env, &id, || timelock::set_delay(
            &env,
            timelock::MAX_DELAY_SECONDS
        )),
        Ok(())
    );
}

#[test]
fn a_configured_delay_is_applied_to_new_actions() {
    let (env, id) = setup();
    let owner = addr(&env);
    let h = hash(&env, 12);
    let custom = timelock::MIN_DELAY_SECONDS * 2;

    frame(&env, &id, || ownership::initialize_owner(&env, &owner)).unwrap();
    frame(&env, &id, || timelock::set_delay(&env, custom)).unwrap();
    frame(&env, &id, || timelock::queue(&env, &h)).unwrap();

    advance_time(&env, custom - 1);
    frame(&env, &id, || {
        assert_eq!(
            timelock::consume(&env, &h),
            Err(CommonError::TimelockNotElapsed)
        );
    });

    advance_time(&env, 1);
    assert_eq!(frame(&env, &id, || timelock::consume(&env, &h)), Ok(()));
}

/// Changing the delay must not move the goalposts for an action already queued.
/// Otherwise an owner could queue, then shorten the delay, and execute early —
/// which would make the timelock decorative.
#[test]
fn changing_the_delay_does_not_accelerate_a_queued_action() {
    let (env, id) = setup();
    let owner = addr(&env);
    let h = hash(&env, 13);
    let long = timelock::MAX_DELAY_SECONDS;

    frame(&env, &id, || ownership::initialize_owner(&env, &owner)).unwrap();
    frame(&env, &id, || timelock::set_delay(&env, long)).unwrap();
    frame(&env, &id, || timelock::queue(&env, &h)).unwrap();
    let ready_before = frame(&env, &id, || timelock::ready_at(&env)).unwrap();

    frame(&env, &id, || {
        timelock::set_delay(&env, timelock::MIN_DELAY_SECONDS)
    })
    .unwrap();
    frame(&env, &id, || {
        assert_eq!(timelock::ready_at(&env).unwrap(), ready_before);
    });

    advance_time(&env, timelock::MIN_DELAY_SECONDS);
    frame(&env, &id, || {
        assert_eq!(
            timelock::consume(&env, &h),
            Err(CommonError::TimelockNotElapsed)
        );
    });
}

#[test]
fn ready_at_with_nothing_queued_is_rejected() {
    let (env, id) = setup();
    let owner = addr(&env);

    env.as_contract(&id, || {
        ownership::initialize_owner(&env, &owner).unwrap();
        assert_eq!(timelock::ready_at(&env), Err(CommonError::NoActionQueued));
    });
}
