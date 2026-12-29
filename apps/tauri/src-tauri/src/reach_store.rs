//! **Shadow-reach record (PR 2 of 4)** — the on-disk row and the reconciliation
//! counters for the observe-only "wider reach" capture. Nothing here is wired to
//! the engine yet (PR 3) and nothing in it can show a bubble or change typing.
//!
//! `reach_events.jsonl`, one JSON object per line. **Numbers and single keys
//! only — never a word**: no typed text, no target, no suggested word, no app,
//! no timestamp finer than the day. (`correction_engine::reach::Top::word` is
//! memory-only; [`RowTop`] has no field that could carry it, and a test fails if
//! a word-shaped field is ever added.)
//!
//! * Written in release builds (it is the tester data), **not decayed or
//!   pruned** — it is a record, like the stats ledger. A size guard
//!   ([`MAX_BYTES`]) refuses further rows **loudly** (counted as `write_failed`,
//!   which makes the dump say `SHADOWREACH_INTEGRITY_BROKEN`); it never trims.
//! * Not in backups, by decision for now. Listed in `data_manifest` (Delete
//!   everything erases it; the Privacy page reads it from there).
//! * A file written by a newer row version is never appended to.
//! * The engine task is the sole writer.
//!
//! **Principle #7.** Every stage is counted and the identities reconcile at the
//! dump cadence ([`ReachStore::dump`]):
//! `eligible = ran + skipped`; `ran = produced + in_flight`;
//! `produced = joined + expired + pending`;
//! `joined + expired = written + write_failed + filtered`.
//! A gap, or any failed write, logs `SHADOWREACH_INTEGRITY_BROKEN`.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

use correction_engine::reach::{GateBits, Top, TwoDrift};
use serde::{Deserialize, Serialize};

pub const REACH_FILE: &str = "reach_events.jsonl";
/// Row layout version. Bump only when a field's meaning changes.
pub const ROW_VERSION: u32 = 1;
/// Refuse further rows past this size (≈ 40k rows). Loud, never a silent trim.
pub const MAX_BYTES: u64 = 16 * 1024 * 1024;

/// What the shadow's pick looked like — no word.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RowTop {
    /// Softmax share of the top candidate over its own pool (dominance, not a
    /// probability; over a pool of one it is always 1.0 — read with `n_gated`).
    pub conf: f32,
    pub two_step: bool,
    pub edits: u8,
    pub all_weak: bool,
    pub any_weak: bool,
    pub all_right_hand: bool,
    pub any_right_hand: bool,
}

impl RowTop {
    pub fn from_top(t: &Top) -> Self {
        let GateBits {
            edits,
            all_weak,
            any_weak,
            all_right_hand,
            any_right_hand,
            ..
        } = t.gate;
        Self {
            conf: t.confidence as f32,
            two_step: t.two_step,
            edits: edits.min(255) as u8,
            all_weak,
            any_weak,
            all_right_hand,
            any_right_hand,
        }
    }
}

/// The two-drift description of a correction — pattern name, positions, keys.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TwoDriftRow {
    /// e.g. `drop+swap` (one of the ten fixed names).
    pub pattern: String,
    pub positions: [u8; 2],
    /// Edit keys, single letters in order (a swap gives both).
    pub keys: String,
    pub typed_len: u8,
    pub target_len: u8,
    pub lev: u8,
    pub motor_class: bool,
}

impl TwoDriftRow {
    pub fn from_two_drift(d: &TwoDrift) -> Self {
        let b = |n: usize| n.min(255) as u8;
        Self {
            pattern: d.pattern.name(),
            positions: [b(d.positions[0]), b(d.positions[1])],
            keys: d.keys.iter().collect(),
            typed_len: b(d.typed_len),
            target_len: b(d.target_len),
            lev: b(d.lev),
            motor_class: d.motor_class,
        }
    }
}

