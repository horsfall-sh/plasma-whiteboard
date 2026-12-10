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

# Mixed blocks: a good proxy block does not excuse a sibling that proxies without the line.
cat >"$d/mixed" <<'EOF2'
whiteboard.example.com {
    handle /ws {
        reverse_proxy 127.0.0.1:8787 {
            header_up X-Forwarded-For {remote_host}
        }
    }
    handle {
        reverse_proxy 127.0.0.1:8787
    }
}
EOF2
check "a good block does not excuse a bare sibling (Caddy)" 1 "$d/mixed"

# The replace line in a different block than the proxy line does not count.
cat >"$d/split" <<'EOF2'
whiteboard.example.com {
    reverse_proxy 127.0.0.1:8787
    handle /x {
        reverse_proxy 127.0.0.1:9000 {
            header_up X-Forwarded-For {remote_host}
        }
    }
}
EOF2
check "the replace line in another block is not enough (Caddy)" 1 "$d/split"

cat >"$d/twogood" <<'EOF2'
whiteboard.example.com {
    handle /ws {
        reverse_proxy 127.0.0.1:8787 {
            header_up X-Forwarded-For {remote_host}
        }
    }
    handle {
        reverse_proxy 127.0.0.1:8787 {
            header_up X-Forwarded-For {remote_host}
        }
    }
}
EOF2
check "two good blocks pass (Caddy)" 0 "$d/twogood"

# nginx: the checker reads /etc/nginx; the stub runs the command here, so give it a root.
ng() { # name want file ; runs check-proxy with a Caddyfile that does not exist so nginx is tried
  mkdir -p "$d/etc/nginx/conf.d"
  cp "$3" "$d/etc/nginx/conf.d/w.conf"
  cat >"$d/ssh2" <<STUB
#!/bin/sh
shift
case "\$1" in
  cat\ --*) exit 1 ;;
  *) exec sh -c "cat $d/etc/nginx/conf.d/*.conf" ;;
esac
STUB
  chmod +x "$d/ssh2"
  CHECK_PROXY_SSH="$d/ssh2" sh "$here/check-proxy.sh" h "$d/none" >/dev/null 2>&1
  got=$?
  if [ "$got" -ne "$2" ]; then echo "FAIL $1: exit $got, want $2"; fail=1; else echo "ok   $1"; fi
}
ng "the shipped nginx site passes" 0 "$here/nginx-whiteboard.conf"
cat >"$d/ng-mixed" <<'EOF2'
server {
    listen 443 ssl;
    location = /ws {
        proxy_pass http://127.0.0.1:8787;
        proxy_set_header X-Forwarded-For $remote_addr;
    }
    location / {
        proxy_pass http://127.0.0.1:8787;
        proxy_set_header Host $host;
    }
}
EOF2
ng "a bare nginx location beside a good one is refused" 1 "$d/ng-mixed"

# a path with a quote and a space must stay one argument, not run anything
touch "$d/pwned-marker-absent"
CHECK_PROXY_SSH="$d/ssh" sh "$here/check-proxy.sh" h "$d/x'; touch $d/pwned; '" >/dev/null 2>&1
if [ -e "$d/pwned" ]; then echo "FAIL path was interpreted by the shell"; fail=1; else echo "ok   a hostile path stays a path"; fi
exit $fail
