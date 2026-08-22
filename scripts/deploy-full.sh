#!/usr/bin/env bash
set -euo pipefail

# ═══════════════════════════════════════════════════════════════════════════════
# FORTRESS STELLAR — Full Deployment Script
# ═══════════════════════════════════════════════════════════════════════════════
#
# Deploys all 5 contracts, initializes, wires adapters to executor, and
# outputs a .env file ready for the backend.
#
# USAGE:
#   ./scripts/deploy-full.sh              # testnet (default)
#   NETWORK=mainnet ./scripts/deploy-full.sh   # mainnet
#
# PREREQUISITES:
#   - stellar CLI installed (v27+)
#   - Key alias "mykey" configured:  stellar keys generate mykey --network testnet
#   - For mainnet: funded account with ~50 XLM for deployment fees
#   - WASM artifacts built: cargo build --target wasm32v1-none --release
#
# ═══════════════════════════════════════════════════════════════════════════════

# ─── Configuration ──────────────────────────────────────────────────────────────
# Change NETWORK to "mainnet" for production. Everything else auto-adjusts.

NETWORK="${NETWORK:-testnet}"
SOURCE="${SOURCE:-mykey}"

# Third-party protocol addresses — CHANGE THESE per network
if [ "$NETWORK" = "mainnet" ]; then
  # ═══ MAINNET ADDRESSES ═══
  SOROSWAP_ROUTER="TODO_MAINNET_SOROSWAP_ROUTER"
  AQUARIUS_ROUTER="TODO_MAINNET_AQUARIUS_ROUTER"
  BLEND_POOL="TODO_MAINNET_BLEND_POOL"
  XLM_SAC="TODO_MAINNET_XLM_SAC"
  USDC_SAC="TODO_MAINNET_USDC_SAC"
  AQUA_POOL_INDEX="TODO_MAINNET_AQUA_POOL_INDEX"
else
  # ═══ TESTNET ADDRESSES ═══
  SOROSWAP_ROUTER="CCJUD55AG6W5HAI5LRVNKAE5WDP5XGZBUDS5WNTIVDU7O264UZZE7BRD"
  AQUARIUS_ROUTER="CBCFTQSPDBAIZ6R6PJQKSQWKNKWH2QIV3I4J72SHWBIK3ADRRAM5A6GD"
  BLEND_POOL="CCEBVDYM32YNYCVNRXQKDFFPISJJCV557CDZEIRBEE4NCV4KHPQ44HGF"
  XLM_SAC="CDLZFC3SYJYDZT7K67VZ75HPJVIEUVNIXF47ZG2FB2RMQQVU2HHGCYSC"
  USDC_SAC="CBIELTK6YBZJU5UP2WWQEUCYKLPU6AUNZ2BQ4WWFEIE3USCIHMXQDAMA"
  AQUA_POOL_INDEX="b2e02fcfca6c96f8ad5cbd84e7784a777b36d9c96a2459402c4f458462aab7f0"
fi

# ─── Paths ──────────────────────────────────────────────────────────────────────
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
WASM_DIR="$ROOT_DIR/target/wasm32v1-none/release"
OUTPUT_ENV="$ROOT_DIR/deploy/${NETWORK}.env"

# ─── Helpers ────────────────────────────────────────────────────────────────────
GREEN='\033[0;32m'
YELLOW='\033[1;33m'
BLUE='\033[0;34m'
NC='\033[0m'

log()  { echo -e "${GREEN}[✓]${NC} $1"; }
info() { echo -e "${BLUE}[i]${NC} $1"; }
warn() { echo -e "${YELLOW}[!]${NC} $1"; }

deploy_contract() {
  local wasm="$1"
  local name="$2"
  echo -e "${BLUE}[i]${NC} Deploying $name..." >&2
  local id
  id=$(stellar contract deploy \
    --wasm "$wasm" \
    --source "$SOURCE" \
    --network "$NETWORK" 2>&1 | grep -oP '^C[A-Z0-9]{55}$' | tail -1)
  if [[ ! "$id" =~ ^C[A-Z0-9]{55}$ ]]; then
    echo "ERROR: Failed to deploy $name." >&2
    exit 1
  fi
  echo -e "${GREEN}[✓]${NC} Deployed $name: $id" >&2
  echo "$id"
}