/// How the word turned out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// Left as typed (the pending entry expired with no correction).
    Kept,
    /// Corrected to some other word.
    Corrected,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReachRow {
    pub v: u32,
    /// The motor-ledger record id this row joins to.
    pub id: u64,
    /// Local calendar day `YYYY-MM-DD` — the only time on the row.
    pub date: String,
    pub reach_version: u32,
    /// Hex id of the weak-key set used (`WeakKeys::version`).
    pub weak_version: String,
    pub typed_len: u8,
    pub typed_known: bool,
    pub has_one_edit_neighbour: bool,
    pub n_edit1: u32,
    pub n_two_step: u32,
    /// Size of the gated pool: a pool of one always reads confidence 1.0.
    pub n_gated: u32,
    pub ungated: Option<RowTop>,
    pub gated: Option<RowTop>,
    /// Whether a live lane would have offered anything: the learned lane (`shadow_suggestion`)
    /// or the long-word two-drift offer (one target, six letters or more).
    pub live_lane_would_suggest: bool,
    pub verdict: Verdict,
    /// Did each lane's pick equal the corrected-to word? `None` when kept (no
    /// target exists) or when that lane had no pick.
    pub ungated_hit: Option<bool>,
    pub gated_hit: Option<bool>,
    /// Present when the correction was exactly two edits.
    pub two_drift: Option<TwoDriftRow>,
}

/// Why a word was not given to the shadow (counted by tag).
pub const SKIP_TOO_SHORT: &str = "too_short";
pub const SKIP_TOO_LONG: &str = "too_long";
pub const SKIP_NOT_LETTERS: &str = "not_letters";
pub const SKIP_NO_WORKER: &str = "worker_busy";
pub const SKIP_OFF: &str = "gate_off";
/// A motor record the ledger dropped before the shadow looked at it.
pub const SKIP_EVICTED: &str = "evicted";

#[derive(Debug, Default)]
pub struct ReachStore {
    path: Option<PathBuf>,
    /// The file on disk says a newer layout wrote it: never append.
    newer_layout: bool,
    bytes: u64,
    eligible: u64,
    skipped: BTreeMap<&'static str, u64>,
    ran: u64,
    produced: u64,
    joined: u64,
    expired: u64,
    filtered: u64,
    written: u64,
    write_failed: u64,
}

impl ReachStore {
    /// `None` = disabled (counts still reconcile in memory, nothing touches disk).
    pub fn open(dir: Option<PathBuf>) -> Self {
        let path = dir.map(|d| d.join(REACH_FILE));
        let mut s = Self {
            path,
            ..Self::default()
        };
        if let Some(p) = s.path.as_deref() {
            s.bytes = std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
            s.newer_layout = first_row_version(p).is_some_and(|v| v > ROW_VERSION);
        }
        s
    }

    pub fn note_eligible(&mut self) {
        self.eligible += 1;
    }
    pub fn note_skipped(&mut self, tag: &'static str) {
        *self.skipped.entry(tag).or_insert(0) += 1;
    }
    pub fn note_ran(&mut self) {
        self.ran += 1;
    }
    pub fn note_produced(&mut self) {
        self.produced += 1;
    }
    pub fn note_joined(&mut self) {
        self.joined += 1;
    }
    pub fn note_expired(&mut self) {
        self.expired += 1;
    }
    /// A joined or expired entry that the keep-rule deliberately did not write.
    pub fn note_filtered(&mut self) {
        self.filtered += 1;
    }

    /// Append one row. Every failure is counted and returned — never swallowed.
    pub fn write(&mut self, row: &ReachRow) -> Result<(), String> {
        let r = self.try_write(row);
        match &r {
            Ok(()) => self.written += 1,
            Err(_) => self.write_failed += 1,
        }
        r
    }

    fn try_write(&mut self, row: &ReachRow) -> Result<(), String> {
        let Some(path) = self.path.as_deref() else {
            // Disabled: nothing to write to, and it is not a failure.
            return Ok(());
        };
        if self.newer_layout {
            return Err("reach_events.jsonl was written by a newer version".into());
        }
        let mut line = serde_json::to_string(row).map_err(|e| format!("encode: {e}"))?;
        line.push('\n');
        if self.bytes + line.len() as u64 > MAX_BYTES {
            return Err(format!(
                "size guard: {} bytes held, cap {MAX_BYTES}",
                self.bytes
            ));
        }
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .map_err(|e| format!("open: {e}"))?;
        f.write_all(line.as_bytes())
            .map_err(|e| format!("append: {e}"))?;
        self.bytes += line.len() as u64;
        Ok(())
    }

    fn skipped_total(&self) -> u64 {
        self.skipped.values().sum()
    }

