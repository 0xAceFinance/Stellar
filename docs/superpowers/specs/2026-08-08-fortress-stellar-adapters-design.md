# FORTRESS → Stellar/Soroban: Seven Core Adapters — Design

Date: 2026-08-08
Status: Draft, pending user review
Scope: `fort-interfaces` + `fort-testkit` + the seven adapter contracts. Vault, swap router,
strategy executor, leverage/exit executors and cross-chain router are out of scope for this spec.

---

## 1. Purpose

FORTRESS on Base is a stateless deposit router and strategy execution engine. Its value comes
entirely from the protocols it routes into, and on Base those are reached through adapters. This
spec defines the Soroban equivalent: one adapter interface and seven adapter contracts, each
wrapping a verified Stellar DeFi backend.

Everything here is derived from source read in-session. No interface is written from memory.

---

## 2. Verified ground truth

### 2.1 Toolchain (actual local output, 2026-08-08)

```text
rustc 1.96.0 (ac68faa20 2026-05-25)
cargo 1.96.0 (30a34c682 2026-05-25)
stellar 27.1.0 (8e402ea28202950b272fbabc34caad4d2f64fe87)
stellar-xdr 27.0.0 (5262803470be965e42f80023d12fba12808c774a)
installed target: wasm32v1-none
soroban-sdk max_stable: 27.0.5   (crates.io)
```

### 2.2 Stellar Asset Contract IDs

Derived deterministically with `stellar contract id asset`, not scraped:

| Asset | Network | Contract ID |
|---|---|---|
| USDC | testnet | `CBIELTK6YBZJU5UP2WWQEUCYKLPU6AUNZ2BQ4WWFEIE3USCIHMXQDAMA` |
| USDC | mainnet | `CCW67TSZV3SSS2HXMBQ5JFGCKJNXKZM7UQUWUZPUTHXSTZLEO7SJMI75` |
| XLM  | testnet | `CDLZFC3SYJYDZT7K67VZ75HPJVIEUVNIXF47ZG2FB2RMQQVU2HHGCYSC` |

USDC issuers: mainnet `GA5ZSEJYB37JRC5AVCIA5MOP4RHTM335X2KGX3IHOJAPP5RE34K4KZVN`,
testnet `GBBD47IF6LWK7P7MDEVSCWR7DPUWV3NY3DTQEVFL4NAT4AQH3ZLLFLA5`.

`TODO(verify)`: USDC decimals on Stellar, and whether clawback / auth-required flags are set.

### 2.3 Authorization semantics

Verified against the Stellar authorization docs:

> "We consider that since the contract makes a call, then it must be authorizing it (otherwise, it
> shouldn't have made that call). Hence all the `require_auth` calls made on behalf of the
> **direct** invoker contract `Address` are considered to be authorized"

Consequences for this design:

- An adapter invoking a backend pool directly has its own `require_auth()` satisfied
  automatically. No `authorize_as_current_contract` needed for that leg.
- Only the **direct** invoker gets this. In `vault → adapter → pool`, the pool can auto-authorize
  the *adapter*, never the *vault*.
- Any `require_auth()` on the end user's address must be covered by a signed authorization entry
  in the transaction's auth tree.

### 2.4 Backend interfaces (all read from source)

**Blend Capital v2** — `github.com/blend-capital/blend-contracts-v2`, `pool/src/contract.rs`

```rust
fn submit(e: Env, from: Address, spender: Address, to: Address, requests: Vec<Request>) -> Positions;
fn submit_with_allowance(e: Env, from: Address, spender: Address, to: Address, requests: Vec<Request>) -> Positions;
fn flash_loan(e: Env, from: Address, flash_loan: FlashLoan, requests: Vec<Request>) -> Positions;
fn claim(e: Env, from: Address, reserve_token_ids: Vec<u32>, to: Address) -> i128;
```

Auth implementation, verbatim:

```rust
spender.require_auth();
if from != spender {
    from.require_auth();
}
```

Doc comment, verbatim: *"`from` takes on the position, `spender` sends any required tokens to the
pool using transfer_from and `to` receives any tokens sent from the pool."*

```rust
#[repr(u32)]
pub enum RequestType {
    Supply = 0, Withdraw = 1, SupplyCollateral = 2, WithdrawCollateral = 3,
    Borrow = 4, Repay = 5, FillUserLiquidationAuction = 6, FillBadDebtAuction = 7,
    FillInterestAuction = 8, DeleteLiquidationAuction = 9,
}

#[contracttype]
pub struct Request { pub request_type: u32, pub address: Address, pub amount: i128 }

#[contracttype]
pub struct FlashLoan { pub contract: Address, pub asset: Address, pub amount: i128 }
```

