# Blend Protocol Deposit/Withdraw Flow

> Supply and withdraw XLM on Blend lending pools via the strategy executor.
> Unlike Aquarius LP, Blend is a **single-transaction flow** — no budget issue.

---

## TL;DR

| Action | Txs | Target | Budget |
|--------|-----|--------|--------|
| Supply XLM to Blend | 1 | `executor.execute_strategy` → `blend-supply-adapter` → `pool.submit` | ~58M CPU |
| Withdraw XLM from Blend | 1 | `executor.execute_strategy` → `blend-supply-adapter` → `pool.submit` | ~55M CPU |

No 2-tx split needed. No simulation wallet needed. One tx, one simulation, honest result.

---

## Testnet Blend Pool

| Property | Value |
|----------|-------|
| Pool contract | `CCEBVDYM32YNYCVNRXQKDFFPISJJCV557CDZEIRBEE4NCV4KHPQ44HGF` |
| XLM reserve | Active, enabled, index 0 |
| XLM SAC | `CDLZFC3SYJYDZT7K67VZ75HPJVIEUVNIXF47ZG2FB2RMQQVU2HHGCYSC` (same as your .env) |
| Interface | `submit(from, spender, to, requests)` — exactly what `blend-supply-adapter` targets |
| Source | https://github.com/blend-capital/blend-utils/blob/main/testnet.contracts.json |

**Important:** The Blend testnet pool has its own USDC (`CAQCFVLOBK5...`) which is different from Soroswap's USDC. For testnet, we supply/withdraw **XLM only**. On mainnet both share the same USDC.

---

## Why No Budget Issue

Aquarius blew the budget because it routed a Soroswap swap through the executor (~100M CPU for executor → soroswap-adapter → router → pair → tokens). Blend is simpler:

```
executor.execute_strategy(...)           ~8M  (WASM init, auth, guards)
  → XLM.transfer(user → executor)       ~5M
  → XLM.transfer(executor → adapter)    ~5M
  → blend_supply_adapter.execute()       ~8M  (WASM init)
      → authorize_as_current_contract()  ~2M  (scope token.transfer)
      → pool.submit(from, spender, to, requests)  ~15M  (ONE cross-contract call)
      → pool.get_positions(user) ×2      ~12M (before + after measurement)
      → assert_no_residual()             ~3M
  → sweep + assert_zero_balances         ~8M
                                    TOTAL: ~58M
```

58M is well under the 100M limit. The key difference: Blend's `submit` is a single call to the pool — no multi-hop routing like Soroswap.

---

## Changes Required

### 1. Deploy `blend-supply-adapter` (no contract code changes needed)

The adapter is already written in `Fortress_Steller/contracts/adapters/blend-supply-adapter/src/lib.rs`. It just needs to be deployed and wired.

### 2. Backend: add `buildBlendDeposit()` and `buildBlendWithdraw()` to kernel.ts

### 3. Backend: update `buildDeposit()` routing to check protocol

### 4. Update `.env` with `STELLAR_BLEND_POOL`

---

## Deployment Commands

