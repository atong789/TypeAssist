#!/bin/bash
# PAIR-DRIFT LOCK — the real app and real helper on a scratch data folder, real key events
# into a throwaway TextEdit, a real Shift tap. A space that landed one slot early
# (`tha nthat`) is re-split as a PAIR (`than that`) and Shift fixes both words; every
# other case is quiet. The pair counters run with Corrections OFF, and survive a restart.
#
#   Run 1 (Corrections OFF): the pair is counted, nothing is shown, the daily file holds it.
#   Run 2 (Corrections ON, same data folder, app restarted):
#     CONTROL  `teh` raises a bubble, so this setup can see one at all
#     FIRE     `tha nthat ` raises ONE bubble reading `tha nthat -> than that`, and NOT the
#              single-word `nthat -> that` (which would leave `tha that`)
#     ACCEPT   one Shift tap makes the line `than that `
#     LATE     `thent here ` raises none (the late slide is counted, not offered)
#     AMBIG    `wes tage ` (both slides work) raises none
#     ALLREAL  `than that ` raises none
#     NOSLIDE  `zqx abc ` raises none
#     EARLY    `no tthink ` still gets the early-drift offer (its case; this lane stays out)
#     BOOKS    PAIRDRIFT_DUMP reconciles (offered 1, taken 1) and pair_drift_days.json holds the
#              counts of BOTH runs, numbers only
#
#   ./run.sh [APP]                          must be GREEN (APP = a build with the pair lane)
#   ./run.sh --sabotage=fire|ambig|quiet    types the wrong pair into that slot: that check must go RED
#   ./run.sh <app built BEFORE the lane>    FIRE (and the collision) and BOOKS must be RED
#
# Hands off while it runs (~6 min): it types into TextEdit. It refuses to run if any Jordan is
# already running (the keys would teach it), the screen is locked, or the display is not held
# awake (caffeinate -d -i -t 3600). Needs Accessibility for this Terminal and an app signed as
# the installed Jordan is. No screen recording. ~/.typeassist is never opened.
set -uo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
repo="$here/../../.."
sab=""
case "${1:-}" in --sabotage=fire|--sabotage=ambig|--sabotage=quiet) sab="${1#--sabotage=}"; shift ;; esac
app="${1:-$repo/target/aarch64-apple-darwin/release/bundle/macos/TenCalmDigits.app}"
[ -d "$app" ] || { echo "no app at $app — build it first"; exit 2; }
app="$(cd "$app" && pwd -P)"

P='typeassist-''app|typeassist-input''-macos'
if pgrep -f "$P" >/dev/null; then
    echo "A Jordan is running. Quit it from its menu-bar icon first: these keys would be learned."; exit 2
fi
assertions="$(pmset -g assertions)"
case "$assertions" in *"PreventUserIdleDisplaySleep    1"*) ;; *) echo "hold the display awake first: caffeinate -d -i -t 3600 &"; exit 2 ;; esac
session="$(ioreg -n Root -d1 -a 2>/dev/null)"
case "$session" in *CGSSessionScreenIsLocked*) echo "the screen is locked"; exit 2 ;; esac

work="$(mktemp -d "$HOME/Library/Caches/pairdrift-lock.XXXXXX")" || exit 2
data="$work/data"; mkdir -p "$data"
printf '{"version":1,"correction_enabled":false,"patterns":[]}' > "$data/allow_list.json"
: > "$data/debug_logging.on"
editpid=""; apppid=""
cleanup() {
    [ -n "$editpid" ] && kill "$editpid" 2>/dev/null
    pkill -f "$app/Contents/MacOS/" 2>/dev/null
    sleep 1
    [ -n "${KEEP_LOG:-}" ] && { cp "$work/appA.log" "${KEEP_LOG}.A" 2>/dev/null; cp "$work/appB.log" "${KEEP_LOG}.B" 2>/dev/null; cp "$data/pair_drift_days.json" "${KEEP_LOG}.days" 2>/dev/null; cp "$data/bubble_debug.log" "${KEEP_LOG}.bubbles" 2>/dev/null; }
    rm -rf "$work"
}
trap cleanup EXIT
swiftc -O "$here/main.swift" -o "$work/driver" 2>&1 | grep error && exit 2
status=0

