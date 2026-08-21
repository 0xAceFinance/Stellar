#!/usr/bin/env bash
#
# Deploy a soroswap-adapter instance bound to the strategy executor,
# register it under the key "soroswap", and wire it to the live Soroswap router.
#
# Prerequisites:
#   1. stellar CLI installed with `mykey` identity
#   2. Strategy executor already deployed (pass via EXECUTOR_ID env or arg)
#
# Usage:
#   EXECUTOR_ID=CAU2M47... ./scripts/deploy-soroswap-adapter.sh
#
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

SOURCE="mykey"
NETWORK="testnet"

# Soroswap router on testnet (verified live 2025-08-21)
SOROSWAP_ROUTER="CCJUD55AG6W5HAI5LRVNKAE5WDP5XGZBUDS5WNTIVDU7O264UZZE7BRD"

# Strategy executor — pass via env or use the one from backend/.env
if [[ -z "${EXECUTOR_ID:-}" ]]; then
  echo "ERROR: EXECUTOR_ID is not set."
  echo "Usage: EXECUTOR_ID=<your-executor-contract-id> ./scripts/deploy-soroswap-adapter.sh"
  exit 1
fi

echo "═══ Building soroswap-adapter ═══"
cargo build --target wasm32v1-none --release -p soroswap-adapter
WASM="target/wasm32v1-none/release/soroswap_adapter.wasm"
echo "  WASM: $(wc -c < "$WASM") bytes"

echo ""
echo "═══ Deploying soroswap-adapter ═══"
ADAPTER_ID=$(stellar contract deploy \
  --wasm "$WASM" \
  --source "$SOURCE" \
  --network "$NETWORK" 2>&1 | tail -1)
echo "  Deployed: $ADAPTER_ID"

echo "  Initializing (owner=$SOURCE, caller=$EXECUTOR_ID)..."
stellar contract invoke \
  --id "$ADAPTER_ID" \
  --source "$SOURCE" \
  --network "$NETWORK" \
  -- initialize \
  --owner "$SOURCE" \
  --caller "$EXECUTOR_ID"

echo "  Allowlisting Soroswap router: $SOROSWAP_ROUTER"
stellar contract invoke \
  --id "$ADAPTER_ID" \
  --source "$SOURCE" \
  --network "$NETWORK" \
  -- allow_router \
  --router "$SOROSWAP_ROUTER"

echo "  ✓ Adapter ready"

echo ""
echo "═══ Registering on executor under key 'soroswap' ═══"
stellar contract invoke \
  --id "$EXECUTOR_ID" \
  --source "$SOURCE" \
  --network "$NETWORK" \
  -- register_protocol \
  --protocol "soroswap" \
  --adapter "$ADAPTER_ID"

echo "  ✓ Registered"

echo ""
echo "═══ Verifying ═══"
echo -n "  Adapter caller: "
stellar contract invoke --id "$ADAPTER_ID" --source "$SOURCE" --network "$NETWORK" -- authorized_caller
echo -n "  Executor protocols: "
stellar contract invoke --id "$EXECUTOR_ID" --source "$SOURCE" --network "$NETWORK" -- protocols

echo ""
echo "═══════════════════════════════════════════════════════════"
echo "SOROSWAP ADAPTER DEPLOYED"
echo ""
echo "Update your backend/.env with:"
echo ""
echo "  STELLAR_SOROSWAP_ROUTER=$SOROSWAP_ROUTER"
echo "  STELLAR_SOROSWAP_EXECUTOR_ADAPTER=$ADAPTER_ID"
echo ""
echo "═══════════════════════════════════════════════════════════"
