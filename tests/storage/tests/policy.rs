//! Policy conformance: every entry, every contract, measured rather than assumed.
//!
//! The sweep enumerates storage with `all()` instead of naming keys, so it
//! covers a key the day it is added rather than the day someone remembers to
//! list it here. That matters more than it sounds: the registry entries, the
//! adapter venue lists, the allowlist entries and the cross-chain records are
//! written by four different modules, and only one of them was written with TTL
//! in mind from the start.

use fort_common::ttl;
use fort_integration::{key_blend, key_sep56, key_soroswap, World, FOREVER};
use fort_interfaces::{PoolParams, SoroswapParams, ValueKind, VaultParams};
use fort_storage::*;
use fort_vault::{DepositEntry, FortVaultClient};
use soroban_sdk::{vec, Address};

/// Slack for the ledgers a fixture's own calls consume. Generous on purpose: the
/// assertion is about a 120-day policy, and being a few hundred ledgers off is
/// bookkeeping, not drift.
const SLACK: u32 = 5_000;

fn journeyed_world() -> World {
    let w = World::new(10_000, 10_000);
    w.mint(&w.usdc, &w.user, 2_000);

    // One deposit through each venue class, so every registry entry and every
    // adapter venue list has actually been touched by a user call rather than
    // only by setup.
    let vault = FortVaultClient::new(&w.env, &w.vault);
    vault.deposit(
        &w.user,
        &vec![
            &w.env,
            DepositEntry {
                protocol: key_sep56(&w.env),
                amount: 1_000,
                output_kind: ValueKind::Token,
                token_out: w.sep56_share.clone(),
                min_out: 1,
                params: fort_interfaces::AdapterParams::Sep56Vault(VaultParams {
                    vault: w.sep56.clone(),
                }),
            },
            DepositEntry {
                protocol: key_blend(&w.env),
                amount: 1_000,
                output_kind: ValueKind::Position,
                token_out: w.usdc.clone(),
                min_out: 1,
                params: fort_interfaces::AdapterParams::BlendSupply(PoolParams {
                    pool: w.pool.clone(),
                }),
            },
        ],
        &FOREVER,
    );
    w
}

/// **The sweep.** After a real user journey, no persistent entry anywhere is
/// below the policy bump.
#[test]
fn every_persistent_entry_in_every_contract_is_at_the_policy_bump() {
    let w = journeyed_world();

    let mut audited = 0;
    for contract in w.fortress_contracts().iter() {
        let entries = persistent_ttls(&w.env, &contract);
        audited += entries.len();
        assert_persistent_policy(&w.env, &contract, "world", SLACK);
    }

    assert!(
        audited >= 6,
        "the sweep found only {audited} persistent entries — either the fixture \
         stopped exercising the contracts or storage moved somewhere this tier \
         is not looking"
    );
}

/// Instance storage is a persistent entry too (protocol 23), so it is held to
/// its own bump on every contract.
#[test]
fn every_contracts_instance_is_at_the_policy_bump() {
    let w = journeyed_world();
    for contract in w.fortress_contracts().iter() {
        assert_instance_policy(&w.env, &contract, "world", SLACK);
    }
}

/// The cross-chain router separately, because its entries are the per-user ones.
#[test]
fn a_cross_chain_request_is_written_at_the_policy_bump() {
    let e = Escrow::new();
    e.mint(&e.user, 1_000);
    let id = e.deposit(&e.user.clone(), 1_000);

    // The record, the sender's nonce and the escrow accumulator.
    assert!(
        persistent_count(&e.env, &e.router) >= 3,
        "expected the record, the nonce and the escrow accumulator"
    );
    assert_persistent_policy(&e.env, &e.router, "cross-chain router", SLACK);
    assert_instance_policy(&e.env, &e.router, "cross-chain router", SLACK);

    let _ = id;
}

/// Extension happens on **read** as well as write, which is the policy that
/// keeps a record alive under an owner who only ever checks on it.
///
/// Advance to just inside the threshold, read, and the entry is back at the full
/// bump. Without read-extension it would keep sliding towards archival while
/// being used.
#[test]
fn reading_a_request_extends_it() {
    let e = Escrow::new();
    e.mint(&e.user, 1_000);
    let id = e.deposit(&e.user.clone(), 1_000);

    // Just past the 60-day threshold, so the next touch must bump.
    advance_days(&e.env, 61);
    let before = highest_persistent_ttl(&e.env, &e.router).expect("entries exist");
    assert!(
        before < ttl::PERSISTENT_THRESHOLD_LEDGERS + SLACK,
        "the fixture did not actually age the entries: ttl {before}"
    );
    assert_eq!(
        entries_at_bump(&e.env, &e.router, SLACK),
        0,
        "nothing should be warm before the read"
    );

    // A pure read — no state changes, no value moves.
    let record = e.client.deposit_request(&id);
    assert_eq!(record.amount, 1_000);

    let after = highest_persistent_ttl(&e.env, &e.router).expect("entries exist");
    assert!(
        after > before,
        "a read must extend the record it read: ttl went {before} -> {after}"
    );
    assert!(
        entries_at_bump(&e.env, &e.router, SLACK) >= 1,
        "the record the read touched must come back at the full bump"
    );
}

