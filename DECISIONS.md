# DECISIONS.md — architectural decision log

Every divergence from the EVM FORTRESS design, with its rationale. Append-only; supersede rather
than edit.

Status values: `Accepted`, `Proposed`, `Superseded by ADR-N`.

---

## ADR-001 — Seven adapters split by function, not by venue

**Status:** Accepted (2026-08-08)

**Context.** The EVM build has eight adapters. Stellar's protocol set does not map one-to-one, and
one venue (Blend) covers what Morpho, Compound V3 and the flash-loan path cover on Base.

**Decision.** Seven adapter crates split by *function*: `soroswap-adapter`, `blend-supply-adapter`,
`blend-strategy-adapter`, `blend-flashloan-adapter`, vault adapter (see ADR-008), `aqua-lp-adapter`,
`bridge-adapter`.

**Rationale.** Blend's three surfaces have genuinely different auth trees and blast radii. Supplying
to earn yield, borrowing against collateral, and receiving a flash-loan callback are not the same
risk. Collapsing them into one crate would put the flash-loan callback — the only inbound entry
point in the whole adapter set — in the same contract as plain deposits.

**Consequence.** Three crates share a Blend client. Common code lives in `fort-common`, not
duplicated.

---

## ADR-002 — One adapter trait, with a declared capability record

**Status:** Accepted (2026-08-08)

**Context.** The EVM design has `IFortProtocol`, `IFortProtocolEx` and an ERC-4626 fast path. Three
dispatch paths.

**Decision.** A single `FortAdapter` trait with one `execute()`. Each adapter additionally exposes
`caps() -> AdapterCaps { auth_class, actions, version }`.

**Rationale.** Soroban has no vault standard in production, so the fast path has nothing to be fast
about. One path is one thing to audit. The capability record exists because the backends split into
two authorization shapes (ADR-003) and the caller must be able to reason about that without reading
each adapter's source.

**Consequence.** One extra storage read per dispatch. Adding an adapter with a new action extends a
shared enum.

---

## ADR-003 — Two authorization classes, uniform external interface

**Status:** Accepted (2026-08-08)

**Context.** Verified backend interfaces divide cleanly:

- *DirectReceiver* — actor and receiver are separate parameters. Blend `submit(from, spender, to)`,
  Soroswap `swap_exact_tokens_for_tokens(..., to, ...)`.
- *ActorOnly* — no receiver parameter; the actor both pays and receives. Aquarius `deposit(user, …)`,
  Allbridge `swap_and_bridge(sender, …)`, DeFindex `deposit(…, from, …)`.

**Decision.** The user signs once and the adapter does everything. `auth_class` is not a dispatch
switch; it is a declared property meaning "does this require a sweep on the way out". DirectReceiver
adapters pass `to`/`receiver = beneficiary`. ActorOnly adapters act as themselves, then transfer the
output to the beneficiary. Both present an identical external interface.

**Rationale.** The caller should not need to know a backend's authorization shape. Uniformity is
what makes the vault and executor simple.

**Consequence.** I1 and I4 become load-bearing for ActorOnly adapters — the sweep is not
housekeeping, it is what preserves direct delivery.

---

## ADR-004 — Blend `from` is always the end user

**Status:** Accepted (2026-08-08)

**Context.** Blend's `submit(from, spender, to, requests)` uses `from` to decide *whose position*
the collateral and debt belong to. ADR-003 says the adapter does everything, which invites making
the adapter `from`.

**Decision.** For all three Blend adapters: `from = user`, `spender = adapter`, `to = beneficiary`.

**Rationale.** An adapter as `from` would pool every user's collateral inside one contract. One
user's borrow could then liquidate another user's deposit. That is custody, and it breaks I1
(statelessness) and I2 (direct delivery) outright. FORTRESS is non-custodial by definition.

**Consequence.** One additional user authorization entry in the tree, covered by the same root
signature. The adapter still performs every call.

---

## ADR-005 — Adapter parameters carry shape, never magnitude

**Status:** Accepted (2026-08-08)

**Context.** The first draft of `AdapterParams` carried `BlendStrategy { requests: Vec<Request> }`.
Blend's `Request` struct contains `amount: i128`, so caller-supplied parameters would have set the
amount passed to an external protocol.

**Decision.** No raw `i128` appears anywhere in `AdapterParams`. Amounts are described by
`AmountSource { FromInput, Bps(u32), Full }` and computed by the adapter from the protocol-supplied
`amount`.

**Rationale.** Invariant I6 — caller-supplied data cannot inflate amounts — was violated in the type
signature itself. Encoding it in the type makes the violation unrepresentable rather than something
a reviewer must catch.

---

## ADR-006 — Closed typed enum for parameters, not opaque `Bytes`

**Status:** Accepted (2026-08-08)

**Context.** The EVM design passes protocol-specific parameters as `bytes data` because the ABI
requires it. The port prompt carries that forward as a `data: Bytes` escape hatch.

**Decision.** A shared `#[contracttype] enum AdapterParams` with one variant per adapter.

**Rationale.** Soroban validates `#[contracttype]` values at the XDR host boundary. There is no
decode step, therefore no panic path, therefore no "fallible decode of caller-supplied bytes"
finding class — a class the port prompt's own audit checklist singles out.

**Consequence, accepted.** Adding an eighth adapter changes the shared enum, so the vault and
executor must be upgraded alongside it. This is a direct argument for the upgrade timelock in
`fort-common` being built before any adapter ships.

---

## ADR-007 — External call results are verified by balance delta

**Status:** Accepted (2026-08-08)

**Decision.** Every adapter snapshots the relevant balance before the backend call and computes the
delta after. The backend's declared return value is a hint, never truth.

**Rationale.** Carries forward a FORTRESS standing rule and the EVM audit's NM-014 lesson. Also
guards the case where a backend's own accounting disagrees with the tokens actually moved.

**Consequence.** Extra balance reads count against `tx_max_disk_read_entries` = 200. Measured in the
Phase 6 budget benchmark.

---

## ADR-008 — Vault adapter targets DeFindex, not SEP-56

**Status:** Superseded by ADR-021 (2026-08-08)

Withdrawn before approval. Its premise — that no live SEP-56 deployment exists — was
false. Upshift's Stellar vaults implement SEP-56 exactly and hold $25.1M. See RESEARCH.md
§11.2 and ADR-021.

Original text follows for the record.

**Context.** SEP-56 (Draft v0.1.2) defines a tokenized vault interface with a `receiver` parameter,
which would make a vault adapter Class A. Phase 0-lite found **no live SEP-56 deployment**. The only
live vault protocol is DeFindex, whose interface is its own:

```rust
fn deposit(env, amounts_desired: Vec<i128>, amounts_min: Vec<i128>, from: Address, invest: bool) -> …;
fn withdraw(env, withdraw_shares: i128, min_amounts_out: Vec<i128>, from: Address) -> …;
```

No `receiver`, and multi-asset rather than ERC-4626's single asset.

**Decision proposed.** Rename `sep56-vault-adapter` to `defindex-vault-adapter`, reclassify as
Class B, sweep shares to the beneficiary, and handle `Vec<i128>` amounts.

**Rationale.** FORTRESS routes real deposits. An adapter with no live counterparty routes nothing.
SEP-56 is still a Draft and its shape may move.

**Consequence.** The class split becomes four Class A (soroswap, three Blend) and three Class B
(aqua-lp, defindex-vault, bridge). Revisit if SEP-56 reaches production adoption.

---

## ADR-009 — Pendle-class adapters deferred, not dropped

**Status:** Accepted (2026-08-08)

**Context.** The port prompt instructs that if no Pendle equivalent exists, the Pendle adapters are
out of scope. Equivalents do exist: Sidereal (mainnet since 2026-07-11, unaudited and immutable) and
Spield (testnet, PT/YT over Blend yield).

**Decision.** Defer. Do not drop, and do not build.

**Rationale.** The prompt's condition was absence. The actual condition is immaturity. An unaudited,
immutable mainnet contract is not something to route user deposits into.

**Trigger to revisit.** Sidereal completes an audit, or Spield reaches mainnet.

---

## ADR-010 — Aquarius adapter keys its allowlist on `pool_index`, not pool address

**Status:** Superseded by ADR-014 (2026-08-08)

Superseded the same day it was written. `pool_index` alone is not a unique pool identifier — see
ADR-014. The sorted-tokens requirement and the argument against an address allowlist both survive;
only the key is wrong.

---

## ADR-011 — Bridge nonce is protocol-derived

**Status:** Accepted (2026-08-08)

**Context.** Allbridge's `swap_and_bridge` takes `nonce: U256` from the caller.

**Decision.** The bridge adapter derives the nonce from the sender, a per-sender counter and a
network discriminator. Caller-supplied nonces are rejected.

**Rationale.** A caller-controlled nonce is a replay and id-collision surface. This is the EVM
audit's NM-004 / NM-010 class, and the port prompt explicitly requires a collision-free id derived
this way.

---

## ADR-012 — Temporary storage only for intra-transaction state

**Status:** Accepted (2026-08-08)

**Context.** Soroban temporary entries are *"gone forever when their TTL expires"* and cannot be
restored. `min_temporary_ttl` is 720 ledgers, about one hour.

**Decision.** Temporary storage is used only for the flash-loan commitment guard, written and read
within a single transaction and deleted before the call returns. Everything a user owns uses
persistent storage with TTL extension on every touch.

**Rationale.** An unrestorable entry holding anything user-owned is a fund-loss bug waiting for a
quiet week.

---

## ADR-013 — Adapters built before the vault

**Status:** Accepted (2026-08-08)

**Context.** The port prompt orders Phase 3 (vault) before Phase 4 (adapters).

**Decision.** Build `fort-interfaces`, `fort-testkit` and the seven adapters first, against mocks.
The vault follows.

**Rationale.** Adapters depend on `fort-interfaces` and part of `fort-common`, but not on the vault.
The backend interfaces are the part of this port carrying the most unknowns, so they should be
proven first. Deferring the vault costs nothing; deferring the adapters would mean designing the
vault's dispatch against unverified assumptions.

**Consequence.** Phase order becomes 0-lite, 1, 2-lite, 4, then 3, 5, 6, 7, 8.

---

## ADR-014 — Aquarius allowlist keys on `(sorted_tokens, pool_index)`, not `pool_index` alone

**Status:** Accepted (2026-08-08). Supersedes ADR-010.

**Context.** ADR-010 assumed `pool_index: BytesN<32>` uniquely identifies an Aquarius pool. Live
data from the Aquarius backend API disproves it. The same index appears against different token
pairs:

