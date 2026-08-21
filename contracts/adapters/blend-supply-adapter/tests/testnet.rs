//! Live-network checks against a real Blend pool. **`#[ignore]` by default.**
//!
//! Everything else in this crate runs against `MockBlendPool`, which is faithful
//! to the interface read in RESEARCH.md §6.1 — but faithful to a *reading*. A
//! mock cannot tell us the deployed contract still has the shape that reading
//! described. These two tests can, and they are the only tests here that touch
//! the network.
//!
//! ```text
//! cargo test -p blend-supply-adapter --test testnet -- --ignored --nocapture
//! ```
//!
//! # Two tiers, deliberately separated
//!
//! 1. [`the_live_pool_still_matches_research`] needs **only** the `stellar` CLI
//!    and network access. It re-derives RESEARCH.md §10.1 from the live contract:
//!    USDC is a reserve, `max_positions` is 6. Anyone can run it today.
//! 2. [`a_deposit_reaches_a_real_blend_position`] needs **our contracts
//!    deployed** and a funded account holding USDC. It is the end-to-end proof
//!    that `test::blend` asserts against a mock.
//!
//! # Honest status
//!
//! These have not been executed. Running them needs network access and, for the
//! second, a deployment that does not exist yet — so they are committed as the
//! executable form of the deployment checklist, not as passing evidence. Each
//! fails loudly and specifically when its prerequisites are missing, rather than
//! skipping quietly and reading as green.

use std::process::Command;

/// Mainnet pool from RESEARCH.md §10.1, confirmed Blend v2.
const DEFAULT_POOL: &str = "CAJJZSGMMM3PD7N33TAPHGBUGTB43OC73HVIK2L2G6BNGGGYOSSYBXBD";
/// USDC on Stellar mainnet, RESEARCH.md §5 / §10.1.
const DEFAULT_USDC: &str = "CCW67TSZV3SSS2HXMBQ5JFGCKJNXKZM7UQUWUZPUTHXSTZLEO7SJMI75";

/// Reads a required env var, failing with the whole checklist rather than one
/// name at a time. Someone running this for the first time should learn
/// everything they need in one go.
fn require(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| {
        panic!(
            "{name} is not set.\n\n\
             Live-network tests need:\n  \
             FORT_NETWORK   stellar CLI network name (the default pool below is MAINNET)\n  \
             FORT_SOURCE    a configured stellar identity, used to simulate reads\n  \
             FORT_POOL      Blend pool id            [default {DEFAULT_POOL}]\n  \
             FORT_USDC      USDC contract id         [default {DEFAULT_USDC}]\n\n\
             and, for the deposit test only:\n  \
             FORT_VAULT     deployed fort-vault id\n  \
             FORT_PROTOCOL  registry key the Blend adapter is registered under\n  \
             FORT_USER      account holding USDC, whose position will be opened\n"
        )
    })
}

fn optional(name: &str, default: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| default.to_string())
}

