//! Owner and keeper gating, across every contract that has an admin surface.
//!
//! Unit tests already prove each of these rejects a *caller* who is not the
//! owner. What they cannot prove, running under mocked authorization, is that
//! the rejection comes from a **signature check** rather than from a comparison
//! the caller controls. That is what this file is for: every call below is
//! signed by an attacker, correctly formed, and must still fail.
//!
//! The positive controls matter as much. An admin surface that refuses everyone
//! is not secure, it is bricked — and the two-step ownership handover is exactly
//! where that happens, so it is asserted in both directions.

use fort_auth::*;
use soroban_sdk::testutils::{MockAuth, MockAuthInvoke};
use soroban_sdk::{Address, BytesN, IntoVal};

/// Signs `fn_name` on `contract` as `who`, runs `call`, and asserts the outcome.
///
/// Written as a macro rather than a helper because `mock_auths` borrows the
/// signature slice for the lifetime of the client, so everything has to live in
/// one scope.
macro_rules! signed_by {
    ($s:expr, $who:expr, $client:expr, $contract:expr, $fn:literal, ($($a:expr),* $(,)?), $call:ident($($carg:expr),* $(,)?)) => {{
        let args = ($($a,)*).into_val(&$s.env);
        let invoke = MockAuthInvoke {
            contract: &$contract,
            fn_name: $fn,
            args,
            sub_invokes: &[],
        };
        let auths = [MockAuth { address: $who, invoke: &invoke }];
        $client.mock_auths(&auths).$call($($carg),*)
    }};
}

/// The same, asserting the attacker is refused.
macro_rules! refused {
    ($s:expr, $client:expr, $contract:expr, $fn:literal, ($($a:expr),* $(,)?), $call:ident($($carg:expr),* $(,)?)) => {{
        let r = signed_by!($s, &$s.attacker, $client, $contract, $fn, ($($a),*), $call($($carg),*));
        assert!(r.is_err(), concat!("`", $fn, "` must not be reachable with an attacker's signature"));
    }};
}

fn hash(s: &Strict) -> BytesN<32> {
    BytesN::from_array(&s.env, &[7u8; 32])
}

#[test]
fn every_vault_admin_entry_point_refuses_an_attackers_signature() {
    let s = Strict::new();
    let c = fort_vault::FortVaultClient::new(&s.env, &s.vault);
    let key = key_sep56(&s.env);
    let h = hash(&s);

    refused!(
        s,
        c,
        s.vault,
        "register_protocol",
        (key.clone(), s.attacker.clone()),
        try_register_protocol(&key, &s.attacker)
    );
    refused!(
        s,
        c,
        s.vault,
        "remove_protocol",
        (key.clone(),),
        try_remove_protocol(&key)
    );
    refused!(
        s,
        c,
        s.vault,
        "set_protocol_enabled",
        (key.clone(), false),
        try_set_protocol_enabled(&key, &false)
    );
    refused!(
        s,
        c,
        s.vault,
        "queue_fee_change",
        (100u32,),
        try_queue_fee_change(&100)
    );
    refused!(
        s,
        c,
        s.vault,
        "execute_fee_change",
        (),
        try_execute_fee_change()
    );
    refused!(
        s,
        c,
        s.vault,
        "cancel_fee_change",
        (),
        try_cancel_fee_change()
    );
    refused!(
        s,
        c,
        s.vault,
        "set_fee_recipient",
        (s.attacker.clone(),),
        try_set_fee_recipient(&s.attacker)
    );
    refused!(
        s,
        c,
        s.vault,
        "propose_owner",
        (s.attacker.clone(),),
        try_propose_owner(&s.attacker)
    );
    refused!(s, c, s.vault, "pause", (), try_pause());
    refused!(s, c, s.vault, "unpause", (), try_unpause());
    refused!(
        s,
        c,
        s.vault,
        "queue_upgrade",
        (h.clone(),),
        try_queue_upgrade(&h)
    );
    refused!(
        s,
        c,
        s.vault,
        "execute_upgrade",
        (h.clone(),),
        try_execute_upgrade(&h)
    );
    refused!(
        s,
        c,
        s.vault,
        "rescue",
        (s.usdc.clone(), s.attacker.clone(), 1i128),
        try_rescue(&s.usdc, &s.attacker, &1)
    );

    // Nothing moved as a side effect of thirteen refusals.
    assert!(!c.is_paused());
    assert_eq!(c.owner(), s.owner);
    assert_eq!(c.fee_bps(), 0);
    assert_eq!(c.protocols().len(), 2);
}

