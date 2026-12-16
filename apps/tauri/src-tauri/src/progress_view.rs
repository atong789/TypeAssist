//! Which of the two dropdown views a person is shown, worked out from their own
//! typing and nothing else. Read-only over `progress_snapshots.json`.
//!
//! The richer report is the default. The calm card is shown once BOTH of these
//! have held together, on the same past day, measured against the person's OWN
//! earlier typing (no outside number, no benchmark):
//!
//!   (a) their slip share has come down from their own baseline, by more than
//!       their days wander, and stayed down for [`Tuning::held_windows`] weeks
//!       in a row; and
//!   (b) over those same weeks they took enough of Jordan's offers.
//!
//! **One-way, with nothing stored.** The answer is "was there ever a past day on
//! which both held, judged only from the days up to it?". Each past judgement
//! reads only rows up to its own day, so rows added later can never change an
//! earlier answer: a bad week afterwards cannot take it back. Nothing is written
//! and nothing is named: no stage, no flag on disk, no label.
//!
//! A slip rate that falls because Jordan caught the word and the person took
//! the fix is the intended signal; it is not separated from hands improving.
//!
//! Every number that decides this lives in [`TUNING`] and is a PLACEHOLDER.

use std::path::Path;

use correction_engine::insights::{beyond_daily_noise, day_number};
use correction_engine::stats_ledger::DayTotals;

/// Every threshold, in one place. **PLACEHOLDERS — none of these is measured.**
/// Each needs real tester data before it means anything; do not scatter copies
/// of these numbers elsewhere (a test fails if a literal appears outside here).
pub struct Tuning {
    /// The baseline = the person's first this-many typing days (after the day
    /// word counting last changed). PLACEHOLDER.
    pub baseline_days: usize,
    /// …and it must hold at least this many words. PLACEHOLDER.
    pub baseline_min_words: u64,
    /// One window = this many calendar days. PLACEHOLDER (a week).
    pub window_days: i64,
    /// A window needs at least this many words to be judged. PLACEHOLDER.
    pub window_min_words: u64,
    /// …typed on at least this many days. PLACEHOLDER.
    pub window_min_days: usize,
    /// How many windows in a row must sit below the baseline ("held").
    /// PLACEHOLDER.
    pub held_windows: i64,
    /// Offers shown over the held windows needed before a take rate counts.
    /// PLACEHOLDER.
    pub take_min_offers: u64,
    /// Taken per thousand offers shown that counts as taking enough. PLACEHOLDER.
    pub take_min_permille: u64,
}

pub const TUNING: Tuning = Tuning {
    baseline_days: 14,
    baseline_min_words: 2_000,
    window_days: 7,
    window_min_words: 1_000,
    window_min_days: 3,
    held_windows: 3,
    take_min_offers: 50,
    take_min_permille: 400,
};

const PERMILLE: u64 = 1_000;
const FILE: &str = "progress_snapshots.json";

/// One day of `progress_snapshots.json`, as this rule needs it.
#[derive(Debug, Clone, PartialEq)]
pub struct Day {
    /// Days since 1970-01-01, local.
    pub day: i64,
    pub words: u64,
    pub slips: u64,
    /// Offers shown / taken that day. `None` = counted before the counters
    /// existed: unknown, never zero.
    pub shown: Option<u64>,
    pub accepted: Option<u64>,
}

/// Has the person earned the calm card as of `today`? Only complete days
/// (before `today`) are judged. `counted_since` is the day word counting last
/// changed (see `progress_glance::counted_since`); unknown = no judgement, as
/// the glance does for its week-on-week line.
pub fn earned(days: &[Day], today: i64, counted_since: Option<i64>, t: &Tuning) -> bool {
    let Some(since) = counted_since else {
        return false;
    };
    // Typing days only, complete, counted the current way, oldest first.
    let mut rows: Vec<&Day> = days
        .iter()
        .filter(|d| d.day > since && d.day < today && d.words > 0)
        .collect();
    rows.sort_by_key(|d| d.day);
    if rows.len() <= t.baseline_days {
        return false;
    }
    // The baseline is a fixed prefix of the person's own history, so it never
    // moves as days are added.
    let (baseline, later) = rows.split_at(t.baseline_days);
    let base_words: u64 = baseline.iter().map(|d| d.words).sum();
    let base_slips: u64 = baseline.iter().map(|d| d.slips).sum();
    if base_words < t.baseline_min_words || base_slips == 0 {
        return false;
    }
    let base_last = baseline[baseline.len() - 1].day;
    let base_totals = totals(baseline);
    // Judged on each later typing day in turn, from the rows up to that day only.
    later.iter().any(|end| {
        holds_on(
            end.day,
            &rows,
            base_last,
            (base_words, base_slips),
            &base_totals,
            t,
        )
    })
}

