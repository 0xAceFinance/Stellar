//! `fort-strategy-executor::execute_strategy` — under real authorization.
//!
//! ```text
//! swap-only strategy                    strategy with a Blend leg
//! ──────────────────────────            ─────────────────────────────
//! user ── execute_strategy              user ── execute_strategy
//!          └── transfer(USDC)                    ├── transfer(USDC)
//!                                                └── submit(pool)
//! ```
//!
//! One signature covers an arbitrary number of steps, which is the point of the
//! contract and also the risk in it: the user is signing a plan, not a series of
//! calls they can inspect one at a time. So what the plan can and cannot reach
//! without further authorization is the property under test here.
//!
//! A position leg reaches the venue **as the user** (ADR-004), so it needs the
//! user's signature on the pool call. A swap leg does not reach the DEX as the
//! user at all — the adapter is the actor (ADR-024) — so the DEX never appears.

use fort_auth::*;
use fort_strategy_executor::{OutputTarget, StepAmount};
use soroban_sdk::testutils::{MockAuth, MockAuthInvoke};
use soroban_sdk::{vec, Address, IntoVal, Vec};

const AMOUNT: i128 = 1_000;

fn exec(s: &Strict) -> fort_strategy_executor::FortStrategyExecutorClient<'static> {
    fort_strategy_executor::FortStrategyExecutorClient::new(&s.env, &s.executor)
}

fn no_extra(s: &Strict) -> Vec<Address> {
    Vec::new(&s.env)
}

/// A one-step swap strategy: the seed transfer is the only signature under the
/// root.
#[test]
fn a_swap_strategy_needs_the_root_and_the_seed_transfer() {
    let s = Strict::new();
    s.fund(&s.usdc, &s.user, AMOUNT);
    let steps = vec![
        &s.env,
        s.swap_step(&s.usdc, &s.xlm, StepAmount::Full, 1, OutputTarget::User),
    ];
    let extra = no_extra(&s);

    let r = exec(&s)
        .mock_auths(&[MockAuth {
            address: &s.user,
            invoke: &MockAuthInvoke {
                contract: &s.executor,
                fn_name: "execute_strategy",
                args: (
                    s.user.clone(),
                    s.usdc.clone(),
                    AMOUNT,
                    steps.clone(),
                    extra.clone(),
                    FOREVER,
                )
                    .into_val(&s.env),
                sub_invokes: &[MockAuthInvoke {
                    contract: &s.usdc,
                    fn_name: "transfer",
                    args: transfer_args(&s.env, &s.user, &s.executor, AMOUNT),
                    sub_invokes: &[],
                }],
            },
        }])
        .try_execute_strategy(&s.user, &s.usdc, &AMOUNT, &steps, &extra, &FOREVER);

    assert!(r.is_ok(), "a correctly signed tree must succeed");
    assert_eq!(s.balance(&s.xlm, &s.user), AMOUNT);
    assert_eq!(s.balance(&s.usdc, &s.executor), 0);
}

#[test]
fn a_strategy_fails_when_the_seed_transfer_is_unsigned() {
    let s = Strict::new();
    s.fund(&s.usdc, &s.user, AMOUNT);
    let steps = vec![
        &s.env,
        s.swap_step(&s.usdc, &s.xlm, StepAmount::Full, 1, OutputTarget::User),
    ];
    let extra = no_extra(&s);

    let r = exec(&s)
        .mock_auths(&[MockAuth {
            address: &s.user,
            invoke: &MockAuthInvoke {
                contract: &s.executor,
                fn_name: "execute_strategy",
                args: (
                    s.user.clone(),
                    s.usdc.clone(),
                    AMOUNT,
                    steps.clone(),
                    extra.clone(),
                    FOREVER,
                )
                    .into_val(&s.env),
                sub_invokes: &[],
            },
        }])
        .try_execute_strategy(&s.user, &s.usdc, &AMOUNT, &steps, &extra, &FOREVER);

    assert!(r.is_err());
    assert_eq!(s.balance(&s.usdc, &s.user), AMOUNT);
}

