# Mainnet deployment procedure

**This is a document, not a runbook to execute today.** Nothing in this
repository has ever touched mainnet, every script refuses `FORT_NETWORK=mainnet`
outright, and the preconditions below are not met.

It exists so that the decision to deploy is made against a written standard
rather than assembled under pressure.

---

## Preconditions — every one, before anything

Deployment is blocked until all of these are true. They are ordered by how long
they take to fix, not by importance.

### 1. Every venue assumption has been executed, not read

`docs/venue-assumptions.md` tracks every belief each adapter encodes, with an
evidence level: READ, INFERRED, ASSUMED, EXECUTED. **Five sit at ASSUMED** and
almost nothing sits at EXECUTED.

Mainnet requires every venue FORTRESS routes into to be at EXECUTED — proven by
a testnet run through the tier-9 suite, with the transcript committed. The
highest-value single item is **Sushi's token pull** (`transfer` vs
`transfer_from`): if that reading is wrong, every Sushi swap fails, and it is the
same class of surprise as ADR-025, which was found only after the adapters were
written.

### 2. The tier-9 suite has passed on testnet

Including `a_step_costs_what_the_budget_tier_says`, which is the only measurement
of what a step costs as **Wasm**. Every instruction figure in this repository is
a native floor (`docs/resource-budget.md`), and `MAX_STEPS = 20` rests on a
footprint argument with the CPU question open. Mainnet is not where that gets
answered.

### 3. The audit's carried findings have been decided, not inherited

`audit/findings/pass-1.md` carries NM-103 (the vault splits a requested total
rather than a measured one) and NM-105. Neither is a vulnerability under current
assumptions. Both assume a well-behaved base asset, and mainnet is where that
assumption becomes real money. Decide explicitly; record the decision.

### 4. The un-timelocked owner power is resolved

Adapter allowlist additions take effect immediately. On testnet that is an
operational note. On mainnet it is the largest single-key power in the system,
and it should be behind the timelock, behind a multisig, or explicitly accepted
in writing by whoever holds the key.

### 5. Coverage and mutation evidence exist

Phase 9's acceptance asks for ≥90% line coverage and a `cargo mutants` run with
surviving mutants triaged. Neither tool is installed in the environment that
built this, so neither figure exists. A number nobody has measured is not a
number.

### 6. Ownership is not a single hot key

The deploying key must not remain the owner. Mainnet ownership belongs on a
multisig Stellar account, and the handover must be completed and verified
**before** the first user deposit, not after.

---

## The procedure, when the preconditions hold

### Phase 0 — dry run against mainnet configuration

```sh
cp deploy/testnet.env.example deploy/mainnet.env
$EDITOR deploy/mainnet.env         # mainnet ids, mainnet identities
```

The scripts refuse `FORT_NETWORK=mainnet` by design. Lifting that guard is a
deliberate, reviewed change to `scripts/deploy.sh`,
`scripts/verify_deployment.sh` and `tests/e2e/src/lib.rs` — three files, so that
lifting it by accident is not possible. Review the diff as a change to the
protocol, because that is what it is.

Mainnet ids, from RESEARCH.md:

| Asset / venue | Mainnet id |
|---|---|
| USDC | `CCW67TSZV3SSS2HXMBQ5JFGCKJNXKZM7UQUWUZPUTHXSTZLEO7SJMI75` |
| Aquarius AMM router — **not Soroswap**, see below | `CBQDHNBFBZYE4MKPWBSJOPIYLW4SFSXAXUTSXJN76GNKYVYPCKWC6QUK` |
| Soroswap router | **unknown — RESEARCH.md §12.3 has never recorded one** |
| Blend pool (v2, confirmed) | `CAJJZSGMMM3PD7N33TAPHGBUGTB43OC73HVIK2L2G6BNGGGYOSSYBXBD` |
| DeFindex factory | `CDKFHFJIET3A73A2YN4KV7NSV32S6YGQMUFH3DNJXLBWL4SKEGVRNFKI` |

