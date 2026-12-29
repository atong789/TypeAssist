#!/bin/bash
# REPRODUCTION (diagnosis only — asserts nothing, fixes nothing): a word learned from
# live typing while Settings is open — does the "Words Jordan learned" list show it?
# The real app and helper on a scratch data folder, real keys into a throwaway TextEdit.
#
#   ./repro-live.sh [--undo-first] [APP]
#
# Timeline printed, one line per second after the third word: is the word IN THE FILE,
# and is it ON THE SCREEN (the Settings rows read through accessibility)? Then the three
# ways a person gets back to the list: close + reopen the window (the app only hides
# it), Today -> Settings in the sidebar, and a full quit + relaunch.
# --undo-first: unpin and Undo a seeded word before typing (the order of the hand test).
# Needs every Jordan quit, the display held awake and the screen unlocked.
set -uo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
repo="$here/../../.."
undo=""
case "${1:-}" in --undo-first) undo=1; shift ;; esac
app="${1:-$repo/target/aarch64-apple-darwin/release/bundle/macos/TenCalmDigits.app}"
[ -d "$app" ] || { echo "no app at $app"; exit 2; }
app="$(cd "$app" && pwd -P)"
if pgrep -f "typeassist-app|typeassist-input-macos" >/dev/null; then echo "A Jordan is running. Quit it first."; exit 2; fi
assertions="$(pmset -g assertions)"
case "$assertions" in *"PreventUserIdleDisplaySleep    1"*) ;; *) echo "hold the display awake first"; exit 2 ;; esac
session="$(ioreg -n Root -d1 -a 2>/dev/null)"
case "$session" in *CGSSessionScreenIsLocked*) echo "the screen is locked"; exit 2 ;; esac

work="$(mktemp -d "$HOME/Library/Caches/words-repro.XXXXXX")" || exit 2
data="$work/data"; mkdir -p "$data"
printf '{"version":1,"correction_enabled":true,"patterns":[]}' > "$data/allow_list.json"
python3 - "$data/learned_lexicon.json" <<'PY'
import json,sys,time
ms=int(time.time()*1000)
ws=[{"word":w,"lane":{"kind":"fast"},"motor_verdict":"clean","tier":{"kind":"confirmed"},"occasions":4,
     "last_motor_evidence":0.0,"last_record_id":i+1,"last_seen_ms":ms-86400000,"plausibility":-2.5,
     "proximity":"far_from_known","norvig_freq":0,"version":4} for i,w in enumerate(["brinkle","krutrimish"])]
json.dump({"version":1,"words":ws},open(sys.argv[1],"w"))
PY
log="$work/app.log"; editpid=""
cleanup() { [ -n "$editpid" ] && kill "$editpid" 2>/dev/null; pkill -f "$app/Contents/MacOS/" 2>/dev/null; sleep 1; rm -rf "$work"; }
trap cleanup EXIT
swiftc -O "$here/main.swift" -o "$work/driver" 2>&1 | grep error && exit 2

launch() {
    open -n --env TYPEASSIST_DATA_DIR="$data" --stdout "$log" --stderr "$log" "$app"
    for _ in $(seq 1 40); do
        apppid="$(pgrep -f "$app/Contents/MacOS/typeassist-app" | head -1)"
        helper="$(pgrep -f "$app/Contents/MacOS/typeassist-input-macos" | head -1)"
        [ -n "$apppid" ] && [ -n "$helper" ] && break; sleep 0.5
    done
    [ -n "${apppid:-}" ] && [ -n "${helper:-}" ] || { echo "the app or its helper did not start"; exit 2; }
    sleep 4
}
launch
: > "$work/lock.txt"; before="$(pgrep -x TextEdit || true)"
open -n -g -a TextEdit "$work/lock.txt" --args -ApplePersistenceIgnoreState YES -CorrectSpellingAutomatically NO -CheckSpellingWhileTyping NO -SmartQuotes NO -NSAutomaticPeriodSubstitutionEnabled NO -NSAutomaticCapitalizationEnabled NO
sleep 3
editpid="$(comm -13 <(echo "$before" | sort) <(pgrep -x TextEdit | sort) | head -1)"
[ -n "$editpid" ] || { echo "could not open a throwaway TextEdit"; exit 2; }
drv() { "$work/driver" "$editpid" "$apppid" "$@"; }
infile() { python3 - "$data/learned_lexicon.json" <<'PY'
import json,sys
try: d=json.load(open(sys.argv[1])); print("YES" if any(w["word"].lower()=="snorvish" for w in d.get("words",[])) else "no")
except Exception: print("unreadable")
PY
}
rows() { drv rows | grep -o 'ROWS .*' | sed 's/^ROWS //'; }
onscreen() { rows | grep -qi snorvish && echo YES || echo no; }
line() { echo "  $1 | file: $(infile) | screen: $(onscreen) | rows: $(rows)"; }

echo "== scenario: $([ -n "$undo" ] && echo 'unpin + Undo first (the hand-test order)' || echo 'fresh Settings session, nothing pressed first')"
drv settings | tail -1
line "Settings open, before typing   "
if [ -n "$undo" ]; then
    drv remove:brinkle undo | tr '\n' ' '; echo
    line "after unpin + Undo             "
fi
echo "== typing Snorvish, SNORVISH, snorvish (a made-up word) ~7 s apart"
drv type:"Snorvish " wait:7 type:"SNORVISH " wait:7 type:"snorvish " >/dev/null || exit 2
t0=$SECONDS
for i in $(seq 1 18); do line "t+${i}s after the 3rd word     "; sleep 1; done
if [ -n "${SECOND:-}" ]; then
    echo "== a SECOND made-up word (Wuzzlemp, WUZZLEMP, wuzzlemp) while the list is still open and stale"
    infile2() { python3 - "$data/learned_lexicon.json" <<'PY'
import json,sys
try: d=json.load(open(sys.argv[1])); print("YES" if any(w["word"].lower()=="wuzzlemp" for w in d.get("words",[])) else "no")
except Exception: print("unreadable")
PY
    }
    drv type:"Wuzzlemp " wait:7 type:"WUZZLEMP " wait:7 type:"wuzzlemp " >/dev/null || exit 2
    for i in $(seq 1 14); do echo "  t+${i}s | file has snorvish: $(infile) wuzzlemp: $(infile2) | rows: $(rows)"; sleep 1; done
fi
echo "== close the window, then re-show it from the tray's \"Settings…\" item"
drv close | tail -1
sleep 1
drv tray:"Settings…" | tail -1
echo "  peek: $(drv peek | grep PEEK)"
line "after close + tray Settings…  "
echo "== close the window (the app hides it) and reopen with \"Open the App\""
drv close | tail -1
sleep 1
drv reopen | tail -1
echo "  peek right after reopen: $(drv peek | grep PEEK)"
sleep 4
echo "  peek 4 s later         : $(drv peek | grep PEEK)"
line "after close + reopen          "
echo "== Today -> Settings in the sidebar"
drv tab:Today | tail -1
drv tab:Settings | tail -1
line "after Today -> Settings       "
echo "== quit and relaunch (the data folder kept)"
pkill -f "$app/Contents/MacOS/"; sleep 3
launch
drv settings | tail -1
line "after quit + relaunch         "
echo "== file at the end: $(python3 - "$data/learned_lexicon.json" <<'PY'
import json,sys
d=json.load(open(sys.argv[1])); print([(w["word"],w["occasions"]) for w in d["words"]], "pinned", d.get("pinned"))
PY
)"
