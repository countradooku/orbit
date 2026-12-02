#!/usr/bin/env bash
# Builds Orbit in release mode and packages it for the current OS:
#
#   Linux:  dist/orbit-<version>-<target>.tar.gz   (orbit-desktop, orbit, orbitd,
#                                                   orbit-hook, dev.orbit.Orbit.desktop,
#                                                   which handles orbit:// links)
#   macOS:  dist/orbit-<version>-<target>.zip      (Orbit.app; orbit, orbitd and
#                                                   orbit-hook inside Contents/MacOS)
#
# Usage: scripts/bundle.sh [--target <triple>] [--out <dir>] [--no-build] [--notarize]
#
# macOS signing (see docs/RELEASING.md):
#   MACOS_SIGN_IDENTITY   a "Developer ID Application: …" identity in the keychain.
#                         Every executable is signed with the hardened runtime
#                         and a timestamp. Unset: ad-hoc (runs locally only).
#   --notarize            submit the signed app to Apple's notary service, wait,
#                         staple the ticket and zip the stapled app. Needs a
#                         signing identity and either MACOS_NOTARY_PROFILE (a
#                         `notarytool store-credentials` profile) or APPLE_ID,
#                         APPLE_TEAM_ID and APPLE_APP_PASSWORD. Fails rather
#                         than produce an unnotarized archive.
#
# Every archive is checked with scripts/verify-bundle.sh before it is
# reported. Windows uses scripts/bundle.ps1.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root"

target=""
out="$root/dist"
build=1
notarize=0
while [[ $# -gt 0 ]]; do
  case "$1" in
    --target) target="$2"; shift 2 ;;
    --out) out="$2"; shift 2 ;;
    --no-build) build=0; shift ;;
    --notarize) notarize=1; shift ;;
    -h|--help) sed -n '2,25p' "$0"; exit 0 ;;
    *) echo "bundle.sh: unknown argument $1" >&2; exit 2 ;;
  esac
done

host="$(rustc -vV | sed -n 's/^host: //p')"
target="${target:-$host}"
version="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n1)"
# Honors CARGO_TARGET_DIR and .cargo/config.toml.
target_dir="$(cargo metadata --format-version 1 --no-deps | sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')"
bin="$target_dir/$target/release"

if [[ $build == 1 ]]; then
  cargo build --release --locked --target "$target" \
    -p orbit-app --bin orbit-desktop --bin orbit-hook -p orbit-cli --bin orbit -p orbitd --bin orbitd
fi

# Everything that ships, besides the app itself. `orbit-hook` must sit next
# to the executables that inject it into terminals (orbit-core status/hook.rs).
helpers=(orbit orbitd orbit-hook)
for exe in orbit-desktop "${helpers[@]}"; do
  [[ -x "$bin/$exe" ]] || { echo "bundle.sh: $bin/$exe is missing; build it first" >&2; exit 1; }
done
if [[ $notarize == 1 && -z "${MACOS_SIGN_IDENTITY:-}" ]]; then
  echo "bundle.sh: --notarize needs MACOS_SIGN_IDENTITY (a Developer ID Application identity)" >&2
  exit 2
fi

mkdir -p "$out"
stage="$(mktemp -d)"
trap 'rm -rf "$stage"' EXIT
name="orbit-$version-$target"

case "$target" in
  *-apple-darwin)
    app="$stage/Orbit.app"
    mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
    cp "$bin/orbit-desktop" "$app/Contents/MacOS/"
    for exe in "${helpers[@]}"; do cp "$bin/$exe" "$app/Contents/MacOS/"; done
    cat > "$app/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key><string>en</string>
  <key>CFBundleDisplayName</key><string>Orbit</string>
  <key>CFBundleExecutable</key><string>orbit-desktop</string>
  <key>CFBundleIdentifier</key><string>dev.orbit.Orbit</string>
  <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
  <key>CFBundleName</key><string>Orbit</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$version</string>
  <key>CFBundleVersion</key><string>$version</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.developer-tools</string>
  <key>LSMinimumSystemVersion</key><string>11.0</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSMicrophoneUsageDescription</key><string>Orbit transcribes your dictation on this Mac. Audio never leaves the computer.</string>
  <key>NSSpeechRecognitionUsageDescription</key><string>With Apple Speech chosen in Settings › Voice, macOS transcribes your dictation on this Mac.</string>
  <key>NSSupportsAutomaticGraphicsSwitching</key><true/>
  <!-- orbit:// links (a pairing link, a thread) open Orbit; Launch Services
       registers the scheme from here, and the app receives the links through
       on_open_urls (crates/orbit-app/src/url_scheme.rs). -->
  <key>CFBundleURLTypes</key>
  <array>
    <dict>
      <key>CFBundleURLName</key><string>dev.orbit.Orbit</string>
      <key>CFBundleURLSchemes</key><array><string>orbit</string></array>
    </dict>
    <!-- http and https: Orbit can be chosen as the default web browser
         (System Settings › Desktop & Dock); pages open in the preview. -->
    <dict>
      <key>CFBundleURLName</key><string>Web site URL</string>
      <key>CFBundleTypeRole</key><string>Viewer</string>
      <key>CFBundleURLSchemes</key><array><string>http</string><string>https</string></array>
    </dict>
  </array>
  <key>CFBundleDocumentTypes</key>
  <array>
    <dict>
      <key>CFBundleTypeName</key><string>HTML document</string>
      <key>CFBundleTypeRole</key><string>Viewer</string>
      <key>LSHandlerRank</key><string>Alternate</string>
      <key>LSItemContentTypes</key><array><string>public.html</string></array>
    </dict>
  </array>