invoke() {
  local contract_id="$1"
  shift
  local output
  output=$(stellar contract invoke \
    --id "$contract_id" \
    --source "$SOURCE" \
    --network "$NETWORK" \
    -- "$@" 2>&1) || {
    echo "  ERROR invoking $1 on $contract_id:" >&2
    echo "  $output" >&2
    return 1
  }
  echo "$output"
}

# ═══════════════════════════════════════════════════════════════════════════════
# STEP 0: Build
# ═══════════════════════════════════════════════════════════════════════════════

echo ""
echo "═══════════════════════════════════════════════════════════════"
echo "  FORTRESS STELLAR — Full Deployment"
echo "  Network: $NETWORK"
echo "  Source:  $SOURCE"
echo "═══════════════════════════════════════════════════════════════"
echo ""

info "Building all contracts..."
cd "$ROOT_DIR"
cargo build --target wasm32v1-none --release 2>&1 | tail -3
log "Build complete"

# Verify WASMs exist
for wasm in fort_strategy_executor aqua_lp_adapter soroswap_adapter blend_supply_adapter blend_strategy_adapter; do
  if [ ! -f "$WASM_DIR/${wasm}.wasm" ]; then
    echo "ERROR: Missing $WASM_DIR/${wasm}.wasm" >&2
    exit 1
  fi
done
log "All WASM artifacts present"

echo ""
echo "─── Step 1: Deploy Contracts ───────────────────────────────────"
echo ""

# ═══════════════════════════════════════════════════════════════════════════════
# STEP 1: Deploy all 5 contracts
# ═══════════════════════════════════════════════════════════════════════════════

EXECUTOR_ID=$(deploy_contract "$WASM_DIR/fort_strategy_executor.wasm" "fort-strategy-executor")
AQUA_ADAPTER_ID=$(deploy_contract "$WASM_DIR/aqua_lp_adapter.wasm" "aqua-lp-adapter")
SOROSWAP_ADAPTER_ID=$(deploy_contract "$WASM_DIR/soroswap_adapter.wasm" "soroswap-adapter")
BLEND_SUPPLY_ADAPTER_ID=$(deploy_contract "$WASM_DIR/blend_supply_adapter.wasm" "blend-supply-adapter")
BLEND_STRATEGY_ADAPTER_ID=$(deploy_contract "$WASM_DIR/blend_strategy_adapter.wasm" "blend-strategy-adapter")

echo ""
echo "─── Step 2: Initialize Contracts ───────────────────────────────"
echo ""

# ═══════════════════════════════════════════════════════════════════════════════
# STEP 2: Initialize all contracts
# ═══════════════════════════════════════════════════════════════════════════════

# 2a. Strategy Executor
info "Initializing executor..."
invoke "$EXECUTOR_ID" initialize --owner "$SOURCE" || exit 1
log "Executor initialized"

# 2b. Aqua LP Adapter (caller = executor, router = aquarius router)
info "Initializing aqua-lp-adapter..."
invoke "$AQUA_ADAPTER_ID" initialize --owner "$SOURCE" --caller "$EXECUTOR_ID" --router "$AQUARIUS_ROUTER" || exit 1
log "Aqua LP adapter initialized"

# 2c. Soroswap Adapter (caller = executor)
info "Initializing soroswap-adapter..."
invoke "$SOROSWAP_ADAPTER_ID" initialize --owner "$SOURCE" --caller "$EXECUTOR_ID" || exit 1
log "Soroswap adapter initialized"

# 2d. Blend Supply Adapter (caller = executor)
info "Initializing blend-supply-adapter..."
invoke "$BLEND_SUPPLY_ADAPTER_ID" initialize --owner "$SOURCE" --caller "$EXECUTOR_ID" || exit 1
log "Blend supply adapter initialized"

