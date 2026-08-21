use super::{advance_time, setup};
use crate::{deadline, CommonError};

#[test]
fn future_deadline_passes() {
    let (env, id) = setup();
    env.as_contract(&id, || {
        let now = env.ledger().timestamp();
        assert_eq!(deadline::require_not_expired(&env, now + 1), Ok(()));
    });
}

/// The boundary is inclusive: a deadline equal to the current ledger timestamp
/// is still valid. Ledgers close every 5s, so an exclusive boundary would reject
/// transactions that arrived exactly on time.
#[test]
fn deadline_equal_to_now_passes() {
    let (env, id) = setup();
    env.as_contract(&id, || {
        let now = env.ledger().timestamp();
        assert_eq!(deadline::require_not_expired(&env, now), Ok(()));
    });
}

#[test]
fn past_deadline_is_rejected() {
    let (env, id) = setup();
    env.as_contract(&id, || {
        advance_time(&env, 100);
        let now = env.ledger().timestamp();
        assert_eq!(
            deadline::require_not_expired(&env, now - 1),
            Err(CommonError::DeadlineExpired)
        );
    });
}

#[test]
fn zero_deadline_is_rejected_once_time_has_moved() {
    let (env, id) = setup();
    env.as_contract(&id, || {
        advance_time(&env, 1);
        assert_eq!(
            deadline::require_not_expired(&env, 0),
            Err(CommonError::DeadlineExpired)
        );
    });
}
