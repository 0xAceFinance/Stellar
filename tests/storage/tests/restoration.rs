//! Archival and recovery — what the port prompt asked for, as protocol 23
//! actually behaves.
//!
//! The prompt's requirement was written against the old model: an archived entry
//! becomes unreachable, so a contract needs a restore path or the funds behind
//! the entry are stranded. Under protocol 23 the transaction that touches an
//! archived persistent entry restores it automatically, and the SDK emulates
//! that in tests (`soroban_sdk::_migrating::v23_archived_testing`).
//!
//! So the recovery test is not "prove funds can be recovered after archival" —
//! nothing is lost to recover. It is:
//!
//! 1. a dormant contract still works, end to end, after every entry it owns has
//!    aged past its TTL;
//! 2. the restoration is **paid for** in ledger writes and rent bumps by
//!    whoever's transaction triggers it, which is measured here rather than
//!    assumed small;
//! 3. a restored entry returns at the **network minimum** TTL, not at the policy
//!    bump — so a path that restores an entry and does not extend it has bought
//!    a week, not four months. FORTRESS extends on every read, which is what
//!    turns a weekly recurring cost into a one-off.
//!
//! Temporary storage is the exception with no recovery at all, and the last test
//! here is the one that would catch anything user-owned drifting into it.

use fort_common::ttl;
use fort_integration::{key_sep56, World, FOREVER};
use fort_interfaces::{ValueKind, VaultParams};
use fort_storage::*;
use fort_vault::{DepositEntry, FortVaultClient};
use soroban_sdk::testutils::Ledger as _;
use soroban_sdk::vec;

const SLACK: u32 = 5_000;

fn sep56_entry(w: &World, amount: i128) -> DepositEntry {
    DepositEntry {
        protocol: key_sep56(&w.env),
        amount,
        output_kind: ValueKind::Token,
        token_out: w.sep56_share.clone(),
        min_out: 1,
        params: fort_interfaces::AdapterParams::Sep56Vault(VaultParams {
            vault: w.sep56.clone(),
        }),
    }
}

/// **The recovery test.** Two hundred days of total silence — past the instance
/// bump, past the persistent bump, past every TTL the protocol holds — and the
/// next user deposit goes through as if nothing had happened.
#[test]
fn a_contract_dormant_past_every_ttl_still_works() {
    let w = World::new(10_000, 10_000);
    let vault = FortVaultClient::new(&w.env, &w.vault);

    advance_days(&w.env, 200);

    // Everything the vault owns has aged out by now — though *observing* that is
    // not free: reading a TTL through `as_contract` touches the entry, and a
    // touch is what triggers restoration, so the measurement itself brings the
    // entry back at the network floor. The honest assertion is therefore "no
    // longer anywhere near the bump", not "exactly zero".
    let floor = w.env.ledger().get().min_persistent_entry_ttl;
    let stale = lowest_persistent_ttl(&w.env, &w.vault).expect("entries exist");
    assert!(
        stale <= floor,
        "the fixture did not actually age the entries: lowest ttl {stale}"
    );

    w.mint(&w.usdc, &w.user, 1_000);
    vault.deposit(&w.user, &vec![&w.env, sep56_entry(&w, 1_000)], &FOREVER);

    // The deposit settled: value moved, and nothing was stranded on the way.
    assert_eq!(w.balance(&w.sep56_share, &w.user), 1_000);
    w.assert_nothing_stranded();

    // And the entries it used are back at the policy bump rather than at the
    // minimum the restoration gave them.
    assert_touched_entries_at_bump(&w.env, &w.vault, "after dormancy", SLACK);
    assert_instance_policy(&w.env, &w.vault, "after dormancy", SLACK);
}

/// **What restoration costs.** The same deposit, warm and cold, measured.
///
/// Not a threshold assertion — the numbers depend on the host's accounting and
/// would make a brittle ceiling. The assertion is directional and the numbers
/// are printed, because the point is that a cold call carries *more footprint*
/// than a warm one, in the contract where footprint is the binding budget
/// (RESEARCH.md §2).
#[test]
fn restoration_is_paid_for_in_ledger_writes() {
    let warm = {
        let w = World::new(10_000, 10_000);
        let vault = FortVaultClient::new(&w.env, &w.vault);
        w.mint(&w.usdc, &w.user, 2_000);
        vault.deposit(&w.user, &vec![&w.env, sep56_entry(&w, 1_000)], &FOREVER);

        w.env.cost_estimate().budget().reset_unlimited();
        vault.deposit(&w.user, &vec![&w.env, sep56_entry(&w, 1_000)], &FOREVER);
        let r = w.env.cost_estimate().resources();
        (r.write_entries, r.persistent_entry_rent_bumps)
    };

    let cold = {
        let w = World::new(10_000, 10_000);
        let vault = FortVaultClient::new(&w.env, &w.vault);
        w.mint(&w.usdc, &w.user, 2_000);
        vault.deposit(&w.user, &vec![&w.env, sep56_entry(&w, 1_000)], &FOREVER);

        advance_days(&w.env, 200);

        w.env.cost_estimate().budget().reset_unlimited();
        vault.deposit(&w.user, &vec![&w.env, sep56_entry(&w, 1_000)], &FOREVER);
        let r = w.env.cost_estimate().resources();
        (r.write_entries, r.persistent_entry_rent_bumps)
    };

    std::println!("warm: write_entries={} rent_bumps={}", warm.0, warm.1);
    std::println!("cold: write_entries={} rent_bumps={}", cold.0, cold.1);

    assert!(
        cold.0 >= warm.0,
        "a cold call cannot write fewer entries than a warm one: {cold:?} vs {warm:?}"
    );
    assert!(
        cold.1 >= warm.1,
        "a cold call cannot bump less rent than a warm one: {cold:?} vs {warm:?}"
    );
}

