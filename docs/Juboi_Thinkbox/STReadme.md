# STReadme.md — Stellar Integration Complete Codebase Map

> Generated from line-by-line scan of `backend/` and `Fortress_Steller/`.
> Base/BNB chains are working. This maps everything needed for Stellar integration.

---

## 1. Architecture Overview

```
User Prompt
    │
    ▼
┌─────────────────────────────────────────────────────────────────┐
│  BACKEND (TypeScript / Node)                                    │
│                                                                 │
│  Planner (LLM) → Intent → Orchestrator → StellarKernel         │
│                                              │                  │
│                              ┌───────────────┼───────────────┐  │
│                              │               │               │  │
│                      StellarSimulator   ScVal Encoding   Config  │
│                              │                               │  │
│                      Soroban RPC                    .env vars │  │
│                    (simulateTransaction)                      │  │
└──────────────────────────────┼───────────────────────────────┘  │
                               │                                   │
                               ▼                                   │
┌─────────────────────────────────────────────────────────────────┐
│  FORTRESS_STELLER (Rust / Soroban)                              │
│                                                                 │
│  fort-strategy-executor ←── (primary entry point)               │
│       │                                                         │
│       ├── aqua-lp-adapter (AddLiquidity/RemoveLiquidity/Claim)  │
│       ├── soroswap-adapter (Swap)                               │
│       ├── blend-supply-adapter (Supply/Withdraw)                │
│       └── blend-strategy-adapter (Collateral/Borrow/Repay)      │
│                                                                 │
│  fort-vault ←── (split-deposit router, not wired on testnet)    │
│  fort-swap-router ←── (swap+split, not wired on testnet)        │
│  fort-cross-chain-router ←── (bridge escrow/fulfill)            │
│  leverage-executor ←── (flash open via blend-flashloan-adapter) │
│  exit-executor ←── (flash close via blend-flashloan-adapter)    │
└─────────────────────────────────────────────────────────────────┘
```

---

## 2. Backend Stellar Files — Complete Map

### 2.1 `backend/src/chains/stellar/kernel.ts` — StellarKernel

**The brain.** Implements `KernelPort`. Builds Soroban XDR transactions.

| Method | What it does | On-chain target |
|--------|-------------|-----------------|
| `execute(intent, wallet, log)` | Routes intent → buildTransaction → prepareTransaction (SDK preflight) → simulate | - |
| `preview(intent, wallet, log)` | Build only, no simulation | - |
| `buildDeposit()` | Computes Aqua swap BPS from pool reserves, builds 1-step Swap strategy via executor | `fort-strategy-executor.execute_strategy` |
| `buildWithdraw()` | RemoveLiquidity step with Full amount, sweeps USDC+XLM | `fort-strategy-executor.execute_strategy` |
| `buildStrategy()` | Encodes N steps from intent, last step → User output | `fort-strategy-executor.execute_strategy` |
| `buildSwapAndDeposit()` | Single AddLiquidity step into Aquarius | `fort-strategy-executor.execute_strategy` |
| `buildBridge()` | deposit(sender, token, amount, dest_chain, recipient, receive_token) | `fort-cross-chain-router.deposit` |

**Key encoding functions:**

| Function | Encodes | Soroban Shape |
|----------|---------|---------------|
| `encodeStep()` | Step struct | ScvMap with 9 fields sorted alphabetically: action, amount, min_out, output_kind, output_to, params, protocol, token_in, token_out |
| `encodeAction(name)` | Action enum | ScvVec([Symbol(name)]) — unit variant |
| `stepAmountFull()` | StepAmount::Full | ScvVec([Symbol("Full")]) |
| `stepAmountBps(n)` | StepAmount::Bps(n) | ScvVec([Symbol("Bps"), U32(n)]) |
| `stepAmountFixed(n)` | StepAmount::Fixed(n) | ScvVec([Symbol("Fixed"), I128(n)]) |
| `valueKind(k)` | ValueKind enum | ScvVec([Symbol(k)]) |
| `outputTarget(t)` | OutputTarget enum | ScvVec([Symbol(t)]) |
| `adapterParamsNone()` | AdapterParams::None | ScvVec([Symbol("None")]) |
| `adapterParamsSoroswap(router, path, deadline)` | AdapterParams::Soroswap | ScvVec([Symbol("Soroswap"), ScvMap({deadline, path, router})]) |
| `adapterParamsAquaLp(poolIndex, tokens, measured)` | AdapterParams::AquaLp | ScvVec([Symbol("AquaLp"), ScvMap({measured, pool_index, tokens})]) |
| `encodeDepositEntry()` | DepositEntry struct | ScvMap with fields: amount, min_out, output_kind, params, protocol, token_out |

**Auth entry construction (`buildExecutorAuth`):**

Builds `SorobanAuthorizationEntry` with:
- Root invocation: `executor.execute_strategy(...executorArgs)`
- Sub-invocation: `token.transfer(user → executor, amount)`

Needed because the executor calls `token.transfer` on behalf of the user from its own context.

**Error code map (contract error → human readable):**

