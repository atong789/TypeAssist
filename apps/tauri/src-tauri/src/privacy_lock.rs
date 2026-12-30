//! Break-it lock for the privacy hardening, on the real data layer (the real
//! store types and writers against real files in a scratch directory).
//!
//! `real_copy_privacy` runs the same checks on a COPY of a real data dir:
//! `TA_REAL_COPY=/path/to/copy cargo test -p typeassist-app real_copy_privacy -- --ignored --nocapture`
//! It prints file names and counts only — never a word.

#![cfg(test)]

use std::path::{Path, PathBuf};

use correction_engine::Outcome;
use correction_engine::{Lexicon, WordPatternStore};

fn scratch(tag: &str) -> PathBuf {
    let n = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("ta-privacy-{tag}-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn listing(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}

/// Every file name a real data dir has held, plus the crash leftovers.
const EVERY_FILE: &[&str] = &[
    "motor_map.json",
    "word_patterns.json",
    "word_freq.json",
    "learned_lexicon.json",
    "progress_snapshots.json",
    "space_drift.json",
    "reach_events.jsonl",
    "pair_drift_days.json",
    "allow_list.json",
    "guess_accuracy.json",
    "resolution_diary.jsonl",
    "resolution_diary.on",
    "resolution_diary.off",
    "device_id",
    "shadow_suggestions.log",
    "bubble_debug.log",
    "bubble_debug.on",
    "debug.log",
    "inject_config",
    "login_item_default_applied",
    "motor_map.json.tmp",
    "word_patterns.corrupt-1700000000000.json",
];

#[test]
fn delete_everything_leaves_no_file_behind() {
    let dir = scratch("delete");
    for f in EVERY_FILE {
        std::fs::write(dir.join(f), "x").unwrap();
    }
    for d in ["snapshots", "word_freq_snapshots"] {
        std::fs::create_dir_all(dir.join(d)).unwrap();
        std::fs::write(dir.join(d).join("2026-01-01.json"), "{}").unwrap();
    }
    crate::backup::delete_all_data(&dir).unwrap();
    let left: Vec<String> = listing(&dir)
        .into_iter()
        // Written BY delete: holds no data, makes the next launch a first launch.
        .filter(|f| f != "onboarding_pending")
        .collect();
    assert!(left.is_empty(), "left behind: {left:?}");
}

#[test]
fn symbol_patterns_are_never_learned() {
    let mut store = WordPatternStore::new();
    for (typed, fixed) in [
        ("a@b", "ab"),
        ("so..", "so"),
        ("ab/cd", "abcd"),
        ("ab.cd", "abcd"),
        ("teh", "t/he"),
    ] {
        store.observe_correction(Outcome::CorrectedToOther, typed, fixed, 1_000);
    }
    assert_eq!(store.len(), 0, "blocked patterns were learned");
    store.observe_correction(Outcome::CorrectedToOther, "teh", "the", 1_000);
    assert_eq!(store.len(), 1, "ordinary patterns still learned");
}

#[test]
fn no_word_log_is_written_while_debug_logging_is_off() {
    let dir = scratch("logs");
    // The legacy bubble flag must no longer switch anything on.
    std::fs::write(dir.join("bubble_debug.on"), "").unwrap();
    crate::debug_logging::append(&dir.join("shadow_suggestions.log"), "1 would-suggest x -> y\n");
    assert!(
        !dir.join("shadow_suggestions.log").exists(),
        "a word log was written with debug logging off"
    );
}

#[test]
fn a_store_from_a_newer_version_is_never_overwritten() {
    let dir = scratch("newer");
    let path = dir.join("word_patterns.json");
    let newer = r#"{"version":99,"patterns":{},"last_now":0,"total_observations":0,"future":true}"#;
    std::fs::write(&path, newer).unwrap();
    crate::data_upgrade::upgrade(&dir, 1_700_000_000_000, true);
    let mut store = WordPatternStore::load_from(&path).unwrap();
    store.observe_correction(Outcome::CorrectedToOther, "teh", "the", 1_000);
    let _ = store.save_to(&path);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), newer);
}

