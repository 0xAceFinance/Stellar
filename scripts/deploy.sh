#!/usr/bin/env bash
#
# Deploy FORTRESS to a Stellar test network, wire it, and write the manifest.
#
# Usage:
#   ./scripts/deploy.sh --dry-run     print the whole plan; touch nothing
#   ./scripts/deploy.sh               build, deploy, initialize, wire, record
#   ./scripts/deploy.sh --force       redeploy over an existing manifest
#
# Reads `deploy/testnet.env` (see `deploy/testnet.env.example`).
# Writes `deploy/testnet.manifest.json` and appends contract ids to that env
# file, which is what `verify_deployment.sh` and `e2e.sh` then read.
#
# ---------------------------------------------------------------------------
# WHY THIS IS ONE SCRIPT AND NOT A README
#
# The wiring is not a list of six deploys. Every adapter binds to exactly **one**
# caller at initialization (`fort_interfaces::base::init_caller`), so a venue
# reachable from three contracts needs three separate adapter instances — and
# getting that wrong produces a deployment that passes every read-only check and
# fails on the first user call with `UnauthorizedCaller`. A human following
# prose gets this wrong once. This script cannot.
#
# ---------------------------------------------------------------------------
# WHAT A PARTIAL DEPLOYMENT MEANS
#
# A venue with no contract id in the env file is **skipped loudly**. Blend has no
# recorded testnet pool and Allbridge has no recorded testnet bridge, so the
# expected first testnet deployment is a partial one: Soroswap and SEP-56 live,
# the flash executors absent, the cross-chain router deployed but unable to
# bridge. That is a legitimate state. Pretending otherwise is not, which is why
# every skip is printed, counted, and recorded in the manifest.

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

ENV_FILE="${FORT_ENV:-deploy/testnet.env}"
MANIFEST="${FORT_MANIFEST:-deploy/testnet.manifest.json}"
WASM_DIR="target/wasm32v1-none/release"

DRY_RUN=0
FORCE=0
for arg in "$@"; do
  case "$arg" in
    --dry-run) DRY_RUN=1 ;;
    --force)   FORCE=1 ;;
    *) echo "unknown argument: $arg" >&2; exit 2 ;;
  esac
done

# Scratch files, not shell arrays.
#
# Every helper that returns a contract id is called inside `$(...)`, which runs
# it in a **subshell** — so an array appended to in there is empty in the parent.
# That would have produced a manifest with no adapters and a summary claiming
# nothing was skipped, both of them wrong and neither of them noisy. Files
# survive the subshell.
STATE_DIR="$(mktemp -d)"
ROWS_FILE="$STATE_DIR/adapter-rows"
SKIPS_FILE="$STATE_DIR/skips"
SEQ_FILE="$STATE_DIR/seq"
: > "$ROWS_FILE"; : > "$SKIPS_FILE"; echo 0 > "$SEQ_FILE"
trap 'rm -rf "$STATE_DIR"' EXIT

# ------------------------------------------------------------------ plumbing

# All progress output goes to stderr. Deploy helpers return contract ids on
# stdout and are called inside `$(...)`, so a single line of progress on stdout
# would end up *inside a contract id* — which is the kind of bug that surfaces
# three steps later as an unreadable address.
say()  { printf '\n\033[1m%s\033[0m\n' "$*" >&2; }
note() { printf '  %s\n' "$*" >&2; }
skip() { printf '  \033[33mSKIP\033[0m  %s\n' "$*" >&2; printf '%s\n' "$*" >> "$SKIPS_FILE"; }
die()  { printf '\n\033[31mFAIL\033[0m  %s\n' "$*" >&2; exit 1; }

if [[ ! -f "$ENV_FILE" ]]; then
  die "$ENV_FILE does not exist. Start from deploy/testnet.env.example:
    cp deploy/testnet.env.example $ENV_FILE"
fi
set -a
# shellcheck disable=SC1090
source "$ENV_FILE"
set +a

