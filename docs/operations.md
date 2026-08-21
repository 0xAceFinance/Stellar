# Operations

Runbooks for a live FORTRESS deployment. Every command here is copy-pasteable
against a configured `stellar` CLI; every one that changes state names who must
sign it and what it emits.

Two rules that outrank everything below:

1. **Escrowed user funds are never rescuable.** Not by the owner, not in an
   emergency, not with a majority of keys. It is arithmetic in the contract, not
   a policy in this document — see *Rescue*.
2. **Pause does not stop refunds or claims.** Freezing a user's own committed
   funds is what a pause exists to prevent, not to cause. If you need users to
   stop *entering*, pause. If you think you need them to stop *leaving*, the
   answer is not pause; see *Incident response*.

---

## Roles

| Role | Holds | Used for | Rotation |
|---|---|---|---|
| **Owner** | one key (or a multisig account) | registry, pause, fee, upgrade, rescue, keeper rotation | two-step: propose then accept |
| **Keeper** | one hot key, signs continuously | cross-chain bridging and fulfilment | one owner call, immediate |
| **Deployer** | the key that ran `deploy.sh` | nothing after handover | — |

The owner can act in the keeper's place (ADR-027 D3) so that a lost keeper key
cannot freeze in-flight requests forever. The reverse is not true.

---

## Normal deployment

```sh
cp deploy/testnet.env.example deploy/testnet.env
$EDITOR deploy/testnet.env                 # identities, venue ids

./scripts/deploy.sh --dry-run              # read the whole plan first
./scripts/deploy.sh                        # build, deploy, initialize, wire
./scripts/verify_deployment.sh             # independent read-only check
./scripts/e2e.sh preflight                 # the suite's own configuration check
./scripts/e2e.sh                           # the journeys
```

Commit `deploy/testnet.manifest.json`, `deploy/testnet.env` and the transcripts
under `docs/testnet-e2e/` **together**. They are one record; a manifest without
its verification output is a claim.

A venue with no id is skipped loudly and recorded in the manifest's `skipped`
list. A partial deployment is legitimate. One that pretends to be complete is
not.

### Handing over ownership

The deploying key is the initial owner. Moving ownership to its final holder is
deliberate and two-step, so a typo in the address cannot lock the protocol out.

```sh
# 1. the current owner proposes
stellar contract invoke --id $FORT_VAULT --source $DEPLOYER --network $NET \
  -- propose_owner --new_owner $FINAL_OWNER

# 2. the proposed owner accepts — signed by the NEW key, not the old one
stellar contract invoke --id $FORT_VAULT --source $FINAL_OWNER --network $NET \
  -- accept_owner

# 3. confirm
stellar contract invoke --id $FORT_VAULT --network $NET --source $ANY -- owner
```

Repeat for every contract in the manifest, **including every adapter** — an
adapter's owner controls its venue allowlist, which is the one owner power that
is not timelocked (see *Incident response*, and `audit/THREAT-MODEL.md`).

Verify the full set afterwards:

```sh
./scripts/verify_deployment.sh   # owner checks cover core contracts and adapters
```

---

## Upgrade

Four contracts are upgradeable: `fort-vault`, `fort-swap-router`,
`fort-strategy-executor`, `fort-cross-chain-router`.

**`leverage-executor` and `exit-executor` are not, deliberately** (finding
NM-104). They are the only contracts that ask a user for a standing allowance,
and an upgradeable contract holding one is the shape of the EVM audit's open
HIGH. To change either: pause it, deploy a replacement, re-point clients. There
is no in-place path and there is not meant to be.

```sh
# 1. build and install the new WASM, note the hash
./scripts/build.sh
HASH=$(stellar contract install --wasm target/wasm32v1-none/release/fort_vault.wasm \
        --source $OWNER --network $NET)

# 2. queue. Emits ActionQueued with ready_at and expires_at.
stellar contract invoke --id $FORT_VAULT --source $OWNER --network $NET \
  -- queue_upgrade --wasm_hash $HASH

# 3. wait. Minimum 12 hours; the queued action expires 48 hours after it matures.
#    A queued upgrade that nobody executes is not left loaded indefinitely.

# 4. execute
stellar contract invoke --id $FORT_VAULT --source $OWNER --network $NET \
  -- execute_upgrade --wasm_hash $HASH

# 5. verify — the manifest is unchanged (same contract id), the code is not
stellar contract invoke --id $FORT_VAULT --network $NET --source $ANY -- version
./scripts/verify_deployment.sh
```

**Cancelling** a queued upgrade: `cancel_fee_change` clears the shared timelock
slot regardless of which action occupies it, and emits `ActionCancelled` with the
hash. Read the event to confirm you cancelled what you meant to.

**Storage layout.** `version()` exists on every upgradeable contract, but **no
migration hook exists yet** — no upgrade has changed a layout. The first one that
does needs a migration entry point written and tested before it is queued. That
gap is listed in `audit/INVARIANTS.md`.

---

## Emergency pause

Stops new user entry points on one contract. Refunds and claims keep working.

```sh
stellar contract invoke --id $CONTRACT --source $OWNER --network $NET -- pause
stellar contract invoke --id $CONTRACT --network $NET --source $ANY -- is_paused
```

Pause each contract separately — there is no global switch, on purpose: a single
switch invites pausing more than the incident requires. The usual order under
uncertainty is **the contract you suspect first, then its neighbours**:

| Suspicion | Pause |
|---|---|
| a venue is misbehaving | every contract with an adapter for it (vault, swap router, executor) |
| an adapter is misbehaving | disable the protocol key instead — `set_protocol_enabled --enabled false` — which is narrower and reversible without a re-registration |
| the cross-chain keeper | the cross-chain router; then rotate the keeper |
| a flash executor | that executor only; it holds nothing between transactions |

