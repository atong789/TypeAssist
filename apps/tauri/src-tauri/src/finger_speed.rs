//! The numbers behind the 7-day group on the app's Progress screen, worked out in
//! one place so the screen only prints them. **Read-only**, from files the app
//! already keeps: `typing_rhythm.json` (key gaps) and `resolution_diary.jsonl` (the
//! fixes Jordan made). No new capture, no new file.
//!
//! * **Typing speed** (opt-in, behind "Show my typing speed") — words a minute
//!   *while you are actively typing*: every keystroke that followed another within
//!   the pause limit, divided by the time those gaps add up to, five keystrokes to
//!   a word. Raw: no correct-only filtering, and Warm-up typing is in it (the
//!   capture can't tell it apart). Last 7 days, today included — the header
//!   accuracy's own window. Needs [`FINGER_MIN_KEYSTROKES`] keystrokes (about
//!   ±0.9 words a minute of noise) so a recovering typist has an early baseline,
//!   else absent. **The only words-a-minute number anywhere on the screen.**
//! * **What Jordan saved you** (always on, never behind the speed switch) — an
//!   *estimate* in minutes, from the fixes Jordan actually made in the same 7
//!   days: the keys it would take to mend each one by hand at the user's own key
//!   gap (backspaces from the end back to the first differing letter, and the same
//!   letters retyped, each with the space after the word). Noticing the slip and
//!   moving back to it are not counted, so it errs low. It is a count times the
//!   user's own gap, not a difference of two rates, so there is no "gap" gate; it
//!   shows only with at least [`SAVED_MIN_FIXES`] fixes taken, the diary covering
//!   every day of the window, the keystroke bar met (the gap is the user's own)
//!   and at least [`SAVED_MIN_MINUTES`] whole minute on screen, never "about 0".
//!   Each bar is locked just under and just over.
//!
//! A missing file is no number; an unreadable one is an error; nothing is ever a
//! made-up zero. A read never quarantines.

use std::collections::BTreeMap;
use std::path::Path;

use correction_engine::insights::day_number;
use serde::{Deserialize, Serialize};

use crate::resolution_diary::{fold, is_enabled, parse_lines, tracking_since, DiaryOutcome};

pub const WINDOW_DAYS: i64 = 7;
pub const FINGER_MIN_KEYSTROKES: u64 = 2_000;
pub const SAVED_MIN_FIXES: u64 = 20;
/// Whole minutes on screen; below it the block is absent.
pub const SAVED_MIN_MINUTES: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Finger {
    pub wpm: u32,
    pub keystrokes: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Saved {
    pub minutes: u32,
    pub fixes: u64,
}

/// Keys to mend one fix by hand: backspaces back to the first differing letter
/// and the letters retyped, each with the boundary typed after the word.
pub fn manual_keys(typed: &str, target: &str) -> u64 {
    let c = typed
        .chars()
        .zip(target.chars())
        .take_while(|(a, b)| a == b)
        .count() as u64;
    let (t, g) = (typed.chars().count() as u64, target.chars().count() as u64);
    (t - c + 1) + (g - c + 1)
}

/// Words a minute from the window's keystrokes and the time their gaps add up to.
pub fn finger(keystrokes: u64, burst_ms: u64) -> Option<Finger> {
    if keystrokes < FINGER_MIN_KEYSTROKES || burst_ms == 0 {
        return None;
    }
    let minutes = burst_ms as f64 / 60_000.0;
    Some(Finger {
        wpm: (keystrokes as f64 / 5.0 / minutes).round() as u32,
        keystrokes,
    })
}

/// Minutes of backspacing and retyping Jordan's fixes saved, at the user's own gap.
pub fn saved(keystrokes: u64, burst_ms: u64, fixes: &[(String, String)], diary_covers: bool) -> Option<Saved> {
    let n = fixes.len() as u64;
    if keystrokes < FINGER_MIN_KEYSTROKES || burst_ms == 0 || !diary_covers || n < SAVED_MIN_FIXES {
        return None;
    }
    let gap_ms = burst_ms as f64 / keystrokes as f64;
    let keys: u64 = fixes.iter().map(|(t, g)| manual_keys(t, g)).sum();
    let minutes = (keys as f64 * gap_ms / 60_000.0).round() as u32;
    (minutes >= SAVED_MIN_MINUTES).then_some(Saved { minutes, fixes: n })
}

// ---- reading the files ------------------------------------------------------

#[derive(Deserialize)]
struct GapStat {
    #[serde(default)]
    n: u64,
    #[serde(default)]
    sum_ms: u64,
}
#[derive(Deserialize)]
struct KeyStat {
    #[serde(default)]
    gap: Option<GapStat>,
}
#[derive(Deserialize)]
struct RhythmDay {
    date: String,
    #[serde(default)]
    keys: BTreeMap<String, KeyStat>,
}
#[derive(Deserialize)]
struct RhythmFile {
    #[serde(default)]
    days: Vec<RhythmDay>,
}
fn read_json<T: for<'de> Deserialize<'de>>(dir: &Path, name: &str) -> Result<Option<T>, String> {
    match std::fs::read(dir.join(name)) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|e| format!("could not understand {name}: {e}")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("could not read {name}: {e}")),
    }
}

