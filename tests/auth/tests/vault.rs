//! `fort-vault` — every user-facing entry point, under real authorization.
//!
//! # The two trees this contract asks a user to sign
//!
//! ```text
//! deposit into a share-issuing venue        deposit into a position venue
//! ────────────────────────────────────      ─────────────────────────────────
//! user ── deposit(vault)                    user ── deposit(vault)
//!          └── transfer(USDC)                        ├── transfer(USDC)
//!                                                    └── submit(pool)
//! ```
//!
//! The second leg of the right-hand tree is the whole of ADR-004 expressed as a
//! signature: a Blend position belongs to whoever is named `from` in `submit`,
//! and that is the **user**, so the user's authorization has to reach the pool.
//! No amount of vault or adapter authority substitutes for it — which is the
//! property that stops anyone opening a leveraged position in someone else's
//! name.
//!
//! What is *not* in either tree is as load-bearing: the adapter's own token pull
//! never appears, because the adapter authorizes it as itself
//! (`authorize_as_current_contract`, ADR-007's companion). A user asked to sign
//! that would be signing a blank cheque to the venue.

use fort_auth::*;
use fort_interfaces::ValueKind;
use fort_testkit::balance;
use soroban_sdk::testutils::{MockAuth, MockAuthInvoke};
use soroban_sdk::{vec, IntoVal};

const AMOUNT: i128 = 1_000;

fn vault(s: &Strict) -> fort_vault::FortVaultClient<'static> {
    fort_vault::FortVaultClient::new(&s.env, &s.vault)
}

// ------------------------------------------------------------------ deposit

/// The share-venue tree, signed exactly: root plus the transfer of the user's
/// own funds, and nothing else.
#[test]
fn a_sep56_deposit_needs_the_root_and_the_transfer_and_no_more() {
    let s = Strict::new();
    s.fund(&s.usdc, &s.user, AMOUNT);
    let entries = vec![&s.env, s.sep56_entry(AMOUNT, 1)];

    let r = vault(&s)
        .mock_auths(&[MockAuth {
            address: &s.user,
            invoke: &MockAuthInvoke {
                contract: &s.vault,
                fn_name: "deposit",
                args: (s.user.clone(), entries.clone(), FOREVER).into_val(&s.env),
                sub_invokes: &[MockAuthInvoke {
                    contract: &s.usdc,
                    fn_name: "transfer",
                    args: transfer_args(&s.env, &s.user, &s.vault, AMOUNT),
                    sub_invokes: &[],
                }],
            },
        }])
        .try_deposit(&s.user, &entries, &FOREVER);

    // Succeeding on exactly this signature set is the proof that no other
    // signature is required: there is nothing else the host could have supplied.
    assert!(r.is_ok(), "a correctly signed tree must succeed");
    assert_eq!(s.shares(&s.user), AMOUNT);
}

/// The same tree, read from the other direction: what the host *asks* a user to
/// sign. The adapter's pull into the venue never appears, because the adapter
/// authorizes it as itself. A user asked to sign that would be signing a blank
/// cheque to the venue, so its absence is a property worth pinning.
#[test]
fn a_sep56_deposit_never_asks_the_user_to_authorize_the_venue() {
    let s = Strict::new();
    s.fund(&s.usdc, &s.user, AMOUNT);
    let entries = vec![&s.env, s.sep56_entry(AMOUNT, 1)];

    let tree = s.record(|| vault(&s).deposit(&s.user, &entries, &FOREVER));
    assert_root(&s.env, &tree, &s.user, &s.vault, "deposit");

    let root = root_of(&tree, &s.user);
    assert_contains(
        &s.env,
        &root,
        &s.usdc,
        "transfer",
        "the user's funds cannot move unsigned",
    );
    assert_absent(
        &s.env,
        &root,
        &s.sep56,
        "deposit",
        "the venue call must not need the user's signature",
    );
    assert_eq!(size(&root), 2, "root plus the transfer, and nothing else");
}

