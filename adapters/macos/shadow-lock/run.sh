#!/bin/bash
# SHADOW-REACH LOCK — the real app and real helper on a scratch data folder, real
# key events into a throwaway TextEdit. Locks four things on a real machine:
#   ROW      a real two-drift correction writes one numbers-only row, right fields
#   NOBUBBLE the shadow never shows a bubble: no cue-sized window, bubble count
#            unchanged by the two-drift word (while a one-slip CONTROL word does
#            raise it, so the check can actually see a bubble)
#   NOWORDS  the file holds no typed or corrected word
#   LOUD     when the data folder and the row file cannot be written, SHADOWREACH_INTEGRITY_BROKEN
#            is logged (the lost row is counted, never silent)
#
#   ./run.sh [APP]                 must be GREEN (APP = a build with the shadow)
#   ./run.sh --sabotage=bubble     the "two-drift" word is one that bubbles: NOBUBBLE must be RED
#   ./run.sh <app built BEFORE the shadow>   ROW and LOUD must be RED
#
# Hands off while it runs (~3 min): it types into TextEdit. It refuses to run if
# any Jordan is already running (the keys would teach it), if the screen is
# locked, or if the display is not held awake. Needs Accessibility for this
# Terminal, and an app signed as the installed Jordan is (so its helper holds the
# same grant). No screen recording. ~/.typeassist is never opened.
set -uo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
repo="$here/../../.."
sab=""
case "${1:-}" in --sabotage=bubble) sab=bubble; shift ;; esac
app="${1:-$repo/target/aarch64-apple-darwin/release/bundle/macos/TenCalmDigits.app}"
[ -d "$app" ] || { echo "no app at $app — build it first"; exit 2; }
app="$(cd "$app" && pwd -P)"  # the processes are found by this exact path

# ---- refuse unsafe starts ----------------------------------------------------
if pgrep -f "typeassist-app|typeassist-input-macos" >/dev/null; then
    echo "A Jordan is running. Quit it from its menu-bar icon first: these keys would be learned."; exit 2
fi
# (Captured first: `grep -q` closing a pipe early would fail under pipefail.)
assertions="$(pmset -g assertions)"
case "$assertions" in *"PreventUserIdleDisplaySleep    1"*) ;; *) echo "hold the display awake first: caffeinate -d -i -t 3600 &"; exit 2 ;; esac
session="$(ioreg -n Root -d1 -a 2>/dev/null)"
case "$session" in *CGSSessionScreenIsLocked*) echo "the screen is locked"; exit 2 ;; esac

# Not under $TMPDIR: the app refuses to start from a path with a symlink (/var).
work="$(mktemp -d "$HOME/Library/Caches/shadow-lock.XXXXXX")" || exit 2
data="$work/data"; mkdir -p "$data"
printf '{"version":1,"correction_enabled":true,"patterns":[]}' > "$data/allow_list.json"
log="$work/app.log"
editpid=""; apppid=""
cleanup() {
    chmod -R u+rwx "$data" 2>/dev/null
    [ -n "$editpid" ] && kill "$editpid" 2>/dev/null
    pkill -f "$app/Contents/MacOS/" 2>/dev/null
    sleep 1
    rm -rf "$work"
}
trap cleanup EXIT

swiftc -O "$here/main.swift" -o "$work/driver" 2>&1 | grep error && exit 2
status=0
say "Shadow lock starting. Hands off." &

# ---- the real app, scratch data ------------------------------------------------
open -n --env TYPEASSIST_DATA_DIR="$data" --stdout "$log" --stderr "$log" "$app"
for _ in $(seq 1 40); do
    apppid="$(pgrep -f "$app/Contents/MacOS/typeassist-app" | head -1)"
    helper="$(pgrep -f "$app/Contents/MacOS/typeassist-input-macos" | head -1)"
    [ -n "$apppid" ] && [ -n "$helper" ] && break; sleep 0.5
done
[ -n "$apppid" ] && [ -n "$helper" ] || { echo "the app or its helper did not start"; exit 2; }
sleep 4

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
check() { # name, ok, detail
    if [ "$2" = 1 ]; then echo "  PASS  $1 — $3"; else echo "  FAIL  $1 — $3"; status=1; fi
}