| Code | Meaning |
|------|---------|
| 10 | Contract already initialized |
| 11 | Contract not initialized |
| 20 | Contract is paused |
| 60 | Math overflow |
| 66 | Amount must be positive |
| 70 | Residual balance after sweep (I1 violation) |
| 81 | Transaction deadline expired |
| 82 | Empty input |
| 310 | Unknown protocol — adapter not registered |
| 311 | Protocol already registered |
| 312 | Protocol is disabled |
| 320 | Too many steps (max 20) |
| 321 | Token output mismatch |
| 322 | Output below minimum — slippage exceeded |
| 323 | Output kind mismatch |
| 324 | Unsupported step kind |
| 325 | Position step requires positive min_out |
| 326 | Position output must target user |
| 327 | Insufficient step balance |
| 328 | Non-positive step amount |
| 329 | Too many tokens (max 12) |
| 330 | Incomplete sweep |
| 600 | Adapter: unauthorized caller |
| 601 | Adapter: unsupported action |
| 602 | Adapter: wrong params variant |
| 603 | Adapter: slippage exceeded |
| 604 | Adapter: zero output |
| 605 | Adapter: venue not allowlisted |
| 606 | Adapter: not initialized |

**Token resolution (`resolveToken`):**

| Input format | Resolution |
|--------------|-----------|
| `C...` (56 chars) | Used directly as contract address |
| `"native"` | `config.xlm` (XLM SAC address) |
| `CODE:ISSUER` | Derived SAC via `Asset.contractId(passphrase)` |
| `0x...` (hex) | Defaults to `config.usdc` |
| Anything else | Defaults to `config.usdc` |

**Protocol key resolution (`resolveProtocolKey`):**

| Intent action | Registry key |
|---------------|-------------|
| `swap` | `"soroswap"` |
| `supplyCollateral` / `withdrawCollateral` | `"aqua"` |
| All others | `"aqua"` (only wired venue on testnet) |

**Pool reserve query (`computeAquaSwapBps`):**

Queries `token.balance(pool)` for both USDC and XLM via `simulateTransaction`, computes:
```
swap_bps = usdc_reserve * 10000 / (usdc_reserve + xlm_reserve)
```
Clamped to [100, 5000] (1%–50%). Fallback: 1000 (10%).

---

### 2.2 `backend/src/chains/stellar/simulator.ts` — StellarSimulator

Wraps Soroban RPC `simulateTransaction` JSON-RPC method.

| Method | Returns |
|--------|---------|
| `simulateRaw(txXdr)` | `RawSimulationResponse` with fee, transactionData, authEntries, returnValue, resourceCost |
| `simulate(txXdr)` | `StellarSimulationResult` (shaped for kernel) |

Two purposes:
1. **Preflight**: get required auth entries + resource footprint
2. **Verify**: confirm authorized transaction would succeed

---

### 2.3 `backend/src/chains/stellar/config.ts` — loadStellarConfig

Loads from environment variables:

| Env Var | Config Field | Default |
|---------|-------------|---------|
| `STELLAR_NETWORK_PASSPHRASE` | networkPassphrase | `"Test SDF Network ; September 2015"` |
| `STELLAR_HORIZON_URL` | horizonUrl | `https://horizon-testnet.stellar.org` |
| `STELLAR_SOROBAN_RPC_URL` | sorobanRpcUrl | `https://soroban-testnet.stellar.org` |
| `STELLAR_FORTRESS_VAULT` | vault | `CBOBG4NQQ...` |
| `STELLAR_FORTRESS_SWAP_ROUTER` | swapRouter | `CBMQR5IKJ...` |
| `STELLAR_FORTRESS_STRATEGY_EXECUTOR` | strategyExecutor | `CAPGYERTO...` |
| `STELLAR_FORTRESS_CROSS_CHAIN_ROUTER` | crossChainRouter | `CCF5S4GAM...` |
| `STELLAR_FORTRESS_LEVERAGE_EXECUTOR` | leverageExecutor | `""` |
| `STELLAR_FORTRESS_EXIT_EXECUTOR` | exitExecutor | `""` |
| `STELLAR_USDC_ASSET` | usdc | `CBIELTK6Y...` |
| `STELLAR_XLM_SAC` | xlm | `CDLZFC3SY...` |
| `STELLAR_AQUA_LP_ADAPTER` | protocols[0].contractId | - |
| `STELLAR_BLEND_POOL` | protocols[1].contractId | - |
| `STELLAR_SOROSWAP_ROUTER` | protocols[2].contractId | - |
| `STELLAR_AQUA_POOL_INDEX` | (kernel constructor) | `b2e02fcf...` |
| `STELLAR_AQUA_SHARE_TOKEN` | (kernel constructor) | Required, must start with C, 56 chars |
| `STELLAR_AQUA_POOL_ADDRESS` | (kernel computeAquaSwapBps) | `CCGFVAHVN...` |

Protocols registered:

| Name | adapterKey | apySource |
|------|-----------|-----------|
| Aquarius | `"aqua"` | `"aquarius-amm"` |
| Blend | `"blend"` | `"blend-pool"` |
| Soroswap | `"soroswap"` | `"soroswap-amm"` |

---

### 2.4 `backend/src/chains/stellar/types.ts`

| Type | Purpose |
|------|---------|
| `StellarAsset` | String: `"CODE:ISSUER"`, `"native"`, or `C...` SAC address |
| `StellarProtocolEntry` | {name, contractId, apySource, displayName, adapterKey} |
| `StellarChainConfig` | All contract addresses + network + tokens + protocols |
| `StellarTransaction` | {vm:"stellar", xdr, networkPassphrase, operations[]} |
| `StellarOperation` | {type, description, contractId?, functionName?} |
| `StellarSimulationResult` | {success, fee, error?, resourceCost?, authEntries?} |