/// Necessity: drop the transfer and the same call fails. This is what proves the
/// transfer is part of what the user signs rather than something the vault can
/// do on its own authority.
#[test]
fn a_sep56_deposit_fails_when_the_transfer_is_unsigned() {
    let s = Strict::new();
    s.fund(&s.usdc, &s.user, AMOUNT);
    let entries = vec![&s.env, s.sep56_entry(AMOUNT, 1)];

    let r = vault(&s)
        .mock_auths(&[MockAuth {
            address: &s.user,
            invoke: &MockAuthInvoke {
                contract: &s.vault,
                fn_name: "deposit",
                args: (s.user.clone(), entries.clone(), FOREVER).into_val(&s.env),
                // The root is signed; the transfer under it is not.
                sub_invokes: &[],
            },
        }])
        .try_deposit(&s.user, &entries, &FOREVER);

    assert!(r.is_err(), "an unsigned transfer leg must not go through");
    assert_eq!(s.balance(&s.usdc, &s.user), AMOUNT);
    assert_eq!(s.shares(&s.user), 0);
}

/// **The position tree, and the signature that makes it the user's position.**
///
/// A Blend leg needs the user's authorization to reach `submit` on the pool,
/// because `from` — the position owner — is the user. Signed in full, it works.
#[test]
fn a_blend_deposit_needs_the_users_signature_on_the_pool_call() {
    let s = Strict::new();
    s.fund(&s.usdc, &s.user, AMOUNT);
    let entries = vec![&s.env, s.blend_entry(AMOUNT, 1)];

    let r = vault(&s)
        .mock_auths(&[MockAuth {
            address: &s.user,
            invoke: &MockAuthInvoke {
                contract: &s.vault,
                fn_name: "deposit",
                args: (s.user.clone(), entries.clone(), FOREVER).into_val(&s.env),
                sub_invokes: &[
                    MockAuthInvoke {
                        contract: &s.usdc,
                        fn_name: "transfer",
                        args: transfer_args(&s.env, &s.user, &s.vault, AMOUNT),
                        sub_invokes: &[],
                    },
                    MockAuthInvoke {
                        contract: &s.pool,
                        fn_name: "submit",
                        args: (
                            s.user.clone(),
                            s.vault_blend.clone(),
                            s.user.clone(),
                            blend_supply_requests(&s, AMOUNT),
                        )
                            .into_val(&s.env),
                        sub_invokes: &[],
                    },
                ],
            },
        }])
        .try_deposit(&s.user, &entries, &FOREVER);

    assert!(r.is_ok(), "a correctly signed position tree must succeed");
    assert_eq!(s.blend_supply(&s.user), AMOUNT);
    assert_eq!(s.blend_supply(&s.vault), 0);
    assert_eq!(s.blend_supply(&s.vault_blend), 0);
}

/// Necessity, on the leg that matters most: sign the root and the transfer but
/// **not** the pool call, and the deposit fails. Without this test, a change
/// that quietly moved the position to the adapter or the vault would still pass
/// every other tier.
#[test]
fn a_blend_deposit_fails_when_the_pool_call_is_unsigned() {
    let s = Strict::new();
    s.fund(&s.usdc, &s.user, AMOUNT);
    let entries = vec![&s.env, s.blend_entry(AMOUNT, 1)];

    let r = vault(&s)
        .mock_auths(&[MockAuth {
            address: &s.user,
            invoke: &MockAuthInvoke {
                contract: &s.vault,
                fn_name: "deposit",
                args: (s.user.clone(), entries.clone(), FOREVER).into_val(&s.env),
                sub_invokes: &[MockAuthInvoke {
                    contract: &s.usdc,
                    fn_name: "transfer",
                    args: transfer_args(&s.env, &s.user, &s.vault, AMOUNT),
                    sub_invokes: &[],
                }],
            },
        }])
        .try_deposit(&s.user, &entries, &FOREVER);

    assert!(
        r.is_err(),
        "the pool call must be part of what the user signs"
    );
    assert_eq!(s.blend_supply(&s.user), 0);
    assert_eq!(s.balance(&s.usdc, &s.user), AMOUNT);
}