: "${FORT_NETWORK:?FORT_NETWORK is not set}"
: "${FORT_SOURCE:?FORT_SOURCE is not set}"
: "${FORT_OWNER:?FORT_OWNER is not set}"
: "${FORT_KEEPER:?FORT_KEEPER is not set}"
: "${FORT_USDC:?FORT_USDC is not set}"

[[ "$FORT_NETWORK" == "mainnet" ]] && die "this script is for test networks only.
Mainnet deployment is a document — docs/mainnet-deployment.md — not a run."

command -v stellar >/dev/null || die "the \`stellar\` CLI is not on PATH."

if [[ -f "$MANIFEST" && $FORCE -eq 0 && $DRY_RUN -eq 0 ]]; then
  die "$MANIFEST already exists.
A second deployment over a live one is how two manifests start disagreeing.
Archive it first, or pass --force if you mean it."
fi

# Resolves an identity name to its G-address, so the manifest records addresses
# rather than local aliases somebody else's machine will not have.
address_of() {
  local addr
  if addr=$(stellar keys address "$1" 2>/dev/null); then
    echo "$addr"
    return 0
  fi
  # A dry run is for reading the plan before you have keys — refusing here would
  # make the one mode that needs nothing require everything.
  if [[ $DRY_RUN -eq 1 ]]; then
    echo "<unresolved:$1>"
    return 0
  fi
  die "no such identity: $1
Create and fund it:  stellar keys generate --network $FORT_NETWORK --fund $1"
}

run() {
  if [[ $DRY_RUN -eq 1 ]]; then
    printf '  \033[2m$ %s\033[0m\n' "$*" >&2
    local n
    n=$(( $(cat "$SEQ_FILE") + 1 ))
    echo "$n" > "$SEQ_FILE"
    echo "C_DRYRUN_$(printf '%02d' "$n")"
    return 0
  fi
  "$@"
}

# `stellar contract deploy`, returning the contract id.
deploy() {
  local wasm="$1"
  [[ $DRY_RUN -eq 1 ]] || [[ -f "$wasm" ]] || die "missing artifact: $wasm (run ./scripts/build.sh)"
  run stellar contract deploy \
    --wasm "$wasm" \
    --source "$FORT_SOURCE" \
    --network "$FORT_NETWORK"
}

# `stellar contract invoke`, for setup calls whose output is not needed.
call() {
  local id="$1"; shift
  run stellar contract invoke \
    --id "$id" \
    --source "$FORT_SOURCE" \
    --network "$FORT_NETWORK" \
    -- "$@" >/dev/null
}

# ------------------------------------------------------------------ preflight

say "FORTRESS deployment — $FORT_NETWORK"
note "source identity : $FORT_SOURCE"
OWNER_ADDR=$(address_of "$FORT_OWNER")
KEEPER_ADDR=$(address_of "$FORT_KEEPER")
note "owner           : $OWNER_ADDR"
note "keeper          : $KEEPER_ADDR"
note "base asset      : $FORT_USDC"
[[ $DRY_RUN -eq 1 ]] && note "MODE            : dry run — nothing will be sent"

say "Venues"
[[ -n "${FORT_SOROSWAP_ROUTER:-}" ]] && note "soroswap  : $FORT_SOROSWAP_ROUTER" \
  || skip "no FORT_SOROSWAP_ROUTER — every swap leg is unreachable"
[[ -n "${FORT_SEP56_VAULT:-}" ]] && note "sep56     : $FORT_SEP56_VAULT" \
  || skip "no FORT_SEP56_VAULT — the share-vault legs are unreachable"
[[ -n "${FORT_BLEND_POOL:-}" ]] && note "blend     : $FORT_BLEND_POOL" \
  || skip "no FORT_BLEND_POOL — both flash executors and every Blend leg are skipped"
[[ -n "${FORT_ALLBRIDGE:-}" ]] && note "allbridge : $FORT_ALLBRIDGE" \
  || skip "no FORT_ALLBRIDGE — the cross-chain router deploys but cannot bridge"
