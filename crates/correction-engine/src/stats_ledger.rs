//! **Stats ledger** — the durable, per-key, per-day record of how the hands type.
//!
//! The motor map answers "how do you type *now*" and forgets (30-day half-life).
//! This is the other half: a plain tally, one row per `(date, device)`, never
//! decayed, never pruned (Principle #6). Insights, week-over-week trends and the
//! cross-machine merge read it; correction does not.
//!
//! **The contract is `docs/contracts/stats.md`.** It is OS-neutral on purpose: a
//! date, an opaque device id and counts per key. No paths, no app, no word, no
//! hand or finger — nothing a Windows capture couldn't supply. Keys are single
//! characters (the same ones `motor_map.json` already holds), so this adds no new
//! kind of data to the device.
//!
//! **Fed from the motor map's own writes** ([`crate::motor_map::Bump`]), so a
//! ledger count and a map count are the same event by construction. The engine
//! reconciles the two against the capture funnel (Principle #7): see
//! [`StatsLedger::reconciles`].
//!
//! Portable: no OS calls here. The caller supplies the local date and the device id.

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::motor_map::BumpKind;
use crate::persist::{durable_write, freeze, quarantine_corrupt};
use crate::slip_class::MotorEdit;

/// Shape version of `stats_ledger.json` (the `stats_version` field). A file from a
/// newer version is left alone and read as empty — never overwritten.
pub const STATS_VERSION: u32 = 1;

/// File name inside the data directory.
pub const STATS_FILE: &str = "stats_ledger.json";

fn is_zero(n: &u32) -> bool {
    *n == 0
}

/// One intended key, one day, one device. Raw counts (not decayed) that mirror
/// the motor map's own per-key record, so the map can be rebuilt from them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyDay {
    /// Times this key came out right.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub correct: u32,
    /// Times it came out as another key: `miss["o"]` = how often it landed on `o`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub miss: BTreeMap<String, u32>,
    /// Slip shapes on this key (the four single-motor edits).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub adjacent_substitution: u32,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub transposition: u32,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub dropped_letter: u32,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub extra_letter: u32,
}

impl KeyDay {
    /// Add another day's counts in (saturating — a count never wraps).
    pub fn add(&mut self, other: &KeyDay) {
        self.correct = self.correct.saturating_add(other.correct);
        for (k, v) in &other.miss {
            let e = self.miss.entry(k.clone()).or_insert(0);
            *e = e.saturating_add(*v);
        }
        self.adjacent_substitution = self
            .adjacent_substitution
            .saturating_add(other.adjacent_substitution);
        self.transposition = self.transposition.saturating_add(other.transposition);
        self.dropped_letter = self.dropped_letter.saturating_add(other.dropped_letter);
        self.extra_letter = self.extra_letter.saturating_add(other.extra_letter);
    }

    /// Slips where the key landed on another key.
    pub fn missed(&self) -> u64 {
        self.miss.values().map(|v| u64::from(*v)).sum()
    }

    /// Every observation of this key: right plus landed-elsewhere. (Edit shapes
    /// are a description of a slip, not an extra observation.)
    pub fn observed(&self) -> u64 {
        u64::from(self.correct) + self.missed()
    }
}

/// One day on one device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DayRow {
    /// `YYYY-MM-DD`, the local calendar day the typing happened.
    pub date: String,
    /// A random per-install id (never hardware-derived). It keeps two machines'
    /// rows apart so a merge can never double-count one of them.
    pub device: String,
    /// Intended key (one character) → its counts that day.
    pub keys: BTreeMap<String, KeyDay>,
}

/// The file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatsFile {
    pub stats_version: u32,
    /// Sorted by `(date, device)`.
    pub rows: Vec<DayRow>,
}

impl Default for StatsFile {
    fn default() -> Self {
        Self {
            stats_version: STATS_VERSION,
            rows: Vec::new(),
        }
    }
}

