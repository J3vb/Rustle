#!/usr/bin/env bash
# Signs a release APK with a key made on the spot, by the very commands the
# release workflow uses with the real key. CI runs it, so a mistake in those
# commands shows up before a tag is pushed.
#   scripts/android-sign-rehearsal.sh <unsigned.apk> <signed.apk>
set -euo pipefail

unsigned="$(realpath "$1")"
signed="$(realpath -m "$2")"
cd "$(dirname "${BASH_SOURCE[0]}")/.."
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

RUSTLE_KEY_ONLY=1 bash scripts/android-key.sh "$work/key" > /dev/null
yq '.jobs["sign-android"].steps[] | select(.name == "Sign the APK") | .run' .github/workflows/release.yml > "$work/sign.sh"
test -s "$work/sign.sh"
mkdir "$work/apk"
cp "$unsigned" "$work/apk/rustle-unsigned.apk"
cd "$work/apk"
RUSTLE_ANDROID_KEY="$(openssl base64 -A -in ../key/rustle-android.p12)" \
RUSTLE_ANDROID_KEY_PASSWORD="$(cat ../key/password.txt)" \
CERT_SHA256="$(cat ../key/fingerprint.txt)" \
  bash -e ../sign.sh
cp rustle.apk "$signed"
ls -l "$signed"
