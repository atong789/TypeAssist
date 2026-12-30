//! Layer 5 — Tauri shell.
//!
//! Hosts the Svelte webview and the engine (Swift sidecar + walking-skeleton
//! loop). See `engine.rs`.

mod accept_check;
mod accept_taps;
mod allow_list;
mod attention;
mod backup;
mod data_manifest;
mod data_upgrade;
mod debug_logging;
mod drift_ledger;
#[cfg(target_os = "macos")]
mod cue_position;
mod engine;
mod login_item;
#[cfg(target_os = "macos")]
mod menu_focus;
#[cfg(test)]
mod privacy_lock;
#[allow(dead_code)] // `read_rows` is for analysis and tests
mod reach_store;
mod reach_shadow;
mod two_drift_fire;
mod pair_ledger;
mod your_words_lock;
mod consent_lock;
mod progress_glance;
mod finger_speed;
mod progress_story;
mod progress_view;
#[cfg(test)]
mod progress_rich_lock;
mod progress_reads;
mod teach;
mod resolution_diary;
mod rhythm_store;
mod sandbox_store;
mod stats_import;
#[cfg(test)]
mod timing_lock;

use allow_list::AllowList;
use engine::{EngineControl, EngineControlSender};
use tauri::{
    menu::{CheckMenuItem, IconMenuItem, IsMenuItem, Menu, MenuItem, PredefinedMenuItem},
    tray::TrayIconBuilder,
    ActivationPolicy, AppHandle, Emitter, Listener, Manager, Runtime, WindowEvent,
};
use tauri_plugin_positioner::{Position, WindowExt};

/// Tauri command: ask the engine to wipe the L4 LEXICON state (the
/// proposer AND the lex's learned set) — the "Reset LEXICON" button
/// on the debug panel. Distinct from a panel-side Clear (mirrors
/// only): this is the engine-side wipe a re-test of recency
/// reclamation needs. Returns an error string iff the engine task
/// has already exited (the control channel is closed) — the panel
/// surfaces it so a stuck reset doesn't fail silently.
#[tauri::command]
fn reset_lexicon(sender: tauri::State<EngineControlSender>) -> Result<(), String> {
    sender
        .send(EngineControl::ResetLexicon)
        .map_err(|e| format!("engine control channel closed: {e}"))
}

/// Tauri command: suppress or resume LEXICON credit. The panel
/// computes the combined pause state (manual toggle OR debug-window
/// focus) and posts it here. Engine echoes back via
/// `engine://learning-paused` so the indicator reflects the actual
/// engine flag.
///
/// Privacy invariant: this is a **single bit** the engine receives.
/// The host does NOT learn which app the user is typing into; the
/// panel decides locally from its own DOM focus state and posts
/// only the resulting boolean. Matches CLAUDE.md's "Do not track
/// which app was focused" principle — TypeAssist's own window
/// focus is a non-invasive native capability the OS provides any
/// app, and no other app's identity is consulted.
#[tauri::command]
fn set_learning_paused(
    paused: bool,
    sender: tauri::State<EngineControlSender>,
) -> Result<(), String> {
    sender
        .send(EngineControl::SetLearningPaused(paused))
        .map_err(|e| format!("engine control channel closed: {e}"))
}

/// Tauri command: set the spelling variant used for locale-aware suggestions
/// (UK English, v0.3.0). The webview resolves the OS locale to `"american"` /
/// `"british"` (`lib/locale.ts`) and calls this once at startup. Membership is
/// unaffected — both spellings are always valid; this only steers which variant
/// a suggested motor-slip fix is offered in. Unknown strings are ignored (engine
/// keeps its American default). No OS read here — the locale came from L5.
#[tauri::command]
fn set_spelling_variant(
    variant: String,
    sender: tauri::State<EngineControlSender>,
) -> Result<(), String> {
    let v = match variant.as_str() {
        "british" => correction_engine::SpellingVariant::British,
        "american" => correction_engine::SpellingVariant::American,
        other => return Err(format!("unknown spelling variant: {other}")),
    };
    sender
        .send(EngineControl::SetSpellingVariant(v))
        .map_err(|e| format!("engine control channel closed: {e}"))
}

/// Tauri command: hard-pause the engine. While true, Key/Backspace
/// events from the sidecar are dropped at the engine task boundary —
/// before model.ingest, before tokenization, before any emission.
/// The FEED freezes, the engine effectively sleeps. Used by the
/// "Pause input" toggle when the user is talking ABOUT the system
/// and wants the engine quiet (rather than just suppressing learning).
#[tauri::command]
fn set_input_paused(paused: bool, sender: tauri::State<EngineControlSender>) -> Result<(), String> {
    sender
        .send(EngineControl::SetInputPaused(paused))
        .map_err(|e| format!("engine control channel closed: {e}"))
}

/// Tauri command: ask the engine to soft-restart capture. Writes
/// the RestartTap OutboundCommand to the sidecar's stdin so it
/// tears down its current event tap and creates a fresh one.
/// Always available from the panel — when capture is the broken
/// thing, this is the recovery path that must stay live.
#[tauri::command]
fn restart_capture(sender: tauri::State<EngineControlSender>) -> Result<(), String> {
    sender
        .send(EngineControl::RestartCapture)
        .map_err(|e| format!("engine control channel closed: {e}"))
}

/// Guards the one-time lazy engine start on the **first-run** path. `false` until
/// the engine (Swift sidecar + watchdog) has been spawned. On a fresh install we
/// deliberately do NOT start capture at launch — the sidecar would fire an
/// Input-Monitoring prompt with zero context before onboarding could explain it.
/// Instead onboarding calls [`start_capture`] when the user reaches the
/// permission step, which spawns exactly once (flag flipped under the mutex so
/// concurrent 3s poll calls don't double-spawn). Existing users start in `setup`
/// with the flag already `true`.
struct EngineStarted(std::sync::Mutex<bool>);

/// Whether this launch is a first run (no learning data, no Accessibility grant).
/// The webview reads this on mount to decide whether to show onboarding — the
/// SAME predicate `setup` uses to decide whether to defer the engine, so the
/// "show onboarding" and "defer capture" decisions can never diverge.
#[tauri::command]
fn is_first_run() -> bool {
    engine::is_first_run()
}

/// A no-prompt, instant read of the Accessibility grant, so onboarding can show
/// "Allowed" the moment the switch is flipped instead of waiting for the next
/// capture probe (up to one poll cycle plus the helper's start-up).
#[tauri::command]
fn accessibility_now() -> bool {
    engine::accessibility_granted()
}

/// Lazily start capture on the first-run path (onboarding's permission step),
/// then re-probe. Spawns the engine exactly once; subsequent calls just forward
/// [`EngineControl::RestartCapture`] (the same re-arm the onboarding poll used to
/// send via `restart_capture`). Idempotent and race-safe under the mutex.
#[tauri::command]
fn start_capture(app: AppHandle) -> Result<(), String> {
    let started = app.state::<EngineStarted>();
    let mut guard = started
        .0
        .lock()
        .map_err(|_| "engine-start lock poisoned".to_string())?;
    if !*guard {
        // First reach of the permission step: bring the engine (sidecar +
        // watchdog) to life. The fresh spawn IS the start — no restart needed.
        let control_tx =
            engine::spawn(&app).map_err(|e| format!("failed to spawn engine: {e}"))?;
        app.manage(control_tx);
        *guard = true;
        tracing::info!("engine lazily started at onboarding permission step");
        return Ok(());
    }
    drop(guard);
    // Already running (a later poll, or an existing user replaying onboarding) —
    // re-probe so a just-granted permission flips capture live.
    app.try_state::<EngineControlSender>()
        .ok_or_else(|| "engine started but control sender missing".to_string())?
        .send(EngineControl::RestartCapture)
        .map_err(|e| format!("engine control channel closed: {e}"))
}

/// Tauri command: ask the engine to emit the current C5c motor
/// [`StabilityReport`] on `engine://motor-stability` — the weakest-keys
/// preview Practice mode builds its curriculum from, plus the kill-switch
/// coverage/slip-rate inputs. Read-only: the engine emits data, the
/// kill-switch decision is not made here (or anywhere yet). The response
/// arrives asynchronously on the event, not as this command's return.
#[tauri::command]
fn request_motor_stability(sender: tauri::State<EngineControlSender>) -> Result<(), String> {
    sender
        .send(EngineControl::RequestMotorStability)
        .map_err(|e| format!("engine control channel closed: {e}"))
}

/// Status-line label text. The dot beside it (the item's *icon*) carries the
/// state colour — a native `NSMenu` renders text in the menu's own colour, so a
/// coloured dot can only be an image, not a text glyph. Active = the calm
/// "is active"; stopped = the plain, unambiguous "has stopped" (the menu-bar
/// icon, not the wording, carries the alarm — see the design note).
fn status_text(state: engine::CaptureUiState) -> &'static str {
    use engine::CaptureUiState::*;
    match state {
        Active => "Jordan is active",
        // Never observed capturing yet — booting, or (first run) waiting on
        // onboarding to grant permission. Distinct from a stop: nothing broke.
        NotStarted => "Jordan hasn’t started yet",
        Stopped => "Jordan has stopped",
    }
}

const UI_BLUE: (u8, u8, u8) = (0x0a, 0x84, 0xff); // --focus-ring, the UI blue
const UI_GREY: (u8, u8, u8) = (0x8e, 0x8e, 0x93); // system secondary grey (light+dark)

