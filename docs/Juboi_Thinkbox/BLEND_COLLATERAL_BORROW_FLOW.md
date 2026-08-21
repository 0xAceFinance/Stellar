# Blend Protocol — Collateral & Borrow Flow

> Supply collateral, withdraw collateral, borrow, and repay on Blend v2
> via the strategy executor + `blend-strategy-adapter`.
>
> This extends the existing Blend supply/withdraw integration (BLEND_DEPOSIT_FLOW.md)
> with the obligation side of the protocol — the four requests that create or
> unwind a leveraged position.

---

## TL;DR

| Action | Txs | Route | Budget (est.) |
|--------|-----|-------|---------------|
| Supply Collateral | 1 | `executor.execute_strategy` → `blend-strategy-adapter` → `pool.submit` | ~62M CPU |
| Withdraw Collateral | 1 | Direct `pool.submit(WithdrawCollateral)` | ~20M CPU |
| Borrow | 1 | Direct `pool.submit(Borrow)` | ~20M CPU |
| Repay | 1 | Direct `pool.submit(Repay)` | ~25M CPU |

All single-transaction flows. No 2-tx split needed. No simulation wallet needed.

---

## How This Differs From Blend Supply/Withdraw

| Aspect | Supply (existing) | Collateral & Borrow (new) |
|--------|-------------------|---------------------------|
| Adapter | `blend-supply-adapter` | `blend-strategy-adapter` |
| AdapterParams variant | `BlendSupply(PoolParams)` | `BlendStrategy(BlendStrategyParams)` |
| Actions supported | `Supply`, `Withdraw` | `SupplyCollateral`, `WithdrawCollateral`, `Borrow`, `Repay` |
| Position type used | `positions.supply` map | `positions.collateral` + `positions.liabilities` maps |
| Executor protocol key | `"blend"` | `"blend-strat"` (new registration) |
| Can batch ops? | No (single request) | Yes — ops list can combine e.g. SupplyCollateral + Borrow |

---

## Blend v2 Request Types

From Blend's deployed enum:

| Discriminant | Name | What it does | Input needed? |
|--------------|------|--------------|---------------|
| 0 | `Supply` | Lend tokens (earn interest) | Yes — tokens in |
| 1 | `Withdraw` | Redeem supply position | No — pool pays user |
| 2 | `SupplyCollateral` | Post tokens as collateral (borrowing power) | Yes — tokens in |
| 3 | `WithdrawCollateral` | Remove collateral (reduces borrowing power) | No — pool pays user |
| 4 | `Borrow` | Take a loan against collateral | No — pool pays user |
| 5 | `Repay` | Pay back a loan | Yes — tokens in |

---

## Critical: The `Map<u32, i128>` Bug (MUST FIX)

The `blend-strategy-adapter` as written uses `Map<Address, i128>` for the `Positions` struct. This is **WRONG** for Blend v2 — the same bug that was already fixed in `blend-supply-adapter`.

**Blend v2 positions are keyed by reserve index (`u32`), NOT by asset address.**

Before deploying, the `blend-strategy-adapter/src/lib.rs` must be patched:

```rust
// WRONG (current code):
pub struct Positions {
    pub supply: Map<Address, i128>,
    pub collateral: Map<Address, i128>,
    pub liabilities: Map<Address, i128>,
}

// CORRECT (needs to match deployed pool):
pub struct Positions {
    pub supply: Map<u32, i128>,
    pub collateral: Map<u32, i128>,
    pub liabilities: Map<u32, i128>,
}
```

Also needs:
1. Add `get_reserve(asset)` to the `BlendPool` client trait (to resolve asset → index)
2. Update `collateral()` and `debt()` helper methods to query by index

See `blend-supply-adapter` for the working pattern.

---

## Architecture Decision: Executor vs Direct Calls

