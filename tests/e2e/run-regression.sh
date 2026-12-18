#!/bin/bash
# Run the A-297 regression specs against a local relay on a throwaway database, or a live URL.
#   tests/e2e/run-regression.sh [spec ...]      (default: every tests/e2e/regression/*.spec.mjs)
#   WB_URL=<live url> tests/e2e/run-regression.sh   points the same specs at a live site (no local relay)
# Needs node with playwright-core (NODE_PATH) and Chromium; run the wasm make target first for a local relay.
set -u
here=$(cd "$(dirname "$0")" && pwd); root=$(cd "$here/../.." && pwd)
specs=("$@"); [ ${#specs[@]} -gt 0 ] || specs=("$here"/regression/*.spec.mjs)
rc=0
if [ -n "${WB_URL:-}" ]; then base=$WB_URL; else
  port=${WB_TEST_PORT:-8799}; tmp=$(mktemp -d) || exit 2
  trap 'kill "${rp:-}" 2>/dev/null; wait "${rp:-}" 2>/dev/null; rm -rf -- "$tmp"' EXIT
  (cd "$root/relay" && cargo build -q --release) || exit 2
  (cd "$root/relay" && WB_ADDR=127.0.0.1:$port WB_DB="$tmp/wb.db" WB_WEB_DIR=../web exec ./target/release/wb-relay) > "$tmp/relay.log" 2>&1 &
  rp=$!
  for _ in $(seq 1 50); do curl -fsS -o /dev/null "http://127.0.0.1:$port/healthz" 2>/dev/null && break; sleep 0.2; done
  base=http://127.0.0.1:$port
fi
for s in "${specs[@]}"; do
  [ -f "$s" ] || s="$here/regression/$s.spec.mjs"
  echo "== $(basename "$s")"; node "$s" "$base" || rc=1
done
echo "SUMMARY: specs=${#specs[@]} rc=$rc"
exit $rc