[[ -n "${FORT_AQUA_ROUTER:-}" ]] && note "aqua      : $FORT_AQUA_ROUTER" \
  || skip "no FORT_AQUA_ROUTER — the executor gets no liquidity leg"

# ------------------------------------------------------------------ build

say "Build"
if [[ $DRY_RUN -eq 1 ]]; then
  note "\$ ./scripts/build.sh"
else
  ./scripts/build.sh
fi

# ------------------------------------------------------------------ core

say "Core contracts"

VAULT=$(deploy "$WASM_DIR/fort_vault.wasm");                 note "fort-vault              $VAULT"
SWAP_ROUTER=$(deploy "$WASM_DIR/fort_swap_router.wasm");     note "fort-swap-router        $SWAP_ROUTER"
EXECUTOR=$(deploy "$WASM_DIR/fort_strategy_executor.wasm");  note "fort-strategy-executor  $EXECUTOR"
CCR=$(deploy "$WASM_DIR/fort_cross_chain_router.wasm");      note "fort-cross-chain-router $CCR"

say "Core initialization"
# The fee recipient starts as the owner. Pointing it elsewhere is a deliberate
# owner action with an event, not a deployment-time default nobody revisits.
call "$VAULT"       initialize --owner "$OWNER_ADDR" --base_asset "$FORT_USDC" --fee_recipient "$OWNER_ADDR"
note "vault initialized (fee 0 bps; a fee is a timelocked change, never a launch setting)"
call "$SWAP_ROUTER" initialize --owner "$OWNER_ADDR" --base_asset "$FORT_USDC" --fee_recipient "$OWNER_ADDR"
note "swap router initialized"
call "$EXECUTOR"    initialize --owner "$OWNER_ADDR"
note "executor initialized"

# ------------------------------------------------------------------ adapters
#
# One instance per (caller, venue) pair. See the header.

say "Adapters"

# $1 caller id, $2 caller label, $3 venue id, $4 wasm, $5 allow-fn, $6 label
deploy_adapter() {
  local caller="$1" caller_label="$2" venue="$3" wasm="$4" allow_fn="$5" label="$6"
  local id
  id=$(deploy "$WASM_DIR/$wasm")
  call "$id" initialize --owner "$OWNER_ADDR" --caller "$caller"
  case "$allow_fn" in
    allow_router) call "$id" allow_router --router "$venue" ;;
    allow_vault)  call "$id" allow_vault  --vault  "$venue" ;;
    allow_pool)   call "$id" allow_pool   --pool   "$venue" ;;
    allow_bridge) call "$id" allow_bridge --bridge "$venue" ;;
    *) die "unknown allowlist function: $allow_fn" ;;
  esac
  note "$label for $caller_label  $id"
  printf '{"venue":"%s","caller":"%s","id":"%s","target":"%s"}\n' \
    "$label" "$caller_label" "$id" "$venue" >> "$ROWS_FILE"
  echo "$id"
}

VAULT_SEP56=""; SWAP_SEP56=""; SWAP_SOROSWAP=""; EXEC_SOROSWAP=""
VAULT_BLEND=""; SWAP_BLEND=""; EXEC_BLEND=""; CCR_BRIDGE=""

if [[ -n "${FORT_SEP56_VAULT:-}" ]]; then
  VAULT_SEP56=$(deploy_adapter "$VAULT" vault "$FORT_SEP56_VAULT" sep56_vault_adapter.wasm allow_vault sep56)
  SWAP_SEP56=$(deploy_adapter "$SWAP_ROUTER" swap-router "$FORT_SEP56_VAULT" sep56_vault_adapter.wasm allow_vault sep56)
fi

if [[ -n "${FORT_SOROSWAP_ROUTER:-}" ]]; then
  SWAP_SOROSWAP=$(deploy_adapter "$SWAP_ROUTER" swap-router "$FORT_SOROSWAP_ROUTER" soroswap_adapter.wasm allow_router soroswap)
  EXEC_SOROSWAP=$(deploy_adapter "$EXECUTOR" executor "$FORT_SOROSWAP_ROUTER" soroswap_adapter.wasm allow_router soroswap)
