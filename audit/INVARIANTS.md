# Invariants I1–I12, restated for Soroban

**Phase 10, task 6.** Each of the twelve invariants that define FORTRESS, restated in terms
of Soroban's execution model, and mapped to the specific test that enforces it. **An
invariant with no test is a gap and is listed as one.**

Two of the twelve do not survive translation unchanged. Saying so precisely is more useful
than claiming a clean port: I7 changes shape because Soroban has no approve-then-revoke
idiom, and I3 acquires a bound the EVM version did not have.

---

## I1 — Statelessness

**Soroban form.** After any user-facing call, the contract's balance of every token the
call touched is zero. Asserted at runtime, inside the contract, not only in tests — a sweep
that silently misses a token is the exact bug this exists to prevent, and tests only cover
the token sets somebody thought to enumerate.

**Enforced by** `fort_common::sweep::assert_zero_balances`, called at the end of every
value-moving entry point.

**Tests.**
- `tests/invariant/tests/flows.rs::i1_i4_a_deposit_never_strands_value_in_any_contract` — swept over generated splits
- `tests/invariant/tests/stateful.rs` — after **every** step of a 60-step random sequence, over 11 contracts × 3 tokens
- `tests/property/tests/vault.rs`, `router.rs`, `strategy.rs` — generated amounts and plans
- `tests/adversarial/tests/tokens.rs` — under a token that fails, lies, or moves nothing

**The one exception,** `fort-cross-chain-router`, is not exempt from accounting — it is held
to a stricter equation instead. See I4.

## I2 — Direct delivery

**Soroban form.** Output goes to the end user. Free for **DirectReceiver** venues, whose
entry point names a receiver; enforced by an explicit sweep for **ActorOnly** venues, where
the adapter must act as itself and then forward (ADR-003).

**Tests.** Each adapter's unit tier asserts the beneficiary; `tests/integration/tests/journeys.rs`
asserts it across contract boundaries. A position output **must** target the user
(`PositionMustTargetUser`) — pooling collateral in a contract address would let one user's
borrow liquidate another's deposit (ADR-004).

## I3 — Atomicity

**Soroban form.** A multi-step strategy completes or reverts — and, unlike the EVM version,
it is **bounded by transaction resource limits rather than by gas**. `MAX_STEPS = 20`,
derived from measured footprint, not assumed.

**Tests.**
- `tests/property/tests/strategy.rs::a_plan_is_all_or_nothing` — generated plans, unsatisfiable final leg, seed returns
- `tests/adversarial/tests/tokens.rs::a_token_that_dies_mid_flow_leaves_nothing_behind` — the host rolls back the first transfer too

**Gap.** No test executes a 20-step strategy: the test host's auth recorder exhausts its own
budget at ~6 distinct venues (`docs/resource-budget.md`, caveat 2). The cap rests on
extrapolation from constant per-leg deltas. Only tier 9 closes this.

## I4 — No trapped funds

**Soroban form.** Every residual is swept to the user before the call ends, from a sweep set
built **before** the work runs — a set assembled afterwards is a set derived from what
happened to succeed.

**Enforced by** `sweep::sweep_many`, deduplicated.

**Tests.** As I1, plus `tests/property/tests/strategy.rs::a_partial_step_returns_its_remainder`.

**For the escrowing contract** the invariant becomes an equation, checked after every
transition: `balance == escrowed + pending_withdraw`, with each side recomputed from the
request records rather than trusted.
→ `tests/invariant/tests/escrow.rs::escrow_accounting_survives_arbitrary_interleavings`.

## I5 — Allowlisted external calls

**Soroban form.** Address **and** entry point, both owner-controlled. The entry-point half
matters because the EVM finding was an address allowlist that still forwarded arbitrary
calldata; here `AdapterParams` is a closed typed enum, so there is no calldata to forward,
and the flash receiver additionally allowlists `(contract, function)` pairs.

**Tests.** `tests/adversarial/tests/allowlists.rs` — an unallowlisted pool, share vault and
DEX router, each refused before value moves, each asserted on balances.

## I6 — Caller data cannot inflate amounts

**Soroban form.** **Unrepresentable**, not merely checked: `AdapterParams` carries shape
(`AmountSource::Bps`, `Full`, `FromInput`) and never a raw `i128` (ADR-005). What reaches a
backend is a figure the protocol measured.

**Tests.** The type system, plus `tests/property/tests/router.rs` (the router splits the
measured swap output, not the requested input) and NM-102's regression tests (escrow records
what arrived).

