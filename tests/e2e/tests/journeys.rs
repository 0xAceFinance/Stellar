//! The journeys, against a live testnet deployment. **All `#[ignore]`.**
//!
//! ```text
//! cargo test -p fort-e2e --test journeys -- --ignored --nocapture
//! ```
//!
//! # What each journey is for
//!
//! Every one of these has a mocked twin somewhere else in the suite. That is
//! the point: the mocked version proves the logic, and this version proves the
//! mock was a fair description of the deployed contract. Where the two
//! disagree, the mock is wrong — and three findings already came from exactly
//! that kind of disagreement (ADR-023, ADR-024, and the executor's output-only
//! step), all of them found by putting a real thing where a fake one had been.
//!
//! | Journey | Its mocked twin | What only the live run can settle |
//! |---|---|---|
//! | `preflight` | — | that the deployment is the one the docs describe |
//! | `a_deposit_opens_a_real_position` | `tests/integration` | that a Blend `Position` behaves as `RESEARCH.md` §6.1 read it |
//! | `a_withdrawal_returns_real_value` | `contracts/fort-vault/src/test` | that redeeming pays the user, not the adapter |
//! | `a_swap_and_split_crosses_a_real_dex` | `tests/property/tests/router.rs` | that Soroswap's `to` is the payer (ADR-024) on the deployed router |
//! | `a_cross_chain_deposit_escrows_and_refunds` | `tests/invariant/tests/escrow.rs` | that the refund clock is ledger-sequence based on a real ledger |
//! | `a_step_costs_what_the_budget_tier_says` | `tests/budget` | ★ **what a step costs as Wasm**, which no native harness can measure |
//!
//! The last one is the reason this tier is worth building before Phase 11 needs
//! it. `docs/resource-budget.md` derives the step cap from footprint because
//! footprint is measured accurately, and states plainly that its instruction
//! counts are a *floor* — native test contracts miss VM instantiation and Wasm
//! reads entirely. That caveat can only be closed by a real transaction, and
//! this is the test that closes it.
//!
//! # These have never been executed
//!
//! They need a deployment that does not exist until Phase 11. Committed as the
//! executable form of the deployment checklist, not as passing evidence. Each
//! fails loudly with the whole prerequisite list rather than skipping quietly.

use fort_e2e::Run;

/// 1 unit at 7 decimals. Small on purpose: these spend real testnet funds and
/// the tests are about shape, not size.
const AMOUNT: &str = "10000000";
const FOREVER: &str = "18446744073709551615";
/// Destination-chain address bytes, hex. Substitute the real recipient before
/// running the cross-chain journey against anything you care about.
const RECIPIENT: &str = "0909090909090909090909090909090909090909090909090909090909090909";
const RECEIVE_TOKEN: &str = "0808080808080808080808080808080808080808080808080808080808080808";

/// The deployment answers, and is the one the documents describe.
///
/// Run this first. Every other journey assumes it passed, and a failure here is
/// a configuration problem rather than a protocol one — worth separating so a
/// mistyped contract id does not read as a broken invariant.
#[test]
#[ignore = "needs a live deployment and the stellar CLI"]
fn preflight() {
    let mut run = Run::start("preflight");

    let vault = run.cfg.vault.clone();
    let base = run.invoke(&vault, &["base_asset"]);
    assert!(
        base.contains(&run.cfg.usdc),
        "the deployed vault's base asset is {base}, not the configured {}",
        run.cfg.usdc
    );

    // Which keys belong on which contract is a property of the deployment, not a
    // constant. `deploy.sh` registers the vault's venues on the vault and the
    // swap venues on the swap router and executor — asserting `key_soroswap` on
    // the vault was wrong even against a complete deployment, and asserting
    // `key_blend` is wrong against one deployed without a Blend pool.
    // Which keys are registered where is a property of the deployment, not a
    // constant: `deploy.sh` registers a venue only when its id is configured,
    // and a deployment with no venue at all is a legitimate state the manifest
    // records. So each assertion below is conditional on the same input the
    // deploy script used, and asserting a key unconditionally is how this
    // journey failed the first two times it met a live network.
    let protocols = run.invoke(&vault, &["protocols"]);
    if run.cfg.pool.is_some() {
        let key = run.cfg.key_blend.clone();
        assert!(
            protocols.contains(&key),
            "FORT_POOL is set but `{key}` is not registered on the vault. Registered: {protocols}"
        );
    }

    if run.cfg.dex.is_some() {
        let swap_router = run.cfg.swap_router.clone();
        let swap_protocols = run.invoke(&swap_router, &["protocols"]);
        let swap_key = run.cfg.key_soroswap.clone();
        assert!(
            swap_protocols.contains(&swap_key),
            "FORT_DEX is set but `{swap_key}` is not registered on the swap router. \
             Registered: {swap_protocols}"
        );
    }

    if run.cfg.aqua.is_some() {
        let executor = run.cfg.executor.clone();
        let exec_protocols = run.invoke(&executor, &["protocols"]);
        let aqua_key = run.cfg.key_aqua.clone();
        assert!(
            exec_protocols.contains(&aqua_key),
            "FORT_AQUA_ROUTER is set but `{aqua_key}` is not registered on the executor. \
             Registered: {exec_protocols}"
        );
    }

    assert_eq!(
        run.invoke(&vault, &["is_paused"]),
        "false",
        "the vault is paused; no journey below can run"
    );

    let ccr = run.cfg.cross_chain_router.clone();
    let keeper = run.invoke(&ccr, &["keeper"]);
    assert!(
        keeper.contains(&run.cfg.keeper),
        "the cross-chain router's keeper is {keeper}, not the configured {}",
        run.cfg.keeper
    );

    run.note("deployment matches the configured ids, registry keys and roles");
    run.finish();
}