/// **The position leg needs the user's own signature on the venue.** A strategy
/// cannot open a Blend position on the user's behalf with the executor's
/// authority alone, however many steps it runs first.
#[test]
fn a_blend_leg_needs_the_users_signature_on_the_pool_call() {
    let s = Strict::new();
    s.fund(&s.usdc, &s.user, AMOUNT);
    let steps = vec![&s.env, s.blend_step(StepAmount::Full, 1)];
    let extra = no_extra(&s);

    let signed = |subs: &[MockAuthInvoke]| {
        exec(&s)
            .mock_auths(&[MockAuth {
                address: &s.user,
                invoke: &MockAuthInvoke {
                    contract: &s.executor,
                    fn_name: "execute_strategy",
                    args: (
                        s.user.clone(),
                        s.usdc.clone(),
                        AMOUNT,
                        steps.clone(),
                        extra.clone(),
                        FOREVER,
                    )
                        .into_val(&s.env),
                    sub_invokes: subs,
                },
            }])
            .try_execute_strategy(&s.user, &s.usdc, &AMOUNT, &steps, &extra, &FOREVER)
            .is_ok()
    };

    let transfer = MockAuthInvoke {
        contract: &s.usdc,
        fn_name: "transfer",
        args: transfer_args(&s.env, &s.user, &s.executor, AMOUNT),
        sub_invokes: &[],
    };
    let submit_args = (
        s.user.clone(),
        s.exec_blend.clone(),
        s.user.clone(),
        vec![
            &s.env,
            blend_supply_adapter::Request {
                request_type: blend_supply_adapter::REQ_SUPPLY,
                address: s.usdc.clone(),
                amount: AMOUNT,
            },
        ],
    )
        .into_val(&s.env);
    let submit = MockAuthInvoke {
        contract: &s.pool,
        fn_name: "submit",
        args: submit_args,
        sub_invokes: &[],
    };

    // Seed transfer alone: the venue call is unsigned, so nothing happens.
    assert!(
        !signed(std::slice::from_ref(&transfer)),
        "the pool call must be part of what the user signs"
    );
    assert_eq!(s.blend_supply(&s.user), 0);
    assert_eq!(s.balance(&s.usdc, &s.user), AMOUNT);

    // Both: the position opens, owned by the user.
    assert!(signed(&[transfer, submit]));
    assert_eq!(s.blend_supply(&s.user), AMOUNT);
    assert_eq!(s.blend_supply(&s.executor), 0);
}

/// Substitution: an attacker cannot run a strategy that spends a user's funds.
#[test]
fn a_third_party_cannot_run_a_strategy_for_a_user() {
    let s = Strict::new();
    s.fund(&s.usdc, &s.user, AMOUNT);
    let steps = vec![
        &s.env,
        s.swap_step(&s.usdc, &s.xlm, StepAmount::Full, 1, OutputTarget::User),
    ];
    let extra = no_extra(&s);

    let r = exec(&s)
        .mock_auths(&[MockAuth {
            address: &s.attacker,
            invoke: &MockAuthInvoke {
                contract: &s.executor,
                fn_name: "execute_strategy",
                args: (
                    s.user.clone(),
                    s.usdc.clone(),
                    AMOUNT,
                    steps.clone(),
                    extra.clone(),
                    FOREVER,
                )
                    .into_val(&s.env),
                sub_invokes: &[MockAuthInvoke {
                    contract: &s.usdc,
                    fn_name: "transfer",
                    args: transfer_args(&s.env, &s.user, &s.executor, AMOUNT),
                    sub_invokes: &[],
                }],
            },
        }])
        .try_execute_strategy(&s.user, &s.usdc, &AMOUNT, &steps, &extra, &FOREVER);

    assert!(r.is_err());
    assert_eq!(s.balance(&s.usdc, &s.user), AMOUNT);
}

/// One signature, several steps — and still no DEX call in it. A multi-step plan
/// does not widen what the user authorizes beyond their own funds leaving and
/// their own position being opened.
#[test]
fn a_multi_step_strategy_still_only_asks_for_the_seed_and_the_position() {
    let s = Strict::new();
    s.fund(&s.usdc, &s.user, AMOUNT);
    let steps = vec![
        &s.env,
        s.swap_step(
            &s.usdc,
            &s.xlm,
            StepAmount::Bps(5_000),
            1,
            OutputTarget::Executor,
        ),
        s.swap_step(&s.xlm, &s.usdc, StepAmount::Full, 1, OutputTarget::Executor),
        s.blend_step(StepAmount::Full, 1),
    ];
    let extra = no_extra(&s);

    let tree = s.record(|| {
        s.env.cost_estimate().budget().reset_unlimited();
        exec(&s).execute_strategy(&s.user, &s.usdc, &AMOUNT, &steps, &extra, &FOREVER)
    });
    assert_root(&s.env, &tree, &s.user, &s.executor, "execute_strategy");

    let root = root_of(&tree, &s.user);
    assert_contains(&s.env, &root, &s.usdc, "transfer", "the seed moves");
    assert_contains(
        &s.env,
        &root,
        &s.pool,
        "submit",
        "the position is opened as the user",
    );
    assert_absent(
        &s.env,
        &root,
        &s.dex,
        "swap_exact_tokens_for_tokens",
        "swap legs act as the adapter, not as the user",
    );
    assert_eq!(
        size(&root),
        3,
        "root, the seed transfer, one pool call — three steps do not mean three signatures:\n{}",
        render(&s.env, &root, 1)
    );
}
