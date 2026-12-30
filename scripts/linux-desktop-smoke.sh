#!/usr/bin/env bash
# Starts the built app in demo mode on a virtual screen and checks that its window appears.
# Needs xvfb, x11-utils and mesa-vulkan-drivers.
set -euo pipefail

exe="$(realpath "$1")"
work="$(mktemp -d)"
mkdir -m 700 "$work/run"
export DISPLAY=:93 RUSTLE_HOME="$work/home" XDG_RUNTIME_DIR="$work/run" ZED_ALLOW_EMULATED_GPU=1
unset WAYLAND_DISPLAY

Xvfb "$DISPLAY" -screen 0 1400x900x24 >/dev/null 2>&1 &
screen=$!
app=""
trap 'kill $app $screen 2>/dev/null || true; rm -rf "$work"' EXIT
sleep 2

"$exe" --demo >"$work/app.log" 2>&1 &
app=$!
for _ in $(seq 1 60); do
  if xwininfo -root -tree | grep -q 'Rustle'; then
    echo "The Rustle window opened."
    exit 0
  fi
  kill -0 "$app" 2>/dev/null || break
  sleep 1
done
cat "$work/app.log"
echo "Rustle opened no window"
exit 1