---

### 2.5 `backend/src/chains/stellar/protocols/adapter.ts`

Defines interfaces:

| Interface | Methods |
|-----------|---------|
| `StellarProtocolAdapter` | `buildDeposit(ctx, params)`, `buildWithdraw(ctx, params)` |
| `StellarSwapAdapter` | `buildSwap(ctx, params)` |

Types:
- `SorobanInvocation` = {contractId, functionName, args, description}
- `AdapterContext` = {walletAddress, usdcAsset, vaultContractId}
- `DepositParams` = {amount: bigint, poolId?}
- `WithdrawParams` = {amount: bigint, poolId?}
- `SwapParams` = {tokenIn, tokenOut, amountIn, minAmountOut}

Utilities:
- `assetToScVal(asset)` — resolves native/SAC/CODE:ISSUER to ScVal Address
- `amountToI128(amount)` — bigint to ScVal i128
- `addressToScVal(address)` — G.../C... to ScVal Address

---

### 2.6 `backend/src/chains/stellar/protocols/blend.ts` — BlendAdapter

Builds Soroban invocations targeting Blend Pool contract:

| Method | Blend entry point | Args |
|--------|------------------|------|
| `buildDeposit()` | `supply(from, pool_address, asset, amount)` | - |
| `buildWithdraw()` | `withdraw(from, pool_address, asset, amount, to)` | amount=0 → i128 MAX (withdraw all) |
| `buildBorrow()` | `borrow(from, pool_address, asset, amount, to)` | - |
| `buildRepay()` | `repay(from, pool_address, asset, amount)` | - |
| `buildSupplyCollateral()` | `supply(from, pool_address, asset, amount)` | Same as supply |

---

### 2.7 `backend/src/chains/stellar/protocols/soroswap.ts` — SoroswapAdapter

| Method | Router entry point | Args |
|--------|-------------------|------|
| `buildSwap()` | `swap_exact_tokens_for_tokens(amount_in, amount_out_min, path, to, deadline)` | - |
| `buildSwapExactOut()` | `swap_tokens_for_exact_tokens(amount_out, amount_in_max, path, to, deadline)` | - |

Token path is always direct pair (no multi-hop currently).

---

### 2.8 `backend/src/chains/stellar/protocols/index.ts`

`buildStellarAdapterRegistry(config)` → `StellarAdapterRegistry`:
- `lending`: Map of StellarProtocolAdapter (Blend only currently)
- `swap`: StellarSwapAdapter (Soroswap only currently)

---

## 3. Fortress_Steller Contracts — Complete Map

### 3.1 `fort-strategy-executor` — Primary Entry Point

**File:** `contracts/fort-strategy-executor/src/lib.rs`
**Deployed:** `CAPGYERTOZNN2SMM54R55TAKOJXQZXJ7OXIBJSP6PARYZUWOXJC74NJA`

The backend's primary target. All deposit/withdraw/strategy flows call `execute_strategy`.

**Entry points:**

| Function | Auth | Purpose |
|----------|------|---------|
| `execute_strategy(user, seed_token, seed_amount, steps, extra_sweep, deadline)` | `user.require_auth()` | Run N steps atomically, sweep everything back to user |
| `register_protocol(protocol, adapter)` | owner | Add adapter to registry |
| `remove_protocol(protocol)` | owner | Remove from registry |
| `set_protocol_enabled(protocol, enabled)` | owner | Enable/disable |
| `protocols()` | none | List registered keys |
| `protocol(key)` | none | Get ProtocolInfo for key |
| `rescue(token, to, amount)` | owner | Emergency token recovery |
| `pause() / unpause()` | owner | Circuit breaker |
| `queue_upgrade / execute_upgrade` | owner+timelock | WASM upgrade |

**Constants:**
- `MAX_STEPS = 20`
- `MAX_TOKENS = 12`

**Step struct fields (alphabetical order for ScvMap encoding):**

```
action: Action          — Swap, Supply, AddLiquidity, RemoveLiquidity, etc.
amount: StepAmount      — Full | Bps(u32) | Fixed(i128)
min_out: i128           — slippage floor
output_kind: ValueKind  — Token | Position | None
output_to: OutputTarget — Executor | User
params: AdapterParams   — None | Soroswap(...) | AquaLp(...) | ...
protocol: Symbol        — registry key ("aqua", "soroswap", "blend")
token_in: Address       — input token contract
token_out: Address      — expected output token contract
```

**Execution flow:**
1. `user.require_auth()` + pause/deadline checks
2. Build token sweep set from: seed + all step.token_in + all step.token_out + extra_sweep (deduped, max 12)
3. Pull `seed_amount` of `seed_token` from user to executor
4. For each step: resolve amount → transfer to adapter → snapshot → call adapter.execute → verify output
5. Sweep all remaining balances back to user
6. `assert_zero_balances` (I1 statelessness)

**Step amount resolution:**
- `Full` → read executor's current balance of token_in
- `Bps(n)` → bps_of(held_balance, n)
- `Fixed(v)` → literal value v

**NM-014 fix:** Delta snapshots per step (before=after_transfer, not shared global snapshot).

---

### 3.2 `fort-vault` — Split-Deposit Router

