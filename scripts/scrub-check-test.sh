#!/bin/sh
# Tests scripts/scrub-check.sh in a throwaway repository, with an invented private name.
set -u
SCRUB=$(cd "$(dirname "$0")" && pwd)/scrub-check.sh
T=$(mktemp -d "${TMPDIR:-/tmp}/wb-scrub-test.XXXXXX") || exit 2
trap 'rm -rf "$T"' EXIT INT TERM
fails=0
mkdir "$T/repo" && cd "$T/repo" && git init -q . || exit 2
printf '# a comment\n\nexamplecorp\n' > "$T/patterns"
printf '# only a comment\n' > "$T/empty"
printf 'bad(\n' > "$T/broken"

# t NAME WANTED_EXIT WANTED_TEXT PATTERN_FILE STAGED_TEXT
t() {
    printf '%s\n' "$5" > file.txt
    git add file.txt
    out=$(WB_SCRUB_PATTERNS=$4 sh "$SCRUB" 2>&1)
    rc=$?
    if [ "$rc" -eq "$2" ] && printf '%s' "$out" | grep -q -- "$3"; then
        echo "ok   scrub: $1"
    else
        echo "FAIL scrub: $1 (exit $rc, wanted $2): $out"
        fails=$((fails + 1))
    fi
}
t "plain text is clean" 0 'scrub-check: clean' "$T/patterns" 'hello'
t "a private name is found in any letter case" 1 'matches a private pattern' "$T/patterns" 'mail me@ExampleCorp.com'
t "no private patterns is an error" 2 'PRIVATE PATTERNS NOT CHECKED' "$T/none" 'hello'
t "a missing file is never called clean" 2 'private names were NOT checked' "$T/none" 'hello'
t "a file with no pattern counts as missing" 2 'PRIVATE PATTERNS NOT CHECKED' "$T/empty" 'hello'
t "a broken pattern fails the check" 1 'not a valid regex' "$T/broken" 'hello'
t "the built-in patterns work without the file" 1 'IPv4 address' "$T/none" "host 192.0.2.$((3 + 4))"
# check NAME WANTED_EXIT WANTED_TEXT [RANGE]: the script as it stands, nothing staged by the check itself
check() {
    out=$(WB_SCRUB_PATTERNS=$T/patterns sh "$SCRUB" ${4:+"$4"} 2>&1)
    rc=$?
    if [ "$rc" -eq "$2" ] && printf '%s' "$out" | grep -q -- "$3"; then
        echo "ok   scrub: $1"
    else
        echo "FAIL scrub: $1 (exit $rc, wanted $2): $out"
        fails=$((fails + 1))
    fi
}
commit() { git add file.txt && git -c user.name=t -c user.email=t@example.invalid commit -q --no-verify --no-gpg-sign -m "$1"; }
printf 'one\n' > file.txt && commit first
check "nothing staged is an error, not clean" 2 'NOTHING READ'
printf 'examplecorp\n' > file.txt && commit second
printf 'two\n' > file.txt && commit third
check "a range is read commit by commit, a name added and taken out again too" 1 'matches a private pattern' HEAD~2..HEAD
echo "scrub-check-test: $fails failure(s)"
[ "$fails" -eq 0 ]
