#!/bin/bash
# UI LOCK — drives the real Progress screens of a THROWAWAY COPY of the built app
# on made-up data. The copy has its own bundle id (own web storage) and a
# stand-in helper that captures nothing, so an installed Jordan can keep running
# and ~/.typeassist is never opened. Windows appear on screen for ~30 s a pass:
# hands off. Needs Accessibility for this Terminal. No screen recording.
#
#   ./run.sh [APP]              must be GREEN
#   ./run.sh --sabotage [APP]   changed data must come out RED
#   ./run.sh --probe [APP]      also print what the screens expose
#   ./run.sh --build [APP]      prepare the copy and compile; open nothing
#   ./run.sh --rich [APP]       the richer report (APP must be a build made with
#                               VITE_PROGRESS_RICH_PREVIEW=1); --rich --sabotage must be RED
#   ./run.sh --view [APP]       which view the dropdown shows, from the person's own data
#   ./run.sh --demo-view earned|new [APP]   leave the dropdown open on an earned / a new history
#   ./run.sh --demo-rich [APP]  leave the richer report open on made-up data for a person
#   ./run.sh --words [APP]      the "Your words" group in Settings (Remove): six made-up
#                               learned words, click / Space / Return, the file, the log, focus,
#                               and the macOS dictionary left alone; plus the empty case.
#                               RED on a build without the control and on one where Remove does nothing.
#   ./run.sh --pass=NAME [APP]  one pass only, while fixing
set -uo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
mode=green
case "${1:-}" in
    --rich) mode=rich; shift
        case "${1:-}" in --sabotage) mode=richsab; shift ;; esac ;;
    --view) mode=view; shift ;;
    --real) mode=real; export UILOCK_DATA="$2" UILOCK_EXPECT="${3:-report}"; shift 3 ;;
    --demo-real) mode=demoreal; export UILOCK_DATA="$2"; shift 2 ;;
    --demo-view) mode=demoview; kind=${2:-earned}; shift 2 ;;
    --demo-rich) mode=demo; shift ;;
    --words) mode=words; shift ;;
    --sabotage|--probe|--build) mode=${1#--}; shift ;;
    --pass=*) mode=one; one=${1#--pass=}; shift ;;
esac
app="${1:-$here/../../../target/aarch64-apple-darwin/release/bundle/macos/TenCalmDigits.app}"
[ -d "$app" ] || { echo "no app at $app — build it first"; exit 2; }
# Not under $TMPDIR: the app refuses to start from a path with a symlink (/var).
work="$(mktemp -d "$HOME/Library/Caches/ui-lock.XXXXXX")" || exit 2
id="app.tencalmdigits.uilock"
cleanup() {
    pkill -f "$work/UILock.app/Contents/MacOS/" 2>/dev/null
    rm -rf "$work" "$HOME/Library/WebKit/$id" "$HOME/Library/Caches/$id"
}
trap cleanup EXIT

copy="$work/UILock.app"
ditto "$app" "$copy" || exit 2
/usr/libexec/PlistBuddy -c "Set :CFBundleIdentifier $id" -c "Set :CFBundleName UILock" "$copy/Contents/Info.plist" || exit 2
helper="$copy/Contents/MacOS/typeassist-input-macos"
swiftc -O "$here/stub-sidecar.swift" -o "$helper" || exit 2
codesign --force --deep --sign - "$copy" 2>/dev/null || { echo "could not sign the copy"; exit 2; }
swiftc -O "$here/driver.swift" -o "$work/driver" || exit 2
# The stand-in must be the only helper in the copy.
[ "$(nm "$helper" 2>/dev/null | grep -c AcceptGuard)" = 0 ] || { echo "the real helper is still in the copy"; exit 2; }
[ $mode = build ] && { echo "built; nothing opened"; exit 0; }

# Every pass starts with fresh web storage, so a setting one pass turned on (the
# typing-speed switch) can't leak into the next.
pass() {
    rm -rf "$HOME/Library/WebKit/$id" "$HOME/Library/Caches/$id" 2>/dev/null
    "$work/driver" "$copy/Contents/MacOS/typeassist-app" "$work" "$1"
}
say "U I lock starting. Hands off." &
case $mode in
    green)
        status=0
        for fixture in green steady insight longest story quiet speed_off speed_on speed_hard speed_fluent speed_fixes speed_diary speed_thin speed_bar speed_tiny speed_day1 clean; do
            case $fixture in
                green) name='a clearly better week, no insight' ;;
                steady) name='two alike weeks, no insight' ;;
                insight) name='two unseen insights' ;;
                longest) name='the longest sentence' ;;
                story) name='every section beneath the keyboard' ;;
                quiet) name='every section just under its bar' ;;
                speed_off) name='typing speed off by default: time saved still shows' ;;
                speed_on) name='typing speed on: time saved and the one words-a-minute number' ;;
                speed_hard) name='typing speed on: a different rate, different numbers' ;;
                speed_fluent) name='typing speed on: fluent, so about 1 minute saved' ;;
                speed_fixes) name='typing speed on: 19 fixes, so no time saved' ;;
                speed_diary) name='typing speed on: progress note too new, so no time saved' ;;
                speed_thin) name='typing speed on: 1,999 keystrokes, so nothing' ;;
                speed_bar) name='typing speed on: exactly 2,000 keystrokes, so finger speed' ;;
                speed_tiny) name='typing speed on: 20 fixes worth under a minute, so no time saved' ;;
                speed_day1) name='typing speed on, day one: no data, switch still there' ;;
                clean) name='a replaced sandbox starts clean: switch off again' ;;
            esac
            echo "===== pass: $name"
            pass $fixture || status=1
        done ;;
    words)
        status=0
        for fixture in words words_none words_case; do
            echo "===== pass: Your words ($fixture)"
            pass $fixture || status=1
        done ;;
    rich)
        status=0
        for fixture in rich rich_insight; do
            echo "===== pass: the richer report ($fixture)"
            pass $fixture || status=1
        done ;;
    richsab)
        status=0
        for broken in s_rich_words s_rich_pattern s_rich_finger; do
            echo "===== data changed: $broken (must be RED)"
            pass $broken; got=$?
            [ $got = 1 ] || { echo "NOT RED (exit $got): $broken"; status=1; }
        done
        [ $status = 0 ] && echo "RICH LOCK SABOTAGE: every change was caught" ;;
    view)
        status=0
        for fixture in view_new view_slips view_take view_missing view_unreadable view_both view_oneway view_toggle view_nostage; do
            echo "===== pass: which view ($fixture)"
            pass $fixture || status=1
        done ;;
    demoview) [ "$kind" = new ] && pass demo_view_new || pass demo_view_both; status=$? ;;
    real) pass real; status=$? ;;
    demoreal) pass demo_real; status=$? ;;
    demo) pass demo_rich; status=$? ;;
    probe) pass probe; status=$? ;;
    one) pass "$one"; status=$? ;;
    sabotage)
        status=0
        for broken in words window claim recent pattern sentence seenfirst unshown noisy s_trend s_plate s_noticing s_words s_drill q_over s_sp_off s_sp_savedoff s_sp_fluent s_sp_thin s_sp_fixes s_sp_diary s_sp_const s_sp_shows s_sp_hidden s_sp_tiny s_sp_day1 s_carry; do
            echo "===== data changed: $broken (must be RED)"
            pass $broken; got=$?
            [ $got = 1 ] || { echo "NOT RED (exit $got): $broken"; status=1; }
        done
        [ $status = 0 ] && echo "UI LOCK SABOTAGE: every change was caught" ;;
esac
say "U I lock finished." &
exit $status