**File:** `contracts/fort-vault/src/lib.rs`
**Deployed:** `CBOBG4NQQXQK7M6XRA3MRK4ZMHDPZFUX5SICQ5TSPNIAMAMKVWPY4PN5`

Splits one deposit into multiple protocols by weight. Not used by backend currently (backend routes everything through executor).

**Entry points:**

| Function | Auth | Purpose |
|----------|------|---------|
| `deposit(user, entries: Vec<DepositEntry>, deadline)` | user | Split deposit across protocols |
| `withdraw(user, entries: Vec<WithdrawEntry>, deadline)` | user | Redeem positions back |
| `rebalance(user, entries: Vec<RebalanceEntry>, deadline)` | user | Move between protocols |
| `base_asset()` | none | The token this vault routes |
| Fee management | owner | queue/execute/cancel fee change, set recipient |
| Registry | owner | register/remove/enable protocols |

**Constants:**
- `MAX_ENTRIES = 10`
- `MAX_FEE_BPS` (from fee module)

**DepositEntry fields:** amount, min_out, output_kind, params, protocol, token_out
**WithdrawEntry fields:** protocol, token_in, amount, input_kind, output_kind, token_out, min_out, params
**RebalanceEntry fields:** from_protocol, to_protocol, token_in, amount, from_input_kind, from_params, min_intermediate, to_output_kind, token_out, min_out, to_params

---

### 3.3 `fort-swap-router` — Swap Then Split

**File:** `contracts/fort-swap-router/src/lib.rs`
**Deployed:** `CBMQR5IKJP5VV7GBTN6KZACASNIVMH7DFG66HYJPYFWPIATZNFE42TQF`

Swaps a non-base token → base asset, then splits proceeds by BPS across protocols.

| Function | Auth | Purpose |
|----------|------|---------|
| `swap_and_split(user, token_in, amount_in, swap: SwapLeg, entries: Vec<SplitEntry>, deadline)` | user | Swap + fan out by BPS |

**Constants:** `MAX_ENTRIES = 9`

**SplitEntry fields:** protocol, bps(u32), output_kind, token_out, min_out, params
**SwapLeg fields:** protocol, min_out, params

BPS must sum to exactly 10000. Remainder assigned to last entry.

---

### 3.4 `fort-cross-chain-router` — Bridge Escrow

**File:** `contracts/fort-cross-chain-router/src/lib.rs`
**Deployed:** `CCF5S4GAML4LKTBPLMYBU63FN7ZOAPMLBDBKHH2VNW5URBR3EF6L5VXH`

**The only contract that holds user funds across transactions.** Everything else is stateless.

**Outbound (deposit):**

| Function | Auth | Purpose |
|----------|------|---------|
| `deposit(sender, token, amount, dest_chain, recipient, receive_token)` | sender | Escrow + record request |
| `bridge_deposit(caller, id, params, deadline)` | keeper | Hand escrowed funds to bridge |
| `fail_deposit(caller, id)` | keeper | Mark as failed, start refund clock |
| `refund_deposit(id)` | anyone | Return failed deposit after delay |

**Inbound (withdraw):**

| Function | Auth | Purpose |
|----------|------|---------|
| `request_withdraw(user, token, amount)` | user | Record intent |
| `begin_fulfill(caller, id)` | keeper | Lock against cancellation (NM-017 fix) |
| `fulfill_withdraw(caller, id, amount)` | keeper | Commit funds |
| `claim_withdraw(id)` | recorded user | Take committed funds |
| `cancel_withdraw(id)` | recorded user | Cancel (only from Requested state) |

**Constants:**
- `REFUND_DELAY_LEDGERS = 17_280` (~24 hours at 5s/ledger)
- Request ID: `sha256(domain ‖ sender ‖ nonce ‖ network_id)` — nonce is contract-owned, no caller input

**Deposit state machine:** Pending → Completed | Failed → Refunded
**Withdraw state machine:** Requested → Fulfilling → Fulfilled → Claimed | Requested → Cancelled

**Accounting invariant:** `balance == escrowed + pending_withdraw + rescuable`

---

### 3.5 `leverage-executor` — Flash Open

**File:** `contracts/leverage-executor/src/lib.rs`
**Not deployed on testnet** (needs Blend pool + Soroswap)

| Function | Auth | Purpose |
|----------|------|---------|
| `open(user, params: BlendFlashParams, equity, min_collateral, deadline)` | user | One-shot leveraged position open |

Flow: Approve collateral → transfer equity → adapter.execute(FlashLoan/Open) → clear allowance → sweep
**Not upgradeable** (deliberate — holds user allowances, NM-104 fix)

---

### 3.6 `exit-executor` — Flash Close

**File:** `contracts/exit-executor/src/lib.rs`
**Not deployed on testnet** (needs Blend pool + Soroswap)

| Function | Auth | Purpose |
|----------|------|---------|
| `close(user, params: BlendFlashParams, min_out, deadline)` | user | One-shot position unwind |
| `preview(user, pool, debt_asset, collateral_asset)` | none | Read current debt + collateral |

Flow: Read debt/collateral → approve debt_asset → adapter.execute(FlashLoan/Close) → verify debt=0 → clear allowance → sweep
**Not upgradeable** (same reason as leverage-executor)

---

## 4. Adapters — Complete Map

### 4.1 `aqua-lp-adapter`

