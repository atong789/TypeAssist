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

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::motor_map::{BumpKind, MotorMap};
use crate::persist::{durable_write, freeze, quarantine_corrupt};
use crate::slip_class::MotorEdit;

/// Shape version of `stats_ledger.json` (the `stats_version` field). A file from a
/// newer version is left alone and read as empty — never overwritten.
pub const STATS_VERSION: u32 = 2;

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

    /// Take the larger of each counter. The merge rule: a day's counts on one
    /// device only grow, so the larger is the later copy. Idempotent,
    /// order-independent, never lowers a count and never double-counts.
    pub fn raise(&mut self, other: &KeyDay) {
        self.correct = self.correct.max(other.correct);
        for (k, v) in &other.miss {
            let e = self.miss.entry(k.clone()).or_insert(0);
            *e = (*e).max(*v);
        }
        self.adjacent_substitution = self.adjacent_substitution.max(other.adjacent_substitution);
        self.transposition = self.transposition.max(other.transposition);
        self.dropped_letter = self.dropped_letter.max(other.dropped_letter);
        self.extra_letter = self.extra_letter.max(other.extra_letter);
    }

    /// What `self` has that `have` doesn't, counter by counter.
    pub fn beyond(&self, have: &KeyDay) -> KeyDay {
        let mut miss = BTreeMap::new();
        for (k, v) in &self.miss {
            let n = v.saturating_sub(have.miss.get(k).copied().unwrap_or(0));
            if n > 0 {
                miss.insert(k.clone(), n);
            }
        }
        KeyDay {
            correct: self.correct.saturating_sub(have.correct),
            miss,
            adjacent_substitution: self
                .adjacent_substitution
                .saturating_sub(have.adjacent_substitution),
            transposition: self.transposition.saturating_sub(have.transposition),
            dropped_letter: self.dropped_letter.saturating_sub(have.dropped_letter),
            extra_letter: self.extra_letter.saturating_sub(have.extra_letter),
        }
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

/// A key string as its one character, or `None` if it isn't exactly one.
pub fn single_char(s: &str) -> Option<char> {
    let mut it = s.chars();
    match (it.next(), it.next()) {
        (Some(c), None) if !c.is_control() => Some(c),
        _ => None,
    }
}

/// One device's word totals for a day (added in `stats_version` 2). Numbers
/// only. `coord + precis == slips`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DayTotals {
    pub words: u64,
    pub slips: u64,
    pub coord: u64,
    pub precis: u64,
}

impl DayTotals {
    /// Take the larger of each count (a day's totals only grow on one device),
    /// keeping `slips` the sum of its two parts.
    pub fn raise(&mut self, other: &DayTotals) {
        self.words = self.words.max(other.words);
        self.coord = self.coord.max(other.coord);
        self.precis = self.precis.max(other.precis);
        self.slips = self.coord.saturating_add(self.precis);
    }

    /// Sum two devices' totals for display.
    pub fn add(&mut self, other: &DayTotals) {
        self.words = self.words.saturating_add(other.words);
        self.slips = self.slips.saturating_add(other.slips);
        self.coord = self.coord.saturating_add(other.coord);
        self.precis = self.precis.saturating_add(other.precis);
    }
}

/// Observations moved by a fold, for the import reconciliation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FoldCounts {
    pub correct: u64,
    pub miss: u64,
    pub edits: u64,
}

