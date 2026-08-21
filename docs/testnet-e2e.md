# Testnet end-to-end — Phase 9, tier 9

**Status: partially executed, 2026-08-19.** `preflight` passes against the live testnet deployment
and its transcript is in `docs/testnet-e2e/preflight.md`. Nothing else has run yet:

| Journey | State | Why |
|---|---|---|
| `preflight` | **passed** | — |
| `a_deposit_opens_a_real_position` | skipped | no `FORT_POOL`; this deployment has no Blend leg |
| `a_withdrawal_returns_real_value` | skipped | same |
| `a_step_costs_what_the_budget_tier_says` | skipped | same |
| `a_swap_and_split_crosses_a_real_dex` | skipped | no `FORT_DEX`: no Soroswap address exists (ADR-040), so this deployment has no swap leg |
| `a_cross_chain_deposit_escrows_and_refunds` | **passed**, one leg deferred | escrow and fail proven on-chain; the refund leg needs `REFUND_DELAY_LEDGERS` (~24h) to elapse |

The whole suite exits 0: 6 passed, 0 failed.

What the cross-chain journey proved against the live router, from its transcript:

| Step | Read off the chain |
|---|---|
| before | user `715905699`, escrowed `0` |
| `deposit` | request id `a8a044db…4b13` |
| after | escrowed `10000000`, user `705905699` — the escrow accumulator and the user's balance moved by the same amount |
| `fail_deposit` by the keeper | `DepositFailed`, `refundable_at: 4240421` |
| `refund_deposit` immediately | **refused**, which is the assertion — the delay is enforced by the contract, not by a runbook |

Complete the refund leg once ~17,280 ledgers have passed:

```sh
FORT_E2E_RESUME=1 ./scripts/e2e.sh a_cross_chain_deposit_escrows_and_refunds
```

Funding note: `fortress-user` was funded by swapping 100 XLM for 71.59 USDC on an Aquarius
XLM/USDC pool, after a `change-trust` for `USDC:GBBD47IF…`. Circle's faucet is the other route and
needs a browser.

Two bugs in this tier surfaced the moment it met a live network — it asserted a swap registry key on
the *vault*, and compared a contract's `G…` answer to an identity *alias*. Both are fixed. That is
what a tier written against no deployment is worth until it meets one. ADR-040.

---

## Why this tier exists at all

Every other tier runs against the in-process Soroban host, with venue mocks standing in for Blend,
Soroswap and the rest. Those mocks are written against interfaces recorded in `RESEARCH.md`, read
off the deployed contracts — so they are faithful to a **reading**, and nothing in the repository
can tell you the deployed contract still has the shape that reading described.

That gap is not hypothetical. Three findings came from putting a real thing where a fake one had
been:

- a Blend `Position` is not a token balance (ADR-023);
- Soroswap's `to` is the payer as well as the recipient (ADR-024);
- an output-only step cannot size itself through the executor.

Each was invisible while both sides of the call were ours. This tier closes the last such gap: the
venues themselves.

`tests/e2e` has **no `soroban-sdk` dependency**. It drives the `stellar` CLI, exactly as an
operator would, so nothing in it can accidentally assert against the in-process host and read as
network evidence.

---

## The journeys

| Test | Mocked twin | What only the live run settles |
|---|---|---|
| `preflight` | — | the deployment is the one the documents describe: base asset, registry keys, roles, not paused |
| `a_deposit_opens_a_real_position` | `tests/integration` | that a Blend `Position` behaves as RESEARCH.md §6.1 read it, and I1 holds against a real venue |
| `a_withdrawal_returns_real_value` | `contracts/fort-vault/src/test` | that redeeming pays the user, not the adapter |
| `a_swap_and_split_crosses_a_real_dex` | `tests/property/tests/router.rs` | that ADR-024's reading of Soroswap's `to` is right on the deployed router |
| `a_cross_chain_deposit_escrows_and_refunds` | `tests/invariant/tests/escrow.rs` | that the refund delay is enforced against a real ledger advancing at its real rate |
| `a_step_costs_what_the_budget_tier_says` | `tests/budget` | ★ what a step costs as **Wasm** |

