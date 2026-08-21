# Authorization model

The most important document in this repository. Soroban has no `msg.sender`; every
authority is explicit, and what a user signs is a *tree*, not a call. Getting that tree
wrong is how a ported EVM design leaks funds.

Status: covers every deployed contract. Every tree in this document is asserted with
authorization mocking **off** in `tests/auth/` — see §10 for the map from claim to test.

---

## 1. The three rules everything else follows from

**Authorization is by address, declared by the callee.** A contract calls
`address.require_auth()`. There is nothing to inspect at the caller side; the callee
names whose permission it needs.

**A contract's own authorization is automatic for its direct invocations.** Verified
against the Stellar docs, quoted in `RESEARCH.md` §4:

> "We consider that since the contract makes a call, then it must be authorizing it
> (otherwise, it shouldn't have made that call). Hence all the `require_auth` calls made
> on behalf of the **direct** invoker contract `Address` are considered to be authorized"

Only the *direct* invoker. In `vault → adapter → pool`, the pool can auto-authorize the
**adapter**, never the **vault**.

**One `require_auth` per address per frame.** A second call for the same address in the
same invocation frame fails with `Error(Auth, ExistingValue)`. Each contract entry point
therefore authorizes a given address exactly once. See `DECISIONS.md` ADR-017.

---

## 2. `fort-vault` — deposit

What a user signs for a three-entry deposit:

```text
SIGNED BY USER  ─────────────────────────────────────────────────────────
└─ fort_vault.deposit(user, [e1, e2, e3], deadline)
   │
   ├─ usdc.transfer(user → vault, total)          ← in the signed tree
   │
   ├─ usdc.transfer(vault → fee_recipient, fee)   ← vault's own authority
   │
   ├─ e1: usdc.transfer(vault → adapter_1, part1) ← vault's own authority
   │      adapter_1.execute(caller = vault, beneficiary = user, …)
   │      └─ backend call, adapter is direct invoker → auto-authorized
   │
   ├─ e2: … same shape
   └─ e3: … same shape
```

Exactly **one** authorization comes from the user: the root `deposit`, which carries the
`usdc.transfer(user → vault)` leg beneath it. Everything after that transfer is the vault
spending its own balance, which needs no signature because the vault is the direct
invoker of each call.

Two properties fall out of that shape, and both are asserted:

- **A third party cannot deposit for a user.** The `user` argument is *authorized*, not
  merely read. An attacker signing the same call with their own address does not satisfy
  `user.require_auth()`.
  → `test::auth::a_third_party_cannot_deposit_for_a_user`
- **The transfer cannot be omitted.** Signing the root without the transfer
  sub-invocation fails. The vault cannot move user funds on its own authority.
  → `test::auth::deposit_fails_when_the_transfer_sub_invocation_is_not_authorized`

The recorded tree is asserted structurally, so this diagram cannot drift from the code
without a test failing:
→ `test::auth::the_recorded_auth_tree_has_the_documented_shape`

### What the user is *not* signing

- No standing allowance. There is no `approve`; the transfer is scoped to this
  transaction, this amount, this recipient.
- No authority over the adapter's backend call. That leg is authorized by the adapter as
  direct invoker, and is bounded by whatever the adapter's own code permits.
- Nothing that survives the transaction.

---

## 3. `fort-vault` — withdraw

The tree has **two shapes**, chosen by `WithdrawEntry.input_kind` (ADR-023).

**`ValueKind::Token`** — a transferable position token: vault shares, LP tokens.

```text
SIGNED BY USER  ─────────────────────────────────────────────────────────
└─ fort_vault.withdraw(user, [w1, w2], deadline)
   │
   ├─ w1: position_token.transfer(user → adapter_1, amount)  ← in the signed tree
   │      adapter_1.execute(caller = vault, beneficiary = user, …)
   │
   └─ w2: … same shape
```

The position token goes from the user **straight to the adapter**. It never passes
through the vault, so there is nothing for the vault to strand and no window in which it
holds a user's position.

→ `test::auth::withdraw_requires_the_user_to_authorize_the_position_transfer`

**`ValueKind::Position`** — venue-internal accounting, such as a Blend supply. There is no
position token in existence, so **the vault transfers nothing**:

```text
SIGNED BY USER  ─────────────────────────────────────────────────────────
└─ fort_vault.withdraw(user, [w1], deadline)
   │
   └─ w1: adapter_1.execute(caller = vault, beneficiary = user, …)
          └─ pool.submit(from = user, spender = adapter_1, to = user, [WITHDRAW])
             └─ user's authorization is what permits the pool to debit the position
```

The user still signs for the value leaving them — it is `from = user` inside `submit`
rather than a token transfer. What changed is that there is no transfer to sign. Routing
this shape as a token input would move `token_in` (the *denomination asset* — the user's
spendable balance) to the adapter having redeemed nothing.

→ `test::blend::a_withdraw_redeems_a_blend_position_without_moving_a_token_in`
→ `test::blend::describing_that_withdraw_as_a_token_input_fails`

---

## 4. `fort-vault` — rebalance

The one place the vault is deliberately the beneficiary of a leg.

```text
SIGNED BY USER  ─────────────────────────────────────────────────────────
└─ fort_vault.rebalance(user, [r1], deadline)
   │
   ├─ position_token.transfer(user → adapter_from, amount)   ← in the signed tree
   │
   ├─ adapter_from.execute(caller = vault, beneficiary = VAULT, …)
   │     ▲ proceeds land in the vault, not with the user
   │
   ├─ usdc.transfer(vault → adapter_to, intermediate)
   └─ adapter_to.execute(caller = vault, beneficiary = user, …)
```

The redeem leg pays the vault because its proceeds immediately fund the deposit leg.
Routing them via the user would require a second signature inside the same transaction,
which the user cannot provide.

The vault holds the intermediate amount for the span of one loop iteration and no longer.
The zero-balance assertion at the end of `rebalance` is what proves it, and it runs
whatever path the call took.

---

## 5. Admin authorization

Every admin entry point authorizes the **owner**, and exactly once — ADR-017.

| Entry point | Who authorizes | Where the `require_auth` happens |
|---|---|---|
| `register_protocol`, `remove_protocol`, `set_protocol_enabled` | owner | `auth_owner` in the vault |
| `set_fee_recipient`, `execute_fee_change`, `rescue` | owner | `auth_owner` in the vault |
| `queue_fee_change`, `cancel_fee_change` | owner | inside `fort_common::timelock` |
| `pause`, `unpause` | owner | inside `fort_common::pause` |
| `propose_owner`, `cancel_proposal` | current owner | inside `fort_common::ownership` |
| `accept_owner` | **pending** owner | inside `fort_common::ownership` |
| `queue_upgrade`, `execute_upgrade` | owner | inside `fort_common::upgrade` |

`accept_owner` is the odd one and deliberately so: the incoming owner must prove it can
sign before it holds anything. The current owner cannot accept on its behalf.
→ `test::auth::the_current_owner_cannot_accept_its_own_proposal`

Negative coverage:
→ `test::auth::a_non_owner_cannot_register_a_protocol`
→ `test::auth::a_non_owner_cannot_pause`

---

## 6. The standing risk

An upgrade admin can replace the vault's code. The timelock does not remove that power —
it bounds it, by guaranteeing observers a window in which to exit.

| | |
|---|---|
| Minimum delay | 12 hours (`timelock::MIN_DELAY_SECONDS`) |
| Maximum configurable delay | 7 days |
| Execution window | 48 hours, after which the queued upgrade expires |
| Pending actions at once | **one**, shared between the fee and upgrade paths |

That last row is a deliberate constraint, not an oversight: anyone watching this contract
has exactly one pending action to track, and "what is currently queued?" has an
unambiguous answer.
→ `test::access::fee_and_upgrade_share_the_single_pending_slot`

The fee action hash is domain-separated (`fort-vault:set_fee_bps:`) so a queued upgrade
can never be consumed through the fee path or the reverse.
→ `test::access::a_queued_upgrade_cannot_be_consumed_as_a_fee_change`

What an upgrade **cannot** do retroactively: accelerate an action already queued.
`ready_at` and `expires_at` are stamped at queue time, so lowering the delay afterwards
does not move an existing deadline.
→ `fort_common::test::timelock::changing_the_delay_does_not_accelerate_a_queued_action`

---

## 7. `leverage-executor` / `exit-executor` — the flash-loan surface

The port prompt calls standing user authorization for the lending protocol "the
highest-risk surface in the whole system" and asks for exactly what is granted, for how
long, what an upgrade could do with it, and how the timelock bounds that.

The answer is shorter than expected, because **nothing standing is granted at all.**

### What the user signs

One transaction. Inside it, four authorizations:

| # | Authorization | Granted to | Why it cannot be avoided |
|---|---|---|---|
| 1 | `open` / `close` on the executor | the executor | The entry point itself. |
| 2 | `transfer(user → executor, equity)` | the token | Open only. The equity has to move. |
| 3 | `approve(user → pool, amount, expiry)` | the token | Settlement pulls with `transfer_from` (RESEARCH.md §12.1). `authorize_as_current_contract` does not substitute for allowance state (ADR-025). |
| 4 | `from.require_auth()` inside `flash_loan` | the pool | `from` owns the resulting position, so the pool authorizes it (ADR-004). |
| 5 | `approve(user → pool, 0, 0)` | the token | Clearing an allowance is itself an allowance change, so the user signs it too. A wallet rendering this tree shows **two** approvals, and the second is the one that closes the grant. |

The recorded tree is therefore five nodes — root, grant, equity, flash loan, clearing
grant — and each of the four beneath the root is load-bearing: removing any one of them
makes the call fail rather than silently opening a smaller position.
→ `fort_auth::leverage` (`opening_needs_the_approve_and_the_equity_transfer`,
`opening_fails_when_the_allowance_is_unsigned`,
`opening_fails_when_the_equity_transfer_is_unsigned`,
`opening_fails_when_the_flash_loan_is_unsigned`,
`the_allowance_names_the_pool_and_the_callers_own_bound`)

Nothing here is a "standing authorization for the lending protocol" in the EVM sense.
There is no `setAuthorization(adapter, true)` equivalent, because Blend does not have one
on this path — it has an allowance, which is per-amount and per-transaction.

### How long the allowance lives

**It does not outlive the call.** It is granted immediately before the flash loan, and
cleared and asserted zero immediately after, in the same transaction:

```rust
collateral.approve(&user, &pool, &min_collateral, &env.ledger().sequence());
// …flash loan…
collateral.approve(&user, &pool, &0, &0);
if collateral.allowance(&user, &pool) != 0 { return Err(AllowanceNotCleared) }
```

The explicit clear is not redundant with `expiration_ledger`. An expiry is a *ledger*, and
a ledger holds many transactions — an allowance expiring at the current ledger is still
live for every other transaction in it. Clearing it closes a window a shorter expiry
cannot.
→ `leverage_executor::test::the_settlement_allowance_does_not_survive_the_call`
→ `exit_executor::test::the_debt_allowance_does_not_survive_the_call`

**How much.** Never a caller's figure. An open approves `min_collateral`, the same number
the request list supplies. A close approves the debt **read from the pool**, so an exit
cannot be made to approve more than the position owes.

**Which assets.** An open approves the collateral asset only. A close approves the debt
asset only — the collateral leg nets to zero inside the settlement (withdraw `C`, repay
the flash `C`), so no allowance for it is ever needed.
→ `exit_executor::test::the_collateral_leg_nets_to_zero_so_the_user_never_holds_it`

### What the callback can do with the money

`blend-flash-receiver` holds the flashed asset for the length of one `exec_op`. It can do
exactly one thing with it: the conversion the plan named, delivering to `plan.from`. It
passes two guards first.

| Guard | Mechanism | What it stops |
|---|---|---|
| Caller is the pool | `plan.pool.require_auth()` — auto-satisfied **only** for the direct invoker (RESEARCH.md §4) | Anyone calling `exec_op` directly |
| Arguments match the plan | field-by-field against a plan armed before the loan opened, consumed on entry | A callback for an operation nobody arranged |

`exec_op` carries no nonce, so the guard could not have travelled inside the callback.
It is pushed into the receiver beforehand instead — see ADR-026. The plan is deleted
before any external call, so it is single-use whether or not the re-entry ban holds.

### What an upgrade could do with it

Less than in the EVM design, and the reason is structural rather than procedural.

An upgraded receiver could redirect a conversion. What it could **not** do is reach a
user's funds outside a transaction that user signed, because there is no allowance and no
authorization sitting on-chain between transactions. Every one of the four grants above
exists only inside the call that created it. An attacker who owns the upgrade key still
has to wait for a user to sign something.

The timelock bounds the rest, on the same terms as §6: minimum 12 hours, one pending
action at a time, a 48-hour execution window, and `ready_at` stamped at queue time so
lowering the delay afterwards cannot accelerate anything already queued.

### The residual risk, stated plainly

1. **Position ownership.** `from` is the user, so the collateral and debt are the user's.
   A compromised executor cannot pool them — it would have to name itself `from`, and then
   the position would not be the user's to begin with (ADR-004, and the reason
   `fort-strategy-executor` rejects a `Position` output aimed anywhere but the user).
