#!/usr/bin/env bash
# Checks a finished release archive the way a user receives it: unpacks it
# into a fresh folder and verifies that every executable is there and
# executable, including the orbit-hook helper.
#
# Usage: scripts/verify-bundle.sh <archive> [--notarized]
#
# On macOS it also verifies the app's code signature. With --notarized it
# requires what a downloaded app needs to open from Finder with Gatekeeper
# on: a Developer ID signature with a team identifier on the app and every
# executable, the hardened runtime, a stapled notarization ticket, and a
# passing Gatekeeper assessment of the app with the quarantine flag a
# browser download sets.
set -euo pipefail

archive="${1:?usage: verify-bundle.sh <archive> [--notarized]}"
notarized=0
[[ "${2:-}" == "--notarized" ]] && notarized=1

fail() { echo "verify-bundle: $*" >&2; exit 1; }
[[ -f "$archive" ]] || fail "no such archive: $archive"

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

case "$archive" in
  *.tar.gz)
    tar -C "$work" -xzf "$archive"
    name="$(basename "$archive" .tar.gz)"
    dir="$work/$name"
    exes=(orbit-desktop orbit orbitd orbit-hook)
    grep -q '^MimeType=x-scheme-handler/orbit;' "$dir/dev.orbit.Orbit.desktop" 2>/dev/null \
      || fail "dev.orbit.Orbit.desktop doesn't handle orbit:// links"
    ;;
  *.zip)
    if command -v ditto >/dev/null; then ditto -x -k "$archive" "$work"; else unzip -q "$archive" -d "$work"; fi
    if [[ -d "$work/Orbit.app" ]]; then
      app="$work/Orbit.app"
      dir="$app/Contents/MacOS"
      exes=(orbit-desktop orbit orbitd orbit-hook)
      [[ -f "$app/Contents/Info.plist" ]] || fail "Orbit.app has no Info.plist"
      grep -q '<string>orbit</string>' "$app/Contents/Info.plist" || fail "Info.plist doesn't declare the orbit:// scheme"
    else
      name="$(basename "$archive" .zip)"
      dir="$work/$name"
      exes=(orbit-desktop.exe orbit.exe orbitd.exe orbit-hook.exe)
    fi
    ;;
  *) fail "unknown archive type: $archive" ;;
esac

[[ -d "$dir" ]] || fail "the archive has no ${dir#"$work"/}"
for exe in "${exes[@]}"; do
  path="$dir/$exe"
  [[ -f "$path" ]] || fail "missing ${path#"$work"/}"
  if [[ "$exe" != *.exe ]]; then
    [[ -x "$path" ]] || fail "${path#"$work"/} is not executable"
  fi
  echo "ok  ${path#"$work"/}"
done

if [[ -n "${app:-}" ]] && command -v codesign >/dev/null; then
  codesign --verify --deep --strict --verbose=2 "$app" || fail "Orbit.app's signature does not verify"
  echo "ok  signature verifies"
  if [[ $notarized == 1 ]]; then
    for path in "$app" "${exes[@]/#/$dir/}"; do
      info="$(codesign -dvv "$path" 2>&1)"
      grep -q '^Authority=Developer ID Application' <<<"$info" || fail "${path#"$work"/} is not signed with a Developer ID Application identity"
      grep -q '^TeamIdentifier=not set' <<<"$info" && fail "${path#"$work"/} has no team identifier"
      grep -q 'flags=.*runtime' <<<"$info" || fail "${path#"$work"/} lacks the hardened runtime"
      echo "ok  ${path#"$work"/}: Developer ID, team $(sed -n 's/^TeamIdentifier=//p' <<<"$info"), hardened runtime"
    done
    xcrun stapler validate "$app" || fail "no stapled notarization ticket"
    echo "ok  notarization ticket stapled"
    # Gatekeeper as a downloaded app meets it.
    xattr -w com.apple.quarantine "0081;$(printf '%x' "$(date +%s)");Safari;" "$app"
    spctl --assess --type execute --verbose=4 "$app" || fail "Gatekeeper rejects Orbit.app"
    echo "ok  Gatekeeper accepts the quarantined app"
  fi
elif [[ $notarized == 1 ]]; then
  fail "--notarized needs a macOS archive checked on macOS"
fi

echo "verify-bundle: $(basename "$archive") is complete"
