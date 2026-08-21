# RESEARCH.md — FORTRESS on Stellar/Soroban

Living document. Every claim carries a source. Anything unconfirmed lives under `## UNVERIFIED`.

Phase 0-lite completed 2026-08-08. Scope: close the seven open items blocking the seven core
adapters. Contract code for the vault, executors and cross-chain router is out of scope here.

---

## 1. Toolchain — actual command output

```text
$ rustc --version
rustc 1.96.0 (ac68faa20 2026-05-25)

$ cargo --version
cargo 1.96.0 (30a34c682 2026-05-25)

$ stellar --version
stellar 27.1.0 (8e402ea28202950b272fbabc34caad4d2f64fe87)
stellar-xdr 27.0.0 (5262803470be965e42f80023d12fba12808c774a)

$ rustup target list --installed | grep wasm
wasm32v1-none
```

`soroban-sdk` current release: **27.0.5** (`max_stable_version`, crates.io API).
Recent line: 27.0.5, 27.0.4, 27.0.3, 27.0.2, 27.0.1, 26.1.1, 25.3.2, 27.0.0.

Build target is `wasm32v1-none`, already installed. Note this is not `wasm32-unknown-unknown`.

---

## 2. Network resource limits — live testnet, `stellar network settings --network testnet`

These are measured, not quoted from docs. The docs page for resource limits does not carry numbers
and directs readers to this command.

### Per transaction

| Setting | Value |
|---|---|
| `tx_max_instructions` | 400,000,000 |
| `tx_memory_limit` | 41,943,040 (40 MiB) |
| `tx_max_disk_read_entries` | 200 |
| `tx_max_disk_read_bytes` | 200,000 |
| `tx_max_write_ledger_entries` | 200 |
| `tx_max_write_bytes` | 132,096 |
| `tx_max_size_bytes` | 132,096 |
| `tx_max_contract_events_size_bytes` | 16,384 |
| `tx_max_footprint_entries` | 400 |

### Per ledger

| Setting | Value |
|---|---|
| `ledger_max_instructions` | 580,000,000 |
| `ledger_max_disk_read_entries` | 1,000 |
| `ledger_max_disk_read_bytes` | 400,000 |
| `ledger_max_write_ledger_entries` | 1,000 |
| `ledger_max_write_bytes` | 286,720 |
| `ledger_max_txs_size_bytes` | 266,240 |
| `ledger_max_tx_count` | 2,000 |
| `ledger_max_dependent_tx_clusters` | 2 |

### Contract limits

| Setting | Value |
|---|---|
| `contract_max_size_bytes` | 131,072 (128 KiB) — the WASM size cap |
| `contract_data_key_size_bytes` | 250 |
| `contract_data_entry_size_bytes` | 65,536 |

### State archival

| Setting | Value | At 5 s/ledger |
|---|---|---|
| `max_entry_ttl` | 3,110,400 ledgers | ~180 days |
| `min_persistent_ttl` | 120,960 ledgers | ~7 days |
| `min_temporary_ttl` | 720 ledgers | ~1 hour |
| `max_entries_to_archive` | 1,000 | — |
| `persistent_rent_rate_denominator` | 1,215 | — |
| `temp_rent_rate_denominator` | 2,430 | — |

`ledger_target_close_time_milliseconds` = 5,000. The port prompt's "~5s close time" is correct.

### Consequence for the strategy executor

The binding constraint on multi-step strategies is **not CPU**. 400M instructions is generous.
The limits that bite are `tx_max_footprint_entries` = 400, `tx_max_disk_read_entries` = 200 and
`tx_max_write_ledger_entries` = 200. A single Blend `submit` touches the pool instance, the user's
positions entry, and one reserve entry per asset involved, plus token balance entries. Each
additional step in a strategy adds footprint entries that do not amortise.

This is the measured input Phase 6 asked for, and it says the EVM's `MAX_STEPS = 30` is unlikely to
survive. The real cap must be derived from measured per-step footprint, not from CPU. Deferred to
Phase 6's budget benchmark; recorded here so the number is not invented later.

---

## 3. Storage model

Source: Stellar docs, "Choosing the right storage".

| Kind | On TTL expiry | Restorable | Use for |
|---|---|---|---|
| Instance | archived with the contract instance | yes — and an instance **is** a persistent entry, so the row below applies to it too | small config, admin address, known-size data |
| Persistent | archived | yes — **automatically**, by the transaction that touches it (protocol 23) | user balances, anything that must survive indefinitely |
| Temporary | **"gone forever when their TTL expires"** | **no** | replaceable or time-bounded data: allowances, auctions, timelocks |

Docs warn explicitly for temporary storage: *"it is unsafe to rely on the extensions to preserve
data."*

**Protocol 23 changed what archival means, and Phase 9 measured it.** Automatic restoration is not
merely "usually" available: the transaction touching an archived persistent entry restores it, and
`soroban-sdk` emulates that in tests (`_migrating::v23_archived_testing`). Two consequences that the
storage tier measured rather than assumed:

- Restoration is charged to the transaction that triggers it. On a two-leg deposit, warm vs cold:
  `write_entries` 6 → 12, `persistent_entry_rent_bumps` 0 → 11. Footprint is the binding budget
  (§2), so this lands where it hurts most — a long multi-step strategy after a quiet period.
- A restored entry comes back at `min_persistent_entry_ttl` (~7 days), **not** at whatever it had.
  An entry restored and not extended re-archives within the week, making the cost recurring.

Both are why ADR-031 puts extension on read paths, not only on writes.
→ `tests/storage/tests/restoration.rs`

**Adapter policy.** Temporary storage is correct for the flash-loan commitment guard, which is
written and read inside a single transaction and deleted before the call returns. It is never
correct for anything a user owns. Persistent storage with TTL extension on every touch is the
default for registries and allowlists.

---

## 4. Authorization model

Source: Stellar docs, contract authorization. Verbatim:

> "We consider that since the contract makes a call, then it must be authorizing it (otherwise, it
> shouldn't have made that call). Hence all the `require_auth` calls made on behalf of the
> **direct** invoker contract `Address` are considered to be authorized"

Three consequences that shape the adapter design:

1. An adapter calling a backend pool directly has its own `require_auth()` satisfied automatically.
   No `authorize_as_current_contract` is needed for that leg.
2. Only the **direct** invoker benefits. In `vault → adapter → pool`, the pool can auto-authorize
   the *adapter*, never the *vault*.
3. Any `require_auth()` on the end user must be covered by a signed authorization entry in the
   transaction's auth tree.

