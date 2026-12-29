//! **Long-word two-drift offer — the worker and its counters.**
//!
//! A long non-word with no real word one edit away and exactly one two edits away
//! (`aplictaion` → `application`) is offered through the ordinary bubble. The check
//! walks about 700 one-edit words and a few hundred thousand two-edit ones, measured
//! at roughly 9 ms (six letters) to 60 ms (fourteen) on this Mac, so it **never runs on
//! the engine loop**: the seal queues a job here, a worker answers, and the engine
//! shows the bubble only if NOTHING has happened since the seal (no key, no caret
//! move, no click — see `engine::LateSeal`). A late answer is dropped, counted, never
//! applied. Nothing here stalls typing.
//!
//! Offer only: this module returns a word to the engine, which runs it through the
//! same gates every other fix passes (competitor stand-down, weld, dead zone, spelling
//! variant, case) and the same bubble. Shift accepts, Esc undoes; nothing is applied
//! silently. Words are in memory for the job only and are never written or logged
//! here; the counters are numbers and fixed labels.
//!
//! **Principle #7.** `checked = prefiltered + busy + submitted`; `submitted = answered
//! + in_flight`; `answered = declined + stale + bubble_up + withheld + offered`. A gap
//! logs `TWODRIFT_INTEGRITY_BROKEN`.

use std::collections::BTreeMap;
use std::sync::mpsc::{channel, Sender};

use correction_engine::{unique_two_edit_target, FireReject, Lexicon};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};

/// Jobs the worker may hold before a new word is skipped (counted `busy`).
const MAX_IN_FLIGHT: u64 = 4;

struct Job {
    seq: u64,
    typed: String,
}

/// The worker's answer. `target` is lowercase; `typed` is echoed so the engine can
/// check it is still the word it queued.
pub struct Answer {
    pub seq: u64,
    pub typed: String,
    pub result: Result<String, FireReject>,
    pub micros: u64,
}

#[derive(Debug, Default, Clone)]
pub struct Counters {
    pub checked: u64,
    pub prefiltered: BTreeMap<&'static str, u64>,
    pub busy: u64,
    pub submitted: u64,
    pub answered: u64,
    pub declined: BTreeMap<&'static str, u64>,
    /// A key, caret move, click or newer word arrived before the answer.
    pub stale: u64,
    /// Another bubble was already up.
    pub bubble_up: u64,
    /// Held back by the competitor stand-down, the weld rule or the dead zone.
    pub withheld: u64,
    /// Shown as a bubble.
    pub offered: u64,
    pub micros_max: u64,
}

#[derive(Default)]
pub struct TwoDriftFire {
    tx: Option<Sender<Job>>,
    pub c: Counters,
}

impl std::fmt::Debug for TwoDriftFire {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TwoDriftFire").field("c", &self.c).finish()
    }
}

impl TwoDriftFire {
    /// Start the worker. Answers come back on the returned receiver, which the engine
    /// loop reads as one more `select!` arm.
    pub fn open() -> (Self, UnboundedReceiver<Answer>) {
        let (jtx, jrx) = channel::<Job>();
        let (atx, arx): (UnboundedSender<Answer>, _) = unbounded_channel();
        let spawned = std::thread::Builder::new()
            .name("two-drift-fire".into())
            .spawn(move || {
                let lex = Lexicon::shared();
                while let Ok(job) = jrx.recv() {
                    let t0 = std::time::Instant::now();
                    let result = unique_two_edit_target(&job.typed, lex);
                    let micros = t0.elapsed().as_micros().min(u64::MAX as u128) as u64;
                    if atx
                        .send(Answer {
                            seq: job.seq,
                            typed: job.typed,
                            result,
                            micros,
                        })
                        .is_err()
                    {
                        return;
                    }
                }
            })
            .is_ok();
        (
            Self {
                tx: spawned.then_some(jtx),
                c: Counters::default(),
            },
            arx,
        )
    }

    /// Count one word and queue it if it is in range. `true` = a job is out and an
    /// answer will come. (The disabled form, `Default`, counts nothing and queues
    /// nothing, like the shadow's.)
    pub fn submit(&mut self, seq: u64, typed: &str) -> bool {
        let Some(tx) = &self.tx else { return false };
        self.c.checked += 1;
        if let Err(r) = correction_engine::two_drift_precheck(typed) {
            *self.c.prefiltered.entry(r.tag()).or_default() += 1;
            return false;
        }
        if self.c.submitted - self.c.answered >= MAX_IN_FLIGHT {
            self.c.busy += 1;
            return false;
        }
        let sent = tx
            .send(Job {
                seq,
                typed: typed.to_owned(),
            })
            .is_ok();
        if sent {
            self.c.submitted += 1;
        } else {
            self.c.busy += 1;
        }
        sent
    }

    /// An answer arrived (always counted, whatever becomes of it).
    pub fn note_answered(&mut self, a: &Answer) {
        self.c.answered += 1;
        self.c.micros_max = self.c.micros_max.max(a.micros);
        if let Err(r) = a.result {
            *self.c.declined.entry(r.tag()).or_default() += 1;
        }
    }
    pub fn note_stale(&mut self) {
        self.c.stale += 1;
    }
    pub fn note_bubble_up(&mut self) {
        self.c.bubble_up += 1;
    }
    pub fn note_withheld(&mut self) {
        self.c.withheld += 1;
    }
    pub fn note_offered(&mut self) {
        self.c.offered += 1;
    }

