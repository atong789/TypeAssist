//! Typing rhythm: daily timing **numbers** that survive a restart.
//!
//! Per key: how often, how long it is held, and the gap into it. Per word: only
//! totals by length × how common the word is, with the time taken to type it.
//! No word, letter order or sequence is ever stored — a row per word would let
//! lengths in order hint at the text, so words are only ever added into totals.
//!
//! Pure: the caller owns the file and supplies the date.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use volatility_map::{finger_for, Hand};

use crate::motor_baseline::BaselineState;
use crate::MAX_TYPING_INTERVAL_MS;

pub const RHYTHM_VERSION: u32 = 1;

/// Words longer than this share one length bucket.
const LONGEST_LENGTH: usize = 16;

/// Count, sum and sum of squares — enough for a mean and a spread.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stat {
    pub n: u64,
    pub sum_ms: u64,
    pub sq_ms: u64,
}

impl Stat {
    pub fn add(&mut self, ms: u64) {
        self.n += 1;
        self.sum_ms = self.sum_ms.saturating_add(ms);
        self.sq_ms = self.sq_ms.saturating_add(ms.saturating_mul(ms));
    }

    fn merge(&mut self, other: Stat) {
        self.n += other.n;
        self.sum_ms = self.sum_ms.saturating_add(other.sum_ms);
        self.sq_ms = self.sq_ms.saturating_add(other.sq_ms);
    }

    pub fn mean(&self) -> Option<f64> {
        (self.n > 0).then(|| self.sum_ms as f64 / self.n as f64)
    }

    /// Standard deviation.
    pub fn spread(&self) -> Option<f64> {
        let mean = self.mean()?;
        Some((self.sq_ms as f64 / self.n as f64 - mean * mean).max(0.0).sqrt())
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyRhythm {
    /// Press to release.
    pub hold: Stat,
    /// Release of the previous key to release of this one. Pauses are left out.
    pub gap: Stat,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DayRhythm {
    pub date: String,
    #[serde(default)]
    pub keys: BTreeMap<String, KeyRhythm>,
    /// `"<length>:<commonness>"` → time from first key down to last key up.
    #[serde(default)]
    pub words: BTreeMap<String, Stat>,
}

impl DayRhythm {
    /// Left and right hand totals, worked out from the keys when read.
    pub fn hands(&self) -> (KeyRhythm, KeyRhythm) {
        let (mut left, mut right) = (KeyRhythm::default(), KeyRhythm::default());
        for (key, k) in &self.keys {
            let side = match finger_for(key) {
                Some((Hand::Left, _)) => &mut left,
                Some((Hand::Right, _)) => &mut right,
                None => continue,
            };
            side.hold.merge(k.hold);
            side.gap.merge(k.gap);
        }
        (left, right)
    }
}

/// What is saved.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RhythmFile {
    pub version: u32,
    #[serde(default)]
    pub days: Vec<DayRhythm>,
    /// The running per-key baseline, so it resumes after a restart.
    #[serde(default)]
    pub baseline: BaselineState,
}

impl Default for RhythmFile {
    fn default() -> Self {
        Self {
            version: RHYTHM_VERSION,
            days: Vec::new(),
            baseline: BaselineState::default(),
        }
    }
}

/// Recorded versus left out, per run (Principle #7).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RhythmCounts {
    pub keys_offered: u64,
    pub keys_recorded: u64,
    /// No press/release timing: pasted or synthetic.
    pub keys_untimed: u64,
    /// Not on the typing keyboard.
    pub keys_unmapped: u64,
    pub gaps_dropped_pause: u64,
    pub words_offered: u64,
    pub words_recorded: u64,
    /// A pause, caret move or untimed key broke the word's timing.
    pub words_interrupted: u64,
    /// What was timed doesn't match the word that was sealed (an edit).
    pub words_mismatched: u64,
}

impl RhythmCounts {
    pub fn reconciles(&self) -> bool {
        self.keys_offered == self.keys_recorded + self.keys_untimed + self.keys_unmapped
            && self.words_offered
                == self.words_recorded + self.words_interrupted + self.words_mismatched
    }
}

#[derive(Debug, Clone, Copy)]
struct Span {
    start_ms: u64,
    end_ms: u64,
    chars: usize,
    broken: bool,
}

#[derive(Debug, Default)]
pub struct Rhythm {
    pub file: RhythmFile,
    pub counts: RhythmCounts,
    previous_release_ms: Option<u64>,
    /// The word being typed.
    open: Option<Span>,
    /// The word a boundary key just closed, waiting for the tokenizer.
    closed: Option<Span>,
    unsaved: bool,
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '\'' | '’')
}

