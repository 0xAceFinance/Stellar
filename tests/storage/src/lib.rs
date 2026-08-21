//! The storage and TTL tier — Phase 9, tier 4.
//!
//! # What changed under the protocol, and why this tier is not what it was
//! planned to be
//!
//! The port prompt asks for "an archival-recovery test", written when archival
//! meant an entry became unreachable until somebody restored it. **Protocol 23
//! introduced automatic restoration**, and the SDK emulates it in tests: an
//! archived persistent entry is restored by the transaction that touches it,
//! transparently, and the same is true of instance storage because an instance
//! *is* a persistent entry (`soroban_sdk::_migrating::v23_archived_testing`).
//!
//! That moves the risk rather than removing it. Three things are still true and
//! all three are asserted here:
//!
//! 1. **Temporary entries are gone forever.** No restoration exists for them, so
//!    anything user-owned in temporary storage is a fund-loss bug by
//!    construction. This tier audits that nothing user-owned is there.
//! 2. **Restoration is not free.** It adds write entries and rent bumps to the
//!    transaction's footprint, against `tx_max_write_ledger_entries = 200`
//!    (RESEARCH.md §2). A strategy that was inside the footprint budget while
//!    warm can exceed it while cold. This tier measures the difference rather
//!    than assuming it is small.
//! 3. **A restored entry comes back with the network minimum TTL**, about seven
//!    days — not with whatever it had before. A contract that restores an entry
//!    and does not extend it has produced an entry that will archive again
//!    almost immediately. FORTRESS's policy is to extend on every read *and*
//!    every write, so a restored entry leaves each call at the full bump; that
//!    is a property, and it is asserted.
//!
//! # What "the designed behaviour" means here
//!
//! The SDK's own guidance after the protocol-23 change is to assert the TTL
//! directly rather than to infer it from whether an access failed. So the checks
//! in this crate read `get_ttl` through `env.as_contract`, and the sweep in
//! `policy.rs` enumerates **every** persistent entry of **every** deployed
//! contract with `all()` — no key type needs to be public, and a new key added
//! to a contract is covered the day it is written.

use fort_common::ttl;
use soroban_sdk::testutils::storage::{Instance as _, Persistent as _, Temporary as _};
use soroban_sdk::testutils::{Address as _, Ledger as _};
use soroban_sdk::{Address, Env, Map, Val, Vec};

/// Ledgers per day at the 5s close time measured in RESEARCH.md §2.
pub const LEDGERS_PER_DAY: u32 = ttl::LEDGERS_PER_DAY;

/// Advances the ledger, moving the clock with it.
///
/// Sequence and timestamp move together because they do on the network: a test
/// that advanced TTL without advancing time could "prove" a timelock and an
/// archival policy that contradict each other.
pub fn advance(env: &Env, ledgers: u32) {
    env.ledger().with_mut(|l| {
        l.sequence_number += ledgers;
        l.timestamp += u64::from(ledgers) * 5;
    });
}

pub fn advance_days(env: &Env, days: u32) {
    advance(env, days * LEDGERS_PER_DAY);
}

/// Every persistent entry a contract holds, as `(key, ttl)`.
///
/// Read through `all()` so no storage-key enum has to be made public, and so a
/// key introduced later is audited without anyone remembering to add it here.
///
/// `all()` is **environment-wide**, not contract-scoped — it returns every
/// persistent entry in the test ledger, including the token contracts' balance
/// entries. `has()` is contract-scoped, so filtering through it is what turns
/// the env-wide list into this contract's own keys. Without the filter,
/// `get_ttl` traps with `MissingValue` on the first key belonging to somebody
/// else, which is how this was found.
pub fn persistent_ttls(env: &Env, contract: &Address) -> std::vec::Vec<(Val, u32)> {
    env.as_contract(contract, || {
        let all: Map<Val, Val> = env.storage().persistent().all();
        all.keys()
            .iter()
            .filter(|k| env.storage().persistent().has(k))
            .map(|k| {
                let ttl = env.storage().persistent().get_ttl(&k);
                (k, ttl)
            })
            .collect()
    })
}

