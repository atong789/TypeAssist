//! **Space drift, the obvious pair** — a space that landed ONE slot off, fixed by
//! re-splitting the two words together: `tha nthat` → `than that` (the space came
//! early; the last letter of the first word glued onto the second) and `thent here` →
//! `then there` (the space came late; the second word's first letter stayed on the
//! first). Offer only — the engine shows the ordinary bubble and Shift fixes BOTH
//! words at once; nothing is ever applied silently.
//!
//! This is the *pure* pair check. It reads only the two sealed tokens and the
//! lexicon (no timing, no storage) and it never touches the early-drift offer path
//! in [`crate::space_drift`] — the engine calls the two separately, each with its own
//! counters.
//!
//! ## The confident gate
//!
//! 1. **Shape** — both are plain, correctable, letters-only words exactly one space
//!    apart on the same line; the second is all lowercase and the first is lowercase
//!    but for a leading capital; the first has two letters or more (`I tthink`).
//! 2. **The typed split holds a non-word.** Both words real → [`PairVerdict::AllReal`],
//!    stay quiet.
//! 3. **A slide is valid** when both re-split halves are real, valid segments, at
//!    least two letters and at least [`HALF_MIN_FREQ`] frequent. There are two
//!    slides: [`Slide::Early`] (the space moves right) and [`Slide::Late`] (left).
//! 4. **Exactly one valid slide** → [`PairVerdict::Confident`]. Both →
//!    [`PairVerdict::Ambiguous`] (no offer; the engine also holds the single-word
//!    lanes off the second word). None → [`PairVerdict::NoSlide`].
//!
//! **Boundary with early drift.** Where the first word is real, the second is not and
//! the Early slide is valid, the existing early-drift check owns the case (with its
//! per-user bar): [`PairVerdict::EarlyOwns`]. This check neither fires nor holds there.
//!
//! The thresholds are the early check's own floors; nothing here is tuned to a
//! measurement. A guard against the rare false fire (an inserted letter that makes a
//! neighbour a plural) is deliberately NOT built — revisit on real counters.

use crate::lexicon::Lexicon;
use crate::linguistic::is_valid_segment;
use crate::space_drift::HALF_MIN_FREQ;
use crate::tokenizer::{Token, TokenKind};

/// Which way the space moved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Slide {
    /// The space came early: the first word gave its last letter to the second
    /// (`tha nthat`). The fix slides the space right.
    Early,
    /// The space came late: the second word's first letter stayed on the first
    /// (`thent here`). The fix slides the space left.
    Late,
}

/// A confident re-split. Offer only.
#[derive(Debug, Clone, PartialEq)]
pub struct PairDrift {
    pub slide: Slide,
    /// The first word as typed.
    pub left: String,
    /// The second word as typed.
    pub right: String,
    /// The letter that crossed the space.
    pub moved: char,
    /// The re-split first word (the first word's casing kept).
    pub left_fixed: String,
    /// The re-split second word.
    pub right_fixed: String,
}

impl PairDrift {
    /// What was typed across the span: `tha nthat`.
    pub fn typed_span(&self) -> String {
        format!("{} {}", self.left, self.right)
    }
    /// What the re-split reads: `than that`.
    pub fn target_span(&self) -> String {
        format!("{} {}", self.left_fixed, self.right_fixed)
    }
}

/// Why the shape was refused (counted by name).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairReject {
    /// No first word on the line (a line reset, or the first word).
    NoLeft,
    /// The first token is not a plain letters-only word followed by one space.
    LeftShape,
    /// The second token is not a plain letters-only word, or has capitals or punctuation.
    RightShape,
    /// Not exactly one space apart.
    NotAdjacent,
    /// A single-letter first word (`I`, `a`).
    LeftTooShort,
}

impl PairReject {
    pub fn tag(self) -> &'static str {
        match self {
            PairReject::NoLeft => "no_left",
            PairReject::LeftShape => "left_shape",
            PairReject::RightShape => "right_shape",
            PairReject::NotAdjacent => "not_adjacent",
            PairReject::LeftTooShort => "left_too_short",
        }
    }
}