Flash-loan callback — `moderc3156`, dependency
`{ git = "https://github.com/xycloo/xycloans", rev = "d9a7ae1" }`. Full source:

```rust
#![no_std]
use soroban_sdk::{contractclient, Address, Env};

#[contractclient(name = "FlashLoanClient")]
pub trait ModErc3156 {
    fn exec_op(env: Env, caller: Address, token: Address, amount: i128, fee: i128);
}
```

**Soroswap Aggregator** — `github.com/soroswap/aggregator`

```rust
fn swap_exact_tokens_for_tokens(
    env: Env, token_in: Address, token_out: Address,
    amount_in: i128, amount_out_min: i128,
    distribution: Vec<DexDistribution>, to: Address, deadline: u64,
) -> Result<Vec<Vec<i128>>, AggregatorError>;

fn swap_tokens_for_exact_tokens(
    e: Env, token_in: Address, token_out: Address,
    amount_out: i128, amount_in_max: i128,
    distribution: Vec<DexDistribution>, to: Address, deadline: u64,
) -> Result<Vec<Vec<i128>>, AggregatorError>;

#[contracttype] #[repr(u32)]
pub enum Protocol { Soroswap = 0, Phoenix = 1, Aqua = 2, Comet = 3 }

#[contracttype]
pub struct DexDistribution {
    pub protocol_id: Protocol,
    pub path: Vec<Address>,
    pub parts: u32,
    pub bytes: Option<Vec<BytesN<32>>>,
}

pub const MAX_DISTRIBUTION_LENGTH: u32 = 15;
```

**SEP-56 tokenized vault** — `stellar/stellar-protocol/ecosystem/sep-0056.md`, Draft v0.1.2

```rust
fn deposit(e: &Env, assets: i128, receiver: Address, from: Address, operator: Address) -> i128;
fn redeem(e: &Env, shares: i128, receiver: Address, owner: Address, operator: Address) -> i128;
fn convert_to_shares(e: &Env, assets: i128) -> i128;
fn convert_to_assets(e: &Env, shares: i128) -> i128;
fn preview_deposit(e: &Env, assets: i128) -> i128;
fn preview_redeem(e: &Env, shares: i128) -> i128;
fn max_deposit(e: &Env, receiver: Address) -> i128;
fn max_redeem(e: &Env, owner: Address) -> i128;
fn total_assets(e: &Env) -> i128;
fn query_asset(e: &Env) -> Address;
```

This contradicts the port prompt, which states there is no standard vault interface on Stellar.

**Aquarius AMM router** — `docs.aqua.network/developers/reference/router-and-pool-contracts`

```rust
fn deposit(e: Env, user: Address, tokens: Vec<Address>, pool_index: BytesN<32>,
           desired_amounts: Vec<u128>, min_shares: u128) -> (Vec<u128>, u128);
fn withdraw(e: Env, user: Address, tokens: Vec<Address>, pool_index: BytesN<32>,
            share_amount: u128, min_amounts: Vec<u128>) -> Vec<u128>;
fn claim(e: Env, user: Address, tokens: Vec<Address>, pool_index: BytesN<32>) -> u128;
fn get_pools(e: Env, tokens: Vec<Address>) -> Map<BytesN<32>, Address>;
fn get_info(e: Env, tokens: Vec<Address>, pool_index: BytesN<32>) -> Map<Symbol, Val>;
```

Router mainnet `CBQDHNBFBZYE4MKPWBSJOPIYLW4SFSXAXUTSXJN76GNKYVYPCKWC6QUK`,
testnet `CBCFTQSPDBAIZ6R6PJQKSQWKNKWH2QIV3I4J72SHWBIK3ADRRAM5A6GD`.
Pools are deployed permissionlessly and discovered at runtime — pool addresses are not static.

**Allbridge Core** — `github.com/allbridge-io/allbridge-core-soroban-contracts`

```rust
pub fn swap_and_bridge(
    env: Env, sender: Address, token: Address, amount: u128,
    recipient: BytesN<32>, destination_chain_id: u32, receive_token: BytesN<32>,
    nonce: U256, gas_amount: u128, fee_token_amount: u128,
) -> Result<(), Error>;
```

`sender.require_auth()`. `TODO(verify)`: deployed contract IDs.

---

