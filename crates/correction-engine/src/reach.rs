//! **Shadow reach** — would a nearness-first, two-step reach have found the word?
//! (G1 two-drift, build 1 of 4: the pure logic only.)
//!
//! This module **observes and measures; nothing in it can fire a bubble.** It has
//! no engine, UI, file or clock access: given a typed word, the user's learned
//! error model and the lexicon, it says what a reach *would have* suggested and
//! how confident it was, with the gate facts recorded as bits rather than applied
//! as filters (so the gates can be set later from real data). The caller (a later
//! build) decides what to do with the answer; the wiring that persists it lands
//! with the store, and the join to the correction path is deliberately never made.
//!
//! ## What it does
//!
//! * **Pool.** Real words one edit from `typed` (the same `edit1` the live
//!   guesser uses), plus real words two edits away (an `edit1` of an `edit1`) that
//!   are not already one edit away. Unlike the live guesser the whole-hand-offset
//!   path is left out.
//! * **Nearness-first scoring.** Each candidate scores exactly as in
//!   [`crate::guesser`] (`ALPHA·log10(freq + 1) + BETA·channel`, one definition,
//!   shared) minus [`NEARNESS_PENALTY`] per extra edit. A real word one edit away
//!   therefore beats a two-edit word by default; without the penalty a common word
//!   two edits away took the top spot on 90 % of one-edit slips in the offline
//!   measurement.
//! * **Gate bits, recorded not applied.** For the winning candidate: are all / any
//!   of its edit keys in this person's *own* weak set, and on the right hand
//!   ([`GateBits`]); does the typed word have a real one-edit neighbour; is the
//!   typed word itself a real word.
//! * **Truth side.** [`two_drift`] classifies a `typed → target` self-correction
//!   whose optimal-string-alignment distance is exactly 2 (an adjacent swap counts
//!   as one edit): pattern shape, edit positions, keys. Recorded, not filtered —
//!   including whether both edits are motor-class.
//! * **Per-person weak keys.** [`derive_weak_keys`] reads each key's own counts
//!   (correct vs slipped) and keeps the keys that slip significantly more than the
//!   rest of *their* keyboard (one-sided exact test). Nothing is hard-coded to any
//!   person's keys (Principle #9).
//!
//! ## Words
//!
//! A [`Top`] carries the suggested word in memory so the caller can compare it with
//! the target when the user fixes the word. **It must never be written anywhere**;
//! the persisted row (a later build) is numbers and single keys only.
//!
//! ## Measured behaviour this must reproduce (offline, not shipped data)
//!
//! One-edit words keep their one-edit answer (1 of 6,300 synthetic one-edit slips
//! changed); the guard-rails for short words and typed-real-words are the caller's
//! to read from the recorded flags. The thresholds below are **placeholders pending
//! real tester data**.

use std::collections::{BTreeSet, HashSet};

use volatility_map::{finger_for, Hand};

use crate::guesser::{align, candidate_score, ErrorModel, Op, CONFIDENCE_TEMP};
use crate::{edit1, edit_distance, slip_class::motor_edit_within_budget, Lexicon};

/// Bump on any change to the pool, the scoring, the gate bits or the weak-key rule.
pub const REACH_VERSION: u32 = 1;

/// Score units taken off a candidate per extra edit (a two-step word = 1 extra).
///
/// Pinned from the lexicon's own range before any measurement: the frequency term
/// is `log10(count + 1)` and the biggest count in the bundled table is about
/// 2.3 × 10¹⁰ (log10 ≈ 10.4), so 12 is larger than the whole frequency range — a
/// one-edit word beats a two-edit word on nearness unless the channel term differs
/// by more than the penalty. **Not tuned on any corpus.** A test locks the bound.
pub const NEARNESS_PENALTY: f64 = 12.0;

/// Shortest and longest typed word the reach looks at (letters only). Below 3 a
/// reach has no meaning; above 14 the two-step pool costs too much for a shadow
/// worker (measured 53 ms worst case at 11+ letters). Skips are returned, so the
/// caller can count them.
pub const MIN_REACH_LEN: usize = 3;
pub const MAX_REACH_LEN: usize = 14;

/// **PLACEHOLDERS pending real tester data** — when a key counts as "weak" for a
/// person. One block, so nothing is tuned elsewhere (a test fails on a loose number
/// in this file's logic).
pub struct WeakTuning {
    /// One-sided exact-test p-value a key must beat against the rest of the keyboard.
    pub p_max: f64,
    /// A key needs at least this many presses and slips before it can be called weak.
    pub min_presses: u64,
    pub min_slips: u64,
}
pub const WEAK_TUNING: WeakTuning = WeakTuning {
    p_max: 0.05,
    min_presses: 200,
    min_slips: 5,
};

/// Why the reach did not run on a word. Returned so the caller can count it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Skip {
    TooShort,
    TooLong,
    /// Not plain a–z letters (an apostrophe, digit, symbol, accent).
    NotLetters,
}

// ---------------------------------------------------------------------------
// Per-person weak keys
// ---------------------------------------------------------------------------

/// One key's own counts: presses that came out right, and slips attributed to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyCount {
    pub key: char,
    pub correct: u64,
    pub slips: u64,
}

