//! The attacker in the **venue** seat — I5, from the outside.
//!
//! Invariant I5 says an external target is reached only through an allowlist the
//! owner controls, address *and* entry point. Every adapter carries one, and
//! every adapter's own unit tier tests its own. What none of them can test is
//! the thing that matters to a user: **a caller supplies the venue address in
//! `AdapterParams`**, so the allowlist is the only thing standing between "the
//! caller chose which pool to use" and "the caller chose where the money goes".
//!
//! These run the attack end to end, through the routers, with the params a real
//! caller controls:
//!
//! - a pool, a vault or a DEX router the owner never allowlisted;
//! - an adapter called directly, going around the contract that owns it;
//! - a protocol key the owner removed or disabled, still named by a caller who
//!   remembers it.
//!
//! Every one ends on balances rather than on the error, because "it reverted"
//! and "the attacker got nothing" are different claims.

use fort_integration::{key_blend, key_sep56, key_soroswap, World, FOREVER};
use fort_interfaces::{
    Action, AdapterParams, FortAdapterClient, PoolParams, SoroswapParams, ValueKind, VaultParams,
};
use fort_vault::{DepositEntry, FortVaultClient};
use soroban_sdk::testutils::Address as _;
use soroban_sdk::{vec, Address};

const AMOUNT: i128 = 10_000;

fn blend_entry(w: &World, pool: &Address, amount: i128) -> DepositEntry {
    DepositEntry {
        protocol: key_blend(&w.env),
        amount,
        output_kind: ValueKind::Position,
        token_out: w.usdc.clone(),
        min_out: 1,
        params: AdapterParams::BlendSupply(PoolParams { pool: pool.clone() }),
    }
}

/// A caller naming a pool the owner never allowlisted gets nothing.
///
/// The address is attacker-chosen and could be any contract at all — including
/// one that credits the attacker for whatever it is handed. The allowlist is
/// what stops the dispatch before the transfer.
#[test]
fn a_pool_nobody_allowlisted_cannot_be_reached() {
    let w = World::new(10_000, 10_000);
    w.mint(&w.usdc, &w.user, AMOUNT);

    let rogue = Address::generate(&w.env);
    let entries = vec![&w.env, blend_entry(&w, &rogue, AMOUNT)];

    let r = FortVaultClient::new(&w.env, &w.vault).try_deposit(&w.user, &entries, &FOREVER);

    assert!(r.is_err(), "a deposit reached an unknown pool");
    assert_eq!(
        w.balance(&w.usdc, &w.user),
        AMOUNT,
        "the user's funds moved toward an unknown pool"
    );
    w.assert_nothing_stranded();
}

/// The same, for a SEP-56 vault address.
///
/// Worth its own test rather than folding into the one above: the two adapters
/// hold their allowlists separately, and a defence present in one and absent in
/// the other is exactly the kind of gap a per-adapter unit test cannot show.
#[test]
fn a_share_vault_nobody_allowlisted_cannot_be_reached() {
    let w = World::new(10_000, 10_000);
    w.mint(&w.usdc, &w.user, AMOUNT);

    let rogue = Address::generate(&w.env);
    let entries = vec![
        &w.env,
        DepositEntry {
            protocol: key_sep56(&w.env),
            amount: AMOUNT,
            output_kind: ValueKind::Token,
            token_out: w.sep56_share.clone(),
            min_out: 1,
            params: AdapterParams::Sep56Vault(VaultParams {
                vault: rogue.clone(),
            }),
        },
    ];

    let r = FortVaultClient::new(&w.env, &w.vault).try_deposit(&w.user, &entries, &FOREVER);

    assert!(r.is_err(), "a deposit reached an unknown share vault");
    assert_eq!(w.balance(&w.usdc, &w.user), AMOUNT);
    w.assert_nothing_stranded();
}

/// A DEX router nobody allowlisted cannot be swapped through.
#[test]
fn a_dex_router_nobody_allowlisted_cannot_be_reached() {
    let w = World::new(10_000, 10_000);
    w.mint(&w.xlm, &w.user, AMOUNT);

    let rogue = Address::generate(&w.env);
    let leg = fort_swap_router::SwapLeg {
        protocol: key_soroswap(&w.env),
        min_out: 1,
        params: AdapterParams::Soroswap(SoroswapParams {
            router: rogue,
            path: vec![&w.env, w.xlm.clone(), w.usdc.clone()],
            deadline: FOREVER,
        }),
    };
    let splits = vec![
        &w.env,
        fort_swap_router::SplitEntry {
            protocol: key_sep56(&w.env),
            bps: 10_000,
            output_kind: ValueKind::Token,
            token_out: w.sep56_share.clone(),
            min_out: 1,
            params: AdapterParams::Sep56Vault(VaultParams {
                vault: w.sep56.clone(),
            }),
        },
    ];

    let r = fort_swap_router::FortSwapRouterClient::new(&w.env, &w.swap_router)
        .try_swap_and_split(&w.user, &w.xlm, &AMOUNT, &leg, &splits, &FOREVER);

    assert!(r.is_err(), "a swap went through an unknown router");
    assert_eq!(w.balance(&w.xlm, &w.user), AMOUNT);
    w.assert_nothing_stranded();
}

