# Resource budget — measured cost, per step and per entry point

Two measurements, two questions, one harness:

| Suite | Question | Added in |
|---|---|---|
| `tests/budget/tests/step_cost.rs` | what does one *leg* cost, and how many fit? | Phase 6, task 1 |
| `tests/budget/tests/entry_points.rs` | what does one *call* cost, per entry point? | Phase 9, tier 5 |

Regenerate either:

```sh
cargo test -p fort-budget --test step_cost   -- --nocapture
cargo test -p fort-budget --test entry_points -- --nocapture
```

`budget_ceilings_hold` and `*_stay_within_their_ceilings` fail if anything gets more expensive
than what is recorded here, so this document cannot quietly drift from the code.

---

## The headline, up front

**The EVM build's `MAX_STEPS = 30` survives.** Phase 6 was written expecting it not to, and asked
for the resolution to be stated plainly if the real answer came in materially below 30. It did
not: the binding constraint allows roughly **55 steps**.

But the number that matters is not steps. It is **distinct venues**, and that is the finding.

---

## What a step costs

One leg = a registry read, the input transfer, an adapter dispatch, the adapter's own before/after
measurement, and the backend's storage access. Measured through `fort-vault` driving the real
`blend-supply-adapter` against `MockBlendPool` — the deepest real step in the workspace, since a
Blend `submit` touches the pool instance, the user's positions and a reserve entry.

Marginal cost is `resources(n+1) - resources(n)`, which cancels fixed per-transaction overhead.

### Case A — every leg hits the same venue

| legs | instructions | mem_bytes | mem_read_entries | write_entries |
|---|---|---|---|---|
| 1 | 998,918 | 136,993 | 13 | 6 |
| 2 | 1,720,289 | 226,325 | 13 | 6 |
| 3 | 2,441,664 | 315,673 | 13 | 6 |
| 4 | 3,163,043 | 405,037 | 13 | 6 |
| 5 | 3,884,426 | 494,417 | 13 | 6 |
| 6 | 4,605,813 | 583,813 | 13 | 6 |
| **marginal** | **~721,380** | **~89,390** | **0** | **0** |

### Case B — every leg hits a *different* pool through a *different* adapter

| legs | instructions | mem_bytes | mem_read_entries | write_entries |
|---|---|---|---|---|
| 1 | 1,005,276 | 136,993 | 13 | 6 |
| 2 | 1,748,597 | 253,798 | 20 | 9 |
| 3 | 2,577,496 | 389,709 | 27 | 12 |
| 4 | 3,424,413 | 544,726 | 34 | 15 |
| 5 | 4,276,563 | 718,849 | 41 | 18 |
| **marginal** | **~852,150** | **~174,120** | **7** | **3** |

---

## ★ The finding: footprint is charged per *distinct entry*, not per access

Case A's marginal footprint is **zero**. Six legs into one Blend pool touch exactly the same
ledger entries as one leg does — the pool instance, the user's positions, the reserve, the token
balances — and the host counts each entry once no matter how many times it is read.

Case B's marginal footprint is **7 reads and 3 writes**, because each leg brings its own pool,
adapter and registry entry.

So "how many steps fit" is the wrong question. The right one is **how many distinct venues,
tokens and users the transaction touches**. A twenty-step loop against a single pool is nearly
free in footprint terms; a five-step fan-out across five protocols is not.

This is worth stating because the EVM design's `MAX_STEPS` implies footprint scales with step
count, and on Soroban it does not.

---

## Deriving the cap

Limits from RESEARCH.md §2, measured on live testnet:

| Limit | Value | Steps it allows (case B) |
|---|---|---|
| `tx_max_footprint_entries` | 400 | `(400 - 13) / 7` = **55** |
| `tx_max_write_ledger_entries` | 200 | `(200 - 6) / 3` = **64** |
| `tx_max_instructions` | 400,000,000 | `400M / 852,150` = **469** |
| `tx_max_disk_read_entries` | 200 | not binding — `disk_read_entries` measured **0**, live Soroban state is in-memory |

**Footprint entries bind first, at ~55 distinct-venue steps.** CPU is not close to being the
constraint, which confirms what RESEARCH.md §2 predicted before any of this was written.

---

## Three caveats, all load-bearing

