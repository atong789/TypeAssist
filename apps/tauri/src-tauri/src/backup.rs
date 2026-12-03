//! On-device backup bundle — the single OS-portable, versioned file behind the
//! Settings **Back up / Restore / Delete** flow.
//!
//! **RULE 1 — OS-portable.** The bundle holds ONLY the user's learned data: each
//! store's JSON content *verbatim*, plus the dated history keyed by **date**
//! (never by file path). There are **no machine paths and no OS-specific
//! fields**, so a backup made on macOS restores into a future Windows/Android
//! build — the runtime data dir is resolved by the caller at read/write time and
//! never stored inside the file.
//!
//! **RULE 2 — versioned.** [`CURRENT_SCHEMA_VERSION`] is a real integer stamped
//! in the file. Restore reads it and handles older versions gracefully (missing
//! fields fill sensible defaults via serde), refuses a *newer*-than-known file
//! cleanly (never a silent half-load), and validates the WHOLE bundle before any
//! write (validate-all-then-apply ⇒ no partial restore).
//!
//! Decay is preserved by construction: each store serializes its `last_now` /
//! per-entry `last_update` timestamps, so copying the JSON verbatim means the
//! 30-day decay **continues the existing curve** after restore rather than
//! resetting to "now" or treating the map as fully stale.
//!
//! All disk I/O lives here (Rust), per the app's architecture: the webview never
//! touches the filesystem. Writes into `~/.typeassist` go through the engine task
//! (the sole writer); this module is the shared file-layout knowledge both the
//! `create_backup` command (read-only) and the engine's restore/delete handlers
//! (write) call.

use correction_engine::persist::{durable_write, unfreeze};
use correction_engine::{MotorMap, WordFreq, WordPatternStore};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::io;
use std::path::Path;

/// The current backup ENVELOPE schema version. Distinct from each embedded
/// store's own internal `version` field — both are honored on restore.
pub const CURRENT_SCHEMA_VERSION: u32 = 4;

/// What a backup is stamped when its motor map holds no imported counts. Only a
/// backup that does is stamped [`CURRENT_SCHEMA_VERSION`], so an older build —
/// which would restore such a map and drop that record on its next save — refuses
/// exactly those, and can still restore every other backup it could before.
pub const PLAIN_SCHEMA_VERSION: u32 = 3;

/// Identity guard so we never try to restore an unrelated JSON file.
pub const BACKUP_FORMAT: &str = "tencalmdigits-backup";

// On-device file/dir names. The ONLY place the layout is spelled out; resolved
// against a runtime-supplied data dir so nothing OS-specific lands in the file.
pub(crate) const MOTOR_MAP_FILE: &str = "motor_map.json";
const WORD_PATTERNS_FILE: &str = "word_patterns.json";
const WORD_FREQ_FILE: &str = "word_freq.json";
/// The persisted learned lexicon (Confirmed words that stay known across restarts).
pub const LEARNED_LEXICON_FILE: &str = "learned_lexicon.json";
const PROGRESS_SNAPSHOTS_FILE: &str = "progress_snapshots.json";
const SNAPSHOTS_DIR: &str = "snapshots";
const WORD_FREQ_SNAPSHOTS_DIR: &str = "word_freq_snapshots";

/// The backup envelope. Embedded stores are kept as raw [`Value`] so the bytes
/// (and the decay timestamps inside them) round-trip untouched.
#[derive(Debug, Serialize, Deserialize)]
pub struct BackupBundle {
    /// Always [`BACKUP_FORMAT`]. Checked on restore.
    pub format: String,
    /// Integer envelope version (RULE 2).
    pub schema_version: u32,
    /// Epoch millis when written — OS-neutral, informational (no date lib).
    #[serde(default)]
    pub created_ms: u64,
    /// App version that wrote it — informational only.
    #[serde(default)]
    pub app_version: String,
    /// The learned data. Missing members default to absent/empty.
    #[serde(default)]
    pub data: BackupData,
}