```bash
cd ~/Desktop/Fort/Fortress_Steller

# 1. Build the adapter
cargo build --target wasm32v1-none --release -p blend-supply-adapter

WASM="target/wasm32v1-none/release/blend_supply_adapter.wasm"
echo "WASM size: $(wc -c < "$WASM") bytes"

# 2. Deploy
BLEND_ADAPTER_ID=$(stellar contract deploy \
  --wasm "$WASM" \
  --source mykey \
  --network testnet 2>&1 | tail -1)
echo "Deployed: $BLEND_ADAPTER_ID"

# 3. Initialize (caller = your strategy executor)
EXECUTOR_ID="CBCR5SAEJQ2C5FXRSXAWWGGQY5H34HREWVYAHINPFUXLWEB7PNJWCBWZ"  # from your .env

stellar contract invoke \
  --id "$BLEND_ADAPTER_ID" \
  --source mykey --network testnet \
  -- initialize \
  --owner mykey \
  --caller "$EXECUTOR_ID"

# 4. Allowlist the Blend testnet pool
BLEND_POOL="CCEBVDYM32YNYCVNRXQKDFFPISJJCV557CDZEIRBEE4NCV4KHPQ44HGF"

stellar contract invoke \
  --id "$BLEND_ADAPTER_ID" \
  --source mykey --network testnet \
  -- allow_pool \
  --pool "$BLEND_POOL"

# 5. Register on the executor under key "blend"
stellar contract invoke \
  --id "$EXECUTOR_ID" \
  --source mykey --network testnet \
  -- register_protocol \
  --protocol "blend" \
  --adapter "$BLEND_ADAPTER_ID"

# 6. Verify
echo "--- Verification ---"
echo -n "Adapter caller: "
stellar contract invoke --id "$BLEND_ADAPTER_ID" --source mykey --network testnet -- authorized_caller
echo -n "Adapter pools: "
stellar contract invoke --id "$BLEND_ADAPTER_ID" --source mykey --network testnet -- pools
echo -n "Executor protocols: "
stellar contract invoke --id "$EXECUTOR_ID" --source mykey --network testnet -- protocols

echo ""
echo "Update backend/.env:"
echo "  STELLAR_BLEND_POOL=$BLEND_POOL"
echo "  STELLAR_BLEND_ADAPTER=$BLEND_ADAPTER_ID"
```

---

## On-Chain Execution Trace: "Supply 10 XLM to Blend"

### Entry: `executor.execute_strategy`

```
execute_strategy(
  user:        G...user_address,
  seed_token:  CDLZFC3...  (XLM SAC),
  seed_amount: 100_000_000 (10 XLM),
  steps: [
    Step {
      protocol:    Symbol("blend"),
      action:      Action::Supply,
      token_in:    CDLZFC3... (XLM SAC),
      amount:      StepAmount::Full,
      output_kind: ValueKind::Position,   // Blend supply produces Position, not Token
      token_out:   CDLZFC3... (XLM SAC),  // position denominated in XLM
      min_out:     0,
      output_to:   OutputTarget::User,
      params:      AdapterParams::BlendSupply({ pool: CCEBVDYM... }),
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
3. Build sweep set: [XLM_SAC]
4. XLM.transfer(user → executor, 100_000_000)
5. run_step():
   a. registry::get_enabled("blend") → ProtocolInfo { adapter: BLEND_ADAPTER_ID, enabled: true }
   b. measured = (output_kind == Token) → FALSE (it's Position)
   c. !measured && min_out <= 0 → PositionRequiresMinOut? NO — wait...
```

**STOP. I need to check this.** Looking at the executor's `run_step`:

```rust
let measured = step.output_kind == ValueKind::Token;
if !measured && step.min_out <= 0 {
    return Err(ExecutorError::PositionRequiresMinOut);
}
```

If `output_kind = Position`, then `min_out` must be > 0. So we need to set `min_out` to at least 1 in the backend.

Continuing with `min_out: 1`:

```
5. run_step():
   a. registry::get_enabled("blend") → adapter found
   b. measured = false (Position output)
   c. min_out = 1 > 0 → ok
   d. beneficiary = user (output_to = User)
   e. amount = resolve(Full, XLM) → 100_000_000 (executor's full XLM balance)
   f. XLM.transfer(executor → adapter, 100_000_000)
   g. (No AddLiquidity special logic — action is Supply, not AddLiquidity)
   h. before = 0 (measured=false, skip balance read)
   i. adapter.execute(caller=executor, action=Supply, token_in=XLM, amount=100_000_000,
                      beneficiary=user, min_out=1, params=BlendSupply{pool})
```

### Inside `blend-supply-adapter.execute()`:

```rust
// action = Supply
let before = supplied(pool, user, XLM);  // read position before

authorize_pull(&env, &XLM, &pool, amount);  // scope: XLM.transfer(adapter → pool)
pool.submit(
    &user,           // from: user owns the position
    &adapter,        // spender: adapter holds the XLM
    &user,           // to: not used for Supply, but required
    &[Request { request_type: 0 /* REQ_SUPPLY */, address: XLM, amount: 100_000_000 }],
);

let after = supplied(pool, user, XLM);  // read position after
produced = after - before;  // e.g. 100_000_000 (position units)

// produced >= min_out (1)? YES
// assert_no_residual: adapter holds 0 XLM → ok
```