/// Substitution: a third party holding a perfectly-formed entry list cannot
/// deposit for someone else. The `user` argument is authorized, not asserted.
#[test]
fn a_third_party_cannot_deposit_for_a_user() {
    let s = Strict::new();
    s.fund(&s.usdc, &s.user, AMOUNT);
    let entries = vec![&s.env, s.sep56_entry(AMOUNT, 1)];

    let r = vault(&s)
        .mock_auths(&[MockAuth {
            // The attacker signs, naming the victim as `user`.
            address: &s.attacker,
            invoke: &MockAuthInvoke {
                contract: &s.vault,
                fn_name: "deposit",
                args: (s.user.clone(), entries.clone(), FOREVER).into_val(&s.env),
                sub_invokes: &[MockAuthInvoke {
                    contract: &s.usdc,
                    fn_name: "transfer",
                    args: transfer_args(&s.env, &s.user, &s.vault, AMOUNT),
                    sub_invokes: &[],
                }],
            },
        }])
        .try_deposit(&s.user, &entries, &FOREVER);

    assert!(
        r.is_err(),
        "an attacker's signature must not move a user's funds"
    );
    assert_eq!(s.balance(&s.usdc, &s.user), AMOUNT);
}

/// And the sharper version of the same question: an attacker who signs
/// *everything in their own name* still cannot open a position credited to the
/// user, because the pool call names the user as `from`.
#[test]
fn an_attacker_cannot_open_a_position_in_a_users_name() {
    let s = Strict::new();
    s.fund(&s.usdc, &s.attacker, AMOUNT);
    let entries = vec![&s.env, s.blend_entry(AMOUNT, 1)];

    let r = vault(&s)
        .mock_auths(&[MockAuth {
            address: &s.attacker,
            invoke: &MockAuthInvoke {
                contract: &s.vault,
                fn_name: "deposit",
                args: (s.user.clone(), entries.clone(), FOREVER).into_val(&s.env),
                sub_invokes: &[
                    MockAuthInvoke {
                        contract: &s.usdc,
                        fn_name: "transfer",
                        args: transfer_args(&s.env, &s.attacker, &s.vault, AMOUNT),
                        sub_invokes: &[],
                    },
                    MockAuthInvoke {
                        contract: &s.pool,
                        fn_name: "submit",
                        args: (
                            s.user.clone(),
                            s.vault_blend.clone(),
                            s.user.clone(),
                            blend_supply_requests(&s, AMOUNT),
                        )
                            .into_val(&s.env),
                        sub_invokes: &[],
                    },
                ],
            },
        }])
        .try_deposit(&s.user, &entries, &FOREVER);

    assert!(r.is_err(), "the position owner's own signature is required");
    assert_eq!(s.blend_supply(&s.user), 0);
    assert_eq!(s.balance(&s.usdc, &s.attacker), AMOUNT);
}

// ----------------------------------------------------------------- withdraw

/// A share redemption moves a real token, so the user signs that transfer —
/// this time on the venue contract, because a SEP-56 vault is its own share
/// token.
#[test]
fn a_share_withdraw_needs_the_users_signature_on_the_share_transfer() {
    let s = Strict::new();
    s.seed_shares(&s.user, 500);
    let entries = vec![
        &s.env,
        fort_vault::WithdrawEntry {
            protocol: key_sep56(&s.env),
            input_kind: ValueKind::Token,
            token_in: s.sep56.clone(),
            amount: 500,
            output_kind: ValueKind::Token,
            token_out: s.usdc.clone(),
            min_out: 1,
            params: s.sep56_params(),
        },
    ];

    let signed = |sub: &[MockAuthInvoke]| -> bool {
        vault(&s)
            .mock_auths(&[MockAuth {
                address: &s.user,
                invoke: &MockAuthInvoke {
                    contract: &s.vault,
                    fn_name: "withdraw",
                    args: (s.user.clone(), entries.clone(), FOREVER).into_val(&s.env),
                    sub_invokes: sub,
                },
            }])
            .try_withdraw(&s.user, &entries, &FOREVER)
            .is_ok()
    };

    // Unsigned share transfer: refused.
    assert!(!signed(&[]), "the share transfer must be signed");
    assert_eq!(s.shares(&s.user), 500, "and nothing moved");

    // Signed: settles.
    assert!(signed(&[MockAuthInvoke {
        contract: &s.sep56,
        fn_name: "transfer",
        args: transfer_args(&s.env, &s.user, &s.vault_sep56, 500),
        sub_invokes: &[],
    }]));
    assert_eq!(s.shares(&s.user), 0);
    assert_eq!(balance(&s.env, &s.usdc, &s.user), 500);
}

