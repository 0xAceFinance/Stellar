#!/usr/bin/env bash
#
# Verify a FORTRESS deployment against its manifest. **Read-only.**
#
# Usage:
#   ./scripts/verify_deployment.sh
#   FORT_MANIFEST=deploy/other.manifest.json ./scripts/verify_deployment.sh
#
# Exit 0 only if every check passes. Any mismatch is printed with what was
# expected and what the chain actually says, and the exit code is non-zero.
#
# ---------------------------------------------------------------------------
# WHY THIS IS NOT PART OF deploy.sh
#
# A deployment script that verifies its own work proves only that it did what it
# thinks it did. This reads the manifest as a *claim* and checks it against the
# chain independently — every value comes from a contract call, never from a
# variable the deploy script set. Run it from a different machine and it still
# works; that is the point.
#
# Every call is simulated (`--is-view` where the entry point is a view), so this
# costs nothing and changes nothing.

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

MANIFEST="${FORT_MANIFEST:-deploy/testnet.manifest.json}"
ENV_FILE="${FORT_ENV:-deploy/testnet.env}"

PASS=0
FAIL=0

ok()   { printf '  \033[32mok\033[0m    %s\n' "$*"; PASS=$((PASS + 1)); }
bad()  { printf '  \033[31mFAIL\033[0m  %s\n' "$*"; FAIL=$((FAIL + 1)); }
say()  { printf '\n\033[1m%s\033[0m\n' "$*"; }
skip() { printf '  \033[33mskip\033[0m  %s\n' "$*"; }

[[ -f "$MANIFEST" ]] || { echo "no manifest at $MANIFEST — run ./scripts/deploy.sh first" >&2; exit 2; }
command -v stellar >/dev/null || { echo "the \`stellar\` CLI is not on PATH" >&2; exit 2; }
command -v jq >/dev/null || { echo "jq is not on PATH" >&2; exit 2; }

if [[ -f "$ENV_FILE" ]]; then
  set -a; # shellcheck disable=SC1090
  source "$ENV_FILE"; set +a
fi

NETWORK=$(jq -r '.network' "$MANIFEST")
SOURCE="${FORT_SOURCE:?FORT_SOURCE must be set (an identity to simulate reads from)}"
OWNER=$(jq -r '.owner' "$MANIFEST")
KEEPER=$(jq -r '.keeper' "$MANIFEST")
BASE=$(jq -r '.base_asset' "$MANIFEST")

# One read. Returns the contract's answer with quotes stripped, so a string
# result compares equal to a plain id.
read_call() {
  local id="$1"; shift
  stellar contract invoke --id "$id" --network "$NETWORK" --source "$SOURCE" -- "$@" 2>/dev/null \
    | tr -d '"' | tr -d '\r' | head -1
}

# expect <label> <expected> <actual>
expect() {
  local label="$1" want="$2" got="$3"
  if [[ "$want" == "$got" ]]; then
    ok "$label"
  else
    bad "$label
        expected: $want
        got:      $got"
  fi
}

say "FORTRESS deployment verification — $NETWORK"
printf '  manifest : %s\n' "$MANIFEST"
printf '  owner    : %s\n' "$OWNER"
printf '  keeper   : %s\n' "$KEEPER"

# ------------------------------------------------------------- core contracts

say "Core contracts answer, and answer with the manifest's values"

for name in fort-vault fort-swap-router fort-strategy-executor fort-cross-chain-router; do
  id=$(jq -r ".contracts[\"$name\"]" "$MANIFEST")
  if [[ -z "$id" || "$id" == "null" ]]; then
    skip "$name not in the manifest"
    continue
  fi
  expect "$name owner" "$OWNER" "$(read_call "$id" owner)"
  expect "$name is not paused" "false" "$(read_call "$id" is_paused)"
done