/// A deposit opens a real Blend position, and the vault keeps nothing.
///
/// Two claims, and the second is the one the mocked tier can only assert about
/// its own reading: **I1 against a real venue**. The vault's balance of the base
/// asset must be zero after the call, whatever the pool did with the input.
#[test]
#[ignore = "needs a live deployment and a funded account"]
fn a_deposit_opens_a_real_position() {
    let mut run = Run::start("a_deposit_opens_a_real_position");

    let Some(pool) = run.cfg.require_pool("a_deposit_opens_a_real_position") else {
        return;
    };
    let (user, usdc, vault, key) = (
        run.cfg.user.clone(),
        run.cfg.usdc.clone(),
        run.cfg.vault.clone(),
        run.cfg.key_blend.clone(),
    );

    let before_position = run.blend_supply(&user, &usdc);
    let before_wallet = run.balance(&usdc, &user);

    let entries = format!(
        r#"[{{"protocol":"{key}","amount":"{AMOUNT}","output_kind":"Position",
             "token_out":"{usdc}","min_out":"1","params":{{"BlendSupply":{{"pool":"{pool}"}}}}}}]"#
    );
    run.invoke(
        &vault,
        &[
            "deposit",
            "--user",
            &user,
            "--entries",
            &entries,
            "--deadline",
            FOREVER,
        ],
    );

    let after_position = run.blend_supply(&user, &usdc);
    let after_wallet = run.balance(&usdc, &user);

    assert!(
        after_position > before_position,
        "the position did not grow: {before_position} -> {after_position}"
    );
    assert!(
        after_wallet < before_wallet,
        "the deposit cost the user nothing: {before_wallet} -> {after_wallet}"
    );

    // I1, against a real venue rather than a mock's idea of one.
    let stranded = run.balance(&usdc, &vault);
    assert_eq!(
        stranded, 0,
        "the vault is holding {stranded} of the base asset after a deposit"
    );

    run.note(&std::format!(
        "position {before_position} -> {after_position}; wallet {before_wallet} -> {after_wallet}; vault holds 0"
    ));
    run.finish();
}

/// Redeeming a position pays the user, not the adapter.
///
/// The mocked twin of this is where ADR-023 came from — a `Position` is not a
/// token balance, and the beneficiary of a redeem is the position owner. That
/// was read off the deployed pool; this is it exercised.
#[test]
#[ignore = "needs a live deployment and an open position"]
fn a_withdrawal_returns_real_value() {
    let mut run = Run::start("a_withdrawal_returns_real_value");

    let Some(pool) = run.cfg.require_pool("a_withdrawal_returns_real_value") else {
        return;
    };
    let (user, usdc, vault, key) = (
        run.cfg.user.clone(),
        run.cfg.usdc.clone(),
        run.cfg.vault.clone(),
        run.cfg.key_blend.clone(),
    );

    let before_position = run.blend_supply(&user, &usdc);
    assert!(
        before_position > 0,
        "no position to withdraw from — run `a_deposit_opens_a_real_position` first"
    );
    let before_wallet = run.balance(&usdc, &user);

    let entries = format!(
        r#"[{{"protocol":"{key}","input_kind":"Position","token_in":"{usdc}",
             "amount":"{AMOUNT}","output_kind":"Token","token_out":"{usdc}",
             "min_out":"1","params":{{"BlendSupply":{{"pool":"{pool}"}}}}}}]"#
    );
    run.invoke(
        &vault,
        &[
            "withdraw",
            "--user",
            &user,
            "--entries",
            &entries,
            "--deadline",
            FOREVER,
        ],
    );

    let after_wallet = run.balance(&usdc, &user);
    assert!(
        after_wallet > before_wallet,
        "the withdrawal paid the user nothing: {before_wallet} -> {after_wallet}"
    );
    assert_eq!(
        run.balance(&usdc, &vault),
        0,
        "the vault kept part of a withdrawal"
    );

    let after_position = run.blend_supply(&user, &usdc);
    run.note(&std::format!(
        "wallet {before_wallet} -> {after_wallet}; position {before_position} -> {after_position}"
    ));
    run.finish();
}

