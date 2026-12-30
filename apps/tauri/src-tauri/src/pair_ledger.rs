//! **Space drift, the obvious pair — the counters.** Every pair of sealed words the
//! pair check ([`correction_engine::detect_pair_drift`]) looks at is counted, with
//! what it decided and what became of every offer, so there are real numbers about
//! how often a space lands one slot off in this person's typing and what happens when
//! Jordan offers the re-split. **Counts run whether or not the Corrections switch is
//! on** — with it off, a found re-split is counted `gate_off` and nothing is shown.
//!
//! * **Numbers and fixed labels only.** No word, no key, no timing finer than the day.
//! * **Two views of the same events.** The *session* books reconcile (Principle #7):
//!   `checked = Σ rejected + all_real + no_slide + early_owns + ambiguous + confident`;
//!   `confident = gate_off + Σ withheld + offered`; `offered = taken + ignored +
//!   (one still pending)`. A gap logs `PAIRDRIFT_INTEGRITY_BROKEN`. The *daily record*
//!   is the same counts per local day, kept in `pair_drift_days.json` (numbers only,
//!   120 days), so the totals survive a restart and can be read later.
//! * **Separate from the early-drift offer ledger** ([`crate::drift_ledger`]): this
//!   lane never touches its books or its per-user bar.
//! * The engine task is the sole writer. Not in backups. Listed in `data_manifest`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use correction_engine::persist::{durable_write, freeze, quarantine_corrupt};
use correction_engine::{PairSlide, PairVerdict};
use serde::{Deserialize, Serialize};

pub const PAIR_FILE: &str = "pair_drift_days.json";
pub const PAIR_VERSION: u32 = 1;
/// Days of record kept; the oldest are dropped past this.
pub const KEEP_DAYS: usize = 120;

/// Why a found re-split was not shown (fixed labels).
pub const WITHHELD_WEB: &str = "web_host";
pub const WITHHELD_SURFACE: &str = "surface_unknown";
pub const WITHHELD_LATE: &str = "late_unverified";
pub const WITHHELD_DEAD_ZONE: &str = "dead_zone";
/// A caret-blind surface where a re-split is not known to land by count.
pub const WITHHELD_BLIND: &str = "blind_surface";

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
pub struct Counts {
    pub checked: u64,
    pub rejected: BTreeMap<String, u64>,
    pub all_real: u64,
    pub no_slide: u64,
    pub early_owns: u64,
    /// Both slides valid: no offer; the second word's single-word lanes are held off.
    pub ambiguous: u64,
    /// Exactly one valid slide (either direction).
    pub confident: u64,
    /// Of `confident`: the space came late (the first word's last letter crossed).
    pub confident_late: u64,
    pub gate_off: u64,
    pub withheld: BTreeMap<String, u64>,
    pub offered: u64,
    pub taken: u64,
    pub ignored: u64,
    pub undone: u64,
}