/// The status-line dot, built in memory as the item's icon (rendered in colour,
/// NOT a template). Trimmed small — it sits beside the text, not as a bullet.
/// Active = a small filled blue dot; stopped = a small hollow grey ring (so the
/// state reads by shape too, and it's NEVER red — the no-deficit-framing rule).
fn status_dot(active: bool) -> tauri::image::Image<'static> {
    const N: u32 = 32;
    let c = N as f32 / 2.0;
    let r = N as f32 * 0.33; // about 8 pt in the menu gutter: larger than the attention dot
    let ring = 3.0; // hollow-ring stroke
    let (cr, cg, cb) = if active { UI_BLUE } else { UI_GREY };
    let mut rgba = vec![0u8; (N * N * 4) as usize];
    for y in 0..N {
        for x in 0..N {
            let dx = x as f32 + 0.5 - c;
            let dy = y as f32 + 0.5 - c;
            let d = (dx * dx + dy * dy).sqrt();
            let cov = if active {
                // Filled disc, 1px feather.
                (r - d + 0.5).clamp(0.0, 1.0)
            } else {
                // Hollow ring: within half a stroke of radius r.
                (1.0 - ((d - r).abs() - ring / 2.0)).clamp(0.0, 1.0)
            };
            let i = ((y * N + x) * 4) as usize;
            rgba[i] = cr;
            rgba[i + 1] = cg;
            rgba[i + 2] = cb;
            rgba[i + 3] = (cov * 255.0) as u8;
        }
    }
    tauri::image::Image::new_owned(rgba, N, N)
}

/// Fill coverage (0..1, 1px feather) for a point inside a triangle (a,b,c).
fn tri_cov(p: (f32, f32), a: (f32, f32), b: (f32, f32), c: (f32, f32)) -> f32 {
    let edge = |q: (f32, f32), r: (f32, f32)| (p.0 - q.0) * (r.1 - q.1) - (p.1 - q.1) * (r.0 - q.0);
    let (d1, d2, d3) = (edge(a, b), edge(b, c), edge(c, a));
    let has_neg = d1 < 0.0 || d2 < 0.0 || d3 < 0.0;
    let has_pos = d1 > 0.0 || d2 > 0.0 || d3 > 0.0;
    if has_neg && has_pos {
        0.0
    } else {
        1.0
    }
}

/// "Restart capture" leading icon: a circular arrow (refresh). Drawn in the UI
/// blue (a coloured menu-item icon, like the status dot) so the recovery action
/// stands out from the routine items. 32×32.
fn refresh_icon() -> tauri::image::Image<'static> {
    const N: i32 = 32;
    let c = N as f32 / 2.0;
    let r = 9.0;
    let stroke = 3.0;
    // Ring with a gap at the top; an arrowhead caps the gap's clockwise end so
    // it reads as a refresh, not a plain ring.
    let gap_center = -std::f32::consts::FRAC_PI_2; // straight up
    let half_gap = 0.6_f32; // radians (~34°)
    let end = gap_center + half_gap; // clockwise end of the arc (upper-right)
    let p_end = (c + r * end.cos(), c + r * end.sin());
    // Tangent (clockwise) + radial at the arc end → a small arrowhead triangle.
    let tan = (-end.sin(), end.cos());
    let nor = (end.cos(), end.sin());
    let tip = (p_end.0 + tan.0 * 5.0, p_end.1 + tan.1 * 5.0);
    let base = (p_end.0 - tan.0 * 2.0, p_end.1 - tan.1 * 2.0);
    let b1 = (base.0 + nor.0 * 4.0, base.1 + nor.1 * 4.0);
    let b2 = (base.0 - nor.0 * 4.0, base.1 - nor.1 * 4.0);
    let mut rgba = vec![0u8; (N * N * 4) as usize];
    for y in 0..N {
        for x in 0..N {
            let px = x as f32 + 0.5;
            let py = y as f32 + 0.5;
            let dx = px - c;
            let dy = py - c;
            let d = (dx * dx + dy * dy).sqrt();
            // Angular distance from the gap centre — skip the ring inside the gap.
            let ang = dy.atan2(dx);
            let mut da = (ang - gap_center).abs();
            if da > std::f32::consts::PI {
                da = std::f32::consts::TAU - da;
            }
            let ring_cov = if da > half_gap {
                (1.0 - ((d - r).abs() - stroke / 2.0)).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let cov = ring_cov.max(tri_cov((px, py), tip, b1, b2));
            let i = ((y * N + x) * 4) as usize;
            rgba[i] = UI_BLUE.0;
            rgba[i + 1] = UI_BLUE.1;
            rgba[i + 2] = UI_BLUE.2;
            rgba[i + 3] = (cov * 255.0) as u8;
        }
    }
    tauri::image::Image::new_owned(rgba, N as u32, N as u32)
}

/// "Reconnect…" leading icon: a padlock. Drawn in the UI blue (like the status
/// dot / refresh) so it stands out as the recovery action. 32×32.
fn lock_icon() -> tauri::image::Image<'static> {
    const N: i32 = 32;
    let n = N as f32;
    let cx = n / 2.0;
    // Body: rounded rect in the lower half.
    let (bw, bh) = (15.0_f32, 12.0_f32);
    let (bx, by) = (cx, 21.0); // body centre
    let corner = 2.5;
    // Shackle: top half of a ring above the body.
    let s_cy = 13.0;
    let s_r = 5.0;
    let s_stroke = 2.5;
    let body_sdf = |px: f32, py: f32| -> f32 {
        let qx = (px - bx).abs() - (bw / 2.0 - corner);
        let qy = (py - by).abs() - (bh / 2.0 - corner);
        let ax = qx.max(0.0);
        let ay = qy.max(0.0);
        (ax * ax + ay * ay).sqrt() + qx.max(qy).min(0.0) - corner
    };
    let mut rgba = vec![0u8; (N * N * 4) as usize];
    for y in 0..N {
        for x in 0..N {
            let px = x as f32 + 0.5;
            let py = y as f32 + 0.5;
            let body_cov = (-body_sdf(px, py) + 0.5).clamp(0.0, 1.0);
            // Shackle: ring stroke, upper semicircle only (py above its centre).
            let d = ((px - cx).powi(2) + (py - s_cy).powi(2)).sqrt();
            let shackle_cov = if py <= s_cy {
                (1.0 - ((d - s_r).abs() - s_stroke / 2.0)).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let cov = body_cov.max(shackle_cov);
            let i = ((y * N + x) * 4) as usize;
            rgba[i] = UI_BLUE.0;
            rgba[i + 1] = UI_BLUE.1;
            rgba[i + 2] = UI_BLUE.2;
            rgba[i + 3] = (cov * 255.0) as u8;
        }
    }
    tauri::image::Image::new_owned(rgba, N as u32, N as u32)
}