## 3. The central finding: two auth classes

The seven backends split in a way the port prompt does not anticipate.

**Class A — DirectReceiver.** Actor and receiver are separate parameters, so output can be
addressed to the end user without the adapter ever holding it.

- Blend: `submit(from, spender, to, requests)`
- Soroswap: `swap_exact_tokens_for_tokens(..., to, deadline)`
- SEP-56: `deposit(assets, receiver, from, operator)`

**Class B — ActorOnly.** No receiver parameter. Whoever is `user` / `sender` both pays and
receives.

- Aquarius: `deposit(user, ...)`, `withdraw(user, ...)`, `claim(user, ...)`
- Allbridge: `swap_and_bridge(sender, ...)`

Two further hazards specific to Class B:

1. **Integer width.** Aquarius and Allbridge use `u128`. FORTRESS uses `i128` throughout, matching
   the token interface. Every crossing needs a checked conversion; an unchecked cast wraps
   silently.
2. **Caller-supplied nonce.** Allbridge's `nonce: U256` comes from the caller. That is the
   cross-chain replay and id-collision surface flagged on the EVM side (NM-004 / NM-010 class).
   The protocol derives the nonce; it is never accepted from caller input.

---

## 4. Design decisions

### D1 — One uniform flow for all seven adapters

The user signs once. The adapter does everything: pull the input, call the backend, verify the
result by balance delta, and deliver to `beneficiary`. The caller (vault or executor) never needs
to know which class a backend belongs to.

`auth_class` therefore is not a dispatch switch. It is a declared property that says whether a
sweep is required on the way out:

- Class A: adapter passes `to` / `receiver` = `beneficiary`. No sweep needed for the primary
  output, though residual sweeps still apply.
- Class B: adapter acts as itself, receives the output, then transfers it to `beneficiary`.

Both cases present the identical external interface.

### D2 — Blend `from` is always the end user

The one place uniformity cannot hold. In Blend, `from` determines *whose position* the collateral
and debt belong to. If the adapter were `from`, every user's collateral would pool inside a single
contract, and one user's borrow could liquidate another user's deposit. That is custody, and it
breaks I1 (statelessness) and I2 (direct delivery) outright.

So for all three Blend adapters: `from = user`, `spender = adapter`, `to = beneficiary`. The
adapter still performs every call; the user simply owns the position. This costs one user
authorization entry in the tree, covered by the single root signature.

### D3 — Params carry shape, never magnitude

The first draft of `AdapterParams` contained `BlendStrategy { requests: Vec<Request> }`. Blend's
`Request` struct carries `amount: i128`, so caller-supplied params would have set the amount passed
to an external protocol. That is invariant I6 — "caller-supplied data cannot inflate amounts" —
violated in the type signature itself.

The fix is structural: no raw `i128` appears anywhere in `AdapterParams`. Amounts are described by
an `AmountSource` and computed by the adapter from the protocol-supplied `amount`. I6 becomes a
property of the type system rather than of reviewer discipline.

### D4 — Closed typed enum instead of opaque `Bytes`

The EVM design passes protocol-specific parameters as `bytes data`, because the ABI requires it.
Soroban does not. A `#[contracttype]` enum is validated by the host at the XDR boundary, which
deletes the entire "fallible decode of caller-supplied bytes" finding class the audit checklist
targets — there is no decode step, so there is no panic path.

Cost, accepted: adding an eighth adapter changes the shared enum, so the vault and executor must be
upgraded alongside it. This is the reason the upgrade timelock in `fort-common` matters.

### D5 — Verify by balance delta, never by return value

Every adapter snapshots the relevant balance before the backend call and computes the delta after.
The backend's declared return value is treated as a hint, never as truth. This is a standing
FORTRESS rule and it is what catches a malicious or buggy adapter reporting an output it did not
produce.

---

## 5. `crates/fort-interfaces`

