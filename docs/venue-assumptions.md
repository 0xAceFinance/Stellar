# Venue assumptions

Every mock in `fort-testkit` encodes beliefs about a contract this repository does not control and,
in most cases, has never executed against. Those beliefs were formed by the same person who wrote
the adapters, from the same reading of the same sources — so a **shared misreading is invisible to
the test suite**. A green suite says the adapter agrees with the mock. It does not say either agrees
with the venue.

This document is the list of those beliefs, so the risk is reviewable instead of implicit.

## How this came to be written

Phase 9's integration tier found a capability the vault's own unit test asserted and *passed* on:
`a_rebalance_can_start_from_a_position_venue`. It passed because the stand-in adapter the suite then used paid whoever was named
as beneficiary, while a real position-based adapter reads that same argument as the position owner.
Both the mock and the contract shared one assumption, so the test could only confirm it. Driving a
real `blend-supply-adapter` disagreed immediately. See ADR-028.

That is the third time a belief has survived until something outside the belief was consulted —
ADR-014 (Aquarius `pool_index`) and ADR-021 (SEP-56 deployments) were the first two, and both were
documentation disagreeing with a deployed contract. This one was a mock disagreeing with real code.

## Evidence levels

| Level | Meaning |
|---|---|
| **READ** | Read from the deployed contract's spec or published source. Wrong only if the source is wrong. |
| **INFERRED** | Deduced from a signature or a type, not from behaviour. The shape is known; the semantics are a guess. |
| **ASSUMED** | Neither read nor inferred. A convention that is usually true on Soroban. |
| **EXECUTED** | Actually run against the live contract. |

Only `blend-supply-adapter` has anything at **EXECUTED** (`tests/testnet.rs`).

---

## Blend v2 — `MockBlendPool`

| Claim | Level | If wrong |
|---|---|---|
| `submit(from, spender, to, requests)` argument roles | READ (§6.1) | Every Blend adapter targets the wrong account |
| Positions are internal accounting, not tokens | READ (§6.1) | `ValueKind::Position` is the wrong model; `min_out` rests on nothing |
| The token pull is a `transfer` made by the pool | READ (§12.1) | The `authorize_as_current_contract` grants are the wrong shape |
| Flash settlement nets per token, after the callback | READ (§12.1) | Both flash-loan modes are wrong about which asset to flash |
| Flash fee is a literal zero | READ (§12.1) | Repayment is short by the fee |
| `validate_submit` is a health check, not a repayment check | READ (§12.1) | `FlashMode::Open` does not work at all |
| **Health check is a flat 90% LTV with 1:1 prices** | **ASSUMED** | Leverage limits are wrong. The real check is per-reserve and oracle-priced. Nothing in the suite tests against real limits |
| **`submit_with_allowance` does nothing we need** | **ASSUMED — and unexamined** | The pool exposes a third entry point beside `submit` and `flash_loan`, discovered 2026-08-11 and never read. It may mean the allowance path ADR-025 treats as unique to flash loans is reachable elsewhere |

## Soroswap — `MockSoroswapRouter`

| Claim | Level | If wrong |
|---|---|---|
| `to` is the payer as well as the recipient | READ (§12.2, source) | The adapter's Class B design and its sweep are unnecessary or insufficient |
| The pull targets the pair, resolved via `router_pair_for` | READ | The authorization is scoped to the wrong contract and the swap fails |

## Sushi v3 — `MockSushiPool` / `MockSushiFactory`

| Claim | Level | If wrong |
|---|---|---|
| `swap` signature and `SwapResult` / `OracleHints` / `Slot0` shapes | READ (deployed spec, 2026-08-11) | The call does not encode |
| `swap` has no `min_out` and no `deadline` | READ | The adapter's balance-delta floor is redundant, not wrong |
| `SwapResult` amounts are signed from the pool's perspective | INFERRED (Uniswap v3 convention) | Only affects the event's `tick`; the adapter ignores the result for verification |
| `get_pool(a, b, fee)` answers for both token orderings | INFERRED | Half of all swaps fail to resolve a pool |
| **The token pull is `transfer`, not `transfer_from`** | **ASSUMED** | The adapter's authorization is the wrong kind and every Sushi swap fails. This is the ADR-025 surprise wearing different clothes, and it is the single highest-value thing to execute against testnet |

