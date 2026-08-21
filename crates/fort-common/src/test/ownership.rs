use soroban_sdk::testutils::Address as _;
use soroban_sdk::Address;

use super::{addr, frame, setup, setup_unmocked};
use crate::{ownership, CommonError};

#[test]
fn initialize_sets_owner() {
    let (env, id) = setup();
    let owner = addr(&env);

    env.as_contract(&id, || {
        assert_eq!(ownership::initialize_owner(&env, &owner), Ok(()));
        assert_eq!(ownership::owner(&env), Ok(owner.clone()));
    });
}

#[test]
fn initialize_twice_is_rejected() {
    let (env, id) = setup();
    let first = addr(&env);
    let second = addr(&env);

    env.as_contract(&id, || {
        assert_eq!(ownership::initialize_owner(&env, &first), Ok(()));
        assert_eq!(
            ownership::initialize_owner(&env, &second),
            Err(CommonError::AlreadyInitialized)
        );
        // The seizure attempt must not have taken effect.
        assert_eq!(ownership::owner(&env), Ok(first));
    });
}

#[test]
fn owner_before_initialize_is_not_initialized() {
    let (env, id) = setup();

    env.as_contract(&id, || {
        assert_eq!(ownership::owner(&env), Err(CommonError::NotInitialized));
        assert_eq!(
            ownership::require_owner(&env),
            Err(CommonError::NotInitialized)
        );
    });
}

#[test]
fn two_step_transfer_happy_path() {
    let (env, id) = setup();
    let owner = addr(&env);
    let next = addr(&env);

    frame(&env, &id, || ownership::initialize_owner(&env, &owner)).unwrap();
    assert_eq!(
        frame(&env, &id, || ownership::propose_owner(&env, &next)),
        Ok(())
    );

    // Ownership has NOT moved yet. This is the whole point of two steps.
    frame(&env, &id, || {
        assert_eq!(ownership::owner(&env), Ok(owner.clone()));
        assert_eq!(ownership::pending_owner(&env), Ok(next.clone()));
    });

    assert_eq!(frame(&env, &id, || ownership::accept_owner(&env)), Ok(()));

    frame(&env, &id, || {
        assert_eq!(ownership::owner(&env), Ok(next.clone()));
        assert_eq!(
            ownership::pending_owner(&env),
            Err(CommonError::NoPendingOwner)
        );
    });
}

#[test]
fn accept_without_proposal_is_rejected() {
    let (env, id) = setup();
    let owner = addr(&env);

    env.as_contract(&id, || {
        ownership::initialize_owner(&env, &owner).unwrap();
        assert_eq!(
            ownership::accept_owner(&env),
            Err(CommonError::NoPendingOwner)
        );
    });
}

#[test]
fn accepting_twice_is_rejected() {
    let (env, id) = setup();
    let owner = addr(&env);
    let next = addr(&env);

    frame(&env, &id, || ownership::initialize_owner(&env, &owner)).unwrap();
    frame(&env, &id, || ownership::propose_owner(&env, &next)).unwrap();
    frame(&env, &id, || ownership::accept_owner(&env)).unwrap();

    // The pending slot is cleared, so a replay cannot re-run the transfer.
    assert_eq!(
        frame(&env, &id, || ownership::accept_owner(&env)),
        Err(CommonError::NoPendingOwner)
    );
}

#[test]
fn proposing_the_current_owner_is_rejected() {
    let (env, id) = setup();
    let owner = addr(&env);

    env.as_contract(&id, || {
        ownership::initialize_owner(&env, &owner).unwrap();
        assert_eq!(
            ownership::propose_owner(&env, &owner),
            Err(CommonError::InvalidAddress)
        );
    });
}

#[test]
fn a_second_proposal_replaces_the_first() {
    let (env, id) = setup();
    let owner = addr(&env);
    let first = addr(&env);
    let second = addr(&env);

    frame(&env, &id, || ownership::initialize_owner(&env, &owner)).unwrap();
    frame(&env, &id, || ownership::propose_owner(&env, &first)).unwrap();
    frame(&env, &id, || ownership::propose_owner(&env, &second)).unwrap();

    frame(&env, &id, || {
        assert_eq!(ownership::pending_owner(&env), Ok(second.clone()));
    });

    // The superseded candidate is gone; acceptance lands on the second.
    frame(&env, &id, || ownership::accept_owner(&env)).unwrap();
    frame(&env, &id, || {
        assert_eq!(ownership::owner(&env), Ok(second.clone()))
    });
}

#[test]
fn cancel_clears_the_proposal() {
    let (env, id) = setup();
    let owner = addr(&env);
    let next = addr(&env);

    frame(&env, &id, || ownership::initialize_owner(&env, &owner)).unwrap();
    frame(&env, &id, || ownership::propose_owner(&env, &next)).unwrap();
    assert_eq!(
        frame(&env, &id, || ownership::cancel_proposal(&env)),
        Ok(())
    );

    frame(&env, &id, || {
        assert_eq!(
            ownership::pending_owner(&env),
            Err(CommonError::NoPendingOwner)
        );
        assert_eq!(
            ownership::accept_owner(&env),
            Err(CommonError::NoPendingOwner)
        );
        assert_eq!(ownership::owner(&env), Ok(owner.clone()));
    });
}

#[test]
fn cancel_without_proposal_is_rejected() {
    let (env, id) = setup();
    let owner = addr(&env);

    env.as_contract(&id, || {
        ownership::initialize_owner(&env, &owner).unwrap();
        assert_eq!(
            ownership::cancel_proposal(&env),
            Err(CommonError::NoPendingOwner)
        );
    });
}

/// Auth is mocked in every other test here. This one proves `require_owner`
/// genuinely reaches `require_auth`, rather than silently succeeding because the
/// harness never exercised it.
#[test]
#[should_panic]
fn require_owner_traps_without_authorization() {
    let (env, id) = setup_unmocked();
    let owner = Address::generate(&env);

    env.as_contract(&id, || {
        ownership::initialize_owner(&env, &owner).unwrap();
        let _ = ownership::require_owner(&env);
    });
}