impl FoldCounts {
    pub fn count(&mut self, k: &KeyDay) {
        self.correct += u64::from(k.correct);
        self.miss += k.missed();
        self.edits += u64::from(k.adjacent_substitution)
            + u64::from(k.transposition)
            + u64::from(k.dropped_letter)
            + u64::from(k.extra_letter);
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
    #[serde(default)]
    pub keys: BTreeMap<String, KeyDay>,
    /// That device's word totals for the day. Absent = not recorded (a
    /// `stats_version` 1 row) — never zero.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub totals: Option<DayTotals>,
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

#[derive(Debug, Clone, Default)]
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

    fn row_mut(&mut self, date: &str, device: &str) -> &mut DayRow {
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
                        totals: None,
                    },
                );
                i
            }
        };
        &mut self.file.rows[idx]
    }

    pub fn row(&self, date: &str, device: &str) -> Option<&DayRow> {
        self.file
            .rows
            .iter()
            .find(|r| r.date == date && r.device == device)
    }

    /// Record this device's word totals for a day. A day with no words makes no
    /// row; unchanged totals don't mark the ledger unsaved.
    pub fn set_totals(&mut self, date: &str, device: &str, totals: DayTotals) {
        if totals.words == 0 {
            return;
        }
        let mut new = self.row(date, device).and_then(|r| r.totals).unwrap_or_default();
        new.raise(&totals);
        if self.row(date, device).and_then(|r| r.totals) != Some(new) {
            self.row_mut(date, device).totals = Some(new);
            self.dirty = true;
        }
    }

    /// Give this device's rows that predate word totals (`stats_version` 1) the
    /// totals recorded for those days. Never creates a row.
    pub fn backfill_totals(&mut self, device: &str, days: &[(String, DayTotals)]) {
        for (date, t) in days {
            if self.row(date, device).is_some() {
                self.set_totals(date, device, *t);
            }
        }
    }

    /// Every device's word totals summed per date (dates with none are absent).
    pub fn totals_by_date(&self) -> BTreeMap<String, DayTotals> {
        let mut out: BTreeMap<String, DayTotals> = BTreeMap::new();
        for r in &self.file.rows {
            if let Some(t) = &r.totals {
                out.entry(r.date.clone()).or_default().add(t);
            }
        }
        out
    }

    /// File one write from the motor map under `date` and `device`.
    pub fn record(&mut self, date: &str, device: &str, kind: BumpKind) {
        let row = self.row_mut(date, device);
        let mut counted = LedgerCounts::default();
        match kind {
            BumpKind::Correct(c) => {
                let k = row.keys.entry(c.to_string()).or_default();
                k.correct = k.correct.saturating_add(1);
                counted.correct = 1;
            }
            BumpKind::Miss { intended, typed } => {
                let k = row.keys.entry(intended.to_string()).or_default();
                let m = k.miss.entry(typed.to_string()).or_insert(0);
                *m = m.saturating_add(1);
                counted.miss = 1;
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
                counted.edits = 1;
            }
        }
        self.counts.correct += counted.correct;
        self.counts.miss += counted.miss;
        self.counts.edits += counted.edits;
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

// ---- Merge and import ----------------------------------------------------

/// What a merge did, row by row. `read == added + raised + unchanged`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MergeReport {
    pub read: usize,
    pub added: usize,
    pub raised: usize,
    pub unchanged: usize,
}

/// Union by `(date, device)`; the same row twice takes the larger of each
/// counter. Pure. `merge(a, a) == a`; order doesn't matter.
pub fn merge_rows(local: &[DayRow], incoming: &[DayRow]) -> (Vec<DayRow>, MergeReport) {
    let mut by: BTreeMap<(String, String), DayRow> = BTreeMap::new();
    let mut report = MergeReport::default();
    for r in local {
        raise_row(&mut by, r);
    }
    for r in incoming {
        report.read += 1;
        let key = (r.date.clone(), r.device.clone());
        let before = by.get(&key).cloned();
        raise_row(&mut by, r);
        match before {
            None => report.added += 1,
            Some(b) if by.get(&key) == Some(&b) => report.unchanged += 1,
            Some(_) => report.raised += 1,
        }
    }
    (by.into_values().collect(), report)
}

fn raise_row(by: &mut BTreeMap<(String, String), DayRow>, r: &DayRow) {
    let row = by
        .entry((r.date.clone(), r.device.clone()))
        .or_insert_with(|| DayRow {
            date: r.date.clone(),
            device: r.device.clone(),
            keys: BTreeMap::new(),
            totals: None,
        });
    for (k, v) in &r.keys {
        row.keys.entry(k.clone()).or_default().raise(v);
    }
    if let Some(t) = &r.totals {
        row.totals.get_or_insert_with(DayTotals::default).raise(t);
    }
}

fn valid_date(d: &str) -> bool {
    let b = d.as_bytes();
    b.len() == 10
        && b.iter().enumerate().all(|(i, c)| {
            if i == 4 || i == 7 {
                *c == b'-'
            } else {
                c.is_ascii_digit()
            }
        })
        && matches!(d[5..7].parse::<u32>(), Ok(1..=12))
        && matches!(d[8..10].parse::<u32>(), Ok(1..=31))
}

