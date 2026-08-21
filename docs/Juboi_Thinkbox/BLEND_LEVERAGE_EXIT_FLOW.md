# Blend Protocol — Leverage (Open) & Exit (Close) via Flash Loan

> Open and unwind leveraged positions on Blend v2 in a single transaction using
> flash loans. This is the Stellar equivalent of Morpho leverage loops on EVM.
>
> **Prerequisite:** Blend deposit/withdraw and collateral/borrow must all be
> working (they are). This adds the flash-loan-powered one-shot open and close.

---

## TL;DR

| Action | Txs | Route | Budget (est.) |
|--------|-----|-------|---------------|
| **Leverage Open** (e.g. "3x long XLM") | 1 | `executor.execute_strategy` → `blend-flashloan-adapter` → `pool.flash_loan` → `blend-flash-receiver.exec_op` → `soroswap-adapter.execute(Swap)` | ~85M CPU |
| **Leverage Close** (unwind position) | 1 | Same path, different `FlashMode` | ~80M CPU |

Single transaction, single signature. The user supplies equity (e.g. 10 XLM) and gets a leveraged collateral position (e.g. 30 XLM worth of exposure at 3x).

---

## How It Works — Conceptual

### Open (Leverage Up)

User has: **10 XLM** (equity)
User wants: **3x leveraged XLM collateral position** on Blend

Traditional approach (4 transactions):
1. Supply 10 XLM as collateral
2. Borrow 20 USDC
3. Swap 20 USDC → XLM
4. Supply that XLM as more collateral

Flash loan approach (1 transaction):
1. Flash borrow 20 USDC from the pool
2. Receiver gets 10 XLM (equity) + 20 USDC (flash) → swaps all to XLM → delivers ~30 XLM to user
3. Pool settles: SupplyCollateral(XLM, 30) ← the 20 USDC flash borrow becomes permanent debt

Result: User has ~30 XLM collateral, ~20 USDC debt. One signature.

### Close (Deleverage / Exit)

User has: **30 XLM collateral, 20 USDC debt** on Blend
User wants: **Exit the leveraged position entirely**

Traditional approach (4 transactions):
1. Withdraw some collateral
2. Swap to USDC
3. Repay USDC debt
4. Withdraw remaining collateral

Flash loan approach (1 transaction):
1. Flash borrow 30 XLM (= full collateral amount) from the pool
2. Receiver gets 30 XLM → swaps to USDC → delivers USDC to user
3. Pool settles: Repay(USDC, debt), WithdrawCollateral(XLM, 30), Repay(XLM, 30 — cancels the flash)

Result: User has 0 collateral, 0 debt, excess USDC in wallet. One signature.

---

## Architecture: Why Two Contracts

Soroban **prohibits contract re-entry** (RESEARCH.md §13). A contract on the call stack cannot be called back, even by a callback it arranged. So the EVM pattern of one contract doing both initiate + callback is impossible.

The solution is a two-contract split:

| Contract | Role | Why separate |
|----------|------|--------------|
| `blend-flashloan-adapter` | Initiates flash loan, builds request list, arms receiver | Is the FortAdapter the executor calls |
| `blend-flash-receiver` | Receives the callback from the pool, does the swap, delivers tokens | Must be separate because it's called BY the pool (callback) |

```
executor ──► blend-flashloan-adapter
                │
                ├── 1. Forward equity to receiver
                ├── 2. arm(receiver, plan)
                └── 3. pool.flash_loan(from=user, flash={contract:receiver, asset, amount}, requests)
                         │
                         ├── Pool records debt
                         ├── Pool sends flash amount to receiver
                         ├── Pool calls receiver.exec_op(from=user, token, amount, fee=0)
                         │         │
                         │         ├── Verify plan matches callback args
                         │         ├── Optional: swap via soroswap-adapter
                         │         └── Deliver result to user (from)
                         │
                         └── Pool settles requests against user's allowances
```

---

## Contracts Involved

| Contract | Status | Purpose |
|----------|--------|---------|
| `blend-flashloan-adapter` | Written, NOT deployed | Initiator — FortAdapter with `Action::FlashLoan` |
| `blend-flash-receiver` | Written, NOT deployed | Callback — receives flash, swaps, delivers |
| `soroswap-adapter` | Written, NOT deployed for receiver | Swap leg inside the callback (needs SEPARATE instance bound to receiver) |
| Strategy Executor | Deployed ✅ | Dispatches to flashloan adapter |
| Blend Pool | Deployed ✅ | Source of flash loan |
| Soroswap Router | Deployed ✅ | DEX for the swap leg |

