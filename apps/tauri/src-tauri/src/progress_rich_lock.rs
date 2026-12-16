//! The richer Progress view's own wording lock. It keeps its own words ("Slip
//! rate", lower is better), so the glance's banned list does not apply; this is
//! the richer view's. It bans anything that grades, scores or counts a streak,
//! any mention of fingers or hands (finger attribution is retired), and the colour
//! red. Every sentence the view can say is read from its source: the copy file,
//! the template's text and the string literals in its script.
#![cfg(test)]

const COPY: &str = include_str!("../../src/lib/progressRichCopy.ts");
const VIEW: &str = include_str!("../../src/routes/ProgressRich.svelte");

fn between<'a>(s: &'a str, open: &str, close: &str) -> (&'a str, &'a str) {
    let a = s.find(open).unwrap_or_else(|| panic!("no {open}"));
    let b = s[a..].find(close).unwrap_or_else(|| panic!("no {close}")) + a;
    (&s[a + open.len()..b], &s[b + close.len()..])
}

/// The three parts of the component: its script, its template and its styles.
fn parts() -> (String, String, String) {
    let (script, rest) = between(VIEW, "<script lang=\"ts\">", "</script>");
    let (style, template) = {
        let at = rest.find("<style>").expect("no <style>");
        let end = rest.find("</style>").expect("no </style>");
        (rest[at + 7..end].to_string(), rest[..at].to_string())
    };
    (script.to_string(), template, style)
}

/// Remove `<!-- … -->` from the template.
fn without_html_comments(t: &str) -> String {
    let mut out = String::new();
    let mut rest = t;
    while let Some(a) = rest.find("<!--") {
        out.push_str(&rest[..a]);
        match rest[a..].find("-->") {
            Some(b) => rest = &rest[a + b + 3..],
            None => return out,
        }
    }
    out.push_str(rest);
    out
}

/// Remove `/* … */` from styles.
fn without_css_comments(t: &str) -> String {
    let mut out = String::new();
    let mut rest = t;
    while let Some(a) = rest.find("/*") {
        out.push_str(&rest[..a]);
        match rest[a..].find("*/") {
            Some(b) => rest = &rest[a + b + 2..],
            None => return out,
        }
    }
    out.push_str(rest);
    out
}

/// Text inside quotes, in code with `//` comments removed.
fn string_literals(code: &str) -> String {
    let mut out = String::new();
    for line in code.lines().filter(|l| !l.contains("console.")) {
        let line = match line.find("//") {
            Some(i) if !line[..i].contains('"') && !line[..i].contains('`') => &line[..i],
            _ => line,
        };
        let mut quote: Option<char> = None;
        let mut current = String::new();
        for c in line.chars() {
            match (quote, c) {
                (None, '"' | '\'' | '`') => quote = Some(c),
                (Some(q), c) if c == q => {
                    quote = None;
                    // A command or event name ("read_key_scores", "progress://open")
                    // is code, not something the view says.
                    let lit: String = std::mem::take(&mut current);
                    if lit.contains(' ') || !(lit.contains('_') || lit.contains(':')) {
                        out.push_str(&lit);
                    }
                    out.push('\n');
                }
                (Some(_), c) => current.push(c),
                _ => {}
            }
        }
    }
    out
}

/// A `${name}` slot in a template string is where a value goes, not a word.
fn without_placeholders(t: &str) -> String {
    let mut out = String::new();
    let mut rest = t;
    while let Some(a) = rest.find("${") {
        out.push_str(&rest[..a]);
        match rest[a..].find('}') {
            Some(b) => {
                out.push(' ');
                rest = &rest[a + b + 1..];
            }
            None => return out,
        }
    }
    out.push_str(rest);
    out
}

/// Everything the view can say.
fn said() -> String {
    let (script, template, _) = parts();
    let template = without_html_comments(&template);
    // Template text: what sits outside the tags, plus quoted attribute values.
    let mut text = String::new();
    let (mut in_tag, mut depth) = (false, 0usize);
    for c in template.chars() {
        match c {
            // Code in {…} is not text; its quoted words are read below.
            '{' => depth += 1,
            '}' if depth > 0 => depth -= 1,
            _ if depth > 0 => {}
            '<' => in_tag = true,
            '>' => {
                in_tag = false;
                text.push('\n');
            }
            c if !in_tag => text.push(c),
            _ => {}
        }
    }
    let attrs = string_literals(&template);
    let all = format!(
        "{}\n{}\n{}\n{}",
        string_literals(COPY),
        string_literals(&script),
        text,
        attrs
    );
    without_placeholders(&all).to_lowercase()
}

fn words(s: &str) -> Vec<String> {
    s.split(|c: char| !(c.is_alphanumeric() || c == '-' || c == '’' || c == '\''))
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect()
}

#[test]
fn the_richer_view_never_grades_scores_or_counts_streaks() {
    let said = said();
    let all = words(&said);
    for banned in [
        "streak",
        "goal",
        "goals",
        "score",
        "scores",
        "scoreboard",
        "worse",
        "should",
        "practice",
        "mistake",
        "mistakes",
        "struggle",
        "struggling",
        "wpm",
        "speed",
        "fail",
        "failed",
        "failing",
        "bad",
        "good",
        "great",
        "excellent",
        "mis-hit",
        "mis-hits",
        "misses",
    ] {
        assert!(
            !all.iter().any(|w| w == banned),
            "the richer view says {banned:?}"
        );
    }
    // Nothing that points at a verdict on the user.
    for phrase in [
        "needs attention",
        "need attention",
        "behind schedule",
        "keep it up",
        "well done",
        "try again",
    ] {
        assert!(!said.contains(phrase), "the richer view says {phrase:?}");
    }
}