### Unpause

```sh
stellar contract invoke --id $CONTRACT --source $OWNER --network $NET -- unpause
```

Before unpausing, re-run `./scripts/verify_deployment.sh`. A pause is often
lifted after a change, and the change is what needs checking.

---

## Key rotation

### Keeper — immediate, one call

```sh
stellar contract invoke --id $FORT_CCR --source $OWNER --network $NET \
  -- set_keeper --next $NEW_KEEPER          # emits KeeperRotated
stellar contract invoke --id $FORT_CCR --network $NET --source $ANY -- keeper
```

The old keeper is powerless the moment this lands — including on requests it
already locked. A withdrawal stuck in `Fulfilling` because a rogue keeper took
the lock and stopped is settled by the new keeper calling `fulfill_withdraw`.
This is the tested remedy (`rotating_the_keeper_unblocks_a_locked_withdrawal`).

### Owner — two-step, per contract

As in *Handing over ownership*. Two steps is the point: the new key must prove it
exists before it holds anything.

**If the owner key is compromised**, rotation is a race you may lose — the
attacker holds the same powers you do, including proposing a new owner. Assume
you have lost the registry and the allowlists, and act on that: pause everything
you can, and treat every adapter as suspect. What the attacker cannot take is
user funds (every user entry point authorizes the user) or accounted escrow
(rescue is bounded by arithmetic). What they *can* do instantly is documented in
`audit/THREAT-MODEL.md`.

---

## Rescue

Recovers tokens that arrived somewhere they do not belong.

```sh
# always read first — this is the amount that is not somebody's
stellar contract invoke --id $FORT_CCR --network $NET --source $ANY \
  -- rescuable --token $TOKEN

stellar contract invoke --id $FORT_CCR --source $OWNER --network $NET \
  -- rescue --token $TOKEN --to $DESTINATION --amount $AMOUNT
```

**On the cross-chain router, rescue can never reach escrowed or committed
funds.** The bound is

```text
rescuable = balance − escrowed − pending_withdraw
```

computed in the contract, and `rescue` refuses anything above it with
`BalanceIsSpokenFor`. This is not a rule an operator follows; it is a rule the
contract enforces on the operator. A rescue attempt that fails this way is the
system working.

On every other contract, rescue exists for strays only: they hold nothing
between transactions (I1), so a non-zero balance is by definition something that
arrived by accident.

---

## Incident response

```text
                          Something is wrong
                                  │
                ┌─────────────────┴─────────────────┐
                │                                   │
        Funds are moving                    Funds are stuck
        that should not                             │
                │                     ┌─────────────┴─────────────┐
                │                     │                           │
     ┌──────────┴─────────┐    A user cannot           A request is
     │                    │    withdraw                stuck in a state
Which contract?      Unknown         │                        │
     │                    │          │                        │
     │              PAUSE ALL   Is the contract       Which state?
     │              user-facing  paused?                      │
     │              contracts         │              ┌────────┴────────┐
     ▼                    │      ┌────┴────┐         │                 │
Pause it, then       Then work   │         │    Fulfilling         Failed
disable the          inward     yes       no    (keeper took       (refund
suspect protocol         │       │         │     the lock)          clock)
key. Read the            │   Pause does    │         │                 │
events for the           │   not block     │    Rotate the        Wait out
last 100 ledgers.        │   claims or     │    keeper; the       REFUND_DELAY
                         │   refunds —     │    new one           (17,280
                         │   look again.   │    fulfils.          ledgers ≈ 24h),
                         │                 │                      then anyone
                         │            Check the venue.            may call
                         │            A venue that fails          refund_deposit.
                         │            fails the whole call
                         │            by design.
                         ▼
              Is the owner key compromised?
                   │              │
                  yes             no
                   │              │
          Assume registry    Fix, verify with
          and allowlists     verify_deployment.sh,
          are hostile.       unpause.
          User funds and
          escrow are still
          out of reach —
          THREAT-MODEL.md.
```

### First five minutes

1. **Read, do not act.** `./scripts/verify_deployment.sh` tells you whether the
   deployment still matches its manifest. A mismatch narrows the search
   enormously.
2. **Check the accumulators.** `escrowed`, `pending_withdraw_balance` and
   `rescuable` on the cross-chain router. `rescuable` should be zero or small; a
   large one means value arrived that nobody has claimed, and a negative one
   would mean the accounting has diverged from the balance.
3. **Pause narrowly.** One contract, or one protocol key. A global pause is a
   decision to stop everyone, and it is rarely the smallest correct action.
4. **Then act.**

### What is never the answer

- Rescuing escrowed funds "temporarily". The contract will refuse, and if it did
  not, the refusal is the only thing standing between an incident and a theft.
- Pausing to stop withdrawals. It does not, by design.
- Upgrading in a hurry. The timelock is 12 hours minimum and cannot be skipped;
  plan around it rather than discovering it mid-incident.

---

## The one owner power that is not timelocked

**Adapter allowlist additions.** An owner can allowlist a venue — including a
hostile one — in a single transaction with no delay. Since finding NM-101 that
cannot redirect a user's cross-chain destination, but an allowlisted "bridge"
that takes funds and delivers nothing is still reachable.

Treat allowlist changes as change-controlled:

- announce before, not after
- one venue per transaction, so the event log reads as a list of decisions
- re-run `./scripts/verify_deployment.sh` afterwards and commit the output

This is the largest un-bounded owner power remaining, it is named in
`audit/THREAT-MODEL.md`, and putting it behind the timelock is open work.