fn totals(days: &[&Day]) -> Vec<DayTotals> {
    days.iter()
        .map(|d| DayTotals {
            words: d.words,
            slips: d.slips,
            coord: 0,
            precis: 0,
        })
        .collect()
}

/// Both halves, on the same day `end`, using only rows up to `end`.
fn holds_on(
    end: i64,
    rows: &[&Day],
    base_last: i64,
    (base_words, base_slips): (u64, u64),
    base_totals: &[DayTotals],
    t: &Tuning,
) -> bool {
    let first = end - t.held_windows * t.window_days + 1;
    // The windows must come after the baseline, never overlap it.
    if base_last >= first {
        return false;
    }
    // (a) every one of the held windows sits below the baseline, beyond noise.
    for k in 0..t.held_windows {
        let hi = end - k * t.window_days;
        let lo = hi - t.window_days + 1;
        let window: Vec<&Day> = rows
            .iter()
            .copied()
            .filter(|d| d.day >= lo && d.day <= hi)
            .collect();
        let words: u64 = window.iter().map(|d| d.words).sum();
        let slips: u64 = window.iter().map(|d| d.slips).sum();
        if words < t.window_min_words || window.len() < t.window_min_days {
            return false;
        }
        let lower =
            u128::from(slips) * u128::from(base_words) < u128::from(base_slips) * u128::from(words);
        if !lower || !beyond_daily_noise(base_totals, &totals(&window)) {
            return false;
        }
    }
    // (b) over the same weeks, enough of the offers shown were taken. A day
    // without counters is unknown and left out; taken can never exceed shown.
    let (mut shown, mut taken) = (0u64, 0u64);
    for d in rows.iter().filter(|d| d.day >= first && d.day <= end) {
        if let (Some(s), Some(a)) = (d.shown, d.accepted) {
            shown += s;
            taken += a.min(s);
        }
    }
    shown >= t.take_min_offers && taken * PERMILLE >= t.take_min_permille * shown
}

#[derive(serde::Deserialize)]
struct Row {
    date: String,
    words: u64,
    slips: u64,
    #[serde(default)]
    bubbles_shown: Option<u64>,
    #[serde(default)]
    accepted: Option<u64>,
}

#[derive(serde::Deserialize)]
struct File {
    days: Vec<Row>,
}