---

## Critical: The `Map<u32, i128>` Bug (MUST FIX)

The `blend-flashloan-adapter` uses `Map<Address, i128>` for its `Positions` struct — same bug as the other Blend adapters. Must be fixed to `Map<u32, i128>` with `get_reserve` lookup before deploying.

---

## Contract Fixes Required

### 1. `blend-flashloan-adapter/src/lib.rs`

```rust
// WRONG:
pub struct Positions {
    pub supply: Map<Address, i128>,
    pub collateral: Map<Address, i128>,
    pub liabilities: Map<Address, i128>,
}

// CORRECT:
pub struct Positions {
    pub supply: Map<u32, i128>,
    pub collateral: Map<u32, i128>,
    pub liabilities: Map<u32, i128>,
}
```

Also needs:
- Add `get_reserve(asset)` to the `BlendPool` client trait
- Add `Reserve`/`ReserveConfig`/`ReserveData` types (same as blend-supply-adapter)
- Update `collateral()` and `debt()` to use reserve index lookup

### 2. No changes needed to `blend-flash-receiver`

The receiver doesn't read Blend positions — it only does swap + deliver.

### 3. Soroswap Adapter — Separate Instance for Receiver

The `soroswap-adapter` is already written. But it needs a **separate deployment** bound to the flash receiver as its `caller` (not the executor). An adapter is bound to exactly one caller via `base::init_caller`. The receiver calls `soroswap-adapter.execute(Swap, ...)` inside the callback.

---

## Deployment Order (Matters!)

The contracts have circular references:
- Flashloan adapter needs to know the receiver address
- Receiver needs to know the initiator (flashloan adapter) address

So deployment order is:

1. Deploy `soroswap-adapter` (instance for receiver) → get `SOROSWAP_RECEIVER_ADAPTER`
2. Deploy `blend-flash-receiver` → get `FLASH_RECEIVER`
3. Initialize receiver: `initialize(owner, initiator=TBD)` — wait, we need the adapter address first
4. Deploy `blend-flashloan-adapter` → get `FLASHLOAN_ADAPTER`
5. Initialize flashloan adapter: `initialize(owner, caller=EXECUTOR, receiver=FLASH_RECEIVER)`
6. Initialize receiver: `initialize(owner, initiator=FLASHLOAN_ADAPTER)`
7. Configure receiver allowlist:
   - `allow(BLEND_POOL, "flash_loan")` — permit pool to call back
   - `allow(SOROSWAP_RECEIVER_ADAPTER, "execute")` — permit swap inside callback
8. Initialize soroswap receiver adapter: `initialize(owner, caller=FLASH_RECEIVER)`
9. Configure soroswap receiver adapter:
   - `allow(SOROSWAP_ROUTER, "swap_exact_tokens_for_tokens")`
10. Register flashloan adapter on executor: `register_protocol("blendflsh", FLASHLOAN_ADAPTER)`
11. Allowlist pool on flashloan adapter: `allow_pool(BLEND_POOL)`

**Actually simpler:** Deploy flashloan adapter first (uninitialized), then receiver with it as initiator, then initialize flashloan adapter with receiver address.

---

## Deployment Commands

