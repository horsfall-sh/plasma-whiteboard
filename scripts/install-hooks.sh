#!/bin/sh
# Install the pre-commit scrub check into this clone.
cd "$(git rev-parse --show-toplevel)" || exit 1
# Nothing staged (an amend of the message only) means nothing for the hook to read, so it does not call the check.
printf '#!/bin/sh\ngit diff --cached --quiet && exit 0\nexec sh scripts/scrub-check.sh\n' > .git/hooks/pre-commit
chmod +x .git/hooks/pre-commit scripts/scrub-check.sh
echo "installed .git/hooks/pre-commit"
