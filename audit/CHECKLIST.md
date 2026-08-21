# Soroban audit checklist

**Phase 10, task 1.** A checklist for *this* execution model, not a Solidity one with the
names changed. Items a Soroban contract cannot get wrong (re-entrancy at the host level,
storage-slot collisions in a proxy) are absent; items with no EVM counterpart (TTL, auth
trees, invoker-contract authorization) carry the most weight.

Each item is written so the answer is checkable against code or a test, and names the
FORTRESS mechanism that satisfies it. `→` points at the evidence.

---

## 1. Authorization

- [x] Every entry point that mutates state or moves value calls `require_auth` on the
      address whose value moves — not on a bystander.
      → `tests/auth/` asserts the required tree for every user-facing entry point.
- [x] No entry point authorizes a *different* address than the one being debited.
      → `a_third_party_cannot_*` tests, one per contract.
- [x] Auth is not satisfiable by a third party: naming somebody as `user` does not spend
      their balance. → tier 3 "substitution" tests.
- [x] Sub-invocation authorization is scoped as narrowly as the venue allows.
      → adapters authorize one sub-invocation as themselves; the grant dies with the frame.
- [x] No over-broad "authorize as current contract": every use names one call, one amount.
      → `blend-supply-adapter`, `soroswap-adapter`; `test_auth` fails if the grant is removed.
- [x] Contract-to-contract calls bind a single expected caller, checked by comparison
      *before* `require_auth`. → `fort_interfaces::base::require_caller`;
      `an_adapter_refuses_every_caller_but_its_own`.
- [x] Two privileged roles (owner, keeper) are distinguished — a check for one must not
      admit the other. → `auth_keeper` compares against both deliberately; documented.
- [ ] **Standing allowances are the exception, and each is justified in writing.**
      → one exists: the Blend flash settlement (ADR-025). Granted for the exact amount,
      cleared in the same call, and the clearing is *verified* (`AllowanceNotCleared`).

## 2. Storage and TTL

- [x] Every persistent entry has a named extension policy.
      → `tests/storage/tests/policy.rs` sweeps every key of every contract.
- [x] TTL is extended on **read** as well as write, wherever a read path exists that no
      write accompanies. → ADR-031; `ttl::touch_persistent`.
- [x] No unbounded growth in instance storage. Per-user data lives in persistent entries
      keyed by id, never in a growing `Vec` in the instance. → ADR-027 D2.
- [x] Archival of any entry cannot strand user funds — and the claim is tested, not
      asserted. → `tests/storage/tests/restoration.rs`; protocol 23 restores automatically.
- [x] No key collisions across modules: every contract's key enum is private and prefixed.
      → `VaultKey`, `Key`, `CommonKey` are distinct enums in distinct contracts.
- [ ] Storage version is checked on upgrade and the migration hook is idempotent.
      → `version()` exists on every upgradeable contract; **no migration hook exists yet**,
      because no upgrade has changed a layout. Listed as a gap in `INVARIANTS.md`.

## 3. Upgrade

- [x] Upgrade is timelocked, with a minimum delay and an execution window.
      → `fort_common::timelock`, 12h–7d, 48h window.
- [x] Upgrade emits on queue, on execute and on cancel.
- [x] There is no path to upgrade that skips the timelock.
      → `upgrade::execute_upgrade` consumes a queued hash or fails;
      `a_stolen_owner_key_cannot_upgrade_immediately`.
- [x] A queued action cannot be silently replaced: queueing while one is pending fails.
- [ ] **Which contracts are upgradeable at all is a deliberate, documented choice.**
      → four are; `leverage-executor` and `exit-executor` are **not**. Finding NM-104.

## 4. Arithmetic

- [x] `overflow-checks = true` in the release profile.
- [x] Every arithmetic path uses checked operations with a typed error, not a trap.
      → `fort_common::math`.
- [x] No truncating casts between integer widths; every `i128 ↔ u128` boundary is
      range-checked first. → `math::i128_to_u128` / `u128_to_i128`; clippy `cast_*` hits
      triaged in `pass-1.md`.
- [x] Rounding always favours the protocol. Asserted as arithmetic, not inferred from
      endpoints. → `tests/property/tests/math.rs::bps_of_rounds_down_everywhere`.
- [x] BPS math conserves totals exactly; the remainder goes to the last entry.
      → I12 property tests, both split forms.

## 5. Panics

- [x] No `unwrap`, `expect`, direct indexing, slicing or panicking division in contract
      code. → `#![no_std]` crates compile under `-D warnings`; every fallible read returns
      a typed error.
- [x] Every decode of caller-supplied data is fallible — and in FORTRESS there is no
      decode at all: `AdapterParams` is a closed typed enum (ADR-006), so a malformed
      parameter is a type error at the host boundary rather than a panic path.