/// The same for temporary storage — where the answer should almost always be
/// "there is nothing here".
pub fn temporary_ttls(env: &Env, contract: &Address) -> std::vec::Vec<(Val, u32)> {
    env.as_contract(contract, || {
        let all: Map<Val, Val> = env.storage().temporary().all();
        all.keys()
            .iter()
            .filter(|k| env.storage().temporary().has(k))
            .map(|k| {
                let ttl = env.storage().temporary().get_ttl(&k);
                (k, ttl)
            })
            .collect()
    })
}

pub fn instance_ttl(env: &Env, contract: &Address) -> u32 {
    env.as_contract(contract, || env.storage().instance().get_ttl())
}

pub fn persistent_count(env: &Env, contract: &Address) -> usize {
    persistent_ttls(env, contract).len()
}

/// The lowest TTL among a contract's persistent entries, or `None` if it holds
/// none. The minimum is what matters: one under-extended entry is a stranded
/// record regardless of how healthy the others are.
pub fn lowest_persistent_ttl(env: &Env, contract: &Address) -> Option<u32> {
    persistent_ttls(env, contract)
        .into_iter()
        .map(|(_, ttl)| ttl)
        .min()
}

/// The highest TTL among a contract's persistent entries.
pub fn highest_persistent_ttl(env: &Env, contract: &Address) -> Option<u32> {
    persistent_ttls(env, contract)
        .into_iter()
        .map(|(_, ttl)| ttl)
        .max()
}

/// How many of a contract's persistent entries are at the policy bump.
pub fn entries_at_bump(env: &Env, contract: &Address, slack: u32) -> usize {
    persistent_ttls(env, contract)
        .into_iter()
        .filter(|(_, ttl)| ttl + slack >= ttl::PERSISTENT_BUMP_LEDGERS)
        .count()
}

/// Asserts the entries a flow just used came out at the policy bump.
///
/// Deliberately *not* "every entry": an entry no flow touched is expected to
/// age, and `restoration.rs` is where that case is pinned. Demanding that every
/// entry stay warm would mean every user transaction bumping entries it has no
/// reason to read, which buys rent with footprint — the one budget RESEARCH.md
/// §2 identifies as binding.
pub fn assert_touched_entries_at_bump(env: &Env, contract: &Address, label: &str, slack: u32) {
    let highest = highest_persistent_ttl(env, contract)
        .unwrap_or_else(|| panic!("{label}: holds no persistent entries at all"));
    assert!(
        highest + slack >= ttl::PERSISTENT_BUMP_LEDGERS,
        "{label}: the freshest entry is at ttl {highest}, so the flow that just \
         ran extended nothing — every entry is ageing"
    );
}

/// Asserts every persistent entry of `contract` is at the policy bump.
///
/// `slack` absorbs the ledgers consumed by the call itself — a TTL measured
/// after a few invocations is a few ledgers below the bump target, and demanding
/// exactness would make the assertion about test bookkeeping rather than policy.
pub fn assert_persistent_policy(env: &Env, contract: &Address, label: &str, slack: u32) {
    for (key, live) in persistent_ttls(env, contract) {
        assert!(
            live + slack >= ttl::PERSISTENT_BUMP_LEDGERS,
            "{label}: persistent entry {key:?} has ttl {live}, below the \
             {} ledger policy bump — it would archive {} days early",
            ttl::PERSISTENT_BUMP_LEDGERS,
            (ttl::PERSISTENT_BUMP_LEDGERS - live) / LEDGERS_PER_DAY
        );
    }
}

