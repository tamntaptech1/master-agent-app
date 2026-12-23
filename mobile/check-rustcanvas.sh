#!/usr/bin/env bash
# The app is built with one RustCanvas commit (RUSTCANVAS_REV): ./check-rustcanvas.sh <path to the checkout>
# Another one on purpose (RustCanvas work): RUSTCANVAS_ANY=1. To move the pin, review the diff and write the new commit into RUSTCANVAS_REV.
set -euo pipefail
src="${1:?usage: check-rustcanvas.sh <path to a rustcanvas checkout>}"
[ "${RUSTCANVAS_ANY:-}" = 1 ] && exit 0
want="$(tr -d '[:space:]' < "$(dirname "$0")/RUSTCANVAS_REV")"
got="$(git -C "$src" rev-parse HEAD)"
[ "$got" = "$want" ] || { echo "error: $src is at $got, the app is built with $want (git -C $src checkout $want)" >&2; exit 1; }
[ -z "$(git -C "$src" status --porcelain)" ] || { echo "error: $src has changes of its own" >&2; exit 1; }
