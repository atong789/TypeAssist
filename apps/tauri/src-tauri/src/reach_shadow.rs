//! **Shadow reach, engine side (PR 3 of 4) — observe only; nothing here can fire.**
//!
//! For every sealed, motor-evidenced word the engine already admits to its
//! `MotorLedger`, this runs the pure `correction_engine::reach::shadow` on a
//! **worker thread** (the ungated pool is ~7 ms median, 25 ms p95 — too slow for
//! the engine loop), keeps the answer **in memory only** keyed by the motor
//! record id, and when the word's outcome arrives joins the two and appends one
//! numbers-only row ([`crate::reach_store`]).
//!
//! * **Seal side** — [`ReachShadow::poll`] walks the motor ledger from a cursor
//!   (so it sees exactly the records `funnel.records_admitted` counts; an id the
//!   ledger evicted before it was seen is counted `evicted`, not lost). It does no
//!   reach work itself: it only queues a job.
//! * **Outcome side** — [`ReachShadow::on_corrected`] is called from
//!   `tick_resolver`'s `CorrectedToOther` branch; a word with no correction in
//!   [`EXPIRE_MS`] is written as `Kept` by [`ReachShadow::tick`].
//! * **Keep rule** — a row is written when either lane's top word is two-step, or
//!   the correction is exactly two edits (OSA). Anything else is counted
//!   `filtered`, never silently dropped.
//! * **Nothing leaves the module as a suggestion.** No function here returns a
//!   word, and the module names no bubble, inject or emit type (a source lock in
//!   the tests below).
//!
//! Principle #7: every stage is counted ([`crate::reach_store::ReachStore`]) and
//! reconciled at the funnel-dump cadence; a gap or a failed write logs
//! `SHADOWREACH_INTEGRITY_BROKEN`.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};

use correction_engine::guesser::build_model;
use correction_engine::reach::{self, derive_weak_keys, KeyCount, Shadow, Skip};
use correction_engine::stats_ledger::StatsLedger;
use correction_engine::{Lexicon, MotorLedger, WordPatternStore};

use crate::reach_store::{
    ReachRow, ReachStore, RowTop, TwoDriftRow, Verdict, ROW_VERSION, SKIP_EVICTED,
    SKIP_NOT_LETTERS, SKIP_NO_WORKER, SKIP_TOO_LONG, SKIP_TOO_SHORT,
};

/// A word with no correction this long after its seal is written as `Kept`.
pub const EXPIRE_MS: u64 = 120_000;
/// Model and weak keys are rebuilt (on the worker) at most this often.
const REFRESH_MS: u64 = 60_000;
/// Jobs the worker may hold before new words are skipped (counted).
const MAX_IN_FLIGHT: usize = 16;
/// Entries waiting for an outcome; the oldest expire early past this.
const MAX_PENDING: usize = 512;

const SKIP_NO_INPUTS: &str = "no_inputs";

enum Job {
    Refresh {
        pairs: Vec<(String, String, f64)>,
        counts: Vec<KeyCount>,
    },
    Seal {
        id: u64,
        typed: String,
    },
}

struct Done {
    id: u64,
    shadow: Option<Shadow>,
    weak_version: u64,
}

/// What is held for one word until its outcome. **Words live here, in memory,
/// and are never written** — only numbers are copied into the row.
struct Pending {
    typed: String,
    shadow: Option<Shadow>,
    weak_version: u64,
    live: bool,
    born: u64,
}

fn worker(rx: Receiver<Job>, tx: Sender<Done>) {
    let lex = Lexicon::shared();
    let mut model = build_model(std::iter::empty());
    let mut weak = derive_weak_keys(&[]);
    while let Ok(job) = rx.recv() {
        match job {
            Job::Refresh { pairs, counts } => {
                model = build_model(pairs.iter().map(|(t, y, w)| (t.as_str(), y.as_str(), *w)));
                weak = derive_weak_keys(&counts);
            }
            Job::Seal { id, typed } => {
                let shadow = reach::shadow(&typed, &model, lex, &weak).ok();
                if tx
                    .send(Done {
                        id,
                        shadow,
                        weak_version: weak.version(),
                    })
                    .is_err()
                {
                    return;
                }
            }
        }
    }
}

impl std::fmt::Debug for ReachShadow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Counts only: the pending map holds words and is never printed.
        f.debug_struct("ReachShadow")
            .field("enabled", &self.enabled)
            .field("pending", &self.pending.len())
            .field("in_flight", &self.in_flight.len())
            .finish()
    }
}

