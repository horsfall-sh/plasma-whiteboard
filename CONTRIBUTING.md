# Contributing

Whiteboard is licensed under AGPL-3.0-only (see `LICENSE`). The copyright holder, James Horsfall, also
offers commercial licences.

Before a contribution can be merged, the contributor signs the individual Contributor Licence Agreement
in `CLA.md` (a template, pending legal review). It keeps your copyright, licenses your work to the project,
and lets the copyright holder relicense contributions under any terms, including proprietary ones.

How to contribute:

1. Open an issue or message the author first for anything larger than a small fix.
2. Keep a change to one purpose. Run `make test` and `sh scripts/scrub-check.sh` before you send it (it reads what is staged; `sh scripts/scrub-check.sh main..HEAD` reads your commits). It needs a file of private patterns, one regex per line, named by `WB_SCRUB_PATTERNS`, and fails without one.
3. Do not add telemetry, trackers or third-party scripts. The page is served with a strict CSP.
4. Do not add a dependency whose licence is not compatible with AGPL-3.0 (for example GPL-2.0-only,
   proprietary, SSPL or unknown). After any change to a lock file, run `python3 scripts/third-party-notices.py`
   (Python 3.11 or newer) and commit `relay/THIRD-PARTY-NOTICES.txt`; a relay test fails until you do.
5. State in the pull request that you have signed `CLA.md`.

Contact: james@quixoticv.io
