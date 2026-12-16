#!/bin/sh
# A-265: the local whiteboard end to end, with no code and no admission step.
# Starts the real bridge (`wb-relay local-mcp`), which starts the relay in --local mode,
# and talks to it over stdio the way Claude Code does. Usage: scripts/local-e2e.sh [path/to/wb-relay]
set -u
BIN=${1:-relay/target/release/wb-relay}
[ -x "$BIN" ] || BIN=relay/target/debug/wb-relay
[ -x "$BIN" ] || { echo "no wb-relay binary: build it first (make relay)" >&2; exit 2; }
BIN=$(cd "$(dirname "$BIN")" && pwd)/$(basename "$BIN")
T=$(mktemp -d "${TMPDIR:-/tmp}/wb-local-e2e.XXXXXX")
D=$T/.whiteboard
fails=0
ok()   { echo "ok   $1"; }
bad()  { echo "FAIL $1"; fails=$((fails + 1)); }
has()  { printf '%s' "$1" | grep -q -- "$2"; }
check() { if has "$2" "$3"; then ok "$1"; else bad "$1"; fi; }
cleanup() {
  for p in $(pgrep -f "local-serve --data $D" 2>/dev/null); do kill "$p" 2>/dev/null; done
  rm -rf "$T"
}
trap cleanup EXIT INT TERM

INIT='{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"e2e","version":"0"}}}'
call() { printf '{"jsonrpc":"2.0","id":%s,"method":"tools/call","params":{"name":"%s","arguments":%s}}\n' "$1" "$2" "$3"; }
DRAW='{"nodes":[{"name":"a","text":"Alpha"},{"name":"b","text":"Beta"}],"edges":[{"from":"a","to":"b"}]}'

# B1: initialize, no code, instructions say so; the tools are listed.
out=$( { echo "$INIT"; echo '{"jsonrpc":"2.0","id":2,"method":"tools/list"}'; } | "$BIN" local-mcp --data "$D" )
check "B1 initialize answers" "$out" '"protocolVersion"'
check "B1 instructions say never ask for a code" "$out" 'Never ask the user for a code'
check "B1 tools: wb_create and wb_save listed" "$out" 'wb_save'
if has "$out" 'wb_join'; then bad "B1 wb_join is not offered"; else ok "B1 wb_join is not offered"; fi

# B2: create, draw, save, in one session. Nothing asked of the user.
out=$( { echo "$INIT"; call 2 wb_create '{"name":"demo"}'; call 3 wb_diagram "$DRAW"; call 4 wb_save '{}'; } | "$BIN" local-mcp --data "$D" )
check "B2 board created" "$out" '"id":2'
if has "$out" '"isError":true'; then bad "B2 no tool answered with an error"; else ok "B2 no tool answered with an error"; fi

# B3: the store on disk.
[ -f "$D/boards/demo.wb.json" ] && ok "B3 boards/demo.wb.json exists" || bad "B3 boards/demo.wb.json exists"
mode=$(stat -c %a "$D/secrets" 2>/dev/null || stat -f %Lp "$D/secrets")
[ "$mode" = 700 ] && ok "B3 secrets/ is 0700" || bad "B3 secrets/ is 0700 (is $mode)"
grep -q '^\*$' "$D/.gitignore" && ok "B3 .gitignore ignores everything" || bad "B3 .gitignore ignores everything"
before=$(cksum < "$D/boards/demo.wb.json")

# B4: the relay stays up past the bridge; a new bridge opens the same board and it reads the same.
out=$( { echo "$INIT"; call 2 wb_open '{"name":"demo"}'; call 3 wb_read '{}'; } | "$BIN" local-mcp --data "$D" )
check "B4 reopened with no code" "$out" '"id":2'
check "B4 the drawing is there" "$out" 'Alpha'

# B5: the board reloads identical after the relay is gone.
for p in $(pgrep -f "local-serve --data $D" 2>/dev/null); do kill "$p" 2>/dev/null; done
sleep 1
out=$( { echo "$INIT"; call 2 wb_open '{"name":"demo"}'; call 3 wb_read '{}'; call 4 wb_save '{}'; } | "$BIN" local-mcp --data "$D" )
check "B5 after a relay restart the drawing is back" "$out" 'Beta'
after=$(cksum < "$D/boards/demo.wb.json")
[ "$before" = "$after" ] && ok "B5 the saved file is identical" || bad "B5 the saved file is identical"

