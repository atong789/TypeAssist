#!/bin/bash
# Break-it lock on the REAL Claude app with its accessibility tree OFF.
# Needs Accessibility for this Terminal, the app under test running (CLAUDE_BUNDLE_ID selects it; default the Claude app; slack-lock.sh = Slack), and — when it says
# WAITING — Claude in front with a new, EMPTY message box focused. Hands off ~15 s.
#
#   ./claude-lock.sh             test the shipped guard (must be GREEN)
#   ./claude-lock.sh --sabotage  blindness never recognised (must be RED)
#   ./claude-lock.sh --sabotage=span  the re-split refused even on the proven surface (must be RED)
#   ./claude-lock.sh --sabotage=list  Slack removed from the proven list (Slack must go RED; Claude stays GREEN)
#   ./claude-lock.sh --sabotage=wide  the re-split allowed on EVERY blind surface (must be RED)
#   GUARD_SRC=<old AcceptGuard.swift> ./claude-lock.sh   replay a past guard (RED = the bug)
#       (GUARD_SAME_API=1 replays a guard that already has the proven-surface list, e.g. the
#        Claude-only 0.7.1 guard on Slack: RED = Slack refused. Add GUARD_HAS_PID=1 for the 0.7.0 guard: RED on case 2 = a re-split refused here)
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
work="$(mktemp -d)"; trap 'rm -rf "$work"' EXIT
cp "${GUARD_SRC:-$here/../Sources/typeassist-input-macos/AcceptGuard.swift}" "$work/AcceptGuard.swift"
if [ "${1:-}" = "--sabotage=span" ]; then
    sed -i '' 's|private var onProvenSurface: Bool { frontBundle().map { Self.provenBlindSurfaces.contains($0) } ?? false }|private var onProvenSurface: Bool { false }|' "$work/AcceptGuard.swift"
    grep -q 'onProvenSurface: Bool { false }' "$work/AcceptGuard.swift" || { echo "sabotage did not apply"; exit 2; }
fi
if [ "${1:-}" = "--sabotage=list" ]; then
    # The proven list loses Slack: the Claude app must still be GREEN, Slack must go RED.
    sed -i '' '/"com.tinyspeck.slackmacgap",.*\/\/ Slack/d' "$work/AcceptGuard.swift"
    ! grep -q 'com.tinyspeck.slackmacgap' "$work/AcceptGuard.swift" || { echo "sabotage did not apply"; exit 2; }
fi
if [ "${1:-}" = "--sabotage=wide" ]; then
    sed -i '' 's|private var onProvenSurface: Bool { frontBundle().map { Self.provenBlindSurfaces.contains($0) } ?? false }|private var onProvenSurface: Bool { true }|' "$work/AcceptGuard.swift"
    grep -q 'onProvenSurface: Bool { true }' "$work/AcceptGuard.swift" || { echo "sabotage did not apply"; exit 2; }
fi
if [ "${1:-}" = "--sabotage" ]; then
    sed -i '' 's|private var looksBlind: Bool { !everReadable \&\& emptyReads >= Self.blindSamplesNeeded }|private var looksBlind: Bool { false }|' "$work/AcceptGuard.swift"
    grep -q 'looksBlind: Bool { false }' "$work/AcceptGuard.swift" || { echo "sabotage did not apply"; exit 2; }
fi
cp "$here/claude-main.swift" "$work/main.swift"
if [ -n "${GUARD_SRC:-}" ] && [ -z "${GUARD_SAME_API:-}" ]; then
    # A past guard has neither the pid argument nor the re-split flag: drop them so
    # the same cases replay against it.
    if [ -n "${GUARD_HAS_PID:-}" ]; then
        # The 0.7.0 guard: it has the pid argument and the re-split flag, but not the
        # proven-surface list. Replaying it on the real Claude app reproduces the bug
        # (a re-split refused as caret_blind_span); the offer-signal lines are dropped.
        perl -0pi -e 's/, frontBundle: \{[^\n]*\}\)/)/g; s/\w+\.resplitWithheld\(\)/(true as Bool)/g' "$work/main.swift"
    else
        perl -0pi -e 's/,\s*frontPid: \{[^\n]*\}\)/)/g; s/, spanEdit: true//; s/\w+\.resplitWithheld\(\)/(true as Bool)/g' "$work/main.swift"
    fi
fi
swiftc -O "$work/AcceptGuard.swift" "$work/main.swift" -o "$work/lock" 2>&1 | grep -E 'error' && exit 2
"$work/lock" ${CLAUDE_BUNDLE_ID:-}
