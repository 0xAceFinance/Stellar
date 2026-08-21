//! Authorization, with mocking off.
//!
//! Phase 4 shipped `authorize_as_current_contract` and admitted it was unproven:
//! the SDK documents that `mock_all_auths` **bypasses** it, and the logic suite
//! runs under `mock_all_auths_allowing_non_root_auth`, so nothing there could
//! fail if the call were deleted. This file is the missing proof.
//!
//! # How it proves it
//!
//! [`NaiveAdapter`] below is the real adapter with exactly one thing removed —
//! the `authorize_as_current_contract` call. Everything else about the tree is
//! identical: same pool, same `submit(from = user, spender = adapter, to = user)`,
//! same signatures supplied. Four assertions pin the difference down:
//!
//! | adapter | auth mocked | expected |
//! |---------|-------------|----------|
//! | real    | no          | succeeds |
//! | naive   | no          | **fails** |
//! | naive   | yes         | succeeds — the mock hides the bug |
//! | real    | yes         | succeeds |
//!
//! Rows two and three together are the point. The naive adapter passes the
//! ordinary suite and fails against real authorization, which is precisely the
//! trap the honest gap note was worried about.
//!
//! # Why the pool needs it at all
//!
//! Blend pulls the supplied tokens with `transfer(spender, pool, amount)` — a
//! call made by the **pool**, not by the adapter. Contract-invoker authorization
//! covers only a contract's *direct* invocations (RESEARCH.md §4), and the
//! adapter is one frame too far up. So it has to authorize that sub-invocation
//! explicitly, or the transfer is unauthorized and the call traps.

extern crate std;

use fort_interfaces::base;
use fort_interfaces::{Action, AdapterError, AdapterParams, Outcome, PoolParams, ValueKind};
use fort_testkit::{mint, register_token, MockBlendPool, MockBlendPoolClient};
use soroban_sdk::testutils::{Address as _, MockAuth, MockAuthInvoke};
use soroban_sdk::{contract, contractimpl, vec, Address, Env, IntoVal, Val, Vec};

use crate::{BlendPoolClient, BlendSupplyAdapter, BlendSupplyAdapterClient, Request, REQ_SUPPLY};

/// The real adapter minus `authorize_as_current_contract`, and nothing else.
///
/// Deliberately not a `FortAdapter` impl of its own devising: the signature
/// mirrors the real one so the two can be driven by the same auth tree, and the
/// body is the real `Action::Supply` arm with the one call removed.
#[contract]
pub struct NaiveAdapter;

#[contractimpl]
impl NaiveAdapter {
    pub fn initialize(env: Env, caller: Address) -> Result<(), AdapterError> {
        base::init_caller(&env, &caller)
    }

    pub fn allow_pool(env: Env, pool: Address) -> Result<(), AdapterError> {
        base::allow_venue(&env, &pool)
    }

    pub fn execute(
        env: Env,
        caller: Address,
        _action: Action,
        token_in: Address,
        amount: i128,
        beneficiary: Address,
        _min_out: i128,
        params: AdapterParams,
    ) -> Result<Outcome, AdapterError> {
        base::require_caller(&env, &caller)?;
        let pool = match params {
            AdapterParams::BlendSupply(p) => p.pool,
            _ => return Err(AdapterError::WrongParams),
        };
        base::require_venue(&env, &pool)?;

        // <-- the real adapter calls authorize_pull here. That is the whole diff.

        BlendPoolClient::new(&env, &pool).submit(
            &beneficiary,
            &env.current_contract_address(),
            &beneficiary,
            &vec![
                &env,
                Request {
                    request_type: REQ_SUPPLY,
                    address: token_in.clone(),
                    amount,
                },
            ],
        );

        Ok(Outcome {
            kind: ValueKind::Position,
            token_out: token_in,
            amount_out: amount,
        })
    }
}

const AMOUNT: i128 = 1_000;

struct Strict {
    env: Env,
    pool: Address,
    real: Address,
    naive: Address,
    vault: Address,
    user: Address,
    usdc: Address,
}

/// Builds both adapters against one pool, funds both, and then **turns mocking
/// off**. Setup runs mocked because minting needs the SAC admin's authorization,
/// which has nothing to do with what is being asserted.
fn strict() -> Strict {
    let env = Env::default();
    env.mock_all_auths();

    let admin = Address::generate(&env);
    let owner = Address::generate(&env);
    let vault = Address::generate(&env);
    let user = Address::generate(&env);
    let usdc = register_token(&env, &admin);

    let pool = env.register(MockBlendPool, ());
    MockBlendPoolClient::new(&env, &pool).init(&10_000);

    let real = env.register(BlendSupplyAdapter, ());
    let rc = BlendSupplyAdapterClient::new(&env, &real);
    rc.initialize(&owner, &vault);
    rc.allow_pool(&pool);

    let naive = env.register(NaiveAdapter, ());
    let nc = NaiveAdapterClient::new(&env, &naive);
    nc.initialize(&vault);
    nc.allow_pool(&pool);

    // Each adapter holds the input, as the vault would have transferred it.
    mint(&env, &usdc, &real, AMOUNT);
    mint(&env, &usdc, &naive, AMOUNT);

    env.set_auths(&[]);

    Strict {
        env,
        pool,
        real,
        naive,
        vault,
        user,
        usdc,
    }
}

fn params(pool: &Address) -> AdapterParams {
    AdapterParams::BlendSupply(PoolParams { pool: pool.clone() })
}

fn requests(s: &Strict) -> Vec<Request> {
    vec![
        &s.env,
        Request {
            request_type: REQ_SUPPLY,
            address: s.usdc.clone(),
            amount: AMOUNT,
        },
    ]
}

