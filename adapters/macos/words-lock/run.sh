#!/bin/bash
# WORDS LOCK — the real app and real helper on a scratch data folder, real key events
# into a throwaway TextEdit. The whole flow that started this: a word Jordan had
# learned as "yours" (here, `teh`) is not offered its fix; Remove in Settings takes it
# out; the fix comes back — all on the real screen.
#
#   CONTROL      a non-word with one obvious fix (`thibg`) DOES raise the bubble, so
#                this setup can see a bubble at all
#   SILENT       `teh`, while learned: no cue window, bubble count unchanged
#   UNDONE       Settings ▸ Words Jordan learned ▸ unpin “teh”, Undo at once: teh is back,
#                pinned, not tombstoned, and no other word left
#   SILENT-AFTER-UNDO   `teh` again: still no bubble
#   REMOVED      unpin “teh” for good: the file no longer holds it and it is tombstoned
#   RETURNS      `teh` again: the bubble comes back (count +1, a cue window)
#   LIVE-ROW     that word then shows in the open Settings list by itself (no navigation)
#   HIDDEN-ROW   a word learned while the window is hidden shows when it is re-shown from the tray
#   ONE-WORD     a made-up word typed in three cases (Glorptix, GLORPTIX, glorptix) is learned
#                as ONE entry, shown as first seen
#
#   ./run.sh [APP]            must be GREEN (APP = a build with the Remove control)
#   ./run.sh --sabotage [APP] never presses Remove: RETURNS must be RED
#   ./run.sh <app built BEFORE the control>   REMOVED and RETURNS must be RED
#   ./run.sh <app where Remove does nothing>  REMOVED and RETURNS must be RED
#
# The seeded learned words are made up (`teh`, `zorbo`, `quillby`) — never a person's
# own. Hands off while it runs (~2 min): it types into TextEdit and opens Settings.
# It refuses to run if any Jordan is already running (the keys would teach it), if
# the screen is locked, or if the display is not held awake. Needs Accessibility for
# this Terminal, and an app signed as the installed Jordan is (so its helper holds the
# same grant). No screen recording. ~/.typeassist is never opened.
set -uo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
repo="$here/../../.."
sab=""
case "${1:-}" in --sabotage) sab=1; shift ;; esac
app="${1:-$repo/target/aarch64-apple-darwin/release/bundle/macos/TenCalmDigits.app}"
[ -d "$app" ] || { echo "no app at $app — build it first"; exit 2; }
app="$(cd "$app" && pwd -P)"  # the processes are found by this exact path

if pgrep -f "typeassist-app|typeassist-input-macos" >/dev/null; then
    echo "A Jordan is running. Quit it from its menu-bar icon first: these keys would be learned."; exit 2
fi
assertions="$(pmset -g assertions)"
case "$assertions" in *"PreventUserIdleDisplaySleep    1"*) ;; *) echo "hold the display awake first: caffeinate -d -i -t 3600 &"; exit 2 ;; esac
session="$(ioreg -n Root -d1 -a 2>/dev/null)"
case "$session" in *CGSSessionScreenIsLocked*) echo "the screen is locked"; exit 2 ;; esac

work="$(mktemp -d "$HOME/Library/Caches/words-lock.XXXXXX")" || exit 2
data="$work/data"; mkdir -p "$data"
printf '{"version":1,"correction_enabled":true,"patterns":[]}' > "$data/allow_list.json"
python3 - "$data/learned_lexicon.json" <<'PY'
import json,sys,time
ms=int(time.time()*1000)
ws=[{"word":w,"lane":{"kind":"fast"},"motor_verdict":"clean","tier":{"kind":"confirmed"},"occasions":6,
     "last_motor_evidence":0.0,"last_record_id":i+1,"last_seen_ms":ms-86400000,"plausibility":-2.5,
     "proximity":"near_known_edit2","norvig_freq":1688205,"version":4} for i,w in enumerate(["teh","zorbo","quillby"])]
json.dump({"version":1,"words":ws},open(sys.argv[1],"w"))
PY
log="$work/app.log"
editpid=""
cleanup() {
    [ -n "$editpid" ] && kill "$editpid" 2>/dev/null
    pkill -f "$app/Contents/MacOS/" 2>/dev/null
    sleep 1
    rm -rf "$work"
}
trap cleanup EXIT

swiftc -O "$here/main.swift" -o "$work/driver" 2>&1 | grep error && exit 2
status=0
say "Words lock starting. Hands off." &