/// What the pair check decided.
#[derive(Debug, Clone, PartialEq)]
pub enum PairVerdict {
    Rejected(PairReject),
    /// Both typed words are real: stay quiet.
    AllReal,
    /// The typed split holds a non-word but neither slide gives two real halves.
    NoSlide,
    /// Early drift owns this case (see the module note).
    EarlyOwns,
    /// Exactly one slide gives two real halves.
    Confident(PairDrift),
    /// Both slides give two real halves: no offer, and the second word's single-word
    /// lanes are held off.
    Ambiguous,
}

impl PairVerdict {
    /// The single-word lanes keep their hands off the second word: there is a valid
    /// re-split, confident or not.
    pub fn holds_single_word_lanes(&self) -> bool {
        matches!(self, PairVerdict::Confident(_) | PairVerdict::Ambiguous)
    }
    /// Fixed label for the counters.
    pub fn tag(&self) -> &'static str {
        match self {
            PairVerdict::Rejected(r) => r.tag(),
            PairVerdict::AllReal => "all_real",
            PairVerdict::NoSlide => "no_slide",
            PairVerdict::EarlyOwns => "early_owns",
            PairVerdict::Confident(_) => "confident",
            PairVerdict::Ambiguous => "ambiguous",
        }
    }
}

fn letters_only(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_alphabetic())
}

fn half_ok(w: &str, lex: &Lexicon) -> bool {
    let w = w.to_ascii_lowercase();
    w.chars().count() >= 2 && is_valid_segment(&w, lex) && lex.frequency(&w) >= HALF_MIN_FREQ
}

