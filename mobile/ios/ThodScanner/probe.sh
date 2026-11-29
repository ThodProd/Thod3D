#!/usr/bin/env bash
set -euo pipefail

cd -- "$(dirname -- "$0")"

swiftly_env="${SWIFTLY_HOME_DIR:-$HOME/.local/share/swiftly}/env.sh"
if [[ -f "$swiftly_env" ]]; then
    source "$swiftly_env"
fi
export PATH="$HOME/.local/bin:$PATH"
xtool_bin="${XTOOL_BIN:-xtool}"

case "${1:-build}" in
    build) exec "$xtool_bin" dev build ;;
    install) exec "$xtool_bin" dev run --usb ;;
    *) printf 'Usage: bash probe.sh [build|install]\n' >&2; exit 2 ;;
esac
