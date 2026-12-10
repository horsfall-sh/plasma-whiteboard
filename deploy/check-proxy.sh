#!/bin/sh
# Ship-time check: the proxy in front of the relay must overwrite any
# X-Forwarded-For the client sent, because the relay (WB_TRUST_PROXY=1)
# trusts the last entry for its per-address limits.
# Only an uncommented line inside the site block that proxies to the relay counts;
# a commented-out line or another site's block does not.
# usage: sh deploy/check-proxy.sh user@server [caddyfile]
set -eu
host=${1:?usage: check-proxy.sh user@server [caddyfile]}
caddyfile=${2:-/etc/caddy/Caddyfile}
ssh=${CHECK_PROXY_SSH:-ssh}

# `cat` and the path as one safely single-quoted remote command.
quoted=$(printf '%s' "$caddyfile" | sed "s/'/'\\\\''/g")

# stdin: a config with # comments. Exit 0 when a top-level block both proxies to the
# relay (:8787) and carries the replace line. $1 is the awk regex for the relay line,
# $2 the one for the replace line.
block_has() {
  awk -v rp="$1" -v xf="$2" '
    { sub(/(^|[[:space:]])#.*/, ""); line = $0 }
    {
      if (depth == 0) { seen_rp = 0; seen_xf = 0 }
      if (depth >= 1) {
        if (line ~ rp) seen_rp = 1
        if (line ~ xf) seen_xf = 1
      }
      o = gsub(/\{/, "{", line); c = gsub(/\}/, "}", line)
      depth += o - c
      if (depth == 0 && seen_rp && seen_xf) found = 1
    }
    END { exit found ? 0 : 1 }'
}

if "$ssh" "$host" "cat -- '$quoted'" 2>/dev/null |
  block_has 'reverse_proxy[[:space:]]+[^[:space:]]*:8787' \
    '^[[:space:]]*header_up[[:space:]]+X-Forwarded-For[[:space:]]+\\{remote_host\\}[[:space:]]*$'; then
  echo "proxy ok: $caddyfile replaces X-Forwarded-For"
elif "$ssh" "$host" "cat /etc/nginx/conf.d/*.conf /etc/nginx/sites-enabled/* 2>/dev/null" |
  block_has 'proxy_pass[[:space:]]+http://[^[:space:]]*:8787' \
    '^[[:space:]]*proxy_set_header[[:space:]]+X-Forwarded-For[[:space:]]+\\$remote_addr;[[:space:]]*$'; then
  echo "proxy ok: nginx replaces X-Forwarded-For"
else
  echo "refusing to ship: no X-Forwarded-For replace line in the whiteboard site block" >&2
  echo "of $caddyfile (Caddy: header_up X-Forwarded-For {remote_host}) or the nginx" >&2
  echo "config (proxy_set_header X-Forwarded-For \$remote_addr;). See deploy/HOST.example.md." >&2
  exit 1
fi
