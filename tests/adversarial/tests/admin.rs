//! Two attackers in the **privileged** seats: an outsider who signs for
//! themselves, and an owner whose key has been stolen.
//!
//! # Why both, and how they differ from tier 3
//!
//! Tier 3 asks *which signatures a call requires* and proves each one
//! necessary. This tier asks the next question: **holding the wrong signature —
//! or the right one, stolen — what can somebody actually take?**
//!
//! - **The outsider** (`Strict`, no signatures supplied unless a test supplies
//!   them) signs their own tree at every admin entry point. Every call must
//!   fail, on every contract, including the two flash executors that tier 3's
//!   main fixture does not reach.
//! - **The rogue owner** signs genuinely: authorization is mocked, so the host
//!   accepts everything and the only thing left standing is what the *contract*
//!   refuses. This is the blast-radius question `THREAT-MODEL.md` owes an
//!   answer to, and the answer is made of three parts: the timelock, the fee
//!   cap, and rescue's inability to reach accounted funds.

use fort_auth::{Levered, Strict};
use fort_storage::Escrow;
use soroban_sdk::testutils::{Address as _, MockAuth, MockAuthInvoke};
use soroban_sdk::{Address, BytesN, IntoVal, Symbol};

const AMOUNT: i128 = 10_000;

// ------------------------------------------------------------- the outsider

/// Every owner-gated entry point on every contract, called by an attacker
/// signing their own tree.
///
/// One test rather than thirty, because the claim is uniform and a table is how
/// it stays complete: a new admin entry point missing from this list is a gap a
/// reviewer can see.
///
/// `deny!` builds the attacker's signature for one call and asserts the call
/// fails. The signature is **genuine** — the attacker really did sign, for the
/// exact contract, function and arguments — so what is being tested is the
/// contract's ownership check, not the host's signature check.
macro_rules! deny {
    ($client:expr, $signer:expr, $contract:expr, $name:literal, $args:expr, |$c:ident| $body:expr) => {{
        let invoke = MockAuthInvoke {
            contract: $contract,
            fn_name: $name,
            args: $args,
            sub_invokes: &[],
        };
        let auth = [MockAuth {
            address: $signer,
            invoke: &invoke,
        }];
        let $c = $client.mock_auths(&auth);
        assert!(
            $body.is_err(),
            concat!("an outsider succeeded at `", $name, "`")
        );
    }};
}

