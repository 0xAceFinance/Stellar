#!/usr/bin/env bash
#
# Build every deployable contract to WASM, optimize, and report size against the
# network cap.
#
# The cap is contract_max_size_bytes = 131,072, read from live network settings
# and recorded in RESEARCH.md §2. It is not a style guideline: exceeding it means
# the contract cannot be installed. Size is also rent, so the report is a
# standing budget, not a one-off check.
#
# Usage:
#   ./scripts/build.sh              build, optimize, report
#   ./scripts/build.sh --no-opt     skip the optimizer (faster iteration)
#   WARN_PCT=60 ./scripts/build.sh  warn earlier than the default 75% of cap

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

# contract_max_size_bytes, live network settings. See RESEARCH.md §2.
readonly WASM_CAP_BYTES=131072
readonly WARN_PCT="${WARN_PCT:-75}"

OPTIMIZE=1
[[ "${1:-}" == "--no-opt" ]] && OPTIMIZE=0

# Deployable contracts only. The crates/ libraries are not contracts and have no
# cdylib target.
CONTRACTS=(
  fort-vault
  fort-swap-router
  fort-strategy-executor
  fort-cross-chain-router
  leverage-executor
  exit-executor
  soroswap-adapter
  sushi-adapter
  blend-supply-adapter
  blend-strategy-adapter
  blend-flashloan-adapter
  blend-flash-receiver
  sep56-vault-adapter
  aqua-lp-adapter
  bridge-adapter
)

OUT_DIR="target/wasm32v1-none/release"

# `stellar contract build` compiles every cdylib crate in the workspace in one
# pass and optimizes by default. --locked asserts Cargo.lock does not move, so a
# CI build can never silently resolve a different dependency than a local one.
echo "==> building ${#CONTRACTS[@]} contracts for wasm32v1-none (release)"
if [[ $OPTIMIZE -eq 1 ]]; then
  stellar contract build --locked --optimize=true
else
  stellar contract build --locked --optimize=false
fi

echo
printf '%-28s %12s %8s  %s\n' CONTRACT BYTES "%CAP" STATUS
printf '%s\n' "------------------------------------------------------------"

fail=0
warn=0
total=0
for c in "${CONTRACTS[@]}"; do
  wasm="${OUT_DIR}/${c//-/_}.wasm"
  [[ -f "$wasm" ]] || { echo "missing artifact: $wasm" >&2; exit 1; }

  size=$(wc -c < "$wasm" | tr -d ' ')
  total=$(( total + size ))
  pct=$(( size * 100 / WASM_CAP_BYTES ))

  if (( size > WASM_CAP_BYTES )); then
    status="OVER CAP"
    fail=1
  elif (( pct >= WARN_PCT )); then
    status="warn"
    warn=1
  else
    status="ok"
  fi

  printf '%-28s %12s %7s%%  %s\n' "$c" "$size" "$pct" "$status"
done

printf '%s\n' "------------------------------------------------------------"
printf '%-28s %12s\n' "total" "$total"
printf 'cap: %s bytes (contract_max_size_bytes, RESEARCH.md §2)   warn at %s%%\n' \
  "$WASM_CAP_BYTES" "$WARN_PCT"

if (( fail )); then
  echo
  echo "FAIL: at least one contract exceeds the network size cap." >&2
  exit 1
fi
if (( warn )); then
  echo
  echo "note: a contract is within ${WARN_PCT}% of the cap. Budget it before adding features."
fi

# Size is not the only way an artifact can be unusable. A spec that references a
# type nothing defines installs and deploys perfectly and is uninvocable through
# the CLI on every entry point — ADR-038, found on testnet with four contracts
# already paid for, because nothing before the deployment had ever read a spec.
# The gate belongs here, next to the other one that decides whether an artifact
# is fit to ship.
echo
echo "==> contract spec"
SPEC_ARTIFACTS=()
for c in "${CONTRACTS[@]}"; do
  SPEC_ARTIFACTS+=("${OUT_DIR}/${c//-/_}.wasm")
done
"$ROOT/scripts/check_spec.sh" "${SPEC_ARTIFACTS[@]}"

echo
echo "OK"