| Action | Route | Reasoning |
|--------|-------|-----------|
| **SupplyCollateral** | Executor → adapter | `takes_input() = true` — executor transfers tokens to adapter, adapter pushes to pool. Works. |
| **Repay** | Executor → adapter | `takes_input() = true` — same pattern. User provides tokens to repay debt. |
| **WithdrawCollateral** | Direct pool call | `takes_input() = false` — executor would send 0 tokens. Pool pays user directly. Simpler to bypass executor entirely. |
| **Borrow** | Direct pool call | `takes_input() = false` — no input needed. Pool pays borrowed tokens to user directly. Bypass executor. |

**Why bypass the executor for Borrow and WithdrawCollateral?**

In `fort-interfaces`, `Action::Borrow` and `Action::WithdrawCollateral` have `takes_input() = false`. The executor skips the token transfer to the adapter for these. The pool pays the user directly (`to = user`). Going through the executor adds ~8M CPU overhead for no benefit — the adapter receives nothing and just calls pool.submit.

Direct calls are simpler, cheaper, and follow the same pattern as Blend withdraw (already working).

---

## On-Chain Flow: "Supply 10 XLM as Collateral on Blend"

### Route: Executor → blend-strategy-adapter → pool.submit

```
executor.execute_strategy(
  user:        G...user_address,
  seed_token:  CDLZFC3...  (XLM SAC),
  seed_amount: 100_000_000 (10 XLM in stroops),
  steps: [
    Step {
      protocol:    Symbol("blend-strat"),
      action:      Action::SupplyCollateral,
      token_in:    CDLZFC3... (XLM SAC),
      amount:      StepAmount::Full,
      output_kind: ValueKind::Position,
      token_out:   CDLZFC3... (XLM — collateral denominated in supplied asset),
      min_out:     1,   // Position requires min_out > 0
      output_to:   OutputTarget::User,
      params:      AdapterParams::BlendStrategy({
                     pool: CCEBVDYM...,
                     ops: [BlendOp { request_type: 2, asset: XLM, amount: AmountSource::FromInput }]
                   }),
    }
  ],
  extra_sweep: [],
  deadline:    current_time + 300,
)
```

### Step-by-step execution:

```
1. user.require_auth()
2. pause + deadline checks
3. XLM.transfer(user → executor, 100_000_000)
4. run_step():
   a. registry::get_enabled("blend-strat") → adapter found
   b. takes_input() = true for SupplyCollateral
   c. amount = resolve(Full) → 100_000_000 (executor's XLM balance)
   d. XLM.transfer(executor → adapter, 100_000_000)
   e. adapter.execute(
        caller=executor,
        action=SupplyCollateral,
        token_in=XLM,           // unused by adapter (ops carry assets)
        amount=100_000_000,     // base for AmountSource::FromInput
        beneficiary=user,
        min_out=1,
        params=BlendStrategy { pool, ops: [...] }
      )
```

### Inside blend-strategy-adapter.execute():

```rust
// classify(SupplyCollateral) → (REQ_SUPPLY_COLLATERAL=2, Measure::CollateralGain)

// Resolve ops: BlendOp { request_type: 2, asset: XLM, amount: FromInput }
// FromInput → resolved = 100_000_000

// Build Request: { request_type: 2, address: XLM, amount: 100_000_000 }

// Before: collateral(pool, user, XLM) → read positions → collateral_map[xlm_index]
let before = 0;  // user has no collateral yet

// Authorize pull: pool will call transfer(adapter → pool, 100M)
authorize_pulls(&env, &pool, &requests);

// Submit
pool.submit(
  from:     user,       // position owner
  spender:  adapter,    // holds the tokens
  to:       user,       // anything paid out goes to user
  requests: [{ request_type: 2, address: XLM, amount: 100_000_000 }]
);

// After: collateral(pool, user, XLM) → e.g. 100_000_000
let after = 100_000_000;
produced = after - before = 100_000_000;

// produced (100M) >= min_out (1) → OK
// assert_no_residual([XLM]) → adapter balance = 0 → OK

// Return Outcome { kind: Position, token_out: XLM, amount_out: 100_000_000 }
```

