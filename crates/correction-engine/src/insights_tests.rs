//! Locks for the rules: just under and just over every gate, the window edges,
//! and a banned-word scan over every sentence. The boundary numbers for the two
//! statistical tests were worked out independently of this code.

use super::*;
use crate::insights_copy::sentence;
use crate::stats_ledger::{DayRow, STATS_VERSION};

const TODAY: &str = "2027-03-18"; // a Thursday: a fresh 7-day bucket starts

fn today() -> i64 {
    day_number(TODAY).unwrap()
}

fn iso(n: i64) -> String {
    let (y, m, d) = civil(n);
    format!("{y:04}-{m:02}-{d:02}")
}

fn totals(words: u64, coord: u64, precis: u64) -> DayTotals {
    DayTotals { words, slips: coord + precis, coord, precis }
}

/// A key in a test row: letter, times right, and (other letter, times).
type Key<'a> = (char, u32, &'a [(char, u32)]);

fn row(day: i64, device: &str, t: Option<DayTotals>, keys: &[Key]) -> DayRow {
    DayRow {
        date: iso(day),
        device: device.into(),
        totals: t,
        keys: keys
            .iter()
            .map(|(k, correct, miss)| {
                let miss = miss.iter().map(|(c, n)| (c.to_string(), *n)).collect();
                (k.to_string(), KeyDay { correct: *correct, miss, ..KeyDay::default() })
            })
            .collect(),
    }
}

fn file(rows: Vec<DayRow>) -> StatsFile {
    StatsFile { stats_version: STATS_VERSION, rows }
}

fn yesterday_totals(words: u64, coord: u64, precis: u64) -> StatsFile {
    file(vec![row(today() - 1, "m", Some(totals(words, coord, precis)), &[])])
}

fn yesterday_keys(keys: &[Key]) -> StatsFile {
    file(vec![row(today() - 1, "m", None, keys)])
}

fn get(f: &StatsFile, rule: RuleId) -> Result<Insight, Silent> {
    let e = evaluate(f, TODAY);
    assert!(e.reconciles(), "{e:?}");
    match e.insights.into_iter().find(|i| i.rule() == rule) {
        Some(i) => Ok(i),
        None => Err(e.silent.iter().find(|(r, _)| *r == rule).unwrap().1),
    }
}

#[test]
fn an_empty_ledger_is_silent() {
    let e = evaluate(&file(vec![]), TODAY);
    assert!(e.insights.is_empty());
    assert!(e.reconciles());
}

#[test]
fn first_read_needs_both_3000_words_and_100_slips() {
    let r = RuleId::FirstRead;
    assert_eq!(get(&yesterday_totals(2_999, 0, 100), r), Err(Silent::TooFewWords));
    assert_eq!(get(&yesterday_totals(3_000, 0, 99), r), Err(Silent::TooFewSlips));
    assert_eq!(get(&yesterday_totals(3_000, 0, 100), r), Ok(Insight::FirstRead { words: 3_000, slips: 100 }));
    // The split waits for the first read.
    assert_eq!(get(&yesterday_totals(2_999, 0, 100), RuleId::Split), Err(Silent::NoFirstRead));
}

#[test]
fn split_says_most_only_from_60_percent() {
    let mostly = |coord, precis| match get(&yesterday_totals(5_000, coord, precis), RuleId::Split) {
        Ok(Insight::Split { mostly, .. }) => mostly,
        other => panic!("{other:?}"),
    };
    assert_eq!(mostly(81, 119), Mostly::Neither); // 59.5 %
    assert_eq!(mostly(80, 120), Mostly::Precision); // 60 %
    assert_eq!(mostly(119, 81), Mostly::Neither);
    assert_eq!(mostly(120, 80), Mostly::Coordination);
}

#[test]
fn a_key_needs_20_observations() {
    // Against a large, clean background; 8 misses so only the count of times varies.
    let case = |correct| yesterday_keys(&[('e', 100_000, &[]), ('k', correct, &[('j', 8)])]);
    assert_eq!(get(&case(11), RuleId::Keys), Err(Silent::NoKeyQualifies)); // 19
    assert!(get(&case(12), RuleId::Keys).is_ok()); // 20
}

