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
# the bridge hands the relay the resolved path (no links, no "//"): the pattern below must match it
T=$(cd "$T" && pwd -P)
D=$T/.whiteboard
fails=0
ok()   { echo "ok   $1"; }
bad()  { echo "FAIL $1"; fails=$((fails + 1)); }
has()  { printf '%s' "$1" | grep -q -- "$2"; }
check() { if has "$2" "$3"; then ok "$1"; else bad "$1"; fi; }
# pids of the relays serving this run's data folder; /proc where there is no pgrep
relays() {
  if command -v pgrep >/dev/null 2>&1; then pgrep -f "local-serve --data $D"; return; fi
  for f in /proc/[0-9]*/cmdline; do
    tr '\0' ' ' 2>/dev/null < "$f" | grep -qF -- "local-serve --data $D" && { p=${f%/cmdline}; echo "${p#/proc/}"; }
  done
}
stop_relays() {
  for p in $(relays); do kill "$p" 2>/dev/null; done
  n=0
  while [ -n "$(relays)" ] && [ "$n" -lt 50 ]; do sleep 0.1; n=$((n + 1)); done
}
cleanup() {
  stop_relays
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
[ -n "$(relays)" ] && ok "B5 the running relay is found" || bad "B5 the running relay is found"
stop_relays
[ -z "$(relays)" ] && ok "B5 the relay is gone" || bad "B5 the relay is gone"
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

# A-281: a dense board (80 nodes, 150 edges, 6 nested frames) in one wb_diagram call, timed on
# whichever binary this run tests.
# Plain awk only (no "?:", no comparison inside printf): the awk of macOS refuses those.
DENSE=$(awk 'BEGIN {
  split("l r", S); split("t b", H)
  X[1] = -0.95; X[2] = 0.55; Y[1] = -0.45; Y[2] = 0.31
  n = 0; sep = ""
  printf("{\"nodes\":[")
  for (s = 1; s <= 2; s++) {
    x0 = X[s]
    printf("%s{\"name\":\"%s\",\"shape\":\"frame\",\"x\":%.3f,\"y\":-0.52,\"w\":1.42,\"h\":1.6}", sep, S[s], x0)
    sep = ","
    for (h = 1; h <= 2; h++) {
      y0 = Y[h]
      printf(",{\"name\":\"%s%s\",\"shape\":\"frame\",\"x\":%.3f,\"y\":%.3f,\"w\":1.34,\"h\":0.72}", S[s], H[h], x0 + 0.04, y0)
      for (i = 0; i < 20; i++) {
        id = S[s] H[h] i
        name[n] = id
        n++
        printf(",{\"name\":\"%s\",\"x\":%.3f,\"y\":%.3f,\"w\":0.16,\"h\":0.07}", id, x0 + 0.09 + (i % 4) * 0.32, y0 + 0.07 + int(i / 4) * 0.125)
      }
    }
  }
  printf("],\"edges\":[")
  sep = ""
  for (e = 0; e < 150; e++) {
    a = e; hop = 1
    if (e >= 80) { a = e - 80; hop = 4 }
    b = (a + hop) % 80
    printf("%s{\"from\":\"%s\",\"to\":\"%s\"}", sep, name[a], name[b])
    sep = ","
  }
  printf("]}")
}')
# seconds with nanoseconds; a date without %N gives whole seconds
now() { date +%s.%N | sed 's/\.[^0-9]*$//'; }
t0=$(now)
out=$( { echo "$INIT"; call 2 wb_create '{"name":"dense"}'; call 3 wb_diagram "$DENSE"; } | "$BIN" local-mcp --data "$D" )
t1=$(now)
if has "$out" '"isError":true'; then bad "D1 the dense board is built"; else check "D1 the dense board is built" "$out" '"id":3'; fi
echo "TIMING dense 80 nodes/150 edges/6 frames, create + one wb_diagram, $BIN: $(awk "BEGIN { printf \"%.2f\", $t1 - $t0 }") s"

# the version is printed and nothing starts; anything unknown is refused
v=$("$BIN" --version); rc=$?
[ "$rc" -eq 0 ] && has "$v" '^wb-relay [0-9]' && ok "V1 --version prints and leaves" || bad "V1 --version: exit $rc, said $v"
"$BIN" --verison >"$T/arg.out" 2>&1
rc=$?
[ "$rc" -eq 2 ] && ok "V2 an unknown argument exits 2" || bad "V2 exit was $rc, wanted 2"
stop_relays
[ -z "$(relays)" ] && ok "no local-serve is left running" || bad "no local-serve is left running"
echo "local-e2e: $fails failure(s)"
[ "$fails" -eq 0 ]