# The base asset is the one thing a wrong value makes catastrophic and silent:
# a vault initialized against the wrong token routes real deposits into it.
for name in fort-vault fort-swap-router; do
  id=$(jq -r ".contracts[\"$name\"]" "$MANIFEST")
  [[ -z "$id" || "$id" == "null" ]] && continue
  expect "$name base asset" "$BASE" "$(read_call "$id" base_asset)"
  expect "$name fee is zero at launch" "0" "$(read_call "$id" fee_bps)"
done

CCR=$(jq -r '.contracts["fort-cross-chain-router"]' "$MANIFEST")
if [[ -n "$CCR" && "$CCR" != "null" ]]; then
  expect "cross-chain router keeper" "$KEEPER" "$(read_call "$CCR" keeper)"
  # "Both accumulators are zero" is true of a fresh deployment and of nothing
  # else: one tier-9 journey escrows a deposit and leaves it awaiting its refund
  # window, and the verifier then called a used deployment a broken one.
  #
  # The claim that holds at every moment is the accounting identity the escrow
  # state machine is built on — the router's balance is exactly what it owes:
  #
  #     balance == escrowed + pending_withdraw
  #
  # Anything above that sum is unaccounted value, which is the condition
  # `rescuable` reports and which must stay zero. Anything below it means the
  # router cannot pay what it has promised.
  ESCROWED=$(read_call "$CCR" escrowed --token "$BASE")
  PENDING=$(read_call "$CCR" pending_withdraw_balance --token "$BASE")
  HELD=$(read_call "$BASE" balance --id "$CCR")
  expect "cross-chain router holds exactly what it owes (escrowed $ESCROWED + pending $PENDING)" \
    "$HELD" "$(( ESCROWED + PENDING ))"
  expect "nothing is rescuable" "0" "$(read_call "$CCR" rescuable --token "$BASE")"
  if [[ "$ESCROWED" != "0" || "$PENDING" != "0" ]]; then
    printf '  \033[33m·\033[0m     the router is holding user funds: escrowed %s, pending %s.\n' \
      "$ESCROWED" "$PENDING"
    printf '        Expected after a tier-9 run; not expected on a fresh deployment.\n'
  fi
fi

for name in leverage-executor exit-executor; do
  id=$(jq -r ".contracts[\"$name\"]" "$MANIFEST")
  if [[ -z "$id" || "$id" == "null" ]]; then
    skip "$name not deployed (needs a Blend pool)"
    continue
  fi
  expect "$name owner" "$OWNER" "$(read_call "$id" owner)"
  expect "$name is not paused" "false" "$(read_call "$id" is_paused)"
done

# ------------------------------------------------------------------ adapters

say "Every adapter is bound to the contract it serves"
#
# The check the deploy script's header is about. An adapter bound to the wrong
# caller passes every other check here and fails on the first user call with
# `UnauthorizedCaller`, so this is read from the adapter itself rather than
# inferred from the order things were deployed in.

caller_id_for() {
  case "$1" in
    vault)              jq -r '.contracts["fort-vault"]' "$MANIFEST" ;;
    swap-router)        jq -r '.contracts["fort-swap-router"]' "$MANIFEST" ;;
    executor)           jq -r '.contracts["fort-strategy-executor"]' "$MANIFEST" ;;
    cross-chain-router) jq -r '.contracts["fort-cross-chain-router"]' "$MANIFEST" ;;
    *) echo "" ;;
  esac
}

venue_getter_for() {
  case "$1" in
    soroswap)  echo routers ;;
    sep56)     echo vaults ;;
    blend)     echo pools ;;
    allbridge) echo bridges ;;
    *)         echo "" ;;
  esac
}

adapter_count=$(jq '.adapters | length' "$MANIFEST")
if [[ "$adapter_count" == "0" ]]; then
  skip "no adapters in the manifest — nothing is reachable"
fi

