#!/usr/bin/env bash
#
# Run the Phase 9 tier-9 end-to-end suite against a live testnet deployment.
#
# Every test in `tests/e2e` is `#[ignore]`, so `cargo test --workspace` never
# touches the network. This is the only thing that runs them, and it exists so
# the invocation is one command with the environment in one file rather than
# fourteen exports somebody has to remember.
#
# Usage:
#   ./scripts/e2e.sh                     run every journey
#   ./scripts/e2e.sh preflight           run one, by name
#   FORT_ENV=deploy/testnet.env ./scripts/e2e.sh
#
# The environment file is plain `KEY=value` lines; see `docs/testnet-e2e.md` for
# the full list and what each one is for. A missing variable fails with the whole
# checklist rather than one name at a time.
#
# WARNING: the journeys submit real transactions and spend real testnet funds.
# `a_step_costs_what_the_budget_tier_says` simulates instead of submitting and
# costs nothing. Nothing here touches mainnet — the harness refuses outright if
# FORT_NETWORK is `mainnet`.

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

ENV_FILE="${FORT_ENV:-deploy/testnet.env}"

if [[ -f "$ENV_FILE" ]]; then
  echo "loading $ENV_FILE"
  set -a
  # shellcheck disable=SC1090
  source "$ENV_FILE"
  set +a
else
  echo "no $ENV_FILE — expecting the FORT_* variables to be exported already" >&2
fi

if ! command -v stellar >/dev/null 2>&1; then
  echo "the \`stellar\` CLI is not on PATH. The e2e tier drives it directly." >&2
  exit 1
fi

FILTER="${1:-}"

echo "running the tier-9 journeys against ${FORT_NETWORK:-<unset>}"
echo "transcripts land in docs/testnet-e2e/"
echo

# --test-threads=1: the journeys share one account and one deployment, and a
# withdrawal racing the deposit that funds it would fail for a reason that has
# nothing to do with the protocol.
cargo test -p fort-e2e --test journeys "$FILTER" -- --ignored --nocapture --test-threads=1

echo
echo "done. Commit the transcripts under docs/testnet-e2e/ with the deployment manifest."