```text
b2e02fcf…b7f0  CA6PUJLB…  constant_product  [native, USDC]
b2e02fcf…b7f0  CD2O2B6P…  constant_product  [native, Solv BTC]

24f9c991…71f3  CBBMQBNH…  concentrated      [native, USDC]
24f9c991…71f3  CBV6LZAB…  concentrated      [USDC, sUSD]
```

`pool_index` is a pool *configuration* hash — type, fee tier, parameters — not a pool identity. It
disambiguates pools *within* one token pair, which is precisely why every router function takes
`tokens` **and** `pool_index` together.

**Decision.** The allowlist key is the pair `(sorted_tokens, pool_index)`, stored as a hash of the
concatenation. Tokens are sorted by contract address before hashing and before every router call.

**Rationale.** Allowlisting `b2e02fcf…` alone would have permitted the native/Solv BTC pool the
moment anyone allowlisted native/USDC — both are constant-product pools sharing one configuration
hash. That is a silent scope escalation on an allowlist whose whole job is preventing scope
escalation. Invariant I5 defeated by a key choice.

**Consequence.** A regression test must assert that allowlisting one token pair does not permit a
different pair carrying the same `pool_index`. The unsorted-tokens rejection test stays.

**Lesson.** ADR-010 was derived from a documented type signature and was wrong. The error was only
visible in live data. Read the interface, then read what is actually deployed through it.

---

## ADR-015 — Swap routing is not Soroswap-only

**Status:** Proposed (2026-08-08) — needs a decision before Phase 4

**Context.** ADR-001 assigned all swap routing to `soroswap-adapter` via the Soroswap Aggregator.
Measured TVL says that covers a minority of Stellar liquidity:

| Venue | TVL | In Soroswap Aggregator? |
|---|---:|---|
| Aquarius | $46.2M | yes (`Protocol::Aqua`) |
| Stellar DEX (classic) | $13.5M | **no** |
| Stellar AMM (classic) | $7.7M | **no** |
| Sushi Stellar (v3) | $6.0M | **no** |
| Soroswap | $1.2M | yes |
| Phoenix | $0.06M | yes |

The aggregator's `Protocol` enum is closed: `Soroswap = 0, Phoenix = 1, Aqua = 2, Comet = 3`. Sushi
v3 and the classic DEX are unreachable through it. **LumAgg** is reported to route Soroswap,
Aquarius, Phoenix, Sushi v3, Comet *and* the classic DEX, which would close the gap — unverified,
no contract ID found.

**Options.**
- **15a.** Keep Soroswap Aggregator only. Simplest; forfeits roughly a third of visible liquidity.
- **15b.** Add a second swap adapter behind the same `Action::Swap`, selected by `AdapterParams`.
  Costs one crate and a shared-enum variant.
- **15c.** Target LumAgg instead, if it verifies. One adapter, widest coverage, but a younger and
  less proven counterparty than Soroswap's aggregator.

**Recommendation.** Defer the choice until LumAgg is verified. If it holds up, 15c. If not, 15b with
a direct Sushi v3 adapter, since Sushi alone is 5× Soroswap's TVL.

---

## ADR-016 — Upshift and Templar deferred pending contract IDs

**Status:** Accepted (2026-08-08)

**Context.** Two venues surfaced that are material by TVL but not yet integrable.

- **Upshift** — $25.1M on Stellar, "Onchain Capital Allocator", curated by Gami Labs (also $25.1M,
  the same capital). First non-EVM deployment; the full Upshift vault standard ported to Soroban.
  Its own vaults route into Blend, Aquarius, SushiSwap and Templar. Two audits published. **No
  contract addresses published** — the announcement says they are "expected over the coming weeks".
- **Templar Protocol** — $9.7M lending on Stellar, multi-chain. Audits exist but are for the NEAR
  contracts, not the Soroban ones.

**Decision.** Defer both. Do not scaffold crates for them.

**Rationale.** An adapter cannot be written, let alone allowlisted, against a contract whose ID is
unknown. Templar additionally has no audit covering the code we would actually be calling.

**Trigger to revisit.** Upshift publishes Soroban contract addresses; Templar publishes a Soroban
audit. Upshift is the higher priority of the two — it is the third-largest non-RWA venue on the
network and is itself a vault standard, which is exactly what `defindex-vault-adapter` generalises
over.

---

## ADR-017 — One owner-gated primitive per contract entry point

**Status:** Accepted (2026-08-08). Discovered while implementing Phase 2.

**Context.** Soroban permits `require_auth` for a given address **at most once per
invocation frame**. A second call in the same frame fails with
`Error(Auth, ExistingValue)` — "frame is already authorized". This surfaced when twenty
`fort-common` tests drove several admin operations inside one synthetic frame and all
twenty trapped identically.

Every owner-gated primitive in `fort-common` calls `owner.require_auth()` internally:
`propose_owner`, `accept_owner`, `cancel_proposal`, `pause`, `unpause`, `queue`,
`cancel`, `set_delay`, `allow`, `revoke`, `revoke_target`, `execute_upgrade`, `migrate`.

**Decision.** A contract entry point calls **at most one** owner-gated `fort-common`
primitive. Entry points that need to do several admin things expose several entry points,
or the composite operation is queued through the timelock as a single action.

**Rationale.** Two alternatives were rejected:

- *Strip `require_auth` from the primitives and have callers authorize once.* This makes
  every primitive unguarded by default, which is precisely the "someone forgot the check
  on adapter number six" failure mode the shared substrate exists to prevent. A primitive
  that is only safe when used correctly is not a security primitive.
- *Track frame-level authorization state in `fort-common`.* The host does not expose
  whether the current frame already authorized an address, so this would mean maintaining
  a shadow copy of host state. Shadow state that disagrees with the host is a worse bug
  than the one being solved.

Keeping auth inside each primitive and constraining composition puts the cost on the
caller's structure, where it is visible, rather than on the primitive's safety.

**Consequence.** Contract entry points stay small and single-purpose, which is the shape
we wanted anyway. Tests that drive sequences of admin operations must run each in its own
frame; `fort-common`'s test harness provides `frame()` for exactly this, with the reason
documented at the call site.

**Watch for.** An entry point that calls, say, `pause()` and then `allowlist::revoke()` in
one transaction will trap at runtime, not at compile time. The Phase 10 audit checklist
gains an item: *no entry point invokes more than one owner-gated primitive*.

---

## ADR-018 — Fee and upgrade share one timelock slot

**Status:** Accepted (2026-08-08)

**Context.** `fort_common::timelock` holds exactly one queued action. Both the deposit-fee
change and the WASM upgrade route through it, so an operator cannot have both pending
simultaneously.

**Decision.** Accept the constraint rather than namespace the timelock per action kind.

**Rationale.** Anyone watching this contract has one question — "what is queued?" — and
one place to look for the answer. Multiple concurrent pending actions would mean an
observer has to enumerate action kinds to be sure they have seen everything, and missing
one is exactly the failure the timelock exists to prevent.

The cost is operational, not safety: cancel one to queue the other. An owner who needs an
emergency upgrade while a fee change is pending cancels the fee change first, which is
one extra transaction and leaves an event trail.

**Consequence.** The fee action hash is domain-separated with `fort-vault:set_fee_bps:` so
a queued upgrade can never be consumed through the fee path or the reverse. Both are
tested.

---

## ADR-019 — Vault mirrors `fort-common` error codes rather than wrapping them

**Status:** Accepted (2026-08-08)

**Context.** A Soroban contract returns exactly one error type, but the vault's failures
come from two places: its own logic and the `fort-common` primitives underneath. The first
implementation collapsed every common failure into one opaque variant.

**Decision.** `VaultError` mirrors the `CommonError` variants the vault can surface, using
**identical numeric codes**. A `From<CommonError>` impl maps each one, and a test asserts
the numbers agree.

**Rationale.** Collapsing gave twenty distinct conditions a single identity — an
integrator seeing that code would learn nothing about what went wrong. Mirroring means
`Error(Contract, #20)` is "paused" no matter which layer raised it, so a caller learns one
code per condition rather than one per layer.

**Consequence.** Duplication between two enums, guarded by
`test::access::common_error_codes_are_mirrored_exactly`, which fails on drift. Every
contract built on `fort-common` will need the same treatment; the reserved code ranges in
`fort_common::error` are what keep it collision-free.

---

## ADR-020 — `MAX_ENTRIES` is bounded by footprint, not CPU

**Status:** Accepted (2026-08-08), provisional pending Phase 6

**Context.** The EVM design caps a multi-entry call at 30. Phase 0 predicted the Soroban
limit would bite well before that. Measured, with mock adapters:

```text
entries=1  cpu=1_219_259
entries=2  cpu=1_948_233
entries=4  cpu=3_437_842
entries=6  cpu=4_957_100
```

Linear at roughly 750k instructions per entry over a ~470k base. Against
`tx_max_instructions` of 400,000,000 that permits about 530 entries. **CPU is not the
constraint.**

**Decision.** `MAX_ENTRIES = 10`, justified by footprint rather than compute.

**Rationale.** `tx_max_footprint_entries` is 400 and `tx_max_disk_read_entries` is 200
(RESEARCH.md §2). Each vault entry costs a registry read, two balance reads and a
transfer, plus whatever the adapter's backend touches — a Blend `submit` alone reaches the
pool instance, the user's positions, and one reserve entry per asset. At an estimated
10–15 footprint entries per leg, 400 permits roughly 26. Ten leaves substantial headroom
for the deepest backend measured so far.

While making this measurement, `dispatch` was found to re-read the registry entry the
caller had already resolved. Fixed: it now takes a resolved `ProtocolInfo`, removing one
persistent read per entry.

**Not yet verified.** The figures above use mock adapters. The real per-leg footprint
depends on the backend, and Phase 6's committed budget benchmark replaces this number with
one derived from real adapters against real pools.

**Testing note.** The suite cannot execute a live call at exactly the cap: under
`mock_all_auths_allowing_non_root_auth` the test host records the whole auth tree and its
recorder exhausts its own budget around eight entries. That is a harness cost with no
on-chain counterpart. Rejection above the cap is tested directly; execution is tested at
six.

---

## ADR-021 — Vault adapter targets SEP-56 and is Class A

**Status:** Accepted (2026-08-08). Supersedes ADR-008.

**Context.** ADR-008 proposed targeting DeFindex because Phase 0-lite found no live SEP-56
deployment. That finding was wrong. Upshift's Stellar vaults — `earnUSDC` at
`CCL3WITWFFXIHV2I52ECV5DPIEOFSTU3PBPR53ILPLF2IP5KHECXRUTY`, `earnXLM` at
`CC6TRAPQD3NK7THUKWPV5SL2JHKQGNXZVB6S6MVYFSLRWAKEFUWZKZ7J` — are OpenZeppelin
`FungibleVault` instances implementing SEP-56 signature for signature, holding $25.1M:

