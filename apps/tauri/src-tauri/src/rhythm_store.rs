//! `typing_rhythm.json` — the on-disk side of [`behavioural_model::rhythm`].
//! The engine task is the sole writer.

use std::path::Path;

use behavioural_model::motor_baseline::MotorBaseline;
use behavioural_model::rhythm::{Rhythm, RhythmFile, RHYTHM_VERSION};
use correction_engine::persist::{durable_write, freeze, quarantine_corrupt};
use correction_engine::Lexicon;

pub const RHYTHM_FILE: &str = "typing_rhythm.json";

/// How common a word is, as a coarse bucket. The word itself goes no further.
pub fn commonness(lexicon: &Lexicon, word: &str) -> &'static str {
    if !lexicon.is_known(word) {
        return "unlisted";
    }
    match lexicon.frequency(word) {
        f if f >= 100_000_000 => "very_common",
        f if f >= 10_000_000 => "common",
        f if f >= 1_000_000 => "uncommon",
        _ => "rare",
    }
}

/// Load the saved rhythm. A newer version is frozen and left in place; an
/// unreadable file is moved aside.
pub fn load(path: &Path) -> Rhythm {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) => {
            if e.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!("RHYTHM_LOAD_FAILED {e} — leaving the file alone");
                freeze(path);
            }
            return Rhythm::default();
        }
    };
    let version = serde_json::from_slice::<serde_json::Value>(&bytes)
        .ok()
        .and_then(|v| v.get("version").and_then(serde_json::Value::as_u64));
    if version.is_some_and(|v| v > u64::from(RHYTHM_VERSION)) {
        tracing::warn!("RHYTHM_NEWER_VERSION — leaving the file alone");
        freeze(path);
        return Rhythm::default();
    }
    match serde_json::from_slice::<RhythmFile>(&bytes) {
        Ok(file) => Rhythm::from_file(file),
        Err(e) => {
            quarantine_corrupt(path, e);
            Rhythm::default()
        }
    }
}

/// Write the rhythm and the running baseline, if anything changed.
/// Returns whether a write succeeded.
pub fn save(rhythm: &mut Rhythm, baseline: &MotorBaseline, path: &Path) -> bool {
    if !rhythm.has_unsaved() {
        return false;
    }
    rhythm.file.baseline = baseline.export();
    let written = serde_json::to_vec(&rhythm.file)
        .map_err(std::io::Error::other)
        .and_then(|bytes| durable_write(path, &bytes));
    match written {
        Ok(()) => {
            rhythm.mark_saved();
            true
        }
        Err(e) => {
            tracing::warn!("RHYTHM_SAVE_FAILED ({e}) — will retry");
            false
        }
    }
}

/// Counters for the funnel dump; a gap is a silent drop.
pub fn dump(rhythm: &Rhythm) {
    tracing::info!("RHYTHM_DUMP {:?}", rhythm.counts);
    if !rhythm.counts.reconciles() {
        tracing::warn!("RHYTHM_INTEGRITY_BROKEN {:?}", rhythm.counts);
    }
}