#[test]
fn the_tally_never_counts_a_symbol_word() {
    let mut f = correction_engine::WordFreq::new();
    assert!(!f.observe_kept("and/or", Lexicon::shared(), 1));
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap().flatten() {
        let dst = to.join(e.file_name());
        if e.path().is_dir() {
            copy_dir(&e.path(), &dst);
        } else {
            std::fs::copy(e.path(), dst).unwrap();
        }
    }
}

fn json(path: &Path) -> serde_json::Value {
    std::fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or(serde_json::Value::Null)
}

/// `(patterns, of those holding a `/`, `@` or `..`)`.
fn pattern_counts(dir: &Path) -> (usize, usize) {
    let v = json(&dir.join("word_patterns.json"));
    let rows = v["patterns"].as_array().cloned().unwrap_or_default();
    let symbol = rows
        .iter()
        .filter(|r| {
            [r["typed"].as_str(), r["target"].as_str()]
                .iter()
                .flatten()
                .any(|w| w.contains('/') || w.contains('@') || w.contains(".."))
        })
        .count();
    (rows.len(), symbol)
}

fn count(dir: &Path) -> usize {
    std::fs::read_dir(dir).map(|d| d.count()).unwrap_or(0)
}

#[test]
#[ignore = "needs TA_REAL_COPY pointing at a COPY of a real data dir"]
fn real_copy_privacy() {
    let source = PathBuf::from(std::env::var_os("TA_REAL_COPY").expect("set TA_REAL_COPY"));
    let home = PathBuf::from(std::env::var_os("HOME").unwrap()).join(".typeassist");
    assert_ne!(
        source.canonicalize().unwrap(),
        home.canonicalize().unwrap(),
        "refusing to run on the real data dir"
    );
    // Work on a copy of the copy, so the run is repeatable.
    let dir = scratch("real");
    copy_dir(&source, &dir);
    let motor_before = std::fs::read(dir.join("motor_map.json")).unwrap();
    let motor_days = count(&dir.join("snapshots"));
    let before = pattern_counts(&dir);
    println!(
        "BEFORE files={:?} patterns={} symbol={} motor_snapshots={motor_days} word_snapshots={}",
        listing(&dir),
        before.0,
        before.1,
        count(&dir.join("word_freq_snapshots"))
    );

    crate::data_upgrade::upgrade(&dir, 1_796_100_000_000, false);
    let after = pattern_counts(&dir);
    println!(
        "UPGRADED files={:?} patterns={} symbol={} motor_snapshots={} word_snapshots={}",
        listing(&dir),
        after.0,
        after.1,
        count(&dir.join("snapshots")),
        count(&dir.join("word_freq_snapshots"))
    );
    let rollup = json(&dir.join("vocab_history.json"))["days"]
        .as_array()
        .map_or(0, Vec::len);
    println!("rollup_days={rollup}");
    let upgraded_ok = after == (before.0 - before.1, 0)
        && count(&dir.join("snapshots")) == motor_days
        && std::fs::read(dir.join("motor_map.json")).unwrap() == motor_before;

    crate::backup::delete_all_data(&dir).unwrap();
    println!("DELETED left={:?}", listing(&dir));
    let left: Vec<String> = listing(&dir)
        .into_iter()
        .filter(|f| f != "onboarding_pending")
        .collect();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(upgraded_ok, "upgrade: symbol patterns remain or learned data changed");
    assert!(left.is_empty(), "delete left: {left:?}");
}

const NOW: u64 = 1_796_100_000_000;
const DAY: u64 = 86_400_000;

