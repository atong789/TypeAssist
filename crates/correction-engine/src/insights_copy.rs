//! Every sentence an insight can say, and nothing else. Facts only, in the app's
//! own words, each saying exactly what was counted. **Each insight stands
//! alone**: they are shown one at a time, so none may refer to another ("those",
//! "that") and each says its own period. A test scans every string
//! literal in this file, and every rendered branch, for words that judge,
//! advise, promise or point at a body part.

use crate::insights::{civil, Insight, KeyCount, Mostly, Week};

const MONTHS: [&str; 12] = [
    "January", "February", "March", "April", "May", "June", "July", "August", "September",
    "October", "November", "December",
];

/// `12345` → `12,345`.
fn count(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn percent(part: u64, whole: u64) -> String {
    format!("{:.1}%", 100.0 * part as f64 / whole.max(1) as f64)
}

fn date(day: i64) -> String {
    let (y, m, d) = civil(day);
    format!("{d} {} {y}", MONTHS[(m - 1) as usize])
}

fn list(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [head @ .., last] => format!("{} and {last}", head.join(", ")),
    }
}

fn key(k: &KeyCount) -> String {
    format!("{} ({} of {} times)", k.key, count(k.misses), count(k.observed))
}

fn week(w: &Week) -> String {
    format!(
        "{} in the 7 days from {} ({} of {} words)",
        percent(w.slips, w.words),
        date(w.start),
        count(w.slips),
        count(w.words)
    )
}

/// The sentence for one insight.
pub fn sentence(insight: &Insight) -> String {
    match insight {
        Insight::FirstRead { words, slips } => format!(
            "A first read of the last 28 complete days: you corrected a small letter slip in {} of {} words ({}).",
            count(*slips),
            count(*words),
            percent(*slips, *words)
        ),
        Insight::Split { mostly, precision, coordination } => {
            let lead = match mostly {
                Mostly::Precision => "Of the slips you corrected in the last 28 complete days, most were precision",
                Mostly::Coordination => "Of the slips you corrected in the last 28 complete days, most were coordination",
                Mostly::Neither => "The slips you corrected in the last 28 complete days were a mix, with neither kind at 60%",
            };
            format!(
                "{lead}: {} precision (a wrong, extra or missing letter) and {} coordination (two neighbouring letters swapped).",
                count(*precision),
                count(*coordination)
            )
        }
        Insight::Keys { keys } => format!(
            "In the last 28 complete days, these letters came out as another key more often than your letters overall, counted where you corrected it: {}. Dropped, doubled and swapped letters are not in this count.",
            list(&keys.iter().map(key).collect::<Vec<_>>())
        ),
        Insight::Pair { meant, came_out, times, of_misses } => format!(
            "In the last 28 complete days, when you meant {meant} and another key came out, it was {came_out} {} of {} times, counted where you corrected it. Dropped, doubled and swapped letters are not in this count.",
            count(*times),
            count(*of_misses)
        ),
        Insight::Change { earlier, later } => format!(
            "Words where you corrected a small letter slip: {}, and {}.",
            week(earlier),
            week(later)
        ),
    }
}