### Result:
User's Blend collateral position increased by 100_000_000 XLM units. No tokens returned — internal accounting only. User now has borrowing power.

---

## On-Chain Flow: "Borrow 5 USDC from Blend"

### Route: Direct pool.submit (no executor, no adapter)

```
pool.submit(
  from:     user,    // position owner (borrows against THEIR collateral)
  spender:  user,    // user themselves (no adapter involved)
  to:       user,    // borrowed tokens go to user
  requests: [
    { request_type: 4 /* BORROW */, address: USDC, amount: 5_000_000 }
  ]
)
```

### What happens:

```
1. Pool checks user's health factor: collateral value vs existing debt + new borrow
2. If healthy enough → pool transfers 5_000_000 USDC to `to` (user)
3. User's liabilities map: liabilities[usdc_index] += 5_000_000
4. User now owes USDC + interest
```

### Result:
User receives 5 USDC in their wallet. Their liabilities position shows 5 USDC debt.

---

## On-Chain Flow: "Repay 5 USDC on Blend"

### Route: Executor → blend-strategy-adapter → pool.submit

```
executor.execute_strategy(
  user:        G...user_address,
  seed_token:  CBIELTK6...  (USDC),
  seed_amount: 5_000_000 (5 USDC),
  steps: [
    Step {
      protocol:    Symbol("blend-strat"),
      action:      Action::Repay,
      token_in:    CBIELTK6... (USDC),
      amount:      StepAmount::Full,
      output_kind: ValueKind::Position,   // Repay reduces debt (position change)
      token_out:   CBIELTK6... (USDC),    // debt denominated in borrowed asset
      min_out:     1,
      output_to:   OutputTarget::User,
      params:      AdapterParams::BlendStrategy({
                     pool: CCEBVDYM...,
                     ops: [BlendOp { request_type: 5, asset: USDC, amount: AmountSource::FromInput }]
                   }),
    }
  ],
  extra_sweep: [],
  deadline:    ...,
)
```

### Inside adapter:

```rust
// classify(Repay) → (REQ_REPAY=5, Measure::DebtReduction)
// before = debt(pool, user, USDC) → e.g. 5_000_000

authorize_pulls(&env, &pool, &requests);  // pool pulls USDC from adapter
pool.submit(from=user, spender=adapter, to=user, [{type:5, asset:USDC, amount:5M}]);

// after = debt(pool, user, USDC) → e.g. 0
// produced = before - after = 5_000_000  (debt REDUCTION is the output)
// produced >= min_out (1) → OK
```

---

## On-Chain Flow: "Withdraw Collateral from Blend"

### Route: Direct pool.submit (no executor)

```
pool.submit(
  from:     user,
  spender:  user,
  to:       user,
  requests: [
    { request_type: 3 /* WITHDRAW_COLLATERAL */, address: XLM, amount: 50_000_000 }
  ]
)
```

### What happens:

```
1. Pool checks health factor: can user remove 5 XLM collateral and stay healthy?
2. If yes → pool transfers 50_000_000 XLM to `to` (user)
3. User's collateral map decreases
4. If the removal would make the position unhealthy → revert with error
```

### Health Check Implications:
Users cannot withdraw collateral if it would put their position below the minimum health factor. The backend should warn about this, but ultimately the pool enforces it on-chain.

---

## Backend Changes Required

### 1. New kernel methods

| Method | Action | Route |
|--------|--------|-------|
| `buildBlendSupplyCollateral(wallet, amount)` | Supply as collateral | Executor → adapter |
| `buildBlendBorrow(wallet, amount, asset?)` | Borrow against collateral | Direct pool call |
| `buildBlendRepay(wallet, amount, asset?)` | Repay debt | Executor → adapter |
| `buildBlendWithdrawCollateral(wallet, amount)` | Remove collateral | Direct pool call |

### 2. New encoding helper