```bash
cd ~/Desktop/Fort/Fortress_Steller

# 0. Fix the Positions type in blend-flashloan-adapter first!

# 1. Build all from same workspace
cargo build --target wasm32v1-none --release \
  -p blend-flashloan-adapter -p blend-flash-receiver -p soroswap-adapter

# 2. Deploy soroswap-adapter (instance for receiver)
SOROSWAP_RECV_ADAPTER=$(stellar contract deploy \
  --wasm target/wasm32v1-none/release/soroswap_adapter.wasm \
  --source mykey --network testnet 2>&1 | tail -1)
echo "Soroswap Receiver Adapter: $SOROSWAP_RECV_ADAPTER"

# 3. Deploy blend-flashloan-adapter (don't initialize yet)
FLASHLOAN_ADAPTER=$(stellar contract deploy \
  --wasm target/wasm32v1-none/release/blend_flashloan_adapter.wasm \
  --source mykey --network testnet 2>&1 | tail -1)
echo "Flashloan Adapter: $FLASHLOAN_ADAPTER"

# 4. Deploy blend-flash-receiver
FLASH_RECEIVER=$(stellar contract deploy \
  --wasm target/wasm32v1-none/release/blend_flash_receiver.wasm \
  --source mykey --network testnet 2>&1 | tail -1)
echo "Flash Receiver: $FLASH_RECEIVER"

# 5. Initialize flashloan adapter (caller=executor, receiver=flash_receiver)
EXECUTOR="CCCJD55QPSQT2OLF3QNHHIQCJSHCRDFXUV5PEHRXG4WEVUFX3QA5XZK7"
stellar contract invoke --id "$FLASHLOAN_ADAPTER" --source mykey --network testnet \
  -- initialize --owner mykey --caller "$EXECUTOR" --receiver "$FLASH_RECEIVER"

# 6. Initialize flash receiver (initiator=flashloan_adapter)
stellar contract invoke --id "$FLASH_RECEIVER" --source mykey --network testnet \
  -- initialize --owner mykey --initiator "$FLASHLOAN_ADAPTER"

# 7. Initialize soroswap receiver adapter (caller=flash_receiver)
stellar contract invoke --id "$SOROSWAP_RECV_ADAPTER" --source mykey --network testnet \
  -- initialize --owner mykey --caller "$FLASH_RECEIVER"

# 8. Allowlist pool on flashloan adapter
BLEND_POOL="CCEBVDYM32YNYCVNRXQKDFFPISJJCV557CDZEIRBEE4NCV4KHPQ44HGF"
stellar contract invoke --id "$FLASHLOAN_ADAPTER" --source mykey --network testnet \
  -- allow_pool --pool "$BLEND_POOL"

# 9. Configure receiver allowlist (pool + swap adapter)
stellar contract invoke --id "$FLASH_RECEIVER" --source mykey --network testnet \
  -- allow --target "$BLEND_POOL" --entry_point flash_loan
stellar contract invoke --id "$FLASH_RECEIVER" --source mykey --network testnet \
  -- allow --target "$SOROSWAP_RECV_ADAPTER" --entry_point execute

# 10. Configure soroswap receiver adapter allowlist (router)
SOROSWAP_ROUTER="CCJUD55AG6W5HAI5LRVNKAE5WDP5XGZBUDS5WNTIVDU7O264UZZE7BRD"
stellar contract invoke --id "$SOROSWAP_RECV_ADAPTER" --source mykey --network testnet \
  -- allow --target "$SOROSWAP_ROUTER" --entry_point swap_exact_tokens_for_tokens

# 11. Register on executor
stellar contract invoke --id "$EXECUTOR" --source mykey --network testnet \
  -- register_protocol --protocol blendflsh --adapter "$FLASHLOAN_ADAPTER"

# 12. Verify
echo "=== Verification ==="
echo -n "Flashloan adapter caller: "
stellar contract invoke --id "$FLASHLOAN_ADAPTER" --source mykey --network testnet -- authorized_caller
echo -n "Flashloan adapter receiver: "
stellar contract invoke --id "$FLASHLOAN_ADAPTER" --source mykey --network testnet -- receiver
echo -n "Flash receiver initiator: "
stellar contract invoke --id "$FLASH_RECEIVER" --source mykey --network testnet -- initiator
echo -n "Soroswap recv adapter caller: "
stellar contract invoke --id "$SOROSWAP_RECV_ADAPTER" --source mykey --network testnet -- authorized_caller
echo -n "Executor protocols: "
stellar contract invoke --id "$EXECUTOR" --source mykey --network testnet -- protocols
```

---

## On-Chain Flow: "Open 3x Leverage on XLM" (FlashMode::Open)

### User input
- Equity: 10 XLM (100,000,000 stroops)
- Multiplier: 3x
- flash_bps: 20000 (2x equity = 20 XLM flash, giving 3x total)

### Entry: executor.execute_strategy

```
execute_strategy(
  user:        G...user,
  seed_token:  CDLZFC3... (XLM — the debt asset for a same-asset leverage),
  seed_amount: 100_000_000 (10 XLM equity),
  steps: [
    Step {
      protocol:    Symbol("blendflsh"),
      action:      Action::FlashLoan,
      token_in:    CDLZFC3... (XLM — matches p.debt_asset),
      amount:      StepAmount::Full,
      output_kind: ValueKind::Position,
      token_out:   CDLZFC3... (XLM — collateral gained),
      min_out:     250_000_000,  // expect at least 25 XLM collateral
      output_to:   OutputTarget::User,
      params:      AdapterParams::BlendFlash({
                     pool: CCEBVDYM...,
                     mode: FlashMode::Open,
                     debt_asset: CDLZFC3... (XLM),
                     collateral_asset: CDLZFC3... (XLM),
                     flash_bps: 20000,
                     swap: FlashConversion::None,  // same asset, no swap needed
                   }),
    }
  ],
  extra_sweep: [],
  deadline:    ...,
)
```

