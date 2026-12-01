#!/bin/bash
# Break-it lock for the Shift-tap detector.
#
#   ./run.sh                    test the shipped detector (must pass)
#   ./run.sh --sabotage NAME    break one rule (must FAIL). NAME: cause | secure | repeat | accept
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
src="$work/ShiftTapDetector.swift"
cp "$here/../Sources/typeassist-input-macos/ShiftTapDetector.swift" "$src"
if [ "${1:-}" = "--sabotage" ]; then
    before="$(shasum < "$src")"
    case "${2:-}" in
        cause)  sed -i '' 's|open?.cancel = (why, atMs)|_ = why|' "$src" ;;
        secure) sed -i '' 's|if ended.secure \|\| secure { return (tap, nil) }|_ = ended.secure|' "$src" ;;
        repeat) sed -i '' 's|isRepeat ? .keyRepeat : .key|.key|' "$src" ;;
        accept) sed -i '' 's|let tap = armed \&\& !otherModifiers|let tap = !otherModifiers|' "$src" ;;
        *) echo "unknown sabotage"; exit 2 ;;
    esac
    [ "$(shasum < "$src")" != "$before" ] || { echo "sabotage did not apply"; exit 2; }
fi
swiftc -O "$src" "$here/main.swift" -o "$work/lock"
"$work/lock"
