#!/usr/bin/env bash
# Builds the mobile core (crates/orbit-mobile) for the native apps and
# generates their bindings:
#
#   ios:      apps/ios/OrbitCore/OrbitCoreFFI.xcframework  (device + simulator)
#             apps/ios/OrbitCore/Sources/OrbitCore/orbit_mobile.swift
#   android:  apps/android/app/src/main/jniLibs/<abi>/liborbit_mobile.so
#             apps/android/app/src/main/java/uniffi/orbit_mobile/orbit_mobile.kt
#
# The outputs are generated, not committed (see .gitignore): run this before
# building either app. See docs/MOBILE.md.
#
# Usage: scripts/mobile/build-core.sh [ios|android|all] [--debug]
#
#   --debug   build the libraries unoptimised (faster to build, slow to run)
#
# Needs:
#   ios       macOS with Xcode, and `rustup target add aarch64-apple-ios
#             aarch64-apple-ios-sim` (x86_64-apple-ios too, when installed,
#             for Intel simulators).
#   android   the Android NDK (ANDROID_NDK_HOME, or ANDROID_HOME/ndk/<version>),
#             `cargo install cargo-ndk`, and `rustup target add
#             aarch64-linux-android x86_64-linux-android` (plus
#             armv7-linux-androideabi when installed).

set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$root"

platform="all"
profile="mobile"
for arg in "$@"; do
  case "$arg" in
    ios|android|all) platform="$arg" ;;
    --debug) profile="dev" ;;
    -h|--help) sed -n '2,25p' "$0"; exit 0 ;;
    *) echo "unknown argument: $arg" >&2; exit 2 ;;
  esac
done

profile_dir() {
  if [ "$profile" = "dev" ]; then echo debug; else echo "$profile"; fi
}

target_dir="${CARGO_TARGET_DIR:-$root/target}"
crate="orbit-mobile"
lib="orbit_mobile"

installed_targets="$(rustup target list --installed 2>/dev/null || true)"
has_target() { grep -qx "$1" <<<"$installed_targets"; }

# The bindings come from the library's own metadata (UniFFI's library
# mode), read from a build for this machine.
bindgen() {
  local language="$1" out="$2"
  cargo build -p "$crate" --lib
  local host_lib
  case "$(uname -s)" in
    Darwin) host_lib="$target_dir/debug/lib$lib.dylib" ;;
    MINGW*|MSYS*|CYGWIN*) host_lib="$target_dir/debug/$lib.dll" ;;
    *) host_lib="$target_dir/debug/lib$lib.so" ;;
  esac
  mkdir -p "$out"
  cargo run -q -p "$crate" --features bindgen --bin uniffi-bindgen -- \
    generate --library "$host_lib" --language "$language" --out-dir "$out" --no-format
}

build_ios() {
  if [ "$(uname -s)" != "Darwin" ]; then
    echo "iOS needs macOS and Xcode." >&2
    exit 1
  fi
  local pkg="$root/apps/ios/OrbitCore"
  local gen="$target_dir/mobile/swift"
  rm -rf "$gen"
  bindgen swift "$gen"

  local device=aarch64-apple-ios
  local sims=(aarch64-apple-ios-sim)
  if has_target x86_64-apple-ios; then sims+=(x86_64-apple-ios); fi
  for t in "$device" "${sims[@]}"; do
    has_target "$t" || { echo "missing Rust target $t: rustup target add $t" >&2; exit 1; }
    # The deployment target matches the app's (iOS 17).
    IPHONEOS_DEPLOYMENT_TARGET=17.0 cargo build -p "$crate" --lib --profile "$profile" --target "$t"
  done

  # One library per platform: the simulator slices are merged.
  local sim_lib="$target_dir/mobile/ios-sim/lib$lib.a"
  mkdir -p "$(dirname "$sim_lib")"
  local sim_inputs=()
  for t in "${sims[@]}"; do sim_inputs+=("$target_dir/$t/$(profile_dir)/lib$lib.a"); done
  lipo -create "${sim_inputs[@]}" -output "$sim_lib"

  # The C header and module map the Swift bindings import.
  local headers="$target_dir/mobile/ios-headers"
  rm -rf "$headers"
  mkdir -p "$headers"
  cp "$gen/${lib}FFI.h" "$headers/"
  cp "$gen/${lib}FFI.modulemap" "$headers/module.modulemap"

  rm -rf "$pkg/OrbitCoreFFI.xcframework"
  xcodebuild -create-xcframework \
    -library "$target_dir/$device/$(profile_dir)/lib$lib.a" -headers "$headers" \
    -library "$sim_lib" -headers "$headers" \
    -output "$pkg/OrbitCoreFFI.xcframework" >/dev/null
  mkdir -p "$pkg/Sources/OrbitCore"
  cp "$gen/$lib.swift" "$pkg/Sources/OrbitCore/$lib.swift"
  echo "iOS: $pkg/OrbitCoreFFI.xcframework"
}

build_android() {
  command -v cargo-ndk >/dev/null || { echo "cargo-ndk is missing: cargo install cargo-ndk" >&2; exit 1; }
  if [ -z "${ANDROID_NDK_HOME:-}" ]; then
    local sdk="${ANDROID_HOME:-${ANDROID_SDK_ROOT:-}}"
    if [ -n "$sdk" ] && [ -d "$sdk/ndk" ]; then
      ANDROID_NDK_HOME="$sdk/ndk/$(ls "$sdk/ndk" | sort -V | tail -1)"
      export ANDROID_NDK_HOME
    fi
  fi
  [ -n "${ANDROID_NDK_HOME:-}" ] || { echo "Set ANDROID_NDK_HOME (or ANDROID_HOME with an ndk folder)." >&2; exit 1; }

  local app="$root/apps/android/app/src/main"
  local abis=()
  has_target aarch64-linux-android && abis+=(-t arm64-v8a)
  has_target x86_64-linux-android && abis+=(-t x86_64)
  has_target armv7-linux-androideabi && abis+=(-t armeabi-v7a)
  [ ${#abis[@]} -gt 0 ] || { echo "no Android Rust targets: rustup target add aarch64-linux-android x86_64-linux-android" >&2; exit 1; }
  rm -rf "$app/jniLibs"
  # minSdk 29, as the app.
  cargo ndk --platform 29 "${abis[@]}" -o "$app/jniLibs" build -p "$crate" --lib --profile "$profile"

  local gen="$target_dir/mobile/kotlin"
  rm -rf "$gen"
  bindgen kotlin "$gen"
  rm -rf "$app/java/uniffi"
  mkdir -p "$app/java"
  cp -R "$gen/uniffi" "$app/java/"
  echo "Android: $app/jniLibs"
}

case "$platform" in
  ios) build_ios ;;
  android) build_android ;;
  all)
    build_android
    if [ "$(uname -s)" = "Darwin" ]; then build_ios; else echo "Skipping iOS (needs macOS)."; fi
    ;;
esac
