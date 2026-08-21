//! `leverage-executor::open` and `exit-executor::close` — the two entry points
//! that ask a user to sign an **allowance**.
//!
//! ```text
//! user ── open(leverage-executor)
//!          ├── approve(XLM, spender = pool, min_collateral)   settlement grant
//!          ├── transfer(USDC, user → executor, equity)        the equity
//!          ├── flash_loan(pool, from = user)                  taking on the debt
//!          └── approve(XLM, spender = pool, 0)                clearing the grant
//! ```
//!
//! Four signatures under one root, and the third is the one a reader of the
//! source might not expect: **the user authorizes the flash loan itself**,
//! because `from` on Blend's `flash_loan` is who ends up owing the money
//! (ADR-004 again). Nothing about the executor's or the adapter's authority
//! substitutes for it, which is what stops a leveraged position — and its
//! liquidation risk — being opened against somebody who never agreed to it.
//!
//! Everywhere else in FORTRESS, invariant I7 is satisfied by never granting an
//! allowance at all: an adapter authorizes one sub-invocation as itself and the
//! grant dies with the call frame. Blend's flash-loan settlement cannot be
//! served that way — the pool pulls from the position owner, who is the user,
//! and the user is not a contract that can authorize as itself (ADR-025).
//!
//! So the user signs an `approve`, which makes three questions load-bearing:
//!
//! 1. Is it scoped to the exact amount the caller bounded (`min_collateral`),
//!    rather than to the balance or to `i128::MAX`?
//! 2. Is the spender the **pool** — never the executor, the adapter or the
//!    receiver?
//! 3. Does it survive the call? (Invariant I7. The contract clears it to zero
//!    rather than relying on the expiration ledger, and `leverage-executor`'s
//!    own suite asserts the balance side; here it is asserted as *what the user
//!    was asked to grant*.)

use fort_auth::*;
use soroban_sdk::testutils::{MockAuth, MockAuthInvoke};
use soroban_sdk::{token::TokenClient, IntoVal};

const EQUITY: i128 = 1_000;
const MIN_COLLATERAL: i128 = 2_000;

fn lev(l: &Levered) -> leverage_executor::LeverageExecutorClient<'static> {
    leverage_executor::LeverageExecutorClient::new(&l.env, &l.open_exec)
}

fn exit(l: &Levered) -> exit_executor::ExitExecutorClient<'static> {
    exit_executor::ExitExecutorClient::new(&l.env, &l.exit_exec)
}

/// Both signatures supplied: the position opens.
#[test]
fn opening_needs_the_approve_and_the_equity_transfer() {
    let l = Levered::new();
    l.fund(&l.usdc, &l.user, EQUITY);
    let p = l.open_params(10_000);

    let r = lev(&l)
        .mock_auths(&[MockAuth {
            address: &l.user,
            invoke: &MockAuthInvoke {
                contract: &l.open_exec,
                fn_name: "open",
                args: (l.user.clone(), p.clone(), EQUITY, MIN_COLLATERAL, FOREVER).into_val(&l.env),
                sub_invokes: &[
                    grant(&l),
                    equity_transfer(&l),
                    open_flash_loan(&l),
                    clear_grant(&l),
                ],
            },
        }])
        .try_open(&l.user, &p, &EQUITY, &MIN_COLLATERAL, &FOREVER);

    assert!(r.is_ok(), "a correctly signed tree must succeed");
    assert_eq!(l.collateral(&l.user), MIN_COLLATERAL);
    assert_eq!(l.debt(&l.user), EQUITY);
}

/// Necessity, on the allowance: without it the pool cannot settle, and the whole
/// leveraged open reverts rather than half-completing into a position the user
/// did not agree to carry.
#[test]
fn opening_fails_when_the_allowance_is_unsigned() {
    let l = Levered::new();
    l.fund(&l.usdc, &l.user, EQUITY);
    let p = l.open_params(10_000);

    let r = lev(&l)
        .mock_auths(&[MockAuth {
            address: &l.user,
            invoke: &MockAuthInvoke {
                contract: &l.open_exec,
                fn_name: "open",
                args: (l.user.clone(), p.clone(), EQUITY, MIN_COLLATERAL, FOREVER).into_val(&l.env),
                sub_invokes: &[equity_transfer(&l), open_flash_loan(&l), clear_grant(&l)],
            },
        }])
        .try_open(&l.user, &p, &EQUITY, &MIN_COLLATERAL, &FOREVER);

    assert!(
        r.is_err(),
        "the settlement allowance is part of the signature"
    );
    assert_eq!(l.collateral(&l.user), 0, "no position was opened");
    assert_eq!(l.debt(&l.user), 0, "and no debt was taken on");
    assert_eq!(l.balance(&l.usdc, &l.user), EQUITY, "the equity came back");
}