#[test]
fn a_key_needs_8_misses() {
    let case = |m| yesterday_keys(&[('e', 100_000, &[]), ('k', 30, &[('j', m)])]);
    assert_eq!(get(&case(7), RuleId::Keys), Err(Silent::NoKeyQualifies));
    assert!(get(&case(8), RuleId::Keys).is_ok());
}

#[test]
fn a_key_must_be_clearly_above_the_overall_rate_not_merely_above() {
    // e: 500 misses in 100,000. k: m misses in 1,000. At z = 3.3 the first m that
    // clears the bar is 13 (z = 2.9 would say 12; "merely above" would say 8).
    let case = |m: u32| yesterday_keys(&[('e', 99_500, &[('r', 500)]), ('k', 1_000 - m, &[('j', m)])]);
    assert_eq!(get(&case(12), RuleId::Keys), Err(Silent::NoKeyQualifies));
    assert_eq!(
        get(&case(13), RuleId::Keys),
        Ok(Insight::Keys { keys: vec![KeyCount { key: 'k', misses: 13, observed: 1_000 }] })
    );
}

#[test]
fn at_most_three_keys_most_often_first() {
    let f = yesterday_keys(&[
        ('e', 1_000_000, &[]),
        ('a', 100, &[('s', 20)]),
        ('b', 100, &[('v', 50)]),
        ('c', 100, &[('x', 30)]),
        ('d', 100, &[('f', 40)]),
        // Not a letter: never named.
        ('7', 100, &[('8', 90)]),
    ]);
    match get(&f, RuleId::Keys) {
        Ok(Insight::Keys { keys }) => assert_eq!(keys.iter().map(|k| k.key).collect::<String>(), "bdc"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_pair_needs_8_times_and_half_of_that_keys_misses() {
    let case = |to_j, to_l, to_i| yesterday_keys(&[('k', 500, &[('j', to_j), ('l', to_l), ('i', to_i)])]);
    assert_eq!(get(&case(7, 0, 0), RuleId::Pair), Err(Silent::NoPairQualifies));
    assert_eq!(get(&case(8, 0, 0), RuleId::Pair), Ok(Insight::Pair { meant: 'k', came_out: 'j', times: 8, of_misses: 8 }));
    assert_eq!(get(&case(8, 5, 4), RuleId::Pair), Err(Silent::NoPairQualifies)); // 8 of 17
    assert_eq!(get(&case(8, 4, 4), RuleId::Pair), Ok(Insight::Pair { meant: 'k', came_out: 'j', times: 8, of_misses: 16 }));
}

#[test]
fn a_pair_is_directed_and_the_most_frequent_one_is_said() {
    // 6 each way would be 12 "swaps"; directed, neither reaches 8.
    let both_ways = yesterday_keys(&[('i', 500, &[('o', 6)]), ('o', 500, &[('i', 6)])]);
    assert_eq!(get(&both_ways, RuleId::Pair), Err(Silent::NoPairQualifies));
    let two = yesterday_keys(&[('a', 500, &[('s', 9)]), ('n', 500, &[('b', 14)])]);
    assert_eq!(get(&two, RuleId::Pair), Ok(Insight::Pair { meant: 'n', came_out: 'b', times: 14, of_misses: 14 }));
}

/// Two complete weeks before `TODAY`, `days` typing days each.
fn weeks(earlier: &[(u64, u64)], later: &[(u64, u64)]) -> StatsFile {
    let mut rows = Vec::new();
    for (start, days) in [(today() - 14, earlier), (today() - 7, later)] {
        for (i, (words, slips)) in days.iter().enumerate() {
            rows.push(row(start + i as i64, "m", Some(totals(*words, 0, *slips)), &[]));
        }
    }
    file(rows)
}

#[test]
fn change_needs_4000_words_in_each_week() {
    let full = [(1_000, 30); 4];
    let short = [(1_000, 5), (1_000, 5), (1_000, 5), (999, 5)];
    let long = [(1_000, 5); 4];
    assert_eq!(get(&weeks(&full, &short), RuleId::Change), Err(Silent::WeekTooShort));
    assert_eq!(get(&weeks(&short, &full), RuleId::Change), Err(Silent::WeekTooShort));
    assert!(get(&weeks(&full, &long), RuleId::Change).is_ok());
}

#[test]
fn change_needs_3_typing_days_in_each_week() {
    let two = [(2_000, 10); 2];
    let three = [(1_400, 7); 3];
    let full = [(1_400, 42); 3];
    assert_eq!(get(&weeks(&full, &two), RuleId::Change), Err(Silent::WeekTooFewDays));
    assert!(get(&weeks(&full, &three), RuleId::Change).is_ok());
}

#[test]
fn change_speaks_only_beyond_95_percent_with_students_t() {
    let earlier = [(1_000, 30); 4];
    // Even days, so the spread is at its floor: 22 a day is inside t(6) = 2.447
    // (a plain 1.96 would speak), 21 is outside it.
    assert_eq!(get(&weeks(&earlier, &[(1_000, 22); 4]), RuleId::Change), Err(Silent::WithinDailyNoise));
    match get(&weeks(&earlier, &[(1_000, 21); 4]), RuleId::Change) {
        Ok(Insight::Change { earlier, later }) => {
            assert_eq!((earlier.words, earlier.slips, later.slips), (4_000, 120, 84));
            assert_eq!(later.start - earlier.start, 7);
            assert_eq!(later.start, today() - 7);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn change_stays_silent_when_the_days_themselves_wander_that_much() {
    let steady = weeks(&[(1_000, 30); 4], &[(1_000, 20); 4]);
    assert!(get(&steady, RuleId::Change).is_ok());
    // The same two weekly totals, from days that jump around.
    let lumpy = weeks(
        &[(1_000, 12), (1_000, 48), (1_000, 15), (1_000, 45)],
        &[(1_000, 5), (1_000, 35), (1_000, 8), (1_000, 32)],
    );
    assert_eq!(get(&lumpy, RuleId::Change), Err(Silent::WithinDailyNoise));
}

/// "95 %" has to mean it: with nothing changing, and days that wander more than
/// independent words would, the line should seldom speak.
#[test]
fn with_no_real_change_it_rarely_speaks() {
    let mut x = 12_345u64;
    let mut uniform = move || {
        x = x.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        ((x >> 11) as f64 / (1u64 << 53) as f64).clamp(1e-12, 1.0 - 1e-12)
    };
    let mut normal = move || (-2.0 * uniform().ln()).sqrt() * (std::f64::consts::TAU * uniform()).cos();
    let (mut spoke, trials) = (0, 4_000);
    for t in 0..trials {
        let n = 3 + t % 5; // 3..=7 typing days
        let mut week = || -> Vec<DayTotals> {
            (0..n)
                .map(|_| {
                    let words = (6_000 / n) as f64;
                    // day rate wanders (sd 0.45 points), then the words themselves
                    let rate = (0.03 + 0.0045 * normal()).max(0.002);
                    let slips = words * rate + (words * rate * (1.0 - rate)).sqrt() * normal();
                    totals(words as u64, 0, slips.round().max(0.0) as u64)
                })
                .collect()
        };
        let (a, b) = (week(), week());
        spoke += u32::from(beyond_daily_noise(&a, &b));
    }
    let share = f64::from(spoke) / f64::from(trials as u32);
    println!("CHANGE spoke with no real change: {:.1} % of {trials}", share * 100.0);
    assert!(share <= 0.055, "{share}");
}

#[test]
fn the_window_is_the_28_complete_days_before_today() {
    let at = |day: i64| file(vec![row(day, "m", Some(totals(3_000, 0, 100)), &[])]);
    let r = RuleId::FirstRead;
    assert!(get(&at(today() - 1), r).is_ok());
    assert!(get(&at(today() - 28), r).is_ok(), "day 28 counts");
    assert_eq!(get(&at(today() - 29), r), Err(Silent::TooFewWords), "day 29 doesn't");
    assert_eq!(get(&at(today()), r), Err(Silent::TooFewWords), "today isn't complete");
}

#[test]
fn two_devices_on_one_day_are_summed() {
    let f = file(vec![
        row(today() - 1, "mac", Some(totals(1_500, 0, 50)), &[('k', 15, &[('j', 4)])]),
        row(today() - 1, "pc", Some(totals(1_500, 0, 50)), &[('k', 15, &[('j', 4)])]),
    ]);
    assert_eq!(get(&f, RuleId::FirstRead), Ok(Insight::FirstRead { words: 3_000, slips: 100 }));
    assert_eq!(get(&f, RuleId::Pair), Ok(Insight::Pair { meant: 'k', came_out: 'j', times: 8, of_misses: 8 }));
}

#[test]
fn the_same_input_always_reads_the_same() {
    let f = everything();
    assert_eq!(evaluate(&f, TODAY), evaluate(&f.clone(), TODAY));
    let mut shuffled = f.clone();
    shuffled.rows.reverse();
    assert_eq!(evaluate(&shuffled, TODAY), evaluate(&f, TODAY));
    assert_eq!(insights(&f, "not a date"), vec![]);
}

fn everything() -> StatsFile {
    let mut f = weeks(&[(1_100, 40); 4], &[(1_100, 20); 4]);
    f.rows.push(row(
        today() - 20,
        "pc",
        None,
        &[('e', 100_000, &[]), ('i', 900, &[('o', 90)]), ('y', 900, &[('t', 50)]), ('k', 100, &[('j', 20)])],
    ));
    f
}

#[test]
fn all_five_can_speak_at_once() {
    let e = evaluate(&everything(), TODAY);
    assert_eq!(e.rules(), RuleId::ALL.to_vec(), "{e:?}");
}

const BANNED: &[&str] = &[
    "struggle", "struggles", "struggled", "struggling", "weak", "weaker", "weakest", "weakness",
    "should", "diagnosis", "diagnose", "diagnosed", "hand", "hands", "finger", "fingers", "thumb",
    "practice", "practise", "better", "worse", "improve", "improved", "improving", "improvement",
    "soon", "yet", "coming", "mistake", "mistakes", "error", "errors", "must", "need", "try",
];

/// Words that refer to something said somewhere else.
const POINTS_ELSEWHERE: &[&str] = &["that", "those", "above", "previous", "previously", "again", "also", "same", "such"];
/// First words that only make sense after an earlier sentence.
const OPENS_MID_THOUGHT: &[&str] = &["it", "they", "these", "this", "both", "most", "and", "but", "so", "which"];

fn banned_in(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphabetic())
        .map(str::to_lowercase)
        .filter(|w| BANNED.contains(&w.as_str()))
        .collect()
}

/// Every string literal in the copy file — so a template added without a test is
/// still scanned.
#[test]
fn no_template_uses_a_banned_word() {
    let src = include_str!("insights_copy.rs");
    let mut literals = Vec::new();
    for line in src.lines().filter(|l| !l.trim_start().starts_with("//")) {
        literals.extend(line.split('"').skip(1).step_by(2));
    }
    assert!(literals.iter().any(|l| l.starts_with("A first read")), "the scan sees the templates");
    for l in literals {
        assert!(banned_in(l).is_empty(), "{:?} in {l:?}", banned_in(l));
    }
}

#[test]
fn no_rendered_sentence_uses_a_banned_word_and_each_says_what_it_counts() {
    let kc = |key, misses| KeyCount { key, misses, observed: 5_900 };
    let w = |start, slips| Week { start, words: 4_100, slips };
    let every_branch = [
        Insight::FirstRead { words: 5_010, slips: 142 },
        Insight::Split { mostly: Mostly::Precision, precision: 135, coordination: 7 },
        Insight::Split { mostly: Mostly::Coordination, precision: 30, coordination: 112 },
        Insight::Split { mostly: Mostly::Neither, precision: 80, coordination: 62 },
        Insight::Keys { keys: vec![kc('i', 59)] },
        Insight::Keys { keys: vec![kc('i', 59), kc('o', 51)] },
        Insight::Keys { keys: vec![kc('i', 59), kc('o', 51), kc('y', 19)] },
        Insight::Pair { meant: 'k', came_out: 'j', times: 9, of_misses: 13 },
        Insight::Change { earlier: w(20_776, 120), later: w(20_783, 84) },
        Insight::Change { earlier: w(20_776, 84), later: w(20_783, 120) },
    ];
    for i in &every_branch {
        let s = sentence(i);
        assert!(banned_in(&s).is_empty(), "{:?} in {s}", banned_in(&s));
        assert!(s.contains("slip") || s.contains("came out"), "says what is counted: {s}");
        assert!(!s.contains("{"), "{s}");
    }
    // Shown one at a time, with nothing else on screen: none may lean on another.
    for i in &every_branch {
        let s = sentence(i);
        let words: Vec<String> = s.split(|c: char| !c.is_alphabetic()).map(str::to_lowercase).collect();
        let leaning: Vec<&String> = words.iter().filter(|w| POINTS_ELSEWHERE.contains(&w.as_str())).collect();
        assert!(leaning.is_empty(), "{leaning:?} points at something not on screen: {s}");
        assert!(!OPENS_MID_THOUGHT.contains(&words[0].as_str()), "opens mid-thought: {s}");
        assert!(s.contains("last 28 complete days") || s.contains("the 7 days from"), "says its own period: {s}");
    }
    // Every branch, word for word: each says exactly what it counted.
    let said: Vec<String> = every_branch.iter().map(sentence).collect();
    assert_eq!(
        said,
        vec![
            "A first read of the last 28 complete days: you corrected a small letter slip in 142 of 5,010 words (2.8%).",
            "Of the slips you corrected in the last 28 complete days, most were precision: 135 precision (a wrong, extra or missing letter) and 7 coordination (two neighbouring letters swapped).",
            "Of the slips you corrected in the last 28 complete days, most were coordination: 30 precision (a wrong, extra or missing letter) and 112 coordination (two neighbouring letters swapped).",
            "The slips you corrected in the last 28 complete days were a mix, with neither kind at 60%: 80 precision (a wrong, extra or missing letter) and 62 coordination (two neighbouring letters swapped).",
            "In the last 28 complete days, these letters came out as another key more often than your letters overall, counted where you corrected it: i (59 of 5,900 times). Dropped, doubled and swapped letters are not in this count.",
            "In the last 28 complete days, these letters came out as another key more often than your letters overall, counted where you corrected it: i (59 of 5,900 times) and o (51 of 5,900 times). Dropped, doubled and swapped letters are not in this count.",
            "In the last 28 complete days, these letters came out as another key more often than your letters overall, counted where you corrected it: i (59 of 5,900 times), o (51 of 5,900 times) and y (19 of 5,900 times). Dropped, doubled and swapped letters are not in this count.",
            "In the last 28 complete days, when you meant k and another key came out, it was j 9 of 13 times, counted where you corrected it. Dropped, doubled and swapped letters are not in this count.",
            "Words where you corrected a small letter slip: 2.9% in the 7 days from 19 November 2026 (120 of 4,100 words), and 2.0% in the 7 days from 26 November 2026 (84 of 4,100 words).",
            "Words where you corrected a small letter slip: 2.0% in the 7 days from 19 November 2026 (84 of 4,100 words), and 2.9% in the 7 days from 26 November 2026 (120 of 4,100 words).",
        ]
    );
}

#[test]
fn dates_round_trip_and_impossible_ones_are_refused() {
    assert_eq!(day_number("1970-01-01"), Some(0));
    assert_eq!(civil(day_number("2028-02-29").unwrap()), (2028, 2, 29));
    for bad in ["2027-02-29", "2027-13-01", "2027-1", "x", "2027-01-01-01"] {
        assert_eq!(day_number(bad), None, "{bad}");
    }
}