# 2e. Blend Strategy Adapter (caller = executor)
info "Initializing blend-strategy-adapter..."
invoke "$BLEND_STRATEGY_ADAPTER_ID" initialize --owner "$SOURCE" --caller "$EXECUTOR_ID" || exit 1
log "Blend strategy adapter initialized"

echo ""
echo "─── Step 3: Configure Allowlists ──────────────────────────────"
echo ""

# ═══════════════════════════════════════════════════════════════════════════════
# STEP 3: Configure adapter allowlists (which pools/routers they can talk to)
# ═══════════════════════════════════════════════════════════════════════════════

# 3a. Aqua LP Adapter — allowlist the Aquarius pool
# Pool key = sha256(sorted_tokens || pool_index) — done by allow_pool with tokens+pool_index
info "Allowlisting Aquarius pool on aqua-lp-adapter..."
# Tokens must be sorted: USDC < XLM alphabetically
SORTED_TOKENS="[\"$USDC_SAC\",\"$XLM_SAC\"]"
invoke "$AQUA_ADAPTER_ID" allow_pool \
  --tokens "$SORTED_TOKENS" \
  --pool_index "$AQUA_POOL_INDEX" || exit 1
log "Aquarius pool allowlisted"

# 3b. Soroswap Adapter — allowlist the Soroswap router
info "Allowlisting Soroswap router on soroswap-adapter..."
invoke "$SOROSWAP_ADAPTER_ID" allow_router --router "$SOROSWAP_ROUTER" || exit 1
log "Soroswap router allowlisted"

# 3c. Blend Supply Adapter — allowlist the Blend pool
info "Allowlisting Blend pool on blend-supply-adapter..."
invoke "$BLEND_SUPPLY_ADAPTER_ID" allow_pool --pool "$BLEND_POOL" || exit 1
log "Blend pool allowlisted on supply adapter"

# 3d. Blend Strategy Adapter — allowlist the Blend pool
info "Allowlisting Blend pool on blend-strategy-adapter..."
invoke "$BLEND_STRATEGY_ADAPTER_ID" allow_pool --pool "$BLEND_POOL" || exit 1
log "Blend pool allowlisted on strategy adapter"

echo ""
echo "─── Step 4: Register Adapters on Executor ─────────────────────"
echo ""

# ═══════════════════════════════════════════════════════════════════════════════
# STEP 4: Register adapters on the executor under their protocol keys
# ═══════════════════════════════════════════════════════════════════════════════

# Note: Soroban Symbol allows only alphanumeric + underscore (no dashes)
info "Registering aqua adapter..."
invoke "$EXECUTOR_ID" register_protocol --protocol aqua --adapter "$AQUA_ADAPTER_ID" || exit 1
log "Registered: aqua → $AQUA_ADAPTER_ID"

info "Registering soroswap adapter..."
invoke "$EXECUTOR_ID" register_protocol --protocol soroswap --adapter "$SOROSWAP_ADAPTER_ID" || exit 1
log "Registered: soroswap → $SOROSWAP_ADAPTER_ID"

info "Registering blend supply adapter..."
invoke "$EXECUTOR_ID" register_protocol --protocol blend --adapter "$BLEND_SUPPLY_ADAPTER_ID" || exit 1
log "Registered: blend → $BLEND_SUPPLY_ADAPTER_ID"

info "Registering blend strategy adapter..."
invoke "$EXECUTOR_ID" register_protocol --protocol blendstrt --adapter "$BLEND_STRATEGY_ADAPTER_ID" || exit 1
log "Registered: blendstrt → $BLEND_STRATEGY_ADAPTER_ID"

echo ""
echo "─── Step 5: Verification ──────────────────────────────────────"
echo ""

# ═══════════════════════════════════════════════════════════════════════════════
# STEP 5: Verify the deployment
# ═══════════════════════════════════════════════════════════════════════════════

info "Verifying executor protocols..."
PROTOCOLS=$(stellar contract invoke --id "$EXECUTOR_ID" --source "$SOURCE" --network "$NETWORK" -- protocols 2>&1 | grep -v "Simulation")
log "Executor protocols: $PROTOCOLS"

