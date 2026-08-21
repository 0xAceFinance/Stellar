# Architecture

Skeleton, seeded in Phase 1. Each section fills in as its contract is built.

---

## 1. What this is

FORTRESS is a stateless deposit router and strategy execution engine for stablecoin
yield. A user splits one deposit across many DeFi protocols in a single transaction,
and every output — vault shares, LP tokens, debt positions — lands directly with the
user. No protocol contract custodies funds across transactions.

This repository is the Stellar/Soroban implementation. The Base/Solidity original is
the product reference, not the code reference: Soroban's authorization, storage and
resource models differ enough that a literal port would be unsafe. See `DECISIONS.md`
for every divergence and why.

---

## 2. Component map

```text
                                  ┌──────────┐
                                  │   user   │
                                  └────┬─────┘
                    one signature over the whole auth tree
                                       │
        ┌──────────────────┬───────────┴──────────┬─────────────────────┐
        ▼                  ▼                      ▼                     ▼
┌───────────────┐  ┌────────────────┐  ┌────────────────────┐  ┌─────────────────┐
│  fort-vault   │  │fort-swap-router│  │  fort-strategy-    │  │ fort-cross-     │
│               │  │                │  │     executor       │  │  chain-router   │
│ split deposit │  │ swap → BPS     │  │ ordered Step[]     │  │ async bridge    │
│ across N      │  │ split into N   │  │ chained by live    │  │ intent→fulfill  │
│ protocols     │  │ protocols      │  │ balance reads      │  │ →claim          │
└───────┬───────┘  └───────┬────────┘  └─────────┬──────────┘  └────────┬────────┘
        │                  │                     │                      │
        └──────────────────┴──────────┬──────────┴──────────────────────┘
                                      │
                        ┌─────────────▼──────────────┐
                        │   fort-interfaces          │
                        │   one FortAdapter trait    │
                        │   execute(action, token,   │
                        │     amount, beneficiary,   │
                        │     min_out, params)       │
                        └─────────────┬──────────────┘
                                      │
   ┌──────────┬──────────┬────────────┼────────────┬──────────┬──────────┐
   ▼          ▼          ▼            ▼            ▼          ▼          ▼
┌────────┐┌───────┐┌────────┐┌──────────┐┌───────────┐┌────────┐┌────────┐┌────────┐
│soroswap││ sushi ││ blend  ││  blend   ││   blend   ││ sep56  ││ aqua   ││ bridge │
│        ││  v3   ││ supply ││ strategy ││ flashloan ││ vault  ││  lp    ││        │
│  [A]   ││  [A]  ││  [A]   ││   [A]    ││    [A]    ││  [A]   ││  [B]   ││  [B]   │
└───┬────┘└───┬───┘└───┬────┘└────┬─────┘└─────┬─────┘└───┬────┘└───┬────┘└───┬────┘
    ▼         ▼        ▼          ▼            ▼          ▼         ▼         ▼
 Soroswap  Sushi v3 Blend v2   Blend v2     Blend v2   Upshift   Aquarius Allbridge
  router    pool      pool       pool     flash_loan  (SEP-56)   router     Core
          (via                                                  [pair-keyed
         factory)                                                allowlist,
                                                                  ADR-014]

           ┌──────────────────────────────────────────────┐
           │ leverage-executor · exit-executor            │
           │ one-shot leveraged open / deleverage,        │
           │ built on blend-flashloan-adapter             │
           └──────────────────────────────────────────────┘

 The flash-loan path is the one place a single contract is not enough:

   leverage-executor ─▶ blend-flashloan-adapter ─┬─▶ blend-flash-receiver.arm()
                                                 └─▶ pool.flash_loan(contract = receiver)
                                                          └─▶ receiver.exec_op()

 Soroban prohibits re-entry (RESEARCH.md §13), so whoever *initiates* a flash loan
 cannot be whoever *receives* the callback. `blend-flash-receiver` is that second
 contract — not an adapter, and the only contract in the system that runs with a
 backend on the call stack. ADR-026.

 [A] DirectReceiver — backend takes a receiver param; output goes straight to user
 [B] ActorOnly      — no receiver param; adapter acts, then sweeps to beneficiary
```

Supporting crates, not deployed:

```text
crates/fort-common      ownership · pause · timelock · upgrade · allowlist
                        · ttl · checked math · sweep · events · error ranges
crates/fort-interfaces  the adapter trait and its shared types
crates/fort-testkit     mocks for every backend, auth-tree assertions, fixtures
```

---

## 3. The two authorization classes

The single most consequential fact about this port. Verified backend interfaces split
in two, and the split is not visible from the EVM design.

**DirectReceiver.** Actor and receiver are separate parameters, so output can be
addressed to the end user without the adapter ever holding it.

```text
blend    submit(from, spender, to, requests)
soroswap swap_exact_tokens_for_tokens(..., to, deadline)
```

**ActorOnly.** No receiver parameter. Whoever acts also receives.

```text
aqua      deposit(user, tokens, pool_index, desired_amounts, min_shares)
allbridge swap_and_bridge(sender, token, amount, recipient, ...)
defindex  deposit(amounts_desired, amounts_min, from, invest)
```

The adapter interface is identical for both. `auth_class` is a declared property
meaning "does this require a sweep on the way out", not a dispatch switch. See
`DECISIONS.md` ADR-003, and `docs/auth-model.md` once written.

---

## 4. Invariants

I1–I12 carry over from the EVM design. `audit/INVARIANTS.md` restates each for Soroban
and maps it to the test that enforces it. Two are already known to change shape:

- **I7 (approval hygiene)** has no direct analogue. Soroban's auth tree replaces
  approve-then-revoke, so the property becomes *what the signed tree permits*, asserted
  on tree shape rather than on allowance state.
- **I3 (atomicity)** is bounded by transaction resource limits rather than by gas. See
  §5.

---

## 5. Resource budget

Measured, not estimated. Full numbers in `RESEARCH.md` §2.

```text
tx_max_instructions        400,000,000     contract_max_size_bytes  131,072
tx_max_disk_read_entries           200     tx_max_footprint_entries     400
tx_max_write_ledger_entries        200     ledger close time             5s
```

The binding constraint on multi-step strategies is **footprint entries, not CPU**. Each
step adds ledger entries that do not amortise. The EVM's `MAX_STEPS = 30` is unlikely to
survive; the real cap gets measured in Phase 6 and recorded in
`docs/resource-budget.md`.

---

## 6. Storage and TTL

Three durability classes with different failure modes. Persistent and instance entries
archive and can be restored; **temporary entries are destroyed at TTL and cannot be**.
Policy, thresholds and rationale live in `crates/fort-common/src/ttl.rs` and, once
written, `docs/storage-and-ttl.md`.

Temporary storage is used for exactly one thing: the flash-loan commitment guard, within
a single transaction. Nothing a user owns goes there.

---

## 7. Sections still to write

- `docs/auth-model.md` — the flagship document. Auth tree per user-facing entry point.
- `docs/storage-and-ttl.md` — every key, its class, its policy, the cost of archival.
- `docs/resource-budget.md` — measured cost per entry point, and the derived step cap.
- `docs/<contract>.md` — one per contract.
- `docs/operations.md` — deploy, upgrade, pause, rescue, incident response.