/// A position redemption moves **no token from the user**, and the tree says so:
/// there is no transfer in it at all, only the pool call. ADR-023 as a
/// signature, and the reason a position withdraw cannot quietly take the user's
/// spendable balance.
#[test]
fn a_position_withdraw_signs_the_pool_call_and_no_transfer() {
    let s = Strict::new();
    s.seed_blend_position(&s.user, 600);
    // A spendable balance that must survive: if the vault ever transferred
    // `token_in` on a position leg, this is what it would take.
    s.fund(&s.usdc, &s.user, 100);

    let entries = vec![
        &s.env,
        fort_vault::WithdrawEntry {
            protocol: key_blend(&s.env),
            input_kind: ValueKind::Position,
            token_in: s.usdc.clone(),
            amount: 400,
            output_kind: ValueKind::Token,
            token_out: s.usdc.clone(),
            min_out: 1,
            params: s.blend_params(),
        },
    ];

    let r = vault(&s)
        .mock_auths(&[MockAuth {
            address: &s.user,
            invoke: &MockAuthInvoke {
                contract: &s.vault,
                fn_name: "withdraw",
                args: (s.user.clone(), entries.clone(), FOREVER).into_val(&s.env),
                sub_invokes: &[MockAuthInvoke {
                    contract: &s.pool,
                    fn_name: "submit",
                    args: (
                        s.user.clone(),
                        s.vault_blend.clone(),
                        s.user.clone(),
                        blend_withdraw_requests(&s, 400),
                    )
                        .into_val(&s.env),
                    sub_invokes: &[],
                }],
            },
        }])
        .try_withdraw(&s.user, &entries, &FOREVER);

    assert!(r.is_ok(), "the pool call alone must be enough");
    assert_eq!(s.blend_supply(&s.user), 200);
    assert_eq!(
        s.balance(&s.usdc, &s.user),
        500,
        "100 kept plus 400 redeemed"
    );
}

/// And the absence, read from a recorded tree: a position withdraw asks for the
/// pool call and **no token transfer at all**. ADR-023 as a signature — if the
/// vault ever transferred `token_in` on a position leg, it would be taking the
/// user's spendable balance, and this is where that shows up.
#[test]
fn a_position_withdraw_never_asks_the_user_to_move_a_token() {
    let s = Strict::new();
    s.seed_blend_position(&s.user, 600);
    s.fund(&s.usdc, &s.user, 100);

    let entries = vec![
        &s.env,
        fort_vault::WithdrawEntry {
            protocol: key_blend(&s.env),
            input_kind: ValueKind::Position,
            token_in: s.usdc.clone(),
            amount: 400,
            output_kind: ValueKind::Token,
            token_out: s.usdc.clone(),
            min_out: 1,
            params: s.blend_params(),
        },
    ];

    let tree = s.record(|| vault(&s).withdraw(&s.user, &entries, &FOREVER));
    let root = root_of(&tree, &s.user);
    assert_contains(
        &s.env,
        &root,
        &s.pool,
        "submit",
        "the venue debits the position under the user's authorization",
    );
    assert_absent(
        &s.env,
        &root,
        &s.usdc,
        "transfer",
        "a position input must not ask the user to move a token",
    );
}

// ---------------------------------------------------------------- rebalance

