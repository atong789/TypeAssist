#!/bin/bash
# Break-it lock for case-only fixes (`chinese ` -> `Chinese `): the PRODUCTION
# injector (Accessibility.injectCorrection, built from the real source) must turn
# a lowercase word into its capital form in a real TextEdit. Delivery is changed
# to postToPid so keys go only to the throwaway TextEdit: they never pass the
# session event tap, so an installed Jordan cannot see or learn from them.
# Windows open in the background. Needs Accessibility for this Terminal.
#
#   ./run.sh             test the shipped injector (must pass)
#   ./run.sh --sabotage  make the injector type every letter lowercase (must FAIL)
# (Native Cocoa reads the unicode payload, so dropping the Shift flag alone does
# not change a native result; the Chromium-class case is covered by QA-21 notes.)
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
work="$(mktemp -d)"; pid=""
cleanup() { [ -n "$pid" ] && kill "$pid" 2>/dev/null; rm -rf "$work"; }; trap cleanup EXIT
python3 - "$here/../Sources/typeassist-input-macos/Accessibility.swift" "$work/Accessibility.swift" "${1:-}" <<'PY'
import sys
s = open(sys.argv[1]).read()
s = s.replace("enum Accessibility {", "enum Accessibility {\n    static var targetPid: pid_t = 0", 1)
s = s.replace(".post(tap: .cgSessionEventTap)", ".postToPid(Accessibility.targetPid)")
if sys.argv[3] == "--sabotage":
    needle = "let units = Array(String(character).utf16)"
    assert s.count(needle) == 1, "sabotage did not apply"
    s = s.replace(needle, "let units = Array(String(character).lowercased().utf16)")
open(sys.argv[2], "w").write(s)
PY
cp "$here/main.swift" "$work/main.swift"
swiftc -O "$work/Accessibility.swift" "$work/main.swift" -o "$work/lock" 2>&1 | grep -E 'error' && exit 2
: > "$work/case-lock.txt"
before="$(pgrep -x TextEdit || true)"
open -n -g -a TextEdit "$work/case-lock.txt" --args -ApplePersistenceIgnoreState YES -CorrectSpellingAutomatically NO -CheckSpellingWhileTyping NO -SmartQuotes NO -NSAutomaticPeriodSubstitutionEnabled NO -NSAutomaticCapitalizationEnabled NO
sleep 3
pid="$(comm -13 <(echo "$before" | sort) <(pgrep -x TextEdit | sort) | head -1)"
[ -n "$pid" ] || { echo "could not open a throwaway TextEdit"; exit 2; }
"$work/lock" "$pid"