```typescript
function adapterParamsBlendStrategy(pool: string, ops: BlendOp[]): xdr.ScVal {
  // BlendStrategyParams struct: { ops: Vec<BlendOp>, pool: Address }
  // Fields sorted alphabetically: ops, pool

  const encodedOps = xdr.ScVal.scvVec(ops.map(op => {
    // BlendOp struct: { amount: AmountSource, asset: Address, request_type: u32 }
    // Fields sorted alphabetically: amount, asset, request_type
    return xdr.ScVal.scvMap([
      field("amount", encodeAmountSource(op.amount)),
      field("asset", addr(op.asset)),
      field("request_type", u32(op.requestType)),
    ]);
  }));

  const paramsStruct = xdr.ScVal.scvMap([
    field("ops", encodedOps),
    field("pool", addr(pool)),
  ]);
  return enumTuple1("BlendStrategy", paramsStruct);
}

function encodeAmountSource(source: { type: "FromInput" } | { type: "Full" } | { type: "Bps"; bps: number }): xdr.ScVal {
  switch (source.type) {
    case "FromInput": return enumUnit("FromInput");
    case "Full": return enumUnit("Full");
    case "Bps": return enumTuple1("Bps", u32(source.bps));
  }
}
```

### 3. Routing updates in kernel.ts

```typescript
// In buildDeposit():
case "Blend":
  // Existing supply route
  return [await this.buildBlendSupply(walletAddress, totalAmount)];

// NEW action handling in buildTransaction():
case "supplyCollateral":
  return [await this.buildBlendSupplyCollateral(walletAddress, BigInt(intent.amount))];
case "borrow":
  return [await this.buildBlendBorrow(walletAddress, BigInt(intent.amount), intent.borrowAsset)];
case "repay":
  return [await this.buildBlendRepay(walletAddress, BigInt(intent.amount), intent.repayAsset)];
case "withdrawCollateral":
  return [await this.buildBlendWithdrawCollateral(walletAddress, BigInt(intent.amount))];
```

### 4. Method implementations

