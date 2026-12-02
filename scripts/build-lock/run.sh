#!/usr/bin/env bash
# BUILD LOCK — what must be true of a TenCalmDigits .app before it replaces an
# installed one. Read-only on the app; never touches ~/.typeassist.
#
#   scripts/build-lock/run.sh [APP]            check APP (default: the aarch64 build)
#   scripts/build-lock/run.sh --sabotage       break a copy six ways; each must fail
#
# Why each check exists:
#  * same bundle id + Developer ID team + designated requirement as the app being
#    replaced -> macOS keeps the Accessibility grant and the login item;
#  * version agrees across tauri.conf.json / package.json / Cargo.toml and the app;
#  * hardened runtime + the two WebView entitlements and nothing else;
#  * no admin surface: no setuid/setgid or root-owned files, no launch daemons,
#    no privileged-helper keys.
set -u
cd "$(dirname "$0")/../.."
ROOT=$PWD
DEFAULT_APP="$ROOT/target/aarch64-apple-darwin/release/bundle/macos/TenCalmDigits.app"
ID="app.tencalmdigits"
SIDE_ID="typeassist-input-macos"
TEAM="XV484C8C6K"
DR_TAIL='anchor apple generic and certificate 1[field.1.2.840.113635.100.6.2.6] /* exists */ and certificate leaf[field.1.2.840.113635.100.6.1.13] /* exists */ and certificate leaf[subject.OU] = '"$TEAM"
WANT_APP_DR="identifier \"$ID\" and $DR_TAIL"
WANT_SIDE_DR="identifier \"$SIDE_ID\" and $DR_TAIL"
PLIST=/usr/libexec/PlistBuddy

want_version() {
  local a b c
  a=$(sed -n 's/.*"version": *"\([^"]*\)".*/\1/p' apps/tauri/src-tauri/tauri.conf.json | head -1)
  b=$(sed -n 's/.*"version": *"\([^"]*\)".*/\1/p' apps/tauri/package.json | head -1)
  c=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
  [ "$a" = "$b" ] && [ "$b" = "$c" ] && echo "$a" || echo "MISMATCH($a,$b,$c)"
}

check() {  # check APP -> prints one line per check, returns number of failures
  local app=$1 fails=0 side="$1/Contents/MacOS/typeassist-input-macos" main="$1/Contents/MacOS/typeassist-app"
  ok()  { echo "ok   $1"; }
  bad() { echo "FAIL $1"; fails=$((fails + 1)); }
  [ -d "$app" ] || { echo "FAIL no app at $app"; return 1; }
  local info="$app/Contents/Info.plist"

  [ "$($PLIST -c 'Print :CFBundleIdentifier' "$info" 2>/dev/null)" = "$ID" ] && ok "bundle id is $ID" || bad "bundle id is not $ID"
  local ver; ver=$(want_version)
  if [ "$($PLIST -c 'Print :CFBundleShortVersionString' "$info" 2>/dev/null)" = "$ver" ] \
     && [ "$($PLIST -c 'Print :CFBundleVersion' "$info" 2>/dev/null)" = "$ver" ]; then ok "app version $ver matches the three manifests"; else bad "app version differs from manifests ($ver)"; fi
  [ "$($PLIST -c 'Print :LSUIElement' "$info" 2>/dev/null)" = "true" ] && ok "menu-bar only (LSUIElement)" || bad "LSUIElement is not true"
  [ "$($PLIST -c 'Print :LSMinimumSystemVersion' "$info" 2>/dev/null)" = "13.0" ] && ok "minimum macOS 13.0" || bad "minimum macOS is not 13.0"

  codesign --verify --deep --strict "$app" >/dev/null 2>&1 && ok "signature valid (deep, strict)" || bad "signature does not verify"
  [ "$(codesign -dr - "$app" 2>&1 | sed -n 's/^designated => //p')" = "$WANT_APP_DR" ] && ok "app designated requirement = Developer ID $TEAM + $ID" || bad "app designated requirement differs"
  [ "$(codesign -dr - "$side" 2>&1 | sed -n 's/^designated => //p')" = "$WANT_SIDE_DR" ] && ok "helper designated requirement = Developer ID $TEAM + $SIDE_ID" || bad "helper designated requirement differs"
  codesign -dvv "$app" 2>&1 | grep -q "^Authority=Developer ID Application: .*($TEAM)" && ok "signed by Developer ID Application ($TEAM)" || bad "not signed by the Developer ID Application cert"
  for b in "$app" "$side"; do
    codesign -dvv "$b" 2>&1 | grep -q 'flags=0x[0-9a-f]*(.*runtime' && ok "hardened runtime: $(basename "$b")" || bad "no hardened runtime: $(basename "$b")"
  done
  local ents; ents=$(codesign -d --entitlements - --xml "$app" 2>/dev/null | plutil -convert json -o - - 2>/dev/null)
  [ "$ents" = '{"com.apple.security.cs.allow-jit":true,"com.apple.security.cs.allow-unsigned-executable-memory":true}' ] \
    && ok "entitlements are exactly the two WebView keys" || bad "entitlements differ: $ents"

  for b in "$main" "$side"; do
    lipo -archs "$b" 2>/dev/null | grep -qw arm64 && ok "arm64 slice: $(basename "$b")" || bad "no arm64 slice: $(basename "$b")"
  done

  # No admin surface.
  local odd; odd=$(find "$app" \( -perm -4000 -o -perm -2000 -o -user root \) 2>/dev/null | head -3)
  [ -z "$odd" ] && ok "no setuid/setgid or root-owned files" || bad "elevated files: $odd"
  [ ! -e "$app/Contents/Library/LaunchDaemons" ] && [ ! -e "$app/Contents/Library/LaunchServices" ] \
    && ok "no launch daemons or privileged helpers bundled" || bad "launch daemon / privileged helper bundled"
  for k in SMPrivilegedExecutables SMAuthorizedClients; do
    $PLIST -c "Print :$k" "$info" >/dev/null 2>&1 && bad "Info.plist has $k" || ok "Info.plist has no $k"
  done
  return $fails
}