/// Parse a ledger arriving from elsewhere. The **whole** file is checked before
/// anything is accepted: a newer version, a malformed date or id, or anything but
/// single-character keys refuses all of it.
pub fn parse_incoming(value: serde_json::Value) -> Result<StatsFile, String> {
    let version = value
        .get("stats_version")
        .and_then(serde_json::Value::as_u64)
        .ok_or("not a stats ledger (no stats_version)")?;
    if version == 0 || version > u64::from(STATS_VERSION) {
        return Err(format!("stats ledger version {version} is not supported"));
    }
    let file: StatsFile =
        serde_json::from_value(value).map_err(|e| format!("unreadable stats ledger: {e}"))?;
    for r in &file.rows {
        if !valid_date(&r.date) {
            return Err("a row has a malformed date".into());
        }
        let id_ok = !r.device.is_empty()
            && r.device.len() <= 64
            && r.device.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
        if !id_ok {
            return Err("a row has a malformed device id".into());
        }
        for (k, v) in &r.keys {
            if single_char(k).is_none() || v.miss.keys().any(|m| single_char(m).is_none()) {
                return Err("a key is not a single character".into());
            }
        }
        if r.totals.is_some_and(|t| t.coord.checked_add(t.precis) != Some(t.slips)) {
            return Err("a row's slip totals don't add up".into());
        }
    }
    Ok(file)
}

/// What an import did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ImportReport {
    pub merge: MergeReport,
    /// What the fold actually added to the motor map.
    pub folded: FoldCounts,
    /// What the rows say should have been added (computed independently).
    pub expected: FoldCounts,
    /// This device's own rows that the file had more of: merged into the ledger,
    /// never folded (that typing is already this map's).
    pub own_rows_ahead: usize,
}

impl ImportReport {
    pub fn reconciles(&self) -> bool {
        self.merge.read == self.merge.added + self.merge.raised + self.merge.unchanged
            && self.folded == self.expected
    }
}

/// Merge `incoming` into `ledger` and fold the other devices' **new** counts into
/// `map`. The map is never replaced. `day_instant` turns a date into the moment its
/// typing is taken to have happened (local noon); if any incoming date has none,
/// nothing is changed. Save the map **before** the ledger: the map carries its own
/// record of what it folded, so a crash between the two cannot double-count.
pub fn import(
    ledger: &mut StatsLedger,
    map: &mut MotorMap,
    incoming: &StatsFile,
    own_device: &str,
    day_instant: impl Fn(&str) -> Option<u64>,
    now: u64,
) -> Result<ImportReport, String> {
    let instants = incoming
        .rows
        .iter()
        .map(|r| day_instant(&r.date).ok_or_else(|| "a row has an impossible date".to_string()))
        .collect::<Result<Vec<_>, _>>()?;
    let (merged, merge) = merge_rows(&ledger.file.rows, &incoming.rows);
    let mut report = ImportReport {
        merge,
        ..ImportReport::default()
    };
    let mut done: BTreeSet<(&str, &str)> = BTreeSet::new();
    for (theirs, at) in incoming.rows.iter().zip(instants) {
        let (date, device) = (theirs.date.as_str(), theirs.device.as_str());
        if !done.insert((date, device)) {
            continue;
        }
        let Some(row) = merged.iter().find(|r| r.date == date && r.device == device) else {
            continue;
        };
        let local = ledger.row(date, device);
        if device == own_device {
            if local.map(|l| &l.keys) != Some(&row.keys) {
                report.own_rows_ahead += 1;
            }
            continue;
        }
        let held = map.folded_keys(date, device);
        for (k, v) in &row.keys {
            let mut have = held.and_then(|h| h.get(k)).cloned().unwrap_or_default();
            if let Some(l) = local.and_then(|l| l.keys.get(k)) {
                have.raise(l);
            }
            report.expected.count(&v.beyond(&have));
        }
        let added = map.fold_row(date, device, &row.keys, local.map(|l| &l.keys), at, now);
        report.folded.correct += added.correct;
        report.folded.miss += added.miss;
        report.folded.edits += added.edits;
    }
    if merged != ledger.file.rows {
        ledger.file.rows = merged;
        ledger.dirty = true;
    }
    Ok(report)
}