    /// Everything that doesn't reconcile, in words. Empty = healthy.
    /// `pending` = entries waiting for their outcome; `in_flight` = jobs the
    /// worker has not answered yet.
    pub fn problems(&self, pending: u64, in_flight: u64) -> Vec<String> {
        let mut p = Vec::new();
        if self.eligible != self.ran + self.skipped_total() {
            p.push(format!(
                "eligible {} != ran {} + skipped {}",
                self.eligible,
                self.ran,
                self.skipped_total()
            ));
        }
        if self.ran != self.produced + in_flight {
            p.push(format!(
                "ran {} != produced {} + in_flight {in_flight}",
                self.ran, self.produced
            ));
        }
        if self.produced != self.joined + self.expired + pending {
            p.push(format!(
                "produced {} != joined {} + expired {} + pending {pending}",
                self.produced, self.joined, self.expired
            ));
        }
        if self.joined + self.expired != self.written + self.write_failed + self.filtered {
            p.push(format!(
                "joined {} + expired {} != written {} + write_failed {} + filtered {}",
                self.joined, self.expired, self.written, self.write_failed, self.filtered
            ));
        }
        if self.write_failed > 0 {
            p.push(format!("{} row(s) could not be written", self.write_failed));
        }
        p
    }

    /// The `SHADOWREACH_DUMP` line, and the loud line when anything is off.
    /// Cumulative within a run; carries counts only.
    pub fn dump(&self, pending: u64, in_flight: u64) -> (String, Option<String>) {
        let skipped: String = self
            .skipped
            .iter()
            .map(|(k, v)| format!("{k}:{v}"))
            .collect::<Vec<_>>()
            .join(",");
        let line = format!(
            "SHADOWREACH_DUMP eligible={} ran={} skipped={} [{}] evicted={} produced={} joined={} expired={} \
             filtered={} written={} write_failed={} pending={pending} in_flight={in_flight} file_bytes={}",
            self.eligible,
            self.ran,
            self.skipped_total(),
            skipped,
            self.skipped.get(SKIP_EVICTED).copied().unwrap_or(0),
            self.produced,
            self.joined,
            self.expired,
            self.filtered,
            self.written,
            self.write_failed,
            self.bytes,
        );
        let broken = self.problems(pending, in_flight);
        let broken = (!broken.is_empty())
            .then(|| format!("SHADOWREACH_INTEGRITY_BROKEN {}", broken.join("; ")));
        (line, broken)
    }
}

fn first_row_version(path: &Path) -> Option<u32> {
    use std::io::{BufRead, BufReader};
    let f = std::fs::File::open(path).ok()?;
    let line = BufReader::new(f).lines().next()?.ok()?;
    serde_json::from_str::<serde_json::Value>(&line)
        .ok()?
        .get("v")?
        .as_u64()
        .map(|v| v as u32)
}

/// Read every row (analysis and tests; reads never write). Unreadable lines are
/// returned as a count, not dropped silently.
pub fn read_rows(path: &Path) -> (Vec<ReachRow>, usize) {
    let Ok(text) = std::fs::read_to_string(path) else {
        return (Vec::new(), 0);
    };
    let (mut rows, mut bad) = (Vec::new(), 0);
    for l in text.lines().filter(|l| !l.trim().is_empty()) {
        match serde_json::from_str::<ReachRow>(l) {
            Ok(r) => rows.push(r),
            Err(_) => bad += 1,
        }
    }
    (rows, bad)
}

#[cfg(test)]
mod tests {
    use super::*;
    use correction_engine::reach::{derive_weak_keys, shadow, two_drift};
    use correction_engine::{guesser, Lexicon};