/// Menu-bar (Grammarly model): TypeAssist has no Dock icon and lives entirely
/// behind the tray. The main app window and the Practice panel are *shown* from
/// the tray, never the Dock. Build the tray icon + native menu in `setup`.
///
/// The menu is a native `NSMenu`, so it opens even while another app is
/// fullscreen — unlike the Practice webview panel, which is a normal window
/// (acceptable: "nobody practices typing during a fullscreen call").
fn build_tray<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<CheckMenuItem<R>> {
    // The locked design-doc v23 §03 "while-learning" menu, top to bottom:
    //   status · Warm-up · Progress · Open the App · Settings… · ─── · Quit
    // Status is a non-interactive header (disabled, so it never highlights or
    // fires); its text + dot are updated live by the debounced capture-UI
    // listener below. Active = a small filled blue dot; stopped = a small hollow
    // grey ring (see `status_dot`).
    // Default is NotStarted, NOT Active — the tray must never claim health it
    // hasn't observed (Principle #7). It stays NotStarted until the engine emits
    // its first Live-derived EVT_CAPTURE_UI; on a first run the engine is deferred
    // until onboarding, so this honest "hasn’t started yet" is what shows.
    let status = IconMenuItem::with_id(
        app,
        "status",
        status_text(engine::CaptureUiState::NotStarted),
        false,
        Some(status_dot(false)),
        None::<&str>,
    )?;
    let practice = MenuItem::with_id(app, "practice", "Warm-up", true, None::<&str>)?;
    // An icon item so it can carry the attention dot; plain until something in it
    // is new.
    let progress = IconMenuItem::with_id(app, "progress", "Progress", true, None, None::<&str>)?;
    app.manage(attention::MenuDots(vec![(attention::PROGRESS, progress.clone())]));
    app.manage(attention::OwnPictures(vec![
        status_text(engine::CaptureUiState::Active),
        status_text(engine::CaptureUiState::NotStarted),
        status_text(engine::CaptureUiState::Stopped),
        "Restart capture",
        "Reconnect…",
        attention::PROGRESS.name,
    ]));
    let open_main = MenuItem::with_id(app, "open_main", "Open the App", true, None::<&str>)?;
    let settings = MenuItem::with_id(app, "settings", "Settings…", true, None::<&str>)?;
    // Recovery actions — built now, but NOT in the menu while active. The
    // debounced capture-UI listener inserts exactly one of them directly under
    // the status when capture has stopped, chosen by the sidecar's permission
    // signal: "Restart capture" (re-arm/respawn in place — permission intact) or
    // "Reconnect…" (open the Reconnect panel — Accessibility was revoked). Each
    // carries a small leading icon so it stands out from the routine items.
    let restart_item = IconMenuItem::with_id(
        app,
        "restart_capture",
        "Restart capture",
        true,
        Some(refresh_icon()),
        None::<&str>,
    )?;
    let reconnect_item = IconMenuItem::with_id(
        app,
        "reconnect",
        "Reconnect…",
        true,
        Some(lock_icon()),
        None::<&str>,
    )?;
    // Corrections — the menu-bar master gate: a single, always-present item in
    // its own group above Quit. It's a CheckMenuItem, so the check on the right
    // IS the state (On = checked, Off = unchecked); tapping flips it. The initial
    // state is read off disk so it reflects the persisted gate; it then tracks
    // the engine's authoritative echo (see `setup`). Default is OFF — the engine
    // never turns it on itself, and there is no unlock/reveal gate.
    let corr_enabled = read_allow_list()
        .map(|al| al.correction_enabled)
        .unwrap_or(false);
    let corr_toggle = CheckMenuItem::with_id(
        app,
        "corr_toggle",
        "Corrections",
        true,
        corr_enabled,
        None::<&str>,
    )?;
    // Two dividers: Corrections sits in its own group, and Quit stays isolated at
    // the very bottom.
    let sep = PredefinedMenuItem::separator(app)?;
    let sep_quit = PredefinedMenuItem::separator(app)?;
    let quit = PredefinedMenuItem::quit(app, Some("Quit Jordan"))?;
    let menu = Menu::with_items(
        app,
        &[
            &status, &practice, &progress, &open_main, &settings, &sep, &corr_toggle, &sep_quit,
            &quit,
        ],
    )?;

    // The check item toggles itself on click; read its (already-flipped) state
    // and post it to the engine, which persists + echoes the authoritative
    // value back (keeping the check honest even if the post is dropped).
    let toggle_for_menu = corr_toggle.clone();
    TrayIconBuilder::with_id("main-tray")
        // Template image (macOS recolors it for the light/dark menu bar): the
        // plain hand glyph. TWO states only — this On icon and the capture-Off
        // icon (hand + slash, built in `engine::capture_off_icon`); the engine
        // swaps between them via `apply_tray_icon`. Signal is SHAPE, never
        // colour — see the a11y rule.
        .icon(tauri::include_image!("icons/tray-icon.png"))
        .icon_as_template(true)
        .menu(&menu)
        .on_menu_event(move |app, event| match event.id.as_ref() {
            // Quit is a PredefinedMenuItem and handled by the OS.
            "open_main" => show_main(app, "today"),
            "settings" => show_main(app, "settings"),
            "practice" => show_practice(app),
            "progress" => show_progress(app),
            // Capture-stopped recovery (permission intact): re-arm the tap /
            // respawn the sidecar in place — no System Settings round-trip.
            "restart_capture" => {
                if let Some(sender) = app.try_state::<EngineControlSender>() {
                    let _ = sender.send(EngineControl::RestartCapture);
                }
            }
            // Capture-stopped recovery (Accessibility revoked): open the
            // Reconnect panel, which deep-links to Settings and auto-resumes.
            "reconnect" => show_reconnect(app),
            "corr_toggle" => {
                let enabled = toggle_for_menu.is_checked().unwrap_or(false);
                if let Some(sender) = app.try_state::<EngineControlSender>() {
                    let _ = sender.send(EngineControl::SetCorrectionEnabled(enabled));
                }
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            // Let the positioner cache the tray-icon rect so the Practice panel
            // can anchor under the menu-bar icon (TrayBottomCenter).
            tauri_plugin_positioner::on_tray_event(tray.app_handle(), &event);
        })
        .build(app)?;

    // Wire the status line + recovery item to the engine's DEBOUNCED capture-UI
    // signal (engine://capture-ui, payload `{ active, permission_revoked }`).
    // Using the debounced event — not raw capture-health — keeps the menu from
    // strobing on a transient tap blip: it only flips to stopped once capture
    // has stayed down past the self-heal window. On each change we (1) set the
    // status text + dot, and (2) insert/remove the right recovery item directly
    // under the status (index 1). The routine items are never touched — they
    // stay usable while stopped.
    {
        let status_item = status.clone();
        let menu_ref = menu.clone();
        let restart = restart_item.clone();
        let reconnect = reconnect_item.clone();
        let handle = app.clone();
        app.listen(engine::EVT_CAPTURE_UI, move |event| {
            use engine::CaptureUiState;
            let v = serde_json::from_str::<serde_json::Value>(event.payload()).ok();
            let state = match v
                .as_ref()
                .and_then(|v| v.get("state").and_then(|s| s.as_str()))
            {
                Some("active") => CaptureUiState::Active,
                Some("stopped") => CaptureUiState::Stopped,
                // Unknown/absent → NotStarted: the honest default, never Active.
                _ => CaptureUiState::NotStarted,
            };
            let permission_revoked = v
                .as_ref()
                .and_then(|v| v.get("permission_revoked").and_then(|b| b.as_bool()))
                .unwrap_or(false);
            let _ = status_item.set_text(status_text(state));
            let _ = status_item.set_icon(Some(status_dot(matches!(state, CaptureUiState::Active))));
            // Reconcile the recovery item. remove() on an absent item is a
            // harmless Err, so clearing both first keeps this idempotent. The
            // recovery action belongs to a settled Stop only — NotStarted is a
            // boot/onboarding state, not something to "Restart" or "Reconnect".
            let _ = menu_ref.remove(&restart);
            let _ = menu_ref.remove(&reconnect);
            if matches!(state, CaptureUiState::Stopped) {
                let item: &dyn IsMenuItem<R> = if permission_revoked {
                    &reconnect
                } else {
                    &restart
                };
                let _ = menu_ref.insert(item, 1);
            }
            // After the pictures and entries have changed: a new one still sits
            // outside the menu's gutter.
            attention::tidy_menu(&handle);
        });
    }

    Ok(corr_toggle)
}

// ---- Main-window position memory --------------------------------------------
// The main window is fixed-size and non-resizable; it HIDES (not closes) on
// Cmd+W, so its position is already kept within a running session. These two
// helpers persist that position across full app restarts. Window chrome only —
// writes a tiny `{x,y}` file to the app config dir, never user/recovery data,
// never ~/.typeassist.

fn main_position_path<R: Runtime>(app: &AppHandle<R>) -> Option<std::path::PathBuf> {
    app.path()
        .app_config_dir()
        .ok()
        .map(|d| d.join("main-window-position.json"))
}

fn save_main_position<R: Runtime>(app: &AppHandle<R>, x: i32, y: i32) {
    if let Some(path) = main_position_path(app) {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(&path, format!("{{\"x\":{x},\"y\":{y}}}"));
    }
}

/// Restore the saved main-window position (if any). No-op on first run, so the
/// window falls back to the config's `center: true`.
fn restore_main_position<R: Runtime>(app: &AppHandle<R>) {
    let Some(path) = main_position_path(app) else {
        return;
    };
    let Ok(bytes) = std::fs::read(&path) else {
        return;
    };
    let Ok(v) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return;
    };
    if let (Some(x), Some(y)) = (
        v.get("x").and_then(serde_json::Value::as_i64),
        v.get("y").and_then(serde_json::Value::as_i64),
    ) {
        if let Some(w) = app.get_webview_window("main") {
            let _ = w.set_position(tauri::PhysicalPosition::new(x as i32, y as i32));
        }
    }
}

/// Show + focus the main window and route it. The main window starts hidden
/// (menu-bar-only); the route is delivered via `app://route`, which `App.svelte`
/// listens for. The webview stays loaded across hide/show, so its listener
/// persists — no race on re-open.
fn show_main<R: Runtime>(app: &AppHandle<R>, route: &str) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
        let _ = app.emit("app://route", route);
    }
}

/// Anchor the Practice panel under the tray icon, show + focus it. It hides on
/// blur (see `on_window_event`), so it behaves like a menu-bar dropdown.
///
/// Warm-up is a full-screen takeover, not a second window: hide the main window
/// first so the warm-up panel is the only thing on screen (no two windows
/// competing when launched from Today). When warm-up ends — finish, close, or
/// blur — it just hides and returns to the menu bar; nothing here reopens the
/// main window, so a launch from Today and a launch from the menu end the same
/// way. Hiding main *before* showing practice avoids any focus shuffle blurring
/// the practice window into the hide-on-blur path.
fn show_practice<R: Runtime>(app: &AppHandle<R>) {
    if let Some(main) = app.get_webview_window("main") {
        let _ = main.hide();
        // A native hide doesn't fire visibilitychange, so signal the webview to
        // drop keyboard focus — same as the CloseRequested path — or a stale
        // focus ring returns on the next open.
        let _ = app.emit("app://main-hidden", ());
    }
    if let Some(w) = app.get_webview_window("practice") {
        let _ = w.move_window(Position::TrayBottomCenter);
        let _ = w.show();
        let _ = w.set_focus();
        let _ = app.emit("practice://open", ());
        // C5e: a warm-up / Practice round is now on screen — its typed text is
        // app-generated, so tell the engine to keep it out of the word-freq
        // vocabulary tally (the motor map still observes). Cleared on blur-hide.
        if let Some(sender) = app.try_state::<EngineControlSender>() {
            let _ = sender.send(EngineControl::SetPromptedCaptureActive(true));
        }
    }
}

/// How long a quit, backup or read waits for the engine to write.
const FLUSH_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

/// Have the engine write everything unsaved now, and wait for it. Stores are
/// otherwise written on a timer, so anything that reads them back — or ends the
/// process — asks first. Returns whether the engine answered.
///
/// This blocks: call it only from the main thread at quit. Commands use
/// [`flush_for_command`].
fn flush_engine<R: Runtime>(app: &AppHandle<R>) -> bool {
    let Some(sender) = app.try_state::<EngineControlSender>() else {
        return false; // engine not started (first run)
    };
    request_flush(sender.inner(), FLUSH_TIMEOUT)
}

/// Send a flush and block until the engine answers or `timeout` passes.
pub(crate) fn request_flush(sender: &EngineControlSender, timeout: std::time::Duration) -> bool {
    let (done, answered) = std::sync::mpsc::channel();
    let flushed = sender.send(EngineControl::Flush { done }).is_ok()
        && answered.recv_timeout(timeout).is_ok();
    if !flushed {
        tracing::warn!("FLUSH_TIMEOUT — the engine did not answer; unsaved data may be lost");
    }
    flushed
}

/// [`flush_engine`] for an `async` command. The wait runs on a blocking thread:
/// on the main thread it stalls work the engine may be waiting for, and on a
/// runtime worker it can keep the engine from being scheduled at all.
async fn flush_for_command(sender: Option<EngineControlSender>) -> bool {
    let Some(sender) = sender else {
        return false; // engine not started (first run)
    };
    tauri::async_runtime::spawn_blocking(move || request_flush(&sender, FLUSH_TIMEOUT))
        .await
        .unwrap_or(false)
}

fn engine_sender<R: Runtime>(app: &AppHandle<R>) -> Option<EngineControlSender> {
    app.try_state::<EngineControlSender>().map(|s| s.inner().clone())
}

/// Anchor the Progress dashboard panel under the tray icon, show + focus it.
/// Same menu-bar-dropdown behaviour as Practice (hides on blur). The panel is
/// read-only; `progress://open` tells it to (re)load its data on each open.
fn show_progress<R: Runtime>(app: &AppHandle<R>) {
    if let Some(w) = app.get_webview_window("progress") {
        let _ = w.move_window(Position::TrayBottomCenter);
        let _ = w.show();
        let _ = w.set_focus();
        let _ = app.emit("progress://open", ());
    }
}

