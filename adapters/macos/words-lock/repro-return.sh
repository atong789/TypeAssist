#!/bin/bash
# REPRODUCTION (diagnosis only): three made-up words, four sightings each, ~6 s apart, Settings open throughout.
# live typing while Settings is open — does the "Words Jordan learned" list show it?
# The real app and helper on a scratch data folder, real keys into a throwaway TextEdit.
#
#   ./repro-side.sh [APP]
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
: > "$data/debug_logging.on"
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
inf() { python3 - "$data/learned_lexicon.json" "$1" <<'PY'
import json,sys
try:
    d=json.load(open(sys.argv[1])); e=[w for w in d.get("words",[]) if w["word"].lower()==sys.argv[2]]
    print("YES(%d)"%e[0]["occasions"] if e else "no")
except Exception: print("unreadable")
PY
}
rows() { drv rows | grep -o 'ROWS .*' | sed 's/^ROWS //'; }
ALL="ostrelin mirthane pravenko lorbistan drombula yelmora"
stamp() { local o=""; for w in $ALL; do o="$o $w:$(inf $w)"; done; echo "  $1 |$o"; }
drv settings | tail -1
echo "  layout: $(drv side | grep SIDE)"
stamp "Settings open and visible, before typing"
# phase A: Return straight after each sighting (before the ~5 s a sighting needs), and a
# blank line between words.  phase B: the same, but Return only after 6 s of waiting.
run_word() { # $1 = quick|late, then the four sightings
    local mode="$1"; shift
    echo "== [$mode] $*  (Return $([ "$mode" = quick ] && echo 'straight after each sighting' || echo 'after 6 s idle'); then a blank line)"
    for x in "$@"; do
        if [ "$mode" = quick ]; then drv type:"$x " ret wait:6 >/dev/null || exit 2
        else drv type:"$x " wait:6 ret >/dev/null || exit 2; fi
    done
    drv ret >/dev/null
    echo "  layout: $(drv side:check | grep SIDE | sed 's/settings_onscreen=\([^ ]*\).*overlap_area=\([0-9]*\).*/settings_onscreen=\1 overlap=\2/')"
    for i in 1 2 3 4 5 6 7 8 9 10; do stamp "t+${i}s"; sleep 1; done
}
run_word quick ostrelin Ostrelin OSTRELIN ostrelin
run_word quick mirthane Mirthane MIRTHANE Mirthane
run_word quick pravenko Pravenko PRAVENKO pravenko
run_word late lorbistan Lorbistan LORBISTAN lorbistan
run_word late drombula Drombula DROMBULA Drombula
run_word late yelmora Yelmora YELMORA yelmora
echo "== final file: $(python3 - "$data/learned_lexicon.json" <<'PY'
import json,sys
d=json.load(open(sys.argv[1])); print([(w["word"],w["tier"]["kind"],w["occasions"]) for w in d["words"]])
PY
)"
echo "== log lines naming the words (debug logging on):"; grep -iE "ostrelin|mirthane|pravenko|lorbistan|drombula|yelmora" "$log" "$data"/*.log 2>/dev/null | sed "s/\x1b\[[0-9;]*m//g" | cut -c1-240 | tail -60
echo "== line clears / lexicon saves:"; grep -E "LINE_RESET|LEXICON_SAVED|LINE_CLEAR|line.clear" "$log" | sed "s/\x1b\[[0-9;]*m//g" | cut -c1-140 | tail -30

cp "$log" /private/tmp/claude-501/handtest/return-run.log