Returns:
```rust
Outcome { kind: Position, token_out: XLM, amount_out: 100_000_000 }
```

### Back in executor `run_step`:

```
   j. outcome.kind = Position == step.output_kind = Position → ok
   k. outcome.token_out = XLM == step.token_out = XLM → ok
   l. delivered = outcome.amount_out = 100_000_000 (for Position, trust adapter)
   m. delivered (100_000_000) >= min_out (1) → ok
   n. Emit StepExecuted event
```

### Sweep:

```
6. For XLM in sweep set:
   executor.balance(XLM) = 0 (adapter took it all)
   → nothing to sweep
7. assert_zero_balances([XLM]) → 0 == 0 → ok
8. Emit StrategyExecuted { steps: 1, tokens: 1 }
```

### Result:
User's Blend position increased by 100_000_000 XLM supply units. No tokens moved to the user (it's internal accounting). The user can later withdraw to get the XLM back (with interest).

---

## On-Chain Execution Trace: "Withdraw 10 XLM from Blend"

### Entry: `executor.execute_strategy`

```
execute_strategy(
  user:        G...user_address,
  seed_token:  CDLZFC3... (XLM SAC),
  seed_amount: 1,           // minimal seed — withdraw doesn't need input funding
  steps: [
    Step {
      protocol:    Symbol("blend"),
      action:      Action::Withdraw,  // mapped from Action enum
      token_in:    CDLZFC3... (XLM SAC),
      amount:      StepAmount::Fixed(100_000_000),  // withdraw exactly 10 XLM
      output_kind: ValueKind::Token,   // Withdraw produces real tokens back
      token_out:   CDLZFC3... (XLM SAC),
      min_out:     0,
      output_to:   OutputTarget::User,
      params:      AdapterParams::BlendSupply({ pool: CCEBVDYM... }),
    }
  ],
  extra_sweep: [],
  deadline:    ...,
)
```

Wait — this doesn't quite work. For a Withdraw, the executor's `run_step` calls:

```rust
let amount = if step.action.takes_input() { ... } else { 0 };
```

