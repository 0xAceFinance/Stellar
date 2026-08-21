#!/usr/bin/env bash
#
# Fresh deploy of strategy-executor + aqua-lp-adapter from YOUR wallet.
# This gives you full admin control for upgrades and testing.
#
# Prerequisites:
#   1. stellar CLI 27.1.0+ installed
#   2. Your key added: stellar keys add mykey --secret-key
#      (enter your secret key when prompted)
#   3. Account funded on testnet (has XLM for fees)
#
# Usage:
#   cd Fortress_Steller
#   ./scripts/redeploy-mine.sh
#
# After this completes, update backend/.env with the printed addresses.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

# ═══════════════════════════════════════════════════════════════
# CONFIG — edit these
# ═══════════════════════════════════════════════════════════════

# Your key name in `stellar keys list`
SOURCE="mykey"
NETWORK="testnet"

# Assets (testnet SAC addresses — do not change)
USDC="CBIELTK6YBZJU5UP2WWQEUCYKLPU6AUNZ2BQ4WWFEIE3USCIHMXQDAMA"
XLM="CDLZFC3SYJYDZT7K67VZ75HPJVIEUVNIXF47ZG2FB2RMQQVU2HHGCYSC"

# Aquarius venue (testnet — verified live)
AQUA_ROUTER="CBCFTQSPDBAIZ6R6PJQKSQWKNKWH2QIV3I4J72SHWBIK3ADRRAM5A6GD"
AQUA_POOL_INDEX="b2e02fcfca6c96f8ad5cbd84e7784a777b36d9c96a2459402c4f458462aab7f0"
# Tokens for the pool, sorted ascending (USDC < XLM alphabetically)
AQUA_TOKENS="[\"$USDC\",\"$XLM\"]"

# ═══════════════════════════════════════════════════════════════
# BUILD
# ═══════════════════════════════════════════════════════════════

echo "═══ Building contracts ═══"
cargo build --target wasm32v1-none --release -p fort-strategy-executor -p aqua-lp-adapter

EXECUTOR_WASM="target/wasm32v1-none/release/fort_strategy_executor.wasm"
ADAPTER_WASM="target/wasm32v1-none/release/aqua_lp_adapter.wasm"

if [[ ! -f "$EXECUTOR_WASM" ]]; then
  echo "ERROR: $EXECUTOR_WASM not found. Check the build output." >&2
  exit 1
fi
if [[ ! -f "$ADAPTER_WASM" ]]; then
  echo "ERROR: $ADAPTER_WASM not found. Check the build output." >&2
  exit 1
fi

echo "  executor: $(wc -c < "$EXECUTOR_WASM") bytes"
echo "  adapter:  $(wc -c < "$ADAPTER_WASM") bytes"

# ═══════════════════════════════════════════════════════════════
# DEPLOY STRATEGY EXECUTOR
# ═══════════════════════════════════════════════════════════════

echo ""
echo "═══ Deploying fort-strategy-executor ═══"
EXECUTOR_ID=$(stellar contract deploy \
  --wasm "$EXECUTOR_WASM" \
  --source "$SOURCE" \
  --network "$NETWORK" 2>&1 | tail -1)
echo "  Deployed: $EXECUTOR_ID"

echo "  Initializing..."
stellar contract invoke \
  --id "$EXECUTOR_ID" \
  --source "$SOURCE" \
  --network "$NETWORK" \
  -- initialize \
  --owner "$SOURCE"

echo "  ✓ Executor ready"

# ═══════════════════════════════════════════════════════════════
# DEPLOY AQUA LP ADAPTER
# ═══════════════════════════════════════════════════════════════

echo ""
echo "═══ Deploying aqua-lp-adapter ═══"
ADAPTER_ID=$(stellar contract deploy \
  --wasm "$ADAPTER_WASM" \
  --source "$SOURCE" \
  --network "$NETWORK" 2>&1 | tail -1)
echo "  Deployed: $ADAPTER_ID"

echo "  Initializing (owner=$SOURCE, caller=$EXECUTOR_ID, router=$AQUA_ROUTER)..."
stellar contract invoke \
  --id "$ADAPTER_ID" \
  --source "$SOURCE" \
  --network "$NETWORK" \
  -- initialize \
  --owner "$SOURCE" \
  --caller "$EXECUTOR_ID" \
  --router "$AQUA_ROUTER"

echo "  Allowlisting pool..."
stellar contract invoke \
  --id "$ADAPTER_ID" \
  --source "$SOURCE" \
  --network "$NETWORK" \
  -- allow_pool \
  --tokens "$AQUA_TOKENS" \
  --pool_index "$AQUA_POOL_INDEX"

echo "  ✓ Adapter ready"

# ═══════════════════════════════════════════════════════════════
# REGISTER ADAPTER ON EXECUTOR
# ═══════════════════════════════════════════════════════════════

echo ""
echo "═══ Registering adapter on executor under key 'aqua' ═══"
stellar contract invoke \
  --id "$EXECUTOR_ID" \
  --source "$SOURCE" \
  --network "$NETWORK" \
  -- register_protocol \
  --protocol "aqua" \
  --adapter "$ADAPTER_ID"

echo "  ✓ Registered"

# ═══════════════════════════════════════════════════════════════
# VERIFY
# ═══════════════════════════════════════════════════════════════

echo ""
echo "═══ Verifying ═══"
echo -n "  Executor owner: "
stellar contract invoke --id "$EXECUTOR_ID" --source "$SOURCE" --network "$NETWORK" -- owner
echo -n "  Adapter caller: "
stellar contract invoke --id "$ADAPTER_ID" --source "$SOURCE" --network "$NETWORK" -- caller
echo -n "  Adapter router: "
stellar contract invoke --id "$ADAPTER_ID" --source "$SOURCE" --network "$NETWORK" -- router
echo -n "  Pool allowed:   "
stellar contract invoke --id "$ADAPTER_ID" --source "$SOURCE" --network "$NETWORK" -- pool_allowed --tokens "$AQUA_TOKENS" --pool_index "$AQUA_POOL_INDEX"

# ═══════════════════════════════════════════════════════════════
# OUTPUT
# ═══════════════════════════════════════════════════════════════

echo ""
echo "═══════════════════════════════════════════════════════════"
echo "DEPLOYMENT COMPLETE"
echo ""
echo "Update your backend/.env with:"
echo ""
echo "  STELLAR_FORTRESS_STRATEGY_EXECUTOR=$EXECUTOR_ID"
echo "  STELLAR_AQUA_LP_ADAPTER=$ADAPTER_ID"
echo ""
echo "Then run: cd ../backend && node scripts/test_stellar_pipeline.cjs"
echo "═══════════════════════════════════════════════════════════"