/// The learned-data payload. Every member is optional so an older backup that
/// predates a store still restores (the missing store becomes empty — a true
/// replace, never a merge).
#[derive(Debug, Serialize, Deserialize, Default)]
pub struct BackupData {
    #[serde(default)]
    pub motor_map: Option<Value>,
    #[serde(default)]
    pub word_patterns: Option<Value>,
    #[serde(default)]
    pub word_freq: Option<Value>,
    /// The learned lexicon (`learned_lexicon.json`). Absent in backups made
    /// before it was persisted — restoring one of those leaves the lexicon empty.
    #[serde(default)]
    pub learned_lexicon: Option<Value>,
    #[serde(default)]
    pub progress_snapshots: Option<Value>,
    /// Early space-drift record (`space_drift.json`): aggregate shown/taken/ignored
    /// counts only — no words, no timing. Optional (older bundles lack it; a restore
    /// then leaves the record empty, i.e. the strict starting bar).
    #[serde(default)]
    pub space_drift: Option<Value>,
    /// Resolution-diary events (schema v2+): the per-event rows, as plain JSON
    /// objects. Absent in a v1 bundle (a restore then leaves the diary empty).
    #[serde(default)]
    pub resolution_diary: Option<Vec<Value>>,
    /// `"YYYY-MM-DD"` → that day's motor-map snapshot JSON.
    #[serde(default)]
    pub motor_snapshots: BTreeMap<String, Value>,
    /// `"YYYY-MM-DD"` → that day's word-freq snapshot JSON.
    #[serde(default)]
    pub word_freq_snapshots: BTreeMap<String, Value>,
    /// Daily vocabulary totals for days whose snapshot has expired.
    #[serde(default)]
    pub vocab_history: Option<Value>,
    /// Typing rhythm (`typing_rhythm.json`): daily timing numbers and the
    /// running baseline. Absent in older bundles.
    #[serde(default)]
    pub typing_rhythm: Option<Value>,
    /// The accept record (`accept_taps.json`): daily totals about Shift
    /// presses. Absent in older bundles.
    #[serde(default)]
    pub accept_taps: Option<Value>,
    /// The stats ledger (`stats_ledger.json`): per-key daily counts, numbers
    /// only. Absent in older bundles (it restores as empty).
    #[serde(default)]
    pub stats_ledger: Option<Value>,
    /// Which insight rules have spoken (`insights_seen.json`): rule ids and
    /// times only. Absent in older bundles.
    #[serde(default)]
    pub insights_seen: Option<Value>,
}

/// True if the live map or any dated copy holds counts imported from elsewhere.
fn holds_imported_counts(data: &BackupData) -> bool {
    let has = |v: &Value| v.get("folded").is_some();
    data.motor_map.as_ref().is_some_and(has) || data.motor_snapshots.values().any(has)
}

/// A small read-only summary for the restore confirm dialog — lets the UI show
/// what it's about to overwrite *before* anything is touched.
#[derive(Serialize)]
pub struct RestoreSummary {
    pub schema_version: u32,
    pub created_ms: u64,
    pub motor_keys: usize,
    pub word_patterns: usize,
    pub vocab_words: usize,
    pub history_days: usize,
}

// ---- Build (back up) — read-only on the data dir -------------------------