/// The answer as of `today` (`YYYY-MM-DD`, local), from the data folder. No file
/// yet is "not earned"; a file that can't be read or understood is an error,
/// never a quiet "yes" or "no".
pub fn read(dir: &Path, today: &str) -> Result<bool, String> {
    let today = day_number(today).ok_or("today's date is not a date")?;
    let rows = match std::fs::read(dir.join(FILE)) {
        Ok(bytes) => {
            serde_json::from_slice::<File>(&bytes)
                .map_err(|e| format!("could not understand {FILE}: {e}"))?
                .days
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(format!("could not read {FILE}: {e}")),
    };
    let mut days = Vec::with_capacity(rows.len());
    for r in rows {
        let day = day_number(&r.date)
            .ok_or_else(|| format!("{FILE} has a row with a date I can't read"))?;
        days.push(Day {
            day,
            words: r.words,
            slips: r.slips,
            shown: r.bubbles_shown,
            accepted: r.accepted,
        });
    }
    // One row a day. Two for the same day would be counted twice.
    let mut seen: Vec<i64> = days.iter().map(|d| d.day).collect();
    seen.sort_unstable();
    let rows_read = seen.len();
    seen.dedup();
    if seen.len() != rows_read {
        return Err(format!("{FILE} has two rows for one day"));
    }
    Ok(earned(
        &days,
        today,
        crate::progress_glance::counted_since(dir),
        &TUNING,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use correction_engine::insights::civil;

    const TODAY: i64 = 20_800;
    const SINCE: Option<i64> = Some(TODAY - 100);
    const WORDS: u64 = 200;

    /// (days, slips a day, offers shown a day, taken a day). `None` counters
    /// when `shown` is `None`.
    type Block = (i64, u64, Option<u64>, Option<u64>);

    /// Lay the blocks one after another so the last day is `ends_back` days
    /// before today (1 = yesterday). Slips wobble ±1 from day to day, as real
    /// days do, so the noise test has days to measure.
    fn series(blocks: &[Block], ends_back: i64) -> Vec<Day> {
        let total: i64 = blocks.iter().map(|b| b.0).sum();
        let mut day = TODAY - ends_back - total + 1;
        let mut out = Vec::new();
        for &(n, slips, shown, taken) in blocks {
            for i in 0..n {
                let wobble = match i % 3 {
                    0 => 0i64,
                    1 => 1,
                    _ => -1,
                };
                let s = if slips >= 2 {
                    (slips as i64 + wobble) as u64
                } else {
                    slips
                };
                out.push(Day {
                    day,
                    words: WORDS,
                    slips: s,
                    shown,
                    accepted: taken,
                });
                day += 1;
            }
        }
        out
    }

    // The person's own early typing: 5 % of words with a slip, offers mostly left.
    const BASE: Block = (14, 10, Some(10), Some(2));
    // Three clear weeks of fewer slips, and most offers taken.
    const GOOD: Block = (21, 4, Some(10), Some(6));
    const T: &Tuning = &TUNING;

    fn earned_at(days: &[Day]) -> bool {
        earned(days, TODAY, SINCE, T)
    }

    #[test]
    fn a_new_user_has_not_earned_it() {
        assert!(!earned_at(&[]));
        // Ten days is not a baseline, never mind three weeks after it.
        assert!(!earned_at(&series(&[(10, 10, Some(10), Some(2))], 1)));
    }

    #[test]
    fn both_together_earn_it() {
        assert!(earned_at(&series(&[BASE, GOOD], 1)));
    }

    #[test]
    fn a_drop_in_slips_alone_does_not() {
        let rarely_taken: Block = (21, 4, Some(10), Some(1));
        assert!(!earned_at(&series(&[BASE, rarely_taken], 1)));
    }

    #[test]
    fn taking_offers_alone_does_not() {
        let flat_slips: Block = (21, 10, Some(10), Some(6));
        assert!(!earned_at(&series(&[BASE, flat_slips], 1)));
    }

    #[test]
    fn missing_counters_never_promote() {
        // Slips fall, but those days were counted before offers were counted.
        let unknown: Block = (21, 4, None, None);
        assert!(!earned_at(&series(&[BASE, unknown], 1)));
        // Counters on only a few days: too few offers to read a rate from.
        let mut few = series(&[BASE, (21, 4, None, None)], 1);
        for d in few.iter_mut().rev().take(3) {
            d.shown = Some(10);
            d.accepted = Some(10);
        }
        assert!(!earned_at(&few));
    }

    #[test]
    fn a_glitched_day_cannot_lift_the_take_rate() {
        // Taken can never exceed shown: one impossible day must not pass for a
        // high rate.
        let never: Block = (21, 4, Some(10), Some(0));
        let mut days = series(&[BASE, never], 1);
        let last = days.len() - 1;
        days[last].shown = Some(1);
        days[last].accepted = Some(500);
        assert!(!earned_at(&days));
    }

    #[test]
    fn the_drop_must_be_held_not_a_single_good_week() {
        let flat7: Block = (7, 10, Some(10), Some(6));
        let good14: Block = (14, 4, Some(10), Some(6));
        let good7: Block = (7, 4, Some(10), Some(6));
        // Two good weeks then a flat one: it was not held.
        assert!(!earned_at(&series(&[BASE, good14, flat7], 1)));
        // A flat week in the middle.
        assert!(!earned_at(&series(&[BASE, good7, flat7, good7], 1)));
    }

    #[test]
    fn slips_rising_with_offers_taken_is_never_a_drop() {
        // The test for "a change beyond noise" looks both ways; only a fall counts.
        let more_slips: Block = (21, 20, Some(10), Some(9));
        assert!(!earned_at(&series(&[BASE, more_slips], 1)));
    }

    #[test]
    fn a_drop_inside_what_days_wander_is_not_a_drop() {
        let barely: Block = (21, 9, Some(10), Some(6));
        assert!(!earned_at(&series(&[BASE, barely], 1)));
    }

    #[test]
    fn the_baseline_is_the_persons_own_after_counting_changed() {
        let days = series(&[BASE, GOOD], 1);
        assert!(earned(&days, TODAY, SINCE, T));
        // Counting changed inside what would be the baseline: judge nothing.
        assert!(!earned(&days, TODAY, Some(TODAY - 30), T));
        // Unknown when counting last changed: judge nothing.
        assert!(!earned(&days, TODAY, None, T));
    }

    #[test]
    fn only_complete_days_are_judged() {
        // The third good week ends today. Today is still being typed, so it
        // cannot be the day that earns it; tomorrow it can.
        let days = series(
            &[(14, 10, Some(10), Some(2)), (21, 4, Some(10), Some(6))],
            0,
        );
        assert!(!earned(&days, TODAY, SINCE, T), "today is not complete");
        assert!(earned(&days, TODAY + 1, SINCE, T), "tomorrow it is");
    }

    #[test]
    fn a_rocky_start_does_not_stop_a_later_earning() {
        // Worse than baseline for two weeks, then three clear good weeks.
        let worse: Block = (14, 14, Some(10), Some(1));
        assert!(earned_at(&series(&[BASE, worse, GOOD], 1)));
    }

    #[test]
    fn a_bad_week_never_unearns() {
        let earned_run = series(&[BASE, GOOD], 1);
        assert!(earned_at(&earned_run));
        // Then three terrible weeks: slips far above baseline, nothing taken.
        let awful: Block = (21, 30, Some(10), Some(0));
        let later = series(&[BASE, GOOD, awful], 1);
        assert!(
            earned_at(&later),
            "a bad stretch afterwards must not take it back"
        );
        // As the days go by one at a time, once true it stays true.
        let mut seen = false;
        for n in 1..=later.len() {
            let cut = &later[..n];
            let today = cut.last().unwrap().day + 1;
            let now = earned(cut, today, SINCE, T);
            assert!(!seen || now, "unearned again after {n} days");
            seen |= now;
        }
        assert!(seen);
    }

    // ---- reading the file -------------------------------------------------

    fn date(back: i64) -> String {
        let (y, m, d) = civil(TODAY - back);
        format!("{y:04}-{m:02}-{d:02}")
    }

    fn scratch(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("tcd-view-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn write(dir: &std::path::Path, days: &[Day], counted_since: Option<i64>) {
        let rows: Vec<serde_json::Value> = days
            .iter()
            .map(|d| {
                let mut r = serde_json::json!({
                    "date": date(TODAY - d.day),
                    "words": d.words, "slips": d.slips, "coord": 0, "precis": d.slips,
                });
                if let (Some(s), Some(a)) = (d.shown, d.accepted) {
                    r["bubbles_shown"] = s.into();
                    r["accepted"] = a.into();
                    r["self_matched"] = 0.into();
                }
                r
            })
            .collect();
        std::fs::write(
            dir.join(FILE),
            serde_json::to_vec(&serde_json::json!({ "version": 1, "days": rows })).unwrap(),
        )
        .unwrap();
        if let Some(day) = counted_since {
            std::fs::write(
                dir.join(crate::data_upgrade::VERSION_FILE),
                serde_json::to_vec(&serde_json::json!({
                    "migrated_ms": day as u64 * 86_400_000 + 43_200_000
                }))
                .unwrap(),
            )
            .unwrap();
        }
    }

    #[test]
    fn the_file_is_read_and_judged_the_same_way() {
        let d = scratch("read");
        write(&d, &series(&[BASE, GOOD], 1), SINCE);
        assert_eq!(read(&d, &date(0)), Ok(true));
        write(&d, &series(&[BASE, (21, 4, Some(10), Some(1))], 1), SINCE);
        assert_eq!(read(&d, &date(0)), Ok(false));
        // No record of when counting changed: judge nothing.
        let _ = std::fs::remove_file(d.join(crate::data_upgrade::VERSION_FILE));
        write(&d, &series(&[BASE, GOOD], 1), None);
        assert_eq!(read(&d, &date(0)), Ok(false));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn no_file_is_not_earned_and_a_broken_one_is_an_error() {
        let d = scratch("broken");
        assert_eq!(read(&d, &date(0)), Ok(false));
        std::fs::write(d.join(FILE), "{ broken").unwrap();
        assert!(read(&d, &date(0)).is_err(), "unreadable must be loud");
        assert_eq!(
            std::fs::read_to_string(d.join(FILE)).unwrap(),
            "{ broken",
            "never rewritten"
        );
        // A row whose date can't be read, and two rows for one day.
        std::fs::write(
            d.join(FILE),
            r#"{"version":1,"days":[{"date":"soon","words":1,"slips":0,"coord":0,"precis":0}]}"#,
        )
        .unwrap();
        assert!(read(&d, &date(0)).is_err());
        let one = r#"{"date":"2027-01-01","words":1,"slips":0,"coord":0,"precis":0}"#;
        std::fs::write(
            d.join(FILE),
            format!(r#"{{"version":1,"days":[{one},{one}]}}"#),
        )
        .unwrap();
        assert!(read(&d, &date(0)).is_err());
        assert!(read(&d, "not a date").is_err());
        let _ = std::fs::remove_dir_all(&d);
    }

    // ---- the numbers live in one place --------------------------------------

    #[test]
    fn no_threshold_hides_outside_the_tuning_block() {
        let src = include_str!("progress_view.rs");
        let src = &src[..src.find("#[cfg(test)]").unwrap()];
        let (from, to) = (
            src.find("pub const TUNING").unwrap(),
            src[src.find("pub const TUNING").unwrap()..]
                .find("};")
                .unwrap()
                + src.find("pub const TUNING").unwrap(),
        );
        let rest = format!("{}{}", &src[..from], &src[to..]);
        for line in rest.lines() {
            let line = line.trim_start();
            if line.starts_with("//") || line.starts_with("const PERMILLE") {
                continue;
            }
            let b: Vec<char> = line.chars().collect();
            for (i, c) in b.iter().enumerate() {
                let prev_word = i > 0 && (b[i - 1].is_alphanumeric() || b[i - 1] == '_');
                if c.is_ascii_digit() && !prev_word {
                    let n: String = b[i..].iter().take_while(|c| c.is_ascii_digit()).collect();
                    assert!(
                        n == "0" || n == "1",
                        "a loose number {n} outside the tuning block: {line}"
                    );
                }
            }
        }
    }

    /// Read-only look at the real data folder (or `TYPEASSIST_DATA_DIR`): what the rule
    /// says and the numbers behind it. Writes nothing. `cargo test -p typeassist-app
    /// real_state_view -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn real_state_view() {
        let dir = crate::typeassist_data_dir().expect("data dir");
        let today = crate::engine::local_today();
        println!("data dir: {}", dir.display());
        println!("today: {today}");
        println!("rule says: {:?}", read(&dir, &today));
        let since = crate::progress_glance::counted_since(&dir);
        println!("counting last changed (day number): {since:?}");
        let bytes = std::fs::read(dir.join(FILE)).expect("progress file");
        let file: File = serde_json::from_slice(&bytes).expect("parse");
        let today_n = day_number(&today).unwrap();
        let mut days: Vec<Day> = file
            .days
            .iter()
            .map(|r| Day {
                day: day_number(&r.date).unwrap(),
                words: r.words,
                slips: r.slips,
                shown: r.bubbles_shown,
                accepted: r.accepted,
            })
            .collect();
        days.sort_by_key(|d| d.day);
        println!("rows: {} ({} .. {})", days.len(), days.first().map(|d| d.day).unwrap_or(0), days.last().map(|d| d.day).unwrap_or(0));
        let t = &TUNING;
        let usable: Vec<&Day> = days
            .iter()
            .filter(|d| since.is_some_and(|s| d.day > s) && d.day < today_n && d.words > 0)
            .collect();
        println!("complete typing days since counting changed: {}", usable.len());
        if usable.len() <= t.baseline_days {
            println!("not enough days for a baseline ({} needed)", t.baseline_days + 1);
            return;
        }
        let base = &usable[..t.baseline_days];
        let (bw, bs): (u64, u64) = (base.iter().map(|d| d.words).sum(), base.iter().map(|d| d.slips).sum());
        println!(
            "baseline: first {} typing days (day {}..{}): {} words, {} slips = {:.2}%",
            t.baseline_days, base[0].day, base[base.len() - 1].day, bw, bs, 100.0 * bs as f64 / bw.max(1) as f64
        );
        let end = usable[usable.len() - 1].day;
        for k in 0..t.held_windows {
            let hi = end - k * t.window_days;
            let lo = hi - t.window_days + 1;
            let w: Vec<&&Day> = usable.iter().filter(|d| d.day >= lo && d.day <= hi).collect();
            let (ww, ws): (u64, u64) = (w.iter().map(|d| d.words).sum(), w.iter().map(|d| d.slips).sum());
            println!(
                "window {k} (day {lo}..{hi}): {} typing days, {} words, {} slips = {:.2}%",
                w.len(), ww, ws, 100.0 * ws as f64 / ww.max(1) as f64
            );
        }
        let first = end - t.held_windows * t.window_days + 1;
        let (mut shown, mut taken, mut with) = (0u64, 0u64, 0usize);
        for d in usable.iter().filter(|d| d.day >= first) {
            if let (Some(s), Some(a)) = (d.shown, d.accepted) {
                shown += s;
                taken += a.min(s);
                with += 1;
            }
        }
        println!(
            "offers over day {first}..{end}: {shown} shown, {taken} taken ({:.1}%) on {with} days with counters (needs {} offers and {}‰)",
            100.0 * taken as f64 / shown.max(1) as f64, t.take_min_offers, t.take_min_permille
        );
    }
}