pub fn assert_instance_policy(env: &Env, contract: &Address, label: &str, slack: u32) {
    let live = instance_ttl(env, contract);
    assert!(
        live + slack >= ttl::INSTANCE_BUMP_LEDGERS,
        "{label}: instance ttl {live} is below the {} ledger policy bump",
        ttl::INSTANCE_BUMP_LEDGERS
    );
}

/// The cross-chain router, which is the only contract holding long-lived
/// per-user records, and therefore the only one where TTL is custody.
///
/// `fort_integration::World` covers the vault, swap router and executor; the
/// router is not in it, so it gets a fixture here.
pub struct Escrow {
    pub env: Env,
    pub owner: Address,
    pub keeper: Address,
    pub user: Address,
    pub usdc: Address,
    pub router: Address,
    pub adapter: Address,
    pub bridge: Address,
    pub client: fort_cross_chain_router::FortCrossChainRouterClient<'static>,
}

impl Escrow {
    pub fn new() -> Self {
        let env = Env::default();
        env.mock_all_auths_allowing_non_root_auth();

        let minter = Address::generate(&env);
        let owner = Address::generate(&env);
        let keeper = Address::generate(&env);
        let user = Address::generate(&env);
        let usdc = fort_testkit::register_token(&env, &minter);

        let bridge = env.register(fort_testkit::MockBridge, ());
        fort_testkit::MockBridgeClient::new(&env, &bridge).init();

        let router = env.register(fort_cross_chain_router::FortCrossChainRouter, ());

        let adapter = env.register(bridge_adapter::BridgeAdapter, ());
        let ac = bridge_adapter::BridgeAdapterClient::new(&env, &adapter);
        ac.initialize(&owner, &router);
        ac.allow_bridge(&bridge);

        let client = fort_cross_chain_router::FortCrossChainRouterClient::new(&env, &router);
        client.initialize(&owner, &keeper, &adapter);

        Self {
            env,
            owner,
            keeper,
            user,
            usdc,
            router,
            adapter,
            bridge,
            client,
        }
    }

    pub fn mint(&self, to: &Address, amount: i128) {
        soroban_sdk::token::StellarAssetClient::new(&self.env, &self.usdc).mint(to, &amount);
    }

    pub fn balance(&self, of: &Address) -> i128 {
        soroban_sdk::token::TokenClient::new(&self.env, &self.usdc).balance(of)
    }

    /// The destination a fixture deposit names. Mirrors [`Self::bridge_params`]
    /// so a keeper bridging honestly matches the record — finding NM-101 made
    /// the two halves have to agree.
    pub fn recipient(&self) -> soroban_sdk::BytesN<32> {
        soroban_sdk::BytesN::from_array(&self.env, &[9u8; 32])
    }

    pub fn receive_token(&self) -> soroban_sdk::BytesN<32> {
        soroban_sdk::BytesN::from_array(&self.env, &[8u8; 32])
    }

    /// A deposit to the fixture's own destination.
    pub fn deposit(&self, sender: &Address, amount: i128) -> soroban_sdk::BytesN<32> {
        self.client.deposit(
            sender,
            &self.usdc,
            &amount,
            &2,
            &self.recipient(),
            &self.receive_token(),
        )
    }

    pub fn bridge_params(&self) -> fort_interfaces::BridgeParams {
        fort_interfaces::BridgeParams {
            bridge: self.bridge.clone(),
            dest_chain: 2,
            recipient: soroban_sdk::BytesN::from_array(&self.env, &[9u8; 32]),
            receive_token: soroban_sdk::BytesN::from_array(&self.env, &[8u8; 32]),
            gas: fort_interfaces::AmountSource::Bps(0),
            fee: fort_interfaces::AmountSource::Bps(0),
        }
    }
}

impl Default for Escrow {
    fn default() -> Self {
        Self::new()
    }
}

/// Every FORTRESS contract in a `World`, for sweeping.
pub fn world_contracts(w: &fort_integration::World) -> Vec<Address> {
    w.fortress_contracts()
}