/// Read a JSON file into a [`Value`], or `None` if it's absent or unparseable.
/// Backup is best-effort per file: a single corrupt archive shouldn't sink the
/// whole backup (the engine quarantines corrupt live stores anyway).
fn read_json(path: &Path) -> Option<Value> {
    let bytes = std::fs::read(path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// Read every `*.json` in a dated-archive dir into a `date → Value` map. The
/// filename stem is the date (`YYYY-MM-DD`); the path itself never enters the
/// bundle (RULE 1).
fn read_dated_dir(dir: &Path) -> BTreeMap<String, Value> {
    let mut out = BTreeMap::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return out;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        if let Some(v) = read_json(&path) {
            out.insert(stem.to_string(), v);
        }
    }
    out
}

/// Assemble the bundle from the on-device data dir and serialize it to pretty
/// JSON bytes. Read-only — never writes into `data_dir`.
/// The diary's events as JSON objects (skipping unreadable lines), or `None` if
/// there's no diary — so a bundle from a Mac that never opted in carries nothing.
fn read_diary(data_dir: &Path) -> Option<Vec<Value>> {
    let text = std::fs::read_to_string(data_dir.join(crate::resolution_diary::DIARY_FILE)).ok()?;
    let rows: Vec<Value> = text
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();
    (!rows.is_empty()).then_some(rows)
}

pub fn build_bundle(data_dir: &Path, app_version: &str, created_ms: u64) -> Result<Vec<u8>, String> {
    let bundle = BackupBundle {
        format: BACKUP_FORMAT.to_string(),
        schema_version: PLAIN_SCHEMA_VERSION,
        created_ms,
        app_version: app_version.to_string(),
        data: BackupData {
            motor_map: read_json(&data_dir.join(MOTOR_MAP_FILE)),
            word_patterns: read_json(&data_dir.join(WORD_PATTERNS_FILE)),
            word_freq: read_json(&data_dir.join(WORD_FREQ_FILE)),
            learned_lexicon: read_json(&data_dir.join(LEARNED_LEXICON_FILE)),
            progress_snapshots: read_json(&data_dir.join(PROGRESS_SNAPSHOTS_FILE)),
            space_drift: read_json(&data_dir.join(correction_engine::SPACE_DRIFT_FILE)),
            resolution_diary: read_diary(data_dir),
            motor_snapshots: read_dated_dir(&data_dir.join(SNAPSHOTS_DIR)),
            word_freq_snapshots: read_dated_dir(&data_dir.join(WORD_FREQ_SNAPSHOTS_DIR)),
            vocab_history: read_json(&data_dir.join(crate::data_upgrade::VOCAB_HISTORY_FILE)),
            typing_rhythm: read_json(&data_dir.join(crate::rhythm_store::RHYTHM_FILE)),
            accept_taps: read_json(&data_dir.join(crate::accept_taps::TAPS_FILE)),
            stats_ledger: read_json(&data_dir.join(correction_engine::stats_ledger::STATS_FILE)),
            insights_seen: read_json(&data_dir.join(correction_engine::insights_seen::SEEN_FILE)),
        },
    };
    let mut bundle = bundle;
    if holds_imported_counts(&bundle.data) {
        bundle.schema_version = CURRENT_SCHEMA_VERSION;
    }
    let mut bytes =
        serde_json::to_vec_pretty(&bundle).map_err(|e| format!("could not serialize backup: {e}"))?;
    bytes.push(b'\n');
    Ok(bytes)
}

// ---- Parse + validate (restore) — read-only -------------------------------

/// Parse the bytes of a backup file and validate the envelope (RULE 2).
///
/// * wrong `format` → reject (not one of ours);
/// * `schema_version` **>** [`CURRENT_SCHEMA_VERSION`] → reject cleanly ("made by
///   a newer version") — honest, never a silent half-load;
/// * `schema_version` **≤** current → accept; missing members already defaulted
///   by serde.
pub fn parse_bundle(bytes: &[u8]) -> Result<BackupBundle, String> {
    let bundle: BackupBundle = serde_json::from_slice(bytes)
        .map_err(|_| "This file isn't a TenCalmDigits backup.".to_string())?;
    if bundle.format != BACKUP_FORMAT {
        return Err("This file isn't a TenCalmDigits backup.".to_string());
    }
    if bundle.schema_version > CURRENT_SCHEMA_VERSION {
        return Err(
            "This backup was made by a newer version of TenCalmDigits. Update the app to restore it."
                .to_string(),
        );
    }
    Ok(bundle)
}

/// Confirm the three core stores actually deserialize into their real types, so
/// restore is all-or-nothing: if a core store is malformed we abort *before* any
/// write. Absent cores are fine (they restore as empty — a true replace).
pub fn validate_core(bundle: &BackupBundle) -> Result<(), String> {
    if let Some(v) = &bundle.data.motor_map {
        serde_json::from_value::<MotorMap>(v.clone())
            .map_err(|e| format!("backup's motor map is unreadable: {e}"))?;
    }
    if let Some(v) = &bundle.data.word_patterns {
        serde_json::from_value::<WordPatternStore>(v.clone())
            .map_err(|e| format!("backup's word patterns are unreadable: {e}"))?;
    }
    if let Some(v) = &bundle.data.word_freq {
        serde_json::from_value::<WordFreq>(v.clone())
            .map_err(|e| format!("backup's vocabulary is unreadable: {e}"))?;
    }
    Ok(())
}

/// A glanceable summary for the confirm dialog. Counts are best-effort (a key
/// count off by a field doesn't matter); the point is to show the user roughly
/// what they're restoring.
pub fn summarize(bundle: &BackupBundle) -> RestoreSummary {
    let count_obj = |v: &Option<Value>, key: &str| -> usize {
        v.as_ref()
            .and_then(|v| v.get(key))
            .and_then(|m| m.as_object().map(|o| o.len()).or_else(|| m.as_array().map(|a| a.len())))
            .unwrap_or(0)
    };
    let days = bundle
        .data
        .progress_snapshots
        .as_ref()
        .and_then(|v| v.get("days"))
        .and_then(|d| d.as_array().map(|a| a.len()))
        .unwrap_or(0);
    RestoreSummary {
        schema_version: bundle.schema_version,
        created_ms: bundle.created_ms,
        motor_keys: count_obj(&bundle.data.motor_map, "dists"),
        word_patterns: count_obj(&bundle.data.word_patterns, "patterns"),
        vocab_words: count_obj(&bundle.data.word_freq, "counts"),
        history_days: days.max(bundle.data.motor_snapshots.len()),
    }
}

// ---- Apply (restore) + delete — WRITE into the data dir -------------------
// Called ONLY from the engine task (the sole writer of ~/.typeassist).

fn remove_if_present(path: &Path) -> io::Result<()> {
    unfreeze(path);
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

fn remove_dir_if_present(dir: &Path) -> io::Result<()> {
    unfreeze(dir);
    match std::fs::remove_dir_all(dir) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

/// Clear the **learned + history** stores only (the restore footprint): the
/// three core files, the progress history, and both dated-archive dirs. Leaves
/// diagnostics (`guess_accuracy`, the shadow log) and config (`allow_list`)
/// untouched — restore replaces *learning*, not the machine's config/diagnostics.
fn clear_learned(data_dir: &Path) -> io::Result<()> {
    remove_if_present(&data_dir.join(MOTOR_MAP_FILE))?;
    remove_if_present(&data_dir.join(WORD_PATTERNS_FILE))?;
    remove_if_present(&data_dir.join(WORD_FREQ_FILE))?;
    remove_if_present(&data_dir.join(LEARNED_LEXICON_FILE))?;
    remove_if_present(&data_dir.join(PROGRESS_SNAPSHOTS_FILE))?;
    remove_if_present(&data_dir.join(correction_engine::SPACE_DRIFT_FILE))?;
    remove_if_present(&data_dir.join(crate::resolution_diary::DIARY_FILE))?;
    remove_if_present(&data_dir.join(crate::data_upgrade::VOCAB_HISTORY_FILE))?;
    remove_if_present(&data_dir.join(crate::rhythm_store::RHYTHM_FILE))?;
    remove_if_present(&data_dir.join(crate::accept_taps::TAPS_FILE))?;
    remove_if_present(&data_dir.join(correction_engine::stats_ledger::STATS_FILE))?;
    remove_if_present(&data_dir.join(correction_engine::insights_seen::SEEN_FILE))?;
    remove_dir_if_present(&data_dir.join(SNAPSHOTS_DIR))?;
    remove_dir_if_present(&data_dir.join(WORD_FREQ_SNAPSHOTS_DIR))?;
    Ok(())
}

fn write_value(path: &Path, v: &Value) -> Result<(), String> {
    let bytes = serde_json::to_vec_pretty(v).map_err(|e| format!("serialize {path:?}: {e}"))?;
    durable_write(path, &bytes).map_err(|e| format!("write {path:?}: {e}"))
}

fn write_dated(dir: &Path, files: &BTreeMap<String, Value>) -> Result<(), String> {
    if files.is_empty() {
        return Ok(());
    }
    std::fs::create_dir_all(dir).map_err(|e| format!("create {dir:?}: {e}"))?;
    for (date, v) in files {
        // `date` is a bare `YYYY-MM-DD` stem from the bundle; guard against any
        // path separators so a crafted key can't escape the archive dir.
        if date.contains(['/', '\\']) || date.contains("..") {
            return Err(format!("invalid snapshot date key: {date:?}"));
        }
        write_value(&dir.join(format!("{date}.json")), v)?;
    }
    Ok(())
}

/// Apply a validated bundle into `data_dir`: clear the learned/history footprint,
/// then write whatever the bundle carries (absent members stay cleared ⇒ a true
/// replace, never a merge). Call [`parse_bundle`] + [`validate_core`] first.
pub fn apply_bundle(bundle: &BackupBundle, data_dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(data_dir).map_err(|e| format!("create {data_dir:?}: {e}"))?;
    clear_learned(data_dir).map_err(|e| format!("clear before restore: {e}"))?;
    if let Some(v) = &bundle.data.vocab_history {
        write_value(&data_dir.join(crate::data_upgrade::VOCAB_HISTORY_FILE), v)?;
    }

    if let Some(v) = &bundle.data.accept_taps {
        write_value(&data_dir.join(crate::accept_taps::TAPS_FILE), v)?;
    }
    if let Some(v) = &bundle.data.typing_rhythm {
        write_value(&data_dir.join(crate::rhythm_store::RHYTHM_FILE), v)?;
    }
    if let Some(v) = &bundle.data.stats_ledger {
        write_value(&data_dir.join(correction_engine::stats_ledger::STATS_FILE), v)?;
    }
    if let Some(v) = &bundle.data.insights_seen {
        write_value(&data_dir.join(correction_engine::insights_seen::SEEN_FILE), v)?;
    }
    if let Some(v) = &bundle.data.motor_map {
        write_value(&data_dir.join(MOTOR_MAP_FILE), v)?;
    }
    if let Some(v) = &bundle.data.word_patterns {
        write_value(&data_dir.join(WORD_PATTERNS_FILE), v)?;
    }
    if let Some(v) = &bundle.data.word_freq {
        write_value(&data_dir.join(WORD_FREQ_FILE), v)?;
    }
    if let Some(v) = &bundle.data.learned_lexicon {
        write_value(&data_dir.join(LEARNED_LEXICON_FILE), v)?;
    }
    if let Some(v) = &bundle.data.progress_snapshots {
        write_value(&data_dir.join(PROGRESS_SNAPSHOTS_FILE), v)?;
    }
    if let Some(v) = &bundle.data.space_drift {
        write_value(&data_dir.join(correction_engine::SPACE_DRIFT_FILE), v)?;
    }
    write_dated(&data_dir.join(SNAPSHOTS_DIR), &bundle.data.motor_snapshots)?;
    write_dated(&data_dir.join(WORD_FREQ_SNAPSHOTS_DIR), &bundle.data.word_freq_snapshots)?;
    if let Some(rows) = &bundle.data.resolution_diary {
        let mut body = String::new();
        for r in rows {
            body.push_str(
                &serde_json::to_string(r).map_err(|e| format!("serialize diary row: {e}"))?,
            );
            body.push('\n');
        }
        durable_write(
            &data_dir.join(crate::resolution_diary::DIARY_FILE),
            body.as_bytes(),
        )
        .map_err(|e| format!("write diary: {e}"))?;
    }
    // A backup made before addresses and paths were blocked must not bring them back.
    let mut cleared = crate::data_upgrade::Report::default();
    crate::data_upgrade::clear_blocked(data_dir, false, &mut cleared);
    if cleared.symbol_rows_cleared > 0 {
        tracing::info!("RESTORE_CLEARED symbol_rows={}", cleared.symbol_rows_cleared);
    }
    Ok(())
}

/// What [`delete_all_data`] did, for the host's log line.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct DeleteReport {
    pub removed: usize,
    /// Entries in the data dir that aren't ours (never touched).
    pub unknown: usize,
}

/// Written by Delete everything: the next launch is a first launch, and nothing
/// is learned until onboarding is completed again. Holds no data.
pub const ONBOARDING_PENDING_FILE: &str = "onboarding_pending";

/// Erase **everything** TenCalmDigits keeps in the data dir — learning, history,
/// diagnostics, logs, settings, consent flags and the install ID — as listed by
/// [`crate::data_manifest`]. Anything not on that list isn't ours and stays.
pub fn delete_all_data(data_dir: &Path) -> Result<DeleteReport, String> {
    let mut report = DeleteReport::default();
    let entries = match std::fs::read_dir(data_dir) {
        Ok(e) => e,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(report),
        Err(e) => return Err(format!("read data dir: {e}")),
    };
    for entry in entries {
        let path = entry.map_err(|e| format!("read data dir: {e}"))?.path();
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if crate::data_manifest::group_of(name).is_none() {
            report.unknown += 1;
            continue;
        }
        if path.is_dir() {
            remove_dir_if_present(&path)
        } else {
            remove_if_present(&path)
        }
        .map_err(|e| format!("delete {name}: {e}"))?;
        report.removed += 1;
    }
    durable_write(&data_dir.join(ONBOARDING_PENDING_FILE), b"")
        .map_err(|e| format!("mark first launch: {e}"))?;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn write(dir: &Path, name: &str, v: &Value) {
        std::fs::write(dir.join(name), serde_json::to_vec_pretty(v).unwrap()).unwrap();
    }

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let base = std::env::temp_dir().join(format!("tcd-backup-test-{tag}-{:?}", std::thread::current().id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        base
    }

    #[test]
    fn diary_round_trips_through_a_bundle_and_a_v1_bundle_restores_clean() {
        use crate::resolution_diary::{DEVICE_ID_FILE, DIARY_FILE};
        let src = temp_dir("diary-src");
        write(&src, "motor_map.json", &motor_json());
        let row = json!({"v":1,"id":"d-1-1","ts":1700000000000u64,"dev":"devdevdev","typed":"teh","target":"the","outcome":"taken"});
        std::fs::write(src.join(DIARY_FILE), format!("{}\n", row)).unwrap();
        let bytes = build_bundle(&src, "t", 1).unwrap();
        let bundle = parse_bundle(&bytes).unwrap();
        assert_eq!(bundle.schema_version, PLAIN_SCHEMA_VERSION);
        assert_eq!(
            bundle.data.resolution_diary.as_ref().map(|v| v.len()),
            Some(1)
        );

        let dst = temp_dir("diary-dst");
        std::fs::write(dst.join(DIARY_FILE), "stale\n").unwrap();
        apply_bundle(&bundle, &dst).unwrap();
        let back = std::fs::read_to_string(dst.join(DIARY_FILE)).unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(back.trim()).unwrap(),
            row,
            "diary row survives verbatim"
        );

        // A v1 bundle (no diary member) restores cleanly and leaves the diary empty.
        let v1 = json!({"format": BACKUP_FORMAT, "schema_version": 1, "data": {"motor_map": motor_json()}});
        let b1 = parse_bundle(&serde_json::to_vec(&v1).unwrap()).unwrap();
        validate_core(&b1).unwrap();
        apply_bundle(&b1, &dst).unwrap();
        assert!(
            !dst.join(DIARY_FILE).exists(),
            "v1 restore = true replace: no stale diary"
        );

        // Delete-all drops the diary, the install ID and the consent flag.
        std::fs::write(dst.join(DIARY_FILE), format!("{}\n", row)).unwrap();
        std::fs::write(dst.join(DEVICE_ID_FILE), "abcdef0123456789abcdef0123456789").unwrap();
        std::fs::write(dst.join(crate::resolution_diary::DIARY_FLAG), "").unwrap();
        delete_all_data(&dst).unwrap();
        assert!(!dst.join(DIARY_FILE).exists());
        assert!(!dst.join(DEVICE_ID_FILE).exists());
        assert!(
            !dst.join(crate::resolution_diary::DIARY_FLAG).exists(),
            "consent is asked again after Delete everything"
        );
    }

    // A motor map carries decay timestamps; they must survive the round-trip
    // verbatim (so decay continues the curve after restore, not reset to now).
    fn motor_json() -> Value {
        json!({
            "version": 2,
            "dists": { "r": { "correct_count": 12.5, "incorrect": {}, "last_update": 1700000000000u64 } },
            "last_now": 1700000000000u64,
            "total_observations": 7
        })
    }

    #[test]
    fn build_then_parse_roundtrips_and_preserves_timestamps() {
        let dir = temp_dir("rt");
        write(&dir, MOTOR_MAP_FILE, &motor_json());
        write(&dir, WORD_FREQ_FILE, &json!({ "version": 1, "counts": { "need": 7.0 }, "last_update": 0 }));
        std::fs::create_dir_all(dir.join(SNAPSHOTS_DIR)).unwrap();
        write(&dir.join(SNAPSHOTS_DIR), "2026-06-28.json", &motor_json());

        let bytes = build_bundle(&dir, "test", 123).unwrap();
        let bundle = parse_bundle(&bytes).unwrap();
        assert_eq!(bundle.schema_version, PLAIN_SCHEMA_VERSION);
        assert_eq!(bundle.created_ms, 123);
        // timestamps intact
        assert_eq!(bundle.data.motor_map.as_ref().unwrap()["last_now"], json!(1700000000000u64));
        assert_eq!(bundle.data.motor_snapshots.len(), 1);
        assert!(bundle.data.motor_snapshots.contains_key("2026-06-28"));
        validate_core(&bundle).unwrap();
    }

    #[test]
    fn rejects_newer_schema_and_foreign_files() {
        let newer = serde_json::to_vec(&json!({
            "format": BACKUP_FORMAT, "schema_version": CURRENT_SCHEMA_VERSION + 1, "data": {}
        })).unwrap();
        assert!(parse_bundle(&newer).unwrap_err().contains("newer version"));

        let foreign = serde_json::to_vec(&json!({ "hello": "world" })).unwrap();
        assert!(parse_bundle(&foreign).is_err());
    }

    #[test]
    fn apply_replaces_never_merges() {
        // Source backup has ONLY a motor map + one dated snapshot.
        let src = temp_dir("src");
        write(&src, MOTOR_MAP_FILE, &motor_json());
        std::fs::create_dir_all(src.join(SNAPSHOTS_DIR)).unwrap();
        write(&src.join(SNAPSHOTS_DIR), "2026-06-28.json", &motor_json());
        let bundle = parse_bundle(&build_bundle(&src, "test", 1).unwrap()).unwrap();

        // Destination has DIFFERENT stale data the restore must not keep.
        let dst = temp_dir("dst");
        write(&dst, WORD_FREQ_FILE, &json!({ "version": 1, "counts": { "stale": 9.0 }, "last_update": 0 }));
        std::fs::create_dir_all(dst.join(SNAPSHOTS_DIR)).unwrap();
        write(&dst.join(SNAPSHOTS_DIR), "2025-01-01.json", &motor_json());

        apply_bundle(&bundle, &dst).unwrap();

        // The backup's data is present...
        assert!(dst.join(MOTOR_MAP_FILE).exists());
        assert!(dst.join(SNAPSHOTS_DIR).join("2026-06-28.json").exists());
        // ...and the stale destination data is gone (replace, never merge).
        assert!(!dst.join(WORD_FREQ_FILE).exists());
        assert!(!dst.join(SNAPSHOTS_DIR).join("2025-01-01.json").exists());
    }

    #[test]
    fn delete_clears_everything_of_ours_and_leaves_other_files() {
        let dir = temp_dir("del");
        write(&dir, MOTOR_MAP_FILE, &motor_json());
        std::fs::write(dir.join("shadow_suggestions.log"), b"line\n").unwrap();
        std::fs::write(dir.join("not-ours.txt"), b"keep").unwrap();
        write(&dir, "allow_list.json", &json!({ "version": 1, "correction_enabled": true, "patterns": [] }));

        let report = delete_all_data(&dir).unwrap();

        assert_eq!((report.removed, report.unknown), (3, 1));
        assert!(!dir.join(MOTOR_MAP_FILE).exists());
        assert!(!dir.join("shadow_suggestions.log").exists());
        assert!(!dir.join("allow_list.json").exists());
        assert!(dir.join("not-ours.txt").exists());
        assert!(dir.join(ONBOARDING_PENDING_FILE).exists());
    }

    #[test]
    fn space_drift_record_rides_the_backup_and_is_cleared_with_the_rest() {
        let src = temp_dir("drift-src");
        std::fs::write(
            src.join(correction_engine::SPACE_DRIFT_FILE),
            r#"{"version":1,"early":{"shown":6,"taken":5,"ignored":1}}"#,
        )
        .unwrap();
        let bytes = build_bundle(&src, "t", 1).unwrap();
        let bundle = parse_bundle(&bytes).unwrap();
        assert!(bundle.data.space_drift.is_some(), "backup must carry the drift record");
        let dst = temp_dir("drift-dst");
        apply_bundle(&bundle, &dst).unwrap();
        let back = correction_engine::load_space_drift_stats(&dst.join(correction_engine::SPACE_DRIFT_FILE));
        assert_eq!((back.shown, back.taken, back.ignored), (6, 5, 1));
        // A bundle without it restores to the strict starting bar (true replace).
        let none = serde_json::json!({"format": BACKUP_FORMAT, "schema_version": CURRENT_SCHEMA_VERSION, "data": {}});
        let b2 = parse_bundle(&serde_json::to_vec(&none).unwrap()).unwrap();
        apply_bundle(&b2, &dst).unwrap();
        assert!(!dst.join(correction_engine::SPACE_DRIFT_FILE).exists(), "restore replaces — no stale record");
    }

    #[test]
    fn the_stats_ledger_rides_the_backup_and_is_deleted_with_the_rest() {
        use correction_engine::stats_ledger::STATS_FILE;
        let ledger = json!({
            "stats_version": 1,
            "rows": [{"date": "2026-12-01", "device": "abcd1234",
                      "keys": {"i": {"correct": 40, "miss": {"o": 3}}}}]
        });
        let src = temp_dir("stats-src");
        write(&src, MOTOR_MAP_FILE, &motor_json());
        write(&src, STATS_FILE, &ledger);
        let bundle = parse_bundle(&build_bundle(&src, "t", 1).unwrap()).unwrap();
        assert_eq!(bundle.schema_version, PLAIN_SCHEMA_VERSION, "nothing imported: still 3");
        assert_eq!(bundle.data.stats_ledger.as_ref(), Some(&ledger), "backup must carry the ledger");

        // Restore writes it back verbatim and replaces (never merges) what was there.
        let dst = temp_dir("stats-dst");
        write(&dst, STATS_FILE, &json!({"stats_version": 1, "rows": [
            {"date": "2020-01-01", "device": "stale", "keys": {}}]}));
        apply_bundle(&bundle, &dst).unwrap();
        let back: Value = serde_json::from_slice(&std::fs::read(dst.join(STATS_FILE)).unwrap()).unwrap();
        assert_eq!(back, ledger);

        // An older bundle (no ledger) restores with no ledger: a true replace.
        let old = json!({"format": BACKUP_FORMAT, "schema_version": 2, "data": {"motor_map": motor_json()}});
        let b2 = parse_bundle(&serde_json::to_vec(&old).unwrap()).unwrap();
        validate_core(&b2).unwrap();
        apply_bundle(&b2, &dst).unwrap();
        assert!(!dst.join(STATS_FILE).exists(), "no stale ledger after a restore without one");

        // Delete everything removes it (the manifest drives that).
        write(&dst, STATS_FILE, &ledger);
        delete_all_data(&dst).unwrap();
        assert!(!dst.join(STATS_FILE).exists(), "delete-all must remove it");
    }

    /// Older builds drop the "already imported" record, so a backup that carries
    /// one must be a version they refuse — and only that backup.
    #[test]
    fn only_a_backup_holding_imported_counts_is_closed_to_older_builds() {
        let src = temp_dir("imported-src");
        write(&src, MOTOR_MAP_FILE, &motor_json());
        let plain = parse_bundle(&build_bundle(&src, "t", 1).unwrap()).unwrap();
        assert_eq!(plain.schema_version, PLAIN_SCHEMA_VERSION);
        let mut held = motor_json();
        held["folded"] = json!([{"date": "2027-01-13", "device": "pc00", "keys": {}}]);
        write(&src, MOTOR_MAP_FILE, &held);
        let closed = parse_bundle(&build_bundle(&src, "t", 1).unwrap()).unwrap();
        assert_eq!(closed.schema_version, CURRENT_SCHEMA_VERSION);
        assert!(CURRENT_SCHEMA_VERSION > PLAIN_SCHEMA_VERSION);
        // Only a dated copy holds it (the live map was deleted): still closed.
        std::fs::remove_file(src.join(MOTOR_MAP_FILE)).unwrap();
        std::fs::create_dir_all(src.join(SNAPSHOTS_DIR)).unwrap();
        write(&src.join(SNAPSHOTS_DIR), "2027-01-14.json", &held);
        let snap = parse_bundle(&build_bundle(&src, "t", 1).unwrap()).unwrap();
        assert_eq!(snap.schema_version, CURRENT_SCHEMA_VERSION);
    }

    #[test]
    fn the_insight_record_rides_the_backup_and_is_deleted_with_the_rest() {
        use correction_engine::insights_seen::SEEN_FILE;
        let record = json!({"version": 1, "earned": [{"rule_id": "first_read", "first_earned_at": 5}]});
        let src = temp_dir("seen-src");
        write(&src, MOTOR_MAP_FILE, &motor_json());
        write(&src, SEEN_FILE, &record);
        let bundle = parse_bundle(&build_bundle(&src, "t", 1).unwrap()).unwrap();
        assert_eq!(bundle.data.insights_seen.as_ref(), Some(&record));
        let dst = temp_dir("seen-dst");
        apply_bundle(&bundle, &dst).unwrap();
        assert!(dst.join(SEEN_FILE).exists());
        let none = json!({"format": BACKUP_FORMAT, "schema_version": 3, "data": {}});
        apply_bundle(&parse_bundle(&serde_json::to_vec(&none).unwrap()).unwrap(), &dst).unwrap();
        assert!(!dst.join(SEEN_FILE).exists(), "restore replaces");
        write(&dst, SEEN_FILE, &record);
        delete_all_data(&dst).unwrap();
        assert!(!dst.join(SEEN_FILE).exists(), "delete-all must remove it");
    }

    #[test]
    fn learned_lexicon_rides_the_backup_and_is_deleted_with_the_rest() {
        let src = temp_dir("lexsrc");
        write(&src, MOTOR_MAP_FILE, &motor_json());
        write(&src, LEARNED_LEXICON_FILE, &json!({ "version": 1, "words": [] }));
        let bundle = parse_bundle(&build_bundle(&src, "test", 1).unwrap()).unwrap();
        assert!(bundle.data.learned_lexicon.is_some(), "backup must carry the lexicon");

        let dst = temp_dir("lexdst");
        apply_bundle(&bundle, &dst).unwrap();
        assert!(dst.join(LEARNED_LEXICON_FILE).exists(), "restore must write it back");

        delete_all_data(&dst).unwrap();
        assert!(!dst.join(LEARNED_LEXICON_FILE).exists(), "delete-all must remove it");
    }

    #[test]
    fn a_backup_from_before_the_lexicon_was_persisted_still_restores() {
        let old = serde_json::to_vec(&json!({
            "format": BACKUP_FORMAT, "schema_version": CURRENT_SCHEMA_VERSION,
            "data": { "motor_map": motor_json() }
        })).unwrap();
        let bundle = parse_bundle(&old).unwrap();
        assert!(bundle.data.learned_lexicon.is_none());
        let dst = temp_dir("lexold");
        write(&dst, LEARNED_LEXICON_FILE, &json!({ "version": 1, "words": [] }));
        apply_bundle(&bundle, &dst).unwrap();
        assert!(!dst.join(LEARNED_LEXICON_FILE).exists(), "replace, never merge");
    }
}
