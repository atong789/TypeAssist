//! Bringing a data dir up to date, and expiring what shouldn't be kept.
//!
//! [`upgrade`] runs at engine startup before any store is read:
//! 1. a file written by a **newer** version is frozen — never overwritten;
//! 2. once, the version-1 migration (copying each file it changes into
//!    `pre-migration-v1/` first): stamp unversioned stores, and clear stored
//!    addresses and paths;
//! 3. every time, remove what this build must not keep, then [`sweep`].
//!
//! Everything is counted and logged (Principle #7). Counts only, never words.

use std::path::{Path, PathBuf};

use correction_engine::is_blocked_word;
use correction_engine::persist::{durable_write, freeze};
use serde_json::{json, Value};

use crate::debug_logging;

pub const DATA_VERSION: u64 = 1;
pub const VERSION_FILE: &str = "data_version.json";
pub const PRE_MIGRATION_DIR: &str = "pre-migration-v1";
pub const VOCAB_HISTORY_FILE: &str = "vocab_history.json";
pub const RETENTION_MS: u64 = 14 * 24 * 60 * 60 * 1000;
const DAY_MS: u64 = 24 * 60 * 60 * 1000;

/// Every versioned JSON store and the newest version this build understands.
const STORES: &[(&str, u64)] = &[
    ("motor_map.json", correction_engine::motor_map::MOTOR_MAP_VERSION as u64),
    ("word_patterns.json", correction_engine::word_pattern::WORD_PATTERN_VERSION as u64),
    ("word_freq.json", correction_engine::WORD_FREQ_VERSION as u64),
    ("learned_lexicon.json", correction_engine::lexicon_proposal::LEARNED_LEXICON_FILE_VERSION as u64),
    ("progress_snapshots.json", 1),
    ("space_drift.json", correction_engine::space_drift::SPACE_DRIFT_FILE_VERSION as u64),
    ("allow_list.json", 1),
    ("guess_accuracy.json", correction_engine::guess_ledger::GUESS_LEDGER_VERSION as u64),
    (VOCAB_HISTORY_FILE, 1),
    (
        correction_engine::insights_seen::SEEN_FILE,
        correction_engine::insights_seen::SEEN_VERSION as u64,
    ),
    (
        crate::accept_taps::TAPS_FILE,
        crate::accept_taps::TAPS_VERSION as u64,
    ),
    (
        crate::rhythm_store::RHYTHM_FILE,
        behavioural_model::rhythm::RHYTHM_VERSION as u64,
    ),
];
const STORE_DIRS: &[(&str, u64)] = &[
    ("snapshots", correction_engine::motor_map::MOTOR_MAP_VERSION as u64),
    ("word_freq_snapshots", correction_engine::WORD_FREQ_VERSION as u64),
];
/// Stems whose quarantined copies hold words, so they expire.
const WORD_STORES: &[&str] = &["word_patterns", "word_freq", "learned_lexicon", "guess_accuracy"];

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub newer_frozen: usize,
    pub stamped: usize,
    pub symbol_rows_cleared: usize,
    pub removed_files: usize,
    pub expired_files: usize,
    pub expired_log_lines: usize,
    pub snapshots_rolled_up: usize,
    pub failures: usize,
}

fn read_value(path: &Path) -> Option<Value> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

fn version_of(v: &Value) -> Option<u64> {
    v.get("version").and_then(Value::as_u64)
}

fn entries(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
        .map(|d| d.flatten().map(|e| e.path()).collect())
        .unwrap_or_default()
}

