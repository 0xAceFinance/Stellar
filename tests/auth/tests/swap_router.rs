//! `fort-swap-router::swap_and_split` — under real authorization.
//!
//! ```text
//! user ── swap_and_split(router)
//!          └── transfer(XLM)        the input, and only the input
//! ```
//!
//! The DEX call is **not** in the tree. `soroswap-adapter` is `to` on
//! `swap_exact_tokens_for_tokens`, which on Soroswap means the payer as well as
//! the recipient (ADR-024), so the adapter authorizes the router's pull as
//! itself and scopes it to that one amount. A design that passed the user
//! through as `to` would put a DEX call in the user's signature instead — the
//! difference between authorizing one router pull and authorizing a router.

use fort_auth::*;
use fort_interfaces::ValueKind;
use soroban_sdk::testutils::{MockAuth, MockAuthInvoke};
use soroban_sdk::{vec, IntoVal, Vec};

const AMOUNT: i128 = 1_000;

fn router(s: &Strict) -> fort_swap_router::FortSwapRouterClient<'static> {
    fort_swap_router::FortSwapRouterClient::new(&s.env, &s.swap_router)
}

fn leg(s: &Strict) -> fort_swap_router::SwapLeg {
    fort_swap_router::SwapLeg {
        protocol: key_soroswap(&s.env),
        min_out: 1,
        params: s.soroswap_params(&s.xlm, &s.usdc),
    }
}

fn splits(s: &Strict) -> Vec<fort_swap_router::SplitEntry> {
    vec![
        &s.env,
        fort_swap_router::SplitEntry {
            protocol: key_sep56(&s.env),
            bps: 10_000,
            output_kind: ValueKind::Token,
            token_out: s.sep56.clone(),
            min_out: 1,
            params: s.sep56_params(),
        },
    ]
}

/// Root plus the input transfer is the whole signature, and it is enough.
#[test]
fn a_swap_and_split_needs_the_root_and_the_input_transfer() {
    let s = Strict::new();
    s.fund(&s.xlm, &s.user, AMOUNT);
    let (l, e) = (leg(&s), splits(&s));

    let r = router(&s)
        .mock_auths(&[MockAuth {
            address: &s.user,
            invoke: &MockAuthInvoke {
                contract: &s.swap_router,
                fn_name: "swap_and_split",
                args: (
                    s.user.clone(),
                    s.xlm.clone(),
                    AMOUNT,
                    l.clone(),
                    e.clone(),
                    FOREVER,
                )
                    .into_val(&s.env),
                sub_invokes: &[MockAuthInvoke {
                    contract: &s.xlm,
                    fn_name: "transfer",
                    args: transfer_args(&s.env, &s.user, &s.swap_router, AMOUNT),
                    sub_invokes: &[],
                }],
            },
        }])
        .try_swap_and_split(&s.user, &s.xlm, &AMOUNT, &l, &e, &FOREVER);

    assert!(r.is_ok(), "a correctly signed tree must succeed");
    assert_eq!(s.shares(&s.user), AMOUNT);
    assert_eq!(s.balance(&s.xlm, &s.user), 0);
}

/// Necessity: the input transfer is the user's funds moving, so it cannot be
/// something the router does on its own authority.
#[test]
fn a_swap_and_split_fails_when_the_input_transfer_is_unsigned() {
    let s = Strict::new();
    s.fund(&s.xlm, &s.user, AMOUNT);
    let (l, e) = (leg(&s), splits(&s));

    let r = router(&s)
        .mock_auths(&[MockAuth {
            address: &s.user,
            invoke: &MockAuthInvoke {
                contract: &s.swap_router,
                fn_name: "swap_and_split",
                args: (
                    s.user.clone(),
                    s.xlm.clone(),
                    AMOUNT,
                    l.clone(),
                    e.clone(),
                    FOREVER,
                )
                    .into_val(&s.env),
                sub_invokes: &[],
            },
        }])
        .try_swap_and_split(&s.user, &s.xlm, &AMOUNT, &l, &e, &FOREVER);

    assert!(r.is_err());
    assert_eq!(s.balance(&s.xlm, &s.user), AMOUNT);
    assert_eq!(s.shares(&s.user), 0);
}

/// Substitution: naming someone else as `user` does not make their funds
/// spendable.
#[test]
fn a_third_party_cannot_swap_for_a_user() {
    let s = Strict::new();
    s.fund(&s.xlm, &s.user, AMOUNT);
    let (l, e) = (leg(&s), splits(&s));

    let r = router(&s)
        .mock_auths(&[MockAuth {
            address: &s.attacker,
            invoke: &MockAuthInvoke {
                contract: &s.swap_router,
                fn_name: "swap_and_split",
                args: (
                    s.user.clone(),
                    s.xlm.clone(),
                    AMOUNT,
                    l.clone(),
                    e.clone(),
                    FOREVER,
                )
                    .into_val(&s.env),
                sub_invokes: &[MockAuthInvoke {
                    contract: &s.xlm,
                    fn_name: "transfer",
                    args: transfer_args(&s.env, &s.user, &s.swap_router, AMOUNT),
                    sub_invokes: &[],
                }],
            },
        }])
        .try_swap_and_split(&s.user, &s.xlm, &AMOUNT, &l, &e, &FOREVER);

    assert!(
        r.is_err(),
        "an attacker's signature must not move a user's funds"
    );
    assert_eq!(s.balance(&s.xlm, &s.user), AMOUNT);
}

/// What the user is *asked* for: the input transfer, and nothing on the DEX.
///
/// I5 says an external target is reached only through an allowlist the owner
/// controls. The signature side of that is this absence — a user who could be
/// induced to sign a router call would be routing around the allowlist entirely.
#[test]
fn a_swap_never_asks_the_user_to_authorize_the_dex() {
    let s = Strict::new();
    s.fund(&s.xlm, &s.user, AMOUNT);
    let (l, e) = (leg(&s), splits(&s));

    let tree = s.record(|| router(&s).swap_and_split(&s.user, &s.xlm, &AMOUNT, &l, &e, &FOREVER));
    assert_root(&s.env, &tree, &s.user, &s.swap_router, "swap_and_split");

    let root = root_of(&tree, &s.user);
    assert_contains(
        &s.env,
        &root,
        &s.xlm,
        "transfer",
        "the input cannot move unsigned",
    );
    assert_absent(
        &s.env,
        &root,
        &s.dex,
        "swap_exact_tokens_for_tokens",
        "the adapter authorizes the DEX pull as itself, scoped to one amount",
    );
    assert_absent(
        &s.env,
        &root,
        &s.sep56,
        "deposit",
        "nor is the destination venue the user's to authorize",
    );
    assert_eq!(
        size(&root),
        2,
        "root plus the input transfer, and nothing else"
    );
}
