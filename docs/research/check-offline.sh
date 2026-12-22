#!/usr/bin/env bash
# Four synthetic tasks only. Preserve the new directory even on failure.
set -euo pipefail
cd "$(dirname "$0")/../.."
if [[ -z ${WEX_RUNTIME:-} ]]; then
    cargo build --locked --offline -p wex-runtime
    WEX_RUNTIME="$PWD/wex-server/target/debug/wex-runtime"
fi
test -x "$WEX_RUNTIME"
run=$(mktemp -d)
printf 'Runtime directory: %s\n' "$run"
runtime() { "$WEX_RUNTIME" "$run" "$@"; }
runtime research-create grid < docs/research/grid.json
"$WEX_RUNTIME" "$run" graph-engine &
worker=$!
stop_worker() {
    kill "$worker" 2>/dev/null || true
    wait "$worker" 2>/dev/null || true
}
trap stop_worker EXIT
timeout 30s "$WEX_RUNTIME" "$run" research-run grid 1
stop_worker
trap - EXIT
runtime research-select grid < docs/research/select.json > "$run/candidates.jsonl"
test "$(wc -l < "$run/candidates.jsonl")" -eq 2
runtime research-replay grid < "$run/candidates.jsonl"
runtime research-verify grid full 1
runtime research-verify-status grid full
runtime research-verify grid full
runtime research-verify-selected grid subset < docs/research/select.json
runtime research-space
printf 'PASS offline four-case check\n'