```rust
fn deposit(env, assets: i128, receiver: Address, from: Address, operator: Address) -> i128;
fn redeem(env, shares: i128, receiver: Address, owner: Address, operator: Address) -> i128;
```

**Decision.** The vault adapter is `sep56-vault-adapter`, **Class A (DirectReceiver)**, and
targets the SEP-56 interface rather than any single protocol.

**Rationale.** `receiver` is a parameter, so output reaches the user with no sweep — I2
comes free, as it does for Blend and Soroswap. And targeting the *interface* rather than a
protocol means one adapter serves every SEP-56 vault: Upshift today, any other
OpenZeppelin-based vault later, with no new crate and no shared-enum change.

**Consequence.** The class split becomes **five Class A** (soroswap, sushi, three Blend,
sep56-vault — six with sushi) and **two Class B** (aqua-lp, bridge). DeFindex is now
optional: a second, Class B, multi-asset vault adapter if its $19.4M is wanted, or nothing.
It is not on the critical path.

**Lesson, same as ADR-014.** The verdict was derived from documentation and search, and was
wrong. Reading the deployed contract is what settled it.

---

## ADR-022 — A second swap adapter for Sushi v3

**Status:** Accepted (2026-08-08), **implemented 2026-08-11**. Resolves ADR-015 as option 15b.

**Built as decided, with two additions the source read settled.** The adapter carries no pool
address: the factory is allowlisted by address and entry point, and the pool comes from
`get_pool(token_a, token_b, fee)`, so there is no address a caller can substitute. And `hints:
OracleHints` — the one argument whose semantics were unknown — is read from the pool's own
`get_oracle_hints()` rather than invented, which removes both a guess and an attack surface.
`sqrt_price_limit_x96` is taken from params as a *bound* rather than hardcoding Uniswap's
`MIN_SQRT_RATIO` / `MAX_SQRT_RATIO`, which are unverified against this port; `min_out` by balance
delta is what actually protects the trade.

**Context.** Soroswap Aggregator's `Protocol` enum is still closed at
`{Soroswap, Phoenix, Aqua, Comet}` — re-checked, unchanged. Sushi v3 ($6.0M) and the
classic Stellar DEX ($13.5M) are unreachable through it. LumAgg would cover both but has no
published repository or contract IDs, so there is nothing to integrate against.

**Decision.** Add `sushi-adapter` as a second adapter behind `Action::Swap`, selected by
`AdapterParams`. Eight adapters, not seven.

**Rationale.** Sushi alone is five times Soroswap's own TVL, its contracts are live and
introspectable, and pool identity is clean — `get_pool(token_a, token_b, fee)` is a genuine
identity, unlike Aquarius's configuration hash (ADR-014). LumAgg stays on the watch list;
if it matures it can replace both swap adapters rather than sit beside them.

**Two design consequences the adapter must handle.**

1. **Sushi's `swap` has no `min_out` and no `deadline`.** Slippage is expressed as
   `sqrt_price_limit_x96`, the Uniswap v3 way. The adapter derives that bound *and*
   enforces `min_out` by its own balance delta, because the pool will not. A `deadline`
   check comes from `fort_common::deadline`, not from the venue.
2. **`recipient` is a parameter**, so the adapter is Class A and needs no sweep for its
   primary output.

**Consequence.** `AdapterParams` gains a `Sushi(SushiParams)` variant carrying
`{ token_a, token_b, fee, sqrt_price_limit_x96 }`. The classic Stellar DEX ($13.5M) remains
unreachable by any adapter; that is an accepted gap, recorded rather than closed.

**Also noted.** Sushi runs a flash executor at the factory plus pool-level
`flash_begin`/`flash_end` — a second flash-loan venue alongside Blend. Not examined, not in
scope, worth knowing when Phase 7 starts.

---

## ADR-023 — `ValueKind`: not every backend yields a transferable token

**Status:** Accepted (2026-08-08). Amends ADR-007.

**Context.** ADR-007 says a caller must verify an adapter's work by its own measurement
rather than the backend's word, and the vault implemented that as one uniform rule: declare
`token_out` per entry, snapshot the beneficiary's balance before the call, require the delta
to reach `min_out` after. That rule is correct for every venue that issues something — a
swap output, vault shares, LP tokens.

Building `blend-supply-adapter` against that vault is what exposed the assumption. **A Blend
supply produces no token.** Positions are internal accounting read through
`get_positions(address) -> Positions { supply: Map<Address, i128> }`; there are no bTokens in
the user's wallet. The vault's balance delta on a supply leg is therefore always zero, and
`TokenClient::balance` on the "output" is reading a quantity unrelated to what the leg did.

Two failures, not one, and the second is the dangerous one:

1. **Supply.** The leg fails a check it can never pass with any positive `min_out` — and
   with `min_out == 0` it *passes* while verifying nothing at all.
2. **Withdraw.** `WithdrawEntry.token_in` was assumed to be a transferable position token,
   so `withdraw` transferred it from the user to the adapter before dispatch. Against Blend
   `token_in` is the *denomination asset* — the user's spendable USDC. The vault would have
   handed over the user's own balance having redeemed nothing.

The adapter worked around (1) internally by measuring the position delta and reporting
`token_out = token_in`, which reads as "the input came back". That is a misleading report
papering over a caller-side defect, and it left the adapter unwired from the vault.

**Decision.** `fort-interfaces` gains `ValueKind { Token, Position, None }`. `Outcome` gains
a `kind` field. Every vault entry declares the form of each side it routes:
`DepositEntry.output_kind`, `WithdrawEntry.input_kind` / `output_kind`,
`RebalanceEntry.from_input_kind` / `to_output_kind`.

The vault then:

- **transfers an input only when it is a `Token`.** A position input moves nothing; the
  backend debits the position under the user's own authorization.
- **measures a `Token` output by balance delta**, exactly as before. Unchanged behaviour for
  every venue that was already working.
- **skips the balance read entirely for a `Position` output** and enforces `min_out` against
  the adapter's reported delta. Two ledger entries stay off the footprint budget as a side
  effect (ADR-020).
- **rejects the leg when the adapter's reported `kind` differs from the declared one**
  (`OutputKindMismatch`). This is what stops an adapter answering `Position` to opt itself
  out of measurement.
- **requires `min_out > 0` on a position leg** (`PositionRequiresMinOut`).
- **rejects `None` at its own entry points** (`UnsupportedEntryKind`). The variant exists for
  executors — a repay produces nothing — but a vault leg that produces nothing has taken a
  fee for no delivery.
- **pins the rebalance redeem leg to `Token`**, not caller-declared: leg 2 spends its
  proceeds, so they must arrive as spendable base asset.

**The honest part.** A position output is weaker than a token output and the design does not
pretend otherwise. The vault cannot re-derive a Blend position; it is trusting the adapter's
before/after measurement. Three things carry that leg instead: the adapter must measure the
venue itself rather than trust its return value (ADR-007), `min_out` must be positive so the
bound comes from the *caller*, and the adapter had to be admitted by the owner-gated
registry. `test::kind::a_lying_position_adapter_is_not_caught_by_the_vault` states the limit
as a passing test so it cannot quietly stop being true.

`Dispatched` carries `output_kind` for the same reason: a measured `amount_out` and an
asserted one are different numbers, and an incident timeline that cannot tell them apart is
worse than one that admits the difference.

**Consequence.** `blend-supply-adapter` is wired into the vault end to end — prompt Phase 4
task 5, previously blocked on exactly this (`test::blend`, five tests against the real
adapter and a faithful pool mock). Every future adapter declares its form rather than being
forced through a token-shaped hole: Blend strategy, Aquarius LP, and the bridge's outbound
leg all have sides that are not tokens.

**Cost.** A breaking change to `Outcome` and to all three vault entry types. Taken now, with
one adapter written, rather than after seven more were built against the wrong shape.

**Lesson.** The vault's design was validated against mocks that all issued tokens, because
the mock was written from the same assumption as the vault. Building one real adapter against
a real venue's interface is what found it.

---

## ADR-024 — Soroswap is Class B, and the adapter calls the router directly

**Status:** Accepted (2026-08-08). Corrects ADR-003's class split and RESEARCH.md §6.2.

**Context.** §6.2 recorded that Soroswap's aggregator has a "native `to` receiver" and concluded
that invariant I2 came free. Reading the call chain to the bottom shows otherwise. In
`soroswap/core`'s router:

```rust
to.require_auth();
TokenClient::new(&e, &path.get(0).unwrap()).transfer(&to, &pair, &amounts.get(0).unwrap());
```

**`to` is the payer as well as the recipient.** There is no separate payer parameter anywhere in
aggregator → protocol adapter → router. An adapter that passed `to = beneficiary`, as a Class A
reading implies, would ask the router to pull the input from a user who is not holding it — the
adapter is. The swap would fail, or worse, succeed against some unrelated balance the user
happens to hold.

**Decision.** `soroswap-adapter` is **Class B (ActorOnly)**. It passes `to = itself`, then sweeps
the output to the beneficiary. And it calls the **Soroswap router directly** rather than the
aggregator, for single-venue swaps.

**Rationale for the second half.** The pull is `transfer(adapter → pair)` made by the router,
three frames below the adapter, so contract-invoker authorization does not reach it and
`authorize_as_current_contract` is required. That call takes **exact arguments**, including the
pair address and the exact amount. Through the aggregator, the adapter would have to:

1. resolve the first pair of every distribution leg, and
2. reproduce `calculate_distribution_amounts_and_check_paths`' split arithmetic **exactly**, since
   an amount off by one rounding step produces an authorization that does not match the transfer
   attempted.

Reimplementing another protocol's rounding, and staying bug-compatible with it across their
upgrades, is a standing liability for a routing feature FORTRESS does not yet need. Calling the
router directly means one path, one pair to resolve, one amount the adapter itself chose.

**Consequence.** Multi-venue routing through Phoenix, Aqua and Comet is given up for now. That is
a real loss and is recorded as such rather than as a simplification. Re-integrating the aggregator
is a contained change if routing quality later justifies carrying the split arithmetic.

**Consequence for the class split.** Three Class B (soroswap, aqua-lp, bridge), four Class A
(three Blend, sep56-vault). The Phase-1 scaffold comment `soroswap-adapter [DirectReceiver]` is
wrong and is corrected in README.md.

**Lesson, the third time now.** ADR-014 and ADR-021 were both cases of a documented reading being
overturned by reading the deployed thing. This one was overturned by following a call chain three
contracts deep — the aggregator's signature really does look like it has a receiver. Stopping at
the first plausible layer is what produces this class of error.

---

## ADR-025 — The Blend flash-loan path needs an allowance, and that is not I7's approve-then-revoke