## I7 — Approval hygiene — **CHANGED SHAPE**

**EVM form.** Approve exactly, revoke in the same transaction.

**Soroban form.** There is normally nothing to approve: a contract authorizes one
sub-invocation as itself and the grant dies with the call frame. The invariant becomes
*what the signed auth tree permits*, which is asserted directly.

**One exception, and it is real.** Blend settles a flash loan by pulling from the position
owner, who is a user and not a contract that can authorize as itself (ADR-025). So
`leverage-executor` and `exit-executor` ask the user for a genuine allowance — scoped to the
exact amount, cleared in the same call, and the clearing **verified** rather than assumed
(`AllowanceNotCleared`).

**Tests.** `tests/auth/tests/leverage.rs` — the tree shape, the amount, the spender, and the
clearing.

## I8 — Slippage bounds

**Soroban form.** Every value-converting leg carries a floor and fails below it. Where the
venue has no native `min_out` (Sushi), the adapter's own balance-delta check supplies it.

**Tests.** Stated as an **equivalence**, not one direction — a test that only proves "a bad
rate reverts" is satisfied by a contract that reverts on everything:
- `tests/property/tests/vault.rs::a_slippage_floor_is_exactly_the_boundary`
- `tests/property/tests/router.rs::the_swap_floor_is_exactly_the_boundary`

**Gap.** For a `ValueKind::Position` output there is no balance to measure, so the floor
rests on the adapter's self-report (ADR-023). Bounded by the owner-controlled registry;
named in `THREAT-MODEL.md`.

## I9 — Admin actions bounded and observable

**Soroban form.** Fee capped at `MAX_FEE_BPS = 500` and timelocked (12h–7d, 48h window);
upgrade behind the same timelock; two-step ownership; every admin action emits.

**Tests.** `tests/adversarial/tests/admin.rs` — the fee cap, the delay, the two-step
takeover, and an 18-entry-point sweep by an outsider signing their own tree.

## I10 — Emergency controls

**Soroban form.** Pause halts user entry points but **not** claims or refunds: freezing a
user's own committed funds is what a pause exists to prevent, not to cause (ADR-027).
Rescue is bounded by arithmetic — `unspoken_for = balance − escrowed − pending` — rather
than by policy.

**Tests.** `tests/adversarial/tests/admin.rs::a_stolen_owner_key_cannot_rescue_escrowed_or_committed_funds`;
the live pause probe in `tests/invariant/tests/stateful.rs`.

## I11 — Registry consistency

**Soroban form.** The entry map and the key list never disagree; unknown keys are typed
errors. Every mutation touches both, and `remove` drops the key in the same call that
deletes the entry.

**Tests.**
- `tests/property/tests/registry.rs` — arbitrary operation sequences against a model, checked after **every** operation
- `tests/invariant/tests/stateful.rs` — registry mutations interleaved with user traffic

## I12 — No dust

**Soroban form.** Proportional splits assign the remainder to the last entry, so the parts
sum to the total exactly. Two forms: by weights (the vault, after a fee) and by basis points
(the router, over a measured swap output).

**Tests.** `tests/property/tests/math.rs` — 2,048 generated cases per property, with floor
rounding asserted as *arithmetic* rather than inferred from endpoint behaviour, plus
`tests/invariant/tests/mutants.rs`, where a deliberately round-up implementation must fail
the same check the real one passes.

---

## Gaps, listed rather than glossed

| Invariant | Gap | What would close it |
|---|---|---|
| I3 | Nothing executes at `MAX_STEPS`; the cap is extrapolated from constant per-leg deltas | Tier 9 on testnet |
| I8 | A position output's floor rests on the adapter's self-report | Nothing local can close it — it is a trust boundary, and it is named |
| I1–I12 | Every venue behaviour is a *reading* of a deployed contract, and five items in `docs/venue-assumptions.md` sit at ASSUMED | Tier 9; the highest-value single item is Sushi's token pull |
| — | No migration hook exists, so "storage version is checked on upgrade" is untested | The first upgrade that changes a layout |
| — | No line-coverage figure: neither `cargo-llvm-cov` nor `cargo-tarpaulin` is installed here | Install either; Phase 9 acceptance asks for ≥90% |
| — | `cargo mutants` has not run; mutation evidence is the hand-rolled harness in `tests/invariant/tests/mutants.rs` | Install `cargo-mutants` |