`Action::Withdraw` → `takes_input()` returns true (it's not Borrow/WithdrawCollateral/ClaimRewards). So the executor will try to resolve the amount from its own balance and transfer to the adapter. But for a Blend withdraw, the adapter doesn't need input tokens — the pool debits the user's position directly.

**Actually looking at the adapter code more carefully:**

```rust
Action::Withdraw => {
    let before = token.balance(&beneficiary);
    client.submit(
        &beneficiary,                    // from
        &env.current_contract_address(), // spender
        &beneficiary,                    // to
        &vec![&env, Request { request_type: REQ_WITHDRAW, address: token_in.clone(), amount }],
    );
    (ValueKind::Token, token.balance(&beneficiary).checked_sub(before)...)
}
```

The adapter passes `amount` to the pool's withdraw request. This amount comes from the executor's `amount` parameter which was resolved from `StepAmount`. The adapter does NOT need to hold the tokens being withdrawn — the pool sends them directly to `to` (the user). But the executor still tries to transfer `amount` of `token_in` to the adapter because `takes_input()` is true for Withdraw.

**Actually wait** — re-reading `Action::takes_input()`:

```rust
pub fn takes_input(&self) -> bool {
    !matches!(self, Action::Borrow | Action::WithdrawCollateral | Action::ClaimRewards)
}
```

`Action::Withdraw` → `takes_input()` = TRUE. So the executor WILL transfer XLM to the adapter. But for a Blend withdraw, the user doesn't put XLM in — they're getting XLM out. This means the seed needs to cover the "amount" the executor sends to the adapter... but the adapter doesn't use it for withdraw.

Actually — looking at `blend-supply-adapter` again:

```rust
Action::Withdraw => {
    // amount = what was transferred to the adapter (from executor)
    // The pool sends the withdrawn tokens to `beneficiary` (the user)
    let before = token.balance(&beneficiary);
    client.submit(from=beneficiary, spender=adapter, to=beneficiary, [REQ_WITHDRAW, XLM, amount]);
    // The pool debits the user's position and pays to `to` = user
}
```

The adapter uses `amount` as the withdraw request amount — how much to withdraw from the position. The executor transfers `amount` of XLM to the adapter, but the adapter doesn't actually spend it (the pool pays from position). The XLM transferred to the adapter just gets swept back.

**So the flow for Withdraw is:**
1. Executor pulls `seed_amount` XLM from user
2. Executor resolves step amount → transfers that much XLM to adapter (pointless for Withdraw but the code does it)
3. Adapter calls `pool.submit(Withdraw, amount)` → pool pays XLM to user
4. Adapter asserts no residual (the XLM executor sent is still there — **BUG?**)

Wait — let me re-read. The adapter receives XLM from executor, then calls pool.submit which withdraws XLM TO THE USER. The XLM the executor sent to the adapter is still sitting there. Then `assert_no_residual` would fail...

**Actually no.** Looking more carefully at the `blend-supply-adapter`:

```rust
base::assert_no_residual(&env, &vec![&env, token_in.clone()])?;
```

If the executor sent XLM to the adapter, and the pool also sent XLM to the user (not adapter), then the adapter still holds the XLM the executor gave it. `assert_no_residual` would fail.

**This is actually handled by the executor's sweep.** After `run_step` returns, the executor sweeps everything back to the user. But wait — the XLM is in the adapter, not the executor. And `assert_no_residual` is called BY THE ADAPTER before returning to the executor.

**OK I need to think about this differently.** For Blend Withdraw via the executor:

The correct approach is to use a **minimal seed** and `StepAmount::Fixed(withdraw_amount)`. The executor resolves `Fixed(100_000_000)` against its held balance. If executor only holds 1 XLM (the seed), it can't transfer 100_000_000 to the adapter → fails with `InsufficientStepBalance`.

**The proper way:** For Blend withdraw, the seed should BE the withdrawal amount. The executor transfers it to the adapter (wasted, but the code requires it), the adapter calls pool.submit(Withdraw), pool pays user directly, adapter holds the XLM that was pointlessly sent to it, asserts no residual... which fails.

**Hmm.** Let me check if `Action::Supply` takes input and `Action::Withdraw` takes input differently...

Actually — looking at the adapter code once more:

```rust
Action::Withdraw => {
    let before = token.balance(&beneficiary);
    client.submit(
        &beneficiary,
        &env.current_contract_address(), // spender = adapter
        &beneficiary,                    // to = user
        &vec![...],
    );
    (ValueKind::Token, token.balance(&beneficiary).checked_sub(before)...)
}
```

Blend's submit for Withdraw: the pool pays to `to` = beneficiary = user. The adapter is `spender` — meaning the adapter doesn't need to hold the withdrawn token. The pool takes from the user's position and sends to `to`.

But the executor sends XLM to the adapter before calling it. That XLM stays in the adapter. Then `assert_no_residual` on the adapter checks if it holds any `token_in` (XLM). It would find the amount the executor sent → FAIL.

**This means: for Blend Withdraw, the executor should NOT send tokens to the adapter.** The `takes_input()` check is wrong for this case.

Actually wait — let me re-read the executor:

```rust
let amount = if step.action.takes_input() {
    let a = Self::resolve(env, step.amount, &step.token_in)?;
    TokenClient::new(env, &step.token_in).transfer(&here, &info.adapter, &a);
    a
} else {
    0
};
```

For `Action::Withdraw`, `takes_input() = true` → executor resolves and transfers. The adapter receives tokens it doesn't need. Then adapter calls `base::assert_no_residual` → fails because it holds the XLM.

**BUT** — the adapter uses `amount` (passed from executor) as the withdraw request amount to the pool. So the amount the executor sent = the amount the adapter asks the pool to withdraw. The pool then sends that amount to the user. The adapter still holds the XLM the executor sent.

**The adapter for Withdraw doesn't need input tokens, but the executor sends them anyway due to `takes_input()`. This is a design issue.**

Looking at this from the fort-vault's perspective — the vault has a different flow for withdraw:

```rust
// fort-vault withdraw:
if entry.input_kind == ValueKind::Token {
    TokenClient::new(&env, &entry.token_in).transfer(&user, &from.adapter, &entry.amount);
}
```

The vault only transfers if `input_kind == Token`. For a Blend withdraw from the vault, the input would be... hmm.

**Actually, I think the correct Blend withdraw flow through the executor is:**

The user doesn't need to put XLM in for a withdraw. The approach should be:
- `seed_token` = XLM, `seed_amount` = 1 (minimal, just to pass `require_positive`)
- Step: `amount = Fixed(withdraw_amount)` BUT executor will try to transfer `withdraw_amount` of XLM to adapter...

**I think the actual correct approach for Blend Withdraw via the executor requires `seed_amount = withdraw_amount`.** The user puts XLM in, executor sends it to adapter (pointlessly), pool returns XLM to user, executor sweeps adapter's held XLM back, then sweeps its own... Wait no. The adapter does `assert_no_residual` BEFORE returning to the executor.

**Let me just look at what the adapter actually does with the residual check:**

From `blend-supply-adapter`:
```rust
base::assert_no_residual(&env, &vec![&env, token_in.clone()])?;
```

From `fort-interfaces/src/base.rs` (the `assert_no_residual` function):
```rust
pub fn assert_no_residual(env: &Env, tokens: &Vec<Address>) -> Result<(), AdapterError> {
    let here = env.current_contract_address();
    for token in tokens.iter() {
        if TokenClient::new(env, &token).balance(&here) > 0 {
            return Err(AdapterError::ResidualBalance);
        }
    }
    Ok(())
}
```

So if the executor sends XLM to the adapter for a Withdraw, and the adapter doesn't spend it (pool pays user directly), the adapter will fail `assert_no_residual`.

**Conclusion: For Blend Withdraw, you CANNOT use `execute_strategy` with `Action::Withdraw`.** The executor's `takes_input()` check forces a transfer to the adapter that the adapter can't handle.

**The correct approach for Withdraw is one of:**
1. Use the `fort-vault.withdraw()` entry point (designed for this)
2. Call the Blend pool's `submit(Withdraw)` directly (no executor)
3. Use `Action::Withdraw` but with `seed_amount=0` and `StepAmount::Fixed(0)` — but that fails `require_positive`

**For testnet, the simplest path: call the pool directly for withdraw.** For supply, the executor works fine.

Let me revise the doc:

---

## Revised Understanding

| Action | Route | Works? |
|--------|-------|--------|
| **Supply XLM** | executor → blend-supply-adapter → pool.submit(Supply) | YES (single tx, ~58M) |
| **Withdraw XLM** | Direct call to pool.submit(Withdraw) OR fort-vault.withdraw() | YES — but NOT through executor with `execute_strategy` |

For withdraw, we'll build a **direct pool.submit call** similar to how we do direct Soroswap swaps. The user calls `pool.submit(from=user, spender=user, to=user, [Withdraw, XLM, amount])` directly.

---

## Backend Changes

### New method: `buildBlendSupply(walletAddress, amount)`

```typescript
// Single tx via executor with Supply step
private async buildBlendSupply(walletAddress: string, amount: bigint) {
  const steps = [encodeStep({
    action: "Supply",
    amount: stepAmountFull(),
    minOut: 1n,  // Position requires min_out > 0
    outputKind: "Position",
    outputTo: "User",
    params: adapterParamsBlendSupply(this.config.blendPool),
    protocol: "blend",
    tokenIn: this.config.xlm,
    tokenOut: this.config.xlm,  // position denominated in supplied asset
  })];
  
  // Standard execute_strategy with single seed
  const executorArgs = [...];
  return this.assembleTransaction(...);
}
```

### New method: `buildBlendWithdraw(walletAddress, amount)`

```typescript
// Direct call to Blend pool — no executor, no adapter
private async buildBlendWithdraw(walletAddress: string, amount: bigint) {
  const pool = new Contract(this.config.blendPool);
  const operation = pool.call(
    "submit",
    nativeToScVal(walletAddress, { type: "address" }),  // from
    nativeToScVal(walletAddress, { type: "address" }),  // spender (user themselves)
    nativeToScVal(walletAddress, { type: "address" }),  // to
    xdr.ScVal.scvVec([xdr.ScVal.scvMap([                // requests
      field("address", addr(this.config.xlm)),
      field("amount", i128(amount)),
      field("request_type", u32(1)),  // REQ_WITHDRAW = 1
    ])]),
  );
  return this.assembleTransaction(walletAddress, operation, "Withdraw from Blend", ...);
}
```

### Routing in `buildDeposit()`:

```typescript
// If protocol is "Blend", build single-tx supply via executor
if (intent.allocations[0]?.protocol === "Blend") {
  return [await this.buildBlendSupply(walletAddress, BigInt(intent.amount))];
}
// If protocol is "Aquarius", use 2-tx swap+LP flow (existing)
```

---

## AdapterParams Encoding for Blend

Need to add `adapterParamsBlendSupply` helper:

```typescript
function adapterParamsBlendSupply(pool: string): xdr.ScVal {
  // BlendSupply variant wraps PoolParams struct: { pool: Address }
  // PoolParams has one field: pool (sorted alphabetically = just "pool")
  const poolParamsStruct = xdr.ScVal.scvMap([
    field("pool", addr(pool)),
  ]);
  return enumTuple1("BlendSupply", poolParamsStruct);
}
```

---

## Frontend Flow for Supply

```
User: "Supply 10 XLM to Blend"
  │
  ▼
Backend: builds 1 tx, simulates with real user (has XLM)
Returns: { transactions: [tx1], simulation: { success: true, fee: "~150000" } }
  │
  ▼
Frontend shows: "Supply 10 XLM to Blend ✅ simulated"
  │ user clicks Confirm
  ▼
Wallet: sign 1 tx → submit → ~5s → confirmed
  │
  ▼
Done. User's Blend position now shows 10 XLM supplied.
```

**One sign, one tx, ~5 seconds.** Much simpler than the Aquarius 2-tx flow.

---

## Frontend Flow for Withdraw

```
User: "Withdraw 5 XLM from Blend"
  │
  ▼
Backend: builds 1 tx (direct pool.submit call), simulates
Returns: { transactions: [tx1], simulation: { success: true } }
  │
  ▼
Frontend shows: "Withdraw 5 XLM from Blend ✅"
  │ user clicks Confirm
  ▼
Wallet: sign 1 tx → submit → ~5s → confirmed
  │
  ▼
Done. User receives 5 XLM back in wallet.
```

---

## Environment Variables

Add to `backend/.env`:
```env
# Blend Protocol (testnet pool — supports XLM supply/withdraw)
STELLAR_BLEND_POOL=CCEBVDYM32YNYCVNRXQKDFFPISJJCV557CDZEIRBEE4NCV4KHPQ44HGF
STELLAR_BLEND_ADAPTER=<set after deploying blend-supply-adapter>
```

---

## Test Prompts (after deployment)

### Supply:
```
"Supply 10 XLM to Blend"
"Lend 5 XLM on Blend Protocol"
"Deposit 100 XLM into Blend lending pool"
"Earn yield on 20 XLM with Blend"
```

### Withdraw:
```
"Withdraw all from Blend"
"Withdraw 5 XLM from Blend"
"Remove my XLM from Blend lending"
```

---

## Comparison: Aquarius vs Blend

| Aspect | Aquarius LP | Blend Supply |
|--------|-------------|-------------|
| On-chain action | AddLiquidity (constant-product pool) | Supply (lending pool) |
| Tokens needed | BOTH XLM + USDC | XLM only |
| Transactions | 2 (swap + LP) | 1 |
| Budget | ~35M + ~55M (split) | ~58M (single) |
| Simulation | Needs sim wallet for Tx 2 | Normal (real user) |
| Output type | Token (LP shares) | Position (internal accounting) |
| Withdraw | RemoveLiquidity → gets both tokens | pool.submit(Withdraw) → gets XLM |

---

## Implementation Task List

1. Deploy `blend-supply-adapter` → register on executor under `"blend"`
2. Add `adapterParamsBlendSupply()` encoding helper to kernel.ts
3. Add `buildBlendSupply()` method to kernel.ts
4. Add `buildBlendWithdraw()` method (direct pool call) to kernel.ts
5. Update `buildDeposit()` routing: if protocol is Blend → single tx supply
6. Update `buildWithdraw()` routing: if protocol is Blend → direct pool call
7. Set `STELLAR_BLEND_POOL` in .env
8. Test with prompts above
