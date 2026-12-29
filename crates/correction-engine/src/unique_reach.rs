//! **Long-word two-drift: the one-target gate.**
//!
//! A long word typed as a non-word with NO real word one edit away and EXACTLY ONE
//! real word two edits away (`aplictaion` → `application`) has one obvious target.
//! This is the pure check behind the bubble offer for it: it names that target or
//! says why not. **Offer only** — the engine shows the ordinary bubble (Shift
//! accepts, Esc undoes); nothing here applies anything.
//!
//! The pool is the shadow reach's own ([`crate::reach`]): real words one edit away,
//! and real words two edits away that are not one away, both built from
//! [`crate::edit1`] (deletes, swaps, replaces, inserts). A test holds this module's
//! counts equal to the shadow's, so the offer and the capture can never drift apart.
//! Unlike the shadow it stops early: a one-edit neighbour or a second two-edit word
//! ends the work, which keeps the common refusal cheap.
//!
//! Words are used in memory for the call only; nothing is stored or logged here.

use std::collections::HashSet;

use crate::{edit1, Lexicon};

/// The shortest typed word the gate looks at (decided 2026-12-29: words longer than
/// five letters). **Never below 6.** Raised only if measured collisions force it.
pub const MIN_FIRE_LEN: usize = 6;
/// The longest (the shadow reach's own range).
pub const MAX_FIRE_LEN: usize = crate::reach::MAX_REACH_LEN;

/// Why the gate gave no target. Each is counted by name by the engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FireReject {
    /// Not letters only.
    NotLetters,
    TooShort,
    TooLong,
    /// The typed word is a real word (or one the person has taught).
    KnownWord,
    /// A real word is one edit away — the one-edit lanes own that case.
    HasOneEditNeighbour,
    /// No real word within two edits.
    NoTarget,
    /// More than one real word two edits away.
    Ambiguous,
    /// The only target is a word the person taught Jordan (their own coinage).
    LearnedTarget,
}

impl FireReject {
    /// Fixed label for the counters (never a word).
    pub fn tag(self) -> &'static str {
        match self {
            FireReject::NotLetters => "not_letters",
            FireReject::TooShort => "too_short",
            FireReject::TooLong => "too_long",
            FireReject::KnownWord => "known_word",
            FireReject::HasOneEditNeighbour => "one_edit_neighbour",
            FireReject::NoTarget => "no_target",
            FireReject::Ambiguous => "ambiguous",
            FireReject::LearnedTarget => "learned_target",
        }
    }
}

/// The cheap part of the gate: letters only and inside the length range. Returns the
/// lowercased word. The engine runs this before it queues any work, so a short or
/// odd word is counted by name without a worker trip.
pub fn precheck(typed: &str) -> Result<String, FireReject> {
    let t = typed.to_ascii_lowercase();
    if !t.chars().all(|c| c.is_ascii_lowercase()) {
        return Err(FireReject::NotLetters);
    }
    let n = t.chars().count();
    if n < MIN_FIRE_LEN {
        return Err(FireReject::TooShort);
    }
    if n > MAX_FIRE_LEN {
        return Err(FireReject::TooLong);
    }
    Ok(t)
}

/// The one real word two edits from `typed`, if there is exactly one and nothing is
/// one edit away. Returns it lowercase (the caller re-cases it to match the typing).
pub fn unique_two_edit_target(typed: &str, lex: &Lexicon) -> Result<String, FireReject> {
    let t = precheck(typed)?;
    if lex.is_known(&t) {
        return Err(FireReject::KnownWord);
    }
    let one = edit1(&t);
    if one.iter().any(|w| lex.is_known(w)) {
        return Err(FireReject::HasOneEditNeighbour);
    }
    let mut found: HashSet<String> = HashSet::new();
    for mid in &one {
        for w in edit1(mid) {
            if w != t && lex.is_known(&w) && found.insert(w) && found.len() > 1 {
                return Err(FireReject::Ambiguous);
            }
        }
    }
    let target = found.into_iter().next().ok_or(FireReject::NoTarget)?;
    if lex.is_learned(&target) {
        return Err(FireReject::LearnedTarget);
    }
    Ok(target)
}

