//! Break-it lock for typing-rhythm persistence and write cadence, on real files
//! in a scratch directory.

#![cfg(test)]

use std::path::{Path, PathBuf};

use behavioural_model::{BehaviouralModel, InputEvent};
use correction_engine::{Lexicon, MotorMap, Outcome};

use crate::rhythm_store::{self, RHYTHM_FILE};

const DAY: &str = "2026-12-01";

fn scratch(tag: &str) -> PathBuf {
    let n = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("ta-timing-{tag}-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Type `text` into both the rhythm and the running baseline.
fn typed(model: &mut BehaviouralModel, rhythm: &mut behavioural_model::rhythm::Rhythm, text: &str) {
    for (i, c) in text.chars().enumerate() {
        let at = 1_000 + i as u64 * 180;
        model.ingest(&InputEvent::Key {
            key: c.to_string(),
            timestamp_ms: at,
            modifiers: Default::default(),
            dwell_ms: 90,
        });
        rhythm.key(DAY, &c.to_string(), at, 90);
    }
}

#[test]
fn timing_and_the_baseline_survive_a_restart() {
    let dir = scratch("restart");
    let path = dir.join(RHYTHM_FILE);
    let lexicon = Lexicon::shared();
    let mut model = BehaviouralModel::new();
    let mut rhythm = rhythm_store::load(&path);
    typed(&mut model, &mut rhythm, "quixotic ");
    rhythm.word_sealed(DAY, 8, rhythm_store::commonness(lexicon, "quixotic"));
    assert!(rhythm_store::save(&mut rhythm, &model.motor_baseline, &path));

    let again = rhythm_store::load(&path);
    assert_eq!(again.file.days, rhythm.file.days);
    assert_eq!(again.file.days[0].keys["q"].hold.n, 1);
    assert_eq!(again.file.days[0].words.len(), 1);
    let mut restarted = BehaviouralModel::new();
    restarted.motor_baseline.restore(&again.file.baseline);
    // Equal to the last bit or so: JSON may round a float's final digit.
    let (a, b) = (restarted.motor_baseline.export(), model.motor_baseline.export());
    for (a, b) in [(&a.dwell, &b.dwell), (&a.iki, &b.iki)] {
        assert_eq!(a.len(), b.len());
        for (a, b) in a.iter().zip(b) {
            assert_eq!((a.hand, a.finger, &a.key), (b.hand, b.finger, &b.key));
            for (x, y) in [(a.mean, b.mean), (a.var, b.var), (a.n_eff, b.n_eff)] {
                assert!((x - y).abs() < 1e-9, "{x} != {y}");
            }
        }
    }
    assert!(!model.motor_baseline.export().iki.is_empty());

    // Numbers only: no word, and no key longer than one character.
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(!text.contains("quixotic"), "the word reached the file");
    assert!(again.file.days[0].keys.keys().all(|k| k.chars().count() == 1));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn nothing_new_means_nothing_written_and_other_versions_are_safe() {
    let dir = scratch("versions");
    let path = dir.join(RHYTHM_FILE);
    let model = BehaviouralModel::new();
    let mut fresh = rhythm_store::load(&path);
    assert!(!rhythm_store::save(&mut fresh, &model.motor_baseline, &path));
    assert!(!path.exists());

    let newer = br#"{"version":2,"days":[],"later":true}"#;
    std::fs::write(&path, newer).unwrap();
    let mut loaded = rhythm_store::load(&path);
    loaded.key(DAY, "a", 100, 50);
    assert!(!rhythm_store::save(&mut loaded, &model.motor_baseline, &path));
    assert_eq!(std::fs::read(&path).unwrap(), newer);
    correction_engine::persist::unfreeze(&path);

    std::fs::write(&path, b"{not json").unwrap();
    assert!(rhythm_store::load(&path).file.days.is_empty());
    assert!(!path.exists(), "an unreadable file is moved aside");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn backup_restore_and_delete_cover_the_rhythm() {
    let dir = scratch("backup");
    let out = scratch("restore");
    let path = dir.join(RHYTHM_FILE);
    let mut model = BehaviouralModel::new();
    let mut rhythm = rhythm_store::load(&path);
    typed(&mut model, &mut rhythm, "ab");
    rhythm_store::save(&mut rhythm, &model.motor_baseline, &path);
    let bytes = crate::backup::build_bundle(&dir, "t", 1).unwrap();
    let bundle = crate::backup::parse_bundle(&bytes).unwrap();
    crate::backup::apply_bundle(&bundle, &out).unwrap();
    assert_eq!(rhythm_store::load(&out.join(RHYTHM_FILE)).file.days, rhythm.file.days);
    crate::backup::delete_all_data(&dir).unwrap();
    assert!(!path.exists());
    let _ = std::fs::remove_dir_all(dir);
    let _ = std::fs::remove_dir_all(out);
}

#[test]
fn learning_stores_write_every_thirty_seconds_not_sooner() {
    let dir = scratch("cadence");
    let path = dir.join("motor_map.json");
    let mut map = MotorMap::new();
    map.observe_outcome(Outcome::Kept, "cat", None, 1_000);
    let mut last = 100_000;
    assert!(map.has_unsaved());
    for early in [100_001, 102_000, 129_999] {
        assert!(!crate::engine::timing_hooks::flush_motor(&mut map, &path, early, &mut last));
    }
    assert!(!path.exists());
    assert!(crate::engine::timing_hooks::flush_motor(&mut map, &path, 130_000, &mut last));
    // Clean: a forced flush writes nothing.
    assert!(!crate::engine::timing_hooks::flush_motor(&mut map, &path, 900_000, &mut 0));
    let _ = std::fs::remove_dir_all(dir);
}

fn source(file: &str) -> String {
    std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src").join(file)).unwrap()
}

/// The slice of `text` from `from` up to the next `to`.
fn between<'a>(text: &'a str, from: &str, to: &str) -> &'a str {
    let start = text.find(from).unwrap_or_else(|| panic!("missing {from}"));
    let end = text[start..].find(to).unwrap_or_else(|| panic!("missing {to}"));
    &text[start..start + end]
}

#[test]
fn quit_backup_and_reads_flush_first() {
    let lib = source("lib.rs");
    let quit = between(&lib, "tauri::RunEvent::Exit = event", "FLUSH_ON_QUIT");
    assert!(quit.contains("flush_engine(app_handle)"));
    for command in ["fn create_backup(", "fn read_pattern_outcomes(", "fn read_word_patterns(", "fn read_key_scores("] {
        let body = between(&lib, command, "\n}\n");
        assert!(
            body.contains("flush_for_command(engine_sender(&app)).await;"),
            "{command} reads without flushing"
        );
    }
}

#[test]
fn the_engine_flushes_every_store() {
    let engine = source("engine.rs");
    let flush = between(&engine, "EngineControl::Flush { done } => {", "done.send(())");
    for call in [
        "flush_motor_map(",
        "flush_word_patterns(",
        "flush_word_freq(",
        "flush_learned_lexicon(",
        "flush_guess_ledger(",
        "rhythm_store::save(",
        "tick_progress(",
    ] {
        assert!(flush.contains(call), "flush skips {call}");
    }
}

#[test]
fn only_real_typing_is_timed() {
    let engine = source("engine.rs");
    assert_eq!(engine.matches("rhythm.key(").count(), 1);
    let at = engine.find("rhythm.key(").unwrap();
    // After the echo, setup, pause, navigation and shortcut filters.
    for filter in [
        "pending_echo -= 1;",
        "setup_dropped += 1;",
        "PAUSED-DROP",
        "if is_non_text {",
        "SHORTCUT-DROP",
    ] {
        assert!(engine.find(filter).unwrap() < at, "timed before {filter}");
    }
    // Words are timed on forward seals only, never on a replay.
    assert_eq!(engine.matches("time_sealed_word(&mut rhythm").count(), 2);
    assert!(engine.contains("rhythm = Rhythm::default();"), "delete must clear memory");
}

#[test]
fn release_builds_send_no_model_snapshots() {
    let engine = source("engine.rs");
    assert!(engine.contains("const SEND_MODEL_SNAPSHOTS: bool = cfg!(debug_assertions);"));
    for event in ["EVT_MODEL_SNAPSHOT, model", "EVT_MOTOR_KEYSTROKE, ev", "EVT_MOTOR_BASELINE,\n"] {
        let at = engine.find(event).unwrap_or_else(|| panic!("missing {event}"));
        assert!(
            engine[..at].rfind("if SEND_MODEL_SNAPSHOTS {").is_some_and(|g| at - g < 400),
            "{event} is sent on every key in release"
        );
    }
}

/// An engine stand-in on the app's real async runtime: answers each flush.
fn stand_in_engine() -> crate::engine::EngineControlSender {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<crate::engine::EngineControl>();
    tauri::async_runtime::spawn(async move {
        while let Some(command) = rx.recv().await {
            if let crate::engine::EngineControl::Flush { done } = command {
                let _ = done.send(());
            }
        }
    });
    // Let it park on the channel, as the real engine is between keys.
    std::thread::sleep(std::time::Duration::from_millis(50));
    tx
}

#[test]
fn a_command_waiting_for_a_flush_gets_an_answer() {
    let engine = stand_in_engine();
    let unanswered = (0..20)
        .filter(|_| {
            std::thread::sleep(std::time::Duration::from_millis(5));
            let engine = engine.clone();
            // From a runtime task, as an async command is.
            !tauri::async_runtime::block_on(tauri::async_runtime::spawn(
                crate::flush_for_command(Some(engine)),
            ))
            .unwrap()
        })
        .count();
    assert_eq!(unanswered, 0, "{unanswered} of 20 flushes timed out");
}
