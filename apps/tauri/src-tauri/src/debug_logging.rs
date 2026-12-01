//! Debug logging: **one switch, off by default.** On (the `debug_logging.on`
//! flag in the data dir), the two word logs are written and the app's detailed
//! log lines are printed. Off, nothing holding a word is written or printed, and
//! the log files are erased.

use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

pub const FLAG: &str = "debug_logging.on";
pub const SHADOW_LOG: &str = "shadow_suggestions.log";
pub const BUBBLE_LOG: &str = "bubble_debug.log";
pub const LOGS: [&str; 2] = [SHADOW_LOG, BUBBLE_LOG];
/// Per-file size cap; past it, new lines are dropped until old ones expire.
pub const MAX_BYTES: u64 = 1_000_000;
/// `tracing` target for any line that carries something the user typed.
pub const TYPED: &str = "typed_words";

static ON: AtomicBool = AtomicBool::new(false);

pub fn enabled(dir: &Path) -> bool {
    dir.join(FLAG).exists()
}

/// Re-read the switch (the engine calls this every second, so creating or
/// removing the flag takes effect without a restart). Off erases the logs.
/// Returns how many log files were erased.
pub fn refresh(dir: &Path) -> usize {
    let on = enabled(dir);
    ON.store(on, Ordering::Relaxed);
    if on {
        return 0;
    }
    LOGS.iter()
        .filter(|f| std::fs::remove_file(dir.join(f)).is_ok())
        .count()
}

pub fn set(dir: &Path, on: bool) -> Result<(), String> {
    if on {
        std::fs::create_dir_all(dir).map_err(|e| format!("create data dir: {e}"))?;
        std::fs::write(dir.join(FLAG), "").map_err(|e| format!("switch debug logging on: {e}"))?;
    } else if let Err(e) = std::fs::remove_file(dir.join(FLAG)) {
        if e.kind() != std::io::ErrorKind::NotFound {
            return Err(format!("switch debug logging off: {e}"));
        }
    }
    refresh(dir);
    Ok(())
}

/// Append a line to a word log, only while the switch is on. Best-effort: never
/// disturbs the pipeline.
pub fn append(path: &Path, line: &str) {
    if !path.parent().is_some_and(enabled) {
        return;
    }
    if std::fs::metadata(path).is_ok_and(|m| m.len() >= MAX_BYTES) {
        return;
    }
    match std::fs::OpenOptions::new().create(true).append(true).open(path) {
        Ok(mut f) => {
            if let Err(e) = f.write_all(line.as_bytes()) {
                tracing::warn!("debug log write failed: {e}");
            }
        }
        Err(e) => tracing::warn!("debug log open failed: {e}"),
    }
}

/// The rule for the app's own log output: with the switch off, nothing below
/// `info` and nothing tagged [`TYPED`], whatever `RUST_LOG` says.
pub fn allows(level: &tracing::Level, target: &str, on: bool) -> bool {
    on || (*level <= tracing::Level::INFO && target != TYPED)
}

pub fn allows_now(meta: &tracing::Metadata<'_>) -> bool {
    allows(meta.level(), meta.target(), ON.load(Ordering::Relaxed))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tracing::Level;

    #[test]
    fn off_prints_no_typed_words_and_no_debug_lines() {
        assert!(allows(&Level::INFO, "engine", false));
        assert!(allows(&Level::WARN, "engine", false));
        assert!(!allows(&Level::INFO, TYPED, false));
        assert!(!allows(&Level::WARN, TYPED, false));
        assert!(!allows(&Level::DEBUG, "word_pattern", false));
        assert!(allows(&Level::DEBUG, "word_pattern", true));
        assert!(allows(&Level::INFO, TYPED, true));
    }
}