</dict>
</plist>
EOF
    printf 'APPL????' > "$app/Contents/PkgInfo"
    if command -v codesign >/dev/null; then
      if [[ -n "${MACOS_SIGN_IDENTITY:-}" ]]; then
        # Hardened runtime and a timestamp: what notarization requires. The
        # hardened runtime blocks the microphone unless the app is entitled
        # to audio input (dictation).
        entitlements="$out/orbit.entitlements"
        cat > "$entitlements" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>com.apple.security.device.audio-input</key><true/>
</dict>
</plist>
PLIST
        # Inside out, without --deep (Apple's advice): each helper, then the
        # app, whose seal covers them.
        for exe in "${helpers[@]}"; do
          codesign --force --options runtime --timestamp --sign "$MACOS_SIGN_IDENTITY" "$app/Contents/MacOS/$exe"
        done
        codesign --force --options runtime --timestamp --entitlements "$entitlements" --sign "$MACOS_SIGN_IDENTITY" "$app"
        rm -f "$entitlements"
      else
        for exe in "${helpers[@]}"; do codesign --force --sign - "$app/Contents/MacOS/$exe"; done
        codesign --force --sign - "$app"
      fi
      codesign --verify --deep --strict --verbose=2 "$app"
    elif [[ $notarize == 1 ]]; then
      echo "bundle.sh: --notarize needs codesign (macOS)" >&2
      exit 2
    fi
    zip_app() {
      rm -f "$1"
      if command -v ditto >/dev/null; then
        ditto -c -k --keepParent "$app" "$1"
      else
        (cd "$stage" && zip -qry "$1" Orbit.app)
      fi
    }
    archive="$out/$name.zip"
    if [[ $notarize == 1 ]]; then
      if [[ -n "${MACOS_NOTARY_PROFILE:-}" ]]; then
        auth=(--keychain-profile "$MACOS_NOTARY_PROFILE")
      elif [[ -n "${APPLE_ID:-}" && -n "${APPLE_TEAM_ID:-}" && -n "${APPLE_APP_PASSWORD:-}" ]]; then
        auth=(--apple-id "$APPLE_ID" --team-id "$APPLE_TEAM_ID" --password "$APPLE_APP_PASSWORD")
      else
        echo "bundle.sh: --notarize needs MACOS_NOTARY_PROFILE, or APPLE_ID, APPLE_TEAM_ID and APPLE_APP_PASSWORD" >&2
        exit 2
      fi
      # The notary service takes a zip of the signed app; the ticket is then
      # stapled to the app itself and the final archive made from that.
      submission="$stage/submit.zip"
      zip_app "$submission"
      xcrun notarytool submit "$submission" "${auth[@]}" --wait --timeout 30m --output-format json > "$stage/notary.json" || {
        cat "$stage/notary.json" >&2 || true
        echo "bundle.sh: notarization submission failed" >&2
        exit 1
      }
      cat "$stage/notary.json"
      if ! grep -q '"status" *: *"Accepted"' "$stage/notary.json"; then
        id="$(sed -n 's/.*"id" *: *"\([^"]*\)".*/\1/p' "$stage/notary.json" | head -n1)"
        [[ -n "$id" ]] && xcrun notarytool log "$id" "${auth[@]}" >&2 || true
        echo "bundle.sh: Apple did not accept the app" >&2
        exit 1
      fi
      xcrun stapler staple "$app"
      xcrun stapler validate "$app"
    fi
    zip_app "$archive"
    ;;
  *-linux-*)
    dir="$stage/$name"
    mkdir -p "$dir"
    cp "$bin/orbit-desktop" README.md "$dir/"
    for exe in "${helpers[@]}"; do cp "$bin/$exe" "$dir/"; done
    # Named after the window's app_id, which Wayland compositors match to a
    # desktop entry by file name (and the dock badge's application:// URI);
    # StartupWMClass does the same on X11. MimeType makes it a handler of
    # orbit:// links; a release build also writes one with its own path
    # under ~/.local/share/applications on its first start (url_scheme.rs).
    cat > "$dir/dev.orbit.Orbit.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=Orbit
Comment=A native control surface for coding agents
Exec=orbit-desktop %U
Terminal=false
Categories=Development;
StartupWMClass=dev.orbit.Orbit
MimeType=x-scheme-handler/orbit;
EOF
    archive="$out/$name.tar.gz"
    tar -C "$stage" -czf "$archive" "$name"
    ;;
  *)
    echo "bundle.sh: unsupported target $target (use scripts/bundle.ps1 on Windows)" >&2
    exit 2
    ;;
esac

verify=("$root/scripts/verify-bundle.sh" "$archive")
[[ $notarize == 1 ]] && verify+=(--notarized)
"${verify[@]}" >&2
echo "$archive"
