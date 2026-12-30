#!/usr/bin/env bash
# Installs Rustle for this user only, no root needed. "install.sh remove" takes it away
# again; your mail and settings stay.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
bin="$HOME/.local/bin"
data="${XDG_DATA_HOME:-$HOME/.local/share}"
desktop="$data/applications/rustle.desktop"
icon="$data/icons/hicolor/256x256/apps/rustle.png"

if [ "${1:-}" = "remove" ]; then
  rm -f "$bin/rustle" "$desktop" "$icon"
  echo "Rustle is removed. Your mail and settings are still there."
  exit 0
fi

install -Dm755 "$here/rustle" "$bin/rustle"
install -Dm644 "$here/rustle.png" "$icon"
mkdir -p "$(dirname "$desktop")"
# The full path: ~/.local/bin is not always on the PATH of the desktop.
exec_path="${bin//\\/\\\\}"
while IFS= read -r line; do
  [ "$line" = "Exec=rustle %u" ] && line="Exec=\"$exec_path/rustle\" %u"
  printf '%s\n' "$line"
done <"$here/rustle.desktop" >"$desktop"
command -v update-desktop-database >/dev/null && update-desktop-database "$data/applications" || true
echo "Rustle is installed. Start it from your app menu."