## Aquarius — `MockAquaRouter`

| Claim | Level | If wrong |
|---|---|---|
| `deposit` / `withdraw` / `claim` / `share_id` / `get_pools` signatures | READ (deployed, re-read 2026-08-11) | The call does not encode |
| Unsorted token vectors are refused with error 2002 | READ (observed live) | The adapter's sort check is unnecessary, not wrong |
| `pool_index` is a configuration hash, not an identity | READ (§10.3, live data) | The pair-keyed allowlist is over-engineering, not a hole |
| The actor is also the recipient | READ | The Class B sweep is unnecessary or insufficient |
| **Share tokens are transferable SACs** | INFERRED (§0-lite read `share_id`'s interface) | The Class B sweep cannot deliver, and `aqua-lp-adapter` does not work |
| **Concentrated pools and gauges do not change deposit/withdraw** | **ASSUMED** | The router grew `init_concentrated_pool` and `pool_gauge_*` after §6.3 was written. The five signatures used are unchanged, but the mock models a constant-product pool only |
| **`pool_index` is stable across pool upgrades** | **ASSUMED** | An allowlist entry silently stops matching, or matches something else |

## SEP-56 / Upshift — `MockSep56Vault`

| Claim | Level | If wrong |
|---|---|---|
| `deposit(assets, receiver, from, operator)` with `receiver` separable from `from` | READ (deployed Upshift vaults, §11.2) | The adapter is not Class A and needs a sweep |
| The vault is its own share token | READ | The adapter measures the wrong address |
| **Shares are transferable SEP-41** | READ for the real vault, **NOT MODELLED** in the mock | The mock's shares are a local map with `balance` but no `transfer`. This is why `rebalance` has no exercisable path in the integration tier — a *fixture* gap, not a contract one |

## Allbridge Core — `MockBridge`

| Claim | Level | If wrong |
|---|---|---|
| `swap_and_bridge` signature | READ (deployed mainnet, §6.4) | The call does not encode |
| Amounts are `u128`; the pull is a `transfer` by the bridge | READ | The conversion or the authorization is wrong |
| Nothing returns on this chain | READ | `ValueKind::None` is the wrong model |
| **Everything about behaviour** | **NEVER EXECUTED** | The Allbridge *testnet* contract id is unpublished (searched 2026-08-11: the contracts repo, docs-core.allbridge.io, and the Quarkslab audit). `bridge-adapter` and all of Phase 8 are mock-only |

---

## What to do about it

Ranked by value, not by effort.

1. **Execute `sushi-adapter` against testnet.** One assumption there — `transfer` versus
   `transfer_from` — fails the whole integration if wrong, and it is the same class of surprise
   ADR-025 found in Blend after the adapters were already written.
2. **Read Blend's `submit_with_allowance`.** It is one `stellar contract info` away and it bears on
   ADR-025, which shaped both flash-loan modes and `docs/auth-model.md` §7.
3. **Give `MockSep56Vault` a real share SAC.** Closes the fixture half of the rebalance gap and
   makes the surviving rebalance path exercisable.
4. **Get an Allbridge testnet deployment**, or accept in writing that Phase 8 ships mock-only.
5. **Model an Aquarius concentrated pool**, or record that `aqua-lp-adapter` is scoped to
   constant-product pools.

## The rule this suite now follows

See ADR-029. In short: **a mock-backed test may assert a refusal; it may not be the only evidence
for a capability.** Refusals are safe to get wrong in a mock's favour — the worst case is a test
that passes for a bad reason and the contract still refuses in production. Capabilities are not: a
capability the mock grants and the venue does not is a feature that does not exist.
