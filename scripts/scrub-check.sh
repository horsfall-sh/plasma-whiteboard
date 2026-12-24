#!/bin/sh
# Scan the staged diff for things that must not go into a public repo. Exits non-zero on any hit.
# Private patterns (names, domains, ids: one extended regex per line, any letter case) are read from a file outside
# the repository: $WB_SCRUB_PATTERNS, or ~/.config/plasma-whiteboard/scrub-patterns. Without that file the check says
# so and does not call the diff clean. A gitignored .scrub-patterns.local in the clone is read as well.
cd "$(git rev-parse --show-toplevel)" || exit 2
diff=$(git diff --cached -U0 --no-color | grep -E '^\+' | grep -vE '^\+\+\+ ')
fail=0
hit() { echo "scrub-check: $1" >&2; fail=1; }
# IPv4 addresses other than 127.0.0.1 and 0.0.0.0 (version-like and example values are not special-cased)
printf '%s\n' "$diff" | grep -oE '([0-9]{1,3}\.){3}[0-9]{1,3}' | grep -vxE '127\.0\.0\.1|0\.0\.0\.0' | grep -q . && hit "IPv4 address in staged changes"
printf '%s\n' "$diff" | grep -qE 'BEGIN [A-Z ]*PRIVATE KEY' && hit "private key block"
printf '%s\n' "$diff" | grep -qE 'ssh-(ed25519|rsa) [A-Za-z0-9+/=]{20,}' && hit "ssh key body"

# patterns FILE: 0 when the file held at least one pattern and was used, 1 when there was nothing to use
patterns() {
    [ -r "$1" ] || return 1
    pats=$(grep -vE '^[[:space:]]*(#|$)' "$1") || return 1
    printf '%s\n' "$diff" | grep -qiE -e "$pats"
    case $? in
        0) hit "matches a private pattern from $1" ;;
        1) ;;
        *) hit "a pattern in $1 is not a valid regex, so the file was not checked" ;;
    esac
}
private=${WB_SCRUB_PATTERNS:-${XDG_CONFIG_HOME:-$HOME/.config}/plasma-whiteboard/scrub-patterns}
patterns .scrub-patterns.local
if patterns "$private"; then
    [ "$fail" = 0 ] && echo "scrub-check: clean"
else
    echo "scrub-check: PRIVATE PATTERNS NOT CHECKED: no patterns in $private" >&2
    [ "$fail" = 0 ] && echo "scrub-check: nothing found by the built-in patterns; private names were NOT checked"
fi
exit $fail
