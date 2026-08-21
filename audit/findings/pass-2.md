# Audit pass 2 — verification

**Phase 10, task 5.** Every finding from `pass-1.md`, re-checked after the fixes, plus what
the second pass over the changed code turned up.

The rule this pass is held to: **no finding is marked resolved without a test that fails on
the old code.** For each fix below, the guard was temporarily removed, the suite re-run, and
the failure output recorded here.

## Status

| ID | Severity | Status | Regression test | Fails on old code? |
|---|---|---|---|---|
| NM-101 | HIGH | **Resolved** | 4 tests in `contracts/fort-cross-chain-router/src/test.rs` | verified below |
| NM-102 | MEDIUM | **Resolved** | 2 tests in `tests/adversarial/tests/tokens.rs` | verified below |
| NM-103 | LOW | **Carried**, justified | `a_silent_token_cannot_take_anything_from_a_user_or_strand_it` pins the safe part | n/a |
| NM-104 | LOW | **Resolved** (documentation) | n/a — the finding was the absence of a statement | n/a |
| NM-105 | INFO | **Carried** | n/a | n/a |

**Zero unresolved Critical or High.**

---

## NM-101 — verified resolved

Guard temporarily removed from `bridge_deposit`:

```console
$ cargo test -p fort-cross-chain-router      # with the destination comparison deleted
---- test::a_keeper_cannot_redirect_a_deposit_to_another_recipient stdout ----
assertion `left == right` failed: a keeper redirected an escrowed deposit to its own recipient
---- test::a_keeper_cannot_send_a_deposit_to_a_different_chain stdout ----
assertion `left == right` failed: a keeper bridged to a chain the sender never asked for
---- test::a_keeper_cannot_swap_the_receive_token stdout ----
assertion `left == right` failed: a keeper changed what the sender receives on the far chain
test result: FAILED. 38 passed; 3 failed
```

Guard restored:

```console
$ cargo test -p fort-cross-chain-router
test result: ok. 41 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out
```

The fourth test, `a_matching_bridge_call_still_goes_through_with_the_senders_destination`,
passes in both states by design — it exists so the other three cannot be satisfied by a
router that refuses every bridge attempt, and it reads the mock bridge's log to confirm the
recipient, chain and receive token actually handed over are the sender's.

**Re-checked in pass 2:** the comparison runs *before* the adapter call and before any
balance moves, so a mismatch costs the keeper a failed transaction and nothing else; the
request stays `Pending` and remains bridgeable to the right destination. Asserted in the
first test.

---

## NM-102 — verified resolved

`received` temporarily replaced with the requested `amount`:

```console
$ cargo test -p fort-adversarial --test tokens     # with the measurement bypassed
test escrow_records_what_arrived_not_what_was_asked_for ... FAILED
  assertion `left == right` failed: escrowed 10000 against a real balance of 9900 —
  the router is accounting for value it never received
test a_short_deposit_can_still_be_refunded_in_full ... FAILED
  (traps inside refund_deposit: the transfer exceeds the router's balance)
test result: FAILED. 8 passed; 2 failed
```

Measurement restored:

```console
$ cargo test -p fort-adversarial --test tokens
test result: ok. 10 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out
```

**Re-checked in pass 2 — three things the fix could have broken, each traced:**

1. **Does `bridge_deposit` still balance?** It compares the router's own balance delta
   against `record.amount`, and `record.amount` is now the *received* figure. The router is
   debited the full amount it transfers out, so the delta matches. Confirmed by the
   existing bridging tests, unchanged.
2. **Can a zero-delivery deposit still create a record?** No — `require_positive(received)`
   refuses, so a silent token cannot make the contract write a storage entry for free. This
   is a strictly new guard the pre-fix code did not have.
3. **Does the tier-7 escrow state machine still converge?** Yes: 3 tests, 4 seeds, 120 steps
   each, plus the lifecycle-coverage assertion. `balance == escrowed + pending` after every
   transition.

**Cost, and the gate that caught it.** The fix pushed `deposit` from 480,782 to 611,873
instructions, which failed `CCR_DEPOSIT`'s tier-5 ceiling. The ceiling was raised
deliberately to 1,000,000 with the reasoning recorded in `docs/resource-budget.md` and in
the constant's own doc comment. Footprint and write entries did not move; write bytes went
from 1,188 to 1,312 for the two new recorded fields.

---

## NM-103 — carried, with justification

Unchanged and deliberate. The vault's base asset is owner-configured, so the hostile case
requires a compromised owner who already has better options; the merely-unusual case
(fee-on-transfer) reverts the whole call rather than losing value, and
`a_silent_token_cannot_take_anything_from_a_user_or_strand_it` pins that outcome.

Fixing it changes what the protocol fee is computed on and what `Deposited` reports, on
every deposit. That is a design change with its own regression surface. Recorded in
ADR-034 and left to whoever decides whether non-standard base assets are ever in scope.

**Carried, not ignored:** the difference is that the behaviour is now written down in three
places (the ADR, the finding, and the test's doc comment) and has a test asserting the part
of the claim that does hold.

---

## NM-104 — resolved as documentation

`leverage-executor` and `exit-executor` now say in their module headers that they are
deliberately not upgradeable, why (they are the only contracts holding a standing user
allowance, and an upgradeable contract holding one is the shape of the EVM audit's open
HIGH), and what the remedy is instead (pause, redeploy, re-point). Repeated in
`THREAT-MODEL.md` under blast radius.

No code change: the asymmetry was the right call and only its silence was the finding.

---

## NM-105 — carried

Unchanged. On-chain the approve to an unallowlisted `params.pool` is rolled back with the
failing transaction; what remains is that a wallet rendering the auth tree shows an address
the protocol has not vetted. A fix means a second allowlist in the executor duplicating the
adapter's, which creates a second place the truth lives — worse than the finding.

---

## New in pass 2

The second pass over the changed code produced **no new findings**. What it did produce:

- The four NM-101 tests are the first in the repository to call `bridge_deposit` with
  parameters that disagree with the request. The tier-8 keeper suite's conclusion — "a
  keeper can grief but not take" — was correct for the inbound path and wrong for the
  outbound one, and `tests/adversarial/tests/keeper.rs` now sits alongside a case that
  proves the outbound half too.
- `TokenBehaviour::TransferBps` (fee-on-transfer) is a new attacker capability in
  `fort-testkit`, and it is worth running against the vault and the swap router as well.
  Recorded as follow-up work rather than done here, because those two paths are covered by
  NM-103's analysis and adding tests for a behaviour they already handle would be padding.

## Final verification

```console
$ cargo test --workspace
test result: ok. 631 passed; 0 failed; 8 ignored

$ cargo clippy --workspace --all-targets -- -D warnings
Finished `dev` profile

$ cargo deny check
advisories ok, bans ok, licenses ok, sources ok

$ cargo audit
Scanning Cargo.lock for vulnerabilities (252 crate dependencies)  — 0 vulnerabilities
```