for i in $(seq 0 $((adapter_count - 1))); do
  venue=$(jq -r ".adapters[$i].venue" "$MANIFEST")
  caller_label=$(jq -r ".adapters[$i].caller" "$MANIFEST")
  aid=$(jq -r ".adapters[$i].id" "$MANIFEST")
  target=$(jq -r ".adapters[$i].target" "$MANIFEST")

  want_caller=$(caller_id_for "$caller_label")
  expect "$venue adapter for $caller_label is bound to it" "$want_caller" "$(read_call "$aid" caller)"
  expect "$venue adapter for $caller_label has the right owner" "$OWNER" "$(read_call "$aid" owner)"

  # Aquarius does not keep a list of venue addresses: the adapter stores one
  # router and an allowlist of *hashed pair+index keys* (ADR-014), so "is the
  # venue allowlisted" is two different questions here.
  if [[ "$venue" == "aqua" ]]; then
    expect "aqua adapter for $caller_label points at the router" "$target" "$(read_call "$aid" router)"
    pool_index=$(jq -r ".adapters[$i].pool_index // empty" "$MANIFEST")
    if [[ -n "$pool_index" && -n "${FORT_AQUA_TOKENS:-}" ]]; then
      allowed=$(read_call "$aid" pool_allowed --tokens "$FORT_AQUA_TOKENS" --pool_index "$pool_index")
      if [[ "$allowed" == *true* ]]; then
        ok "aqua adapter for $caller_label allowlists pool ${pool_index:0:8}… under the configured pair"
      else
        bad "aqua adapter for $caller_label does not allowlist pool $pool_index
        under the pair $FORT_AQUA_TOKENS
        got: $allowed"
      fi
    else
      skip "aqua pool allowlist not checked — no pool_index in the manifest or no FORT_AQUA_TOKENS"
    fi
    continue
  fi

  getter=$(venue_getter_for "$venue")
  if [[ -n "$getter" ]]; then
    allowed=$(read_call "$aid" "$getter")
    if [[ "$allowed" == *"$target"* ]]; then
      ok "$venue adapter for $caller_label allowlists $target"
    else
      bad "$venue adapter for $caller_label does not allowlist its venue
        expected to contain: $target
        got:                 $allowed"
    fi
  fi
done

# ------------------------------------------------------------------ registry

say "The registry points at the adapters the manifest names"
#
# `protocol(key)` returns a struct; the adapter address is matched by substring
# rather than parsed, so this does not depend on the CLI's struct formatting.

check_registry() {
  local contract_name="$1" key="$2" venue="$3" caller_label="$4"
  local contract adapter listed entry
  contract=$(jq -r ".contracts[\"$contract_name\"]" "$MANIFEST")
  adapter=$(jq -r ".adapters[] | select(.venue==\"$venue\" and .caller==\"$caller_label\") | .id" "$MANIFEST")
  [[ -z "$contract" || "$contract" == "null" || -z "$adapter" ]] && return 0

  listed=$(read_call "$contract" protocols)
  if [[ "$listed" != *"$key"* ]]; then
    bad "$contract_name registry is missing '$key'
        got: $listed"
    return 0
  fi
  entry=$(read_call "$contract" protocol --protocol "$key")
  if [[ "$entry" == *"$adapter"* ]]; then
    ok "$contract_name: '$key' resolves to $adapter"
  else
    bad "$contract_name: '$key' resolves to the wrong adapter
        expected to contain: $adapter
        got:                 $entry"
  fi
}

check_registry fort-vault              "${FORT_KEY_SEP56:-sep56}"       sep56    vault
check_registry fort-vault              "${FORT_KEY_BLEND:-blend}"       blend    vault
check_registry fort-swap-router        "${FORT_KEY_SOROSWAP:-soroswap}" soroswap swap-router
check_registry fort-swap-router        "${FORT_KEY_SEP56:-sep56}"       sep56    swap-router
check_registry fort-swap-router        "${FORT_KEY_BLEND:-blend}"       blend    swap-router
check_registry fort-strategy-executor  "${FORT_KEY_SOROSWAP:-soroswap}" soroswap executor
check_registry fort-strategy-executor  "${FORT_KEY_BLEND:-blend}"       blend    executor