fn freeze_newer(dir: &Path, report: &mut Report) {
    let layout_is_newer = read_value(&dir.join(VERSION_FILE))
        .and_then(|v| version_of(&v))
        .is_some_and(|v| v > DATA_VERSION);
    let mut check = |path: PathBuf, supported: u64| {
        let newer = read_value(&path)
            .and_then(|v| version_of(&v))
            .is_some_and(|v| v > supported);
        if path.exists() && (newer || layout_is_newer) {
            freeze(&path);
            report.newer_frozen += 1;
        }
    };
    for &(name, supported) in STORES {
        check(dir.join(name), supported);
    }
    for &(name, supported) in STORE_DIRS {
        for path in entries(&dir.join(name)) {
            check(path, supported);
        }
    }
    let diary = dir.join(crate::resolution_diary::DIARY_FILE);
    let newer_row = std::fs::read_to_string(&diary).is_ok_and(|t| {
        t.lines().any(|l| {
            serde_json::from_str::<Value>(l)
                .ok()
                .and_then(|v| v.get("v").and_then(Value::as_u64))
                .is_some_and(|v| v > 1)
        })
    });
    if newer_row || (layout_is_newer && diary.exists()) {
        freeze(&diary);
        report.newer_frozen += 1;
    }
}

/// An address / path that must not be stored. Wider than the learning block: it
/// also clears the trailing-slash entries stored before the block existed.
fn must_clear(word: &str) -> bool {
    word.contains('/') || is_blocked_word(word)
}

fn row_must_clear(row: &Value) -> bool {
    ["typed", "target", "word"]
        .iter()
        .filter_map(|k| row.get(k).and_then(Value::as_str))
        .any(must_clear)
}

/// Remove must-clear entries from one parsed store. Returns how many went.
fn clear_value(v: &mut Value) -> usize {
    let mut gone = 0;
    for key in ["patterns", "words"] {
        if let Some(rows) = v.get_mut(key).and_then(Value::as_array_mut) {
            let before = rows.len();
            rows.retain(|r| !row_must_clear(r));
            gone += before - rows.len();
        }
    }
    for key in ["patterns", "counts"] {
        if let Some(map) = v.get_mut(key).and_then(Value::as_object_mut) {
            let before = map.len();
            map.retain(|k, row| !must_clear(k) && !row_must_clear(row));
            gone += before - map.len();
        }
    }
    for key in ["pinned", "removed"] {
        if let Some(words) = v.get_mut(key).and_then(Value::as_array_mut) {
            let before = words.len();
            words.retain(|w| !w.as_str().is_some_and(must_clear));
            gone += before - words.len();
        }
    }
    gone
}

/// Copy `path` aside (once), then write `bytes` over it.
fn replace(dir: &Path, path: &Path, bytes: &[u8], keep_copy: bool) -> std::io::Result<()> {
    if keep_copy {
        if let Some(name) = path.file_name() {
            let copy = dir.join(PRE_MIGRATION_DIR).join(name);
            if !copy.exists() {
                std::fs::create_dir_all(dir.join(PRE_MIGRATION_DIR))?;
                std::fs::copy(path, copy)?;
            }
        }
    }
    durable_write(path, bytes)
}

fn migrate_store(dir: &Path, path: &Path, stamp: Option<u64>, keep_copy: bool, report: &mut Report) {
    if correction_engine::persist::is_frozen(path) {
        return;
    }
    // Unreadable files are left for the store's own loader to quarantine.
    let Some(mut v) = read_value(path) else { return };
    let cleared = clear_value(&mut v);
    let mut stamped = 0;
    if let (Some(supported), Some(map)) = (stamp, v.as_object_mut()) {
        if !map.contains_key("version") {
            map.insert("version".into(), json!(supported));
            stamped = 1;
        }
    }
    if cleared + stamped == 0 {
        return;
    }
    let written = serde_json::to_vec_pretty(&v)
        .map_err(std::io::Error::other)
        .and_then(|b| replace(dir, path, &b, keep_copy));
    match written {
        Ok(()) => {
            report.symbol_rows_cleared += cleared;
            report.stamped += stamped;
        }
        Err(_) => report.failures += 1,
    }
}

fn migrate_diary(dir: &Path, keep_copy: bool, report: &mut Report) {
    let path = dir.join(crate::resolution_diary::DIARY_FILE);
    let Ok(text) = std::fs::read_to_string(&path) else {
        return;
    };
    let kept: Vec<&str> = text
        .lines()
        .filter(|l| !serde_json::from_str::<Value>(l).is_ok_and(|v| row_must_clear(&v)))
        .collect();
    let cleared = text.lines().count() - kept.len();
    if cleared == 0 {
        return;
    }
    let body: String = kept.iter().map(|l| format!("{l}\n")).collect();
    match replace(dir, &path, body.as_bytes(), keep_copy) {
        Ok(()) => report.symbol_rows_cleared += cleared,
        Err(_) => report.failures += 1,
    }
}

