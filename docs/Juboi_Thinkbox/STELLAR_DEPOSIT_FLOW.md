# Stellar Deposit Flow — Architecture with Multi-Seed Executor

> This document traces 3 user prompts end-to-end through the codebase after the
> `execute_strategy_multi_seed` contract change + backend refactor.

---

## TL;DR

All Aquarius LP deposits produce a **2-transaction bundle**:

| Tx | Target | What | Budget |
|----|--------|------|--------|
| 1 | Soroswap Router (direct call, no executor) | Swap a fraction of XLM → USDC | ~35M CPU |
| 2 | Strategy Executor (`execute_strategy_multi_seed`) | Pull both XLM + USDC, AddLiquidity via aqua-adapter | ~55M CPU |

Both simulations show `success: true` before the user signs anything. Tx 2 is simulated using a pre-funded **simulation wallet** to bypass the state dependency on Tx 1.

---

## Changes Required

### Contract: `fort-strategy-executor/src/lib.rs`

**ADD** new entry point:
```rust
pub fn execute_strategy_multi_seed(
    env: Env,
    user: Address,
    seeds: Vec<(Address, i128)>,  // pull multiple tokens upfront
    steps: Vec<Step>,
    extra_sweep: Vec<Address>,
    deadline: u64,
) -> Result<u32, ExecutorError>
```
Identical invariants to `execute_strategy` (I1, I3, I4, I8). Only difference: pulls N tokens from user instead of 1 before running steps.

### Backend: `kernel.ts`

| Method | Change |
|--------|--------|
| `buildDirectSwap()` | **NEW** — raw Soroswap router call, no executor |
| `buildMultiSeedLp()` | **NEW** — `execute_strategy_multi_seed` with 2 seeds + AddLiquidity step |
| `buildMultiSeedAuth()` | **NEW** — auth entry with N sub-invocations (one transfer per seed) |
| `estimateSwapOutput()` | **NEW** — compute expected USDC from pool reserves |
| `buildDeposit()` | **MODIFIED** — returns 2 transactions |
| `buildSwapAndDeposit()` | **MODIFIED** — returns 2 transactions |
| `execute()` | **MODIFIED** — simulates each tx, uses simulation wallet for Tx 2 |

### Environment: `.env`

**ADD:**
```env
# Pre-funded wallet for simulating Tx 2 (holds XLM + USDC). Never used for real txs.
STELLAR_SIMULATION_WALLET=G...
```

---

## Simulation Strategy (Both Txs Show Green)

### The Problem
Soroban `simulateTransaction` runs against **current ledger state**. Tx 2 pulls USDC from the user, but the user has no USDC yet — it comes from Tx 1. Simulating Tx 2 with the real user fails.

### The Solution: Simulation Wallet

Keep a funded testnet account (`STELLAR_SIMULATION_WALLET`) that holds both XLM and USDC. When simulating Tx 2:

1. Build Tx 2 with **simulation wallet** as the `user` address
2. Call `simulateTransaction` → passes (wallet has both tokens)
3. This proves: contract logic works, adapter is registered, pool exists, budget fits
4. Return the REAL Tx 2 (with actual user address) in the API response

**Why this is honest:** Simulation validates contract logic and resource consumption, not the specific user's balance. If it passes for any funded account, it will pass for the user once they hold the tokens (which Tx 1 provides).

### Backend pseudocode:

```typescript
async execute(intent, walletAddress, log) {
  const { tx1, tx2, xlmForLp, usdcEstimate } = await this.buildDeposit(intent, walletAddress);

  // Tx 1: simulate with REAL user (user has XLM)
  const sim1 = await this.prepareAndSimulate(tx1.xdr);

  // Tx 2: simulate with SIMULATION WALLET (holds both tokens)
  const simWallet = process.env.STELLAR_SIMULATION_WALLET;
  const tx2ForSim = await this.buildMultiSeedLp(simWallet, xlmForLp, usdcEstimate);
  const sim2 = await this.prepareAndSimulate(tx2ForSim.xdr);

  return {
    intent,
    description: "...",
    transactions: [
      { ...tx1.transaction, xdr: sim1.preparedXdr },
      { ...tx2.transaction, xdr: tx2.xdr },  // real user's address
    ],
    simulation: {
      success: sim1.success && sim2.success,
      fee: addFees(sim1.fee, sim2.fee),
      bundle: [
        { step: "Swap XLM → USDC", success: sim1.success, fee: sim1.fee },
        { step: "Add Liquidity", success: sim2.success, fee: sim2.fee },
      ]
    }
  };
}
```

### What the frontend receives:

```json
{
  "simulation": {
    "success": true,
    "fee": "253000",
    "bundle": [
      { "step": "Swap XLM → USDC", "success": true, "fee": "103000" },
      { "step": "Add Liquidity", "success": true, "fee": "150000" }
    ]
  },
  "transactions": ["<tx1 xdr>", "<tx2 xdr>"]
}
```

Both green. User sees full confirmation before signing.

---

## Frontend Flow

```
User types: "deposit 10 XLM into Aquarius"
         │
         ▼
┌──────────────────────────────────────────────────────────────┐
│  Frontend: POST /api/plan { prompt, chain: "stellar", wallet }│
└──────────────────────────┬───────────────────────────────────┘
                           │
                           ▼
┌──────────────────────────────────────────────────────────────┐
│  Backend: builds 2 txs, simulates both (sim wallet for Tx 2) │
│  Returns: { transactions: [tx1, tx2], simulation: both green }│
└──────────────────────────┬───────────────────────────────────┘
                           │
                           ▼
┌──────────────────────────────────────────────────────────────┐
│  Frontend shows preview:                                      │
│                                                               │
│  "Deposit 10 XLM into Aquarius XLM/USDC LP"                  │
│  ┌─────────────────────────────────────────────────────┐      │
│  │ Step 1: Swap 0.91 XLM → USDC      ✅ simulated     │      │
│  │ Step 2: Add Liquidity (XLM+USDC)   ✅ simulated     │      │
│  │ Estimated fee: ~0.025 XLM total                     │      │
│  └─────────────────────────────────────────────────────┘      │
│                                                               │
│  [Confirm & Sign]                                             │
└──────────────────────────┬───────────────────────────────────┘
                           │ user clicks Confirm
                           ▼
┌──────────────────────────────────────────────────────────────┐
│  Frontend: presents tx1.xdr to wallet (Freighter/xBull)       │
│  Wallet popup: "Approve swap of 0.91 XLM?"                   │
│  User signs → frontend submits to Soroban RPC                 │
└──────────────────────────┬───────────────────────────────────┘
                           │
                           ▼
┌──────────────────────────────────────────────────────────────┐
│  Frontend: polls getTransaction(tx1_hash) until SUCCESS       │
│  Takes ~5-7 seconds (1-2 ledger closes)                       │
│                                                               │
│  UI shows: "Step 1/2: Swap confirmed ✅"                      │
└──────────────────────────┬───────────────────────────────────┘
                           │ confirmed
                           ▼
┌──────────────────────────────────────────────────────────────┐
│  Frontend: presents tx2.xdr to wallet                         │
│  Wallet popup: "Approve deposit into Aquarius LP?"            │
│  User signs → frontend submits to Soroban RPC                 │
└──────────────────────────┬───────────────────────────────────┘
                           │
                           ▼
┌──────────────────────────────────────────────────────────────┐
│  Frontend: polls getTransaction(tx2_hash) until SUCCESS       │
│  Takes ~5-7 seconds                                           │
│                                                               │
│  UI shows: "Step 2/2: Liquidity added ✅"                     │
│            "You received X LP shares"                         │
└──────────────────────────────────────────────────────────────┘
```