**Status:** Accepted (2026-08-08).

**Context.** `blend-flashloan-adapter` was blocked because the repayment mechanism was unrecorded.
Reading `pool/src/pool/submit.rs` settles it — and turns up something the other Blend adapters do
not face:

```rust
fn handle_transfer_with_allowance(e: &Env, actions: &Actions, spender: &Address, to: &Address) {
    if amount < 0 {
        token.transfer_from(&e.current_contract_address(), spender,
                            &e.current_contract_address(), &amount.abs());
    } else if amount > 0 {
        token.transfer(&e.current_contract_address(), to, &amount);
    }
}
```

The ordinary `submit` path uses `handle_transfers`, a plain `transfer(spender → pool)`. The
flash-loan path uses `transfer_from`, which consumes **SEP-41 allowance state** — and allowance
state is exactly what `authorize_as_current_contract` does *not* provide. An authorization entry
is not an allowance.

**Decision.** The flash-loan adapter grants a **single-use, same-transaction, immediately-expiring
allowance** to the pool: `approve(from = adapter, spender = pool, amount = exact repayment,
expiration_ledger = current)`. It is consumed within the same call and cannot outlive it.

**Rationale.** Invariant I7 forbids *standing* allowances — the EVM approve-then-forget-to-revoke
failure. An allowance created, consumed and expired inside one invocation is not that: there is no
window in which it exists and no state left afterwards. The distinction is between an allowance
that persists and one that cannot. Blend gives no alternative on this path, so the choice is a
scoped allowance or no flash loans.

**Also settled by the same read, and worth stating because it was previously unknown:**

- **The fee is zero.** `exec_op(&from, &asset, &amount, &0)` — a literal. The cost of a flash loan
  is ordinary borrow interest, because `add_liabilities` runs *before* the callback. Repayment is
  therefore slightly larger than the amount borrowed, and the adapter must compute it from the
  position rather than assume `amount`.
- **The order is: record debt → build requests → health-check → send asset → callback → settle.**
  The health check runs with the flash borrow already on the books, so the repaying request must
  be in the same batch or the call cannot validate.
- **`from` may not be the pool**, and `from` is both position owner and repayment source.

**Consequence.** ADR-004 says the user owns the position, but here `from` is also who must hold the
allowance and the repayment funds. An adapter cannot grant an allowance on a user's behalf, so
either the user grants it — pushing an approval into the signed tree — or the adapter is `from`
and the position is transient, opened and closed within one transaction. That choice belongs to
Phase 7's leverage and exit executors, which own the composition; the adapter exposes both and
takes the position owner as a parameter. Recorded here so Phase 7 does not rediscover it.

---

## ADR-026 — Flash loans need two contracts, and Phase 7 takes option 2

**Status:** Accepted — **option 2** (2026-08-09). Superseded the "Open" status below on the
operator's instruction to proceed without changing direction.

**The decision.** `blend-flashloan-adapter` initiates and stays a full `FortAdapter`; a new
eighth contract, `blend-flash-receiver`, receives the callback.

**Why option 2 and not 1 or 3.** Option 3 drops flash loans, which is the capability Phase 7
exists to deliver. Option 1 would stop the adapter implementing `FortAdapter` for this action,
which is a `fort-interfaces` change reaching every adapter, the registry and both executors.
Option 2 costs one deployed contract and changes nothing that already exists. `FortAdapter`,
`AdapterParams`'s shape, the registry and all seven existing adapters are untouched.

**What it cost, precisely:** one contract (33,090 bytes, 25% of cap), and the fact that an
adapter serves exactly one caller means opening and closing each need their own
adapter/receiver pair. That is the existing single-caller rule being honoured, not a new
constraint.

### Two things the fork analysis did not anticipate, both found while building

**1. The commitment has to be pushed, and arm/disarm is therefore mandatory.**

In any split shape the initiator and receiver are different contracts, so the commitment
crosses a contract boundary. The receiver cannot *read* it from the initiator: reading
another contract's storage means calling it, and the initiator is on the call stack — the
same re-entry error. So the commitment travels the only direction open to it. The initiator
`arm`s the receiver **before** `pool.flash_loan`, while the receiver is not yet on the stack;
`exec_op` consumes and deletes the plan on entry.

This makes the guard *stronger* than the derived hash this ADR originally settled for. A
commitment that had to survive an opaque round trip could only be
`sha256(domain ‖ from ‖ asset ‖ amount)`, forgeable by anyone who can predict four public
values. Holding the plan locally means the callback's arguments are checked field by field.

**2. The pool is on the call stack for the whole callback.**

`pool.submit` from inside `exec_op` re-enters the *pool* and fails identically. Every lending
leg — `SupplyCollateral`, `Borrow`, `Repay`, `WithdrawCollateral` — must therefore ride in the
`requests` vector passed to `flash_loan`. Only non-pool work (the conversion, transfers,
approvals) can happen in the callback. This is why Blend's `flash_loan` takes a `requests`
vector at all; it is not a convenience.
→ `blend_flash_receiver::test::the_pool_cannot_be_called_from_inside_the_callback`

### The consequence that decided both executors' designs

Blend settles a flash-loan batch by netting **once, per token, after the callback**
(`handle_transfer_with_allowance(e, &actions, from, from)`, RESEARCH.md §12.1). That single
fact forces which asset each shape flashes:

| | flashes | requests | settlement |
|---|---|---|---|
| `FlashMode::Open` | the **debt** asset | `SupplyCollateral(collateral, min_out)` | collateral nets −min_out; the flash borrow *stays* as the debt |
| `FlashMode::Close` | the **collateral** asset | `Repay(debt, D)`, `WithdrawCollateral(collateral, C)`, `Repay(collateral, C)` | debt nets −D; collateral nets +C−C = **0** |

- **Open needs no repayment leg.** `validate_submit` is a *health* check, not a repayment
  check, so a flash borrow whose proceeds became collateral is a legitimate permanent
  position. The EVM's bounded borrow → swap → supply loop collapses to one call.
- **Close cannot flash the debt asset.** It would need the withdrawn collateral converted
  before settlement, and the collateral does not exist until settlement happens. Flashing the
  collateral inverts the dependency, and the collateral leg nets to exactly zero — so the
  user never holds the collateral token and grants no allowance for it.
- **An open supplies `min_out`, not the conversion's output.** The request list is built
  before the callback runs. The floor is the only figure that exists in time; surplus stays
  with the user.

### What survived unchanged

The two guards from Phase 7 task 1, the two-level allowlist from task 2, ADR-004 (`from` is
the user), ADR-005 (params carry shape, never magnitude — the open size is basis points of
protocol-supplied equity, the close size is read from the position), ADR-007 (measured by
before/after reads of the pool, never the backend's return value), ADR-012 (temporary storage
used for exactly one thing) and ADR-025 (the single-use, immediately-cleared allowance).

### The original record, kept

**Status:** Open — recorded, not decided (2026-08-09).

**Context.** Building `blend-flashloan-adapter` hit `Error(Context, InvalidAction)` — *"Contract
re-entry is not allowed"* — because the adapter called `pool.flash_loan` and the pool called back
into the same adapter. `soroban-env-host` runs cross-contract calls in `ContractReentryMode::
Prohibited`, where **any** re-entry is an error (RESEARCH.md §13).

The EVM flash-loan idiom — one contract that initiates and receives — cannot exist on Soroban.
Blend's `FlashLoan { contract, … }` naming the callback contract as a parameter is not flexibility;
it is the mechanism that makes the split mandatory.

**Decision.** None yet. Three shapes are viable and the choice changes what an adapter *is* in this
codebase, so it is the operator's call:

1. Executor initiates, adapter receives — consistent with "executors compose, adapters integrate",
   but the adapter stops implementing `FortAdapter` for this action.
2. Adapter initiates, a separate receiver contract receives — keeps `FortAdapter` whole, costs an
   eighth deployed contract, and the transient commitment has to span two contracts.
3. No flash loans; an iterative supply/borrow loop instead, bounded by `max_positions = 6`.

**Why this is not being decided unilaterally.** Phase 7's entry condition is explicit that a failed
foundational assumption should stop for a decision rather than be worked around. The two conditions
it names both hold — flash loans exist, and a contract can act on a user's position. This is a
third constraint the phase did not anticipate, and options 1 and 2 have consequences for the
adapter interface that reach well past Phase 7.

**What survives regardless.** The two-guard design from task 1 — caller-is-the-pool plus a transient
commitment — holds in all three shapes. What differs is where the commitment lives.

**Recorded now because it is easy to lose:** `exec_op(caller, token, amount, fee)` has no nonce
field, so the commitment must be *derived* from the callback's own arguments rather than carried by
it. That is weaker than the EVM design's unforgeable value, and calling the two equivalent would be
wrong.

**Also settled, and unaffected by the fork:** `fort-testkit`'s `MockBlendPool` now implements
`flash_loan` faithfully — debt recorded first, asset out, callback with a **literal zero fee**,
then settlement by `transfer_from` against the borrower's allowance. That mock is correct for
whichever shape is chosen and is the reason the constraint surfaced as a clean error rather than a
silent mis-integration.


---

## ADR-027 — The cross-chain router splits deposit from bridging, and keys requests by id alone

**Status:** Accepted (2026-08-11).

**Context.** Phase 8 asks for a request record keyed by a collision-free id, an enforced refund
delay, a `pending_withdraw_balance` rescue cannot touch, and the fulfill/cancel race closed. Three
design questions were open and none of them are stated in the prompt.

**D1 — `deposit` escrows; a separate keeper call hands funds to the bridge.**

The prompt's task 2 reads as one entry point that records and initiates. Written that way, `Failed`
and `Refunded` have nothing to act on: either the bridge call succeeds, or the whole transaction
reverts and no record exists. There is no state in which funds are here, recorded, and returnable —
which is the only state a refund delay could ever guard.

So `deposit` escrows and records `Pending`, and `bridge_deposit` is a separate keeper-gated call.
Handing funds to a bridge is the one irreversible step in the flow; separating it is what gives the
refund path something to be about. Cost: two transactions instead of one, and a keeper in the
critical path for outbound value.

**D2 — Requests are keyed by id alone. There is no per-user index.**

A `Vec<BytesN<32>>` per user would grow without bound, and every touch would read and write the
whole vector — a footprint cost rising with a user's history, against
`tx_max_disk_read_entries = 200`. It would also be a second place the truth lives.

The user learns their id from the event emitted when they created the request, and the id is
derivable off-chain from `(sender, nonce, network)`. Nothing on-chain needs to enumerate them.
Consequence: the event log **is** the index, so every event carries `id` as a topic. An unindexed
event would strand the record it describes.

**D3 — Keeper-gated entry points name their caller.**