/// The two authorizations a real caller genuinely supplies:
///
/// - the **vault** signs the call into the adapter, and
/// - the **user** signs `submit`, because `from = user` is what makes the
///   position theirs (ADR-004).
///
/// Nothing here authorizes the pool's token pull. That authorization does not
/// come from a signature at all — it comes from the adapter, at runtime.
fn exec_args(s: &Strict, pool: &Address) -> Vec<Val> {
    (
        s.vault.clone(),
        Action::Supply,
        s.usdc.clone(),
        AMOUNT,
        s.user.clone(),
        AMOUNT,
        params(pool),
    )
        .into_val(&s.env)
}

fn submit_args(s: &Strict, adapter: &Address) -> Vec<Val> {
    (s.user.clone(), adapter.clone(), s.user.clone(), requests(s)).into_val(&s.env)
}

/// Baseline: with mocking off and only the two real signatures supplied, the
/// real adapter goes through. The pool's pull is authorized by
/// `authorize_as_current_contract` and by nothing else in this tree.
#[test]
fn the_real_adapter_succeeds_under_real_authorization() {
    let s = strict();
    let exec = MockAuthInvoke {
        contract: &s.real,
        fn_name: "execute",
        args: exec_args(&s, &s.pool),
        sub_invokes: &[],
    };
    let submit = MockAuthInvoke {
        contract: &s.pool,
        fn_name: "submit",
        args: submit_args(&s, &s.real),
        sub_invokes: &[],
    };

    let r = BlendSupplyAdapterClient::new(&s.env, &s.real)
        .mock_auths(&[
            MockAuth {
                address: &s.vault,
                invoke: &exec,
            },
            MockAuth {
                address: &s.user,
                invoke: &submit,
            },
        ])
        .try_execute(
            &s.vault,
            &Action::Supply,
            &s.usdc,
            &AMOUNT,
            &s.user,
            &AMOUNT,
            &params(&s.pool),
        );

    assert!(r.is_ok(), "a correctly signed tree must succeed");
    assert_eq!(
        MockBlendPoolClient::new(&s.env, &s.pool)
            .get_positions(&s.user)
            .supply
            .get(s.usdc.clone())
            .unwrap_or(0),
        AMOUNT
    );
    assert_eq!(fort_testkit::balance(&s.env, &s.usdc, &s.real), 0);
}

/// **The proof.** The same tree, the same signatures, one call removed — and the
/// pool's `transfer(spender = adapter, …)` is unauthorized, so the call traps.
///
/// Contract-invoker authorization would have covered this if the adapter had
/// made the transfer itself. It does not, because the pool makes it.
#[test]
fn without_authorize_as_current_contract_the_pool_cannot_pull() {
    let s = strict();
    let exec = MockAuthInvoke {
        contract: &s.naive,
        fn_name: "execute",
        args: exec_args(&s, &s.pool),
        sub_invokes: &[],
    };
    let submit = MockAuthInvoke {
        contract: &s.pool,
        fn_name: "submit",
        args: submit_args(&s, &s.naive),
        sub_invokes: &[],
    };

    let r = NaiveAdapterClient::new(&s.env, &s.naive)
        .mock_auths(&[
            MockAuth {
                address: &s.vault,
                invoke: &exec,
            },
            MockAuth {
                address: &s.user,
                invoke: &submit,
            },
        ])
        .try_execute(
            &s.vault,
            &Action::Supply,
            &s.usdc,
            &AMOUNT,
            &s.user,
            &AMOUNT,
            &params(&s.pool),
        );

    assert!(
        r.is_err(),
        "the pool's token pull is unauthorized without authorize_as_current_contract"
    );
    // Nothing moved: no position opened, the input is still sitting in the adapter.
    assert_eq!(
        MockBlendPoolClient::new(&s.env, &s.pool)
            .get_positions(&s.user)
            .supply
            .get(s.usdc.clone())
            .unwrap_or(0),
        0
    );
    assert_eq!(fort_testkit::balance(&s.env, &s.usdc, &s.naive), AMOUNT);
}

/// And the reason the gap existed: **mocked authorization hides it.** The same
/// naive adapter that just failed passes cleanly here.
///
/// Every other test in this crate runs in this mode. None of them could have
/// caught a missing `authorize_as_current_contract`, which is why the test above
/// had to exist rather than be assumed.
#[test]
fn mocked_auth_hides_the_missing_authorization() {
    let env = Env::default();
    env.mock_all_auths_allowing_non_root_auth();

    let admin = Address::generate(&env);
    let vault = Address::generate(&env);
    let user = Address::generate(&env);
    let usdc = register_token(&env, &admin);

    let pool = env.register(MockBlendPool, ());
    MockBlendPoolClient::new(&env, &pool).init(&10_000);

    let naive = env.register(NaiveAdapter, ());
    let nc = NaiveAdapterClient::new(&env, &naive);
    nc.initialize(&vault);
    nc.allow_pool(&pool);
    mint(&env, &usdc, &naive, AMOUNT);

    nc.execute(
        &vault,
        &Action::Supply,
        &usdc,
        &AMOUNT,
        &user,
        &AMOUNT,
        &AdapterParams::BlendSupply(PoolParams { pool: pool.clone() }),
    );

    assert_eq!(
        MockBlendPoolClient::new(&env, &pool)
            .get_positions(&user)
            .supply
            .get(usdc.clone())
            .unwrap_or(0),
        AMOUNT,
        "under mocked auth the broken adapter looks correct"
    );
}