**Total time:** ~15 seconds (two 5-7s ledger waits + signing time)
**User actions:** 1 click "Confirm", 2 wallet sign popups

---

## Flow 1: "add liquidity with 10 XLM to Aquarius XLM/USDC pool"

### Planner → Intent
```json
{ "action": "deposit", "amount": "100000000", "allocations": [{ "protocol": "Aquarius", "bps": 10000 }] }
```

### Kernel routing
`intent.action === "deposit"` → `buildDeposit()`

### buildDeposit() logic
1. `computeAquaSwapBps()` → queries pool reserves → e.g. 909 BPS (~9%)
2. `swapAmount = 100_000_000 * 909 / 10000 = 9_090_000` (0.909 XLM)
3. `xlmForLp = 100_000_000 - 9_090_000 = 90_910_000` (9.091 XLM)
4. `estimateSwapOutput(9_090_000)` → ~454_500 USDC (from reserve math)
5. Build Tx 1: `buildDirectSwap(user, 9_090_000)`
6. Build Tx 2: `buildMultiSeedLp(user, 90_910_000, 454_500)`

### Tx 1 on-chain (~35M CPU)
```
soroswap_router.swap_exact_tokens_for_tokens(9_090_000, 0, [XLM, USDC], user, deadline)
  → XLM.transfer(user → pair, 9_090_000)
  → pair.swap()
  → USDC.transfer(pair → user, ~454_500)
```
User signs: authorize XLM transfer to pair.

### Tx 2 on-chain (~55M CPU)
```
executor.execute_strategy_multi_seed(user, [(XLM, 90_910_000), (USDC, 454_500)], [AddLiquidity], [], deadline)
  → user.require_auth()
  → XLM.transfer(user → executor, 90_910_000)
  → USDC.transfer(user → executor, 454_500)
  → run_step(AddLiquidity):
      → XLM.transfer(executor → aqua_adapter, 90_910_000)
      → USDC.transfer(executor → aqua_adapter, 454_500)  [existing "other pool token" logic]
      → aqua_adapter.execute(AddLiquidity):
          → aquarius_router.deposit(adapter, [USDC, XLM], pool_index, [454_500, 90_910_000], 0)
          → LP shares minted to adapter
          → LP.transfer(adapter → user, shares)
  → sweep: assert executor holds nothing
```
User signs: authorize XLM + USDC transfers to executor.

### Result
User goes from: `100_000_000 XLM` → `LP shares representing ~9.09 XLM + ~0.45 USDC in pool`

---

## Flow 2: "deposit 1 XLM into Aquarius"

**Identical to Flow 1, different amounts:**

| Parameter | Value |
|-----------|-------|
| totalAmount | 10_000_000 (1 XLM) |
| swapBps | ~909 |
| swapAmount | 909_000 |
| xlmForLp | 9_091_000 |
| estimatedUsdc | ~45_450 |

Same code path, same functions, same 2 txs.

---

## Flow 3: "swap 10 XLM to USDC and deposit into Aquarius"

### Planner → Intent
```json
{ "action": "swapAndDeposit", "inputToken": "native", "amount": "100000000", "minUsdcOut": "0", "allocations": [{ "protocol": "Aquarius", "bps": 10000 }] }
```

### Kernel routing
`intent.action === "swapAndDeposit"` → `buildSwapAndDeposit()`

### buildSwapAndDeposit() logic
Same as `buildDeposit()` — computes optimal split, builds 2 txs. The user said "swap and deposit" but the on-chain operation is identical: swap a fraction for balance, LP with both. The split computation is the same.

### Same 2 txs, same simulation, same frontend flow.

---

## Contract Change Detail

### File: `Fortress_Steller/contracts/fort-strategy-executor/src/lib.rs`

Add after `execute_strategy`:

