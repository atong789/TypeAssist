//! What the app's Progress screen shows beneath the keyboard, worked out in one
//! place so the screen only prints it. Read-only over `progress_snapshots.json`.
//!
//! **A section appears only when its data is meaningful.** Below its bar it is
//! simply absent (`None`): no placeholder, no "coming soon", the same rule the
//! insight sentences follow. The bars below are set the way the insight rules'
//! are — enough data that the reading isn't noise — and each is locked just under
//! and just over in the tests; don't move one to make a section appear.
//!
//! * **Recovery** (weekly accuracy): fixed weekly buckets counted from
//!   1970-01-01 (the insight rules' own), **complete weeks only**. A week
//!   *qualifies* with at least [`WEEK_MIN_WORDS`] words over at least
//!   [`WEEK_MIN_DAYS`] typing days (at ~3 % slips, 1,000 words gives a reading
//!   good to about half a point). The trend shows once there are
//!   [`MIN_SPAN_WEEKS`] weeks (about three months) from the first qualifying week
//!   to the last, [`MIN_QUALIFYING_WEEKS`] of them qualifying, and at least
//!   two in three of the weeks in that span qualifying — consistency, not a
//!   few good weeks far apart. Thin and empty weeks stay in the picture as such.
//!   The day word counting changed is marked, never smoothed over.
//! * **Taken off your plate**: the 28 complete days before today (the insight
//!   window, rolling, never a calendar month). Shown once the daily counts hold
//!   [`PLATE_MIN_ANSWERED`] offers taken or retyped, [`PLATE_MIN_TAKEN`] of them taken, on at least
//!   [`PLATE_MIN_DAYS`] days.

use std::path::Path;

use correction_engine::insights::{civil, day_number, WINDOW_DAYS};
use serde::{Deserialize, Serialize};

use crate::progress_glance::{counted_since, share};

const FILE: &str = "progress_snapshots.json";

pub const WEEK_MIN_WORDS: u64 = 1_000;
pub const WEEK_MIN_DAYS: usize = 3;
pub const MIN_SPAN_WEEKS: i64 = 12;
pub const MIN_QUALIFYING_WEEKS: usize = 8;

/// Offers taken or retyped: what the screen adds up (the offers *shown* are not on
/// it, so they are not the bar).
pub const PLATE_MIN_ANSWERED: u64 = 20;
pub const PLATE_MIN_TAKEN: u64 = 10;
pub const PLATE_MIN_DAYS: usize = 7;

