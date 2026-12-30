#!/bin/bash
# Fake-caret lock for the caret-blind accept rules. No app, keys or permissions.
#
#   ./blind-unit.sh             shipped guard (must be GREEN)
#   ./blind-unit.sh --sabotage  blindness never recognised (must be RED)
#   ./blind-unit.sh --sabotage=span   the re-split rule widened to every blind surface (must be RED)
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
work="$(mktemp -d)"; trap 'rm -rf "$work"' EXIT
cp "${GUARD_SRC:-$here/../Sources/typeassist-input-macos/AcceptGuard.swift}" "$work/AcceptGuard.swift"
if [ "${1:-}" = "--sabotage=span" ]; then
    # The over-broad gate that shipped the bug: any blind, non-web surface places a re-split.
    sed -i '' 's|return spanEdit \&\& !onProvenSurface ? .abort(reason: Self.blindSpanAbort)|return false ? .abort(reason: Self.blindSpanAbort)|' "$work/AcceptGuard.swift"
    grep -q 'return false ? .abort' "$work/AcceptGuard.swift" || { echo "sabotage did not apply"; exit 2; }
fi
if [ "${1:-}" = "--sabotage" ]; then
    sed -i '' 's|private var looksBlind: Bool { !everReadable \&\& emptyReads >= Self.blindSamplesNeeded }|private var looksBlind: Bool { false }|' "$work/AcceptGuard.swift"
    grep -q 'looksBlind: Bool { false }' "$work/AcceptGuard.swift" || { echo "sabotage did not apply"; exit 2; }
fi
cp "$here/blind-unit.swift" "$work/main.swift"
swiftc -O "$work/AcceptGuard.swift" "$work/main.swift" -o "$work/unit" 2>&1 | grep -E 'error' && exit 2
"$work/unit"
