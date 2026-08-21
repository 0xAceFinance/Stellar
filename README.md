# FORTRESS — Stellar / Soroban

Stateless deposit router and strategy execution engine for stablecoin yield, on Stellar.

A user splits one deposit across many DeFi protocols in a single transaction. Every
output — vault shares, LP tokens, debt positions — lands directly with the user. No
protocol contract custodies funds across transactions, with exactly one deliberate
exception: the cross-chain router, which must hold escrow while a bridge is in flight.

Port of FORTRESS on Base (Solidity/Foundry). The Base build is the *product* reference,
not the code reference: Soroban's authorization, storage and resource models differ
enough that a literal translation would be unsafe. Every divergence is recorded in
[`DECISIONS.md`](DECISIONS.md) — 37 ADRs — with its rationale.

---

## Status

**Fifteen contracts, built and tested. Live on testnet. Not externally audited.**

| | |
|---|---|
| Contracts | 15 deployable WASM artifacts, all built; largest is 46% of the network size cap |
| Tests | `cargo test --workspace` → **642 passed, 0 failed, 8 ignored**. The ignored ones are the tier-9 journeys, which now run against the live deployment: `./scripts/e2e.sh` → **6 passed, 0 failed** |
| Lints | `cargo fmt --all -- --check` and `cargo clippy --all-targets --workspace -- -D warnings` both clean |
| Internal audit | Phase 10, two passes: **0 Critical, 1 High, 1 Medium, 2 Low, 1 Info**. High and Medium fixed with regression tests that fail on the old code. Zero unresolved Critical or High — see [`audit/findings/`](audit/findings/) |
| Deployment | **Testnet, partial** — 6 contracts live, verifying **19/19** against their manifest, with the one venue integration it has checked by interface. Contract ids below. Nothing on mainnet, and every script refuses it |
| Venue risk | One venue integration is proven end to end: Aquarius, whose router answers every entry point `aqua-lp-adapter` calls. Everything else is unwired — no Soroswap, SEP-56, Blend or Allbridge address is known — and five venue behaviours are still `ASSUMED` rather than executed against ([`docs/venue-assumptions.md`](docs/venue-assumptions.md)) |

Deploying found three defects no local tier could reach: a malformed contract spec that made every
entry point uninvocable (ADR-038), a deployment invariant nothing could read (ADR-039), and two
venue ids that were entirely different protocols from their labels (ADR-040). A fourth came from the
property tier: an entry whose share of the net rounded to zero was dispatched anyway and reverted in
the adapter (ADR-042). All are fixed, and
each now has a guard that fails before an artifact ships or a deployment is trusted — `build.sh`
gates on the spec, `verify_deployment.sh` reads every owner, and `check_venues.sh` asks each venue
whether it can answer the adapter pointed at it.

Do not use this with real funds.

---

## Quickstart

Requires the toolchain pinned in [`rust-toolchain.toml`](rust-toolchain.toml)
(Rust 1.96.0, target `wasm32v1-none`) and Stellar CLI 27.1.0. `rustup` installs the
toolchain automatically on first `cargo` invocation in this directory.

```bash
cargo fmt --all -- --check                              # formatting
cargo clippy --all-targets --workspace -- -D warnings   # lints, zero tolerance
cargo test --workspace                                  # 642 tests, in-process host
./scripts/build.sh                                      # WASM + size budget + spec gate
```

`build.sh` exits non-zero if any artifact exceeds `contract_max_size_bytes`
(131,072 bytes, measured — see [`RESEARCH.md`](RESEARCH.md) §2), and again if any artifact's
contract spec references a type nothing defines. Both are CI gates, not reports. The second one
exists because a malformed spec deploys perfectly and is uninvocable on every entry point —
ADR-038, found on testnet with four contracts already paid for.

Network-touching work, in order. Every one of these refuses `FORT_NETWORK=mainnet`:

```bash
cp deploy/testnet.env.example deploy/testnet.env   # fill in accounts and venue ids
./scripts/deploy.sh --dry-run                      # print the whole plan, touch nothing
./scripts/deploy.sh                                # deploy, initialize, wire, write manifest
./scripts/verify_deployment.sh                     # read every value back off-chain, read-only;
                                                   # runs check_venues.sh as its last step
./scripts/check_venues.sh                          # can each venue answer its adapter? (ADR-040)
./scripts/e2e.sh                                   # the tier-9 journeys against the deployment
```