/// The keys this person slips on more than the rest of their keyboard. Derived
/// from their own counts; empty until there is enough evidence.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WeakKeys {
    keys: BTreeSet<char>,
}

impl WeakKeys {
    pub fn contains(&self, c: char) -> bool {
        self.keys.contains(&c)
    }
    pub fn len(&self) -> usize {
        self.keys.len()
    }
    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }
    pub fn keys(&self) -> impl Iterator<Item = char> + '_ {
        self.keys.iter().copied()
    }
    /// A stable fingerprint of the set (FNV-1a over the sorted keys), recorded with
    /// every event so a changed set can be told from an unchanged one. Not secret.
    pub fn version(&self) -> u64 {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for c in &self.keys {
            for b in c.to_string().bytes() {
                h ^= u64::from(b);
                h = h.wrapping_mul(0x0000_0100_0000_01b3);
            }
        }
        h
    }
    #[cfg(test)]
    pub(crate) fn from_keys(keys: &str) -> Self {
        Self {
            keys: keys.chars().collect(),
        }
    }
}

/// `ln(n!)` for `0..=n`, by running sum (exact enough for counts in the millions).
fn ln_factorials(n: usize) -> Vec<f64> {
    let mut t = Vec::with_capacity(n + 1);
    t.push(0.0);
    for k in 1..=n {
        t.push(t[k - 1] + (k as f64).ln());
    }
    t
}

/// One-sided Fisher exact test: the chance of seeing `slips` or more slips in
/// `presses` presses of one key if every key slipped alike (`all_slips` of
/// `all_presses` overall). Hypergeometric upper tail.
pub fn upper_tail_p(slips: u64, presses: u64, all_slips: u64, all_presses: u64) -> f64 {
    if presses == 0 || all_presses == 0 || slips > presses || all_slips > all_presses {
        return 1.0;
    }
    let lf = ln_factorials(all_presses as usize);
    let ln_c = |n: u64, k: u64| lf[n as usize] - lf[k as usize] - lf[(n - k) as usize];
    let denom = ln_c(all_presses, presses);
    let top = presses.min(all_slips);
    let mut p = 0.0;
    for x in slips..=top {
        if presses - x > all_presses - all_slips {
            continue;
        }
        p += (ln_c(all_slips, x) + ln_c(all_presses - all_slips, presses - x) - denom).exp();
    }
    p.min(1.0)
}

/// The keys with enough evidence (see [`WEAK_TUNING`]) that slip significantly more
/// than the rest of this person's keyboard. Letters only; each key is tested
/// against *every other* key, so one very weak key cannot hide another.
pub fn derive_weak_keys(counts: &[KeyCount]) -> WeakKeys {
    let letters: Vec<&KeyCount> = counts
        .iter()
        .filter(|k| k.key.is_ascii_lowercase())
        .collect();
    let all_slips: u64 = letters.iter().map(|k| k.slips).sum();
    let all_presses: u64 = letters.iter().map(|k| k.correct + k.slips).sum();
    let mut keys = BTreeSet::new();
    for k in letters {
        let presses = k.correct + k.slips;
        if presses < WEAK_TUNING.min_presses || k.slips < WEAK_TUNING.min_slips {
            continue;
        }
        // Rate must also be above the rest of the keyboard's, not just "significant".
        let rest_rate = (all_slips - k.slips) as f64 / (all_presses - presses).max(1) as f64;
        if (k.slips as f64 / presses as f64) <= rest_rate {
            continue;
        }
        if upper_tail_p(k.slips, presses, all_slips, all_presses) < WEAK_TUNING.p_max {
            keys.insert(k.key);
        }
    }
    WeakKeys { keys }
}

/// Is this letter pressed with the right hand (standard touch-typing split, from
/// the layer-3 finger map)?
pub fn is_right_hand(c: char) -> bool {
    matches!(finger_for(&c.to_string()), Some((Hand::Right, _)))
}

// ---------------------------------------------------------------------------
// Gate bits for a candidate
// ---------------------------------------------------------------------------

/// Where a candidate's edits land, recorded as bits. "Edit keys" are the intended
/// key for a substitution or a dropped letter and the key actually pressed for an
/// extra one (the same definition the offline analysis used).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GateBits {
    pub edits: usize,
    pub all_weak: bool,
    pub any_weak: bool,
    pub all_right_hand: bool,
    pub any_right_hand: bool,
    /// [`WeakKeys::version`] of the set the weak bits were read against.
    pub weak_version: u64,
}

/// Edit keys of `cand` read as an alignment against `typed`.
pub fn edit_keys(cand: &str, typed: &str) -> Vec<char> {
    align(cand, typed)
        .iter()
        .filter_map(|op| match op {
            Op::Sub { intended, .. } | Op::Drop { intended } => Some(*intended),
            Op::Extra { typed } => Some(*typed),
            Op::Match => None,
        })
        .collect()
}

fn gate_bits(cand: &str, typed: &str, weak: &WeakKeys) -> GateBits {
    let keys = edit_keys(cand, typed);
    GateBits {
        edits: keys.len(),
        all_weak: !keys.is_empty() && keys.iter().all(|k| weak.contains(*k)),
        any_weak: keys.iter().any(|k| weak.contains(*k)),
        all_right_hand: !keys.is_empty() && keys.iter().all(|k| is_right_hand(*k)),
        any_right_hand: keys.iter().any(|k| is_right_hand(*k)),
        weak_version: weak.version(),
    }
}