**1. The instruction counts are a floor, not a figure.** These contracts are registered natively
in the test host, not as Wasm. The SDK documents that a native test contract misses "all the
costs related to VM instantiation and execution, as well as Wasm reads/rent bumps". Real
on-chain CPU is higher by an amount this harness cannot see. If real Wasm execution is 5× the
native figure, the CPU-derived cap falls from 469 to ~94; at 10× it is ~47. **Still above 30, but
no longer by a comfortable margin.** The step cap is therefore derived from footprint — which is
measured accurately — and CPU is treated as an unresolved risk rather than a passed check.

**2. The harness cannot execute at the cap.** At six distinct venues the *test host's auth
recorder* exhausts its own budget (`auth.rs:1810`, `Error(Budget, ExceededLimit)`). This is a
harness cost with no on-chain counterpart — first hit in Phase 3 — so the sweep stops at five. The
per-leg deltas are already constant by then, which is what makes extrapolation legitimate, but it
means **no test in this repository executes a 30-step strategy**. Proving the cap end to end
needs a testnet run, and that is owed.

**3. A venue's own limits can bind tighter than the chain's.** Blend's mainnet pool reports
`max_positions = 6` (RESEARCH.md §10.1). An iterative supply/borrow leverage loop against one
pool is capped at six legs by Blend itself, long before any figure in this document applies. For
the leverage executor in Phase 7, **6 is the real number**, not 55.

---

## Recorded ceilings

Asserted by `budget_ceilings_hold`. Raising one is a deliberate act with a note here, not
something a refactor does quietly.

| Ceiling | Value | Measured |
|---|---|---|
| `CEILING_READ_ENTRIES_PER_STEP` | 8 | 7 |
| `CEILING_WRITE_ENTRIES_PER_STEP` | 6 | 3 |
| `CEILING_INSTRUCTIONS_PER_STEP` | 2,000,000 | ~852,150 |

The instruction ceiling carries deliberate headroom over the measured figure, because the measured
figure is a floor (caveat 1).

---

## Decision

`MAX_STEPS = 20` for `fort-strategy-executor`.

Not 30, and not 55. The reasoning:

- Footprint allows ~55, so 20 leaves a wide margin for steps that touch more entries than a Blend
  supply does — an Aquarius LP leg names two tokens plus a share token.
- CPU is measured only as a floor, and 20 stays under 30 even if real Wasm execution is 10× the
  native figure.
- Nothing in the test suite executes above ~5 distinct venues, so a cap justified by
  extrapolation should not sit at the extrapolated edge.

This is a cap, not an estimate of what fits. It is raisable once a testnet run measures the real
Wasm cost of a step, which is the outstanding item this document leaves open.

---

# Per-entry-point cost — Phase 9, tier 5

The section above answers "how many legs fit in a call". This one answers "what does each call
cost", which is the question a regression has to be caught by: a change that adds a storage read
to `withdraw` does not move the marginal cost of a *step* at all, and `step_cost.rs` would not
notice it.

Every entry point that moves value, plus three owner paths, measured **once each on a fresh
fixture** — a first-time user, on entries that do not exist yet. That is the expensive direction
for footprint and writes, and the honest one for a ceiling.

`Env::cost_estimate().resources()` reports the last top-level invocation, so each row is one
call: the fixture's wiring and funding are not in it.

## Measured

Footprint = disk reads + memory reads + writes, which is what `tx_max_footprint_entries` (400)
bounds. Fees are the SDK's estimate at its snapshot of mainnet rates — indicative, never
asserted.