open -n --env TYPEASSIST_DATA_DIR="$data" --stdout "$log" --stderr "$log" "$app"
for _ in $(seq 1 40); do
    apppid="$(pgrep -f "$app/Contents/MacOS/typeassist-app" | head -1)"
    helper="$(pgrep -f "$app/Contents/MacOS/typeassist-input-macos" | head -1)"
    [ -n "$apppid" ] && [ -n "$helper" ] && break; sleep 0.5
done
[ -n "${apppid:-}" ] && [ -n "${helper:-}" ] || { echo "the app or its helper did not start"; exit 2; }
sleep 4
grep -q "LEXICON_LOADED restored=3" <(sed 's/\x1b\[[0-9;]*m//g' "$log") || { echo "the made-up learned words did not load"; exit 2; }

: > "$work/lock.txt"
before="$(pgrep -x TextEdit || true)"
open -n -g -a TextEdit "$work/lock.txt" --args -ApplePersistenceIgnoreState YES \
    -CorrectSpellingAutomatically NO -CheckSpellingWhileTyping NO -SmartQuotes NO \
    -NSAutomaticPeriodSubstitutionEnabled NO -NSAutomaticCapitalizationEnabled NO
sleep 3
editpid="$(comm -13 <(echo "$before" | sort) <(pgrep -x TextEdit | sort) | head -1)"
[ -n "$editpid" ] || { echo "could not open a throwaway TextEdit"; exit 2; }

shown() { python3 - "$data/progress_snapshots.json" <<'PY'
import json,sys
try: d=json.load(open(sys.argv[1]))["days"]; print(sum(x.get("bubbles_shown",0) for x in d))
except Exception: print(0)
PY
}
drv() { "$work/driver" "$editpid" "$apppid" "$@"; }
cuesof() { grep -o 'CUES [0-9]*' | awk '{print $2}' | tail -1; }
check() { if [ "$2" = 1 ]; then echo "  PASS  $1 — $3"; else echo "  FAIL  $1 — $3"; status=1; fi; }

# ---- control: a one-fix non-word DOES bubble -----------------------------------------
s0="$(shown)"
c1="$(drv type:"thibg " wait:1.5 cues | cuesof)"
drv wait:5 del:6 type:"thing " wait:3 >/dev/null || exit 2
s1="$(shown)"
ok=0; [ "$s1" -gt "$s0" ] && [ "${c1:-0}" -gt 0 ] && ok=1
check CONTROL "$ok" "bubbles shown $s0 -> $s1, cue-sized windows seen: ${c1:-?}"

# ---- teh while learned: silent --------------------------------------------------------
c2="$(drv type:"here is teh " wait:1.5 cues | cuesof)"
drv wait:5 >/dev/null || exit 2
s2="$(shown)"
ok=0; [ "$s2" = "$s1" ] && [ "${c2:-0}" = 0 ] && ok=1
check SILENT "$ok" "bubbles shown stays $s1 -> $s2, cue windows: ${c2:-?}"

# ---- Settings ▸ Words Jordan learned ▸ unpin “teh”, then Undo straight away ---------------
pyread() { python3 - "$data/learned_lexicon.json" <<'PY'
import json,sys
try:
    d=json.load(open(sys.argv[1]))
    w=[x["word"].lower() for x in d.get("words",[])]
    print(1 if "teh" in w else 0, 1 if "teh" in d.get("removed",[]) else 0, 1 if "teh" in d.get("pinned",[]) else 0, 1 if ("zorbo" in w and "quillby" in w) else 0)
except Exception: print("0 0 0 0")
PY
}
if [ -z "$sab" ]; then
    out="$(drv settings remove:teh undo 2>&1)"; echo "  ... $(echo "$out" | tr '\n' ' ')"
else
    echo "  ... --sabotage: nothing is pressed in Settings"
    drv wait:2 >/dev/null || exit 2
fi
read -r inlist tomb pinned others <<<"$(pyread)"
ok=0; if [ -z "$sab" ]; then [ "$inlist" = 1 ] && [ "$tomb" = 0 ] && [ "$pinned" = 1 ] && [ "$others" = 1 ] && ok=1; else ok=1; fi
check UNDONE "$ok" "after unpin + Undo: teh in the file: $inlist, tombstoned: $tomb, pinned: $pinned, the other words still there: $others"
s2a="$(shown)"
c2b="$(drv type:"here is teh " wait:1.5 cues | cuesof)"
drv wait:5 >/dev/null || exit 2
s2b="$(shown)"
ok=0; [ "$s2b" = "$s2a" ] && [ "${c2b:-0}" = 0 ] && ok=1
check SILENT-AFTER-UNDO "$ok" "bubbles shown stays $s2a -> $s2b, cue windows: ${c2b:-?}"