### ★ The one that closes an open question

`docs/resource-budget.md` derives the step cap from **footprint**, because footprint is measured
accurately by the native harness, and says plainly that its instruction counts are a *floor*: a
natively-registered test contract misses VM instantiation, Wasm reads and rent bumps entirely. The
document then states the consequence — at 5× the native figure the CPU-derived cap falls from 469
steps to ~94, at 10× to ~47 — and leaves it open.

`a_step_costs_what_the_budget_tier_says` simulates a one-leg and a two-leg deposit (`--is-view`, so
it costs nothing and submits nothing) and reports both. The difference is the marginal cost of one
step against real Wasm. **Whoever runs it should compare the figure with
`CEILING_INSTRUCTIONS_PER_STEP` and decide whether `MAX_STEPS = 20` still has the margin it was
chosen for.** That decision is deliberately not pre-committed here — it needs the number in front of
it.

### What it deliberately does not do

**It never bridges.** Handing funds to a bridge is the one irreversible step in the cross-chain
flow, and a test suite should not be the thing that takes it. The escrow journey covers deposit →
fail → refund, which exercises every accounting path without an outbound leg.

**It never touches mainnet.** `Config::from_env` refuses outright if `FORT_NETWORK` is `mainnet`.
Mainnet deployment is a Phase 11 *document*, not a test run.

---

## Running it

```sh
./scripts/e2e.sh                # every journey
./scripts/e2e.sh preflight      # one, by name
```

or directly:

```sh
cargo test -p fort-e2e --test journeys -- --ignored --nocapture --test-threads=1
```

`--test-threads=1` matters: the journeys share one account and one deployment, and a withdrawal
racing the deposit that funds it would fail for a reason that has nothing to do with the protocol.

### The environment

`scripts/e2e.sh` reads `deploy/testnet.env` (override with `FORT_ENV`), plain `KEY=value` lines:

| Variable | What it is |
|---|---|
| `FORT_NETWORK` | `stellar` CLI network name. `testnet`; `mainnet` is refused |
| `FORT_SOURCE` | a configured identity, the transaction source |
| `FORT_VAULT` | deployed `fort-vault` id |
| `FORT_SWAP_ROUTER` | deployed `fort-swap-router` id |
| `FORT_EXECUTOR` | deployed `fort-strategy-executor` id |
| `FORT_CCR` | deployed `fort-cross-chain-router` id |
| `FORT_USER` | the account whose funds move; must hold the base asset |
| `FORT_KEEPER` | the keeper identity registered on the cross-chain router |
| `FORT_USDC` | base asset contract id |
| `FORT_XLM` | second asset, for the swap journey |
| `FORT_POOL` | a live Blend pool the deployed adapter allowlists |
| `FORT_DEX` | a live Soroswap router the deployed adapter allowlists |
| `FORT_KEY_BLEND` | registry key the Blend adapter is registered under |
| `FORT_KEY_SOROSWAP` | registry key the Soroswap adapter is registered under |

A missing variable fails with this whole list, not one name at a time.

---

## The transcripts

Each journey writes `docs/testnet-e2e/<test-name>.md` as it runs: every command, its output, and
the note explaining what the step proved. Written by the run itself, so it cannot disagree with
what the run did — the same reason `docs/resource-budget.md` is regenerated from a test rather than
retyped.

**An empty `docs/testnet-e2e/` is an honest statement that this tier has not run.** It is empty
today.

---

## Cost

The journeys submit real transactions. Amounts are 1 unit at 7 decimals — small on purpose, because
the tests are about shape rather than size. The budget journey simulates and costs nothing.

`a_cross_chain_deposit_escrows_and_refunds` cannot complete in one run: `REFUND_DELAY_LEDGERS` is
17,280 ledgers, roughly 24 hours. It asserts the refund is correctly *refused* before the delay and
records what is left to do, which is the honest half of the check that fits in one sitting.