#[test]
fn every_swap_router_admin_entry_point_refuses_an_attackers_signature() {
    let s = Strict::new();
    let c = fort_swap_router::FortSwapRouterClient::new(&s.env, &s.swap_router);
    let key = key_sep56(&s.env);
    let h = hash(&s);

    refused!(
        s,
        c,
        s.swap_router,
        "register_protocol",
        (key.clone(), s.attacker.clone()),
        try_register_protocol(&key, &s.attacker)
    );
    refused!(
        s,
        c,
        s.swap_router,
        "remove_protocol",
        (key.clone(),),
        try_remove_protocol(&key)
    );
    refused!(
        s,
        c,
        s.swap_router,
        "set_protocol_enabled",
        (key.clone(), false),
        try_set_protocol_enabled(&key, &false)
    );
    refused!(
        s,
        c,
        s.swap_router,
        "queue_fee_change",
        (100u32,),
        try_queue_fee_change(&100)
    );
    refused!(
        s,
        c,
        s.swap_router,
        "execute_fee_change",
        (),
        try_execute_fee_change()
    );
    refused!(
        s,
        c,
        s.swap_router,
        "cancel_fee_change",
        (),
        try_cancel_fee_change()
    );
    refused!(
        s,
        c,
        s.swap_router,
        "set_fee_recipient",
        (s.attacker.clone(),),
        try_set_fee_recipient(&s.attacker)
    );
    refused!(
        s,
        c,
        s.swap_router,
        "propose_owner",
        (s.attacker.clone(),),
        try_propose_owner(&s.attacker)
    );
    refused!(s, c, s.swap_router, "pause", (), try_pause());
    refused!(s, c, s.swap_router, "unpause", (), try_unpause());
    refused!(
        s,
        c,
        s.swap_router,
        "queue_upgrade",
        (h.clone(),),
        try_queue_upgrade(&h)
    );
    refused!(
        s,
        c,
        s.swap_router,
        "execute_upgrade",
        (h.clone(),),
        try_execute_upgrade(&h)
    );
    refused!(
        s,
        c,
        s.swap_router,
        "rescue",
        (s.usdc.clone(), s.attacker.clone(), 1i128),
        try_rescue(&s.usdc, &s.attacker, &1)
    );

    assert!(!c.is_paused());
    assert_eq!(c.owner(), s.owner);
    assert_eq!(c.protocols().len(), 2);
}

#[test]
fn every_executor_admin_entry_point_refuses_an_attackers_signature() {
    let s = Strict::new();
    let c = fort_strategy_executor::FortStrategyExecutorClient::new(&s.env, &s.executor);
    let key = key_blend(&s.env);
    let h = hash(&s);

    refused!(
        s,
        c,
        s.executor,
        "register_protocol",
        (key.clone(), s.attacker.clone()),
        try_register_protocol(&key, &s.attacker)
    );
    refused!(
        s,
        c,
        s.executor,
        "remove_protocol",
        (key.clone(),),
        try_remove_protocol(&key)
    );
    refused!(
        s,
        c,
        s.executor,
        "set_protocol_enabled",
        (key.clone(), false),
        try_set_protocol_enabled(&key, &false)
    );
    refused!(
        s,
        c,
        s.executor,
        "propose_owner",
        (s.attacker.clone(),),
        try_propose_owner(&s.attacker)
    );
    refused!(s, c, s.executor, "pause", (), try_pause());
    refused!(s, c, s.executor, "unpause", (), try_unpause());
    refused!(
        s,
        c,
        s.executor,
        "queue_upgrade",
        (h.clone(),),
        try_queue_upgrade(&h)
    );
    refused!(
        s,
        c,
        s.executor,
        "execute_upgrade",
        (h.clone(),),
        try_execute_upgrade(&h)
    );
    refused!(
        s,
        c,
        s.executor,
        "rescue",
        (s.usdc.clone(), s.attacker.clone(), 1i128),
        try_rescue(&s.usdc, &s.attacker, &1)
    );

    assert!(!c.is_paused());
    assert_eq!(c.owner(), s.owner);
    assert_eq!(c.protocols().len(), 2);
}

#[test]
fn every_cross_chain_admin_entry_point_refuses_an_attackers_signature() {
    let s = Strict::new();
    let c = fort_cross_chain_router::FortCrossChainRouterClient::new(&s.env, &s.ccr);
    let h = hash(&s);

    refused!(
        s,
        c,
        s.ccr,
        "set_keeper",
        (s.attacker.clone(),),
        try_set_keeper(&s.attacker)
    );
    refused!(
        s,
        c,
        s.ccr,
        "propose_owner",
        (s.attacker.clone(),),
        try_propose_owner(&s.attacker)
    );
    refused!(s, c, s.ccr, "pause", (), try_pause());
    refused!(s, c, s.ccr, "unpause", (), try_unpause());
    refused!(
        s,
        c,
        s.ccr,
        "queue_upgrade",
        (h.clone(),),
        try_queue_upgrade(&h)
    );
    refused!(
        s,
        c,
        s.ccr,
        "execute_upgrade",
        (h.clone(),),
        try_execute_upgrade(&h)
    );
    refused!(
        s,
        c,
        s.ccr,
        "rescue",
        (s.usdc.clone(), s.attacker.clone(), 1i128),
        try_rescue(&s.usdc, &s.attacker, &1)
    );

    assert!(!c.is_paused());
    assert_eq!(c.owner(), s.owner);
    assert_eq!(
        c.keeper(),
        s.keeper,
        "the keeper was not rotated by a stranger"
    );
}

