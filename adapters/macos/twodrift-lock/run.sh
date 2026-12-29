#!/bin/bash
# TWO-DRIFT OFFER LOCK — the real app and real helper on a scratch data folder, real key
# events into a throwaway TextEdit, a real Shift tap. A long word typed with two slips
# and exactly one real word two edits away gets the ordinary bubble; nothing else does.
#
#   CONTROL  a one-slip word (`teh`) raises a bubble, so this setup can see one at all
#   FIRE     `aplictaion ` raises a bubble within seconds, and the app's own log names the
#            right fix (`aplictaion -> application`, lane two_drift)
#   ACCEPT   a Shift tap puts `application ` in the field (nothing is ever auto-applied)
#   SHORT    `ifhgt ` (five letters, one target: fight) raises none — the floor is six
#   AMBIG    `appliciaton ` (two real words two edits away) raises none
#   STALE    a key a few ms after the space beats the worker: no bubble, counted `stale`
#   LIVEBIT  an unaccepted offer still writes its shadow-reach row, live_lane_would_suggest true
#   BOOKS    TWODRIFT_DUMP reconciles (no TWODRIFT_INTEGRITY_BROKEN) with offered = 2, stale >= 1
#
#   ./run.sh [APP]                     must be GREEN (APP = a build with the offer)
#   ./run.sh --sabotage=fire|short|ambig   types the wrong word into that slot: that check must go RED
#   ./run.sh <app built BEFORE the offer>  FIRE, ACCEPT, LIVEBIT and BOOKS must be RED
#
# Hands off while it runs (~4 min): it types into TextEdit. It refuses to run if any Jordan
# is already running (the keys would teach it), if the screen is locked, or if the display
# is not held awake (caffeinate -d -i -t 3600). Needs Accessibility for this Terminal and an
# app signed as the installed Jordan is. No screen recording. ~/.typeassist is never opened.
set -uo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
repo="$here/../../.."
sab=""
case "${1:-}" in --sabotage=fire|--sabotage=short|--sabotage=ambig) sab="${1#--sabotage=}"; shift ;; esac
app="${1:-$repo/target/aarch64-apple-darwin/release/bundle/macos/TenCalmDigits.app}"
[ -d "$app" ] || { echo "no app at $app — build it first"; exit 2; }
app="$(cd "$app" && pwd -P)"  # the processes are found by this exact path

# ---- refuse unsafe starts ----------------------------------------------------
P='typeassist-''app|typeassist-input''-macos'
if pgrep -f "$P" >/dev/null; then
    echo "A Jordan is running. Quit it from its menu-bar icon first: these keys would be learned."; exit 2
fi
assertions="$(pmset -g assertions)"
case "$assertions" in *"PreventUserIdleDisplaySleep    1"*) ;; *) echo "hold the display awake first: caffeinate -d -i -t 3600 &"; exit 2 ;; esac
session="$(ioreg -n Root -d1 -a 2>/dev/null)"
case "$session" in *CGSSessionScreenIsLocked*) echo "the screen is locked"; exit 2 ;; esac

# Not under $TMPDIR: the app refuses to start from a path with a symlink (/var).
work="$(mktemp -d "$HOME/Library/Caches/twodrift-lock.XXXXXX")" || exit 2
data="$work/data"; mkdir -p "$data"
printf '{"version":1,"correction_enabled":true,"patterns":[]}' > "$data/allow_list.json"
: > "$data/debug_logging.on"
log="$work/app.log"
editpid=""; apppid=""
cleanup() {
    [ -n "$editpid" ] && kill "$editpid" 2>/dev/null
    pkill -f "$app/Contents/MacOS/" 2>/dev/null
    sleep 1
    [ -n "${KEEP_LOG:-}" ] && cp "$log" "$KEEP_LOG" 2>/dev/null
    rm -rf "$work"
}
trap cleanup EXIT

swiftc -O "$here/main.swift" -o "$work/driver" 2>&1 | grep error && exit 2
status=0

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
cues_of() { grep -o 'CUES [0-9]*' "$1" | awk '{print $2}'; }
text_of() { grep -o 'TEXT \[.*\]' "$1" | sed 's/^TEXT \[//; s/\]$//; s/.*|//'; }  # the last line
bubble_log="$data/bubble_debug.log"
lines_with() { grep -c "$1" "$bubble_log" 2>/dev/null || true; }

# the word typed in each slot (a sabotage swaps in a word that does not belong there)
w_fire="aplictaion"; t_fire="application"
w_short="ifhgt"
w_ambig="appliciaton"
[ "$sab" = fire ]  && w_fire="ifhgt"
[ "$sab" = short ] && w_short="govrnmnet"
[ "$sab" = ambig ] && w_ambig="aplictaions"

# ---- CONTROL: a one-slip word that DOES bubble ---------------------------------
s0="$(shown)"
drv type:"teh " wait:1.5 cues > "$work/c0.txt" || exit 2
control_cues="$(cues_of "$work/c0.txt")"
drv wait:6 ret || exit 2
sleep 3; s1="$(shown)"
check CONTROL "$([ "$s1" -gt "$s0" ] && [ "${control_cues:-0}" -gt 0 ] && echo 1 || echo 0)" "teh: bubbles shown $s0 -> $s1, cue-sized windows ${control_cues:-?} (without this the NO-bubble checks prove nothing)"