/// The pair check. `left` is the token sealed just before `right`
/// (`tokenizer.tokens()[len-2]`), or `None`.
pub fn detect_pair(left: Option<&Token>, right: &Token, lex: &Lexicon) -> PairVerdict {
    use PairReject::*;
    let Some(left) = left else {
        return PairVerdict::Rejected(NoLeft);
    };
    if !matches!(right.kind, TokenKind::Word)
        || !right.correctable
        || !right.trailing.is_empty()
        || !letters_only(&right.core)
        || !right.core.chars().all(|c| c.is_ascii_lowercase())
    {
        return PairVerdict::Rejected(RightShape);
    }
    if !matches!(left.kind, TokenKind::Word)
        || !left.correctable
        || !left.trailing.is_empty()
        || left.terminator != Some(' ')
        || !letters_only(&left.core)
        || !left.core.chars().skip(1).all(|c| c.is_ascii_lowercase())
    {
        return PairVerdict::Rejected(LeftShape);
    }
    if left.end + 1 != right.start {
        return PairVerdict::Rejected(NotAdjacent);
    }
    let lc: Vec<char> = left.core.chars().collect();
    let rc: Vec<char> = right.core.chars().collect();
    if lc.len() < 2 {
        return PairVerdict::Rejected(LeftTooShort);
    }
    let left_real = lex.is_known(&left.core);
    let right_real = lex.is_known(&right.core);
    if left_real && right_real {
        return PairVerdict::AllReal;
    }

    let mut valid: Vec<PairDrift> = Vec::new();
    // Early: the space moves right (the second word's first letter returns).
    if rc.len() >= 3 {
        let moved = rc[0];
        let left_fixed: String = lc.iter().chain(std::iter::once(&moved)).collect();
        let right_fixed: String = rc[1..].iter().collect();
        if half_ok(&left_fixed, lex) && half_ok(&right_fixed, lex) {
            valid.push(PairDrift {
                slide: Slide::Early,
                left: left.core.clone(),
                right: right.core.clone(),
                moved,
                left_fixed,
                right_fixed,
            });
        }
    }
    let early_valid = !valid.is_empty();
    // Late: the space moves left (the first word's last letter crosses).
    if lc.len() >= 3 {
        let moved = lc[lc.len() - 1];
        let left_fixed: String = lc[..lc.len() - 1].iter().collect();
        let right_fixed: String = std::iter::once(moved).chain(rc.iter().copied()).collect();
        if half_ok(&left_fixed, lex) && half_ok(&right_fixed, lex) {
            valid.push(PairDrift {
                slide: Slide::Late,
                left: left.core.clone(),
                right: right.core.clone(),
                moved,
                left_fixed,
                right_fixed,
            });
        }
    }
    if left_real && !right_real && early_valid {
        return PairVerdict::EarlyOwns;
    }
    match valid.len() {
        0 => PairVerdict::NoSlide,
        1 => PairVerdict::Confident(valid.remove(0)),
        _ => PairVerdict::Ambiguous,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tokenizer::Tokenizer;

    fn lex() -> &'static Lexicon {
        Lexicon::shared()
    }

    /// The last two sealed tokens of `line` (a trailing space seals the last word),
    /// exactly as the engine sees them at the seal.
    fn seal(line: &str) -> (Option<Token>, Token) {
        let mut t = Tokenizer::new();
        let mut last = None;
        for c in line.chars() {
            if let Some(tok) = t.observe_char(c) {
                last = Some(tok);
            }
        }
        let toks = t.tokens();
        let right = last.expect("a token sealed");
        let left = (toks.len() >= 2).then(|| toks[toks.len() - 2].clone());
        (left, right)
    }

    fn verdict(line: &str) -> PairVerdict {
        let (l, r) = seal(line);
        detect_pair(l.as_ref(), &r, lex())
    }

    #[test]
    fn the_space_that_came_early_is_re_split() {
        match verdict("tha nthat ") {
            PairVerdict::Confident(d) => {
                assert_eq!(d.slide, Slide::Early);
                assert_eq!(d.target_span(), "than that");
                assert_eq!(d.typed_span(), "tha nthat");
                assert_eq!(d.moved, 'n');
            }
            v => panic!("{v:?}"),
        }
        // a leading capital is kept
        match verdict("Tha nthat ") {
            PairVerdict::Confident(d) => assert_eq!(d.target_span(), "Than that"),
            v => panic!("{v:?}"),
        }
    }

    #[test]
    fn the_space_that_came_late_is_re_split() {
        match verdict("thent here ") {
            PairVerdict::Confident(d) => {
                assert_eq!(d.slide, Slide::Late);
                assert_eq!(d.target_span(), "then there");
                assert_eq!(d.moved, 't');
            }
            v => panic!("{v:?}"),
        }
    }

    #[test]
    fn a_pair_of_real_words_is_left_alone() {
        assert_eq!(verdict("than that "), PairVerdict::AllReal);
        assert_eq!(verdict("then there "), PairVerdict::AllReal);
    }

    #[test]
    fn early_drift_keeps_its_own_case() {
        // real left, non-word right, the Early slide valid: the early check's
        assert_eq!(verdict("no tthink "), PairVerdict::EarlyOwns);
        assert!(!PairVerdict::EarlyOwns.holds_single_word_lanes());
    }

    #[test]
    fn only_a_confident_or_ambiguous_pair_holds_the_single_word_lanes() {
        assert!(verdict("tha nthat ").holds_single_word_lanes());
        for quiet in [
            PairVerdict::AllReal,
            PairVerdict::NoSlide,
            PairVerdict::EarlyOwns,
            PairVerdict::Rejected(PairReject::NoLeft),
        ] {
            assert!(!quiet.holds_single_word_lanes(), "{quiet:?}");
        }
        assert!(PairVerdict::Ambiguous.holds_single_word_lanes());
    }

    #[test]
    fn shapes_are_refused_by_name() {
        assert_eq!(verdict("nthat "), PairVerdict::Rejected(PairReject::NoLeft));
        assert_eq!(verdict("I tthink "), PairVerdict::Rejected(PairReject::LeftTooShort));
        assert_eq!(verdict("tha  nthat "), PairVerdict::Rejected(PairReject::NotAdjacent));
        assert_eq!(verdict("tha nTHAT "), PairVerdict::Rejected(PairReject::RightShape));
        assert_eq!(verdict("tha n2that "), PairVerdict::Rejected(PairReject::RightShape));
        assert_eq!(verdict("THA nthat "), PairVerdict::Rejected(PairReject::LeftShape));
    }

    #[test]
    fn no_valid_slide_means_no_offer() {
        assert_eq!(verdict("qzx abc "), PairVerdict::NoSlide);
    }
}