/// Both legs in one signature: the shares leave the user, and the new position
/// is credited to the user by the pool — so the tree carries the share transfer
/// **and** the pool call, and nothing else.
#[test]
fn a_rebalance_signs_the_share_transfer_and_the_target_venue_call() {
    let s = Strict::new();
    s.seed_shares(&s.user, 500);
    let entries = vec![
        &s.env,
        fort_vault::RebalanceEntry {
            from_protocol: key_sep56(&s.env),
            to_protocol: key_blend(&s.env),
            from_input_kind: ValueKind::Token,
            token_in: s.sep56.clone(),
            amount: 500,
            min_intermediate: 1,
            to_output_kind: ValueKind::Position,
            token_out: s.usdc.clone(),
            min_out: 1,
            from_params: s.sep56_params(),
            to_params: s.blend_params(),
        },
    ];

    let r = vault(&s)
        .mock_auths(&[MockAuth {
            address: &s.user,
            invoke: &MockAuthInvoke {
                contract: &s.vault,
                fn_name: "rebalance",
                args: (s.user.clone(), entries.clone(), FOREVER).into_val(&s.env),
                sub_invokes: &[
                    MockAuthInvoke {
                        contract: &s.sep56,
                        fn_name: "transfer",
                        args: transfer_args(&s.env, &s.user, &s.vault_sep56, 500),
                        sub_invokes: &[],
                    },
                    MockAuthInvoke {
                        contract: &s.pool,
                        fn_name: "submit",
                        args: (
                            s.user.clone(),
                            s.vault_blend.clone(),
                            s.user.clone(),
                            blend_supply_requests(&s, 500),
                        )
                            .into_val(&s.env),
                        sub_invokes: &[],
                    },
                ],
            },
        }])
        .try_rebalance(&s.user, &entries, &FOREVER);

    assert!(r.is_ok(), "a correctly signed rebalance must succeed");
    assert_eq!(s.shares(&s.user), 0);
    assert_eq!(s.blend_supply(&s.user), 500);
    // The redeemed base asset passed through the vault and did not stop there.
    assert_eq!(s.balance(&s.usdc, &s.vault), 0);
    assert_eq!(s.balance(&s.usdc, &s.user), 0);
}

/// Necessity on the second leg: sign the redemption but not the target venue
/// call, and the whole rebalance reverts — the user is never left holding the
/// proceeds of half a move.
#[test]
fn a_rebalance_fails_when_only_the_first_leg_is_signed() {
    let s = Strict::new();
    s.seed_shares(&s.user, 500);
    let entries = vec![
        &s.env,
        fort_vault::RebalanceEntry {
            from_protocol: key_sep56(&s.env),
            to_protocol: key_blend(&s.env),
            from_input_kind: ValueKind::Token,
            token_in: s.sep56.clone(),
            amount: 500,
            min_intermediate: 1,
            to_output_kind: ValueKind::Position,
            token_out: s.usdc.clone(),
            min_out: 1,
            from_params: s.sep56_params(),
            to_params: s.blend_params(),
        },
    ];

    let r = vault(&s)
        .mock_auths(&[MockAuth {
            address: &s.user,
            invoke: &MockAuthInvoke {
                contract: &s.vault,
                fn_name: "rebalance",
                args: (s.user.clone(), entries.clone(), FOREVER).into_val(&s.env),
                sub_invokes: &[MockAuthInvoke {
                    contract: &s.sep56,
                    fn_name: "transfer",
                    args: transfer_args(&s.env, &s.user, &s.vault_sep56, 500),
                    sub_invokes: &[],
                }],
            },
        }])
        .try_rebalance(&s.user, &entries, &FOREVER);

    assert!(r.is_err(), "the target venue call must be signed too");
    // I3: the redemption did not survive the unsigned second leg.
    assert_eq!(s.shares(&s.user), 500);
    assert_eq!(s.blend_supply(&s.user), 0);
    assert_eq!(s.balance(&s.usdc, &s.vault), 0);
}

// ------------------------------------------------------------------ helpers

/// The `Request` list `blend-supply-adapter` builds for a supply, which the user
/// is signing when they authorize `submit`.
fn blend_supply_requests(
    s: &Strict,
    amount: i128,
) -> soroban_sdk::Vec<blend_supply_adapter::Request> {
    vec![
        &s.env,
        blend_supply_adapter::Request {
            request_type: blend_supply_adapter::REQ_SUPPLY,
            address: s.usdc.clone(),
            amount,
        },
    ]
}

fn blend_withdraw_requests(
    s: &Strict,
    amount: i128,
) -> soroban_sdk::Vec<blend_supply_adapter::Request> {
    vec![
        &s.env,
        blend_supply_adapter::Request {
            request_type: blend_supply_adapter::REQ_WITHDRAW,
            address: s.usdc.clone(),
            amount,
        },
    ]
}