/// Tauri command: ask the engine to reconstruct a per-key slip-rate trend
/// from the weekly motor-map snapshots and emit it on `engine://practice-trend`.
/// Practice calls this at the snapshot with the keys the round leaned into; the
/// reply arrives asynchronously on the event. Read-only history scan.
#[tauri::command]
fn request_practice_trend(
    keys: Vec<char>,
    sender: tauri::State<EngineControlSender>,
) -> Result<(), String> {
    sender
        .send(EngineControl::RequestPracticeTrend { keys })
        .map_err(|e| format!("engine control channel closed: {e}"))
}

/// Tauri command: open the Practice panel from inside the app (e.g. Warm-up's
/// "Start practicing" hand-off). Same path the tray's "Practice mode" item
/// uses — anchors under the menu-bar icon, shows + focuses, hides on blur.
#[tauri::command]
fn open_practice(app: AppHandle) {
    show_practice(&app);
}

/// Tauri command: open the Progress dashboard panel from inside the app. Mirrors
/// `open_practice` — same tray-anchored, hide-on-blur presentation.
#[tauri::command]
fn open_progress(app: AppHandle) {
    show_progress(&app);
}

/// Tauri command: the menu-bar Impact glance's "See the full list in the app →"
/// link. Shows + focuses the main window and routes it to the Progress tab — the
/// integrated keyboard+corrections view, in its default all-corrections state (no
/// key selected). Reuses the existing `show_main` / `app://route` deep-link; the
/// caller hides the popover.
#[tauri::command]
fn open_main_progress(app: AppHandle, lens: Option<String>) {
    // The menu-bar view's Coordination / Precision rows land on their lens.
    let route = match lens.as_deref() {
        Some(l @ ("coordination" | "precision")) => format!("progress:{l}"),
        _ => "progress".to_string(),
    };
    show_main(&app, &route);
}

/// Tauri command: build the real backup bundle and write it to the user-chosen
/// path (from the native save dialog). Reads every learned/history store under
/// the data dir and writes ONE OS-portable, versioned `.typingbackup` file — all
/// disk I/O in Rust (the webview never touches the filesystem). Read-only on
/// `~/.typeassist`; the only write is the external backup file (atomic store
/// writes mean the read never sees a torn file, so this is safe from a command —
/// no engine round-trip needed). No network path — purely local (Principle #8).
#[tauri::command]
async fn create_backup(app: AppHandle, path: String) -> Result<(), String> {
    flush_for_command(engine_sender(&app)).await;
    let data_dir = typeassist_data_dir().ok_or("no data directory (HOME unset)".to_string())?;
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let bytes = backup::build_bundle(&data_dir, env!("CARGO_PKG_VERSION"), now_ms)?;
    correction_engine::persist::durable_write(std::path::Path::new(&path), &bytes)
        .map_err(|e| format!("could not write backup to {path}: {e}"))
}

