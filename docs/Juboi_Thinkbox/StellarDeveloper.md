# StellarDeveloper.md — Session Knowledge & Practices

> This document captures everything learned during the Stellar integration sessions.
> Read this BEFORE touching any Stellar code — it will save you from repeating mistakes.

---

## Current State (Working Prompts — All Simulation Passes)

| # | Prompt | Action | Route | Sim |
|---|--------|--------|-------|-----|
| 1 | "deposit 1 XLM into Aquarius" | deposit | 2-tx: direct Soroswap swap + executor multi-seed AddLiquidity | ✅ |
| 2 | "add liquidity with 10 XLM to Aquarius XLM/USDC pool" | deposit | same 2-tx flow | ✅ |
| 3 | "swap 10 XLM to USDC and deposit into Aquarius" | swapAndDeposit | same 2-tx flow | ✅ |
| 4 | "Swap 1 XLM to USDC" | strategy (single swap) | direct Soroswap router call | ✅ |
| 5 | "Supply 10 XLM to Blend" | deposit (Blend) | executor + blend-supply-adapter | ✅ |
| 6 | "Lend 5 XLM on Blend" | deposit (Blend) | same | ✅ |
| 7 | "Withdraw all from Blend" | withdraw (Blend) | direct pool.submit(Withdraw) | ✅ |
| 8 | "Withdraw 5 XLM from Blend" | withdraw (Blend) | direct pool.submit(Withdraw) | ✅ |
| 9 | "withdraw all from Aquarius" | withdraw (Aquarius) | direct aquarius_router.withdraw() | ✅ |
| 10 | "withdraw 50% from Aquarius" | withdraw (Aquarius) | same | ✅ |

---

## Deployed Contracts (Testnet — Current)

| Contract | Address | Notes |
|----------|---------|-------|
| **Strategy Executor** | `CCCJD55QPSQT2OLF3QNHHIQCJSHCRDFXUV5PEHRXG4WEVUFX3QA5XZK7` | Has `execute_strategy` + `execute_strategy_multi_seed` |
| **Aqua LP Adapter** | `CDL4VQ4DSV66U54RODFHQV6AGFLIO5SCSQNBP6LPL73TXK5AHSGWBVBK` | Bound to executor above, pool allowlisted |
| **Blend Supply Adapter** | `CCUUGUVJWSRDXZH7VLLQXACZW43VIKKQGNFQ7FGH7VPCQNTCHXLZS26O` | Fixed `Map<u32, i128>` Positions type |
| **Blend Pool (3rd party)** | `CCEBVDYM32YNYCVNRXQKDFFPISJJCV557CDZEIRBEE4NCV4KHPQ44HGF` | Blend v2 testnet pool |
| **Aquarius Router (3rd party)** | `CBCFTQSPDBAIZ6R6PJQKSQWKNKWH2QIV3I4J72SHWBIK3ADRRAM5A6GD` | Live testnet |
| **Soroswap Router (3rd party)** | `CCJUD55AG6W5HAI5LRVNKAE5WDP5XGZBUDS5WNTIVDU7O264UZZE7BRD` | Live testnet |
| **XLM SAC** | `CDLZFC3SYJYDZT7K67VZ75HPJVIEUVNIXF47ZG2FB2RMQQVU2HHGCYSC` | Native XLM wrapped as Soroban token |
| **USDC SAC (Soroswap)** | `CBIELTK6YBZJU5UP2WWQEUCYKLPU6AUNZ2BQ4WWFEIE3USCIHMXQDAMA` | Used by our system |
| **LP Share Token** | `CDWV6S5UKZITTVQQH3JXP7PI2JXJIVYC7MMLFIPADGWU56EL75TD7WAV` | Aquarius XLM/USDC pool shares |
| **Simulation Wallet** | `GC3Y4IQVO5GEU3BNXDHEVS5NX5DLTDRGCN57BI6FLZ2EKC3DQ3RIYTOC` | Key alias: `simwallet`. Holds XLM + USDC + Blend position + Aqua LP shares |

**Executor registry:**
```
protocols: ["aqua", "blend"]
```
(soroswap was registered on an older executor but not needed — swaps go direct)

---

## Critical Architectural Decisions

### 1. Soroban 100M CPU Budget Limit

The per-transaction CPU budget is 100M instructions. Routing a Soroswap swap through the executor blows this (~105M). This shapes the entire architecture:

| Operation | Route | Why |
|-----------|-------|-----|
| **Swap** | Direct Soroswap router call | Executor wrapper adds ~40M overhead, total >100M |
| **Aquarius LP deposit** | 2 txs: direct swap + executor multi-seed AddLiquidity | Swap+LP in one tx >100M |
| **Aquarius LP withdraw** | Direct Aquarius router.withdraw() | Executor wrapper >100M |
| **Blend supply** | Executor + blend-supply-adapter | Single pool.submit ~58M, fits |
| **Blend withdraw** | Direct pool.submit(Withdraw) | Avoids executor overhead AND avoids the residual balance issue |

