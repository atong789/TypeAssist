//! Source-level lock for the "Words Jordan learned" group in Settings (unpin = Remove, with Undo).
//! The real-surface lock (the UI lock's `words` pass and the end-to-end repro) sits
//! beside it; these fail first and fast when the wiring or the wording drifts.
#![cfg(test)]

const COPY: &str = include_str!("../../src/lib/yourWordsCopy.ts");
const SETTINGS: &str = include_str!("../../src/routes/Settings.svelte");
const LIB: &str = include_str!("lib.rs");
const ENGINE: &str = include_str!("engine.rs");

/// Code only: `//`, `/** */` and ` * ` comment lines dropped.
fn strip_comments(text: &str) -> String {
    text.lines()
        .filter(|l| {
            let t = l.trim_start();
            !(t.starts_with("//") || t.starts_with("/**") || t.starts_with("* ") || t.starts_with("*/"))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn script() -> &'static str {
    let a = SETTINGS.find("<script lang=\"ts\">").unwrap();
    let b = SETTINGS.find("</script>").unwrap();
    &SETTINGS[a..b]
}
/// The template of the group itself, comments dropped (they describe, they don't say).
fn group() -> String {
    let a = SETTINGS.find("<!-- Words Jordan learned").expect("the Your words group");
    let b = SETTINGS[a..].find("Your Typing Data").unwrap() + a;
    let mut t = SETTINGS[a..b].to_string();
    while let (Some(x), Some(y)) = (t.find("<!--"), t.find("-->")) {
        t.replace_range(x..y + 3, "");
    }
    t
}
/// The copy file's code, `//` comment lines dropped.
fn copy_code() -> String {
    strip_comments(COPY)
}
fn styles() -> &'static str {
    &SETTINGS[SETTINGS.rfind("<style>").unwrap()..]
}
/// The body of a function in the script, up to the next top-level `function`.
fn body(name: &str) -> String {
    let a = script().find(&format!("function {name}(")).unwrap_or_else(|| panic!("no {name}"));
    let rest = &script()[a..];
    let next = ["\n  function ", "\n  async function ", "\n  onMount("]
        .iter()
        .filter_map(|m| rest[10..].find(m).map(|n| n + 10))
        .min()
        .unwrap_or(rest.len());
    strip_comments(&rest[..next])
}

#[test]
fn the_group_reads_the_learned_list_and_unpins_through_the_engine_only() {
    let s = script();
    assert!(s.contains("invoke<string[]>(\"read_learned_lexicon\")"));
    assert!(s.contains("invoke(\"remove_word\""));
    // Undo is the ONLY caller of the existing pin command: no Keep screen, no new
    // learning logic, and an unpin never pins.
    assert_eq!(s.matches("invoke(\"keep_word\"").count(), 1, "one caller of keep_word: Undo");
    assert!(body("undoRemove").contains("invoke(\"keep_word\""));
    assert!(!body("removeWord").contains("keep_word"));
    for banned in ["NSSpellChecker", "learnWord", "dictionary"] {
        assert!(!SETTINGS.contains(banned), "Settings must not mention {banned}");
    }
    // The engine answers on the event the UI listens for.
    assert!(ENGINE.contains("pub const EVT_LEXICON_TEACH: &str = \"lexicon://changed\";"));
    assert!(s.contains("listen<TeachReport>(\"lexicon://changed\""));
}

#[test]
fn both_commands_are_registered() {
    let handler: String = LIB
        .split("generate_handler![")
        .nth(1)
        .unwrap()
        .split("])")
        .next()
        .unwrap()
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join(" ")
        .split_whitespace()
        .collect();
    for cmd in ["read_learned_lexicon", "remove_word", "keep_word"] {
        assert!(handler.contains(&format!("{cmd},")), "{cmd} must be registered");
    }
}

#[test]
fn an_unpin_is_immediate_and_undo_is_one_press_for_ten_seconds() {
    // No confirm dialog on the unpin itself.
    let remove = body("removeWord");
    for banned in ["Modal", "confirm", "Open", "keep"] {
        assert!(!remove.contains(banned), "removeWord must not involve {banned}");
    }
    // Undo: a real button, only while there is something to undo, in the group's own
    // quiet line, restoring the word that was just unpinned.
    let g = group();
    assert!(g.contains("{#if undoWord}") && g.contains("class=\"word-undo\"") && g.contains("yourWordsCopy.undo"));
    assert!(g.contains("on:click={undoRemove}"));
    assert!(body("undoRemove").contains("const word = undoWord;"));
    // Ten seconds, stated once, in the copy module.
    assert!(COPY.contains("export const UNDO_MS = 10_000;"));
    assert!(body("onTeachReport").contains("showNote(yourWordsCopy.unpinned(r.word), r.word, UNDO_MS)"));
    // Undo is confirmed and refreshed from the engine, never patched into the list.
    let t = body("onTeachReport");
    assert!(t.contains("yourWordsCopy.restored(r.word)") && t.contains("await loadWords()"));
}

#[test]
fn the_group_exists_only_with_something_to_say() {
    let g = group();
    assert!(g.contains("{#if wordsState === \"unreadable\"}"), "an unreadable list says so");
    assert!(g.contains("{:else if wordsState === \"ok\" && (words.length > 0 || wordsNote)}"), "no words (and nothing to undo), no group");
    // No placeholder anywhere for the empty case.
    for banned in ["No words", "no words", "Nothing here", "empty", "none yet"] {
        assert!(!g.contains(banned) && !copy_code().contains(banned), "{banned}");
    }
    assert!(g.contains("yourWordsCopy.unreadable"));
}

#[test]
fn every_row_is_a_real_button_at_least_44_tall_with_a_visible_ring() {
    let g = group();
    assert!(g.contains("<button"), "a real button, never a click-handler div");
    assert!(g.contains("aria-label={yourWordsCopy.unpinLabel(w)}"), "the pin has a real accessible name");
    assert!(g.contains("<svg") && g.contains("aria-hidden=\"true\""), "the icon is decoration, never the name");
    let css = styles();
    let btn = css.split(".word-remove {").nth(1).unwrap().split('}').next().unwrap();
    assert!(btn.contains("min-height: 44px") && btn.contains("min-width: 44px"));
    let row = css.split(".word {").nth(1).unwrap().split('}').next().unwrap();
    assert!(row.contains("min-height: 44px"));
    // `:focus`, not only `:focus-visible` (the programmatic focus must show a ring).
    assert!(css.contains(".word-remove:focus {"));
    let undo = css.split(".word-undo {").nth(1).unwrap().split('}').next().unwrap();
    assert!(undo.contains("min-height: 44px") && undo.contains("min-width: 44px"), "Undo is a 44 pt target");
    assert!(css.split(".word-undo:focus {").nth(1).unwrap().split('}').next().unwrap().contains("var(--focus-ring)"));
    assert!(css.split(".word-remove:focus {").nth(1).unwrap().split('}').next().unwrap().contains("var(--focus-ring)"));
    // Bounded: a long list scrolls inside its own region.
    let list = css.split(".words {").nth(1).unwrap().split('}').next().unwrap();
    assert!(list.contains("max-height") && list.contains("overflow-y: auto"));
}

#[test]
fn focus_lands_somewhere_sensible_after_an_unpin() {
    let s = script();
    assert!(s.contains(".words .word-remove"), "the next row's pin");
    assert!(s.contains(".word-undo"), "else Undo, the one control left in the group");
    assert!(s.contains("await tick()"));
}

#[test]
fn the_words_say_what_they_count_and_never_judge() {
    let lower = copy_code().to_lowercase();
    for banned in [
        "typo", "mistake", "wrong", "bad ", "fail", "error", "fix your", "condition", "impair",
        "injur", "recover", "score", "streak",
    ] {
        assert!(!lower.contains(banned), "the copy says {banned:?}");
    }
    // It says plainly what unpinning does and what the group is.
    assert!(COPY.contains("label: \"Words Jordan learned\""));
    assert!(COPY.contains("Words I’ve learned from your typing and no longer correct. Unpin one to drop it."));
    assert!(COPY.contains("I’ll offer fixes for it again, and I won’t learn it again."));
    assert!(COPY.contains("I couldn’t read your words just now."));
    // First person, never "Jordan" speaking about itself in the sentences (the title is the name).
    assert!(!copy_code().contains("Jordan will") && !copy_code().contains("Jordan treats"));
}

#[test]
fn an_unpin_is_confirmed_in_the_groups_own_quiet_line_and_the_list_is_re_read() {
    let t = body("onTeachReport");
    // The unpin branch (after the Undo branch): re-read, then say so.
    let unpin = t.split("if (r.action !== \"remove\") return;").nth(1).expect("the unpin branch");
    let (reread, said) = (unpin.find("await loadWords()"), unpin.find("showNote(yourWordsCopy.unpinned(r.word)"));
    assert!(reread.is_some() && said.is_some() && reread < said, "the list is re-read, not patched, then the line is shown");
    // And the Undo branch does the same.
    let undo = t.split("if (r.action !== \"remove\") return;").next().unwrap();
    assert!(undo.contains("await loadWords()"));
}

/// The learned-snapshot announcement follows the file write: `emit_proposal_change`
/// (the live-learning path) only marks it pending, and the 1 s tick sends it right after
/// `flush_learned_lexicon`. Announced first, an open Settings re-reads the old file and
/// stays one learn behind.
#[test]
fn live_learning_is_announced_after_the_file_is_written() {
    let a = ENGINE.find("fn emit_proposal_change<").expect("emit_proposal_change");
    let b = ENGINE[a..].find("\n}\n").unwrap() + a;
    let f = strip_comments(&ENGINE[a..b]);
    assert!(!f.contains("EVT_LEARNED_SNAPSHOT"), "it must not announce before the file is written");
    assert!(f.contains("proposer.announce_when_saved()"));
    let tick = ENGINE.find("proposer.take_announce(learned_lexicon_path.is_some())").expect("the tick announces");
    let flush = ENGINE[..tick].rfind("flush_learned_lexicon(").expect("a flush before it");
    assert!(tick - flush < 400, "the announcement follows the flush directly");
    assert!(ENGINE[tick..tick + 300].contains("EVT_LEARNED_SNAPSHOT"));
}