    fn scratch(tag: &str) -> PathBuf {
        let n = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let d = std::env::temp_dir().join(format!("ta-reach-{tag}-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn row(id: u64) -> ReachRow {
        ReachRow {
            v: ROW_VERSION,
            id,
            date: "2026-12-24".into(),
            reach_version: 1,
            weak_version: "c32a9c30f6790479".into(),
            typed_len: 9,
            typed_known: false,
            has_one_edit_neighbour: false,
            n_edit1: 0,
            n_two_step: 1,
            n_gated: 0,
            ungated: Some(RowTop {
                conf: 1.0,
                two_step: true,
                edits: 3,
                all_weak: false,
                any_weak: true,
                all_right_hand: false,
                any_right_hand: false,
            }),
            gated: None,
            live_lane_would_suggest: false,
            verdict: Verdict::Corrected,
            ungated_hit: Some(true),
            gated_hit: None,
            two_drift: Some(TwoDriftRow {
                pattern: "drop+swap".into(),
                positions: [3, 6],
                keys: "ene".into(),
                typed_len: 9,
                target_len: 10,
                lev: 3,
                motor_class: true,
            }),
        }
    }

    /// A healthy run: one of every path, identities hold.
    fn healthy() -> ReachStore {
        let mut s = ReachStore::open(None);
        for _ in 0..5 {
            s.note_eligible();
        }
        s.note_skipped(SKIP_TOO_SHORT);
        for _ in 0..4 {
            s.note_ran();
            s.note_produced();
        }
        s.note_joined();
        s.note_joined();
        s.note_expired();
        s.write(&row(1)).unwrap();
        s.write(&row(2)).unwrap();
        s.note_filtered();
        s
    }

    #[test]
    fn a_row_round_trips_through_the_file() {
        let d = scratch("rt");
        let mut s = ReachStore::open(Some(d.clone()));
        s.write(&row(7)).unwrap();
        s.write(&row(8)).unwrap();
        let (rows, bad) = read_rows(&d.join(REACH_FILE));
        assert_eq!((rows.len(), bad), (2, 0));
        assert_eq!(rows[0], row(7));
        assert_eq!(rows[1].id, 8);
    }

    #[test]
    fn counters_reconcile_when_every_stage_is_accounted_for() {
        let s = healthy();
        // 4 produced = 2 joined + 1 expired + 1 pending.
        assert!(s.problems(1, 0).is_empty(), "{:?}", s.problems(1, 0));
        let (line, broken) = s.dump(1, 0);
        assert!(line.starts_with("SHADOWREACH_DUMP "), "{line}");
        assert!(line.contains("eligible=5") && line.contains("skipped=1 [too_short:1]"));
        assert!(broken.is_none());
    }

    #[test]
    fn each_leak_between_stages_is_named_not_silent() {
        // Drop one count at each stage in turn; each must break exactly its identity.
        let mut s = healthy();
        s.note_eligible(); // never ran nor skipped
        assert!(s.problems(1, 0).iter().any(|p| p.starts_with("eligible")));

        let mut s = healthy();
        s.note_ran(); // sent to the worker, never answered, not in flight
        assert!(s.problems(1, 0).iter().any(|p| p.starts_with("ran")));
        // ...but a job that really is still running reconciles.
        s.note_eligible();
        assert!(s.problems(1, 1).is_empty(), "{:?}", s.problems(1, 1));

        let s = healthy();
        // A pending entry that vanished (pending reported 0, not 1).
        assert!(s.problems(0, 0).iter().any(|p| p.starts_with("produced")));

        let mut s = healthy();
        s.note_joined(); // joined but never written nor filtered
        s.note_produced();
        s.note_ran();
        s.note_eligible();
        assert!(s.problems(1, 0).iter().any(|p| p.starts_with("joined")));
    }

    #[test]
    fn a_failed_write_is_counted_and_makes_the_dump_loud() {
        let d = scratch("ro");
        let mut s = ReachStore::open(Some(d.clone()));
        s.note_eligible();
        s.note_ran();
        s.note_produced();
        s.note_joined();
        // The directory is gone: the open fails.
        std::fs::remove_dir_all(&d).unwrap();
        assert!(s.write(&row(1)).is_err());
        let (_, broken) = s.dump(0, 0);
        let b = broken.expect("a failed write must be loud");
        assert!(b.starts_with("SHADOWREACH_INTEGRITY_BROKEN"), "{b}");
        assert!(b.contains("could not be written"), "{b}");
        // The identities themselves still hold: the failure is counted, not lost.
        assert_eq!(s.problems(0, 0).len(), 1);
    }

    #[test]
    fn a_newer_layout_is_never_appended_to() {
        let d = scratch("newer");
        let p = d.join(REACH_FILE);
        std::fs::write(&p, "{\"v\":99,\"id\":1}\n").unwrap();
        let before = std::fs::read(&p).unwrap();
        let mut s = ReachStore::open(Some(d));
        assert!(s.write(&row(1)).is_err());
        assert_eq!(
            std::fs::read(&p).unwrap(),
            before,
            "the file must be untouched"
        );
    }

    #[test]
    fn the_size_guard_refuses_loudly_and_never_trims() {
        let d = scratch("cap");
        let p = d.join(REACH_FILE);
        let mut s = ReachStore::open(Some(d));
        s.write(&row(1)).unwrap();
        let held = std::fs::read(&p).unwrap();
        s.bytes = MAX_BYTES; // pretend it is full
        let err = s.write(&row(2)).unwrap_err();
        assert!(err.contains("size guard"), "{err}");
        assert_eq!(
            std::fs::read(&p).unwrap(),
            held,
            "nothing is trimmed or rewritten"
        );
        assert_eq!(s.write_failed, 1);
    }

    #[test]
    fn a_disabled_store_reconciles_without_touching_disk() {
        let mut s = ReachStore::open(None);
        s.note_eligible();
        s.note_ran();
        s.note_produced();
        s.note_joined();
        s.write(&row(1)).unwrap();
        assert!(s.problems(0, 0).is_empty());
    }

    /// The privacy lock for this file: every string in a serialized row is one of
    /// the fixed shapes, so no word can be carried.
    #[test]
    fn a_row_carries_numbers_and_single_keys_never_words() {
        let json = serde_json::to_value(row(1)).unwrap();
        fn strings(v: &serde_json::Value, path: &str, out: &mut Vec<(String, String)>) {
            match v {
                serde_json::Value::String(s) => out.push((path.into(), s.clone())),
                serde_json::Value::Array(a) => a.iter().for_each(|x| strings(x, path, out)),
                serde_json::Value::Object(m) => m
                    .iter()
                    .for_each(|(k, x)| strings(x, &format!("{path}.{k}"), out)),
                _ => {}
            }
        }
        let mut out = Vec::new();
        strings(&json, "", &mut out);
        for (path, s) in out {
            let ok = match path.as_str() {
                ".date" => s.len() == 10 && s.chars().all(|c| c.is_ascii_digit() || c == '-'),
                ".weak_version" => s.len() == 16 && s.chars().all(|c| c.is_ascii_hexdigit()),
                ".verdict" => ["kept", "corrected"].contains(&s.as_str()),
                ".two_drift.pattern" => PATTERNS.contains(&s.as_str()),
                // The edit keys: at most a handful of single letters.
                ".two_drift.keys" => s.len() <= 4 && s.chars().all(|c| c.is_ascii_lowercase()),
                other => panic!("an unexpected text field in a row: {other}"),
            };
            assert!(ok, "{path} = {s:?}");
        }
    }

    const PATTERNS: &[&str] = &[
        "drop+drop",
        "extra+extra",
        "drop+sub",
        "drop+swap",
        "drop+extra",
        "sub+sub",
        "sub+swap",
        "extra+sub",
        "extra+swap",
        "swap+swap",
    ];

    #[test]
    fn the_row_type_has_no_field_that_could_hold_a_word() {
        let src = include_str!("reach_store.rs");
        let live = src.split("#[cfg(test)]\nmod tests").next().unwrap();
        for name in ["word", "typed:", "target:", "suggested", "text", "app"] {
            let bad = live
                .lines()
                .filter(|l| l.trim_start().starts_with("pub "))
                .filter(|l| {
                    let f = l.trim_start().trim_start_matches("pub ").trim_start();
                    f.starts_with(name) && !f.starts_with("typed_") && !f.starts_with("target_")
                })
                .collect::<Vec<_>>();
            assert!(bad.is_empty(), "a word-shaped field: {bad:?}");
        }
    }

    /// Built from the real pure module on a real lexicon, the converted row has
    /// the numbers and not the word.
    #[test]
    fn rows_are_built_from_the_real_reach_without_the_word() {
        let lex = Lexicon::shared();
        let model = guesser::build_model(std::iter::empty());
        let weak = derive_weak_keys(&[]);
        let sh = shadow("govrnmnet", &model, lex, &weak).expect("in range");
        let top = sh.top.as_ref().expect("a pick");
        assert_eq!(top.word, "government"); // in memory only
        let t = RowTop::from_top(top);
        let json = serde_json::to_string(&t).unwrap();
        assert!(!json.contains("government"), "{json}");
        let d = TwoDriftRow::from_two_drift(&two_drift("govrnmnet", "government").unwrap());
        assert_eq!(d.pattern, "drop+swap");
        assert_eq!(d.keys, "ene");
        let json = serde_json::to_string(&d).unwrap();
        assert!(
            !json.contains("government") && !json.contains("govrnmnet"),
            "{json}"
        );
    }
}