A venue with no contract id in the env file is **skipped loudly** and recorded as skipped
in the manifest. Blend has no recorded testnet pool and Allbridge has no recorded testnet
bridge, so the expected first testnet deployment is a partial one.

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
                        │   fort-interfaces          │
                        │   one FortAdapter trait    │
                        │   execute(action, token,   │
                        │     amount, beneficiary,   │
                        │     min_out, params)       │
                        └─────────────┬──────────────┘
                                      │
   ┌──────────┬──────────┬────────────┼────────────┬──────────┬──────────┐
   ▼          ▼          ▼            ▼            ▼          ▼          ▼
┌────────┐┌───────┐┌────────┐┌──────────┐┌───────────┐┌────────┐┌────────┐┌────────┐
│soroswap││ sushi ││ blend  ││  blend   ││   blend   ││ sep56  ││ aqua   ││ bridge │
│        ││  v3   ││ supply ││ strategy ││ flashloan ││ vault  ││  lp    ││        │
│  [A]   ││  [A]  ││  [A]   ││   [A]    ││    [A]    ││  [A]   ││  [B]   ││  [B]   │
└───┬────┘└───┬───┘└───┬────┘└────┬─────┘└─────┬─────┘└───┬────┘└───┬────┘└───┬────┘
    ▼         ▼        ▼          ▼            ▼          ▼         ▼         ▼
 Soroswap  Sushi v3 Blend v2   Blend v2     Blend v2   SEP-56    Aquarius Allbridge
  router    pool      pool       pool     flash_loan   vault      router     Core
          (via                                                  [pair-keyed
         factory)                                                allowlist,
                                                                  ADR-014]

           ┌──────────────────────────────────────────────┐
           │ leverage-executor · exit-executor            │
           │ one-shot leveraged open / deleverage,        │
           │ built on blend-flashloan-adapter             │
           └──────────────────────────────────────────────┘

 [A] DirectReceiver — backend takes a receiver param; output goes straight to user
 [B] ActorOnly      — no receiver param; adapter acts, then sweeps to beneficiary
```

Two authorization classes and nothing else. Which class a backend falls into is a
property of *its* signature, not a preference — and getting it wrong is how a ported
EVM design leaks funds. [`docs/auth-model.md`](docs/auth-model.md) has the tree for
every user-facing entry point, each asserted structurally in `tests/auth/` with
authorization mocking **off**.

---

## Flows

### Deposit — split one amount across N protocols

```text
fort_vault.deposit(user, [e1, e2, e3], deadline)     ← the only user signature
   │
   ├─ usdc.transfer(user → vault, total)             ← inside the signed tree
   ├─ usdc.transfer(vault → fee_recipient, fee)      ← vault's own authority
   │
   ├─ e1 ─▶ adapter_1.execute(beneficiary = user) ─▶ backend ─▶ output to USER
   ├─ e2 ─▶ adapter_2.execute(beneficiary = user) ─▶ backend ─▶ output to USER
   └─ e3 ─▶ adapter_3.execute(beneficiary = user) ─▶ backend ─▶ output to USER
   │
   └─ assert_zero_balances(vault)                    ← I1, at runtime, every call
```

Each entry names `min_out` and an `output_kind`. A **token** output is verified by the
beneficiary's balance delta; a **position** output — a Blend supply credits internal
accounting, no bToken exists — is verified by the adapter's own position measurement
(ADR-023). `withdraw` and `rebalance` are the same shape in reverse.

### Swap and split — arrive holding something else

```text
fort_swap_router.swap_and_split(user, token_in, amount, swap, entries[bps], deadline)
   │
   ├─ token_in.transfer(user → router, amount)
   ├─ swap leg  ─▶ swap adapter ─▶ venue          ─▶ measured proceeds P
   ├─ fee off P
   └─ split (P − fee) by basis points, each leg straight to the user
```

The total is not known until the swap returns, so entries carry **proportions**, not
amounts. Remainder goes to the last entry, so the parts sum exactly (I12).

### Multi-step strategy — ordered legs, one transaction

```text
fort_strategy_executor.execute_strategy(user, seed_token, amount, steps[], extra_sweep, deadline)
   │
   ├─ step 1  ─▶ adapter ─▶ output stays with the EXECUTOR   (funds step 2)
   ├─ step 2  ─▶ adapter ─▶ output stays with the EXECUTOR
   ├─ step 3  ─▶ adapter ─▶ output_to = User  ─▶ lands with the USER
   └─ sweep every touched token back to the user; assert zero
