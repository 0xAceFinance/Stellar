use soroban_sdk::symbol_short;
use soroban_sdk::testutils::storage::{Instance as _, Persistent as _, Temporary as _};
use soroban_sdk::testutils::Ledger as _;

use super::setup;
use crate::ttl;

/// Advances the ledger sequence, which is what TTL is measured against.
/// Timestamps move too, at the 5s close time measured in RESEARCH.md §2, so a
/// test cannot advance sequence and pretend no wall-clock time passed.
fn advance_ledgers(env: &soroban_sdk::Env, n: u32) {
    env.ledger().with_mut(|li| {
        li.sequence_number += n;
        li.timestamp += (n as u64) * 5;
    });
}

// The relationships between the TTL constants are asserted at compile time in
// `ttl.rs` via `const _: () = assert!(..)`, which is strictly stronger than a
// runtime test: a bad policy fails the build rather than a test run.

#[test]
fn extend_instance_raises_the_instance_ttl() {
    let (env, id) = setup();

    env.as_contract(&id, || {
        env.storage().instance().set(&symbol_short!("k"), &1u32);
        ttl::extend_instance(&env);

        let live = env.storage().instance().get_ttl();
        assert!(
            live >= ttl::INSTANCE_BUMP_LEDGERS - 1,
            "instance ttl {} should be at the bump target {}",
            live,
            ttl::INSTANCE_BUMP_LEDGERS
        );
    });
}

#[test]
fn extend_persistent_raises_the_entry_ttl() {
    let (env, id) = setup();
    let key = symbol_short!("pk");

    env.as_contract(&id, || {
        env.storage().persistent().set(&key, &42u32);
        ttl::extend_persistent(&env, &key);

        let live = env.storage().persistent().get_ttl(&key);
        assert!(
            live >= ttl::PERSISTENT_BUMP_LEDGERS - 1,
            "persistent ttl {} should be at the bump target {}",
            live,
            ttl::PERSISTENT_BUMP_LEDGERS
        );
    });
}

/// The scenario that actually matters: a per-user record written once, then read
/// again long enough later that the default TTL would have lapsed. This is the
/// cross-chain claim in Phase 8, compressed into a unit test.
#[test]
fn a_persistent_entry_survives_past_the_default_ttl_when_extended() {
    let (env, id) = setup();
    let key = symbol_short!("req");

    env.as_contract(&id, || {
        env.storage().persistent().set(&key, &7u32);
        ttl::extend_persistent(&env, &key);
    });

    // Well past min_persistent_ttl (120_960 ledgers, ~7 days) but inside the
    // 120-day bump.
    advance_ledgers(&env, ttl::NETWORK_MIN_PERSISTENT_TTL + 10_000);

    env.as_contract(&id, || {
        assert!(
            env.storage().persistent().has(&key),
            "entry must still be live after the default TTL would have lapsed"
        );
        assert_eq!(env.storage().persistent().get::<_, u32>(&key), Some(7));
    });
}

/// Extension on *read* as well as write is the policy, because a record that is
/// only ever read would otherwise age out under an owner who keeps checking it.
#[test]
fn repeated_extension_keeps_an_entry_alive_indefinitely() {
    let (env, id) = setup();
    let key = symbol_short!("req");

    env.as_contract(&id, || {
        env.storage().persistent().set(&key, &1u32);
        ttl::extend_persistent(&env, &key);
    });

    for _ in 0..4 {
        advance_ledgers(&env, ttl::PERSISTENT_THRESHOLD_LEDGERS + 1);
        env.as_contract(&id, || {
            assert!(env.storage().persistent().has(&key));
            ttl::extend_persistent(&env, &key);
        });
    }

    env.as_contract(&id, || {
        assert_eq!(env.storage().persistent().get::<_, u32>(&key), Some(1));
    });
}

#[test]
fn extend_temporary_raises_the_entry_ttl() {
    let (env, id) = setup();
    let key = symbol_short!("tk");

    env.as_contract(&id, || {
        env.storage().temporary().set(&key, &1u32);
        ttl::extend_temporary(&env, &key);

        let live = env.storage().temporary().get_ttl(&key);
        assert!(
            live >= ttl::TEMPORARY_TTL_LEDGERS - 1,
            "temporary ttl {} should be at {}",
            live,
            ttl::TEMPORARY_TTL_LEDGERS
        );
    });
}