`require_auth` cannot be attempted and recovered from, so "try keeper, else owner" would have to
call it twice, and the second call in one frame fails with `Error(Auth, ExistingValue)` regardless
of who signed. Naming `caller` makes the check a comparison first and an authorization second — the
shape `fort_interfaces::base::require_caller` already uses.

The owner override exists because a lost or compromised keeper key would otherwise freeze every
in-flight request permanently, and the funds with them.

**Two smaller consequences worth recording.**

- `fulfill_withdraw` pulls from the **keeper's own balance**, not the router's. A keeper that has
  not actually received the bridged funds must not be able to mark a request fulfilled by moving
  money that is already here — that would be paying a withdrawal out of somebody's escrow.
- Claims and refunds are **not** gated on pause. Freezing a user's own committed funds is the
  failure mode a pause exists to prevent, not to cause. Pause stops new deposits and new
  withdrawals only.

**What is deliberately not claimed.** Whether bridged value arrives on the far chain is not knowable
from this chain. `bridge_deposit` verifies that the router's balance fell by exactly the escrowed
amount and that the adapter reported `ValueKind::None`; it does not and cannot verify delivery.

---

## ADR-028 — Rebalancing out of a position is out of scope

**Status:** Accepted (2026-08-11). Raised by Phase 9's integration tier.

**Context.** `fort-vault::rebalance` names the **vault** as beneficiary on the redeem leg, because
the proceeds fund the deposit leg and routing them via the user would need a second signature the
user cannot give mid-transaction. A position-based adapter reads that same argument as the
**position owner** (ADR-004). Both are correct in isolation. Together they ask the venue to debit an
empty vault position, and the call fails with `ZeroOutput` — safe, but silent about why.

`withdraw` is unaffected: there the beneficiary *is* the user, so the two roles coincide. Rebalance
is the only flow that needs them to differ, and `FortAdapter::execute` carries one address for both.

**Why this was not caught earlier.** `fort-vault`'s own test asserted the opposite and passed,
because the stand-in adapter the suite then used paid whoever was named as beneficiary. A mock agreeing with a contract proves
only that they agree. The integration tier, driving a real `blend-supply-adapter`, disagreed.

**Options.**
1. Add a position-owner argument to `FortAdapter::execute`. Reaches all eight adapters, the
   registry and every caller.
2. Declare the capability out of scope and refuse it up front with a typed error.

**Decision: option 2.** `VaultError::RebalanceFromPositionUnsupported` (129), checked before any
value moves.

**Rationale.** The capability has no user today, and option 1 widens the trait every adapter
implements in order to serve one flow. Refusing early is also strictly more informative than the
`ZeroOutput` a caller would otherwise see from three contracts down. If the capability is wanted
later, option 1 is still open and this ADR is what it supersedes.

**Consequence.** A rebalance must start from a transferable position token. Blend positions cannot
be rebalanced; they are withdrawn and redeposited as two calls, which costs a transaction and is
what the shape actually is.

**Also recorded:** the integration fixture cannot exercise the surviving token-input path either,
because `MockSep56Vault`'s shares are internal accounting with no `transfer`. That is a fixture
limitation — ADR-021 established that real SEP-56 vault shares are full SEP-41 tokens — and closing
it means giving the mock a real share SAC.

---

## ADR-029 — Mocks may prove refusals; they may not be the only evidence for a capability

**Status:** Accepted (2026-08-11). Arises from ADR-028.

**Context.** `fort-vault`'s `a_rebalance_can_start_from_a_position_venue` asserted a capability and
passed. It passed because the stand-in adapter the suite then used paid whoever was named as beneficiary, while a real
position-based adapter reads that argument as the position owner. The mock and the contract shared
one assumption, so the test could only ever confirm it. A real adapter disagreed on first contact.

The mocks in `fort-testkit` were written by the same hand as the adapters, from the same reading of
the same sources. That is not a flaw to be fixed by writing them more carefully — it is a structural
limit on what a mock-backed test can establish.

**Decision — an asymmetry, applied to the whole suite.**

- A **refusal** may be proven against a mock. If the mock is wrong in a way that makes a refusal
  easier to trigger, the worst case is a test that passes for a poor reason while the contract still
  refuses in production. The failure mode is a weak test, not a false capability.
- A **capability** may not rest on a mock alone. It needs corroboration from tier 2 (real FORTRESS
  contract against real FORTRESS contract) or a testnet run against the real venue. A capability the
  mock grants and the venue does not is a feature that does not exist, and the suite will say it
  does.

**Consequence.** Unit tests keep doing most of the work — every typed error, every boundary, every
guard — because those are refusals. Capability claims move to `tests/integration/`, which is why
that tier exists at all and why it earned its keep on its first run.

**Also required.** `docs/venue-assumptions.md` lists, per venue, every belief a mock encodes, its
evidence level (READ / INFERRED / ASSUMED / EXECUTED) and what breaks if it is wrong. Only
`blend-supply-adapter` has anything at EXECUTED. The register makes the shared-assumption risk
reviewable rather than implicit, and it names the five things worth executing, in order.

**What this does not claim.** None of this detects a shared misreading of a source. Only running
against the real contract does that. The register is an honest inventory of where that has not
happened; it is not a substitute for it.

---

## ADR-030 — Every test drives a real adapter; only venues are mocked

**Status.** Accepted. Supersedes nothing; it is ADR-029 carried to its conclusion.

**Context.** ADR-029 drew the line between what a mock may prove (a refusal) and what it may not (a
capability), and moved capability claims to `tests/integration/`. That left the unit tier driving
`MockAdapter` — a stand-in that implemented `FortAdapter` and paid whoever it was told. Every
finding ADR-029 was written about came from the same place: a stand-in adapter and the contract
calling it were written from the same reading, so the test could only confirm the shared reading.

Three concrete disagreements surfaced the moment a real adapter was put in the loop, and none of
them was reachable with a stand-in on the other side:

- a Blend `Position` is not a token balance, so a uniform balance-delta check measured nothing
  (ADR-023);
- Soroswap's `to` is the **payer** as well as the recipient, so an adapter that passed the
  beneficiary would ask the router to pull from someone not holding the funds (ADR-024);
- a `blend-supply-adapter` withdraw cannot bank proceeds with the executor, because `beneficiary` is
  the position owner (recorded in `fort-strategy-executor/src/test/integration.rs`).

**Decision.** No FORTRESS contract is mocked in any tier. Unit tests for `fort-vault`,
`fort-swap-router` and `fort-strategy-executor` drive the real adapters — `sep56-vault-adapter`,
`blend-supply-adapter`, `blend-strategy-adapter`, `soroswap-adapter` — over the venue mocks, which
are the only fakes and stand only for contracts that are not ours. Venue misbehaviour (under-
delivery, zero output, an outage) is expressed with the venue mock's own knobs (`rate_bps`,
`set_failing`), not by swapping the adapter.

**The exception, and why it is one.** A real adapter measures its own work by a delta and reports
what it measured, so its report cannot disagree with reality. The callers' delta checks (ADR-007)
exist for exactly that disagreement, and nothing else can produce it. `fort_testkit::hostile_adapter`
is that and only that: `LieAboutOutput`, `LieAboutPosition`, `KeepInput`, `RefundInput`. It has no
honest variant — a leg that is supposed to work is a real adapter's job — and every call site names
the trust it breaks.

**Consequences, all of them real changes rather than translations.**

- A leg starved to zero by a fee-adjusted split is now **refused**, not silently skipped. The
  stand-in accepted a zero-value dispatch and reported success; every real adapter rejects a
  non-positive amount. `deposit::a_leg_starved_to_zero_by_the_split_reverts_the_deposit`.
- A venue that issues nothing fails its leg even against a zero floor, because a real adapter treats
  a zero delta as a failed call regardless of what was asked for.
- **An output-only step cannot size itself.** `execute_strategy` passes `amount = 0` whenever
  `takes_input()` is false, and `amount` is also the only figure an adapter can size the action
  with — so a borrow of a specific size is not expressible through the executor, and
  `blend-strategy-adapter` refuses with `AmountConversion`. The stand-in accepted the zero and
  reported a plausible borrow, so the suite previously showed a leveraged step the deployed pair
  cannot perform. Pinned as
  `steps::an_output_only_step_cannot_size_itself_through_a_real_adapter`. **Open**: closing it needs
  a channel for the size — a dedicated `StepAmount` for output-only actions, or the figure carried
  in `params` — which is a design change, not a test fix.