### Same-asset leverage (XLM→XLM): No swap needed

When debt_asset == collateral_asset (pure XLM looping):
- Flash 20 XLM
- Receiver holds 30 XLM (10 equity + 20 flash)
- No conversion needed (FlashConversion::None)
- Delivers 30 XLM to user
- Pool settles: SupplyCollateral(XLM, 25 [min_out])
- Flash borrow becomes permanent XLM debt

### Cross-asset leverage (USDC debt → XLM collateral): Swap needed

When debt_asset != collateral_asset:
- Equity: 10 USDC
- Flash 20 USDC (flash_bps: 20000)
- Receiver holds 30 USDC → swaps ALL via Soroswap → ~X XLM
- Delivers XLM to user
- Pool settles: SupplyCollateral(XLM, min_out)
- Flash borrow becomes permanent USDC debt

```
params: AdapterParams::BlendFlash({
  pool: CCEBVDYM...,
  mode: FlashMode::Open,
  debt_asset: CBIELTK6... (USDC),
  collateral_asset: CDLZFC3... (XLM),
  flash_bps: 20000,
  swap: FlashConversion::Swap(FlashSwap {
    adapter: SOROSWAP_RECV_ADAPTER,
    params: SoroswapParams {
      router: CCJUD55...,
      path: [CBIELTK6...(USDC), CDLZFC3...(XLM)],
      deadline: ...,
    }
  }),
})
```

---

## On-Chain Flow: "Close My Leveraged Position" (FlashMode::Close)

### Entry: executor.execute_strategy

```
execute_strategy(
  user:        G...user,
  seed_token:  CDLZFC3... (XLM),
  seed_amount: 1,  // minimal seed — close doesn't need input
  steps: [
    Step {
      protocol:    Symbol("blendflsh"),
      action:      Action::FlashLoan,
      token_in:    CDLZFC3... (XLM),
      amount:      StepAmount::Fixed(0),  // Close takes no input
      output_kind: ValueKind::Position,
      token_out:   CBIELTK6... (USDC — debt cleared),
      min_out:     <debt_amount>,  // must clear all debt
      output_to:   OutputTarget::User,
      params:      AdapterParams::BlendFlash({
                     pool: CCEBVDYM...,
                     mode: FlashMode::Close,
                     debt_asset: CBIELTK6... (USDC),
                     collateral_asset: CDLZFC3... (XLM),
                     flash_bps: 0,  // ignored for close
                     swap: FlashConversion::Swap(FlashSwap {
                       adapter: SOROSWAP_RECV_ADAPTER,
                       params: SoroswapParams { router, path: [XLM, USDC], deadline }
                     }),
                   }),
    }
  ],
  ...
)
```

### Close execution:
1. Adapter reads position: debt=20 USDC, collateral=30 XLM
2. Arms receiver: flash 30 XLM (full collateral), deliver USDC, min_out=20 USDC
3. Calls `pool.flash_loan(from=user, flash={receiver, XLM, 30}, requests=[Repay(USDC,20), WithdrawCollateral(XLM,30), Repay(XLM,30)])`
4. Receiver gets 30 XLM → swaps to USDC via Soroswap → delivers USDC to user
5. Pool settles: pulls USDC from user (repay debt), withdraws XLM collateral, XLM repay cancels flash

Result: 0 collateral, 0 debt, excess USDC in user's wallet.

---

## Auth Model — The Tricky Part

Flash loans on Blend use `transfer_from` (allowance-based), NOT `transfer` (auth-based). This means:

1. **The user must grant the pool a SEP-41 allowance** for settlement tokens BEFORE the flash loan call
2. For Open: user must approve pool to pull `collateral_asset` (the supply collateral amount)
3. For Close: user must approve pool to pull `debt_asset` (the repay amount)

This allowance is NOT the same as `authorize_as_current_contract`. It's actual on-chain allowance state that must be set up. The executor needs to call `token.approve(user, pool, amount, live_until_ledger)` as part of the transaction setup.

**This is the hardest part of the integration** — it requires the executor to set up allowances before the flash loan call. The existing executor might need a code change to support this.

---

## Backend Changes Required

### New kernel methods