info "Verifying adapter callers..."
for adapter_id in "$AQUA_ADAPTER_ID" "$SOROSWAP_ADAPTER_ID" "$BLEND_SUPPLY_ADAPTER_ID" "$BLEND_STRATEGY_ADAPTER_ID"; do
  CALLER=$(stellar contract invoke --id "$adapter_id" --source "$SOURCE" --network "$NETWORK" -- authorized_caller 2>&1 | grep -v "Simulation")
  if [[ "$CALLER" == *"$EXECUTOR_ID"* ]]; then
    log "  $adapter_id → caller OK"
  else
    warn "  $adapter_id → UNEXPECTED caller: $CALLER"
  fi
done

echo ""
echo "─── Step 6: Query Aquarius Share Token ────────────────────────"
echo ""

# ═══════════════════════════════════════════════════════════════════════════════
# STEP 6: Query the Aquarius LP share token (needed for withdraw)
# ═══════════════════════════════════════════════════════════════════════════════

info "Querying Aquarius share_id..."
AQUA_SHARE_TOKEN=$(stellar contract invoke \
  --id "$AQUARIUS_ROUTER" \
  --source "$SOURCE" \
  --network "$NETWORK" \
  -- share_id \
  --tokens "$SORTED_TOKENS" \
  --pool_index "$AQUA_POOL_INDEX" 2>&1 | grep -v "Simulation" | tr -d '"')
log "Aquarius share token: $AQUA_SHARE_TOKEN"

echo ""
echo "─── Step 7: Setup Simulation Wallet ───────────────────────────"
echo ""

# ═══════════════════════════════════════════════════════════════════════════════
# STEP 7: Create/fund simulation wallet (testnet only)
# ═══════════════════════════════════════════════════════════════════════════════

if [ "$NETWORK" = "testnet" ]; then
  # Check if simwallet exists
  if stellar keys address simwallet > /dev/null 2>&1; then
    SIM_WALLET=$(stellar keys address simwallet)
    log "Simulation wallet exists: $SIM_WALLET"
  else
    info "Creating simulation wallet..."
    stellar keys generate simwallet --network testnet 2>/dev/null
    SIM_WALLET=$(stellar keys address simwallet)
    log "Created simwallet: $SIM_WALLET"

    info "Funding simwallet via friendbot..."
    curl -s "https://friendbot.stellar.org/?addr=$SIM_WALLET" || exit 1
    log "Funded with 10,000 XLM"

    info "Swapping some XLM → USDC for simulation..."
    stellar contract invoke \
      --id "$SOROSWAP_ROUTER" \
      --source simwallet --network testnet \
      -- swap_exact_tokens_for_tokens \
      --amount_in 500000000 --amount_out_min 0 \
      --path "[\"$XLM_SAC\",\"$USDC_SAC\"]" \
      --to "$SIM_WALLET" \
      --deadline 9999999999 > /dev/null 2>&1 || warn "USDC swap failed (pool may be empty)"
    log "Simulation wallet funded with XLM + USDC"
  fi
else
  SIM_WALLET=""
  warn "Mainnet: no simulation wallet created. Set STELLAR_SIMULATION_WALLET manually."
fi

echo ""
echo "─── Step 8: Query Aquarius Pool Contract ──────────────────────"
echo ""

# ═══════════════════════════════════════════════════════════════════════════════
# STEP 8: Get the Aquarius pool contract address (for reserve queries)
# ═══════════════════════════════════════════════════════════════════════════════

info "Querying Aquarius pool address..."
AQUA_POOL_ADDRESS=$(stellar contract invoke \
  --id "$AQUARIUS_ROUTER" \
  --source "$SOURCE" \
  --network "$NETWORK" \
  -- get_pools \
  --tokens "$SORTED_TOKENS" 2>&1 | grep -v "Simulation" | grep -oP 'C[A-Z0-9]{55}' | head -1) || true

