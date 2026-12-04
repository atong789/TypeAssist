//! **Insights** — a plain, rule-based read of the stats ledger.
//!
//! [`evaluate`] is a pure function of the ledger and a date: no clock, no OS, no
//! network, no model. It reads only the stats contract
//! (`docs/contracts/stats.md`), so any capture that fills that contract gets the
//! same rules. **Silence is the default**: a rule speaks only when its gate is
//! met, and a silent rule says why only in a log, never to the person.
//!
//! The window is the last [`WINDOW_DAYS`] **complete** days — ending the day
//! before `as_of` — so a read reflects how the person types now and doesn't move
//! during a day. Every device's rows for a date are summed.
//!
//! The sentences live in [`crate::insights_copy`].

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::stats_ledger::{single_char, DayRow, DayTotals, KeyDay, StatsFile};

pub const WINDOW_DAYS: i64 = 28;

/// First read: both must be reached.
pub const FIRST_READ_MIN_WORDS: u64 = 3_000;
pub const FIRST_READ_MIN_SLIPS: u64 = 100;
/// Split: one side is "most" at this share (percent) of the slips.
pub const SPLIT_MOST_PERCENT: u64 = 60;
/// Keys: times the key was counted, times it came out as another key, and how
/// sure we must be that its rate is above the letters' overall rate. The last is
/// a one-sided Wilson bound: with ~26 letters tested at once, z = 3.3 keeps the
/// chance of naming any key when all are alike under 5 %.
pub const KEY_MIN_OBSERVED: u64 = 20;
pub const KEY_MIN_MISSES: u64 = 8;
pub const KEY_Z: f64 = 3.3;
pub const KEYS_SHOWN: usize = 3;
/// Pair: times A came out as B, and B must be at least this share (percent) of
/// all the times A came out as another key.
pub const PAIR_MIN_TIMES: u64 = 8;
pub const PAIR_MIN_PERCENT: u64 = 50;
/// Change: each of two weeks needs this many words over at least this many days.
pub const CHANGE_MIN_WORDS: u64 = 4_000;
pub const CHANGE_MIN_DAYS: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleId {
    FirstRead,
    Split,
    Keys,
    Pair,
    Change,
}

impl RuleId {
    pub const ALL: [RuleId; 5] = [
        RuleId::FirstRead,
        RuleId::Split,
        RuleId::Keys,
        RuleId::Pair,
        RuleId::Change,
    ];

    pub fn tag(self) -> &'static str {
        match self {
            RuleId::FirstRead => "first_read",
            RuleId::Split => "split",
            RuleId::Keys => "keys",
            RuleId::Pair => "pair",
            RuleId::Change => "change",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mostly {
    Precision,
    Coordination,
    Neither,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyCount {
    pub key: char,
    /// Times it came out as another key (and was corrected).
    pub misses: u64,
    /// Times it was counted at all.
    pub observed: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Week {
    /// First day of the 7, as days since 1970-01-01.
    pub start: i64,
    pub words: u64,
    pub slips: u64,
}

/// A rule that spoke, with exactly the numbers its sentence states.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Insight {
    FirstRead { words: u64, slips: u64 },
    Split { mostly: Mostly, precision: u64, coordination: u64 },
    Keys { keys: Vec<KeyCount> },
    Pair { meant: char, came_out: char, times: u64, of_misses: u64 },
    Change { earlier: Week, later: Week },
}

impl Insight {
    pub fn rule(&self) -> RuleId {
        match self {
            Insight::FirstRead { .. } => RuleId::FirstRead,
            Insight::Split { .. } => RuleId::Split,
            Insight::Keys { .. } => RuleId::Keys,
            Insight::Pair { .. } => RuleId::Pair,
            Insight::Change { .. } => RuleId::Change,
        }
    }
}

/// Why a rule said nothing (for the log only).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Silent {
    TooFewWords,
    TooFewSlips,
    NoFirstRead,
    NoKeyQualifies,
    NoPairQualifies,
    WeekTooShort,
    WeekTooFewDays,
    WithinDailyNoise,
    BadDate,
}

/// Every rule's outcome: each is either in `insights` or in `silent`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Evaluation {
    pub insights: Vec<Insight>,
    pub silent: Vec<(RuleId, Silent)>,
}

impl Evaluation {
    pub fn rules(&self) -> Vec<RuleId> {
        self.insights.iter().map(Insight::rule).collect()
    }

    /// Principle #7: every rule is accounted for exactly once.
    pub fn reconciles(&self) -> bool {
        let mut all: Vec<RuleId> = self.rules();
        all.extend(self.silent.iter().map(|(r, _)| *r));
        all.sort();
        all == RuleId::ALL
    }