/// One `stellar contract invoke`. Returns stdout on success.
///
/// The CLI simulates read-only calls, so the first test costs nothing and
/// changes nothing on-chain.
fn invoke(contract: &str, args: &[&str]) -> String {
    let network = require("FORT_NETWORK");
    let source = require("FORT_SOURCE");

    let mut cmd = Command::new("stellar");
    cmd.args([
        "contract",
        "invoke",
        "--id",
        contract,
        "--network",
        &network,
        "--source",
        &source,
        "--",
    ])
    .args(args);

    let out = cmd
        .output()
        .unwrap_or_else(|e| panic!("could not run the `stellar` CLI: {e}. Is it on PATH?"));

    if !out.status.success() {
        panic!(
            "stellar contract invoke {contract} {args:?} failed\n\
             --- stderr ---\n{}\n--- stdout ---\n{}",
            String::from_utf8_lossy(&out.stderr),
            String::from_utf8_lossy(&out.stdout),
        );
    }
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// Re-derives RESEARCH.md §10.1 from the deployed contract.
///
/// Both assertions are load-bearing elsewhere: the adapter assumes USDC is a
/// reserve it can supply, and `max_positions = 6` is the hard cap on strategy
/// depth that Phase 6's step derivation and Phase 7's leverage analysis both
/// rest on. If either changes, a document went stale and something downstream is
/// now wrong.
#[test]
#[ignore = "needs network access and the stellar CLI"]
fn the_live_pool_still_matches_research() {
    let pool = optional("FORT_POOL", DEFAULT_POOL);
    let usdc = optional("FORT_USDC", DEFAULT_USDC);

    let reserves = invoke(&pool, &["get_reserve_list"]);
    assert!(
        reserves.contains(&usdc),
        "USDC ({usdc}) is no longer a reserve of pool {pool}.\n\
         The adapter supplies USDC; RESEARCH.md §10.1 says it is reserve index 1.\n\
         got: {reserves}"
    );

    let config = invoke(&pool, &["get_config"]);
    assert!(
        config.contains("\"max_positions\":6") || config.contains("\"max_positions\": 6"),
        "max_positions is no longer 6 for pool {pool}.\n\
         That number caps leverage-loop depth independently of the transaction\n\
         resource limits (RESEARCH.md §2), and Phase 6/7 both depend on it.\n\
         got: {config}"
    );
}

/// The end-to-end deposit `test::blend` asserts against a mock, run for real.
///
/// Deliberately routed through the **vault**, not straight into the adapter:
/// what is being proven is that the whole path — `ValueKind::Position`, the
/// skipped balance check, `authorize_as_current_contract`, the position credited
/// to the user rather than the adapter — holds against the deployed pool and not
/// only against our reading of it.
#[test]
#[ignore = "needs deployed contracts and a funded account holding USDC"]
fn a_deposit_reaches_a_real_blend_position() {
    let pool = optional("FORT_POOL", DEFAULT_POOL);
    let usdc = optional("FORT_USDC", DEFAULT_USDC);
    let vault = require("FORT_VAULT");
    let protocol = require("FORT_PROTOCOL");
    let user = require("FORT_USER");

    // 7 decimals (RESEARCH.md §10.1), so this is 1 USDC. Small on purpose: the
    // test is about shape, and it spends real funds.
    let amount: i64 = 10_000_000;

    let before = position(&pool, &user, &usdc);

    // `output_kind` is the field this whole path turns on. Declared as a
    // position, so the vault must skip the balance-delta check it would apply to
    // any token-yielding venue — see ADR-023.
    let entries = format!(
        r#"[{{"protocol":"{protocol}","amount":"{amount}","output_kind":"Position",
             "token_out":"{usdc}","min_out":"1","params":{{"BlendSupply":{{"pool":"{pool}"}}}}}}]"#
    );
    // Far-future deadline; this test is not about deadlines.
    let deadline = u64::MAX.to_string();

    invoke(
        &vault,
        &[
            "deposit",
            "--user",
            &user,
            "--entries",
            &entries,
            "--deadline",
            &deadline,
        ],
    );

    let after = position(&pool, &user, &usdc);
    assert!(
        after > before,
        "the user's Blend position did not grow: {before} -> {after}"
    );

    // The value is in the venue, credited to the user. Nothing was issued to a
    // wallet, which is the fact the vault used to be unable to express.
    let wallet = invoke(&usdc, &["balance", "--id", &user]);
    println!("position {before} -> {after}; user USDC balance now {wallet}");
}

fn position(pool: &str, user: &str, usdc: &str) -> i128 {
    let raw = invoke(pool, &["get_positions", "--address", user]);
    // `get_positions` returns `{"supply":{"<asset>":"<amount>"},…}`. Parsed by
    // hand rather than by pulling serde_json into a workspace whose dependency
    // set is gated by cargo-deny for a single test.
    let needle = format!("\"{usdc}\":");
    match raw.find(&needle) {
        None => 0,
        Some(at) => raw[at + needle.len()..]
            .trim_start()
            .trim_start_matches('"')
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect::<String>()
            .parse()
            .unwrap_or_else(|e| panic!("could not parse a supply amount out of {raw}: {e}")),
    }
}