#[test]
fn an_outsider_signing_their_own_tree_owns_nothing() {
    let s = Strict::new();
    let vault = fort_vault::FortVaultClient::new(&s.env, &s.vault);
    let router = fort_swap_router::FortSwapRouterClient::new(&s.env, &s.swap_router);
    let exec = fort_strategy_executor::FortStrategyExecutorClient::new(&s.env, &s.executor);
    let ccr = fort_cross_chain_router::FortCrossChainRouterClient::new(&s.env, &s.ccr);
    let key = Symbol::new(&s.env, "rogue");

    // --- fort-vault
    deny!(
        vault,
        &s.attacker,
        &s.vault,
        "register_protocol",
        (key.clone(), s.attacker.clone()).into_val(&s.env),
        |c| c.try_register_protocol(&key, &s.attacker)
    );
    deny!(
        vault,
        &s.attacker,
        &s.vault,
        "remove_protocol",
        (Symbol::new(&s.env, "blend"),).into_val(&s.env),
        |c| c.try_remove_protocol(&Symbol::new(&s.env, "blend"))
    );
    deny!(
        vault,
        &s.attacker,
        &s.vault,
        "set_protocol_enabled",
        (Symbol::new(&s.env, "blend"), false).into_val(&s.env),
        |c| c.try_set_protocol_enabled(&Symbol::new(&s.env, "blend"), &false)
    );
    deny!(
        vault,
        &s.attacker,
        &s.vault,
        "pause",
        ().into_val(&s.env),
        |c| c.try_pause()
    );
    deny!(
        vault,
        &s.attacker,
        &s.vault,
        "unpause",
        ().into_val(&s.env),
        |c| c.try_unpause()
    );
    deny!(
        vault,
        &s.attacker,
        &s.vault,
        "queue_fee_change",
        (100u32,).into_val(&s.env),
        |c| c.try_queue_fee_change(&100)
    );
    deny!(
        vault,
        &s.attacker,
        &s.vault,
        "set_fee_recipient",
        (s.attacker.clone(),).into_val(&s.env),
        |c| c.try_set_fee_recipient(&s.attacker)
    );
    deny!(
        vault,
        &s.attacker,
        &s.vault,
        "propose_owner",
        (s.attacker.clone(),).into_val(&s.env),
        |c| c.try_propose_owner(&s.attacker)
    );
    deny!(
        vault,
        &s.attacker,
        &s.vault,
        "rescue",
        (s.usdc.clone(), s.attacker.clone(), 1i128).into_val(&s.env),
        |c| c.try_rescue(&s.usdc, &s.attacker, &1)
    );
    deny!(
        vault,
        &s.attacker,
        &s.vault,
        "queue_upgrade",
        (BytesN::from_array(&s.env, &[1u8; 32]),).into_val(&s.env),
        |c| c.try_queue_upgrade(&BytesN::from_array(&s.env, &[1u8; 32]))
    );

    // --- fort-swap-router
    deny!(
        router,
        &s.attacker,
        &s.swap_router,
        "pause",
        ().into_val(&s.env),
        |c| c.try_pause()
    );
    deny!(
        router,
        &s.attacker,
        &s.swap_router,
        "remove_protocol",
        (Symbol::new(&s.env, "soroswap"),).into_val(&s.env),
        |c| c.try_remove_protocol(&Symbol::new(&s.env, "soroswap"))
    );
    deny!(
        router,
        &s.attacker,
        &s.swap_router,
        "set_fee_recipient",
        (s.attacker.clone(),).into_val(&s.env),
        |c| c.try_set_fee_recipient(&s.attacker)
    );

    // --- fort-strategy-executor
    deny!(
        exec,
        &s.attacker,
        &s.executor,
        "pause",
        ().into_val(&s.env),
        |c| c.try_pause()
    );
    deny!(
        exec,
        &s.attacker,
        &s.executor,
        "register_protocol",
        (key.clone(), s.attacker.clone()).into_val(&s.env),
        |c| c.try_register_protocol(&key, &s.attacker)
    );

    // --- fort-cross-chain-router. The keeper seat is the interesting one: a
    // contract that checked only "is this the owner" would leak the second role.
    deny!(
        ccr,
        &s.attacker,
        &s.ccr,
        "set_keeper",
        (s.attacker.clone(),).into_val(&s.env),
        |c| c.try_set_keeper(&s.attacker)
    );
    deny!(
        ccr,
        &s.attacker,
        &s.ccr,
        "pause",
        ().into_val(&s.env),
        |c| c.try_pause()
    );
    deny!(
        ccr,
        &s.attacker,
        &s.ccr,
        "rescue",
        (s.usdc.clone(), s.attacker.clone(), 1i128).into_val(&s.env),
        |c| c.try_rescue(&s.usdc, &s.attacker, &1)
    );

    // Nothing changed hands, and the owner is still the owner.
    assert_eq!(vault.owner(), s.owner);
    assert_eq!(ccr.keeper(), s.keeper);
    assert!(!vault.is_paused());
}

