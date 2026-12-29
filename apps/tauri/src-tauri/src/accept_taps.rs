//! The accept record: what happened to every Shift press near a suggestion.
//!
//! Observe-only — nothing here changes what Shift does. It exists so the accept
//! rules can later be set from this person's own timings, and so a press that
//! did nothing is never invisible (Principle #7).
//!
//! `accept_taps.json` holds **daily totals only**, in time bands: no words, no
//! keys, no app, no per-press times. Kept 90 days. The engine task is the sole
//! writer.

use std::collections::BTreeMap;
use std::path::Path;

use behavioural_model::events::ShiftResult;
use correction_engine::persist::{durable_write, freeze, quarantine_corrupt};
use serde::{Deserialize, Serialize};

pub const TAPS_FILE: &str = "accept_taps.json";
pub const TAPS_VERSION: u32 = 1;
pub const RETENTION_DAYS: u64 = 90;

/// A press counts as "near a suggestion" while one is open, or if it starts
/// within this long of one closing.
pub const NEAR_MS: u64 = 3_000;

/// A second press this soon after one that didn't accept reads as trying again.
pub const SECOND_TRY_MS: u64 = 3_000;

/// Why a suggestion closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Close {
    Accept,
    Refused,
    Key,
    Backspace,
    Caret,
    Pause,
    Timeout,
    Reset,
}

impl Close {
    fn label(self) -> &'static str {
        match self {
            Close::Accept => "accept",
            Close::Refused => "refusal",
            Close::Key => "key",
            Close::Backspace => "backspace",
            Close::Caret => "caret_move",
            Close::Pause => "pause",
            Close::Timeout => "timeout",
            Close::Reset => "reset",
        }
    }
}

/// What the engine did with a Shift tap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Accepted,
    /// Accessibility was no longer granted.
    RefusedPermission,
    /// The caret was not where the fix could be placed exactly.
    RefusedPosition,
    /// The capture helper could not be asked to inject.
    RefusedSend,
    NoSuggestion,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DayTaps {
    pub date: String,
    /// Every reported press, near a suggestion or not.
    #[serde(default)]
    pub presses: u64,
    /// `"<held>|<since shown>|<detector>|<outcome>"` → presses near a suggestion.
    #[serde(default)]
    pub near: BTreeMap<String, u64>,
    /// `"<detector>|<time>"`: how long after Shift went down it was cancelled.
    #[serde(default)]
    pub cancelled_after: BTreeMap<String, u64>,
    /// Time from an accept to the next key — soon after may mean it wasn't meant.
    #[serde(default)]
    pub key_after_accept: BTreeMap<String, u64>,
    #[serde(default)]
    pub accepts_undone: u64,
    #[serde(default)]
    pub injections_failed: u64,
    /// Near presses soon after one that didn't accept.
    #[serde(default)]
    pub second_tries: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TapFile {
    pub version: u32,
    #[serde(default)]
    pub days: Vec<DayTaps>,
}

impl Default for TapFile {
    fn default() -> Self {
        Self {
            version: TAPS_VERSION,
            days: Vec::new(),
        }
    }
}

/// Per-run reconciliation from the helper to the saved totals.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TapCounts {
    /// `shift_tap` messages the engine acted on.
    pub taps_received: u64,
    /// Press reports saying "tap" that matched one.
    pub taps_reported: u64,
    /// Taps with no report: expected only for secure-field presses.
    pub taps_unreported: u64,
    pub reports_received: u64,
    /// Gaps in the helper's numbering — reports that never arrived.
    pub reports_lost: u64,
    pub near: u64,
    pub far: u64,
}

#[derive(Debug, Clone, Copy)]
struct Bubble {
    shown_ms: u64,
    closed: Option<(u64, Close)>,
}

#[derive(Debug, Default)]
pub struct TapLedger {
    pub file: TapFile,
    pub counts: TapCounts,
    bubble: Option<Bubble>,
    /// The verdict for a tap whose press report hasn't arrived yet.
    tap: Option<Verdict>,
    last_seq: u64,
    accepted_at: Option<u64>,
    missed_at: Option<u64>,
    unsaved: bool,
}