2. **Liquidation.** A leveraged position is exposed to price movement from the moment it
   opens. Nothing in this system removes that, and no test can.
3. **The conversion floor is the collateral supplied.** The request list is built before
   the callback runs, so an open supplies `min_out` and leaves any surplus with the user.
   A caller who sets `min_out` carelessly gets a smaller position, never a lost one.
   → `leverage_executor::test::conversion_surplus_stays_with_the_user`

---

## 8. `fort-cross-chain-router` — the keeper, and the escrow it cannot touch

The only contract that holds user funds across transactions, so it is the only one where "who may
move this?" is a question about balances rather than about a single call.

### Three roles, and what each can do

| Role | Can | Cannot |
|---|---|---|
| **User** | `deposit`, `request_withdraw`, `cancel_withdraw` (before a lock), `claim_withdraw`, `refund_deposit` | Move anyone else's record; claim to an address other than the recorded one |
| **Keeper** | `bridge_deposit`, `fail_deposit`, `begin_fulfill`, `fulfill_withdraw` | Take funds out to itself; cancel a user's request; refund early |
| **Owner** | Everything the keeper can, plus `set_keeper`, `pause`, `rescue`, upgrade | Rescue anything a user owns — bounded by arithmetic, not policy |

The owner override on keeper powers is deliberate: a lost keeper key would otherwise freeze every
in-flight request permanently.