    /// New run (the funnel's own cadence).
    pub fn reset(&mut self) {
        // Jobs still out will answer into the fresh run; keep the in-flight count.
        let owed = self.c.submitted - self.c.answered;
        self.c = Counters {
            submitted: owed,
            ..Counters::default()
        };
        self.c.checked = owed;
    }

    /// Whether the books balance, or what is off.
    pub fn mismatch(&self) -> Option<String> {
        let c = &self.c;
        let pre: u64 = c.prefiltered.values().sum();
        let dec: u64 = c.declined.values().sum();
        if c.checked != pre + c.busy + c.submitted {
            return Some(format!("checked {} != prefiltered {pre} + busy {} + submitted {}", c.checked, c.busy, c.submitted));
        }
        if c.answered > c.submitted {
            return Some(format!("answered {} > submitted {}", c.answered, c.submitted));
        }
        let handled = dec + c.stale + c.bubble_up + c.withheld + c.offered;
        if c.answered != handled {
            return Some(format!("answered {} != declined {dec} + stale {} + bubble_up {} + withheld {} + offered {}", c.answered, c.stale, c.bubble_up, c.withheld, c.offered));
        }
        None
    }

    pub fn dump(&self) {
        if self.tx.is_none() {
            return;
        }
        let c = &self.c;
        tracing::info!(
            "TWODRIFT_DUMP checked={} prefiltered={:?} busy={} submitted={} answered={} declined={:?} stale={} bubble_up={} withheld={} offered={} micros_max={}",
            c.checked, c.prefiltered, c.busy, c.submitted, c.answered, c.declined, c.stale, c.bubble_up, c.withheld, c.offered, c.micros_max
        );
        if let Some(d) = self.mismatch() {
            tracing::warn!("TWODRIFT_INTEGRITY_BROKEN {d}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drain(rx: &mut UnboundedReceiver<Answer>, n: usize) -> Vec<Answer> {
        let mut out = Vec::new();
        let t0 = std::time::Instant::now();
        while out.len() < n && t0.elapsed().as_secs() < 20 {
            match rx.try_recv() {
                Ok(a) => out.push(a),
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(5)),
            }
        }
        out
    }

    #[test]
    fn the_worker_answers_the_worked_example_and_the_books_balance() {
        let (mut f, mut rx) = TwoDriftFire::open();
        assert!(f.submit(1, "aplictaion"));
        assert!(!f.submit(2, "short"), "five letters is prefiltered, never queued");
        assert!(!f.submit(3, "ab1cdefgh"), "not letters is prefiltered");
        let a = drain(&mut rx, 1).pop().expect("an answer");
        assert_eq!((a.seq, a.typed.as_str()), (1, "aplictaion"));
        assert_eq!(a.result.as_deref().ok(), Some("application"));
        f.note_answered(&a);
        assert!(f.mismatch().is_some(), "an answer nobody handled is a gap");
        f.note_offered();
        assert_eq!(f.mismatch(), None, "{:?}", f.c);
        assert_eq!(f.c.checked, 3);
        assert_eq!(f.c.prefiltered.values().sum::<u64>(), 2);
    }

    #[test]
    fn every_answer_has_exactly_one_fate() {
        let (mut f, mut rx) = TwoDriftFire::open();
        for (i, w) in ["application", "aplictaion", "applicaton"].iter().enumerate() {
            assert!(f.submit(i as u64, w));
        }
        let mut got = drain(&mut rx, 3);
        got.sort_by_key(|a| a.seq);
        for a in &got {
            f.note_answered(a);
        }
        // seq 1 is the only target; the other two decline by name.
        assert_eq!(f.c.declined.get("known_word"), Some(&1));
        assert_eq!(f.c.declined.get("one_edit_neighbour"), Some(&1));
        f.note_stale(); // the target's fate: a key arrived first
        assert_eq!(f.mismatch(), None, "{:?}", f.c);
    }

    #[test]
    fn a_busy_worker_skips_and_counts_never_queues_without_bound() {
        let (mut f, _rx) = TwoDriftFire::open();
        let sent = (0..10).filter(|i| f.submit(*i, "aplictaion")).count();
        assert_eq!(sent as u64, MAX_IN_FLIGHT);
        assert_eq!(f.c.busy, 10 - MAX_IN_FLIGHT);
    }

    #[test]
    fn the_disabled_form_counts_and_queues_nothing() {
        let mut f = TwoDriftFire::default();
        assert!(!f.submit(1, "aplictaion"));
        assert_eq!(f.c.checked, 0);
        assert_eq!(f.mismatch(), None);
    }

    #[test]
    fn this_module_names_no_word_store_and_no_network() {
        let src = include_str!("two_drift_fire.rs");
        let code: String = src.lines().filter(|l| !l.trim_start().starts_with("//")).collect::<Vec<_>>().join("\n");
        for banned in ["std::fs", "File::", "OpenOptions", "tracing::info!(\"TWODRIFT_WORD", "reqwest", "TcpStream"] {
            // the test's own list is in a string literal; skip this very line
            let n = code.matches(banned).count();
            let own = code.matches(&format!("\"{banned}\"")).count();
            assert_eq!(n, own, "two_drift_fire.rs mentions {banned}");
        }
    }
}