fn held_band(ms: u64) -> &'static str {
    match ms {
        0..=79 => "0-79",
        80..=149 => "80-149",
        150..=249 => "150-249",
        250..=399 => "250-399",
        400..=699 => "400-699",
        700..=1499 => "700-1499",
        _ => "1500+",
    }
}

/// Shift-down relative to the suggestion appearing; negative = pressed first.
fn shown_band(ms: i64) -> &'static str {
    match ms {
        i64::MIN..=-1 => "before",
        0..=149 => "0-149",
        150..=299 => "150-299",
        300..=599 => "300-599",
        600..=999 => "600-999",
        1000..=1999 => "1000-1999",
        2000..=4999 => "2000-4999",
        _ => "5000+",
    }
}

fn gap_band(ms: u64) -> &'static str {
    match ms {
        0..=99 => "0-99",
        100..=199 => "100-199",
        200..=399 => "200-399",
        400..=699 => "400-699",
        700..=1499 => "700-1499",
        _ => "1500+",
    }
}

fn detector_label(r: ShiftResult) -> &'static str {
    match r {
        ShiftResult::Tap => "tap",
        ShiftResult::Key => "key",
        ShiftResult::KeyRepeat => "key_repeat",
        ShiftResult::Click => "click",
        ShiftResult::Modifier => "modifier",
    }
}

fn bump(map: &mut BTreeMap<String, u64>, key: String) {
    *map.entry(key).or_default() += 1;
}

impl TapLedger {
    fn day(&mut self, date: &str) -> &mut DayTaps {
        self.unsaved = true;
        let i = match self.file.days.iter().position(|d| d.date == date) {
            Some(i) => i,
            None => {
                self.file.days.push(DayTaps {
                    date: date.to_string(),
                    ..DayTaps::default()
                });
                self.file.days.len() - 1
            }
        };
        &mut self.file.days[i]
    }

    /// Drop days before `oldest_kept` (`YYYY-MM-DD`).
    pub fn prune(&mut self, oldest_kept: &str) {
        let before = self.file.days.len();
        self.file.days.retain(|d| d.date.as_str() >= oldest_kept);
        self.unsaved |= self.file.days.len() != before;
    }

    /// A suggestion appeared.
    pub fn shown(&mut self, now: u64) {
        self.bubble = Some(Bubble {
            shown_ms: now,
            closed: None,
        });
    }

    /// The open suggestion closed. The first reason stands.
    pub fn closed(&mut self, why: Close, now: u64) {
        if let Some(b) = self.bubble.as_mut() {
            b.closed.get_or_insert((now, why));
        }
    }

    /// The engine acted on a Shift tap; its press report follows.
    pub fn tap(&mut self, verdict: Verdict, now: u64) {
        if self.tap.replace(verdict).is_some() {
            self.counts.taps_unreported += 1;
        }
        self.counts.taps_received += 1;
        if verdict == Verdict::Accepted {
            self.accepted_at = Some(now);
        }
    }