/// Clear stored addresses and paths from every word store. With `keep_copy`,
/// each file changed is copied into [`PRE_MIGRATION_DIR`] first.
pub fn clear_blocked(dir: &Path, keep_copy: bool, report: &mut Report) {
    for &(name, supported) in STORES {
        migrate_store(dir, &dir.join(name), Some(supported), keep_copy, report);
    }
    // Dated copies: cleared, not duplicated (they expire on their own).
    for path in entries(&dir.join("word_freq_snapshots")) {
        migrate_store(dir, &path, None, false, report);
    }
    migrate_diary(dir, keep_copy, report);
}

/// Record that the dir is at [`DATA_VERSION`].
pub fn stamp(dir: &Path, now: u64) -> Result<(), String> {
    let body = json!({ "version": DATA_VERSION, "migrated_ms": now });
    durable_write(&dir.join(VERSION_FILE), body.to_string().as_bytes())
        .map_err(|e| format!("write data version: {e}"))
}

fn remove_counted(path: &Path, counter: &mut usize, failures: &mut usize) {
    let done = if path.is_dir() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    };
    match done {
        Ok(()) => *counter += 1,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => *failures += 1,
    }
}

fn is_date_name(path: &Path) -> Option<String> {
    let stem = path.file_stem()?.to_str()?;
    let ok = stem.len() == 10
        && stem.char_indices().all(|(i, c)| {
            if i == 4 || i == 7 {
                c == '-'
            } else {
                c.is_ascii_digit()
            }
        });
    (ok && path.extension()? == "json").then(|| stem.to_string())
}

