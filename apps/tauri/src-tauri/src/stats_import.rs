//! Importing another device's stats: the on-disk side of
//! [`correction_engine::stats_ledger::import`]. Called only from the engine task
//! (the sole writer).
//!
//! The order matters and is the whole safety story:
//! 1. read and check the **whole** incoming file; nothing is written for a bad one;
//! 2. work on copies; if nothing would change, write nothing;
//! 3. keep a copy of the motor map and ledger as they were (`pre-import/<ms>/`);
//! 4. save the **map first** — it records what it folded in the same atomic
//!    write — then the ledger. A crash between the two cannot double-count.

use std::path::Path;

use correction_engine::insights_seen::{self, SeenFile, SEEN_FILE};
use correction_engine::persist::is_frozen;
use correction_engine::stats_ledger::{self, ImportReport, StatsLedger, STATS_FILE};
use correction_engine::MotorMap;
use serde_json::Value;

use crate::backup::{BACKUP_FORMAT, MOTOR_MAP_FILE};

/// Copies of the map and ledger taken just before an import changed them.
pub const PRE_IMPORT_DIR: &str = "pre-import";

/// The ledger inside `bytes`: a ledger file, or a backup (only its ledger and its
/// record of which insights have been earned are read — importing is not
/// restoring). Everything is checked before anything is used.
fn incoming_data(bytes: &[u8]) -> Result<(stats_ledger::StatsFile, Option<SeenFile>), String> {
    let value: Value =
        serde_json::from_slice(bytes).map_err(|e| format!("not a readable file: {e}"))?;
    if value.get("format").and_then(Value::as_str) != Some(BACKUP_FORMAT) {
        return Ok((stats_ledger::parse_incoming(value)?, None));
    }
    let data = crate::backup::parse_bundle(bytes)?.data;
    let ledger = data.stats_ledger.ok_or("this backup holds no stats ledger")?;
    let seen = data.insights_seen.map(insights_seen::parse).transpose()?;
    Ok((stats_ledger::parse_incoming(ledger)?, seen))
}

/// Union the other machine's earned insights into this one's record and save it.
fn merge_seen(dir: &Path, seen: &mut SeenFile, theirs: Option<&SeenFile>) {
    if let Some(theirs) = theirs {
        seen.merge_earned(theirs);
        insights_seen::save(seen, &dir.join(SEEN_FILE));
    }
}

fn keep_copy(dir: &Path, now: u64) -> Result<(), String> {
    let to = dir.join(PRE_IMPORT_DIR).join(now.to_string());
    std::fs::create_dir_all(&to).map_err(|e| format!("could not keep a safety copy: {e}"))?;
    for name in [MOTOR_MAP_FILE, STATS_FILE, SEEN_FILE] {
        let from = dir.join(name);
        if from.exists() {
            std::fs::copy(&from, to.join(name))
                .map_err(|e| format!("could not keep a safety copy of {name}: {e}"))?;
        }
    }
    Ok(())
}