#[derive(Default)]
pub struct ReachShadow {
    enabled: bool,
    store: ReachStore,
    tx: Option<Sender<Job>>,
    rx: Option<Receiver<Done>>,
    /// Next motor-record id to look at (`None` until the first record is seen).
    cursor: Option<u64>,
    /// Queued to the worker, not answered: id → (live lane would suggest, the
    /// word — memory only).
    in_flight: HashMap<u64, (bool, String)>,
    /// A correction that arrived before the worker's answer.
    early: HashMap<u64, Option<String>>,
    pending: HashMap<u64, Pending>,
    order: VecDeque<u64>,
    inputs_sent: bool,
    last_refresh: u64,
}

impl ReachShadow {
    /// Start the worker and open the store. (`Default` is the disabled form used by
    /// tests that build a bare `BubbleLedger`: every method is a no-op.)
    pub fn open(dir: Option<PathBuf>) -> Self {
        let (jtx, jrx) = channel();
        let (dtx, drx) = channel();
        let spawned = std::thread::Builder::new()
            .name("reach-shadow".into())
            .spawn(move || worker(jrx, dtx))
            .is_ok();
        Self {
            enabled: true,
            store: ReachStore::open(dir),
            tx: spawned.then_some(jtx),
            rx: spawned.then_some(drx),
            ..Self::default()
        }
    }

    /// Hand the worker the current word patterns and per-key counts. Cheap on this
    /// thread (two copies); the model and the weak set are built on the worker.
    pub fn refresh(&mut self, patterns: &WordPatternStore, stats: &StatsLedger, now: u64) {
        if !self.enabled {
            return;
        }
        let pairs = patterns
            .snapshots()
            .iter()
            .map(|s| (s.target.clone(), s.typed.clone(), s.weight as f64))
            .collect();
        let mut by_key: std::collections::BTreeMap<char, (u64, u64)> = Default::default();
        for keys in stats.by_date().values() {
            for (k, d) in keys {
                if let Some(c) = correction_engine::stats_ledger::single_char(k) {
                    let e = by_key.entry(c).or_default();
                    e.0 += u64::from(d.correct);
                    e.1 += d.missed();
                }
            }
        }
        let counts = by_key
            .into_iter()
            .map(|(key, (correct, slips))| KeyCount {
                key,
                correct,
                slips,
            })
            .collect();
        if let Some(tx) = &self.tx {
            if tx.send(Job::Refresh { pairs, counts }).is_ok() {
                self.inputs_sent = true;
                self.last_refresh = now;
            }
        }
    }

    /// Seal side: queue every motor record not yet seen. Does no reach work.
    /// `live(typed)` says whether the live learned lane would suggest for it.
    pub fn poll(&mut self, ledger: &MotorLedger, live: &dyn Fn(&str) -> bool) {
        if !self.enabled {
            return;
        }
        for rec in ledger.iter() {
            let next = *self.cursor.get_or_insert(rec.id);
            if rec.id < next {
                continue;
            }
            // Records the ledger evicted before we looked: counted, not lost.
            for _ in next..rec.id {
                self.store.note_eligible();
                self.store.note_skipped(SKIP_EVICTED);
            }
            self.cursor = Some(rec.id + 1);
            self.store.note_eligible();
            let typed = match reach::check_word(&rec.original_text) {
                Ok(t) => t,
                Err(Skip::TooShort) => {
                    self.store.note_skipped(SKIP_TOO_SHORT);
                    continue;
                }
                Err(Skip::TooLong) => {
                    self.store.note_skipped(SKIP_TOO_LONG);
                    continue;
                }
                Err(Skip::NotLetters) => {
                    self.store.note_skipped(SKIP_NOT_LETTERS);
                    continue;
                }
            };
            if !self.inputs_sent {
                self.store.note_skipped(SKIP_NO_INPUTS);
                continue;
            }
            if self.in_flight.len() >= MAX_IN_FLIGHT {
                self.store.note_skipped(SKIP_NO_WORKER);
                continue;
            }
            let queued = self.tx.as_ref().is_some_and(|tx| {
                tx.send(Job::Seal {
                    id: rec.id,
                    typed: typed.clone(),
                })
                .is_ok()
            });
            if !queued {
                self.store.note_skipped(SKIP_NO_WORKER);
                continue;
            }
            self.store.note_ran();
            let l = live(&typed);
            self.in_flight.insert(rec.id, (l, typed));
        }
    }

