#!/bin/sh
# Fails when a non-test include_bytes!/include_str! in the shipped crates reaches a path
# outside the directories the `make linux` Docker context tars (TAR_PATHS, passed as args).
# Sees only literal include_bytes!/include_str! (not include!, #[path], concat!/env! forms or
# build.rs). The one such use is relay/build.rs, which embeds relay/guides/: inside relay. Test-only code (from the first column-0 #[cfg(test)] mod on) is skipped: release builds never
# compile it. Usage: sh scripts/check-tar-includes.sh relay web page ... LICENSE NOTICE
set -eu
fail=0; n=0
for f in $(find relay/src page/src smooth/src crumple/src -name '*.rs' 2>/dev/null | sort); do
  dir=$(dirname "$f")
  for rel in $( awk 'prev ~ /^#\[cfg\(test\)\]/ && /^(pub )?mod /{exit} {print; prev=$0}' "$f" | tr '\n' ' ' |
      grep -oE 'include_(bytes|str)![(][[:space:]]*"[^"]+"' | sed -E 's/^[^"]*"//; s/"$//'); do
    n=$((n+1))
    top=$(cd "$dir" && p=$(cd "$(dirname "$rel")" && pwd)/$(basename "$rel"); echo "$p")
    root=$(pwd)
    case "$top" in "$root"/*) top=${top#"$root"/}; top=${top%%/*};; *) echo "FAIL $f: $rel leaves the repo" >&2; fail=1; continue;; esac
    [ -e "$root/$top" ] || { echo "FAIL $f: '$top' (from $rel) does not exist in the repo" >&2; fail=1; continue; }
    ok=0; for t in "$@"; do [ "$t" = "$top" ] && ok=1; done
    [ $ok = 1 ] || { echo "FAIL $f: include $rel needs '$top', not in the Docker tar list ($*)" >&2; fail=1; }
  done
done
[ $fail = 0 ] && echo "tar-includes ok: $n include path(s) all inside: $*"
exit $fail