/// And on the equity: a leveraged position cannot be opened with the user's
/// allowance alone.
#[test]
fn opening_fails_when_the_equity_transfer_is_unsigned() {
    let l = Levered::new();
    l.fund(&l.usdc, &l.user, EQUITY);
    let p = l.open_params(10_000);

    let r = lev(&l)
        .mock_auths(&[MockAuth {
            address: &l.user,
            invoke: &MockAuthInvoke {
                contract: &l.open_exec,
                fn_name: "open",
                args: (l.user.clone(), p.clone(), EQUITY, MIN_COLLATERAL, FOREVER).into_val(&l.env),
                sub_invokes: &[grant(&l), open_flash_loan(&l), clear_grant(&l)],
            },
        }])
        .try_open(&l.user, &p, &EQUITY, &MIN_COLLATERAL, &FOREVER);

    assert!(r.is_err());
    assert_eq!(l.balance(&l.usdc, &l.user), EQUITY);
}

/// **And the debt itself.** Everything signed except the flash loan: the user
/// has funded and permitted settlement, but has not agreed to owe anything, and
/// the position does not open.
#[test]
fn opening_fails_when_the_flash_loan_is_unsigned() {
    let l = Levered::new();
    l.fund(&l.usdc, &l.user, EQUITY);
    let p = l.open_params(10_000);

    let r = lev(&l)
        .mock_auths(&[MockAuth {
            address: &l.user,
            invoke: &MockAuthInvoke {
                contract: &l.open_exec,
                fn_name: "open",
                args: (l.user.clone(), p.clone(), EQUITY, MIN_COLLATERAL, FOREVER).into_val(&l.env),
                sub_invokes: &[grant(&l), equity_transfer(&l), clear_grant(&l)],
            },
        }])
        .try_open(&l.user, &p, &EQUITY, &MIN_COLLATERAL, &FOREVER);

    assert!(r.is_err(), "nobody takes on debt without signing for it");
    assert_eq!(l.debt(&l.user), 0);
    assert_eq!(l.collateral(&l.user), 0);
    assert_eq!(l.balance(&l.usdc, &l.user), EQUITY);
}

/// Substitution: nobody can put someone else into a leveraged position.
#[test]
fn a_third_party_cannot_open_a_position_for_a_user() {
    let l = Levered::new();
    l.fund(&l.usdc, &l.user, EQUITY);
    let p = l.open_params(10_000);

    let r = lev(&l)
        .mock_auths(&[MockAuth {
            address: &l.attacker,
            invoke: &MockAuthInvoke {
                contract: &l.open_exec,
                fn_name: "open",
                args: (l.user.clone(), p.clone(), EQUITY, MIN_COLLATERAL, FOREVER).into_val(&l.env),
                sub_invokes: &[
                    grant(&l),
                    equity_transfer(&l),
                    open_flash_loan(&l),
                    clear_grant(&l),
                ],
            },
        }])
        .try_open(&l.user, &p, &EQUITY, &MIN_COLLATERAL, &FOREVER);

    assert!(r.is_err(), "debt cannot be taken on in someone else's name");
    assert_eq!(l.debt(&l.user), 0);
    assert_eq!(l.balance(&l.usdc, &l.user), EQUITY);
}

/// **What the allowance actually says**, read from the recorded tree: the
/// spender is the pool, the amount is exactly `min_collateral`, and nothing else
/// in the flow — the flash loan, the swap, the receiver — is the user's to sign.
#[test]
fn the_allowance_names_the_pool_and_the_callers_own_bound() {
    let l = Levered::new();
    l.fund(&l.usdc, &l.user, EQUITY);
    let p = l.open_params(10_000);

    let tree = l.record(|| lev(&l).open(&l.user, &p, &EQUITY, &MIN_COLLATERAL, &FOREVER));
    assert_root(&l.env, &tree, &l.user, &l.open_exec, "open");

    let root = root_of(&tree, &l.user);
    assert_contains(
        &l.env,
        &root,
        &l.xlm,
        "approve",
        "settlement needs a standing allowance (ADR-025)",
    );
    assert_contains(&l.env, &root, &l.usdc, "transfer", "the equity moves");
    assert_contains(
        &l.env,
        &root,
        &l.pool,
        "flash_loan",
        "the debt is the user's, so taking it on is the user's to authorize",
    );
    assert_absent(
        &l.env,
        &root,
        &l.dex,
        "swap_exact_tokens_for_tokens",
        "the swap leg acts as the adapter, not as the user",
    );
    assert_eq!(
        size(&root),
        5,
        "root, grant, equity, flash loan, clearing grant:\n{}",
        render(&l.env, &root, 1)
    );

    // I7, from the signature side: the grant the user made is gone by the time
    // the call returns, so it cannot be spent by anyone later.
    assert_eq!(
        TokenClient::new(&l.env, &l.xlm).allowance(&l.user, &l.pool),
        0,
        "the settlement allowance must not survive the call"
    );
}