### 2. The Residual Balance Problem (Blend Withdraw via Executor)

`Action::Withdraw` has `takes_input() = true` in the `fort-interfaces` code. The executor forces a token transfer to the adapter. But for Blend withdraw, the pool pays the user directly — the adapter holds the transferred tokens with nowhere to send them. `assert_no_residual` fails. **Solution: bypass the executor for Blend withdraw and call the pool directly.**

### 3. Blend v2 Positions Use `Map<u32, i128>` (NOT `Map<Address, i128>`)

The biggest bug we hit. Blend v2's `Positions` struct uses **reserve index** (a `u32`) as the map key, not the asset address. The `blend-supply-adapter` was originally written with `Map<Address, i128>` which silently deserialized but never found any keys. Fixed by:
- Changing the `Positions` mirror to `Map<u32, i128>`
- Adding `get_reserve(asset)` client call to resolve asset → index
- Looking up position by index

### 4. Auth Tree Discovery vs Pre-Built Auth

| Protocol | Auth approach | Why |
|----------|-------------|-----|
| **Aquarius (via executor)** | Pre-built auth entry via `buildExecutorAuth` | Works for ActorOnly adapters where only the seed transfer needs user auth |
| **Blend (via executor)** | NO pre-built auth — let `prepareTransaction` discover | Blend is DirectReceiver: `pool.submit(from=USER)` needs user auth on the nested submit call. Pre-building misses this. |
| **Direct calls (Soroswap, Aquarius withdraw, Blend withdraw)** | No pre-built auth | `prepareTransaction` discovers everything |

### 5. Simulation Wallet for Multi-Tx Flows

For 2-tx deposit bundles (Aquarius LP), Tx 2 depends on state from Tx 1. Simulate Tx 2 with a funded wallet (`STELLAR_SIMULATION_WALLET`) that already holds the required tokens. This proves the contract logic works without requiring Tx 1 to have landed.

### 6. Aquarius Pool Tokens Must Be Sorted

The Aquarius router rejects unsorted token vectors with error 2002. Tokens MUST be sorted ascending by contract address. In our case: USDC (`CBIELTK6...`) < XLM (`CDLZFC3...`) alphabetically. The kernel computes: `this.aquaTokens = [config.usdc, config.xlm].sort()`.

### 7. Aquarius Uses `u128` (Unsigned) — FORTRESS Uses `i128` (Signed)

The Aquarius router's `deposit`, `withdraw`, and `share_amount` parameters are `u128`. The backend must encode these with `nativeToScVal(amount, { type: "u128" })`, NOT `i128`.

---

## Backend File Map

| File | Purpose |
|------|---------|
| `src/chains/stellar/kernel.ts` | The brain. All tx building, routing, simulation. |
| `src/chains/stellar/simulator.ts` | Wraps Soroban RPC simulateTransaction |
| `src/chains/stellar/config.ts` | Loads env vars into `StellarChainConfig` |
| `src/chains/stellar/types.ts` | `StellarChainConfig`, `StellarTransaction`, `StellarSimulationResult` |
| `src/chains/stellar/protocols/adapter.ts` | Interfaces + utilities (not used for direct calls) |
| `src/chains/stellar/protocols/blend.ts` | BlendAdapter class (not currently used — direct pool calls instead) |
| `src/chains/stellar/protocols/soroswap.ts` | SoroswapAdapter class (not currently used — direct router calls instead) |
| `src/chains/stellar/protocols/index.ts` | Registry builder (not actively used) |
| `src/domains/yield/prompt-fragment.ts` | LLM system prompt — includes Stellar routing rules |
| `scripts/test_stellar_pipeline.cjs` | E2E test runner |

---

## Kernel Routing Logic (kernel.ts)

```
intent.action
  ├── "deposit"
  │     ├── protocol === "Blend" → buildBlendSupply() [1 tx, executor]
  │     └── protocol === "Aquarius" → buildDeposit() [2 txs: swap + multi-seed LP]
  │
  ├── "withdraw"
  │     ├── protocol === "Blend" → buildBlendWithdraw() [1 tx, direct pool.submit]
  │     └── protocol === "Aquarius" → direct aquarius_router.withdraw() [1 tx]
  │
  ├── "strategy"
  │     ├── single swap step → buildDirectSwap() [1 tx, direct Soroswap]
  │     └── multi-step → buildStrategy() [1 tx, executor]
  │
  ├── "swapAndDeposit" → same as buildDeposit() [2 txs]
  │
  └── "bridge" → buildBridge() [1 tx, cross-chain router]
```