# ---- control: a one-slip word that DOES bubble ---------------------------------
s0="$(shown)"
drv type:"teh " wait:1.5 cues > "$work/c1.txt" || exit 2
control_cues="$(grep -o 'CUES [0-9]*' "$work/c1.txt" | awk '{print $2}')"
drv wait:5 del:4 type:"the " wait:4 || exit 2
s1="$(shown)"
echo "control word: bubbles shown $s0 -> $s1, cue-sized windows seen: ${control_cues:-?}"
[ "$s1" -gt "$s0" ] || { echo "the control word raised no bubble: this setup cannot see a bubble, so NOBUBBLE would prove nothing"; status=1; }

# ---- the two-drift word ----------------------------------------------------------
# `appliciaton` has TWO real words two edits away (application, applicator), so the long-word
# offer stays quiet and the shadow is still only watching. (A word with ONE target, like
# `govrnmnet`, now raises the ordinary bubble: that is twodrift-lock's case.)
word="appliciaton"; fixed="application"
[ "$sab" = bubble ] && { word="teh"; fixed="the"; }
drv type:"$word " wait:1.5 cues > "$work/c2.txt" || exit 2
two_cues="$(grep -o 'CUES [0-9]*' "$work/c2.txt" | awk '{print $2}')"
drv wait:5 del:$(( ${#word} + 1 )) type:"$fixed " wait:5 || exit 2
s2="$(shown)"
nob=1; detail="bubbles shown stays $s1"
[ "$s2" = "$s1" ] || { nob=0; detail="bubbles shown went $s1 -> $s2"; }
if [ "${control_cues:-0}" -gt 0 ] && [ "${two_cues:-0}" -gt 0 ]; then nob=0; detail="$detail; a cue-sized window was on screen"; fi
check NOBUBBLE "$nob" "$detail (cue windows: control ${control_cues:-?}, two-drift ${two_cues:-?})"

# ---- the row ---------------------------------------------------------------------
rowfile="$data/reach_events.jsonl"
for _ in $(seq 1 20); do [ -s "$rowfile" ] && break; sleep 1; done
res="$(python3 - "$rowfile" <<'PY'
import json,sys
try: rows=[json.loads(l) for l in open(sys.argv[1]) if l.strip()]
except Exception: rows=[]
good=[r for r in rows if r.get("two_drift") and r["two_drift"]["pattern"]=="drop+extra"
      and r["two_drift"]["keys"]=="ii" and r["two_drift"]["positions"]==[6,9]
      and r["verdict"]=="corrected" and r.get("ungated_hit") is True and r["v"]==1
      and r["ungated"] and r["ungated"]["two_step"] and r["n_gated"]==0 and r["reach_version"]==1]
print("1" if len(good)==1 else "0", len(rows))
PY
)"
check ROW "${res%% *}" "exactly one drop+extra row (ii, positions 6 and 9, corrected, reach hit); ${res##* } row(s) in the file"
if [ -f "$rowfile" ] && grep -qiE "appliciaton|application|teh\b|\"the\"" "$rowfile"; then check NOWORDS 0 "a word is in the file"
else check NOWORDS "$([ -f "$rowfile" ] && echo 1 || echo 0)" "no typed or corrected word in the file"; fi

# ---- dead writer: the folder cannot be written ----------------------------------
# A read-only folder alone does not stop an append to a file that exists: make both dead.
[ -f "$rowfile" ] && chmod 444 "$rowfile"
chmod 555 "$data"
drv type:"appliciaton " wait:5 del:12 type:"application " wait:3 || { chmod 755 "$data"; exit 2; }
echo "waiting for the next periodic dump (up to 75 s) ..."
loud=0
for _ in $(seq 1 75); do
    grep -q "SHADOWREACH_INTEGRITY_BROKEN" "$log" 2>/dev/null && { loud=1; break; }; sleep 1
done
chmod 755 "$data"; [ -f "$rowfile" ] && chmod 644 "$rowfile"
check LOUD "$loud" "SHADOWREACH_INTEGRITY_BROKEN logged after the folder became unwritable"
grep -h "SHADOWREACH" "$log" 2>/dev/null | sed 's/\x1b\[[0-9;]*m//g' | tail -2 | cut -c1-330

[ $status = 0 ] && echo "SHADOW LOCK: GREEN" || echo "SHADOW LOCK: RED"
exit $status
