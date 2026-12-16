#!/bin/bash
# Simulated-caret lock for word-start tracking. No app, keys or permissions.
#
#   ./word-start.sh                       shipped guard (must be GREEN)
#   ./word-start.sh --sabotage            each break in turn (all must be RED)
#   GUARD_SRC=<old AcceptGuard.swift> ./word-start.sh    replay a past guard
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
src="${GUARD_SRC:-$here/../Sources/typeassist-input-macos/AcceptGuard.swift}"
work="$(mktemp -d)"; trap 'rm -rf "$work"' EXIT

build() { # $1 = guard source
    cp "$1" "$work/AcceptGuard.swift"
    cp "$here/word-start.swift" "$work/main.swift"
    extra=()
    grep -q 'func hardwareKey' "$work/AcceptGuard.swift" || extra=("$here/legacy-keys.swift")
    rm -f "$work/lock"
    swiftc -O "$work/AcceptGuard.swift" ${extra[@]+"${extra[@]}"} "$work/main.swift" -o "$work/lock" 2>&1 | grep -E 'error' && exit 2
    [ -x "$work/lock" ] || { echo "did not build"; exit 2; }
}

# The event tap must hand every key to the guard's own routing, or this lock
# proves nothing about the running helper.
if [ -z "${GUARD_SRC:-}" ]; then
    grep -q 'acceptGuard.hardwareKey(' "$here/../Sources/typeassist-input-macos/EventTap.swift" \
        || { echo "WORD-START LOCK: RED (EventTap does not route keys through the guard)"; exit 1; }
fi

if [ "${1:-}" != "--sabotage" ]; then
    build "$src"; "$work/lock"; exit $?
fi

status=0
broken() { # $1 = name, $2 = python replace: old, $3 = new
    cp "$src" "$work/broken.swift"
    python3 -I - "$work/broken.swift" "$2" "$3" <<'PY' || { echo "sabotage '$1' did not apply"; exit 2; }
import sys
p, old, new = sys.argv[1:4]
s = open(p).read()
if s.count(old) != 1: sys.exit(1)
open(p, "w").write(s.replace(old, new))
PY
    build "$work/broken.swift"
    if "$work/lock" > "$work/out" 2>&1; then echo "sabotage '$1': GREEN — the lock missed it"; status=1
    else echo "sabotage '$1': RED ($(grep -c '^FAIL' "$work/out") cases)"; fi
}
broken "Backspace never rewinds over a space" 'words.removeLast()   // LOCK:rewind' '_ = 0'
broken "Backspace ignores the typed count" 'if last.typed > 0 {' 'if false {'
broken "a rewound start accepts a host-rewrite adjustment" 'let exactOnly = word.rewound || start.derived   // LOCK:strict' 'let exactOnly = start.derived'
broken "no working out of a missed start" 'if let c = words[j].caret {' 'if false, let c = words[j].caret {'
broken "a worked-out start accepts a host-rewrite adjustment" 'let exactOnly = word.rewound || start.derived   // LOCK:strict' 'let exactOnly = word.rewound'
broken "no second look at a failed read" 'attempt < Self.acceptRetryDelays.count {   // LOCK:retry' 'false {'
exit $status
