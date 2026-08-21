//! The testnet end-to-end tier — Phase 9, tier 9.
//!
//! # What makes this tier different from every other one
//!
//! Every other tier runs against the in-process Soroban host with venue mocks
//! standing in for Blend, Soroswap and the rest. Those mocks are written against
//! the interfaces recorded in `RESEARCH.md`, read from the deployed contracts —
//! so they are faithful to a **reading**. Nothing in this repository can tell
//! you the deployed contract still has the shape that reading described, or that
//! it ever did.
//!
//! This tier can. It has **no `soroban-sdk` dependency at all**: it drives the
//! `stellar` CLI against a live network, exactly as an operator would, so
//! nothing here can accidentally assert against the in-process host and read as
//! network evidence.
//!
//! # Everything is `#[ignore]`, and every failure is loud
//!
//! `cargo test --workspace` must never touch the network — a suite that
//! silently needs connectivity fails for everyone who does not have it, and
//! passes for the wrong reason when a request quietly times out. So:
//!
//! ```text
//! cargo test -p fort-e2e --test journeys -- --ignored --nocapture
//! ```
//!
//! and a missing prerequisite panics with the **entire checklist**
//! ([`Config::from_env`]), not with one variable name at a time. Someone running
//! this for the first time should learn everything they need in one go.
//!
//! A test that skipped quietly when its prerequisites were missing would be
//! worse than no test: it would report green having done nothing, which is the
//! exact failure this tier exists to rule out for everything else.
//!
//! # The transcript
//!
//! Every invocation is recorded — command, stdout, and the assertion it fed —
//! into `docs/testnet-e2e/<test-name>.md` via [`Transcript`]. The phase brief
//! asks for the output to be committed, and a transcript written by the run
//! itself cannot drift from what the run did. Nothing is written unless the
//! tests are actually executed, so an empty directory is an honest statement
//! that this tier has not run.
//!
//! # Honest status
//!
//! **These have never been executed.** They need network access and a
//! deployment that does not exist until Phase 11. They are committed as the
//! executable form of the deployment checklist — the thing Phase 11 runs, and
//! the thing that finally answers the question tier 5 had to leave open: what a
//! step really costs when the contract is Wasm rather than a native test build.

use std::fmt::Write as _;
use std::process::Command;

/// Everything a run needs, read from the environment in one go.
pub struct Config {
    /// `stellar` CLI network name — `testnet`, or a configured alias.
    pub network: String,
    /// A configured identity, used as the transaction source.
    pub source: String,

    pub vault: String,
    pub swap_router: String,
    pub executor: String,
    pub cross_chain_router: String,

    /// The account whose funds the journeys move. Must hold the base asset.
    pub user: String,
    /// The keeper identity, for the cross-chain journey.
    pub keeper: String,

    pub usdc: String,
    pub xlm: String,
    /// A live Blend pool the deployed adapter has allowlisted.
    ///
    /// Optional, because a partial deployment is a legitimate state and the
    /// suite has to be runnable against one. `deploy.sh` skips every Blend leg
    /// when no pool id is configured; a tier that then refuses to start turns a
    /// deployment with working venues into zero exercised journeys. Journeys
    /// that need it call [`Config::require_pool`], which skips loudly.
    pub pool: Option<String>,
    /// A live Soroswap router the deployed adapter has allowlisted.
    ///
    /// Optional for the same reason as [`Config::pool`]: no Soroswap address is
    /// known (ADR-040), so a correct deployment has no swap leg at all.
    pub dex: Option<String>,

    /// The Aquarius router the executor's LP adapter is bound to, if this
    /// deployment has that leg.
    pub aqua: Option<String>,
    /// Registry key the Aquarius adapter is registered under.
    pub key_aqua: String,

    /// Registry keys, as the deployment registered them.
    pub key_blend: String,
    pub key_soroswap: String,
}

/// Every variable this tier reads, with what it is for. Printed as one block on
/// the first missing one.
const CHECKLIST: &str = "\
FORT_NETWORK        stellar CLI network name (use `testnet`, never `mainnet`)
FORT_SOURCE         a configured stellar identity, the transaction source
FORT_VAULT          deployed fort-vault contract id
FORT_SWAP_ROUTER    deployed fort-swap-router contract id
FORT_EXECUTOR       deployed fort-strategy-executor contract id
FORT_CCR            deployed fort-cross-chain-router contract id
FORT_USER           account holding the base asset; its funds are what move
FORT_KEEPER         the keeper identity registered on the cross-chain router
FORT_USDC           base asset contract id
FORT_XLM            second asset contract id, for the swap journey
FORT_POOL           a live Blend pool the deployed adapter allowlists (optional;
                    without it the two Blend journeys skip and the rest still run)