### What the keeper cannot reach

`rescue` is bounded by `balance − escrowed[token] − pending_withdraw[token]`, computed in one place
(`storage::unspoken_for`). Escrowed deposits and committed withdrawals are out of reach by
subtraction rather than by a rule someone has to remember.
→ `rescue_cannot_take_escrowed_funds` · `rescue_cannot_take_a_committed_withdrawal`
→ `the_two_accumulators_do_not_reach_into_each_other`

`fulfill_withdraw` pulls from the **keeper's own balance**. A keeper cannot mark a withdrawal
fulfilled using money already sitting in the router — that would be paying one user out of another's
escrow.

### What a claim requires

`record.user.require_auth()` — the *recorded* address, not whoever called. The identity check and
the signature check are the same check, so a claim always pays the person the record names.

### Pause does not trap users

Pause stops new deposits and new withdrawal requests. It does **not** stop a claim or a refund.
Freezing a user's own committed funds is the failure mode a pause is supposed to prevent.
→ `a_paused_router_accepts_nothing_new_but_still_lets_users_out` · `a_paused_router_still_refunds`

### The exposure that cannot be closed

USDC on Stellar has `clawback_enabled: false` and `auth_revocable: true` (RESEARCH.md §5). Clawback
is off, so the issuer cannot take escrowed funds. **Freeze is on.** A frozen trustline — the
router's or a user's — makes transfers fail, and this contract holds balances across transactions,
so a freeze during the escrow window strands funds until it lifts. For the eight adapters, which
hold nothing between transactions, this is bounded to a single failed call. Here it is not. Nothing
in the contract can prevent it; it is recorded rather than papered over.