| Method | Action | Route |
|--------|--------|-------|
| `buildBlendLeverageOpen(wallet, equity, multiplier, debtAsset, collateralAsset)` | Open leveraged position | Executor → flashloan adapter |
| `buildBlendLeverageClose(wallet, debtAsset, collateralAsset)` | Close/unwind position | Executor → flashloan adapter |

### New encoding helpers

```typescript
function adapterParamsBlendFlash(params: {
  pool: string;
  mode: "Open" | "Close";
  debtAsset: string;
  collateralAsset: string;
  flashBps: number;
  swap: { adapter: string; router: string; path: string[]; deadline: bigint } | null;
}): xdr.ScVal {
  // BlendFlashParams struct fields sorted: collateral_asset, debt_asset, flash_bps, mode, pool, swap
  const swapVal = params.swap
    ? enumTuple1("Swap", xdr.ScVal.scvMap([
        field("adapter", addr(params.swap.adapter)),
        field("params", xdr.ScVal.scvMap([
          field("deadline", u64(params.swap.deadline)),
          field("path", xdr.ScVal.scvVec(params.swap.path.map(addr))),
          field("router", addr(params.swap.router)),
        ])),
      ]))
    : enumUnit("None");

  const paramsStruct = xdr.ScVal.scvMap([
    field("collateral_asset", addr(params.collateralAsset)),
    field("debt_asset", addr(params.debtAsset)),
    field("flash_bps", u32(params.flashBps)),
    field("mode", enumUnit(params.mode)),
    field("pool", addr(params.pool)),
    field("swap", swapVal),
  ]);
  return enumTuple1("BlendFlash", paramsStruct);
}
```

### Routing update

```typescript
case "leverage":
  return [await this.buildBlendLeverageOpen(walletAddress, ...)];
case "deleverage":
  return [await this.buildBlendLeverageClose(walletAddress, ...)];
```

---

## Environment Variables (new)

```env
# Blend Flash Loan (leverage/exit)
STELLAR_BLEND_FLASHLOAN_ADAPTER=<set after deploy>
STELLAR_BLEND_FLASH_RECEIVER=<set after deploy>
STELLAR_SOROSWAP_RECEIVER_ADAPTER=<set after deploy>  # separate instance bound to receiver
```

---

## Budget Analysis

| Component | CPU est. | Notes |
|-----------|----------|-------|
| Executor overhead | ~8M | WASM init, auth, guards |
| XLM.transfer(user → executor) | ~5M | Seed transfer |
| XLM.transfer(executor → adapter) | ~5M | Forward to adapter |
| Flashloan adapter.execute() | ~10M | Arm receiver + pool.flash_loan |
| Receiver exec_op | ~8M | Verify plan + swap/deliver |
| Soroswap swap (inside callback) | ~30M | Router + pair + tokens |
| Pool flash_loan internals | ~15M | Health check + settlement |
| **Total** | **~81M** | Under 100M limit ✓ |

**Risk:** This is close to the 100M budget. If the Soroswap swap inside the callback is more expensive than estimated (e.g. multi-hop), it could blow the budget. Same-asset leverage (no swap) is much cheaper (~50M).

---

## Test Prompts

### Leverage Open:
```
"Leverage 3x on XLM using Blend"
"Open 2x leveraged XLM position on Blend"
"Long XLM 3x with 10 XLM on Blend"
"Open leverage with 5 XLM at 2x on Blend"
```

### Leverage Close:
```
"Close my leveraged position on Blend"
"Exit my Blend leverage"
"Deleverage on Blend"
"Unwind my XLM leverage on Blend"
```

---

## Frontend Flow

### Leverage Open
```
User: "Leverage 3x on XLM with 10 XLM using Blend"
  │
  ▼
Backend: builds 1 tx (executor → flashloan adapter → pool.flash_loan)
         NOTE: May need to include allowance-setting ops before the flash loan
         simulates
Returns: { transactions: [tx1], simulation: { success: true, fee: "~400000" } }
  │
  ▼
Frontend shows: "Open 3x XLM leverage (10 XLM equity → ~30 XLM collateral) ✅"
  │ user clicks Confirm
  ▼
Wallet: sign 1 tx → submit → ~5s → confirmed
  │
  ▼
Done. User has leveraged position: ~30 XLM collateral, ~20 XLM debt.
```

---

## Implementation Task List