```rust
/// Same as `execute_strategy` but pulls multiple seed tokens from the user.
///
/// # Why this exists
///
/// A Soroswap swap routed through the executor costs ~100M CPU — hitting the
/// per-tx budget limit. Splitting into [direct swap, multi-seed LP] keeps each
/// tx at ~35M and ~55M respectively.
///
/// # Invariants: I1, I3, I4, I8, I11 — same as execute_strategy.
pub fn execute_strategy_multi_seed(
    env: Env,
    user: Address,
    seeds: Vec<(Address, i128)>,
    steps: Vec<Step>,
    extra_sweep: Vec<Address>,
    deadline: u64,
) -> Result<u32, ExecutorError> {
    user.require_auth();
    pause::when_not_paused(&env).map_err(map_common)?;
    fort_common::deadline::require_not_expired(&env, deadline).map_err(map_common)?;

    if steps.is_empty() { return Err(map_common(CommonError::EmptyInput)); }
    if steps.len() > MAX_STEPS { return Err(ExecutorError::TooManySteps); }
    if seeds.is_empty() { return Err(map_common(CommonError::EmptyInput)); }

    // I4: sweep set before anything runs
    let mut tokens: Vec<Address> = Vec::new(&env);
    for seed in seeds.iter() {
        let (seed_token, seed_amount) = seed;
        math::require_positive(seed_amount).map_err(map_common)?;
        Self::note(&mut tokens, &seed_token)?;
    }
    for s in steps.iter() {
        Self::note(&mut tokens, &s.token_in)?;
        Self::note(&mut tokens, &s.token_out)?;
    }
    for t in extra_sweep.iter() {
        Self::note(&mut tokens, &t)?;
    }

    // Pull all seeds
    let here = env.current_contract_address();
    for seed in seeds.iter() {
        let (seed_token, seed_amount) = seed;
        TokenClient::new(&env, &seed_token).transfer(&user, &here, &seed_amount);
    }

    // Run steps (same as execute_strategy)
    for (i, step) in steps.iter().enumerate() {
        Self::run_step(&env, &user, i as u32, &step)?;
    }

    // Sweep (I4 + I1)
    for token in tokens.iter() {
        let client = TokenClient::new(&env, &token);
        let held = client.balance(&here);
        if held > 0 {
            client.transfer(&here, &user, &held);
            Swept { user: user.clone(), token: token.clone(), amount: held }.publish(&env);
        }
    }
    sweep::assert_zero_balances(&env, &tokens).map_err(map_common)?;

    StrategyExecuted { user, steps: steps.len(), tokens: tokens.len() }.publish(&env);
    Ok(steps.len())
}
```

---

## Backend Changes Summary

### New methods in `kernel.ts`:

**`buildDirectSwap(walletAddress, swapAmount)`**
- Builds raw `soroswap_router.swap_exact_tokens_for_tokens(amount, 0, [XLM, USDC], user, deadline)`
- No executor, no adapter wrapper
- Auth: user authorizes XLM transfer to pair (discovered by prepareTransaction)

**`buildMultiSeedLp(walletAddress, xlmAmount, usdcAmount)`**
- Builds `executor.execute_strategy_multi_seed(user, [(XLM, xlm), (USDC, usdc)], [AddLiquidity step], [], deadline)`
- Auth: user authorizes XLM.transfer + USDC.transfer to executor

**`buildMultiSeedAuth(walletAddress, seeds[], executorArgs)`**
- Constructs SorobanAuthorizationEntry with one sub-invocation per seed token transfer

**`estimateSwapOutput(xlmAmount)`**
- Uses pool reserves (already queried for BPS computation) to estimate USDC output
- Formula: `output = (xlm_in * usdc_reserve) / (xlm_reserve + xlm_in)` (constant-product)

### Modified `execute()`:
- Simulates Tx 1 with real user address
- Simulates Tx 2 with `STELLAR_SIMULATION_WALLET` address
- Reports combined `simulation.success = sim1.success && sim2.success`
- Returns both txs in `transactions[]` array