impl Rhythm {
    pub fn from_file(file: RhythmFile) -> Self {
        Self {
            file,
            ..Self::default()
        }
    }

    pub fn has_unsaved(&self) -> bool {
        self.unsaved
    }

    pub fn mark_saved(&mut self) {
        self.unsaved = false;
    }

    fn day(&mut self, date: &str) -> &mut DayRhythm {
        if self.file.days.last().map(|d| d.date.as_str()) != Some(date) {
            // A clock set backwards reuses that date's row.
            if let Some(i) = self.file.days.iter().position(|d| d.date == date) {
                return &mut self.file.days[i];
            }
            self.file.days.push(DayRhythm {
                date: date.to_string(),
                ..DayRhythm::default()
            });
        }
        let last = self.file.days.len() - 1;
        &mut self.file.days[last]
    }

    /// One typed character. Call only for real typing — never for echoed
    /// injections, shortcuts or navigation keys.
    pub fn key(&mut self, date: &str, key: &str, release_ms: u64, dwell_ms: u32) {
        self.counts.keys_offered += 1;
        let mut chars = key.chars();
        let single = match (chars.next(), chars.next()) {
            (Some(c), None) => Some(c),
            _ => None,
        };
        let in_word = single.is_some_and(is_word_char);
        if !in_word {
            if let Some(span) = self.open.take() {
                self.closed = Some(span);
            }
        }
        if dwell_ms == 0 {
            self.counts.keys_untimed += 1;
            self.previous_release_ms = None;
            if in_word {
                self.open_at(release_ms, release_ms).broken = true;
            }
            return;
        }
        let gap = self
            .previous_release_ms
            .replace(release_ms)
            .map(|p| release_ms.saturating_sub(p));
        let paused = gap.is_some_and(|g| g > MAX_TYPING_INTERVAL_MS);
        if paused {
            self.counts.gaps_dropped_pause += 1;
        }
        if in_word {
            let down = release_ms.saturating_sub(u64::from(dwell_ms));
            let span = self.open_at(down, release_ms);
            if paused && span.chars > 1 {
                span.broken = true;
            }
        }
        let name = single.map(|c| c.to_lowercase().to_string());
        let Some(name) = name.filter(|n| finger_for(n).is_some()) else {
            self.counts.keys_unmapped += 1;
            return;
        };
        let entry = self.day(date).keys.entry(name).or_default();
        entry.hold.add(u64::from(dwell_ms));
        if let Some(g) = gap.filter(|_| !paused) {
            entry.gap.add(g);
        }
        self.counts.keys_recorded += 1;
        self.unsaved = true;
    }

    fn open_at(&mut self, down_ms: u64, release_ms: u64) -> &mut Span {
        let span = self.open.get_or_insert(Span {
            start_ms: down_ms,
            end_ms: release_ms,
            chars: 0,
            broken: false,
        });
        span.chars += 1;
        span.end_ms = release_ms;
        span
    }

    /// Backspace: the correction counts toward the word's time, but the gap
    /// into the next key is not a typing gap.
    pub fn backspace(&mut self) {
        self.previous_release_ms = None;
        if let Some(span) = self.open.as_mut() {
            span.chars = span.chars.saturating_sub(1);
            if span.chars == 0 {
                self.open = None;
            }
        }
    }

    /// The caret moved, the line was reset or a shortcut ran.
    pub fn interrupt(&mut self) {
        self.previous_release_ms = None;
        self.closed = None;
        if let Some(span) = self.open.as_mut() {
            span.broken = true;
        }
    }

