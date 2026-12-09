//! The numbers behind the menu-bar Progress glance, worked out in one place so
//! the screen only prints them. Read-only over `progress_snapshots.json`.
//!
//! **Accuracy** = the share of words with no corrected slip, over the last
//! [`WEEK`] calendar days including today. Coordination and precision are the
//! same share for one kind of slip each, so the three do not add up. Typos left
//! in the text are not seen.

use std::path::Path;

use correction_engine::insights::{
    beyond_daily_noise, day_number, CHANGE_MIN_DAYS, CHANGE_MIN_WORDS,
};
use correction_engine::stats_ledger::DayTotals;

pub const WEEK: i64 = 7;
/// Fewer words than this in the week and no percentage is shown.
pub const MIN_WORDS: u64 = 200;
const FILE: &str = "progress_snapshots.json";

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Share {
    /// As shown, e.g. `"99.0%"`.
    pub label: String,
    /// 0–100, for the bar.
    pub percent: f64,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Glance {
    pub words_today: u64,
    /// Absent until the week holds [`MIN_WORDS`].
    pub accuracy: Option<Share>,
    pub coordination: Option<Share>,
    pub precision: Option<Share>,
    /// This week's slip share is below the week before's by more than the days
    /// themselves wander. Never set for anything else; there is no "worse".
    pub fewer_slips_than_week_before: bool,
}

#[derive(serde::Deserialize)]
struct Row {
    date: String,
    words: u64,
    slips: u64,
    coord: u64,
    precis: u64,
}

#[derive(serde::Deserialize)]
struct File {
    days: Vec<Row>,
}

/// The share of words without such a slip, to `places` decimals. It reads 100
/// only when there were none: rounding never hides a slip.
pub(crate) fn share(words: u64, slips: u64, places: usize) -> Share {
    let scale = 10f64.powi(places as i32);
    let exact = 100.0 * (words.saturating_sub(slips)) as f64 / words.max(1) as f64;
    let mut percent = (exact * scale).round() / scale;
    if slips > 0 {
        percent = percent.min(100.0 - 1.0 / scale);
    }
    Share {
        label: format!("{percent:.places$}%"),
        percent,
    }
}

/// `counted_since` = the day number from which words have been counted the way
/// they are now (see [`counted_since`]); weeks reaching back to it or before are
/// never compared, so a change in counting can't pass for a change in typing.
fn glance(rows: &[Row], today: i64, counted_since: Option<i64>) -> Glance {
    // The days of the week that ends `back` days before today.
    let week = |back: i64| -> Vec<DayTotals> {
        rows.iter()
            .filter(|r| {
                day_number(&r.date).is_some_and(|d| d <= today - back && d > today - back - WEEK)
            })
            .filter(|r| r.words > 0)
            .map(|r| DayTotals {
                words: r.words,
                slips: r.slips,
                coord: r.coord,
                precis: r.precis,
            })
            .collect()
    };
    let sum = |days: &[DayTotals], f: fn(&DayTotals) -> u64| days.iter().map(f).sum::<u64>();
    let (now, before) = (week(0), week(WEEK));
    let words = sum(&now, |d| d.words);
    let enough = words >= MIN_WORDS;
    let of = |slips: u64, places| enough.then(|| share(words, slips, places));
    let comparable = |days: &[DayTotals]| {
        sum(days, |d| d.words) >= CHANGE_MIN_WORDS && days.len() >= CHANGE_MIN_DAYS
    };
    let one_method = counted_since.is_some_and(|since| today - 2 * WEEK + 1 > since);
    let fewer = one_method
        && comparable(&now)
        && comparable(&before)
        && sum(&now, |d| d.slips) * sum(&before, |d| d.words) < sum(&before, |d| d.slips) * words
        && beyond_daily_noise(&before, &now);
    Glance {
        words_today: rows
            .iter()
            .filter(|r| day_number(&r.date) == Some(today))
            .map(|r| r.words)
            .sum(),
        accuracy: of(sum(&now, |d| d.slips), 0),
        coordination: of(sum(&now, |d| d.coord), 1),
        precision: of(sum(&now, |d| d.precis), 1),
        fewer_slips_than_week_before: fewer,
    }
}

/// The day the data folder took its current layout, which is when word counting
/// last changed (0.4.0). Unknown = no comparison.
pub(crate) fn counted_since(dir: &Path) -> Option<i64> {
    let bytes = std::fs::read(dir.join(crate::data_upgrade::VERSION_FILE)).ok()?;
    let marker: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    day_number(&crate::engine::local_date(
        marker.get("migrated_ms")?.as_u64()?,
    ))
}

/// The glance as of `today` (`YYYY-MM-DD`, local). No file yet is an empty
/// glance; a file that can't be read or understood is an error, never zeros.
pub fn read(dir: &Path, today: &str) -> Result<Glance, String> {
    let today = day_number(today).ok_or("today's date is not a date")?;
    let rows = match std::fs::read(dir.join(FILE)) {
        Ok(bytes) => {
            serde_json::from_slice::<File>(&bytes)
                .map_err(|e| format!("could not understand {FILE}: {e}"))?
                .days
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(format!("could not read {FILE}: {e}")),
    };
    Ok(glance(&rows, today, counted_since(dir)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use correction_engine::insights::civil;

    const TODAY: i64 = 20_800;
    const LONG_AGO: Option<i64> = Some(TODAY - 100);

    fn row(back: i64, words: u64, coord: u64, precis: u64) -> Row {
        let (y, m, d) = civil(TODAY - back);
        Row {
            date: format!("{y:04}-{m:02}-{d:02}"),
            words,
            slips: coord + precis,
            coord,
            precis,
        }
    }

    fn weeks(this: (u64, u64, u64), before: (u64, u64, u64)) -> Vec<Row> {
        (0..14)
            .map(|back| {
                let (w, c, p) = if back < 7 { this } else { before };
                row(back, w, c, p)
            })
            .collect()
    }

    #[test]
    fn accuracy_is_the_week_including_today_and_nothing_older() {
        let mut rows = weeks((900, 9, 45), (900, 9, 45));
        rows[0] = row(0, 1101, 11, 60);
        rows.push(row(14, 500, 200, 200));
        let g = glance(&rows, TODAY, LONG_AGO);
        assert_eq!(g.words_today, 1101);
        assert_eq!(g.accuracy.unwrap().label, "94%");
        assert_eq!(g.coordination.unwrap().label, "99.0%");
        assert_eq!(g.precision.unwrap().label, "94.9%");
        // Tomorrow's row (a clock set back) is not part of the week either.
        rows.push(row(-1, 5000, 2000, 2000));
        assert_eq!(
            glance(&rows, TODAY, LONG_AGO).accuracy.unwrap().label,
            "94%"
        );
    }

    #[test]
    fn rounding_never_hides_a_slip() {
        assert_eq!(share(100_000, 1, 0).label, "99%");
        assert_eq!(share(100_000, 1, 1).label, "99.9%");
        assert_eq!(share(500, 0, 0).label, "100%");
        assert_eq!(share(1000, 28, 0).label, "97%");
        assert_eq!(share(1000, 24, 0).label, "98%");
    }

    #[test]
    fn a_thin_week_shows_no_percentage_but_still_counts_today() {
        let g = glance(&[row(0, MIN_WORDS - 1, 0, 3)], TODAY, LONG_AGO);
        assert_eq!((g.words_today, g.accuracy), (MIN_WORDS - 1, None));
        assert!(glance(&[row(0, MIN_WORDS, 0, 3)], TODAY, LONG_AGO)
            .accuracy
            .is_some());
        assert_eq!(glance(&[], TODAY, LONG_AGO).words_today, 0);
    }

    #[test]
    fn fewer_slips_is_said_only_when_it_is_so() {
        let said = |this, before| {
            glance(&weeks(this, before), TODAY, LONG_AGO).fewer_slips_than_week_before
        };
        assert!(said((900, 9, 45), (900, 9, 90)), "a clear drop");
        assert!(
            !said((900, 9, 90), (900, 9, 45)),
            "a clear rise is never remarked on"
        );
        assert!(!said((900, 9, 45), (900, 9, 45)), "the same");
        assert!(!said((900, 9, 45), (900, 9, 46)), "inside what days wander");
        // Same drop, but the earlier week is too short to compare.
        assert!(
            !said((900, 9, 45), (571, 6, 57)),
            "3,997 words is not enough"
        );
        assert!(said((900, 9, 45), (572, 6, 57)));
        let mut two_days = weeks((900, 9, 45), (0, 0, 0));
        two_days[7] = row(7, 3000, 30, 300);
        two_days[8] = row(8, 3000, 30, 300);
        assert!(
            !glance(&two_days, TODAY, LONG_AGO).fewer_slips_than_week_before,
            "two days"
        );
    }

    #[test]
    fn weeks_counted_differently_are_never_compared() {
        let rows = weeks((900, 9, 45), (900, 9, 90));
        let said = |since| glance(&rows, TODAY, since).fewer_slips_than_week_before;
        assert!(said(Some(TODAY - 14)), "both weeks start after the change");
        assert!(
            !said(Some(TODAY - 13)),
            "the earlier week holds the day of the change"
        );
        assert!(!said(Some(TODAY)), "changed today");
        assert!(!said(None), "unknown");
        assert!(
            glance(&rows, TODAY, None).accuracy.is_some(),
            "the week itself still shows"
        );
    }

    #[test]
    fn an_unreadable_file_is_an_error_and_no_file_is_empty() {
        let d = std::env::temp_dir().join(format!("tcd-glance-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        assert_eq!(read(&d, "2027-01-15").unwrap().words_today, 0);
        std::fs::write(d.join(FILE), "{ broken").unwrap();
        assert!(read(&d, "2027-01-15").is_err());
        assert_eq!(std::fs::read_to_string(d.join(FILE)).unwrap(), "{ broken");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// The dropdown's words: no grading, no pressure, nothing from later sub-builds.
    #[test]
    fn the_glance_copy_never_grades() {
        let all = include_str!("../../src/lib/progressCopy.ts");
        // The opt-in speed words live in their own block, used by the app's
        // Progress screen only; the dropdown must never reach for them.
        let (from, to) = (
            all.find("/** The opt-in speed numbers").expect("the speed copy"),
            all.find("export const storyCopy").expect("the story copy"),
        );
        let copy = format!("{}{}", &all[..from], &all[to..]).to_lowercase();
        let panel = include_str!("../../src/routes/ProgressPanel.svelte").to_lowercase();
        for never in ["speedcopy", "savedcopy", "showspeed", "read_typing_speed", "read_time_saved", "words a minute"] {
            assert!(!panel.contains(never), "the dropdown reaches for {never:?}");
        }
        let code: String = copy
            .lines()
            .filter(|l| !l.trim_start().starts_with("//"))
            .collect();
        for banned in [
            "rock steady",
            "barely",
            "worse",
            "streak",
            "goal",
            "score",
            "target",
            "wpm",
            "speed",
            "should",
            "practice",
            "mistake",
            "struggl",
            "mis-hit",
            "trip you",
            "hand slips",
        ] {
            assert!(!code.contains(banned), "the glance says {banned:?}");
        }
    }
}