/// Tauri command: merge another device's stats (a ledger or a backup file) into
/// this one. The engine does the work as sole writer; nothing is replaced. No
/// screen calls this yet — it is the seam for the later import UI.
#[tauri::command]
async fn import_stats(
    path: String,
    sender: tauri::State<'_, EngineControlSender>,
) -> Result<String, String> {
    let sender = sender.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (done, answered) = std::sync::mpsc::channel();
        sender
            .send(EngineControl::ImportStats { path, done })
            .map_err(|_| "the engine is not running".to_string())?;
        answered
            .recv_timeout(std::time::Duration::from_secs(20))
            .map_err(|_| "the engine did not answer".to_string())?
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Tauri command: the insights speaking today, which are new to this Mac, and
/// the one the dropdown shows. Read-only.
#[tauri::command]
async fn read_insights(app: AppHandle) -> Result<progress_reads::InsightsView, String> {
    flush_for_command(engine_sender(&app)).await;
    let dir = typeassist_data_dir().ok_or("no data directory (HOME unset)".to_string())?;
    Ok(progress_reads::read_insights(&dir, &engine::local_today()))
}

/// Tauri command: these insights have just been shown on screen. The engine
/// records those (only) and puts the menu-bar dot out.
#[tauri::command]
async fn mark_insights_seen(
    rules: Vec<correction_engine::insights::RuleId>,
    sender: tauri::State<'_, EngineControlSender>,
) -> Result<(), String> {
    let sender = sender.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (done, answered) = std::sync::mpsc::channel();
        sender
            .send(EngineControl::MarkInsightsSeen { rules, done })
            .map_err(|_| "the engine is not running".to_string())?;
        answered
            .recv_timeout(std::time::Duration::from_secs(5))
            .map_err(|_| "the engine did not answer".to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Tauri command: read + validate a backup file WITHOUT touching the live data —
/// the guarded restore dialog calls this so it can show what it's about to
/// overwrite (and refuse a bad / newer-schema file) before anything is replaced.
/// Read-only; the actual replace goes through the engine (the sole writer).
#[tauri::command]
fn restore_preview(path: String) -> Result<backup::RestoreSummary, String> {
    let bytes = std::fs::read(&path).map_err(|e| format!("could not read backup: {e}"))?;
    let bundle = backup::parse_bundle(&bytes)?;
    backup::validate_core(&bundle)?;
    Ok(backup::summarize(&bundle))
}

/// Tauri command: apply a (already-previewed) backup. Routed through the engine
/// task — the sole writer of `~/.typeassist` — which re-validates, atomically
/// replaces the learned + history stores, swaps its in-memory maps, and emits
/// `data://restored` with the outcome (the UI listens to close or show an error).
#[tauri::command]
fn apply_restore(
    path: String,
    sender: tauri::State<EngineControlSender>,
) -> Result<(), String> {
    sender
        .send(EngineControl::RestoreData { path })
        .map_err(|e| format!("engine control channel closed: {e}"))
}

/// Tauri command: "Delete everything" — erase all learned data + history +
/// diagnostics and reset corrections to off (a true first-launch-clean state).
/// Routed through the engine (the sole writer); it emits `data://deleted` and
/// the refreshed `corrections://state` when done.
#[tauri::command]
fn delete_all_data(app: AppHandle, sender: tauri::State<EngineControlSender>) -> Result<(), String> {
    // Window chrome lives outside the data dir; it goes too (both app ids).
    if let Some(path) = main_position_path(&app) {
        if let Some(support) = path.parent().and_then(|p| p.parent()) {
            let _ = std::fs::remove_file(support.join("app.typeassist/main-window-position.json"));
        }
        let _ = std::fs::remove_file(path);
    }
    sender
        .send(EngineControl::DeleteAllData)
        .map_err(|e| format!("engine control channel closed: {e}"))
}

/// Tauri command: what is stored on this Mac, from the one data manifest. Feeds
/// the Privacy page and the Delete everything warning.
#[tauri::command]
fn data_inventory() -> Vec<&'static data_manifest::Group> {
    data_manifest::listed(cfg!(debug_assertions))
}

/// Tauri command: the single debug-logging switch (off by default).
#[tauri::command]
fn set_debug_logging(enabled: bool, sender: tauri::State<EngineControlSender>) -> Result<(), String> {
    sender
        .send(EngineControl::SetDebugLogging { enabled })
        .map_err(|e| format!("engine control channel closed: {e}"))
}

#[tauri::command]
fn read_debug_logging() -> bool {
    engine::data_dir().is_some_and(|d| debug_logging::enabled(&d))
}

/// Tauri command: read-only 14-day resolution-diary summary (this week / prior
/// week, with the actual words). Never writes; `enabled:false` + zeros when off.
#[tauri::command]
fn read_resolution_diary() -> Result<resolution_diary::DiarySummary, String> {
    let dir = typeassist_data_dir().ok_or("no data directory (HOME unset)".to_string())?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    Ok(resolution_diary::read_summary(&dir, now))
}

/// Tauri command: opt in/out of the resolution diary. Routed through the engine
/// (sole writer); opting out deletes the log. Emits `resolution-diary://changed`.
#[tauri::command]
fn set_resolution_diary(
    enabled: bool,
    sender: tauri::State<EngineControlSender>,
) -> Result<(), String> {
    sender
        .send(EngineControl::SetResolutionDiary { enabled })
        .map_err(|e| format!("engine control channel closed: {e}"))
}

/// Tauri command: the learned set (`learned_lexicon.json`) — the words Jordan
/// treats as the user's own, for the "Your words" list. On-demand and read-only
/// (never the `word_freq` tally; never touches the file). Empty if none yet.
#[tauri::command]
fn read_learned_lexicon() -> Result<Vec<String>, String> {
    let dir = typeassist_data_dir().ok_or("no data directory (HOME unset)".to_string())?;
    Ok(progress_reads::learned_words(&dir))
}

/// Tauri command: all-time per-pattern bubble tallies (`shown`, `accepted`,
/// `self_matched`, `undone` + `typed`/`target`), most-ignored first, for the
/// "most offered, least taken" view. `state: "untracked"` means no number may be
/// inferred (never zeros). Read-only.
#[tauri::command]
async fn read_pattern_outcomes(app: AppHandle) -> Result<progress_reads::PatternOutcomesRead, String> {
    flush_for_command(engine_sender(&app)).await;
    let dir = typeassist_data_dir().ok_or("no data directory (HOME unset)".to_string())?;
    Ok(progress_reads::pattern_outcomes(&dir))
}

/// Tauri command: **Keep** — "this word is mine". Adds it to the learned lexicon as a
/// pinned known word (Jordan stops offering a fix for it). Settings calls it only for
/// Undo after an unpin. Jordan never writes to the macOS dictionary. Writes no diary
/// row. Engine-routed (sole writer); emits `lexicon://changed` (a `TeachReport`) +
/// `engine://learned-snapshot`.
#[tauri::command]
fn keep_word(word: String, app: AppHandle) -> Result<(), String> {
    let sender = app
        .try_state::<EngineControlSender>()
        .ok_or_else(|| "engine not started".to_string())?;
    sender
        .send(EngineControl::KeepWord { word })
        .map_err(|e| format!("engine control channel closed: {e}"))
}

/// Tauri command: **Remove** — undo a Keep / drop a learned word. Removes it from the
/// lexicon (tombstoned against silent re-learning) and un-teaches the macOS
/// spellchecker so the squiggle returns. Engine-routed; emits `lexicon://changed`.
#[tauri::command]
fn remove_word(word: String, app: AppHandle) -> Result<(), String> {
    let sender = app
        .try_state::<EngineControlSender>()
        .ok_or_else(|| "engine not started".to_string())?;
    sender
        .send(EngineControl::RemoveWord { word })
        .map_err(|e| format!("engine control channel closed: {e}"))
}

/// Tauri command: onboarding completed — record consent so the resolution diary
/// starts collecting (the ONLY non-Settings path that can turn it on). Routed
/// through the engine (sole writer). Uses `try_state` so a not-yet-started engine
/// returns an error (consent simply isn't recorded ⇒ stays off) instead of panicking.
#[tauri::command]
fn record_diary_consent(app: AppHandle) -> Result<(), String> {
    let sender = app
        .try_state::<EngineControlSender>()
        .ok_or_else(|| "engine not started — consent not recorded".to_string())?;
    sender
        .send(EngineControl::ConsentResolutionDiary)
        .map_err(|e| format!("engine control channel closed: {e}"))
}

/// Tauri command: merge another Mac's exported diary file (union by event id).
/// Engine-routed; emits `resolution-diary://changed` with the merge report.
#[tauri::command]
fn import_resolution_diary(
    path: String,
    sender: tauri::State<EngineControlSender>,
) -> Result<(), String> {
    sender
        .send(EngineControl::ImportResolutionDiary { path })
        .map_err(|e| format!("engine control channel closed: {e}"))
}

/// Tauri command: export the retained diary rows to a user-chosen file (read-only
/// on the data dir). Returns the number of rows written.
#[tauri::command]
fn export_resolution_diary(path: String) -> Result<usize, String> {
    let dir = typeassist_data_dir().ok_or("no data directory (HOME unset)".to_string())?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    resolution_diary::export_to(&dir, std::path::Path::new(&path), now)
}

/// Show + focus the Reconnect panel (its own webview window, label "reconnect").
/// Surfaced by the menu-bar "Reconnect…" recovery item when the sidecar reports
/// Accessibility was revoked. Centred (not tray-anchored), and — unlike the
/// other panels — it deliberately does NOT hide on blur: the user has to leave
/// it to flip the switch in System Settings, so it must survive that round-trip
/// and stay up until it auto-resumes. `reconnect://open` (re)starts its
/// permission poll; it dismisses itself once capture comes back (see
/// `ReconnectPanel.svelte`).
fn show_reconnect<R: Runtime>(app: &AppHandle<R>) {
    if let Some(w) = app.get_webview_window("reconnect") {
        // Re-arm always-on-top in case a previous open dropped it to reach the
        // Settings toggle (see `reconnect_open_accessibility`) — a fresh open
        // should surface above other apps.
        let _ = w.set_always_on_top(true);
        let _ = w.center();
        let _ = w.show();
        let _ = w.set_focus();
        let _ = app.emit("reconnect://open", ());
    }
}

/// Step the Reconnect panel out of the way so the user can reach a Settings
/// toggle. The reconnect window is `alwaysOnTop` (so it surfaces over other apps
/// when the menu opens it); left as-is it floats above System Settings and hides
/// the very switch the user came to flip. Dropping always-on-top lets the
/// subsequent `open` bring System Settings frontmost — the panel sits behind it.
/// The panel stays OPEN (it never hides on blur), so it survives the round-trip
/// and is ready to surface its "reconnected" confirmation via `reconnect_surface`.
fn step_reconnect_aside<R: Runtime>(app: &AppHandle<R>) {
    if let Some(w) = app.get_webview_window("reconnect") {
        let _ = w.set_always_on_top(false);
    }
}

/// Tauri command: from the Reconnect panel, open System Settings ▸ Accessibility
/// (one of the two grants capture needs) and step the panel aside.
#[tauri::command]
fn reconnect_open_accessibility(app: AppHandle) {
    step_reconnect_aside(&app);
    open_accessibility_settings();
}

/// Tauri command: from the Reconnect panel, open System Settings ▸ Input
/// Monitoring (the other grant capture needs) and step the panel aside. Re-granting
/// Accessibility alone does NOT restore capture — the keystroke tap needs this
/// one — so the panel offers a button for each pane.
#[tauri::command]
fn reconnect_open_input_monitoring(app: AppHandle) {
    step_reconnect_aside(&app);
    open_input_monitoring_settings();
}

/// Tauri command: bring the Reconnect panel back to the front to show its
/// "reconnected" confirmation. Capture returns while System Settings is
/// frontmost, so we re-activate our window over it and restore always-on-top
/// (dropped by `reconnect_open_accessibility`) so the confirmation is what the
/// user sees.
#[tauri::command]
fn reconnect_surface(app: AppHandle) {
    if let Some(w) = app.get_webview_window("reconnect") {
        let _ = w.set_always_on_top(true);
        let _ = w.show();
        let _ = w.set_focus();
    }
}

/// Deep-link a specific System Settings ▸ Privacy & Security pane by its
/// `x-apple.systempreferences:` anchor. Pure UI convenience — launches the OS
/// settings pane and reads/writes no user data.
fn open_privacy_pane(anchor: &str) {
    let _ = std::process::Command::new("open")
        .arg(format!(
            "x-apple.systempreferences:com.apple.preference.security?{anchor}"
        ))
        .spawn();
}

/// Tauri command: open System Settings ▸ Privacy & Security ▸ Accessibility, the
/// grant the AX API (secure-field focus, correction injection) needs. Used by
/// first-run onboarding.
#[tauri::command]
fn open_accessibility_settings() {
    open_privacy_pane("Privacy_Accessibility");
}

/// Tauri command: open System Settings ▸ Privacy & Security ▸ Input Monitoring,
/// the grant the keystroke-capture CGEventTap needs. SEPARATE from Accessibility
/// and revoked independently (e.g. by an app update), so the reconnect flow must
/// be able to point the user here too.
#[tauri::command]
fn open_input_monitoring_settings() {
    open_privacy_pane("Privacy_ListenEvent");
}

// ---- Open at Login (SMAppService) ------------------------------------------

/// Where the "ON default has been applied once" marker lives (beside the other
/// local state in `~/.typeassist`). `None` when HOME is unset.
fn login_item_marker() -> Option<std::path::PathBuf> {
    engine::data_dir().map(|d| d.join("login_item_default_applied"))
}

fn login_item_eligible() -> bool {
    login_item::eligible(
        login_item::running_from_app_bundle(),
        login_item::scratch_data_dir_in_use(),
    )
}

/// Tauri command: the Settings toggle's current state, read from macOS (never a
/// cached preference — the user can change it in System Settings).
#[tauri::command]
fn get_login_item() -> login_item::LoginItemState {
    login_item::read_state(&login_item::MacLoginItem, login_item_eligible())
}

/// Tauri command: turn Open at Login on or off. Returns the state macOS now
/// reports (which may be "needs approval").
#[tauri::command]
fn set_login_item(enabled: bool) -> Result<login_item::LoginItemState, String> {
    login_item::set_enabled(
        &login_item::MacLoginItem,
        login_item_marker().as_deref(),
        login_item_eligible(),
        enabled,
    )
}

/// Tauri command: open System Settings ▸ Login Items (for "needs approval").
#[tauri::command]
fn open_login_items_settings() {
    login_item::open_login_items_settings();
}

/// Tauri command: bring the main window back to the front. Used by onboarding
/// step 2 after the Accessibility grant — System Settings is frontmost at that
/// point, so we re-activate our own window (we never force-close System Settings).
#[tauri::command]
fn focus_main_window(app: AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.set_focus();
    }
}

/// Tauri command: flip the global correction master gate. The panel's master
/// switch posts this; the engine persists + echoes `corrections://state`, which
/// the panel and the tray check both render from. (The tray check has its own
/// one-click path in `build_tray`.)
#[tauri::command]
fn set_correction_enabled(
    enabled: bool,
    sender: tauri::State<EngineControlSender>,
) -> Result<(), String> {
    sender
        .send(EngineControl::SetCorrectionEnabled(enabled))
        .map_err(|e| format!("engine control channel closed: {e}"))
}

/// Tauri command: ask the engine to (re)emit the current allow-list on
/// `corrections://state`. The panel calls this on open.
#[tauri::command]
fn request_allow_list(sender: tauri::State<EngineControlSender>) -> Result<(), String> {
    sender
        .send(EngineControl::RequestAllowList)
        .map_err(|e| format!("engine control channel closed: {e}"))
}

/// Tauri command: read `~/.typeassist/allow_list.json` straight off disk for the
/// panel's first paint (so it shows the right state before the engine echo
/// arrives). Read-only; a missing file is the shipped-dark default (gate off, no
/// patterns), not an error. The engine remains the sole *writer*.
#[tauri::command]
fn read_allow_list() -> Result<AllowList, String> {
    let path = match typeassist_data_dir() {
        Some(dir) => dir.join("allow_list.json"),
        None => return Ok(AllowList::new()),
    };
    AllowList::load_from(&path).map_err(|e| format!("could not read allow_list.json: {e}"))
}

/// FIRE_TIMING helper — wall-clock UNIX-epoch ms, the SAME clock as the engine's
/// `now_ms()` and the webview's `Date.now()`, so every t0..t4 stamp is directly
/// comparable on this machine. Measurement only.
fn fire_timing_now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// FIRE_TIMING t4 — the bubble webview reports back the instant it received the
/// `corrections://suggested` event (t3_js) and the instant the card painted
/// (t4_paint, next animation frame). Logged here so the whole t0..t4 chain lands
/// in one dev log on one clock. Measurement only — does not affect firing.
#[tauri::command]
fn log_bubble_timing(t3_js: u64, t4_paint: u64) {
    tracing::info!(
        "FIRE_TIMING_UI t3_js={} t4_paint={} d_t3_t4_ms={}",
        t3_js,
        t4_paint,
        t4_paint.saturating_sub(t3_js),
    );
}

/// DEV-ONLY: force-show the correction bubble with dummy content (the Cmd+Shift+P
/// overlay's "Show bubble" button). Emits a synthetic `corrections://suggested`
/// so the cue window shows (Rust listener) AND the bubble renders (JS listener) —
/// isolating the UI/window path from the engine's fire decision. The button that
/// calls this is excluded from release builds.
#[tauri::command]
fn dev_show_bubble(app: AppHandle) {
    let _ = app.emit(
        engine::EVT_CORRECTION_SUGGESTED,
        serde_json::json!({ "typed": "waht", "target": "what", "highlight": [0, 1] }),
    );
}

/// The on-device data directory the read-only Progress commands resolve files
/// against. Mirrors the engine's `typeassist_dir`: `TYPEASSIST_DATA_DIR`
/// overrides (the dev-safety scratch valve), else `~/.typeassist`. `None` when
/// neither is set — the caller treats that as "no data yet".
fn typeassist_data_dir() -> Option<std::path::PathBuf> {
    if let Some(dir) = std::env::var_os("TYPEASSIST_DATA_DIR") {
        return Some(std::path::PathBuf::from(dir));
    }
    std::env::var_os("HOME").map(|home| std::path::PathBuf::from(home).join(".typeassist"))
}

/// One learned correction, flattened for the Progress → Impact ledger. `obs` is
/// the pattern's **decayed** weight (the same number the kill-switch gates on),
/// so a long-idle pattern reads as the lower weight the engine actually sees.
/// `class` is the coordination/precision tag, **derived on read** from the
/// `typed→target` pair (`"coord"` / `"precis"`), so nothing new is persisted to
/// the store. Non-motor pairs (apostrophe/casing/grammar fixes) are filtered out
/// of this ledger entirely, so `class` is always present in practice.
#[derive(serde::Serialize)]
struct ImpactPattern {
    typed: String,
    target: String,
    obs: f32,
    ready: bool,
    class: Option<&'static str>,
    /// Char indices in `target` of the letter(s) the correction changed, so the
    /// Impact view can softly mark them (`couod → could` ⇒ `[3]`, the `l`).
    /// Derived on read; never persisted. Empty when the fix only removed a key.
    highlight: Vec<usize>,
    /// The keyboard keys this correction involves, so the Progress map can filter
    /// the panel to a selected key (coordination: the transposed pair; precision:
    /// the wrong + intended key). Derived on read; never persisted.
    keys: Vec<char>,
}

/// Tauri command: read `~/.typeassist/word_patterns.json` straight off disk and
/// return the learned patterns for the Impact tab. This is the read that
/// **replaces** scraping `KILL_SWITCH_DUMP` from Console — fully read-only, no
/// engine round-trip (the file is the source of truth, flushed every ~2s). A
/// missing file (nothing learned yet) is not an error: it returns an empty list.
///
/// Decay is applied via the store's own `snapshots()` so "N obs" matches the
/// engine's view exactly; rows are sorted by weight desc (the brief's order).
#[tauri::command]
async fn read_word_patterns(app: AppHandle) -> Result<Vec<ImpactPattern>, String> {
    flush_for_command(engine_sender(&app)).await;
    let path = match typeassist_data_dir() {
        Some(dir) => dir.join("word_patterns.json"),
        None => return Err("no data directory (HOME unset)".into()),
    };
    if !path.exists() {
        return Ok(Vec::new());
    }
    let store = correction_engine::WordPatternStore::load_from(&path)
        .map_err(|e| format!("could not read word_patterns.json: {e}"))?;
    let lexicon = correction_engine::Lexicon::shared();
    // Load the motor map too, so the ledger's readiness reflects the same
    // Motor-Map-aware (affected-key) evidence bar the engine uses. Best-effort:
    // a missing/unreadable map → an empty map → no easing (the base bar), never
    // an error. Read-only.
    let motor_map = typeassist_data_dir()
        .map(|d| d.join("motor_map.json"))
        .filter(|p| p.exists())
        .and_then(|p| correction_engine::MotorMap::load_from(&p).ok())
        .unwrap_or_default();
    let mut out: Vec<ImpactPattern> = store
        .snapshots()
        .into_iter()
        .filter_map(|s| {
            use correction_engine::{MotorEdit, ObserveReason, PatternReadiness};
            // Reconciled with the risk-tiered, suggest-only classifier (the same
            // `classify` the engine uses). The ledger shows only **genuine motor
            // slips** — pairs that pass the structural gates (single-motor shape,
            // real-word target, multi-letter both ends). The "changed my mind"
            // word-swaps (`so → for`), single-letter cases (`s → is`, `f → of`),
            // non-word targets, and cross-token merge fragments (`have → havif`)
            // all fall into a structural `Observe` reason and are dropped here, so
            // they no longer masquerade as slips. (Still captured per Principle #7
            // where applicable — just not surfaced.)
            //
            // `ready` is the pattern's REAL readiness from the classifier
            // (`Suggest` clears its risk-tiered bar — low for a non-word source,
            // high for a real-word source), not a flat-12 cut.
            let ready =
                match correction_engine::classify(&s.typed, &s.target, &store, lexicon, &motor_map)
                {
                    PatternReadiness::Suggest { .. } => true,
                    // Genuine slip, just not yet actionable — show it as "observing".
                    PatternReadiness::Observe {
                        reason:
                            ObserveReason::InsufficientEvidence
                            | ObserveReason::Stale
                            | ObserveReason::BrakeTripped,
                    } => false,
                    // Not a motor slip at all (swap / single-letter / non-word target
                    // / merge / unseen) → drop from the ledger.
                    PatternReadiness::Observe { .. } => return None,
                };
            // Group tag from the strict motor shape, consistent with the filter
            // above (transposition = coordination; everything else = precision).
            // `single_motor_edit` is guaranteed `Some` for a surviving row.
            let class = match correction_engine::single_motor_edit(&s.typed, &s.target)? {
                MotorEdit::Transposition => "coord",
                MotorEdit::AdjacentSubstitution
                | MotorEdit::DroppedLetter
                | MotorEdit::ExtraLetter => "precis",
            };
            let highlight = correction_engine::corrected_target_indices(&s.typed, &s.target);
            let keys = correction_engine::involved_keys(&s.typed, &s.target);
            Some(ImpactPattern {
                typed: s.typed,
                target: s.target,
                obs: s.weight,
                ready,
                class: Some(class),
                highlight,
                keys,
            })
        })
        .collect();
    out.sort_by(|a, b| {
        b.obs
            .partial_cmp(&a.obs)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    Ok(out)
}

/// One calendar day's typing rollup, as the Statistics tab reads it. Mirrors
/// the engine's on-disk `DailyEntry`; `coord + precis == slips`.
#[derive(serde::Serialize, serde::Deserialize)]
struct ProgressDay {
    date: String,
    words: u64,
    slips: u64,
    coord: u64,
    precis: u64,
}

#[derive(serde::Deserialize)]
struct ProgressFile {
    #[allow(dead_code)]
    version: u32,
    days: Vec<ProgressDay>,
}

/// Tauri command: the numbers on the menu-bar Progress glance. Read-only.
#[tauri::command]
async fn read_progress_glance(app: AppHandle) -> Result<progress_glance::Glance, String> {
    flush_for_command(engine_sender(&app)).await;
    let dir = typeassist_data_dir().ok_or("no data directory (HOME unset)".to_string())?;
    progress_glance::read(&dir, &engine::local_today())
}

/// What the shell needs to choose between the two dropdown views: only whether
/// the calm card has been earned. No stage, no label.
#[derive(serde::Serialize)]
struct ProgressViewAnswer {
    calm_earned: bool,
}

/// Tauri command: has this person earned the calm card? Worked out afresh from
/// their own typing each time (`progress_view::earned`); nothing is stored. An
/// unreadable file is an error, logged by name, never a quiet "yes" or "no": the
/// shell shows the richer view on an error and never promotes anyone. Read-only.
#[tauri::command]
async fn read_progress_view(app: AppHandle) -> Result<ProgressViewAnswer, String> {
    flush_for_command(engine_sender(&app)).await;
    let dir = typeassist_data_dir().ok_or("no data directory (HOME unset)".to_string())?;
    match progress_view::read(&dir, &engine::local_today()) {
        Ok(calm_earned) => Ok(ProgressViewAnswer { calm_earned }),
        Err(e) => {
            tracing::warn!("PROGRESS_VIEW_UNREADABLE {e}");
            Err(e)
        }
    }
}

/// Tauri command: what the app's Progress screen shows beneath the keyboard (the
/// recovery trend and the last-28-days value view), each absent until its data
/// is meaningful. Read-only.
#[tauri::command]
async fn read_progress_story(app: AppHandle) -> Result<progress_story::Story, String> {
    flush_for_command(engine_sender(&app)).await;
    let dir = typeassist_data_dir().ok_or("no data directory (HOME unset)".to_string())?;
    progress_story::read(&dir, &engine::local_today())
}

/// Tauri command: the opt-in typing speed (last 7 days, words a minute while the
/// user is actively typing). `None` until there are enough keystrokes. The screen
/// calls this only while "Show my typing speed" is on, so with it off no
/// words-a-minute number is even worked out. Read-only.
#[tauri::command]
async fn read_typing_speed(app: AppHandle) -> Result<Option<finger_speed::Finger>, String> {
    flush_for_command(engine_sender(&app)).await;
    let dir = typeassist_data_dir().ok_or("no data directory (HOME unset)".to_string())?;
    finger_speed::read_finger(&dir, &engine::local_today())
}

/// Tauri command: "What Jordan saved you" — minutes of backspacing and retyping
/// the fixes Jordan made in the last 7 days would have cost at the user's own
/// typing rate. Always on (not behind the speed switch); `None` until its own
/// data is meaningful. Never carries a words-a-minute number. Read-only.
#[tauri::command]
async fn read_time_saved(app: AppHandle) -> Result<Option<finger_speed::Saved>, String> {
    flush_for_command(engine_sender(&app)).await;
    let dir = typeassist_data_dir().ok_or("no data directory (HOME unset)".to_string())?;
    finger_speed::read_saved(&dir, &engine::local_today(), engine::local_date)
}

/// Tauri command: read `~/.typeassist/progress_snapshots.json` straight off
/// disk for the Statistics tab — the accumulated daily history (oldest→newest),
/// each day's words/slips/coord/precis. The engine flushes today's row live
/// (~2s), so the most recent entry is "today" as soon as the user has typed.
/// Read-only; a missing file (no typing yet) returns an empty list, not an
/// error. The UI derives Words-today / Slip-rate from the last entry, the
/// 7-day bars from the last 7, and the trend lines from the whole history.
#[tauri::command]
fn read_progress_stats() -> Result<Vec<ProgressDay>, String> {
    let path = match typeassist_data_dir() {
        Some(dir) => dir.join("progress_snapshots.json"),
        None => return Err("no data directory (HOME unset)".into()),
    };
    if !path.exists() {
        return Ok(Vec::new());
    }
    let bytes = std::fs::read(&path).map_err(|e| format!("could not read progress file: {e}"))?;
    let parsed: ProgressFile = serde_json::from_slice(&bytes)
        .map_err(|e| format!("could not parse progress file: {e}"))?;
    Ok(parsed.days)
}

/// One letter key's two trouble scores for the Progress keyboard view — the
/// per-key expansion of the Statistics Coordination/Precision numbers. Both are
/// **raw decayed rates in `0..=1`**; the Svelte side scales colour intensity
/// *relative to the user's own worst key* (the brief), so no absolute scale is
/// baked in here.
///
/// - `precision` — "right key, clean hit" targeting. Like `coordination`, the
///   numerator is sourced from the learned word-pattern corrections gated by the
///   SAME `classify` filter the Impact ledger uses (adjacent-sub / dropped /
///   extra-letter slips), attributed to `involved_keys`, over the key's motor-map
///   `productions`. (Pre-2026-06-28 this read the motor map's raw per-key slip
///   rate, which could shade a key the corrections list had nothing to show for —
///   the two surfaces disagreed.)
/// - `coordination` — the share of this key's productions implicated in a
///   learned adjacent-transposition correction (letter-order slips). Sourced
///   from `word_patterns.json`, attributed to both swapped keys, and gated by
///   the SAME genuine-slip `classify` filter the Impact ledger uses (so the
///   keyboard and the corrections list agree — non-word-target junk swaps don't
///   shade a key here either).
/// - `productions` — decayed times the key was typed: the figure revealed on
///   tap, and the denominator behind both rates.
/// - `well_sampled` — `productions >= MIN_SAMPLES`. Below the bar the UI paints
///   the key neutral rather than inventing a (falsely good) score.
#[derive(serde::Serialize)]
struct KeyScore {
    key: String,
    precision: f32,
    coordination: f32,
    productions: f32,
    well_sampled: bool,
}

/// Tauri command: read `motor_map.json` (precision) and `word_patterns.json`
/// (coordination) straight off disk and return a per-key score for **every**
/// QWERTY letter `a..=z` — the data behind the Progress keyboard map. Fully
/// read-only; missing files (nothing learned yet) yield all-neutral keys, not an
/// error. Decay is whatever the engine last flushed (values are decayed to each
/// store's `last_now`, ~2s fresh) — a true "now" snapshot, no re-decay here.
///
/// Letters the motor map has never seen stay at zero / `well_sampled = false`,
/// so the board always renders a full keyboard with honest empty keys.
#[tauri::command]
async fn read_key_scores(app: AppHandle) -> Result<Vec<KeyScore>, String> {
    flush_for_command(engine_sender(&app)).await;
    use std::collections::BTreeMap;

    let dir = match typeassist_data_dir() {
        Some(d) => d,
        None => return Ok(Vec::new()),
    };

    // Seed all 26 letters neutral so the keyboard is always complete; the data
    // files only ever upgrade a key away from "no evidence".
    let mut keys: BTreeMap<char, KeyScore> = ('a'..='z')
        .map(|c| {
            (
                c,
                KeyScore {
                    key: c.to_string(),
                    precision: 0.0,
                    coordination: 0.0,
                    productions: 0.0,
                    well_sampled: false,
                },
            )
        })
        .collect();

    // Denominator + sampling, from the motor map: `productions` (how many times
    // the key was typed) and `well_sampled`. This is the ONE thing the motor map
    // supplies to this view — both lenses divide by `productions` so they read on
    // a "share of presses" scale, and a key under MIN_SAMPLES paints neutral.
    // Punctuation / digits the map tracks have no key on the board, so skipped.
    let motor_path = dir.join("motor_map.json");
    if motor_path.exists() {
        let map = correction_engine::MotorMap::load_from(&motor_path)
            .map_err(|e| format!("could not read motor_map.json: {e}"))?;
        for s in map.key_stats() {
            if let Some(entry) = keys.get_mut(&s.key) {
                entry.productions = s.total;
                entry.well_sampled = s.total >= correction_engine::MIN_SAMPLES;
            }
        }
    }

    // BOTH lenses' numerators come from the SAME source as the Impact corrections
    // ledger (`read_word_patterns`): the learned `word_patterns.json`, run through
    // the same risk-tiered `classify` gate, attributed to the same `involved_keys`
    // the ledger filters by. This is what keeps the keyboard and the corrections
    // list in lock-step: a key shades for a lens ⇔ there is a genuine correction
    // of that class touching it ⇔ clicking the key shows that correction (never an
    // empty panel).
    //
    // - GENUINE gate (2026-06-28): a pattern counts only if `classify` returns
    //   `Suggest` or a not-yet-actionable `Observe` (`InsufficientEvidence` /
    //   `Stale` / `BrakeTripped`) — never a structural `Observe` (word-swap /
    //   single-letter / NON-WORD TARGET / merge / unseen). Without it, junk like
    //   `transpiostion → transpoistion` (non-word target) lit up its keys here
    //   while the list correctly showed "none" — the two surfaces disagreed.
    // - CLASS via the strict motor shape (`single_motor_edit`), exactly as the
    //   ledger groups it: transposition → coordination; adjacent-sub / dropped /
    //   extra letter → precision.
    let pattern_path = dir.join("word_patterns.json");
    if pattern_path.exists() {
        use correction_engine::{MotorEdit, ObserveReason, PatternReadiness};
        let store = correction_engine::WordPatternStore::load_from(&pattern_path)
            .map_err(|e| format!("could not read word_patterns.json: {e}"))?;
        let lexicon = correction_engine::Lexicon::shared();
        // Best-effort motor map for the affected-key evidence bar (same easing
        // the ledger applies): missing/unreadable → empty map → base bar, never
        // an error. Read-only.
        let class_motor_map = {
            let p = dir.join("motor_map.json");
            if p.exists() {
                correction_engine::MotorMap::load_from(&p)
                    .ok()
                    .unwrap_or_default()
            } else {
                correction_engine::MotorMap::default()
            }
        };
        let mut coord_weight: BTreeMap<char, f32> = BTreeMap::new();
        let mut precis_weight: BTreeMap<char, f32> = BTreeMap::new();
        for p in store.snapshots() {
            // Same genuine-slip gate as `read_word_patterns`: keep `Suggest` and
            // the not-yet-actionable reasons; drop every structural `Observe`.
            let genuine = match correction_engine::classify(
                &p.typed,
                &p.target,
                &store,
                lexicon,
                &class_motor_map,
            ) {
                PatternReadiness::Suggest { .. } => true,
                PatternReadiness::Observe {
                    reason:
                        ObserveReason::InsufficientEvidence
                        | ObserveReason::Stale
                        | ObserveReason::BrakeTripped,
                } => true,
                PatternReadiness::Observe { .. } => false,
            };
            if !genuine {
                continue;
            }
            // Strict motor shape selects the lens bucket (guaranteed `Some` for a
            // surviving row, but skip defensively if not).
            let bucket = match correction_engine::single_motor_edit(&p.typed, &p.target) {
                Some(MotorEdit::Transposition) => &mut coord_weight,
                Some(
                    MotorEdit::AdjacentSubstitution
                    | MotorEdit::DroppedLetter
                    | MotorEdit::ExtraLetter,
                ) => &mut precis_weight,
                None => continue,
            };
            // Attribute to the SAME keys the ledger filters by, so shading and the
            // click-to-filter panel always agree.
            for k in correction_engine::involved_keys(&p.typed, &p.target) {
                *bucket.entry(k).or_insert(0.0) += p.weight;
            }
        }
        // A key's rate is its class weight over its productions; no productions →
        // stays 0 (can't be a rate), matching the "seen but clean" empty state.
        for (k, w) in coord_weight {
            if let Some(entry) = keys.get_mut(&k) {
                if entry.productions > 0.0 {
                    entry.coordination = (w / entry.productions).min(1.0);
                }
            }
        }
        for (k, w) in precis_weight {
            if let Some(entry) = keys.get_mut(&k) {
                if entry.productions > 0.0 {
                    entry.precision = (w / entry.productions).min(1.0);
                }
            }
        }
    }

    Ok(keys.into_values().collect())
}

pub fn run() {
    use tracing_subscriber::prelude::*;
    // Typed words and detailed lines print only while debug logging is on.
    tracing_subscriber::registry()
        .with(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .with(tracing_subscriber::fmt::layer().with_filter(
            tracing_subscriber::filter::dynamic_filter_fn(|meta, _| debug_logging::allows_now(meta)),
        ))
        .init();

    // A run on a scratch data folder (the sandbox valve) gets web storage of its
    // own, so a setting left on elsewhere can't carry into it. Normal runs: none.
    // (Tauri ignores a storage id written in the window config, so in that case
    // the config windows are held back and built in `setup` with the id.)
    let mut context = tauri::generate_context!();
    let sandbox_store = sandbox_store::for_env();
    let mut sandbox_windows = Vec::new();
    if let Some(id) = sandbox_store {
        tracing::info!("SANDBOX_STORE id={}", id.iter().map(|b| format!("{b:02x}")).collect::<String>());
        for w in context.config_mut().app.windows.iter_mut().filter(|w| w.create) {
            w.create = false;
            sandbox_windows.push(w.clone());
        }
    }
    tauri::Builder::default()
        .plugin(tauri_plugin_shell::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_positioner::init())
        .invoke_handler(tauri::generate_handler![
            reset_lexicon,
            set_learning_paused,
            set_spelling_variant,
            set_input_paused,
            restart_capture,
            start_capture,
            is_first_run,
            accessibility_now,
            request_motor_stability,
            request_practice_trend,
            open_practice,
            open_progress,
            open_main_progress,
            open_accessibility_settings,
            open_input_monitoring_settings,
            reconnect_open_accessibility,
            reconnect_open_input_monitoring,
            reconnect_surface,
            focus_main_window,
            get_login_item,
            set_login_item,
            open_login_items_settings,
            set_correction_enabled,
            request_allow_list,
            read_allow_list,
            dev_show_bubble,
            log_bubble_timing,
            read_word_patterns,
            read_progress_stats,
            read_progress_glance,
            read_progress_view,
            read_progress_story,
            read_typing_speed,
            read_time_saved,
            read_key_scores,
            create_backup,
            restore_preview,
            apply_restore,
            delete_all_data,
            data_inventory,
            set_debug_logging,
            read_debug_logging,
            read_resolution_diary,
            read_learned_lexicon,
            keep_word,
            remove_word,
            read_pattern_outcomes,
            set_resolution_diary,
            record_diary_consent,
            import_resolution_diary,
            export_resolution_diary,
            import_stats,
            read_insights,
            mark_insights_seen
        ])
        .on_window_event(|window, event| match event {
            // Menu-bar app: a window's close button / Cmd+W must NOT quit the
            // app or destroy the window — hide it so the tray can reopen it.
            WindowEvent::CloseRequested { api, .. } => {
                api.prevent_close();
                let _ = window.hide();
                // The main window only HIDES, never closes — so its webview's
                // last-focused element keeps its :focus, and WebKit restores it
                // on the next open (visibilitychange does NOT fire on a native
                // menu-bar hide, so the JS-side blur never runs). Signal the
                // webview explicitly so it can clear keyboard focus while
                // hidden; otherwise the stale element shows a second focus ring
                // on reopen. Emitted while the webview is still alive (hidden ≠
                // destroyed), so the listener runs before the next show.
                if window.label() == "main" {
                    let _ = window.app_handle().emit("app://main-hidden", ());
                }
            }
            // The Practice and Progress panels are dropdowns: clicking away
            // (losing focus) dismisses them. Practice keeps focus while typing,
            // so an active round never hides; Progress is read-only.
            WindowEvent::Focused(false)
                if window.label() == "practice" || window.label() == "progress" =>
            {
                let _ = window.hide();
                // C5e: the warm-up / Practice round is gone — resume feeding the
                // word-freq vocabulary tally from ambient (real) typing.
                if window.label() == "practice" {
                    if let Some(sender) = window.app_handle().try_state::<EngineControlSender>() {
                        let _ = sender.send(EngineControl::SetPromptedCaptureActive(false));
                    }
                }
            }
            // Menu-bar model (Grammarly): re-assert the accessory (no-Dock)
            // policy whenever the main window takes focus. LSUIElement + the
            // setup call should hold it, but a window becoming key can, on some
            // launch-timing paths, leave the app promoted to Regular with a Dock
            // tile — re-asserting here demotes it back. Cheap no-op when already
            // accessory. See also the RunEvent::Ready re-assert below.
            #[cfg(target_os = "macos")]
            WindowEvent::Focused(true) if window.label() == "main" => {
                let _ = window
                    .app_handle()
                    .set_activation_policy(ActivationPolicy::Accessory);
            }
            // Remember where the user puts the main window, across restarts.
            WindowEvent::Moved(pos) if window.label() == "main" => {
                save_main_position(window.app_handle(), pos.x, pos.y);
            }
            _ => {}
        })
        .setup(move |app| {
            if let Some(id) = sandbox_store {
                for cfg in &sandbox_windows {
                    tauri::WebviewWindowBuilder::from_config(app.handle(), cfg)?
                        .data_store_identifier(id)
                        .build()?;
                }
            }
            // No Dock icon — TypeAssist is a quiet menu-bar companion. Must run
            // before any window would otherwise activate the app in the Dock.
            #[cfg(target_os = "macos")]
            let _ = app.set_activation_policy(ActivationPolicy::Accessory);

            // Put the (hidden) main window back where the user last left it.
            restore_main_position(app.handle());

            app.manage(attention::Attention::default());
            let corr_toggle = build_tray(app.handle())?;

            // Make the native tray menu's first keyboard focus land on the
            // topmost ACTIONABLE item (skipping the disabled status header),
            // in every state — not AppKit's stale default. See `menu_focus`.
            #[cfg(target_os = "macos")]
            menu_focus::install();

            // Keep the menu-bar master-gate check in sync with the engine's
            // authoritative state: the engine echoes the whole allow-list on
            // `corrections://state` after any mutation (panel toggle, tray
            // click, or an Escape teach-stop). The tray check follows that, so
            // it's correct even when the gate is flipped from the panel.
            {
                let toggle = corr_toggle.clone();
                app.handle()
                    .listen(engine::EVT_CORRECTION_STATE, move |event| {
                        if let Ok(al) = serde_json::from_str::<AllowList>(event.payload()) {
                            let _ = toggle.set_checked(al.correction_enabled);
                        }
                    });
            }

            // M3 correction bubble — the suggest/accept/undo HUD. Rust owns
            // show + position (TF-07: top-left of the active screen, see
            // `position_cue_top_left`) and the window is `focus: false`, so it
            // never steals the caret from the app the user is typing in. We show
            // on BOTH a new suggestion and an apply/undo; the bubble webview owns
            // its own HIDE (it knows the stage-dependent lifetimes — ~5s suggest,
            // 6s accepted-undo, brief familiar), so there's no Rust timer racing
            // the UI's fade.
            {
                let handle = app.handle().clone();
                let show_cue = move |h: &tauri::AppHandle| {
                    // TF-07: place + show on the TOP-LEFT of the active screen.
                    // The placement touches AppKit (NSScreen / the window's
                    // NSWindow), which must run on the main thread; the
                    // correction-event listener can fire off it, so hop onto the
                    // main loop. `run_on_main_thread` queues even when already on
                    // main, so the bubble surfaces a beat later — fine for a HUD.
                    let h2 = h.clone();
                    let _ = h.run_on_main_thread(move || {
                        cue_position::show_cue_top_left(&h2);
                    });
                };
                let h_sug = handle.clone();
                let show_sug = show_cue.clone();
                app.handle()
                    .listen(engine::EVT_CORRECTION_SUGGESTED, move |_| {
                        // FIRE_TIMING t3 — the Tauri main process received the
                        // suggestion event and is about to show the cue window.
                        // (The webview's JS listener fires separately; t3_js/t4
                        // come from log_bubble_timing.) Measurement only.
                        tracing::info!("FIRE_TIMING t3_rust={}", fire_timing_now_ms());
                        show_sug(&h_sug);
                    });
                let h_app = handle.clone();
                let show_app = show_cue.clone();
                app.handle()
                    .listen(engine::EVT_CORRECTION_APPLIED, move |_| show_app(&h_app));
                // A refused accept is shown too ("Couldn't place that fix"), even if the
                // bubble had already hidden by the time the helper answered.
                let h_ref = handle.clone();
                app.handle()
                    .listen(engine::EVT_CORRECTION_REFUSED, move |_| show_cue(&h_ref));
            }

            // First-run gate: on a fresh install (no learning data, no
            // Accessibility grant) do NOT start capture at launch — the sidecar
            // would fire a context-free Input-Monitoring prompt before onboarding
            // could explain it. Onboarding calls `start_capture` at its permission
            // step instead. Existing users start immediately, exactly as before.
            // Because the engine (and thus its watchdog) never starts here on a
            // first run, nothing can auto-respawn the sidecar during onboarding.
            let first_run = engine::is_first_run();
            app.manage(EngineStarted(std::sync::Mutex::new(!first_run)));
            if first_run {
                tracing::info!("first run — deferring capture until onboarding grants permission");
            } else {
                match engine::spawn(&app.handle()) {
                    Ok(control_tx) => {
                        // Hand the control sender to Tauri's managed
                        // state so #[tauri::command] handlers can fetch
                        // it via `tauri::State`. The receiver is owned
                        // by the engine task.
                        app.manage(control_tx);
                    }
                    Err(e) => {
                        tracing::error!("failed to spawn engine: {e}");
                    }
                }
            }
            // Open at Login: register ONCE on the first launch of a build that has
            // this feature (existing users included). After that the Settings
            // toggle / System Settings is the source of truth. A dev/sandbox run
            // is ineligible and touches nothing.
            let outcome = login_item::apply_default(
                &login_item::MacLoginItem,
                login_item_marker().as_deref(),
                login_item_eligible(),
            );
            tracing::info!("LOGIN_ITEM default outcome={outcome:?}");
            // A first launch has no menu-bar habit to lean on and every window
            // starts hidden, so a new user would see nothing but a small icon.
            // Open the app once, on the welcome screen. Only on a first run:
            // every later launch stays quiet in the menu bar, as before.
            if first_run {
                // Show only; no route event, so onboarding keeps its own focus.
                match app.get_webview_window("main") {
                    Some(w) => {
                        let shown = w.show().is_ok();
                        let focused = w.set_focus().is_ok();
                        tracing::info!("FIRST_RUN_WINDOW shown={shown} focused={focused}");
                    }
                    None => tracing::warn!("FIRST_RUN_WINDOW main window not found"),
                }
            }
            Ok(())
        })
        .build(context)
        .expect("error while building tauri application")
        .run(|app_handle, event| {
            // Re-assert the accessory (no-Dock) policy once Tauri has finished
            // launching. `set_activation_policy(Accessory)` in `setup` runs
            // BEFORE Tauri's own post-setup app activation; on the deferred
            // first-run path, setup returns early (no sidecar spawn to block on),
            // so that activation can win the race and promote the app to Regular —
            // a Dock icon + launch bounce even though LSUIElement is set. Doing it
            // again on Ready lands AFTER the activation, so the app settles as
            // accessory in every path. No-op when already accessory.
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Ready = event {
                let _ = app_handle.set_activation_policy(ActivationPolicy::Accessory);
            }
            // Quit (menu, Cmd+Q, logout): write what the timer hasn't yet.
            if let tauri::RunEvent::Exit = event {
                let flushed = flush_engine(app_handle);
                tracing::info!("FLUSH_ON_QUIT ok={flushed}");
            }
        });
}