```rust
#[contracttype]
pub enum AuthClass { DirectReceiver, ActorOnly }

#[contracttype]
pub enum Action {
    Swap,
    Supply, Withdraw,                                        // yield venue
    SupplyCollateral, WithdrawCollateral, Borrow, Repay,     // lending
    FlashLoan,
    AddLiquidity, RemoveLiquidity, ClaimRewards,
    Bridge,
}

#[contracttype]
pub struct AdapterCaps {
    pub auth_class: AuthClass,
    pub actions: Vec<Action>,
    pub version: u32,
}

#[contracttype]
pub struct Outcome {
    pub token_out: Address,
    pub amount_out: i128,
}

#[contracttype]
pub enum AmountSource { FromInput, Bps(u32), Full }

#[contracttype]
pub struct BlendOp {
    pub request_type: u32,
    pub asset: Address,
    pub amount: AmountSource,
}

#[contracttype]
pub enum AdapterParams {
    Soroswap      { distribution: Vec<DexDistribution>, deadline: u64 },
    BlendSupply   { pool: Address },
    BlendStrategy { pool: Address, ops: Vec<BlendOp> },
    BlendFlash    { pool: Address, asset: Address, amount: AmountSource },
    Sep56Vault    { vault: Address },
    AquaLp        { pool_index: BytesN<32>, tokens: Vec<Address> },
    Bridge        { dest_chain: u32, recipient: BytesN<32>, receive_token: BytesN<32> },
}

pub trait FortAdapter {
    fn caps(e: &Env) -> AdapterCaps;

    fn execute(
        e:           Env,
        caller:      Address,        // vault | executor — require_auth
        action:      Action,
        token_in:    Address,
        amount:      i128,           // protocol-computed, never from params
        beneficiary: Address,
        min_out:     i128,
        params:      AdapterParams,
    ) -> Result<Outcome, AdapterError>;
}
```

Every adapter additionally stores its authorized caller and calls `require_auth()` on it, and
validates the backend target and entry point against the two-level allowlist from `fort-common`.

---

## 6. The seven adapters

| Crate | Class | Actions | Backend call |
|---|---|---|---|
| `soroswap-adapter` | A | Swap | `swap_exact_tokens_for_tokens(..., to=beneficiary, deadline)` |
| `blend-supply-adapter` | A | Supply, Withdraw | `submit(from=user, spender=self, to=beneficiary, ...)` |
| `blend-strategy-adapter` | A | SupplyCollateral, WithdrawCollateral, Borrow, Repay | `submit(..., requests)` |
| `blend-flashloan-adapter` | A | FlashLoan | `flash_loan(from, FlashLoan, requests)` **and implements `exec_op`** |
| `sep56-vault-adapter` | A | Supply, Withdraw | `deposit(assets, receiver, from, operator)` / `redeem(...)` |
| `aqua-lp-adapter` | B | AddLiquidity, RemoveLiquidity, ClaimRewards | `deposit` / `withdraw` / `claim(user=self)` then sweep |
| `bridge-adapter` | B | Bridge | `swap_and_bridge(sender=self, ...)`, nonce protocol-derived |

`blend-flashloan-adapter` is the only adapter that is also a callee. Blend calls back into it via
`exec_op(caller, token, amount, fee)`. It carries two independent guards, mirroring the EVM design:

1. the caller must be the registered pool, and
2. a commitment written to temporary storage at entry must match what the callback presents.

Temporary storage is the Soroban stand-in for EVM transient storage. `TODO(verify)`: exact TTL
semantics of temporary storage within a single transaction.

---

## 7. Auth trees

**Class A** — three-entry deposit, one root signature:

```text
user signs root
└─ fort_vault.deposit(user, entries)
   ├─ usdc.transfer(user → vault)
   ├─ blend_supply_adapter.execute(caller=vault, beneficiary=user, …)
   │  ├─ usdc.transfer(vault → adapter)
   │  └─ blend_pool.submit(from=user, spender=adapter, to=user, [Supply])
   │     └─ usdc.transfer(adapter → pool)
   └─ assert vault balance of every touched token == 0
```

`spender.require_auth()` inside Blend is satisfied automatically — the adapter is the pool's direct
invoker. `from.require_auth()` is satisfied by the user's signed entry in the tree.

**Class B** — adapter acts, then sweeps:

```text
user signs root
└─ fort_executor.run(user, steps)
   └─ aqua_lp_adapter.execute(caller=executor, beneficiary=user, …)
      ├─ aqua_router.deposit(user=adapter, pool_index, desired: Vec<u128>, min_shares)
      ├─ share_token.transfer(adapter → user)          ← I2 restored by the sweep
      └─ sweep_many([tokenA, tokenB, share]); assert all == 0
```

---

## 8. Required `fort-common` subset

Only what the adapters need. The rest of `fort-common` is deferred to its own phase.

- `AuthorizedCaller` — store the permitted caller, require its auth
- `Allowlist` — two-level: target address **and** permitted entry point
- checked math, including `i128 ↔ u128` conversions for the Aquarius and Allbridge boundary
- `sweep` / `sweep_many` with deduplication
- TTL helpers, one per storage class
- reserved error-code ranges per crate, so codes never collide
- event helpers

