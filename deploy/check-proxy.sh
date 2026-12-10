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

# stdin: a config with # comments. Exit 0 when one innermost block (a Caddy reverse_proxy
# { } block, an nginx location { } block) proxies to the relay (:8787) and carries the
# replace line, and NO block that proxies to the relay lacks it. Flags are per block, so a
# proxy line in one block and a replace line in another do not add up, and one good block
# does not excuse a sibling that proxies without it (a spoofable path). nginx inheritance of a
# server-level proxy_set_header is not recognised: repeat it in each location, as the shipped
# conf does. $1 is the awk regex for the relay line, $2 the one for the replace line.
block_has() {
  awk -v rp="$1" -v xf="$2" '
    { sub(/(^|[[:space:]])#.*/, ""); line = $0 }
    {
      copy = line
      o = gsub(/\{/, "{", copy); c = gsub(/\}/, "}", copy)
      # A line that opens a block (`reverse_proxy host {`, `location / {`) belongs to
      # the block it opens; any other line to the block it is in.
      d = depth + ((o > c) ? 1 : 0)
      if (line ~ rp) seen_rp[d] = 1
      if (line ~ xf) seen_xf[d] = 1
      old = depth
      depth += o - c
      if (depth < 0) depth = 0
      # Every block this line closes is judged, then its flags are cleared.
      for (k = depth + 1; k <= old; k++) {
        if (seen_rp[k] && seen_xf[k]) found = 1
        if (seen_rp[k] && !seen_xf[k]) bad = 1
        seen_rp[k] = 0; seen_xf[k] = 0
      }
    }
    END { exit (found && !bad) ? 0 : 1 }'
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