# ---- unpin “teh” for good ---------------------------------------------------------------------
if [ -z "$sab" ]; then
    out="$(drv remove:teh 2>&1)"; echo "  ... $(echo "$out" | tr '\n' ' ')"
fi
read -r inlist tomb pinned others <<<"$(pyread)"
removed=$((1 - inlist))
ok=0; [ "$removed" = 1 ] && [ "$tomb" = 1 ] && [ "$others" = 1 ] && ok=1
check REMOVED "$ok" "teh gone from the learned file: $removed, tombstoned: $tomb, the other words still there: $others"

# ---- teh again: the fix returns -----------------------------------------------------------
s3a="$(shown)"
c3="$(drv type:"here is teh " wait:1.5 cues | cuesof)"
drv wait:4 >/dev/null || exit 2
s3="$(shown)"
ok=0; [ "$s3" -gt "$s3a" ] && [ "${c3:-0}" -gt 0 ] && ok=1
check RETURNS "$ok" "bubbles shown $s3a -> $s3, cue-sized windows seen: ${c3:-?}"

# ---- one word, three cases: ONE entry, shown as first seen ------------------------------------
# A novel made-up word typed three times (Glorptix, GLORPTIX, glorptix), each given time to
# settle: the occasions add up, so it is learned once, as ONE entry in the file.
drv type:"Glorptix " wait:7 type:"GLORPTIX " wait:7 type:"glorptix " wait:8 >/dev/null || exit 2
read -r entries first confirmed <<<"$(python3 - "$data/learned_lexicon.json" <<'PY'
import json,sys
try:
    d=json.load(open(sys.argv[1]))
    g=[w for w in d.get("words",[]) if w["word"].lower()=="glorptix"]
    print(len(g), g[0]["word"] if g else "-", sum(1 for w in g if w.get("tier",{}).get("kind")=="confirmed"))
except Exception: print("0 - 0")
PY
)"
ok=0; [ "$entries" = 1 ] && [ "$first" = "Glorptix" ] && [ "$confirmed" = 1 ] && ok=1
check ONE-WORD "$ok" "typed as Glorptix, GLORPTIX, glorptix: entries in the file: $entries (want 1), shown as: $first, confirmed: $confirmed"

# ---- a word learned from live typing shows in the open Settings list ----------------------------
# The window has stayed open and untouched since the unpin phases (no navigation): the
# Glorptix just learned must appear in the list by itself. (The learned-snapshot used to
# be announced before the file was written, so the list re-read the old file and stayed
# one learn behind.)
ingrid() { python3 - "$data/learned_lexicon.json" "$1" <<'PY'
import json,sys
try: d=json.load(open(sys.argv[1])); print("YES" if any(w["word"].lower()==sys.argv[2] for w in d.get("words",[])) else "no")
except Exception: print("no")
PY
}
rowsof() { drv rows | grep -o 'ROWS .*' | sed 's/^ROWS //'; }
seen=no
for _ in $(seq 1 14); do rowsof | grep -qi glorptix && { seen=yes; break; }; sleep 1; done
if [ "$(ingrid glorptix)" != YES ]; then
    check LIVE-ROW 0 "NOT PROVEN: glorptix never reached the file, so the list could not show it"
else
    ok=0; [ "$seen" = yes ] && ok=1
    check LIVE-ROW "$ok" "learned from live typing (in the file), on screen in the open list without navigating: $seen — rows: $(rowsof)"
fi

# ---- learned while the window is hidden, then re-shown from the tray -----------------------------
drv close >/dev/null || exit 2
drv type:"Wuzzlemp " wait:7 type:"WUZZLEMP " wait:7 type:"wuzzlemp " wait:9 >/dev/null || exit 2
drv tray:"Settings…" >/dev/null 2>&1
seen=no
for _ in $(seq 1 6); do rowsof | grep -qi wuzzlemp && { seen=yes; break; }; sleep 1; done
if [ "$(ingrid wuzzlemp)" != YES ]; then
    check HIDDEN-ROW 0 "NOT PROVEN: wuzzlemp never reached the file"
else
    ok=0; [ "$seen" = yes ] && ok=1
    check HIDDEN-ROW "$ok" "learned while the window was hidden, then Settings… from the tray: shown: $seen — rows: $(rowsof)"
fi

[ $status = 0 ] && echo "WORDS LOCK: GREEN" || echo "WORDS LOCK: RED"
exit $status