/// A year of ordinary use, in 60-day steps. Nothing drifts downwards.
#[test]
fn a_year_of_use_never_leaves_an_entry_below_the_threshold() {
    let w = journeyed_world();
    let vault = FortVaultClient::new(&w.env, &w.vault);

    for round in 0..6 {
        advance_days(&w.env, 60);
        w.mint(&w.usdc, &w.user, 100);
        vault.deposit(
            &w.user,
            &vec![
                &w.env,
                DepositEntry {
                    protocol: key_sep56(&w.env),
                    amount: 100,
                    output_kind: ValueKind::Token,
                    token_out: w.sep56_share.clone(),
                    min_out: 1,
                    params: fort_interfaces::AdapterParams::Sep56Vault(VaultParams {
                        vault: w.sep56.clone(),
                    }),
                },
            ],
            &FOREVER,
        );

        // The entries this journey uses — the vault's registry entry for the
        // venue, and the adapter's venue list — are back at the bump every time.
        for contract in [&w.vault, &w.vault_sep56] {
            assert_touched_entries_at_bump(&w.env, contract, &std::format!("round {round}"), SLACK);
        }
        assert_instance_policy(&w.env, &w.vault, "vault", SLACK);
    }
}

/// The swap router and executor hold their registries persistently too, and are
/// reached by their own entry points rather than the vault's.
#[test]
fn the_swap_router_and_executor_extend_their_registries() {
    let w = World::new(10_000, 10_000);
    w.mint(&w.xlm, &w.user, 1_000);

    advance_days(&w.env, 61);

    fort_swap_router::FortSwapRouterClient::new(&w.env, &w.swap_router).swap_and_split(
        &w.user,
        &w.xlm,
        &1_000,
        &fort_swap_router::SwapLeg {
            protocol: key_soroswap(&w.env),
            min_out: 1,
            params: fort_interfaces::AdapterParams::Soroswap(SoroswapParams {
                router: w.router.clone(),
                path: vec![&w.env, w.xlm.clone(), w.usdc.clone()],
                deadline: FOREVER,
            }),
        },
        &vec![
            &w.env,
            fort_swap_router::SplitEntry {
                protocol: key_sep56(&w.env),
                bps: 10_000,
                output_kind: ValueKind::Token,
                token_out: w.sep56_share.clone(),
                min_out: 1,
                params: fort_interfaces::AdapterParams::Sep56Vault(VaultParams {
                    vault: w.sep56.clone(),
                }),
            },
        ],
        &FOREVER,
    );

    assert_touched_entries_at_bump(&w.env, &w.swap_router, "swap router", SLACK);
    assert_instance_policy(&w.env, &w.swap_router, "swap router", SLACK);
    assert_touched_entries_at_bump(&w.env, &w.swap_sep56, "swap sep56 adapter", SLACK);
    assert_touched_entries_at_bump(&w.env, &w.swap_soroswap, "soroswap adapter", SLACK);
}

/// A registry key that is *removed* takes its entry with it. An entry left
/// behind would keep costing rent and would still answer a stale read.
#[test]
fn removing_a_protocol_removes_its_entry() {
    let w = World::new(10_000, 10_000);
    let vault = FortVaultClient::new(&w.env, &w.vault);
    let before = persistent_count(&w.env, &w.vault);

    vault.remove_protocol(&key_blend(&w.env));

    let after = persistent_count(&w.env, &w.vault);
    assert!(
        after < before,
        "removing a protocol must delete its entry: {before} -> {after}"
    );
    assert_persistent_policy(&w.env, &w.vault, "after removal", SLACK);
}

/// Nothing in the workspace stores anything in temporary storage except the
/// flash receiver's armed plan, and that is disarmed before the call returns.
///
/// Temporary entries cannot be restored, so an entry surviving here would be the
/// one storage bug that loses funds outright.
#[test]
fn no_contract_leaves_anything_in_temporary_storage() {
    let w = journeyed_world();
    for contract in w.fortress_contracts().iter() {
        let temp = temporary_ttls(&w.env, &contract);
        assert!(
            temp.is_empty(),
            "{contract:?} left {} entries in temporary storage, which cannot be \
             restored once archived",
            temp.len()
        );
    }

    let e = Escrow::new();
    e.mint(&e.user, 1_000);
    e.deposit(&e.user.clone(), 1_000);
    for contract in [&e.router, &e.adapter] {
        assert!(
            temporary_ttls(&e.env, contract).is_empty(),
            "{contract:?} left something in temporary storage"
        );
    }
}

/// Guards the fixture itself: `World` has to keep listing every contract, or
/// every sweep above quietly checks less than it claims.
#[test]
fn the_sweep_covers_every_deployed_contract_in_the_world() {
    let w = World::new(10_000, 10_000);
    let contracts: soroban_sdk::Vec<Address> = w.fortress_contracts();
    assert_eq!(
        contracts.len(),
        11,
        "the world lists {} contracts; if one was added, the sweep needs it too",
        contracts.len()
    );
}
