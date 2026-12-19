#!/bin/sh
# 6.6 ship check: the RELEASE master-agent in a FRESH HOME, with a PATH that holds only the release binary, claude and a few system tools
# (no tmux, no python3, no skill folder, no iTerm), runs the 6.5 e2e: a real interactive claude master (haiku) + fake workers, and the
# hostile-rc test: a master chosen from the home screen under a zsh rc that puts the real claude's folder first still gets the MCP tools.
#
# OPTIONAL: scripts/ship-needed.sh says whether it is RECOMMENDED for a release (docs/release). It needs a quiet machine: when it fails under load
# (many claude sessions, a busy CPU), rerun it quiet before suspecting the code. From a master-agent window put the real claude first on PATH
# (the window's shim is the first claude there and does not run outside it).
#
#   scripts/ship-check.sh            build (release + the test binary), then run
#   scripts/ship-check.sh --no-build reuse what is built
#
# Env: CARGO_TARGET_DIR (default: <repo>/target)   CLAUDE_CONFIG_DIR (the login the real claude uses: see GAPS below)
#
# GAPS (printed at the end too):
#  * claude keeps its login in the macOS Keychain, under a name that depends on CLAUDE_CONFIG_DIR, and finds the keychain through
#    $HOME/Library/Keychains. A really fresh login is not possible without a person typing /login, so the fresh HOME gets ONE read-only-by-
#    convention symlink (Library/Keychains -> the real one) and CLAUDE_CONFIG_DIR points at the existing config dir. Nothing from it is
#    copied or printed. The master runs with --setting-sources project, so none of that config's settings, hooks or skills are loaded.
#  * the fake claude workers are python scripts (test scaffolding): their interpreter is named by an absolute path outside the PATH.
set -eu

ROOT=$(cd "$(dirname "$0")/.." && pwd)
TARGET=${CARGO_TARGET_DIR:-$ROOT/target}
export CARGO_TARGET_DIR="$TARGET"
BUILD=1
[ "${1:-}" = "--no-build" ] && BUILD=0

say() { printf 'ship-check: %s\n' "$*"; }
die() { printf 'ship-check: FAIL: %s\n' "$*" >&2; exit 1; }

CLAUDE=$(command -v claude) || die "no claude on PATH: nothing to run the master with"
REAL_HOME=$HOME
: "${CLAUDE_CONFIG_DIR:=}"
[ -n "$CLAUDE_CONFIG_DIR" ] || die "set CLAUDE_CONFIG_DIR to the config dir that holds the claude login (see GAPS)"
[ -d "$REAL_HOME/Library/Keychains" ] || die "no $REAL_HOME/Library/Keychains: claude's login is not reachable"

if [ "$BUILD" = 1 ]; then
  say "building the release binary and the e2e test binary (target $TARGET)"
  cargo build --release -p master-agent 2>&1 | tail -2
  cargo test -p master-agent --test mcp --no-run 2>"$TARGET/ship-check-build.log" || { cat "$TARGET/ship-check-build.log"; die "the test binary did not build"; }
fi
RELEASE="$TARGET/release/master-agent"
[ -x "$RELEASE" ] || die "no release binary at $RELEASE"
TESTBIN=$(sed -n 's/.*Executable tests\/mcp.rs (\(.*\)).*/\1/p' "$TARGET/ship-check-build.log" | tail -1)
[ -x "$TESTBIN" ] || die "cannot find the mcp test binary (looked in $TARGET/ship-check-build.log; run without --no-build)"

# a throwaway world
SHIP=$(mktemp -d /tmp/ma-ship.XXXXXX)
trap 'rm -rf "$SHIP"' EXIT INT TERM
FRESH_HOME="$SHIP/home"; BIN="$SHIP/bin"
mkdir -p "$FRESH_HOME/Library" "$BIN"
ln -s "$REAL_HOME/Library/Keychains" "$FRESH_HOME/Library/Keychains"
ln -s "$RELEASE" "$BIN/master-agent"
ln -s "$CLAUDE" "$BIN/claude"
for t in sh env git ls cat security sed cut stty rm; do   # security: claude reads its login from the macOS keychain through it; sed cut stty rm: the home-screen prompt loop (PROMPT_SCRIPT) calls them
  p=$(command -v "$t") || die "no $t on PATH"
  ln -s "$p" "$BIN/$t"
done

# what the PATH must NOT give: checked, not assumed
for t in tmux python3 python node master-agent-skill; do
  PATH="$BIN" command -v "$t" >/dev/null 2>&1 && die "$t is on the check PATH"
done
[ ! -e "$FRESH_HOME/.claude" ] || die "the fresh HOME has a .claude"
say "fresh HOME $FRESH_HOME; PATH holds: $(ls "$BIN" | tr '\n' ' ')"
say "release binary: $RELEASE ($(ls -l "$RELEASE" | awk '{print $5}') bytes)"

PY=/usr/bin/python3
[ -x "$PY" ] || die "no $PY for the fake workers"

say "running the 6.5 e2e (real claude haiku master, fake workers) and the hostile-rc master ..."
OUT="$SHIP/e2e.out"
set +e
env -i PATH="$BIN" HOME="$FRESH_HOME" CLAUDE_CONFIG_DIR="$CLAUDE_CONFIG_DIR" USER="${USER:-}" LANG="${LANG:-en_US.UTF-8}" \
  MA_SHIP_BIN="$BIN/master-agent" MA_FAKE_PYTHON="$PY" \
  "$TESTBIN" --ignored --nocapture --test-threads=1 real_interactive under_a_hostile_rc real_claude_trust_dialog >"$OUT" 2>&1
RC=$?
set -e
grep -E '^(test |master-agent binary|master ui|calls that quoted|EVIDENCE)' "$OUT" | sed 's/^/  /'
if [ "$RC" -ne 0 ]; then
  tail -30 "$OUT" | cut -c1-600
  die "the 6.5 e2e failed (exit $RC)"
fi
EV=/tmp/ma-mcp-fx-real-interactive/EVIDENCE.txt
[ -f "$EV" ] && sed 's/^/  evidence: /' "$EV" | cut -c1-400
# the daemon really ran the release binary from the check PATH
grep -q "binary: $BIN/master-agent" "$EV" || die "the e2e did not run the release binary"
# worker_keys answered a real claude's folder-trust question, on the release binary
KEV=/tmp/ma-mcp-fx-real-keys/EVIDENCE.txt
grep -q "binary: $BIN/master-agent" "$KEV" || die "the worker_keys e2e did not run the release binary"
grep -q "Yes, I trust this folder" "$KEV" || die "no evidence that the trust dialog was answered"
say "PASS"
say "GAPS: claude's login = existing CLAUDE_CONFIG_DIR + the Keychains symlink (a fresh login needs a person); fake workers need $PY by absolute path"
