#!/bin/sh
# M3: deploy.sh and rollback.sh run their remote half under `set -eu`. A bare
# `[ -e x ] && cmd` or `command -v x && cmd` guard there is a trap: when the test is
# false the list's status is non-zero, and as the last statement of a block or function
# it aborts a first deploy (no .prev yet) or a host without SELinux. Every such guard
# must be an if-block. Usage: sh deploy/test-guards.sh [dir]
set -eu
dir="${1:-$(dirname "$0")}"
bad=0
for f in deploy.sh rollback.sh; do
  if grep -nE '^[[:space:]]*(\[ [^]]* \]|command -v [^;&|]*) && ' "$dir/$f"; then
    echo "FAIL: bare && guard in $f (use if ...; then ...; fi)" >&2
    bad=1
  fi
done
[ "$bad" = 0 ] && echo "ok: no bare && guards"
exit "$bad"