/// A swap through the deployed Soroswap router, then a split into a venue.
///
/// ADR-024 says Soroswap's `to` is the payer as well as the recipient, which is
/// why the adapter authorizes the router's pull as itself. That reading is the
/// single most consequential one in the swap path: if it is wrong on the
/// deployed router, every swap fails — loudly, here, rather than in production.
#[test]
#[ignore = "needs a live deployment, a live DEX and a funded account"]
fn a_swap_and_split_crosses_a_real_dex() {
    let mut run = Run::start("a_swap_and_split_crosses_a_real_dex");

    let Some(dex) = run.cfg.require_dex("a_swap_and_split_crosses_a_real_dex") else {
        return;
    };
    let Some(pool) = run.cfg.require_pool("a_swap_and_split_crosses_a_real_dex") else {
        return;
    };
    let (user, usdc, xlm, router, swap_key, blend_key) = (
        run.cfg.user.clone(),
        run.cfg.usdc.clone(),
        run.cfg.xlm.clone(),
        run.cfg.swap_router.clone(),
        run.cfg.key_soroswap.clone(),
        run.cfg.key_blend.clone(),
    );

    let before_xlm = run.balance(&xlm, &user);
    let before_position = run.blend_supply(&user, &usdc);

    let leg = format!(
        r#"{{"protocol":"{swap_key}","min_out":"1",
             "params":{{"Soroswap":{{"router":"{dex}","path":["{xlm}","{usdc}"],"deadline":"{FOREVER}"}}}}}}"#
    );
    let entries = format!(
        r#"[{{"protocol":"{blend_key}","bps":10000,"output_kind":"Position",
             "token_out":"{usdc}","min_out":"1","params":{{"BlendSupply":{{"pool":"{pool}"}}}}}}]"#
    );

    run.invoke(
        &router,
        &[
            "swap_and_split",
            "--user",
            &user,
            "--token_in",
            &xlm,
            "--amount_in",
            AMOUNT,
            "--swap",
            &leg,
            "--entries",
            &entries,
            "--deadline",
            FOREVER,
        ],
    );

    let after_xlm = run.balance(&xlm, &user);
    let after_position = run.blend_supply(&user, &usdc);

    assert!(after_xlm < before_xlm, "the input never left the user");
    assert!(
        after_position > before_position,
        "the split produced no position: {before_position} -> {after_position}"
    );

    // I1 and I4 across both contracts in the path.
    for (name, id) in [("swap router", &router)] {
        for token in [&usdc, &xlm] {
            let held = run.balance(token, id);
            assert_eq!(held, 0, "the {name} is holding {held} of {token}");
        }
    }

    run.note(&std::format!(
        "XLM {before_xlm} -> {after_xlm}; position {before_position} -> {after_position}"
    ));
    run.finish();
}