---

## 9. Testing

`fort-testkit` provides mocks for every backend: Blend pool with a working flash loan, Soroswap
aggregator, SEP-56 vault, Aquarius router with its `u128` surface, Allbridge bridge, and a SEP-41
token plus malicious variants (transfer fails, lies about balance, fails on a second transfer).

Each adapter is tested for:

- happy path
- unauthorized caller rejected with a typed error
- unlisted target or pool rejected
- `min_out` breach reverts
- zero output reverts
- backend reports an output it did not produce — balance delta catches it
- residual balance is zero for every touched token
- `u128` boundary and overflow behavior at the conversion edge
- auth-tree *shape* asserted, plus a negative test with a required sub-authorization removed
- resource budget measured and recorded

Tests are written before implementation, per FORTRESS standing rule.

---

## 10. Sequencing

This deviates from the port prompt's strict phase order, which places adapters in Phase 4 behind
the vault. Adapters need `fort-interfaces` and part of `fort-common`, but they do not need the
vault, so the vault is deferred rather than blocking.

1. **Phase 0-lite** — close the open items in §11. Produce `RESEARCH.md`. No code.
2. **Phase 1** — workspace at the port prompt's §3 layout, CI, build script.
3. **Phase 2-lite** — only the `fort-common` primitives in §8.
4. **Phase 4-first** — `fort-interfaces`, `fort-testkit`, and all seven adapters, test-first.
5. Then the prompt's order resumes: Phase 3 (vault), 5 (swap router), 6 (strategy executor),
   7 (leverage and exit executors), 8 (cross-chain router).

Repository root is `/Users/yashrajsaxena/fortress_steller/fortress/`, currently a bare
`stellar contract init` scaffold containing only `contracts/hello-world/`.

---

## 11. Open items — no code will be written against these

| # | Item | Blocks |
|---|---|---|
| 1 | Are Aquarius LP share tokens transferable SEP-41 tokens? | If not, the Class B sweep design collapses and `aqua-lp-adapter` needs rework |
| 2 | Allbridge Core deployed contract IDs, testnet and mainnet | `bridge-adapter` allowlist and integration tests |
| 3 | Reflector contract IDs, testnet and mainnet | Oracle module, not an adapter — lower priority |
| 4 | Any live SEP-56 vault deployment besides DeFindex | `sep56-vault-adapter` testnet integration test |
| 5 | Soroban resource limits, TTL thresholds, WASM size cap | Budget tests and the eventual step cap in the strategy executor |
| 6 | USDC decimals on Stellar; clawback and auth-required flag status | Every fixed-point constant and test fixture |
| 7 | Temporary-storage TTL semantics within one transaction | `blend-flashloan-adapter` commitment guard |

Resolved during design: contract-invoker auth semantics (§2.3).

---

## 12. Corrections to the port prompt

Three claims in `FORTRESS_STELLAR_PORT_PROMPT.md` are falsified as of 2026-08-08. They belong in
`RESEARCH.md` and `DECISIONS.md`.

1. §2, "ERC-4626 → No standard vault interface on Stellar." **False.** SEP-56 Draft v0.1.2 defines
   one, and DeFindex implements vault-and-strategy patterns. The prompt's conclusion that the dual
   dispatch path is dead weight still holds under D1, but for a different reason.
2. §2.1, "Pendle (PT/YT fixed yield) → Likely no equivalent." **False.** Sidereal went live on
   mainnet 2026-07-11 (unaudited, immutable) and Spield runs on testnet over Blend yield. Decision:
   defer the Pendle-class adapters rather than drop them. Neither backend is mature enough to carry
   protocol funds.
3. Phase 7's entry condition treats flash loans and third-party lending authorization as doubtful.
   **Both are confirmed available.** Blend v2 has `flash_loan()` with a `moderc3156` callback, and
   `submit(from, spender, to, requests)` lets a contract act as `spender` while the user remains
   `from`. Phase 7 is in scope as an implementation phase, not a design-only fallback.

---

## 13. Note on a reference implementation

Soroswap's own Aquarius adapter (`contracts/adapters/aqua/src/protocol_interface.rs`) is the closest
existing analogue to what this spec describes, and it uses `.unwrap()`, `.expect()`, and a bare
`panic!` on the slippage check. All three are banned by FORTRESS standing rule §6. It is useful as a
contrast case for the audit checklist, not as a template.
