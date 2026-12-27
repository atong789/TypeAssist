//! Teach-back: the **Keep** and **Remove** actions on the user's learned words
//! (Remove is the "Your words" control in Settings; Keep has no screen yet).
//!
//! **Jordan never writes to the macOS dictionary.** Every learned word stays inside
//! Jordan — nothing here calls `NSSpellChecker`, and a lock
//! ([`jordan_never_writes_to_the_macos_dictionary`]) fails if any source ever does.
//!
//! * **Keep(word)** — "this word is mine":
//!   1. adds it to the learned lexicon as a *pinned* known word (no gate, re-evaluation
//!      or retraction can demote it) and persists `learned_lexicon.json`;
//!   2. **Jordan stops offering a fix for it.** Lexicon membership alone already stops
//!      the dictionary ("bold") lane (a known word has no candidates) but NOT the
//!      learned lane — a known word with ≥12 historical corrections still cleared the
//!      real-word bar. So the classifier treats a *learned* typed word as never
//!      suggestible (`ObserveReason::LearnedWord`) — no separate suppression store needed.
//! * **Remove(word)** — the undo, and the "Your words" button: drops it from the
//!   lexicon (+ pinned), tombstones it so the silent auto-grow lane doesn't quietly
//!   re-learn it, and persists. Jordan then treats it like any other word again.
//! * **Keep / Remove are teach actions, not typing outcomes — they write no diary row.**
//!
//! Older builds could also teach the macOS spellchecker on a Keep and remember it in an
//! `os_taught` list. That is gone: the key is ignored when an old file is read and is
//! not written back, and Jordan never un-teaches anything either (it never wrote, so
//! it has nothing of its own to take back). A word an old build taught stays in the
//! user's macOS dictionary, which is theirs.

use correction_engine::{lexicon_persist_if_dirty, LexiconProposer, TeachError};
use serde::Serialize;
use std::path::Path;

/// What a Keep/Remove did, for the UI and the log. Serialised on `lexicon://changed`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TeachReport {
    /// `"keep"` or `"remove"`.
    pub action: &'static str,
    /// The clean word acted on (empty if refused).
    pub word: String,
    /// The learned lexicon was changed (and is what `Jordan` now uses).
    pub ok: bool,
    /// `learned_lexicon.json` was written (word count), `None` if the write failed
    /// or there is no data dir (the change is in memory and will retry).
    pub saved_words: Option<usize>,
    /// Plain-language note when something didn't land.
    pub message: String,
}

fn refused(action: &'static str, e: TeachError) -> TeachReport {
    TeachReport {
        action,
        word: String::new(),
        ok: false,
        saved_words: None,
        message: match e {
            TeachError::Empty => "There’s no word to use.".into(),
            TeachError::VariantWord => {
                "This spelling follows your system language, so it can’t be kept.".into()
            }
        },
    }
}

fn persist(proposer: &mut LexiconProposer, path: Option<&Path>) -> Option<usize> {
    let path = path?;
    lexicon_persist_if_dirty(proposer, path).ok().flatten()
}

/// **Keep** `raw`: lexicon (pinned) → persist. See the module docs.
pub fn keep_word(
    proposer: &mut LexiconProposer,
    lexicon_path: Option<&Path>,
    raw: &str,
    now: u64,
) -> TeachReport {
    let word = match proposer.keep_word(raw, now) {
        Ok(w) => w,
        Err(e) => return refused("keep", e),
    };
    let saved_words = persist(proposer, lexicon_path);
    TeachReport {
        action: "keep",
        word,
        ok: true,
        saved_words,
        message: String::new(),
    }
}

/// **Remove** `raw`: lexicon (+pinned, +tombstone) → persist.
pub fn remove_word(
    proposer: &mut LexiconProposer,
    lexicon_path: Option<&Path>,
    raw: &str,
) -> TeachReport {
    let word = match proposer.forget_word(raw) {
        Ok(w) => w,
        Err(e) => return refused("remove", e),
    };
    let saved_words = persist(proposer, lexicon_path);
    TeachReport {
        action: "remove",
        word,
        ok: true,
        saved_words,
        message: String::new(),
    }
}

