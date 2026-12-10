#!/usr/bin/env bash
# Screenshot the app without touching the desktop session: run it inside a
# headless sway (own XDG_RUNTIME_DIR and Wayland socket), wait, grab with grim.
# Rendering still uses the real GPU through Vulkan.
#
#   scripts/screenshot.sh [binary] [out.png] [seconds]
#   defaults: target/release/deorbiting, screenshot.png, 10
#
# The app's log goes to <out.png>.log. Needs the dev shell's LD_LIBRARY_PATH
# (direnv / `nix develop`), or a `nix build` result, which is wrapped already.
set -euo pipefail

BIN=${1:-target/release/deorbiting}
OUT=$(realpath -m "${2:-screenshot.png}")
WAIT=${3:-10}

if ! command -v sway >/dev/null || ! command -v grim >/dev/null; then
	exec nix shell nixpkgs#sway nixpkgs#grim -c "$0" "$BIN" "$OUT" "$WAIT"
fi

RUNTIME=$(mktemp -d)
trap 'kill $APP $SWAY 2>/dev/null || true; wait 2>/dev/null || true; rm -rf "$RUNTIME"' EXIT

export XDG_RUNTIME_DIR=$RUNTIME
unset DISPLAY WAYLAND_DISPLAY
export WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 WLR_RENDERER=gles2
printf 'output HEADLESS-1 resolution 1600x1000\ndefault_border none\n' >"$RUNTIME/sway.cfg"

sway -c "$RUNTIME/sway.cfg" >"$RUNTIME/sway.log" 2>&1 &
SWAY=$!
APP=
for _ in $(seq 50); do
	SOCK=$(find "$RUNTIME" -maxdepth 1 -name 'wayland-[0-9]' -printf '%f\n' | head -1)
	[[ -n $SOCK ]] && break
	sleep 0.1
done
[[ -n ${SOCK:-} ]] || { echo "sway did not start:" >&2; cat "$RUNTIME/sway.log" >&2; exit 1; }
export WAYLAND_DISPLAY=$SOCK

"$BIN" >"$OUT.log" 2>&1 &
APP=$!
sleep "$WAIT"
kill -0 $APP 2>/dev/null || { echo "app exited early; see $OUT.log" >&2; exit 1; }
grim "$OUT"
echo "$OUT"