/// Would this word have been offered? Answered from the shadow's own numbers (no
/// second pool walk), for the capture row's `live_lane_would_suggest`. Equal to
/// [`unique_two_edit_target`] succeeding — held by a test over a spread of typos.
pub fn would_offer(typed: &str, shadow: &crate::reach::Shadow, lex: &Lexicon) -> bool {
    precheck(typed).is_ok()
        && !shadow.typed_known
        && shadow.n_edit1 == 0
        && shadow.n_two_step == 1
        && shadow
            .top
            .as_ref()
            .is_some_and(|t| t.two_step && !lex.is_learned(&t.word))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::guesser::build_model;
    use crate::reach::{derive_weak_keys, shadow};

    fn lex() -> &'static Lexicon {
        Lexicon::shared()
    }

    #[test]
    fn the_worked_example_has_one_target() {
        // one missing letter plus one swap
        assert_eq!(unique_two_edit_target("aplictaion", lex()).as_deref(), Ok("application"));
        // case is the caller's business
        assert_eq!(unique_two_edit_target("Aplictaion", lex()).as_deref(), Ok("application"));
    }

    #[test]
    fn the_length_floor_is_six_and_never_lower() {
        assert_eq!(MIN_FIRE_LEN, 6, "decided: words longer than five letters");
        assert_eq!(unique_two_edit_target("abcde", lex()), Err(FireReject::TooShort));
        // The longest word of the shadow's range is accepted by the length check.
        assert_ne!(unique_two_edit_target(&"a".repeat(15), lex()), Err(FireReject::TooShort));
        assert_eq!(unique_two_edit_target(&"a".repeat(15), lex()), Err(FireReject::TooLong));
    }

    #[test]
    fn a_real_word_and_a_one_edit_slip_never_use_this_gate() {
        assert_eq!(unique_two_edit_target("application", lex()), Err(FireReject::KnownWord));
        // one edit away: the one-edit lanes' case
        assert_eq!(unique_two_edit_target("applicaton", lex()), Err(FireReject::HasOneEditNeighbour));
        assert_eq!(unique_two_edit_target("applic4tion", lex()), Err(FireReject::NotLetters));
    }

    /// The offer's pool is the shadow's pool: for a spread of made-up two-drift typos
    /// the gate answers exactly when the shadow's counts say "no one-edit word, one
    /// two-edit word", and the answer is the shadow's own two-step pick.
    #[test]
    fn the_gate_and_the_shadow_see_the_same_pool() {
        let model = build_model(std::iter::empty());
        let weak = derive_weak_keys(&[]);
        let typos = [
            "aplictaion", "recieveing", "begining1", "imediately", "accomodatoin", "goverment",
            "seperatley", "definitley", "occurence", "unfortunatly", "wierdness", "tommorow",
            "exampel", "langauge", "managment", "comunication", "enviroment", "necesary",
        ];
        let mut agreed_some = false;
        for typed in typos {
            let Ok(s) = shadow(typed, &model, lex(), &weak) else {
                assert!(unique_two_edit_target(typed, lex()).is_err());
                continue;
            };
            let unique_in_shadow = !s.typed_known && s.n_edit1 == 0 && s.n_two_step == 1;
            match unique_two_edit_target(typed, lex()) {
                Ok(w) => {
                    assert!(unique_in_shadow, "{typed}: gate fired but the shadow's pool is not unique");
                    let top = s.top.as_ref().expect("a pick");
                    assert!(top.two_step && top.word == w, "{typed}: different word");
                    agreed_some = true;
                }
                Err(FireReject::KnownWord | FireReject::NotLetters | FireReject::LearnedTarget) => {}
                Err(FireReject::HasOneEditNeighbour) => assert!(s.n_edit1 > 0, "{typed}"),
                Err(FireReject::Ambiguous) => assert!(s.n_two_step > 1, "{typed}"),
                Err(FireReject::NoTarget) => assert!(s.n_two_step == 0 && s.n_edit1 == 0, "{typed}"),
                Err(FireReject::TooShort | FireReject::TooLong) => {}
            }
            assert_eq!(
                would_offer(typed, &s, lex()),
                unique_two_edit_target(typed, lex()).is_ok(),
                "{typed}: the capture's bit and the offer must agree"
            );
            if unique_in_shadow && typed.len() >= MIN_FIRE_LEN && typed.len() <= MAX_FIRE_LEN {
                assert!(unique_two_edit_target(typed, lex()).is_ok() || lex().is_learned(&s.top.unwrap().word), "{typed}");
            }
        }
        assert!(agreed_some, "at least one typo in the spread reaches a unique target");
    }

    #[test]
    fn a_taught_target_is_the_persons_own_word_and_is_not_offered() {
        // A private lexicon, so the shared one is never touched.
        let own = Lexicon::load();
        assert_eq!(unique_two_edit_target("aplictaion", &own).as_deref(), Ok("application"));
        own.learn("application");
        assert_eq!(unique_two_edit_target("aplictaion", &own), Err(FireReject::LearnedTarget));
    }
}
