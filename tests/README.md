# Workspace-level tests

Cross-contract tests that do not belong to any single crate. Per-contract unit tests
live next to their contract in `contracts/<name>/src/test/`.

## What is real and what is mocked, in every tier

**No FORTRESS contract is ever mocked.** Every leg of every test — unit tier included —
runs through a real adapter:

| Venue class | Real adapter under test | Venue mock behind it |
|---|---|---|
| share-issuing vault | `sep56-vault-adapter` | `MockSep56Vault` |
| position venue | `blend-supply-adapter` | `MockBlendPool` |
| collateral and debt | `blend-strategy-adapter` | `MockBlendPool` |
| swap | `soroswap-adapter` | `MockSoroswapRouter` |

The mocks stand in only for venues that are not ours to deploy in a test, and each one
is written against the interface recorded in `RESEARCH.md` from the deployed contract.
Each mock's module header names the respects in which it is faithful **and** the
respects in which it is not.

The rule exists because a stand-in adapter agrees with the contract calling it by
construction. Three findings came from replacing one with the real thing: a Blend
`Position` is not a token balance (ADR-023), Soroswap's `to` is the payer as well as
the recipient (ADR-024), and an output-only step cannot size itself through the
executor (`fort-strategy-executor/src/test/steps.rs`). All three were invisible while
both sides of the call were fakes.

### The two exceptions

Both are attackers rather than stand-ins.

`fort_testkit::hostile_adapter` — an adapter that **misreports its own work**. A real
adapter measures what it did by a balance or position delta and reports what it
measured, so no configuration of one makes its report disagree with reality. That
disagreement is exactly what the callers' delta checks (ADR-007) exist to catch, so it
has to be reachable. Its four behaviours are the four things a real adapter is trusted
not to do, and every call site says which trust it is breaking and why a real adapter
cannot get there.

A venue that under-delivers, pays nothing or fails outright is **not** a case for it —
those are venue-mock knobs (`rate_bps`, `set_failing`) with a real adapter in front.

`fort_testkit::hostile_token` (Phase 9 tier 8) — a token that **fails a transfer, fails
the second one, moves nothing while returning cleanly, or lies about a balance**. The
real Stellar Asset Contract can do none of those, which is exactly why it is the right
default everywhere else and useless here: FORTRESS routes assets it did not issue, so
the issuer is a third party in every value flow and the assumptions made about it
("`transfer` can fail", "a balance is re-read, not assumed") need something hostile to
be tested against. Its `truth()` reports the real ledger, so an assertion about where
value ended up is never read through a balance the attacker controls.

| Directory | Tier | Added in |
|---|---|---|
| `integration/` | cross-contract flows: vault→adapter→pool, swap-router→vault, executor→adapters, full user journeys | Phase 4 onward |
| `auth/` | every user-facing entry point under **real** authorization: required tree shape, per-signature necessity, third-party substitution, and role gating | Phase 9 tier 3 |
| `storage/` | TTL policy conformance across every persistent entry of every contract, and what archival costs now that protocol 23 restores automatically | Phase 9 tier 4 |
| `property/` | generated input — amounts, splits, BPS distributions, step plans, registry operation sequences — asserting I1, I4, I8, I11 and I12 as properties, with shrinking | Phase 9 tier 6 |
| `invariant/` | LCG sweeps (`math.rs`, `flows.rs`) and the mutation harness (`mutants.rs`) | Phase 9 |
| `invariant/tests/stateful.rs` | random operations by random actors against one long-lived deployment: I1/I4, value conservation, I11 and a live pause probe after **every** step | Phase 9 tier 7 |
| `invariant/tests/escrow.rs` | the cross-chain router's accounting walked as a state machine — balance == escrowed + pending, each recomputed from the request records | Phase 9 tier 7 |
| `adversarial/` | written from the attacker's seat: a hostile token, an unallowlisted venue, a griefing keeper, an outsider and a stolen owner key. Every test ends on balances, not on an error | Phase 9 tier 8 |
| `budget/` | marginal cost of one leg, and the `MAX_STEPS` cap derived from it | Phase 6 |
| `budget/tests/entry_points.rs` | per-entry-point cost against committed ceilings; a regression fails the build | Phase 9 tier 5 |
| `e2e/` | the same journeys against a **live testnet deployment**, driven through the `stellar` CLI. All `#[ignore]`; see `docs/testnet-e2e.md` | Phase 9 tier 9 |

Empty until there is behaviour to test. Adding a harness before there is anything to
run through it produces tests that assert the harness works.

## Where the Phase 4 cross-contract tests actually live

Two of these landed inside crates rather than here, for reasons worth recording:

| Test | Location | Why not `integration/` |
|---|---|---|
| vault → blend-supply-adapter → pool | `contracts/fort-vault/src/test/blend.rs` | needs `crate::WithdrawEntry` and the vault's own `Fixture`; a separate crate would have to make both public to test them |
| every other vault/router/executor test | `contracts/<name>/src/test/` | the unit tier now drives real adapters too, for the reason above; this tier is what proves several *contracts* agree, not one contract and its adapter |
| live Blend pool, `#[ignore]` | `contracts/adapters/blend-supply-adapter/tests/testnet.rs` | a cargo integration-test target has to sit under a package; the workspace root is virtual |

Run the live ones explicitly:

```sh
cargo test -p blend-supply-adapter --test testnet -- --ignored --nocapture
```

They fail with the full env-var checklist when prerequisites are missing, rather than
skipping quietly — a network test that silently passes when it never ran is worse than
no test.