/// A motor map built from nothing but ledger rows. **Not** a replacement for a
/// live map (a real map holds history from before the ledger); it states what the
/// fold's arithmetic amounts to, and the tests hold it against a live-decayed map.
pub fn rebuild_map(rows: &[DayRow], day_instant: impl Fn(&str) -> Option<u64>) -> MotorMap {
    let mut map = MotorMap::new();
    for r in rows {
        let Some(at) = day_instant(&r.date) else { continue };
        for (k, v) in &r.keys {
            if let Some(c) = single_char(k) {
                map.add_aged(c, v, at);
            }
        }
    }
    map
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
            file.stats_version = STATS_VERSION;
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
        l.set_totals(DAY1, "abcd1234", totals(12, 1, 2));
        let v = serde_json::to_value(&l.file).unwrap();
        let allowed_row = ["date", "device", "keys", "totals"];
        let allowed_key = [
            "correct",
            "miss",
            "adjacent_substitution",
            "transposition",
            "dropped_letter",
            "extra_letter",
        ];
        assert_eq!(v["stats_version"], STATS_VERSION);
        for (f, n) in v["rows"][0]["totals"].as_object().unwrap() {
            assert!(["words", "slips", "coord", "precis"].contains(&f.as_str()));
            assert!(n.is_u64(), "{f} must be a number");
        }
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

    fn totals(words: u64, coord: u64, precis: u64) -> DayTotals {
        DayTotals { words, slips: coord + precis, coord, precis }
    }

    fn sample(device: &str, n: u32, day: &str) -> StatsLedger {
        let mut l = StatsLedger::default();
        for _ in 0..n {
            l.record(day, device, BumpKind::Correct('e'));
        }
        l.record(day, device, miss('e', 'r'));
        l.record(day, device, BumpKind::Edit('e', MotorEdit::AdjacentSubstitution));
        l.set_totals(day, device, totals(u64::from(n), 1, 2));
        l
    }

    #[test]
    fn merging_a_with_itself_is_a() {
        let a = sample("mac0", 7, DAY1).file.rows;
        let (m, r) = merge_rows(&a, &a);
        assert_eq!(m, a);
        assert_eq!((r.read, r.added, r.raised, r.unchanged), (1, 0, 0, 1));
    }

    #[test]
    fn applying_device_b_twice_equals_once_and_order_does_not_matter() {
        let mut a = sample("mac0", 7, DAY1).file.rows;
        a.extend(sample("mac0", 2, DAY2).file.rows);
        let b = sample("pc00", 4, DAY1).file.rows;
        let once = merge_rows(&a, &b).0;
        let twice = merge_rows(&once, &b).0;
        assert_eq!(once, twice);
        assert_eq!(merge_rows(&b, &a).0, once);
        // A later copy of one device's day replaces the earlier one, never adds.
        let b_later = sample("pc00", 9, DAY1).file.rows;
        let (m, r) = merge_rows(&once, &b_later);
        let pc = m.iter().find(|r| r.device == "pc00").unwrap();
        assert_eq!(pc.keys["e"].correct, 9);
        assert_eq!(r.raised, 1);
        // An older copy arriving afterwards lowers nothing.
        assert_eq!(merge_rows(&m, &b).0, m);
    }

    #[test]
    fn a_two_device_same_day_merge_keeps_both_rows_and_sums_them_on_display() {
        let a = sample("mac0", 7, DAY1);
        let b = sample("pc00", 4, DAY1);
        let merged = StatsLedger::from_file(StatsFile {
            stats_version: STATS_VERSION,
            rows: merge_rows(&a.file.rows, &b.file.rows).0,
        });
        assert_eq!(merged.file.rows.len(), 2);
        assert_eq!(merged.by_date()[DAY1]["e"].correct, 11);
        assert_eq!(merged.by_date()[DAY1]["e"].miss["r"], 2);
        assert_eq!(merged.totals_by_date()[DAY1], totals(11, 2, 4));
    }

    /// The validator itself refuses, whole file, for each kind of bad row — not
    /// relying on any later guard to notice.
    #[test]
    fn the_validator_refuses_the_whole_file_for_any_bad_row() {
        let good = serde_json::json!({"date": "2027-01-13", "device": "pc00", "keys": {"e": {"correct": 1}}});
        let file = |second: serde_json::Value| serde_json::json!({"stats_version": 2, "rows": [good, second]});
        assert!(parse_incoming(file(good.clone())).is_ok());
        for (what, bad) in [
            ("a word as a key", serde_json::json!({"date": "2027-01-13", "device": "pc01", "keys": {"hello": {"correct": 1}}})),
            ("a word as a miss", serde_json::json!({"date": "2027-01-13", "device": "pc01", "keys": {"a": {"miss": {"hello": 1}}}})),
            ("a bad date", serde_json::json!({"date": "yesterday", "device": "pc01", "keys": {}})),
            ("a path as a device", serde_json::json!({"date": "2027-01-13", "device": "../x", "keys": {}})),
            ("totals that don't add up", serde_json::json!({"date": "2027-01-13", "device": "pc01", "keys": {},
                "totals": {"words": 9, "slips": 5, "coord": 1, "precis": 1}})),
        ] {
            assert!(parse_incoming(file(bad)).is_err(), "{what}");
        }
        assert!(parse_incoming(serde_json::json!({"stats_version": 3, "rows": []})).is_err(), "newer");
    }

    #[test]
    fn forked_totals_still_add_up() {
        let mut t = totals(10, 3, 0);
        t.raise(&totals(12, 0, 3));
        assert_eq!(t, totals(12, 3, 3));
        assert_eq!(t.slips, t.coord + t.precis);
    }

    #[test]
    fn a_version_1_file_loads_and_is_saved_as_version_2() {
        let path = scratch("v1").join(STATS_FILE);
        std::fs::write(&path, r#"{"stats_version":1,"rows":[{"date":"2026-12-03","device":"mac0","keys":{"a":{"correct":3}}}]}"#).unwrap();
        let mut l = load(&path);
        assert_eq!(l.file.rows[0].totals, None, "unrecorded, never zero");
        l.record(DAY1, "mac0", BumpKind::Correct('a'));
        assert!(save(&mut l, &path));
        let v: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(v["stats_version"], 2);
    }

    /// An import must never look like this device's own typing: nothing reaches
    /// the tap, the run counts don't move, and the ledger gains only their rows.
    #[test]
    fn a_fold_never_feeds_the_local_ledger() {
        let mut map = MotorMap::new();
        map.enable_tap();
        let mut local = sample("mac0", 3, DAY1);
        let counts = local.counts;
        let theirs = sample("pc00", 5, DAY1).file;
        let r = import(&mut local, &mut map, &theirs, "mac0", |_| Some(1_000), 2_000).unwrap();
        assert!(r.reconciles());
        assert_eq!((r.folded.correct, r.folded.miss, r.folded.edits), (5, 1, 1));
        assert!(map.drain_tap().is_empty(), "folded counts must not be tapped");
        assert_eq!(local.counts, counts);
        assert_eq!(local.row(DAY1, "mac0"), sample("mac0", 3, DAY1).row(DAY1, "mac0"));
    }

    #[test]
    fn importing_twice_folds_once_and_a_later_file_folds_only_the_difference() {
        let mut map = MotorMap::new();
        let mut local = StatsLedger::default();
        let at = |_: &str| Some(1_000u64);
        let b = sample("pc00", 5, DAY1).file;
        import(&mut local, &mut map, &b, "mac0", at, 2_000).unwrap();
        let after = serde_json::to_value(&map).unwrap();
        let again = import(&mut local, &mut map, &b, "mac0", at, 2_000).unwrap();
        assert_eq!(again.folded, FoldCounts::default());
        assert_eq!(serde_json::to_value(&map).unwrap(), after);
        // Even if the ledger forgot them, the map's own record holds.
        let mut forgot = StatsLedger::default();
        let r = import(&mut forgot, &mut map, &b, "mac0", at, 2_000).unwrap();
        assert_eq!(r.folded, FoldCounts::default());
        let later = import(&mut local, &mut map, &sample("pc00", 8, DAY1).file, "mac0", at, 2_000).unwrap();
        assert_eq!((later.folded.correct, later.folded.miss), (3, 0));
    }

    #[test]
    fn this_devices_own_rows_are_merged_but_never_folded() {
        let mut map = MotorMap::new();
        let mut local = sample("mac0", 3, DAY1);
        let r = import(&mut local, &mut map, &sample("mac0", 6, DAY1).file, "mac0", |_| Some(1), 2).unwrap();
        assert_eq!(r.own_rows_ahead, 1);
        assert_eq!(r.folded, FoldCounts::default());
        assert!(map.is_empty());
        assert_eq!(local.row(DAY1, "mac0").unwrap().keys["e"].correct, 6);
    }

    #[test]
    fn an_impossible_date_changes_nothing() {
        let mut map = MotorMap::new();
        let mut local = StatsLedger::default();
        let mut file = sample("pc00", 5, DAY1).file;
        file.rows.extend(sample("pc00", 5, DAY2).file.rows);
        let only_day1 = |d: &str| (d == DAY1).then_some(1u64);
        assert!(import(&mut local, &mut map, &file, "mac0", only_day1, 2).is_err());
        assert!(map.is_empty() && local.file.rows.is_empty());
    }

    // ---- Rebuild / fold against a live-decayed map -------------------------

    const MS_DAY: u64 = 86_400_000;
    const MS_HOUR: u64 = 3_600_000;
    const BASE: u64 = 20_800 * MS_DAY; // a midnight
    const DAYS: u64 = 60;

    /// Bounds on the relative error of any decayed counter. Derived from the
    /// 30-day half-life and how far a day's single replay instant can sit from
    /// the real keystroke — not tuned to what the test happens to measure.
    const SAME_INSTANT: f64 = 0.0001; // f32 rounding only
    const SAME_ZONE: f64 = 0.0117; // <= 12 h out: 2^(0.5/30) - 1 = 1.162 %
    const ZONE_UNKNOWN: f64 = 0.026; // <= 26 h out: 2^((26/24)/30) - 1 = 2.535 %

    #[derive(Clone, Copy)]
    enum Hours {
        Noon,
        Spread,
        Start,
        End,
    }

    fn day_name(d: u64) -> String {
        format!("d{d:03}")
    }

    fn noon_of(name: &str) -> Option<u64> {
        name[1..].parse::<u64>().ok().map(|d| BASE + d * MS_DAY + 12 * MS_HOUR)
    }

    /// One device's typing: (time, kept-or-corrected) in time order.
    fn stream(hours: Hours, seed: u64) -> Vec<(u64, &'static str, Option<&'static str>)> {
        const WORDS: [(&str, Option<&str>); 11] = [
            ("brown", None),
            ("jumps", None),
            ("lazy", None),
            ("figs", None),
            ("the", None),
            ("word", None),
            ("quick", None),
            ("wprd", Some("word")),
            ("teh", Some("the")),
            ("wod", Some("word")),
            ("worrd", Some("word")),
        ];
        let mut x = seed;
        let mut rnd = move |n: u64| {
            x = x.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (x >> 33) % n
        };
        let mut out = Vec::new();
        for d in 0..DAYS {
            let mut times: Vec<u64> = (0..10 + rnd(60))
                .map(|_| match hours {
                    Hours::Noon => 12 * MS_HOUR,
                    Hours::Spread => rnd(MS_DAY),
                    Hours::Start => 0,
                    Hours::End => MS_DAY - 1,
                })
                .collect();
            times.sort_unstable();
            for t in times {
                let (a, b) = WORDS[rnd(WORDS.len() as u64) as usize];
                out.push((BASE + d * MS_DAY + t, a, b));
            }
        }
        out
    }

    /// Type a stream into a live map, filing its ledger from the tap.
    fn typed(events: &[(u64, &str, Option<&str>)], device: &str) -> (MotorMap, StatsLedger) {
        let mut map = MotorMap::new();
        map.enable_tap();
        let mut l = StatsLedger::default();
        for &(t, a, b) in events {
            let o = if b.is_some() { Outcome::CorrectedToOther } else { Outcome::Kept };
            map.observe_outcome(o, a, b, t);
            for bump in map.drain_tap() {
                l.record(&day_name((bump.at - BASE) / MS_DAY), device, bump.kind);
            }
        }
        (map, l)
    }

    /// Every counter of a map, decayed to `at`.
    fn decayed(map: &MotorMap, at: u64) -> BTreeMap<String, f64> {
        let v = serde_json::to_value(map).unwrap();
        let mut out = BTreeMap::new();
        for (k, d) in v["dists"].as_object().unwrap() {
            let age = at as f64 - d["last_update"].as_u64().unwrap() as f64;
            let f = 0.5f64.powf(age / f64::from(crate::motor_map::HALF_LIFE_MS));
            let mut put = |name: String, n: f64| {
                if n > 0.0 {
                    out.insert(format!("{k}.{name}"), n * f);
                }
            };
            put("correct".into(), d["correct_count"].as_f64().unwrap());
            for (t, n) in d["incorrect"].as_object().unwrap() {
                put(format!("miss.{t}"), n.as_f64().unwrap());
            }
            if let Some(e) = d.get("by_edit").and_then(|e| e.as_object()) {
                for (shape, n) in e {
                    put(shape.clone(), n.as_f64().unwrap());
                }
            }
        }
        out
    }

    /// Largest relative error across every counter; the two must hold the same ones.
    fn worst(live: &MotorMap, other: &MotorMap) -> f64 {
        let at = BASE + (DAYS + 2) * MS_DAY;
        let (a, b) = (decayed(live, at), decayed(other, at));
        assert_eq!(a.keys().collect::<Vec<_>>(), b.keys().collect::<Vec<_>>(), "same counters");
        assert!(a.len() > 20, "a meaningful comparison");
        a.iter().map(|(k, v)| ((b[k] - v) / v).abs()).fold(0.0, f64::max)
    }

    fn rebuild_error(hours: Hours, shift_hours: i64) -> f64 {
        let (live, ledger) = typed(&stream(hours, 7), "mac0");
        let rebuilt = rebuild_map(&ledger.file.rows, |d| {
            noon_of(d).map(|t| (t as i64 + shift_hours * MS_HOUR as i64) as u64)
        });
        worst(&live, &rebuilt)
    }

    #[test]
    fn rebuild_matches_a_live_map_when_the_instants_agree() {
        let e = rebuild_error(Hours::Noon, 0);
        println!("REBUILD same instant: {:.4} %", e * 100.0);
        assert!(e <= SAME_INSTANT, "{e}");
    }

    #[test]
    fn rebuild_from_dates_alone_stays_inside_the_same_zone_bound() {
        for (name, h) in [("spread", Hours::Spread), ("all at 00:00", Hours::Start), ("all at 24:00", Hours::End)] {
            let e = rebuild_error(h, 0);
            println!("REBUILD same zone, {name}: {:.3} %", e * 100.0);
            assert!(e <= SAME_ZONE, "{name}: {e}");
        }
    }

    #[test]
    fn rebuild_with_an_unknown_time_zone_stays_inside_its_bound() {
        for shift in [14, -14] {
            for (name, h) in [("spread", Hours::Spread), ("all at 00:00", Hours::Start), ("all at 24:00", Hours::End)] {
                let e = rebuild_error(h, shift);
                println!("REBUILD zone {shift:+} h, {name}: {:.3} %", e * 100.0);
                assert!(e <= ZONE_UNKNOWN, "{name} {shift}: {e}");
            }
        }
    }

    /// The real use: device A folds in device B. Compare with one map that saw
    /// both devices' typing live, in time order.
    #[test]
    fn folding_a_second_device_matches_one_live_map_that_saw_both() {
        for (name, h) in [("spread", Hours::Spread), ("all at 00:00", Hours::Start), ("all at 24:00", Hours::End)] {
            let (a_events, b_events) = (stream(h, 7), stream(h, 99));
            let mut both: Vec<_> = a_events.iter().chain(&b_events).copied().collect();
            both.sort_by_key(|e| e.0);
            let (one_map, _) = typed(&both, "one");
            let (mut a_map, mut a_ledger) = typed(&a_events, "mac0");
            let (_, b_ledger) = typed(&b_events, "pc00");
            let now = BASE + (DAYS + 1) * MS_DAY;
            let r = import(&mut a_ledger, &mut a_map, &b_ledger.file, "mac0", noon_of, now).unwrap();
            assert!(r.reconciles());
            let e = worst(&one_map, &a_map);
            println!("FOLD second device, {name}: {:.3} %", e * 100.0);
            assert!(e <= SAME_ZONE, "{name}: {e}");
        }
    }
}
