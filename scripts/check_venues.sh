#!/usr/bin/env bash
#
# Assert every allowlisted venue speaks the interface its adapter will call.
#
# Usage:
#   ./scripts/check_venues.sh                 read deploy/testnet.manifest.json
#   FORT_MANIFEST=… ./scripts/check_venues.sh
#
# Read-only. Every call is a spec download, not a transaction.
#
# ---------------------------------------------------------------------------
# WHY THIS EXISTS — ADR-040
#
# `verify_deployment.sh` checks that an adapter's allowlist *contains* the venue
# address the manifest names. It cannot tell whether that address is the venue
# anybody thought it was. Both testnet venue ids shipped in
# `deploy/testnet.env.example` turned out to be something else:
#
#   FORT_SOROSWAP_ROUTER  →  the Aquarius AMM router (`contract_name = "AMMRouter"`),
#                            which has no `swap_exact_tokens_for_tokens` at all
#   FORT_SEP56_VAULT      →  a DeFindex vault, whose `deposit` takes
#                            (amounts_desired, amounts_min, from, invest) rather
#                            than SEP-56's (assets, receiver, from, operator),
#                            and which has no `redeem` or `query_asset`
#
# Both deployed cleanly. Both verified 32/32. Neither can execute a single user
# call. An address is not an integration: the only thing that makes one is the
# venue answering the entry point the adapter is going to invoke.

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

MANIFEST="${FORT_MANIFEST:-deploy/testnet.manifest.json}"
NETWORK="${FORT_NETWORK:-testnet}"

command -v stellar >/dev/null || { echo "the \`stellar\` CLI is not on PATH." >&2; exit 1; }
command -v jq >/dev/null || { echo "jq is required." >&2; exit 1; }
[[ -f "$MANIFEST" ]] || { echo "no manifest at $MANIFEST" >&2; exit 1; }

# What each adapter actually calls on its venue, and how many arguments it
# passes. Taken from the `#[contractclient]` trait in the adapter's own source —
# the generated client's signature has to match the contract's, so a mismatch
# here is a call that cannot succeed.
#
#   venue label : entry_point/arg_count …
venue_expectations() {
  case "$1" in
    soroswap)  echo "swap_exact_tokens_for_tokens/5" ;;
    sep56)     echo "deposit/4 redeem/4 query_asset/0" ;;
    blend)     echo "submit/4 get_positions/1" ;;
    aqua)      echo "deposit/5 withdraw/5 claim/3 share_id/2 get_pools/1" ;;
    allbridge) echo "swap_and_bridge/8" ;;
    *)         echo "" ;;
  esac
}

printf '\n\033[1mVenue interfaces — does each allowlisted address answer what its adapter calls?\033[0m\n'
printf '  manifest : %s\n  network  : %s\n\n' "$MANIFEST" "$NETWORK"

failed=0
checked=0

while IFS=$'\t' read -r venue caller target; do
  [[ -z "$target" ]] && continue
  expectations="$(venue_expectations "$venue")"
  if [[ -z "$expectations" ]]; then
    printf '  \033[33mskip\033[0m  %-10s no expectation recorded for this venue class\n' "$venue"
    continue
  fi

  spec="$(stellar contract info interface --network "$NETWORK" --id "$target" --output json 2>/dev/null || true)"
  if [[ -z "$spec" ]]; then
    printf '  \033[31mFAIL\033[0m  %-10s for %-18s %s\n          the address answers no contract spec\n' \
      "$venue" "$caller" "$target"
    failed=1
    continue
  fi

  name="$(jq -r '[.[] | select(.function_v0.name == "contract_name")] | length' <<<"$spec")"
  problems=""
  for want in $expectations; do
    fn="${want%%/*}"
    argc="${want##*/}"
    got_argc="$(jq -r --arg fn "$fn" \
      '[.[] | select(.function_v0.name == $fn) | (.function_v0.inputs | length)] | first // "absent"' <<<"$spec")"
    if [[ "$got_argc" == "absent" ]]; then
      problems+=$'\n          missing entry point: '"$fn"
    elif [[ "$got_argc" != "$argc" ]]; then
      problems+=$'\n          '"$fn takes $got_argc arguments, the adapter passes $argc"
    fi
  done

  checked=$(( checked + 1 ))
  if [[ -n "$problems" ]]; then
    printf '  \033[31mFAIL\033[0m  %-10s for %-18s %s%s\n' "$venue" "$caller" "$target" "$problems"
    failed=1
  else
    printf '  \033[32mok\033[0m    %-10s for %-18s answers every entry point its adapter calls\n' "$venue" "$caller"
  fi
done < <(jq -r '.adapters[] | [.venue, .caller, .target] | @tsv' "$MANIFEST")

printf '\n'
if (( failed )); then
  cat >&2 <<'MSG'
At least one allowlisted address is not the venue it is labelled as.

An adapter bound to the wrong venue deploys cleanly, passes every allowlist and
registry check, and fails on the first user call. Fix the id — or unwire the
adapter — before anything is deposited. ADR-040.
MSG
  exit 1
fi

printf '  \033[32m%s venue(s) speak the interface their adapter expects.\033[0m\n' "$checked"
