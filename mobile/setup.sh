#!/usr/bin/env bash
# Links the RustCanvas checkout the app builds with: ./setup.sh <path to rustcanvas>
# (needs the plugins/ folder: qr, secure, biometric, push)
set -euo pipefail
src="${1:?usage: setup.sh <path to a rustcanvas checkout>}"
src="$(cd "$src" && pwd)"
[ -d "$src/plugins/qr" ] || { echo "error: $src has no plugins/qr" >&2; exit 1; }
"$(dirname "$0")/check-rustcanvas.sh" "$src"
mkdir -p "$(dirname "$0")/vendor"
ln -sfn "$src" "$(dirname "$0")/vendor/rustcanvas"