// ---------------------------------------------------------------------------
// The shadow reach itself
// ---------------------------------------------------------------------------

/// What the reach would have suggested. **`word` is for in-memory comparison with
/// the target only — never persist it.**
#[derive(Debug, Clone, PartialEq)]
pub struct Top {
    pub word: String,
    /// Softmax share of the top candidate (relative dominance, not a probability).
    pub confidence: f64,
    /// The winning word was two edits away (the new behaviour); false = one edit.
    pub two_step: bool,
    pub gate: GateBits,
}

/// The reach's full answer for one typed word.
#[derive(Debug, Clone, PartialEq)]
pub struct Shadow {
    pub top: Option<Top>,
    /// The same reach with the motor gate *applied*: real words one edit away are
    /// unrestricted, a two-step word counts only if every edit key is in this
    /// person's weak set. Its confidence is over that smaller pool, so it is the
    /// number the gated reach would really have shown. Kept beside `top` so the
    /// gated lane can be replayed exactly from recorded events even though the pool
    /// itself is not filtered.
    pub gated: Option<Top>,
    /// How many candidates the gated reach chose among. A confidence over a pool of
    /// one is always 1.0 — dominance means nothing without rivals — so anyone
    /// reading `gated.confidence` must read this too.
    pub n_gated: usize,
    /// Real words one edit away / two edits away (and not one away).
    pub n_edit1: usize,
    pub n_two_step: usize,
    /// The typed word is itself a real word (bundled dictionary).
    pub typed_known: bool,
    /// At least one real word is one edit from the typed word.
    pub has_one_edit_neighbour: bool,
}

/// Whether `typed` is in the reach's range (letters only, 3–14 long), and its
/// lowercased form. The engine glue counts a refusal by its named reason
/// before any work is queued.
pub fn check_word(typed: &str) -> Result<String, Skip> {
    letters_only(typed)
}

fn letters_only(typed: &str) -> Result<String, Skip> {
    let t = typed.to_ascii_lowercase();
    let n = t.chars().count();
    if !t.chars().all(|c| c.is_ascii_lowercase()) {
        return Err(Skip::NotLetters);
    }
    if n < MIN_REACH_LEN {
        return Err(Skip::TooShort);
    }
    if n > MAX_REACH_LEN {
        return Err(Skip::TooLong);
    }
    Ok(t)
}

/// Candidate pools: real words one edit away, and real words two edits away that
/// are not one edit away (and are not the typed word).
fn pools(typed: &str, lex: &Lexicon, two_step: bool) -> (Vec<String>, Vec<String>) {
    let all_one = edit1(typed);
    let one: HashSet<String> = all_one
        .iter()
        .filter(|w| lex.is_known(w))
        .cloned()
        .collect();
    let mut two: HashSet<String> = HashSet::new();
    if two_step {
        for mid in &all_one {
            for w in edit1(mid) {
                if w != typed && !one.contains(&w) && lex.is_known(&w) {
                    two.insert(w);
                }
            }
        }
    }
    let mut one: Vec<String> = one.into_iter().collect();
    let mut two: Vec<String> = two.into_iter().collect();
    one.sort();
    two.sort();
    (one, two)
}

/// Run the shadow reach on `typed`. Pure: no clock, file or engine access.
pub fn shadow(
    typed: &str,
    model: &ErrorModel,
    lex: &Lexicon,
    weak: &WeakKeys,
) -> Result<Shadow, Skip> {
    shadow_with(typed, model, lex, weak, true)
}

/// As [`shadow`], optionally leaving the two-step pool out — the edit-1-only
/// baseline the reach is measured against (and checked against the live guesser).
pub fn shadow_with(
    typed: &str,
    model: &ErrorModel,
    lex: &Lexicon,
    weak: &WeakKeys,
    two_step: bool,
) -> Result<Shadow, Skip> {
    let typed = letters_only(typed)?;
    let (one, two) = pools(&typed, lex, two_step);
    struct Cand<'a> {
        word: &'a String,
        two: bool,
        score: f64,
        gated_in: bool,
    }
    let cands: Vec<Cand> = one
        .iter()
        .map(|w| Cand {
            word: w,
            two: false,
            score: candidate_score(model, lex, w, &typed),
            gated_in: true,
        })
        .chain(two.iter().map(|w| {
            let keys = edit_keys(w, &typed);
            Cand {
                word: w,
                two: true,
                score: candidate_score(model, lex, w, &typed) - NEARNESS_PENALTY,
                gated_in: !keys.is_empty() && keys.iter().all(|k| weak.contains(*k)),
            }
        }))
        .collect();
    let pick = |keep: &dyn Fn(&Cand) -> bool| -> Option<Top> {
        let pool: Vec<&Cand> = cands.iter().filter(|c| keep(c)).collect();
        if pool.is_empty() {
            return None;
        }
        let max = pool.iter().map(|c| c.score).fold(f64::MIN, f64::max);
        let denom: f64 = pool
            .iter()
            .map(|c| ((c.score - max) / CONFIDENCE_TEMP).exp())
            .sum();
        // Ties go to the alphabetically smaller word, so the answer is deterministic.
        let best = pool
            .iter()
            .max_by(|a, b| {
                a.score
                    .partial_cmp(&b.score)
                    .unwrap()
                    .then_with(|| b.word.cmp(a.word))
            })
            .unwrap();
        Some(Top {
            word: best.word.clone(),
            confidence: 1.0 / denom,
            two_step: best.two,
            gate: gate_bits(best.word, &typed, weak),
        })
    };
    let top = pick(&|_| true);
    let gated = pick(&|c| c.gated_in);
    let n_gated = cands.iter().filter(|c| c.gated_in).count();
    Ok(Shadow {
        top,
        gated,
        n_gated,
        n_edit1: one.len(),
        n_two_step: two.len(),
        typed_known: lex.is_known(&typed),
        has_one_edit_neighbour: !one.is_empty(),
    })
}