    fn push(&mut self, rule: RuleId, outcome: Result<Insight, Silent>) {
        match outcome {
            Ok(i) => self.insights.push(i),
            Err(why) => self.silent.push((rule, why)),
        }
    }
}

/// The rules that speak, given the ledger and today's local date (`YYYY-MM-DD`).
pub fn insights(ledger: &StatsFile, as_of: &str) -> Vec<Insight> {
    evaluate(ledger, as_of).insights
}

pub fn evaluate(ledger: &StatsFile, as_of: &str) -> Evaluation {
    let mut out = Evaluation::default();
    let Some(today) = day_number(as_of) else {
        out.silent = RuleId::ALL.iter().map(|r| (*r, Silent::BadDate)).collect();
        return out;
    };
    let window = Window::of(&ledger.rows, today);
    let first = first_read(&window);
    let passed = first.is_ok();
    out.push(RuleId::FirstRead, first);
    out.push(RuleId::Split, if passed { Ok(split(&window)) } else { Err(Silent::NoFirstRead) });
    out.push(RuleId::Keys, keys(&window));
    out.push(RuleId::Pair, pair(&window));
    out.push(RuleId::Change, change(&window, today));
    out
}

/// The window's rows, summed across devices.
struct Window {
    /// Day number → that day's word totals (days with none recorded are absent).
    days: BTreeMap<i64, DayTotals>,
    keys: BTreeMap<char, KeyDay>,
}

impl Window {
    fn of(rows: &[DayRow], today: i64) -> Self {
        let mut days: BTreeMap<i64, DayTotals> = BTreeMap::new();
        let mut keys: BTreeMap<char, KeyDay> = BTreeMap::new();
        for r in rows {
            let Some(d) = day_number(&r.date) else { continue };
            if d < today - WINDOW_DAYS || d >= today {
                continue;
            }
            if let Some(t) = &r.totals {
                days.entry(d).or_default().add(t);
            }
            for (k, v) in &r.keys {
                if let Some(c) = single_char(k).filter(|c| c.is_alphabetic()) {
                    keys.entry(c).or_default().add(v);
                }
            }
        }
        Window { days, keys }
    }