# ---- FIRE ------------------------------------------------------------------------
n_log0="$(lines_with "$w_fire -> $t_fire .*lane=two_drift")"
drv type:"$w_fire " wait:1.5 cues > "$work/c1.txt" || exit 2
fire_cues="$(cues_of "$work/c1.txt")"
sleep 3; s2="$(shown)"
n_log1="$(lines_with "$w_fire -> $t_fire .*lane=two_drift")"
ok=0; [ "${fire_cues:-0}" -gt 0 ] && [ "$s2" -gt "$s1" ] && [ "$n_log1" -gt "$n_log0" ] && ok=1
check FIRE "$ok" "$w_fire: cue windows ${fire_cues:-?}, bubbles shown $s1 -> $s2, log line naming $t_fire (lane two_drift) $n_log0 -> $n_log1"

# ---- ACCEPT ----------------------------------------------------------------------
drv shift wait:2 text > "$work/c2.txt" || exit 2
got="$(text_of "$work/c2.txt")"
check ACCEPT "$([ "$got" = "$t_fire " ] && echo 1 || echo 0)" "after one Shift tap the last line holds [$got], wanted [$t_fire ]"

# ---- SHORT: five letters, one target, no bubble -----------------------------------
drv wait:6 ret || exit 2
s3="$(shown)"
drv type:"$w_short " wait:1.5 cues > "$work/c3.txt" || exit 2
short_cues="$(cues_of "$work/c3.txt")"; sleep 3; s4="$(shown)"
check SHORT "$([ "${short_cues:-1}" = 0 ] && [ "$s4" = "$s3" ] && echo 1 || echo 0)" "$w_short: cue windows ${short_cues:-?}, bubbles shown $s3 -> $s4 (none wanted)"

# ---- AMBIG: two real words two edits away, no bubble -------------------------------
drv wait:6 ret || exit 2
s5="$(shown)"
drv type:"$w_ambig " wait:1.5 cues > "$work/c4.txt" || exit 2
ambig_cues="$(cues_of "$work/c4.txt")"; sleep 3; s6="$(shown)"
check AMBIG "$([ "${ambig_cues:-1}" = 0 ] && [ "$s6" = "$s5" ] && echo 1 || echo 0)" "$w_ambig: cue windows ${ambig_cues:-?}, bubbles shown $s5 -> $s6 (none wanted)"

# ---- LIVEBIT: an offer nobody takes still writes its capture row -------------------
drv wait:6 ret type:"accomodatoin " wait:1.5 cues > "$work/c5.txt" || exit 2
live_cues="$(cues_of "$work/c5.txt")"
drv wait:6 del:13 type:"accommodation " wait:4 || exit 2
rowfile="$data/reach_events.jsonl"
for _ in $(seq 1 20); do [ -s "$rowfile" ] && break; sleep 1; done
res="$(python3 - "$rowfile" <<'PY'
import json,sys
try: rows=[json.loads(l) for l in open(sys.argv[1]) if l.strip()]
except Exception: rows=[]
good=[r for r in rows if r.get("typed_len")==12 and r.get("live_lane_would_suggest") is True and r.get("verdict")=="corrected"]
print("1" if len(good)>=1 else "0", len(rows))
PY
)"
check LIVEBIT "$([ "${res%% *}" = 1 ] && [ "${live_cues:-0}" -gt 0 ] && echo 1 || echo 0)" "accomodatoin: bubble seen (${live_cues:-?} cue windows), then a row with live_lane_would_suggest true; ${res##* } row(s) in the file"
if [ -f "$rowfile" ] && grep -qiE "aplictaion|application|accomod|govrnmnet|ifhgt|fight" "$rowfile"; then check NOWORDS 0 "a word is in the capture file"
else check NOWORDS "$([ -f "$rowfile" ] && echo 1 || echo 0)" "no typed or corrected word in the capture file"; fi

# ---- STALE: the key beats the worker ------------------------------------------------
drv ret type:"govrnmnet" burst:" x" wait:1.5 cues > "$work/c6.txt" || exit 2
stale_cues="$(cues_of "$work/c6.txt")"
check STALE_BUBBLE "$([ "${stale_cues:-1}" = 0 ] && echo 1 || echo 0)" "govrnmnet then a key 3 ms after the space: cue windows ${stale_cues:-?} (none wanted)"

# ---- BOOKS: the counters reconcile -----------------------------------------------------
drv wait:2 || exit 2
n_dumps0="$(grep -c "TWODRIFT_DUMP" "$log" 2>/dev/null || true)"
echo "waiting for the next periodic dump (up to 90 s) ..."
for _ in $(seq 1 90); do
    [ "$(grep -c "TWODRIFT_DUMP" "$log" 2>/dev/null || true)" -gt "$n_dumps0" ] && break; sleep 1
done
dump="$(sed 's/\x1b\[[0-9;]*m//g' "$log" | grep "TWODRIFT_DUMP" | tail -1)"
echo "$dump" | cut -c1-420
off="$(echo "$dump" | grep -o 'offered=[0-9]*' | cut -d= -f2)"
stl="$(echo "$dump" | grep -o 'stale=[0-9]*' | cut -d= -f2)"
brk="$(sed 's/\x1b\[[0-9;]*m//g' "$log" | grep -c "TWODRIFT_INTEGRITY_BROKEN" || true)"
check BOOKS "$([ "${off:-x}" = 2 ] && [ "${stl:-0}" -ge 1 ] && [ "${brk:-1}" = 0 ] && echo 1 || echo 0)" "offered=${off:-?} (want 2), stale=${stl:-?} (want >= 1), integrity-broken lines ${brk:-?} (want 0)"

[ $status = 0 ] && echo "TWO-DRIFT LOCK: GREEN" || echo "TWO-DRIFT LOCK: RED"
exit $status
