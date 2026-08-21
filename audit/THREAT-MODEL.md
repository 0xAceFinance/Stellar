# Threat model

**Phase 10, task 7.** Every actor that can touch FORTRESS on Stellar, what each can do, and
— more usefully — what each **cannot**. Written from what the code enforces, with the test
that holds each line honest.

The order is by blast radius, not by likelihood.

---

## Actor summary

| Actor | Can | Cannot | Bounded by |
|---|---|---|---|
| User | Spend their own funds; open and close their own positions | Touch anyone else's balance or position | `require_auth` on the address whose value moves |
| Keeper | Bridge, fail, lock and fulfil requests | Choose a destination; take escrow; block a refund | NM-101 fix; `fulfill` pulls from the keeper's own balance |
| Owner | Register venues, pause, rescue strays, queue upgrades, act as keeper | Move user funds; rescue accounted funds; upgrade without waiting | Timelock, `unspoken_for`, `require_auth` on the user |
| Adapter | Move what it was handed, report what it did | Be called by anyone but its bound caller; lie about a token output | Single-caller binding; balance-delta checks |
| External venue | Under-deliver, fail, revert | Be reached without an allowlist entry; keep an input silently | I5 allowlists; residual sweeps |
| Asset issuer | Freeze a trustline (USDC: `auth_revocable = true`) | Claw back (USDC: `clawback_enabled = false`) | Nothing in-contract — stated, not solved |
| Keeper with a stolen key | Grief: lock withdrawals, fulfil with dust, fail deposits | Redirect value, raid escrow, prevent refunds | Below |
| Owner with a stolen key | Everything the owner can, instantly except upgrade | Spend user funds; take escrow or committed withdrawals | Below |

---

## User

Authorizes their own calls and nothing else. The `user` argument on every entry point is
*authorized*, not asserted — naming somebody else does not spend their balance, which
tier 3 proves per entry point (`a_third_party_cannot_*`).

A user chooses the venue address, the amounts and the floors. All three are constrained:
the venue must be allowlisted, the amounts are re-measured by the contract, and the floors
are theirs to set (I8). A user cannot harm another user; the only shared surface is a venue,
and a position is credited to its owner rather than pooled (ADR-004).

## Keeper

The one automated role, and the one whose key is most exposed: it signs continuously, from a
hot process, on a schedule.

**Can:** `bridge_deposit`, `fail_deposit`, `begin_fulfill`, `fulfill_withdraw`.

**Cannot:**
- **Choose where value goes.** The recipient, receive token and chain are the sender's,
  recorded at `deposit` and compared at bridge time — finding NM-101, and the reason this
  section reads differently than it did before Phase 10.
- **Pay a withdrawal out of escrow.** `fulfill_withdraw` transfers from the *caller's* own
  balance; a keeper holding nothing simply fails
  (`a_penniless_keeper_cannot_fulfil_out_of_escrow`).
- **Block a refund.** `refund_deposit` takes no caller and requires no signature — it pays
  the recorded sender or nobody.

**Grief surface, stated precisely because it is real:** a keeper can take the `Fulfilling`
lock on a withdrawal and never fulfil it, stranding the *request* (though not any funds —
`request_withdraw` moves nothing), and it can fulfil with dust. Both are denial of service.
The remedy is `set_keeper`, and the rotation is tested end to end
(`rotating_the_keeper_unblocks_a_locked_withdrawal`).

## Owner

**Can:** register and remove venues, enable and disable them, set the fee recipient, queue
fee changes and upgrades, pause, rescue unaccounted tokens, rotate the keeper, and **act in
the keeper's place** (ADR-027 D3 — otherwise a lost keeper key would freeze every in-flight
request permanently).

**Cannot:**
- **Spend a user's funds.** Registering an adapter is not a signature; every user entry
  point authorizes the user (`a_stolen_owner_key_cannot_move_a_users_funds`).
- **Rescue accounted funds.** `unspoken_for = balance − escrowed − pending` is arithmetic,
  not policy; both the one-unit and the whole-balance attempts fail.
- **Upgrade immediately.** 12h minimum, 48h window, event on queue and execute.
- **Set an arbitrary fee.** `MAX_FEE_BPS = 500`, and the change is timelocked as well as
  capped — either alone would leave the other hole open.

## Adapter

Bound to exactly one caller at initialization, so a stranger cannot drive the protocol's own
plumbing (`an_adapter_refuses_every_caller_but_its_own`). An adapter reports what it did and
the caller verifies by balance delta (ADR-007) — except for a `ValueKind::Position` output,
which has no balance to measure.