1. **Fix `blend-flashloan-adapter`**: `Map<Address,i128>` → `Map<u32,i128>`, add `get_reserve` + Reserve types
2. **Build all** from same workspace (`-p blend-flashloan-adapter -p blend-flash-receiver -p soroswap-adapter`)
3. **Deploy** soroswap-adapter (receiver instance)
4. **Deploy** blend-flashloan-adapter
5. **Deploy** blend-flash-receiver
6. **Initialize** all three + configure allowlists (see deployment commands)
7. **Register** on executor as `"blendflsh"`
8. **Add** `adapterParamsBlendFlash()` encoding helper to kernel.ts
9. **Add** `buildBlendLeverageOpen()` method
10. **Add** `buildBlendLeverageClose()` method
11. **Update** routing for leverage/deleverage actions
12. **Update** prompt fragment with leverage examples
13. **Handle** the allowance requirement (may need executor code change)
14. **Test** — start with same-asset leverage (no swap) since it's simpler

---

## Known Risks & Challenges

| Risk | Severity | Mitigation |
|------|----------|-----------|
| Budget blow (>100M CPU with swap) | HIGH | Test with same-asset first (no swap). Cross-asset is riskier. |
| Allowance requirement | HIGH | `transfer_from` needs pre-set allowance. May need executor change or separate approve tx. |
| Three-contract deployment complexity | MEDIUM | Follow exact deployment order. Verify each step. |
| Different `fort-interfaces` version | HIGH | Build ALL from same workspace in one `cargo build`. |
| Soroswap pair liquidity on testnet | LOW | XLM/USDC pair has liquidity. |
| `Map<u32>` bug in flashloan adapter | HIGH | Must fix before deploying (same pattern as other adapters). |

---

## The Allowance Problem (Biggest Unknown)

Blend's flash loan settlement uses `transfer_from` (SEP-41 allowance) instead of regular `transfer`. This means before calling `pool.flash_loan`, the user must have approved the pool to spend tokens from their account.

**For Open:** Pool will `transfer_from(user, pool, collateral_amount)` to supply collateral
**For Close:** Pool will `transfer_from(user, pool, debt_repay_amount)` to repay debt

Options to handle this:

1. **Add a separate approve transaction** before the flash loan tx (2 txs total — defeats the purpose)
2. **Have the executor call `token.approve(user, pool, amount, ledger)` before dispatching to the adapter** — requires executor code change to support a pre-step approval
3. **Use `submit_with_allowance`** — Blend v2 has a variant that handles allowances differently (needs research)
4. **The existing auth tree from `prepareTransaction` might discover the allowance need** and include it — UNLIKELY since allowances are state, not auth entries

**Most likely approach:** Option 2 — modify the executor to support a pre-step `approve` call, or add it as a separate operation in the same Soroban transaction. This needs investigation.

---

## Comparison: Leverage on EVM vs Stellar

| Aspect | EVM (Morpho) | Stellar (Blend) |
|--------|--------------|-----------------|
| Flash loan source | Morpho Blue market | Blend v2 pool |
| Callback mechanism | `onFlashLoan()` same contract | `exec_op()` SEPARATE contract (no re-entry) |
| Repayment mechanism | `transfer()` from flash receiver | `transfer_from()` via allowance on user |
| Contracts needed | 1 (MorphoLeverageExecutor) | 3 (adapter + receiver + swap adapter) |
| Swap inside callback | Via Morpho's own swap | Via soroswap-adapter |
| Budget constraint | None (EVM gas is flexible) | 100M CPU hard cap |
| Same-asset leverage | Trivial (no swap) | Trivial (FlashConversion::None) |
| Cross-asset leverage | Swap inside callback | Swap inside callback via soroswap-adapter |

---

## Start Simple: Same-Asset Leverage First

The simplest test case is **pure XLM looping**:
- Debt asset = XLM
- Collateral asset = XLM
- `FlashConversion::None` (no swap needed)
- No soroswap-adapter involvement in callback

This removes the swap leg, the soroswap-adapter deployment, and ~30M CPU from the budget. If this works, then add the cross-asset path with the swap.

For same-asset leverage, the deployment simplifies to:
1. Deploy `blend-flashloan-adapter` (with fixed Positions type)
2. Deploy `blend-flash-receiver`
3. Wire them together + register on executor
4. No soroswap-adapter needed for the callback

---

## Next Steps (Recommended Order)

1. Fix the `Map<u32>` bug in `blend-flashloan-adapter`
2. Investigate the allowance problem — check if `prepareTransaction` handles it, or if executor needs changes
3. Deploy same-asset (XLM→XLM) leverage first — minimal contracts, no swap leg
4. Test same-asset leverage end-to-end
5. Then add cross-asset leverage with the soroswap-adapter in the callback