    /// Outcome side: record `id` resolved `CorrectedToOther`. `target` is the
    /// corrected-to word when it could be recovered.
    pub fn on_corrected(&mut self, id: u64, target: Option<&str>, now: u64) {
        if !self.enabled {
            return;
        }
        if let Some(p) = self.pending.remove(&id) {
            self.order.retain(|x| *x != id);
            self.join(id, p, target, now);
        } else if self.in_flight.contains_key(&id) {
            // The worker has not answered yet; join when it does.
            self.early.insert(id, target.map(str::to_owned));
        }
        // Otherwise the word was never given to the shadow (and was counted).
    }

    /// Every ~second: take the worker's answers, expire the unanswered, refresh.
    pub fn tick(&mut self, now: u64, patterns: &WordPatternStore, stats: &StatsLedger) {
        if !self.enabled {
            return;
        }
        let mut done = Vec::new();
        if let Some(rx) = &self.rx {
            while let Ok(d) = rx.try_recv() {
                done.push(d);
            }
        }
        for d in done {
            let (live, typed) = self.in_flight.remove(&d.id).unwrap_or_default();
            self.store.note_produced();
            let p = Pending {
                typed,
                shadow: d.shadow,
                weak_version: d.weak_version,
                live,
                born: now,
            };
            match self.early.remove(&d.id) {
                Some(target) => self.join(d.id, p, target.as_deref(), now),
                None => {
                    self.pending.insert(d.id, p);
                    self.order.push_back(d.id);
                }
            }
        }
        while let Some(&id) = self.order.front() {
            let old = self
                .pending
                .get(&id)
                .is_none_or(|p| now.saturating_sub(p.born) >= EXPIRE_MS);
            if !old && self.pending.len() <= MAX_PENDING {
                break;
            }
            self.order.pop_front();
            if let Some(p) = self.pending.remove(&id) {
                self.expire(id, p, now);
            }
        }
        if now.saturating_sub(self.last_refresh) >= REFRESH_MS {
            self.refresh(patterns, stats, now);
        }
    }

    fn join(&mut self, id: u64, p: Pending, target: Option<&str>, now: u64) {
        self.store.note_joined();
        self.finish(id, p, Verdict::Corrected, target, now);
    }

    fn expire(&mut self, id: u64, p: Pending, now: u64) {
        self.store.note_expired();
        self.finish(id, p, Verdict::Kept, None, now);
    }

    /// Apply the keep rule and write (or count `filtered`).
    fn finish(&mut self, id: u64, p: Pending, verdict: Verdict, target: Option<&str>, now: u64) {
        let Some(sh) = p.shadow.as_ref() else {
            self.store.note_filtered();
            return;
        };
        let target = target.map(str::to_ascii_lowercase);
        let two_drift = match (&target, p.typed.is_empty()) {
            (Some(t), false) => reach::two_drift(&p.typed, t),
            _ => None,
        };
        let two_step = sh.top.as_ref().is_some_and(|t| t.two_step)
            || sh.gated.as_ref().is_some_and(|t| t.two_step);
        if !(two_step || two_drift.is_some()) {
            self.store.note_filtered();
            return;
        }
        let hit = |t: &Option<reach::Top>| match (t, &target) {
            (Some(top), Some(w)) => Some(top.word == *w),
            _ => None,
        };
        let row = ReachRow {
            v: ROW_VERSION,
            id,
            date: crate::engine::local_date(now),
            reach_version: reach::REACH_VERSION,
            weak_version: format!("{:016x}", p.weak_version),
            typed_len: p.typed.chars().count().min(255) as u8,
            typed_known: sh.typed_known,
            has_one_edit_neighbour: sh.has_one_edit_neighbour,
            n_edit1: sh.n_edit1 as u32,
            n_two_step: sh.n_two_step as u32,
            n_gated: sh.n_gated as u32,
            ungated: sh.top.as_ref().map(RowTop::from_top),
            gated: sh.gated.as_ref().map(RowTop::from_top),
            // The live lanes: the learned lane, and the long-word two-drift offer (same
            // rule, worked out from the shadow's own numbers, so no second pool walk).
            live_lane_would_suggest: p.live
                || correction_engine::two_drift_would_offer(&p.typed, sh, Lexicon::shared()),
            verdict,
            ungated_hit: hit(&sh.top),
            gated_hit: hit(&sh.gated),
            two_drift: two_drift.as_ref().map(TwoDriftRow::from_two_drift),
        };
        if let Err(e) = self.store.write(&row) {
            // Counted as `write_failed`; the line carries no word.
            tracing::warn!("SHADOWREACH_WRITE_FAILED {e}");
        }
    }