---

## Edge Cases

| Scenario | What happens |
|----------|-------------|
| Tx 1 fails (Soroswap pair drained) | User keeps their XLM. Frontend shows error. Stop. |
| Tx 1 succeeds but Tx 2 fails (price moved, less USDC than expected) | User has XLM + USDC in wallet. No loss. Frontend offers "Retry step 2" with rebuilt amounts. |
| User already holds USDC | Both txs can simulate against real user. Even better. |
| Very small deposit (<0.1 XLM) | Swap output rounds to 0 USDC. Backend should refuse with PlannerRefusal("Amount too small for LP deposit"). |

---

## Environment Setup

```env
# Add to .env alongside existing STELLAR_* vars:

# Pre-funded wallet for simulating multi-seed Tx 2.
# Must hold: ≥100 XLM + ≥10 USDC (enough for any simulated deposit).
# Never used for real transactions — simulation doesn't modify state.
STELLAR_SIMULATION_WALLET=GABC...YOUR_FUNDED_WALLET_HERE
```

Fund it once on testnet with `friendbot` + a small Soroswap swap to get USDC. It never gets spent.

---

## What All Three Prompts Produce

| Prompt | Intent Action | Code Path | Output |
|--------|--------------|-----------|--------|
| "add liquidity with 10 XLM to Aquarius XLM/USDC pool" | `deposit` | `buildDeposit()` | 2 txs: [swap, LP] |
| "deposit 1 XLM into Aquarius" | `deposit` | `buildDeposit()` | 2 txs: [swap, LP] |
| "swap 10 XLM to USDC and deposit into Aquarius" | `swapAndDeposit` | `buildSwapAndDeposit()` | 2 txs: [swap, LP] |

All produce the **same 2-transaction structure**. The only variable is the total amount.


---

## Deployment & Setup Commands

### 1. Simulation Wallet (ALREADY DONE)

```bash
# Key already generated and funded:
#   Address: GC3Y4IQVO5GEU3BNXDHEVS5NX5DLTDRGCN57BI6FLZ2EKC3DQ3RIYTOC
#   Key alias: simwallet
#   Holds: ~9950 XLM + 5.27 USDC
#
# If you need to regenerate or fund more:
stellar keys generate simwallet --network testnet
curl "https://friendbot.stellar.org/?addr=$(stellar keys address simwallet)"

# Add USDC trustline (required before receiving USDC):
stellar tx new change-trust --source-account simwallet --network testnet \
  --line "USDC:GBBD47IF6LWK7P7MDEVSCWR7DPUWV3NY3DTQEVFL4NAT4AQH3ZLLFLA5"

# Swap some XLM → USDC to fund the simulation wallet:
stellar contract invoke \
  --id CCJUD55AG6W5HAI5LRVNKAE5WDP5XGZBUDS5WNTIVDU7O264UZZE7BRD \
  --source simwallet --network testnet \
  -- swap_exact_tokens_for_tokens \
  --amount_in 500000000 --amount_out_min 0 \
  --path '["CDLZFC3SYJYDZT7K67VZ75HPJVIEUVNIXF47ZG2FB2RMQQVU2HHGCYSC","CBIELTK6YBZJU5UP2WWQEUCYKLPU6AUNZ2BQ4WWFEIE3USCIHMXQDAMA"]' \
  --to $(stellar keys address simwallet) \
  --deadline 9999999999
```

### 2. Redeploy Strategy Executor (with new `execute_strategy_multi_seed`)

After modifying `fort-strategy-executor/src/lib.rs`:

```bash
cd ~/Desktop/Fort/Fortress_Steller

# Build the updated executor
cargo build --target wasm32v1-none --release -p fort-strategy-executor

# Deploy new instance (gets a new contract ID)
./scripts/redeploy-mine.sh

# The script outputs new STELLAR_FORTRESS_STRATEGY_EXECUTOR and STELLAR_AQUA_LP_ADAPTER
# Update backend/.env with those addresses
```