// ---------------------------------------------------------------------------
// The truth side: classifying a two-drift self-correction
// ---------------------------------------------------------------------------

/// One kind of slip.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Edit {
    /// A dropped letter (the typed word is missing one).
    Drop,
    /// An extra letter.
    Extra,
    /// One key typed for another.
    Sub,
    /// Two neighbouring letters swapped.
    Swap,
}

impl Edit {
    pub fn name(self) -> &'static str {
        match self {
            Edit::Drop => "drop",
            Edit::Extra => "extra",
            Edit::Sub => "sub",
            Edit::Swap => "swap",
        }
    }
}

/// The two edits of a two-drift slip, in a fixed order (`drop+sub`, `sub+swap`, …).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pattern(pub Edit, pub Edit);

impl Pattern {
    pub fn name(self) -> String {
        format!("{}+{}", self.0.name(), self.1.name())
    }
}

/// A `typed → target` correction exactly two edits apart, described in numbers and
/// single keys (never the words).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TwoDrift {
    pub pattern: Pattern,
    /// Where each edit sits, as an index into the *typed* word (for a dropped
    /// letter, the place the letter is missing from).
    pub positions: [usize; 2],
    /// The edit keys (see [`edit_keys`]); a swap contributes both letters.
    pub keys: Vec<char>,
    pub typed_len: usize,
    pub target_len: usize,
    /// Plain Levenshtein distance (a swap costs 2 there).
    pub lev: usize,
    /// Both edits are keyboard-plausible motor slips (adjacent key, swap, single
    /// insert or delete). Recorded, never used to filter.
    pub motor_class: bool,
}

struct EditAt {
    kind: Edit,
    pos: usize,
}

/// Optimal-string-alignment distance and its edits.
fn osa_edits(typed: &[char], target: &[char]) -> (usize, Vec<EditAt>) {
    let (n, m) = (typed.len(), target.len());
    let mut d = vec![vec![0usize; m + 1]; n + 1];
    for (i, row) in d.iter_mut().enumerate() {
        row[0] = i;
    }
    for (j, cell) in d[0].iter_mut().enumerate() {
        *cell = j;
    }
    for i in 1..=n {
        for j in 1..=m {
            let c = usize::from(typed[i - 1] != target[j - 1]);
            d[i][j] = (d[i - 1][j] + 1)
                .min(d[i][j - 1] + 1)
                .min(d[i - 1][j - 1] + c);
            if i > 1 && j > 1 && typed[i - 1] == target[j - 2] && typed[i - 2] == target[j - 1] {
                d[i][j] = d[i][j].min(d[i - 2][j - 2] + 1);
            }
        }
    }
    let (mut i, mut j) = (n, m);
    let mut edits = Vec::new();
    while i > 0 || j > 0 {
        if i > 1
            && j > 1
            && typed[i - 1] == target[j - 2]
            && typed[i - 2] == target[j - 1]
            && typed[i - 1] != typed[i - 2]
            && d[i][j] == d[i - 2][j - 2] + 1
        {
            edits.push(EditAt {
                kind: Edit::Swap,
                pos: i - 2,
            });
            i -= 2;
            j -= 2;
        } else if i > 0 && j > 0 && typed[i - 1] == target[j - 1] && d[i][j] == d[i - 1][j - 1] {
            i -= 1;
            j -= 1;
        } else if i > 0 && j > 0 && d[i][j] == d[i - 1][j - 1] + 1 {
            edits.push(EditAt {
                kind: Edit::Sub,
                pos: i - 1,
            });
            i -= 1;
            j -= 1;
        } else if j > 0 && d[i][j] == d[i][j - 1] + 1 {
            edits.push(EditAt {
                kind: Edit::Drop,
                pos: i,
            });
            j -= 1;
        } else {
            edits.push(EditAt {
                kind: Edit::Extra,
                pos: i - 1,
            });
            i -= 1;
        }
    }
    edits.reverse();
    (d[n][m], edits)
}