/// The semantics that make read-side extension worth its cost: a restored entry
/// comes back with the **network minimum** TTL, not with whatever it had before.
///
/// Left alone, such an entry re-archives within days and the next caller pays
/// again. FORTRESS's paths extend what they read, so the same entry leaves the
/// call at the full bump — the difference between a one-off cost and a standing
/// one, and the reason `ttl::touch_persistent` exists.
#[test]
fn a_restored_entry_returns_at_the_network_minimum_until_something_extends_it() {
    let e = Escrow::new();
    e.mint(&e.user, 1_000);
    let id = e.deposit(&e.user.clone(), 1_000);

    advance_days(&e.env, 200);
    let floor = e.env.ledger().get().min_persistent_entry_ttl;
    assert!(
        lowest_persistent_ttl(&e.env, &e.router).expect("entries exist") <= floor,
        "everything should have aged out"
    );

    // A read restores the record — and, because reads extend, leaves it at the
    // bump rather than at the minimum restoration gave it.
    let record = e.client.deposit_request(&id);
    assert_eq!(record.amount, 1_000, "the record survived intact");

    let restored_floor = floor;
    let highest = highest_persistent_ttl(&e.env, &e.router).expect("entries exist");
    assert!(
        highest > restored_floor,
        "the record is at {highest}, only the restoration floor {restored_floor} \
         — the read did not extend it, so it will archive again within days"
    );
    assert!(
        highest + SLACK >= ttl::PERSISTENT_BUMP_LEDGERS,
        "a touched entry must come back at the policy bump, not at {highest}"
    );
}

/// **The Phase 8 requirement.** A cross-chain withdrawal claimed a year after it
/// was requested still pays out, and the escrow accounting is intact when it
/// does.
#[test]
fn a_cross_chain_claim_survives_a_year_of_dormancy() {
    let e = Escrow::new();
    let id = e.client.request_withdraw(&e.user, &e.usdc, &1_000);

    // The keeper funds and fulfils it, then everyone forgets about it.
    e.mint(&e.keeper, 1_000);
    e.client.begin_fulfill(&e.keeper, &id);
    e.client.fulfill_withdraw(&e.keeper, &id, &1_000);
    assert_eq!(e.client.pending_withdraw_balance(&e.usdc), 1_000);

    advance_days(&e.env, 365);

    let claimed = e.client.claim_withdraw(&id);

    assert_eq!(claimed, 1_000, "a year later, the claim still pays");
    assert_eq!(e.balance(&e.user), 1_000);
    assert_eq!(
        e.client.pending_withdraw_balance(&e.usdc),
        0,
        "and the accumulator was debited, not left counting money that has gone"
    );
    assert_eq!(e.balance(&e.router), 0, "the router kept nothing");
}

/// The same for the refund path, which is the one a user reaches when the bridge
/// leg failed and nobody has touched their request since.
#[test]
fn a_refund_survives_a_year_of_dormancy() {
    let e = Escrow::new();
    e.mint(&e.user, 1_000);
    let id = e.deposit(&e.user.clone(), 1_000);
    e.client.fail_deposit(&e.keeper, &id);

    advance_days(&e.env, 365);

    let refunded = e.client.refund_deposit(&id);

    assert_eq!(refunded, 1_000);
    assert_eq!(e.balance(&e.user), 1_000, "the sender got their funds back");
    assert_eq!(e.client.escrowed(&e.usdc), 0, "and escrow was released");
}

/// Temporary storage is the one place with no recovery: an entry that archives
/// there is gone. The flash receiver is the only user of it, and its plan must
/// not outlive the transaction that armed it.
#[test]
fn nothing_user_owned_lives_in_temporary_storage() {
    let w = World::new(10_000, 10_000);
    let vault = FortVaultClient::new(&w.env, &w.vault);
    w.mint(&w.usdc, &w.user, 1_000);
    vault.deposit(&w.user, &vec![&w.env, sep56_entry(&w, 1_000)], &FOREVER);

    advance_days(&w.env, 200);
    w.mint(&w.usdc, &w.user, 1_000);
    vault.deposit(&w.user, &vec![&w.env, sep56_entry(&w, 1_000)], &FOREVER);

    for contract in w.fortress_contracts().iter() {
        assert!(
            temporary_ttls(&w.env, &contract).is_empty(),
            "{contract:?} is holding something in storage that cannot be restored"
        );
    }
}