This resolves the single highest-risk unknown in the adapter spec. Class A adapters work as
designed.

---

## 5. USDC on Stellar

SAC contract IDs derived with `stellar contract id asset` — deterministic, not scraped:

| Asset | Network | Contract ID |
|---|---|---|
| USDC | testnet | `CBIELTK6YBZJU5UP2WWQEUCYKLPU6AUNZ2BQ4WWFEIE3USCIHMXQDAMA` |
| USDC | mainnet | `CCW67TSZV3SSS2HXMBQ5JFGCKJNXKZM7UQUWUZPUTHXSTZLEO7SJMI75` |
| XLM  | testnet | `CDLZFC3SYJYDZT7K67VZ75HPJVIEUVNIXF47ZG2FB2RMQQVU2HHGCYSC` |

Issuers: mainnet `GA5ZSEJYB37JRC5AVCIA5MOP4RHTM335X2KGX3IHOJAPP5RE34K4KZVN`,
testnet `GBBD47IF6LWK7P7MDEVSCWR7DPUWV3NY3DTQEVFL4NAT4AQH3ZLLFLA5`.

Horizon independently reports the mainnet `contract_id` as `CCW67TSZ…`, matching the CLI
derivation.

**Decimals — read on-chain, not assumed.**

```text
$ stellar contract invoke --id CBIELTK6…QDAMA --network testnet -- decimals
7
$ … -- symbol
"USDC"
```

7 decimals. The port prompt's claim about classic assets is correct, and every fixed-point constant
must be re-derived from 7, not 6.

**Issuer flags — mainnet, via Horizon:**

```json
{"auth_required": false, "auth_revocable": true,
 "auth_immutable": false, "auth_clawback_enabled": false}
```

- `auth_clawback_enabled: false` — the issuer **cannot** claw back USDC. Good.
- `auth_revocable: true` — the issuer **can** freeze a trustline. A frozen trustline means transfers
  in or out fail.

Threat-model consequence: any contract holding USDC across transactions is exposed to a freeze. For
the seven adapters this is bounded, because no adapter holds a balance across transactions. It
matters for the cross-chain router's escrow in Phase 8, and belongs in `THREAT-MODEL.md`.

---

## 6. Ecosystem — verdicts

| FORTRESS dependency (Base) | Stellar equivalent | Verdict |
|---|---|---|
| Morpho Blue lend/borrow | Blend Capital v2 | **VIABLE** |
| Morpho flash loan | Blend v2 `flash_loan` | **VIABLE** |
| LiFi / 0x swap aggregation | Soroswap Aggregator | **VIABLE** |
| Aerodrome LP + gauge | Aquarius AMM | **VIABLE** |
| Compound V3 / ERC-4626 vaults | DeFindex | **VIABLE WITH CAVEATS** — see §6.5 |
| Pendle PT/YT | Sidereal, Spield | **NOT VIABLE YET** — deferred |
| LiFi bridging | Allbridge Core | **VIABLE WITH CAVEATS** — testnet ID unknown |
| Chainlink oracle | Reflector | **VIABLE** |

### 6.1 Blend Capital v2 — `github.com/blend-capital/blend-contracts-v2`

```rust
fn submit(e: Env, from: Address, spender: Address, to: Address, requests: Vec<Request>) -> Positions;
fn submit_with_allowance(e: Env, from: Address, spender: Address, to: Address, requests: Vec<Request>) -> Positions;
fn flash_loan(e: Env, from: Address, flash_loan: FlashLoan, requests: Vec<Request>) -> Positions;
fn claim(e: Env, from: Address, reserve_token_ids: Vec<u32>, to: Address) -> i128;
```

Auth, verbatim from `pool/src/contract.rs`:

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

#[contracttype] pub struct Request { pub request_type: u32, pub address: Address, pub amount: i128 }
#[contracttype] pub struct FlashLoan { pub contract: Address, pub asset: Address, pub amount: i128 }
```

**Flash loans exist.** Callback is `moderc3156`, dependency
`{ git = "https://github.com/xycloo/xycloans", rev = "d9a7ae1" }`. Complete source:

```rust
#![no_std]
use soroban_sdk::{contractclient, Address, Env};

#[contractclient(name = "FlashLoanClient")]
pub trait ModErc3156 {
    fn exec_op(env: Env, caller: Address, token: Address, amount: i128, fee: i128);
}
```

`pool/src/pool/submit.rs` transfers the asset to `flash_loan.contract`, then calls `exec_op` with
`from` as the caller.

**Answers to the two questions Phase 0 was required to settle:**
- *Do flash loans exist on Stellar?* Yes, in Blend v2, with an ERC-3156-shaped callback.
- *Can a third-party contract act on a user's lending position with the user's authorization?* Yes.
  `submit(from=user, spender=contract, to=user)` — the contract sends tokens, the user keeps the
  position, and both authorizations are satisfiable within one signed auth tree.

Phase 7 (leverage and exit executors) is therefore in scope as an implementation phase, not a
design-only fallback.

### 6.2 Soroswap Aggregator — `github.com/soroswap/aggregator`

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

`i128` throughout, native `to` receiver, native `amount_out_min`, native `deadline`. Invariant I8
comes free. Routes across Soroswap, Phoenix, Aquarius and Comet in one call, which removes the need
for separate per-DEX adapters.

`TODO(verify)`: deployed aggregator contract IDs on testnet and mainnet.

### 6.3 Aquarius AMM

Router: mainnet `CBQDHNBFBZYE4MKPWBSJOPIYLW4SFSXAXUTSXJN76GNKYVYPCKWC6QUK`,
testnet `CBCFTQSPDBAIZ6R6PJQKSQWKNKWH2QIV3I4J72SHWBIK3ADRRAM5A6GD`.

Interface read **from the deployed testnet contract** via `stellar contract info interface`, which
matched the documentation exactly:

```rust
fn deposit(env, user: Address, tokens: Vec<Address>, pool_index: BytesN<32>,
           desired_amounts: Vec<u128>, min_shares: u128) -> (Vec<u128>, u128);
fn withdraw(env, user: Address, tokens: Vec<Address>, pool_index: BytesN<32>,
            share_amount: u128, min_amounts: Vec<u128>) -> Vec<u128>;
