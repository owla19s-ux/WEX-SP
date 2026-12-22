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
runtime research-estimate grid
timeout 30s "$WEX_RUNTIME" "$run" research-local grid 1 --batches 2 --progress 2> "$run/progress.jsonl"
runtime research-estimate grid --from-progress < "$run/progress.jsonl"
runtime research-window grid 3
runtime research-select grid < docs/research/select.json > "$run/candidates.jsonl"
test "$(wc -l < "$run/candidates.jsonl")" -eq 2
runtime research-replay grid < "$run/candidates.jsonl"
runtime research-verify grid full 1
runtime research-verify-status grid full
runtime research-verify grid full --checkpoint-every 2 --progress
runtime research-verify-selected grid subset < docs/research/select.json
runtime research-space
printf 'PASS offline four-case check\n'
