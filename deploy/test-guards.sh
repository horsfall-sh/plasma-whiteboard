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

# Offline run of rollback.sh: a fake ssh runs the remote half here, with the host paths
# moved into a temp dir and systemctl, curl, restorecon and sleep stubbed.
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
mkdir "$tmp/bin" "$tmp/root"
for c in systemctl curl restorecon sleep; do
  printf '#!/bin/sh\nexit 0\n' > "$tmp/bin/$c"
  chmod +x "$tmp/bin/$c"
done
cat > "$tmp/bin/ssh" <<EOF
#!/bin/sh
shift
printf '%s' "\$1" | sed -e "s#/usr/local/bin#$tmp/root#g" -e "s#/etc/systemd/system#$tmp/root#g" | PATH="$tmp/bin:\$PATH" sh
EOF
chmod +x "$tmp/bin/ssh"
run() { PATH="$tmp/bin:$PATH" sh "$dir/rollback.sh" host; }
if run >/dev/null 2>&1; then
  echo "FAIL: rollback.sh succeeded with no .prev" >&2
  bad=1
fi
echo new > "$tmp/root/wb-relay"
echo old > "$tmp/root/wb-relay.prev"
if run >/dev/null 2>&1 && [ "$(cat "$tmp/root/wb-relay")" = old ]; then
  echo "ok: rollback.sh restores .prev (offline)"
else
  echo "FAIL: rollback.sh did not restore .prev" >&2
  bad=1
fi
exit "$bad"