#[test]
fn migration_clears_symbols_keeps_a_copy_and_runs_once() {
    let dir = scratch("migrate");
    let original = r#"{"version":1,"patterns":[{"typed":"aaa/","target":"aaa","count":1.0},{"typed":"teh","target":"the","count":3.0}],"last_now":5,"total_observations":4}"#;
    std::fs::write(dir.join("word_patterns.json"), original).unwrap();
    std::fs::write(dir.join("word_freq.json"), r#"{"counts":{"the":2.0,"and/or":1.0},"last_update":1}"#).unwrap();
    let r = crate::data_upgrade::upgrade(&dir, NOW, true);
    assert_eq!((r.symbol_rows_cleared, r.stamped, r.failures), (2, 1, 0));
    assert_eq!(pattern_counts(&dir), (1, 0));
    assert_eq!(json(&dir.join("word_freq.json"))["version"], 1);
    let copy = dir.join("pre-migration-v1/word_patterns.json");
    assert_eq!(std::fs::read_to_string(&copy).unwrap(), original);
    let again = crate::data_upgrade::upgrade(&dir, NOW + DAY, true);
    assert_eq!(again, crate::data_upgrade::Report::default());
    // The copy holds words, so it expires.
    crate::data_upgrade::sweep(&dir, NOW + 14 * DAY - 1);
    assert!(copy.exists());
    crate::data_upgrade::sweep(&dir, NOW + 14 * DAY);
    assert!(!dir.join("pre-migration-v1").exists());
}

#[test]
fn a_data_dir_from_a_newer_layout_is_left_alone() {
    let dir = scratch("newer-layout");
    std::fs::write(dir.join("data_version.json"), r#"{"version":9}"#).unwrap();
    let body = r#"{"version":1,"patterns":[{"typed":"aaa/","target":"aaa"}]}"#;
    std::fs::write(dir.join("word_patterns.json"), body).unwrap();
    let r = crate::data_upgrade::upgrade(&dir, NOW, true);
    assert_eq!(r.symbol_rows_cleared, 0);
    assert_eq!(std::fs::read_to_string(dir.join("word_patterns.json")).unwrap(), body);
    assert_eq!(json(&dir.join("data_version.json"))["version"], 9);
}

#[test]
fn old_word_snapshots_become_numbers_and_only_14_days_stay() {
    let dir = scratch("snapshots");
    let snaps = dir.join("word_freq_snapshots");
    std::fs::create_dir_all(&snaps).unwrap();
    for age in 0..20u64 {
        let name = format!("{}.json", crate::engine::snapshot_date(NOW - age * DAY));
        std::fs::write(snaps.join(name), r#"{"version":1,"counts":{"zebra":2.0,"the":3.0}}"#).unwrap();
    }
    // An unreadable history is never replaced, and nothing is deleted without it.
    std::fs::write(dir.join("vocab_history.json"), "nope").unwrap();
    assert_eq!(crate::data_upgrade::sweep(&dir, NOW).failures, 1);
    assert_eq!(count(&snaps), 20);
    std::fs::remove_file(dir.join("vocab_history.json")).unwrap();
    assert_eq!(crate::data_upgrade::sweep(&dir, NOW).snapshots_rolled_up, 6);
    assert_eq!(count(&snaps), 14);
    let text = std::fs::read_to_string(dir.join("vocab_history.json")).unwrap();
    assert!(!text.contains("zebra"), "the totals hold no words");
    let days = json(&dir.join("vocab_history.json"))["days"].as_array().unwrap().clone();
    assert_eq!(days.len(), 6);
    assert_eq!((days[0]["distinct"].as_u64(), days[0]["uses"].as_f64()), (Some(2), Some(5.0)));
}

#[test]
fn logs_and_leftovers_expire_after_14_days() {
    let dir = scratch("expiry");
    std::fs::write(dir.join("debug_logging.on"), "").unwrap();
    let log = dir.join("shadow_suggestions.log");
    std::fs::write(&log, format!("{} old\n{} new\n", NOW - 15 * DAY, NOW - DAY)).unwrap();
    let old = format!("word_patterns.corrupt-{}.json", NOW - 15 * DAY);
    let fresh = format!("word_patterns.corrupt-{}.json", NOW - DAY);
    let motor = format!("motor_map.corrupt-{}.json", NOW - 15 * DAY);
    for f in [&old, &fresh, &motor] {
        std::fs::write(dir.join(f), "x").unwrap();
    }
    let r = crate::data_upgrade::sweep(&dir, NOW);
    assert_eq!((r.expired_log_lines, r.expired_files), (1, 1));
    assert!(std::fs::read_to_string(&log).unwrap().ends_with("new\n"));
    assert!(!dir.join(&old).exists() && dir.join(&fresh).exists());
    assert!(dir.join(&motor).exists(), "no words in it: kept");
}

#[test]
fn switching_debug_logging_off_erases_the_logs() {
    let dir = scratch("switch");
    let log = dir.join("bubble_debug.log");
    crate::debug_logging::set(&dir, true).unwrap();
    crate::debug_logging::append(&log, "1 x\n");
    assert!(log.exists());
    crate::debug_logging::set(&dir, false).unwrap();
    assert!(!log.exists());
}

#[test]
fn the_word_scoreboard_exists_only_in_test_builds() {
    let dir = scratch("scoreboard");
    std::fs::write(dir.join("guess_accuracy.json"), r#"{"version":1}"#).unwrap();
    crate::data_upgrade::upgrade(&dir, NOW, cfg!(debug_assertions));
    assert_eq!(dir.join("guess_accuracy.json").exists(), cfg!(debug_assertions));
    assert_eq!(crate::engine::guess_accuracy_path().is_some(), cfg!(debug_assertions));
}

// ---- Source-level locks -------------------------------------------------

/// Production source (test modules cut off) of the app and engine crates.
fn sources() -> Vec<(String, String)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut out = Vec::new();
    for dir in ["src", "../../../crates/correction-engine/src"] {
        for e in std::fs::read_dir(root.join(dir)).unwrap().flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if !name.ends_with(".rs") || name.ends_with("_lock.rs") {
                continue;
            }
            let text = std::fs::read_to_string(e.path()).unwrap();
            let live = text.split("#[cfg(test)]\nmod ").next().unwrap().to_string();
            out.push((name, live));
        }
    }
    out
}

#[test]
fn every_data_file_named_in_the_code_is_in_the_manifest() {
    // Not data-dir files.
    const ELSEWHERE: &[&str] = &["main-window-position.json", "app.typeassist/main-window-position.json"];
    let mut seen = 0;
    for (file, text) in sources() {
        // String literals: every other piece between quotes, comments dropped.
        for line in text.lines().filter(|l| !l.trim_start().starts_with("//")) {
            for lit in line.split('"').skip(1).step_by(2) {
                let data = [".json", ".jsonl", ".log"].iter().any(|x| lit.ends_with(x));
                let plain = lit.chars().all(|c| c.is_ascii_alphanumeric() || "._-/".contains(c));
                if data && plain && lit.len() > 5 && !lit.starts_with('.') && !ELSEWHERE.contains(&lit) {
                    seen += 1;
                    assert!(
                        crate::data_manifest::group_of(lit).is_some(),
                        "{file} names {lit}, which the data manifest doesn't list"
                    );
                }
            }
        }
    }
    assert!(seen >= 10, "the scan stopped finding file names ({seen})");
    for f in EVERY_FILE {
        assert!(crate::data_manifest::group_of(f).is_some(), "unlisted: {f}");
    }
}

fn engine_source() -> String {
    sources().into_iter().find(|(f, _)| f == "engine.rs").unwrap().1
}

#[test]
fn delete_everything_also_forgets_what_is_held_in_memory() {
    let src = engine_source();
    let start = src.find("EngineControl::DeleteAllData => {").unwrap();
    let block = &src[start..start + src[start..].find("DATA_DELETED").unwrap()];
    for reset in [
        "end_pending_bubble(",
        "model = BehaviouralModel::new()",
        "guess_ledger = GuessLedger::new()",
        "tally = DailyTally::new(",
        "line_buf.clear()",
        "anchors.clear()",
        "ledger = DecisionLedger::new()",
        "motor_ledger = MotorLedger::new()",
        "resolver = OutcomeResolver::new()",
        "bubbles = BubbleLedger::with_diary(",
        "awaiting_onboarding = true",
    ] {
        assert!(block.contains(reset), "delete handler no longer does: {reset}");
    }
    assert!(
        block.find("end_pending_bubble(") < block.find("delete_all_local_data("),
        "the open bubble must be settled before the stores are replaced"
    );
}

#[test]
fn every_log_line_carrying_typed_text_is_tagged() {
    let mut tagged = 0;
    for (file, text) in sources() {
        for (i, _) in text.match_indices("tracing::") {
            let call = &text[i..];
            if !["tracing::info!(", "tracing::warn!(", "tracing::error!("]
                .iter()
                .any(|m| call.starts_with(m))
            {
                continue;
            }
            let call = &call[..call.find(");").unwrap_or(call.len())];
            let carries = ["typed={", "word={", "target={", "saved={", "kind={:?}", "key={:?}"]
                .iter()
                .any(|m| call.contains(m));
            if carries {
                tagged += 1;
                assert!(
                    call.contains("debug_logging::TYPED"),
                    "{file}: untagged log line with typed text: {}",
                    &call[..call.len().min(120)]
                );
            }
        }
    }
    assert!(tagged >= 8, "the scan stopped finding word log lines ({tagged})");
}

#[test]
fn the_privacy_page_and_delete_warning_read_the_manifest() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../src");
    let read = |f: &str| std::fs::read_to_string(src.join(f)).unwrap();
    assert!(read("App.svelte").contains("{#each stored as g}"));
    let settings = read("routes/Settings.svelte");
    assert!(settings.contains("{#each erased as g}"));
    assert!(settings.contains("Backup files you saved yourself"));
    let actions = read("lib/dataActions.ts");
    assert!(actions.contains("localStorage.clear()"), "web storage must be erased too");
}

/// Everything the capture helper may interpolate into a string. Its log lines are
/// forwarded to the app's output, so app identity (bundle id, pid, name) and key
/// codes must never appear. Adding to this list is a privacy decision.
const SIDECAR_MAY_INTERPOLATE: &[&str] = &[
    "a.err",
    "a.role",
    "a.word != nil ? \"sysWide\" : \"appEl\"",
    "b.err",
    "b.role",
    "dead",
    "isWeb",
    "reason",
    "rectStr(a.word)",
    "rectStr(b.word)",
    "secure ? \"ENTER\" : \"LEAVE\"",
    "secureField",
    "secureInput",
    "threadID()",
    "type == .tapDisabledByTimeout ? \"timeout\" : \"user-input\"",
    "verdict",
    // RESPLIT_SURFACE: the one bool the helper sends, never the bundle id that decided it.
    "w",
];

#[test]
fn the_capture_helper_never_logs_app_identity_or_keys() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../adapters/macos/Sources/typeassist-input-macos");
    let mut seen = 0;
    let mut bad = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let text = std::fs::read_to_string(entry.path()).unwrap();
        for (start, _) in text.match_indices("\\(") {
            let body = &text[start + 2..];
            let mut depth = 1;
            let end = body
                .char_indices()
                .find(|(_, c)| {
                    depth += match c {
                        '(' => 1,
                        ')' => -1,
                        _ => 0,
                    };
                    depth == 0
                })
                .map_or(0, |(i, _)| i);
            seen += 1;
            if !SIDECAR_MAY_INTERPOLATE.contains(&&body[..end]) {
                bad.push(format!("{name}: {}", &body[..end]));
            }
        }
    }
    assert!(seen >= 10, "the scan stopped finding log lines ({seen})");
    assert!(bad.is_empty(), "not allowed in a log line: {bad:?}");
}