impl Counts {
    fn withheld_total(&self) -> u64 {
        self.withheld.values().sum()
    }
    /// `Some(why)` when these counts don't reconcile; `pending` = an offer is up now.
    pub fn mismatch(&self, pending: bool) -> Option<String> {
        let rej: u64 = self.rejected.values().sum();
        let s1 = self.checked
            == rej + self.all_real + self.no_slide + self.early_owns + self.ambiguous + self.confident;
        let s2 = self.confident == self.gate_off + self.withheld_total() + self.offered;
        let s3 = self.offered == self.taken + self.ignored + u64::from(pending);
        (!(s1 && s2 && s3)).then(|| {
            format!(
                "checked={} rejected={rej} all_real={} no_slide={} early_owns={} ambiguous={} confident={} gate_off={} withheld={} offered={} taken={} ignored={} pending={pending}",
                self.checked, self.all_real, self.no_slide, self.early_owns, self.ambiguous, self.confident,
                self.gate_off, self.withheld_total(), self.offered, self.taken, self.ignored
            )
        })
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct DayFile {
    version: u32,
    days: BTreeMap<String, Counts>,
}

impl Default for DayFile {
    fn default() -> Self {
        Self {
            version: PAIR_VERSION,
            days: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Default)]
pub struct PairLedger {
    path: Option<PathBuf>,
    session: Counts,
    file: DayFile,
    unsaved: bool,
}

impl PairLedger {
    /// Open against a data dir (`None` = counts in memory only).
    pub fn open(dir: Option<PathBuf>) -> Self {
        let path = dir.map(|d| d.join(PAIR_FILE));
        let file = path.as_deref().map(load).unwrap_or_default();
        Self {
            path,
            file,
            ..Self::default()
        }
    }

    fn today<'a>(&'a mut self, now: u64) -> &'a mut Counts {
        let day = crate::engine::local_date(now);
        self.unsaved = true;
        self.file.days.entry(day).or_default()
    }

    /// Apply one change to the session books and today's record alike.
    fn bump(&mut self, now: u64, f: impl Fn(&mut Counts)) {
        f(&mut self.session);
        f(self.today(now));
    }

    /// The pair check ran and decided `v`.
    pub fn note_verdict(&mut self, v: &PairVerdict, now: u64) {
        let tag = v.tag();
        let late = matches!(v, PairVerdict::Confident(d) if d.slide == PairSlide::Late);
        self.bump(now, |c| {
            c.checked += 1;
            match v {
                PairVerdict::Rejected(_) => *c.rejected.entry(tag.to_string()).or_default() += 1,
                PairVerdict::AllReal => c.all_real += 1,
                PairVerdict::NoSlide => c.no_slide += 1,
                PairVerdict::EarlyOwns => c.early_owns += 1,
                PairVerdict::Ambiguous => c.ambiguous += 1,
                PairVerdict::Confident(_) => {
                    c.confident += 1;
                    if late {
                        c.confident_late += 1;
                    }
                }
            }
        });
    }

    /// A confident re-split was found but the Corrections switch is off.
    pub fn note_gate_off(&mut self, now: u64) {
        self.bump(now, |c| c.gate_off += 1);
    }

    /// A confident re-split was found and deliberately not shown.
    pub fn note_withheld(&mut self, why: &'static str, now: u64) {
        self.bump(now, |c| *c.withheld.entry(why.to_string()).or_default() += 1);
    }

    pub fn note_offered(&mut self, now: u64) {
        self.bump(now, |c| c.offered += 1);
    }
    pub fn note_taken(&mut self, now: u64) {
        self.bump(now, |c| c.taken += 1);
    }
    pub fn note_ignored(&mut self, now: u64) {
        self.bump(now, |c| c.ignored += 1);
    }
    /// Taken, then reverted with Esc (the accept still counts as taken).
    pub fn note_undone(&mut self, now: u64) {
        self.bump(now, |c| c.undone += 1);
    }

    /// A new run (the funnel's cadence): the session books restart; the daily
    /// record is untouched.
    pub fn reset_session(&mut self) {
        self.session = Counts::default();
    }

    pub fn session(&self) -> &Counts {
        &self.session
    }
    #[cfg(test)]
    pub fn day(&self, day: &str) -> Option<&Counts> {
        self.file.days.get(day)
    }

    /// Write the daily record if it changed. Returns whether a write happened.
    pub fn save(&mut self) -> bool {
        if !self.unsaved {
            return false;
        }
        let Some(path) = &self.path else { return false };
        while self.file.days.len() > KEEP_DAYS {
            let oldest = self.file.days.keys().next().cloned().unwrap();
            self.file.days.remove(&oldest);
        }
        let written = serde_json::to_vec(&self.file)
            .map_err(std::io::Error::other)
            .and_then(|b| durable_write(path, &b));
        match written {
            Ok(()) => {
                self.unsaved = false;
                true
            }
            Err(e) => {
                tracing::warn!("PAIRDRIFT_SAVE_FAILED ({e}) — will retry");
                false
            }
        }
    }

    /// Reconcile + log at the funnel-dump cadence (counts and fixed labels only).
    pub fn dump(&self, pending: bool) {
        let c = &self.session;
        tracing::info!(
            "PAIRDRIFT_DUMP checked={} rejected={:?} all_real={} no_slide={} early_owns={} ambiguous={} confident={} confident_late={} gate_off={} withheld={:?} offered={} taken={} ignored={} undone={}",
            c.checked, c.rejected, c.all_real, c.no_slide, c.early_owns, c.ambiguous, c.confident,
            c.confident_late, c.gate_off, c.withheld, c.offered, c.taken, c.ignored, c.undone
        );
        if let Some(d) = c.mismatch(pending) {
            tracing::warn!("PAIRDRIFT_INTEGRITY_BROKEN {d}");
        }
    }
}

fn load(path: &Path) -> DayFile {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) => {
            if e.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!("PAIRDRIFT_LOAD_FAILED {e} — leaving the file alone");
                freeze(path);
            }
            return DayFile::default();
        }
    };
    let version = serde_json::from_slice::<serde_json::Value>(&bytes)
        .ok()
        .and_then(|v| v.get("version").and_then(serde_json::Value::as_u64));
    if version.is_some_and(|v| v > u64::from(PAIR_VERSION)) {
        tracing::warn!("PAIRDRIFT_NEWER_VERSION — leaving the file alone");
        freeze(path);
        return DayFile::default();
    }
    match serde_json::from_slice::<DayFile>(&bytes) {
        Ok(f) => f,
        Err(e) => {
            quarantine_corrupt(path, e);
            DayFile::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use correction_engine::{PairDrift, PairReject};

    const NOW: u64 = 1_800_000_000_000;

    fn confident(slide: PairSlide) -> PairVerdict {
        PairVerdict::Confident(PairDrift {
            slide,
            left: "tha".into(),
            right: "nthat".into(),
            moved: 'n',
            left_fixed: "than".into(),
            right_fixed: "that".into(),
        })
    }

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("tcd-pair-{name}-{:?}", std::thread::current().id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn the_books_reconcile_through_every_outcome() {
        let mut l = PairLedger::default();
        l.note_verdict(&PairVerdict::Rejected(PairReject::NoLeft), NOW);
        l.note_verdict(&PairVerdict::AllReal, NOW);
        l.note_verdict(&PairVerdict::NoSlide, NOW);
        l.note_verdict(&PairVerdict::EarlyOwns, NOW);
        l.note_verdict(&PairVerdict::Ambiguous, NOW);
        // four confident ones, each with exactly one fate
        for _ in 0..3 {
            l.note_verdict(&confident(PairSlide::Early), NOW);
        }
        l.note_verdict(&confident(PairSlide::Late), NOW);
        l.note_gate_off(NOW);
        l.note_withheld(WITHHELD_LATE, NOW);
        l.note_offered(NOW);
        l.note_taken(NOW);
        assert!(l.session().mismatch(false).is_some(), "one confident has no fate yet");
        l.note_offered(NOW);
        l.note_ignored(NOW);
        assert_eq!(l.session().mismatch(false), None, "{:?}", l.session());
        assert_eq!(l.session().confident_late, 1);
        // a stage that loses one is caught
        let mut broken = l.session().clone();
        broken.checked += 1;
        assert!(broken.mismatch(false).is_some());
    }

    #[test]
    fn a_clean_life_reconciles_with_and_without_a_pending_offer() {
        let mut l = PairLedger::default();
        l.note_verdict(&confident(PairSlide::Early), NOW);
        l.note_offered(NOW);
        assert_eq!(l.session().mismatch(true), None);
        assert!(l.session().mismatch(false).is_some(), "an offer nobody decided is a gap");
        l.note_ignored(NOW);
        assert_eq!(l.session().mismatch(false), None);
        l.note_verdict(&confident(PairSlide::Early), NOW);
        l.note_offered(NOW);
        l.note_taken(NOW);
        l.note_undone(NOW);
        assert_eq!(l.session().mismatch(false), None);
        assert_eq!(l.session().undone, 1);
    }

    #[test]
    fn counts_run_with_corrections_off() {
        let mut l = PairLedger::default();
        l.note_verdict(&confident(PairSlide::Early), NOW);
        l.note_gate_off(NOW);
        assert_eq!(l.session().gate_off, 1);
        assert_eq!(l.session().mismatch(false), None);
    }

    #[test]
    fn the_daily_record_survives_a_restart_and_adds_up() {
        let dir = tmp("restart");
        let mut a = PairLedger::open(Some(dir.clone()));
        a.note_verdict(&confident(PairSlide::Early), NOW);
        a.note_gate_off(NOW);
        assert!(a.save());
        assert!(!a.save(), "nothing changed, nothing written");
        let mut b = PairLedger::open(Some(dir.clone()));
        let day = crate::engine::local_date(NOW);
        assert_eq!(b.day(&day).unwrap().gate_off, 1, "read back after a restart");
        assert_eq!(b.session().checked, 0, "the session books start clean");
        b.note_verdict(&confident(PairSlide::Early), NOW);
        b.note_gate_off(NOW);
        b.save();
        let c = PairLedger::open(Some(dir.clone()));
        assert_eq!(c.day(&day).unwrap().confident, 2, "restarts add, never replace");
        assert_eq!(c.day(&day).unwrap().mismatch(false), None);
    }

    #[test]
    fn the_file_holds_numbers_and_labels_never_a_word() {
        let dir = tmp("nowords");
        let mut l = PairLedger::open(Some(dir.clone()));
        l.note_verdict(&confident(PairSlide::Early), NOW);
        l.note_gate_off(NOW);
        l.save();
        let text = std::fs::read_to_string(dir.join(PAIR_FILE)).unwrap();
        for word in ["tha", "nthat", "than", "that"] {
            assert!(!text.contains(&format!("\"{word}\"")) && !text.contains(&format!(":{word}")), "{word} in the file");
        }
        let v: serde_json::Value = serde_json::from_str(&text).unwrap();
        fn only_numbers_and_keys(v: &serde_json::Value) {
            match v {
                serde_json::Value::Object(m) => m.values().for_each(only_numbers_and_keys),
                serde_json::Value::Number(_) => {}
                other => panic!("a non-number value in the file: {other}"),
            }
        }
        only_numbers_and_keys(&v);
    }

    #[test]
    fn old_days_are_dropped_past_the_keep_limit() {
        let mut l = PairLedger::open(Some(tmp("keep")));
        for d in 0..(KEEP_DAYS + 5) {
            l.file.days.insert(format!("2026-{:02}-{:02}", 1 + d / 28, 1 + d % 28), Counts::default());
        }
        l.unsaved = true;
        l.save();
        assert_eq!(l.file.days.len(), KEEP_DAYS);
    }

    #[test]
    fn a_file_from_a_newer_version_is_left_alone() {
        let dir = tmp("newer");
        let p = dir.join(PAIR_FILE);
        std::fs::write(&p, br#"{"version":2,"days":{}}"#).unwrap();
        let mut l = PairLedger::open(Some(dir.clone()));
        l.note_verdict(&PairVerdict::AllReal, NOW);
        assert!(!l.save(), "never overwritten");
        assert_eq!(std::fs::read(&p).unwrap(), br#"{"version":2,"days":{}}"#);
    }
}
