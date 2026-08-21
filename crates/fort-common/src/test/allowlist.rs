use soroban_sdk::symbol_short;

use super::{addr, frame, setup};
use crate::{allowlist, ownership, CommonError};

/// Owner-gated calls each need their own frame; see [`super::frame`].
macro_rules! admin {
    ($env:expr, $id:expr, $call:expr) => {
        frame($env, $id, || $call)
    };
}

fn init(env: &soroban_sdk::Env, id: &soroban_sdk::Address) -> soroban_sdk::Address {
    let owner = addr(env);
    frame(env, id, || ownership::initialize_owner(env, &owner)).unwrap();
    owner
}

#[test]
fn allow_then_require_passes() {
    let (env, id) = setup();
    init(&env, &id);
    let target = addr(&env);
    let ep = symbol_short!("swap");

    assert_eq!(
        admin!(&env, &id, allowlist::allow(&env, &target, &ep)),
        Ok(())
    );

    frame(&env, &id, || {
        assert_eq!(allowlist::require_allowed(&env, &target, &ep), Ok(()));
        assert!(allowlist::is_allowed(&env, &target, &ep));
    });
}

#[test]
fn unknown_target_is_rejected() {
    let (env, id) = setup();
    init(&env, &id);
    let target = addr(&env);
    let ep = symbol_short!("swap");

    frame(&env, &id, || {
        assert_eq!(
            allowlist::require_allowed(&env, &target, &ep),
            Err(CommonError::TargetNotAllowed)
        );
        assert!(!allowlist::is_allowed(&env, &target, &ep));
    });
}

/// The finding this whole primitive exists for. Allowlisting a router's address
/// must not allowlist every function on that router — `set_admin` included.
#[test]
fn allowlisted_target_with_unlisted_entry_point_is_rejected() {
    let (env, id) = setup();
    init(&env, &id);
    let target = addr(&env);

    admin!(
        &env,
        &id,
        allowlist::allow(&env, &target, &symbol_short!("swap"))
    )
    .unwrap();

    frame(&env, &id, || {
        assert_eq!(
            allowlist::require_allowed(&env, &target, &symbol_short!("set_admin")),
            Err(CommonError::EntryPointNotAllowed)
        );
    });
}

#[test]
fn multiple_entry_points_per_target() {
    let (env, id) = setup();
    init(&env, &id);
    let target = addr(&env);

    admin!(
        &env,
        &id,
        allowlist::allow(&env, &target, &symbol_short!("swap"))
    )
    .unwrap();
    admin!(
        &env,
        &id,
        allowlist::allow(&env, &target, &symbol_short!("deposit"))
    )
    .unwrap();

    frame(&env, &id, || {
        assert_eq!(allowlist::entry_points(&env, &target).len(), 2);
        assert_eq!(allowlist::targets(&env).len(), 1);
    });
}

#[test]
fn allowing_the_same_pair_twice_does_not_duplicate() {
    let (env, id) = setup();
    init(&env, &id);
    let target = addr(&env);
    let ep = symbol_short!("swap");

    admin!(&env, &id, allowlist::allow(&env, &target, &ep)).unwrap();
    admin!(&env, &id, allowlist::allow(&env, &target, &ep)).unwrap();

    frame(&env, &id, || {
        assert_eq!(allowlist::entry_points(&env, &target).len(), 1);
        assert_eq!(allowlist::targets(&env).len(), 1);
    });
}

#[test]
fn revoke_removes_one_entry_point_only() {
    let (env, id) = setup();
    init(&env, &id);
    let target = addr(&env);

    admin!(
        &env,
        &id,
        allowlist::allow(&env, &target, &symbol_short!("swap"))
    )
    .unwrap();
    admin!(
        &env,
        &id,
        allowlist::allow(&env, &target, &symbol_short!("deposit"))
    )
    .unwrap();
    assert_eq!(
        admin!(
            &env,
            &id,
            allowlist::revoke(&env, &target, &symbol_short!("swap"))
        ),
        Ok(())
    );

    frame(&env, &id, || {
        assert_eq!(
            allowlist::require_allowed(&env, &target, &symbol_short!("swap")),
            Err(CommonError::EntryPointNotAllowed)
        );
        assert_eq!(
            allowlist::require_allowed(&env, &target, &symbol_short!("deposit")),
            Ok(())
        );
    });
}

