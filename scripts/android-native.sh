#!/usr/bin/env bash
# Builds the Rust core for the phone app and writes the Kotlin code that calls it.
# Gradle runs this (android/app/build.gradle.kts); it needs Linux and the NDK:
#   scripts/android-native.sh <libraries folder> <Kotlin folder> <abi>...
# An abi is arm64-v8a (phones) or x86_64 (the emulator).
#
# Always an optimized build, also for the debug app: what is tested is what ships,
# and an unoptimized SQLCipher is too slow to use.
set -euo pipefail

libraries="$1"
kotlin="$2"
shift 2
cd "$(dirname "${BASH_SOURCE[0]}")/.."

# Android 10, the same as minSdk.
api=29
ndk="${ANDROID_NDK_LATEST_HOME:-${ANDROID_NDK_HOME:-}}"
bin="$ndk/toolchains/llvm/prebuilt/linux-x86_64/bin"
if [ ! -x "$bin/llvm-strip" ]; then
  echo "No Android NDK for Linux found: set ANDROID_NDK_HOME" >&2
  exit 1
fi
export ANDROID_NDK_ROOT="$ndk"

rm -rf "$libraries" "$kotlin"
for abi in "$@"; do
  case "$abi" in
    arm64-v8a) target=aarch64-linux-android ;;
    x86_64) target=x86_64-linux-android ;;
    *) echo "Unknown abi $abi" >&2; exit 1 ;;
  esac
  rustup target add "$target"
  name="${target//-/_}"
  export "CC_$name=$bin/$target$api-clang" "CXX_$name=$bin/$target$api-clang++" "AR_$name=$bin/llvm-ar"
  export "CARGO_TARGET_${name^^}_LINKER=$bin/$target$api-clang"
  cargo build --locked --release --target "$target" -p rustle-mobile
  built="target/$target/release/librustle_mobile.so"

  # Phones with 16 KB memory pages refuse to load a library made for 4 KB.
  if "$bin/llvm-readelf" -lW "$built" | awk '$1 == "LOAD" { seen = 1; if ($NF != "0x4000") bad = 1 } END { exit !(bad || !seen) }'; then
    echo "$built is not made for 16 KB pages" >&2
    exit 1
  fi
  mkdir -p "$libraries/$abi"
  "$bin/llvm-strip" --strip-unneeded -o "$libraries/$abi/librustle_mobile.so" "$built"
done

# The calls are the same for every abi, so the last library will do.
cargo run --locked -p rustle-mobile --features bindgen --bin uniffi-bindgen -- \
  generate --library "$built" --language kotlin --no-format --out-dir "$kotlin"