# --------------------------------------------------------------- flash legs

say "Flash legs are wired both ways"

for leg in leverage exit; do
  receiver=$(jq -r ".flash[\"$leg\"].receiver" "$MANIFEST")
  adapter=$(jq -r ".flash[\"$leg\"].adapter" "$MANIFEST")
  swap=$(jq -r ".flash[\"$leg\"].swap" "$MANIFEST")
  if [[ -z "$receiver" || "$receiver" == "null" || "$receiver" == "" ]]; then
    skip "$leg flash leg not deployed"
    continue
  fi

  # The adapter must be the receiver's initiator, and the receiver must
  # allowlist both the pool and its swap adapter. A receiver that allowlists a
  # swap adapter it was not given is the shape of a redirected conversion.
  targets=$(read_call "$receiver" allowed_targets)
  [[ "$targets" == *"$swap"* ]] \
    && ok "$leg receiver allowlists its swap adapter" \
    || bad "$leg receiver does not allowlist $swap (got: $targets)"

  pool="${FORT_BLEND_POOL:-}"
  if [[ -n "$pool" ]]; then
    [[ "$targets" == *"$pool"* ]] \
      && ok "$leg receiver allowlists the pool" \
      || bad "$leg receiver does not allowlist the pool $pool"
    allowed_pools=$(read_call "$adapter" pools)
    [[ "$allowed_pools" == *"$pool"* ]] \
      && ok "$leg flash adapter allowlists the pool" \
      || bad "$leg flash adapter does not allowlist the pool (got: $allowed_pools)"
  fi

  exec_id=$(jq -r ".contracts[\"${leg/leverage/leverage-executor}\"]" "$MANIFEST")
  [[ "$leg" == "exit" ]] && exec_id=$(jq -r '.contracts["exit-executor"]' "$MANIFEST")
  expect "$leg executor points at its flash adapter" "$adapter" "$(read_call "$exec_id" adapter)"
  expect "$leg flash adapter is bound to its executor" "$exec_id" "$(read_call "$adapter" caller)"
  expect "$leg swap adapter is bound to the receiver" "$receiver" "$(read_call "$swap" caller)"
done

# ------------------------------------------------------------------ skipped

skipped_count=$(jq '.skipped | length' "$MANIFEST")
if [[ "$skipped_count" != "0" ]]; then
  say "Recorded as skipped at deployment time"
  jq -r '.skipped[]' "$MANIFEST" | while IFS= read -r line; do
    printf '  \033[33m·\033[0m     %s\n' "$line"
  done
  printf '\n  These are not failures. They are what this deployment does not have,\n'
  printf '  and the manifest is the record of it.\n'
fi

# ------------------------------------------------------------------ venues
#
# Everything above answers "is this deployment wired the way the manifest says".
# None of it can answer "is the thing at that address the venue we think it is",
# and both testnet venue ids turned out not to be — ADR-040. That question needs
# the venue's own spec, so it lives in its own script and runs here.

VENUE_STATUS=0
"$ROOT/scripts/check_venues.sh" || VENUE_STATUS=1

# ------------------------------------------------------------------ summary

say "Summary"
printf '  %s passed, %s failed\n' "$PASS" "$FAIL"

if [[ "$VENUE_STATUS" -ne 0 ]]; then
  printf '\n\033[31mAt least one allowlisted venue does not speak its adapter'"'"'s interface.\033[0m\n'
  printf 'The wiring is correct and the integration is not. See above, and ADR-040.\n'
  exit 1
fi

if [[ "$FAIL" -gt 0 ]]; then
  printf '\n\033[31mThe live deployment does not match its manifest.\033[0m\n'
  printf 'Do not run the e2e suite against it and do not hand ownership over\n'
  printf 'until every line above is resolved.\n'
  exit 1
fi

printf '\n\033[32mThe deployment matches its manifest.\033[0m\n'
printf 'Next: ./scripts/e2e.sh preflight, then ./scripts/e2e.sh\n'