/// The same sweep for the two flash executors.
///
/// They live behind a separate fixture because they are the only contracts that
/// ask a user for an allowance, and an attacker who could pause or re-point one
/// of them would be attacking a position that already carries debt.
#[test]
fn an_outsider_owns_neither_flash_executor() {
    let l = Levered::new();
    let open = leverage_executor::LeverageExecutorClient::new(&l.env, &l.open_exec);
    let exit = exit_executor::ExitExecutorClient::new(&l.env, &l.exit_exec);

    deny!(
        open,
        &l.attacker,
        &l.open_exec,
        "pause",
        ().into_val(&l.env),
        |c| c.try_pause()
    );
    deny!(
        open,
        &l.attacker,
        &l.open_exec,
        "propose_owner",
        (l.attacker.clone(),).into_val(&l.env),
        |c| c.try_propose_owner(&l.attacker)
    );
    deny!(
        open,
        &l.attacker,
        &l.open_exec,
        "rescue",
        (l.usdc.clone(), l.attacker.clone(), 1i128).into_val(&l.env),
        |c| c.try_rescue(&l.usdc, &l.attacker, &1)
    );
    deny!(
        exit,
        &l.attacker,
        &l.exit_exec,
        "pause",
        ().into_val(&l.env),
        |c| c.try_pause()
    );
    deny!(
        exit,
        &l.attacker,
        &l.exit_exec,
        "rescue",
        (l.usdc.clone(), l.attacker.clone(), 1i128).into_val(&l.env),
        |c| c.try_rescue(&l.usdc, &l.attacker, &1)
    );

    assert_eq!(open.owner(), l.owner);
    assert_eq!(exit.owner(), l.owner);
}

// ---------------------------------------------------------- the rogue owner

/// ★ A stolen owner key cannot rescue user funds.
///
/// I10 says rescue exists for value that arrived by accident and can never
/// reach value the protocol is accounting for. The cross-chain router is where
/// that distinction is load-bearing, because it is the one contract that holds
/// user funds on purpose: everything escrowed and everything committed to a
/// withdrawal is somebody's, and `rescuable` is the difference.
///
/// Authorization is mocked here — the owner's signature is *valid*. The refusal
/// has to come from the contract's own accounting.
#[test]
fn a_stolen_owner_key_cannot_rescue_escrowed_or_committed_funds() {
    let e = Escrow::new();
    let depositor = Address::generate(&e.env);
    e.mint(&depositor, AMOUNT);
    e.deposit(&depositor, AMOUNT);

    // And a withdrawal committed by the keeper out of its own funds.
    e.mint(&e.keeper, AMOUNT);
    let id = e.client.request_withdraw(&e.user, &e.usdc, &AMOUNT);
    e.client.begin_fulfill(&e.keeper, &id);
    e.client.fulfill_withdraw(&e.keeper, &id, &AMOUNT);

    let held = e.balance(&e.router);
    assert_eq!(held, AMOUNT * 2, "the fixture did not fund the attack");
    assert_eq!(e.client.rescuable(&e.usdc), 0);

    let thief = Address::generate(&e.env);
    assert!(
        e.client.try_rescue(&e.usdc, &thief, &1).is_err(),
        "the owner rescued a unit of accounted user funds"
    );
    assert!(
        e.client.try_rescue(&e.usdc, &thief, &held).is_err(),
        "the owner drained the router"
    );

    assert_eq!(e.balance(&thief), 0);
    assert_eq!(
        e.balance(&e.router),
        held,
        "the router lost funds to a rescue"
    );
    assert_eq!(e.client.escrowed(&e.usdc), AMOUNT);
    assert_eq!(e.client.pending_withdraw_balance(&e.usdc), AMOUNT);

    // The user's claim still settles afterwards, which is the point of the
    // refusal: a rescue that "only" took the pending balance would leave this
    // failing.
    assert_eq!(e.client.claim_withdraw(&id), AMOUNT);
}

/// A stolen owner key cannot upgrade without waiting.
///
/// The timelock is the whole blast-radius argument for a compromised upgrade
/// key: it converts an instant takeover into a delay the operators can observe
/// and act inside.
#[test]
fn a_stolen_owner_key_cannot_upgrade_immediately() {
    let e = Escrow::new();
    let hash = BytesN::from_array(&e.env, &[7u8; 32]);

    e.client.queue_upgrade(&hash);
    assert!(
        e.client.try_execute_upgrade(&hash).is_err(),
        "an upgrade executed with no delay — the timelock is not in the path"
    );
}