```

A step never names a figure the previous step was *supposed* to produce — amounts are
read live (`StepAmount`), so a venue that under-delivers shrinks the next leg instead of
reverting on an arithmetic assumption. Either every step succeeds or the transaction
reverts (I3).

### Leverage — one signature, one leveraged position

```text
leverage-executor.open(user, params, …)
   │
   └─ blend-flashloan-adapter ─┬─▶ blend-flash-receiver.arm(plan)
                               └─▶ pool.flash_loan(from = user, contract = receiver)
                                        └─▶ receiver.exec_op()
                                                 └─ converts E + F ─▶ collateral, to USER
```

Soroban runs cross-contract calls with re-entry **prohibited**, so the contract that
initiates a flash loan cannot be the one that receives the callback. That is why
`blend-flash-receiver` exists as a fifteenth contract rather than a function
(ADR-026). `exit-executor.close` is the mirror image: flash the collateral, repay the
debt, net the settlement per token, once.

### Cross-chain — the one place funds wait

```text
outbound   user ─▶ deposit(sender, token, amount, dest_chain, recipient, receive_token)
                      └─ escrowed HERE, status Pending — the bridge is not called yet
           keeper ─▶ bridge_deposit(id, params)   ─▶ bridge-adapter ─▶ Allbridge
           on failure ─▶ fail_deposit(id) ─▶ refund_deposit(id) ─▶ back to the sender

inbound    user ─▶ request_withdraw(user, token, amount)
           keeper ─▶ begin_fulfill(id) ─▶ fulfill_withdraw(id, amount)
           user ─▶ claim_withdraw(id)   ← the recorded user, checked by identity AND signature