---

## 9. `fort-swap-router` and `fort-strategy-executor`

Both ask for less than a reader might expect, for the same reason: the swap leg acts as
the **adapter**, not as the user (ADR-024, because Soroswap's `to` is the payer as well as
the recipient). So the DEX never appears in a user's tree, and the allowlist — not the
user's judgement — is what bounds which router can be reached.

```text
swap_and_split                        execute_strategy (three steps)
──────────────────────────            ─────────────────────────────────
user ── swap_and_split                user ── execute_strategy
         └── transfer(input)                   ├── transfer(seed)
                                               └── submit(pool)      ← only if a leg
                                                                       opens a position
```

**One signature covers the whole plan.** A three-step strategy is not three
authorizations: the seed leaves once, and the only other thing the user is asked for is
the venue call on a position leg, because that position will be theirs. A strategy of any
length can therefore reach no further than the user's own funds and the user's own
position — which is what makes signing a plan, rather than a sequence, acceptable.
→ `fort_auth::swap_router`, `fort_auth::executor`

---

## 10. Where each claim in this document is proven

Everything above is asserted with authorization **mocking turned off**, in
`tests/auth/` (Phase 9, tier 3). Each entry point gets up to four tests: the tree it
requires, the failure when any one signature under the root is withheld, the refusal when
a third party signs instead, and — for admin and keeper paths — the refusal of every
address but the right one.

| Surface | File | Tests |
|---|---|---|
| vault deposit / withdraw / rebalance | `tests/auth/tests/vault.rs` | 12 |
| swap router | `tests/auth/tests/swap_router.rs` | 4 |
| strategy executor | `tests/auth/tests/executor.rs` | 5 |
| cross-chain router (user, keeper, owner, recorded party) | `tests/auth/tests/cross_chain.rs` | 10 |
| leverage / exit executors, incl. the allowance | `tests/auth/tests/leverage.rs` | 8 |
| admin and role gating, all four contracts | `tests/auth/tests/admin.rs` | 7 |
| adapter caller binding | `tests/auth/tests/adapters.rs` | 6 |

## 11. Still to document

- The auth tree of a deposit that mixes a share venue and a position venue in one call —
  the two sub-trees are known individually and their composition is exercised in
  `tests/integration`, but not written down here.