/// A stolen owner key cannot set an arbitrary fee, and cannot apply one at all
/// without waiting.
///
/// Two separate limits, and both matter: the cap bounds how bad a fee change
/// can be, and the timelock bounds how fast. Either alone would leave the other
/// hole open.
#[test]
fn a_stolen_owner_key_cannot_set_an_arbitrary_fee_or_apply_one_immediately() {
    let s = Strict::new();
    s.env.mock_all_auths();
    let vault = fort_vault::FortVaultClient::new(&s.env, &s.vault);

    assert!(
        vault
            .try_queue_fee_change(&(fort_vault::MAX_FEE_BPS + 1))
            .is_err(),
        "a fee above the cap was queued"
    );
    assert!(
        vault.try_queue_fee_change(&10_000).is_err(),
        "a 100% fee was queued"
    );

    vault.queue_fee_change(&fort_vault::MAX_FEE_BPS);
    assert_eq!(vault.fee_bps(), 0, "a queued fee applied before the delay");
    assert!(
        vault.try_execute_fee_change().is_err(),
        "a fee change executed with no delay"
    );
}

/// ★ A stolen owner key cannot spend a user's funds.
///
/// The sharpest form of the blast-radius question. The owner can register any
/// adapter they like — including one they wrote — but registering it does not
/// give them a signature, and every user entry point authorizes the *user*.
///
/// Strict mode is what makes this meaningful: the owner's signature is
/// supplied and the user's is not.
#[test]
fn a_stolen_owner_key_cannot_move_a_users_funds() {
    let s = Strict::new();
    s.fund(&s.usdc, &s.user, AMOUNT);

    // The owner registers an adapter of their choosing. Legitimate, and allowed.
    s.env.mock_all_auths();
    let vault = fort_vault::FortVaultClient::new(&s.env, &s.vault);
    vault.register_protocol(&Symbol::new(&s.env, "owned"), &s.vault_blend);
    s.env.set_auths(&[]);

    // Now they try to use it on somebody else's balance, signing as themselves.
    let entries = soroban_sdk::vec![&s.env, s.blend_entry(AMOUNT, 1)];
    let r = vault
        .mock_auths(&[MockAuth {
            address: &s.owner,
            invoke: &MockAuthInvoke {
                contract: &s.vault,
                fn_name: "deposit",
                args: (s.user.clone(), entries.clone(), u64::MAX).into_val(&s.env),
                sub_invokes: &[],
            },
        }])
        .try_deposit(&s.user, &entries, &u64::MAX);

    assert!(
        r.is_err(),
        "the owner spent a user's balance with their own signature"
    );
    assert_eq!(
        s.balance(&s.usdc, &s.user),
        AMOUNT,
        "the user's funds moved without the user"
    );
}

/// Ownership transfer is two-step, so a stolen key cannot be laundered into a
/// permanent takeover in one call.
///
/// A proposal is not a transfer: the named address has to accept, which means
/// an operator watching the events has a window, and an attacker who proposes
/// an address they do not control has achieved nothing.
#[test]
fn an_ownership_takeover_needs_the_new_owner_to_accept() {
    let s = Strict::new();
    s.env.mock_all_auths();
    let vault = fort_vault::FortVaultClient::new(&s.env, &s.vault);

    vault.propose_owner(&s.attacker);
    assert_eq!(
        vault.owner(),
        s.owner,
        "a proposal transferred ownership on its own"
    );

    // And a third party cannot accept on the proposed owner's behalf: the
    // acceptance authorizes the *proposed* address, not whoever calls.
    s.env.set_auths(&[]);
    let outsider = Address::generate(&s.env);
    let r = vault
        .mock_auths(&[MockAuth {
            address: &outsider,
            invoke: &MockAuthInvoke {
                contract: &s.vault,
                fn_name: "accept_owner",
                args: ().into_val(&s.env),
                sub_invokes: &[],
            },
        }])
        .try_accept_owner();
    assert!(r.is_err(), "a stranger accepted somebody else's ownership");
    assert_eq!(vault.owner(), s.owner);
}