/// Import `incoming` into the live `map` and `stats` (and their files in `dir`).
/// On any error the in-memory stores are left as they were.
#[allow(clippy::too_many_arguments)]
pub fn run(
    dir: &Path,
    incoming: &Path,
    map: &mut MotorMap,
    stats: &mut StatsLedger,
    seen: &mut SeenFile,
    own_device: &str,
    day_instant: impl Fn(&str) -> Option<u64>,
    now: u64,
) -> Result<ImportReport, String> {
    let bytes = std::fs::read(incoming).map_err(|e| format!("could not read the file: {e}"))?;
    let (file, their_seen) = incoming_data(&bytes)?;
    let map_path = dir.join(MOTOR_MAP_FILE);
    let stats_path = dir.join(STATS_FILE);
    if is_frozen(&map_path) || is_frozen(&stats_path) {
        return Err("your data was written by a newer version; nothing was imported".into());
    }
    // What is on disk must match memory before it is copied aside.
    if map.has_unsaved() {
        map.save_to(&map_path)
            .map_err(|e| format!("could not save the motor map first: {e}"))?;
    }
    if stats.has_unsaved() && !stats_ledger::save(stats, &stats_path) {
        return Err("could not save the stats ledger first".into());
    }

    let mut new_map = map.clone();
    let mut new_stats = stats.clone();
    let report = stats_ledger::import(
        &mut new_stats,
        &mut new_map,
        &file,
        own_device,
        day_instant,
        now,
    )?;
    tracing::info!("IMPORT_DUMP {report:?}");
    if !report.reconciles() {
        tracing::warn!("IMPORT_INTEGRITY_BROKEN {report:?}");
        return Err("the import did not add up; nothing was changed".into());
    }
    if !new_stats.has_unsaved() && report.folded == Default::default() {
        merge_seen(dir, seen, their_seen.as_ref());
        return Ok(report); // already have all of the typing
    }

    keep_copy(dir, now)?;
    if report.folded != Default::default() {
        new_map
            .save_to(&map_path)
            .map_err(|e| format!("could not save the motor map: {e}"))?;
        *map = new_map;
    }
    // If this write fails the ledger stays unsaved and is retried on the cadence.
    stats_ledger::save(&mut new_stats, &stats_path);
    *stats = new_stats;
    merge_seen(dir, seen, their_seen.as_ref());
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use correction_engine::motor_map::BumpKind;
    use serde_json::json;

    const DAY: u64 = 86_400_000;
    const NOW: u64 = 1_800_000_000_000;

    fn scratch(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("tcd-import-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn noon(_: &str) -> Option<u64> {
        Some(NOW - DAY)
    }

    fn other() -> Value {
        json!({"stats_version": 2, "rows": [{"date": "2027-01-13", "device": "pc00",
            "keys": {"e": {"correct": 30, "miss": {"r": 2}}},
            "totals": {"words": 100, "slips": 3, "coord": 1, "precis": 2}}]})
    }

    /// A map with history that predates any ledger, plus this device's ledger.
    fn local(dir: &Path) -> (MotorMap, StatsLedger) {
        let mut map = MotorMap::new();
        for _ in 0..50 {
            map.observe_outcome(correction_engine::Outcome::Kept, "word", None, NOW - 2 * DAY);
        }
        map.save_to(&dir.join(MOTOR_MAP_FILE)).unwrap();
        let mut stats = StatsLedger::default();
        stats.record("2027-01-14", "mac0", BumpKind::Correct('w'));
        assert!(stats_ledger::save(&mut stats, &dir.join(STATS_FILE)));
        (map, stats)
    }

    fn read(p: std::path::PathBuf) -> Value {
        serde_json::from_slice(&std::fs::read(p).unwrap()).unwrap()
    }

    #[test]
    fn an_import_adds_keeps_a_copy_and_is_idempotent_after_a_reload() {
        let d = scratch("basic");
        let (mut map, mut stats) = local(&d);
        let before_map = read(d.join(MOTOR_MAP_FILE));
        let inc = d.join("incoming.json");
        std::fs::write(&inc, other().to_string()).unwrap();

        let r = run(&d, &inc, &mut map, &mut stats, &mut SeenFile::default(), "mac0", noon, NOW).unwrap();
        assert_eq!((r.folded.correct, r.folded.miss, r.merge.added), (30, 2, 1));
        let after = read(d.join(MOTOR_MAP_FILE));
        assert!(after["dists"]["e"]["correct_count"].as_f64().unwrap() > 29.0);
        assert_eq!(after["dists"]["w"], before_map["dists"]["w"], "history before the ledger survives");
        assert_eq!(after["version"], 3, "a map holding imported counts says so");
        assert_eq!(read(d.join(STATS_FILE))["rows"].as_array().unwrap().len(), 2);
        let copy = d.join(PRE_IMPORT_DIR).join(NOW.to_string());
        assert_eq!(read(copy.join(MOTOR_MAP_FILE)), before_map, "safety copy is the state before");

        // Reload both from disk and import the same file again: nothing moves.
        let mut map2 = MotorMap::load_from(&d.join(MOTOR_MAP_FILE)).unwrap();
        let mut stats2 = stats_ledger::load(&d.join(STATS_FILE));
        let again = run(&d, &inc, &mut map2, &mut stats2, &mut SeenFile::default(), "mac0", noon, NOW + 1).unwrap();
        assert_eq!(again.folded, Default::default());
        assert_eq!(again.merge.unchanged, 1);
        assert_eq!(read(d.join(MOTOR_MAP_FILE)), after);
        assert!(!d.join(PRE_IMPORT_DIR).join((NOW + 1).to_string()).exists(), "nothing to do, nothing written");
    }

    /// The crash window: the map was saved, the ledger was not. The map's own
    /// record must stop the same counts going in twice.
    #[test]
    fn a_crash_between_the_two_saves_cannot_double_count() {
        let d = scratch("crash");
        let (mut map, mut stats) = local(&d);
        let old_ledger = std::fs::read(d.join(STATS_FILE)).unwrap();
        let inc = d.join("incoming.json");
        std::fs::write(&inc, other().to_string()).unwrap();
        run(&d, &inc, &mut map, &mut stats, &mut SeenFile::default(), "mac0", noon, NOW).unwrap();
        let after = read(d.join(MOTOR_MAP_FILE));
        std::fs::write(d.join(STATS_FILE), old_ledger).unwrap(); // ledger write "lost"

        let mut map2 = MotorMap::load_from(&d.join(MOTOR_MAP_FILE)).unwrap();
        let mut stats2 = stats_ledger::load(&d.join(STATS_FILE));
        let r = run(&d, &inc, &mut map2, &mut stats2, &mut SeenFile::default(), "mac0", noon, NOW + 1).unwrap();
        assert_eq!(r.folded, Default::default(), "already in the map");
        assert_eq!(read(d.join(MOTOR_MAP_FILE))["dists"], after["dists"]);
        assert_eq!(stats2.file.rows.len(), 2, "and the ledger catches up");
    }

    /// A restored backup brings the other device's rows **and** its map together.
    /// Importing a newer file from that device must add only what is newer.
    #[test]
    fn rows_that_arrived_with_a_restore_are_not_folded_again() {
        let d = scratch("restored");
        let mut map = MotorMap::new();
        let mut stats = StatsLedger::default();
        for _ in 0..30 {
            map.observe_outcome(correction_engine::Outcome::Kept, "e", None, NOW - DAY);
            stats.record("2027-01-13", "pc00", BumpKind::Correct('e'));
        }
        map.save_to(&d.join(MOTOR_MAP_FILE)).unwrap();
        let mut newer = other();
        newer["rows"][0]["keys"] = json!({"e": {"correct": 40}});
        let inc = d.join("incoming.json");
        std::fs::write(&inc, newer.to_string()).unwrap();
        let r = run(&d, &inc, &mut map, &mut stats, &mut SeenFile::default(), "mac0", noon, NOW).unwrap();
        assert_eq!(r.folded.correct, 10, "only the ten the restore didn't bring");
    }

    #[test]
    fn a_backup_file_works_and_only_its_ledger_is_read() {
        let d = scratch("bundle");
        let (mut map, mut stats) = local(&d);
        let inc = d.join("backup.json");
        let bundle = json!({"format": BACKUP_FORMAT, "schema_version": 3,
            "data": {"stats_ledger": other(), "motor_map": {"version": 2, "dists": {}, "last_now": 0, "total_observations": 0}}});
        std::fs::write(&inc, bundle.to_string()).unwrap();
        let r = run(&d, &inc, &mut map, &mut stats, &mut SeenFile::default(), "mac0", noon, NOW).unwrap();
        assert_eq!(r.folded.correct, 30);
        assert!(read(d.join(MOTOR_MAP_FILE))["dists"]["w"].is_object(), "the bundle's empty map replaced nothing");
    }

    #[test]
    fn a_bad_or_newer_file_changes_nothing() {
        let d = scratch("bad");
        let (mut map, mut stats) = local(&d);
        let map_bytes = std::fs::read(d.join(MOTOR_MAP_FILE)).unwrap();
        let ledger_bytes = std::fs::read(d.join(STATS_FILE)).unwrap();
        // A good row followed by a bad one: all or nothing.
        let mut half = other();
        half["rows"].as_array_mut().unwrap().push(json!({"date": "2027-01-13", "device": "pc01", "keys": {"hello": {"correct": 1}}}));
        let mut newer = other();
        newer["stats_version"] = json!(3);
        let mut bad_date = other();
        bad_date["rows"][0]["date"] = json!("yesterday");
        let mut bad_sum = other();
        bad_sum["rows"][0]["totals"]["slips"] = json!(99);
        for (i, v) in [half, newer, bad_date, bad_sum, json!({"nope": 1})].into_iter().enumerate() {
            let inc = d.join(format!("bad{i}.json"));
            std::fs::write(&inc, v.to_string()).unwrap();
            assert!(run(&d, &inc, &mut map, &mut stats, &mut SeenFile::default(), "mac0", noon, NOW).is_err(), "case {i}");
        }
        assert_eq!(std::fs::read(d.join(MOTOR_MAP_FILE)).unwrap(), map_bytes);
        assert_eq!(std::fs::read(d.join(STATS_FILE)).unwrap(), ledger_bytes);
        assert_eq!(stats.file.rows.len(), 1);
        assert!(!d.join(PRE_IMPORT_DIR).exists());
    }

    /// Order is the crash safety: if the map cannot be written, the ledger must
    /// not claim the rows, or those counts would never reach the map.
    #[test]
    fn if_the_map_cannot_be_saved_the_ledger_is_not_advanced() {
        let d = scratch("mapfail");
        let (mut map, mut stats) = local(&d);
        let inc = d.join("incoming.json");
        std::fs::write(&inc, other().to_string()).unwrap();
        let ledger_bytes = std::fs::read(d.join(STATS_FILE)).unwrap();
        // A directory where the map's temp file goes: the durable write fails.
        std::fs::create_dir_all(d.join("motor_map.json.tmp")).unwrap();
        assert!(run(&d, &inc, &mut map, &mut stats, &mut SeenFile::default(), "mac0", noon, NOW).is_err());
        assert_eq!(std::fs::read(d.join(STATS_FILE)).unwrap(), ledger_bytes);
        assert_eq!(stats.file.rows.len(), 1);
        assert!(!map.holds_imported_counts(), "memory untouched too");
    }

    #[test]
    fn a_backup_brings_the_other_machines_earned_insights_and_a_bad_record_refuses_all() {
        use correction_engine::insights::RuleId::{Keys, Pair};
        let d = scratch("seen");
        let (mut map, mut stats) = local(&d);
        let mut seen = SeenFile::default();
        seen.earn(&[Keys], 500);
        let bundle = |record: Value| {
            json!({"format": BACKUP_FORMAT, "schema_version": 3,
                "data": {"stats_ledger": other(), "insights_seen": record}})
        };
        let inc = d.join("backup.json");
        let ledger_bytes = std::fs::read(d.join(STATS_FILE)).unwrap();
        std::fs::write(&inc, bundle(json!({"version": 1, "earned": [{"rule_id": "typed words", "first_earned_at": 1}]})).to_string()).unwrap();
        assert!(run(&d, &inc, &mut map, &mut stats, &mut seen, "mac0", noon, NOW).is_err());
        assert_eq!(std::fs::read(d.join(STATS_FILE)).unwrap(), ledger_bytes);

        let record = json!({"version": 1, "earned": [
            {"rule_id": "keys", "first_earned_at": 100, "seen_at": 200},
            {"rule_id": "pair", "first_earned_at": 300, "seen_at": 301}]});
        std::fs::write(&inc, bundle(record).to_string()).unwrap();
        for pass in 0..2 {
            run(&d, &inc, &mut map, &mut stats, &mut seen, "mac0", noon, NOW + pass).unwrap();
            assert_eq!(seen.get(Keys).unwrap().first_earned_at, 100, "earliest wins");
            assert_eq!(seen.get(Pair).unwrap().first_earned_at, 300);
            assert_eq!(seen.get(Pair).unwrap().seen_at, None, "shown there, not here");
            assert_eq!(read(d.join(SEEN_FILE))["earned"].as_array().unwrap().len(), 2);
        }
    }

    #[test]
    fn a_frozen_store_refuses_the_import() {
        let d = scratch("frozen");
        let (mut map, mut stats) = local(&d);
        let inc = d.join("incoming.json");
        std::fs::write(&inc, other().to_string()).unwrap();
        correction_engine::persist::freeze(&d.join(MOTOR_MAP_FILE));
        assert!(run(&d, &inc, &mut map, &mut stats, &mut SeenFile::default(), "mac0", noon, NOW).is_err());
        assert_eq!(stats.file.rows.len(), 1);
    }
}
