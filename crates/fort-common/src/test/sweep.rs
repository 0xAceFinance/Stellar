use soroban_sdk::token::{StellarAssetClient, TokenClient};
use soroban_sdk::{vec, Address, Env, Vec};

use super::{addr, setup};
use crate::{sweep, CommonError};

/// Registers a SEP-41 token and mints `amount` to `to`.
fn token(env: &Env, admin: &Address) -> Address {
    env.register_stellar_asset_contract_v2(admin.clone())
        .address()
}

fn mint(env: &Env, token: &Address, to: &Address, amount: i128) {
    StellarAssetClient::new(env, token).mint(to, &amount);
}

fn balance(env: &Env, token: &Address, of: &Address) -> i128 {
    TokenClient::new(env, token).balance(of)
}

#[test]
fn sweep_moves_the_whole_balance() {
    let (env, id) = setup();
    let admin = addr(&env);
    let user = addr(&env);
    let t = token(&env, &admin);

    mint(&env, &t, &id, 1_000);

    let swept = env
        .as_contract(&id, || sweep::sweep(&env, &t, &user))
        .unwrap();

    assert_eq!(swept, 1_000);
    assert_eq!(balance(&env, &t, &id), 0);
    assert_eq!(balance(&env, &t, &user), 1_000);
}

/// A zero balance is a no-op, not an error. A strategy that legitimately produced
/// nothing of some token must not revert at sweep time.
#[test]
fn sweeping_a_zero_balance_succeeds() {
    let (env, id) = setup();
    let admin = addr(&env);
    let user = addr(&env);
    let t = token(&env, &admin);

    let swept = env
        .as_contract(&id, || sweep::sweep(&env, &t, &user))
        .unwrap();

    assert_eq!(swept, 0);
    assert_eq!(balance(&env, &t, &user), 0);
}

#[test]
fn sweep_many_handles_several_tokens() {
    let (env, id) = setup();
    let admin = addr(&env);
    let user = addr(&env);
    let a = token(&env, &admin);
    let b = token(&env, &admin);
    let c = token(&env, &admin);

    mint(&env, &a, &id, 10);
    mint(&env, &b, &id, 20);
    // c intentionally left empty.

    let tokens = vec![&env, a.clone(), b.clone(), c.clone()];
    let swept = env
        .as_contract(&id, || sweep::sweep_many(&env, &tokens, &user))
        .unwrap();

    assert_eq!(swept, vec![&env, 10i128, 20, 0]);
    assert_eq!(balance(&env, &a, &user), 10);
    assert_eq!(balance(&env, &b, &user), 20);
    assert_eq!(balance(&env, &c, &user), 0);
}

/// A token appearing twice in a step list must not be swept twice. The second
/// pass would be harmless but the balance read is not free against
/// `tx_max_disk_read_entries`.
#[test]
fn sweep_many_deduplicates() {
    let (env, id) = setup();
    let admin = addr(&env);
    let user = addr(&env);
    let a = token(&env, &admin);

    mint(&env, &a, &id, 50);

    let tokens = vec![&env, a.clone(), a.clone(), a.clone()];
    let swept = env
        .as_contract(&id, || sweep::sweep_many(&env, &tokens, &user))
        .unwrap();

    // One result, not three.
    assert_eq!(swept, vec![&env, 50i128]);
    assert_eq!(balance(&env, &a, &user), 50);
    assert_eq!(balance(&env, &a, &id), 0);
}

#[test]
fn sweep_many_with_no_tokens_is_a_no_op() {
    let (env, id) = setup();
    let user = addr(&env);

    let swept = env
        .as_contract(&id, || {
            sweep::sweep_many(&env, &Vec::<Address>::new(&env), &user)
        })
        .unwrap();

    assert_eq!(swept.len(), 0);
}

#[test]
fn assert_zero_balances_passes_when_empty() {
    let (env, id) = setup();
    let admin = addr(&env);
    let a = token(&env, &admin);
    let b = token(&env, &admin);

    let tokens = vec![&env, a, b];
    let r = env.as_contract(&id, || sweep::assert_zero_balances(&env, &tokens));

    assert_eq!(r, Ok(()));
}

/// Invariant I1 as a runtime check. This is what catches a sweep list that
/// missed a token, which is exactly the EVM finding class.
#[test]
fn assert_zero_balances_catches_a_residual() {
    let (env, id) = setup();
    let admin = addr(&env);
    let a = token(&env, &admin);
    let b = token(&env, &admin);

    mint(&env, &b, &id, 1);

    let tokens = vec![&env, a, b];
    let r = env.as_contract(&id, || sweep::assert_zero_balances(&env, &tokens));

    assert_eq!(r, Err(CommonError::ResidualBalance));
}

#[test]
fn sweep_then_assert_zero_is_the_intended_pairing() {
    let (env, id) = setup();
    let admin = addr(&env);
    let user = addr(&env);
    let a = token(&env, &admin);
    let b = token(&env, &admin);

    mint(&env, &a, &id, 7);
    mint(&env, &b, &id, 9);

    let tokens = vec![&env, a.clone(), b.clone()];

    env.as_contract(&id, || {
        sweep::sweep_many(&env, &tokens, &user).unwrap();
        assert_eq!(sweep::assert_zero_balances(&env, &tokens), Ok(()));
    });

    assert_eq!(balance(&env, &a, &user), 7);
    assert_eq!(balance(&env, &b, &user), 9);
}
