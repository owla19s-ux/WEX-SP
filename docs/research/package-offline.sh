#!/usr/bin/env bash
# Build a local Linux bundle. Never overwrite an existing destination.
set -euo pipefail
if [[ $# != 1 || -z $1 ]]; then
    echo "usage: bash docs/research/package-offline.sh NEW_DIRECTORY" >&2
    exit 2
fi
out=$(realpath -ms -- "$1")
cd "$(dirname "$0")/../.."
if [[ -z ${WEX_RUNTIME:-} ]]; then
    cargo build --locked --offline --release -p wex-runtime
    WEX_RUNTIME="$PWD/wex-server/target/release/wex-runtime"
fi
test -x "$WEX_RUNTIME"
mkdir -- "$out"
mkdir "$out/docs" "$out/docs/research"
install -m 755 "$WEX_RUNTIME" "$out/wex-runtime"
cp docs/research/{check-offline.sh,desk.py,desk.html,queue.md,grid.json,select.json,sweep65.json,edges.json,edges-packed.json,queue.json,layout.json,pool.json} "$out/docs/research/"
cat > "$out/check.sh" <<'CHECK'
#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
export WEX_RUNTIME="$PWD/wex-runtime"
bash docs/research/check-offline.sh
CHECK
chmod +x "$out/check.sh"
printf 'Linux %s\n' "$(uname -m)" > "$out/platform.txt"
printf 'Created %s\nRun bash check.sh inside the copied directory.\n' "$out"