/// The positive control: the owner's signature does work. An admin surface that
/// refused everyone would pass every test above and be useless.
#[test]
fn the_owners_signature_works_on_the_same_entry_points() {
    let s = Strict::new();
    let c = fort_vault::FortVaultClient::new(&s.env, &s.vault);

    let paused = signed_by!(s, &s.owner, c, s.vault, "pause", (), try_pause());
    assert!(paused.is_ok());
    assert!(c.is_paused());

    let unpaused = signed_by!(s, &s.owner, c, s.vault, "unpause", (), try_unpause());
    assert!(unpaused.is_ok());
    assert!(!c.is_paused());

    let queued = signed_by!(
        s,
        &s.owner,
        c,
        s.vault,
        "queue_fee_change",
        (250u32,),
        try_queue_fee_change(&250)
    );
    assert!(queued.is_ok());
    assert_eq!(c.pending_fee_bps(), 250);
}

/// **Two-step ownership, both halves.** The proposal is the current owner's to
/// make and the acceptance is the *pending* owner's to give — neither address
/// can do the other's half, which is the whole point of the two steps.
#[test]
fn ownership_handover_needs_both_parties_own_signatures() {
    let s = Strict::new();
    let c = fort_vault::FortVaultClient::new(&s.env, &s.vault);
    let next: Address = s.attacker.clone(); // an outsider until they accept

    // An outsider cannot nominate themselves.
    refused!(
        s,
        c,
        s.vault,
        "propose_owner",
        (next.clone(),),
        try_propose_owner(&next)
    );

    let proposed = signed_by!(
        s,
        &s.owner,
        c,
        s.vault,
        "propose_owner",
        (next.clone(),),
        try_propose_owner(&next)
    );
    assert!(proposed.is_ok());
    assert_eq!(c.owner(), s.owner, "a proposal is not a transfer");

    // The current owner cannot accept on the nominee's behalf.
    let self_accepted = signed_by!(
        s,
        &s.owner,
        c,
        s.vault,
        "accept_owner",
        (),
        try_accept_owner()
    );
    assert!(
        self_accepted.is_err(),
        "acceptance is the pending owner's signature, not the proposer's"
    );
    assert_eq!(c.owner(), s.owner);

    // And a fourth party cannot take the seat that was offered to someone else.
    let user = s.user.clone();
    let hijacked = signed_by!(s, &user, c, s.vault, "accept_owner", (), try_accept_owner());
    assert!(hijacked.is_err());
    assert_eq!(c.owner(), s.owner);

    // The nominee accepts, under their own signature.
    let accepted = signed_by!(s, &next, c, s.vault, "accept_owner", (), try_accept_owner());
    assert!(accepted.is_ok());
    assert_eq!(c.owner(), next, "and only now does the seat change hands");

    // The old owner's signature is now worth nothing.
    let stale = signed_by!(s, &s.owner, c, s.vault, "pause", (), try_pause());
    assert!(
        stale.is_err(),
        "the previous owner's authority ends immediately"
    );
    assert!(!c.is_paused());
}

/// Keeper rotation is the owner's, and the new keeper's authority is real while
/// the old keeper's is gone. Role separation is only meaningful if rotation is.
#[test]
fn rotating_the_keeper_moves_the_authority_with_it() {
    let s = Strict::new();
    let c = fort_cross_chain_router::FortCrossChainRouterClient::new(&s.env, &s.ccr);
    let next = s.user.clone();

    let rotated = signed_by!(
        s,
        &s.owner,
        c,
        s.ccr,
        "set_keeper",
        (next.clone(),),
        try_set_keeper(&next)
    );
    assert!(rotated.is_ok());
    assert_eq!(c.keeper(), next);

    // A deposit to operate on.
    s.fund(&s.usdc, &s.user, 1_000);
    s.env.mock_all_auths_allowing_non_root_auth();
    let id = c.deposit(
        &s.user,
        &s.usdc,
        &1_000,
        &2,
        &s.recipient(),
        &s.receive_token(),
    );
    s.env.set_auths(&[]);

    // The old keeper is a stranger now.
    let old = signed_by!(
        s,
        &s.keeper,
        c,
        s.ccr,
        "fail_deposit",
        (s.keeper.clone(), id.clone()),
        try_fail_deposit(&s.keeper, &id)
    );
    assert!(old.is_err(), "a rotated-out keeper keeps no authority");

    let new = signed_by!(
        s,
        &next,
        c,
        s.ccr,
        "fail_deposit",
        (next.clone(), id.clone()),
        try_fail_deposit(&next, &id)
    );
    assert!(new.is_ok(), "and the new one has it");
}
