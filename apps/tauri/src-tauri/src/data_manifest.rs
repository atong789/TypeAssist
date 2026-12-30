//! **The one list of everything TenCalmDigits keeps on disk.** Delete everything,
//! its warning, expiry and the Privacy page all read it, so a file can't be
//! stored without being erasable and listed. `privacy_lock` fails if the code
//! names a data file this list doesn't cover.

use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Match {
    /// A file or directory with exactly this name.
    Name(&'static str),
    /// `*.tmp` — an interrupted write.
    Temp,
    /// `<stem>.corrupt-<ms>.json` — a file moved aside because it was unreadable.
    Corrupt,
}

/// One user-facing line, covering one or more files.
#[derive(Debug, Serialize)]
pub struct Group {
    pub title: &'static str,
    pub what: &'static str,
    pub kept: &'static str,
    pub holds_words: bool,
    /// Listed to the user only in test builds (nothing writes it in a release).
    pub test_builds_only: bool,
    #[serde(skip)]
    pub files: &'static [Match],
}

use Match::{Corrupt, Name, Temp};

pub const GROUPS: &[Group] = &[
    Group {
        title: "How your hands type",
        what: "Which keys you land and slip on, with a daily copy and a day-by-day tally, and how long keys and words take you. No words.",
        kept: "Until you delete it.",
        holds_words: false,
        test_builds_only: false,
        files: &[
            Name("motor_map.json"),
            Name("snapshots"),
            Name("typing_rhythm.json"),
            Name("stats_ledger.json"),
            Name("insights_seen.json"),
            Name("pre-import"),
        ],
    },
    Group {
        title: "A wider guess, run quietly",
        what: "Numbers and single keys about how a wider search for the word you meant would have done, kept to learn whether it is worth offering. Nothing is shown or changed from it. No words.",
        kept: "Until you delete it.",
        holds_words: false,
        test_builds_only: false,
        files: &[Name("reach_events.jsonl")],
    },
    Group {
        title: "How often a space lands one slot off",
        what: "Daily counts of how many pairs of words looked like one space in the wrong place, and what happened to the fixes offered. Numbers only. No words.",
        kept: "120 days.",
        holds_words: false,
        test_builds_only: false,
        files: &[Name("pair_drift_days.json")],
    },
    Group {
        title: "How you accept suggestions",
        what: "How long you held Shift near a suggestion and what happened, as daily totals. No words or keys.",
        kept: "90 days.",
        holds_words: false,
        test_builds_only: false,
        files: &[Name("accept_taps.json")],
    },
    Group {
        title: "Words you fix",
        what: "Pairs of what you typed and what you changed it to.",
        kept: "Older fixes fade over about a month.",
        holds_words: true,
        test_builds_only: false,
        files: &[Name("word_patterns.json")],
    },
    Group {
        title: "Words you use",
        what: "Single dictionary words and how often you use them.",
        kept: "Daily copies for 14 days, then only daily totals.",
        holds_words: true,
        test_builds_only: false,
        files: &[
            Name("word_freq.json"),
            Name("word_freq_snapshots"),
            Name("vocab_history.json"),
        ],
    },
    Group {
        title: "Words that are yours",
        what: "Names and terms I’ve learned or you asked me to keep.",
        kept: "Until you remove them.",
        holds_words: true,
        test_builds_only: false,
        files: &[Name("learned_lexicon.json")],
    },
    Group {
        title: "Your progress",
        what: "Daily counts of words, slips and offers. No words.",
        kept: "Until you delete it.",
        holds_words: false,
        test_builds_only: false,
        files: &[Name("progress_snapshots.json"), Name("space_drift.json")],
    },
    Group {
        title: "14-day progress note",
        what: "The words you slipped on and what you did, your on/off choice, and a random ID for this install.",
        kept: "14 days.",
        holds_words: true,
        test_builds_only: false,
        files: &[
            Name("resolution_diary.jsonl"),
            Name("resolution_diary.on"),
            Name("resolution_diary.off"),
            Name("device_id"),
        ],
    },
    Group {
        title: "Debug logs",
        what: "Words and the fixes offered for them. Written only while debug logging is switched on.",
        kept: "14 days, and erased when you switch it off.",
        holds_words: true,
        test_builds_only: false,
        files: &[
            Name("debug_logging.on"),
            Name("shadow_suggestions.log"),
            Name("bubble_debug.log"),
            // Left by earlier builds; removed at startup.
            Name("bubble_debug.on"),
            Name("debug.log"),
        ],
    },
    Group {
        title: "Safety copies",
        what: "Copies kept in case an update or a damaged file needs undoing.",
        kept: "14 days for anything holding words.",
        holds_words: true,
        test_builds_only: false,
        files: &[Name("pre-migration-v1"), Temp, Corrupt],
    },
    Group {
        title: "App settings",
        what: "Whether corrections are on, and setup markers.",
        kept: "Until you delete them.",
        holds_words: false,
        test_builds_only: false,
        files: &[
            Name("allow_list.json"),
            Name("inject_config"),
            Name("login_item_default_applied"),
            Name("data_version.json"),
            Name("onboarding_pending"),
        ],
    },
    Group {
        title: "Test-build scoreboard",
        what: "Words you fixed and what I would have guessed.",
        kept: "Test builds only.",
        holds_words: true,
        test_builds_only: true,
        files: &[Name("guess_accuracy.json")],
    },
];

fn matches(m: Match, name: &str) -> bool {
    match m {
        Name(n) => n == name,
        Temp => name.ends_with(".tmp"),
        Corrupt => name.contains(".corrupt-"),
    }
}

/// The group that owns a data-dir entry, or `None` for a file that isn't ours.
pub fn group_of(name: &str) -> Option<&'static Group> {
    GROUPS
        .iter()
        .find(|g| g.files.iter().any(|&m| matches(m, name)))
}

/// The groups a user of this build should be told about.
pub fn listed(test_build: bool) -> Vec<&'static Group> {
    GROUPS
        .iter()
        .filter(|g| test_build || !g.test_builds_only)
        .collect()
}
