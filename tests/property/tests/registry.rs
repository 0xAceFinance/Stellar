//! Generated **registry operation sequences** — I11, against a model.
//!
//! I11 says the key list and the entry map never disagree. That is a claim
//! about a *pair* of storage entries, and a pair only comes apart under a
//! sequence: register, remove, re-register, disable, remove again. Any single
//! operation looks correct in isolation, which is why the vault's unit tier
//! (which tests operations one at a time) cannot settle it.
//!
//! So this drives arbitrary sequences against a plain Rust model of what the
//! registry should contain, and after **every** operation asserts three things:
//!
//! 1. `protocols()` — the key list — holds exactly the model's keys.
//! 2. It holds no key twice. A duplicate is the specific failure mode of a
//!    "push on register" implementation that forgets the `contains` check, and
//!    it survives a set comparison, so it is asserted separately.
//! 3. `protocol(key)` answers for exactly the keys in the list, with the right
//!    `enabled` flag, and errors for every key not in it.
//!
//! The third is what ties the two structures together: a key present in the
//! list whose entry was deleted is precisely the inconsistency I11 forbids, and
//! it fails here as an `UnknownProtocol` on a key the list claimed to have.

use fort_integration::World;
use fort_property::{env_config, unmeter};
use fort_vault::FortVaultClient;
use proptest::prelude::*;
use soroban_sdk::{Address, Symbol};
use std::collections::BTreeMap;

const CASES: u32 = 32;

/// A pool of keys small enough that a generated sequence collides on them —
/// re-registering an existing key, removing a missing one — which is where the
/// interesting transitions are.
const KEYS: [&str; 4] = ["alpha", "beta", "gamma", "delta"];

#[derive(Clone, Copy, Debug)]
enum Op {
    Register(usize),
    Remove(usize),
    SetEnabled(usize, bool),
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        3 => (0usize..KEYS.len()).prop_map(Op::Register),
        2 => (0usize..KEYS.len()).prop_map(Op::Remove),
        2 => (0usize..KEYS.len(), any::<bool>()).prop_map(|(k, e)| Op::SetEnabled(k, e)),
    ]
}

/// The model, and the assertion that the contract agrees with it.
fn assert_agrees(w: &World, model: &BTreeMap<usize, bool>, after: &str) {
    let vault = FortVaultClient::new(&w.env, &w.vault);
    let listed = vault.protocols();

    // The World pre-registers three protocols of its own; this suite's keys are
    // disjoint from those, so the model is compared against the listed keys
    // filtered to the pool it owns.
    let mut mine: std::vec::Vec<usize> = std::vec::Vec::new();
    for key in listed.iter() {
        if let Some(i) = KEYS
            .iter()
            .position(|name| key == Symbol::new(&w.env, name))
        {
            assert!(
                !mine.contains(&i),
                "after {after}: the key list holds `{}` twice",
                KEYS[i]
            );
            mine.push(i);
        }
    }
    mine.sort_unstable();

    let expected: std::vec::Vec<usize> = model.keys().copied().collect();
    assert_eq!(
        mine, expected,
        "after {after}: the key list and the model disagree"
    );

    // Every listed key resolves, with the enabled flag the model recorded.
    for (i, enabled) in model {
        let info = vault
            .try_protocol(&Symbol::new(&w.env, KEYS[*i]))
            .unwrap_or_else(|_| {
                panic!(
                    "after {after}: `{}` is in the key list but has no entry — \
                     the two structures have come apart",
                    KEYS[*i]
                )
            })
            .expect("a registered protocol resolves");
        assert_eq!(
            info.enabled, *enabled,
            "after {after}: `{}` reports the wrong enabled flag",
            KEYS[*i]
        );
    }

    // And every key *not* in the model resolves to nothing.
    for (i, name) in KEYS.iter().enumerate() {
        if model.contains_key(&i) {
            continue;
        }
        assert!(
            vault.try_protocol(&Symbol::new(&w.env, name)).is_err(),
            "after {after}: `{name}` was removed but still resolves"
        );
    }
}