Each must be re-read with `stellar contract info interface` **on the day**, not
trusted from this table. An id in a document is a record of what was true when it
was written — and this table was wrong: the row now labelled Aquarius was labelled
"Soroswap router" until ADR-040, so following it would have allowlisted Aquarius
as Soroswap on mainnet. Re-reading is not a formality.

`./scripts/check_venues.sh` is the mechanical form of that instruction: it asks
each allowlisted address for its spec and asserts it answers the entry points the
adapter will call. It runs inside `verify_deployment.sh`, so Phase 2 below cannot
pass while a venue is mislabelled.

### Phase 1 — deploy with the venue set empty

Deploy the core contracts with **no venues configured**. The result is a live,
owned, paused-by-default-empty protocol that cannot route anywhere:

```sh
./scripts/deploy.sh --dry-run
./scripts/deploy.sh
./scripts/verify_deployment.sh
```

This is deliberate. It separates "is the deployment correct" from "is the venue
integration correct", and the first question is much easier to answer with
nothing at stake.

### Phase 2 — hand over ownership, then verify

Per `docs/operations.md`, *Handing over ownership*, for **every contract
including every adapter**. Then:

```sh
./scripts/verify_deployment.sh          # owner checks must show the multisig
```

Do not proceed while any contract still answers with the deploying key.

### Phase 3 — add one venue, with a cap

Register one protocol key. Deposit a bounded amount from a single account. Watch
it settle. Then withdraw it.

The tier-9 journeys are the script for this — the same assertions, against
mainnet:

```sh
FORT_ENV=deploy/mainnet.env ./scripts/e2e.sh preflight
FORT_ENV=deploy/mainnet.env ./scripts/e2e.sh a_deposit_opens_a_real_position
FORT_ENV=deploy/mainnet.env ./scripts/e2e.sh a_withdrawal_returns_real_value
```

Commit the transcripts. Then the next venue. **One venue per day is not slow; it
is the only rate at which a surprise is attributable.**

### Phase 4 — the cross-chain router last

It is the only contract that custodies funds, and its outbound leg is
irreversible. It goes live only after:

- Allbridge's mainnet contract id is read from the deployed contract, and the
  adapter's allowlist contains exactly that one address;
- the keeper key is on separate infrastructure from the owner;
- keeper rotation has been rehearsed on testnet, end to end, and the transcript
  committed;
- monitoring on `DepositRequested` / `DepositBridged` / `WithdrawFulfilled` is
  live, because the event log is the only index of requests (ADR-027 D2).

---

## What must be true on the day

A checklist to read out loud, not to skim:

- [ ] `cargo test --workspace` green on the exact commit being deployed
- [ ] `./scripts/build.sh` shows every contract under the size cap
- [ ] `cargo deny check` and `cargo audit` clean
- [ ] the deployed WASM hash matches a locally reproducible build
- [ ] the manifest, the verification output and the e2e transcripts are committed
      together
- [ ] ownership is on the multisig, verified by reading it back
- [ ] the keeper key is not the owner key and is not on the same machine
- [ ] `rescuable` reads zero on every token the router knows
- [ ] somebody who did not run the deployment has run
      `./scripts/verify_deployment.sh` from their own machine

The last one is the point of the verification script being separate: a
deployment verified only by the person who performed it has been checked once,
not twice.

---

## Rollback

There is no rollback. There is:

- **pause** — stops new entries, leaves exits open;
- **disable a protocol key** — narrower, reversible without re-registration;
- **upgrade** — 12 hours minimum, for the four upgradeable contracts;
- **redeploy and re-point** — the only path for the two flash executors, which
  are deliberately not upgradeable (NM-104).

Plan the incident with those four verbs. Anything else is not available, and
discovering that during an incident is the failure this document exists to
prevent.