**OR** if you want to upgrade the existing contract in-place (preserves address):

```bash
cd ~/Desktop/Fort/Fortress_Steller

# Build
cargo build --target wasm32v1-none --release -p fort-strategy-executor
WASM="target/wasm32v1-none/release/fort_strategy_executor.wasm"

# Upload the new WASM (doesn't deploy, just stores it)
WASM_HASH=$(stellar contract upload --wasm "$WASM" --source mykey --network testnet 2>&1 | tail -1)
echo "WASM hash: $WASM_HASH"

# Queue the upgrade (timelock)
stellar contract invoke \
  --id CBCR5SAEJQ2C5FXRSXAWWGGQY5H34HREWVYAHINPFUXLWEB7PNJWCBWZ \
  --source mykey --network testnet \
  -- queue_upgrade --wasm_hash "$WASM_HASH"

# Execute the upgrade (after timelock delay passes — check your contract's delay)
stellar contract invoke \
  --id CBCR5SAEJQ2C5FXRSXAWWGGQY5H34HREWVYAHINPFUXLWEB7PNJWCBWZ \
  --source mykey --network testnet \
  -- execute_upgrade --wasm_hash "$WASM_HASH"
```

**Note:** On testnet, it's usually easier to just redeploy fresh (`./scripts/redeploy-mine.sh`) since there's no real state to preserve.

### 3. Verify the new entry point exists

After deployment, verify `execute_strategy_multi_seed` is callable:

```bash
# Check the contract spec includes the new function:
stellar contract info interface \
  --id <NEW_EXECUTOR_ID> \
  --network testnet 2>&1 | grep multi_seed
```

### 4. Deploy Soroswap adapter (if not already done)

The direct Soroswap swap in Tx 1 calls the router directly — no adapter needed for that. But for completeness, if you want the executor to also have swap capability for other flows:

```bash
cd ~/Desktop/Fort/Fortress_Steller
EXECUTOR_ID=<your-executor-id> ./scripts/deploy-soroswap-adapter.sh
```

### 5. Update backend/.env

After redeployment, update these vars:
```env
STELLAR_FORTRESS_STRATEGY_EXECUTOR=<new executor contract id>
STELLAR_AQUA_LP_ADAPTER=<new adapter contract id>
STELLAR_SIMULATION_WALLET=GC3Y4IQVO5GEU3BNXDHEVS5NX5DLTDRGCN57BI6FLZ2EKC3DQ3RIYTOC
```

### 6. Test the pipeline

```bash
cd ~/Desktop/Fort/backend
node scripts/test_stellar_pipeline.cjs
```

---

## How to Create/Fund the Simulation Wallet (Reference)

The simulation wallet is just a regular Stellar testnet account that you keep funded. It's used ONLY for Soroban `simulateTransaction` calls — simulation is read-only and never debits the account.

**Requirements:**
- Must hold ≥100 XLM (for simulating LP deposits with XLM)
- Must hold ≥10 USDC (for simulating the USDC seed portion)
- Must have USDC trustline established

**Maintenance:**
- On testnet: friendbot gives 10,000 XLM. One Soroswap swap gives USDC. Done forever (simulation doesn't spend).
- On mainnet: fund with a small amount of real XLM + USDC. It will never be spent since simulation is dry-run only. You just need the balances to exist in the ledger entries.

**If testnet resets:** Re-run the fund commands above. Testnet resets wipe all accounts.

**Current simulation wallet:**
```
Address:  GC3Y4IQVO5GEU3BNXDHEVS5NX5DLTDRGCN57BI6FLZ2EKC3DQ3RIYTOC
Key name: simwallet (in ~/.config/stellar/identity/simwallet.toml)
XLM:      ~9,950
USDC:     ~5.27
```
