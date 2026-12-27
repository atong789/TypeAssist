//! Source-level lock for the "Your words" group in Settings (the Remove control).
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
    let a = SETTINGS.find("<!-- Your words").expect("the Your words group");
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
fn the_group_reads_the_learned_list_and_removes_through_the_engine_only() {
    let s = script();
    assert!(s.contains("invoke<string[]>(\"read_learned_lexicon\")"));
    assert!(s.contains("invoke(\"remove_word\""));
    // Scope: Remove only. No Keep screen, no macOS dictionary from the UI either.
    assert!(!SETTINGS.contains("keep_word"), "Keep is out of scope here");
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
    for cmd in ["read_learned_lexicon", "remove_word"] {
        assert!(handler.contains(&format!("{cmd},")), "{cmd} must be registered");
    }
}

#[test]
fn no_confirm_dialog_and_no_undo() {
    let remove = body("removeWord");
    for banned in ["Modal", "confirm", "Open", "undo", "Undo", "keep"] {
        assert!(!remove.contains(banned), "removeWord must not involve {banned}");
    }
    assert!(!group().to_lowercase().contains("undo"));
    assert!(!copy_code().to_lowercase().contains("undo"));
}

#[test]
fn the_group_exists_only_with_something_to_say() {
    let g = group();
    assert!(g.contains("{#if wordsState === \"unreadable\"}"), "an unreadable list says so");
    assert!(g.contains("{:else if wordsState === \"ok\" && words.length > 0}"), "no words, no group");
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
    assert!(g.contains("aria-label={yourWordsCopy.removeLabel(w)}"));
    let css = styles();
    let btn = css.split(".word-remove {").nth(1).unwrap().split('}').next().unwrap();
    assert!(btn.contains("min-height: 44px") && btn.contains("min-width: 44px"));
    let row = css.split(".word {").nth(1).unwrap().split('}').next().unwrap();
    assert!(row.contains("min-height: 44px"));
    // `:focus`, not only `:focus-visible` (the programmatic focus must show a ring).
    assert!(css.contains(".word-remove:focus {"));
    assert!(css.split(".word-remove:focus {").nth(1).unwrap().split('}').next().unwrap().contains("var(--focus-ring)"));
    // Bounded: a long list scrolls inside its own region.
    let list = css.split(".words {").nth(1).unwrap().split('}').next().unwrap();
    assert!(list.contains("max-height") && list.contains("overflow-y: auto"));
}

#[test]
fn focus_lands_somewhere_sensible_after_a_removal() {
    let s = script();
    assert!(s.contains(".words .word-remove"), "the next row's button");
    assert!(s.contains("[aria-label=\"Corrections\"]"), "else the control that follows the group");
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
    // It says plainly what removing does, and that nothing goes to macOS or off the Mac.
    assert!(COPY.contains("I’ll offer fixes for it again"));
    assert!(COPY.contains("I won’t learn it again unless you keep it"));
    assert!(COPY.contains("I couldn’t read your words just now."));
    assert!(COPY.contains("Words I treat as yours"));
}

#[test]
fn a_removal_is_confirmed_in_the_one_quiet_place_settings_already_uses() {
    assert!(body("onTeachReport").contains("flashConfirm(yourWordsCopy.removed(r.word))"));
    assert!(body("onTeachReport").contains("await loadWords()"), "the list is re-read, not patched");
}