/// Keep 14 days of word-count snapshots; each older one becomes a row of daily
/// totals in [`VOCAB_HISTORY_FILE`] (numbers only), written **before** the
/// snapshot is deleted.
fn prune_word_snapshots(dir: &Path, now: u64, report: &mut Report) {
    let oldest_kept = crate::engine::snapshot_date(now.saturating_sub(RETENTION_MS - DAY_MS));
    let old: Vec<(String, PathBuf)> = entries(&dir.join("word_freq_snapshots"))
        .into_iter()
        .filter(|p| !correction_engine::persist::is_frozen(p))
        .filter_map(|p| is_date_name(&p).map(|d| (d, p)))
        .filter(|(d, _)| *d < oldest_kept)
        .collect();
    if old.is_empty() {
        return;
    }
    let history_path = dir.join(VOCAB_HISTORY_FILE);
    let history = match std::fs::read(&history_path) {
        Ok(b) => serde_json::from_slice::<Value>(&b).ok(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(json!({"version":1,"days":[]})),
        Err(_) => None,
    };
    // An unreadable history is never replaced, and nothing is deleted without it.
    let Some(mut days) = history.and_then(|v| v["days"].as_array().cloned()) else {
        report.failures += 1;
        return;
    };
    for (date, path) in &old {
        if days.iter().any(|d| d["date"] == json!(date)) {
            continue;
        }
        if let Some(counts) = read_value(path).and_then(|v| v["counts"].as_object().cloned()) {
            let uses: f64 = counts.values().filter_map(Value::as_f64).sum();
            days.push(json!({ "date": date, "distinct": counts.len(), "uses": uses }));
        }
    }
    days.sort_by(|a, b| a["date"].as_str().cmp(&b["date"].as_str()));
    let body = json!({ "version": 1, "days": days }).to_string();
    if durable_write(&history_path, body.as_bytes()).is_err() {
        report.failures += 1;
        return;
    }
    for (_, path) in old {
        remove_counted(&path, &mut report.snapshots_rolled_up, &mut report.failures);
    }
}

fn prune_log(path: &Path, now: u64, report: &mut Report) {
    let Ok(text) = std::fs::read_to_string(path) else {
        return;
    };
    let cutoff = now.saturating_sub(RETENTION_MS);
    let kept: String = text
        .lines()
        .filter(|l| {
            l.split_whitespace()
                .next()
                .and_then(|t| t.parse::<u64>().ok())
                .is_some_and(|t| t >= cutoff)
        })
        .map(|l| format!("{l}\n"))
        .collect();
    let gone = text.lines().count() - kept.lines().count();
    if gone == 0 {
        return;
    }
    match durable_write(path, kept.as_bytes()) {
        Ok(()) => report.expired_log_lines += gone,
        Err(_) => report.failures += 1,
    }
}

fn age_ms(path: &Path, now: u64) -> u64 {
    // A quarantine name carries the moment it was moved aside (the rename keeps
    // the original modification time, so that can't be used).
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let from_name = name
        .split_once(".corrupt-")
        .and_then(|(_, rest)| rest.split('.').next())
        .and_then(|ms| ms.parse::<u64>().ok());
    let made = from_name.or_else(|| {
        let m = std::fs::metadata(path).and_then(|m| m.modified()).ok()?;
        m.duration_since(std::time::UNIX_EPOCH).ok().map(|d| d.as_millis() as u64)
    });
    made.map_or(0, |t| now.saturating_sub(t))
}

/// Expire everything past its limit. Safe to run any time.
pub fn sweep(dir: &Path, now: u64) -> Report {
    let mut report = Report::default();
    prune_word_snapshots(dir, now, &mut report);
    for log in debug_logging::LOGS {
        prune_log(&dir.join(log), now, &mut report);
    }
    for sub in [dir.to_path_buf(), dir.join("word_freq_snapshots")] {
        for path in entries(&sub) {
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            let holds_words = sub != dir || WORD_STORES.iter().any(|s| name.starts_with(s));
            let leftover = name.ends_with(".tmp") || name.contains(".corrupt-");
            if leftover && holds_words && age_ms(&path, now) >= RETENTION_MS {
                remove_counted(&path, &mut report.expired_files, &mut report.failures);
            }
        }
    }
    let migrated = read_value(&dir.join(VERSION_FILE)).and_then(|v| v["migrated_ms"].as_u64());
    let copies = dir.join(PRE_MIGRATION_DIR);
    if copies.exists() && migrated.is_some_and(|t| now.saturating_sub(t) >= RETENTION_MS) {
        remove_counted(&copies, &mut report.expired_files, &mut report.failures);
    }
    report
}

/// The startup pass. `keep_guess_ledger` is true only in test builds.
pub fn upgrade(dir: &Path, now: u64, keep_guess_ledger: bool) -> Report {
    let mut report = Report::default();
    if !dir.is_dir() {
        let _ = std::fs::create_dir_all(dir).map(|()| stamp(dir, now));
        return report;
    }
    freeze_newer(dir, &mut report);

    // Removed first, so the migration never copies what is about to go.
    for legacy in ["debug.log", "bubble_debug.on"] {
        remove_counted(&dir.join(legacy), &mut report.removed_files, &mut report.failures);
    }
    report.removed_files += debug_logging::refresh(dir);
    if !keep_guess_ledger {
        remove_counted(
            &dir.join("guess_accuracy.json"),
            &mut report.removed_files,
            &mut report.failures,
        );
    }

    let at = read_value(&dir.join(VERSION_FILE)).and_then(|v| version_of(&v));
    if at.is_none_or(|v| v < DATA_VERSION) {
        clear_blocked(dir, true, &mut report);
        // Only a complete migration is stamped; otherwise it runs again.
        if report.failures == 0 && stamp(dir, now).is_err() {
            report.failures += 1;
        }
    }

    let swept = sweep(dir, now);
    report.expired_files = swept.expired_files;
    report.expired_log_lines = swept.expired_log_lines;
    report.snapshots_rolled_up = swept.snapshots_rolled_up;
    report.failures += swept.failures;
    report
}
