#!/usr/bin/env bash
#
# Assert every deployable artifact's contract spec is self-contained.
#
# Usage:
#   ./scripts/check_spec.sh                 check every artifact in the wasm dir
#   ./scripts/check_spec.sh path/to.wasm    check one
#
# ---------------------------------------------------------------------------
# WHY THIS EXISTS — ADR-038
#
# A contract spec names the types its entry points use. A Rust type alias is
# invisible to `#[contracttype]` and `#[contractimpl]`: the macros record the
# token they were handed, so `pub type ProtocolKey = Symbol` produced a spec
# that referenced a user-defined type named `ProtocolKey` which no entry in the
# same spec defines. Every FORTRESS contract carrying a registry was therefore
# uninvocable through the CLI — including entry points that take no key at all:
#
#     ❌ error: Missing Entry ProtocolKey
#
# Nothing local could see it. The in-process host used by all 631 tests
# dispatches against the Rust functions and never reads the spec, `cargo build`
# was clean, `stellar contract build` succeeded, and the size gate passed. The
# first component in the toolchain to consult the spec was the CLI, on testnet,
# with four contracts already deployed and paid for.
#
# So the check belongs where the artifact is produced, not in a runbook: a
# deployment must never be the first thing that reads the spec.

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

WASM_DIR="target/wasm32v1-none/release"

command -v stellar >/dev/null || { echo "the \`stellar\` CLI is not on PATH." >&2; exit 1; }
command -v jq >/dev/null || { echo "jq is required." >&2; exit 1; }

if [[ $# -gt 0 ]]; then
  ARTIFACTS=("$@")
else
  shopt -s nullglob
  ARTIFACTS=("$WASM_DIR"/*.wasm)
  shopt -u nullglob
fi

[[ ${#ARTIFACTS[@]} -gt 0 ]] || { echo "no artifacts to check (run ./scripts/build.sh)" >&2; exit 1; }

# Every name the spec *defines*, against every name it *references*. A reference
# with no definition is the ADR-038 defect, whatever type it names.
readonly DEFINED='[.[] | (.udt_struct_v0?.name // empty), (.udt_union_v0?.name // empty),
                         (.udt_enum_v0?.name // empty), (.udt_error_enum_v0?.name // empty)]'
readonly REFERENCED='[.. | objects | select(has("udt")) | .udt.name]'

failed=0
for wasm in "${ARTIFACTS[@]}"; do
  name="$(basename "$wasm" .wasm)"
  spec="$(stellar contract info interface --output json --wasm "$wasm" 2>/dev/null)"

  if [[ -z "$spec" ]]; then
    printf '  %-32s %s\n' "$name" "no spec — not a contract artifact, skipped"
    continue
  fi

  missing="$(jq -r "($REFERENCED - $DEFINED) | unique | .[]" <<<"$spec")"

  if [[ -n "$missing" ]]; then
    printf '  \033[31mFAIL\033[0m  %-26s references types nothing defines:\n' "$name"
    while IFS= read -r m; do
      [[ -n "$m" ]] && printf '          %s\n' "$m"
    done <<<"$missing"
    failed=1
  else
    printf '  \033[32mok\033[0m    %-26s spec is self-contained\n' "$name"
  fi
done

if [[ $failed -ne 0 ]]; then
  cat >&2 <<'MSG'

A referenced type with no definition makes EVERY entry point on that contract
uninvocable through the CLI, not just the ones using it. The usual cause is a
Rust type alias in a macro-visible position — ADR-038. Use a concrete SDK type
or a `#[contracttype]` of our own.
MSG
  exit 1
fi
