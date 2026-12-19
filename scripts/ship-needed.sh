#!/bin/sh
# Is scripts/ship-check.sh RECOMMENDED for this release? It never runs the check; it only says whether to.
#
#   scripts/ship-needed.sh [FROM [TO]]   FROM defaults to the last v*.*.* tag, TO to HEAD
#
# RECOMMENDED when a file the check exercises changed in FROM..TO, or the installed claude is not the one docs/release/README.md names as
# the last one the check passed with. Otherwise: "not needed". Exit 0 either way (2: bad arguments or not a git checkout).
#
# The paths are what ship-check.sh runs: the release binary starting a real claude master through the PATH shim (crates/master-agent/src/main.rs),
# the flags and hooks it injects (ma-mcp, ma-guard/src, worker_tools.rs, events.rs), the screens it must tell apart (detect.rs and its fixtures),
# the MCP e2e it runs (tests/mcp.rs) and the script itself. Cargo.toml files do not count (the version bump touches ma-mcp's). Add a path here when ship-check starts to depend on more code.
set -eu

ROOT=$(cd "$(dirname "$0")/.." && pwd)
cd "$ROOT"
DOC=docs/release/README.md
PATHS="crates/ma-core/src/detect.rs
fixtures/screens
crates/ma-mcp
crates/ma-guard/src
crates/ma-master/src/events.rs
crates/ma-master/src/worker_tools.rs
crates/master-agent/src/main.rs
crates/master-agent/tests/mcp.rs
scripts/ship-check.sh"

FROM=${1:-}
TO=${2:-HEAD}
if [ -z "$FROM" ]; then
  FROM=$(git tag --list 'v[0-9]*.[0-9]*.[0-9]*' --sort=-v:refname | grep -E '^v[0-9]+\.[0-9]+\.[0-9]+$' | head -1) || true
  [ -n "$FROM" ] || { echo "ship-needed: no v*.*.* tag to compare with" >&2; exit 2; }
fi
git rev-parse -q --verify "$FROM^{commit}" >/dev/null || { echo "ship-needed: $FROM is not a commit" >&2; exit 2; }
git rev-parse -q --verify "$TO^{commit}" >/dev/null || { echo "ship-needed: $TO is not a commit" >&2; exit 2; }

# shellcheck disable=SC2086  # one path per line, none has a space
# Cargo.toml files are left out: every release bumps the version in crates/ma-mcp/Cargo.toml, which would make the verdict always yes
CHANGED=$(git diff --name-only "$FROM" "$TO" -- $PATHS ':(exclude,glob)**/Cargo.toml')
N=0; [ -z "$CHANGED" ] || N=$(printf '%s\n' "$CHANGED" | wc -l | tr -d ' ')

VERIFIED=$(sed -n 's/^Ship-check last passed with claude: *\([0-9][0-9.]*\).*/\1/p' "$DOC" 2>/dev/null | head -1)
INSTALLED=$(claude --version 2>/dev/null | awk 'NR==1{print $1}') || true

WHY=""
if [ "$N" -gt 0 ]; then
  WHY="$WHY
  - $N file(s) it covers changed in $FROM..$TO:
$(printf '%s\n' "$CHANGED" | head -12 | sed 's/^/      /')"
  [ "$N" -le 12 ] || WHY="$WHY
      ... and $((N - 12)) more"
fi
if [ -z "$VERIFIED" ]; then
  WHY="$WHY
  - no verified claude version is recorded in $DOC"
elif [ -z "$INSTALLED" ]; then
  WHY="$WHY
  - claude is not on PATH here: its version cannot be compared with the verified $VERIFIED (and the check cannot run here)"
elif [ "$INSTALLED" != "$VERIFIED" ]; then
  WHY="$WHY
  - installed claude $INSTALLED, the check last passed with $VERIFIED"
fi

if [ -n "$WHY" ]; then
  echo "ship-check: RECOMMENDED"
  printf '%s\n' "$WHY" | sed '1{/^$/d;}'
  echo "  run: CLAUDE_CONFIG_DIR=<login dir> scripts/ship-check.sh   (optional; if it fails under load, rerun it on a quiet machine before suspecting the code;"
  echo "       after a pass with a new claude, update the 'Ship-check last passed with claude' line in $DOC)"
else
  echo "ship-check: not needed: no path it covers changed ($FROM..$TO; claude ${INSTALLED:-?} is the last verified version)"
fi