---

## Key Methods in kernel.ts

| Method | What it builds | Target contract |
|--------|---------------|-----------------|
| `buildDirectSwap(wallet, amount)` | `router.swap_exact_tokens_for_tokens(...)` | Soroswap Router directly |
| `buildMultiSeedLp(wallet, xlm, usdc)` | `executor.execute_strategy_multi_seed(seeds, [AddLiquidity])` | Strategy Executor |
| `buildBlendSupply(wallet, amount)` | `executor.execute_strategy(seed, [Supply step])` | Strategy Executor |
| `buildBlendWithdraw(wallet, amount)` | `pool.submit(from, spender, to, [Withdraw request])` | Blend Pool directly |
| `buildAquaWithdraw` (in buildWithdraw) | `router.withdraw(user, tokens, pool_index, shares, min_amounts)` | Aquarius Router directly |
| `buildStrategy(intent, wallet)` | `executor.execute_strategy(seed, steps)` | Strategy Executor |
| `buildBridge(intent, wallet)` | `cross_chain_router.deposit(...)` | Cross-Chain Router |

---

## Contract Code Changes Made This Session

### 1. `fort-strategy-executor/src/types.rs` — Added `Seed` struct
```rust
pub struct Seed {
    pub token: Address,
    pub amount: i128,
}
```

### 2. `fort-strategy-executor/src/lib.rs` — Added `execute_strategy_multi_seed`
Takes `Vec<Seed>` instead of single `(token, amount)`. Pulls all seeds upfront, then runs steps identically to `execute_strategy`.

### 3. `blend-supply-adapter/src/lib.rs` — Fixed Positions type
Changed from `Map<Address, i128>` to `Map<u32, i128>` to match Blend v2's actual return type. Added `get_reserve(asset)` call to resolve asset address → reserve index.

---

## Environment Variables (.env)

```env
STELLAR_SOROBAN_RPC_URL=https://soroban-testnet.stellar.org
STELLAR_HORIZON_URL=https://horizon-testnet.stellar.org
STELLAR_NETWORK_PASSPHRASE=Test SDF Network ; September 2015

STELLAR_FORTRESS_STRATEGY_EXECUTOR=CCCJD55QPSQT2OLF3QNHHIQCJSHCRDFXUV5PEHRXG4WEVUFX3QA5XZK7
STELLAR_AQUA_LP_ADAPTER=CDL4VQ4DSV66U54RODFHQV6AGFLIO5SCSQNBP6LPL73TXK5AHSGWBVBK
STELLAR_AQUARIUS_ROUTER=CBCFTQSPDBAIZ6R6PJQKSQWKNKWH2QIV3I4J72SHWBIK3ADRRAM5A6GD
STELLAR_AQUARIUS_POOL=CCGFVAHVN4XGY2SKWNCLBMIJ6EPT3FELLMIBQMVTC2DNVX3HPBA23OMU
STELLAR_BLEND_POOL=CCEBVDYM32YNYCVNRXQKDFFPISJJCV557CDZEIRBEE4NCV4KHPQ44HGF
STELLAR_SOROSWAP_ROUTER=CCJUD55AG6W5HAI5LRVNKAE5WDP5XGZBUDS5WNTIVDU7O264UZZE7BRD

STELLAR_AQUA_POOL_INDEX=b2e02fcfca6c96f8ad5cbd84e7784a777b36d9c96a2459402c4f458462aab7f0
STELLAR_AQUA_SHARE_TOKEN=CDWV6S5UKZITTVQQH3JXP7PI2JXJIVYC7MMLFIPADGWU56EL75TD7WAV

STELLAR_USDC_ASSET=CBIELTK6YBZJU5UP2WWQEUCYKLPU6AUNZ2BQ4WWFEIE3USCIHMXQDAMA
STELLAR_XLM_SAC=CDLZFC3SYJYDZT7K67VZ75HPJVIEUVNIXF47ZG2FB2RMQQVU2HHGCYSC

STELLAR_SIMULATION_WALLET=GC3Y4IQVO5GEU3BNXDHEVS5NX5DLTDRGCN57BI6FLZ2EKC3DQ3RIYTOC
```

---

## Bugs Encountered & How They Were Fixed