fi

if [[ -n "${FORT_BLEND_POOL:-}" ]]; then
  VAULT_BLEND=$(deploy_adapter "$VAULT" vault "$FORT_BLEND_POOL" blend_supply_adapter.wasm allow_pool blend)
  SWAP_BLEND=$(deploy_adapter "$SWAP_ROUTER" swap-router "$FORT_BLEND_POOL" blend_supply_adapter.wasm allow_pool blend)
  EXEC_BLEND=$(deploy_adapter "$EXECUTOR" executor "$FORT_BLEND_POOL" blend_supply_adapter.wasm allow_pool blend)
fi

if [[ -n "${FORT_ALLBRIDGE:-}" ]]; then
  CCR_BRIDGE=$(deploy_adapter "$CCR" cross-chain-router "$FORT_ALLBRIDGE" bridge_adapter.wasm allow_bridge allbridge)
else
  # The router needs an adapter address at `initialize` regardless, so deploy one
  # with no bridge allowlisted: every entry point except `bridge_deposit` works,
  # and `bridge_deposit` fails at the allowlist rather than somewhere subtler.
  CCR_BRIDGE=$(deploy "$WASM_DIR/bridge_adapter.wasm")
  call "$CCR_BRIDGE" initialize --owner "$OWNER_ADDR" --caller "$CCR"
  skip "bridge adapter $CCR_BRIDGE deployed with NO bridge allowlisted"
fi

call "$CCR" initialize --owner "$OWNER_ADDR" --keeper "$KEEPER_ADDR" --adapter "$CCR_BRIDGE"
note "cross-chain router initialized"

# The Aquarius leg goes on the executor and nowhere else. `fort-vault` dispatches
# `Action::Supply` and `Action::Withdraw` only, so an LP adapter behind a vault
# entry could never be reached; the executor names its action per `Step`, which
# is what `AddLiquidity` / `RemoveLiquidity` / `ClaimRewards` need.
EXEC_AQUA=""
if [[ -n "${FORT_AQUA_ROUTER:-}" ]]; then
  : "${FORT_AQUA_TOKENS:?FORT_AQUA_ROUTER is set but FORT_AQUA_TOKENS is not}"
  : "${FORT_AQUA_POOL_INDEX:?FORT_AQUA_ROUTER is set but FORT_AQUA_POOL_INDEX is not}"

  EXEC_AQUA=$(deploy "$WASM_DIR/aqua_lp_adapter.wasm")
  call "$EXEC_AQUA" initialize --owner "$OWNER_ADDR" --caller "$EXECUTOR" --router "$FORT_AQUA_ROUTER"
  # Pair **and** index — ADR-014. The index alone is a configuration hash that
  # reappears under other pairs, so allowlisting it alone allowlists more than
  # one pool.
  call "$EXEC_AQUA" allow_pool --tokens "$FORT_AQUA_TOKENS" --pool_index "$FORT_AQUA_POOL_INDEX"
  note "aqua for executor  $EXEC_AQUA"
  printf '{"venue":"%s","caller":"%s","id":"%s","target":"%s","pool_index":"%s"}\n' \
    aqua executor "$EXEC_AQUA" "$FORT_AQUA_ROUTER" "$FORT_AQUA_POOL_INDEX" >> "$ROWS_FILE"
fi

# ------------------------------------------------------------------ flash leg

say "Flash executors"

LEVERAGE=""; EXIT_EXEC=""; LEV_FLASH=""; LEV_RECEIVER=""; LEV_SWAP=""
EXIT_FLASH=""; EXIT_RECEIVER=""; EXIT_SWAP=""