    fn totals(&self) -> DayTotals {
        let mut t = DayTotals::default();
        for d in self.days.values() {
            t.add(d);
        }
        t
    }
}

fn first_read(w: &Window) -> Result<Insight, Silent> {
    let t = w.totals();
    if t.words < FIRST_READ_MIN_WORDS {
        Err(Silent::TooFewWords)
    } else if t.slips < FIRST_READ_MIN_SLIPS {
        Err(Silent::TooFewSlips)
    } else {
        Ok(Insight::FirstRead { words: t.words, slips: t.slips })
    }
}

fn split(w: &Window) -> Insight {
    let t = w.totals();
    let total = t.precis + t.coord;
    let most = |side: u64| side * 100 >= total * SPLIT_MOST_PERCENT;
    let mostly = if most(t.precis) {
        Mostly::Precision
    } else if most(t.coord) {
        Mostly::Coordination
    } else {
        Mostly::Neither
    };
    Insight::Split { mostly, precision: t.precis, coordination: t.coord }
}

/// Lower end of the Wilson score interval for `hits` out of `n`.
fn wilson_low(hits: u64, n: u64, z: f64) -> f64 {
    let (n, p) = (n as f64, hits as f64 / n as f64);
    let z2 = z * z;
    (p + z2 / (2.0 * n) - z * (p * (1.0 - p) / n + z2 / (4.0 * n * n)).sqrt()) / (1.0 + z2 / n)
}

fn keys(w: &Window) -> Result<Insight, Silent> {
    let observed: u64 = w.keys.values().map(KeyDay::observed).sum();
    let missed: u64 = w.keys.values().map(KeyDay::missed).sum();
    if observed == 0 {
        return Err(Silent::NoKeyQualifies);
    }
    let overall = missed as f64 / observed as f64;
    let mut named: Vec<KeyCount> = w
        .keys
        .iter()
        .map(|(c, k)| KeyCount { key: *c, misses: k.missed(), observed: k.observed() })
        .filter(|k| {
            k.observed >= KEY_MIN_OBSERVED
                && k.misses >= KEY_MIN_MISSES
                && wilson_low(k.misses, k.observed, KEY_Z) > overall
        })
        .collect();
    // Most often first; ties in key order, so the same input reads the same.
    named.sort_by(|a, b| b.misses.cmp(&a.misses).then(a.key.cmp(&b.key)));
    named.truncate(KEYS_SHOWN);
    if named.is_empty() {
        Err(Silent::NoKeyQualifies)
    } else {
        Ok(Insight::Keys { keys: named })
    }
}

fn pair(w: &Window) -> Result<Insight, Silent> {
    let mut best: Option<(u64, char, char, u64)> = None;
    for (meant, k) in &w.keys {
        let all = k.missed();
        for (typed, n) in &k.miss {
            let Some(out) = single_char(typed).filter(|c| c.is_alphabetic() && c != meant) else {
                continue;
            };
            let times = u64::from(*n);
            if times >= PAIR_MIN_TIMES
                && times * 100 >= all * PAIR_MIN_PERCENT
                && best.is_none_or(|(b, ..)| times > b)
            {
                best = Some((times, *meant, out, all));
            }
        }
    }
    best.map(|(times, meant, came_out, of_misses)| Insight::Pair { meant, came_out, times, of_misses })
        .ok_or(Silent::NoPairQualifies)
}

/// Two-sided 95 % points of Student's t, for the degrees of freedom two weeks of
/// 3–7 days each can give.
fn t_95(df: usize) -> f64 {
    match df {
        0..=4 => 2.776,
        5 => 2.571,
        6 => 2.447,
        7 => 2.365,
        8 => 2.306,
        9 => 2.262,
        10 => 2.228,
        11 => 2.201,
        _ => 2.179,
    }
}

/// Is the gap between two weeks' rates more than their own days wander? Days
/// differ more than independent words would, so the spread is measured from the
/// days themselves (never assumed smaller than independent words) and judged at
/// 95 % with Student's t.
pub fn beyond_daily_noise(a: &[DayTotals], b: &[DayTotals]) -> bool {
    let sum = |days: &[DayTotals]| {
        days.iter().fold((0.0, 0.0), |(w, s), d| (w + d.words as f64, s + d.slips as f64))
    };
    let ((wa, sa), (wb, sb)) = (sum(a), sum(b));
    let p = (sa + sb) / (wa + wb);
    if p <= 0.0 || p >= 1.0 {
        return false;
    }
    let scatter = |days: &[DayTotals], week_rate: f64| -> f64 {
        days.iter()
            .map(|d| {
                let w = d.words as f64;
                let off = d.slips as f64 - w * week_rate;
                off * off / (w * p * (1.0 - p))
            })
            .sum()
    };
    let df = a.len() + b.len() - 2;
    let spread = ((scatter(a, sa / wa) + scatter(b, sb / wb)) / df as f64).max(1.0);
    let se = (spread * p * (1.0 - p) * (1.0 / wa + 1.0 / wb)).sqrt();
    (sb / wb - sa / wa).abs() > t_95(df) * se
}

/// The two most recent complete 7-day buckets (fixed, counted from 1970-01-01 —
/// the same buckets the trend lines use).
fn change(w: &Window, today: i64) -> Result<Insight, Silent> {
    let later = (today - 7).div_euclid(7);
    let days_of = |week: i64| -> Vec<DayTotals> {
        w.days
            .range(week * 7..week * 7 + 7)
            .map(|(_, t)| *t)
            .filter(|t| t.words > 0)
            .collect()
    };
    let (a, b) = (days_of(later - 1), days_of(later));
    let week = |n: i64, days: &[DayTotals]| Week {
        start: n * 7,
        words: days.iter().map(|d| d.words).sum(),
        slips: days.iter().map(|d| d.slips).sum(),
    };
    let (earlier, latest) = (week(later - 1, &a), week(later, &b));
    if earlier.words < CHANGE_MIN_WORDS || latest.words < CHANGE_MIN_WORDS {
        Err(Silent::WeekTooShort)
    } else if a.len() < CHANGE_MIN_DAYS || b.len() < CHANGE_MIN_DAYS {
        Err(Silent::WeekTooFewDays)
    } else if !beyond_daily_noise(&a, &b) {
        Err(Silent::WithinDailyNoise)
    } else {
        Ok(Insight::Change { earlier, later: latest })
    }
}

// ---- Calendar (portable; no clock) -----------------------------------------

/// `YYYY-MM-DD` → days since 1970-01-01. `None` for a date that doesn't exist.
pub fn day_number(date: &str) -> Option<i64> {
    let mut parts = date.split('-');
    let y: i64 = parts.next()?.parse().ok()?;
    let m: i64 = parts.next()?.parse().ok()?;
    let d: i64 = parts.next()?.parse().ok()?;
    if parts.next().is_some() || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let yy = if m <= 2 { y - 1 } else { y };
    let era = yy.div_euclid(400);
    let yoe = yy - era * 400;
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let n = era * 146_097 + doe - 719_468;
    (civil(n) == (y, m, d)).then_some(n)
}

/// Days since 1970-01-01 → `(year, month, day)`.
pub fn civil(n: i64) -> (i64, i64, i64) {
    let z = n + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

#[cfg(test)]
#[path = "insights_tests.rs"]
mod tests;