/// Invariant I11: the target list and the entry-point map must never disagree.
/// Revoking the last entry point drops the target too, otherwise the list slowly
/// fills with targets that permit nothing.
#[test]
fn revoking_the_last_entry_point_drops_the_target() {
    let (env, id) = setup();
    init(&env, &id);
    let target = addr(&env);
    let ep = symbol_short!("swap");

    admin!(&env, &id, allowlist::allow(&env, &target, &ep)).unwrap();
    frame(&env, &id, || assert_eq!(allowlist::targets(&env).len(), 1));

    admin!(&env, &id, allowlist::revoke(&env, &target, &ep)).unwrap();

    frame(&env, &id, || {
        assert_eq!(allowlist::targets(&env).len(), 0);
        assert_eq!(allowlist::entry_points(&env, &target).len(), 0);
        assert_eq!(
            allowlist::require_allowed(&env, &target, &ep),
            Err(CommonError::TargetNotAllowed)
        );
    });
}

#[test]
fn revoke_target_clears_everything_for_that_target() {
    let (env, id) = setup();
    init(&env, &id);
    let a = addr(&env);
    let b = addr(&env);

    admin!(
        &env,
        &id,
        allowlist::allow(&env, &a, &symbol_short!("swap"))
    )
    .unwrap();
    admin!(
        &env,
        &id,
        allowlist::allow(&env, &a, &symbol_short!("deposit"))
    )
    .unwrap();
    admin!(
        &env,
        &id,
        allowlist::allow(&env, &b, &symbol_short!("swap"))
    )
    .unwrap();

    assert_eq!(
        admin!(&env, &id, allowlist::revoke_target(&env, &a)),
        Ok(())
    );

    frame(&env, &id, || {
        assert_eq!(allowlist::entry_points(&env, &a).len(), 0);
        assert_eq!(
            allowlist::require_allowed(&env, &a, &symbol_short!("swap")),
            Err(CommonError::TargetNotAllowed)
        );

        // The other target is untouched.
        assert_eq!(allowlist::targets(&env).len(), 1);
        assert_eq!(
            allowlist::require_allowed(&env, &b, &symbol_short!("swap")),
            Ok(())
        );
    });
}

#[test]
fn revoking_an_unlisted_target_is_rejected() {
    let (env, id) = setup();
    init(&env, &id);
    let target = addr(&env);

    assert_eq!(
        admin!(&env, &id, allowlist::revoke_target(&env, &target)),
        Err(CommonError::TargetNotAllowed)
    );
    assert_eq!(
        admin!(
            &env,
            &id,
            allowlist::revoke(&env, &target, &symbol_short!("swap"))
        ),
        Err(CommonError::TargetNotAllowed)
    );
}

#[test]
fn revoking_an_unlisted_entry_point_is_rejected() {
    let (env, id) = setup();
    init(&env, &id);
    let target = addr(&env);

    admin!(
        &env,
        &id,
        allowlist::allow(&env, &target, &symbol_short!("swap"))
    )
    .unwrap();
    assert_eq!(
        admin!(
            &env,
            &id,
            allowlist::revoke(&env, &target, &symbol_short!("nope"))
        ),
        Err(CommonError::EntryPointNotAllowed)
    );
}

/// Two targets may expose the same entry-point name without interfering.
#[test]
fn entry_points_are_scoped_per_target() {
    let (env, id) = setup();
    init(&env, &id);
    let a = addr(&env);
    let b = addr(&env);
    let ep = symbol_short!("swap");

    admin!(&env, &id, allowlist::allow(&env, &a, &ep)).unwrap();

    frame(&env, &id, || {
        assert_eq!(allowlist::require_allowed(&env, &a, &ep), Ok(()));
        assert_eq!(
            allowlist::require_allowed(&env, &b, &ep),
            Err(CommonError::TargetNotAllowed)
        );
    });
}
