#!/bin/bash
# Delete-and-retype recovery on the REAL Claude message box. Needs Accessibility
# for this Terminal, the Claude app running, and — when it asks — Claude in front
# with a new, EMPTY message box focused. Hands off while it types. Never Return.
#
#   ./claude-recovery.sh             all three passes: the 0.4.2 guard (must be
#                                    RED), the fix (GREEN), the fix broken (RED)
#   ./claude-recovery.sh --build     compile all three, run nothing
set -uo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
rel="adapters/macos/Sources/typeassist-input-macos/AcceptGuard.swift"
work="$(mktemp -d)"; trap 'rm -rf "$work"' EXIT

build() { # $1 = label
    mkdir -p "$work/$1"; cp "$here/claude-recovery.swift" "$work/$1/main.swift"
    extra=()
    grep -q 'func hardwareKey' "$work/$1.swift" || extra=("$here/legacy-keys.swift")
    cp "$work/$1.swift" "$work/$1/AcceptGuard.swift"
    swiftc -O "$work/$1/AcceptGuard.swift" ${extra[@]+"${extra[@]}"} "$work/$1/main.swift" -o "$work/$1/lock" 2>&1 | grep -E 'error' && exit 2
    [ -x "$work/$1/lock" ] || { echo "$1 did not build"; exit 2; }
}
git -C "$here" show "2a30f3b:$rel" > "$work/old.swift" || exit 2
cp "$here/../Sources/typeassist-input-macos/AcceptGuard.swift" "$work/fixed.swift"
sed 's|words.removeLast()   // LOCK:rewind|_ = 0|' "$work/fixed.swift" > "$work/broken.swift"
cmp -s "$work/fixed.swift" "$work/broken.swift" && { echo "sabotage did not apply"; exit 2; }
for v in old fixed broken; do build $v; done
[ "${1:-}" = "--build" ] && { echo "built all three; nothing run"; exit 0; }

status=0
pass() { # $1 = build, $2 = wanted exit code, $3 = title
    echo "===== $3"
    "$work/$1/lock"; got=$?
    [ $got = 3 ] && { echo "CLAUDE RECOVERY: NOT PROVEN (caret-blind box)"; exit 3; }
    [ $got = 2 ] && exit 2
    [ $got = "$2" ] || status=1
}
pass old 1 "1/3  the 0.4.2 guard — must be RED"
pass fixed 0 "2/3  the fix — must be GREEN"
pass broken 1 "3/3  the fix with the rewind removed — must be RED"
[ $status = 0 ] && echo "CLAUDE RECOVERY: PROVEN (RED, GREEN, RED)" || echo "CLAUDE RECOVERY: NOT AS REQUIRED"
exit $status
