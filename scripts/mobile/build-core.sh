#!/usr/bin/env bash
# Builds the mobile core (crates/orbit-mobile) for the native apps with
# BoltFFI (`boltffi pack apple` / `boltffi pack android`, configured by
# crates/orbit-mobile/boltffi.toml) and puts it where the apps read it:
#
#   ios:      apps/ios/OrbitCore/  a Swift package: OrbitCore.xcframework
#             (device + simulator), the C module in FFI/, the Swift bindings
#             in Sources/BoltFFI/ and its Package.swift
#   android:  apps/android/app/src/main/jniLibs/<abi>/liborbit_mobile.so
#             apps/android/app/src/main/java/dev/orbit/core/OrbitCore.kt
#
# The outputs are generated, not committed (see .gitignore): run this before
# building either app. See docs/MOBILE.md.
#
# Usage: scripts/mobile/build-core.sh [ios|android|all] [--debug]
#
#   --debug   build the libraries unoptimised (faster to build, slow to run)
#
# Needs:
#   both      the BoltFFI CLI; installed here with `cargo install` when
#             missing (the version matching the crate's `boltffi`).
#   ios       macOS with Xcode, and `rustup target add aarch64-apple-ios
#             aarch64-apple-ios-sim`.
#   android   the Android NDK (ANDROID_NDK_HOME, or ANDROID_HOME/ndk/<version>)
#             and `rustup target add aarch64-linux-android
#             x86_64-linux-android`.

set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
crate_dir="$root/crates/orbit-mobile"

# The CLI generates code the crate's runtime reads: keep them on the same
# release.
boltffi_version="0.32.1"

platform="all"
profile_args=(--cargo-arg=--profile=mobile)
for arg in "$@"; do
  case "$arg" in
    ios|android|all) platform="$arg" ;;
    --debug) profile_args=() ;;
    -h|--help) sed -n '2,27p' "$0"; exit 0 ;;
    *) echo "unknown argument: $arg" >&2; exit 2 ;;
  esac
done

ensure_boltffi() {
  if command -v boltffi >/dev/null && [ "$(boltffi --version | awk '{print $2}')" = "$boltffi_version" ]; then
    return
  fi
  echo "Installing the BoltFFI CLI $boltffi_version (cargo install boltffi_cli)…"
  cargo install boltffi_cli --version "$boltffi_version" --locked
}

installed_targets="$(rustup target list --installed 2>/dev/null || true)"
need_targets() {
  for t in "$@"; do
    grep -qx "$t" <<<"$installed_targets" || { echo "missing Rust target $t: rustup target add $t" >&2; exit 1; }
  done
}

build_ios() {
  if [ "$(uname -s)" != "Darwin" ]; then
    echo "iOS needs macOS and Xcode." >&2
    exit 1
  fi
  need_targets aarch64-apple-ios aarch64-apple-ios-sim
  local pkg="$root/apps/ios/OrbitCore"
  rm -rf "$pkg"
  # Writes the whole Swift package: the XCFramework, the C module, the
  # Swift bindings and Package.swift.
  (cd "$crate_dir" && boltffi pack apple ${profile_args[@]+"${profile_args[@]}"})
  # Only a remote package needs the zipped copy.
  rm -f "$pkg/OrbitCore.xcframework.zip"
  echo "iOS: $pkg/OrbitCore.xcframework"
}

build_android() {
  if [ -z "${ANDROID_NDK_HOME:-}" ]; then
    local sdk="${ANDROID_HOME:-${ANDROID_SDK_ROOT:-}}"
    if [ -n "$sdk" ] && [ -d "$sdk/ndk" ]; then
      ANDROID_NDK_HOME="$sdk/ndk/$(ls "$sdk/ndk" | sort -V | tail -1)"
      export ANDROID_NDK_HOME
    fi
  fi
  [ -n "${ANDROID_NDK_HOME:-}" ] || { echo "Set ANDROID_NDK_HOME (or ANDROID_HOME with an ndk folder)." >&2; exit 1; }
  need_targets aarch64-linux-android x86_64-linux-android

  local out="$root/target/mobile/android"
  local app="$root/apps/android/app/src/main"
  rm -rf "$out"
  # A `.so` per ABI with BoltFFI's JNI glue linked in, and the Kotlin
  # bindings (minSdk 29, as the app).
  (cd "$crate_dir" && boltffi pack android ${profile_args[@]+"${profile_args[@]}"})
  rm -rf "$app/jniLibs" "$app/java/dev/orbit/core"
  mkdir -p "$app/java/dev/orbit"
  cp -R "$out/jniLibs" "$app/jniLibs"
  cp -R "$out/kotlin/dev/orbit/core" "$app/java/dev/orbit/core"
  echo "Android: $app/jniLibs"
}

ensure_boltffi
case "$platform" in
  ios) build_ios ;;
  android) build_android ;;
  all)
    build_android
    if [ "$(uname -s)" = "Darwin" ]; then build_ios; else echo "Skipping iOS (needs macOS)."; fi
    ;;
esac