```typescript
// ─── Supply Collateral: via executor ────────────────────────────────────────
private async buildBlendSupplyCollateral(
  walletAddress: string,
  amount: bigint,
): Promise<{ xdr: string; transaction: StellarTransaction; description: string }> {
  const deadline = this.deadline();
  const steps: xdr.ScVal[] = [
    encodeStep({
      action: "SupplyCollateral",
      amount: stepAmountFull(),
      minOut: 1n,
      outputKind: "Position",
      outputTo: "User",
      params: adapterParamsBlendStrategy(this.config.blendPool, [
        { requestType: 2, asset: this.config.xlm, amount: { type: "FromInput" } },
      ]),
      protocol: "blend-strat",
      tokenIn: this.config.xlm,
      tokenOut: this.config.xlm,
    }),
  ];

  const executorArgs = [
    nativeToScVal(walletAddress, { type: "address" }),
    addr(this.config.xlm),
    i128(amount),
    xdr.ScVal.scvVec(steps),
    xdr.ScVal.scvVec([]),
    u64(deadline),
  ];

  const contract = new Contract(this.config.strategyExecutor);
  const operation = contract.call("execute_strategy", ...executorArgs);

  // No pre-built auth — let prepareTransaction discover (same as Blend supply)
  const description = `Supply ${this.formatAmount(amount)} XLM as collateral on Blend`;
  return this.assembleTransaction(walletAddress, operation, description,
    this.config.strategyExecutor, "execute_strategy");
}

// ─── Borrow: direct pool call ───────────────────────────────────────────────
private async buildBlendBorrow(
  walletAddress: string,
  amount: bigint,
  asset?: string,
): Promise<{ xdr: string; transaction: StellarTransaction; description: string }> {
  const borrowAsset = asset ? this.resolveToken(asset) : this.config.usdc;

  // Blend Request: { address, amount, request_type } — sorted alphabetically
  const request = xdr.ScVal.scvMap([
    field("address", addr(borrowAsset)),
    field("amount", i128(amount)),
    field("request_type", u32(4)),  // REQ_BORROW = 4
  ]);

  const contract = new Contract(this.config.blendPool);
  const operation = contract.call(
    "submit",
    nativeToScVal(walletAddress, { type: "address" }),  // from
    nativeToScVal(walletAddress, { type: "address" }),  // spender
    nativeToScVal(walletAddress, { type: "address" }),  // to
    xdr.ScVal.scvVec([request]),
  );

  const description = `Borrow ${this.formatAmount(amount)} from Blend`;
  return this.assembleTransaction(walletAddress, operation, description,
    this.config.blendPool, "submit");
}

// ─── Repay: via executor ────────────────────────────────────────────────────
private async buildBlendRepay(
  walletAddress: string,
  amount: bigint,
  asset?: string,
): Promise<{ xdr: string; transaction: StellarTransaction; description: string }> {
  const repayAsset = asset ? this.resolveToken(asset) : this.config.usdc;
  const deadline = this.deadline();

  const steps: xdr.ScVal[] = [
    encodeStep({
      action: "Repay",
      amount: stepAmountFull(),
      minOut: 1n,
      outputKind: "Position",
      outputTo: "User",
      params: adapterParamsBlendStrategy(this.config.blendPool, [
        { requestType: 5, asset: repayAsset, amount: { type: "FromInput" } },
      ]),
      protocol: "blend-strat",
      tokenIn: repayAsset,
      tokenOut: repayAsset,
    }),
  ];

  const executorArgs = [
    nativeToScVal(walletAddress, { type: "address" }),
    addr(repayAsset),
    i128(amount),
    xdr.ScVal.scvVec(steps),
    xdr.ScVal.scvVec([]),
    u64(deadline),
  ];

  const contract = new Contract(this.config.strategyExecutor);
  const operation = contract.call("execute_strategy", ...executorArgs);

  const description = `Repay ${this.formatAmount(amount)} debt on Blend`;
  return this.assembleTransaction(walletAddress, operation, description,
    this.config.strategyExecutor, "execute_strategy");
}

// ─── Withdraw Collateral: direct pool call ──────────────────────────────────
private async buildBlendWithdrawCollateral(
  walletAddress: string,
  amount: bigint,
): Promise<{ xdr: string; transaction: StellarTransaction; description: string }> {
  const request = xdr.ScVal.scvMap([
    field("address", addr(this.config.xlm)),
    field("amount", i128(amount)),
    field("request_type", u32(3)),  // REQ_WITHDRAW_COLLATERAL = 3
  ]);

  const contract = new Contract(this.config.blendPool);
  const operation = contract.call(
    "submit",
    nativeToScVal(walletAddress, { type: "address" }),  // from
    nativeToScVal(walletAddress, { type: "address" }),  // spender
    nativeToScVal(walletAddress, { type: "address" }),  // to
    xdr.ScVal.scvVec([request]),
  );

  const description = `Withdraw ${this.formatAmount(amount)} XLM collateral from Blend`;
  return this.assembleTransaction(walletAddress, operation, description,
    this.config.blendPool, "submit");
}
```

---

## Auth Strategy

| Action | Auth approach | Why |
|--------|-------------|-----|
| SupplyCollateral (via executor) | No pre-built auth — `prepareTransaction` discovers | Same as Blend supply: complex auth tree (executor + pool.submit nested auth) |
| Borrow (direct) | No pre-built auth — `prepareTransaction` discovers | Simple: user calls pool directly |
| Repay (via executor) | No pre-built auth — `prepareTransaction` discovers | Same pattern as SupplyCollateral |
| WithdrawCollateral (direct) | No pre-built auth — `prepareTransaction` discovers | Simple: user calls pool directly |

---

## Contract Fix Required: `blend-strategy-adapter`

The adapter code in `Fortress_Steller/contracts/adapters/blend-strategy-adapter/src/lib.rs` has the `Map<Address, i128>` bug. Here's the required fix:

### 1. Fix Positions struct

