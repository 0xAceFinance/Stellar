# Ace Finance — Stellar / Soroban

Stateless deposit router and strategy execution engine for stablecoin yield on [Stellar](https://stellar.org).

Split one deposit across multiple DeFi protocols in a single transaction. Every output — vault shares, LP tokens, debt positions — lands directly with the user. No protocol contract custodies funds across transactions.

Built on Soroban (Stellar's smart contract platform) with a shared adapter interface that makes every backend pluggable.

---

## Overview

Ace Finance on Stellar provides four core primitives:

| Primitive | What it does |
|---|---|
| **Vault** | Split a deposit across N protocols in one atomic transaction |
| **Swap Router** | Swap into the target token, then split by basis points across N protocols |
| **Strategy Executor** | Execute ordered multi-step strategies with chained balance reads |
| **Cross-Chain Router** | Async bridge escrow with intent → fulfill → claim lifecycle |

Plus two specialized executors for leveraged positions via flash loans.

---

## Architecture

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
                        │     fort-interfaces         │
                        │     one FortAdapter trait   │
                        │   execute(action, token,    │
                        │     amount, beneficiary,    │
                        │     min_out, params)        │
                        └─────────────┬──────────────┘
                                      │
   ┌──────────┬──────────┬────────────┼────────────┬──────────┬──────────┐
   ▼          ▼          ▼            ▼            ▼          ▼          ▼
┌────────┐┌───────┐┌────────┐┌──────────┐┌───────────┐┌────────┐┌────────┐┌────────┐
│soroswap││ sushi ││ blend  ││  blend   ││   blend   ││ sep56  ││ aqua   ││ bridge │
│        ││  v3   ││ supply ││ strategy ││ flashloan ││ vault  ││  lp    ││        │
└────────┘└───────┘└────────┘└──────────┘└───────────┘└────────┘└────────┘└────────┘
 Soroswap  Sushi v3 Blend v2   Blend v2     Blend v2   SEP-56    Aquarius Allbridge
  router    pool      pool       pool     flash_loan   vault      router     Core
```

Each adapter implements a single trait (`FortAdapter`). Two authorization classes govern how outputs reach the user:

- **DirectReceiver** — the backend accepts a `receiver` parameter; output goes straight to the user
- **ActorOnly** — no receiver parameter; the adapter acts, then sweeps output to the beneficiary

---

## Contracts

15 deployable WASM artifacts. Sizes are optimized against Stellar's 131,072-byte cap.

| Contract | Role | Bytes | % cap |
|---|---|---|---|
| `fort-vault` | Split deposit / withdraw / rebalance | 61,880 | 47% |
| `fort-swap-router` | Swap → BPS split | 53,242 | 40% |
| `fort-strategy-executor` | Ordered multi-step engine | 49,863 | 38% |
| `fort-cross-chain-router` | Escrow → bridge → claim | 51,772 | 39% |
| `leverage-executor` | One-shot leveraged open | 32,367 | 24% |
| `exit-executor` | One-shot deleverage | 33,411 | 25% |
| `soroswap-adapter` | Soroswap router swaps | 35,268 | 26% |
| `sushi-adapter` | Sushi v3 swaps via factory | 36,040 | 27% |
| `blend-supply-adapter` | Blend supply / withdraw | 34,448 | 26% |
| `blend-strategy-adapter` | Blend collateral / borrow / repay | 36,132 | 27% |
| `blend-flashloan-adapter` | Blend flash loan (initiator) | 36,536 | 27% |
| `blend-flash-receiver` | Flash loan callback receiver | 35,222 | 26% |
| `sep56-vault-adapter` | Any SEP-56 vault | 33,767 | 25% |
| `aqua-lp-adapter` | Aquarius LP + rewards | 37,730 | 28% |
| `bridge-adapter` | Allbridge Core | 35,770 | 26% |

---

## Supported Integrations

| Backend | Actions |
|---|---|
| Aquarius AMM | `AddLiquidity`, `RemoveLiquidity`, `ClaimRewards` |
| Blend Capital v2 | `Supply`, `Withdraw`, `SupplyCollateral`, `WithdrawCollateral`, `Borrow`, `Repay`, `FlashLoan` |
| Soroswap | `Swap` |
| Sushi v3 (Stellar) | `Swap` |
| SEP-56 vaults (Upshift) | `Supply`, `Withdraw` |
| Allbridge Core | `Bridge` |

---

## Quickstart

Requires the toolchain pinned in [`rust-toolchain.toml`](rust-toolchain.toml) (Rust 1.96.0, target `wasm32v1-none`) and Stellar CLI 27.1.0.

```bash
# Lint and format
cargo fmt --all -- --check
cargo clippy --all-targets --workspace -- -D warnings

# Run tests
cargo test --workspace

# Build WASM artifacts (with size budget and spec gates)
./scripts/build.sh
```

### Deployment (testnet only)

```bash
cp deploy/testnet.env.example deploy/testnet.env   # configure accounts and venue ids
./scripts/deploy.sh --dry-run                      # preview the plan
./scripts/deploy.sh                                # deploy, initialize, wire
./scripts/verify_deployment.sh                     # read-only verification
./scripts/check_venues.sh                          # venue interface checks
./scripts/e2e.sh                                   # end-to-end journeys
```

All deployment scripts refuse `mainnet` by default.

---

## Project Layout

```text
contracts/                    15 deployable contracts
  adapters/                   one per backend surface
crates/
  fort-common/                shared utilities (ownership, pause, timelock, etc.)
  fort-interfaces/            the adapter trait
tests/
  integration/                cross-contract flows
  auth/                       authorization tree assertions
  property/                   proptest-based generative tests
  invariant/                  stateful and mutation-based tests
  adversarial/                attacker-perspective tests
  budget/                     resource cost ceilings
  e2e/                        live testnet journeys
scripts/                      build, deploy, verify, e2e
deploy/                       env templates and manifests
audit/                        internal audit findings and threat model
docs/                         architecture, auth model, operations
```

---

## Security

- No `unwrap`, `expect`, panicking indexing, or unchecked arithmetic in contract code
- `overflow-checks = true` in the release profile
- Every token transfer verified by balance delta, never by callee return value
- Every token-touching entry point asserts zero residual balance on exit
- All external integrations allowlisted by address and entry point
- Two-step ownership transfer; upgrades pass through a timelock
- Escrowed user funds are never rescuable by anyone (including the owner)
- Pause never blocks refunds or claims

**Status: Not externally audited. Do not use with real funds.**

---

## Documentation

| Document | Description |
|---|---|
| [`DECISIONS.md`](DECISIONS.md) | Architecture Decision Records |
| [`RESEARCH.md`](RESEARCH.md) | Verified protocol interfaces and addresses |
| [`docs/auth-model.md`](docs/auth-model.md) | Authorization tree per entry point |
| [`docs/architecture.md`](docs/architecture.md) | Component map and storage model |
| [`docs/resource-budget.md`](docs/resource-budget.md) | Measured cost per step with enforced ceilings |
| [`docs/venue-assumptions.md`](docs/venue-assumptions.md) | Trust boundaries for external protocols |
| [`docs/operations.md`](docs/operations.md) | Deployment and incident runbooks |

---

## License

Apache-2.0