    /// The tokenizer sealed a typed word of `length` characters. Only the
    /// numbers arrive here — never the word.
    pub fn word_sealed(&mut self, date: &str, length: usize, commonness: &str) {
        self.counts.words_offered += 1;
        match self.closed.take() {
            None => self.counts.words_interrupted += 1,
            Some(s) if s.broken => self.counts.words_interrupted += 1,
            Some(s) if s.chars != length => self.counts.words_mismatched += 1,
            Some(s) => {
                let len = if length >= LONGEST_LENGTH {
                    format!("{LONGEST_LENGTH}+")
                } else {
                    length.to_string()
                };
                self.day(date)
                    .words
                    .entry(format!("{len}:{commonness}"))
                    .or_default()
                    .add(s.end_ms.saturating_sub(s.start_ms));
                self.counts.words_recorded += 1;
                self.unsaved = true;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: &str = "2026-12-01";

    fn type_text(r: &mut Rhythm, text: &str, mut at: u64) -> u64 {
        for c in text.chars() {
            at += 200;
            r.key(DAY, &c.to_string(), at, 80);
        }
        at
    }

    #[test]
    fn keys_record_hold_gap_and_spread() {
        let mut r = Rhythm::default();
        r.key(DAY, "a", 1_000, 100);
        r.key(DAY, "a", 1_200, 60);
        let a = r.file.days[0].keys["a"];
        assert_eq!((a.hold.n, a.hold.mean()), (2, Some(80.0)));
        assert_eq!((a.gap.n, a.gap.mean()), (1, Some(200.0)));
        assert_eq!(a.hold.spread(), Some(20.0));
    }

    #[test]
    fn a_word_is_a_length_a_bucket_and_a_time() {
        let mut r = Rhythm::default();
        type_text(&mut r, "The ", 0);
        r.word_sealed(DAY, 3, "very_common");
        // First key down at 120, last letter up at 600.
        let s = r.file.days[0].words["3:very_common"];
        assert_eq!((s.n, s.sum_ms), (1, 480));
        assert!(r.counts.reconciles());
    }

    #[test]
    fn pauses_edits_and_pastes_are_counted_not_recorded() {
        let mut r = Rhythm::default();
        let at = type_text(&mut r, "th", 0);
        r.key(DAY, "e", at + 9_000, 80); // pause inside the word
        r.key(DAY, " ", at + 9_200, 80);
        r.word_sealed(DAY, 3, "common");
        let at = type_text(&mut r, "cat", at + 10_000);
        r.interrupt(); // caret moved
        type_text(&mut r, " ", at);
        r.word_sealed(DAY, 3, "common");
        r.key(DAY, "x", 90_000, 0); // pasted
        type_text(&mut r, " ", 90_000);
        r.word_sealed(DAY, 1, "common");
        type_text(&mut r, "dog ", 95_000);
        r.word_sealed(DAY, 5, "common"); // sealed word differs from what was timed
        assert!(r.file.days[0].words.is_empty());
        // The long gap into "e" is left out of the key's gaps.
        assert_eq!(r.file.days[0].keys["e"].gap.n, 0);
        assert_eq!((r.counts.words_interrupted, r.counts.words_mismatched), (3, 1));
        assert!(r.counts.gaps_dropped_pause >= 1 && r.counts.keys_untimed == 1);
        assert!(r.counts.reconciles());
    }

    #[test]
    fn a_correction_counts_toward_the_word_but_not_the_next_gap() {
        let mut r = Rhythm::default();
        let at = type_text(&mut r, "cay", 0);
        r.backspace();
        type_text(&mut r, "t ", at + 300);
        r.word_sealed(DAY, 3, "common");
        assert_eq!(r.file.days[0].words["3:common"].n, 1);
        assert_eq!(r.file.days[0].keys["t"].gap.n, 0);
    }

    #[test]
    fn hands_are_summed_from_keys() {
        let mut r = Rhythm::default();
        type_text(&mut r, "asjk", 0);
        let (left, right) = r.file.days[0].hands();
        assert_eq!((left.hold.n, right.hold.n), (2, 2));
    }

    #[test]
    fn each_date_has_one_row() {
        let mut r = Rhythm::default();
        r.key("2026-12-01", "a", 100, 50);
        r.key("2026-12-02", "a", 200, 50);
        r.key("2026-12-01", "a", 300, 50);
        assert_eq!(r.file.days.len(), 2);
        assert_eq!(r.file.days[0].keys["a"].hold.n, 2);
    }
}