## 6. Token assumptions

- [x] Decimals verified per asset rather than assumed. → 7 for classic assets, RESEARCH.md §5.
- [x] `transfer` is allowed to fail, and a failure leaves nothing behind.
      → `a_token_that_refuses_transfers_takes_nothing`.
- [x] A transfer that succeeds is not evidence that value moved: balances are re-read.
      → `the_router_measures_its_pull_rather_than_trusting_it`; finding NM-102 fixed the
      one place this was not true.
- [x] A token that fails on the *second* transfer cannot leave a call half-done.
      → `a_token_that_dies_mid_flow_leaves_nothing_behind`.
- [x] Issuer powers are documented per asset: USDC on Stellar is `auth_revocable: true`,
      `clawback_enabled: false`. → `THREAT-MODEL.md`, RESEARCH.md §5.
- [ ] The consequence of a freeze **during** the escrow window is stated and accepted.
      → yes, in the cross-chain router's module header. Nothing in the contract can
      prevent it.

## 7. External calls

- [x] Both the target address **and** the callable entry point are allowlisted.
      → `fort_common::allowlist`; `blend-flash-receiver` allowlists `(contract, fn)` pairs.
- [x] A caller-supplied venue address that is not allowlisted is refused before value moves.
      → `tests/adversarial/tests/allowlists.rs`, one test per adapter class.
- [x] Caller-supplied amounts never reach a backend unchanged; the protocol overrides with
      a measured figure. → ADR-005: `AdapterParams` carries shape, never magnitude.
- [x] Return values are verified by an independent measurement, never trusted.
      → ADR-007 delta checks; `hostile_adapter` proves each one fires.
- [ ] Where a measurement is impossible, the trust is named. → a `ValueKind::Position`
      output has no balance to measure, so `min_out` rests on the adapter's report. The
      adapter is owner-registered; recorded in `THREAT-MODEL.md`.
- [x] **A keeper's operational parameters cannot redirect a user's value.**
      → finding NM-101; destination is recorded at deposit and compared at bridge time.

## 8. Residuals

- [x] Every entry point ends with a zero-balance assertion over every token it touched.
      → `sweep::assert_zero_balances`; the sweep set is built *before* the work, from
      declared tokens, so it cannot be derived from what happened to succeed.
- [x] The one contract that deliberately holds value accounts for it in named
      accumulators, and `balance == escrowed + pending` is asserted after every state
      transition. → `tests/invariant/tests/escrow.rs`.

## 9. Access control

- [x] Two-step ownership: propose, then accept by the proposed address.
      → `an_ownership_takeover_needs_the_new_owner_to_accept`.
- [x] Owner and keeper are separate roles with separate rotation.
- [x] Every setter validates its input (positive amounts, bounded BPS, known keys).
- [x] Every admin action emits.
- [x] Rescue can never reach accounted user funds — by arithmetic, not by policy.
      → `storage::unspoken_for`; `a_stolen_owner_key_cannot_rescue_escrowed_or_committed_funds`.
- [x] Pause halts user entry points but **not** claims or refunds. Freezing a user's own
      committed funds is what a pause exists to prevent. → ADR-027.

## 10. Events

- [x] Every state change and every value movement publishes.
- [x] Topics carry the actor and the request id — the event log is the only index of
      cross-chain requests (ADR-027 D2), so an unindexed event would strand its record.
- [x] Events record what *happened*, not what was asked for: the escrow event carries the
      measured amount. → finding NM-102.

## 11. Determinism

- [x] No reliance on map or vec iteration order where it affects value. Splits are indexed
      by position, and the remainder is assigned to a named entry rather than to whichever
      one iteration reached last.
- [x] No reliance on ledger timestamp beyond coarse timelocks (12h minimum) and
      caller-supplied deadlines.
- [x] Request ids derive only from contract-owned and network-owned values.
      → `sha256(domain ‖ sender ‖ nonce ‖ network_id)`; the caller-supplied nonce that
      caused NM-010 on EVM is gone.

---

## What this checklist deliberately does not contain

**Re-entrancy guards.** Soroban prohibits contract re-entry at the host level, which is
why the flash-loan path needs *two* contracts rather than a `nonReentrant` modifier
(ADR-026). A checklist item asking "is there a re-entrancy guard" would be answered "no,
and correctly so" everywhere, which teaches a reviewer nothing.

**Storage gaps and proxy layout.** There is no proxy. Upgrade replaces the WASM in place
and storage keys are explicit, so the EVM discipline around inherited storage layout has
no counterpart. What replaces it is item 2's last line — a version and a migration hook —
and that one is still open.