- `MockSep56Vault` gained the `transfer` half of the SEP-41 surface it always had in reality
  (ADR-021: Upshift's vaults are full SEP-41 tokens). That closed the gap recorded in
  `tests/integration` as `rebalance_has_no_exercisable_path_with_the_current_adapter_set`; a
  vault→Blend rebalance is now exercised end to end rather than declared unreachable.
- Auth-tree recording is heavier with real adapters in the tree, so the tests that drive four or
  more legs reset the host budget before the call. That is a harness cost; `tests/budget` remains
  the measurement of the real draw.

**What this still does not claim.** A venue mock and an adapter can share a misreading of the venue's
source. Only a testnet run against the deployed contract settles that, and
`docs/venue-assumptions.md` remains the inventory of where it has not happened.

---

## ADR-031 — TTL extension belongs on read paths, not only on writes

**Status.** Accepted (2026-08-12). Raised by Phase 9's storage tier, which found two live defects
rather than confirming a policy.

**Context.** `fort_common::ttl` says, in as many words, "Call on every read **and** every write. A
record that is only ever read would otherwise age out under an owner who keeps checking it." The
implementation did not match the doc in four places, and `tests/storage` found all four by
enumerating storage with `all()` instead of trusting a list of keys:

| Entry | Read on | Extended by | Effect |
|---|---|---|---|
| adapter venue list (`FaVenues`) | **every** adapter dispatch | owner ops only | ages out under the traffic that depends on it |
| registry key list (`FvProtocols` etc.) | `protocols()` | register/remove only | same, less hot |
| cross-chain accumulators (`Escrowed`, `PendingWithdraw`) | every settlement path | balance-moving writes only | a quiet token's accumulator ages while its requests stay live |
| **contract instance** | every entry point (pause flag, base asset, fee) | admin paths only | a contract with only user traffic ages its own instance out |

**What archival now means.** Protocol 23 restores an archived persistent entry automatically in the
transaction that touches it, and an instance is a persistent entry too. So none of the above strands
funds — the port prompt's "archival-recovery" requirement is satisfied by the protocol rather than by
our code, and `tests/storage/tests/restoration.rs` proves the end-to-end flows still settle after 200
days of silence.

The cost is real but different from the one anticipated:

- The restoration is charged to **whoever calls next**. Measured on a two-leg deposit:
  `write_entries` 6 → 12 and `persistent_entry_rent_bumps` 0 → 11 between a warm call and a cold one.
  Footprint, not CPU, is the binding budget (RESEARCH.md §2), so a multi-step strategy is where this
  would first bite.
- A restored entry returns at the **network minimum** TTL (~7 days), not at the policy bump. An entry
  restored but not extended therefore re-archives within the week and the next user pays again —
  a standing tax rather than a one-off.

**Decision.**

1. Add `ttl::touch_persistent`, the read-path companion to `extend_persistent`: extends when the key
   exists, does nothing when it does not. A read of an absent key is legitimate (an empty registry
   answers with an empty `Vec`), and extending a missing key traps.
2. Call it from every read path that a user transaction passes through: `base::venues`,
   `registry::keys` in all three routers, and the cross-chain accumulator read.
3. Extend the instance from `pause::when_not_paused` — the single call every user entry point in
   every contract already makes, and the one that reads the instance. One line, six contracts.

**Alternative rejected.** Bumping every entry a contract owns on every call would keep everything
warm and would add ledger writes to transactions that have no reason to touch those entries. That
spends the binding budget (footprint) to save the cheap one (rent). Entries used by a flow are
extended by that flow; entries no flow uses are allowed to archive and restore, and
`restoration.rs` measures what that costs.

**Tests.** `tests/storage/tests/policy.rs` (9) and `restoration.rs` (6);
`fort_common::test::pause::the_guard_extends_the_instance` pins the one-line instance fix at unit
level.

**Note for Phase 12.** `docs/storage-and-ttl.md` does not exist yet. The measured numbers it needs —
per-key durability, extension path, and the warm/cold footprint difference — are now produced by this
tier rather than waiting to be invented.

---

## ADR-032 — The property tier uses `proptest`, not the SDK's `cargo-fuzz` support

**Status.** Accepted. Phase 9, tier 6.

**Context.** The port prompt says to use the SDK's arbitrary support for the fuzz/property tier "if it
exists, otherwise `proptest`". It exists: `soroban_sdk::testutils::arbitrary` gives every contract
type a `Prototype` implementing `arbitrary::Arbitrary`, and every `#[contracttype]` derives
`SorobanArbitrary` under the `testutils` feature.

But that support exists **for `cargo-fuzz`**, whose runner is libFuzzer and whose driver requires a
nightly toolchain. This workspace pins stable 1.96.0 in `rust-toolchain.toml`, and `rust-version` in
the manifest makes a mismatch a build failure — deliberately, so that what CI builds is what gets
deployed. A `cargo-fuzz` target could therefore not be built by the command that builds everything
else, and would have to be run by hand or not at all.

**Decision.** The tier is written with `proptest`, pinned to `=1.11.0` for the same reason the SDK is
pinned exactly: a generator that changes its distribution between builds changes what the suite
covers without anything in this repository moving.

What that buys, against the LCG sweeps already in `tests/invariant`:

- **Shrinking.** A failure arrives as the smallest input that still reproduces it. The first run of
  `tests/property/tests/vault.rs` reported `total = 2, blend_bps = 1, fee_bps = 501` — which is
  `MAX_FEE_BPS` doing its job, found and minimised in one run.
- **Deliberate boundary bias.** `amount()` and `weights()` mix endpoint values into the distribution
  rather than trusting a uniform draw to land on one. This is the direct lesson of the surviving
  `bps_rounds_up` mutant: a uniform sweep over `0..=10_000` hits an endpoint about once in ten
  thousand cases, so a 5,000-case sweep misses it more often than not.
- **Structural generation.** Whole *step sequences*, *split distributions* and *registry operation
  sequences* are generated, not just scalars. Those are the inputs whose shape is chosen at call
  time, and no fixed test covers a shape it was not written for.

**What is given up.** Coverage-guided exploration. `proptest` samples a distribution; libFuzzer
follows the code. For the arithmetic this tier is mostly about, the distribution is the right tool —
but it is not continuous fuzzing, and nothing in `tests/property` claims to be. The `fuzz/` directory
stays empty until there is a nightly job to run it from, and that remains an open item rather than a
solved one.

**Also decided:** `fort_property::unmeter` lifts the *test host's* CPU/memory budget for an `Env`
before a generated multi-leg call. What exhausts that budget is the host's auth **recorder** — a
bookkeeping structure with no on-chain counterpart, already documented in
`tests/budget/tests/step_cost.rs` as hitting `Error(Budget, ExceededLimit)` at six distinct venues.
Resource limits that do exist on-chain are asserted in tier 5, per entry point, against committed
ceilings; nothing in the property tier is relied on for that claim.

**Tests.** `tests/property/tests/math.rs` (17: I12 in both forms, the BPS family, rounding direction
as arithmetic), `vault.rs` (3: deposit conservation with a generated fee, the slippage floor as an
equivalence, round-trip), `router.rs` (3: BPS distributions over a measured swap output, broken
distributions refused before the swap, the swap floor), `strategy.rs` (3: generated step plans, the
partial-step remainder, all-or-nothing), `registry.rs` (2: I11 against a model, disable-is-not-remove).

---

## ADR-033 — A generated suite must assert its own coverage

**Status.** Accepted. Phase 9, tier 7.

**Context.** The stateful tier walks a state machine: an operation is chosen at random, executed with
`try_*`, and its failure is *ignored on purpose* — the property is that the invariants hold whether a
step succeeded or was refused. That design has a failure mode nothing else in the suite has. A run
where **every** step is refused passes every invariant check while testing nothing, and it looks
identical in CI to a run that exercised the whole protocol.

This is not hypothetical. The escrow machine's first draft advanced the ledger by a quarter of
`REFUND_DELAY_LEDGERS` per `wait`, so a failed deposit never became refundable: across all four seeds
`DepositStatus::Refunded` was reached **zero** times. The refund path carries an audit finding the EVM
build declared and never checked ("the check the EVM version declared and never made", in the source's
own words), and it was silently untested by a suite that passed.

**Decision.** Every generated suite in this repository asserts its own coverage as a test:

- `tests/invariant/tests/escrow.rs::the_machine_reaches_every_state_of_both_lifecycles` — all four
  deposit states and all five withdraw states must be reached across the seed set.
- `tests/invariant/tests/stateful.rs::every_operation_succeeds_at_least_once` — each of the eleven
  operations must have *succeeded* at least once, counted separately from being attempted.

Both fail with the reached set printed, so a regression says what stopped happening rather than only
that something did.

**The general rule.** A test that can pass without executing the thing it names is not a test of that
thing. Where a suite's own inputs decide what runs, what ran is itself an assertion — the same
principle the "no silent caps" rule states for bounded work, applied to generated work.

**Tests.** `stateful.rs` (3: the invariant walk at four seeds, single-actor churn, operation coverage);
`escrow.rs` (3: the accounting walk at four seeds, terminal-state replay, lifecycle coverage).

---

## ADR-034 — A hostile token is a test fixture, not a hypothetical

**Status.** Accepted. Phase 9, tier 8.

**Context.** Every honest path in this repository moves value through
`register_stellar_asset_contract_v2`, the contract classic USDC actually is. That is deliberate and
stays: decimals, authorization and failure behaviour are then the real ones rather than an invented
approximation.

The cost of that choice is that **nothing in the suite could misbehave as a token**. The audit
checklist names two assumptions FORTRESS makes about assets it did not issue — "no assumption that
`transfer` cannot fail" and "balance is re-read rather than assumed" — and both were claims with no
test, because a SAC always moves what it says it moved.

**Decision.** `fort_testkit::hostile_token` — a SEP-41 subset that can fail a transfer, fail the
*second* transfer, return cleanly while moving nothing, or overstate every balance it reports. It
exposes `truth()`, the real ledger, so an assertion about where value ended up is never read through
a balance the attacker controls.

Four behaviours, four assumptions, and the tier-8 suite runs each end to end through the vault and
the swap router.

**★ What it found: the two contracts trust their input token differently, and one of them does not
re-measure.**

- `fort-swap-router` pulls `token_in` and then **re-reads its own balance**
  (`let held = in_token.balance(&here)`), swapping the measured figure. Under a token that returns
  cleanly and moves nothing, that reads zero and the call cannot proceed as though value arrived.
  Tested by `the_router_measures_its_pull_rather_than_trusting_it`.
- `fort-vault::deposit` transfers the base asset from the user and then splits **`total`**, the
  figure the caller asked for, with no delta check. Under the same token the deposit runs to
  completion having moved nothing, and the venue issues shares against value it never received.

**Why that asymmetry is defensible, and where it is recorded.** The router's `token_in` is
caller-supplied — any address, per call, no owner in the loop — so it must not trust it. The vault's
base asset is **owner-configured at `initialize`**: reaching the bad state requires an owner who set
a hostile asset as the protocol's base, which is the compromised-owner branch of `THREAT-MODEL.md`
and is bounded by the timelock rather than by a balance read. No user funds are lost in the vault
case — the protocol strands nothing and the user keeps their balance; the loss falls on the venue
that credited them.

This is left as an **observation for Phase 10 rather than a fix**, because changing it means the
vault would split a measured delta instead of the requested total, which changes fee arithmetic and
event semantics on every deposit. That is an audit decision with a regression test attached, not a
test-tier change. The test asserting the safe part of the claim
(`a_silent_token_cannot_take_anything_from_a_user_or_strand_it`) carries the full reasoning in its
doc comment so the next reader meets it where the behaviour is.

**Tests.** `tests/adversarial/tests/tokens.rs` (8), `allowlists.rs` (7), `keeper.rs` (6),
`admin.rs` (7).

---

## ADR-035 — The e2e tier drives the CLI, and never links the SDK

**Status.** Accepted. Phase 9, tier 9.

**Context.** The whole suite runs against the in-process Soroban host. That is fast, deterministic
and the right default — and it means every venue in every test is a mock written against a *reading*
of a deployed contract. Nothing in the repository could tell you the deployed contract still matches
that reading.

The temptation is to write the live tests in the same crate style: pull in `soroban-sdk`, build an
`Env`, point it at a network. The failure mode is what makes that unacceptable — a live test that
can also construct a local host will, sooner or later, assert against the local host and be read as
network evidence. The distinction between "we proved this against Blend" and "we proved this against
our idea of Blend" is the entire value of this tier, and it should not rest on the author remembering
which one is in scope.

**Decision.** `tests/e2e` has **no `soroban-sdk` dependency at all** — its `[dependencies]` section
is empty. It shells out to the `stellar` CLI, exactly as an operator would. If a test in it passes,
a network call happened, because there is no other way for it to do anything.

Three supporting rules:

1. **Every test is `#[ignore]`.** `cargo test --workspace` must never touch the network: a suite that
   silently needs connectivity fails for everyone without it, and passes for the wrong reason when a
   request times out.
2. **A missing prerequisite prints the whole checklist**, not one variable at a time — and it panics
   rather than skipping. A test that skipped quietly would report green having done nothing, which is
   the exact failure this tier exists to rule out everywhere else.
3. **The run writes its own transcript** to `docs/testnet-e2e/<test>.md`. The phase brief asks for
   output committed to `docs/`; output written by the run cannot disagree with what the run did, the
   same argument that makes `docs/resource-budget.md` a regenerated file rather than a retyped one.
   An empty `docs/testnet-e2e/` is therefore an honest statement that the tier has not run — and it
   is empty today.

**Two deliberate omissions.** The suite never bridges (handing funds to a bridge is the one
irreversible step in the cross-chain flow, and a test suite should not be the thing that takes it),
and it refuses to run against `mainnet` outright.

**What it is for, beyond conformance.** `a_step_costs_what_the_budget_tier_says` simulates a one-leg
and a two-leg deposit and reports both, which is the only way to learn what a step costs as **Wasm**.
`docs/resource-budget.md` derives the step cap from footprint precisely because its instruction
counts are a native floor, and says the real figure is unknown. This tier is what closes that, and
`MAX_STEPS` should be revisited with the number in hand rather than pre-committed now.

**Tests.** `tests/e2e/tests/journeys.rs` (6, all `#[ignore]`), `scripts/e2e.sh`,
`docs/testnet-e2e.md`. Status: **never executed** — the deployment they need arrives in Phase 11.

---

## ADR-036 — The sender names the destination; the keeper names only the route

**Status.** Accepted. Phase 10, findings NM-101 and NM-102.

**Context.** ADR-027 split `deposit` (escrow, record) from `bridge_deposit` (hand to the bridge) so
that a refund would have something to act on. It settled *when* the irreversible step happens and
said nothing about *who decides where the value goes*. The answer, in the code as written, was the
keeper: `deposit` recorded only `dest_chain`, and `bridge_deposit` took the recipient, the receive
token and the chain from the keeper's `BridgeParams` without comparing any of them to the request.

Every other check in `bridge_deposit` still passed for a keeper doing this — the router's balance
fell by exactly the escrowed amount, the bridge was allowlisted, the outcome was `ValueKind::None`,
and the event emitted. The funds simply arrived somewhere else. A stolen keeper key was therefore
total loss of every `Pending` deposit rather than the denial of service the threat model claimed.

**Decision.** Split the parameters by who owns the decision.

| Field | Owner | Where it lives |
|---|---|---|
| `recipient`, `receive_token`, `dest_chain` | the **sender** | recorded in `DepositRequest` at `deposit` |
| `bridge`, `gas`, `fee` | the **keeper** | supplied in `BridgeParams` at `bridge_deposit` |

`bridge_deposit` compares the first three against the record before anything moves and returns
`BridgeDestinationMismatch` otherwise. `deposit` gains two arguments; the keeper keeps everything
that is genuinely operational and loses what was never theirs.

**Decided at the same time (NM-102): escrow records what arrived.** `deposit` credited `escrowed`
with the *requested* amount. `token` is a caller-supplied argument, so any asset can enter the
accounting of the one custodial contract in the protocol, and a fee-on-transfer asset makes the
accumulator claim more than the router holds. The consequence is not a rounding annoyance: the
refund transfer then traps for want of funds, so a sender's money is stuck with no path out. The
fix measures the balance delta and records that, and refuses a delivery of zero outright so a token
cannot make the contract write a storage entry for free.

**Cost, and the gate that priced it.** Together the two fixes took `deposit` from 480,782 to
611,873 instructions, which **failed the tier-5 budget ceiling**. That is the ceiling working: it
forced the raise to be a deliberate act with a note in `docs/resource-budget.md` rather than a
silent regression. Footprint and write entries did not move.

**What this says about the test suite.** Tier 8's keeper suite concluded "a keeper can grief but not
take". That was correct for the inbound path and wrong for the outbound one, because no test had
ever called `bridge_deposit` with parameters that disagreed with the request. The lesson is the same
one ADR-033 records for generated suites: a suite proves what it exercised, and the gap between "we
tested the keeper" and "we tested every keeper-chosen value" is where the finding lived.

**Tests.** `contracts/fort-cross-chain-router/src/test.rs` (4, including the positive case that stops
the other three being satisfied by a router that refuses everything);
`tests/adversarial/tests/tokens.rs` (2, against the new `TokenBehaviour::TransferBps`). Both sets
verified to fail on the pre-fix code with the guard removed — output in `audit/findings/pass-2.md`.

---

## ADR-037 — A deployment invariant that cannot be read cannot be verified

**Status.** Accepted. Phase 11.

**Context.** Every adapter binds to exactly one caller at initialization
(`fort_interfaces::base::init_caller`), so a venue reachable from three contracts needs three
separate adapter instances. This is the single most error-prone fact in a FORTRESS deployment, and
its failure mode is quiet: an adapter bound to the wrong caller passes every read-only check and
fails on the first user call with `UnauthorizedCaller`.

Writing `scripts/verify_deployment.sh` surfaced the problem — **the binding was not readable from
outside the contract**. `base::authorized_caller` existed as a library function and no adapter
exposed it as an entry point. The verifier could check owners, allowlists and registry entries, and
could not check the one thing most likely to be wrong.

**Decision.** Expose `caller()` on all eight base-using adapters. Nothing is revealed that was not
already observable by behaviour, and the cost is negligible: the largest contract is 46% of the size
cap and none moved measurably.

**The general rule this is an instance of.** A deployment has invariants exactly as a contract does
— *this adapter serves that vault*, *this registry key resolves to that adapter*, *this router's
keeper is that account*. An invariant with no accessor cannot be verified by anything except the
process that created it, and a deployment verified only by its own deploy script has been checked
once, not twice. Read-only views that exist for verification are part of the contract's interface,
not clutter on it.

**Consequences.** `scripts/verify_deployment.sh` reads every value from the chain rather than from
the deploy script's variables, so it runs from a different machine, against a manifest it did not
produce, and still means something. `docs/mainnet-deployment.md` makes "somebody who did not run the
deployment has run the verifier" a launch-day checklist item, which is only possible because of this
change.

---

## ADR-038 — Registry keys are a bare `Symbol`; no type alias survives in a macro-visible position

**Status:** Accepted (2026-08-19)

**Context.** `fort-interfaces` defined `pub type ProtocolKey = Symbol` and every registry-bearing
contract used it: `register_protocol(protocol: ProtocolKey)`, `DepositEntry.protocol`,
`SplitEntry.protocol`, `Step.protocol`, the storage key enums, and the event structs.

The first testnet deployment failed on the first `stellar contract invoke` after the four core
contracts were deployed:

```text
Core initialization
❌ error: Missing Entry ProtocolKey
```

A Rust type alias is invisible to `#[contracttype]` and `#[contractimpl]`. The macros see the token
they were handed, not what it resolves to, so the emitted contract spec referenced a user-defined
type named `ProtocolKey` — and no spec entry for it was ever emitted, because none exists. The CLI
resolves every type in the spec when it builds the command tree for a contract, so **every entry
point on the vault, the swap router and the strategy executor was uninvocable**, including
`initialize`, which takes no key at all.

**Why no test caught it.** The in-process Soroban host used by every tier never reads the contract
spec — it dispatches against the Rust functions directly. `cargo test --workspace` was 631 green
with the defect present, `stellar contract build` succeeded, the size budget passed, and
`stellar contract info interface` printed a plausible-looking trait mentioning `ProtocolKey`. The
first thing in the entire toolchain to consult the spec was the CLI, on testnet, with four
contracts already deployed and paid for.

This is the fourth time a belief has survived until something outside the belief was consulted —
ADR-014, ADR-021 and ADR-028 were the first three — and the first where the thing consulted was the
deployment itself rather than a venue.

**Decision.** The alias is deleted. Registry keys are written as `Symbol` everywhere: entry-point
signatures, `#[contracttype]` structs, storage key enums, events, and the test helper crates. The
rationale for *choosing* `Symbol` (cheap, legible in event topics, 32-char limit) is preserved as a
comment where the alias used to be, together with the rule the absence encodes:

> A type that appears in a macro-visible position must be a concrete SDK type or a
> `#[contracttype]` of our own. Never an alias.

**Consequences.**

- The on-chain interface is unchanged in *behaviour* — `ProtocolKey` was always a `Symbol` — but the
  spec is now well-formed and the contracts are invocable. Contract sizes fell slightly
  (`fort-vault` 61,424 → 61,164 bytes).
- Four uninitialized core contracts from the failed run are abandoned on testnet. They hold nothing,
  own nothing and are named in no manifest.
- The gap that hid this is now a stated one: **no local tier reads the contract spec.** The cheapest
  guard is a CLI-level check against a built artifact before a deployment spends anything, and it
  belongs in `scripts/build.sh` rather than in a runbook — tracked as the follow-up to this ADR.

---

## ADR-039 — Every adapter exposes `owner()`, and the build gates on the spec

**Status:** Accepted (2026-08-19)

**Context.** With ADR-038 fixed, the second testnet deployment completed and
`scripts/verify_deployment.sh` failed 4 of its 32 checks:

```text
FAIL  sep56 adapter for vault has the right owner
      expected: GDYNO26UF3CKKGOYCAQCLDOFJ4ANDGELO4UD6LS2CKWP6LRDKU5WKHJT
      got:
```

The eight base-using adapters take `owner` in `initialize` and store it through
`ownership::initialize_owner`. None exposed an `owner()` view, so the verifier's read returned
nothing and the check could only fail.

This is ADR-037's own rule, applied to a value ADR-037 missed. That ADR added `caller()` to these
same eight adapters, for exactly this reason, and stopped there — *"a deployment invariant that
cannot be read cannot be verified"* was written down and then under-applied in the same commit.

**Decision, two parts.**

1. `owner()` on all eight adapters (`blend-flash-receiver` already had one). It reads what
   `initialize` already stored; nothing is revealed that a failed owner-gated call did not already
   imply. Cost: 602,036 bytes across all fifteen contracts, up from 596,804 — the largest is still
   46% of the cap.

2. `scripts/check_spec.sh`, gated in `scripts/build.sh`. It reads each artifact's spec as JSON and
   asserts every referenced type has a defining entry in the same spec. This is the follow-up
   ADR-038 named: the defect that made every entry point uninvocable is now caught where the
   artifact is produced. Verified by reintroducing the alias on one entry point and rebuilding —
   the gate reports `references types nothing defines: ProtocolKey` and exits non-zero.

**The regression tests.** One per adapter,
`the_owner_is_readable_for_deployment_verification`, asserting `client.owner()` equals the address
`initialize` was given. Removing the accessor does not merely fail the assertion — it fails to
compile, because the generated client loses the method. Confirmed against `blend-supply-adapter`:

```text
error[E0599]: no method named `owner` found for struct `BlendSupplyAdapterClient<'a>`
```

**The pattern both of these belong to.** Two defects reached a live network in one afternoon, and
neither was reachable from any local tier: the first because nothing before the CLI ever read a
contract spec, the second because nothing before the verifier ever read a deployed adapter's owner.
Both are the same shape as ADR-014, ADR-021 and ADR-028 — a belief that survives until something
outside the belief is consulted. The difference is that these two had a cheap consultant available
all along, and it took a paid deployment to go and ask.

**Consequences.** `./scripts/build.sh` now fails on a malformed spec, so CI fails on it too. The
run-3 deployment verifies 32 passed, 0 failed. Twelve contracts deployed across the two abandoned
runs remain on testnet; they hold nothing, own nothing and appear in no manifest.

---

## ADR-040 — An allowlisted address is not an integration: venues are checked by interface

**Status:** Accepted (2026-08-19)

**Context.** Preparing the first tier-9 run, a swap through the deployed adapter was going to call
`swap_exact_tokens_for_tokens` on the address in `FORT_SOROSWAP_ROUTER`. Asked what it was, the
address answered:

```text
contract_name = "AMMRouter"      version = 220
```

That is the **Aquarius AMM router**, recorded as such in `RESEARCH.md` §6.3. It has no
`swap_exact_tokens_for_tokens` at all. `RESEARCH.md` §12.3 has never held a Soroswap address —
§12.2 resolved Soroswap's *interface*, and `deploy/testnet.env.example` carried the comment "read
from the deployed contract" over an id that had been read from a different one.

Checking the second venue found the same shape. `FORT_SEP56_VAULT` is a **DeFindex vault**:

| | `sep56-vault-adapter` calls | the deployed address offers |
|---|---|---|
| deposit | `deposit(assets, receiver, from, operator)` | `deposit(amounts_desired, amounts_min, from, invest)` |
| redeem | `redeem(shares, receiver, owner, operator)` | *absent* — it has `withdraw(shares, min_amounts_out, from)` |
| asset | `query_asset()` | *absent* |

That id predates ADR-021, when the adapter targeted DeFindex rather than the SEP-56 interface. The
adapter was rewritten; the address was never re-read.

**What this defeats.** Both ids deployed cleanly. `verify_deployment.sh` passed 32 of 32, because
every check it makes is about *wiring*: is the adapter bound to the right caller, does its allowlist
contain the address the manifest names, does the registry key resolve. All true. All useless — four
adapter instances are allowlisted to venues that cannot answer them, and the first user call would
be the first thing to notice.

**Decision.** `scripts/check_venues.sh`, run inside `verify_deployment.sh`. For every adapter in the
manifest it downloads the venue's spec and asserts the entry points that adapter's
`#[contractclient]` trait declares are present with matching arity. Against the live deployment it
fails on all four instances, which is the correct answer.

The two ids are removed from `deploy/testnet.env.example` rather than corrected, because no
replacement is known: `FORT_SOROSWAP_ROUTER` and `FORT_SEP56_VAULT` are now empty, and a fresh
deployment skips those legs loudly. The Aquarius id is kept under `FORT_AQUA_ROUTER`, labelled for
what it is — `aqua-lp-adapter` is the adapter that matches it, and nothing wires it today.

**The mainnet consequence, which is the serious one.** `docs/mainnet-deployment.md` listed
`CBQDHNBF…PCKWC6QUK` as "Soroswap router". Per §6.3 that is the Aquarius **mainnet** router. The
mainnet table said "re-read every id on the day" and the table itself was wrong — following it would
have allowlisted Aquarius as Soroswap on mainnet, with real money behind it. `check_venues.sh` now
runs inside the verification that Phase 2 of that document gates on, so the instruction is
mechanical rather than a reminder.

**The pattern, for the third time in two days.** ADR-038 (a spec nothing local read), ADR-039 (a
deployment invariant nothing could read), and now a venue nobody asked what it was. Each was
invisible to 639 passing tests because each is a fact about the world outside the repository, and
the repository's only instrument for reading that world is a deployment. The instrument now has
three gauges on it.

**Consequence for the test tier.** `FORT_POOL` is optional, and the Blend journeys skip loudly when
it is absent, so a partial deployment yields exercised journeys instead of a suite that refuses to
start. Two bugs in the tier itself surfaced the moment it ran against a live network: `preflight`
asserted `key_soroswap` on the *vault* (`deploy.sh` registers swap venues on the swap router and the
executor, never the vault — wrong even against a complete deployment), and it compared the router's
`G…` keeper to the identity *alias* in the env file. Both fixed; `preflight` passes.

---

## ADR-041 — The Aquarius leg, and venue configuration that a partial deployment can satisfy

**Status:** Accepted (2026-08-19)

**Context.** ADR-040 left the deployment with no venue it could call: the soroswap and sep56 legs
were wired to contracts that answer neither adapter. Aquarius, meanwhile, was the one venue whose
identity had been *proven* — its router had just been used to swap 100 XLM for 71.59 USDC to fund
the test account — and `aqua-lp-adapter` was written against exactly it. Comparing the adapter's
`#[contractclient]` trait to the live spec, all five signatures match to the argument:
`deposit/5`, `withdraw/5`, `claim/3`, `share_id/2`, `get_pools/1`.

**Decision.** `deploy.sh` wires an Aquarius leg when `FORT_AQUA_ROUTER` is set: one
`aqua-lp-adapter` bound to the **strategy executor**, allowlisting one pool by **pair and index**
(ADR-014), registered under `FORT_KEY_AQUA`.

The executor and nowhere else. `fort-vault` dispatches `Action::Supply` and `Action::Withdraw`
only, so an LP adapter behind a vault entry is unreachable by construction; the executor names its
action per `Step`, which is what `AddLiquidity`, `RemoveLiquidity` and `ClaimRewards` require.

`verify_deployment.sh` learns the shape too, because Aquarius has no list of venue addresses to
read: the adapter holds one `router()` and an allowlist of hashed pair+index keys, so the check is
`router == target` plus `pool_allowed(tokens, index)`.

**The configuration lesson, which is the general one.** The tier-9 suite hard-required `FORT_POOL`
and `FORT_DEX`. Both are venues, and after ADR-040 a *correct* deployment has neither — so the
suite refused to start against the most correct deployment this repository has ever produced. Venue
configuration is now uniformly optional: `pool`, `dex` and `aqua` are `Option`, journeys call
`require_pool` / `require_dex` and skip loudly, and `preflight` asserts a registry key only when the
same input `deploy.sh` used is present.

Asserting a venue unconditionally is how `preflight` failed three times in a row against three
different, each-time-more-correct deployments. A test tier that cannot express "this deployment
does not have that" can only be run against a complete one, and a complete one is exactly what the
venue research does not yet permit.

**Consequences.** Run 5 verifies 20 passed / 0 failed, `check_venues.sh` passes for the first time,
and `./scripts/e2e.sh` is 6 passed / 0 failed. The deployment now has one venue integration whose
identity is proven and whose interface is checked mechanically on every verification.

---

## ADR-042 — A leg that rounds to nothing is refused by the contract that emptied it

**Status:** Accepted (2026-08-19)

**Context.** The property tier generated a deposit that reverts for a reason no caller could have
predicted:

```text
shrinks to total = 51, blend_bps = 1, fee_bps = 197
```

Worked through on the failing case in the trace — `total = 353`, `fee_bps = 198`:

| | |
|---|---|
| fee | `353 × 198 / 10000` = **6** |
| net | **347** |
| weights | the caller's entry amounts, `[1, 352]` — both positive, both legal |
| small leg's share | `347 × 1 / 353` = **0** |

The vault dispatched that zero. Every adapter refuses a non-positive amount with
`AdapterError::AmountConversion` (#608), so the whole deposit reverted — with an error raised by the
adapter, in the adapter's number space, naming an amount the caller never passed. The caller's own
entry amounts were checked and were fine: `NonPositiveEntryAmount` fires on the input, and the input
was `1`.

The gap is that **entry amounts are weights, and the fee comes off the top before they are
applied.** An entry that is small relative to the total is allocated nothing once any fee is set.
The same arithmetic exists in `fort-swap-router`, where the shares are basis points and the amount
being split is *measured* rather than given — so a caller there cannot know in advance either.

**Decision.** Both contracts check each computed share before dispatch and refuse a zero with their
own typed error: `VaultError::EntryRoundsToZero` (140) and `SwapRouterError::EntryRoundsToZero`
(240).

This is not a new idea in this codebase — `fort-strategy-executor::resolve` has always refused a
step whose resolved amount is non-positive (`NonPositiveStepAmount`), for exactly this reason. The
executor computes an amount and guards it; the vault and the router computed an amount and did not.
ADR-042 is the executor's rule applied where the same arithmetic happens.

**Why refuse rather than skip.** Silently dropping an empty leg would mean a deposit that fans into
three protocols quietly becoming one that fans into two, with the value redistributed by the
remainder rule — a different transaction than the one signed, and I12 would still "hold". A caller
who asked for a leg gets it or gets an error.

**Tests.** `an_entry_whose_share_rounds_to_zero_is_refused_by_the_vault` reproduces the generated
case exactly and asserts the fee and transfer roll back with it;
`a_share_of_exactly_one_unit_still_dispatches` pins that the guard rejects the empty leg and nothing
else; `a_bps_share_that_rounds_to_zero_is_refused_by_the_router` is the swap-router sibling. With
the guard removed the first fails on the old behaviour, confirmed.

The property's assumption now covers the *post-fee* shares. Its comment claimed "at least one unit
each side, so both legs are real legs" while only guaranteeing that of the gross weights — the
intent did not survive the fee, which is exactly the defect it then found. The refusal is asserted
in the unit tier; the property stays about the arithmetic of a deposit that goes through.

**Consequences.** `fort-vault` 61,164 → 61,880 bytes (47% of cap), `fort-swap-router` 52,546 →
53,242. Both are deployed contracts, so the change reaches a live network only through a redeploy or
a timelocked upgrade. The `proptest-regressions` file that pinned the case is **gone**, deliberately:
the property now assumes the case away, so replaying that seed would hit `prop_assume!` and pass
without exercising anything. The case itself is preserved where it still bites — as
`an_entry_whose_share_rounds_to_zero_is_refused_by_the_vault`, with the generated numbers written
into the test. A seed is evidence only while the generator can still reach the input; a unit test is
evidence permanently.