/// ★ An adapter cannot be driven by anyone but the contract it was bound to.
///
/// Every adapter is initialized with exactly one caller, and this is the attack
/// that binding exists for: the adapter holds allowlisted venue addresses and
/// knows how to move value through them, so a stranger who could call it
/// directly would be using the protocol's own trusted plumbing.
///
/// Note the authorization here is *mocked* — the attacker's signature is
/// genuine. The refusal is the contract's own check on identity, not the host's
/// on a signature, which is the distinction tier 3 keeps separate and this one
/// depends on.
#[test]
fn an_adapter_refuses_every_caller_but_its_own() {
    let w = World::new(10_000, 10_000);
    let attacker = Address::generate(&w.env);
    w.mint(&w.usdc, &attacker, AMOUNT);

    // The vault's Blend adapter, called by somebody who is not the vault.
    let adapter = FortAdapterClient::new(&w.env, &w.vault_blend);
    let r = adapter.try_execute(
        &attacker,
        &Action::Supply,
        &w.usdc,
        &AMOUNT,
        &attacker,
        &1,
        &AdapterParams::BlendSupply(PoolParams {
            pool: w.pool.clone(),
        }),
    );

    assert!(r.is_err(), "an adapter served a caller it was not bound to");
    assert_eq!(
        w.balance(&w.usdc, &attacker),
        AMOUNT,
        "a rejected direct call still moved funds"
    );
    assert_eq!(
        w.blend_supply(&attacker, &w.usdc),
        0,
        "an attacker opened a position through somebody else's adapter"
    );
}

/// A protocol the owner removed is unreachable, even to a caller who still
/// names it.
///
/// Removal is the emergency lever: an adapter found to be compromised is
/// dropped from the registry, and the claim is that dropping it is sufficient —
/// no in-flight knowledge of the key keeps it alive.
#[test]
fn a_removed_protocol_cannot_be_dispatched_to() {
    let w = World::new(10_000, 10_000);
    w.mint(&w.usdc, &w.user, AMOUNT);

    let vault = FortVaultClient::new(&w.env, &w.vault);
    vault.remove_protocol(&key_blend(&w.env));

    let entries = vec![&w.env, blend_entry(&w, &w.pool, AMOUNT)];
    let r = vault.try_deposit(&w.user, &entries, &FOREVER);

    assert!(r.is_err(), "a removed protocol was still dispatched to");
    assert_eq!(w.balance(&w.usdc, &w.user), AMOUNT);
    w.assert_nothing_stranded();
}

/// A protocol the owner disabled is unreachable too — and re-enabling restores
/// it.
///
/// The second half matters: disabling is meant to be reversible without
/// re-entering an address from memory (`registry.rs` says so), and a disable
/// that could not be undone would push an operator toward remove-and-re-add,
/// which is where a typo becomes a drain.
#[test]
fn a_disabled_protocol_is_unreachable_until_it_is_re_enabled() {
    let w = World::new(10_000, 10_000);
    w.mint(&w.usdc, &w.user, AMOUNT * 2);

    let vault = FortVaultClient::new(&w.env, &w.vault);
    vault.set_protocol_enabled(&key_blend(&w.env), &false);

    let entries = vec![&w.env, blend_entry(&w, &w.pool, AMOUNT)];
    assert!(
        vault.try_deposit(&w.user, &entries, &FOREVER).is_err(),
        "a disabled protocol accepted a deposit"
    );
    assert_eq!(w.balance(&w.usdc, &w.user), AMOUNT * 2);

    vault.set_protocol_enabled(&key_blend(&w.env), &true);
    vault.deposit(&w.user, &entries, &FOREVER);

    assert_eq!(w.blend_supply(&w.user, &w.usdc), AMOUNT);
    w.assert_nothing_stranded();
}

/// A venue that fails outright takes nothing with it.
///
/// Not an allowlist question — an allowlisted venue can still break — but it
/// belongs beside them: the same call site has to handle "this address is not
/// permitted" and "this permitted address just failed", and only one of those
/// is caught before any value moves.
#[test]
fn a_venue_that_fails_mid_call_returns_everything() {
    let w = World::new(10_000, 10_000);
    w.mint(&w.usdc, &w.user, AMOUNT);
    w.pool_client.set_failing(&true);

    let entries = vec![&w.env, blend_entry(&w, &w.pool, AMOUNT)];
    let r = FortVaultClient::new(&w.env, &w.vault).try_deposit(&w.user, &entries, &FOREVER);

    assert!(r.is_err(), "a failing venue reported a successful deposit");
    assert_eq!(
        w.balance(&w.usdc, &w.user),
        AMOUNT,
        "a failed venue call kept the user's funds"
    );
    w.assert_nothing_stranded();
}