/// The learned set is process-global; tests that touch it share this lock.
#[cfg(test)]
pub(crate) fn test_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|p| p.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use correction_engine::{load_learned_state, read_learned_words, Lexicon};

    fn setup(
        tag: &str,
    ) -> (
        std::sync::MutexGuard<'static, ()>,
        std::path::PathBuf,
        LexiconProposer,
    ) {
        let g = test_lock();
        Lexicon::shared().clear_learned();
        let dir =
            std::env::temp_dir().join(format!("tcd-teach-{tag}-{:?}", std::thread::current().id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        (g, dir, LexiconProposer::new())
    }

    const NOW: u64 = 1_800_000_000_000;

    #[test]
    fn keep_pins_the_word_and_persists_it() {
        let (_g, dir, mut p) = setup("keep");
        let path = dir.join("learned_lexicon.json");
        let r = keep_word(&mut p, Some(&path), "'Krutrimish'", NOW);
        assert!(r.ok && r.word == "Krutrimish", "{r:?}");
        assert!(Lexicon::shared().is_learned("Krutrimish"));
        assert_eq!(read_learned_words(&path), vec!["Krutrimish".to_string()]);
        assert_eq!(r.saved_words, Some(1));
        assert_eq!(load_learned_state(&path).pinned, vec!["krutrimish".to_string()]);
    }

    #[test]
    fn keep_writes_no_diary_row() {
        let (_g, dir, mut p) = setup("keepdiary");
        // Diary is ON in this dir; a Keep is a teach action, not a typing outcome.
        std::fs::write(dir.join(crate::resolution_diary::DIARY_FLAG), "1").unwrap();
        let path = dir.join("learned_lexicon.json");
        keep_word(&mut p, Some(&path), "Krutrimish", NOW);
        remove_word(&mut p, Some(&path), "Krutrimish");
        assert!(
            !dir.join(crate::resolution_diary::DIARY_FILE).exists(),
            "no diary file created"
        );
        assert_eq!(
            crate::resolution_diary::read_summary(&dir, NOW).total_events,
            0
        );
    }

    #[test]
    fn remove_drops_the_word_tombstones_it_and_clears_the_pin() {
        let (_g, dir, mut p) = setup("remove");
        let path = dir.join("learned_lexicon.json");
        keep_word(&mut p, Some(&path), "Krutrimish", NOW);

        let r = remove_word(&mut p, Some(&path), "Krutrimish");

        assert!(r.ok && r.word == "Krutrimish");
        assert!(!Lexicon::shared().is_learned("Krutrimish"), "gone from the lexicon");
        assert!(read_learned_words(&path).is_empty(), "gone from disk");
        let st = load_learned_state(&path);
        assert!(st.pinned.is_empty(), "no stale Keep record");
        assert_eq!(
            st.removed,
            vec!["krutrimish".to_string()],
            "tombstoned against silent re-learning"
        );
    }

    #[test]
    fn teach_state_rides_in_the_backup_bundle() {
        let (_g, dir, mut p) = setup("backup");
        let path = dir.join("learned_lexicon.json");
        keep_word(&mut p, Some(&path), "Krutrimish", NOW);
        remove_word(&mut p, Some(&path), "Zorbo");
        let want = load_learned_state(&path);
        assert!(!want.pinned.is_empty() && !want.removed.is_empty());

        let bytes = crate::backup::build_bundle(&dir, "t", NOW).unwrap();
        let bundle = crate::backup::parse_bundle(&bytes).unwrap();
        let dst = dir.join("restored");
        crate::backup::apply_bundle(&bundle, &dst).unwrap();
        assert_eq!(
            load_learned_state(&dst.join("learned_lexicon.json")),
            want,
            "pinned / removed survive a backup→restore"
        );
    }

    #[test]
    fn an_older_file_that_names_words_taught_to_macos_still_loads_and_is_never_acted_on() {
        let (_g, dir, _p) = setup("legacy");
        let path = dir.join("learned_lexicon.json");
        // What a pre-change build wrote after a Keep (with the OS record).
        std::fs::write(
            &path,
            r#"{"version":1,"words":[],"pinned":["krutrimish"],"os_taught":["Krutrimish"]}"#,
        )
        .ok();
        let st = load_learned_state(&path);
        assert_eq!(st.pinned, vec!["krutrimish".to_string()], "the rest still loads");
        // Re-saving drops the OS record; nothing reads it, nothing un-teaches it.
        correction_engine::save_learned_state(&path, &st).unwrap();
        assert!(!std::fs::read_to_string(&path).unwrap().contains("os_taught"));
    }

    /// What the Settings screen runs: unpin a word (Remove), then Undo (Keep). Every
    /// OTHER listed word must still be in the file afterwards, even words a full
    /// re-check would drop (near a common word, or splitting into known words).
    #[test]
    fn unpin_then_undo_leaves_every_other_word_in_the_file() {
        use correction_engine::{
            Lane, LexiconProposal, MotorVerdict, ProposalTier, ProximityVerdict, LEXICON_PROPOSAL_VERSION,
        };
        let (_g, dir, mut p) = setup("undo");
        let path = dir.join("learned_lexicon.json");
        let words = ["brinkle", "mopsy", "quillby", "teh", "vantor", "zorbo"];
        let saved: Vec<LexiconProposal> = words
            .iter()
            .enumerate()
            .map(|(i, w)| LexiconProposal {
                word: w.to_string(),
                lane: Lane::Fast,
                motor_verdict: MotorVerdict::Clean,
                tier: ProposalTier::Confirmed,
                occasions: 9,
                last_motor_evidence: Some(0.0),
                last_record_id: i as u64 + 1,
                last_seen_ms: 1_000,
                plausibility: -2.5,
                proximity: ProximityVerdict::FarFromKnown,
                norvig_freq: 0,
                version: LEXICON_PROPOSAL_VERSION,
            })
            .collect();
        assert_eq!(p.restore_confirmed(saved).restored, 6);
        let sorted = |mut v: Vec<String>| {
            v.sort();
            v
        };
        let r = remove_word(&mut p, Some(&path), "teh");
        assert!(r.ok);
        assert_eq!(
            sorted(read_learned_words(&path)),
            vec!["brinkle", "mopsy", "quillby", "vantor", "zorbo"],
            "the unpin took only teh"
        );
        let r = keep_word(&mut p, Some(&path), "teh", 9);
        assert!(r.ok);
        assert_eq!(
            sorted(read_learned_words(&path)),
            vec!["brinkle", "mopsy", "quillby", "teh", "vantor", "zorbo"],
            "Undo put teh back and every other word is still in the file"
        );
        let st = load_learned_state(&path);
        assert!(st.pinned.contains(&"teh".to_string()) && !st.removed.contains(&"teh".to_string()));
    }

    #[test]
    fn variant_spelling_is_refused_not_silently_kept() {
        let (_g, dir, mut p) = setup("variant");
        let r = keep_word(&mut p, Some(&dir.join("learned_lexicon.json")), "colour", NOW);
        assert!(!r.ok && !r.message.is_empty());
        assert!(!Lexicon::shared().is_learned("colour"));
    }

    /// **THE RULE: Jordan never writes to the macOS dictionary.** Every learned word
    /// stays inside Jordan. Fails if any source names the spellchecker's teach / un-teach
    /// calls or the pieces that used to wrap them, or if the AppKit feature is switched
    /// back on in `Cargo.toml`.
    #[test]
    fn jordan_never_writes_to_the_macos_dictionary() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let banned = [
            "NSSpellChecker",
            "learnWord",
            "unlearnWord",
            "ignoreWord",
            "SpellBackend",
            "os_dictionary",
            "unteach",
            "os_taught",
            "LocalDictionary",
        ];
        let mut scanned = 0;
        for dir in [
            "src",
            "../../../crates/correction-engine/src",
            "../../../adapters/macos/Sources",
        ] {
            let mut stack = vec![root.join(dir)];
            while let Some(d) = stack.pop() {
                let Ok(rd) = std::fs::read_dir(&d) else { continue };
                for e in rd.flatten() {
                    let p = e.path();
                    if p.is_dir() {
                        stack.push(p);
                        continue;
                    }
                    let name = p.file_name().unwrap().to_string_lossy().into_owned();
                    // `*_lock.rs` files are test-only and name what they forbid.
                    if !(name.ends_with(".rs") || name.ends_with(".swift")) || name.ends_with("_lock.rs") {
                        continue;
                    }
                    let text = std::fs::read_to_string(&p).unwrap();
                    // Code only: drop `//` comment lines and the test module (which
                    // names the tokens to forbid them, and the legacy key to ignore it).
                    let live = text.split("#[cfg(test)]\nmod ").next().unwrap();
                    for line in live.lines().filter(|l| !l.trim_start().starts_with("//")) {
                        for b in banned {
                            assert!(!line.contains(b), "{name} names {b}: {line}");
                        }
                    }
                    scanned += 1;
                }
            }
        }
        assert!(scanned > 20, "the scan stopped finding sources ({scanned})");
        let cargo = std::fs::read_to_string(root.join("Cargo.toml")).unwrap();
        assert!(!cargo.contains("NSSpellChecker"), "the AppKit spell-checker feature is back");
    }
}