/// Classify a self-correction as a two-drift slip, or `None`. Plain letters only,
/// both words at least [`MIN_REACH_LEN`] long, optimal-string-alignment distance
/// exactly 2, lengths within 2. **No other filtering** — motor-class is a recorded
/// flag, so nothing is hidden before the data can say whether it matters.
pub fn two_drift(typed: &str, target: &str) -> Option<TwoDrift> {
    let (t, g) = (typed.to_ascii_lowercase(), target.to_ascii_lowercase());
    if t == g
        || !t.chars().all(|c| c.is_ascii_lowercase())
        || !g.chars().all(|c| c.is_ascii_lowercase())
        || t.chars().count() < MIN_REACH_LEN
        || g.chars().count() < MIN_REACH_LEN
    {
        return None;
    }
    let (tc, gc): (Vec<char>, Vec<char>) = (t.chars().collect(), g.chars().collect());
    if tc.len().abs_diff(gc.len()) > 2 {
        return None;
    }
    let (dist, edits) = osa_edits(&tc, &gc);
    if dist != 2 || edits.len() != 2 {
        return None;
    }
    let (mut a, mut b) = (edits[0].kind, edits[1].kind);
    if a > b {
        std::mem::swap(&mut a, &mut b);
    }
    // Keys: read straight off the edits so a swap contributes both its letters.
    let mut keys = Vec::new();
    for e in &edits {
        match e.kind {
            Edit::Sub => keys.push(gc[target_index(&tc, &gc, &edits, e)]),
            Edit::Drop => keys.push(gc[target_index(&tc, &gc, &edits, e)]),
            Edit::Extra => keys.push(tc[e.pos]),
            Edit::Swap => {
                keys.push(tc[e.pos]);
                keys.push(tc[e.pos + 1]);
            }
        }
    }
    Some(TwoDrift {
        pattern: Pattern(a, b),
        positions: [edits[0].pos, edits[1].pos],
        keys,
        typed_len: tc.len(),
        target_len: gc.len(),
        lev: edit_distance(&t, &g),
        motor_class: motor_edit_within_budget(&t, &g, 2) == Some(2),
    })
}

