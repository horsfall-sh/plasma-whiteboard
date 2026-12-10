#!/bin/sh
# Ship-time check: the proxy in front of the relay must overwrite any
# X-Forwarded-For the client sent, because the relay (WB_TRUST_PROXY=1)
# trusts the last entry for its per-address limits.
# usage: sh deploy/check-proxy.sh user@server [caddyfile]
set -eu
host=${1:?usage: check-proxy.sh user@server [caddyfile]}
caddyfile=${2:-/etc/caddy/Caddyfile}
if ssh "$host" "grep -Eq 'header_up[[:space:]]+X-Forwarded-For[[:space:]]+\{remote_host\}' '$caddyfile'" 2>/dev/null; then
  echo "proxy ok: $caddyfile replaces X-Forwarded-For"
elif ssh "$host" "cat /etc/nginx/conf.d/*.conf /etc/nginx/sites-enabled/* 2>/dev/null | grep -Eq 'proxy_set_header[[:space:]]+X-Forwarded-For[[:space:]]+\\\$remote_addr;'"; then
  echo "proxy ok: nginx replaces X-Forwarded-For"
else
  echo "refusing to ship: no X-Forwarded-For replace line on $host (Caddy: 'header_up X-Forwarded-For {remote_host}' in $caddyfile; see deploy/Caddyfile.site)" >&2
  exit 1
fi