# B6: export lands in exports/.
out=$( { echo "$INIT"; call 2 wb_open '{"name":"demo"}'; call 3 wb_export '{}'; } | "$BIN" local-mcp --data "$D" )
n=$(ls "$D/exports" 2>/dev/null | grep -c '\.svg$')
[ "$n" -ge 1 ] && ok "B6 an export is in exports/" || bad "B6 an export is in exports/"

# B6b: render returns a PNG as image content and saves exports/NAME.png.
out=$( { echo "$INIT"; call 2 wb_open '{"name":"demo"}'; call 3 wb_render '{"file":"look"}'; } | "$BIN" local-mcp --data "$D" )
check "B6b render answers an image" "$out" '"mimeType":"image/png"'
[ "$(head -c 4 "$D/exports/look.png" 2>/dev/null | tail -c 3)" = "PNG" ] && ok "B6b exports/look.png is a PNG" || bad "B6b exports/look.png is a PNG"

# B7: two bridges at once on one board, each its own name.
mkfifo "$T/in1" 2>/dev/null
"$BIN" local-mcp --data "$D" --board demo < "$T/in1" > "$T/out1" &
b1=$!
exec 7> "$T/in1"
echo "$INIT" >&7
out=$( { echo "$INIT"; call 2 wb_open '{"name":"demo"}'; call 3 wb_read '{}'; } | "$BIN" local-mcp --data "$D" )
check "B7 a second bridge joins the same board" "$out" 'Alpha'
exec 7>&-
wait $b1 2>/dev/null

# Path names cannot climb out.
out=$( { echo "$INIT"; call 2 wb_create '{"name":"../evil"}'; } | "$BIN" local-mcp --data "$D" )
check "names cannot climb out of boards/" "$out" '"isError":true'
[ -e "$T/evil.wb.json" ] && bad "nothing written outside" || ok "nothing written outside"

# A-269: the lab relay's startup checks, on the real binary.
env WB_TRUST_PROXY=1 WB_ADDR=0.0.0.0:0 WB_DB="$T/lab1.db" "$BIN" >"$T/lab1.out" 2>&1
rc=$?
[ "$rc" -eq 2 ] && ok "C1 proxy trust on a public address with no networks exits 2" || bad "C1 exit was $rc, wanted 2"
check "C1 and says what to set" "$(cat "$T/lab1.out")" 'needs WB_TRUSTED_PROXIES'
env WB_TRUSTED_PROXIES=nope WB_ADDR=127.0.0.1:0 WB_DB="$T/lab2.db" "$BIN" >"$T/lab2.out" 2>&1
rc=$?
[ "$rc" -eq 2 ] && ok "C2 a bad network list exits 2" || bad "C2 exit was $rc, wanted 2"
check "C2 and names the setting" "$(cat "$T/lab2.out")" 'WB_TRUSTED_PROXIES'
env WB_TRUSTED_PROXIES=0.0.0.0/0 WB_ADDR=127.0.0.1:0 WB_DB="$T/lab4.db" "$BIN" >"$T/lab4.out" 2>&1
rc=$?
[ "$rc" -eq 2 ] && ok "C4 a /0 network exits 2 without the opt-in" || bad "C4 exit was $rc, wanted 2"
env WB_TRUSTED_PROXIES=10.0.0.1/ WB_ADDR=127.0.0.1:0 WB_DB="$T/lab5.db" "$BIN" >"$T/lab5.out" 2>&1
rc=$?
[ "$rc" -eq 2 ] && ok "C5 a trailing slash exits 2" || bad "C5 exit was $rc, wanted 2"
env WB_TRUST_PROXY=1 WB_TRUSTED_PROXIES=10.0.0.0/8 WB_ADDR=0.0.0.0:0 WB_DB="$T/lab3.db" "$BIN" >"$T/lab3.out" 2>&1 &
lp=$!
sleep 2
if kill -0 "$lp" 2>/dev/null; then ok "C3 with the networks set it starts and keeps running"; else bad "C3 it exited: $(head -c 200 "$T/lab3.out")"; fi
kill "$lp" 2>/dev/null
wait "$lp" 2>/dev/null

echo "local-e2e: $fails failure(s)"
[ "$fails" -eq 0 ]