    /// File one press report. Returns a numbers-and-labels line for the debug
    /// log when the press was near a suggestion.
    pub fn report(
        &mut self,
        date: &str,
        seq: u64,
        held_ms: u64,
        result: ShiftResult,
        cancelled_after_ms: Option<u64>,
        now: u64,
    ) -> Option<String> {
        self.counts.reports_received += 1;
        // The helper restarts its numbering at 1.
        if self.last_seq > 0 && seq > self.last_seq + 1 {
            self.counts.reports_lost += seq - self.last_seq - 1;
        }
        self.last_seq = seq;
        let verdict = self.tap.take();
        match (result, verdict) {
            (ShiftResult::Tap, Some(_)) => self.counts.taps_reported += 1,
            (ShiftResult::Tap, None) => {}
            (_, Some(_)) => self.counts.taps_unreported += 1,
            (_, None) => {}
        }
        self.day(date).presses += 1;

        let down = now.saturating_sub(held_ms);
        let near = self
            .bubble
            .filter(|b| b.shown_ms <= now)
            .filter(|b| b.closed.map_or(true, |(at, _)| at + NEAR_MS >= down));
        let Some(bubble) = near else {
            self.counts.far += 1;
            return None;
        };
        self.counts.near += 1;

        let closed_first = bubble.closed.filter(|(at, _)| *at < down);
        let outcome = match (result, verdict) {
            (ShiftResult::Tap, Some(Verdict::Accepted)) => "accepted".to_string(),
            (ShiftResult::Tap, Some(Verdict::RefusedPermission)) => "refused_permission".into(),
            (ShiftResult::Tap, Some(Verdict::RefusedPosition)) => "refused_position".into(),
            (ShiftResult::Tap, Some(Verdict::RefusedSend)) => "refused_send".into(),
            (ShiftResult::Tap, Some(Verdict::NoSuggestion)) => match bubble.closed {
                Some((_, why)) => format!("no_suggestion_after_{}", why.label()),
                None => "no_suggestion".into(),
            },
            (ShiftResult::Tap, None) => "unmatched".into(),
            _ => match closed_first {
                Some((_, why)) => format!("not_sent_after_{}", why.label()),
                None => "not_sent".into(),
            },
        };
        let since = down as i64 - bubble.shown_ms as i64;
        let detector = detector_label(result);
        let accepted = outcome == "accepted";
        let again = self
            .missed_at
            .is_some_and(|at| down.saturating_sub(at) <= SECOND_TRY_MS);
        self.missed_at = (!accepted).then_some(now);

        let key = format!(
            "{}|{}|{detector}|{outcome}",
            held_band(held_ms),
            shown_band(since)
        );
        let day = self.day(date);
        bump(&mut day.near, key);
        if let Some(after) = cancelled_after_ms {
            bump(&mut day.cancelled_after, format!("{detector}|{}", gap_band(after)));
        }
        day.second_tries += u64::from(again);

        let after = cancelled_after_ms.map_or("-".to_string(), |a| a.to_string());
        Some(format!(
            "{now} shift-press held_ms={held_ms} since_shown_ms={since} detector={detector} \
             outcome={outcome} cancelled_after_ms={after}"
        ))
    }

    /// Whether the next key still needs timing against an accept.
    pub fn awaiting_key(&self) -> bool {
        self.accepted_at.is_some()
    }

    /// The first key after an accept.
    pub fn typed(&mut self, date: &str, now: u64) {
        if let Some(at) = self.accepted_at.take() {
            let band = gap_band(now.saturating_sub(at)).to_string();
            bump(&mut self.day(date).key_after_accept, band);
        }
    }

    /// An accepted fix was reverted with Escape.
    pub fn undone(&mut self, date: &str) {
        self.day(date).accepts_undone += 1;
    }

    /// An accepted fix never landed.
    pub fn injection_failed(&mut self, date: &str) {
        self.accepted_at = None;
        self.day(date).injections_failed += 1;
    }

    /// Start a new reconciliation run.
    pub fn reset_counts(&mut self) {
        self.counts = TapCounts {
            taps_received: u64::from(self.tap.is_some()),
            ..TapCounts::default()
        };
    }

    pub fn reconciles(&self) -> bool {
        let c = &self.counts;
        c.reports_lost == 0
            && c.reports_received == c.near + c.far
            && c.taps_received
                == c.taps_reported + c.taps_unreported + u64::from(self.tap.is_some())
    }

    pub fn dump(&self) {
        tracing::info!("ACCEPT_TAP_DUMP {:?}", self.counts);
        if !self.reconciles() {
            tracing::warn!("ACCEPT_TAP_INTEGRITY_BROKEN {:?}", self.counts);
        }
    }

    /// Load the saved totals. A newer version is frozen and left in place; an
    /// unreadable file is moved aside.
    pub fn load(path: &Path) -> Self {
        let bytes = match std::fs::read(path) {
            Ok(b) => b,
            Err(e) => {
                if e.kind() != std::io::ErrorKind::NotFound {
                    tracing::warn!("ACCEPT_TAPS_LOAD_FAILED {e} — leaving the file alone");
                    freeze(path);
                }
                return Self::default();
            }
        };
        let version = serde_json::from_slice::<serde_json::Value>(&bytes)
            .ok()
            .and_then(|v| v.get("version").and_then(serde_json::Value::as_u64));
        if version.is_some_and(|v| v > u64::from(TAPS_VERSION)) {
            tracing::warn!("ACCEPT_TAPS_NEWER_VERSION — leaving the file alone");
            freeze(path);
            return Self::default();
        }
        match serde_json::from_slice::<TapFile>(&bytes) {
            Ok(file) => Self {
                file,
                ..Self::default()
            },
            Err(e) => {
                quarantine_corrupt(path, e);
                Self::default()
            }
        }
    }