#[test]
fn the_richer_view_names_no_finger_or_hand() {
    let all = words(&said());
    for banned in [
        "finger",
        "fingers",
        "thumb",
        "thumbs",
        "pinky",
        "pinkie",
        "hand",
        "hands",
        "left-hand",
        "right-hand",
        "index",
        "ring",
    ] {
        assert!(
            !all.iter().any(|w| w == banned),
            "the richer view says {banned:?}"
        );
    }
}

#[test]
fn the_richer_view_keeps_its_own_wording() {
    let said = said();
    for kept in [
        "slip rate",
        "statistics",
        "impact",
        "what the slip rate is made of",
        "words — last 7 days",
        "what’s behind your slip rate",
    ] {
        assert!(
            said.contains(kept),
            "the richer view lost its own wording: {kept:?}"
        );
    }
    // It is NOT the calm card's wording.
    assert!(
        !words(&said).iter().any(|w| w == "accuracy"),
        "the richer view says accuracy"
    );
}

#[test]
fn the_richer_view_never_paints_a_slip_red() {
    let (_, _, style) = parts();
    let style = without_css_comments(&style);
    for w in words(&style.to_lowercase()) {
        assert!(
            ![
                "red",
                "crimson",
                "tomato",
                "firebrick",
                "darkred",
                "orangered"
            ]
            .contains(&w.as_str()),
            "the richer view's styles use {w}"
        );
    }
    let flat = style.to_lowercase().replace(' ', "");
    for hex in [
        "#f00", "#ff0000", "#e00", "#d00", "#c00", "#ff3b30", "#ff453a",
    ] {
        assert!(!flat.contains(hex), "the richer view's styles use {hex}");
    }
}

// ---- the switch's wiring (step 3) --------------------------------------------
// The real surface is locked by `ui-lock --view`; these catch a wiring slip at
// the source, where a screen run would take minutes.

const MAIN: &str = include_str!("../../src/main.ts");
const SHELL: &str = include_str!("../../src/routes/ProgressDropdown.svelte");
const LIB: &str = include_str!("lib.rs");

#[test]
fn the_progress_window_mounts_the_shell_and_nothing_hides_a_flag_in_the_build() {
    assert!(
        MAIN.contains("? ProgressDropdown"),
        "the progress window must mount the shell, which chooses between the two views"
    );
    for (name, src) in [("main.ts", MAIN), ("shell", SHELL), ("rich", VIEW)] {
        assert!(
            !src.contains("VITE_PROGRESS_RICH_PREVIEW") && !src.contains("import.meta.env"),
            "{name}: no build flag or environment switch may decide the view"
        );
    }
    // The shell is the only place that chooses; the two views are not mounted
    // straight from main.ts any more.
    assert!(!MAIN.contains("ProgressRich") && !MAIN.contains("? ProgressPanel"));
}

#[test]
fn the_shell_trusts_only_a_plain_true_and_never_promotes_on_an_error() {
    assert!(
        SHELL.contains("read_progress_view"),
        "the shell asks the command"
    );
    assert!(
        SHELL.contains("calm_earned === true"),
        "only an exact true earns the calm card"
    );
    // An error, a missing answer or anything odd falls to the richer view with no toggle.
    let catch = SHELL
        .find("catch (e)")
        .expect("the shell must handle a failed read");
    assert!(
        SHELL[catch..].contains("rich") && SHELL[catch..].contains("toggle: false"),
        "a failed read must show the richer view with no toggle"
    );
    assert!(
        SHELL.contains(r#""ta.progressView""#) && SHELL.contains(r#"=== "rich""#),
        "a stored choice can only select the richer view for someone who has earned the card"
    );
}

#[test]
fn the_shell_names_no_stage_and_the_toggle_is_a_plain_control_word() {
    let all = format!("{SHELL}\n{MAIN}").to_lowercase();
    for banned in [
        "fluent",
        "beginner",
        "building back",
        "graduat",
        "stage",
        "level",
        "tier",
    ] {
        assert!(
            !all.contains(banned),
            "the switch names a stage: {banned:?}"
        );
    }
    let copy = include_str!("../../src/lib/progressCopy.ts");
    assert!(
        copy.contains(r#"toggle: "Show full report""#),
        "the card's toggle word"
    );
    assert!(
        COPY.contains(r#"toggle: "Show summary""#),
        "the report's toggle word"
    );
}

#[test]
fn the_command_is_registered_reads_only_and_says_so_when_it_cannot_read() {
    assert!(
        LIB.contains("async fn read_progress_view"),
        "the command exists"
    );
    assert!(
        LIB.contains("            read_progress_view,"),
        "and is registered"
    );
    let at = LIB.find("async fn read_progress_view").unwrap();
    let body = &LIB[at..at + LIB[at..].find("\n}\n").unwrap()];
    assert!(
        body.contains("progress_view::read("),
        "it uses the step-1 rule, derived each read"
    );
    assert!(
        body.contains("PROGRESS_VIEW_UNREADABLE"),
        "an unreadable file is logged by name"
    );
    assert!(
        !body.contains("write") && !body.contains("save"),
        "it never writes"
    );
}

#[test]
fn the_richer_view_says_so_when_its_own_read_fails_and_never_looks_empty() {
    assert!(
        VIEW.contains("unreadable = true"),
        "a failed read is remembered"
    );
    assert!(
        VIEW.contains("{#if unreadable}") && VIEW.contains("copy.unreadable"),
        "and said, in place of the empty state"
    );
    assert!(COPY.contains("I couldn’t read your progress just now"));
}