if [ -z "$AQUA_POOL_ADDRESS" ]; then
  warn "Could not query Aquarius pool address. Set STELLAR_AQUA_POOL_ADDRESS manually."
  AQUA_POOL_ADDRESS="CCGFVAHVN4XGY2SKWNCLBMIJ6EPT3FELLMIBQMVTC2DNVX3HPBA23OMU"
fi
log "Aquarius pool address: $AQUA_POOL_ADDRESS"

# ═══════════════════════════════════════════════════════════════════════════════
# STEP 9: Write .env output
# ═══════════════════════════════════════════════════════════════════════════════

echo ""
echo "─── Step 9: Generate .env ─────────────────────────────────────"
echo ""

mkdir -p "$(dirname "$OUTPUT_ENV")"
cat > "$OUTPUT_ENV" <<EOF
# ═══════════════════════════════════════════════════════════════
# Fortress Stellar — Deployed Contracts ($NETWORK)
# Generated: $(date -u +"%Y-%m-%d %H:%M:%S UTC")
# ═══════════════════════════════════════════════════════════════

# Network
STELLAR_NETWORK_PASSPHRASE=$([ "$NETWORK" = "mainnet" ] && echo '"Public Global Stellar Network ; September 2015"' || echo '"Test SDF Network ; September 2015"')
STELLAR_HORIZON_URL=$([ "$NETWORK" = "mainnet" ] && echo "https://horizon.stellar.org" || echo "https://horizon-testnet.stellar.org")
STELLAR_SOROBAN_RPC_URL=$([ "$NETWORK" = "mainnet" ] && echo "https://soroban.stellar.org" || echo "https://soroban-testnet.stellar.org")

# Fortress Contracts
STELLAR_FORTRESS_STRATEGY_EXECUTOR=$EXECUTOR_ID
STELLAR_AQUA_LP_ADAPTER=$AQUA_ADAPTER_ID
STELLAR_BLEND_SUPPLY_ADAPTER=$BLEND_SUPPLY_ADAPTER_ID
STELLAR_BLEND_STRATEGY_ADAPTER=$BLEND_STRATEGY_ADAPTER_ID

# Third-party Protocol Addresses
STELLAR_SOROSWAP_ROUTER=$SOROSWAP_ROUTER
STELLAR_AQUARIUS_ROUTER=$AQUARIUS_ROUTER
STELLAR_BLEND_POOL=$BLEND_POOL

# Assets
STELLAR_XLM_SAC=$XLM_SAC
STELLAR_USDC_ASSET=$USDC_SAC

# Aquarius Pool Config
STELLAR_AQUA_POOL_INDEX=$AQUA_POOL_INDEX
STELLAR_AQUA_SHARE_TOKEN=$AQUA_SHARE_TOKEN
STELLAR_AQUA_POOL_ADDRESS=$AQUA_POOL_ADDRESS

# Simulation Wallet (holds XLM + USDC for simulating multi-tx flows)
STELLAR_SIMULATION_WALLET=$SIM_WALLET
EOF

log "Written: $OUTPUT_ENV"

# ═══════════════════════════════════════════════════════════════════════════════
# DONE
# ═══════════════════════════════════════════════════════════════════════════════

echo ""
echo "═══════════════════════════════════════════════════════════════"
echo "  DEPLOYMENT COMPLETE"
echo "═══════════════════════════════════════════════════════════════"
echo ""
echo "  Contracts deployed:"
echo "    Executor:          $EXECUTOR_ID"
echo "    Aqua LP Adapter:   $AQUA_ADAPTER_ID"
echo "    Soroswap Adapter:  $SOROSWAP_ADAPTER_ID"
echo "    Blend Supply:      $BLEND_SUPPLY_ADAPTER_ID"
echo "    Blend Strategy:    $BLEND_STRATEGY_ADAPTER_ID"
echo ""
echo "  Protocols registered: aqua, soroswap, blend, blendstrt"
echo ""
echo "  Environment file: $OUTPUT_ENV"
echo ""
echo "  Next steps:"
echo "    1. Copy the env vars to backend/.env"
echo "    2. Run: node scripts/test_stellar_pipeline.cjs"
echo ""
