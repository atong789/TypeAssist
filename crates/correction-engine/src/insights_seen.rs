//! `insights_seen.json` — which rules have ever spoken, and whether this machine
//! has shown them. **Rule ids and times only**, never a sentence, a key or a
//! number from the typing.
//!
//! There is nothing here to anticipate: a record exists only once a rule has
//! spoken, and [`SeenFile::unseen`] is filtered to the rules speaking **now**. A
//! rule that stops qualifying simply isn't in the list; if it comes back, a rule
//! this machine already showed is not "new" again.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::insights::RuleId;
use crate::persist::{durable_write, freeze, quarantine_corrupt};

pub const SEEN_VERSION: u32 = 1;
pub const SEEN_FILE: &str = "insights_seen.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Earned {
    pub rule_id: RuleId,
    /// When it first spoke, on any machine (ms since epoch).
    pub first_earned_at: u64,
    /// When **this** machine showed it. Not carried across machines.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seen_at: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeenFile {
    pub version: u32,
    /// One per rule at most, in rule order.
    pub earned: Vec<Earned>,
    #[serde(skip)]
    dirty: bool,
}

impl Default for SeenFile {
    fn default() -> Self {
        Self { version: SEEN_VERSION, earned: Vec::new(), dirty: false }
    }
}

impl SeenFile {
    pub fn has_unsaved(&self) -> bool {
        self.dirty
    }

    pub fn get(&self, rule: RuleId) -> Option<&Earned> {
        self.earned.iter().find(|e| e.rule_id == rule)
    }

    fn upsert(&mut self, rule: RuleId, at: u64) -> &mut Earned {
        let i = match self.earned.binary_search_by_key(&rule, |e| e.rule_id) {
            Ok(i) => i,
            Err(i) => {
                self.earned.insert(i, Earned { rule_id: rule, first_earned_at: at, seen_at: None });
                self.dirty = true;
                i
            }
        };
        &mut self.earned[i]
    }

    /// Record the rules speaking now. A rule is recorded once; speaking again
    /// changes nothing.
    pub fn earn(&mut self, speaking: &[RuleId], now: u64) {
        for r in speaking {
            self.upsert(*r, now);
        }
    }

    /// The rules speaking now that this machine hasn't shown.
    pub fn unseen(&self, speaking: &[RuleId]) -> Vec<RuleId> {
        speaking
            .iter()
            .copied()
            .filter(|r| self.get(*r).is_none_or(|e| e.seen_at.is_none()))
            .collect()
    }

    /// The sentence to show: the newest unseen rule, otherwise the newest one.
    /// A rule not yet recorded is the newest of all; equally new ones go in rule
    /// order. `bool` = new to this machine. `None` when nothing is speaking.
    pub fn featured(&self, speaking: &[RuleId]) -> Option<(RuleId, bool)> {
        let newest = |rules: &[RuleId]| {
            rules.iter().copied().max_by_key(|r| {
                let at = self.get(*r).map_or(u64::MAX, |e| e.first_earned_at);
                (at, std::cmp::Reverse(*r))
            })
        };
        match newest(&self.unseen(speaking)) {
            Some(r) => Some((r, true)),
            None => newest(speaking).map(|r| (r, false)),
        }
    }

    /// Whether the menu-bar dot is lit: a rule speaking now, not shown here, and
    /// first earned after the last time this machine showed anything. So showing
    /// one sentence puts the dot out, and only something newly earned relights it.
    pub fn has_fresh(&self, speaking: &[RuleId]) -> bool {
        let last_shown = self.earned.iter().filter_map(|e| e.seen_at).max();
        self.unseen(speaking).into_iter().any(|r| match (self.get(r), last_shown) {
            (Some(e), Some(shown)) => e.first_earned_at > shown,
            _ => true,
        })
    }

    /// This machine has just shown these rules — only those.
    pub fn mark_seen(&mut self, speaking: &[RuleId], now: u64) {
        for r in speaking {
            let e = self.upsert(*r, now);
            if e.seen_at.is_none() {
                e.seen_at = Some(now);
                self.dirty = true;
            }
        }
    }

    /// Union another machine's earned set: the earliest first time wins. What
    /// that machine had *shown* stays that machine's business.
    pub fn merge_earned(&mut self, other: &SeenFile) {
        for theirs in &other.earned {
            let mine = self.upsert(theirs.rule_id, theirs.first_earned_at);
            if theirs.first_earned_at < mine.first_earned_at {
                mine.first_earned_at = theirs.first_earned_at;
                self.dirty = true;
            }
        }
    }
}