    /// The reconciled dump, at the funnel-dump cadence.
    pub fn dump(&self) {
        if !self.enabled {
            return;
        }
        let (line, broken) = self
            .store
            .dump(self.pending.len() as u64, self.in_flight.len() as u64);
        tracing::info!("{line}");
        if let Some(b) = broken {
            tracing::warn!("{b}");
        }
    }

    #[cfg(test)]
    pub(crate) fn problems(&self) -> Vec<String> {
        self.store
            .problems(self.pending.len() as u64, self.in_flight.len() as u64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reach_store::read_rows;

    const T0: u64 = 1_800_000_000_000;

    fn scratch(tag: &str) -> PathBuf {
        let n = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let d =
            std::env::temp_dir().join(format!("ta-reachshadow-{tag}-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    struct Rig {
        rs: ReachShadow,
        ledger: MotorLedger,
        patterns: WordPatternStore,
        stats: StatsLedger,
        dir: PathBuf,
    }

    impl Rig {
        fn new(tag: &str) -> Self {
            let dir = scratch(tag);
            let mut rs = ReachShadow::open(Some(dir.clone()));
            let patterns = WordPatternStore::new();
            let stats = StatsLedger::default();
            rs.refresh(&patterns, &stats, T0);
            Self {
                rs,
                ledger: MotorLedger::new(),
                patterns,
                stats,
                dir,
            }
        }
        fn seal(&mut self, word: &str, live: bool) -> u64 {
            let id = self.ledger.append(T0, 1, word.to_string());
            self.rs.poll(&self.ledger, &|_| live);
            id
        }
        /// Take the worker's answers (it is a real thread: wait, bounded).
        fn settle(&mut self, now: u64) {
            for _ in 0..500 {
                self.rs.tick(now, &self.patterns, &self.stats);
                if self.rs.in_flight.is_empty() {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            panic!("the worker never answered");
        }
        fn rows(&self) -> Vec<ReachRow> {
            let (rows, bad) = read_rows(&self.dir.join(crate::reach_store::REACH_FILE));
            assert_eq!(bad, 0);
            rows
        }
    }

    #[test]
    fn a_two_drift_correction_writes_one_row_with_numbers_and_not_the_word() {
        let mut r = Rig::new("two");
        let id = r.seal("govrnmnet", true);
        r.settle(T0 + 1_000);
        r.rs.on_corrected(id, Some("government"), T0 + 2_000);
        let rows = r.rows();
        assert_eq!(rows.len(), 1);
        let row = &rows[0];
        assert_eq!(row.id, id);
        assert_eq!(row.verdict, Verdict::Corrected);
        let d = row.two_drift.as_ref().expect("a two-drift description");
        assert_eq!((d.pattern.as_str(), d.keys.as_str()), ("drop+swap", "ene"));
        assert_eq!(row.ungated_hit, Some(true));
        assert!(row.ungated.as_ref().unwrap().two_step);
        assert!(row.live_lane_would_suggest, "the live flag is recorded");
        assert_eq!(row.n_edit1, 0);
        // The file holds no word at all.
        let text = std::fs::read_to_string(r.dir.join(crate::reach_store::REACH_FILE)).unwrap();
        assert!(
            !text.contains("govrnmnet") && !text.contains("government"),
            "{text}"
        );
        assert!(r.rs.problems().is_empty(), "{:?}", r.rs.problems());
    }

    #[test]
    fn a_one_edit_slip_is_counted_filtered_and_writes_nothing() {
        let mut r = Rig::new("one");
        let id = r.seal("teh", false);
        r.settle(T0 + 1_000);
        r.rs.on_corrected(id, Some("the"), T0 + 2_000);
        assert!(r.rows().is_empty());
        assert_eq!(r.rs.store.problems(0, 0), Vec::<String>::new());
        assert!(r.rs.problems().is_empty());
        let (line, _) = r.rs.store.dump(0, 0);
        assert!(
            line.contains("filtered=1") && line.contains("written=0"),
            "{line}"
        );
    }

    #[test]
    fn any_exactly_two_edit_correction_is_written_even_when_the_reach_picked_a_one_edit_word() {
        // The reach answers `the` (one edit, a real neighbour); the person then
        // corrected to a word two edits away. That miss is exactly what the
        // capture is for, so it is written (hit = false), not filtered.
        assert!(
            reach::two_drift("teh", "tell").is_some(),
            "fixture must be a two-drift"
        );
        let mut r = Rig::new("miss");
        let id = r.seal("teh", false);
        r.settle(T0 + 1_000);
        r.rs.on_corrected(id, Some("tell"), T0 + 2_000);
        let rows = r.rows();
        assert_eq!(rows.len(), 1);
        assert!(!rows[0].ungated.as_ref().unwrap().two_step);
        assert_eq!(rows[0].ungated_hit, Some(false));
        assert!(rows[0].two_drift.is_some());
        assert!(r.rs.problems().is_empty(), "{:?}", r.rs.problems());
    }

    #[test]
    fn the_unanswered_word_window_is_two_minutes() {
        assert_eq!(EXPIRE_MS, 120_000);
    }

    #[test]
    fn an_unanswered_word_is_written_kept_after_the_expiry_and_only_if_it_qualifies() {
        let mut r = Rig::new("kept");
        r.seal("xyzzy", false); // top is two-step: qualifies
        r.seal("teh", false); // one-edit: filtered
        r.settle(T0 + 1_000);
        assert_eq!(r.rs.pending.len(), 2);
        r.rs.tick(T0 + 1_000 + EXPIRE_MS - 1, &r.patterns, &r.stats);
        assert!(r.rows().is_empty(), "not before the expiry");
        r.rs.tick(T0 + 1_000 + EXPIRE_MS, &r.patterns, &r.stats);
        let rows = r.rows();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].verdict, Verdict::Kept);
        assert_eq!(rows[0].ungated_hit, None, "a kept word has no target");
        assert!(r.rs.pending.is_empty());
        assert!(r.rs.problems().is_empty(), "{:?}", r.rs.problems());
    }

    #[test]
    fn a_correction_that_beats_the_worker_is_joined_when_it_answers() {
        let mut r = Rig::new("early");
        let id = r.seal("govrnmnet", false);
        // No tick yet: the answer is still "in flight" from this thread's view.
        r.rs.on_corrected(id, Some("government"), T0 + 5);
        assert!(r.rows().is_empty());
        r.settle(T0 + 1_000);
        assert_eq!(r.rows().len(), 1);
        assert!(r.rs.pending.is_empty() && r.rs.early.is_empty());
        assert!(r.rs.problems().is_empty(), "{:?}", r.rs.problems());
    }

    #[test]
    fn words_out_of_range_are_skipped_by_name_and_reconcile() {
        let mut r = Rig::new("skips");
        for w in ["ab", "it's", "a1bc", "abcdefghijklmno"] {
            r.seal(w, false);
        }
        r.settle(T0 + 1);
        let (line, _) = r.rs.store.dump(0, 0);
        assert!(line.contains("skipped=4"), "{line}");
        for tag in ["too_short:1", "not_letters:2", "too_long:1"] {
            assert!(line.contains(tag), "{tag} in {line}");
        }
        assert!(r.rs.problems().is_empty());
    }

    #[test]
    fn words_sealed_before_the_inputs_exist_are_counted_not_lost() {
        let dir = scratch("noinputs");
        let mut rs = ReachShadow::open(Some(dir));
        let mut ledger = MotorLedger::new();
        ledger.append(T0, 1, "government".into());
        rs.poll(&ledger, &|_| false);
        assert!(rs.store.dump(0, 0).0.contains("no_inputs:1"));
        assert!(rs.problems().is_empty());
    }

    #[test]
    fn a_record_the_ledger_evicted_before_it_was_seen_is_counted() {
        let dir = scratch("evict");
        let mut rs = ReachShadow::open(Some(dir));
        rs.refresh(&WordPatternStore::new(), &StatsLedger::default(), T0);
        let mut ledger = MotorLedger::with_capacity(2);
        ledger.append(T0, 1, "ab".into());
        rs.poll(&ledger, &|_| false); // sees id 1 (cursor set)
        for _ in 0..4 {
            ledger.append(T0, 1, "ab".into());
        }
        rs.poll(&ledger, &|_| false); // 2 and 3 were evicted unseen
        let (line, broken) = rs.store.dump(0, 0);
        assert!(
            line.contains("eligible=5") && line.contains("evicted:2"),
            "{line}"
        );
        assert!(broken.is_none(), "{broken:?}");
    }

    #[test]
    fn an_unknown_record_id_changes_nothing() {
        let mut r = Rig::new("unknown");
        r.rs.on_corrected(424_242, Some("government"), T0);
        assert!(r.rows().is_empty() && r.rs.problems().is_empty());
    }

    /// The break-it case at unit level (PR 4 repeats it on the real helper): when
    /// the data folder cannot be written, the loss is counted and loud.
    #[cfg(unix)]
    #[test]
    fn an_unwritable_folder_is_counted_and_reported_broken() {
        use std::os::unix::fs::PermissionsExt;
        let mut r = Rig::new("ro");
        let id = r.seal("govrnmnet", false);
        r.settle(T0 + 1_000);
        std::fs::set_permissions(&r.dir, std::fs::Permissions::from_mode(0o555)).unwrap();
        r.rs.on_corrected(id, Some("government"), T0 + 2_000);
        let (_, broken) = r.rs.store.dump(0, 0);
        std::fs::set_permissions(&r.dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        let b = broken.expect("a lost row must be reported");
        assert!(b.starts_with("SHADOWREACH_INTEGRITY_BROKEN"), "{b}");
        assert!(r.rows().is_empty());
    }

    // ---------- the no-fire lock (source level) ----------

    fn live_source(file: &str) -> String {
        let text = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("src")
                .join(file),
        )
        .unwrap();
        text.split("#[cfg(test)]\nmod tests")
            .next()
            .unwrap()
            .to_string()
    }

    #[test]
    fn this_module_cannot_reach_the_firing_path() {
        let src = live_source("reach_shadow.rs");
        let code: String = src
            .lines()
            .filter(|l| !l.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n");
        for banned in [
            "PendingSuggestion",
            "pending_suggestion",
            "OutboundCommand",
            "inject",
            "Cue",
            "EVT_",
            ".emit(",
            "AppHandle",
            "tauri",
            "allow_list",
            "correction_enabled",
            "crate::engine::",
        ] {
            // `crate::engine::local_date` (a date label) is the one engine item used.
            let hits: Vec<_> = code
                .match_indices(banned)
                .filter(|(i, _)| {
                    !(banned == "crate::engine::"
                        && code[*i..].starts_with("crate::engine::local_date"))
                })
                .collect();
            assert!(hits.is_empty(), "reach_shadow.rs names {banned}");
        }
        // Nothing public hands a word back to a caller.
        for l in code
            .lines()
            .filter(|l| l.trim_start().starts_with("pub fn "))
        {
            // Only what a function RETURNS matters (inputs may carry the target).
            let ret = l.split("->").nth(1).unwrap_or("");
            assert!(
                !ret.contains("String")
                    && !ret.contains("&str")
                    && !ret.contains("Shadow")
                    && !ret.contains("Top"),
                "{l}"
            );
        }
        // The reach itself runs in exactly one place: the worker.
        assert_eq!(code.matches("reach::shadow(").count(), 1);
        assert!(code.find("reach::shadow(").unwrap() < code.find("impl ReachShadow").unwrap());
    }

    #[test]
    fn the_engine_touches_the_shadow_only_through_the_five_hooks() {
        let eng = live_source("engine.rs");
        let mut methods: Vec<String> = eng
            .match_indices("bubbles.reach.")
            .map(|(i, _)| {
                eng[i + "bubbles.reach.".len()..]
                    .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                    .next()
                    .unwrap()
                    .to_string()
            })
            .collect();
        methods.sort();
        methods.dedup();
        assert_eq!(methods, ["dump", "on_corrected", "poll", "refresh", "tick"]);
        // Each hook sits where it belongs.
        let tick_resolver = eng.split("fn tick_resolver<").nth(1).unwrap();
        let tick_resolver = tick_resolver.split("\nfn flush_motor_map").next().unwrap();
        assert!(tick_resolver.contains("bubbles.reach.poll("), "seal side");
        let corrected = tick_resolver
            .find("let corrected = correction_engine::resolver::post_edit_text")
            .unwrap();
        let join = tick_resolver.find("bubbles.reach.on_corrected(").unwrap();
        assert!(join > corrected, "the join reads the recovered target");
        assert_eq!(
            eng.matches("bubbles.reach.dump();").count(),
            2,
            "both dump sites"
        );
        assert_eq!(eng.matches("bubbles.reach.tick(").count(), 1);
        assert_eq!(
            eng.matches("ReachShadow::open(").count(),
            2,
            "startup and Delete everything"
        );
        // The shadow's lines never mention the firing state.
        for l in eng
            .lines()
            .filter(|l| l.contains("bubbles.reach") || l.contains("reach_shadow"))
        {
            assert!(
                !l.contains("pending_suggestion") && !l.contains("InjectChecked"),
                "{l}"
            );
        }
    }
}