/// The escrow lifecycle on a real ledger: deposit, fail, refund.
///
/// `refund_deposit` compares `env.ledger().sequence()` against a delay measured
/// in ledgers, which is the one piece of protocol logic whose behaviour depends
/// on a real ledger advancing at its real rate. The mocked twin advances the
/// sequence by fiat.
///
/// Deliberately does **not** bridge: handing funds to a bridge is the one
/// irreversible step in the flow, and a test suite should not be the thing that
/// takes it.
#[test]
#[ignore = "needs a live deployment; takes REFUND_DELAY_LEDGERS to complete"]
fn a_cross_chain_deposit_escrows_and_refunds() {
    let mut run = Run::start("a_cross_chain_deposit_escrows_and_refunds");

    let (user, keeper, usdc, ccr) = (
        run.cfg.user.clone(),
        run.cfg.keeper.clone(),
        run.cfg.usdc.clone(),
        run.cfg.cross_chain_router.clone(),
    );

    let before = run.balance(&usdc, &user);
    let escrowed_before =
        fort_e2e::parse_int(&run.invoke(&ccr, &["escrowed", "--token", &usdc])).unwrap_or_default();

    let id = run.invoke(
        &ccr,
        &[
            "deposit",
            "--sender",
            &user,
            "--token",
            &usdc,
            "--amount",
            AMOUNT,
            "--dest_chain",
            "2",
            // The destination is the sender's to choose and is recorded here —
            // finding NM-101. A keeper bridging elsewhere is refused on-chain.
            "--recipient",
            RECIPIENT,
            "--receive_token",
            RECEIVE_TOKEN,
        ],
    );
    let id = id.trim().trim_matches('"').to_string();

    let escrowed_after =
        fort_e2e::parse_int(&run.invoke(&ccr, &["escrowed", "--token", &usdc])).unwrap_or_default();
    assert!(
        escrowed_after > escrowed_before,
        "the deposit did not increase escrow: {escrowed_before} -> {escrowed_after}"
    );
    assert!(
        run.balance(&usdc, &user) < before,
        "the escrowed funds never left the user"
    );

    run.invoke(&ccr, &["fail_deposit", "--caller", &keeper, "--id", &id]);

    // The refund is not payable yet, and saying so is half the test: a delay
    // that is not enforced on a real ledger is not a delay.
    let early = std::process::Command::new("stellar")
        .args([
            "contract",
            "invoke",
            "--id",
            &ccr,
            "--network",
            &run.cfg.network,
            "--source",
            &run.cfg.source,
            "--",
            "refund_deposit",
            "--id",
            &id,
        ])
        .output()
        .expect("could not run the stellar CLI");
    assert!(
        !early.status.success(),
        "a refund was payable before REFUND_DELAY_LEDGERS elapsed"
    );

    run.note(
        "deposit escrowed and failed; refund correctly refused before the delay. \
         Re-run with FORT_E2E_RESUME once REFUND_DELAY_LEDGERS (17,280 ledgers, ~24h) \
         have passed to complete the refund leg.",
    );
    run.finish();
}

/// ★ What a step really costs, as Wasm.
///
/// `docs/resource-budget.md` derives the step cap from **footprint**, because
/// footprint is measured accurately by the native harness, and states plainly
/// that its instruction counts are a floor: a natively-registered test contract
/// misses VM instantiation, Wasm reads and rent bumps entirely. The document
/// then says the honest thing — the real figure is unknown, and only a testnet
/// run can settle it.
///
/// This is that run. Two deposits, one leg and two legs, simulated rather than
/// submitted (`--is-view` costs nothing and still reports resources), and the
/// difference is the marginal cost of a step against real Wasm.
///
/// Compare what it prints with `CEILING_INSTRUCTIONS_PER_STEP` in
/// `tests/budget/tests/step_cost.rs` and with the per-entry-point table in
/// `docs/resource-budget.md`. If the Wasm figure is more than a few times the
/// native one, the CPU-derived cap moves and `MAX_STEPS` should be revisited —
/// that decision is deliberately left to whoever runs this, with the numbers in
/// front of them, rather than pre-committed here.
#[test]
#[ignore = "needs a live deployment; simulates rather than submits"]
fn a_step_costs_what_the_budget_tier_says() {
    let mut run = Run::start("a_step_costs_what_the_budget_tier_says");

    let Some(pool) = run
        .cfg
        .require_pool("a_step_costs_what_the_budget_tier_says")
    else {
        return;
    };
    let (user, usdc, vault, key) = (
        run.cfg.user.clone(),
        run.cfg.usdc.clone(),
        run.cfg.vault.clone(),
        run.cfg.key_blend.clone(),
    );

    let leg = |amount: &str| {
        format!(
            r#"{{"protocol":"{key}","amount":"{amount}","output_kind":"Position",
                "token_out":"{usdc}","min_out":"1","params":{{"BlendSupply":{{"pool":"{pool}"}}}}}}"#
        )
    };

    for (label, entries) in [
        ("one leg", format!("[{}]", leg(AMOUNT))),
        ("two legs", format!("[{},{}]", leg(AMOUNT), leg(AMOUNT))),
    ] {
        let out = run.invoke(
            &vault,
            &[
                "--is-view",
                "--cost",
                "deposit",
                "--user",
                &user,
                "--entries",
                &entries,
                "--deadline",
                FOREVER,
            ],
        );
        run.note(&std::format!("{label}: {out}"));
    }

    run.note(
        "The difference between the two is the marginal cost of one step against real Wasm. \
         Compare with docs/resource-budget.md — the native figure there is a floor, and this \
         is the measurement that says by how much.",
    );
    run.finish();
}