launch() { # log
    open -n --env TYPEASSIST_DATA_DIR="$data" --stdout "$1" --stderr "$1" "$app"
    apppid=""; helper=""
    for _ in $(seq 1 40); do
        apppid="$(pgrep -f "$app/Contents/MacOS/typeassist-app" | head -1)"
        helper="$(pgrep -f "$app/Contents/MacOS/typeassist-input-macos" | head -1)"
        [ -n "$apppid" ] && [ -n "$helper" ] && break; sleep 0.5
    done
    [ -n "$apppid" ] && [ -n "$helper" ] || { echo "the app or its helper did not start"; exit 2; }
    sleep 4
}
drv() { "$work/driver" "$editpid" "$apppid" "$@"; }
check() { if [ "$2" = 1 ]; then echo "  PASS  $1 — $3"; else echo "  FAIL  $1 — $3"; status=1; fi; }
cues_of() { grep -o 'CUES [0-9]*' "$1" | awk '{print $2}'; }
text_of() { grep -o 'TEXT \[.*\]' "$1" | sed 's/^TEXT \[//; s/\]$//; s/.*|//'; }
shown() { python3 - "$data/progress_snapshots.json" <<'PY'
import json,sys
try: d=json.load(open(sys.argv[1]))["days"]; print(sum(x.get("bubbles_shown",0) for x in d))
except Exception: print(0)
PY
}
day_totals() { python3 - "$data/pair_drift_days.json" "$1" <<'PY'
import json,sys
try:
    days=json.load(open(sys.argv[1]))["days"]
    t={}
    for d in days.values():
        for k,v in d.items():
            if isinstance(v,dict):
                for kk,vv in v.items(): t[k+"."+kk]=t.get(k+"."+kk,0)+vv
            else: t[k]=t.get(k,0)+v
    print(t.get(sys.argv[2],0))
except Exception: print(-1)
PY
}
bubble_log="$data/bubble_debug.log"
lines_with() { grep -c "$1" "$bubble_log" 2>/dev/null || true; }

# ---- TextEdit ----------------------------------------------------------------------
: > "$work/lock.txt"
before="$(pgrep -x TextEdit || true)"

# ============================ RUN 1: Corrections OFF ==================================
launch "$work/appA.log"
open -n -g -a TextEdit "$work/lock.txt" --args -ApplePersistenceIgnoreState YES \
    -CorrectSpellingAutomatically NO -CheckSpellingWhileTyping NO -SmartQuotes NO \
    -NSAutomaticPeriodSubstitutionEnabled NO -NSAutomaticCapitalizationEnabled NO
sleep 3
editpid="$(comm -13 <(echo "$before" | sort) <(pgrep -x TextEdit | sort) | head -1)"
[ -n "$editpid" ] || { echo "could not open a throwaway TextEdit"; exit 2; }

echo "-- run 1: Corrections OFF"
drv type:"hello " wait:2 ret type:"tha nthat " wait:1.5 cues > "$work/a1.txt" || exit 2
off_cues="$(cues_of "$work/a1.txt")"
drv ret type:"thent here " wait:1.5 cues > "$work/a2.txt" || exit 2
off_cues2="$(cues_of "$work/a2.txt")"
for _ in $(seq 1 25); do [ "$(day_totals confident)" -ge 2 ] 2>/dev/null && break; sleep 1; done
c1="$(day_totals confident)"; g1="$(day_totals gate_off)"; l1="$(day_totals withheld.late_unverified)"
check OFF_QUIET "$([ "${off_cues:-1}" = 0 ] && [ "${off_cues2:-1}" = 0 ] && echo 1 || echo 0)" "Corrections off: cue windows ${off_cues:-?}/${off_cues2:-?} (none wanted)"
check OFF_COUNTED "$([ "$c1" -ge 2 ] && [ "$g1" -ge 1 ] && [ "$l1" -ge 1 ] && echo 1 || echo 0)" "the day file counted the pairs with the switch off: confident=$c1 gate_off=$g1 late_unverified=$l1"
pkill -f "$app/Contents/MacOS/" 2>/dev/null; sleep 3

# ============================ RUN 2: Corrections ON, restarted ========================
printf '{"version":1,"correction_enabled":true,"patterns":[]}' > "$data/allow_list.json"
echo "-- run 2: Corrections ON, app restarted on the same data folder"
launch "$work/appB.log"

w_fire="tha nthat"; w_ambig="wes tage"; w_allreal="than that"; w_noslide="zqx abc"
[ "$sab" = fire ]  && w_fire="than that"
[ "$sab" = ambig ] && w_ambig="tha nthat"
[ "$sab" = quiet ] && w_noslide="tha nthat"

# CONTROL
s0="$(shown)"
drv ret type:"hello " wait:2 ret type:"teh " wait:1.5 cues > "$work/b0.txt" || exit 2
control_cues="$(cues_of "$work/b0.txt")"
drv wait:6 ret || exit 2
sleep 3; s1="$(shown)"
check CONTROL "$([ "$s1" -gt "$s0" ] && [ "${control_cues:-0}" -gt 0 ] && echo 1 || echo 0)" "teh: bubbles shown $s0 -> $s1, cue windows ${control_cues:-?} (without this the quiet checks prove nothing)"

