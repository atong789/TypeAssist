//! The webview's own storage (`localStorage`, where "Show my typing speed" is
//! kept) lives under the bundle id, not under the data folder. So a build run
//! with `TYPEASSIST_DATA_DIR` (the sandbox valve) used to share it with every
//! other run of the app — a switch turned on in one sandbox, or in the installed
//! app, was still on in a freshly replaced sandbox, and a test never started clean.
//!
//! With the valve set, the windows get a storage of their own, named from the
//! folder's path **and the moment the folder was created**. Replace the sandbox
//! (delete it, copy again) and it is a new folder, so a new storage and every
//! setting back at its default; run again on the same folder and the choice stays.
//! Without the valve nothing changes: a user's own choice persists as before.
//! Nothing new is written anywhere.

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

/// 16 bytes, stable for the same `(path, created)` and different for any other.
pub fn store_id(dir: &Path, created: Option<SystemTime>) -> [u8; 16] {
    let nanos = created
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let mut bytes = dir.as_os_str().as_encoded_bytes().to_vec();
    bytes.push(0);
    bytes.extend_from_slice(&nanos.to_le_bytes());
    // FNV-1a, twice with different starting values: no dependency, no randomness.
    let fnv = |seed: u64| {
        bytes.iter().fold(seed, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x0000_0100_0000_01b3))
    };
    let (a, b) = (fnv(0xcbf2_9ce4_8422_2325), fnv(0x8422_2325_cbf2_9ce4));
    let mut id = [0u8; 16];
    id[..8].copy_from_slice(&a.to_le_bytes());
    id[8..].copy_from_slice(&b.to_le_bytes());
    id
}

/// The id to give every window, or `None` for the installed app.
///
/// * With `TYPEASSIST_DATA_DIR` set (the sandbox valve) — named from that folder's
///   path and creation time. Makes the folder if it is not there yet, so it has a
///   creation time.
/// * A **debug build** (`tauri dev`, `cargo run`) without the valve — a fixed id of
///   its own. A developer's run can never write the installed app's storage, valve
///   or no valve.
/// * A release build without the valve is the installed app, and keeps the
///   default storage (a user's own choice persists as it always has).
pub fn for_env() -> Option<[u8; 16]> {
    match std::env::var_os("TYPEASSIST_DATA_DIR") {
        Some(dir) => {
            let dir = Path::new(&dir);
            std::fs::create_dir_all(dir).ok()?;
            let created = std::fs::metadata(dir).and_then(|m| m.created()).ok();
            Some(store_id(dir, created))
        }
        None => debug_build_id(),
    }
}

/// The debug build's own storage. `None` in a release build.
fn debug_build_id() -> Option<[u8; 16]> {
    cfg!(debug_assertions).then(|| store_id(Path::new("<debug build, no data folder>"), None))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn same_folder_same_storage_a_replaced_folder_a_new_one() {
        let t = UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        let a = Path::new("/Users/x/.typeassist-sandbox");
        assert_eq!(store_id(a, Some(t)), store_id(a, Some(t)), "same folder, same storage");
        assert_ne!(
            store_id(a, Some(t)),
            store_id(a, Some(t + Duration::from_nanos(1))),
            "replaced at the same path: a new folder, a clean storage"
        );
        assert_ne!(
            store_id(a, Some(t)),
            store_id(Path::new("/Users/x/.typeassist-sandbox-a"), Some(t)),
            "another path"
        );
        assert_ne!(store_id(a, None), store_id(a, Some(t)));
    }

    #[test]
    fn a_real_folder_is_told_apart_from_its_replacement() {
        let base = std::env::temp_dir().join(format!("tcd-store-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let d = base.join("sandbox");
        let id = |d: &Path| {
            std::fs::create_dir_all(d).unwrap();
            store_id(d, std::fs::metadata(d).unwrap().created().ok())
        };
        let first = id(&d);
        assert_eq!(first, id(&d), "run again on the same folder");
        std::fs::remove_dir_all(&d).unwrap();
        assert_ne!(first, id(&d), "deleted and made again");
        let _ = std::fs::remove_dir_all(&base);
    }

    /// A developer's run (debug build) never shares the installed app's storage,
    /// even without the valve; the installed (release) app keeps the default.
    #[test]
    fn a_debug_build_has_a_storage_of_its_own() {
        assert_eq!(debug_build_id().is_some(), cfg!(debug_assertions));
        let id = debug_build_id().expect("tests run as a debug build");
        let t = UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        assert_ne!(id, store_id(Path::new("/Users/x/.typeassist-sandbox"), Some(t)), "not a sandbox's");
        assert_ne!(id, [0u8; 16]);
    }

    /// Every window gets it — a window left out would still share the old storage.
    #[test]
    fn the_shell_gives_every_window_the_sandbox_storage() {
        let lib = include_str!("lib.rs");
        assert!(lib.contains("sandbox_store::for_env()"));
        assert!(lib.contains("w.create = false"), "config windows held back");
        assert!(lib.contains("from_config(app.handle(), cfg)"));
        assert!(lib.contains(".data_store_identifier(id)"));
        assert!(lib.contains(".build(context)"));
    }
}