```rust
// ADD these to the BlendPool client trait:
fn get_reserve(env: Env, asset: Address) -> Reserve;

// CHANGE Positions:
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Positions {
    pub supply: Map<u32, i128>,
    pub collateral: Map<u32, i128>,
    pub liabilities: Map<u32, i128>,
}
```

### 2. Add Reserve types (copy from blend-supply-adapter)

```rust
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReserveConfig {
    pub index: u32,
    pub decimals: u32,
    pub c_factor: u32,
    pub l_factor: u32,
    pub util: u32,
    pub max_util: u32,
    pub r_base: u32,
    pub r_one: u32,
    pub r_two: u32,
    pub r_three: u32,
    pub reactivity: u32,
    pub supply_cap: i128,
    pub enabled: bool,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReserveData {
    pub b_rate: i128,
    pub b_supply: i128,
    pub backstop_credit: i128,
    pub d_rate: i128,
    pub d_supply: i128,
    pub ir_mod: i128,
    pub last_time: u64,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Reserve {
    pub asset: Address,
    pub config: ReserveConfig,
    pub data: ReserveData,
    pub scalar: i128,
}
```

### 3. Update helper methods

```rust
fn collateral(env: &Env, pool: &Address, user: &Address, asset: &Address) -> i128 {
    let reserve = BlendPoolClient::new(env, pool).get_reserve(asset);
    let index = reserve.config.index;
    BlendPoolClient::new(env, pool)
        .get_positions(user)
        .collateral
        .get(index)
        .unwrap_or(0)
}

fn debt(env: &Env, pool: &Address, user: &Address, asset: &Address) -> i128 {
    let reserve = BlendPoolClient::new(env, pool).get_reserve(asset);
    let index = reserve.config.index;
    BlendPoolClient::new(env, pool)
        .get_positions(user)
        .liabilities
        .get(index)
        .unwrap_or(0)
}
```

---

## Deployment Commands

```bash
cd ~/Desktop/Fort/Fortress_Steller

# 1. Fix the Positions type bug FIRST (edit blend-strategy-adapter/src/lib.rs)

# 2. Build all (ensure same workspace build for matching fort-interfaces)
cargo build --target wasm32v1-none --release \
  -p fort-strategy-executor -p blend-strategy-adapter -p blend-supply-adapter

WASM="target/wasm32v1-none/release/blend_strategy_adapter.wasm"
echo "WASM size: $(wc -c < "$WASM") bytes"

# 3. Deploy
BLEND_STRAT_ADAPTER=$(stellar contract deploy \
  --wasm "$WASM" \
  --source mykey \
  --network testnet 2>&1 | tail -1)
echo "Deployed blend-strategy-adapter: $BLEND_STRAT_ADAPTER"

# 4. Initialize (caller = your strategy executor)
EXECUTOR_ID="CCCJD55QPSQT2OLF3QNHHIQCJSHCRDFXUV5PEHRXG4WEVUFX3QA5XZK7"

stellar contract invoke \
  --id "$BLEND_STRAT_ADAPTER" \
  --source mykey --network testnet \
  -- initialize \
  --owner mykey \
  --caller "$EXECUTOR_ID"

# 5. Allowlist the Blend pool
BLEND_POOL="CCEBVDYM32YNYCVNRXQKDFFPISJJCV557CDZEIRBEE4NCV4KHPQ44HGF"

stellar contract invoke \
  --id "$BLEND_STRAT_ADAPTER" \
  --source mykey --network testnet \
  -- allow_pool \
  --pool "$BLEND_POOL"

# 6. Register on executor under key "blend-strat"
stellar contract invoke \
  --id "$EXECUTOR_ID" \
  --source mykey --network testnet \
  -- register_protocol \
  --protocol "blend-strat" \
  --adapter "$BLEND_STRAT_ADAPTER"

# 7. Verify
echo "--- Verification ---"
echo -n "Adapter caller: "
stellar contract invoke --id "$BLEND_STRAT_ADAPTER" --source mykey --network testnet -- authorized_caller
echo -n "Adapter pools: "
stellar contract invoke --id "$BLEND_STRAT_ADAPTER" --source mykey --network testnet -- pools
echo -n "Executor protocols: "
stellar contract invoke --id "$EXECUTOR_ID" --source mykey --network testnet -- protocols

echo ""
echo "Update backend/.env:"
echo "  STELLAR_BLEND_STRATEGY_ADAPTER=$BLEND_STRAT_ADAPTER"
```

