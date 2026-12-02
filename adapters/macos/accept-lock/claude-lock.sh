#!/bin/bash
# Break-it lock on the REAL Claude app with its accessibility tree OFF.
# Needs Accessibility for this Terminal, the Claude app running, and — when it says
# WAITING — Claude in front with a new, EMPTY message box focused. Hands off ~15 s.
#
#   ./claude-lock.sh             test the shipped guard (must be GREEN)
#   ./claude-lock.sh --sabotage  blindness never recognised (must be RED)
#   GUARD_SRC=<old AcceptGuard.swift> ./claude-lock.sh   replay a past guard (RED = the bug)
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
work="$(mktemp -d)"; trap 'rm -rf "$work"' EXIT
cp "${GUARD_SRC:-$here/../Sources/typeassist-input-macos/AcceptGuard.swift}" "$work/AcceptGuard.swift"
if [ "${1:-}" = "--sabotage" ]; then
    sed -i '' 's|private var looksBlind: Bool { !everReadable \&\& emptyReads >= Self.blindSamplesNeeded }|private var looksBlind: Bool { false }|' "$work/AcceptGuard.swift"
    grep -q 'looksBlind: Bool { false }' "$work/AcceptGuard.swift" || { echo "sabotage did not apply"; exit 2; }
fi
cp "$here/claude-main.swift" "$work/main.swift"
if [ -n "${GUARD_SRC:-}" ]; then
    # A past guard has neither the pid argument nor the re-split flag: drop them so
    # the same cases replay against it.
    perl -0pi -e 's/,\s*frontPid: \{[^\n]*\}\)/)/; s/, spanEdit: true//' "$work/main.swift"
fi
swiftc -O "$work/AcceptGuard.swift" "$work/main.swift" -o "$work/lock" 2>&1 | grep -E 'error' && exit 2
"$work/lock" ${CLAUDE_BUNDLE_ID:-}