FORT_DEX            a live Soroswap router the deployed adapter allowlists (optional)
FORT_AQUA_ROUTER    the Aquarius router the executor's LP adapter uses (optional)
FORT_KEY_BLEND      registry key the Blend adapter is registered under
FORT_KEY_SOROSWAP   registry key the Soroswap adapter is registered under";

fn require(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| {
        panic!(
            "{name} is not set.\n\n\
             The Phase 9 tier-9 suite runs against a live deployment and needs all of:\n\n\
             {CHECKLIST}\n\n\
             Run it with:\n  \
             cargo test -p fort-e2e --test journeys -- --ignored --nocapture\n"
        )
    })
}

/// Turns a CLI identity alias into the address the chain will answer with.
///
/// `deploy/testnet.env` names identities the way `deploy.sh` does — as aliases in
/// the local `stellar keys` store — because that is what signs a transaction. A
/// contract, asked who its keeper is, answers with a `G…`. Comparing the two
/// directly compares an alias to an address and fails on a deployment that is
/// perfectly correct, which is exactly what it did the first time this tier was
/// pointed at a live network.
///
/// Anything already in address form is returned untouched, so a config that
/// names raw addresses keeps working.
fn resolve_identity(name: &str) -> String {
    if name.starts_with('G') || name.starts_with('C') {
        return name.to_string();
    }
    let out = Command::new("stellar")
        .args(["keys", "address", name])
        .output()
        .unwrap_or_else(|e| panic!("could not run `stellar keys address {name}`: {e}"));
    assert!(
        out.status.success(),
        "`stellar keys address {name}` failed: {}",
        String::from_utf8_lossy(&out.stderr).trim()
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

impl Config {
    /// Reads the whole checklist. Panics with all of it on the first gap.
    pub fn from_env() -> Self {
        let network = require("FORT_NETWORK");
        assert_ne!(
            network, "mainnet",
            "this tier moves real value and is for testnet only. \
             Deploying and exercising on mainnet is a Phase 11 document, not a test run."
        );

        Self {
            network,
            source: require("FORT_SOURCE"),
            vault: require("FORT_VAULT"),
            swap_router: require("FORT_SWAP_ROUTER"),
            executor: require("FORT_EXECUTOR"),
            cross_chain_router: require("FORT_CCR"),
            user: resolve_identity(&require("FORT_USER")),
            keeper: resolve_identity(&require("FORT_KEEPER")),
            usdc: require("FORT_USDC"),
            xlm: require("FORT_XLM"),
            pool: std::env::var("FORT_POOL").ok().filter(|v| !v.is_empty()),
            dex: std::env::var("FORT_DEX").ok().filter(|v| !v.is_empty()),
            aqua: std::env::var("FORT_AQUA_ROUTER")
                .ok()
                .filter(|v| !v.is_empty()),
            key_aqua: std::env::var("FORT_KEY_AQUA").unwrap_or_else(|_| "aqua".into()),
            key_blend: require("FORT_KEY_BLEND"),
            key_soroswap: require("FORT_KEY_SOROSWAP"),
        }
    }

    /// The Blend pool, or `None` when this deployment has no Blend leg.
    ///
    /// A journey that needs it prints why it is not running and returns. That is
    /// deliberately not a failure: the deployment is not broken, it is partial,
    /// and the manifest says so. A journey that silently passed without touching
    /// a venue would be worse than either.
    pub fn require_dex(&self, journey: &str) -> Option<String> {
        match &self.dex {
            Some(d) => Some(d.clone()),
            None => {
                eprintln!(
                    "\nSKIP {journey}: FORT_DEX is not set, so this deployment has no swap leg.\n\
                     No Soroswap address is known — ADR-040.\n"
                );
                None
            }
        }
    }

    pub fn require_pool(&self, journey: &str) -> Option<String> {
        match &self.pool {
            Some(p) => Some(p.clone()),
            None => {
                eprintln!(
                    "\nSKIP {journey}: FORT_POOL is not set, so this deployment has no Blend leg.\n\
                     The Blend journeys cannot run; every other journey still does.\n"
                );
                None
            }
        }
    }
}

/// A live-network run: the CLI, plus the transcript it writes.
pub struct Run {
    pub cfg: Config,
    transcript: Transcript,
}

impl Run {
    /// Starts a run named after the test, so the transcript file is findable
    /// from the failure message.
    pub fn start(test_name: &'static str) -> Self {
        Self {
            cfg: Config::from_env(),
            transcript: Transcript::new(test_name),
        }
    }

    /// One `stellar contract invoke`, recorded.
    ///
    /// A read-only call is simulated by the CLI and costs nothing; a call that
    /// mutates state is submitted and **spends real testnet funds**, which is
    /// why every journey below uses the smallest amount that still exercises
    /// the path.
    pub fn invoke(&mut self, contract: &str, args: &[&str]) -> String {
        let mut cmd = Command::new("stellar");
        cmd.args([
            "contract",
            "invoke",
            "--id",
            contract,
            "--network",
            &self.cfg.network,
            "--source",
            &self.cfg.source,
            "--",
        ])
        .args(args);

        let printable = format!(
            "stellar contract invoke --id {contract} --network {} --source {} -- {}",
            self.cfg.network,
            self.cfg.source,
            args.join(" ")
        );

        let out = cmd
            .output()
            .unwrap_or_else(|e| panic!("could not run the `stellar` CLI: {e}. Is it on PATH?"));

        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        self.transcript.record(&printable, &stdout, &stderr);

        assert!(
            out.status.success(),
            "{printable}\nfailed\n--- stderr ---\n{stderr}\n--- stdout ---\n{stdout}"
        );
        stdout
    }

    /// A note in the transcript that is not a command — what a step proved, or
    /// a figure derived from two reads.
    pub fn note(&mut self, text: &str) {
        self.transcript.note(text);
        std::println!("{text}");
    }

    /// Writes the transcript. Call at the end of a journey; a panic before it
    /// leaves the partial transcript on disk, which is what you want when
    /// something failed halfway.
    pub fn finish(self) {
        self.transcript.write();
    }

    /// A token balance, as an integer.
    pub fn balance(&mut self, token: &str, of: &str) -> i128 {
        let raw = self.invoke(token, &["balance", "--id", of]);
        parse_int(&raw).unwrap_or_else(|| panic!("could not read a balance out of {raw:?}"))
    }

    /// The supply leg of a Blend position, which is **not** a token balance
    /// (ADR-023) and has to be read from the pool.
    /// Only reachable from a journey that already passed `require_pool`, so an
    /// absent pool here is a programming error rather than a configuration one.
    pub fn blend_supply(&mut self, who: &str, asset: &str) -> i128 {
        let pool =
            self.cfg.pool.clone().expect(
                "blend_supply called without FORT_POOL — guard the journey with require_pool",
            );
        let raw = self.invoke(&pool, &["get_positions", "--address", who]);
        parse_field(&raw, asset).unwrap_or(0)
    }
}

/// Pulls the first integer out of a CLI response, tolerating the quoting the
/// CLI uses for `i128`.
///
/// Parsed by hand rather than by pulling `serde_json` into a workspace whose
/// dependency set is gated by `cargo-deny` — for a handful of reads that are
/// each one number.
pub fn parse_int(raw: &str) -> Option<i128> {
    let cleaned: String = raw
        .trim()
        .trim_matches('"')
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '-')
        .collect();
    cleaned.parse().ok()
}

/// Pulls `"<key>": <number>` out of a JSON-ish CLI response.
pub fn parse_field(raw: &str, key: &str) -> Option<i128> {
    let needle = format!("\"{key}\":");
    let at = raw.find(&needle)? + needle.len();
    parse_int(raw[at..].trim_start())
}

/// The record of a run, written to `docs/testnet-e2e/<test>.md`.
///
/// The phase brief asks for output committed to `docs/`. A transcript the run
/// writes itself cannot disagree with what the run did — which is the same
/// reason `docs/resource-budget.md` is regenerated from a test rather than
/// retyped.
pub struct Transcript {
    test: &'static str,
    body: String,
}

impl Transcript {
    pub fn new(test: &'static str) -> Self {
        let mut body = String::new();
        let _ = writeln!(body, "# testnet e2e — `{test}`\n");
        let _ = writeln!(
            body,
            "Written by `tests/e2e` on the run itself. Regenerate with:\n\n\
             ```sh\n\
             cargo test -p fort-e2e --test journeys {test} -- --ignored --nocapture\n\
             ```\n"
        );
        Self { test, body }
    }

    pub fn record(&mut self, command: &str, stdout: &str, stderr: &str) {
        let _ = writeln!(self.body, "```console\n$ {command}");
        if !stdout.is_empty() {
            let _ = writeln!(self.body, "{stdout}");
        }
        if !stderr.is_empty() {
            let _ = writeln!(self.body, "[stderr] {stderr}");
        }
        let _ = writeln!(self.body, "```\n");
    }

    pub fn note(&mut self, text: &str) {
        let _ = writeln!(self.body, "> {text}\n");
    }

    /// Writes the file, creating `docs/testnet-e2e/` if needed.
    pub fn write(&self) {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs/testnet-e2e")
            .canonicalize()
            .unwrap_or_else(|_| {
                let p =
                    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/testnet-e2e");
                std::fs::create_dir_all(&p).expect("could not create docs/testnet-e2e");
                p
            });
        let path = dir.join(format!("{}.md", self.test));
        std::fs::write(&path, &self.body)
            .unwrap_or_else(|e| panic!("could not write {}: {e}", path.display()));
        std::println!("transcript written to {}", path.display());
    }
}