```

The sender names the destination; the keeper names only the route (ADR-036, and the
High finding NM-101 that produced it). Escrow is credited with the amount that
*arrived*, not the amount requested (NM-102). Escrowed user funds are never rescuable
— that is arithmetic in the contract, not a policy in a runbook.

---

## Contracts

Sizes are from `./scripts/build.sh`, optimized, against a 131,072-byte cap.

| Contract | Role | Class | Error range | Bytes | % cap |
|---|---|---|---|---|---|
| `fort-vault` | split deposit / withdraw / rebalance | — | 100–199 | 61,880 | 47% |
| `fort-swap-router` | swap → BPS split | — | 200–299 | 53,242 | 40% |
| `fort-strategy-executor` | ordered multi-step engine | — | 300–399 | 49,863 | 38% |
| `fort-cross-chain-router` | escrow → bridge → claim | — | 400–499 | 51,772 | 39% |
| `leverage-executor` | one-shot leveraged open | — | 500–549 | 32,367 | 24% |
| `exit-executor` | one-shot deleverage | — | 550–599 | 33,411 | 25% |
| `soroswap-adapter` | Soroswap router swaps | B | 600–699 | 35,268 | 26% |
| `sushi-adapter` | Sushi v3 swaps via factory (ADR-022) | A | 600–699 | 36,040 | 27% |
| `blend-supply-adapter` | Blend supply / withdraw | A | 600–699 | 34,448 | 26% |
| `blend-strategy-adapter` | Blend collateral / borrow / repay | A | 600–699 | 36,132 | 27% |
| `blend-flashloan-adapter` | Blend flash loan, initiating half | A | 600–699 | 36,536 | 27% |
| `blend-flash-receiver` | the callback half (ADR-026) | — | 770–779 | 35,222 | 26% |
| `sep56-vault-adapter` | any SEP-56 vault (ADR-021) | A | 600–699 | 33,767 | 25% |
| `aqua-lp-adapter` | Aquarius LP + rewards | B | 600–699 | 37,730 | 28% |
| `bridge-adapter` | Allbridge Core | B | 600–699 | 35,770 | 26% |

Error codes are a public interface: each crate owns a block and never allocates outside
it, so an integrator matching `Error(Contract, #N)` can rely on N. Shared codes 1–99 come
from `fort-common`; every adapter but `blend-flash-receiver` returns the one shared
`AdapterError` (600–699) rather than a per-adapter enum. See
`crates/fort-common/src/error.rs` for the full allocation table.

Actions each adapter declares through `caps()`:

| Adapter | Actions |
|---|---|
| `soroswap-adapter`, `sushi-adapter` | `Swap` |
| `blend-supply-adapter`, `sep56-vault-adapter` | `Supply`, `Withdraw` |
| `blend-strategy-adapter` | `SupplyCollateral`, `WithdrawCollateral`, `Borrow`, `Repay` |
| `blend-flashloan-adapter` | `FlashLoan` |
| `aqua-lp-adapter` | `AddLiquidity`, `RemoveLiquidity`, `ClaimRewards` |
| `bridge-adapter` | `Bridge` |

### Deployed — testnet, partial

From `deploy/testnet.manifest.json`, the only place contract ids live.

| Role | Address |
|---|---|
| owner, and initial fee recipient | `GDYNO26UF3CKKGOYCAQCLDOFJ4ANDGELO4UD6LS2CKWP6LRDKU5WKHJT` |
| keeper — cross-chain router only | `GCUJTNOAUMO4I4CISRYJA2FSMPRFHZP3MAHGMUM7S3ZNCHZ22QL5H424` |
| base asset, testnet USDC | `CBIELTK6YBZJU5UP2WWQEUCYKLPU6AUNZ2BQ4WWFEIE3USCIHMXQDAMA` |

#### FORTRESS contracts

| Contract | Testnet id | Code sha256 |
|---|---|---|
| `fort-vault` | `CBOBG4NQQXQK7M6XRA3MRK4ZMHDPZFUX5SICQ5TSPNIAMAMKVWPY4PN5` | `ff533e25…` |
| `fort-swap-router` | `CBMQR5IKJP5VV7GBTN6KZACASNIVMH7DFG66HYJPYFWPIATZNFE42TQF` | `e0178956…` |
| `fort-strategy-executor` | `CAPGYERTOZNN2SMM54R55TAKOJXQZXJ7OXIBJSP6PARYZUWOXJC74NJA` | `392e8660…` |
| `fort-cross-chain-router` | `CCF5S4GAML4LKTBPLMYBU63FN7ZOAPMLBDBKHH2VNW5URBR3EF6L5VXH` | `f9963e60…` |
| aqua-lp adapter, for the executor | `CDRBN6VIZ7RCVLO5CEFKVW7KUYCBJYUV2XX6T6H4JE4IQE3MJL34VDFL` | `885a0dc4…` |
| bridge adapter, **no bridge allowlisted** | `CAU3EVHYP655URRVCDXVNDC6KDB7V6WBNCFLMM5BZMYVVPHKP3EAD7CE` | `bb0b8150…` |

**Not deployed:** `leverage-executor` and `exit-executor` (need a Blend pool id), and any soroswap or
sep56 adapter — the ids that used to fill those slots were the wrong contracts, so the legs are
skipped rather than wired to something that cannot answer them (ADR-040). One adapter instance per
(caller, venue) pair, because `init_caller` binds an adapter to exactly one caller.

#### The one venue this deployment can actually use

`aqua-lp-adapter` on the strategy executor, registry key `aqua`, bound to the **Aquarius AMM
router** and allowlisting one constant-product XLM/USDC pool by pair and index (ADR-014). Nothing
else is wired: no Soroswap, SEP-56, Blend or Allbridge address is known. Full addresses for every
protocol below, under [Protocol addresses](#protocol-addresses).

The Aquarius leg is on the executor and nowhere else: `fort-vault` dispatches only `Action::Supply`
and `Action::Withdraw`, so an LP adapter behind a vault entry could never be reached. The executor
names its action per `Step`, which is what `AddLiquidity` / `RemoveLiquidity` / `ClaimRewards` need.

#### How this deployment was verified

Three independent checks, none of which trusts the deploy script's own variables:

- **`./scripts/verify_deployment.sh` — 19 passed, 0 failed**: owner, keeper, base asset, pause
  state, the adapter's bound caller and owner, its router, its pool allowlist, and the registry
  key's resolution. The cross-chain router is checked by the identity its escrow state machine
  rests on — `balance == escrowed + pending`, with `rescuable` zero — rather than by "escrow is
  empty", which is true of a fresh deployment and nothing else (ADR-041).
- **`./scripts/check_venues.sh` — passes.** Every allowlisted address is asked for its spec and must
  answer the entry points its adapter's `#[contractclient]` trait declares, with matching arity.
  This is the check that caught two venues being entirely different protocols (ADR-040).
- **Code identity.** Each deployed contract's Wasm was fetched back with `stellar contract fetch`
  and its sha256 compared to the local artifact. All nine match byte for byte — the short hashes
  in the table above. The two sep56 instances share one hash, as do the two soroswap instances,
  which is what one adapter deployed twice should look like.
- **Direct reads.** `fort-vault` answers `owner` and `fee_recipient` with the deploying key,
  `base_asset` with testnet USDC, `fee_bps` `0`, `is_paused` `false`. Its registry is empty: this
  deployment has no vault-reachable venue, and that is the honest state rather than a wired one
  that cannot answer.
- **The tier-9 suite** — `./scripts/e2e.sh` → **6 passed, 0 failed**, with the four venue journeys
  skipping loudly for the venues this deployment does not have.

Ownership still sits with the deploying key — handing it over is a separate, deliberate step
(`docs/operations.md`). Nothing on mainnet.

---

## Protocol addresses

Every third-party address this repository references, with what it actually is. Testnet entries were
introspected on the chain today; mainnet entries are as recorded in `RESEARCH.md` and were **not**
re-read, because no mainnet RPC is configured here (`stellar network ls` shows mainnet as
"Bring Your Own"). `docs/mainnet-deployment.md` requires every mainnet id to be re-read with
`stellar contract info interface` **on the day** — ADR-040 is what happens when it is not.

**Assets** — Stellar Asset Contracts, 7 decimals. Ids derived with `stellar contract id asset`,
not scraped (`RESEARCH.md` §5). Testnet issuer `GBBD47IF6LWK7P7MDEVSCWR7DPUWV3NY3DTQEVFL4NAT4AQH3ZLLFLA5`,
mainnet issuer `GA5ZSEJYB37JRC5AVCIA5MOP4RHTM335X2KGX3IHOJAPP5RE34K4KZVN`.

| Asset | Network | Address |
|---|---|---|
| USDC — the base asset | testnet | `CBIELTK6YBZJU5UP2WWQEUCYKLPU6AUNZ2BQ4WWFEIE3USCIHMXQDAMA` |
| USDC | mainnet | `CCW67TSZV3SSS2HXMBQ5JFGCKJNXKZM7UQUWUZPUTHXSTZLEO7SJMI75` |
| XLM (native) | testnet | `CDLZFC3SYJYDZT7K67VZ75HPJVIEUVNIXF47ZG2FB2RMQQVU2HHGCYSC` |
| XLM (native) | mainnet | `CAS3J7GYLGXMF6TDJBBYYSE3HQ6BBSMLNUQ34T6TZMYMW2EVH34XOWMA` |
| EURC | mainnet | `CDTKPWPLOURQA2SGTKTUQOWRCBZEORB4BWBOMJ3D3ZTQQSGE5F6JBQLV` |

**Aquarius AMM** — the one venue FORTRESS is wired to. `RESEARCH.md` §6.3; the testnet router
answers `contract_name = "AMMRouter"`, version 220.

| What | Network | Address |
|---|---|---|
| Router — **allowlisted by `aqua-lp-adapter`** | testnet | `CBCFTQSPDBAIZ6R6PJQKSQWKNKWH2QIV3I4J72SHWBIK3ADRRAM5A6GD` |
| Router | mainnet | `CBQDHNBFBZYE4MKPWBSJOPIYLW4SFSXAXUTSXJN76GNKYVYPCKWC6QUK` |
| XLM/USDC pool, constant product — **the allowlisted pool**, index `b2e02fcf…aab7f0` | testnet | `CCGFVAHVN4XGY2SKWNCLBMIJ6EPT3FELLMIBQMVTC2DNVX3HPBA23OMU` |
| XLM/USDC pool, constant product, index `9ac7a9cd…4d718e` | testnet | `CAYBMZYJCOMMOHOGOGBK7ANIKF3JPZAL4D7SWAPVPHC4WBMOUT5DJN5B` |
| XLM/USDC pool, index `37b955f3…429bdf` | testnet | `CDVB6O3WX24AAZ77SQRN52ABU4ECB66N36FG5BFVPTV54DPG3V6MOTOD` |
| LP share token of pool `37b955f3…` — a full SEP-41 token | testnet | `CDWAT4LPPYH3K7BJMBDRIYUBMRXDSR5AP6NWUHOV4KJOIJY5AB2OL3ZJ` |

The allowlist key is the **token pair plus the pool index**, never the index alone: `pool_index` is a
configuration hash that reappears under other pairs (ADR-014). All three pools above are live and
hold liquidity — `fortress-user` was funded by swapping 100 XLM for 71.59 USDC through
`9ac7a9cd…`.

**Blend Capital v2** — lending, borrowing and the flash-loan path. Not deployed here: no testnet
pool id has ever been recorded, so both flash executors and every Blend leg are skipped.

| What | Network | Address |
|---|---|---|
| Pool, confirmed v2 (`RESEARCH.md` §10.1) | mainnet | `CAJJZSGMMM3PD7N33TAPHGBUGTB43OC73HVIK2L2G6BNGGGYOSSYBXBD` |
| Pool | testnet | **none recorded** |

**Soroswap** — `soroswap-adapter` targets it and **no address for it has ever existed in this
repository**. `RESEARCH.md` §12.2 resolved the interface; §12.3 lists the deployed ids as still
unverified. The id that used to sit in `FORT_SOROSWAP_ROUTER` was the Aquarius router above
(ADR-040).

**DeFindex** — multi-asset vaults. Reference only: ADR-021 retargeted the adapter at the SEP-56
*interface*, and a DeFindex vault does not implement it (`deposit(amounts_desired, amounts_min,
from, invest)`, no `redeem`, no `query_asset`). `RESEARCH.md` §9.

| What | Mainnet | Testnet |
|---|---|---|
| Factory | `CDKFHFJIET3A73A2YN4KV7NSV32S6YGQMUFH3DNJXLBWL4SKEGVRNFKI` | `CDSCWE4GLNBYYTES2OCYDFQA2LLY4RBIAX6ZI32VSUXD7GO6HRPO4A32` |
| USDC vault — *the id ADR-040 removed from the env template* | — (strategies only) | `CBMVK2JK6NTOT2O4HNQAIQFJY232BHKGLIMXDVQVHIIZKDACXDFZDWHN` |
| XLM vault | — | `CCLV4H7WTLJQ7ATLHBBQV2WW3OINF3FOY5XZ7VPHZO7NH3D2ZS4GFSF6` |
| USDC Blend strategy | `CDB2WMKQQNVZMEBY7Q7GZ5C7E7IAFSNMZ7GGVD6WKTCEWK7XOIAVZSAP` | `CALLOM5I7XLQPPOPQMYAHUWW4N7O3JKT42KQ4ASEEVBXDJQNJOALFSUY` |
| XLM Blend strategy | `CDPWNUW7UMCSVO36VAJSQHQECISPJLCVPDASKHRC5SEROAAZDUQ5DG2Z` | `CDVLOSPJPQOTB6ZCWO5VSGTOLGMKTXSFWYTUP572GTPNOWX4F76X3HPM` |

**Upshift** — the SEP-56 vaults `sep56-vault-adapter` was written for (OpenZeppelin `FungibleVault`,
curated by Gami Labs). Mainnet only; no testnet instance is known, which is why the sep56 leg is
unwired. `RESEARCH.md` §11.2.

| Vault | Network | Address |
|---|---|---|
| earnUSDC | mainnet | `CCL3WITWFFXIHV2I52ECV5DPIEOFSTU3PBPR53ILPLF2IP5KHECXRUTY` |
| earnXLM | mainnet | `CC6TRAPQD3NK7THUKWPV5SL2JHKQGNXZVB6S6MVYFSLRWAKEFUWZKZ7J` |

**Sushi Stellar** — a real Uniswap v3 port, reachable only through its factory, which is why it needs
its own adapter (ADR-022). `RESEARCH.md` §11.1. Whether it pulls tokens with `transfer` or
`transfer_from` is the highest-value unexecuted assumption in the repository.

| What | Network | Address |
|---|---|---|
| Factory | mainnet | `CD3KRKGDRVWPXVB3VXLUMQKMX6XZ6Q2H334IVZD4XXNAMKSRVQL5GLYF` |
| USDC/XLM pool, fee tier 500 | mainnet | `CDNHCFJ6LGPV4OWZL2SAQPFQHAUFFVMWGBZFVPA5Z5HTL4A6RWEZYNM4` |
| USDC/XLM pool, fee tier 3000 | mainnet | `CCR2CH4GQVCZHG7CHFVMNANCK45CU5DVKXZIIITDZQAU3CEJZ7RQH2MQ` |

**Allbridge Core** — the cross-chain venue. The deployed router allowlists nothing, so
`bridge_deposit` fails at the allowlist by design. `RESEARCH.md` §6.4.

| What | Network | Address |
|---|---|---|
| Bridge | mainnet | `CBQ6GW7QCFFE252QEVENUNG45KYHHBRO4IZIWFJOXEFANHPQUXX5NFWV` |
| Bridge | testnet | **none recorded** |

**Reflector** — SEP-40 price feeds. Not called by any adapter today; recorded because the threat
model and any future oracle-priced health check depend on them. `RESEARCH.md` §6.6.

| Feed | Mainnet | Testnet |
|---|---|---|
| Stellar DEX | `CALI2BYU2JE6WVRUFYTS6MSBNEHGJ35P4AVCZYF3B6QOE3QKOB2PLE6M` | `CAVLP5DH2GJPZMVO7IJY4CVOD5MWEFTJFVPD2YY2FQXOQHRGHK4D6HLP` |
| External CEX & DEX | `CAFJZQWSED6YAWZU3GWRTOCNPPCGBN32L7QV43XX5LZLFTK6JLN34DLN` | `CCYOZJCOPG34LLQQ7N24YXBM7LL62R7ONMZ3G6WZAAYPB5OYKOMJRN63` |
| Fiat exchange rates | `CBKGPWGKSKZF52CFHMTRR23TBWTPMRDIYZ4O2P5VS65BMHYH4DXMCJZC` | `CCSSOHTBL3LEWUCBBEB5NJFC2OKFRC74OWEIJIZLRJBGAAU4VMU5NV4W` |

---

## Layout

```text
contracts/                    15 deployable contracts (table above)
  adapters/                   one per backend surface, split by function — ADR-001
crates/
  fort-common/                ownership, pause, timelock, upgrade, allowlist,
                              TTL, checked math, sweep, events, error ranges
  fort-interfaces/            the one adapter trait
  fort-testkit/               venue mocks, auth-tree assertions, fixtures,
                              hostile_adapter and hostile_token
tests/
  integration/                cross-contract flows and full user journeys
  auth/                       every entry point under real authorization
  storage/                    TTL policy conformance and archival cost
  property/                   generated input, proptest, with shrinking
  invariant/                  LCG sweeps, mutation harness, stateful runs, escrow FSM
  adversarial/                written from the attacker's seat
  budget/                     per-step and per-entry-point cost, against committed ceilings
  e2e/                        the same journeys against a live testnet — all #[ignore]
scripts/                      build · check_spec · deploy · verify_deployment · check_venues · e2e
deploy/                       env template; the manifest lands here
audit/                        checklist, threat model, invariants I1–I12, findings
docs/                         architecture, auth model, budget, ops, venue assumptions
```

**No FORTRESS contract is ever mocked** — every leg of every test, unit tier included,
runs through a real adapter, and only the outside venue is a stand-in. Three findings
came from replacing a stand-in adapter with the real thing (ADR-023, ADR-024, ADR-028);
all three were invisible while both sides of the call were fakes. See
[`tests/README.md`](tests/README.md).

---

## Documents

| File | What it holds |
|---|---|
| [`RESEARCH.md`](RESEARCH.md) | Verified ground truth. Every backend interface, every contract ID, every network limit — each with a source. `## UNVERIFIED` lists what is not yet confirmed |
| [`DECISIONS.md`](DECISIONS.md) | ADR log, 42 entries. Every divergence from the EVM design, and every defect found by deploying or by the property tier (ADR-038 to ADR-042) |
| [`docs/auth-model.md`](docs/auth-model.md) | The auth tree per entry point — what the user signs and what they do not. Every claim maps to a test in `tests/auth/` |
| [`docs/architecture.md`](docs/architecture.md) | Component map, the two authorization classes, storage and TTL |
| [`docs/resource-budget.md`](docs/resource-budget.md) | Measured cost per step and per entry point, with the ceilings the suite enforces |
| [`docs/venue-assumptions.md`](docs/venue-assumptions.md) | Every belief each adapter encodes about a contract we do not control, graded READ / INFERRED / ASSUMED / EXECUTED |
| [`deploy/testnet.manifest.json`](deploy/) | What is live, what was skipped and why. Written by `deploy.sh`, read by both verifiers; earlier runs are archived beside it |
| [`docs/operations.md`](docs/operations.md) | Runbooks: deploy, upgrade, pause, key rotation, rescue, incident response |
| [`docs/mainnet-deployment.md`](docs/mainnet-deployment.md) | The mainnet procedure as a written standard. Preconditions are not met; every script refuses mainnet |
| [`docs/testnet-e2e.md`](docs/testnet-e2e.md) | The tier-9 suite, its environment, and how to run it. Executed — 6 passed, with what each journey proved and what it skipped |
| [`docs/testnet-e2e/`](docs/testnet-e2e/) | Transcripts of the runs themselves: every command, its output, and what the step proved |
| [`audit/`](audit/) | Soroban-specific checklist, threat model, invariants I1–I12 with their tests and their gaps, findings passes 1 and 2 |

---

## Verified integrations

Every interface below was read from source or introspected from the deployed contract.
None was written from memory. Full signatures in `RESEARCH.md` §6; addresses under
[Protocol addresses](#protocol-addresses).

"Viable" is a verdict on the **interface**. A separate column tracks whether an address for it
exists, because ADR-040 is what happens when the two get conflated.

| Backend | Role | Interface | Address |
|---|---|---|---|
| Aquarius AMM | LP and rewards | viable | **testnet + mainnet, testnet wired and checked** |
| Blend Capital v2 | lend, borrow, **flash loan** | viable | mainnet only — no testnet pool recorded |
| Sushi v3 | swap, reached via factory — unreachable through Soroswap's closed `Protocol` enum (ADR-022) | viable | mainnet factory and two pools |
| Allbridge Core | cross-chain | viable | mainnet only |
| Reflector | SEP-40 price feeds | viable | both networks; called by nothing yet |
| SEP-56 vaults | share-issuing vaults, by interface rather than by protocol (ADR-021) | viable | Upshift on mainnet only — **no testnet instance** |
| Soroswap Aggregator | swap across Soroswap / Phoenix / Aqua / Comet | viable | **none, on either network** (§12.3) |
| DeFindex | multi-asset vaults | not SEP-56 — different `deposit`, no `redeem` | both networks, reference only |
| Sidereal / Spield | PT/YT fixed yield | deferred — unaudited or testnet-only | — |

---

## Security posture

Not audited externally. Not deployed. Do not use.

Standing rules enforced across the codebase:

- No `unwrap`, `expect`, panicking indexing, or unchecked arithmetic in contract code
- `overflow-checks = true` in the release profile
- Every state change emits an event
- Every external call producing a **token** verified by balance delta, never by the callee's
  return value. A venue that produces a **position** instead — Blend supply credits internal
  accounting, no bToken exists — declares that with `ValueKind`, and the adapter measures the
  position itself. ADR-023 records what that trades away and what holds the leg up instead
- Every token-touching entry point ends by asserting zero residual balance
- Every external integration allowlisted by **address and entry point**
- Every storage write extends the appropriate TTL, and every read path too (ADR-031)
- Two-step ownership; upgrades pass through a timelock
- Escrowed user funds are not rescuable by anyone, including the owner
- Pause never blocks refunds or claims — freezing a user's own committed funds is what a
  pause exists to prevent, not to cause

CI gates on `fmt`, `clippy -D warnings`, the full test suite, the WASM size budget,
`cargo audit` and `cargo deny`. CoinFabrik Scout runs non-blocking until its behaviour
on soroban-sdk 27 is triaged.

### Known gaps, stated rather than glossed

- **No venue journey has been executed, and two of the wired venues are the wrong contracts**
  (ADR-040). The tier-9 suite passes 6/6 on testnet, but the only journeys that touch a venue are
  the four that skip for want of a Blend pool. What is proven live is the cross-chain router's
  escrow, failure and refund-delay path — the one contract that needs no venue at all.
  Five venue behaviours still sit at `ASSUMED`; the highest-value single item is whether Sushi
  pulls tokens with `transfer` or `transfer_from`, because the adapter's authorization is the
  wrong kind if that reading is wrong
- **No Soroswap or SEP-56 address is known.** `RESEARCH.md` §12.3 has never recorded one; the ids
  that shipped in the env template were Aquarius and DeFindex respectively
- **No Blend and no bridge on testnet.** Both flash executors are undeployed and untested against
  anything real, and the cross-chain router cannot complete an outbound bridge
- `MAX_STEPS` is extrapolated from constant per-leg deltas; nothing has executed at the cap
- A position output's floor rests on the adapter's self-report — a named trust boundary
  that nothing local can close
- No line-coverage figure: neither `cargo-llvm-cov` nor `cargo-tarpaulin` is installed
  here. Mutation evidence is the hand-rolled harness in `tests/invariant/tests/mutants.rs`,
  not `cargo mutants`
- No migration hook exists, so "storage version is checked on upgrade" is untested
- Two contracts (`leverage-executor`, `exit-executor`) are deliberately not upgradeable,
  and that is now documented rather than implicit (NM-104)

## License

Apache-2.0