sabotage() {
  local good=${1:-$DEFAULT_APP} tmp bad_count=0 name
  tmp=$(mktemp -d "${TMPDIR:-/tmp}/build-lock.XXXXXX") || exit 3
  trap 'rm -rf "$tmp"' EXIT
  run_case() {  # run_case NAME CMD...   (CMD edits $tmp/app)
    name=$1; shift
    rm -rf "$tmp/app"; ditto "$good" "$tmp/app" || { echo "cannot copy app"; exit 3; }
    "$@" >/dev/null 2>&1
    if check "$tmp/app" >/dev/null 2>&1; then echo "GREEN (should be RED): $name"; bad_count=$((bad_count + 1))
    else echo "RED as expected:       $name"; fi
  }
  adhoc()     { codesign --force --deep --sign - "$tmp/app"; }
  wrongid()   { codesign --force --sign - --identifier wrong.identifier "$tmp/app/Contents/MacOS/typeassist-input-macos"; }
  version()   { $PLIST -c 'Set :CFBundleShortVersionString 9.9.9' "$tmp/app/Contents/Info.plist"; }
  daemon()    { mkdir -p "$tmp/app/Contents/Library/LaunchDaemons"; }
  setuid()    { chmod u+s "$tmp/app/Contents/MacOS/typeassist-input-macos"; }
  privkey()   { $PLIST -c 'Add :SMPrivilegedExecutables dict' "$tmp/app/Contents/Info.plist"; }
  run_case "ad-hoc signature (loses the permission grant)" adhoc
  run_case "helper under a different identifier" wrongid
  run_case "version drifts from the manifests" version
  run_case "a launch daemon is bundled" daemon
  run_case "helper made setuid" setuid
  run_case "privileged-helper key in Info.plist" privkey
  [ "$bad_count" -eq 0 ] && { echo "BUILD LOCK SABOTAGE: every break was caught"; exit 0; }
  echo "BUILD LOCK SABOTAGE: $bad_count break(s) not caught"; exit 1
}

case "${1:-}" in
  --sabotage) sabotage "${2:-}";;
  *) APP=${1:-$DEFAULT_APP}; echo "BUILD LOCK on $APP"
     if check "$APP"; then echo "BUILD LOCK: GREEN"; exit 0; else echo "BUILD LOCK: RED"; exit 1; fi;;
esac