# Receiver and adapter each name the other, so both are deployed before either
# is initialized — ADR-026 option 2, and the reason this leg is scripted rather
# than described.
deploy_flash_leg() {
  local executor="$1" label="$2"
  local receiver adapter swap
  receiver=$(deploy "$WASM_DIR/blend_flash_receiver.wasm")
  adapter=$(deploy "$WASM_DIR/blend_flashloan_adapter.wasm")
  swap=$(deploy "$WASM_DIR/soroswap_adapter.wasm")

  call "$swap" initialize --owner "$OWNER_ADDR" --caller "$receiver"
  call "$swap" allow_router --router "$FORT_SOROSWAP_ROUTER"

  call "$receiver" initialize --owner "$OWNER_ADDR" --initiator "$adapter"
  call "$receiver" allow --target "$FORT_BLEND_POOL" --entry_point flash_loan
  call "$receiver" allow --target "$swap" --entry_point execute

  call "$adapter" initialize --owner "$OWNER_ADDR" --caller "$executor" --receiver "$receiver"
  call "$adapter" allow_pool --pool "$FORT_BLEND_POOL"

  note "$label: receiver $receiver / adapter $adapter / swap $swap"
  echo "$receiver $adapter $swap"
}

if [[ -n "${FORT_BLEND_POOL:-}" && -n "${FORT_SOROSWAP_ROUTER:-}" ]]; then
  LEVERAGE=$(deploy "$WASM_DIR/leverage_executor.wasm");  note "leverage-executor  $LEVERAGE"
  read -r LEV_RECEIVER LEV_FLASH LEV_SWAP <<<"$(deploy_flash_leg "$LEVERAGE" leverage)"
  call "$LEVERAGE" initialize --owner "$OWNER_ADDR" --adapter "$LEV_FLASH"

  EXIT_EXEC=$(deploy "$WASM_DIR/exit_executor.wasm");     note "exit-executor      $EXIT_EXEC"
  read -r EXIT_RECEIVER EXIT_FLASH EXIT_SWAP <<<"$(deploy_flash_leg "$EXIT_EXEC" exit)"
  call "$EXIT_EXEC" initialize --owner "$OWNER_ADDR" --adapter "$EXIT_FLASH"
else
  skip "flash executors not deployed — they need both a Blend pool and a Soroswap router"
fi

# ------------------------------------------------------------------ registry

say "Registry"

register() {
  local contract="$1" label="$2" key="$3" adapter="$4"
  [[ -z "$adapter" ]] && return 0
  call "$contract" register_protocol --protocol "$key" --adapter "$adapter"
  note "$label: $key -> $adapter"
}

register "$VAULT"       vault        "$FORT_KEY_SEP56"    "$VAULT_SEP56"
register "$VAULT"       vault        "$FORT_KEY_BLEND"    "$VAULT_BLEND"
register "$SWAP_ROUTER" swap-router  "$FORT_KEY_SOROSWAP" "$SWAP_SOROSWAP"
register "$SWAP_ROUTER" swap-router  "$FORT_KEY_SEP56"    "$SWAP_SEP56"
register "$SWAP_ROUTER" swap-router  "$FORT_KEY_BLEND"    "$SWAP_BLEND"
register "$EXECUTOR"    executor     "$FORT_KEY_SOROSWAP" "$EXEC_SOROSWAP"
register "$EXECUTOR"    executor     "$FORT_KEY_BLEND"    "$EXEC_BLEND"
register "$EXECUTOR"    executor     "${FORT_KEY_AQUA:-aqua}" "$EXEC_AQUA"

# ------------------------------------------------------------------ manifest

say "Manifest"

if [[ $DRY_RUN -eq 1 ]]; then
  note "would write $MANIFEST and append ids to $ENV_FILE"
