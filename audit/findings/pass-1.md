# Audit pass 1 — findings

**Phase 10.** Three passes over `contracts/` and `crates/fort-common`, fused:

- **Pass A — logic / first principles.** Every line questioned: why is this here, what
  breaks if it is deleted, what is assumed about the caller, what happens if two calls
  are reordered.
- **Pass B — state inconsistency.** For every piece of state, its coupled counterpart:
  escrow accumulator ↔ request status, registry map ↔ key list, pending fee ↔ timelock
  slot, recorded amount ↔ actual balance.
- **Pass C — fusion.** Pass A's assumptions against Pass B's coupled pairs.

Two of the four findings below came out of the fusion pass and neither alone would have
surfaced them: NM-101 is an *assumption* (the keeper's parameters are operational) meeting
a *coupled pair* (what the sender recorded ↔ what the bridge is told), and NM-102 is the
same shape one layer down (what was requested ↔ what arrived).

## Summary

| ID | Severity | Component | Title | Status |
|---|---|---|---|---|
| NM-101 | **HIGH** | `fort-cross-chain-router` | The destination of an escrowed deposit is chosen by the keeper, not the sender | **Fixed** |
| NM-102 | **MEDIUM** | `fort-cross-chain-router` | Escrow is credited with the requested amount, not the amount that arrived | **Fixed** |
| NM-103 | LOW | `fort-vault` | `deposit` splits the requested total rather than a measured one | Carried, with justification |
| NM-104 | LOW | `leverage-executor`, `exit-executor` | Two contracts are not upgradeable, and nothing says so | **Fixed** (documented) |
| NM-105 | INFO | `leverage-executor` | The user is asked to approve a caller-named spender before it is allowlisted | Carried |

**Counts: 0 Critical, 1 High, 1 Medium, 2 Low, 1 Info.**
Both the High and the Medium are fixed with regression tests. See `pass-2.md`.

---

## NM-101 — HIGH — The destination of an escrowed deposit is chosen by the keeper, not the sender

**File:** `contracts/fort-cross-chain-router/src/lib.rs`, `deposit` and `bridge_deposit`
(pre-fix lines 189–300).
**Discovered by:** fusion. Pass A asked what `BridgeParams` is *for*; Pass B asked what the
`DepositRequest` record is coupled to.

### Problem

`deposit(sender, token, amount, dest_chain)` recorded the destination **chain** and nothing
else. The address the funds land on, and the token they arrive as, were taken from the
keeper's `BridgeParams` at `bridge_deposit` time:

```rust
// pre-fix — nothing compares params to the record
let mut record = storage::get_deposit(&env, &id)?;
if record.status != DepositStatus::Pending { return Err(IllegalTransition); }
// ... straight into the adapter with the keeper's params
&AdapterParams::Bridge(params),
```

`params.recipient`, `params.receive_token` and even `params.dest_chain` were never compared
with the request. A keeper could bridge any pending deposit to any address on any chain.

### Why every existing check passed

This is what makes it a fusion finding rather than a missing `require`. Each defence in the
function does its job and none of them is about the destination:

| Check | What it proved | Why it does not help |
|---|---|---|
| router balance delta == `record.amount` | the router handed over exactly the escrow | it went *somewhere*, correctly |
| adapter's bridge allowlist | the bridge contract is owner-approved | Allbridge is still Allbridge |
| `outcome.kind == ValueKind::None` | nothing stayed on this chain | true, and that is the problem |
| `DepositBridged` event | the movement is observable | the event recorded the sender, not the recipient |

The tier-8 keeper suite concluded "a keeper can grief but not take". That conclusion was
correct for the inbound path and **wrong for the outbound one**, because no test had ever
called `bridge_deposit` with parameters that disagreed with the request.

### Exploit

1. Users deposit; the router escrows, say, 500,000 USDC across ten `Pending` requests.
2. The keeper key is compromised — the actor the phase brief names explicitly, and the one
   most exposed, since it signs continuously from a hot process.
3. The attacker calls `bridge_deposit` on each id with `recipient` set to an address they
   control on chain 2 (or any chain they prefer).
4. Every call succeeds. Escrow is debited, requests move to `Completed`, events emit.
5. There is no recourse: `Completed` is terminal, and this chain has nothing left to give.

Blast radius: every deposit sitting in `Pending`. No owner action, no timelock, no delay.

### Fix

Record the destination when the sender escrows, and compare it when the keeper bridges.

```rust
// types.rs — the sender's choice, stored
pub struct DepositRequest {
    // …
    pub recipient: BytesN<32>,
    pub receive_token: BytesN<32>,
}

// lib.rs — bridge_deposit, before anything moves
if params.recipient != record.recipient
    || params.receive_token != record.receive_token
    || params.dest_chain != record.dest_chain
{
    return Err(RouterError::BridgeDestinationMismatch);
}
```

`deposit` gains two arguments. The keeper keeps what is genuinely operational — which
bridge contract, how gas and fee are split — and loses what was never theirs.

### Regression tests

`contracts/fort-cross-chain-router/src/test.rs`:

- `a_keeper_cannot_redirect_a_deposit_to_another_recipient`
- `a_keeper_cannot_send_a_deposit_to_a_different_chain`
- `a_keeper_cannot_swap_the_receive_token`
- `a_matching_bridge_call_still_goes_through_with_the_senders_destination`

All four fail on the pre-fix code — the hostile calls **succeed** there — and the assertion
that catches it is on where the value went, not on the error.

---

## NM-102 — MEDIUM — Escrow is credited with the requested amount, not the amount that arrived

**File:** `contracts/fort-cross-chain-router/src/lib.rs`, `deposit`.
**Discovered by:** fusion. Pass B named the coupled pair `escrowed[token] ↔ router balance`;
Pass A asked what `deposit` assumes about the token, which is caller-supplied.

### Problem

```rust
// pre-fix
TokenClient::new(&env, &token).transfer(&sender, env.current_contract_address(), &amount);
storage::credit_escrow(&env, &token, amount)?;   // <- the requested figure
```

`token` is a **caller-supplied argument**: any asset at all, chosen per call, with no owner
in the loop. A fee-on-transfer or rebasing asset delivers less than it was handed, and the
accumulator then claims more than the contract holds.

That equation is the solvency of the one custodial contract in the protocol:

```text
router balance  ==  escrowed + pending_withdraw
```

### Consequence

- `refund_deposit` transfers `record.amount`. With an over-credited record, the transfer
  **traps for want of funds** — the sender's money is stuck with no path out, which is the
  precise failure the refund path exists to prevent.
- `unspoken_for` goes negative, so `rescuable` is wrong and the owner cannot clear the
  stray remainder either.
- The tier-7 invariant the whole escrow suite rests on stops holding — and did not catch
  this, because `fort_storage::Escrow` wires the router against a well-behaved Stellar
  asset.

Not rated higher because USDC on Stellar is not fee-on-transfer, so reaching it needs
either a non-standard asset in production use or a user who chooses one. Nobody else's
funds are touched: the accumulators are per-token.

### Fix

Measure.

```rust
let before = client.balance(&here);
client.transfer(&sender, &here, &amount);
let received = math::sub(client.balance(&here), before).map_err(map_common)?;
math::require_positive(received).map_err(map_common)?;
storage::credit_escrow(&env, &token, received)?;
// …and the record and the event both carry `received`, not `amount`.
```

`require_positive` on the delta is deliberate: a token that delivered nothing gets no
record, so an attacker cannot make the contract write a storage entry for free.

### Regression tests

`tests/adversarial/tests/tokens.rs`, against a new `TokenBehaviour::TransferBps` — a
fee-on-transfer token, the most common non-standard asset there is:

- `escrow_records_what_arrived_not_what_was_asked_for`
- `a_short_deposit_can_still_be_refunded_in_full`

Both fail pre-fix: the first with `escrowed 10000 against a real balance of 9900`, the
second by trapping inside the refund.

### Cost, and the gate that made it visible

The fix took `deposit` from 480,782 to 611,873 instructions, which **failed the tier-5
budget ceiling** and forced a deliberate raise with a note in `docs/resource-budget.md`.
Footprint and write entries did not move.

---

## NM-103 — LOW — `fort-vault::deposit` splits the requested total rather than a measured one

**File:** `contracts/fort-vault/src/lib.rs`, `deposit`.
**Discovered by:** Pass A, category "why does this function have a guard its siblings do
not". Four contracts pull an input token; two measure the pull and two do not.

| Contract | Input token chosen by | Measures the pull? |
|---|---|---|
| `fort-swap-router` | **the caller** | yes — `let held = in_token.balance(&here)` |
| `fort-strategy-executor` | the caller | effectively — `resolve` reads the live balance |
| `fort-cross-chain-router` | **the caller** | no → NM-102, now fixed |
| `fort-vault` | the **owner**, at `initialize` | no |

The vault transfers `total` from the user and then splits `total`, not a delta.

### Why it is LOW and carried rather than fixed

The base asset is owner-configured, so a hostile base asset means a hostile or compromised
owner — a different threat, bounded by the timelock, and one where far worse is already
available. With a merely *unusual* asset (fee-on-transfer), the vault holds less than it is
about to dispatch, so the last leg's transfer fails and the whole call reverts. That is a
denial of service, not a loss: `sweep::assert_zero_balances` still holds and the user keeps
their funds. Verified by `a_silent_token_cannot_take_anything_from_a_user_or_strand_it`.

Fixing it means splitting a measured delta instead of the requested total, which changes
what the fee is computed on and what the `Deposited` event reports — on every deposit. That
is a deliberate design change with its own regression surface, not a security patch, and it
belongs to whoever decides whether non-standard base assets are ever in scope. Recorded in
ADR-034.

---

## NM-104 — LOW — Two contracts are not upgradeable, and nothing said so

**Files:** `contracts/leverage-executor/src/lib.rs`, `contracts/exit-executor/src/lib.rs`.
**Discovered by:** Pass A, consistency. Four contracts expose `queue_upgrade` /
`execute_upgrade`; these two expose `version()` — implying an upgrade story — and no
upgrade path at all.

Not a vulnerability: an un-upgradeable contract is arguably the safer choice for the two
contracts that hold a standing user allowance mid-flight, since it removes the single
largest risk the EVM audit identified. The finding is that it was **undocumented**, so an
operator would discover it during an incident, which is the worst moment to learn that the
only remedy is pause plus redeploy plus re-point.

**Fix:** stated in `THREAT-MODEL.md` under blast radius, and in each contract's module
header. No code change: the asymmetry is deliberate and now says so.

---

## NM-105 — INFO — The user approves a caller-named spender before it is allowlisted

**File:** `contracts/leverage-executor/src/lib.rs`, `open`.

`params.pool` is caller-supplied, and the first thing `open` does is
`collateral.approve(&user, &params.pool, &min_collateral, …)`. The pool's allowlist check
lives in the flash adapter, which runs *after*.

On-chain this is safe: an unallowlisted pool makes the adapter call fail, the whole
transaction reverts, and the allowance is rolled back with it — there is no `try`/`catch`
in this path and no way to leave the grant standing. What survives is a **presentation**
problem: the user's signed auth tree contains `approve(spender = <arbitrary address>)`, so
a wallet showing the tree shows an address the protocol has not vetted.

Carried as INFO. A fix would mean the executor holding its own allowlist of pools, which
duplicates the adapter's and creates a second place the truth lives.

---

## False positives eliminated

Recording these matters as much as the findings: each was a plausible hit that did not
survive tracing.

| Candidate | Source | Why it is not a finding |
|---|---|---|
| `i as u32` truncation, 3 sites | clippy `cast_possible_truncation` | The loop index is over a `Vec` already bounded by `MAX_ENTRIES = 10` or `MAX_STEPS = 20`, both checked before the loop. A `usize` that could truncate would need 4 billion entries in a transaction bounded to 400 ledger entries. |
| `i128 as u128` sign loss | clippy `cast_sign_loss` | `math::i128_to_u128` returns `Err(IntegerConversion)` on a negative value on the line above the cast. The lint cannot see the guard. |
| `u128 as i128` wrap | clippy `cast_possible_wrap` | Same shape: `u128_to_i128` rejects `> i128::MAX` immediately above. |
| 30+ duplicate crate versions | `cargo deny check bans` | All in build/dev dependency graphs (`darling`, `syn`, `getrandom`), none in a deployed artifact. `advisories ok, bans ok, licenses ok, sources ok`; `cargo audit` reports zero vulnerabilities across 252 dependencies. |
| Position outputs trust the adapter's `amount_out` | Pass A | Real, and unavoidable: a venue-internal position has no balance to measure (ADR-023), so `min_out` on a position rests on the adapter's report. The adapter is owner-registered, so this is a trust boundary rather than a hole — named in `THREAT-MODEL.md`, and `hostile_adapter::LieAboutPosition` exists precisely to keep the callers' other checks honest. |
| `refund_deposit`, `claim_withdraw` and `fail_deposit` skip the pause check | Pass A | Deliberate, and correct: freezing a user's own committed funds is what a pause exists to prevent, not to cause (ADR-027). Pause stops *new* deposits and withdrawals only. |
| Fee and upgrade share one timelock slot | Pass B, coupled pair | `queue` refuses when an action is already pending, and `check` compares the action hash before consuming, so `execute_fee_change` cannot consume a queued upgrade or vice versa. A hash mismatch also leaves the pending action intact rather than clearing it. |
| `auth_keeper` accepts the owner | Pass A, access control | Deliberate (ADR-027 D3): a lost keeper key would otherwise freeze every in-flight request permanently. It does widen the owner's blast radius, and that is stated in `THREAT-MODEL.md` rather than dismissed. |
| Anyone may `deposit` any token, creating persistent entries | Pass A, griefing | Rent is charged to the writer, so the griefer pays for their own storage. Entries are keyed per token and per id; nothing shared degrades. |
| `sweep` refuses a negative balance | Pass A | Not dead code — a token reporting a negative balance is exactly the hostile-token class, and refusing is the right answer. |

---

## What pass 1 did not cover

- **The venue adapters' semantics.** Whether Blend's health check, Sushi's token pull and
  Aquarius's share tokens behave as the adapters assume is a question no local audit can
  settle; `docs/venue-assumptions.md` tracks each with its evidence level, and five items
  sit at ASSUMED. Tier 9 is what closes them.
- **Wasm-level cost.** Every instruction figure in this repository is a native floor.
- **The upgrade migration hook**, which does not exist because no upgrade has changed a
  storage layout yet. Listed as a gap in `INVARIANTS.md`.