// --------------------------------------------------------------------- exit

/// Closing is the mirror image, and the same three signatures.
#[test]
fn closing_needs_the_users_signature_and_refuses_a_strangers() {
    let l = Levered::new();
    // A position to close, opened under mocked auth: the open path is asserted
    // above, and this test is about the exit.
    l.fund(&l.usdc, &l.user, EQUITY);
    let open = l.open_params(10_000);
    l.record(|| lev(&l).open(&l.user, &open, &EQUITY, &MIN_COLLATERAL, &FOREVER));
    assert_eq!(l.debt(&l.user), EQUITY);

    let p = l.close_params();
    let debt = l.debt(&l.user);
    let collateral = l.collateral(&l.user);

    // A stranger cannot close a position they do not own, even signing every
    // sub-invocation correctly.
    let stolen = exit(&l)
        .mock_auths(&[MockAuth {
            address: &l.attacker,
            invoke: &MockAuthInvoke {
                contract: &l.exit_exec,
                fn_name: "close",
                args: (l.user.clone(), p.clone(), debt, FOREVER).into_val(&l.env),
                sub_invokes: &[
                    close_grant(&l, debt),
                    close_flash_loan(&l, debt, collateral),
                    close_clear_grant(&l),
                ],
            },
        }])
        .try_close(&l.user, &p, &debt, &FOREVER);
    assert!(stolen.is_err(), "a position is closed by its owner");
    assert_eq!(l.debt(&l.user), EQUITY, "and nothing was repaid");

    // The owner of the position closes it, under their own signature.
    let closed = exit(&l)
        .mock_auths(&[MockAuth {
            address: &l.user,
            invoke: &MockAuthInvoke {
                contract: &l.exit_exec,
                fn_name: "close",
                args: (l.user.clone(), p.clone(), debt, FOREVER).into_val(&l.env),
                sub_invokes: &[
                    close_grant(&l, debt),
                    close_flash_loan(&l, debt, collateral),
                    close_clear_grant(&l),
                ],
            },
        }])
        .try_close(&l.user, &p, &debt, &FOREVER);

    assert!(closed.is_ok(), "the owner's signature closes it");
    assert_eq!(l.debt(&l.user), 0);
    assert_eq!(l.collateral(&l.user), 0);
}

/// Both executors' `rescue` is the owner's, and neither is reachable with a
/// user's or an attacker's signature — a rescue on these contracts would be
/// reaching into a flow that carries user equity mid-call.
#[test]
fn rescue_on_both_executors_is_owner_only() {
    let l = Levered::new();
    l.fund(&l.usdc, &l.open_exec, 10);
    l.fund(&l.usdc, &l.exit_exec, 10);

    let open_invoke = MockAuthInvoke {
        contract: &l.open_exec,
        fn_name: "rescue",
        args: (l.usdc.clone(), l.attacker.clone(), 10i128).into_val(&l.env),
        sub_invokes: &[],
    };
    let attacked = lev(&l)
        .mock_auths(&[MockAuth {
            address: &l.attacker,
            invoke: &open_invoke,
        }])
        .try_rescue(&l.usdc, &l.attacker, &10);
    assert!(attacked.is_err());

    let exit_invoke = MockAuthInvoke {
        contract: &l.exit_exec,
        fn_name: "rescue",
        args: (l.usdc.clone(), l.attacker.clone(), 10i128).into_val(&l.env),
        sub_invokes: &[],
    };
    let attacked_exit = exit(&l)
        .mock_auths(&[MockAuth {
            address: &l.attacker,
            invoke: &exit_invoke,
        }])
        .try_rescue(&l.usdc, &l.attacker, &10);
    assert!(attacked_exit.is_err());

    assert_eq!(l.balance(&l.usdc, &l.attacker), 0);
    assert_eq!(l.balance(&l.usdc, &l.open_exec), 10);
    assert_eq!(l.balance(&l.usdc, &l.exit_exec), 10);
}