| entry point | footprint | reads | writes | write_bytes | instructions | events B | rent bumps | fee (stroops) |
|---|---|---|---|---|---|---|---|---|
| `fort-vault::deposit` (1 leg) | 21 | 14 | 6 | 1,260 | 1,134,767 | 1,628 | 3 | 4,489,170 |
| `fort-vault::deposit` (2 legs) | 30 | 20 | 9 | 2,048 | 2,085,990 | 2,780 | 5 | 5,635,775 |
| `fort-vault::withdraw` | 18 | 13 | 4 | 920 | 1,015,730 | 1,064 | 2 | 3,346,213 |
| `fort-vault::rebalance` | 27 | 19 | 7 | 1,660 | 1,820,840 | 2,008 | 4 | 4,500,821 |
| `fort-swap-router::swap_and_split` | 34 | 22 | 10 | 2,204 | 2,854,196 | 3,048 | 7 | 8,996,969 |
| `fort-strategy-executor::execute_strategy` (3 steps) | 37 | 24 | 11 | 2,380 | 4,346,148 | 5,084 | 8 | 10,143,873 |
| `fort-cross-chain-router::deposit` | 18 | 11 | 6 | 1,312 | 611,873 | 652 | 4 | 19,195,091 |
| `fort-cross-chain-router::bridge_deposit` | 23 | 14 | 8 | 2,212 | 1,212,591 | 1,180 | 5 | 7,307,536 |
| `fort-cross-chain-router::request_withdraw` | 10 | 7 | 3 | 608 | 201,161 | 264 | 2 | 12,933,432 |
| `fort-cross-chain-router::begin_fulfill` | 7 | 5 | 2 | 472 | 144,075 | 168 | 0 | 2,203,661 |
| `fort-cross-chain-router::fulfill_withdraw` | 15 | 9 | 5 | 1,072 | 408,298 | 500 | 2 | 6,384,856 |
| `fort-cross-chain-router::claim_withdraw` | 14 | 8 | 5 | 1,068 | 393,141 | 496 | 1 | 3,342,281 |
| `leverage-executor::open` | 47 | 31 | 14 | 2,956 | 3,910,442 | 4,428 | 8 | 10,157,978 |
| `exit-executor::close` | 43 | 30 | 11 | 2,344 | 3,694,114 | 3,700 | 5 | 6,762,403 |
| `fort-vault::register_protocol` | 8 | 5 | 3 | 416 | 171,788 | 204 | 2 | 6,452,955 |
| `fort-vault::queue_fee_change` | 6 | 4 | 2 | 592 | 141,991 | 428 | 1 | 5,147,573 |
| `fort-vault::pause` | 6 | 4 | 2 | 628 | 127,359 | 128 | 1 | 2,746,129 |

## What the table says

**`leverage-executor::open` is the most expensive call in the protocol, at 47 footprint entries —
about 12% of `tx_max_footprint_entries`.** It is one user call that reaches a flash-loan adapter,
a receiver, a swap adapter, a DEX and a Blend pool, and it touches both assets plus the position
and liability entries of the pool. `close` is a little cheaper because it writes less.

This matters more than its size. A leveraged position that cannot be *closed* is a liquidation
waiting to happen, so `close` is the one entry point whose budget is a safety property rather
than a cost concern. At 43 entries it has an order of magnitude of headroom — but the figure to
watch is not today's, it is what happens when a second conversion venue or a longer swap path is
added to the flash path.

**The cross-chain lifecycle is deliberately cheap per step.** Five separate transactions
(`deposit` → `bridge_deposit`, `request_withdraw` → `begin_fulfill` → `fulfill_withdraw` →
`claim_withdraw`) rather than two expensive ones, and the NM-017 lock costs 2 written entries —
which is the argument for taking it always rather than only when a race looks likely.

**Owner paths cost 2–3 written entries.** `register_protocol` costs one more than the others
because the registry writes the map entry *and* the key list — the coupled pair invariant I11 is
about, visible here as a cost.

## One ceiling has been raised, once

`CCR_DEPOSIT`'s instruction ceiling went from 500,000 to 1,000,000 in **Phase 10**, and the gate is
what forced this paragraph to exist. Findings NM-101 and NM-102 added two recorded destination
fields to `DepositRequest` and a measured balance delta around the escrow transfer; the call went
from 480,782 to 611,873 instructions and from 1,188 to 1,312 write bytes. Footprint and write
*entries* did not move at all.

What the extra ~131k instructions buy: the sender names the destination their funds go to (a keeper
can no longer choose it), and the escrow accumulator records what arrived rather than what was
requested (so the router cannot claim more than it holds). Both are in `audit/findings/pass-1.md`.

## Recorded ceilings

Asserted by `user_entry_points_stay_within_their_ceilings` and its three siblings. Each is the
measurement plus fixed slack: **+2 footprint entries, +2 written entries, instructions rounded up
to the next 500,000**. One extra storage entry or one extra external call trips it; a harmless
reordering does not. The constants are in `tests/budget/tests/entry_points.rs` with the measured
figure beside each.

The instruction ceilings are **regression detectors against the native floor**, not evidence that
a call fits under `tx_max_instructions`. The native harness under-counts CPU (caveat 1 above), so
no ceiling here can prove a network-limit fit; footprint is what that argument rests on, and tier
9 is what settles it against real Wasm.

One thing the numbers do establish without extrapolation: the test host enforces
`InvocationResourceLimits::mainnet()` on every invocation by default, so a call that blew a
per-invocation network limit would panic rather than report a figure. Every row above is inside
those limits for the part of the cost the harness can meter.