**File:** `contracts/adapters/aqua-lp-adapter/src/lib.rs`
**Deployed:** `CDRBN6VIZ7RCVLO5CEFKVW7KUYCBJYUV2XX6T6H4JE4IQE3MJL34VDFL`
**Target:** Aquarius Router `CBCFTQSPDBAIZ6R6PJQKSQWKNKWH2QIV3I4J72SHWBIK3ADRRAM5A6GD`
**Auth class:** ActorOnly (Class B) — sweeps output to beneficiary

| Action | What it does |
|--------|-------------|
| `AddLiquidity` | Balanced deposit using adapter's balance of ALL pool tokens as desired_amounts |
| `RemoveLiquidity` | Burns LP shares, receives all underlying tokens, reports measured token |
| `ClaimRewards` | Claims incentives, reports measured token |

**Pool allowlist key:** `sha256(token_0 ‖ ... ‖ token_n ‖ pool_index)` — ADR-014
**Tokens MUST be sorted** ascending by contract address (router rejects unsorted with error 2002)
**MAX_POOL_TOKENS = 4**

**Router calls:**
- `deposit(user, tokens, pool_index, desired_amounts, min_shares)`
- `withdraw(user, tokens, pool_index, share_amount, min_amounts)`
- `claim(user, tokens, pool_index)`
- `share_id(tokens, pool_index)` → LP token address
- `get_pools(tokens)` → Map<BytesN<32>, Address>

**Auth:** Uses `authorize_pool_deposit` / `authorize_pool_withdraw` / `authorize_burn` for sub-invocations the router makes on the adapter's behalf.

---

### 4.2 `soroswap-adapter`

**File:** `contracts/adapters/soroswap-adapter/src/lib.rs`
**Auth class:** ActorOnly (Class B) — `to` parameter funds AND receives

| Action | What it does |
|--------|-------------|
| `Swap` | `swap_exact_tokens_for_tokens(amount_in, amount_out_min, path, to=adapter, deadline)` |

**Allowlist:** Two-level — router address AND entry point (`"swap_exact_tokens_for_tokens"`)
**MAX_PATH = 4** (each hop = a pair contract in footprint)
**Auth:** `authorize_pull` for `transfer(adapter → pair, amount)` the router makes

Verification: measures own balance delta, sweeps to beneficiary. `min_out` enforced twice (router native + adapter check).

---

### 4.3 `blend-supply-adapter`

**File:** `contracts/adapters/blend-supply-adapter/src/lib.rs`
**Auth class:** DirectReceiver (Class A) — `submit(from, spender, to)` names receiver

| Action | What it does | Output |
|--------|-------------|--------|
| `Supply` | `submit(from=user, spender=adapter, to=user, [REQ_SUPPLY])` | `ValueKind::Position` (internal accounting) |
| `Withdraw` | `submit(from=user, spender=adapter, to=user, [REQ_WITHDRAW])` | `ValueKind::Token` (real token paid out) |

Measures supply position via `get_positions(user).supply[asset]` before/after.

---

### 4.4 `blend-strategy-adapter`

**File:** `contracts/adapters/blend-strategy-adapter/src/lib.rs`
**Auth class:** DirectReceiver (Class A)

| Action | Request type | Measure | Output |
|--------|-------------|---------|--------|
| `SupplyCollateral` | 2 | collateral map gain | `Position` |
| `WithdrawCollateral` | 3 | token balance gain | `Token` |
| `Borrow` | 4 | token balance gain | `Token` |
| `Repay` | 5 | liabilities map reduction | `Position` |