# FIRE (+ collision)
n_pair0="$(lines_with "$w_fire -> than that .*lane=pair_drift")"
n_coll0="$(lines_with "bubble  nthat -> that")"
drv type:"$w_fire " wait:1.5 cues > "$work/b1.txt" || exit 2
fire_cues="$(cues_of "$work/b1.txt")"
sleep 3; s2="$(shown)"
n_pair1="$(lines_with "$w_fire -> than that .*lane=pair_drift")"
n_coll1="$(lines_with "bubble  nthat -> that")"
ok=0; [ "${fire_cues:-0}" -gt 0 ] && [ "$s2" -eq $((s1 + 1)) ] && [ "$n_pair1" -gt "$n_pair0" ] && ok=1
check FIRE "$ok" "$w_fire: cue windows ${fire_cues:-?}, bubbles shown $s1 -> $s2 (exactly one wanted), pair line naming 'than that' $n_pair0 -> $n_pair1"
check COLLISION "$([ "$n_coll1" = "$n_coll0" ] && echo 1 || echo 0)" "no single-word 'nthat -> that' bubble ($n_coll0 -> $n_coll1): the pair is re-split together or not at all"

# ACCEPT
drv shift wait:2 text > "$work/b2.txt" || exit 2
got="$(text_of "$work/b2.txt")"
check ACCEPT "$([ "$got" = "than that " ] && echo 1 || echo 0)" "after one Shift tap the last line holds [$got], wanted [than that ]"

quiet() { # name, text typed, why
    drv wait:6 ret || exit 2
    local a b cues
    a="$(shown)"
    drv type:"$2 " wait:1.5 cues > "$work/q.txt" || exit 2
    cues="$(cues_of "$work/q.txt")"; sleep 3; b="$(shown)"
    check "$1" "$([ "${cues:-1}" = 0 ] && [ "$a" = "$b" ] && echo 1 || echo 0)" "$2: cue windows ${cues:-?}, bubbles shown $a -> $b (none wanted) — $3"
}
quiet LATE "thent here" "the late slide is counted, not offered"
quiet AMBIG "$w_ambig" "both slides work"
quiet ALLREAL "$w_allreal" "both words are real"
quiet NOSLIDE "$w_noslide" "no slide gives two real words"

# EARLY lane regression: its case stays its own
drv wait:6 ret || exit 2
e0="$(lines_with "no tthink -> not think .*lane=space_drift_early")"
drv type:"no tthink " wait:1.5 cues > "$work/b3.txt" || exit 2
early_cues="$(cues_of "$work/b3.txt")"; sleep 2
e1="$(lines_with "no tthink -> not think .*lane=space_drift_early")"
check EARLY "$([ "${early_cues:-0}" -gt 0 ] && [ "$e1" -gt "$e0" ] && echo 1 || echo 0)" "no tthink: cue windows ${early_cues:-?}, early-drift line $e0 -> $e1 (its own lane, untouched)"

# BOOKS
drv wait:6 ret || exit 2
n_d0="$(grep -c "PAIRDRIFT_DUMP" "$work/appB.log" 2>/dev/null || true)"
echo "waiting for the next periodic dump (up to 90 s) ..."
for _ in $(seq 1 90); do [ "$(grep -c "PAIRDRIFT_DUMP" "$work/appB.log" 2>/dev/null || true)" -gt "$n_d0" ] && break; sleep 1; done
dump="$(sed 's/\x1b\[[0-9;]*m//g' "$work/appB.log" | grep "PAIRDRIFT_DUMP" | tail -1)"
echo "$dump" | cut -c1-460
f() { echo "$dump" | grep -o "$1=[0-9]*" | head -1 | cut -d= -f2; }
brk="$(sed 's/\x1b\[[0-9;]*m//g' "$work/appB.log" | grep -c "PAIRDRIFT_INTEGRITY_BROKEN" || true)"
check BOOKS "$([ "$(f offered)" = 1 ] && [ "$(f taken)" = 1 ] && [ "${brk:-1}" = 0 ] && [ "$(f ambiguous)" -ge 1 ] && [ "$(f confident_late)" -ge 1 ] && [ "$(f all_real)" -ge 1 ] && [ "$(f no_slide)" -ge 1 ] && echo 1 || echo 0)" "offered=$(f offered) taken=$(f taken) ambiguous=$(f ambiguous) late=$(f confident_late) all_real=$(f all_real) no_slide=$(f no_slide), integrity-broken lines ${brk:-?}"
sleep 2
d_off="$(day_totals gate_off)"; d_off2="$(day_totals offered)"; d_conf="$(day_totals confident)"
check FILE "$([ "$d_off" -ge 1 ] && [ "$d_off2" -ge 1 ] && [ "$d_conf" -ge 3 ] && echo 1 || echo 0)" "the day file holds both runs: gate_off=$d_off offered=$d_off2 confident=$d_conf"
if [ -f "$data/pair_drift_days.json" ] && grep -qiE "tha|nthat|than|thent|here|wes|tage|zqx" "$data/pair_drift_days.json"; then check NOWORDS 0 "a word is in the day file"; else check NOWORDS "$([ -f "$data/pair_drift_days.json" ] && echo 1 || echo 0)" "no word in the day file"; fi

[ $status = 0 ] && echo "PAIR-DRIFT LOCK: GREEN" || echo "PAIR-DRIFT LOCK: RED"
exit $status
