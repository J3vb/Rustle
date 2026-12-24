#!/usr/bin/env bash
# Makes the key that signs Rustle's Android app, once. Run it in Git Bash:
#   bash scripts/android-key.sh
#
# It puts the key and its password in a new folder, stores both as secrets of
# the "release" environment on GitHub (with the gh tool, signed in as the
# owner), and prints the fingerprint that belongs in android/release-cert.sha256.
# See docs/releasing.md, "The Android key".
set -euo pipefail
umask 077

repo="J3vb/Rustle"
out="${1:-$HOME/rustle-android-key}"

if [ -e "$out" ]; then
  echo "$out already exists. A new key means nobody can update the app they have, so nothing was changed." >&2
  exit 1
fi
mkdir -p "$out"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

KEY_PASSWORD="$(openssl rand -hex 24)"
export KEY_PASSWORD

cat > "$work/cert.cnf" <<'CNF'
[req]
prompt = no
distinguished_name = name
[name]
CN = Rustle
CNF
openssl req -x509 -newkey rsa:4096 -sha256 -days 18250 -config "$work/cert.cnf" \
  -keyout "$work/key.pem" -passout env:KEY_PASSWORD -out "$work/cert.pem" 2> "$work/log" || { cat "$work/log" >&2; exit 1; }
openssl pkcs12 -export -name rustle -inkey "$work/key.pem" -passin env:KEY_PASSWORD \
  -in "$work/cert.pem" -out "$out/rustle-android.p12" -passout env:KEY_PASSWORD
printf '%s\n' "$KEY_PASSWORD" > "$out/password.txt"
fingerprint="$(openssl x509 -in "$work/cert.pem" -outform DER | openssl dgst -sha256 -r | cut -d' ' -f1)"
printf '%s\n' "$fingerprint" > "$out/fingerprint.txt"

echo "The key is in $out"
echo "Copy that folder to a safe place that is not this PC. Without it, nobody can ever update the app they have."
echo
if [ "${RUSTLE_KEY_ONLY:-}" != 1 ] && command -v gh > /dev/null && gh auth status > /dev/null 2>&1; then
  openssl base64 -A -in "$out/rustle-android.p12" | gh secret set RUSTLE_ANDROID_KEY --repo "$repo" --env release
  printf '%s' "$KEY_PASSWORD" | gh secret set RUSTLE_ANDROID_KEY_PASSWORD --repo "$repo" --env release
  echo "Both secrets are on GitHub."
else
  openssl base64 -A -in "$out/rustle-android.p12" > "$out/secret-RUSTLE_ANDROID_KEY.txt"
  echo "The secrets are not on GitHub yet. Add them to the release environment by hand:"
  echo "  RUSTLE_ANDROID_KEY           the text in secret-RUSTLE_ANDROID_KEY.txt"
  echo "  RUSTLE_ANDROID_KEY_PASSWORD  the text in password.txt"
fi
echo
echo "Fingerprint (not a secret), for android/release-cert.sha256:"
echo "$fingerprint"