    /// Write the totals if they changed. Returns whether a write succeeded.
    pub fn save(&mut self, path: &Path) -> bool {
        if !self.unsaved {
            return false;
        }
        let written = serde_json::to_vec(&self.file)
            .map_err(std::io::Error::other)
            .and_then(|bytes| durable_write(path, &bytes));
        match written {
            Ok(()) => {
                self.unsaved = false;
                true
            }
            Err(e) => {
                tracing::warn!("ACCEPT_TAPS_SAVE_FAILED ({e}) — will retry");
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    const DAY: &str = "2026-12-01";

    fn near_keys(l: &TapLedger) -> Vec<&str> {
        l.file.days[0].near.keys().map(String::as_str).collect()
    }

    /// A suggestion at 10 000, then a tap with `verdict` released at 10 700.
    fn tapped(verdict: Verdict) -> TapLedger {
        let mut l = TapLedger::default();
        l.shown(10_000);
        l.tap(verdict, 10_700);
        l.report(DAY, 1, 100, ShiftResult::Tap, None, 10_700);
        l
    }

    #[test]
    fn every_tap_verdict_is_recorded() {
        for (verdict, label) in [
            (Verdict::Accepted, "accepted"),
            (Verdict::RefusedPermission, "refused_permission"),
            (Verdict::RefusedPosition, "refused_position"),
            (Verdict::RefusedSend, "refused_send"),
        ] {
            let l = tapped(verdict);
            assert_eq!(near_keys(&l), [format!("80-149|600-999|tap|{label}")]);
            assert!(l.reconciles());
        }
    }

    #[test]
    fn a_tap_after_the_suggestion_closed_names_why() {
        for (why, label) in [
            (Close::Key, "key"),
            (Close::Backspace, "backspace"),
            (Close::Caret, "caret_move"),
            (Close::Pause, "pause"),
            (Close::Timeout, "timeout"),
        ] {
            let mut l = TapLedger::default();
            l.shown(10_000);
            l.closed(why, 11_000);
            l.tap(Verdict::NoSuggestion, 12_100);
            l.report(DAY, 1, 100, ShiftResult::Tap, None, 12_100);
            assert_eq!(
                near_keys(&l),
                [format!("80-149|2000-4999|tap|no_suggestion_after_{label}")]
            );
        }
    }

    #[test]
    fn a_cancelled_press_is_recorded_with_its_cause_and_timing() {
        let mut l = TapLedger::default();
        l.shown(10_000);
        // The overlapping key closes the suggestion while Shift is still down.
        l.closed(Close::Key, 10_450);
        let line = l
            .report(DAY, 1, 300, ShiftResult::Key, Some(60), 10_600)
            .unwrap();
        assert_eq!(near_keys(&l), ["250-399|300-599|key|not_sent"]);
        assert_eq!(l.file.days[0].cancelled_after["key|0-99"], 1);
        assert!(line.starts_with("10600 shift-press held_ms=300 "));
        assert!(l.reconciles());
    }

    #[test]
    fn only_presses_near_a_suggestion_are_described() {
        let mut l = TapLedger::default();
        assert!(l.report(DAY, 1, 100, ShiftResult::Key, Some(5), 1_000).is_none());
        l.shown(10_000);
        // Released before it appeared: not near.
        assert!(l.report(DAY, 2, 50, ShiftResult::Tap, None, 9_990).is_none());
        l.closed(Close::Timeout, 15_000);
        assert!(l.report(DAY, 3, 100, ShiftResult::Key, None, 18_100).is_some());
        assert!(l.report(DAY, 4, 100, ShiftResult::Key, None, 18_101 + NEAR_MS).is_none());
        let day = &l.file.days[0];
        assert_eq!(day.presses, 4);
        assert_eq!(l.counts.near + l.counts.far, 4);
    }

    #[test]
    fn a_press_before_the_suggestion_appeared_says_so() {
        let mut l = TapLedger::default();
        l.shown(10_000);
        l.tap(Verdict::Accepted, 10_100);
        l.report(DAY, 1, 400, ShiftResult::Tap, None, 10_100);
        assert_eq!(near_keys(&l), ["400-699|before|tap|accepted"]);
    }

    #[test]
    fn warning_signs_are_counted() {
        let mut l = tapped(Verdict::Accepted);
        assert!(l.awaiting_key());
        l.typed(DAY, 10_850);
        l.typed(DAY, 10_900); // only the first
        l.undone(DAY);
        l.injection_failed(DAY);
        let day = &l.file.days[0];
        assert_eq!(day.key_after_accept["100-199"], 1);
        assert_eq!((day.accepts_undone, day.injections_failed), (1, 1));

        let mut l = TapLedger::default();
        l.shown(10_000);
        l.report(DAY, 1, 100, ShiftResult::Key, Some(10), 10_500);
        l.tap(Verdict::Accepted, 11_500);
        l.report(DAY, 2, 100, ShiftResult::Tap, None, 11_500);
        assert_eq!(l.file.days[0].second_tries, 1);
    }

    #[test]
    fn lost_messages_break_the_reconciliation() {
        let mut l = TapLedger::default();
        l.report(DAY, 1, 100, ShiftResult::Key, None, 1_000);
        l.report(DAY, 3, 100, ShiftResult::Key, None, 2_000);
        assert_eq!(l.counts.reports_lost, 1);
        assert!(!l.reconciles());

        // A tap report whose tap message never arrived.
        let mut l = TapLedger::default();
        l.counts.taps_received = 1;
        assert!(!l.reconciles());

        // A secure-field tap has no report: counted, not a break.
        let mut l = TapLedger::default();
        l.tap(Verdict::NoSuggestion, 1_000);
        l.tap(Verdict::NoSuggestion, 2_000);
        l.report(DAY, 1, 100, ShiftResult::Tap, None, 2_000);
        assert_eq!(l.counts.taps_unreported, 1);
        assert!(l.reconciles());

        // A helper restart is not a gap.
        l.report(DAY, 1, 100, ShiftResult::Key, None, 3_000);
        assert!(l.reconciles());
    }

    fn scratch(tag: &str) -> PathBuf {
        let n = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("ta-taps-{tag}-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn totals_survive_a_restart_expire_after_90_days_and_newer_files_stay() {
        let dir = scratch("store");
        let path = dir.join(TAPS_FILE);
        let mut l = tapped(Verdict::Accepted);
        l.report("2026-08-01", 2, 100, ShiftResult::Key, None, 20_000);
        assert!(l.save(&path));
        assert!(!l.save(&path), "nothing changed");
        let mut again = TapLedger::load(&path);
        assert_eq!(again.file.days, l.file.days);
        again.prune("2026-09-03");
        assert!(again.save(&path));
        assert_eq!(TapLedger::load(&path).file.days.len(), 1);

        let newer = br#"{"version":2,"days":[]}"#;
        std::fs::write(&path, newer).unwrap();
        let mut held = TapLedger::load(&path);
        held.report(DAY, 1, 100, ShiftResult::Key, None, 1_000);
        assert!(!held.save(&path));
        assert_eq!(std::fs::read(&path).unwrap(), newer);
        correction_engine::persist::unfreeze(&path);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Numbers, dates and fixed labels — nothing else can be written.
    #[test]
    fn the_file_and_log_line_hold_only_numbers_and_fixed_labels() {
        let mut l = tapped(Verdict::Accepted);
        l.shown(20_000);
        l.closed(Close::Caret, 20_100);
        let line = l
            .report(DAY, 2, 90, ShiftResult::Click, Some(20), 20_400)
            .unwrap();
        l.typed(DAY, 20_500);
        let allowed = |s: &str| {
            s.split(['|', '_', '=', ' ', '-', '+'])
                .all(|w| w.is_empty() || w.chars().all(|c| c.is_ascii_digit()) || WORDS.contains(&w))
        };
        const WORDS: &[&str] = &[
            "before", "tap", "key", "repeat", "click", "modifier", "accepted", "refused",
            "permission", "position", "send", "no", "suggestion", "after", "accept", "refusal",
            "backspace", "caret", "move", "pause", "timeout", "reset", "not", "sent",
            "unmatched", "shift", "press", "held", "ms", "since", "shown", "detector",
            "outcome", "cancelled",
        ];
        assert!(allowed(&line), "{line}");
        let day = &l.file.days[0];
        for k in day.near.keys().chain(day.cancelled_after.keys()).chain(day.key_after_accept.keys())
        {
            assert!(allowed(k), "{k}");
        }
    }

    #[test]
    fn backup_restore_and_delete_cover_the_record() {
        let (dir, out) = (scratch("backup"), scratch("restore"));
        let path = dir.join(TAPS_FILE);
        let mut l = tapped(Verdict::Accepted);
        assert!(l.save(&path));
        let bytes = crate::backup::build_bundle(&dir, "t", 1).unwrap();
        crate::backup::apply_bundle(&crate::backup::parse_bundle(&bytes).unwrap(), &out).unwrap();
        assert_eq!(TapLedger::load(&out.join(TAPS_FILE)).file.days, l.file.days);
        crate::backup::delete_all_data(&dir).unwrap();
        assert!(!path.exists());
        let _ = std::fs::remove_dir_all(dir);
        let _ = std::fs::remove_dir_all(out);
    }

    fn between<'a>(text: &'a str, from: &str, to: &str) -> &'a str {
        let start = text.find(from).unwrap_or_else(|| panic!("missing {from}"));
        let end = text[start..].find(to).unwrap_or_else(|| panic!("missing {to}"));
        &text[start..start + end]
    }

    /// The engine tells the record about every way a press or suggestion ends.
    #[test]
    fn the_engine_records_every_path() {
        let source = include_str!("engine.rs");
        let live = &source[..source.find("mod word_count_lock").unwrap()];
        let arm = between(
            live,
            "InputEvent::ShiftTap { .. } => {",
            "InputEvent::Backspace { .. } => {",
        );
        assert!(arm.contains("bubbles.taps.tap(Verdict::NoSuggestion, now_ms());"));
        assert!(arm.contains("bubbles.taps.tap(verdict, now_ms());"));
        assert!(arm.contains("if accepted_ok { Close::Accept } else { Close::Refused }"));
        for verdict in ["RefusedSend", "RefusedPermission", "RefusedPosition", "Accepted"] {
            assert!(arm.contains(&format!("= Verdict::{verdict};")), "{verdict} unset");
        }
        // A suggestion is only ever dropped through the recording paths.
        // (`show_suggestion` is the one place a bubble is shown and armed: the seal's
        // suggestion and the long-word two-drift offer both go through it.)
        assert_eq!(live.matches("*pending = Some(").count(), 1);
        assert_eq!(live.matches("pending_suggestion = Some(").count(), 0);
        assert!(between(live, "bubbles.taps.shown(now_ms());", "*pending = Some(").len() < 200);
        assert_eq!(live.matches("pending_suggestion.take()").count(), 1, "an unrecorded drop");
        assert_eq!(live.matches("pending_suggestion = None").count(), 0, "an unrecorded drop");
        for why in ["Caret", "Backspace", "Key", "Pause", "Reset", "Timeout"] {
            let call = format!("&app_handle, Close::{why})");
            assert_eq!(live.matches(&call).count(), 1, "{why}");
        }
        assert_eq!(live.matches("bubbles.taps.injection_failed(").count(), 2);
        assert_eq!(live.matches("bubbles.taps.undone(").count(), 1);
        assert!(live.contains("bubbles.taps.typed("));
        assert!(live.contains("bubbles.taps.report("));
        let flush = between(live, "EngineControl::Flush { done } => {", "done.send(())");
        assert!(flush.contains("bubbles.taps.save("), "flush skips the record");
        assert_eq!(live.matches("bubbles.taps.dump();").count(), 2);
    }
}