Supports batched ops via `BlendStrategyParams { pool, ops: Vec<BlendOp> }`.
**MAX_OPS = 6** (bounded by Blend's `max_positions = 6`)

`AmountSource` resolution: `FromInput` → protocol's amount, `Bps(n)` → fraction, `Full` → adapter balance.

---

### 4.5 `blend-flashloan-adapter`

**File:** `contracts/adapters/blend-flashloan-adapter/src/lib.rs`
**Auth class:** DirectReceiver — position credited to user (from=user)

| Action | Mode | Flashes | Result |
|--------|------|---------|--------|
| `FlashLoan` | `Open` | Debt asset | Collateral position gained |
| `FlashLoan` | `Close` | Collateral asset | Debt cleared |

Arms `blend-flash-receiver` before calling `pool.flash_loan`.
**MAX_FLASH_BPS = 30_000** (3x equity → 4x position)

**Open requests:** `[SupplyCollateral(collateral, min_out)]`
**Close requests:** `[Repay(debt, D), WithdrawCollateral(collateral, C), Repay(collateral, C)]`

---

### 4.6 `bridge-adapter`

**File:** `contracts/adapters/bridge-adapter/src/lib.rs`
**Auth class:** ActorOnly — adapter is `sender`, no receiver on this chain

| Action | What it does | Output |
|--------|-------------|--------|
| `Bridge` | `swap_and_bridge(sender=adapter, token, amount, recipient, dest_chain, receive_token, nonce, gas, fee)` via Allbridge Core | `ValueKind::None` |

**Nonce:** Derived from `U256(network_hash[0:8], sender_bytes[0:8], sender_bytes[8:16], counter)`.
`min_out` must be 0 (unenforceable from this chain).

---

### 4.7 `sep56-vault-adapter` (not wired on testnet)

Targets any SEP-56 compliant vault. Actions: Supply/Withdraw.

### 4.8 `sushi-adapter` (not wired on testnet)

Targets Sushi v3 concentrated liquidity. Action: Swap. Pool resolved via factory.

### 4.9 `blend-flash-receiver` (callback contract)

Receives the flash loan callback from Blend pool. Arms/disarms pattern — never an adapter itself.

---

## 5. Shared Crates

### 5.1 `fort-interfaces` — The Universal Adapter Interface

**One trait, one `execute()`:**

```rust
fn execute(
    env, caller, action, token_in, amount, beneficiary, min_out, params
) -> Result<Outcome, AdapterError>
```

**Action enum variants:** Swap, Supply, Withdraw, SupplyCollateral, WithdrawCollateral, Borrow, Repay, FlashLoan, AddLiquidity, RemoveLiquidity, ClaimRewards, Bridge

**AdapterParams variants:** None, Soroswap, BlendSupply, BlendStrategy, BlendFlash, Sep56Vault, Sushi, AquaLp, Bridge

**ValueKind:** Token (balance-delta verifiable), Position (adapter-measured only), None (nothing on this chain)

**Outcome:** { kind: ValueKind, token_out: Address, amount_out: i128 }

**ProtocolInfo:** { adapter: Address, enabled: bool }

---

### 5.2 `fort-common` — Shared Security Substrate

| Module | Purpose |
|--------|---------|
| `ownership` | Two-step ownership transfer (propose/accept) |
| `pause` | Circuit breaker (pause/unpause/when_not_paused) |
| `math` | Safe arithmetic (add/sub/bps_of/require_positive/split_by_weights) |
| `sweep` | `sweep_many(tokens, to)` + `assert_zero_balances(tokens)` |
| `deadline` | `require_not_expired(env, deadline_u64)` |
| `ttl` | `extend_instance`, `extend_persistent` — TTL management |
| `upgrade` | Timelocked WASM upgrade (queue/execute) |
| `allowlist` | Two-level allowlist (target + entry_point) |
| `timelock` | Generic timelocked action queue |
| `storage` | CommonKey enum, QueuedAction |

---

### 5.3 `fort-testkit` — Test Helpers (not deployed)

Test utilities for integration/property/adversarial tests.

---

## 6. Backend → Contract Call Mapping

### 6.1 Deposit Flow (Current Working Path)

```
User: "deposit 10 XLM into Aquarius"
  │
  ▼
Planner extracts: { action: "deposit", amount: "100000000", allocations: [{protocol: "Aquarius", bps: 10000}] }
  │
  ▼
StellarKernel.buildDeposit():
  1. computeAquaSwapBps() → queries pool reserves → e.g. 1000 BPS (10%)
  2. Builds 1-step strategy: Swap XLM→USDC via Soroswap at computed BPS
  3. Calls: execute_strategy(user, XLM_SAC, 100000000, [step], [], deadline)
  │
  ▼
On-chain execution:
  executor pulls 100000000 XLM from user
  step: Swap with Bps(1000) → soroswap-adapter swaps 10% to USDC
  sweep: returns remaining XLM + acquired USDC to user
```

### 6.2 Withdraw Flow

```
User: "withdraw all from Aquarius"
  │
  ▼
StellarKernel.buildWithdraw():
  1. Builds 1-step: RemoveLiquidity with Full amount
  2. seed_token = aquaShareToken, seed_amount = 1 (minimal, step uses Full)
  3. extra_sweep = [USDC, XLM] (pool pays both tokens)
  4. Calls: execute_strategy(user, shareToken, 1, [step], [USDC, XLM], deadline)
  │
  ▼
On-chain:
  executor pulls 1 share token (step reads Full balance from user's actual LP balance)
  step: RemoveLiquidity → aqua-lp-adapter burns shares → receives all pool tokens
  sweep: returns USDC + XLM to user
```

### 6.3 Strategy Flow (Multi-step)

```
StellarKernel.buildStrategy():
  For each step in intent.steps:
    - Map action: swap→"Swap", supplyCollateral→"SupplyCollateral", etc.
    - Amount: amountFixed→Fixed, bps=10000→Full, else→Bps(bps)
    - outputTo: last step→"User", others→"Executor"
    - params: LP actions→AquaLpParams, others→None
    - protocol: resolveProtocolKey(action)
  │
  ▼
  execute_strategy(user, inputToken, inputAmount, steps, [], deadline)
```

### 6.4 Bridge Flow

```
StellarKernel.buildBridge():
  1. recipient = addressTo32Bytes(walletAddress)
  2. Calls: cross_chain_router.deposit(user, USDC, amount, dest_chain_id, recipient, receive_token_bytes)
  │
  ▼
On-chain:
  Router escrows USDC, records DepositRequest with status=Pending
  Keeper later calls bridge_deposit to send to bridge
```

---

## 7. Testnet Deployment State

From `deploy/testnet.manifest.json`:

| Contract | Address | Status |
|----------|---------|--------|
| fort-vault | `CBOBG4NQQ...` | Deployed |
| fort-swap-router | `CBMQR5IKJ...` | Deployed |
| fort-strategy-executor | `CAPGYERTO...` | Deployed |
| fort-cross-chain-router | `CCF5S4GAM...` | Deployed |
| leverage-executor | - | Not deployed |
| exit-executor | - | Not deployed |

**Adapters deployed:**
| Venue | Caller | Adapter ID | Target |
|-------|--------|-----------|--------|
| aqua | executor | `CDRBN6VIZ...` | `CBCFTQSPD...` (Aquarius Router) |

**Skipped (not wired):**
- No `FORT_SOROSWAP_ROUTER` — swap legs unreachable
- No `FORT_SEP56_VAULT` — share-vault legs unreachable
- No `FORT_BLEND_POOL` — flash executors and Blend legs skipped
- No `FORT_ALLBRIDGE` — cross-chain router deployed but cannot bridge
- Bridge adapter deployed with NO bridge allowlisted
- Flash executors not deployed (need Blend + Soroswap)

**Owner:** `GDYNO26UF3CKKGOYCAQCLDOFJ4ANDGELO4UD6LS2CKWP6LRDKU5WKHJT`
**Keeper:** `GCUJTNOAUMO4I4CISRYJA2FSMPRFHZP3MAHGMUM7S3ZNCHZ22QL5H424`
**Base asset:** `CBIELTK6YBZJU5UP2WWQEUCYKLPU6AUNZ2BQ4WWFEIE3USCIHMXQDAMA` (USDC SAC)

---

## 8. Key Differences from EVM

| Aspect | EVM | Stellar |
|--------|-----|---------|
| Transaction model | Multiple EVM txs possible | Single Soroban XDR envelope |
| Simulation | Tenderly fork simulation | Soroban RPC `simulateTransaction` |
| Auth | ERC-20 approve/transferFrom | `require_auth()` + auth entries in XDR |
| Token standard | ERC-20 | SEP-41 (Soroban token trait) |
| Amount encoding | uint256 | i128 (ScVal) |
| Struct encoding | ABI encoding | ScvMap with Symbol keys sorted alphabetically |
| Enum encoding | uint8 | ScvVec with variant name (Symbol) as first element |
| Primary router | fort-vault (ERC-4626 fast path) | fort-strategy-executor (no vault standard) |
| Leverage | Morpho flash loans + loops | Blend flash_loan (one-shot, no loop needed) |
| Upgrade pattern | Proxy (UUPS) | `queue_upgrade` + timelocked `execute_upgrade` (direct WASM swap) |
| Sweep invariant | Post-tx balance checks | Per-call `assert_zero_balances` (I1 statelessness) |

---

## 9. Environment Variables Required for Stellar

```env
# Network
STELLAR_NETWORK_PASSPHRASE="Test SDF Network ; September 2015"
STELLAR_HORIZON_URL=https://horizon-testnet.stellar.org
STELLAR_SOROBAN_RPC_URL=https://soroban-testnet.stellar.org

# Fortress Contracts
STELLAR_FORTRESS_VAULT=CBOBG4NQQXQK7M6XRA3MRK4ZMHDPZFUX5SICQ5TSPNIAMAMKVWPY4PN5
STELLAR_FORTRESS_SWAP_ROUTER=CBMQR5IKJP5VV7GBTN6KZACASNIVMH7DFG66HYJPYFWPIATZNFE42TQF
STELLAR_FORTRESS_STRATEGY_EXECUTOR=CAPGYERTOZNN2SMM54R55TAKOJXQZXJ7OXIBJSP6PARYZUWOXJC74NJA
STELLAR_FORTRESS_CROSS_CHAIN_ROUTER=CCF5S4GAML4LKTBPLMYBU63FN7ZOAPMLBDBKHH2VNW5URBR3EF6L5VXH
STELLAR_FORTRESS_LEVERAGE_EXECUTOR=
STELLAR_FORTRESS_EXIT_EXECUTOR=

# Tokens
STELLAR_USDC_ASSET=CBIELTK6YBZJU5UP2WWQEUCYKLPU6AUNZ2BQ4WWFEIE3USCIHMXQDAMA
STELLAR_XLM_SAC=CDLZFC3SYJYDZT7K67VZ75HPJVIEUVNIXF47ZG2FB2RMQQVU2HHGCYSC

# Protocol addresses
STELLAR_AQUA_LP_ADAPTER=CDRBN6VIZ7RCVLO5CEFKVW7KUYCBJYUV2XX6T6H4JE4IQE3MJL34VDFL
STELLAR_BLEND_POOL=
STELLAR_SOROSWAP_ROUTER=

# Aquarius pool config
STELLAR_AQUA_POOL_INDEX=b2e02fcfca6c96f8ad5cbd84e7784a777b36d9c96a2459402c4f458462aab7f0
STELLAR_AQUA_SHARE_TOKEN=<must query from router: share_id([USDC, XLM], pool_index)>
STELLAR_AQUA_POOL_ADDRESS=CCGFVAHVN4XGY2SKWNCLBMIJ6EPT3FELLMIBQMVTC2DNVX3HPBA23OMU
```

---

## 10. File Index

### Backend (`/home/juboi/Desktop/Fort/backend/`)

| File | Purpose |
|------|---------|
| `src/chains/stellar/kernel.ts` | StellarKernel — builds XDR transactions |
| `src/chains/stellar/simulator.ts` | StellarSimulator — Soroban RPC simulation |
| `src/chains/stellar/config.ts` | loadStellarConfig — env var loader |
| `src/chains/stellar/types.ts` | Stellar-specific TypeScript types |
| `src/chains/stellar/protocols/adapter.ts` | Adapter interfaces + utilities |
| `src/chains/stellar/protocols/blend.ts` | BlendAdapter — Blend invocation builder |
| `src/chains/stellar/protocols/soroswap.ts` | SoroswapAdapter — Soroswap invocation builder |
| `src/chains/stellar/protocols/index.ts` | Adapter registry builder |
| `src/chains/kernel.port.ts` | KernelPort interface (shared) |
| `src/chains/types.ts` | Vm type = "evm" \| "svm" \| "move" \| "stellar" |
| `src/domains/yield/types/intent.ts` | Intent schema (all actions) |
| `src/domains/yield/types/strategy.ts` | StrategyStep schema |
| `scripts/test_stellar_pipeline.cjs` | E2E test: Prompt → LLM → Kernel → Simulation |

### Fortress_Steller (`/home/juboi/Desktop/Fort/Fortress_Steller/`)

| File | Purpose |
|------|---------|
| `contracts/fort-strategy-executor/src/lib.rs` | Multi-step atomic executor |
| `contracts/fort-vault/src/lib.rs` | Split-deposit router |
| `contracts/fort-swap-router/src/lib.rs` | Swap + split router |
| `contracts/fort-cross-chain-router/src/lib.rs` | Bridge escrow |
| `contracts/leverage-executor/src/lib.rs` | Flash open leveraged position |
| `contracts/exit-executor/src/lib.rs` | Flash close leveraged position |
| `contracts/adapters/aqua-lp-adapter/src/lib.rs` | Aquarius AMM LP |
| `contracts/adapters/soroswap-adapter/src/lib.rs` | Soroswap DEX swap |
| `contracts/adapters/blend-supply-adapter/src/lib.rs` | Blend supply/withdraw |
| `contracts/adapters/blend-strategy-adapter/src/lib.rs` | Blend collateral/borrow/repay |
| `contracts/adapters/blend-flashloan-adapter/src/lib.rs` | Blend flash loan initiator |
| `contracts/adapters/blend-flash-receiver/src/lib.rs` | Flash loan callback receiver |
| `contracts/adapters/bridge-adapter/src/lib.rs` | Allbridge Core bridge |
| `contracts/adapters/sep56-vault-adapter/src/lib.rs` | SEP-56 vault |
| `contracts/adapters/sushi-adapter/src/lib.rs` | Sushi v3 swap |
| `crates/fort-interfaces/src/lib.rs` | FortAdapter trait + all types |
| `crates/fort-common/src/lib.rs` | Shared security primitives |
| `crates/fort-testkit/src/lib.rs` | Test utilities |
| `deploy/testnet.manifest.json` | Deployed addresses |
| `deploy/testnet.env` | Deployment env vars |
| `scripts/deploy.sh` | Main deploy script |
| `scripts/build.sh` | Build WASM artifacts |
| `scripts/verify_deployment.sh` | Post-deploy verification |
| `scripts/deploy-soroswap-adapter.sh` | Deploy soroswap adapter |
| `scripts/redeploy-mine.sh` | Re-deploy with owner key |
| `Cargo.toml` | Workspace definition |

---

## 11. Invariants (Referenced Throughout)

| ID | Rule | Where enforced |
|----|------|---------------|
| I1 | Statelessness — contract holds nothing when a call returns | `assert_zero_balances` at end of every user entry point |
| I2 | Direct delivery — output goes to user, not held by contract | Beneficiary parameter or sweep |
| I3 | Atomicity — whole strategy succeeds or reverts | Soroban's native transaction atomicity |
| I4 | Complete sweep — sweep set built before first step runs | Token dedup in executor/vault before execution |
| I5 | Allowlisting — venues are explicitly permitted | Registry + `require_venue` / `require_allowed` |
| I6 | No caller-inflated amounts — no raw i128 in AdapterParams | AmountSource, BPS derivation |
| I7 | No standing allowances — cleared in same tx | leverage/exit executors clear + assert |
| I8 | Slippage bounds — every leg carries min_out | Checked by adapter AND caller |
| I11 | Registry consistency — key list and entry map mutate together | Paired put/remove in registry modules |
| I12 | No dust — remainder assigned to last entry | split_by_weights / split_with_remainder_to_last |

---

## 12. Scripts Reference

### Backend scripts (stellar-related):

| Script | Purpose |
|--------|---------|
| `scripts/test_stellar_pipeline.cjs` | Full E2E: prompt → planner → kernel → simulation |
| `scripts/_test_step.mts` | Single step test helper |
| `scripts/_check_sim_auth_response.mts` | Debug simulation auth responses |
| `scripts/_check_xdr_auth.mts` | Inspect XDR auth entries |
| `scripts/_trace_auth.mts` | Trace auth tree |
| `scripts/_trace_prepare.mts` | Trace prepareTransaction |
| `scripts/broker_auth_setters.cjs` | Check broker contract auth |
| `scripts/verify_auth_source.cjs` | Verify auth sources |

### Fortress_Steller scripts:

| Script | Purpose |
|--------|---------|
| `scripts/build.sh` | Build all WASM artifacts |
| `scripts/deploy.sh` | Full deployment sequence |
| `scripts/deploy-soroswap-adapter.sh` | Deploy soroswap adapter only |
| `scripts/redeploy-mine.sh` | Redeploy with custom owner |
| `scripts/verify_deployment.sh` | Post-deploy verification (reads on-chain state) |
| `scripts/check_spec.sh` | Check contract spec compliance |
| `scripts/check_venues.sh` | Verify venue allowlists |
| `scripts/e2e.sh` | End-to-end test runner |