/// The window's keystrokes and moving time, or `None` when there is no file.
fn rhythm(dir: &Path, today: i64) -> Result<Option<(u64, u64)>, String> {
    let start = today - (WINDOW_DAYS - 1);
    let in_window = |d: &str| day_number(d).is_some_and(|n| n >= start && n <= today);
    let Some(rhythm) = read_json::<RhythmFile>(dir, "typing_rhythm.json")? else {
        return Ok(None);
    };
    let (mut keystrokes, mut burst_ms) = (0u64, 0u64);
    for d in rhythm.days.iter().filter(|d| in_window(&d.date)) {
        for gap in d.keys.values().filter_map(|k| k.gap.as_ref()) {
            keystrokes += gap.n;
            burst_ms += gap.sum_ms;
        }
    }
    Ok(Some((keystrokes, burst_ms)))
}

/// Opt-in typing speed as of `today` (`YYYY-MM-DD`, local). Reads only the rhythm
/// file: nothing about the fixes.
pub fn read_finger(dir: &Path, today: &str) -> Result<Option<Finger>, String> {
    let today = day_number(today).ok_or("today's date is not a date")?;
    Ok(rhythm(dir, today)?.and_then(|(k, ms)| finger(k, ms)))
}

/// Time saved as of `today`. `local_day` turns a millisecond timestamp into its
/// local date, so a fix is counted on the day it was made.
pub fn read_saved(dir: &Path, today: &str, local_day: fn(u64) -> String) -> Result<Option<Saved>, String> {
    let today = day_number(today).ok_or("today's date is not a date")?;
    let start = today - (WINDOW_DAYS - 1);
    let in_window = |d: &str| day_number(d).is_some_and(|n| n >= start && n <= today);
    let Some((keystrokes, burst_ms)) = rhythm(dir, today)? else {
        return Ok(None);
    };
    if keystrokes < FINGER_MIN_KEYSTROKES {
        return Ok(None);
    }
    // The diary: on, and collecting since before the window's first day.
    let diary_covers = is_enabled(dir)
        && tracking_since(dir)
            .and_then(|ms| day_number(&local_day(ms)))
            .is_some_and(|since| since < start);
    let fixes: Vec<(String, String)> = if diary_covers {
        match std::fs::read_to_string(dir.join(crate::resolution_diary::DIARY_FILE)) {
            Ok(text) => {
                let (events, _) = parse_lines(&text);
                fold(&events)
                    .into_iter()
                    .filter(|e| e.outcome == DiaryOutcome::Taken)
                    .filter(|e| in_window(&local_day(e.ts)))
                    .map(|e| (e.typed.clone(), e.target.clone()))
                    .collect()
            }
            Err(_) => Vec::new(),
        }
    } else {
        Vec::new()
    };
    Ok(saved(keystrokes, burst_ms, &fixes, diary_covers))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixes(n: usize) -> Vec<(String, String)> {
        vec![("teh".to_string(), "the".to_string()); n]
    }

    /// 7,000 keystrokes over 29.1667 minutes is a 250 ms gap: 48 words a minute.
    const KEYS: u64 = 7_000;
    const BURST: u64 = 1_750_000;

    #[test]
    fn one_fix_costs_the_keys_to_mend_it_by_hand() {
        // teh → the: share "t"; 2 letters + the space back out, 2 + the space back in.
        assert_eq!(manual_keys("teh", "the"), 3 + 3);
        // Nothing shared: every letter and the space, both ways.
        assert_eq!(manual_keys("abc", "xyz"), 4 + 4);
        // A missing letter: backspace the tail, retype it.
        assert_eq!(manual_keys("freind", "friend"), (6 - 2 + 1) + (6 - 2 + 1));
        // A span with a space in it.
        assert_eq!(manual_keys("no tthink", "not think"), (9 - 2 + 1) + (9 - 2 + 1));
    }

    #[test]
    fn typing_speed_is_keystrokes_over_moving_time_five_to_a_word() {
        assert_eq!(finger(KEYS, BURST), Some(Finger { wpm: 48, keystrokes: 7_000 }));
        // A different rate gives a different number: not a constant.
        assert_eq!(finger(KEYS, 1_400_000).unwrap().wpm, 60);
    }

    #[test]
    fn typing_speed_waits_for_2000_keystrokes() {
        assert!(finger(1_999, 500_000).is_none(), "1,999");
        assert_eq!(finger(2_000, 500_000).unwrap().wpm, 48, "2,000");
    }

    #[test]
    fn time_saved_is_the_fixes_made_at_the_users_own_gap() {
        // 200 fixes × 6 keys × 250 ms = 5 minutes.
        let f = fixes(200);
        let v = saved(KEYS, BURST, &f, true).unwrap();
        assert_eq!((v.minutes, v.fixes), (5, 200));
        // A slower gap, the same fixes: more minutes. Not a constant.
        assert_eq!(saved(KEYS, 3_500_000, &f, true).unwrap().minutes, 10);
        // No wpm number anywhere in it.
        assert!(!format!("{v:?}").to_lowercase().contains("wpm"));
    }

    #[test]
    fn time_saved_needs_a_whole_minute_on_screen() {
        // 20 fixes × 6 keys × 250 ms = 30 s → rounds to 1 (0.5 rounds up) — shown;
        // 19 of them is under the fix bar; 8 keys' worth of 20 fixes at 100 ms is
        // 16 s → rounds to 0 — absent, never "about 0 minutes".
        let f20 = fixes(20);
        assert_eq!(saved(KEYS, BURST, &f20, true).unwrap().minutes, 1, "just at a minute");
        assert!(saved(KEYS, 700_000, &f20, true).is_none(), "a 100 ms gap: 12 s, rounds to 0");
        // 0.49 of a minute: 49 fixes' worth at 10 ms a key would be tiny too.
        assert!(saved(KEYS, 70_000, &fixes(200), true).is_none(), "a 10 ms gap: 12 s");
    }

    #[test]
    fn time_saved_needs_twenty_fixes_the_diary_and_the_keystrokes() {
        let big19: Vec<(String, String)> = vec![("abcdefghij".to_string(), "klmnopqrst".to_string()); 19];
        assert!(saved(KEYS, BURST, &big19, true).is_none(), "19 fixes");
        let big20: Vec<(String, String)> = vec![("abcdefghij".to_string(), "klmnopqrst".to_string()); 20];
        assert!(saved(KEYS, BURST, &big20, true).is_some(), "20 fixes");
        assert!(saved(KEYS, BURST, &big20, false).is_none(), "the diary doesn't cover the window");
        assert!(saved(1_999, 500_000, &big20, true).is_none(), "1,999 keystrokes");
    }

    // ---- the files ------------------------------------------------------------

    fn day(back: i64) -> String {
        let (y, m, d) = correction_engine::insights::civil(day_number("2026-12-08").unwrap() - back);
        format!("{y:04}-{m:02}-{d:02}")
    }
    fn local(ms: u64) -> String {
        // Fixture timestamps are whole days since the epoch: UTC is the local day.
        let (y, m, d) = correction_engine::insights::civil((ms / 86_400_000) as i64);
        format!("{y:04}-{m:02}-{d:02}")
    }
    fn ms_of(date: &str) -> u64 {
        day_number(date).unwrap() as u64 * 86_400_000 + 3_600_000
    }

    fn write_fixture(dir: &Path, since_back: Option<i64>, fix_days: &[i64]) {
        let days: Vec<serde_json::Value> = (0..9)
            .map(|b| {
                serde_json::json!({"date": day(b), "keys": {"a": {"hold": {}, "gap": {"n": 1000, "sum_ms": 250_000}}}})
            })
            .collect();
        std::fs::write(
            dir.join("typing_rhythm.json"),
            serde_json::json!({"version": 1, "days": days}).to_string(),
        )
        .unwrap();
        let snaps: Vec<serde_json::Value> = (0..9)
            .map(|b| serde_json::json!({"date": day(b), "words": 100, "slips": 1, "coord": 0, "precis": 1}))
            .collect();
        std::fs::write(
            dir.join("progress_snapshots.json"),
            serde_json::json!({"version": 1, "days": snaps}).to_string(),
        )
        .unwrap();
        if let Some(b) = since_back {
            std::fs::write(dir.join("resolution_diary.on"), ms_of(&day(b)).to_string()).unwrap();
        }
        let mut lines = String::new();
        for (k, b) in fix_days.iter().enumerate() {
            let row = serde_json::json!({"v":1,"id":format!("dev-{k:x}-0"),"ts":ms_of(&day(*b)),"dev":"dev",
                "typed":"abcdefghij","target":"klmnopqrst","outcome":"taken"});
            lines.push_str(&format!("{row}\n"));
        }
        std::fs::write(dir.join("resolution_diary.jsonl"), lines).unwrap();
    }

    fn scratch(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("ta-finger-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn the_window_is_the_last_seven_days_today_in_the_eighth_day_out() {
        let d = scratch("window");
        write_fixture(&d, Some(9), &[]);
        // Seven days of 1,000 keystrokes — not eight, not nine.
        assert_eq!(read_finger(&d, "2026-12-08").unwrap().unwrap().keystrokes, 7_000);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn the_diary_must_have_been_collecting_before_the_first_day_of_the_window() {
        let spread: Vec<i64> = (0..7).cycle().take(40).collect();
        // Window is days 0..=6 back. Collecting since 7 days back: covered.
        let d = scratch("covers");
        write_fixture(&d, Some(7), &spread);
        assert!(read_saved(&d, "2026-12-08", local).unwrap().is_some(), "since the day before");
        // Since the first day of the window: that day is only part-covered.
        write_fixture(&d, Some(6), &spread);
        assert!(read_saved(&d, "2026-12-08", local).unwrap().is_none(), "since the first day");
        // No diary flag at all: no time saved, but the typing speed stays.
        std::fs::remove_file(d.join("resolution_diary.on")).unwrap();
        assert!(read_saved(&d, "2026-12-08", local).unwrap().is_none());
        assert!(read_finger(&d, "2026-12-08").unwrap().is_some(), "diary off: typing speed stays");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn fixes_outside_the_window_are_not_counted() {
        let d = scratch("outside");
        // 20 fixes, one of them eight days ago: 19 in the window.
        let mut days: Vec<i64> = vec![1; 19];
        days.push(8);
        write_fixture(&d, Some(9), &days);
        assert!(read_saved(&d, "2026-12-08", local).unwrap().is_none(), "19 in the window");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn the_typing_speed_read_never_opens_the_diary() {
        let d = scratch("never-diary");
        write_fixture(&d, Some(9), &[1; 30]);
        std::fs::write(d.join("resolution_diary.jsonl"), "{ broken").unwrap();
        assert!(read_finger(&d, "2026-12-08").unwrap().is_some(), "a broken diary can't touch it");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn missing_files_are_no_number_and_a_broken_one_is_an_error() {
        let d = scratch("files");
        assert_eq!(read_finger(&d, "2026-12-08").unwrap(), None);
        assert_eq!(read_saved(&d, "2026-12-08", local).unwrap(), None);
        std::fs::write(d.join("typing_rhythm.json"), "not json").unwrap();
        assert!(read_finger(&d, "2026-12-08").is_err());
        assert!(read_saved(&d, "2026-12-08", local).is_err());
        assert!(d.join("typing_rhythm.json").exists(), "a read never moves a file aside");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// The words on screen: a rolling estimate, never a grade or a comparison to
    /// anyone, and not in the story copy the section test scans.
    #[test]
    fn the_copy_says_what_it_counts_and_nothing_it_may_not() {
        let copy = include_str!("../../src/lib/progressCopy.ts");
        let speed = &copy[copy.find("export const speedCopy").expect("the speed copy")
            ..copy.find("export const storyCopy").expect("the story copy")];
        for needed in [
            "while you’re actively typing",
            "five keystrokes to a word",
            "only while you’re typing",
            "long pauses are left out",
            "an estimate",
            "last 7 days",
        ] {
            assert!(speed.contains(needed), "the speed copy never says {needed:?}");
        }
        let lower = speed.to_lowercase();
        for banned in [
            "faster", "slower", "better", "worse", "goal", "target", "score", "streak", "should",
            "improve", "behind", "this month",
        ] {
            assert!(!lower.contains(banned), "the speed copy says {banned:?}");
        }
        // One frame: words a minute, while you are typing. The old "while your
        // keys are moving" / "finger speed" wording must not creep back, and the
        // with / without block says nothing about keys at all.
        for gone in ["keys are moving", "finger speed", "your fingers move"] {
            assert!(!lower.contains(gone), "the speed copy still says {gone:?}");
        }
        // What Jordan saved you: minutes only, in the same words-and-typing frame.
        let saved = &lower[lower.find("export const savedcopy").expect("the saved copy")..];
        assert!(!saved.contains("key"), "the time-saved copy talks about keys");
        assert!(!saved.contains("words a minute") && !saved.contains("with jordan"), "no second words-a-minute number");
        for needed in ["what jordan saved you", "of backspacing and retyping", "an estimate · last 7 days", "last 7 days", "reads low"] {
            assert!(saved.contains(needed), "the time-saved copy never says {needed:?}");
        }
        let story = &copy[copy.find("export const storyCopy").unwrap()..];
        assert!(!story.to_lowercase().contains("words a minute"), "speed stays out of the story copy");
    }

    /// Smoke against the real data dir, read-only, numbers only:
    /// `cargo test -p typeassist-app real_speed_smoke -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn real_speed_smoke() {
        let dir = crate::typeassist_data_dir().expect("a data dir");
        let today = crate::engine::local_today();
        println!("TYPING {:?}", read_finger(&dir, &today).expect("readable"));
        println!("SAVED {:?}", read_saved(&dir, &today, crate::engine::local_date).expect("readable"));
    }
}
