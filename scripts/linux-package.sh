#!/usr/bin/env bash
# Puts the built app and what it needs into rustle-linux-x86_64.tar.gz (and its checksum).
set -euo pipefail
cd "$(dirname "$0")/.."

exe="${1:-target/release/rustle}"
name=rustle-linux-x86_64
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
dir="$work/$name"
mkdir "$dir"
install -m755 "$exe" "$dir/rustle"
install -m755 packaging/linux/install.sh "$dir/"
install -m644 packaging/linux/rustle.desktop packaging/linux/README.txt "$dir/"
install -m644 assets/icons/rustle-icon-256.png "$dir/rustle.png"
install -m644 LICENSE "$dir/Rustle-LICENSE.txt"
install -m644 assets/fonts/AtkinsonHyperlegible-LICENSE.txt assets/fonts/OpenDyslexic-LICENSE.txt "$dir/"
tar -C "$work" --owner=0 --group=0 -czf "$name.tar.gz" "$name"
sha256sum "$name.tar.gz" >"$name.tar.gz.sha256"
