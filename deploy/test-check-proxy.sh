#!/bin/sh
# Tests for check-proxy.sh against fixture configs, with a stub in place of ssh.
# usage: sh deploy/test-check-proxy.sh
set -u
here=$(cd "$(dirname "$0")" && pwd)
d=$(mktemp -d "${TMPDIR:-/tmp}/cpx.XXXXXX")
trap 'rm -rf "$d"' EXIT
# The stub ignores the host and runs the remote command here; nginx globs point nowhere.
cat >"$d/ssh" <<'STUB'
#!/bin/sh
shift
exec sh -c "$1"
STUB
chmod +x "$d/ssh"
fail=0
check() { # name want(0|1) file
  CHECK_PROXY_SSH="$d/ssh" sh "$here/check-proxy.sh" h "$3" >/dev/null 2>&1
  got=$?
  if [ "$got" -ne "$2" ]; then echo "FAIL $1: exit $got, want $2"; fail=1; else echo "ok   $1"; fi
}
cp "$here/Caddyfile.site" "$d/good"
check "the shipped site block passes" 0 "$d/good"

cat >"$d/commented" <<'EOF2'
whiteboard.example.com {
    reverse_proxy 127.0.0.1:8787 {
        # header_up X-Forwarded-For {remote_host}
    }
}
EOF2
check "a commented-out line is not enough" 1 "$d/commented"

cat >"$d/other" <<'EOF2'
other.example.com {
    reverse_proxy 127.0.0.1:9000 {
        header_up X-Forwarded-For {remote_host}
    }
}
whiteboard.example.com {
    reverse_proxy 127.0.0.1:8787
}
EOF2
check "another site's line is not enough" 1 "$d/other"

cat >"$d/both" <<'EOF2'
other.example.com {
    header_up X-Forwarded-For {remote_host}
}
whiteboard.example.com {
    reverse_proxy 127.0.0.1:8787 {
        header_up X-Forwarded-For {remote_host}
    }
}
EOF2
check "the whiteboard block passes among others" 0 "$d/both"

# a path with a quote and a space must stay one argument, not run anything
touch "$d/pwned-marker-absent"
CHECK_PROXY_SSH="$d/ssh" sh "$here/check-proxy.sh" h "$d/x'; touch $d/pwned; '" >/dev/null 2>&1
if [ -e "$d/pwned" ]; then echo "FAIL path was interpreted by the shell"; fail=1; else echo "ok   a hostile path stays a path"; fi
exit $fail