/// What this run has recorded, for the funnel reconciliation. Reset with the funnel.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LedgerCounts {
    pub correct: u64,
    pub miss: u64,
    pub edits: u64,
}

#[derive(Debug, Default)]
pub struct StatsLedger {
    pub file: StatsFile,
    dirty: bool,
    pub counts: LedgerCounts,
}

impl StatsLedger {
    pub fn from_file(file: StatsFile) -> Self {
        Self {
            file,
            dirty: false,
            counts: LedgerCounts::default(),
        }
    }

    /// File one write from the motor map under `date` and `device`.
    pub fn record(&mut self, date: &str, device: &str, kind: BumpKind) {
        let idx = match self
            .file
            .rows
            .binary_search_by(|r| (r.date.as_str(), r.device.as_str()).cmp(&(date, device)))
        {
            Ok(i) => i,
            Err(i) => {
                self.file.rows.insert(
                    i,
                    DayRow {
                        date: date.to_string(),
                        device: device.to_string(),
                        keys: BTreeMap::new(),
                    },
                );
                i
            }
        };
        let row = &mut self.file.rows[idx];
        match kind {
            BumpKind::Correct(c) => {
                let k = row.keys.entry(c.to_string()).or_default();
                k.correct = k.correct.saturating_add(1);
                self.counts.correct += 1;
            }
            BumpKind::Miss { intended, typed } => {
                let k = row.keys.entry(intended.to_string()).or_default();
                let m = k.miss.entry(typed.to_string()).or_insert(0);
                *m = m.saturating_add(1);
                self.counts.miss += 1;
            }
            BumpKind::Edit(c, edit) => {
                let k = row.keys.entry(c.to_string()).or_default();
                let slot = match edit {
                    MotorEdit::AdjacentSubstitution => &mut k.adjacent_substitution,
                    MotorEdit::Transposition => &mut k.transposition,
                    MotorEdit::DroppedLetter => &mut k.dropped_letter,
                    MotorEdit::ExtraLetter => &mut k.extra_letter,
                };
                *slot = slot.saturating_add(1);
                self.counts.edits += 1;
            }
        }
        self.dirty = true;
    }

    pub fn has_unsaved(&self) -> bool {
        self.dirty
    }

    pub fn mark_saved(&mut self) {
        self.dirty = false;
    }

    /// Start a new reconciliation run (the funnel resets at the same moment).
    pub fn reset_counts(&mut self) {
        self.counts = LedgerCounts::default();
    }

    /// Principle #7: this run's ledger counts must equal what the capture funnel
    /// says the motor map took in (`kept` = keys right, `slip` = keys landed
    /// elsewhere). A gap means a write reached the map without reaching the ledger.
    pub fn reconciles(&self, funnel_motor_kept: u64, funnel_motor_slip: u64) -> bool {
        self.counts.correct == funnel_motor_kept && self.counts.miss == funnel_motor_slip
    }

    /// Every device's rows for each day summed into one — what a screen shows.
    /// Never changes the stored rows (they stay per device, so nothing overwrites).
    pub fn by_date(&self) -> BTreeMap<String, BTreeMap<String, KeyDay>> {
        sum_by_date(&self.file.rows)
    }

    /// Log line for the funnel dump cadence; a gap is a silent drop.
    pub fn dump(&self, funnel_motor_kept: u64, funnel_motor_slip: u64) {
        tracing::info!(
            "LEDGER_DUMP correct={} miss={} edits={} rows={} funnel_kept={} funnel_slip={}",
            self.counts.correct,
            self.counts.miss,
            self.counts.edits,
            self.file.rows.len(),
            funnel_motor_kept,
            funnel_motor_slip
        );
        if !self.reconciles(funnel_motor_kept, funnel_motor_slip) {
            tracing::warn!(
                "LEDGER_INTEGRITY_BROKEN correct={} miss={} funnel_kept={} funnel_slip={}",
                self.counts.correct,
                self.counts.miss,
                funnel_motor_kept,
                funnel_motor_slip
            );
        }
    }
}