/// The chart's fixed vertical scale, so small wobbles stay small.
pub const SCALE_MIN: f64 = 80.0;
pub const SCALE_MAX: f64 = 100.0;

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WeekKind {
    /// Enough typing to read.
    Ok,
    /// Some typing, too little to read.
    Thin,
    /// None.
    None,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TrendWeek {
    /// The week's first day, e.g. `"18 Jun"`.
    pub label: String,
    pub kind: WeekKind,
    /// Share of words with no corrected slip, 0–100. Present for `ok` and `thin`
    /// weeks (a thin one is drawn hollow and never joined up).
    pub percent: Option<f64>,
    /// As shown, e.g. `"96.6%"`.
    pub shown: Option<String>,
    pub words: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CountingChange {
    /// The week (index into `weeks`) holding the day word counting changed.
    pub week: usize,
    /// e.g. `"1 Dec"`.
    pub date: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Trend {
    pub weeks: Vec<TrendWeek>,
    pub scale_min: f64,
    pub scale_max: f64,
    pub counting_change: Option<CountingChange>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Plate {
    pub taken: u64,
    pub retyped: u64,
    /// Taken + retyped: the headline. Offers left as typed are not counted: they
    /// mix "chose to keep", "never noticed" and "left a typo", so they say nothing.
    pub answered: u64,
    pub days: usize,
}

/// Either may be absent. An absent section is not drawn at all.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Story {
    pub trend: Option<Trend>,
    pub plate: Option<Plate>,
}

#[derive(Deserialize)]
struct Row {
    date: String,
    words: u64,
    slips: u64,
    #[serde(default)]
    bubbles_shown: Option<u64>,
    #[serde(default)]
    accepted: Option<u64>,
    #[serde(default)]
    self_matched: Option<u64>,
}

#[derive(Deserialize)]
struct File {
    days: Vec<Row>,
}

fn week_label(week: i64) -> String {
    let (_, m, d) = civil(week * 7);
    format!("{d} {}", MONTHS[(m - 1) as usize])
}

fn trend(rows: &[Row], today: i64, counted_since: Option<i64>) -> Option<Trend> {
    let current = today.div_euclid(7);
    // Per complete week: words, slips, typing days.
    let mut weeks: std::collections::BTreeMap<i64, (u64, u64, usize)> = Default::default();
    for r in rows.iter().filter(|r| r.words > 0) {
        let Some(d) = day_number(&r.date) else {
            continue;
        };
        let w = d.div_euclid(7);
        if w >= current {
            continue; // this week isn't over
        }
        let e = weeks.entry(w).or_default();
        e.0 += r.words;
        e.1 += r.slips;
        e.2 += 1;
    }
    let qualifies = |w: &(u64, u64, usize)| w.0 >= WEEK_MIN_WORDS && w.2 >= WEEK_MIN_DAYS;
    let ok: Vec<i64> = weeks
        .iter()
        .filter(|(_, w)| qualifies(w))
        .map(|(k, _)| *k)
        .collect();
    let (&first, &last) = (ok.first()?, ok.last()?);
    let span = last - first + 1;
    if span < MIN_SPAN_WEEKS || ok.len() < MIN_QUALIFYING_WEEKS || (ok.len() as i64) * 3 < span * 2
    {
        return None;
    }
    // From the first readable week to the last complete one, nothing skipped.
    let drawn: Vec<TrendWeek> = (first..current)
        .map(|w| match weeks.get(&w) {
            Some(&(words, slips, days)) => {
                let s = share(words, slips, 1);
                TrendWeek {
                    label: week_label(w),
                    kind: if qualifies(&(words, slips, days)) {
                        WeekKind::Ok
                    } else {
                        WeekKind::Thin
                    },
                    percent: Some(s.percent),
                    shown: Some(s.label),
                    words,
                }
            }
            None => TrendWeek {
                label: week_label(w),
                kind: WeekKind::None,
                percent: None,
                shown: None,
                words: 0,
            },
        })
        .collect();
    let counting_change = counted_since.and_then(|day| {
        let week = day.div_euclid(7);
        (first..current).contains(&week).then(|| {
            let (_, m, d) = civil(day);
            CountingChange {
                week: (week - first) as usize,
                date: format!("{d} {}", MONTHS[(m - 1) as usize]),
            }
        })
    });
    Some(Trend {
        weeks: drawn,
        scale_min: SCALE_MIN,
        scale_max: SCALE_MAX,
        counting_change,
    })
}

fn plate(rows: &[Row], today: i64) -> Option<Plate> {
    let mut p = Plate {
        taken: 0,
        retyped: 0,
        answered: 0,
        days: 0,
    };
    for r in rows {
        let Some(d) = day_number(&r.date) else {
            continue;
        };
        if d < today - WINDOW_DAYS || d >= today {
            continue;
        }
        // A day from before the counts existed is absent, never zero.
        let Some(shown) = r.bubbles_shown else {
            continue;
        };
        let (taken, retyped) = (r.accepted.unwrap_or(0), r.self_matched.unwrap_or(0));
        p.taken += taken;
        p.retyped += retyped;
        p.answered += taken + retyped;
        if shown > 0 {
            p.days += 1;
        }
    }
    (p.answered >= PLATE_MIN_ANSWERED && p.taken >= PLATE_MIN_TAKEN && p.days >= PLATE_MIN_DAYS)
        .then_some(p)
}

/// The sections as of `today` (`YYYY-MM-DD`, local). No file is no sections; a
/// file that can't be read or understood is an error, never zeros.
pub fn read(dir: &Path, today: &str) -> Result<Story, String> {
    let today = day_number(today).ok_or("today's date is not a date")?;
    let rows = match std::fs::read(dir.join(FILE)) {
        Ok(bytes) => {
            serde_json::from_slice::<File>(&bytes)
                .map_err(|e| format!("could not understand {FILE}: {e}"))?
                .days
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Story::default()),
        Err(e) => return Err(format!("could not read {FILE}: {e}")),
    };
    Ok(Story {
        trend: trend(&rows, today, counted_since(dir)),
        plate: plate(&rows, today),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A Thursday, the first day of a bucket: 20_797 = 2971 × 7.
    const TODAY: i64 = 20_797 + 3; // mid-week, so this week is incomplete

    fn day(n: i64) -> String {
        let (y, m, d) = civil(n);
        format!("{y:04}-{m:02}-{d:02}")
    }

    fn row(n: i64, words: u64, slips: u64) -> Row {
        Row {
            date: day(n),
            words,
            slips,
            bubbles_shown: None,
            accepted: None,
            self_matched: None,
        }
    }

    /// `weeks_back` is 1 for the last complete week. Three typing days.
    fn week(weeks_back: i64, words_per_day: u64, slips_per_day: u64, days: i64) -> Vec<Row> {
        let start = TODAY.div_euclid(7) * 7 - 7 * weeks_back;
        (0..days)
            .map(|i| row(start + i, words_per_day, slips_per_day))
            .collect()
    }

    /// `n` consecutive good weeks ending with the last complete one.
    fn good_weeks(n: i64) -> Vec<Row> {
        (1..=n).flat_map(|b| week(b, 400, 12, 3)).collect()
    }

    #[test]
    fn the_trend_waits_for_about_three_months_of_weeks() {
        assert!(trend(&good_weeks(12), TODAY, None).is_some());
        assert!(
            trend(&good_weeks(11), TODAY, None).is_none(),
            "11 weeks is under 12"
        );
    }

    #[test]
    fn the_trend_needs_enough_qualifying_weeks() {
        // 12 weeks, 8 good: 8 of 12 is two in three exactly.
        let mut rows: Vec<Row> = (1..=12)
            .flat_map(|b| {
                if b % 3 == 2 {
                    week(b, 100, 3, 3)
                } else {
                    week(b, 400, 12, 3)
                }
            })
            .collect();
        let t = trend(&rows, TODAY, None).expect("8 of 12 qualify");
        assert_eq!(
            t.weeks.iter().filter(|w| w.kind == WeekKind::Thin).count(),
            4
        );
        // One more week too thin: 7 of 12 is under both bars.
        rows.retain(|r| day_number(&r.date).unwrap().div_euclid(7) != TODAY.div_euclid(7) - 1);
        rows.extend(week(1, 100, 3, 3));
        assert!(trend(&rows, TODAY, None).is_none(), "7 qualifying weeks");
        // 8 qualifying weeks spread over 13 is under two in three; over 12 it isn't.
        let spread = |last: i64| -> Vec<Row> {
            (1..=last)
                .flat_map(|b| {
                    if b <= 7 || b == last {
                        week(b, 400, 12, 3)
                    } else {
                        vec![]
                    }
                })
                .collect()
        };
        assert!(trend(&spread(13), TODAY, None).is_none(), "8 of 13");
        assert!(trend(&spread(12), TODAY, None).is_some(), "8 of 12");
    }

    #[test]
    fn a_week_qualifies_at_1000_words_over_3_days_and_not_below() {
        let first_is = |rows: &[Row]| trend(rows, TODAY, None).map(|t| t.weeks[0].kind.clone());
        let mut rows = good_weeks(12);
        let start = TODAY.div_euclid(7) * 7 - 7 * 12;
        rows.retain(|r| day_number(&r.date).unwrap().div_euclid(7) != start.div_euclid(7));
        // The earliest week at 1,000 words in 3 days qualifies...
        let mut at_bar = rows
            .iter()
            .map(|r| row(day_number(&r.date).unwrap(), r.words, r.slips))
            .collect::<Vec<_>>();
        at_bar.extend([
            row(start, 334, 10),
            row(start + 1, 333, 10),
            row(start + 2, 333, 10),
        ]);
        assert_eq!(first_is(&at_bar), Some(WeekKind::Ok));
        // ...one word fewer is thin, and the span then starts a week later: 11 weeks.
        let mut under = rows
            .iter()
            .map(|r| row(day_number(&r.date).unwrap(), r.words, r.slips))
            .collect::<Vec<_>>();
        under.extend([
            row(start, 333, 10),
            row(start + 1, 333, 10),
            row(start + 2, 333, 10),
        ]);
        assert_eq!(
            first_is(&under),
            None,
            "999 words: the span is only 11 weeks"
        );
        // Two days at 1,000 words is not enough either.
        let mut two = rows
            .iter()
            .map(|r| row(day_number(&r.date).unwrap(), r.words, r.slips))
            .collect::<Vec<_>>();
        two.extend([row(start, 500, 15), row(start + 1, 500, 15)]);
        assert_eq!(first_is(&two), None);
    }

    #[test]
    fn this_week_is_never_drawn_and_thin_or_empty_weeks_stay_in_the_picture() {
        let mut rows = good_weeks(12);
        rows.extend(week(0, 900, 5, 1)); // this week: incomplete
        rows.retain(|r| day_number(&r.date).unwrap().div_euclid(7) != TODAY.div_euclid(7) - 5);
        rows.extend(week(5, 60, 2, 1)); // a thin week
        rows.retain(|r| day_number(&r.date).unwrap().div_euclid(7) != TODAY.div_euclid(7) - 3); // an empty one
        let t = trend(&rows, TODAY, None).unwrap();
        assert_eq!(t.weeks.len(), 12, "12 complete weeks, none for this one");
        let kinds: Vec<_> = t.weeks.iter().map(|w| w.kind.clone()).collect();
        assert_eq!(kinds[12 - 5], WeekKind::Thin);
        assert_eq!(kinds[12 - 3], WeekKind::None);
        assert!(t.weeks[12 - 3].percent.is_none());
        assert!(
            t.weeks[12 - 5].percent.is_some(),
            "a thin week still has its value, to draw hollow"
        );
        assert_eq!((t.scale_min, t.scale_max), (80.0, 100.0));
        assert_eq!(t.weeks[0].shown.as_deref(), Some("97.0%"));
    }

    #[test]
    fn the_day_counting_changed_is_marked_where_it_falls() {
        let rows = good_weeks(14);
        let start = TODAY.div_euclid(7) - 14;
        let day_in_week_5 = (start + 5) * 7 + 2;
        let t = trend(&rows, TODAY, Some(day_in_week_5)).unwrap();
        assert_eq!(t.counting_change.as_ref().map(|c| c.week), Some(5));
        assert!(t.counting_change.unwrap().date.contains(' '));
        assert!(
            trend(&rows, TODAY, Some(start * 7 - 10))
                .unwrap()
                .counting_change
                .is_none(),
            "before the picture"
        );
        assert!(
            trend(&rows, TODAY, Some(TODAY))
                .unwrap()
                .counting_change
                .is_none(),
            "in an unfinished week"
        );
        assert!(trend(&rows, TODAY, None).unwrap().counting_change.is_none());
    }

    fn offers(back: i64, shown: u64, taken: u64, retyped: u64) -> Row {
        Row {
            bubbles_shown: Some(shown),
            accepted: Some(taken),
            self_matched: Some(retyped),
            ..row(TODAY - back, 500, 15)
        }
    }

    /// `days` days of `per` offers each, `taken_per` taken.
    fn offer_days(days: i64, per: u64, taken_per: u64) -> Vec<Row> {
        (1..=days).map(|b| offers(b, per, taken_per, 0)).collect()
    }

    #[test]
    fn the_plate_waits_for_a_meaningful_amount_of_help() {
        // Taken + retyped: 19 is under, 20 is over (7 days, 14 taken either way).
        let mut rows: Vec<Row> = (1..=6).map(|b| offers(b, 5, 2, 0)).collect();
        rows.push(offers(7, 5, 2, 5));
        assert!(plate(&rows, TODAY).is_none(), "19 taken or retyped");
        rows[6] = offers(7, 5, 2, 6);
        assert_eq!(plate(&rows, TODAY).unwrap().answered, 20, "20");
        // Offers merely shown don't count: plenty shown, 14 answered.
        let shown_only: Vec<Row> = (1..=7).map(|b| offers(b, 100, 2, 0)).collect();
        assert!(plate(&shown_only, TODAY).is_none(), "700 shown, 14 answered");
        // Taken: 9 is under, 10 is over (20+ answered either way).
        let mut few: Vec<Row> = (2..=7).map(|b| offers(b, 5, 0, 0)).collect();
        few.push(offers(1, 30, 9, 11));
        assert!(plate(&few, TODAY).is_none(), "9 taken");
        few[6] = offers(1, 30, 10, 11);
        assert_eq!(plate(&few, TODAY).unwrap().taken, 10, "10 taken");
        // Days: 6 is under, 7 is over.
        assert!(plate(&offer_days(6, 10, 4), TODAY).is_none(), "6 days");
        assert!(plate(&offer_days(7, 10, 4), TODAY).is_some(), "7 days");
    }

    #[test]
    fn the_plate_counts_the_28_complete_days_and_only_what_was_answered() {
        let mut rows: Vec<Row> = (1..=28).map(|b| offers(b, 4, 1, 1)).collect();
        rows.push(offers(0, 1000, 500, 0)); // today isn't in it
        rows.push(offers(29, 1000, 500, 0)); // nor the day before the window
        let p = plate(&rows, TODAY).unwrap();
        assert_eq!((p.taken, p.retyped, p.answered, p.days), (28, 28, 56, 28));
        assert_eq!(p.taken + p.retyped, p.answered);
        // Days from before the counts existed are absent, not zero.
        let mut old = offer_days(10, 5, 2);
        old.extend((11..=20).map(|b| row(TODAY - b, 500, 15)));
        assert_eq!(plate(&old, TODAY).unwrap().days, 10);
    }

    /// The screen's words: the value view is a rolling "last 28 days", never a
    /// month; a section that has nothing to say is not drawn at all.
    #[test]
    fn the_screen_says_last_28_days_and_draws_nothing_it_has_no_data_for() {
        let copy = include_str!("../../src/lib/progressCopy.ts");
        let story = &copy[copy
            .find("export const storyCopy")
            .expect("the section copy")..];
        assert!(
            !story.to_lowercase().contains("this month"),
            "it is rolling, not a month"
        );
        assert!(
            story.matches("last 28 days").count() >= 3,
            "the window, the count line and the footer"
        );
        let footer = story.find("Counted from the offers").expect("the footer");
        assert!(story[footer..]
            .lines()
            .next()
            .unwrap()
            .contains("in the last 28 days"));
        assert!(
            !story.contains("Left as typed") && !story.contains("left as typed"),
            "that bucket mixes opposite meanings and is gone"
        );
        for banned in [
            "streak", "goal", "score", "target", "speed", "should", "practice", "mistake",
            "struggl", "worse", "better",
        ] {
            assert!(
                !story.to_lowercase().contains(banned),
                "the section copy says {banned:?}"
            );
        }
        let screen = include_str!("../../src/routes/Progress.svelte");
        for gate in [
            "{#if noticing.length > 0}",
            "{#if story?.trend}",
            "{#if story?.plate}",
            "activeRows.length >= MIN_WORDS_SHOWN",
        ] {
            assert!(screen.contains(gate), "{gate} guards its section");
        }
    }

    /// Reads the real (or `TYPEASSIST_DATA_DIR`) data folder, read-only, and prints
    /// what the screen would draw. `cargo test -p typeassist-app real_story_smoke -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn real_story_smoke() {
        let dir = crate::typeassist_data_dir().expect("a data folder");
        let story = read(&dir, &crate::engine::local_today()).expect("readable");
        match &story.trend {
            Some(t) => println!(
                "TREND: {} weeks, {} readable, {} thin, {} empty; counting change {:?}",
                t.weeks.len(),
                t.weeks.iter().filter(|w| w.kind == WeekKind::Ok).count(),
                t.weeks.iter().filter(|w| w.kind == WeekKind::Thin).count(),
                t.weeks.iter().filter(|w| w.kind == WeekKind::None).count(),
                t.counting_change
            ),
            None => println!("TREND: absent"),
        }
        println!("PLATE: {:?}", story.plate);
    }

    #[test]
    fn no_file_is_no_sections_and_an_unreadable_one_is_an_error() {
        let d = std::env::temp_dir().join(format!("tcd-story-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        assert_eq!(read(&d, "2027-01-15").unwrap(), Story::default());
        std::fs::write(d.join(FILE), "{ broken").unwrap();
        assert!(read(&d, "2027-01-15").is_err());
        assert_eq!(
            std::fs::read_to_string(d.join(FILE)).unwrap(),
            "{ broken",
            "a read never moves it"
        );
        let _ = std::fs::remove_dir_all(&d);
    }
}