else
  mkdir -p "$(dirname "$MANIFEST")"
  {
    printf '{\n'
    printf '  "network": "%s",\n' "$FORT_NETWORK"
    printf '  "deployed_at_ledger": "%s",\n' "$(stellar network settings --network "$FORT_NETWORK" 2>/dev/null | grep -o '"sequence_number":[0-9]*' | head -1 | cut -d: -f2 || echo unknown)"
    printf '  "owner": "%s",\n' "$OWNER_ADDR"
    printf '  "keeper": "%s",\n' "$KEEPER_ADDR"
    printf '  "base_asset": "%s",\n' "$FORT_USDC"
    printf '  "contracts": {\n'
    printf '    "fort-vault": "%s",\n' "$VAULT"
    printf '    "fort-swap-router": "%s",\n' "$SWAP_ROUTER"
    printf '    "fort-strategy-executor": "%s",\n' "$EXECUTOR"
    printf '    "fort-cross-chain-router": "%s",\n' "$CCR"
    printf '    "leverage-executor": "%s",\n' "$LEVERAGE"
    printf '    "exit-executor": "%s"\n' "$EXIT_EXEC"
    printf '  },\n'
    printf '  "adapters": [\n'
    local_first=1
    while IFS= read -r row; do
      [[ -z "$row" ]] && continue
      [[ $local_first -eq 1 ]] && local_first=0 || printf ',\n'
      printf '    %s' "$row"
    done < "$ROWS_FILE"
    printf '\n  ],\n'
    printf '  "flash": {\n'
    printf '    "leverage": {"receiver": "%s", "adapter": "%s", "swap": "%s"},\n' "$LEV_RECEIVER" "$LEV_FLASH" "$LEV_SWAP"
    printf '    "exit": {"receiver": "%s", "adapter": "%s", "swap": "%s"}\n' "$EXIT_RECEIVER" "$EXIT_FLASH" "$EXIT_SWAP"
    printf '  },\n'
    printf '  "skipped": [\n'
    local_first=1
    while IFS= read -r line; do
      [[ -z "$line" ]] && continue
      [[ $local_first -eq 1 ]] && local_first=0 || printf ',\n'
      printf '    "%s"' "$line"
    done < "$SKIPS_FILE"
    printf '\n  ]\n'
    printf '}\n'
  } > "$MANIFEST"
  note "wrote $MANIFEST"

  {
    echo ""
    echo "# --- written by scripts/deploy.sh ---"
    echo "FORT_VAULT=$VAULT"
    echo "FORT_SWAP_ROUTER=$SWAP_ROUTER"
    echo "FORT_EXECUTOR=$EXECUTOR"
    echo "FORT_CCR=$CCR"
    [[ -n "$LEVERAGE" ]]  && echo "FORT_LEVERAGE=$LEVERAGE"
    [[ -n "$EXIT_EXEC" ]] && echo "FORT_EXIT=$EXIT_EXEC"
    [[ -n "$FORT_BLEND_POOL" ]] && echo "FORT_POOL=$FORT_BLEND_POOL"
    [[ -n "$FORT_SOROSWAP_ROUTER" ]] && echo "FORT_DEX=$FORT_SOROSWAP_ROUTER"
  } >> "$ENV_FILE"
  note "appended contract ids to $ENV_FILE"
fi

# ------------------------------------------------------------------ summary

say "Summary"
skip_count=$(grep -c . "$SKIPS_FILE" || true)
if [[ "$skip_count" -gt 0 ]]; then
  printf '  \033[33m%s venue(s)/contract(s) skipped:\033[0m\n' "$skip_count" >&2
  while IFS= read -r line; do
    [[ -n "$line" ]] && printf '    - %s\n' "$line" >&2
  done < "$SKIPS_FILE"
  printf '  This is a PARTIAL deployment. The manifest records it as one.\n' >&2
else
  note "complete: every venue wired"
fi

cat <<'NEXT'

Next, in order:

  1. ./scripts/verify_deployment.sh      independent read-only check of every claim
  2. ./scripts/e2e.sh preflight          the tier-9 suite's own configuration check
  3. ./scripts/e2e.sh                    the journeys, against the live deployment

Then commit deploy/testnet.manifest.json, deploy/testnet.env and the transcripts
under docs/testnet-e2e/ together — they are one record.

Ownership still sits with the deploying key. Handing it over is a separate,
deliberate step: docs/operations.md, "Handing over ownership".
NEXT