**That is a genuine trust boundary, not a solved problem.** A registered adapter can
overstate a position, and `min_out` on a position rests on its word.
`fort_testkit::hostile_adapter::LieAboutPosition` exists to keep every *other* check honest
about it. What bounds it is the registry: adapters are owner-registered, so a lying adapter
implies a compromised owner.

## External venue

Reached only through an allowlist the owner controls, by address **and** by entry point. A
venue that under-delivers hits the floor; one that fails takes nothing with it
(`a_venue_that_fails_mid_call_returns_everything`); one that keeps an input is caught by the
residual sweep.

What no local defence covers: whether the deployed venue behaves as the adapter's *reading*
of it says. `docs/venue-assumptions.md` tracks every belief with an evidence level, and five
sit at ASSUMED — the highest-value being Sushi's token pull, where a wrong reading means
every Sushi swap fails.

## Asset issuer

USDC on Stellar is `auth_revocable: true`, `clawback_enabled: false` (RESEARCH.md §5).

- **Clawback is off**, so the issuer cannot take escrowed funds.
- **Freeze is on.** A frozen trustline makes transfers fail. For the adapters, which hold
  nothing across transactions, this is bounded — a call fails and the user keeps their
  funds. For `fort-cross-chain-router` it is **not** bounded: a freeze during the escrow
  window strands funds until it lifts.

Nothing in the contract can prevent that, and pretending otherwise would be worse than
recording it. It is in the router's module header as well as here.

A second issuer-shaped exposure: **Aquarius pool ownership.** The LP share token exposes
`mint` and `upgrade` behind pool ownership (RESEARCH.md §6.3), so a compromised pool owner
can mint shares or replace the share token's code.

---

## Blast radius: a stolen keeper key

**Before Phase 10:** total loss of every `Pending` deposit, instantly, with no recourse —
finding NM-101.

**After:** denial of service only. Withdrawals can be locked and not fulfilled; deposits can
be marked failed. Both are recoverable — rotate the keeper, and refunds proceed on their own
clock because `refund_deposit` needs nobody's signature.

**Detection:** every keeper action emits with the request id as a topic. The event log is
the only index of requests (ADR-027 D2), which makes monitoring it an operational
requirement rather than a nicety.

## Blast radius: a stolen owner key

The largest remaining exposure, and the same one the EVM audit left open as its single HIGH.

**Immediate, no delay:**
- pause everything (denial of service on new deposits and withdrawals; claims and refunds
  keep working, deliberately)
- register a hostile adapter, or allowlist a venue on an adapter
- act as keeper on the cross-chain router
- rescue anything not accounted for

**Delayed by the timelock (12h minimum, event-emitting):** replacing the WASM of the four
upgradeable contracts.

**Still out of reach:** user funds. Every user entry point authorizes the user, so a hostile
adapter is only reachable by a user who signs a call naming it. Escrowed and committed funds
are out of reach by arithmetic.

**The sharp edge worth naming.** The owner can allowlist a bridge on the bridge adapter and
act as keeper — but since NM-101, the destination is still the sender's, so even that path
cannot redirect an escrowed deposit. What it *can* do is bridge to the sender's stated
recipient through a bridge contract the owner chose, which is a real risk if the "bridge" is
hostile: it takes the funds and delivers nothing. The mitigation is that adapter allowlist
additions are visible on-chain and the deployment runbook should treat them as
change-controlled. **They are not timelocked, and that is the largest un-bounded owner
power remaining.** Recommended for Phase 11's runbook and worth a future ADR.

## Blast radius: a compromised upgrade

Four contracts are upgradeable: `fort-vault`, `fort-swap-router`,
`fort-strategy-executor`, `fort-cross-chain-router`. An upgrade replaces the whole contract,
so it is unbounded in effect — the timelock does not remove that power, it bounds *when*.
12 hours minimum, an event on queue, and a 48-hour window after which the queued action
expires rather than sitting loaded indefinitely.

**`leverage-executor` and `exit-executor` are deliberately not upgradeable** (NM-104). They
are the only contracts that ask a user for a standing allowance, and an upgradeable contract
holding one is exactly the shape of the EVM's open HIGH. The cost is that a defect in either
cannot be patched in place: the remedy is pause, deploy a replacement, re-point. An operator
needs to know that before an incident rather than during one.

---

## What this model does not cover

- **Off-chain keeper infrastructure.** Key custody, signing policy and monitoring are
  operational, and Phase 11 owns them.
- **The far side of a bridge.** Whether value arrives is not knowable from this chain, and
  `bridge_deposit` does not pretend otherwise — it verifies only that the router handed over
  exactly what it escrowed.
- **Economic attacks on a venue** (oracle manipulation, pool imbalance). FORTRESS routes;
  it does not price. What it can do is bound its own exposure with floors, and it does.