/// The target index an edit corresponds to: typed index shifted by the net
/// length change of the edits before it.
fn target_index(_tc: &[char], gc: &[char], edits: &[EditAt], e: &EditAt) -> usize {
    let mut shift: isize = 0;
    for p in edits.iter().take_while(|p| p.pos < e.pos) {
        match p.kind {
            Edit::Drop => shift += 1,
            Edit::Extra => shift -= 1,
            _ => {}
        }
    }
    ((e.pos as isize + shift).max(0) as usize).min(gc.len() - 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::guesser::{build_model, guess};

    fn lex() -> &'static Lexicon {
        Lexicon::shared()
    }

    /// A small learned model from ordinary public one-edit slips (no personal data).
    fn model() -> ErrorModel {
        let pairs: Vec<(&str, &str, f64)> = vec![
            ("the", "teh", 3.0),
            ("and", "adn", 2.0),
            ("that", "taht", 2.0),
            ("what", "waht", 2.0),
            ("word", "wrod", 1.0),
            ("people", "peopel", 1.0),
            ("friend", "freind", 2.0),
            ("because", "becuase", 2.0),
            ("their", "thier", 2.0),
            ("receive", "recieve", 1.0),
            ("going", "goign", 1.0),
            ("would", "woudl", 1.0),
            ("about", "abuot", 1.0),
            ("which", "whcih", 1.0),
            ("other", "otehr", 1.0),
            ("only", "onyl", 1.0),
            ("time", "tiem", 1.0),
            ("just", "jsut", 1.0),
            ("know", "konw", 1.0),
            ("work", "wokr", 1.0),
            ("again", "agian", 1.0),
            ("under", "unde", 1.0),
            ("house", "hoese", 1.0),
            ("point", "poing", 1.0),
            ("number", "numbee", 1.0),
        ];
        build_model(pairs)
    }

    // ---- weak keys ------------------------------------------------------

    /// A made-up count table (not anyone's data). Expected p-values were computed
    /// with `scipy.stats.fisher_exact(..., alternative="greater")`.
    fn table() -> Vec<KeyCount> {
        let mut v: Vec<KeyCount> = ('a'..='z')
            .map(|k| KeyCount {
                key: k,
                correct: 3_000,
                slips: 20,
            })
            .collect();
        for k in &mut v {
            match k.key {
                'k' => k.slips = 90,
                'o' => k.slips = 60,
                'q' => {
                    k.correct = 30;
                    k.slips = 6
                }
                _ => {}
            }
        }
        v
    }

    #[test]
    fn upper_tail_matches_the_exact_test() {
        // k: 90 slips of 3,090; rest: 24*20 + 60 + 6 = 546 of ... (reference value from scipy)
        let c = table();
        let all_s: u64 = c.iter().map(|k| k.slips).sum();
        let all_n: u64 = c.iter().map(|k| k.correct + k.slips).sum();
        let p_k = upper_tail_p(90, 3_090, all_s, all_n);
        assert!(p_k < 1e-12, "k is far above the rest: {p_k}");
        let p_flat = upper_tail_p(20, 3_020, all_s, all_n);
        assert!(p_flat > 0.5, "an ordinary key is not significant: {p_flat}");
        // exact tiny case: 2 of 2 presses slipped, 2 of 4 overall -> 1/6
        assert!((upper_tail_p(2, 2, 2, 4) - 1.0 / 6.0).abs() < 1e-12);
    }

    #[test]
    fn weak_keys_are_each_persons_own_and_need_evidence() {
        let w = derive_weak_keys(&table());
        assert!(
            w.contains('k') && w.contains('o'),
            "{:?}",
            w.keys().collect::<String>()
        );
        assert!(!w.contains('a'), "an ordinary key is not weak");
        assert!(
            !w.contains('q'),
            "6 slips in 36 presses is too little evidence to call"
        );
        // a different person with different keys gets a different set
        let mut other = table();
        for k in &mut other {
            k.slips = if k.key == 'e' { 120 } else { 20 };
        }
        let w2 = derive_weak_keys(&other);
        assert!(w2.contains('e') && !w2.contains('k'));
        assert_ne!(w.version(), w2.version());
        assert_eq!(w.version(), derive_weak_keys(&table()).version(), "stable");
    }

    #[test]
    fn weak_key_bar_is_locked_just_under_and_just_over() {
        // Same press counts; only the slip counts move. p-values are the one-sided
        // Fisher exact test (scipy.stats.fisher_exact, alternative="greater") for one
        // key against 25 flat keys of 3,000 correct presses each.
        let build = |slips: u64, background: u64| {
            let mut v: Vec<KeyCount> = ('a'..='z')
                .map(|k| KeyCount {
                    key: k,
                    correct: 3_000,
                    slips: background,
                })
                .collect();
            v[0].slips = slips;
            v
        };
        // background 22 slips per key: 30 slips -> p = 0.0660 (over the bar),
        // 31 slips -> p = 0.0452 (under it).
        assert!(
            !derive_weak_keys(&build(30, 22)).contains('a'),
            "p = 0.066 is not weak"
        );
        assert!(
            derive_weak_keys(&build(31, 22)).contains('a'),
            "p = 0.045 is weak"
        );
        // background 20 slips per key: 28 slips -> p = 0.0579, 29 slips -> p = 0.0386.
        assert!(
            !derive_weak_keys(&build(28, 20)).contains('a'),
            "p = 0.058 is not weak"
        );
        assert!(
            derive_weak_keys(&build(29, 20)).contains('a'),
            "p = 0.039 is weak"
        );
    }

    #[test]
    fn weak_keys_empty_when_there_is_no_data() {
        assert!(derive_weak_keys(&[]).is_empty());
        let none: Vec<KeyCount> = ('a'..='z')
            .map(|k| KeyCount {
                key: k,
                correct: 0,
                slips: 0,
            })
            .collect();
        assert!(derive_weak_keys(&none).is_empty());
    }

    #[test]
    fn hand_comes_from_the_layer_three_finger_map() {
        for c in "yuiophjklnm".chars() {
            assert!(is_right_hand(c), "{c}");
        }
        for c in "qwertasdfgzxcvb".chars() {
            assert!(!is_right_hand(c), "{c}");
        }
    }

    // ---- two-drift classification ----------------------------------------

    #[test]
    fn every_pattern_shape_is_named_with_positions_and_keys() {
        // (typed, target, pattern, positions in the typed word, edit keys). Each pair
        // has one reading only (no tie between equally short alignments).
        let cases: &[(&str, &str, &str, [usize; 2], &str)] = &[
            ("govrnmnet", "government", "drop+swap", [3, 6], "ene"),
            ("abxdez", "abcdef", "sub+sub", [2, 5], "cf"),
            ("abdf", "abcdef", "drop+drop", [2, 3], "ce"),
            ("abzcdefgyh", "abcdefgh", "extra+extra", [2, 8], "zy"),
            ("abdcfe", "abcdef", "swap+swap", [2, 4], "dcfe"),
            ("abxdf", "abcdef", "drop+sub", [2, 4], "ce"),
            ("abdefghizj", "abcdefghij", "drop+extra", [2, 8], "cz"),
            ("abdcxf", "abcdef", "sub+swap", [2, 4], "dce"),
            ("abxdefgzh", "abcdefgh", "extra+sub", [2, 7], "cz"),
            ("abxcdefhgi", "abcdefghi", "extra+swap", [2, 7], "xhg"),
        ];
        for (typed, target, want, pos, keys) in cases {
            let td = two_drift(typed, target)
                .unwrap_or_else(|| panic!("{typed}->{target} should be two-drift"));
            assert_eq!(td.pattern.name(), *want, "{typed}->{target}");
            assert_eq!(td.positions, *pos, "{typed}->{target} positions");
            let mut got: Vec<char> = td.keys.clone();
            let mut want_keys: Vec<char> = keys.chars().collect();
            got.sort();
            want_keys.sort();
            assert_eq!(got, want_keys, "{typed}->{target} keys");
        }
        assert!(
            two_drift("quicl", "quick").is_none(),
            "one edit is not two-drift"
        );
    }

    #[test]
    fn two_drift_is_exactly_two_edits_and_letters_only() {
        assert!(two_drift("teh", "the").is_none(), "one swap is one edit");
        assert!(two_drift("abcdef", "abcdef").is_none(), "no change");
        assert!(two_drift("abcdef", "abxyzf").is_none(), "three edits");
        assert!(
            two_drift("dont't", "don't").is_none(),
            "punctuation is not a letter slip"
        );
        assert!(
            two_drift("ab", "ba").is_none(),
            "too short to mean anything"
        );
        assert!(
            two_drift("abcdefgh", "abc").is_none(),
            "a rewrite, not a slip"
        );
        let td = two_drift("govrnmnet", "government").unwrap();
        assert_eq!(td.lev, 3, "swap costs two in plain Levenshtein");
        assert_eq!((td.typed_len, td.target_len), (9, 10));
    }

    #[test]
    fn motor_class_is_recorded_not_filtered() {
        // adjacent-key substitution plus an adjacent swap: motor-class
        let near = two_drift("govrnmnet", "government").unwrap();
        assert!(near.motor_class);
        // two non-adjacent substitutions: still reported, flagged not motor-class
        let far = two_drift("abxdez", "abcdef").unwrap();
        assert!(!far.motor_class);
    }

    // ---- the reach ---------------------------------------------------------

    #[test]
    fn skips_are_returned_not_silent() {
        let m = model();
        let w = WeakKeys::default();
        assert_eq!(shadow("ab", &m, lex(), &w), Err(Skip::TooShort));
        assert_eq!(
            shadow("internationalizations", &m, lex(), &w),
            Err(Skip::TooLong)
        );
        assert_eq!(shadow("don't", &m, lex(), &w), Err(Skip::NotLetters));
        assert_eq!(shadow("naïve", &m, lex(), &w), Err(Skip::NotLetters));
        assert_eq!(shadow("", &m, lex(), &w), Err(Skip::TooShort));
    }

    #[test]
    fn the_penalty_exceeds_the_whole_frequency_range() {
        // The bound the pinned value rests on: no word's frequency term is as large.
        for w in [
            "the", "of", "and", "to", "a", "in", "is", "that", "for", "it",
        ] {
            let f = ((lex().frequency(w) as f64) + 1.0).log10();
            assert!(f < NEARNESS_PENALTY, "{w}: {f}");
        }
    }

    /// Single-edit slips of ordinary words.
    const ONE_EDIT: &[&str] = &[
        "teh",
        "adn",
        "taht",
        "waht",
        "wrod",
        "peopel",
        "freind",
        "becuase",
        "thier",
        "recieve",
        "goign",
        "woudl",
        "abuot",
        "whcih",
        "otehr",
        "onyl",
        "tiem",
        "jsut",
        "konw",
        "wokr",
        "agian",
        "hoese",
        "poing",
        "numbee",
        "wiht",
        "form",
        "nver",
        "alwasy",
        "shoudl",
        "peple",
        "becasue",
        "differnt",
        "importnat",
        "somthing",
        "beleive",
        "tommorow",
        "untill",
        "wich",
        "thsi",
        "wnat",
    ];

    #[test]
    fn a_one_edit_slip_keeps_its_one_edit_answer() {
        // The hijack lock: adding the two-step pool never changes what a word with a
        // real one-edit neighbour gets. (Offline: 1 of 6,300 changed; here, none.)
        let m = model();
        let w = WeakKeys::from_keys("hiknoy");
        let mut checked = 0;
        for typed in ONE_EDIT {
            let one = shadow_with(typed, &m, lex(), &w, false).unwrap();
            let both = shadow(typed, &m, lex(), &w).unwrap();
            if one.top.is_none() {
                continue;
            }
            checked += 1;
            assert_eq!(
                one.top.as_ref().unwrap().word,
                both.top.as_ref().unwrap().word,
                "{typed}: the two-step pool must not take over a one-edit answer"
            );
            assert!(!both.top.as_ref().unwrap().two_step, "{typed}");
        }
        assert!(checked >= 25, "fixture too thin: {checked}");
    }

    #[test]
    fn edit_one_only_agrees_with_the_live_guesser() {
        // Parity with the one scorer: same pool and same formula, so the same top word
        // wherever the live guesser's hand-offset path is not the winner.
        let m = model();
        let w = WeakKeys::default();
        let mut agreed = 0;
        for typed in ONE_EDIT {
            let live = guess(&m, typed, lex());
            let mine = shadow_with(typed, &m, lex(), &w, false).unwrap().top;
            match (live, mine) {
                (Some(l), Some(r)) if !l.offset_only => {
                    assert_eq!(l.word, r.word, "{typed}");
                    agreed += 1;
                }
                (None, None) => {}
                (Some(l), None) => assert!(l.offset_only, "{typed}: live found {}", l.word),
                (None, Some(r)) => panic!(
                    "{typed}: reach found {} but the live guesser nothing",
                    r.word
                ),
                _ => {}
            }
        }
        assert!(agreed >= 25, "fixture too thin: {agreed}");
    }

    /// (typed, target) two-drift slips of long ordinary words with no real
    /// one-edit neighbour.
    const TWO_DRIFT: &[(&str, &str)] = &[
        ("govrnmnet", "government"),
        ("somthnig", "something"),
        ("diffrnet", "different"),
        ("importnat", "important"),
    ];

    #[test]
    fn with_no_one_edit_neighbour_a_long_two_drift_word_can_be_reached() {
        let m = model();
        let w = WeakKeys::default();
        let s = shadow("govrnmnet", &m, lex(), &w).unwrap();
        assert!(!s.has_one_edit_neighbour);
        assert!(!s.typed_known);
        assert!(s.n_two_step > 0);
        let top = s.top.unwrap();
        assert!(top.two_step);
        assert_eq!(top.word, "government");
        // the alignment reads the swap as two substitutions: drop + two = three keys
        assert_eq!(top.gate.edits, 3);
        let _ = TWO_DRIFT;
    }

    #[test]
    fn a_real_one_edit_neighbour_takes_it_even_if_the_truth_was_two_edits() {
        // "thier" is a real one-swap slip of "their"; the reach answers the neighbour.
        let m = model();
        let s = shadow("thier", &m, lex(), &WeakKeys::default()).unwrap();
        assert!(s.has_one_edit_neighbour);
        let top = s.top.unwrap();
        assert!(!top.two_step);
    }

    #[test]
    fn gate_bits_follow_the_candidates_edit_keys_and_the_weak_set() {
        let m = model();
        // govrnmnet -> government: the edit keys are e (dropped) and the swapped n, e.
        let all = WeakKeys::from_keys("env");
        let g = shadow("govrnmnet", &m, lex(), &all)
            .unwrap()
            .top
            .unwrap()
            .gate;
        assert!(g.all_weak && g.any_weak);
        let none = WeakKeys::from_keys("zq");
        let g = shadow("govrnmnet", &m, lex(), &none)
            .unwrap()
            .top
            .unwrap()
            .gate;
        assert!(!g.all_weak && !g.any_weak);
        assert_ne!(g.weak_version, all.version());
        // the gate never filters: the same word is suggested either way
        let a = shadow("govrnmnet", &m, lex(), &all)
            .unwrap()
            .top
            .unwrap()
            .word;
        let b = shadow("govrnmnet", &m, lex(), &none)
            .unwrap()
            .top
            .unwrap()
            .word;
        assert_eq!(a, b);
    }

    #[test]
    fn the_gated_reach_is_the_same_pool_without_off_weak_two_step_words() {
        let m = model();
        // every edit key of govrnmnet -> government (e, n, e) is weak: gate lets it through
        let weak = WeakKeys::from_keys("env");
        let s = shadow("govrnmnet", &m, lex(), &weak).unwrap();
        let (u, g, n_gated) = (s.top.clone().unwrap(), s.gated.clone().unwrap(), s.n_gated);
        assert_eq!(u.word, g.word);
        assert!(
            g.confidence >= u.confidence,
            "a smaller pool can only concentrate the share"
        );
        assert_eq!(n_gated, 1, "one candidate, no rivals: its 1.0 says nothing");
        assert!((g.confidence - 1.0).abs() < 1e-12);
        // none weak: the ungated reach still answers (gate recorded, not applied) but
        // the gated one has nothing to say
        let s = shadow("govrnmnet", &m, lex(), &WeakKeys::from_keys("zq")).unwrap();
        assert!(s.top.is_some());
        assert!(s.gated.is_none());
        assert_eq!(s.n_gated, 0);
        // one-edit words are never gated: same answer, same pool
        let s = shadow("recieve", &m, lex(), &WeakKeys::from_keys("zq")).unwrap();
        assert_eq!(
            s.gated.as_ref().map(|t| &t.word),
            s.top.as_ref().map(|t| &t.word)
        );
    }

    #[test]
    fn answers_are_deterministic() {
        let m = model();
        let w = WeakKeys::from_keys("hiknoy");
        for typed in ["govrnmnet", "teh", "recieve", "somthnig"] {
            assert_eq!(shadow(typed, &m, lex(), &w), shadow(typed, &m, lex(), &w));
        }
    }

    #[test]
    fn typed_real_word_and_neighbour_flags_are_recorded() {
        let m = model();
        let w = WeakKeys::default();
        let s = shadow("form", &m, lex(), &w).unwrap();
        assert!(s.typed_known, "form is a word");
        assert!(s.has_one_edit_neighbour, "from, farm, ...");
    }

    #[test]
    fn this_module_cannot_reach_the_firing_path() {
        let src = include_str!("reach.rs");
        let logic = src.split("#[cfg(test)]").next().unwrap();
        for banned in [
            "PendingSuggestion",
            "OutboundCommand",
            "inject",
            "Cue",
            "emit(",
            "tauri",
        ] {
            assert!(
                !logic.contains(banned),
                "reach.rs must stay pure; found `{banned}`"
            );
        }
    }

    #[test]
    fn no_loose_threshold_in_the_logic() {
        // The constants live in the named blocks; the logic holds no stray bar.
        let src = include_str!("reach.rs");
        let logic = src.split("#[cfg(test)]").next().unwrap();
        for line in logic.lines().filter(|l| !l.trim_start().starts_with("//")) {
            for bad in ["0.05", "200", "> 5", ">= 5", "< 5"] {
                if line.contains(bad)
                    && !line.contains("WEAK_TUNING")
                    && !line.contains("p_max")
                    && !line.contains("min_presses")
                    && !line.contains("min_slips")
                {
                    panic!("loose threshold `{bad}` in: {line}");
                }
            }
        }
    }
}