proptest! {
    #![proptest_config(env_config(CASES))]

    /// Any sequence of registry operations leaves the map and the key list
    /// agreeing — checked after every step, not just at the end.
    ///
    /// Checking only at the end would let an inconsistency appear and be healed
    /// by a later operation, which is the failure a user hits between the two.
    #[test]
    fn any_registry_sequence_keeps_the_map_and_the_list_in_agreement(
        ops in proptest::collection::vec(op(), 1..=12),
    ) {
        let w = World::new(10_000, 10_000);
        unmeter(&w.env);
        let vault = FortVaultClient::new(&w.env, &w.vault);

        // One adapter, registered under whichever keys the sequence asks for.
        // The registry stores an address; which address it is has no bearing on
        // I11.
        let adapter: Address = w.vault_blend.clone();

        let mut model: BTreeMap<usize, bool> = BTreeMap::new();
        assert_agrees(&w, &model, "setup");

        for (n, o) in ops.iter().enumerate() {
            match o {
                Op::Register(i) => {
                    let r = vault.try_register_protocol(&Symbol::new(&w.env, KEYS[*i]), &adapter);
                    if model.contains_key(i) {
                        // Re-registering an existing key must be refused, not
                        // silently overwritten: an overwrite would rebind an
                        // adapter address under a key users already trust.
                        prop_assert!(r.is_err(), "re-registering `{}` was accepted", KEYS[*i]);
                    } else {
                        prop_assert!(r.is_ok(), "registering `{}` failed", KEYS[*i]);
                        model.insert(*i, true);
                    }
                }
                Op::Remove(i) => {
                    let r = vault.try_remove_protocol(&Symbol::new(&w.env, KEYS[*i]));
                    if model.contains_key(i) {
                        prop_assert!(r.is_ok(), "removing `{}` failed", KEYS[*i]);
                        model.remove(i);
                    } else {
                        prop_assert!(r.is_err(), "removing the absent `{}` was accepted", KEYS[*i]);
                    }
                }
                Op::SetEnabled(i, enabled) => {
                    let r = vault
                        .try_set_protocol_enabled(&Symbol::new(&w.env, KEYS[*i]), enabled);
                    if model.contains_key(i) {
                        prop_assert!(r.is_ok(), "toggling `{}` failed", KEYS[*i]);
                        model.insert(*i, *enabled);
                    } else {
                        prop_assert!(r.is_err(), "toggling the absent `{}` was accepted", KEYS[*i]);
                    }
                }
            }
            assert_agrees(&w, &model, &std::format!("operation {n} ({o:?})"));
        }
    }

    /// A disabled protocol is still registered, and a removed one is not.
    ///
    /// The distinction is the whole reason `set_protocol_enabled` exists
    /// (`registry.rs`: disabling "keeps the registration so an operator can
    /// stop new dispatches without losing the adapter address"), and conflating
    /// the two is how an emergency disable turns into a re-entry of an address
    /// from memory.
    #[test]
    fn disabling_is_not_removing(i in 0usize..KEYS.len()) {
        let w = World::new(10_000, 10_000);
        unmeter(&w.env);
        let vault = FortVaultClient::new(&w.env, &w.vault);
        let key = Symbol::new(&w.env, KEYS[i]);

        vault.register_protocol(&key, &w.vault_blend);
        vault.set_protocol_enabled(&key, &false);

        prop_assert!(
            vault.protocols().contains(&key),
            "a disabled protocol left the key list"
        );
        prop_assert_eq!(vault.protocol(&key).adapter, w.vault_blend.clone());
        prop_assert!(!vault.protocol(&key).enabled);

        vault.remove_protocol(&key);
        prop_assert!(!vault.protocols().contains(&key), "a removed protocol stayed listed");
        prop_assert!(vault.try_protocol(&key).is_err());
    }
}