fn claim(env, user: Address, tokens: Vec<Address>, pool_index: BytesN<32>) -> u128;
fn share_id(env, tokens: Vec<Address>, pool_index: BytesN<32>) -> Address;
fn get_pools(env, tokens: Vec<Address>) -> Map<BytesN<32>, Address>;
fn get_reserves(...);  fn get_info(...);  fn get_plane(...);
fn swap_chained(env, user, swaps_chain, token_in, in_amount: u128, out_min: u128) -> u128;
fn swap_chained_strict_receive(env, user, swaps_chain, token_in, out_amount: u128, max_in: u128) -> u128;
```

**Token vectors must be sorted by contract address.** Passing them unsorted returns contract error
`2002 = TokensNotSorted`. Confirmed by observation:

```text
$ … get_pools --tokens '["CDLZFC3S…","CBIELTK6…"]'      # unsorted
Error(Contract, #2002)

$ … get_pools --tokens '["CBIELTK6…","CDLZFC3S…"]'      # sorted
{"37b955f3…9bdf":"CDVB6O3WX24AAZ77SQRN52ABU4ECB66N36FG5BFVPTV54DPG3V6MOTOD",
 "9ac7a9cd…718e":"CAYBMZYJCOMMOHOGOGBK7ANIKF3JPZAL4D7SWAPVPHC4WBMOUT5DJN5B",
 "b2e02fcf…b7f0":"CCGFVAHVN4XGY2SKWNCLBMIJ6EPT3FELLMIBQMVTC2DNVX3HPBA23OMU"}
```

The adapter must sort deterministically before every router call, and must have a test for the
unsorted case.

Other observed Aquarius error codes: 301 PoolNotFound, 302 BadFee, 307 PathIsEmpty,
2005 InMinNotSatisfied, 2006 OutMinNotSatisfied, 2018 ZeroAmount, 2019 InsufficientBalance,
2020 InMaxNotSatisfied, 2121 InsufficientLiquidity, 205/206/207 pool kill switches.

Pools are deployed permissionlessly and discovered at runtime. Pool addresses are not static, so
the adapter allowlist must key on `pool_index`, not on a pool address.

**LP share tokens are transferable.** Resolved by live query:

```text
$ … share_id --tokens '["CBIELTK6…","CDLZFC3S…"]' --pool_index 37b955f3…
CDWAT4LPPYH3K7BJMBDRIYUBMRXDSR5AP6NWUHOV4KJOIJY5AB2OL3ZJ

$ stellar contract info interface --id CDWAT4LP… --network testnet
transfer  transfer_from  approve  allowance  balance  burn  burn_from
mint  decimals  name  symbol  upgrade  commit/apply/revert_transfer_ownership
```

A full SEP-41 token with an `i128` interface. The Class B sweep design in the adapter spec holds.

Threat-model note: the share token exposes `mint` and `upgrade` behind pool ownership. A compromised
pool owner can mint shares or replace the share token's code.

### 6.4 Allbridge Core

Mainnet bridge: **`CBQ6GW7QCFFE252QEVENUNG45KYHHBRO4IZIWFJOXEFANHPQUXX5NFWV`** — verified by reading
the deployed contract's interface, which matches the published source exactly.

```rust
pub fn swap_and_bridge(
    env: Env, sender: Address, token: Address, amount: u128,
    recipient: BytesN<32>, destination_chain_id: u32, receive_token: BytesN<32>,
    nonce: U256, gas_amount: u128, fee_token_amount: u128,
) -> Result<(), Error>;
```

`sender.require_auth()`. Other entry points observed on-chain: `receive_tokens`, `swap`,
`stop_swap`, `start_swap`, `has_processed_message`, `has_received_message`, `get_pool_address`,
`get_transaction_cost`, `get_gas_usage`, plus admin setters.

**`nonce: U256` is caller-supplied.** This is the cross-chain replay and id-collision surface that
the EVM audit flagged (NM-004 / NM-010 class). The protocol must derive the nonce from sender, a
per-sender counter and a network discriminator. It must never be accepted from caller input.

`TODO(verify)`: testnet bridge contract ID.

### 6.5 Vaults — SEP-56 versus reality

**SEP-56** (`stellar/stellar-protocol/ecosystem/sep-0056.md`, Draft v0.1.2) defines a tokenized
vault interface with `deposit(assets, receiver, from, operator)` and
`redeem(shares, receiver, owner, operator)`, plus the full ERC-4626-style preview and conversion
surface. This falsifies the port prompt's claim that Stellar has no standard vault interface.

**But no live SEP-56 deployment was found.** The only live vault protocol is DeFindex, and its
interface is its own, read from the deployed testnet vault
`CBMVK2JK6NTOT2O4HNQAIQFJY232BHKGLIMXDVQVHIIZKDACXDFZDWHN`:

```rust
fn deposit(env, amounts_desired: Vec<i128>, amounts_min: Vec<i128>,
           from: Address, invest: bool)
    -> Result<(Vec<i128>, i128, Option<Vec<Option<AssetInvestmentAllocation>>>), ContractError>;

fn withdraw(env, withdraw_shares: i128, min_amounts_out: Vec<i128>, from: Address)
    -> Result<Vec<i128>, ContractError>;
```

Also present: `rebalance`, `report`, `lock_fees`, `release_fees`, `distribute_fees`,
`pause_strategy`, `unpause_strategy`, `rescue`, `set_manager`, `set_emergency_manager`,
`set_rebalance_manager`, `set_fee_receiver`, `fetch_total_managed_funds`,
`get_asset_amounts_per_shares`, plus the SEP-41 token surface for its shares.

Two differences from the adapter spec's assumption:

1. **No `receiver` parameter.** `from` is both the actor and the recipient of shares. DeFindex is
   **Class B (ActorOnly)**, not Class A as the spec assumed.
2. **Multi-asset.** `amounts_desired: Vec<i128>`, not a single `assets: i128`. The shape is not
   ERC-4626's.

This requires a spec change. See §8.

DeFindex deployments:

| | mainnet | testnet |
|---|---|---|
| factory | `CDKFHFJIET3A73A2YN4KV7NSV32S6YGQMUFH3DNJXLBWL4SKEGVRNFKI` | `CDSCWE4GLNBYYTES2OCYDFQA2LLY4RBIAX6ZI32VSUXD7GO6HRPO4A32` |
| USDC vault | — (strategies only) | `CBMVK2JK6NTOT2O4HNQAIQFJY232BHKGLIMXDVQVHIIZKDACXDFZDWHN` |
| XLM vault | — | `CCLV4H7WTLJQ7ATLHBBQV2WW3OINF3FOY5XZ7VPHZO7NH3D2ZS4GFSF6` |
| USDC Blend strategy | `CDB2WMKQQNVZMEBY7Q7GZ5C7E7IAFSNMZ7GGVD6WKTCEWK7XOIAVZSAP` | `CALLOM5I7XLQPPOPQMYAHUWW4N7O3JKT42KQ4ASEEVBXDJQNJOALFSUY` |
| XLM Blend strategy | `CDPWNUW7UMCSVO36VAJSQHQECISPJLCVPDASKHRC5SEROAAZDUQ5DG2Z` | `CDVLOSPJPQOTB6ZCWO5VSGTOLGMKTXSFWYTUP572GTPNOWX4F76X3HPM` |

Source: `paltalabs/defindex`, `public/mainnet.contracts.json` and `public/testnet.contracts.json`.

### 6.6 Reflector oracle

SEP-40. Source: Stellar docs, oracle providers.

| Feed | Mainnet | Testnet |
|---|---|---|
| Stellar DEX | `CALI2BYU2JE6WVRUFYTS6MSBNEHGJ35P4AVCZYF3B6QOE3QKOB2PLE6M` | `CAVLP5DH2GJPZMVO7IJY4CVOD5MWEFTJFVPD2YY2FQXOQHRGHK4D6HLP` |
| External CEX & DEX | `CAFJZQWSED6YAWZU3GWRTOCNPPCGBN32L7QV43XX5LZLFTK6JLN34DLN` | `CCYOZJCOPG34LLQQ7N24YXBM7LL62R7ONMZ3G6WZAAYPB5OYKOMJRN63` |
| Fiat exchange rates | `CBKGPWGKSKZF52CFHMTRR23TBWTPMRDIYZ4O2P5VS65BMHYH4DXMCJZC` | `CCSSOHTBL3LEWUCBBEB5NJFC2OKFRC74OWEIJIZLRJBGAAU4VMU5NV4W` |

Not an adapter. It is a price module used by whichever contracts need valuation.

`TODO(verify)`: staleness and confidence semantics of `lastprice`, and the decimals it reports.

### 6.7 Yield tokenization — Pendle class

- **Sidereal** (`github.com/sidereal-tech/contracts`) — PT/YT/SY, tokenizer, time-decay AMM. Live on
  mainnet since 2026-07-11. **Not professionally audited, and the contracts are immutable.**
- **Spield** — fixed-rate yield and bonds, PT/YT over Blend's bToken yield. Testnet only.

Both falsify the port prompt's "likely no equivalent". Neither is mature enough to carry protocol
funds. **Decision: defer, do not drop.** Revisit when Sidereal has an audit or Spield reaches
mainnet.

---

## 7. Corrections to the port prompt

Three claims in `FORTRESS_STELLAR_PORT_PROMPT.md` are falsified as of 2026-08-08.

1. **§2, "ERC-4626 → No standard vault interface on Stellar."** False. SEP-56 Draft v0.1.2 defines
   one. However, no live SEP-56 deployment was found, so the prompt's *operational* conclusion —
   that every integration goes through an adapter and there is no fast path — still holds.
2. **§2.1, "Pendle → Likely no equivalent."** False. Sidereal is live on mainnet and Spield is on
   testnet. Deferred on maturity grounds, not absence.
3. **Phase 7's entry condition** treats flash loans and third-party lending authorization as
   doubtful. Both are confirmed present. Phase 7 is an implementation phase.

The prompt's claim that classic Stellar assets use 7 decimals is **correct**, confirmed on-chain.
Its "~5s ledger close time" is **correct**, confirmed at 5,000 ms.

---

## 8. Spec change required — `sep56-vault-adapter`

The adapter spec placed the vault adapter in Class A on the strength of SEP-56's `receiver`
parameter. The only live backend, DeFindex, has no `receiver` and is multi-asset. Options:

- **8a. Retarget to DeFindex.** Rename to `defindex-vault-adapter`, Class B, sweep shares to the
  beneficiary, handle `Vec<i128>` amounts. Live backend, testable against testnet today.
- **8b. Keep SEP-56.** Build to the draft spec, test against a mock only, ship with no live backend
  and hope adoption follows.
- **8c. Both.** One adapter per interface. Costs an eighth crate and a shared-enum bump.

Recommendation: **8a**. FORTRESS routes real deposits; an adapter with no live counterparty routes
nothing. SEP-56 is a Draft and its shape may still move.

This changes the Class A / Class B split to **four Class A** (soroswap, three Blend) and
**three Class B** (aqua-lp, defindex-vault, bridge).

Awaiting decision before Phase 1.

---

## 9. Open item status

| # | Item | Status |
|---|---|---|
| 1 | Aquarius LP shares transferable SEP-41? | **CLOSED — yes.** Full SEP-41, `i128`. Class B sweep design holds |
| 2 | Allbridge contract IDs | **CLOSED for mainnet**, verified on-chain. Testnet ID still unknown |
| 3 | Reflector contract IDs | **CLOSED** — six IDs, both networks |
| 4 | Live SEP-56 vault deployment | **CLOSED — none exists.** DeFindex is Class B and multi-asset. Triggers §8 |
| 5 | Resource limits, TTL, WASM cap | **CLOSED** — measured from live testnet |
| 6 | USDC decimals, clawback, auth flags | **CLOSED** — 7 decimals; clawback off; `auth_revocable` **on** |
| 7 | Temporary-storage semantics | **CLOSED** — unrestorable, min TTL 720 ledgers; correct for an intra-transaction guard only |
| — | Contract-invoker auth semantics | **CLOSED** during design — see §4 |

---

## 10. Venue verification round 2 (2026-08-08)

Triggered by five specific deployments. On-chain introspection where possible.

### 10.1 Blend mainnet pool `CAJJZSGMMM3PD7N33TAPHGBUGTB43OC73HVIK2L2G6BNGGGYOSSYBXBD`

Confirmed a Blend **v2** pool — `submit`, `submit_with_allowance` and `flash_loan` are all present
on the deployed contract.

```text
$ get_reserve_list
["CAS3J7GYLGXMF6TDJBBYYSE3HQ6BBSMLNUQ34T6TZMYMW2EVH34XOWMA",   # native (XLM), 7dp
 "CCW67TSZV3SSS2HXMBQ5JFGCKJNXKZM7UQUWUZPUTHXSTZLEO7SJMI75",   # USDC,        7dp
 "CDTKPWPLOURQA2SGTKTUQOWRCBZEORB4BWBOMJ3D3ZTQQSGE5F6JBQLV"]   # EURC,        7dp

$ get_config
{"bstop_rate":2000000,"max_positions":6,"min_collateral":"50000000",
 "oracle":"CCVTVW2CVA7JLH4ROQGP3CU4T3EXVCK66AZGSM4MUQPXAI4QHCZPOATS","status":1}
```

**`max_positions = 6` is a hard protocol constraint on strategy depth.** A user may hold at most six
positions in this pool, counting collateral and debt. An iterative supply/borrow leverage loop is
capped at six legs before Blend itself rejects the next one — independent of, and tighter than, the
transaction resource limits in §2. This belongs in the Phase 6 step-cap derivation and in Phase 7's
leverage-ratio analysis.

`min_collateral = 50000000` — at 7 decimals and a USD-based oracle, 5 units of the base asset.

### 10.2 The pool's oracle — closes an `## UNVERIFIED` item

```text
$ decimals -> 7        $ max_age -> 900        $ base -> {"Other":"USD"}
$ oracles  -> [{"address":"CAFJZQWSED6YAWZU3GWRTOCNPPCGBN32L7QV43XX5LZLFTK6JLN34DLN",
                "decimals":14,"index":0,"resolution":300}]
```

The pool uses a SEP-40 aggregator wrapper, not Reflector directly. It wraps Reflector's **External
CEX & DEX** feed (matching the mainnet ID in §6.6). So:

- Reflector reports **14 decimals** at **300 s resolution**.
- The wrapper normalises to **7 decimals** and enforces a **900 s staleness bound**.

Any FORTRESS valuation logic must use 7-decimal, USD-based prices with a 900 s freshness assumption
when reasoning about this pool, and must not assume Reflector's native 14 decimals.

### 10.3 Aquarius — `pool_index` is **not** a unique pool id

Live data from the Aquarius backend API, sorted by volume:

```text
INDEX             POOL         TYPE              TOKENS
24f9c991…71f3     CBBMQBNH…    concentrated      [native, USDC]
b2e02fcf…b7f0     CA6PUJLB…    constant_product  [native, USDC]
b2e02fcf…b7f0     CD2O2B6P…    constant_product  [native, Solv BTC]
f56e6f3b…4ba7     CCNXGPE4…    stable            [xSolvBTC, Solv BTC]
ed454291…52c5     CA4HTZNY…    concentrated      [native, AQUA]
ed454291…52c5     CBRUQ7I6…    concentrated      [AQUA, USDC]
9ac7a9cd…718e     CD65EROV…    constant_product  [native, SHX]
24f9c991…71f3     CBV6LZAB…    concentrated      [USDC, sUSD]
```

The same index recurs across different token pairs. `pool_index` is a pool **configuration** hash —
type, fee tier, parameters — not an identity. It disambiguates pools within one token pair, which is
why every router function takes `tokens` and `pool_index` together.

This invalidated ADR-010 and forced ADR-014: the allowlist key is `(sorted_tokens, pool_index)`.

### 10.4 Stellar DeFi by TVL — DefiLlama, 2026-08-08

Non-RWA, non-CEX venues:

| Venue | TVL | Category |
|---|---:|---|
| Blend Pools V2 | $139.2M | Lending |
| Aquarius | $46.2M | DEX |
| **Upshift** | $25.1M | Onchain capital allocator |
| Gami Labs | $25.1M | Risk curator (same capital as Upshift) |
| DeFindex | $19.4M | Yield aggregator |
| Stellar DEX (classic) | $13.5M | DEX |
| **Templar Protocol** | $9.7M | Lending |
| Stellar AMM (classic) | $7.7M | DEX |
| **Sushi Stellar** | $6.0M | DEX |
| Soroswap | $1.2M | DEX |
| Phoenix DeFi Hub | $0.06M | DEX |

41 protocols list Stellar in total. RWA dominates the chain overall — Spiko $1.42B, Ondo $533M — but
neither is routable DeFi.

**This reorders a Phase 0 assumption.** Soroswap is the *smallest* Soroban DEX by TVL. Its aggregator
is still the right multi-venue entry point, but its `Protocol` enum is closed at
`Soroswap | Phoenix | Aqua | Comet` — it cannot reach Sushi v3 or the classic DEX, together about
$19.5M. See ADR-015.

### 10.5 Sushi on Stellar

Live since **2026-02-10**, v3 AMM (concentrated liquidity), $6.0M TVL, its own Soroban deployment
rather than a frontend over other venues. Reported to be routable through **LumAgg**, an aggregator
covering Soroswap, Aquarius, Phoenix, Sushi v3, Comet and the classic Stellar DEX.

`TODO(verify)`: Sushi Soroban contract IDs. Not in DefiLlama (its record carries the Ethereum SUSHI
token address), not returned by search, and sushi.com is a client-rendered SPA. Obtainable by
inspecting a swap transaction in their UI, or from LumAgg's routing config if it is published.

### 10.6 Upshift and Templar

**Upshift** — $25.1M on Stellar, its first non-EVM deployment, with the full Upshift vault standard
ported to Soroban. Curated by Gami Labs and StakeCapital; custody via Fordefi; risk monitoring by
Hypernative. Its vaults route into Blend, Aquarius, SushiSwap and Templar. Two published audits.

**Contract addresses are not published.** The launch write-up states they are "expected at
upshift.finance over the coming weeks" (June 2026). Not integrable today.

**Templar Protocol** — $9.7M lending on Stellar, multi-chain. Its published audits cover the **NEAR**
contracts, not the Soroban ones.

Both deferred — ADR-016. Upshift is the higher-priority revisit: it is the third-largest non-RWA
venue on the network and is itself a vault standard, which is exactly what the vault adapter
generalises over.

---

## 11. Sushi and Upshift — addresses found, and one verdict reversed (2026-08-08)

Neither project publishes Soroban contract IDs. Both are tracked by DefiLlama, whose TVL
adapters are open source and therefore *must* know the addresses. That was the way in.

Source: `DefiLlama/DefiLlama-Adapters`, `projects/sushi-stellar/index.js` and
`projects/upshift/index.js`.

### 11.1 Sushi Stellar — a real Uniswap v3 port

Factory, mainnet: **`CD3KRKGDRVWPXVB3VXLUMQKMX6XZ6Q2H334IVZD4XXNAMKSRVQL5GLYF`**

```rust
fn create_pool(env, token_a: Address, token_b: Address, fee: u32) -> Result<Address, Error>;
fn get_pool(env, token_a: Address, token_b: Address, fee: u32) -> Option<Address>;
fn get_flash_executor(env) -> Address;
fn set_default_router(env, router: Address);
fn set_pool_router_authorized(env, pool, router, allowed);
fn set_protocol_fee(...); fn upgrade_pool(...); fn migrate_pool(...);
fn disable_upgrades_permanently(env);
```

Live pools, read from the factory:

| Pair | Fee | Pool |
|---|---|---|
| USDC/XLM | 500 | `CDNHCFJ6LGPV4OWZL2SAQPFQHAUFFVMWGBZFVPA5Z5HTL4A6RWEZYNM4` |
| USDC/XLM | 3000 | `CCR2CH4GQVCZHG7CHFVMNANCK45CU5DVKXZIIITDZQAU3CEJZ7RQH2MQ` |

Fee tiers 100 and 10000 return `null` for that pair.

Pool interface (concentrated liquidity, faithfully ported):

```rust
fn swap(env, sender: Address, recipient: Address, zero_for_one: bool,
        amount_specified: i128, sqrt_price_limit_x96: U256, hints: OracleHints)
    -> Result<SwapResult, Error>;
fn swap_prefunded(env, router: Address, recipient: Address, ...) -> ...;
fn flash_begin(...); fn flash_end(env) -> Result<(), Error>;
fn slot0(env) -> Slot0;  fn tick_spacing(env) -> i32;  fn fee(env) -> u32;
fn token0(env) -> Address;  fn token1(env) -> Address;  fn factory(env) -> Address;
fn burn(...); fn collect(...); fn collect_protocol(...);
fn pause/unpause/is_paused;  fn upgrade/migrate/revoke_upgradeability;
```

Three things that matter for the adapter:

1. **`recipient` is a separate parameter → Class A (DirectReceiver).** Output can go
   straight to the user.
2. **No `deadline` and no `min_out`.** Slippage is expressed as `sqrt_price_limit_x96`,
   the v3 way. The adapter must both derive that bound *and* enforce `min_out` by its own
   balance delta — the pool will not do it.
3. **Pool identity is clean.** `get_pool(token_a, token_b, fee)` is a genuine identity,
   unlike Aquarius's `pool_index` (§10.3, ADR-014). No allowlist trap here.

Sushi also runs a **flash executor** at the factory level plus pool-level
`flash_begin`/`flash_end` — a second flash-loan venue alongside Blend, unexamined so far.

### 11.2 Upshift — *reverses the §8 / ADR-008 verdict*

Vaults, mainnet, curated by Gami Labs:

| Vault | Address |
|---|---|
| earnUSDC | `CCL3WITWFFXIHV2I52ECV5DPIEOFSTU3PBPR53ILPLF2IP5KHECXRUTY` |
| earnXLM  | `CC6TRAPQD3NK7THUKWPV5SL2JHKQGNXZVB6S6MVYFSLRWAKEFUWZKZ7J` |

DefiLlama's adapter describes them as "August/Gami tokenized vaults (OZ FungibleVault)".
Read from the deployed contract:

```rust
fn deposit(env, assets: i128, receiver: Address, from: Address, operator: Address) -> i128;
fn mint(env, shares: i128, receiver: Address, from: Address, operator: Address) -> i128;
fn withdraw(env, assets: i128, receiver: Address, owner: Address, operator: Address) -> i128;
fn redeem(env, shares: i128, receiver: Address, owner: Address, operator: Address) -> i128;
fn max_deposit / max_mint / max_withdraw / max_redeem
fn preview_deposit / preview_mint / preview_withdraw / preview_redeem
fn convert_to_assets / convert_to_shares
fn total_assets / total_supply / query_asset
plus the SEP-41 token surface, and operator, subaccount and AUM-limit administration.
```

**This is SEP-56, signature for signature.** §6.5 and §8 concluded there was no live
SEP-56 deployment and that the vault adapter had to target DeFindex instead. That
conclusion was wrong: OpenZeppelin's `FungibleVault` implements SEP-56, Upshift deploys it,
and it holds $25.1M.

Consequences:

- The vault adapter targets **SEP-56** and is **Class A**, not Class B. `receiver` is a
  parameter, so output reaches the user without a sweep.
- One adapter now serves every SEP-56 vault — Upshift today, anything OpenZeppelin-based
  later — rather than one adapter per bespoke vault interface.
- DeFindex becomes optional: a second, Class B, multi-asset vault adapter, or nothing.
- ADR-008 is superseded by ADR-021; ADR-016's deferral of Upshift no longer applies.

**Method note.** Two rounds of documentation reading, web search and SPA scraping produced
nothing. The open-source TVL adapter produced both answers in one fetch. When a protocol
does not publish addresses, whoever computes its TVL has already had to find them.

---

## UNVERIFIED

Nothing below has been confirmed. No code will be written against any of it.

- Soroswap Aggregator deployed contract IDs, testnet and mainnet.
- Allbridge Core **testnet** bridge contract ID.
- ~~Whether Blend's flash-loan fee is non-zero, and how it is charged.~~ **RESOLVED, §12.1** —
  `exec_op` is called with a hardcoded `&0`. There is no separate fee; the cost is ordinary borrow
  interest, because `add_liabilities` runs before the callback.
- Exact per-step footprint cost of a Blend `submit`. Needed to derive the real `MAX_STEPS`.
  Deferred to the Phase 6 budget benchmark.
- Whether Aquarius `pool_index` values are stable across pool upgrades (identity question
  resolved in §10.3; stability across upgrades still open).
- Templar Soroban contract IDs, and whether any audit covers the Soroban code.
- LumAgg: contract IDs and interface. No repository or deployment found; the project has
  SCF funding but nothing public to integrate against.
- ~~Sushi's **router** address.~~ **NO LONGER BLOCKING, 2026-08-11.** `sushi-adapter` reaches pools
  directly through the factory's `get_pool`, exactly as §11.1 anticipated, so no router address is
  needed. The address remains unknown; nothing depends on it.
- Sushi's flash executor — a second flash-loan venue alongside Blend, unexamined.
- `soroban_sdk::testutils` capability inventory: auth introspection API surface, ledger
  manipulation, budget measurement, snapshot testing. Required before writing the test plan.
- ~~Fuzzing support: whether the SDK's `Arbitrary` derive is behind a feature flag, and which.~~
  **RESOLVED, 2026-08-11.** `arbitrary` and `derive_arbitrary` come in behind soroban-sdk's
  `testutils` feature (`dep:arbitrary`, `dep:derive_arbitrary`), which the workspace already
  enables in dev-dependencies. No extra flag. `proptest-arbitrary-interop` is an SDK dev-dependency
  and is not re-exported. `proptest` itself is **not** vendored in this toolchain, so
  `tests/invariant` uses a deterministic LCG sweep instead — a failure is reproducible from its
  case index alone, with no seed file to keep in sync.
- Whether mainnet-state fork testing is possible, and what it means in practice on Soroban.
- Static analysis tooling for Soroban: CoinFabrik Scout's current state and whether it runs clean
  on SDK 27.

---

## 12. Source reads that closed three blocking gaps (2026-08-08)

Three adapters were held back because `## UNVERIFIED` items sat on their critical paths, and the
standing rule is that no code is written against that list. All three were resolved by reading
the deployed projects' source rather than by assuming. Two of the three answers **contradicted
what was previously written here**.

### 12.1 Blend flash loans — the fee is zero, and repayment goes through an allowance

`pool/src/pool/submit.rs`, `execute_submit_with_flash_loan`, verbatim order of operations:

```rust
if from == &e.current_contract_address() { panic_with_error!(e, &PoolError::BadRequest); }
// 1. debt is recorded BEFORE anything moves
from_state.add_liabilities(e, &mut reserve, d_tokens_minted);
// 2. the request list is built and the account is health-checked
let mut actions = build_actions_from_request(e, &mut pool, &mut from_state, requests);
validate_submit(e, &mut pool, &from_state, prev_positions_count, true, &actions.check_max_util);
// 3. the asset goes to the borrower's callback contract
TokenClient::new(e, &flash_loan.asset)
    .transfer(&e.current_contract_address(), &flash_loan.contract, &flash_loan.amount);
// 4. the callback runs
FlashLoanClient::new(&e, &flash_loan.contract)
    .exec_op(&from, &flash_loan.asset, &flash_loan.amount, &0);
// 5. the requests settle
handle_transfer_with_allowance(e, &actions, from, from);
```

**The fee is a hardcoded `&0`.** This closes the `## UNVERIFIED` item *"Whether Blend's flash-loan
fee is non-zero, and how it is charged."* There is no separate fee. The cost is ordinary borrow
interest: `add_liabilities` runs first, so the borrower repays slightly more than they took
through a `Repay` request in the same batch.

**Repayment uses `transfer_from`, not `transfer`:**

```rust
fn handle_transfer_with_allowance(e: &Env, actions: &Actions, spender: &Address, to: &Address) {
    // …nets spender_transfer against pool_transfer per token…
    if amount < 0 {
        token.transfer_from(&e.current_contract_address(), spender,
                            &e.current_contract_address(), &amount.abs());
    } else if amount > 0 {
        token.transfer(&e.current_contract_address(), to, &amount);
    }
}
```

So the flash-loan path requires the borrower to have granted **the pool** a SEP-41 allowance.
That is a different mechanism from every other Blend call, and it is the one place
`authorize_as_current_contract` does *not* substitute for an approval — `transfer_from` consumes
allowance state, not an authorization entry.

**The ordinary path is unchanged and confirms the existing adapters:**

```rust
fn handle_transfers(e: &Env, actions: &Actions, spender: &Address, to: &Address) {
    for (address, amount) in actions.spender_transfer.iter() {
        TokenClient::new(e, &address).transfer(spender, &e.current_contract_address(), &amount);
    }
    // …
}
```

A plain `transfer` made *by the pool* with the adapter as `spender` — exactly what
`blend-supply-adapter` and `blend-strategy-adapter` authorize with
`authorize_as_current_contract`, and what `blend-supply-adapter`'s `test_auth` proves is required.

**Also observed:** `from` may not be the pool itself, and the health check runs with the flash
borrow already recorded, so a repay in the same batch is what makes the position valid.

### 12.2 Soroswap — *falsifies §6.2*: `to` is the payer, not just the receiver

§6.2 recorded that the aggregator has a "native `to` receiver" and concluded invariant I2 came
free. **That is wrong**, and it would have produced an adapter that pulled tokens from a user who
was not holding them.

Following the call chain to the bottom:

```rust
// contracts/aggregator/src/lib.rs — swap_exact_tokens_for_tokens
to.require_auth();
let initial_token_out_balance = TokenClient::new(&e, &token_out).balance(&to);
for (index, swap_amount) in swap_amounts.iter().enumerate() {
    // …dispatches per protocol, passing `&to` through…
    adapters::soroswap::protocol_swap_exact_tokens_for_tokens(
        &e, &adapter.router, &swap_amount, &0, &dist.path, &to, &deadline)?
}
let final_amount_out = TokenClient::new(&e, &token_out).balance(&to)
    .checked_sub(initial_token_out_balance)…;
if final_amount_out < amount_out_min { return Err(AggregatorError::InsufficientOutputAmount); }
```

```rust
// contracts/adapters/soroswap/src/protocol_interface.rs — delegates straight through
soroswap_router_client.swap_exact_tokens_for_tokens(&amount_in, &amount_out_min, &path, &to, &deadline)
```

```rust
// soroswap/core — contracts/router/src/lib.rs, the decisive line
to.require_auth();
TokenClient::new(&e, &path.get(0).unwrap()).transfer(&to, &pair, &amounts.get(0).unwrap());
```

**`to` funds the swap and receives its output.** There is no separate payer parameter anywhere in
the chain. Consequences:

- Soroswap is **Class B (ActorOnly)**, not Class A. The Phase-1 scaffold comment
  `soroswap-adapter [DirectReceiver]` and ADR-003's class split are wrong on this entry.
- The adapter must pass `to = itself`, then **sweep** the output to the beneficiary. I2 is
  satisfied by the sweep, not by the venue.
- The input pull is `transfer(adapter → pair)` made by the **router**, three frames below the
  adapter, so `authorize_as_current_contract` is required — and its args must name the **pair
  address**, which the adapter does not know a priori. It has to be resolved per leg (the router
  exposes pair lookup) and the per-leg amount must match the aggregator's own
  `calculate_distribution_amounts_and_check_paths` split **exactly**, or the authorization will
  not match the attempted transfer.

That last point is a real integration cost and is the open design question for the adapter. A
cheaper alternative exists: call the Soroswap **router** directly for single-venue swaps, where
the adapter knows the path and resolves one pair, giving up multi-venue routing. ADR-024 records
the choice.

**Worth noting for its own sake:** the aggregator verifies its output by a balance delta on `to`
across the call and ignores what the underlying protocols report. That is the same discipline as
ADR-007, arrived at independently.

### 12.3 Corrections to `## UNVERIFIED`

Removed as resolved:

- *Whether Blend's flash-loan fee is non-zero, and how it is charged.* — It is `&0`; cost is
  borrow interest. §12.1.

Still open, and now more precisely stated:

- Soroswap Aggregator **deployed contract IDs**, testnet and mainnet. The interface is fully
  resolved; only the addresses are missing, and they are a deployment input rather than a code
  input.

  **This gap was papered over rather than carried.** `deploy/testnet.env.example` shipped
  `FORT_SOROSWAP_ROUTER=CBCFTQSP…RRAM5A6GD` with the comment "read from the deployed contract" —
  that is the Aquarius testnet router from §6.3, and it answers `contract_name = "AMMRouter"`.
  Likewise `FORT_SEP56_VAULT=CBMVK2JK…CXDFZDWHN` is a DeFindex vault, an id that predates ADR-021
  and was never re-read after the adapter changed target. Both reached a live deployment.
  A missing address in this list is not the same as an address that is present and wrong: the
  first is visible, the second passes every check. ADR-040, and `scripts/check_venues.sh`.
- A **SEP-56 vault** address, testnet and mainnet. §11.2 resolved the interface; no deployed
  instance of it has ever been read.
- Sushi's router address. Not investigated in this round.

---

## 13. Soroban prohibits contract re-entry — the flash-loan pattern does not port (2026-08-09)

Found while building `blend-flashloan-adapter`. The adapter called
`pool.flash_loan(...)`, the pool called back into `exec_op` on the same adapter, and the host
refused:

```text
Error(Context, InvalidAction)
data: "Contract re-entry is not allowed"
```

Confirmed in `soroban-env-host-27.0.1/src/host/frame.rs:951`:

```rust
// But any non-immediate-reentry in SelfAllowed mode,
// or any reentry at all in Prohibited mode, are errors.
(ContractReentryMode::SelfAllowed, Some(_))
| (ContractReentryMode::Prohibited, Some(_)) => {
    return Err(self.err(ScErrorType::Context, ScErrorCode::InvalidAction,
        "Contract re-entry is not allowed", ...));
}
```

Cross-contract calls run in `Prohibited` mode. **A contract already on the call stack cannot be
re-entered at all** — not even by a callback it deliberately arranged.

### Why this matters more than it first looks

The EVM flash-loan idiom is one contract that both *initiates* the loan and *receives* the
callback. Every ERC-3156 integration, and the EVM FORTRESS leverage executor, is built that way.
On Soroban it cannot exist: `A → pool.flash_loan → A.exec_op` is a re-entry of `A`.

Blend's own interface assumes the split — `FlashLoan { contract, asset, amount }` names the
callback contract as a *parameter* rather than defaulting to the caller. Read on its own that
looks like flexibility. It is a requirement.

### What this does not change

Phase 7's two entry conditions both still hold, and neither is affected:

- flash loans exist on Stellar in a usable form — Blend v2, §6.1 and §12.1;
- a contract can act on a user's lending position with the user's authorization —
  `submit(from = user, spender = contract, to = user)`.

The constraint is on *topology*, not capability. A flash loan is still reachable; it needs two
contracts instead of one.

### The fork this opens

Whoever initiates cannot be whoever receives. That leaves three shapes, and choosing between them
is a Phase 7 design decision rather than a detail:

1. **Executor initiates, adapter receives.** `leverage-executor` calls `pool.flash_loan` naming
   `blend-flashloan-adapter` as the callback contract. Consistent with the existing architecture —
   executors compose, adapters integrate — but the adapter stops being a `FortAdapter` for this
   action, because `execute()` can no longer initiate anything. It becomes a callback endpoint
   with guards, reached through a different interface.
2. **Adapter initiates, a separate receiver contract receives.** Keeps `FortAdapter` intact and
   adds an eighth deployed contract whose only job is to hold the borrowed funds and pass the
   guards. The commitment then has to be shared across two contracts, which is state the guard
   design currently keeps local.
3. **No flash loans; iterative leverage instead.** Phase 7's entry condition already describes
   this fallback: a supply/borrow loop bounded by the resource budget. Blend's
   `max_positions = 6` caps it at six legs, which bounds the achievable leverage ratio and leaves
   a partially built position exposed to liquidation if the transaction is not atomic across all
   six — it is, within one transaction, so the risk is bounded to price movement rather than
   partial construction.

**Chosen: option 2** (2026-08-09, ADR-026). `blend-flashloan-adapter` keeps its `FortAdapter`
shape and initiates; a new `blend-flash-receiver` receives. The guard design in Phase 7 task 1 —
caller check plus transient commitment — survives, and the commitment lives in the receiver,
pushed there by the initiator before the loan opens.

### Two further consequences, found while building against them

**The commitment cannot be pulled, only pushed.** The receiver cannot read the initiator's
storage, because reading another contract's storage means calling it and the initiator is on the
stack. So the initiator arms the receiver *before* `pool.flash_loan`, and `exec_op` consumes the
plan on entry. That is stronger than the derived hash below, not weaker: the plan is held locally
and every callback argument is checked against it.

**The pool is on the call stack for the whole callback.** `pool.submit` from inside `exec_op`
re-enters the *pool* and fails identically. Every lending leg must ride in the `requests` vector
passed to `flash_loan`; only non-pool work can happen in the callback. This is why `flash_loan`
takes a `requests` vector at all.

**And the netting rule decides which asset each shape flashes.**
`handle_transfer_with_allowance(e, &actions, from, from)` nets once, per token, *after* the
callback (§12.1). An open flashes the debt asset and never repays it — `validate_submit` is a
health check, so the borrow simply becomes the position's debt. A close flashes the
**collateral** asset, because a close that flashed the debt asset would need the withdrawn
collateral converted before the settlement that produces it. Flashing the collateral makes the
collateral leg net to zero: withdraw `C`, repay the flash `C`, nothing moves, no allowance
needed.

### One more thing the same read settles

`exec_op(caller, token, amount, fee)` comes from `moderc3156` and **has no field for a nonce**.
Whatever shape is chosen, the callback cannot carry an opaque commitment; it has to be *derived*
from the arguments it does carry — `sha256(domain ‖ from ‖ asset ‖ amount)` — and compared against
what the initiator stored. That is a weaker guard than an unforgeable nonce and should be recorded
as such rather than described as equivalent to the EVM design.