/// Parse a file's contents. Refuses a newer version, unknown rule ids or fields —
/// all of it, so nothing but ids and times can ever come in.
pub fn parse(value: serde_json::Value) -> Result<SeenFile, String> {
    let version = value.get("version").and_then(serde_json::Value::as_u64);
    if version != Some(u64::from(SEEN_VERSION)) {
        return Err("insights record version is not supported".into());
    }
    let read: SeenFile =
        serde_json::from_value(value).map_err(|e| format!("unreadable insights record: {e}"))?;
    // Re-insert, so order and one-per-rule hold whatever the file said.
    let mut out = SeenFile::default();
    for e in &read.earned {
        let slot = out.upsert(e.rule_id, e.first_earned_at);
        slot.first_earned_at = slot.first_earned_at.min(e.first_earned_at);
        slot.seen_at = slot.seen_at.or(e.seen_at);
    }
    out.dirty = false;
    Ok(out)
}

/// Read without ever writing, moving or freezing anything. Absent or unreadable
/// reads as empty.
pub fn peek(path: &Path) -> SeenFile {
    std::fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .and_then(|v| parse(v).ok())
        .unwrap_or_default()
}

/// The engine's load. A newer version is frozen in place; an unreadable file is
/// moved aside.
pub fn load(path: &Path) -> SeenFile {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) => {
            if e.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!("INSIGHTS_LOAD_FAILED {e} — leaving the file alone");
                freeze(path);
            }
            return SeenFile::default();
        }
    };
    let value: Result<serde_json::Value, _> = serde_json::from_slice(&bytes);
    let newer = value.as_ref().ok().and_then(|v| v.get("version")?.as_u64());
    if newer.is_some_and(|v| v > u64::from(SEEN_VERSION)) {
        tracing::warn!("INSIGHTS_NEWER_VERSION — leaving the file alone");
        freeze(path);
        return SeenFile::default();
    }
    match value.map_err(|e| e.to_string()).and_then(parse) {
        Ok(f) => f,
        Err(e) => {
            quarantine_corrupt(path, e);
            SeenFile::default()
        }
    }
}

