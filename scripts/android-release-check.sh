#!/usr/bin/env bash
# Starts the release build on an emulator and looks if it asks for the first account.
# The release build is shrunk: code that is only looked up by name can be gone,
# and that shows when the app runs, not when it is built. The other emulator
# tests use the debug build, which is not shrunk. For CI (Linux with KVM):
#   scripts/android-release-check.sh <signed x86_64 apk>
set -euo pipefail

apk="$1"
app=com.j3vb.rustle
tools="$ANDROID_HOME/cmdline-tools/latest/bin"
image="system-images;android-34;default;x86_64"
adb="$ANDROID_HOME/platform-tools/adb"
# adb may still see the emulator of the tests before this one, so every adb call
# goes to this one.
port=5584
export ANDROID_SERIAL="emulator-$port"
work="$(mktemp -d)"
emulator=

finish() {
  code=$?
  if [ "$code" != 0 ]; then
    echo "== The log of the phone"
    timeout 20 "$adb" logcat -d 2> /dev/null | grep -E "E AndroidRuntime|FATAL|$app|linker|rustle" | tail -n 80 || true
  fi
  if [ -n "$emulator" ]; then
    kill "$emulator" 2> /dev/null || true
    wait "$emulator" 2> /dev/null || true
  fi
  rm -rf "$work"
  exit "$code"
}
trap finish EXIT

# within <seconds> <command>...: tries until it works.
within() {
  local end=$((SECONDS + $1))
  shift
  until "$@"; do
    [ "$SECONDS" -lt "$end" ] || return 1
    sleep 1
  done
}
booted() { [ "$(timeout 10 "$adb" shell getprop sys.boot_completed 2> /dev/null | tr -d '\r')" = 1 ]; }
# The app only asks for an account after the Rust core opened its store and found none.
first_screen_is_there() {
  "$adb" shell uiautomator dump /data/local/tmp/screen.xml > "$work/dump.log" 2>&1 || true
  timeout 10 "$adb" exec-out cat /data/local/tmp/screen.xml > "$work/screen.xml" 2> /dev/null || true
  grep -q "Add your mail" "$work/screen.xml"
}

(yes || true) | "$tools/sdkmanager" --install emulator platform-tools "$image" > "$work/sdk.log" 2>&1 || { tail -n 30 "$work/sdk.log"; exit 1; }
export ANDROID_AVD_HOME="$work"
echo no | "$tools/avdmanager" create avd --name release --package "$image" > /dev/null
"$ANDROID_HOME/emulator/emulator" -avd release -port "$port" -no-window -no-audio -no-boot-anim -no-snapshot \
  -gpu swiftshader_indirect > "$work/emulator.log" 2>&1 &
emulator=$!
within 240 booted || { echo "The emulator did not start"; tail -n 30 "$work/emulator.log"; exit 1; }
"$adb" install "$apk"
"$adb" logcat -c
"$adb" shell am start -W -n "$app/.MainActivity"
if ! within 60 first_screen_is_there; then
  echo "No \"Add your mail\" on the screen, only this:"
  cat "$work/screen.xml" || true
  echo "== What reading the screen said"
  cat "$work/dump.log" || true
  echo "== Is the app running, and did the phone find anything not answering?"
  "$adb" shell pidof "$app" || echo "The app is not running"
  "$adb" logcat -d | grep -E "ANR in|not responding" || echo "Nothing"
  exit 1
fi
"$adb" shell pidof "$app" > /dev/null || { echo "The app stopped"; exit 1; }
if "$adb" logcat -d | grep -q "FATAL EXCEPTION"; then
  echo "Something in the app crashed"; exit 1
fi
echo "The release build opens its mail store and asks for the first account."