/// Sum rows (any devices) into one record per date.
pub fn sum_by_date(rows: &[DayRow]) -> BTreeMap<String, BTreeMap<String, KeyDay>> {
    let mut out: BTreeMap<String, BTreeMap<String, KeyDay>> = BTreeMap::new();
    for r in rows {
        let day = out.entry(r.date.clone()).or_default();
        for (k, v) in &r.keys {
            day.entry(k.clone()).or_default().add(v);
        }
    }
    out
}

/// Load the saved ledger. A newer version is frozen and left in place; an
/// unreadable file is moved aside. Neither ever overwrites the file.
pub fn load(path: &Path) -> StatsLedger {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) => {
            if e.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!("STATS_LOAD_FAILED {e} — leaving the file alone");
                freeze(path);
            }
            return StatsLedger::default();
        }
    };
    let version = serde_json::from_slice::<serde_json::Value>(&bytes)
        .ok()
        .and_then(|v| v.get("stats_version").and_then(serde_json::Value::as_u64));
    if version.is_some_and(|v| v > u64::from(STATS_VERSION)) {
        tracing::warn!("STATS_NEWER_VERSION — leaving the file alone");
        freeze(path);
        return StatsLedger::default();
    }
    match serde_json::from_slice::<StatsFile>(&bytes) {
        Ok(mut file) => {
            file.rows
                .sort_by(|a, b| (&a.date, &a.device).cmp(&(&b.date, &b.device)));
            StatsLedger::from_file(file)
        }
        Err(e) => {
            quarantine_corrupt(path, e);
            StatsLedger::default()
        }
    }
}