---

## Environment Variables

Add to `backend/.env`:

```env
# Blend Strategy Adapter (collateral/borrow operations)
STELLAR_BLEND_STRATEGY_ADAPTER=<set after deploying>

# Blend Pool (already exists from supply flow)
STELLAR_BLEND_POOL=CCEBVDYM32YNYCVNRXQKDFFPISJJCV557CDZEIRBEE4NCV4KHPQ44HGF
```

---

## Prompt Fragment Updates

Update `src/domains/yield/prompt-fragment.ts` to expose collateral/borrow actions:

```typescript
// Add to Stellar routing rules:
`
## Blend Collateral & Borrow (Stellar)
- "Supply X as collateral on Blend" → action: "supplyCollateral", protocol: "Blend"
- "Borrow X from Blend" → action: "borrow", borrowAsset: "USDC" or "XLM"
- "Repay X on Blend" → action: "repay", repayAsset: "USDC" or "XLM"
- "Withdraw collateral from Blend" → action: "withdrawCollateral"

Rules:
- Must supply collateral BEFORE borrowing. Cannot borrow with 0 collateral.
- Collateral asset is usually XLM. Borrow asset is usually USDC.
- Health factor: if collateral value drops or debt grows, position can be liquidated.
- "Withdraw all collateral" only works if user has NO outstanding debt.
- Repay amount can exceed debt — pool returns excess.
`
```

---

## Test Prompts

### Supply Collateral:
```
"Supply 10 XLM as collateral on Blend"
"Post 5 XLM collateral to Blend"
"Add XLM collateral on Blend lending"
```

### Borrow:
```
"Borrow 5 USDC from Blend"
"Take a 10 USDC loan on Blend"
"Borrow against my Blend collateral"
```

### Repay:
```
"Repay 5 USDC on Blend"
"Pay back my Blend loan"
"Repay all debt on Blend"
```

### Withdraw Collateral:
```
"Withdraw my collateral from Blend"
"Remove 5 XLM collateral from Blend"
"Take back collateral on Blend"
```

### Combined (batch):
```
"Supply 10 XLM as collateral and borrow 3 USDC on Blend"
```
(This one would need 2 sequential transactions or a batched adapter call)

---

## Frontend Flow

### Supply Collateral
```
User: "Supply 10 XLM as collateral on Blend"
  │
  ▼
Backend: builds 1 tx (executor → adapter → pool.submit)
         simulates with real user (has XLM)
Returns: { transactions: [tx1], simulation: { success: true, fee: "~160000" } }
  │
  ▼
Frontend shows: "Supply 10 XLM as collateral ✅ simulated"
  │ user clicks Confirm
  ▼
Wallet: sign 1 tx → submit → ~5s → confirmed
  │
  ▼
Done. User now has borrowing power on Blend.
```

### Borrow
```
User: "Borrow 5 USDC from Blend"
  │
  ▼
Backend: builds 1 tx (direct pool.submit)
         simulates with real user (must have collateral)
Returns: { transactions: [tx1], simulation: { success: true, fee: "~100000" } }
  │
  ▼
Frontend shows: "Borrow 5 USDC from Blend ✅ simulated"
  │ user clicks Confirm
  ▼
Wallet: sign 1 tx → submit → ~5s → confirmed
  │
  ▼
Done. User receives 5 USDC. Debt position created.
```

---

## Edge Cases & Error Handling