| Bug | Symptom | Root Cause | Fix |
|-----|---------|-----------|-----|
| Budget ExceededLimit on deposit | Swap through executor >100M CPU | Executor adds ~40M overhead on top of Soroswap's ~60M | Split into 2 txs: direct swap + executor LP |
| Error #310 on swap | "Unknown protocol" | `soroswap` not registered on executor / wrong executor in .env | Route single swaps directly to Soroswap router (no executor) |
| Error #604 on Blend supply | "Zero output" | `Positions` struct used `Map<Address, i128>` but Blend v2 uses `Map<u32, i128>` (reserve index) | Fixed type + added `get_reserve()` lookup |
| Error #1217 on Blend withdraw | Pool rejects | User has no position — can't withdraw from nothing | Expected behavior. Test with funded wallet. |
| Error Auth/InvalidAction on Blend supply | Missing auth for nested pool.submit | Pre-built auth entry didn't cover `pool.submit(from=user)` | Removed pre-built auth, let `prepareTransaction` discover full tree |
| Error #602 on Aquarius withdraw | "Wrong params" initially, then budget | First was stale executor (different fort-interfaces version). After redeploying, hit budget limit. | Redeployed all contracts from same build. Then bypassed executor for withdraw (direct router call). |
| LLM refuses "Withdraw 5 XLM from Blend" | Planner thinks Blend only returns USDC | EVM-centric prompt says "withdraw redeems to USDC" | Updated `buildStellarRoutingRules()` in prompt-fragment.ts |

---

## Deployment Commands (Quick Reference)

```bash
cd ~/Desktop/Fort/Fortress_Steller

# Build all
cargo build --target wasm32v1-none --release -p fort-strategy-executor -p aqua-lp-adapter -p blend-supply-adapter

# Deploy executor
stellar contract deploy --wasm target/wasm32v1-none/release/fort_strategy_executor.wasm --source mykey --network testnet

# Initialize executor
stellar contract invoke --id <EXECUTOR_ID> --source mykey --network testnet -- initialize --owner mykey

# Deploy + init adapter (example: aqua)
stellar contract deploy --wasm target/wasm32v1-none/release/aqua_lp_adapter.wasm --source mykey --network testnet
stellar contract invoke --id <ADAPTER_ID> --source mykey --network testnet -- initialize --owner mykey --caller <EXECUTOR_ID> --router <AQUA_ROUTER>
stellar contract invoke --id <ADAPTER_ID> --source mykey --network testnet -- allow_pool --tokens '["CBIELTK6...","CDLZFC3..."]' --pool_index b2e02fcf...

# Register on executor
stellar contract invoke --id <EXECUTOR_ID> --source mykey --network testnet -- register_protocol --protocol aqua --adapter <ADAPTER_ID>

# Verify
stellar contract invoke --id <EXECUTOR_ID> --source mykey --network testnet -- protocols
```

---

## Testing

```bash
cd ~/Desktop/Fort/backend
node scripts/test_stellar_pipeline.cjs
```

Test wallet: `GC3Y4IQVO5GEU3BNXDHEVS5NX5DLTDRGCN57BI6FLZ2EKC3DQ3RIYTOC` (simwallet)
- Holds: XLM, USDC, Blend supply position, Aquarius LP shares
- Key alias: `simwallet` in `~/.config/stellar/identity/simwallet.toml`

---

## What's NOT Done Yet

| Feature | Status | Blocker |
|---------|--------|---------|
| **Blend Collateral/Borrow** | Not started | Needs `blend-strategy-adapter` deployed (same `Map<u32>` fix needed) |
| **Bridge (Allbridge)** | Adapter deployed, no bridge allowlisted | No Allbridge testnet on Stellar confirmed |
| **Leverage/Exit** | Not deployed | Needs 4 contracts + Blend pool + Soroswap |
| **Sushi swap** | Not deployed | No Sushi on Stellar testnet |
| **SEP-56 Vault** | Not deployed | No live SEP-56 vault on testnet |

---

## Practices & Rules

1. **Never guess.** Trace the error from the diagnostic log. Read the contract code. Check the deployed contract spec.
2. **Soroban budget = 100M CPU.** Any call chain with >3 cross-contract hops risks hitting this. Direct calls are always cheaper.
3. **All contracts in a deployment must be built from the SAME workspace at the SAME time.** Mismatched `fort-interfaces` versions cause silent XDR deserialization failures (e.g., enum variant encoded by name but decoded at wrong index).
4. **Blend v2 uses `u32` reserve indexes, not asset addresses.** Every Blend adapter needs this pattern.
5. **Aquarius uses `u128` for amounts.** FORTRESS uses `i128`. Every boundary crossing needs conversion.
6. **prepareTransaction discovers auth.** Don't pre-build auth entries unless you're sure the tree is simple (single token transfer). For complex auth (nested pool calls), let the SDK discover it.
7. **Test with a funded wallet.** Withdraw tests fail if the wallet has no position. The simulation wallet must hold the relevant tokens/positions.
8. **Sort Aquarius tokens alphabetically.** Router rejects unsorted with error 2002.
9. **Stellar testnet resets periodically.** All contracts and accounts get wiped. Keep deploy scripts ready.
10. **`fee=0` in simulation result means the simulation FAILED before computing fees.** A successful simulation always has a non-zero fee.