/// Write if anything changed. Returns whether a write succeeded.
pub fn save(file: &mut SeenFile, path: &Path) -> bool {
    if !file.dirty {
        return false;
    }
    match serde_json::to_vec(file)
        .map_err(std::io::Error::other)
        .and_then(|b| durable_write(path, &b))
    {
        Ok(()) => {
            file.dirty = false;
            true
        }
        Err(e) => {
            tracing::warn!("INSIGHTS_SAVE_FAILED ({e}) — will retry");
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use RuleId::{FirstRead, Keys, Pair, Split};

    fn made(entries: &[(RuleId, u64)]) -> SeenFile {
        let mut f = SeenFile::default();
        for (r, t) in entries {
            f.earn(&[*r], *t);
        }
        f
    }

    #[test]
    fn a_rule_is_earned_once() {
        let mut f = made(&[(Keys, 10)]);
        f.earn(&[Keys], 99);
        assert_eq!(f.earned.len(), 1);
        assert_eq!(f.get(Keys).unwrap().first_earned_at, 10);
    }

    #[test]
    fn the_earned_sets_union_across_machines_earliest_first() {
        let mut here = made(&[(FirstRead, 50), (Keys, 20)]);
        here.mark_seen(&[Keys], 60);
        let mut there = made(&[(FirstRead, 10), (Keys, 90), (Pair, 30)]);
        there.mark_seen(&[Pair, FirstRead], 95);
        here.merge_earned(&there);
        let at: Vec<_> = here.earned.iter().map(|e| (e.rule_id, e.first_earned_at)).collect();
        assert_eq!(at, vec![(FirstRead, 10), (Keys, 20), (Pair, 30)]);
        // What was shown stays per machine.
        assert_eq!(here.get(Keys).unwrap().seen_at, Some(60));
        assert_eq!(here.get(FirstRead).unwrap().seen_at, None);
        assert_eq!(here.get(Pair).unwrap().seen_at, None);
        let once = here.clone();
        here.merge_earned(&there);
        assert_eq!(here.earned, once.earned, "twice equals once");
        let mut selfsame = once.clone();
        selfsame.merge_earned(&once);
        assert_eq!(selfsame.earned, once.earned);
        let mut other_way = there.clone();
        other_way.merge_earned(&once);
        let swapped: Vec<_> = other_way.earned.iter().map(|e| (e.rule_id, e.first_earned_at)).collect();
        assert_eq!(swapped, at, "order doesn't matter");
    }

    #[test]
    fn a_rule_that_stops_speaking_disappears_quietly_and_is_not_new_when_it_returns() {
        let mut f = SeenFile::default();
        f.earn(&[FirstRead, Keys], 1);
        assert_eq!(f.unseen(&[FirstRead, Keys]), vec![FirstRead, Keys]);
        f.mark_seen(&[FirstRead, Keys], 2);
        // Keys stops qualifying: no entry, no marker, nothing about it.
        assert_eq!(f.unseen(&[FirstRead]), vec![]);
        // It returns: still not new.
        f.earn(&[FirstRead, Keys], 3);
        assert_eq!(f.unseen(&[FirstRead, Keys]), vec![]);
        assert_eq!(f.get(Keys).unwrap().first_earned_at, 1);
    }

    #[test]
    fn nothing_that_is_not_speaking_now_can_ever_be_new() {
        let mut f = made(&[(FirstRead, 1), (Split, 1), (Keys, 1), (Pair, 1)]);
        assert_eq!(f.unseen(&[]), vec![], "earned but silent is invisible");
        assert_eq!(f.unseen(&[Pair]), vec![Pair]);
        f.mark_seen(&[Pair], 5);
        assert_eq!(f.get(Keys).unwrap().seen_at, None, "only what was shown is marked");
    }

    #[test]
    fn the_newest_unseen_sentence_is_featured_then_the_newest() {
        let mut f = SeenFile::default();
        assert_eq!(f.featured(&[]), None, "silence");
        f.earn(&[FirstRead, Split], 10);
        assert_eq!(f.featured(&[FirstRead, Split]), Some((FirstRead, true)), "a tie goes in rule order");
        f.mark_seen(&[FirstRead], 20);
        assert_eq!(f.featured(&[FirstRead, Split]), Some((Split, true)));
        f.mark_seen(&[Split], 30);
        assert_eq!(f.featured(&[FirstRead, Split]), Some((FirstRead, false)), "stays, no longer new");
        f.earn(&[Keys], 40);
        assert_eq!(f.featured(&[FirstRead, Split, Keys]), Some((Keys, true)));
        assert_eq!(f.featured(&[FirstRead, Split, Keys, Pair]), Some((Pair, true)), "not yet recorded = newest");
        f.mark_seen(&[Keys], 50);
        assert_eq!(f.featured(&[FirstRead, Split, Keys]), Some((Keys, false)));
    }

    #[test]
    fn one_showing_puts_the_dot_out_and_only_something_newer_relights_it() {
        let mut f = SeenFile::default();
        assert!(!f.has_fresh(&[]), "silence has no dot");
        f.earn(&[FirstRead, Split], 10);
        assert!(f.has_fresh(&[FirstRead, Split]));
        assert!(!f.has_fresh(&[]), "earned but silent now: no dot");
        f.mark_seen(&[FirstRead], 20);
        assert_eq!(f.unseen(&[FirstRead, Split]), vec![Split]);
        assert!(!f.has_fresh(&[FirstRead, Split]), "the other waits inside, without the dot");
        assert!(f.has_fresh(&[FirstRead, Split, Keys]), "newly speaking");
        f.earn(&[Keys], 30);
        assert!(f.has_fresh(&[FirstRead, Split, Keys]));
        f.mark_seen(&[Keys], 40);
        assert!(!f.has_fresh(&[FirstRead, Split, Keys]));
    }

    #[test]
    fn the_file_holds_rule_ids_and_times_only() {
        let mut f = made(&[(FirstRead, 7)]);
        f.mark_seen(&[FirstRead], 8);
        assert_eq!(
            serde_json::to_value(&f).unwrap(),
            serde_json::json!({"version": 1, "earned": [{"rule_id": "first_read", "first_earned_at": 7, "seen_at": 8}]})
        );
        for bad in [
            serde_json::json!({"version": 1, "earned": [{"rule_id": "some words", "first_earned_at": 1}]}),
            serde_json::json!({"version": 1, "earned": [{"rule_id": "keys", "first_earned_at": 1, "text": "i and o"}]}),
            serde_json::json!({"version": 2, "earned": []}),
        ] {
            assert!(parse(bad).is_err());
        }
    }

    #[test]
    fn newer_is_left_alone_and_peek_never_touches_a_file() {
        let d = std::env::temp_dir().join(format!("ta_seen_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join(SEEN_FILE);
        std::fs::write(&p, b"{ broken").unwrap();
        assert!(peek(&p).earned.is_empty());
        assert_eq!(std::fs::read(&p).unwrap(), b"{ broken", "a read never moves it");
        let newer = br#"{"version":2,"earned":[]}"#;
        std::fs::write(&p, newer).unwrap();
        let mut f = load(&p);
        f.earn(&[Keys], 1);
        assert!(!save(&mut f, &p));
        assert_eq!(std::fs::read(&p).unwrap(), newer);
    }
}