// ----------------------------------------------------------------- builders
//
// The sub-invocations a real caller signs, written once. Each is the exact call
// the contract makes, argument for argument — a tree that matches loosely is a
// tree that proves nothing, because the host compares the arguments too.

/// `approve(collateral, spender = pool, min_collateral)` — the settlement grant.
fn grant(l: &Levered) -> MockAuthInvoke<'_> {
    MockAuthInvoke {
        contract: &l.xlm,
        fn_name: "approve",
        args: (
            l.user.clone(),
            l.pool.clone(),
            MIN_COLLATERAL,
            l.env.ledger().sequence(),
        )
            .into_val(&l.env),
        sub_invokes: &[],
    }
}

/// The same allowance, cleared to zero in the same transaction (I7).
fn clear_grant(l: &Levered) -> MockAuthInvoke<'_> {
    MockAuthInvoke {
        contract: &l.xlm,
        fn_name: "approve",
        args: (l.user.clone(), l.pool.clone(), 0i128, 0u32).into_val(&l.env),
        sub_invokes: &[],
    }
}

fn equity_transfer(l: &Levered) -> MockAuthInvoke<'_> {
    MockAuthInvoke {
        contract: &l.usdc,
        fn_name: "transfer",
        args: transfer_args(&l.env, &l.user, &l.open_exec, EQUITY),
        sub_invokes: &[],
    }
}

/// `flash_loan(from = user, …)` for an open: borrow the debt asset, supply the
/// collateral the caller bounded.
fn open_flash_loan(l: &Levered) -> MockAuthInvoke<'_> {
    let flash = EQUITY; // flash_bps = 10_000
    MockAuthInvoke {
        contract: &l.pool,
        fn_name: "flash_loan",
        args: (
            l.user.clone(),
            blend_flashloan_adapter::FlashLoan {
                contract: l.receiver.clone(),
                asset: l.usdc.clone(),
                amount: flash,
            },
            soroban_sdk::vec![
                &l.env,
                blend_flashloan_adapter::Request {
                    request_type: blend_flashloan_adapter::REQ_SUPPLY_COLLATERAL,
                    address: l.xlm.clone(),
                    amount: MIN_COLLATERAL,
                },
            ],
        )
            .into_val(&l.env),
        sub_invokes: &[],
    }
}

fn close_grant(l: &Levered, debt: i128) -> MockAuthInvoke<'_> {
    MockAuthInvoke {
        contract: &l.usdc,
        fn_name: "approve",
        args: (
            l.user.clone(),
            l.pool.clone(),
            debt,
            l.env.ledger().sequence(),
        )
            .into_val(&l.env),
        sub_invokes: &[],
    }
}

fn close_clear_grant(l: &Levered) -> MockAuthInvoke<'_> {
    MockAuthInvoke {
        contract: &l.usdc,
        fn_name: "approve",
        args: (l.user.clone(), l.pool.clone(), 0i128, 0u32).into_val(&l.env),
        sub_invokes: &[],
    }
}

/// The unwind: flash the collateral, repay the debt, withdraw the collateral,
/// and repay the flash borrow — three requests, netting the collateral to zero
/// movement.
fn close_flash_loan(l: &Levered, debt: i128, collateral: i128) -> MockAuthInvoke<'_> {
    MockAuthInvoke {
        contract: &l.pool,
        fn_name: "flash_loan",
        args: (
            l.user.clone(),
            blend_flashloan_adapter::FlashLoan {
                contract: l.exit_receiver.clone(),
                asset: l.xlm.clone(),
                amount: collateral,
            },
            soroban_sdk::vec![
                &l.env,
                blend_flashloan_adapter::Request {
                    request_type: blend_flashloan_adapter::REQ_REPAY,
                    address: l.usdc.clone(),
                    amount: debt,
                },
                blend_flashloan_adapter::Request {
                    request_type: blend_flashloan_adapter::REQ_WITHDRAW_COLLATERAL,
                    address: l.xlm.clone(),
                    amount: collateral,
                },
                blend_flashloan_adapter::Request {
                    request_type: blend_flashloan_adapter::REQ_REPAY,
                    address: l.xlm.clone(),
                    amount: collateral,
                },
            ],
        )
            .into_val(&l.env),
        sub_invokes: &[],
    }
}