/// Write the ledger if anything changed. Returns whether a write succeeded.
pub fn save(ledger: &mut StatsLedger, path: &Path) -> bool {
    if !ledger.has_unsaved() {
        return false;
    }
    let written = serde_json::to_vec(&ledger.file)
        .map_err(std::io::Error::other)
        .and_then(|bytes| durable_write(path, &bytes));
    match written {
        Ok(()) => {
            ledger.mark_saved();
            true
        }
        Err(e) => {
            tracing::warn!("STATS_SAVE_FAILED ({e}) — will retry");
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::motor_map::MotorMap;
    use crate::Outcome;

    /// A fresh, empty directory unique to this test run (the crate's own convention).
    fn scratch(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("ta_stats_{}_{}", std::process::id(), name));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    const DAY1: &str = "2026-12-01";
    const DAY2: &str = "2026-12-02";

    fn miss(i: char, t: char) -> BumpKind {
        BumpKind::Miss {
            intended: i,
            typed: t,
        }
    }

    #[test]
    fn each_write_is_filed_under_its_day_and_device() {
        let mut l = StatsLedger::default();
        l.record(DAY1, "mac", BumpKind::Correct('i'));
        l.record(DAY1, "mac", BumpKind::Correct('i'));
        l.record(DAY1, "mac", miss('i', 'o'));
        l.record(DAY2, "mac", BumpKind::Correct('i'));
        l.record(DAY1, "pc", BumpKind::Correct('i'));
        assert_eq!(l.file.rows.len(), 3, "(day1,mac) (day1,pc) (day2,mac)");
        let r = &l.file.rows[0];
        assert_eq!((r.date.as_str(), r.device.as_str()), (DAY1, "mac"));
        assert_eq!(r.keys["i"].correct, 2);
        assert_eq!(r.keys["i"].miss["o"], 1);
        assert_eq!(l.counts, LedgerCounts { correct: 4, miss: 1, edits: 0 });
    }

    #[test]
    fn rows_stay_sorted_whatever_order_they_arrive_in() {
        let mut l = StatsLedger::default();
        l.record(DAY2, "b", BumpKind::Correct('a'));
        l.record(DAY1, "z", BumpKind::Correct('a'));
        l.record(DAY1, "a", BumpKind::Correct('a'));
        let order: Vec<_> = l.file.rows.iter().map(|r| (&r.date[..], &r.device[..])).collect();
        assert_eq!(order, vec![(DAY1, "a"), (DAY1, "z"), (DAY2, "b")]);
    }

    /// The same-day rule: two devices' rows are summed for display and both rows
    /// stay stored (nothing is overwritten).
    #[test]
    fn two_devices_the_same_day_sum_on_display_and_stay_separate_in_storage() {
        let mut l = StatsLedger::default();
        for _ in 0..3 {
            l.record(DAY1, "mac", BumpKind::Correct('e'));
        }
        l.record(DAY1, "mac", miss('e', 'r'));
        for _ in 0..5 {
            l.record(DAY1, "pc", BumpKind::Correct('e'));
        }
        l.record(DAY1, "pc", miss('e', 'r'));
        l.record(DAY1, "pc", miss('e', 'w'));
        let shown = l.by_date();
        let e = &shown[DAY1]["e"];
        assert_eq!(e.correct, 8);
        assert_eq!(e.miss["r"], 2);
        assert_eq!(e.miss["w"], 1);
        assert_eq!(l.file.rows.len(), 2, "stored per device, never folded together");
        assert_eq!(l.file.rows[0].keys["e"].correct, 3);
        assert_eq!(l.file.rows[1].keys["e"].correct, 5);
    }

    /// The ledger holds numbers and single keys only — walk the serialized file
    /// and fail on anything else, so a word can never ride in by accident.
    #[test]
    fn the_file_is_numbers_and_single_keys_only() {
        let mut l = StatsLedger::default();
        l.record(DAY1, "abcd1234", BumpKind::Correct('t'));
        l.record(DAY1, "abcd1234", miss('t', 'y'));
        l.record(DAY1, "abcd1234", BumpKind::Edit('t', MotorEdit::Transposition));
        let v = serde_json::to_value(&l.file).unwrap();
        let allowed_row = ["date", "device", "keys"];
        let allowed_key = [
            "correct",
            "miss",
            "adjacent_substitution",
            "transposition",
            "dropped_letter",
            "extra_letter",
        ];
        assert_eq!(v["stats_version"], STATS_VERSION);
        for row in v["rows"].as_array().unwrap() {
            for f in row.as_object().unwrap().keys() {
                assert!(allowed_row.contains(&f.as_str()), "unexpected row field {f}");
            }
            for (key, day) in row["keys"].as_object().unwrap() {
                assert_eq!(key.chars().count(), 1, "a key is one character, got {key:?}");
                for (f, val) in day.as_object().unwrap() {
                    assert!(allowed_key.contains(&f.as_str()), "unexpected key field {f}");
                    if f == "miss" {
                        for (t, n) in val.as_object().unwrap() {
                            assert_eq!(t.chars().count(), 1, "a miss key is one character");
                            assert!(n.is_u64());
                        }
                    } else {
                        assert!(val.is_u64(), "{f} must be a number");
                    }
                }
            }
        }
    }

    #[test]
    fn it_survives_a_save_and_a_load() {
        let path = scratch("save").join(STATS_FILE);
        let mut l = StatsLedger::default();
        l.record(DAY1, "mac", BumpKind::Correct('a'));
        l.record(DAY1, "mac", miss('a', 's'));
        assert!(save(&mut l, &path));
        assert!(!l.has_unsaved());
        assert!(!save(&mut l, &path), "nothing changed, nothing written");
        let back = load(&path);
        assert_eq!(back.file, l.file);
    }

    #[test]
    fn a_newer_version_is_left_untouched_and_read_as_empty() {
        let path = scratch("newer").join(STATS_FILE);
        let newer = format!(
            r#"{{"stats_version":{},"rows":[{{"date":"2030-01-01","device":"x","keys":{{}}}}],"from_the_future":true}}"#,
            STATS_VERSION + 1
        );
        std::fs::write(&path, &newer).unwrap();
        let l = load(&path);
        assert!(l.file.rows.is_empty());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), newer, "never rewritten");
    }

    #[test]
    fn a_corrupt_file_is_moved_aside_not_trusted() {
        let path = scratch("corrupt").join(STATS_FILE);
        std::fs::write(&path, b"{ not json").unwrap();
        let l = load(&path);
        assert!(l.file.rows.is_empty());
        assert!(!path.exists(), "the bad file was quarantined");
    }

    #[test]
    fn reconciliation_catches_a_write_that_skipped_the_ledger() {
        let mut l = StatsLedger::default();
        l.record(DAY1, "m", BumpKind::Correct('a'));
        l.record(DAY1, "m", BumpKind::Correct('b'));
        l.record(DAY1, "m", miss('a', 's'));
        assert!(l.reconciles(2, 1));
        assert!(!l.reconciles(3, 1), "the map took one the ledger never saw");
        assert!(!l.reconciles(2, 2));
        l.reset_counts();
        assert!(l.reconciles(0, 0));
    }

    /// The heart of it: drive the real motor map through kept words, a slip, a
    /// transposition, a dropped and an extra letter, feed the ledger only from the
    /// map's own tap, and the two must agree key for key.
    #[test]
    fn the_ledger_matches_the_motor_map_exactly() {
        let mut map = MotorMap::new();
        map.enable_tap();
        let t = 1_800_000_000_000u64;
        map.observe_outcome(Outcome::Kept, "the", None, t);
        map.observe_outcome(Outcome::Kept, "word", None, t);
        map.observe_outcome(Outcome::CorrectedToOther, "wprd", Some("word"), t); // adjacent sub
        map.observe_outcome(Outcome::CorrectedToOther, "teh", Some("the"), t); // transposition
        map.observe_outcome(Outcome::CorrectedToOther, "wod", Some("word"), t); // dropped
        map.observe_outcome(Outcome::CorrectedToOther, "worrd", Some("word"), t); // extra
        map.observe_outcome(Outcome::Kept, "word", None, t);

        let mut l = StatsLedger::default();
        for b in map.drain_tap() {
            l.record(DAY1, "mac", b.kind);
        }
        assert!(map.drain_tap().is_empty(), "drain takes everything once");

        let shown = &l.by_date()[DAY1];
        let m = serde_json::to_value(&map).unwrap();
        let dists = m["dists"].as_object().expect("map keeps per-key distributions");
        assert_eq!(dists.len(), shown.len(), "same set of keys");
        for (key, d) in dists {
            let s = &shown[key];
            assert_eq!(d["correct_count"].as_f64().unwrap(), f64::from(s.correct), "{key} correct");
            let inc: BTreeMap<String, u32> = d["incorrect"]
                .as_object()
                .unwrap()
                .iter()
                .map(|(k, v)| (k.clone(), v.as_f64().unwrap() as u32))
                .collect();
            assert_eq!(inc, s.miss, "{key} landed-elsewhere");
            let e = |n: &str| d["by_edit"].get(n).and_then(|v| v.as_f64()).unwrap_or(0.0) as u32;
            assert_eq!(e("adjacent_substitution"), s.adjacent_substitution, "{key} adj");
            assert_eq!(e("transposition"), s.transposition, "{key} transp");
            assert_eq!(e("dropped_letter"), s.dropped_letter, "{key} dropped");
            assert_eq!(e("extra_letter"), s.extra_letter, "{key} extra");
        }
    }

    /// A map with the tap off must behave exactly as before and record nothing.
    #[test]
    fn the_tap_is_off_unless_asked_for() {
        let mut map = MotorMap::new();
        map.observe_outcome(Outcome::Kept, "the", None, 1);
        assert!(map.drain_tap().is_empty());
    }
}