| Scenario | What happens | Backend response |
|----------|-------------|-----------------|
| Borrow with no collateral | Pool rejects — health factor = 0 | Simulation fails, return error: "No collateral posted" |
| Borrow too much (would be unhealthy) | Pool rejects | Simulation fails: "Borrow would exceed health factor" |
| Withdraw collateral with outstanding debt | Pool rejects if it makes position unhealthy | Simulation fails: "Cannot withdraw — would liquidate position" |
| Repay more than owed | Pool repays exact debt, returns excess to user | Succeeds — excess returned |
| Repay with wrong asset | Pool rejects (asset mismatch with liabilities) | Simulation fails: "No debt in this asset" |
| "Withdraw all collateral" with debt | Cannot — need to repay first | LLM should refuse / show error |

---

## Comparison: All Blend Operations

| Operation | Adapter | Route | Input | Output |
|-----------|---------|-------|-------|--------|
| Supply (lend) | blend-supply-adapter | Executor | XLM tokens | Position (supply map) |
| Withdraw (redeem supply) | — | Direct pool call | None | XLM tokens |
| Supply Collateral | blend-strategy-adapter | Executor | XLM tokens | Position (collateral map) |
| Withdraw Collateral | — | Direct pool call | None | XLM tokens |
| Borrow | — | Direct pool call | None | USDC/XLM tokens |
| Repay | blend-strategy-adapter | Executor | USDC/XLM tokens | Position (debt reduction) |

---

## Implementation Task List

1. **Fix `blend-strategy-adapter`**: Change `Map<Address, i128>` → `Map<u32, i128>`, add `get_reserve`, update helper methods
2. **Build all contracts** from same workspace (matching `fort-interfaces`)
3. **Deploy** `blend-strategy-adapter` on testnet
4. **Initialize + allowlist** pool + register on executor as `"blend-strat"`
5. **Add `adapterParamsBlendStrategy()`** encoding helper to kernel.ts
6. **Add `buildBlendSupplyCollateral()`** method
7. **Add `buildBlendBorrow()`** method (direct pool call)
8. **Add `buildBlendRepay()`** method (via executor)
9. **Add `buildBlendWithdrawCollateral()`** method (direct pool call)
10. **Update routing** in `buildTransaction()` for new actions
11. **Update prompt fragment** to expose collateral/borrow actions to LLM
12. **Fund simulation wallet** with a Blend collateral position (for testing withdrawCollateral/borrow sims)
13. **Test all 4 prompts** via `test_stellar_pipeline.cjs`

---

## Budget Estimates

| Flow | Estimated CPU | Comfortable? |
|------|--------------|--------------|
| SupplyCollateral (executor → adapter → pool) | ~62M | Yes (100M limit) |
| Borrow (direct pool.submit) | ~20M | Very comfortable |
| Repay (executor → adapter → pool) | ~62M | Yes |
| WithdrawCollateral (direct pool.submit) | ~20M | Very comfortable |
| SupplyCollateral + Borrow (batched in adapter) | ~75M | Tight but should fit |

The executor-routed calls add ~8-10M overhead vs direct calls, but all are well within the 100M budget. No 2-tx split needed for any collateral/borrow operation.

---

## Known Risks

1. **The `Map<u32>` fix is required.** Without it, the adapter will silently fail to find any positions (same bug as blend-supply-adapter hit — error #604 ZeroOutput).

2. **Health factor enforcement is on-chain only.** The backend cannot pre-check whether a borrow/withdraw will succeed without simulating. Simulation is the health check.

3. **Interest accrues continuously.** A "repay all" with a fixed amount may under-pay by the time the tx lands (interest grew between simulation and execution). Use `i128::MAX` for "repay all" — Blend interprets this as "repay everything owed."

4. **Collateral factor varies by asset.** Not all assets have equal borrowing power. XLM might have 75% c_factor meaning 10 XLM collateral = 7.5 XLM borrowing power. This is pool-specific config.

5. **Testnet pool may not have USDC enabled for borrowing.** Need to verify the pool's reserve list includes USDC with borrowing enabled. If not, borrow tests will fail.
