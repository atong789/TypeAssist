//! Engine host — spawns the Swift sidecar (L1) and runs the L4 capture →
//! tokenize → score → decide loop in-process. **Observe-only**: the engine
//! computes a real decision per sealed Word token but does not inject
//! anything (injection is Component 3c-3).
//!
//! L2 (`BehaviouralModel`) observes every keystroke; its `timing` aggregator
//! is the only one with real logic for now, the rest are safe no-ops. The
//! correction *decision* now runs the real L4 pipeline (lexicon → candidates
//! → score → decide). The tokenizer is the **single source of word-boundary
//! truth** — there is no parallel skeleton word-buffer.
//!
//! Two measurements per keystroke, so the debug view can attribute time:
//!   - `ingest_latency_ms`   — just the L2 dispatch (on the keystroke event)
//!   - `decide_time_ms`      — scoring + decision cost on a sealed token
//!
//! Events emitted to the debug panel:
//!   `engine://keystroke`           — every key (or backspace) + dwell + ingest cost
//!   `engine://decision`            — per sealed Word token, with would-correct / leave-alone outcome
//!   `engine://model-snapshot`      — L2 state after each ingested event
//!   `engine://slip`                — one event per confirmed slip (L3 learning loop)
//!   `engine://token`               — one event per sealed L4 token (Observing brief Component 1)
//!   `engine://line-reset`          — fired when the tokenizer line resets (newline / backspace rebuild / special key)
//!   `engine://anchor-snapshot`     — full `AnchorsSnapshot` after every anchor change (Observing brief Component 2)
//!   `engine://lexicon`             — per Word token: known? + frequency (Component 3a)
//!   `engine://candidates`          — per UNKNOWN Word token: scored edit-1 candidates + tier (Components 3b + 3c-1)
//!   `engine://log-record`          — per appended decision-ledger record (Component 4)
//!   `engine://log-record-updated`  — outcome transition for a ledger record (Component 5a). Revisable —
//!                                    the same record id may receive several updates as the user revisits the span.
//!   `engine://lexicon-proposal`    — per word, the C5b lexicon-learning proposal (lane, motor verdict,
//!                                    tier, occasions). Observe-only — does not write is_known yet.

use crate::accept_check::{
    segment_lengths, surface_after, undo_available, AcceptLedger, INJECT_RESULT_TIMEOUT_MS,
};
use behavioural_model::events::InjectStatus;
use std::time::Instant;

use std::time::{SystemTime, UNIX_EPOCH};

use std::path::{Path, PathBuf};

use crate::drift_ledger::DriftLedger;
use crate::resolution_diary::{DiaryOutcome, ResolutionDiary};
use crate::teach;
use behavioural_model::rhythm::Rhythm;
use behavioural_model::{BehaviouralModel, InputEvent, OutboundCommand};

use crate::accept_taps::{self, Close, TapLedger, Verdict, TAPS_FILE};
use crate::rhythm_store::{self, RHYTHM_FILE};
use crate::attention::{self, Board};
use correction_engine::insights;
use correction_engine::insights_seen::{self, SeenFile};
use correction_engine::stats_ledger::{self, DayTotals, StatsLedger};
use correction_engine::{
    classify_slip, decide, has_motor_evidence, is_blocked_word, measure_token_motor, normalize_word,
    ranked_known_candidates, score_candidates, should_log, target_is_recordable, AnchorState, AnchorTracker,
    Confidence, ConfidenceTier, DecisionLedger, DecisionOutcome, GuessLedger, Lexicon,
    LexiconProposer, MotorLedger, MotorMap, ObserveReport, Outcome, OutcomeEvent, OutcomeResolver,
    PatternReadiness, ScoredCandidate, SlipClass, SpellingVariant, StabilityReport, Token,
    TokenKind, Tokenizer, WordFreq, WordPatternStore, ACTIVE_TIER, CANDIDATES_VERSION,
    DECISION_VERSION, LEXICON_VERSION,
    MAX_PATTERN_EDIT_DISTANCE, MAX_PATTERN_LENGTH_DIFF, SCORE_VERSION,
};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Runtime};
use tauri_plugin_shell::process::CommandEvent;
use tauri_plugin_shell::ShellExt;
use volatility_map::VolatilityMap;

pub const EVT_KEYSTROKE: &str = "engine://keystroke";
pub const EVT_DECISION: &str = "engine://decision";
pub const EVT_MODEL_SNAPSHOT: &str = "engine://model-snapshot";

/// Per-key model snapshots feed the debug view, which is for test builds.
const SEND_MODEL_SNAPSHOTS: bool = cfg!(debug_assertions);
/// Fired once per confirmed slip detected by L2's `SlipDetector` during
/// ingest. The debug panel marks these in the feed.
pub const EVT_SLIP: &str = "engine://slip";
/// Fired when the streaming tokenizer seals a token on the current line.
/// Payload is a [`Token`]. The debug panel's TOKENS section listens.
pub const EVT_TOKEN: &str = "engine://token";
/// Fired when the tokenizer resets to a new line — newline pressed, or the
/// caller rebuilt after a backspace. Payload is empty.
pub const EVT_LINE_RESET: &str = "engine://line-reset";
/// Fired after every change to L4's anchor tracker (register / edit-delta /
/// clear). Payload is an `AnchorsSnapshot`. Debug-view ANCHORS section
/// listens — it doesn't try to derive anchor state from individual edits.
pub const EVT_ANCHOR_SNAPSHOT: &str = "engine://anchor-snapshot";
/// Fired once per sealed correctable token (Word kind) with the L4 lexicon
/// lookup result. Read-only — Component 3a is a word source only; scoring
/// and correction come later. The debug-view LEXICON section listens.
pub const EVT_LEXICON: &str = "engine://lexicon";
/// Fired once per sealed UNKNOWN Word token with the top-N ranked known
/// edit-1 neighbours (Component 3b). Read-only — no score, no tier, no
/// correction. Known words don't emit this event (they're protected).
/// Empty `candidates` is a legitimate outcome and IS emitted, so the panel
/// can render "(no known candidates within edit-1)". The debug-view
/// CANDIDATES section listens.
pub const EVT_CANDIDATES: &str = "engine://candidates";
/// Fired once per appended decision-ledger record (Component 4). Payload
/// is the full `LogRecord` with `outcome = Pending`. The debug-view LOG
/// section listens and renders newest-at-bottom; the ledger itself is
/// in-memory and bounded — the panel keeps its own view, the engine is
/// the source of truth.
pub const EVT_LOG_RECORD: &str = "engine://log-record";
/// Fired by the Component 5a [`OutcomeResolver`] each time a record's
/// outcome transitions (Pending → Kept, Kept → CorrectedToOther, …).
/// Payload is the full updated `LogRecord`. **Revisable**: the same
/// record id may receive multiple updates as the user revisits the
/// span, and the panel must update in place (look up by `id`).
pub const EVT_LOG_RECORD_UPDATED: &str = "engine://log-record-updated";
/// Fired by the Component 5b [`LexiconProposer`] each time a word's
/// proposal state changes — a Kept resolution credits a contribution,
/// a revisable transition retracts one, etc. Payload shape:
/// `{ word: String, proposal: LexiconProposal | null }` — `null` means
/// the proposal was retracted (its only contributing record rolled
/// back). The LEXICON panel keys its table by `word` and applies the
/// update in place.
pub const EVT_LEXICON_PROPOSAL: &str = "engine://lexicon-proposal";
/// Fired after every fresh Word/Acronym seal: the proposer's casing
/// baseline (recency-weighted all-caps share + rescue-active flag).
/// The LEXICON panel renders this in its header so the user can see
/// whether the all-caps brand-name rescue is currently active. The
/// signal is global, not per-word.
pub const EVT_CASING_BASELINE: &str = "engine://casing-baseline";
/// **Component 5b Phase 2.** Fired whenever the runtime-learned
/// lexicon changes — a confirmed proposal entered `is_known`, or a
/// previously-confirmed word demoted out. Payload is the full
/// learned-words snapshot. **ZERO INJECTION:** the engine's
/// correction decisions read this through `Lexicon::is_known`, so
/// would-correct counts can rise (Krutrim becomes a correction
/// target), but no injection runs — this phase is the validation
/// gate.
pub const EVT_LEARNED_SNAPSHOT: &str = "engine://learned-snapshot";
/// Fired once when the engine processes a "Reset LEXICON" control
/// command. Tells the panel to wipe its mirror of `lexiconProposals`
/// (which is keyed by word and only ever updated in-place by per-word
/// proposal events — no implicit "clear all" signal otherwise).
/// Accompanied by a fresh empty `engine://learned-snapshot`. Payload
/// is empty.
pub const EVT_LEXICON_RESET: &str = "engine://lexicon-reset";
/// Fired whenever the proposer's meta-context pause flag changes. The
/// payload echoes the new state so the panel indicator reflects the
/// engine's actual flag (not just the panel's optimistic state).
/// Payload: `{ paused: bool }`. See [`EngineControl::SetLearningPaused`].
pub const EVT_LEARNING_PAUSED: &str = "engine://learning-paused";
/// Fired whenever the engine's HARD-pause flag changes. Hard pause
/// drops Key/Backspace events at the engine task boundary — before
/// model.ingest, before tokenization, before any emission. The FEED
/// freezes, the engine effectively sleeps. Distinct from learning
/// pause (which still observes). Payload: `{ paused: bool }`.
/// See [`EngineControl::SetInputPaused`].
pub const EVT_INPUT_PAUSED: &str = "engine://input-paused";
/// **C5c Layer A.** Per-finger motor baseline snapshot, emitted on
/// every keystroke. Payload is `MotorBaselineSnapshot` — 10 rows in
/// anatomical order, each with reliability + n_eff + dwell/IKI
/// means. The panel renders a stable per-finger table; rows with
/// n_eff == 0 render as dashes. Observe-only; no consumer reads
/// this for correction yet.
pub const EVT_MOTOR_BASELINE: &str = "engine://motor-baseline";
/// **C5c Layer A.** Per-keystroke anomaly probe, emitted before the
/// keystroke is ingested (so the anomaly reflects what the baseline
/// thought BEFORE this keystroke updated it). Payload includes the
/// key, its (hand, finger), and the full `KeystrokeAnomaly` with
/// dwell + IKI + co-activation dimensions. Skipped for non-typing
/// keys (`finger_for` returned `None`) — no anomaly to compute.
pub const EVT_MOTOR_KEYSTROKE: &str = "engine://motor-keystroke";
/// **C5c motor map.** The [`StabilityReport`] read-model — kill-switch
/// inputs (sample coverage, overall slip rate) plus the weakest-keys preview
/// Practice mode consumes. Emitted periodically by the watchdog and on
/// demand via [`EngineControl::RequestMotorStability`]. Exposes the data;
/// the kill-switch itself is not built.
pub const EVT_MOTOR_STABILITY: &str = "engine://motor-stability";
/// **Practice trend.** Per-key slip-rate series reconstructed from the daily
/// motor-map snapshots (`~/.typeassist/snapshots/*.json`) — the data behind the
/// Practice snapshot's "where these keys are heading". Emitted on demand via
/// [`EngineControl::RequestPracticeTrend`]. Daily granularity, and each key
/// carries only the days it had enough samples to be trustworthy, so
/// a key with <2 points simply renders no trend (graceful, never invented).
pub const EVT_PRACTICE_TREND: &str = "engine://practice-trend";
/// **C5 capture-health.** Engine-derived view of the sidecar's
/// capture state. Emitted whenever the state transitions — NOT on
/// every heartbeat. Panel renders a header pill so silent capture
/// death is visible mid-session (the long-session bug); a future
/// menu-bar surface will subscribe to the same event without a panel
/// rewrite. Payload is [`CaptureHealthEvent`].
pub const EVT_CAPTURE_HEALTH: &str = "engine://capture-health";
/// **Per-grant permission status for the permission rows.** Forwards the
/// sidecar's [`InputEvent::PermissionStatus`] verbatim — the two independent
/// macOS grants capture needs (Accessibility + Input Monitoring), each a
/// read-only no-prompt probe. Emitted on EVERY receipt (not transition-gated
/// like capture-health), so a freshly-opened onboarding or Reconnect window
/// converges to current truth within a poll cycle. Crucially this surfaces a
/// PARTIAL grant — which `EVT_CAPTURE_HEALTH`'s `live` can never show, because
/// the sidecar exits before its first heartbeat if either grant is missing —
/// so the UI can tick each permission row independently. `live` (both grants +
/// tap armed) stays the gate for "capture is actually running". Payload is
/// [`PermissionStatusEvent`].
pub const EVT_PERMISSION_STATUS: &str = "engine://permission-status";
/// **Debounced capture-active signal for the menu-bar UI.** `EVT_CAPTURE_HEALTH`
/// flips on every raw transition (a 2s tap-timeout blip flicks it to Unhealthy
/// and straight back), which would make the tray icon and status line strobe.
/// This event is the *settled* view: `active` only goes false once capture has
/// stayed non-`Live` continuously past the self-heal window (the sidecar
/// re-arms a disabled tap in ~2s; the watchdog auto-respawns a dead sidecar at
/// 15s) — see [`NOT_ACTIVE_DEBOUNCE_MS`]. Recovery to `Live` flips `active` back
/// true immediately (good news isn't debounced). `permission_revoked` tells the
/// menu which recovery action to surface: false → "Restart capture" (re-arm in
/// place), true → "Reconnect…" (the sidecar reported Accessibility missing, so
/// only re-granting recovers). Payload is [`CaptureUiEvent`].
pub const EVT_CAPTURE_UI: &str = "engine://capture-ui";
/// **M3 correction Step 1.** The current correction allow-list + master gate,
/// emitted whenever the engine mutates it (toggle from the panel/tray, or an
/// Escape teach-stop) and on an explicit `RequestAllowList`. The allow-list
/// panel and the tray master toggle render from this so the UI always reflects
/// the engine's authoritative state. Payload is [`crate::allow_list::AllowList`].
pub const EVT_CORRECTION_STATE: &str = "corrections://state";
/// **M3 correction bubble.** A confident correction is being SUGGESTED for the
/// just-sealed word — the bubble HUD shows it; *nothing changes on screen*. The
/// fix is applied only if the user taps Shift (accept). Payload is
/// [`CorrectionSuggestedEvent`]. (Principle #9: never a silent auto-apply.)
pub const EVT_CORRECTION_SUGGESTED: &str = "corrections://suggested";
/// **M3 correction bubble.** A correction was just APPLIED (the user accepted
/// with Shift) or reverted (Esc) — fired so the bubble can show the post-accept
/// "Fixed — Esc to undo" cue (and so every correction stays observable,
/// Principle #7). Payload is [`CorrectionAppliedEvent`] (`undo` flags a revert).
pub const EVT_CORRECTION_APPLIED: &str = "corrections://applied";
/// **M3 correction bubble.** A pending suggestion was dropped WITHOUT being
/// accepted — the user edited the word / typed on / moved the caret, the gate
/// went off, or it timed out. Tells the bubble to hide immediately, so a visible
/// bubble always means Shift will work (no "dead bubble"). No payload.
pub const EVT_CORRECTION_DISMISSED: &str = "corrections://dismissed";
/// An accept the engine or the helper refused: nothing was changed. The bubble
/// says so ("Couldn't place that fix") instead of vanishing as if it were ignored.
/// Carries only a fixed label for why, never text.
pub const EVT_CORRECTION_REFUSED: &str = "corrections://refused";

#[derive(Serialize, Clone)]
struct CorrectionRefusedEvent {
    reason: String,
}

/// Tell the bubble an accept was refused and nothing changed (fail loud).
fn emit_accept_refused<R: Runtime>(app: &AppHandle<R>, reason: &str) {
    let _ = app.emit(
        EVT_CORRECTION_REFUSED,
        CorrectionRefusedEvent {
            reason: reason.to_string(),
        },
    );
}
/// Resolution diary toggled / imported. Payload `{ ok, message, enabled, merge? }`.
pub const EVT_RESOLUTION_DIARY: &str = "resolution-diary://changed";
/// A learned word was Kept or Removed (teach-back). Payload: [`teach::TeachReport`].
pub const EVT_LEXICON_TEACH: &str = "lexicon://changed";

/// **Data layer.** Result of a restore-from-backup. Payload `{ ok: bool,
/// message: String }`: on success `message` is the chosen filename's worth of
/// context; on failure it's a user-facing reason (bad file / newer version).
/// The Settings restore dialog listens to close on success or surface the error.
pub const EVT_DATA_RESTORED: &str = "data://restored";
/// **Data layer.** Fired after "Delete everything" completes — the disk is
/// first-launch-clean and the in-memory maps are empty. No payload.
pub const EVT_DATA_DELETED: &str = "data://deleted";

/// Engine-derived view of the sidecar's capture state. Transitions
/// are observation-only this phase — driven by the Heartbeat
/// InputEvent's `tap_enabled` flag. The watchdog (commit O) adds
/// time-based transitions (heartbeat staleness → Stopped) so the
/// enum carries the full state space here even though M's emitter
/// only ever produces `Live` / `Unhealthy` (and the implicit
/// `Unknown` initial).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[allow(dead_code)] // `Stopped` is constructed by the watchdog in commit O.
pub enum CaptureHealth {
    /// No heartbeat received yet — panel renders neutral pill.
    Unknown,
    /// Heartbeat fresh AND sidecar reports `tap_enabled: true`.
    Live,
    /// Heartbeat fresh BUT `tap_enabled: false` — sidecar is alive
    /// but its event tap is disabled. Auto-re-enable in the sidecar
    /// should recover this quickly; if it persists, the user can
    /// soft-restart via the panel (commit N).
    Unhealthy,
    /// No heartbeat for an extended period — watchdog escalated
    /// (commit O) or the sidecar's `CommandEvent::Terminated` arm
    /// fired. Capture is dead; only manual recovery via "Restart
    /// capture" can recover.
    Stopped,
}

/// Payload for [`EVT_CAPTURE_HEALTH`]. Single field rather than a
/// bare enum so future additions (reason text, retry count) don't
/// break the wire shape.
#[derive(Debug, Clone, Copy, Serialize)]
struct CaptureHealthEvent {
    state: CaptureHealth,
}

/// Payload for [`EVT_PERMISSION_STATUS`] — the two independent grants, each
/// reported by the sidecar's read-only probes. The UI shows a per-permission
/// row for each so a user mid-recovery (or mid-onboarding) sees exactly which
/// grant is still pending, not just an aggregate "capture is off".
#[derive(Debug, Clone, Copy, Serialize)]
struct PermissionStatusEvent {
    accessibility: bool,
    input_monitoring: bool,
}

/// The settled, menu-bar-facing capture state. Three states, deliberately — the
/// tray must never *assume* health (Principle #7). `NotStarted` is distinct from
/// `Stopped`: nothing has broken, capture simply hasn't been observed Live yet
/// (engine still booting, or — on a first run — deferred until onboarding grants
/// permission). Only an observed Live heartbeat promotes to `Active`; only a
/// settled outage demotes to `Stopped` (which alone carries a recovery action).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptureUiState {
    NotStarted,
    Active,
    Stopped,
}

/// Payload for [`EVT_CAPTURE_UI`] — the debounced, menu-bar-facing view of
/// capture. When `state` is `Stopped`, `permission_revoked` chooses the recovery
/// action; it is meaningless (and always false) for the other two states.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
struct CaptureUiEvent {
    state: CaptureUiState,
    permission_revoked: bool,
}

/// Control commands the engine task accepts from Tauri commands. Sent
/// through an unbounded mpsc channel whose sender lives in Tauri's
/// managed state. The engine task selects between sidecar events and
/// control commands so a button press is processed without waiting
/// for the next keystroke.
///
/// Kept deliberately small: the engine owns proposer / ledger /
/// anchors exclusively, so the only thing a control command does is
/// mutate that local state and emit the corresponding panel events.
#[derive(Debug)]
pub enum EngineControl {
    /// True engine-side LEXICON wipe — clears the proposer's state
    /// AND the lex's learned set. Emits [`EVT_LEXICON_RESET`] and a
    /// fresh empty [`EVT_LEARNED_SNAPSHOT`].
    ResetLexicon,
    /// Write everything unsaved now, then answer on `done`. Used before quit,
    /// backup and reading the stores back.
    Flush { done: std::sync::mpsc::Sender<()> },
    /// Merge another device's stats file into this one (see `stats_import`):
    /// union the ledger, fold only the new counts into the motor map, never
    /// replace. Answers with a one-line summary.
    ImportStats {
        path: String,
        done: std::sync::mpsc::Sender<Result<String, String>>,
    },
    /// These insights have just been shown to the person: mark those (and only
    /// those) seen on this machine.
    MarkInsightsSeen {
        rules: Vec<insights::RuleId>,
        done: std::sync::mpsc::Sender<()>,
    },
    /// Suppress / resume LEXICON credit. While paused, every
    /// `note_record` call is a no-op (see
    /// [`correction_engine::LexiconProposer::set_credit_paused`]) —
    /// records ingested while paused leave no proposer trace and are
    /// NOT retroactively credited on resume. Used by the panel's
    /// manual "Pause learning" toggle. Emits [`EVT_LEARNING_PAUSED`]
    /// echoing the new state.
    SetLearningPaused(bool),
    /// **Hard pause** — drop every Key/Backspace event at the engine
    /// task boundary, before [`BehaviouralModel::ingest`]. The engine
    /// effectively sleeps: no L2 ingest, no tokenization, no
    /// decisions, no events. Used by the panel's "Pause input" toggle
    /// when the user is talking ABOUT the system and wants the engine
    /// quiet (rather than just observing without learning).
    ///
    /// Transition to paused-on triggers a line-state flush (same as a
    /// newline reset): line_buf, line_dwells, caret, anchors,
    /// tokenizer — so the engine wakes on a clean boundary when input
    /// resumes. Pending ledger records without anchors linger but
    /// can't resolve (same as any unmonitored typing gap).
    ///
    /// Hard implies soft for learning purposes — paused input means
    /// no records flow, so the proposer never gets called regardless
    /// of `credit_paused`. The two flags stay independent at the
    /// engine; the panel surfaces them as separate indicators.
    /// Emits [`EVT_INPUT_PAUSED`] echoing the new state.
    SetInputPaused(bool),
    /// **Soft capture restart.** Writes
    /// `OutboundCommand::RestartTap` to the sidecar's stdin so it
    /// tears down its current CGEventTap and creates a fresh one.
    /// Used by the panel's "Restart capture" button when the sidecar
    /// is alive (heartbeats still arriving) but capture is unhealthy
    /// — auto-re-enable hasn't recovered, or the user manually
    /// triggered. Commit O escalates to a hard restart (respawn the
    /// sidecar process) when no heartbeat arrives within the
    /// soft-restart timeout.
    RestartCapture,
    /// **C5c motor stability request.** Ask the engine to emit the current
    /// [`StabilityReport`] on [`EVT_MOTOR_STABILITY`] immediately — Practice
    /// mode pulls fresh weakest-keys at session start; the (future)
    /// kill-switch reads the coverage/slip-rate inputs. Read-only: emits
    /// data, changes nothing.
    RequestMotorStability,
    /// **Practice trend request.** Reconstruct the per-key slip-rate trend for
    /// `keys` from the daily snapshot archives and emit it on
    /// [`EVT_PRACTICE_TREND`]. Practice asks for this at the snapshot, for the
    /// keys the round leaned into. Read-only: reads on-disk history, changes
    /// nothing.
    RequestPracticeTrend { keys: Vec<char> },
    /// **C5e word-freq gate.** Mark whether a warm-up / Practice round is on
    /// screen. While active, the typed text is **app-generated** (prompted
    /// sentences), so the [`WordFreq`] vocabulary tally must skip it or the
    /// personal word-frequency picture is skewed by our own prompts. The
    /// **motor map still observes** it — practising weak keys is exactly its
    /// purpose; only the vocabulary count is suppressed. Posted `true` when the
    /// Practice panel is shown, `false` when it hides (see `lib.rs`).
    SetPromptedCaptureActive(bool),
    /// **M3 correction Step 1 — master gate.** Flip `correction_enabled` on the
    /// allow-list. The instant global on/off the tray toggle posts. The engine
    /// persists and echoes the new state on [`EVT_CORRECTION_STATE`].
    SetCorrectionEnabled(bool),
    /// **M3 correction Step 1.** Ask the engine to emit the current allow-list
    /// on [`EVT_CORRECTION_STATE`] — the panel/tray pull fresh state on open.
    RequestAllowList,
    /// **Data layer — restore.** Replace the live learned data with a backup
    /// file (path is a user-chosen `.typingbackup`). The engine — the sole
    /// writer of `~/.typeassist` — re-validates the bundle, atomically replaces
    /// the learned + history stores on disk, swaps its in-memory maps, and emits
    /// [`EVT_DATA_RESTORED`] with the outcome. **Replace, never merge.** Leaves
    /// the correction gate (`allow_list`) and diagnostics untouched.
    RestoreData { path: String },
    /// **Data layer — delete everything.** Erase all learned data + history +
    /// diagnostics (a true first-launch-clean state), reset the in-memory maps,
    /// and reset the correction gate to **off**. Emits [`EVT_DATA_DELETED`] plus
    /// the refreshed [`EVT_CORRECTION_STATE`] / [`EVT_LEARNED_SNAPSHOT`].
    DeleteAllData,
    /// The single debug-logging switch. Off also erases the word logs.
    SetDebugLogging { enabled: bool },
    /// **Resolution diary — opt in / out.** Turn the per-event diary on (creates
    /// the flag file) or off (**deletes the log** — opt-out erases). Engine = sole
    /// writer. Emits [`EVT_RESOLUTION_DIARY`].
    SetResolutionDiary { enabled: bool },
    /// **Resolution diary — consent.** Onboarding completed: record consent so the
    /// diary starts collecting (no-op if the user explicitly turned it off). The only
    /// path besides the Settings switch that can turn collection on. Emits
    /// [`EVT_RESOLUTION_DIARY`].
    ConsentResolutionDiary,
    /// **Teach-back — Keep.** "This word is mine": add `word` to the learned lexicon
    /// as a pinned known word (Jordan stops offering a fix for it) and teach the macOS
    /// spellchecker so its red squiggle goes. Writes no diary row. Emits
    /// [`EVT_LEXICON_TEACH`] + a fresh [`EVT_LEARNED_SNAPSHOT`].
    KeepWord { word: String },
    /// **Teach-back — Remove.** The undo: drop `word` from the learned lexicon (and
    /// tombstone it against silent re-learning) and un-teach the macOS spellchecker so
    /// the squiggle returns. Emits [`EVT_LEXICON_TEACH`] + [`EVT_LEARNED_SNAPSHOT`].
    RemoveWord { word: String },
    /// **Resolution diary — merge.** Import another Mac's exported diary file
    /// (user-chosen path): union by event id, 14-day retention, atomic rewrite,
    /// idempotent. Never network. Emits [`EVT_RESOLUTION_DIARY`] with the
    /// `{added, duplicates, skipped, expired, total}` report.
    ImportResolutionDiary { path: String },
    /// **UK English (v0.3.0) — locale-driven suggestion spelling.** Set the
    /// spelling variant a suggestion should use for a variant word (US-locale →
    /// `color`, UK-locale → `colour`). Detected in L5 from the webview locale
    /// (`navigator.language`) and pushed here at startup; the engine applies it
    /// only to the *suggested* target of a genuine motor slip
    /// ([`correction_engine::spelling_variant`]) — membership stays dialect-blind
    /// (both spellings always valid). Never persisted; no OS read in L2–L4.
    SetSpellingVariant(SpellingVariant),
}

/// Tauri-managed handle for sending [`EngineControl`] messages to
/// the engine task. Cloned by Tauri commands; the underlying channel
/// is unbounded so a button press never blocks the UI thread.
pub type EngineControlSender = tokio::sync::mpsc::UnboundedSender<EngineControl>;

/// Top-N candidates the engine surfaces per unknown word. Keep small so the
/// debug panel and any future spatial-scorer aren't paying for a long tail.
const CANDIDATES_TOP_N: usize = 3;

// macOS's `CGEvent.keyboardGetUnicodeString` translates navigation /
// function keys differently depending on the layout and the Fn modifier
// state. Both forms turn up in practice:
//
//   * C0 cursor-control range (US English layout, Fn off):
//     U+001C Left, U+001D Right, U+001E Up, U+001F Down.
//   * AppKit NSEvent function-key constants (private-use, with Fn on or
//     other layouts): U+F700..=U+F8FF — Left U+F702, Home U+F729, etc.
//
// Neither form is text. They must never reach line_buf or the tokenizer
// core (otherwise they render as box glyphs inside tokens). Both forms
// are filtered out by `is_non_text_key`; the known-nav codepoints below
// are mapped to caret moves.
const KEY_C0_LEFT: char = '\u{001C}';
const KEY_C0_RIGHT: char = '\u{001D}';
// Up/Down are filtered out of text (via `is_non_text_key`) and NOT mapped to
// caret moves in the single-line model. Instead `is_vertical_nav` routes them
// to a Fix-B line reset: they move the caret to another line the model can't
// follow, so leaving the caret put (the old behaviour) silently desynced.
const KEY_C0_UP: char = '\u{001E}';
const KEY_C0_DOWN: char = '\u{001F}';
const KEY_NS_LEFT: char = '\u{F702}';
const KEY_NS_RIGHT: char = '\u{F703}';
const KEY_NS_UP: char = '\u{F700}';
const KEY_NS_DOWN: char = '\u{F701}';
const KEY_NS_HOME: char = '\u{F729}';
const KEY_NS_END: char = '\u{F72B}';
// PageUp / PageDown (AppKit NSPageUp/DownFunctionKey). Like Up/Down they jump
// the caret off the tracked line → Fix-B reset, not a caret nudge.
const KEY_NS_PAGEUP: char = '\u{F72C}';
const KEY_NS_PAGEDOWN: char = '\u{F72D}';

/// True if `c` is a non-text key signal — a control character or an
/// AppKit private-use function-key code. These codepoints exist only to
/// tell the app "the user pressed this key"; they must not enter any text
/// buffer.
///
/// `\n` `\r` `\t` are deliberate exceptions: the engine handles newline /
/// carriage-return as line resets and treats tab as a whitespace boundary
/// the tokenizer is allowed to see. Every other control char and every
/// codepoint in U+F700..=U+F8FF is filtered.
fn is_non_text_key(c: char) -> bool {
    if c == '\n' || c == '\r' || c == '\t' {
        return false;
    }
    c.is_control() || (0xF700..=0xF8FF).contains(&(c as u32))
}

/// THE coherent nav-key handler: given a non-text codepoint, the current
/// caret + line length, and whether the Command modifier is held, return
/// the caret's new position. `None` means the char isn't a mapped nav key
/// (caller leaves the caret alone — function key, etc.).
///
/// All four nav keys live here so they can't drift apart between fixes:
///   Left            → caret − 1 (saturating)
///   Right           → caret + 1 (clamped to line_len)
///   Cmd+Left        → 0          (macOS convention for Home)
///   Cmd+Right       → line_len   (macOS convention for End)
///   Home (NS Home)  → 0          (dedicated key, external keyboard)
///   End (NS End)    → line_len   (dedicated key, external keyboard)
///
/// **`modifiers.function` is deliberately not consulted.** On a MacBook
/// every arrow press has `fn=true` (the arrows live in the function-key
/// cluster), so a Fn-modifier branch routes every plain Left into the
/// Home branch — the regression we already hit. The Command modifier IS
/// safe: it distinguishes the user's deliberate "go to start of line"
/// gesture from plain navigation.
fn nav_action(c: char, caret: usize, line_len: usize, command: bool) -> Option<usize> {
    match c {
        KEY_C0_LEFT | KEY_NS_LEFT => {
            if command {
                Some(0)
            } else {
                Some(caret.saturating_sub(1))
            }
        }
        KEY_C0_RIGHT | KEY_NS_RIGHT => {
            if command {
                Some(line_len)
            } else {
                Some((caret + 1).min(line_len))
            }
        }
        KEY_NS_HOME => Some(0),
        KEY_NS_END => Some(line_len),
        _ => None,
    }
}

/// True for the vertical / paging navigation keys (Up, Down, PageUp, PageDown).
/// `nav_action` returns `None` for these — in the single-line model there's no
/// caret position to move to — so the old behaviour left the caret put, which
/// silently desynced the model from the real (now multi-line) cursor. Fix-B
/// routes them to a full line reset instead. Plain Left/Right/Home/End are NOT
/// here: they move the model caret correctly (and off the line end, which
/// already disables firing), so they stay as-is.
fn is_vertical_nav(c: char) -> bool {
    matches!(
        c,
        KEY_C0_UP | KEY_C0_DOWN | KEY_NS_UP | KEY_NS_DOWN | KEY_NS_PAGEUP | KEY_NS_PAGEDOWN
    )
}

/// **Fix-B — caret-move line reset.** The engine dead-reckons `line_buf` /
/// `caret` / anchors from keystrokes alone, so any caret move it can't observe
/// (mouse / trackpad click, Up / Down / PageUp / PageDown, focus or app switch)
/// leaves that model stale. With live correction on, a stale model can fire
/// backspaces at the wrong position (the `edndd` desync). Resetting to a clean
/// line only costs a skipped correction on the *next* word — the safe
/// direction — whereas NOT resetting is what deletes the wrong thing, so every
/// unobservable caret move funnels through here.
///
/// Mirrors the newline reset (clears the line buffers + caret + anchors, resets
/// the tokenizer line, emits `EVT_LINE_RESET` + the anchor snapshot) and also
/// disarms any pending Escape-undo, whose revert would otherwise inject at the
/// now-stale caret. `trigger` is a content-free log tag only (`mouse` /
/// `app` / `focus-element` / `updown`): `app` = a real application switch,
/// `focus-element` = an in-app focused-element re-publish (noisy in rich-text /
/// web surfaces). Fix-B resets the line model on all of them.
fn reset_line_for_caret_move<R: Runtime>(
    app: &AppHandle<R>,
    tokenizer: &mut Tokenizer,
    line_buf: &mut Vec<char>,
    line_dwells: &mut Vec<u32>,
    caret: &mut usize,
    anchors: &mut AnchorTracker,
    last_correction: &mut Option<LastCorrection>,
    motor_ledger: &MotorLedger,
    tally: &mut DailyTally,
    funnel: &mut Funnel,
    trigger: &str,
) {
    tracing::info!("LINE_RESET trigger={trigger}");
    count_words_before_clear(anchors, line_buf, motor_ledger, tally, funnel);
    tokenizer.reset_line();
    line_buf.clear();
    line_dwells.clear();
    *caret = 0;
    anchors.clear();
    *last_correction = None;
    let _ = app.emit(EVT_LINE_RESET, ());
    let snap = anchors.snapshot();
    let _ = app.emit(EVT_ANCHOR_SNAPSHOT, anchor_emit_payload(&snap, line_buf));
}

/// THE single entry point that puts a character into `line_buf`. Anything
/// that would write to the buffer goes through here so the non-text guard
/// is impossible to bypass. Returns the new caret position, or `None` if
/// the char was rejected (control or function-key code) — in which case
/// the buffer is unchanged.
fn insert_text_char(line_buf: &mut Vec<char>, caret: usize, c: char) -> Option<usize> {
    if is_non_text_key(c) {
        // Defensive log — should be unreachable now that the Key arm
        // gates non-text codepoints earlier, but if it ever fires we see
        // exactly which codepoint slipped through.
        tracing::warn!(
            "rejected non-text codepoint U+{:04X} at line_buf entry",
            c as u32
        );
        return None;
    }
    let p = caret.min(line_buf.len());
    line_buf.insert(p, c);
    Some(p + 1)
}

#[derive(Serialize, Clone)]
struct KeystrokePayload {
    key: String,
    dwell_ms: u32,
    /// Wall time the L2 `BehaviouralModel::ingest` call took for this event.
    /// Surfaced per-row so we can watch the observe-only L2 wiring stay cheap.
    ingest_latency_ms: f64,
}

/// Payload for [`EVT_CORRECTION_APPLIED`] — what the bubble shows after an accept
/// or revert. Carries the before/after words and whether this event is a fix or
/// its undo (`teh → the` on apply, `the → teh` reverting on undo).
#[derive(Serialize, Clone)]
struct CorrectionAppliedEvent {
    typed: String,
    target: String,
    /// `false` for an applied fix, `true` for an Escape revert.
    undo: bool,
    /// Whether Esc will undo this fix. `false` on a caret-blind surface, where the
    /// revert can't be checked and so isn't offered (the bubble drops its hint).
    undo_available: bool,
}

/// Payload for [`EVT_CORRECTION_SUGGESTED`] — the bubble's before→after, with the
/// changed target letters (`highlight`) marked soft-blue. Nothing is injected
/// until the user accepts with Shift.
#[derive(Serialize, Clone)]
struct CorrectionSuggestedEvent {
    typed: String,
    target: String,
    highlight: Vec<usize>,
}

/// **Early space-drift (Build 3a)** — the exact edit for a re-split that replaces a
/// SPAN (the space + the right token) rather than one word. `None` on every
/// ordinary one-word suggestion, which keeps using the word geometry below.
///
/// The delete starts AT THE SPACE, so the left word's own letters are never
/// touched: `no␠tthink·` → delete 8 (`␠tthink·`), retype `t␠think·`. The undo pair
/// is the exact inverse.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SpanEdit {
    delete_count: u32,
    replacement: String,
    undo_delete: u32,
    undo_replacement: String,
}

impl SpanEdit {
    /// Build the edit for a detected Early drift. `right_len` is the right token's
    /// char length (`tok.end - tok.start`); `boundary` is the char that sealed it.
    fn early_drift(d: &correction_engine::EarlyDrift, right_len: usize, boundary: char) -> Self {
        Self::moved_across(d.moved, &d.right_fixed, &d.right, right_len, boundary)
    }

    /// The same edit for the obvious pair's Early slide (`tha nthat` → `than that`):
    /// the delete starts at the space, so the first word's own letters are never
    /// touched. (The Late slide has no edit: it would have to delete the first word's
    /// last letter, which the helper's length check cannot verify — see
    /// `pair_drift_offer_is_early_only`.)
    fn early_pair(d: &correction_engine::PairDrift, right_len: usize, boundary: char) -> Self {
        debug_assert_eq!(d.slide, correction_engine::PairSlide::Early);
        Self::moved_across(d.moved, &d.right_fixed, &d.right, right_len, boundary)
    }

    fn moved_across(moved: char, right_fixed: &str, right: &str, right_len: usize, boundary: char) -> Self {
        let replacement = format!("{} {}{}", moved, right_fixed, boundary);
        let original = format!(" {}{}", right, boundary);
        Self {
            // the space + the right fragment + the boundary
            delete_count: (1 + right_len + 1) as u32,
            undo_delete: replacement.chars().count() as u32,
            replacement,
            undo_replacement: original,
        }
    }
}

/// A correction the engine is currently SUGGESTING (the bubble is up), retained
/// until the user accepts it with an isolated Shift tap. Stays ACCEPTABLE for a
/// generous window even after the user types ON, via an ANCHORED replace keyed
/// off `word_end` (the word's end position in the line). Dropped the moment the
/// user edits the source word / navigates / the caret moves, exceeds the
/// distance cap, or the window expires — bias hard toward dismiss (a missed
/// accept is fine; a wrong-place edit is not). `word_len`/`boundary` reproduce
/// the immediate (no-typing-since) delete+retype; `word_end` anchors the
/// positional replace once the caret has moved on.
#[derive(Debug, Clone)]
struct PendingSuggestion {
    /// The word to correct, with any surrounding quotes/punctuation STRIPPED
    /// (QA-17): a matched straight-quote pair peeled off the core (5a) — so this
    /// is what the bubble shows and what matched a lane (`waht`, not `'waht'`).
    typed: String,
    target: String,
    boundary: char,
    /// Full core length at seal (= `tok.end - tok.start`) — includes any matched
    /// straight-quotes that were part of the core, so the delete covers them.
    word_len: usize,
    /// The word's end position in the line buffer at seal (= `tok.end`). Fixed
    /// while pending (it dismisses if anything edits at/before it), so the accept
    /// can compute how far the caret has moved on.
    word_end: usize,
    /// QA-17 re-attach: punctuation to retype AROUND the corrected word so quotes
    /// survive the fix. `lead` = the straight-quote run stripped from the core's
    /// front (retyped before `target`); `trail` = the core's stripped trailing
    /// straight-quotes PLUS the tokenizer's closing punct (`tok.trailing`, e.g. a
    /// double-quote), retyped after `target`, before `boundary`.
    lead: String,
    trail: String,
    /// Char count of `tok.trailing` alone — the closing punct that sits BEYOND
    /// `word_end` (between the word and the boundary). Drives the caret-at-rest
    /// `immediate` check (`after_len == outer_trail_len + 1`) and the extra delete.
    outer_trail_len: usize,
    armed_at_ms: u64,
    /// `Some` for a re-split of two words (a span edit); `None` = one word.
    span_edit: Option<SpanEdit>,
    /// This re-split came from the obvious-pair check, not the early-drift check: its
    /// outcomes go to the pair ledger, never the early-drift one.
    pair: bool,
}

/// What the seal knew when it queued a long-word two-drift job. The worker's answer is
/// shown only while ALL of it is still true: no key since (the funnel's keystroke count
/// and the last-input time are unchanged), the line and caret are as they were, and the
/// word is still the last one sealed. A click, app switch or focus change clears the
/// line, so it fails the same check. Anything else and the answer is dropped, counted.
#[derive(Debug, Clone)]
struct LateSeal {
    seq: u64,
    /// The word as typed (quotes stripped), original case.
    typed: String,
    keys: u64,
    last_input: Instant,
    line_len: usize,
    caret: usize,
    word_start: usize,
    boundary: char,
    word_len: usize,
    word_end: usize,
    lead: String,
    trail: String,
    outer_trail_len: usize,
}

/// The state the answer is checked against.
#[derive(Debug, Clone, Copy)]
struct LateNow {
    keys: u64,
    last_input: Instant,
    line_len: usize,
    caret: usize,
    last_word_start: Option<usize>,
}

fn late_seal_holds(ls: &LateSeal, now: &LateNow) -> bool {
    now.keys == ls.keys
        && now.last_input == ls.last_input
        && now.line_len == ls.line_len
        && now.caret == ls.caret
        && now.last_word_start == Some(ls.word_start)
}

/// How long a suggestion stays up if the user neither accepts (Shift) nor types —
/// the generous "window." Sized for the target user, who types slowly: long
/// enough to notice + accept, short enough that an ignored one doesn't overstay.
/// (The bubble's own SUGGEST_MS backstop sits above this.) **Tunable.**
const SUGGESTION_TIMEOUT_MS: u64 = 5_000;

/// Self-match window: after a bubble ends WITHOUT an accept, the user has this
/// long for the corrected word to seal for it to count as SELF_MATCHED (they
/// ignored Jordan, then backspaced and typed Jordan's exact word themselves).
/// Sized well above the bubble's own 5s life: the target user types slowly and
/// may pause before fixing. **Tunable.**
const SELF_MATCH_WINDOW_MS: u64 = 30_000;

/// Cap on remembered ended bubbles — old ones are pruned by age anyway; this just
/// bounds memory if the user ignores many in a burst.
const MAX_ENDED_BUBBLES: usize = 16;

/// A bubble that ended without being accepted, remembered briefly so a later
/// exact retype of its target can be recognised (SELF_MATCHED). **In-memory
/// only — never serialised, never logged**: it holds words, and only the
/// text-free counts ever reach disk (Principle #8).
#[derive(Debug, Clone)]
struct EndedBubble {
    /// Line position of the word slot (`word_end - word_len` at seal).
    start: usize,
    /// Normalized typed word the bubble was shown for.
    typed: String,
    /// Normalized word the bubble suggested.
    target: String,
    ended_at_ms: u64,
    /// Id of the resolution-diary `ignored` row written when this bubble ended
    /// (None if the diary is off). Lets a later self-match write a `retyped` row
    /// that supersedes it.
    diary_id: Option<String>,
}

/// Ties a resolver-reported correction back to the specific bubble the user
/// ignored. A match requires ALL of: same slot start, same typed word, corrected
/// word == the suggested target, inside [`SELF_MATCH_WINDOW_MS`]. Each ended
/// bubble matches at most once. When the tie can't be established (line reset on
/// click/focus change, quoted-word shape differences) the correction simply does
/// not count — the safe direction: undercount, never overcount.
///
/// **Known limits — `self_matched` can read LOW (accepted, not fixed):**
/// 1. Text edited *before* the word shifts the resolver's anchor start, but the
///    remembered slot start is frozen at seal → no match.
/// 2. Quoted words: the bubble's `typed` has quotes stripped, the record's
///    `original_text` keeps them → typed-word compare fails.
/// 3. The original anchor may change or vanish during the backspace/retype; if it
///    is gone the lookup finds no start and the hook skips. (Unverified by test.)
/// Never overcounts. So "diverged or unmatched" = shown − accepted − self_matched
/// includes self-matches we couldn't tie back.
#[derive(Debug, Default)]
struct BubbleLedger {
    ended: Vec<EndedBubble>,
    /// Per-event resolution diary (opt-in, local; disabled by default).
    diary: ResolutionDiary,
    /// The diary id of the ignored row the LAST successful `note_correction`
    /// matched — read once by the caller to link its `retyped` row.
    last_matched_diary_id: Option<String>,
    /// Early space-drift record + reconcile counters (Build 3a).
    drift: DriftLedger,
    /// The obvious-pair lane's counters and daily record (separate books from `drift`).
    pair: crate::pair_ledger::PairLedger,
    /// What happened to each Shift press near a suggestion.
    taps: TapLedger,
    /// Shadow reach (observe only): the worker, the pending map and the numbers-only
    /// record. Nothing in it can show a bubble or change typing.
    reach: crate::reach_shadow::ReachShadow,
}

impl BubbleLedger {
    fn with_diary(diary: ResolutionDiary) -> Self {
        Self {
            diary,
            ..Self::default()
        }
    }

    #[cfg(test)]
    fn note_ended(&mut self, start: usize, typed: &str, target: &str, now: u64) {
        self.note_ended_with_id(start, typed, target, now, None);
    }

    fn note_ended_with_id(
        &mut self,
        start: usize,
        typed: &str,
        target: &str,
        now: u64,
        diary_id: Option<String>,
    ) {
        self.ended.push(EndedBubble {
            start,
            typed: typed.to_string(),
            target: target.to_string(),
            ended_at_ms: now,
            diary_id,
        });
        if self.ended.len() > MAX_ENDED_BUBBLES {
            self.ended.remove(0);
        }
    }

    /// A bubble ended WITHOUT an accept: log it to the resolution diary as
    /// `ignored` and remember it (with that row's id) for the self-match tie.
    fn end_unaccepted(&mut self, start: usize, typed: &str, target: &str, now: u64) {
        let id = self
            .diary
            .record(DiaryOutcome::Ignored, typed, target, None, now);
        self.note_ended_with_id(start, typed, target, now, id);
    }

    /// [`Self::end_unaccepted`] for a bubble that may be an Early space-drift offer:
    /// a drift offer's end is ALSO recorded on the drift ledger (the reconcile's
    /// other side + the per-user record that moves the bar). Every unaccepted end
    /// of a bubble — timeout, next keystroke, backspace, a declined/failed accept —
    /// goes through here.
    fn end_unaccepted_bubble(
        &mut self,
        start: usize,
        typed: &str,
        target: &str,
        is_drift: bool,
        is_pair: bool,
        now: u64,
    ) {
        if is_pair {
            self.pair.note_ignored(now);
        } else if is_drift {
            self.drift.note_ignored();
        }
        self.end_unaccepted(start, typed, target, now);
    }

    /// `true` iff this correction is the user self-matching an ignored bubble.
    /// `typed`/`corrected` are normalized words; `start` is the corrected word's
    /// slot start in the line.
    fn note_correction(
        &mut self,
        start: usize,
        typed: &str,
        corrected: &str,
        now: u64,
    ) -> bool {
        // Expired bubbles can never match again — drop them first.
        self.ended
            .retain(|b| now.saturating_sub(b.ended_at_ms) <= SELF_MATCH_WINDOW_MS);
        let hit = self
            .ended
            .iter()
            .position(|b| b.start == start && b.typed == typed && b.target == corrected);
        match hit {
            Some(i) => {
                let b = self.ended.remove(i); // one bubble, one match
                self.last_matched_diary_id = b.diary_id;
                true
            }
            None => false,
        }
    }
}

/// The Early-drift join between the tokenizer and the offer: at the seal of
/// `tok`, ask the pure detector (with the left word taken from
/// `tokenizer.tokens()[len-2]`) and COUNT the answer (Principle #7). Returns the
/// detected drift with its span edit, or `None` after recording why it declined.
/// A found drift with the Corrections gate off is counted as `gate_off` — no
/// bubble. Pulled out of the engine loop so the live path and the tests run the
/// SAME code.
fn early_drift_hit(
    tokenizer: &Tokenizer,
    tok: &correction_engine::Token,
    lexicon: &Lexicon,
    ledger: &mut DriftLedger,
    gate_on: bool,
    boundary: char,
    web_host: Option<bool>,
    blind_withhold: bool,
) -> Option<(correction_engine::EarlyDrift, SpanEdit)> {
    let toks = tokenizer.tokens();
    // The just-sealed token is the last one; its left neighbour is the one before.
    let left = (toks.len() >= 2 && toks.last().is_some_and(|t| t.start == tok.start))
        .then(|| &toks[toks.len() - 2]);
    match correction_engine::detect_early_space_drift(left, tok, lexicon, ledger.bar()) {
        Ok(_) if web_host != Some(false) => {
            // NATIVE-ONLY. A found re-split on a web / contenteditable surface
            // (`Some(true)`) — or one whose surface is not yet known (`None`, fail
            // closed) — is withheld, and counted under its own reason. Gated HERE, on
            // the drift path only: the one-word lanes are untouched everywhere.
            ledger.note_rejected(if web_host.is_some() {
                correction_engine::DriftReject::WebHost
            } else {
                correction_engine::DriftReject::SurfaceUnknown
            });
            None
        }
        Ok(_) if blind_withhold => {
            // A caret-blind surface where a re-split is not known to land by count
            // (L1 `ResplitSurface`): no bubble that cannot be placed.
            ledger.note_rejected(correction_engine::DriftReject::BlindSurface);
            None
        }
        Ok(d) => {
            if !gate_on {
                ledger.note_gate_off();
            }
            let edit = SpanEdit::early_drift(&d, tok.end - tok.start, boundary);
            Some((d, edit))
        }
        Err(r) => {
            ledger.note_rejected(r);
            None
        }
    }
}

/// The pending suggestion for an Early drift. `word_len`/`word_end` describe the
/// RIGHT token, so the caret-at-rest accept gate and every dismissal rule are the
/// ones the one-word suggestion uses.
fn drift_pending(
    d: &correction_engine::EarlyDrift,
    edit: SpanEdit,
    boundary: char,
    word_len: usize,
    word_end: usize,
    now: u64,
) -> PendingSuggestion {
    PendingSuggestion {
        typed: d.typed_span(),
        target: d.target_span(),
        boundary,
        word_len,
        word_end,
        lead: String::new(),
        trail: String::new(),
        outer_trail_len: 0,
        armed_at_ms: now,
        span_edit: Some(edit),
        pair: false,
    }
}

/// What becomes of a confident obvious-pair re-split: an offer, or a counted reason
/// it is not shown. Pulled out of the engine loop so the live path and the tests run
/// the SAME code. **Early slide only** - the Late slide would delete the first word's
/// last letter, which the helper's caret-length check (it measures the second word
/// only) cannot verify: a host that rewrote the first word would lose the wrong letter.
/// Late re-splits are counted `late_unverified` until the helper can check the first
/// word too. Native-only, like early drift (`web_host`: `Some(false)`).
fn pair_offer(
    d: &correction_engine::PairDrift,
    ledger: &mut crate::pair_ledger::PairLedger,
    gate_on: bool,
    web_host: Option<bool>,
    blind_withhold: bool,
    right_len: usize,
    boundary: char,
    now: u64,
) -> Option<(correction_engine::PairDrift, SpanEdit)> {
    use crate::pair_ledger::{WITHHELD_BLIND, WITHHELD_LATE, WITHHELD_SURFACE, WITHHELD_WEB};
    if d.slide == correction_engine::PairSlide::Late {
        ledger.note_withheld(WITHHELD_LATE, now);
        return None;
    }
    if web_host != Some(false) {
        ledger.note_withheld(if web_host.is_some() { WITHHELD_WEB } else { WITHHELD_SURFACE }, now);
        return None;
    }
    if blind_withhold {
        ledger.note_withheld(WITHHELD_BLIND, now);
        return None;
    }
    if !gate_on {
        ledger.note_gate_off(now);
        return None;
    }
    Some((d.clone(), SpanEdit::early_pair(d, right_len, boundary)))
}

/// The pending suggestion for an obvious-pair re-split (Early slide). Same geometry as
/// [`drift_pending`]; `pair` routes its outcomes to the pair ledger.
fn pair_pending(
    d: &correction_engine::PairDrift,
    edit: SpanEdit,
    boundary: char,
    word_len: usize,
    word_end: usize,
    now: u64,
) -> PendingSuggestion {
    PendingSuggestion {
        typed: d.typed_span(),
        target: d.target_span(),
        boundary,
        word_len,
        word_end,
        lead: String::new(),
        trail: String::new(),
        outer_trail_len: 0,
        armed_at_ms: now,
        span_edit: Some(edit),
        pair: true,
    }
}

/// Normalise a bubble's `typed` / `target` for the ledgers. One word → exactly
/// `normalize_word`; a two-word span (Early drift) keeps its single inner space,
/// which `normalize_word` alone would strip (`no tthink` → `notthink`).
fn bubble_key(s: &str) -> String {
    s.split_whitespace()
        .map(normalize_word)
        .collect::<Vec<_>>()
        .join(" ")
}

/// Show a suggestion as the bubble: emit it, count it, remember it as pending.
/// The ONE place a bubble is shown, for the suggestion decided at the seal and for the
/// long-word two-drift offer that arrives a moment later. Returns the time (ms) the
/// event was handed to the UI.
#[allow(clippy::too_many_arguments)]
fn show_suggestion<R: Runtime>(
    app: &AppHandle<R>,
    ps: PendingSuggestion,
    fire_meta: &str,
    tally: &mut DailyTally,
    funnel: &mut Funnel,
    ledger: &mut DecisionLedger,
    bubbles: &mut BubbleLedger,
    word_patterns: &mut WordPatternStore,
    pending: &mut Option<PendingSuggestion>,
) -> u64 {
    // Indices are case-independent (positions are the same whatever the casing) —
    // compare the lowercased forms so a leading capital doesn't throw the alignment off.
    let highlight = highlight_indices(&ps.typed, &ps.target);
    let _ = app.emit(
        EVT_CORRECTION_SUGGESTED,
        CorrectionSuggestedEvent {
            typed: ps.typed.clone(),
            target: ps.target.clone(),
            highlight,
        },
    );
    let t2 = now_ms();
    tally.add_bubble_shown();
    if ps.span_edit.is_none() && ps.typed != ps.target && ps.typed.eq_ignore_ascii_case(&ps.target) {
        funnel.case_shown += 1;
    }
    // A word it was offered for never counts toward learning it.
    ledger.set_bubble_offered(&ps.typed, true);
    if ps.pair {
        bubbles.pair.note_offered(now_ms());
    } else if ps.span_edit.is_some() {
        bubbles.drift.note_offered();
    } else {
        record_pattern_outcome(word_patterns, funnel, OutcomeEvent::Shown, &ps.typed, &ps.target, now_ms());
    }
    log_bubble_debug(now_ms(), &ps.typed, &ps.target, fire_meta);
    bubbles.taps.shown(now_ms());
    *pending = Some(ps);
    t2
}

/// End a pending bubble that was NOT accepted: remember it (in memory, for the
/// self-match tie) and hide the cue. Returns whether one was pending.
fn end_pending_bubble<R: Runtime>(
    pending: &mut Option<PendingSuggestion>,
    bubbles: &mut BubbleLedger,
    app: &AppHandle<R>,
    why: Close,
) -> bool {
    match pending.take() {
        Some(ps) => {
            bubbles.taps.closed(why, now_ms());
            bubbles.end_unaccepted_bubble(
                ps.word_end.saturating_sub(ps.word_len),
                &bubble_key(&ps.typed),
                &bubble_key(&ps.target),
                ps.span_edit.is_some() && !ps.pair,
                ps.pair,
                now_ms(),
            );
            let _ = app.emit(EVT_CORRECTION_DISMISSED, ());
            true
        }
        None => false,
    }
}

/// Distance cap for the anchored accept: how many chars the caret may have moved
/// PAST the word and still let Shift land it (≈ 1–2 words). Beyond this the
/// dead-reckoning drift risk is too high → dismiss. Deliberately tight (the
/// target user types slowly — they won't be far ahead). **Tunable.**
const MAX_ANCHOR_CHARS: usize = 20;

/// Master switch for the ANCHORED accept (Shift *after* the caret has typed past
/// the word). **OFF.** A wrong-place anchored replace doubled a word in the live
/// field — `settgings` + ~3 words + Shift produced `Settingsettings` — because
/// the engine dead-reckons the caret from keystrokes and that model had drifted
/// from the real field (autocap / untracked edits the tap never observes). For
/// this audience, garbling text is the one failure we cannot ship, so until the
/// anchored path is *provably* safe Shift accepts ONLY on the immediate
/// no-arrows path (`after_len == 1`). Re-enabling requires L1 to confirm the word
/// at the position from the AX field (ground truth) — the dead-reckoned model
/// alone cannot make this safe. A missed accept is fine; a wrong-place edit is
/// not. See [`word_at_anchor`].
const ANCHORED_ACCEPT_ENABLED: bool = false;

/// Fail-safe check for the anchored accept: before an anchored replace
/// deletes/types, verify the engine's own line model still holds the ORIGINAL
/// word (`typed`) at the anchored position (`line_buf[word_end - word_len ..
/// word_end]`). A mismatch means the model has drifted — inject nothing.
///
/// This catches model-INTERNAL desync (retokenisation / miscounted positions).
/// It cannot catch divergence the model never observed (autocap rewriting the
/// field), because `line_buf` is itself the dead-reckoned model — which is why
/// anchored stays gated by [`ANCHORED_ACCEPT_ENABLED`] until L1 supplies the
/// field's ground truth. Necessary, not sufficient.
fn word_at_anchor(line_buf: &[char], word_end: usize, word_len: usize, typed: &str) -> bool {
    let Some(start) = word_end.checked_sub(word_len) else {
        return false;
    };
    match line_buf.get(start..word_end) {
        Some(slice) => slice.iter().copied().eq(typed.chars()),
        None => false,
    }
}

/// Whether an armed [`PendingSuggestion`] survives a forward keystroke (the
/// end-of-arm retention gate). Kept only when the keystroke was a clean forward
/// append (`keep_pending`), the caret is still PAST the word, and it hasn't moved
/// beyond the accept-reachable distance.
///
/// That distance is the caret's AT-REST position: the boundary PLUS any closing
/// punctuation beyond the word (`outer_trail_len + 1`), NOT a bare `1` (QA-17
/// 5b). A hardcoded `1` here dropped a word wrapped in a trailing `"` the instant
/// it sealed — the fire armed the pending, then this gate saw `dist == 2 > 1` and
/// nuked it (emitting `DISMISSED`) on the SAME keystroke, so the bubble never
/// rendered. This is the twin of the accept-side `immediate` check
/// (`after_len == outer_trail_len + 1`); both must agree on the rest position.
/// With the anchored accept enabled the reach extends to the full distance cap.
fn pending_survives(
    keep_pending: bool,
    caret: usize,
    word_end: usize,
    outer_trail_len: usize,
    anchored_enabled: bool,
) -> bool {
    if !keep_pending || caret <= word_end {
        return false;
    }
    let dist = caret - word_end;
    let cap = if anchored_enabled {
        MAX_ANCHOR_CHARS
    } else {
        outer_trail_len + 1
    };
    dist <= cap
}

/// The just-fired correction, retained so a single Escape can revert it within
/// [`UNDO_WINDOW_MS`]. `typed`/`target` are normalized (allow-list form);
/// `boundary` is the terminator char that sealed the word (re-typed verbatim on
/// both inject and revert). `fired_at_ms` arms the window.
#[derive(Debug, Clone)]
struct LastCorrection {
    typed: String,
    target: String,
    boundary: char,
    /// QA-17 re-attach — mirror of [`PendingSuggestion::lead`] / `trail`, so the
    /// revert restores the ORIGINAL word with its surrounding quotes intact
    /// (`'what' ` → `'waht' `, `believe" ` → `beleive" `).
    lead: String,
    trail: String,
    /// Chars from the word's end to the caret at accept (logged on undo).
    after_len: usize,
    fired_at_ms: u64,
    /// The span edit's undo pair, when the accepted fix was a re-split.
    span_edit: Option<SpanEdit>,
    /// From the obvious-pair check (see [`PendingSuggestion::pair`]).
    pair: bool,
}

/// An injection the sidecar has been asked for and not yet answered. Nothing is
/// counted as accepted or undone until it says it injected.
struct InFlight {
    id: u32,
    /// Chars in the replacement — with the sidecar's delete count, the echo size.
    replacement_len: u32,
    sent_at_ms: u64,
    request: InjectRequest,
}

enum InjectRequest {
    Accept(PendingSuggestion),
    Revert(LastCorrection),
}

/// QA-17 (5a) — peel a MATCHED leading+trailing run of straight ASCII single
/// quotes off a token core. Returns `(inner, lead, trail)` where `lead`/`trail`
/// are the stripped quote runs (empty when nothing is stripped). Only strips
/// when BOTH sides carry ≥1 quote (a wrapping pair) and at least one non-quote
/// char remains — so a one-sided apostrophe is untouched:
///   * `'waht'` → (`waht`, `'`, `'`)   — a straight-quoted typo, now matchable
///   * `dogs'`  → (`dogs'`, ``, ``)     — trailing possessive, kept
///   * `'em`    → (`'em`, ``, ``)       — leading contraction, kept
///   * `don't` / `it's` → unchanged     — internal apostrophe, kept
/// Straight `'` is the only ambiguous case (it doubles as the apostrophe); curly
/// ‘…’ and "…" are already stripped as punctuation by the tokenizer. The rare
/// fully-quoted contraction `'twas'` → `twas` is the accepted tradeoff.
fn strip_matched_quotes(core: &str) -> (String, String, String) {
    let chars: Vec<char> = core.chars().collect();
    let lead_n = chars.iter().take_while(|&&c| c == '\'').count();
    let trail_n = chars.iter().rev().take_while(|&&c| c == '\'').count();
    if lead_n == 0 || trail_n == 0 || lead_n + trail_n >= chars.len() {
        return (core.to_string(), String::new(), String::new());
    }
    let inner: String = chars[lead_n..chars.len() - trail_n].iter().collect();
    let lead: String = chars[..lead_n].iter().collect();
    let trail: String = chars[chars.len() - trail_n..].iter().collect();
    (inner, lead, trail)
}

/// Immediate-accept injection geometry (QA-17). Delete the whole core + the
/// closing punct beyond it + the boundary, then retype the surrounding punct
/// re-wrapped around `target`. Reduces to the old `word_len + 1` / `target +
/// boundary` when there is no surrounding punctuation. Pure + tested so the
/// geometry is verifiable without driving the engine loop.
fn immediate_accept_injection(ps: &PendingSuggestion) -> (u32, String) {
    if let Some(e) = &ps.span_edit {
        return (e.delete_count, e.replacement.clone());
    }
    let delete_count = (ps.word_len + ps.outer_trail_len + 1) as u32;
    let replacement = format!("{}{}{}{}", ps.lead, ps.target, ps.trail, ps.boundary);
    (delete_count, replacement)
}

/// Immediate-revert geometry (QA-17) — the exact inverse of
/// [`immediate_accept_injection`]: delete the injected `lead+target+trail+
/// boundary` and retype the original `lead+typed+trail+boundary`, restoring the
/// surrounding quotes. Pure + tested.
fn immediate_revert_injection(lc: &LastCorrection) -> (u32, String) {
    if let Some(e) = &lc.span_edit {
        return (e.undo_delete, e.undo_replacement.clone());
    }
    let delete_count = (lc.lead.chars().count()
        + lc.target.chars().count()
        + lc.trail.chars().count()
        + 1) as u32;
    let replacement = format!("{}{}{}{}", lc.lead, lc.typed, lc.trail, lc.boundary);
    (delete_count, replacement)
}

/// How long after a correction an Escape still reverts it. Sized for slow /
/// motor-impaired reaction time — generous, but the window also closes the
/// moment the user types any other character (an implicit accept), so a long
/// timeout doesn't keep Escape hijacked. **Tunable.**
const UNDO_WINDOW_MS: u64 = 6_000;

/// Escape's codepoint (U+001B). The engine sees it as a `Key` event (the L1 tap
/// streams every keystroke); within an armed undo window it reverts the last
/// correction instead of being a caret-only no-op.
const KEY_ESCAPE: char = '\u{001B}';

/// Per-Word-token decision (Component 3c-2). Observe-only — `would-correct`
/// is a *proposal*, not an injection. `outcome` is the full
/// [`DecisionOutcome`] tagged enum (`would_correct` / `leave_alone` with
/// reason). `decide_time_ms` is the scoring + decision cost; latency from
/// the triggering keystroke is no longer single-valued under the new
/// per-token-seal model (replays can re-fire).
#[derive(Serialize, Clone)]
struct DecisionPayload {
    outcome: DecisionOutcome,
    active_tier: ConfidenceTier,
    decide_time_ms: f64,
    decision_version: u32,
}

/// The capital-only lane (`proper_forms`): a table word typed entirely in
/// lowercase gets its capital form offered. Counted so every table word reconciles
/// to exactly one outcome. `None` for anything else, including a word the user
/// Kept lowercase (teach-back is the one opt-out).
fn capital_only_lane(
    inner: &str,
    lexicon: &Lexicon,
    funnel: &mut Funnel,
) -> Option<&'static str> {
    correction_engine::proper_forms::canonical(inner)?;
    funnel.case_matched += 1;
    match correction_engine::capital_fix(inner) {
        None => {
            funnel.case_cased += 1;
            None
        }
        Some(_) if lexicon.is_learned(inner) => {
            funnel.case_kept += 1;
            None
        }
        Some(c) => {
            funnel.case_proposed += 1;
            Some(c)
        }
    }
}

/// The bubble's highlighted letters. A fix that changes only capitals has no
/// letter edit, so mark the letters whose case changes; otherwise the usual
/// case-independent alignment.
fn highlight_indices(typed: &str, target: &str) -> Vec<usize> {
    if typed != target && typed.eq_ignore_ascii_case(target) {
        return typed
            .chars()
            .zip(target.chars())
            .enumerate()
            .filter(|(_, (a, b))| a != b)
            .map(|(i, _)| i)
            .collect();
    }
    correction_engine::corrected_target_indices(&typed.to_lowercase(), &target.to_lowercase())
}

/// Re-apply the user's capitalisation pattern to a (lowercase) correction
/// target, so a fix never changes their casing: `Teh → The`, `WAHT → WHAT`,
/// `teh → the`. All-caps (2+ letters) → upper; leading capital → capitalise the
/// first letter; otherwise verbatim. Case is read from the RAW typed word.
fn match_source_case(typed_raw: &str, target_lower: &str) -> String {
    let letters: Vec<char> = typed_raw.chars().filter(|c| c.is_alphabetic()).collect();
    let all_caps = letters.len() >= 2 && letters.iter().all(|c| c.is_uppercase());
    if all_caps {
        return target_lower.to_uppercase();
    }
    let leading_cap = typed_raw.chars().next().is_some_and(|c| c.is_uppercase());
    if leading_cap {
        let mut out = String::new();
        let mut chars = target_lower.chars();
        if let Some(f) = chars.next() {
            out.extend(f.to_uppercase());
        }
        out.push_str(chars.as_str());
        return out;
    }
    target_lower.to_string()
}

/// The "contraction filter" (locked principle): TypeAssist owns idiosyncratic
/// MOTOR garbles, not missing apostrophes / contractions / possessives — that's
/// Auto-Correct's job. Returns true for an apostrophe-only fix so the engine
/// suppresses it: the target has an apostrophe AND, with apostrophes removed and
/// case-folded, it equals the typed form (a pure apostrophe insert, `dont → don't`,
/// `todays → today's`) or the typed form + `s` (possessive completion, `key' →
/// key's`). A genuine motor garble in an apostrophe word (`doens't → doesn't`,
/// the letters differ by a transposition) is NOT suppressed.
fn is_apostrophe_fix(typed: &str, target: &str) -> bool {
    if !target.contains('\'') {
        return false;
    }
    let strip = |s: &str| -> String {
        s.chars()
            .filter(|&c| c != '\'')
            .flat_map(|c| c.to_lowercase())
            .collect()
    };
    let st = strip(typed);
    let sg = strip(target);
    st == sg || sg == format!("{st}s")
}

/// Emission wrapper for an anchor snapshot. The pure
/// [`correction_engine::AnchorsSnapshot`] is kept minimal for tests; this
/// adds the current line buffer so the panel can render text-now-at-span
/// without doing its own keystroke book-keeping.
#[derive(Serialize, Clone)]
struct AnchorEmitPayload<'a> {
    anchors: &'a [correction_engine::SpanAnchor],
    void_count: u32,
    current_line: String,
}

fn anchor_emit_payload<'a>(
    snap: &'a correction_engine::AnchorsSnapshot,
    line: &[char],
) -> AnchorEmitPayload<'a> {
    AnchorEmitPayload {
        anchors: &snap.anchors,
        void_count: snap.void_count,
        current_line: line.iter().collect(),
    }
}

/// Current wall-clock in ms since the Unix epoch. Saturating to 0 keeps
/// the resolver's debounce arithmetic well-defined if the clock query
/// ever fails (it shouldn't, but the engine is long-lived).
fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// **Capture-integrity funnel** (CLAUDE.md Principle #7 — capture integrity
/// is observable, not assumed). Cumulative per-session counters at each
/// pipeline boundary so the conversion ratio between adjacent stages is
/// auditable: `received → accepted → sealed → verdict → observe → save`.
/// A break in any ratio localises a silent drop. Task-local — reset each
/// engine session; not persisted.
#[derive(Debug, Default)]
struct Funnel {
    /// L1: raw Key/Backspace events received from the sidecar.
    keystrokes_received: u64,
    /// **L1 capture loss made visible (Principle #7).** Non-backspace
    /// auto-repeat keyDowns the adapter dropped (it emits a text key once, on
    /// keyUp, so held-key repeats are lost). This is NOT part of `received` —
    /// these never reached the pipeline. A healthy run keeps this ~0; a climbing
    /// count means held *letter* keys are dropping in real use (held backspace
    /// is already forwarded, so it never lands here). It exists so the drop is
    /// counted, not silent.
    autorepeat_dropped: u64,
    /// After filtering (modifier/Cmd-Ctrl drops, non-text nav, pause).
    keystrokes_accepted: u64,
    /// Fresh Word/Acronym seals (a new anchor registered). Replay re-seals
    /// are NOT counted (they re-tokenise existing content), so this is the
    /// distinct-word count.
    tokens_sealed: u64,
    /// Admitted to the C5c **motor ledger** — every fresh, motor-evidenced
    /// sealed word (known included). The stage between sealing and the
    /// motor verdict; the gate is just motor evidence (no lexicon Known-skip),
    /// so `admitted ≈ sealed` minus paste / zero-dwell. (Principle #7: the
    /// new boundary is observable.)
    records_admitted: u64,
    /// 5a verdicts emitted (from the MOTOR ledger), by outcome (revisable: a
    /// record can re-resolve, so totals can exceed `tokens_sealed`). The motor
    /// ledger is candidate-agnostic, so `corr_sug` is always 0 here.
    v_kept: u64,
    v_corr_sug: u64,
    v_corr_oth: u64,
    v_abandoned: u64,
    /// 5c char-level observations folded into the motor map.
    motor_kept: u64,
    motor_slip: u64,
    /// Successful `motor_map.json` flushes.
    motor_saves: u64,
    /// 5d word-pattern store: of the `CorrectedToOther` verdicts the store
    /// sees, how many were recorded as a `typed→target` pattern vs skipped
    /// (semantic rewrite / no-op / no recoverable post-edit text). The two
    /// reconcile against `v_corr_oth` (Principle #7: this stage drops data —
    /// the rewrite filter — so the drop is counted, not silent).
    word_patterns_observed: u64,
    word_pattern_skipped: u64,
    /// Successful `word_patterns.json` flushes.
    word_pattern_saves: u64,
    /// M3 correction Step 1 (Principle #7: a live correction is an action on
    /// the user's text — it must never be silent). `applied` counts injections
    /// fired from the manual allow-list; `undone` counts Escape teach-stops
    /// that reverted one. A healthy run reconciles `undone ≤ applied`.
    corrections_applied: u64,
    corrections_undone: u64,
    /// Per-pattern bubble-outcome capture integrity (Principle #7). `o_events`
    /// is bumped at each bubble site INDEPENDENTLY of the store write;
    /// `o_recorded` only when `WordPatternStore::record_outcome` actually
    /// recorded. They must reconcile — a disagreement means an outcome call
    /// stopped landing and the store is flagged untracked (never a false zero).
    o_events: OutcomeCounts,
    o_recorded: OutcomeCounts,
    /// Learned-lexicon persistence integrity (Principle #7). `lex_confirmed` is
    /// the in-memory Confirmed count and `lex_persisted` the count last written
    /// to (or restored from) `learned_lexicon.json`; both are stamped by
    /// [`lexicon_integrity_check`] just before a dump and must agree. `lex_saves`
    /// counts successful flushes, `lex_save_errors` failed ones, `lex_restored`
    /// the words re-seated at startup.
    lex_confirmed: u64,
    lex_persisted: u64,
    lex_saves: u64,
    lex_save_errors: u64,
    lex_restored: u64,
    /// **M3 autocorrect coexistence — "Watch Dog Not Attack Dog" (Principle
    /// #7).** Times Jordan stood down on a host-redundant (common) suggestion
    /// because he behaviourally sensed an active competing corrector
    /// ([`CompetitorSense`]). A deliberate, visible drop — a suggestion the
    /// engine WOULD have surfaced but withheld so it doesn't double-correct the
    /// host. Idiosyncratic fixes are never counted here (they always fire).
    competitor_deferred: u64,
    /// **TF-08 host-scoped suppression (Principle #7).** Times Jordan went
    /// watch-only on a would-fire suggestion because L1 reported the focused field
    /// as an injection dead zone (Safari web/contenteditable on Intel — phantom AX
    /// caret; a synthetic fix can't land). A deliberate, visible drop: the engine
    /// WOULD have surfaced the bubble but withheld it (no cue) rather than garble
    /// the field. Kept observing/learning regardless. Distinct from
    /// `competitor_deferred` (host-redundant deferral); the dead zone withholds
    /// ALL fixes, not just redundant ones.
    dead_zone_suppressed: u64,
    /// **TF-08b weld suppression (Principle #7).** Times Jordan withheld a
    /// would-fire suggestion because it was **length-changing** (`len(typed) !=
    /// len(target)`) **in a web/contenteditable host** (L1 `WebHost`) — the exact
    /// case that welds when the host's own autocorrect shrinks the word before
    /// accept. A deliberate, visible drop: the bubble is withheld (no cue) and the
    /// word ceded to the host rather than garbled. Distinct from
    /// `competitor_deferred`: this needs no sensed competitor and gates on the
    /// length-delta, not host-redundancy. Same-length slips and native-app slips
    /// never land here.
    weld_suppressed: u64,
    /// **Capital-only words (Principle #7).** Every sealed word that is a
    /// capital-only table word (`proper_forms`) lands in exactly one bucket:
    /// `proposed` (typed all-lowercase, a capital fix proposed by the lane, before
    /// the Corrections switch and suppressions), `kept` (the user
    /// Kept it lowercase — never offered), or `cased` (already right, ALL CAPS or
    /// mixed — left alone). `matched = proposed + kept + cased`, reconciled in the
    /// dump (`CASE_FIX_INTEGRITY_BROKEN`). Counts only; never the word.
    case_matched: u64,
    case_proposed: u64,
    case_kept: u64,
    case_cased: u64,
    /// Capital-only bubbles actually shown (after the Corrections switch and every
    /// suppression). `shown <= proposed`; the gap is withheld, not lost.
    case_shown: u64,
    /// **L1 space-drop detection (Principle #7, QA-15 Step 1 — observe-only).**
    /// `space_observed` is the latest cumulative space-keyDown total the L1 tap
    /// reported ([`InputEvent::SpaceObserved`]); `space_accepted` is the spaces
    /// the engine actually received as Key events. The tap sees a space keyDown
    /// even when its text key (emitted on keyUp) is lost, so a persistent
    /// shortfall of accepted spaces is a dropped space — the Google-Docs weld.
    /// `space_drops_suspected` is the cumulative settled shortfall (it only ever
    /// rises). Counts only; never content. **Drives no behaviour** — it flags.
    space_observed: u64,
    space_accepted: u64,
    space_drops_suspected: u64,
    /// Session start (ms since epoch), stamped at task spawn.
    /// Words still waiting for a verdict when their line was cleared, and how
    /// many of those were intact and counted toward the day.
    clear_unverdicted: u64,
    clear_counted: u64,
    session_started_ms: u64,
}

impl Funnel {
    fn new(now: u64) -> Self {
        Self {
            session_started_ms: now,
            ..Default::default()
        }
    }

    /// The engine received one space Key from the sidecar (QA-15 reconciliation).
    fn note_space_accepted(&mut self) {
        self.space_accepted += 1;
    }

    /// The L1 tap reports it has observed `total` space keyDowns. Updates the
    /// running totals and returns the new cumulative suspected-drop count **iff a
    /// not-yet-flagged drop just became evident** (so the caller logs
    /// `SPACE_DROP_SUSPECTED` once per real drop), else `None`.
    ///
    /// One space may be legitimately in flight — its keyDown seen here but its
    /// text key (keyUp) not yet processed — so the *settled* shortfall tolerates a
    /// single in-flight press. Because a lost space is never recovered, the
    /// settled shortfall is monotonic non-decreasing, so it doubles as the
    /// cumulative drop count. `saturating_sub` keeps it sound if a `SpaceObserved`
    /// marker itself is lost (accepted momentarily ahead of observed).
    fn note_space_observed(&mut self, total: u64) -> Option<u64> {
        self.space_observed = self.space_observed.max(total);
        let settled = self
            .space_observed
            .saturating_sub(1) // tolerate one in-flight space
            .saturating_sub(self.space_accepted);
        if settled > self.space_drops_suspected {
            self.space_drops_suspected = settled;
            Some(settled)
        } else {
            None
        }
    }

    /// Emit the structured funnel line to the log. Same output for both
    /// callers (the Cmd+Shift+F chord and the 60s auto-dump).
    fn dump(&self) {
        if self.case_matched != self.case_proposed + self.case_kept + self.case_cased {
            tracing::warn!(
                "CASE_FIX_INTEGRITY_BROKEN matched={} offered={} kept={} cased={}",
                self.case_matched,
                self.case_proposed,
                self.case_kept,
                self.case_cased
            );
        }
        tracing::info!(
            "FUNNEL_DUMP {{ c_keystrokes_received: {}, c_autorepeat_dropped: {}, \
             c_keystrokes_accepted: {}, \
             c_tokens_sealed: {}, c_records_admitted: {}, c_verdicts_resolved: {{kept: {}, \
             corr_sug: {}, corr_oth: {}, abandoned: {}}}, c_motor_observations: {{kept: {}, \
             slip: {}}}, c_motor_saves: {}, c_word_patterns: {{observed: {}, skipped: {}}}, \
             c_word_pattern_saves: {}, c_corrections: {{applied: {}, undone: {}}}, \
             c_line_clear_words: {{unverdicted: {}, counted: {}}}, \
             c_competitor_deferred: {}, c_dead_zone_suppressed: {}, \
             c_weld_suppressed: {}, c_case_fix: {{matched: {}, proposed: {}, kept: {}, \
             cased: {}, shown: {}}}, c_space: {{observed: {}, accepted: {}, \
             drops_suspected: {}}}, c_outcomes_events_vs_recorded: {{shown: {}/{}, accepted: {}/{}, \
             self_matched: {}/{}, undone: {}/{}}}, c_lexicon: {{confirmed: {}, persisted: {}, saves: {}, \
             save_errors: {}, restored: {}}}, session_started_at: {} }}",
            self.keystrokes_received,
            self.autorepeat_dropped,
            self.keystrokes_accepted,
            self.tokens_sealed,
            self.records_admitted,
            self.v_kept,
            self.v_corr_sug,
            self.v_corr_oth,
            self.v_abandoned,
            self.motor_kept,
            self.motor_slip,
            self.motor_saves,
            self.word_patterns_observed,
            self.word_pattern_skipped,
            self.word_pattern_saves,
            self.corrections_applied,
            self.corrections_undone,
            self.clear_unverdicted,
            self.clear_counted,
            self.competitor_deferred,
            self.dead_zone_suppressed,
            self.weld_suppressed,
            self.case_matched,
            self.case_proposed,
            self.case_kept,
            self.case_cased,
            self.case_shown,
            self.space_observed,
            self.space_accepted,
            self.space_drops_suspected,
            self.o_events.shown,
            self.o_recorded.shown,
            self.o_events.accepted,
            self.o_recorded.accepted,
            self.o_events.self_matched,
            self.o_recorded.self_matched,
            self.o_events.undone,
            self.o_recorded.undone,
            self.lex_confirmed,
            self.lex_persisted,
            self.lex_saves,
            self.lex_save_errors,
            self.lex_restored,
            self.session_started_ms,
        );
    }

    /// Zero every counter and restamp the run start — closes a measurement
    /// run and opens a fresh one (Principle #7: counters reconciled **per
    /// run**, never conflated across runs). Logs a `FUNNEL_RESET` marker so
    /// run boundaries are visible when reconstructing from the log. Called
    /// by the explicit dump chord (after the dump) and the reset chord.
    fn reset(&mut self, now: u64) {
        *self = Funnel::new(now);
        tracing::info!("FUNNEL_RESET — counters zeroed, new run from {}", now);
    }
}

/// **EASILY-FLIPPED CONSTANT — placeholder (decision iii).** Host-redundant
/// footprints required before Jordan stands down on the common lane. N=2 so a
/// single stray correction (a one-off self-fix) never trips deferral; small
/// enough to engage quickly when a host corrector is genuinely active.
const COMPETITOR_EVIDENCE_THRESHOLD: u32 = 2;

/// **EASILY-FLIPPED CONSTANT — placeholder (decision iii).** Idle gap with no
/// fresh footprint after which the competitor is treated as gone: Jordan
/// re-arms and fires common fixes again. ~45s — long enough to span the pauses
/// of a slow-typing user mid-paragraph, short enough that toggling the host
/// corrector off is felt within a sentence or two.
const COMPETITOR_REARM_IDLE_MS: u64 = 45_000;

/// **Watch Dog Not Attack Dog (M3 autocorrect coexistence).** Jordan's purely
/// *behavioural* sense of whether another corrector (a host app's autocorrect)
/// is actively fixing words right now. He never reads the app's or system's
/// autocorrect switch (content-blind, Principle #8); he senses a competitor by
/// **footprint** — a `CorrectedToOther` in the host-redundant lane that he did
/// **not** cause (an external agent made a common fix). His own accepts can't be
/// footprints: their injected echo is dropped before the pipeline
/// (`pending_echo`), so they never resolve `CorrectedToOther`.
///
/// After [`COMPETITOR_EVIDENCE_THRESHOLD`] footprints he *defers* on
/// host-redundant (common) suggestions **only**; idiosyncratic fixes always
/// fire (his core value — never suppressed). He re-arms when the competitor goes
/// quiet ([`Self::decay`], ~45s idle) or on app/focus change ([`Self::reset`]).
///
/// **Global, not per-app** (decision ii): a single counter reset on focus
/// change, so **no app identity is ever held or persisted** — the strongest
/// Principle #8 posture. Cost: returning to an autocorrect app re-fires up to
/// N common bubbles before re-deferring (fail-toward-firing, accepted).
///
/// **Output-only:** this gates whether Jordan *suggests*, never what he
/// *learns* — the motor ledger / word-patterns learn from all ambient
/// resolution regardless (`tick_resolver`, the motor pass).
#[derive(Debug, Default)]
struct CompetitorSense {
    /// Footprints sensed in the current armed window. Saturates; zeroed by
    /// [`Self::decay`] (idle re-arm) or [`Self::reset`] (focus change).
    evidence: u32,
    /// Wall-clock (ms) of the most recent footprint; drives idle re-arm.
    last_footprint_ms: u64,
}

impl CompetitorSense {
    /// A competing corrector just made a host-redundant fix Jordan didn't
    /// cause. Bumps evidence and stamps the time.
    fn note_footprint(&mut self, now: u64) {
        self.evidence = self.evidence.saturating_add(1);
        self.last_footprint_ms = now;
    }

    /// True when a competitor is currently sensed: enough footprints AND the
    /// last one within the re-arm window. Pure read (always fresh) — the time
    /// guard means deferral lapses the instant the window passes, even before
    /// [`Self::decay`] zeroes the counter.
    fn is_deferring(&self, now: u64) -> bool {
        self.evidence >= COMPETITOR_EVIDENCE_THRESHOLD
            && now.saturating_sub(self.last_footprint_ms) < COMPETITOR_REARM_IDLE_MS
    }

    /// Re-arm if the competitor has gone quiet: once a full idle window passes
    /// with no footprint, zero the evidence so a fresh competitor must clear
    /// the threshold again (preserves the N-footprint hysteresis across quiet
    /// gaps). Called from the 1s watchdog. Idempotent.
    fn decay(&mut self, now: u64) {
        if self.evidence > 0
            && now.saturating_sub(self.last_footprint_ms) >= COMPETITOR_REARM_IDLE_MS
        {
            self.evidence = 0;
        }
    }

    /// Hard reset on app/focus change — a new app may have a different
    /// corrector regime, so re-arm immediately (fail toward firing).
    fn reset(&mut self) {
        self.evidence = 0;
        self.last_footprint_ms = 0;
    }
}

// ---- Component 5c motor-map persistence paths + cadence --------------------
//
// The L4 crate is deliberately path-agnostic (it stays portable); the host
// resolves the concrete `~/.typeassist/...` locations here. macOS-only for
// now, so HOME is sufficient — a Windows adapter would resolve differently.

/// `~/.typeassist`, or `None` if HOME is unset (the map then runs in-memory
/// only — no durable file this session).
///
/// `TYPEASSIST_DATA_DIR` overrides the location outright. This is the
/// **dev-safety valve**: a dev build can be pointed at a scratch folder so it
/// never writes the same files as an installed release build (two writers on
/// the same recovery data is a Principle #6/#8 hazard). Unset in normal use, so
/// the default `~/.typeassist` is unchanged.
pub(crate) fn data_dir() -> Option<PathBuf> {
    typeassist_dir()
}

fn typeassist_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("TYPEASSIST_DATA_DIR") {
        return Some(PathBuf::from(dir));
    }
    std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".typeassist"))
}

/// `~/.typeassist/motor_map.json` — the live, periodically-saved map.
fn motor_map_path() -> Option<PathBuf> {
    typeassist_dir().map(|d| d.join("motor_map.json"))
}

/// TF-08 / TF-08b — read a boolean toggle from `~/.typeassist/inject_config`, HERE
/// (engine-side) rather than in the L1 adapter: the engine owns the data dir
/// authoritatively (same `typeassist_dir()` it reads `allow_list`/`word_patterns`
/// from), whereas a faceless sidecar's spawned `HOME` need not match where the user
/// wrote the file — the bug that left TF-08b's `emit` stuck false. Absent key /
/// missing file / no HOME returns `default`. Read only when a suppression is
/// otherwise in hand (the callers short-circuit), so the file touch is rare, never
/// per-keystroke.
fn inject_config_bool(key: &str, default: bool) -> bool {
    let Some(dir) = typeassist_dir() else {
        return default;
    };
    let Ok(text) = std::fs::read_to_string(dir.join("inject_config")) else {
        return default;
    };
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            if k.trim() == key {
                return matches!(v.trim(), "on" | "1" | "true" | "yes");
            }
        }
    }
    default
}

/// TF-08b weld-suppression toggle (`weld_suppress`). **Default on** for 0.3.1 —
/// `weld_suppress=off` reproduces the weld for A/B.
fn weld_suppress_enabled() -> bool {
    inject_config_bool("weld_suppress", true)
}

/// TF-08 Intel+Safari dead-zone toggle (`suppress`). **Default on** for 0.3.1 —
/// `suppress=off` disables the dead-zone watch-only for A/B.
fn dead_zone_suppress_enabled() -> bool {
    inject_config_bool("suppress", true)
}

/// macOS Accessibility trust — a pure, no-prompt read of `AXIsProcessTrusted()`.
/// The main app process is its OWN responsible process, so this reflects the
/// same app-level grant the spawned sidecar inherits. Used only for the
/// first-run decision; the sidecar remains the authoritative capture-time check.
#[cfg(target_os = "macos")]
pub fn accessibility_granted() -> bool {
    #[link(name = "ApplicationServices", kind = "framework")]
    extern "C" {
        fn AXIsProcessTrusted() -> bool;
    }
    // SAFETY: AXIsProcessTrusted takes no args, has no side effects, and never
    // prompts (unlike AXIsProcessTrustedWithOptions with the prompt option).
    unsafe { AXIsProcessTrusted() }
}
#[cfg(not(target_os = "macos"))]
pub fn accessibility_granted() -> bool {
    false
}

/// First run = a fresh install with nothing to resume: **no learning data**
/// (`motor_map.json` absent) **and no Accessibility grant**. Either one present
/// ⇒ an existing user, so capture starts immediately and onboarding is skipped.
///
/// Deliberately narrow (product decision): `motor_map.json` OR
/// `AXIsProcessTrusted()`, NOT "any file under `~/.typeassist`" — a stray empty
/// dir or a lone config file must not suppress a genuine first-run onboarding.
/// This is the single source of truth for both the setup spawn-defer decision
/// and the `is_first_run` command the webview reads, so the two can't disagree.
pub fn is_first_run() -> bool {
    // Delete everything asks for a first launch again, grant or no grant.
    if typeassist_dir().is_some_and(|d| d.join(crate::backup::ONBOARDING_PENDING_FILE).exists()) {
        return true;
    }
    let has_learning_data = motor_map_path().map(|p| p.exists()).unwrap_or(false);
    !has_learning_data && !accessibility_granted()
}

/// `~/.typeassist/word_patterns.json` — the live word-pattern store (C5d),
/// its OWN file beside the motor map. Deliberately NOT under `snapshots/`:
/// the Practice-trend reader loads every file there as a `MotorMap`, so a
/// differently-shaped file in that directory would break it.
fn word_patterns_path() -> Option<PathBuf> {
    typeassist_dir().map(|d| d.join("word_patterns.json"))
}

const KEEP_GUESS_LEDGER: bool = cfg!(debug_assertions);

/// `~/.typeassist/guess_accuracy.json` — the observe-only guesser accuracy
/// scoreboard (M3 accuracy-gated suggestion work, Phase 1). Its OWN file beside
/// the word-pattern store; measurement only, never read back into correction.
pub(crate) fn guess_accuracy_path() -> Option<PathBuf> {
    if !KEEP_GUESS_LEDGER {
        return None; // release builds never write the word scoreboard
    }
    typeassist_dir().map(|d| d.join("guess_accuracy.json"))
}

/// `~/.typeassist/snapshots` — the daily dated archive directory.
fn snapshots_dir() -> Option<PathBuf> {
    typeassist_dir().map(|d| d.join("snapshots"))
}

/// `~/.typeassist/word_freq.json` — the local vocabulary tally (C5e),
/// observe-only, privacy-gated to `is_known` words. Its OWN file beside the
/// motor map (counts only — no order, no context).
fn word_freq_path() -> Option<PathBuf> {
    typeassist_dir().map(|d| d.join("word_freq.json"))
}

/// `~/.typeassist/learned_lexicon.json` — the Confirmed words of the
/// `LexiconProposer`, persisted so a word the user has confirmed stays known
/// across restarts. Counts as learned data: backed up, restored and deleted
/// with the other stores (see `backup.rs`). Words are kept indefinitely — a word
/// is a fact, not a habit, so it does not decay.
fn learned_lexicon_path() -> Option<PathBuf> {
    typeassist_dir().map(|d| d.join(crate::backup::LEARNED_LEXICON_FILE))
}

/// `~/.typeassist/word_freq_snapshots` — the word-tally's daily dated archive.
/// Deliberately its OWN directory, NOT under `snapshots/`: the Practice-trend
/// reader loads every file in `snapshots/` as a `MotorMap`, so a differently-
/// shaped file there would break it (same rule as `word_patterns_path`).
fn word_freq_snapshots_dir() -> Option<PathBuf> {
    typeassist_dir().map(|d| d.join("word_freq_snapshots"))
}

/// `~/.typeassist/allow_list.json` — the manual correction allow-list + master
/// gate (M3 correction Step 1). The engine task is its sole writer; the UI
/// reads it read-only. Its own file beside the learning stores — it is config,
/// not learned data. `None` when HOME is unset (corrections then run from an
/// in-memory default that ships dark, so nothing fires).
fn allow_list_path() -> Option<PathBuf> {
    typeassist_dir().map(|d| d.join("allow_list.json"))
}

/// `~/.typeassist/shadow_suggestions.log` — the **live dry-run** shadow log
/// (M3 observe-only). Whenever the classifier WOULD surface a suggestion for a
/// just-sealed word, one line is appended here; **nothing is applied to the
/// user's text.** A tail-able diagnostic so the builder can type and watch what
/// the engine *would* have suggested in real time. Honors `TYPEASSIST_DATA_DIR`.
/// `None` when HOME is unset. (No new privacy surface: the same `typed → target`
/// pairs already live in `word_patterns.json`.)
fn shadow_log_path() -> Option<PathBuf> {
    typeassist_dir().map(|d| d.join("shadow_suggestions.log"))
}

/// Per-event tallies used to reconcile bubble-outcome capture (see
/// [`Funnel::o_events`]). Text-free counts.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct OutcomeCounts {
    shown: u64,
    accepted: u64,
    self_matched: u64,
    undone: u64,
}

impl OutcomeCounts {
    fn bump(&mut self, e: OutcomeEvent) {
        match e {
            OutcomeEvent::Shown => self.shown += 1,
            OutcomeEvent::Accepted => self.accepted += 1,
            OutcomeEvent::SelfMatched => self.self_matched += 1,
            OutcomeEvent::Undone => self.undone += 1,
        }
    }
}

/// Whether a bubble pair can be recorded as an outcome (mirrors the store's own
/// guard so a legitimate skip is never mistaken for a broken call).
fn outcome_pair_recordable(typed: &str, target: &str) -> bool {
    let (t, g) = (normalize_word(typed), normalize_word(target));
    !t.is_empty() && !g.is_empty() && t != g && !is_blocked_word(&t) && !is_blocked_word(&g)
}

/// Count one bubble event at its site (the independent side of the reconcile)
/// and record it on the pattern store (the other side).
fn record_pattern_outcome(
    store: &mut WordPatternStore,
    funnel: &mut Funnel,
    event: OutcomeEvent,
    typed: &str,
    target: &str,
    now: u64,
) {
    if !outcome_pair_recordable(typed, target) {
        return;
    }
    funnel.o_events.bump(event);
    if store.record_outcome(event, typed, target, now) {
        funnel.o_recorded.bump(event);
    }
}

/// `Some(description)` when the independent event counts and the store's recorded
/// counts disagree — i.e. an outcome-recording call stopped landing.
fn outcome_mismatch(events: &OutcomeCounts, recorded: &OutcomeCounts) -> Option<String> {
    (events != recorded).then(|| format!("events={events:?} recorded={recorded:?}"))
}

/// Reconcile at the funnel-dump cadence. On a mismatch, flag the store so every
/// outcome reads **untracked** (never a false 0) and warn loudly. Returns whether
/// it flagged.
fn outcome_integrity_check(funnel: &Funnel, store: &mut WordPatternStore, now: u64) -> bool {
    match outcome_mismatch(&funnel.o_events, &funnel.o_recorded) {
        Some(d) => {
            tracing::warn!("OUTCOME_INTEGRITY_BROKEN {d} — pattern outcomes now read untracked");
            store.flag_outcomes_broken(now);
            true
        }
        None => false,
    }
}

/// LOCAL bubble debug log: one line per bubble that fires, with the exact
/// typed → suggested pair, lane/tier, evidence and a timestamp. Written only
/// while debug logging is on (see [`crate::debug_logging`]).
///
/// One log line. `typed`/`target` are exactly what the bubble shows (user's
/// casing); `meta` carries the lane, tier, evidence and the raw lowercase target.
fn bubble_debug_line(now: u64, typed: &str, target: &str, meta: &str) -> String {
    format!("{now} bubble  {typed} -> {target}  {meta}\n")
}

fn log_bubble_debug(now: u64, typed: &str, target: &str, meta: &str) {
    let Some(dir) = typeassist_dir() else { return };
    let path = dir.join(crate::debug_logging::BUBBLE_LOG);
    crate::debug_logging::append(&path, &bubble_debug_line(now, typed, target, meta));
}

/// Minimum interval between live motor-map flushes when there are unsaved
/// observations. The watchdog checks every 1s; flushing at most this often
/// bounds force-quit data loss to ~this window while keeping disk writes
/// modest during continuous typing. See [`flush_motor_map`].
const MOTOR_FLUSH_INTERVAL_MS: u64 = LEARNING_FLUSH_INTERVAL_MS;

/// How often the learning stores (motor map, word patterns, vocabulary,
/// scoreboard, typing rhythm) are written while typing. Quit, backup and the
/// read commands flush at once; a force-quit loses at most this window.
const LEARNING_FLUSH_INTERVAL_MS: u64 = 30_000;

/// Idle gap after which the watchdog drops the live line buffer (+ caret +
/// anchors) and starts the next keystroke on a clean line.
///
/// The line buffer is a dead-reckoned mirror of the focused field, updated
/// only from keystrokes. An unobserved caret/content change — a mouse-click
/// reposition, Up/Down in a multi-line field, an app/field switch — can
/// desync it and leave a stale tail to the RIGHT of the caret, which turns
/// every later keystroke into a mid-line replay (the source of the
/// "edndd"-tail artifact cascade). We can't read the field to resync, but a
/// real pause is a safe moment to discard the stale buffer. Set well above
/// the resolver's Kept/Abandoned idle thresholds so pending verdicts resolve
/// first; the buffer is transient, so nothing persisted is lost (Principle
/// #8). This is the conservative half of the desync fix — the durable
/// focus-change/echo-robustness signals are the tracked Fix-B follow-up.
const LINE_IDLE_RESET_MS: u64 = 30_000;

/// Watchdog ticks between periodic `EVT_MOTOR_STABILITY` emits. The report
/// changes slowly, so 30 s keeps a passive consumer (debug panel) current
/// without spam; Practice pulls fresh on demand via the control command.
const MOTOR_STABILITY_EMIT_TICKS: u64 = 30;

/// How many weakest keys the [`StabilityReport`] preview carries (Practice
/// curriculum source). A handful is plenty — Practice shows a few at a time.
const WEAKEST_PREVIEW_N: usize = 8;

/// UTC civil date `(year, month, day)` from ms-since-epoch. Howard
/// Hinnant's `civil_from_days` — exact, branch-light, no date crate.
fn ymd_from_epoch_ms(ms: u64) -> (i64, u32, u32) {
    let days = (ms / 86_400_000) as i64;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365; // [0, 399]
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32; // [1, 31]
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32; // [1, 12]
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// Inverse of [`ymd_from_epoch_ms`] (midnight UTC) — `days_from_civil`.
/// Used to compare existing dated snapshots against the daily cadence.
fn epoch_ms_from_ymd(y: i64, m: u32, d: u32) -> u64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400; // [0, 399]
    let mp = if m > 2 { m as i64 - 3 } else { m as i64 + 9 }; // [0, 11]
    let doy = (153 * mp + 2) / 5 + d as i64 - 1; // [0, 365]
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy; // [0, 146096]
    let days = era * 146_097 + doe - 719_468;
    (days.max(0) as u64) * 86_400_000
}

/// `YYYY-MM-DD` for the snapshot filename stem.
pub(crate) fn snapshot_date(ms: u64) -> String {
    let (y, m, d) = ymd_from_epoch_ms(ms);
    format!("{y:04}-{m:02}-{d:02}")
}

/// The first day the accept record still keeps.
fn oldest_tap_day(now: u64) -> String {
    local_date(now.saturating_sub((accept_taps::RETENTION_DAYS - 1) * 86_400_000))
}

/// The local calendar date, `YYYY-MM-DD`.
pub(crate) fn local_date(ms: u64) -> String {
    let (y, m, d) = local_ymd_from_epoch_ms(ms);
    format!("{y:04}-{m:02}-{d:02}")
}

/// The machine's LOCAL UTC offset in seconds (east positive) for the instant
/// `epoch_ms`, via libc `localtime_r` → `tm_gmtoff`. DST-correct because the
/// offset is resolved *for that instant*. Falls back to `0` (UTC) if the clock
/// read fails — never panics on a date derivation. macOS-only (L5 app shell —
/// L2–L4 stay OS-agnostic); the non-macOS fallback keeps the workspace building.
#[cfg(target_os = "macos")]
fn local_utc_offset_secs(epoch_ms: u64) -> i64 {
    let t = (epoch_ms / 1000) as libc::time_t;
    // SAFETY: `localtime_r` writes the broken-down time into our stack `tm` and
    // returns a pointer to it (or null on failure). Both pointers are valid for
    // the call; we read `tm_gmtoff` only on the non-null (success) path.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let res = unsafe { libc::localtime_r(&t, &mut tm) };
    if res.is_null() {
        0
    } else {
        tm.tm_gmtoff as i64
    }
}
#[cfg(not(target_os = "macos"))]
fn local_utc_offset_secs(_epoch_ms: u64) -> i64 {
    0
}

/// LOCAL civil date `(year, month, day)` for an epoch-ms instant — the same
/// Hinnant math as [`ymd_from_epoch_ms`], but on the instant shifted into local
/// time so the day rolls at the user's **local midnight**, not UTC's. This is
/// the Today Words/Slip-rate tally boundary (v1.5 item 3).
///
/// Deliberately scoped to the display/tally path ONLY: the dated motor snapshots
/// ([`snapshot_date`], Principle #6 durable history) stay on UTC, so within a few
/// hours of midnight the Progress tally date and a motor-snapshot filename for
/// the "same" wall-clock day can differ by one. Accepted divergence — the two
/// serve different jobs (live daily rollup vs immutable history) and are never
/// joined on date.
fn local_ymd_from_epoch_ms(ms: u64) -> (i64, u32, u32) {
    let offset_ms = local_utc_offset_secs(ms) * 1000;
    let shifted = (ms as i64 + offset_ms).max(0) as u64;
    ymd_from_epoch_ms(shifted)
}

/// Parse a `YYYY-MM-DD.json` snapshot filename back to a civil date, or
/// `None` if it isn't one. Lets the cadence survive app restarts (seeded
/// from the newest file on disk rather than an in-memory-only timestamp).
fn parse_snapshot_date(filename: &str) -> Option<(i64, u32, u32)> {
    let stem = filename.strip_suffix(".json")?;
    let mut parts = stem.split('-');
    let y: i64 = parts.next()?.parse().ok()?;
    let m: u32 = parts.next()?.parse().ok()?;
    let d: u32 = parts.next()?.parse().ok()?;
    if parts.next().is_some() || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    Some((y, m, d))
}

// ---- Progress daily stats (Statistics tab) ---------------------------------
//
// A tiny append-only daily rollup the Progress view's Statistics tab reads:
// per calendar day, words typed + slips, split into coordination vs precision
// (see `slip_class`). This is the ONLY new persisted file — the motor map and
// word-pattern stores keep their existing formats untouched. Today's row
// updates live; past days are immutable once the calendar day rolls.

/// On-disk shape version for `progress_snapshots.json`.
const PROGRESS_SNAPSHOTS_VERSION: u32 = 1;

/// Minimum interval between live `progress_snapshots.json` writes when the
/// day's tally has unsaved increments. Matches the motor-map flush cadence so
/// "today" tracks within ~2s without churning the disk.
const PROGRESS_FLUSH_INTERVAL_MS: u64 = 2_000;

/// `~/.typeassist/progress_snapshots.json` — the append-only daily rollup.
fn progress_snapshots_path() -> Option<PathBuf> {
    typeassist_dir().map(|d| d.join("progress_snapshots.json"))
}

/// One calendar day's typing rollup, as persisted. `date` is `YYYY-MM-DD` in the
/// machine's **LOCAL** calendar (v1.5 item 3 — the day rolls at the user's local
/// midnight via [`local_ymd_from_epoch_ms`], so "Words today" matches the user's
/// wall clock). NOTE: this is the display/tally path only — the dated motor
/// snapshots ([`snapshot_date`]) stay UTC, so near midnight a progress row's date
/// and a same-day snapshot filename can differ by one (accepted; see
/// `local_ymd_from_epoch_ms`). `coord + precis == slips` always (every counted
/// slip classifies as exactly one).
#[derive(Debug, Clone, Serialize, Deserialize)]
struct DailyEntry {
    date: String,
    words: u64,
    slips: u64,
    coord: u64,
    precis: u64,
    /// Bubble scorecard counters (text-free tallies, local-day). `None` = the
    /// counter did not run that day (rows written before this existed) — NOT
    /// zero. A day written by a build that has them always carries `Some`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    bubbles_shown: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    accepted: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    self_matched: Option<u64>,
}

/// The file: a version tag + the accumulated daily history.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct ProgressSnapshots {
    version: u32,
    days: Vec<DailyEntry>,
}

/// In-memory tally for the CURRENT day. Increments live in `tick_resolver`; the
/// watchdog upserts it into the file and rolls it at the day boundary.
#[derive(Debug, Clone)]
struct DailyTally {
    /// Civil date this tally is for (the watchdog rolls it when `now` differs).
    date: (i64, u32, u32),
    words: u64,
    slips: u64,
    coord: u64,
    precis: u64,
    /// Bubble scorecard: bubbles displayed / accepted (Shift, injection
    /// succeeded) / ignored-then-retyped-exactly. DIVERGED is derived on read.
    bubbles_shown: u64,
    accepted: u64,
    self_matched: u64,
    /// Unwritten increments since the last flush — gates the periodic write.
    dirty: bool,
}

impl DailyTally {
    fn new(date: (i64, u32, u32)) -> Self {
        Self {
            date,
            words: 0,
            slips: 0,
            coord: 0,
            precis: 0,
            bubbles_shown: 0,
            accepted: 0,
            self_matched: 0,
            dirty: false,
        }
    }

    fn date_str(&self) -> String {
        let (y, m, d) = self.date;
        format!("{y:04}-{m:02}-{d:02}")
    }

    fn to_entry(&self) -> DailyEntry {
        DailyEntry {
            date: self.date_str(),
            words: self.words,
            slips: self.slips,
            coord: self.coord,
            precis: self.precis,
            bubbles_shown: Some(self.bubbles_shown),
            accepted: Some(self.accepted),
            self_matched: Some(self.self_matched),
        }
    }

    fn add_bubble_shown(&mut self) {
        self.bubbles_shown += 1;
        self.dirty = true;
    }

    fn add_accepted(&mut self) {
        self.accepted += 1;
        self.dirty = true;
    }

    fn add_self_matched(&mut self) {
        self.self_matched += 1;
        self.dirty = true;
    }

    /// Anything worth writing at a day rollover.
    fn has_data(&self) -> bool {
        self.words > 0 || self.slips > 0 || self.bubbles_shown > 0
    }

    /// A word landed (a `Kept` clean word, or a `CorrectedToOther` that also
    /// counts as a typed word). Bumps the slip-rate denominator.
    fn add_word(&mut self) {
        self.words += 1;
        self.dirty = true;
    }

    /// A motor slip resolved — record it under its class. The caller has
    /// already counted the word via [`Self::add_word`], so the two %s
    /// (coord / precis, each over `words`) sum to the slip rate.
    fn add_slip(&mut self, class: SlipClass) {
        self.slips += 1;
        match class {
            SlipClass::Coordination => self.coord += 1,
            SlipClass::Precision => self.precis += 1,
        }
        self.dirty = true;
    }
}

/// Read the accumulated daily history, or an empty list if absent/unparseable
/// (a missing file is the honest "no data yet" state, never an error).
fn read_progress_days(path: &Path) -> Vec<DailyEntry> {
    match std::fs::read(path) {
        Ok(bytes) => match serde_json::from_slice::<ProgressSnapshots>(&bytes) {
            Ok(s) => s.days,
            Err(e) => {
                // Corrupt file: move it aside (never wipe accumulated history)
                // and start empty, rather than silently dropping it.
                correction_engine::persist::quarantine_corrupt(path, e);
                Vec::new()
            }
        },
        Err(_) => Vec::new(),
    }
}

/// Seed the current-day tally from disk so a mid-day restart RESUMES today's
/// counts (Principle #6/#8 — never silently drop the morning's data on a
/// relaunch) instead of overwriting them with a fresh zero on the next flush.
fn load_daily_tally(path: Option<&Path>, now: u64) -> DailyTally {
    let mut tally = DailyTally::new(local_ymd_from_epoch_ms(now));
    let today = tally.date_str();
    if let Some(path) = path {
        if let Some(e) = read_progress_days(path)
            .into_iter()
            .find(|e| e.date == today)
        {
            tally.words = e.words;
            tally.slips = e.slips;
            tally.coord = e.coord;
            tally.precis = e.precis;
            // A pre-counter row (None) resumes at 0: from this build on, today's
            // counters are running, so 0 is honest from here.
            tally.bubbles_shown = e.bubbles_shown.unwrap_or(0);
            tally.accepted = e.accepted.unwrap_or(0);
            tally.self_matched = e.self_matched.unwrap_or(0);
        }
    }
    tally
}

/// Upsert the tally's day into the file, preserving every other day. Atomic
/// (temp + rename). Only the row for `tally.date` is replaced or appended —
/// past days are never mutated.
fn write_progress(path: &Path, tally: &DailyTally) -> std::io::Result<()> {
    let mut days = read_progress_days(path);
    let entry = tally.to_entry();
    match days.iter_mut().find(|e| e.date == entry.date) {
        Some(slot) => *slot = entry,
        None => days.push(entry),
    }
    days.sort_by(|a, b| a.date.cmp(&b.date)); // YYYY-MM-DD sorts chronologically
    let snap = ProgressSnapshots {
        version: PROGRESS_SNAPSHOTS_VERSION,
        days,
    };
    let json = serde_json::to_vec_pretty(&snap).map_err(std::io::Error::other)?;
    // Durable atomic write (temp → fsync → rename → fsync dir) so a crash can't
    // leave a zero-length or torn progress history.
    correction_engine::persist::durable_write(path, &json)
}

/// Watchdog-driven progress persistence + day rollover. On a calendar-day
/// change, finalize the (now-complete) old day — only if it had data, so empty
/// days never clutter the history — then open a fresh tally. Otherwise flush
/// today at most every [`PROGRESS_FLUSH_INTERVAL_MS`] when it has unsaved
/// increments. Returns `true` iff a write succeeded. On a rollover write
/// failure the old tally is kept (not reset) so the day retries next tick
/// rather than being silently lost.
fn tick_progress(
    tally: &mut DailyTally,
    path: Option<&Path>,
    now: u64,
    last_save_ms: &mut u64,
) -> bool {
    let today = local_ymd_from_epoch_ms(now);

    if today != tally.date {
        let mut wrote = false;
        if tally.has_data() {
            if let Some(path) = path {
                match write_progress(path, tally) {
                    Ok(()) => wrote = true,
                    Err(e) => {
                        tracing::warn!("progress rollover write failed: {e}");
                        return false; // keep old tally; retry before resetting
                    }
                }
            }
        }
        *tally = DailyTally::new(today);
        *last_save_ms = now;
        return wrote;
    }

    if !tally.dirty || now.saturating_sub(*last_save_ms) < PROGRESS_FLUSH_INTERVAL_MS {
        return false;
    }
    let Some(path) = path else {
        return false; // no durable file this session
    };
    match write_progress(path, tally) {
        Ok(()) => {
            *last_save_ms = now;
            tally.dirty = false;
            true
        }
        Err(e) => {
            tracing::warn!("progress snapshot write failed: {e}");
            false
        }
    }
}

/// How many well-sampled keys to pull from each historical snapshot when
/// building a trend. Large enough to cover any key the user might have
/// practiced (a stability report only carries gated, trustworthy keys).
const TREND_LOOKUP_N: usize = 64;

/// The menu-bar "capture stopped" icon:
/// the same hand glyph as the active state, with a diagonal slash composited
/// over it — the universal "off" look (like wifi-off). On and Off are one
/// identity differing only by the slash. Derived from `tray-icon.png` at
/// runtime (so it tracks whatever base art is dropped in) as a **template**
/// (alpha-only; macOS recolours it for the light/dark bar), so the alarm reads
/// by SHAPE, never colour — NEVER red (a11y + the no-deficit-framing rule).
///
/// The base hand is a *filled* glyph, so a same-colour slash drawn straight on
/// top would be invisible inside the silhouette (template tints everything one
/// colour). To make the slash read *through* the hand we carve a thin
/// transparent **gutter** around it and lay the slash line inside that gutter —
/// the groove + line is visible over filled and empty pixels alike.
fn capture_off_icon() -> tauri::image::Image<'static> {
    let base = tauri::include_image!("icons/tray-icon.png");
    let (w, h) = (base.width(), base.height());
    let n = w as f32; // square asset; width drives the slash geometry
    let mut rgba = base.rgba().to_vec();

    // Diagonal slash, top-right → bottom-left, inset from the edges. Geometry
    // scales with the asset so it holds if the art is dropped at another size.
    let inset = n * (7.0 / 44.0);
    let (ax, ay) = (n - inset, inset);
    let (bx, by) = (inset, n - inset);
    let slash = n * (4.5 / 44.0); // slash stroke width
    let gutter = slash * 1.9; // transparent groove width around the slash
    let seg_dist = |px: f32, py: f32| -> f32 {
        let (dx, dy) = (bx - ax, by - ay);
        let len2 = dx * dx + dy * dy;
        let t = (((px - ax) * dx + (py - ay) * dy) / len2).clamp(0.0, 1.0);
        let (qx, qy) = (ax + t * dx, ay + t * dy);
        ((px - qx).powi(2) + (py - qy).powi(2)).sqrt()
    };

    for y in 0..h {
        for x in 0..w {
            let px = x as f32 + 0.5;
            let py = y as f32 + 0.5;
            let d = seg_dist(px, py);
            let line_cov = (1.0 - (d - slash / 2.0)).clamp(0.0, 1.0); // the slash itself
            let gutter_cov = (1.0 - (d - gutter / 2.0)).clamp(0.0, 1.0); // the groove
            let i = ((y * w + x) * 4) as usize;
            // Carve the gutter out of the base alpha, then lay the slash back in.
            let a0 = rgba[i + 3] as f32 / 255.0;
            let carved = a0 * (1.0 - gutter_cov);
            let final_a = carved.max(line_cov);
            rgba[i + 3] = (final_a * 255.0) as u8;
        }
    }
    tauri::image::Image::new_owned(rgba, w, h)
}

fn tray_image(not_active: bool, dot: bool) -> tauri::image::Image<'static> {
    let base = if not_active {
        capture_off_icon()
    } else {
        tauri::include_image!("icons/tray-icon.png")
    };
    if dot {
        crate::attention::with_dot_space(base)
    } else {
        base
    }
}

/// Set the menu-bar icon, only touching the OS when what it shows changes
/// (tracked via `last` = `(not_active, attention board)`). Two glyphs — **On**
/// (`tray-icon.png`, the plain hand) and **Off** (the same hand + diagonal
/// slash, [`capture_off_icon`]) when capture is stopped — both **template**
/// images (monochrome, OS-recoloured), each with or without the blue attention
/// dot (see [`crate::attention`]).
fn apply_tray_icon<R: Runtime>(
    app: &AppHandle<R>,
    not_active: bool,
    board: Board,
    last: &mut Option<(bool, Board)>,
) {
    if last.as_ref() == Some(&(not_active, board.clone())) {
        return;
    }
    if let Some(tray) = app.tray_by_id("main-tray") {
        let _ = tray.set_icon(Some(tray_image(not_active, board.any())));
        let _ = tray.set_icon_as_template(true);
        attention::show(app, &tray, &board);
        *last = Some((not_active, board));
    }
}

/// One `(date, slip_rate)` sample in a key's [`PracticeTrend`] series.
#[derive(Serialize, Clone)]
struct TrendPoint {
    /// `YYYY-MM-DD` of the daily snapshot this point came from.
    date: String,
    /// Decayed slip rate for the key as of that snapshot, `[0,1]`.
    slip_rate: f32,
}

/// A single key's slip-rate trend across the daily snapshots. `points` holds
/// only the weeks where the key cleared the sample bar — so a sparse history is
/// honest rather than back-filled with invented numbers.
#[derive(Serialize, Clone)]
struct KeyTrend {
    key: char,
    points: Vec<TrendPoint>,
}

/// Payload for [`EVT_PRACTICE_TREND`].
#[derive(Serialize, Clone)]
struct PracticeTrend {
    keys: Vec<KeyTrend>,
    generated_at: u64,
}

/// Reconstruct a per-key slip-rate trend from the daily snapshot archives.
/// Loads each dated snapshot, reads its gated stability report, and records a
/// point for each requested key that the snapshot sampled well enough to trust.
/// Pure read of on-disk history — touches no live state. Returns an empty
/// series (no points) when the directory is missing or holds < 1 snapshot.
fn build_practice_trend(dir: Option<&Path>, keys: &[char], now: u64) -> PracticeTrend {
    let mut series: Vec<KeyTrend> = keys
        .iter()
        .map(|&key| KeyTrend {
            key,
            points: vec![],
        })
        .collect();

    if let Some(dir) = dir {
        // Collect dated snapshots oldest → newest so each series reads in time
        // order (the trend line is drawn left = older, right = newer).
        let mut dated: Vec<(u64, PathBuf, String)> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name();
                let s = name.to_str()?;
                let (y, m, d) = parse_snapshot_date(s)?;
                Some((epoch_ms_from_ymd(y, m, d), entry.path(), s.to_string()))
            })
            .collect();
        dated.sort_by_key(|(ms, _, _)| *ms);

        for (_, path, filename) in &dated {
            let Ok(snap) = MotorMap::load_from(path) else {
                continue;
            };
            // The gated weakest list is exactly "keys with a trustworthy slip
            // rate" — reuse it as the per-key lookup for this snapshot.
            let lookup: std::collections::HashMap<char, f32> = snap
                .stability_report(TREND_LOOKUP_N)
                .weakest
                .into_iter()
                .collect();
            let date = filename.strip_suffix(".json").unwrap_or(filename);
            for kt in &mut series {
                if let Some(&slip_rate) = lookup.get(&kt.key) {
                    kt.points.push(TrendPoint {
                        date: date.to_string(),
                        slip_rate,
                    });
                }
            }
        }
    }

    PracticeTrend {
        keys: series,
        generated_at: now,
    }
}

/// The newest dated snapshot in `dir`, as ms-since-epoch — `None` if the
/// directory is missing/empty or holds no parseable dated file.
fn most_recent_snapshot_ms(dir: &Path) -> Option<u64> {
    let mut best: Option<u64> = None;
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        let name = entry.file_name();
        if let Some((y, m, d)) = name.to_str().and_then(parse_snapshot_date) {
            let ms = epoch_ms_from_ymd(y, m, d);
            best = Some(best.map_or(ms, |b| b.max(ms)));
        }
    }
    best
}

/// Payload for [`EVT_LEXICON_PROPOSAL`]. `proposal: None` means the
/// proposal was retracted (its only contributing record rolled back
/// under C5a's revisable transitions).
#[derive(Serialize, Clone)]
struct LexiconProposalEvent {
    word: String,
    proposal: Option<correction_engine::LexiconProposal>,
}

/// Payload for [`EVT_LEARNING_PAUSED`]. Single field rather than a
/// bare bool so the JSON has a stable shape if future controls are
/// added (e.g. a reason string for "auto-paused" vs "manual").
#[derive(Serialize, Clone)]
struct LearningPausedEvent {
    paused: bool,
}

/// Payload for [`EVT_INPUT_PAUSED`]. Same shape as learning-paused so
/// the panel can treat the two echoes identically (different stores,
/// same listener style).
#[derive(Serialize, Clone)]
struct InputPausedEvent {
    paused: bool,
}

/// Payload for [`EVT_MOTOR_KEYSTROKE`]. Carries the per-keystroke
/// motor anomaly probe alongside identifying metadata so the panel
/// can render "what just happened" without needing to re-parse the
/// key event stream. `hand` / `finger` are `None` for keys outside
/// the touch-typing map (in which case `anomaly` is `None` too —
/// nothing to score).
#[derive(Serialize, Clone)]
struct MotorKeystrokeEvent {
    key: String,
    timestamp_ms: u64,
    dwell_ms: u32,
    hand: Option<volatility_map::Hand>,
    finger: Option<volatility_map::Finger>,
    anomaly: Option<behavioural_model::motor_baseline::KeystrokeAnomaly>,
}

/// Run the outcome resolver and surface every transition. **Two passes,
/// two ledgers, one shared verdict machine** (the C5c decoupling):
///
///   * **Decision pass (C5b).** Resolves the [`DecisionLedger`] — *unknown*
///     words only (gated by `should_log`). Applies transitions, broadcasts
///     `EVT_LOG_RECORD_UPDATED`, re-notes the lexicon proposer. The motor
///     map is NOT fed here.
///   * **Motor pass (C5c).** Resolves the [`MotorLedger`] — *every*
///     motor-evidenced word (known included), candidate-agnostic. Each
///     `Kept` / `CorrectedToOther` is folded into `motor_map` (the funnel's
///     verdict + observation counters live here, since this is the capture
///     pipeline Principle #7 reconciles). A `MotorRecord` never carries a
///     candidate, so every correction reads as a `CorrectedToOther` slip.
///
/// Each uses its own resolver instance (independent stability caches). Both
/// run on every anchor-affecting edit AND the idle watchdog. Live-map
/// persistence is NOT done here — [`flush_motor_map`] handles it on a timer.
#[allow(clippy::too_many_arguments)]
fn tick_resolver<R: Runtime>(
    app: &AppHandle<R>,
    resolver: &mut OutcomeResolver,
    motor_resolver: &mut OutcomeResolver,
    anchors: &AnchorTracker,
    line_buf: &[char],
    caret: usize,
    ledger: &mut DecisionLedger,
    motor_ledger: &mut MotorLedger,
    proposer: &mut LexiconProposer,
    motor_map: &mut MotorMap,
    word_freq: &mut WordFreq,
    prompted_capture_active: bool,
    word_patterns: &mut WordPatternStore,
    guess_ledger: &mut GuessLedger,
    funnel: &mut Funnel,
    tally: &mut DailyTally,
    bubbles: &mut BubbleLedger,
    competitor_sense: &mut CompetitorSense,
) {
    let now = now_ms();

    // Shadow reach, seal side (observe only): queue every motor record not yet
    // seen. Does no reach work on this thread.
    {
        let patterns: &WordPatternStore = word_patterns;
        let map: &MotorMap = motor_map;
        bubbles.reach.poll(motor_ledger, &|w| {
            shadow_suggestion(w, patterns, Lexicon::shared(), map).is_some()
        });
    }

    // --- Decision pass (C5b lexicon proposer): unknown words only. ---
    let dchanges = resolver.tick(now, anchors.anchors(), line_buf, caret, ledger.iter());
    for (record_id, outcome) in dchanges {
        tracing::info!("DECISION_VERDICT rid={} -> {:?}", record_id, outcome);
        if ledger.resolve_outcome(record_id, outcome) {
            // Write the `credited` slot BEFORE the emit so the panel sees the
            // right value on the same event. Kept → reflects the proposer's
            // pause state at note-time; non-Kept → None.
            let credited = if matches!(outcome, Outcome::Kept) {
                Some(!proposer.credit_paused())
            } else {
                None
            };
            ledger.set_credited(record_id, credited);
            if let Some(rec) = ledger.get(record_id).cloned() {
                let _ = app.emit(EVT_LOG_RECORD_UPDATED, rec.clone());
                emit_proposal_change(app, proposer, &rec);
            }
        }
    }

    // --- Motor pass (C5c motor map): EVERY motor-evidenced word. ---
    let mchanges =
        motor_resolver.tick(now, anchors.anchors(), line_buf, caret, motor_ledger.iter());
    for (record_id, outcome) in mchanges {
        tracing::info!("RESOLVE_OUTCOME rid={} -> {:?}", record_id, outcome);
        if motor_ledger.resolve_outcome(record_id, outcome) {
            // Funnel (Principle #7): a verdict was assigned in the capture
            // pipeline. Counts transitions, so revisions can tally > once.
            // Same-day stats (Statistics tab): a resolved word is one typed
            // word. Both Kept (clean) and CorrectedToOther (slipped) count
            // toward today's words — the slip-rate denominator. Like the funnel
            // these count verdict transitions, so a re-edited word can tally
            // more than once (a mild, documented bias while observe-only).
            match outcome {
                Outcome::Kept => {
                    funnel.v_kept += 1;
                    tally.add_word();
                }
                Outcome::CorrectedToSuggestion => funnel.v_corr_sug += 1,
                Outcome::CorrectedToOther => {
                    funnel.v_corr_oth += 1;
                    tally.add_word();
                }
                Outcome::Abandoned => funnel.v_abandoned += 1,
                Outcome::Pending => {}
            }
            if let Some(rec) = motor_ledger.get(record_id).cloned() {
                // Fold the outcome into the motor map (observe-and-store
                // only; the kill-switch stays off).
                let report = match outcome {
                    Outcome::Kept => {
                        // C5e local vocabulary tally (observe-only, privacy-
                        // gated): a Kept word is clean, left-in vocabulary, so
                        // tally it for the future personal-frequency scorer.
                        // `observe_kept` itself enforces the is_known gate, so a
                        // name/password/junk token is never written to disk.
                        // Only Kept feeds this — corrected/abandoned words are a
                        // slip, not vocabulary. SKIP while a warm-up / Practice
                        // round is on screen: that text is our own prompts, not
                        // the user's vocabulary (the motor map below still
                        // observes it — practising weak keys is its purpose).
                        if !prompted_capture_active {
                            word_freq.observe_kept(&rec.original_text, Lexicon::shared(), now);
                        }
                        motor_map.observe_outcome(outcome, &rec.original_text, None, now)
                    }
                    Outcome::CorrectedToOther => {
                        let corrected = correction_engine::resolver::post_edit_text(
                            &rec,
                            anchors.anchors(),
                            line_buf,
                        );
                        // Bubble scorecard — SELF_MATCHED: the user ignored a bubble,
                        // then fixed this exact slot to Jordan's exact suggested
                        // word themselves. Tie = same slot + typed + target inside
                        // the window (see `BubbleLedger`). Counts only; no text kept.
                        if let Some(c) = corrected.as_deref() {
                            if let Some(start) = anchors
                                .anchors()
                                .iter()
                                .find(|a| a.id == rec.anchor_id)
                                .map(|a| a.start)
                            {
                                if bubbles.note_correction(
                                    start,
                                    &normalize_word(&rec.original_text),
                                    &normalize_word(c),
                                    now,
                                ) {
                                    tally.add_self_matched();
                                    record_pattern_outcome(word_patterns, funnel, OutcomeEvent::SelfMatched, &normalize_word(&rec.original_text), &normalize_word(c), now);
                                    let superseded = bubbles.last_matched_diary_id.take();
                                    bubbles.diary.record(
                                        DiaryOutcome::Retyped,
                                        &rec.original_text,
                                        c,
                                        superseded,
                                        now,
                                    );
                                }
                            }
                        }
                        // Shadow reach, outcome side (observe only): join this word's
                        // shadow answer with what it was corrected to.
                        bubbles.reach.on_corrected(record_id, corrected.as_deref(), now);
                        // Watch Dog Not Attack Dog (M3 autocorrect coexistence):
                        // a word was just corrected toward a COMMON target that
                        // Jordan didn't cause (his own accepts are echo-skipped
                        // before this pipeline, so they never reach here). That's
                        // a competing-corrector footprint — sense it so the fire
                        // gate can defer on the redundant lane. OUTPUT-path only:
                        // this reads the resolved pair and bumps the behavioural
                        // sense; the learning writes below are untouched. Skip
                        // during Practice/warm-up — that text is our own prompts,
                        // not ambient host activity. (The self-correction case is
                        // made moot by scope: deferral only ever applies to the
                        // host-redundant common lane; idiosyncratic always fires.)
                        if !prompted_capture_active {
                            if let Some(c) = corrected.as_deref() {
                                if correction_engine::is_host_redundant(
                                    &rec.original_text,
                                    c,
                                    Lexicon::shared(),
                                ) {
                                    competitor_sense.note_footprint(now);
                                }
                            }
                        }
                        // C5d word-pattern store: learn the typed→target pair
                        // (observe-only; kill-switch off). Counts observed vs
                        // skipped so the rewrite-filter drop is auditable.
                        match corrected.as_deref() {
                            Some(c) => {
                                // Guard 1 (soft): only record a pair whose
                                // intended `target` is a real word — is_known
                                // (bundled dict OR the user's learned set) OR
                                // letter-trigram plausible. Rejects the
                                // "edndd"-tail re-tokenization artifacts (each
                                // carries a dictionary-absent trigram) without
                                // blocking genuine vocabulary. Gates BOTH the
                                // scoreboard and the word-pattern store below so
                                // the two populations stay consistent.
                                let target_recordable =
                                    target_is_recordable(&normalize_word(c), Lexicon::shared());
                                // --- Guesser accuracy scoreboard (M3 Phase 1,
                                // observe-only) — PREDICT, then learn. Ask the
                                // guesser for its top guess of `typed` using the
                                // word-pattern model AS IT STANDS NOW, BEFORE
                                // this correction is folded in below, so the
                                // score is genuinely out-of-sample. Measurement
                                // only: nothing fires, the master gate is
                                // untouched, the existing stores are unchanged.
                                // Runs only on a resolved CorrectedToOther (rare,
                                // human-paced) — never on the typing hot path.
                                {
                                    let typed_n = normalize_word(&rec.original_text);
                                    let target_n = normalize_word(c);
                                    // Skip no-ops (typed == target after
                                    // normalization) so a pair that isn't a real
                                    // slip never enters the scoreboard — the same
                                    // guard the word-pattern store applies, so the
                                    // two stay consistent. (A no-op forces the
                                    // guesser to pick a *different* word, which it
                                    // then "misses", dragging the hit-rate down.)
                                    if !typed_n.is_empty()
                                        && !target_n.is_empty()
                                        && typed_n != target_n
                                        && target_recordable
                                    {
                                        let snaps = word_patterns.snapshots();
                                        let model = correction_engine::guesser::build_model(
                                            snaps.iter().map(|s| {
                                                (
                                                    s.target.as_str(),
                                                    s.typed.as_str(),
                                                    s.weight as f64,
                                                )
                                            }),
                                        );
                                        let g = correction_engine::guesser::guess(
                                            &model,
                                            &typed_n,
                                            Lexicon::shared(),
                                        );
                                        // Within-guard = the ≤2-edit typo-fix
                                        // population the store learns / the
                                        // offline benchmark runs on; tagged so
                                        // both populations are readable.
                                        let len_diff = typed_n
                                            .chars()
                                            .count()
                                            .abs_diff(target_n.chars().count());
                                        let within_guard =
                                            correction_engine::edit_distance(&typed_n, &target_n)
                                                <= MAX_PATTERN_EDIT_DISTANCE
                                                && len_diff <= MAX_PATTERN_LENGTH_DIFF;
                                        guess_ledger.record(
                                            &typed_n,
                                            g.as_ref(),
                                            &target_n,
                                            within_guard,
                                            now,
                                        );
                                        // debug!, not info!: prints raw typed +
                                        // guess + target words (privacy).
                                        tracing::debug!(
                                            "GUESS_SCORED typed={:?} guess={:?} conf={:.2} target={:?} hit={} within_guard={}",
                                            typed_n,
                                            g.as_ref().map(|g| g.word.as_str()),
                                            g.as_ref().map(|g| g.confidence).unwrap_or(0.0),
                                            target_n,
                                            g.as_ref().map(|g| g.word == target_n).unwrap_or(false),
                                            within_guard,
                                        );
                                    }
                                }
                                // Same-day slip rate (Statistics): a motor typo
                                // (not a semantic rewrite) is a slip, split
                                // coordination vs precision. Derived from the
                                // pair — nothing new persisted to the stores.
                                if let Some(class) = classify_slip(&rec.original_text, c) {
                                    tally.add_slip(class);
                                }
                                if target_recordable
                                    && word_patterns
                                        .observe_correction(outcome, &rec.original_text, c, now)
                                        .recorded
                                {
                                    funnel.word_patterns_observed += 1;
                                    // Read-only (kill-switch OFF): log what this
                                    // just-updated pattern WOULD be classified as,
                                    // so the M3 decision is observable as evidence
                                    // accrues (e.g. the flip to Suggest when weight
                                    // crosses the risk-tiered bar). No injection.
                                    let readiness = correction_engine::classify(
                                        &rec.original_text,
                                        c,
                                        word_patterns,
                                        Lexicon::shared(),
                                        motor_map,
                                    );
                                    // debug!, not info!: prints raw typed + target words (privacy).
                                    tracing::debug!(
                                        "KILL_SWITCH_CLASSIFY typed={:?} target={:?} -> {:?}",
                                        rec.original_text,
                                        c,
                                        readiness
                                    );
                                } else {
                                    funnel.word_pattern_skipped += 1;
                                }
                            }
                            // CorrectedToOther with no recoverable post-edit
                            // text — can't form a pattern.
                            None => funnel.word_pattern_skipped += 1,
                        }
                        motor_map.observe_outcome(
                            outcome,
                            &rec.original_text,
                            corrected.as_deref(),
                            now,
                        )
                    }
                    // Abandoned / Pending carry no key-for-key intent in v0.
                    // (CorrectedToSuggestion never arises from the motor ledger.)
                    _ => ObserveReport::default(),
                };
                // Funnel: char-level observations folded in (5c boundary).
                funnel.motor_kept += u64::from(report.correct);
                funnel.motor_slip += u64::from(report.slips);
            }
        }
    }
}

/// Flush the live motor map to disk if it has unsaved observations and at
/// least [`MOTOR_FLUSH_INTERVAL_MS`] has passed since the last save.
/// Driven by the watchdog so the live file is maintained on a time cadence
/// — closing the data-loss window that the (unreliable) shutdown save and
/// the coarse 100-observation mark leave open. `last_save_ms` is advanced
/// only on a successful write, so a failed write retries next tick.
///
/// Returns `true` iff a write succeeded this call (so the caller can bump
/// the capture funnel's `c_motor_saves`).
fn flush_motor_map(
    motor_map: &mut MotorMap,
    path: Option<&Path>,
    now: u64,
    last_save_ms: &mut u64,
) -> bool {
    if !motor_map.has_unsaved() {
        return false;
    }
    if now.saturating_sub(*last_save_ms) < MOTOR_FLUSH_INTERVAL_MS {
        return false;
    }
    let Some(path) = path else {
        return false; // no HOME — in-memory only this session
    };
    match motor_map.save_to(path) {
        Ok(()) => {
            *last_save_ms = now;
            tracing::info!(
                "MOTOR_MAP_SAVED (flush) obs={} path={:?}",
                motor_map.total_observations(),
                path
            );
            true
        }
        Err(e) => {
            tracing::warn!("motor map flush save failed: {e}");
            false
        }
    }
}

/// Call before dropping the line's anchors: once they are gone, a word still
/// waiting for its verdict never gets one. Those still intact were typed, so
/// they count toward the day; every one is reported (Principle #7). Learning is
/// deliberately untouched — a click may mean the user is going back to fix a
/// word, so it must not be taught as correct.
fn count_words_before_clear(
    anchors: &AnchorTracker,
    line_buf: &[char],
    motor_ledger: &MotorLedger,
    tally: &mut DailyTally,
    funnel: &mut Funnel,
) {
    for record in motor_ledger.iter() {
        if record.outcome != Outcome::Pending {
            continue;
        }
        let Some(anchor) = anchors.anchors().iter().find(|a| a.id == record.anchor_id) else {
            continue; // cleared earlier, and counted then
        };
        funnel.clear_unverdicted += 1;
        let intact = matches!(anchor.state, AnchorState::Tracking)
            && line_buf
                .get(anchor.start..anchor.end)
                .is_some_and(|s| s.iter().copied().eq(record.original_text.chars()));
        if intact {
            funnel.clear_counted += 1;
            tally.add_word();
        }
    }
}

/// Add a freshly typed word's timing to the rhythm totals — length, how common
/// it is and the time taken. Untimed (pasted) words are left to the same
/// motor-evidence gate the ledgers use.
fn time_sealed_word(
    rhythm: &mut Rhythm,
    tok: &Token,
    line_dwells: &[u32],
    lexicon: &Lexicon,
) {
    if matches!(tok.kind, TokenKind::Word) && has_motor_evidence(line_dwells, tok.start, tok.end) {
        rhythm.word_sealed(
            &local_date(now_ms()),
            tok.core.chars().count(),
            rhythm_store::commonness(lexicon, &tok.core),
        );
    }
}

/// Flush the live word-pattern store (C5d) on the same time cadence as
/// [`flush_motor_map`] — its own file, its own last-save clock. Returns
/// `true` iff a write succeeded this call (so the caller can bump the funnel's
/// `c_word_pattern_saves`).
fn flush_word_patterns(
    store: &mut WordPatternStore,
    path: Option<&Path>,
    now: u64,
    last_save_ms: &mut u64,
) -> bool {
    if !store.has_unsaved() {
        return false;
    }
    if now.saturating_sub(*last_save_ms) < MOTOR_FLUSH_INTERVAL_MS {
        return false;
    }
    let Some(path) = path else {
        return false; // no HOME — in-memory only this session
    };
    match store.save_to(path) {
        Ok(()) => {
            *last_save_ms = now;
            tracing::info!(
                "WORD_PATTERNS_SAVED (flush) patterns={} obs={} path={:?}",
                store.len(),
                store.total_observations(),
                path
            );
            true
        }
        Err(e) => {
            tracing::warn!("word-pattern store flush save failed: {e}");
            false
        }
    }
}

/// Flush the learned lexicon (Confirmed words) when it changed. Driven by the
/// 1s watchdog; the `dirty` flag on the proposer means an idle lexicon costs
/// nothing. Counts the outcome on the funnel and remembers how many words are
/// now on disk so [`lexicon_integrity_check`] can reconcile.
fn flush_learned_lexicon(
    proposer: &mut LexiconProposer,
    path: Option<&Path>,
    funnel: &mut Funnel,
    last_persisted: &mut usize,
) {
    let Some(path) = path else {
        return; // no HOME — in-memory only this session
    };
    match correction_engine::lexicon_persist_if_dirty(proposer, path) {
        Ok(Some(n)) => {
            funnel.lex_saves += 1;
            *last_persisted = n;
            tracing::info!("LEXICON_SAVED words={n} path={path:?}");
        }
        Ok(None) => {}
        Err(e) => {
            funnel.lex_save_errors += 1;
            tracing::warn!("LEXICON_SAVE_FAILED ({e}) — will retry on the next tick");
        }
    }
}

/// The learned lexicon in memory disagrees with what is on disk.
fn lexicon_mismatch(confirmed: usize, persisted: usize) -> bool {
    confirmed != persisted
}

/// Stamp the lexicon counters on the funnel (after one last flush attempt, so a
/// change still in flight is not misread as a drop) and warn if memory and disk
/// disagree. Returns whether a mismatch was found. Called before each dump.
fn lexicon_integrity_check(
    funnel: &mut Funnel,
    proposer: &mut LexiconProposer,
    path: Option<&Path>,
    last_persisted: &mut usize,
) -> bool {
    flush_learned_lexicon(proposer, path, funnel, last_persisted);
    let confirmed = proposer.confirmed_proposals().len();
    funnel.lex_confirmed = confirmed as u64;
    funnel.lex_persisted = *last_persisted as u64;
    let bad = path.is_some() && lexicon_mismatch(confirmed, *last_persisted);
    if bad {
        tracing::warn!(
            "LEXICON_PERSIST_MISMATCH confirmed_in_memory={confirmed} persisted={}",
            *last_persisted
        );
    }
    bad
}

/// Flush the live word-frequency tally (C5e) on the same time cadence as
/// [`flush_motor_map`] — its own file, its own last-save clock. Observe-only;
/// no pruning (it does not decay). Returns whether a write succeeded.
fn flush_word_freq(
    word_freq: &mut WordFreq,
    path: Option<&Path>,
    now: u64,
    last_save_ms: &mut u64,
) -> bool {
    if !word_freq.has_unsaved() {
        return false;
    }
    if now.saturating_sub(*last_save_ms) < MOTOR_FLUSH_INTERVAL_MS {
        return false;
    }
    let Some(path) = path else {
        return false; // no HOME — in-memory only this session
    };
    match word_freq.save_to(path) {
        Ok(()) => {
            *last_save_ms = now;
            tracing::info!(
                "WORD_FREQ_SAVED (flush) words={} tokens={:.0} path={:?}",
                word_freq.len(),
                word_freq.total_count(),
                path
            );
            true
        }
        Err(e) => {
            tracing::warn!("word-freq tally flush save failed: {e}");
            false
        }
    }
}

/// **Data layer — restore.** Replace the live learned stores with a backup file.
///
/// Validate-all-then-apply: parse + version-check + confirm every core store
/// deserializes BEFORE any write (so a bad file never leaves a half-restored
/// disk). [`crate::backup::apply_bundle`] clears the learned/history footprint
/// and writes the bundle's contents; we then reload each in-memory store from
/// the freshly-written file (a cleared/absent store reloads as empty — a true
/// **replace, never merge**). The decay timestamps came over verbatim, so decay
/// continues the backup's curve rather than resetting to now. Runs only on the
/// engine task (the sole writer), so no flush interleaves.
/// This install's id for the stats ledger, resolved only when there is something
/// to file: a run in which nothing was typed creates no `device_id`.
fn stats_device_id(dir: Option<PathBuf>, device: &mut Option<String>) -> Option<&str> {
    if device.is_none() {
        *device = match dir {
            // No data directory at all (HOME unset): nothing is saved either, so
            // an in-memory label keeps the run's counts reconcilable.
            None => Some("unsaved".to_string()),
            Some(dir) => crate::resolution_diary::device_id_for_stats(&dir, now_ms()),
        };
    }
    device.as_deref()
}

/// Move the motor map's new writes into the stats ledger, each under the local
/// day it happened and this install's id. The map pushes every write itself, so
/// this is the only place the ledger's counts are fed (see `stats_ledger`). Never
/// drops a write: with no id to file under, they wait in the tap for next time.
fn drain_stats(motor_map: &mut MotorMap, stats: &mut StatsLedger, device: &mut Option<String>) {
    if !motor_map.tap_pending() {
        return;
    }
    let Some(dev) = stats_device_id(typeassist_dir(), device) else {
        return;
    };
    for b in motor_map.drain_tap() {
        stats.record(&local_date(b.at), dev, b.kind);
    }
}

fn day_totals(words: u64, coord: u64, precis: u64) -> DayTotals {
    DayTotals {
        words,
        slips: coord + precis,
        coord,
        precis,
    }
}

/// Put the current day's word totals on this device's ledger row. Call before the
/// tally can roll to a new day.
fn note_totals(tally: &DailyTally, stats: &mut StatsLedger, device: &mut Option<String>) {
    if tally.words == 0 {
        return;
    }
    if let Some(dev) = stats_device_id(typeassist_dir(), device) {
        stats.set_totals(
            &tally.date_str(),
            dev,
            day_totals(tally.words, tally.coord, tally.precis),
        );
    }
}

/// Run the insight rules on the ledger as of today and record any rule speaking
/// for the first time. Pure rules; only `seen` changes.
fn earn_insights(stats: &StatsLedger, seen: &mut SeenFile, now: u64) -> insights::Evaluation {
    let e = insights::evaluate(&stats.file, &local_date(now));
    seen.earn(&e.rules(), now);
    e
}

/// Record that these rules were shown. Only ones speaking now can be marked.
fn mark_shown(stats: &StatsLedger, seen: &mut SeenFile, shown: &[insights::RuleId], now: u64) {
    let speaking = earn_insights(stats, seen, now).rules();
    let shown: Vec<_> = speaking.into_iter().filter(|r| shown.contains(r)).collect();
    seen.mark_seen(&shown, now);
}

/// Whether the insight signal is raised (see [`SeenFile::has_fresh`]).
/// Never before onboarding.
fn insight_dot(stats: &StatsLedger, seen: &SeenFile, awaiting_onboarding: bool, now: u64) -> bool {
    !awaiting_onboarding
        && seen.has_fresh(&insights::evaluate(&stats.file, &local_date(now)).rules())
}

/// Principle #7: every rule either spoke or was silent for a named reason. Rule
/// ids and reasons only — never a sentence, key or count.
fn dump_insights(e: &insights::Evaluation) {
    tracing::info!("INSIGHT_DUMP spoke={:?} silent={:?}", e.rules(), e.silent);
    if !e.reconciles() {
        tracing::warn!("INSIGHT_INTEGRITY_BROKEN spoke={:?} silent={:?}", e.rules(), e.silent);
    }
}

/// The local calendar date today, `YYYY-MM-DD` (the insight rules' `as_of`).
pub(crate) fn local_today() -> String {
    local_date(now_ms())
}

/// Rows written before the ledger carried word totals get them from the progress
/// history, for this device's own days only. Creates no row and no id.
fn backfill_totals(stats: &mut StatsLedger, dir: &Path) {
    let Some(dev) = crate::resolution_diary::existing_device_id(dir) else {
        return;
    };
    if stats.file.rows.iter().all(|r| r.device != dev || r.totals.is_some()) {
        return;
    }
    let days: Vec<(String, DayTotals)> = read_progress_days(&dir.join("progress_snapshots.json"))
        .into_iter()
        .map(|e| (e.date, day_totals(e.words, e.coord, e.precis)))
        .collect();
    stats.backfill_totals(&dev, &days);
}

/// The instant a ledger date's typing is taken to have happened when only the day
/// is known: local noon. `None` for a date the calendar doesn't have.
fn local_noon_ms(date: &str) -> Option<u64> {
    let mut parts = date.split('-');
    let y: i64 = parts.next()?.parse().ok()?;
    let m: u32 = parts.next()?.parse().ok()?;
    let d: u32 = parts.next()?.parse().ok()?;
    if !(1970..=9999).contains(&y) || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let utc_noon = epoch_ms_from_ymd(y, m, d) + 43_200_000;
    let noon = (utc_noon as i64 - local_utc_offset_secs(utc_noon) * 1000).max(0) as u64;
    (local_date(noon) == date).then_some(noon)
}

fn restore_from_backup(
    path: &str,
    motor_map: &mut MotorMap,
    word_freq: &mut WordFreq,
    word_patterns: &mut WordPatternStore,
) -> Result<(), String> {
    let bytes = std::fs::read(path).map_err(|e| format!("could not read backup: {e}"))?;
    let bundle = crate::backup::parse_bundle(&bytes)?;
    crate::backup::validate_core(&bundle)?;
    let data_dir = typeassist_dir().ok_or_else(|| "no data directory (HOME unset)".to_string())?;
    crate::backup::apply_bundle(&bundle, &data_dir)?;

    *motor_map = match motor_map_path().as_deref() {
        Some(p) if p.exists() => MotorMap::load_from(p).unwrap_or_else(|_| MotorMap::new()),
        _ => MotorMap::new(),
    };
    motor_map.enable_tap();
    *word_freq = match word_freq_path().as_deref() {
        Some(p) if p.exists() => WordFreq::load_from(p).unwrap_or_else(|_| WordFreq::new()),
        _ => WordFreq::new(),
    };
    *word_patterns = match word_patterns_path().as_deref() {
        Some(p) if p.exists() => {
            WordPatternStore::load_from(p).unwrap_or_else(|_| WordPatternStore::new())
        }
        _ => WordPatternStore::new(),
    };
    Ok(())
}

/// **Data layer — delete everything.** Erase all learned data + history +
/// diagnostics from disk and reset the in-memory stores, returning the app to a
/// first-launch-clean state. The correction gate (`allow_list`) is reset by the
/// caller, which also persists + echoes it. Disk first, then memory: if a file
/// removal fails we return `Err` with memory untouched (the engine keeps serving
/// the old in-memory state rather than claiming a fresh start that didn't happen).
fn delete_all_local_data(
    motor_map: &mut MotorMap,
    word_freq: &mut WordFreq,
    word_patterns: &mut WordPatternStore,
) -> Result<(), String> {
    let data_dir = typeassist_dir().ok_or_else(|| "no data directory (HOME unset)".to_string())?;
    let report = crate::backup::delete_all_data(&data_dir)?;
    tracing::info!("DATA_ERASED removed={} not_ours={}", report.removed, report.unknown);
    crate::data_upgrade::stamp(&data_dir, now_ms())?;
    crate::debug_logging::refresh(&data_dir);
    *motor_map = MotorMap::new();
    motor_map.enable_tap();
    *word_freq = WordFreq::new();
    *word_patterns = WordPatternStore::new();
    Ok(())
}

/// Flush the guesser accuracy scoreboard to its own file on the same time
/// cadence as the other live stores. Observe-only measurement — no pruning (an
/// accuracy row is history, not a decayed learner). Returns whether a write
/// succeeded this call.
fn flush_guess_ledger(
    ledger: &mut GuessLedger,
    path: Option<&Path>,
    now: u64,
    last_save_ms: &mut u64,
) -> bool {
    if !ledger.has_unsaved() {
        return false;
    }
    if now.saturating_sub(*last_save_ms) < MOTOR_FLUSH_INTERVAL_MS {
        return false;
    }
    let Some(path) = path else {
        return false; // no HOME — in-memory only this session
    };
    match ledger.save_to(path) {
        Ok(()) => {
            *last_save_ms = now;
            tracing::info!(
                "GUESS_LEDGER_SAVED (flush) patterns={} tries={} hits={} path={:?}",
                ledger.len(),
                ledger.overall().tries,
                ledger.overall().hits,
                path
            );
            true
        }
        Err(e) => {
            tracing::warn!("guess-accuracy ledger flush save failed: {e}");
            false
        }
    }
}

/// Observe-only accuracy readout (M3 Phase 1). Counts-only at `info!` (text-free
/// — safe at the default level): overall and within-guard hit-rate plus the
/// τ-sweep. The per-pattern `typed → guess` rows carry raw words, so they go at
/// `debug!` only (privacy — mirrors the word-pattern dumps). No-op when empty.
/// Emitted alongside the 60s funnel dump.
fn dump_guess_accuracy(ledger: &GuessLedger) {
    let o = ledger.overall();
    if o.tries == 0 {
        return;
    }
    let rate = |hits: u64, tries: u64| {
        if tries == 0 {
            0.0
        } else {
            100.0 * hits as f64 / tries as f64
        }
    };
    let by_tau: Vec<String> = o
        .by_tau
        .iter()
        .map(|b| {
            format!(
                "{:.1}:{:.0}%({}/{})",
                b.tau,
                rate(b.hits, b.fired),
                b.hits,
                b.fired
            )
        })
        .collect();
    tracing::info!(
        "GUESS_ACCURACY_DUMP tries={} hits={} rate={:.0}% within_guard={{tries: {}, hits: {}, rate: {:.0}%}} by_tau=[{}]",
        o.tries,
        o.hits,
        rate(o.hits, o.tries),
        o.within_guard_tries,
        o.within_guard_hits,
        rate(o.within_guard_hits, o.within_guard_tries),
        by_tau.join(" "),
    );
    // debug!, not info!: per-pattern rows print raw typed + guess words.
    for (typed, acc) in ledger.rows() {
        tracing::debug!(
            "GUESS_ACCURACY_ROW typed={:?} tries={} hits={} last_guess={:?} last_conf={:.2} last_target={:?}",
            typed,
            acc.tries,
            acc.hits,
            acc.last_guess.as_deref(),
            acc.last_confidence,
            acc.last_target,
        );
    }
}

/// Persist the allow-list (the engine is its sole writer) and broadcast the new
/// state on [`EVT_CORRECTION_STATE`] so the panel + tray master toggle reflect
/// the engine's authoritative state. A save failure is logged but not fatal —
/// the in-memory state stays correct for this session, and the next mutation
/// retries the write.
fn persist_and_emit_allow_list<R: Runtime>(
    app: &AppHandle<R>,
    allow_list: &crate::allow_list::AllowList,
    path: Option<&Path>,
) {
    if let Some(path) = path {
        if let Err(e) = allow_list.save_to(path) {
            tracing::warn!("allow-list save failed: {e}");
        }
    }
    let _ = app.emit(EVT_CORRECTION_STATE, allow_list.clone());
}

/// Write one command to the sidecar's stdin. An injection's echo comes back
/// through the tap; the caller adds it to `pending_echo` once the sidecar says how
/// much it deleted. Returns whether the command was written.
fn send_command(
    child: &mut tauri_plugin_shell::process::CommandChild,
    cmd: &OutboundCommand,
) -> bool {
    let mut line = match serde_json::to_string(cmd) {
        Ok(s) => s,
        Err(e) => {
            tracing::error!("failed to serialize sidecar command: {e}");
            return false;
        }
    };
    line.push('\n');
    match child.write(line.as_bytes()) {
        Ok(_) => true,
        Err(e) => {
            tracing::warn!("sidecar command write failed: {e}");
            false
        }
    }
}

/// One line of the live shadow dry-run: the strongest learned pattern for a
/// just-typed word that the classifier WOULD surface as a suggestion. Read-only.
struct ShadowSuggestion {
    typed: String,
    target: String,
    tier: &'static str,
    /// Decayed evidence weight the classifier saw (the "N obs" count).
    evidence: f32,
    /// How far off the slip was — Levenshtein edit distance typed→target.
    edit_distance: usize,
    /// Most-affected involved key's slip rate, `[0,1]` (the Motor-Map signal).
    affectedness: f32,
    /// The evidence bar actually applied (eased by affectedness).
    bar_used: f32,
    /// The un-eased tier base bar — what would apply with no motor evidence.
    base_bar: f32,
    /// This suggestion surfaced ONLY because the affected-key bonus eased the
    /// bar (weight is below the base bar). The signal to watch for sharp-vs-noisy.
    surfaced_early: bool,
}

/// Observe-only dry run: for a just-sealed `typed` word, return the strongest
/// learned `typed → target` pattern the risk-tiered, Motor-Map-aware classifier
/// WOULD surface as a suggestion, or `None`. Applies nothing — pure read over the
/// store + lexicon + motor map. `snapshots()` is strongest-first, so the first
/// matching `Suggest` is the best.
///
/// Uses the **length-scaled shadow curve** (`classify_explained_scaled`): a
/// length-scaled non-word evidence bar (2–3 → 4, 4–6 → 3, 7+ → 1; real-word
/// source unchanged at the high bar) and a length-scaled motor-edit budget (2–3 →
/// 1, 4+ → up to 2). Every other gate is unchanged, and nothing is ever applied
/// (`correction_enabled` stays off) — this only changes what the dry-run log says
/// it WOULD suggest. The live Impact ledger and KILL_SWITCH_CLASSIFY line keep the
/// flat 4/12 + budget-1 classifier.
fn shadow_suggestion(
    typed: &str,
    store: &WordPatternStore,
    lexicon: &Lexicon,
    motor_map: &MotorMap,
) -> Option<ShadowSuggestion> {
    let typed_n = normalize_word(typed);
    if typed_n.is_empty() {
        return None;
    }
    for s in store.snapshots() {
        if s.typed != typed_n {
            continue;
        }
        let ex = correction_engine::classify_explained_scaled(
            &s.typed, &s.target, store, lexicon, motor_map,
        );
        if let PatternReadiness::Suggest { tier } = ex.readiness {
            let tier = match tier {
                correction_engine::SuggestTier::NonWordSource => "non_word_source",
                correction_engine::SuggestTier::RealWordSource => "real_word_source",
            };
            let edit_distance = correction_engine::edit_distance(&s.typed, &s.target);
            return Some(ShadowSuggestion {
                typed: s.typed,
                target: s.target,
                tier,
                evidence: s.weight,
                edit_distance,
                affectedness: ex.affectedness,
                bar_used: ex.bar_used,
                base_bar: ex.base_bar,
                surfaced_early: ex.surfaced_early,
            });
        }
    }
    None
}

/// Append one shadow-suggestion line to the tail-able dry-run log. Best-effort:
/// a write failure is logged and dropped (the dry run must never disturb the
/// pipeline). The line is human-readable and `tail -f`-friendly. An `EARLY`
/// marker flags suggestions that surfaced only via the affected-key bonus, with
/// the affectedness score and the bar used, so the builder can judge sharp vs noisy.
fn append_shadow_log(path: &Path, now: u64, s: &ShadowSuggestion) {
    let marker = if s.surfaced_early {
        "  EARLY(affected-key bonus)"
    } else {
        ""
    };
    let line = format!(
        "{now} would-suggest  {} -> {}  tier={}  evidence={:.1}  edit_dist={}  affected={:.2}  bar={:.1}/{:.1}{}\n",
        s.typed,
        s.target,
        s.tier,
        s.evidence,
        s.edit_distance,
        s.affectedness,
        s.bar_used,
        s.base_bar,
        marker,
    );
    crate::debug_logging::append(path, &line);
}

/// Early space-drift (Build 3a) shadow line. Written whenever the drift check
/// WOULD offer a re-split (gate on or off), so the pair rule can be calibrated from
/// real use: the two frequencies, the bar in force, and what the competing
/// single-word (bold) lane would have said. Same words the other shadow lines
/// already log; no timing, no app, no context.
fn append_shadow_drift_log(
    path: &Path,
    now: u64,
    d: &correction_engine::EarlyDrift,
    bar: correction_engine::DriftBar,
    competing: Option<&str>,
) {
    let line = format!(
        "{now} would-suggest(drift)  {} -> {}  left_freq={}  left_fixed_freq={}  right_fixed_freq={}  bar={:?}  competing={}\n",
        d.typed_span(),
        d.target_span(),
        d.left_freq,
        d.left_fixed_freq,
        d.right_fixed_freq,
        bar,
        competing.unwrap_or("-"),
    );
    crate::debug_logging::append(path, &line);
}

/// Append one **bold** convergence line to the shadow log: a non-word that
/// converges on exactly one base-dictionary word (the dictionary-driven,
/// first-sighting signal). Distinct `would-suggest(bold)` tag, and includes the
/// candidate count, the non-word flag, and the motor-map affectedness of the
/// edit's keys (even when ~0 today). Applies nothing. Best-effort, like
/// [`append_shadow_log`].
fn append_shadow_bold_log(path: &Path, now: u64, typed: &str, scan: &correction_engine::ConvergenceScan) {
    // The fire target — the lone candidate, or the frequency-dominant one when
    // several were reachable (so NOT necessarily `candidates.first()`).
    let candidate = scan.target.as_deref().unwrap_or("");
    let line = format!(
        "{now} would-suggest(bold)  {} -> {}  candidates={}  nonword={}  budget={}  affected={:.2}  first-sighting\n",
        typed,
        candidate,
        scan.candidates.len(),
        scan.typed_is_non_word,
        scan.budget,
        scan.affectedness,
    );
    crate::debug_logging::append(path, &line);
}

/// Read-only (kill-switch OFF): classify every learned pattern and log a
/// summary, so the M3 decision is observable against real accumulating data
/// BEFORE anything is ever suggested. Counts by readiness and lists the patterns
/// that WOULD surface a (confirm-to-accept) suggestion, with their evidence tier
/// and decayed weight. Emitted alongside the 60s funnel dump. No injection —
/// this only surfaces what the classifier *would* decide. No-op on an empty
/// store. (There is no silent path: every correction is a suggestion.)
fn dump_classifications(store: &WordPatternStore, motor_map: &MotorMap) {
    if store.is_empty() {
        return;
    }
    let lexicon = Lexicon::shared();
    let (mut suggest, mut observe) = (0u32, 0u32);
    let mut actionable: Vec<String> = Vec::new();
    for snap in store.snapshots() {
        let ex = correction_engine::classify_explained(
            &snap.typed,
            &snap.target,
            store,
            lexicon,
            motor_map,
        );
        match ex.readiness {
            PatternReadiness::Suggest { tier } => {
                suggest += 1;
                let early = if ex.surfaced_early { " EARLY" } else { "" };
                actionable.push(format!(
                    "{}→{} SUGGEST({:?}) w={:.1} affected={:.2} bar={:.1}/{:.1}{}",
                    snap.typed,
                    snap.target,
                    tier,
                    snap.weight,
                    ex.affectedness,
                    ex.bar_used,
                    ex.base_bar,
                    early
                ));
            }
            PatternReadiness::Observe { .. } => observe += 1,
        }
    }
    // debug!, not info!: `actionable` lists raw typed→target word pairs (privacy).
    // Counts live in FUNNEL_DUMP (text-free), which stays at info.
    tracing::debug!(
        "KILL_SWITCH_DUMP patterns={} suggest={} observe={} actionable={:?}",
        store.len(),
        suggest,
        observe,
        actionable
    );
}

/// Note a record into the proposer and broadcast every per-word
/// change in the batch. A single Kept can ripple: the focal word's
/// tier transitions to Confirmed → enters `is_known` → the
/// proposer's re-eval flips OTHER proposals' proximity verdicts
/// (the self-cleaning hook), each of which may transition tier too.
/// All changes ship as separate `engine://lexicon-proposal` events;
/// a `learned-set-changed` flag drives a fresh
/// `engine://learned-snapshot`.
fn emit_proposal_change<R: Runtime>(
    app: &AppHandle<R>,
    proposer: &mut LexiconProposer,
    record: &correction_engine::LogRecord,
) {
    let update = proposer.note_record(record);
    for (word, proposal) in update.changes {
        let _ = app.emit(
            EVT_LEXICON_PROPOSAL,
            LexiconProposalEvent { word, proposal },
        );
    }
    if update.learned_set_changed {
        // Announced by the 1 s tick AFTER the file is written: a screen re-reads the
        // file on this event, and the write lands up to a second later than the change.
        proposer.announce_when_saved();
    }
}

/// Handle one sealed token: register an anchor if it's a Word, run the
/// full L4 pipeline (lexicon → candidates → score → decide), emit the
/// per-stage panel events. Centralised so every emission site (end-of-line,
/// mid-line replay, backspace replay, newline final seal) gets the same
/// side-effects in the same order.
///
/// **Observe-only** (Component 3c-2): the decision is computed and
/// emitted but the engine does NOT inject anything. Injection is 3c-3.
///
/// **Component 4 — decision ledger.** When the token is a Word and the
/// upstream gates pass (see [`should_log`] + [`has_motor_evidence`]), a
/// `Pending` [`LogRecord`] is appended to `ledger` and emitted on
/// [`EVT_LOG_RECORD`]. The `anchor_id` carried on the record is the
/// bridge C5 will use to resolve the outcome; here it must be cleanly
/// available — see the resolution dance below (`try_register` for fresh
/// anchors, `find_tracking_id` for replays).
#[allow(clippy::too_many_arguments)]
fn emit_sealed_token<R: Runtime>(
    app: &AppHandle<R>,
    tok: Token,
    anchors: &mut AnchorTracker,
    lexicon: &Lexicon,
    map: &VolatilityMap,
    ledger: &mut DecisionLedger,
    motor_ledger: &mut MotorLedger,
    line_dwells: &[u32],
    proposer: &mut LexiconProposer,
    funnel: &mut Funnel,
) {
    // C5b acronym fix: route `Acronym` tokens through the same L4
    // pipeline as `Word`. All-caps product names (UPI, BBMP, ONDC) were
    // classified as Acronym by the tokenizer and previously skipped
    // anchoring / decision / ledger / proposer entirely, so they could
    // never be learned. The decide() pipeline is observe-only — even
    // if it produces a `WouldCorrect` arm for an acronym, nothing
    // injects; the panel just sees it.
    if matches!(tok.kind, TokenKind::Word | TokenKind::Acronym) {
        // Anchor registration is the dedupe signal. `try_register`
        // returns `Some(id)` only on a FRESH seal — replays from the
        // backspace and mid-line-insert rebuild loops re-walk the
        // tokenizer over an unchanged `line_buf`, and `try_register`
        // returns `None` for every token whose `(start, end, core)`
        // tuple is already in the tracker.
        //
        // Everything below — casing baseline, LEXICON / CANDIDATES /
        // DECISION emissions, ledger append, proposer note — fires
        // ONCE per real seal. On replay we log and fall through to
        // `EVT_TOKEN` (the panel's tokens-list refresh) at the bottom.
        //
        // Without this gate, every backspace re-appends a fresh
        // `LogRecord` per unknown word in the line (each with a new
        // monotonic record id pointing at the same anchor id), and
        // each one triggers `proposer.note_record` which credits a
        // fresh occasion via `credit_kept_contribution` — inflating
        // the proposer's `occasions` count and poisoning the
        // tier-promotion signal that C5b reads. Observed in the
        // 2026-05-29 trace as N×LEDGER_APPEND + N×EMIT_DECISION
        // bursts on every backspace, with the same N anchor ids
        // repeating across three back-to-back backspace replays.
        let Some(anchor_id) = anchors.try_register(tok.start, tok.end, &tok.core) else {
            // debug!, not info!: tok.core is the raw typed word (privacy).
            tracing::debug!("REPLAY-SKIP-EMIT tok_core={:?}", tok.core);
            let _ = app.emit(EVT_TOKEN, tok);
            return;
        };

        // Funnel (Principle #7): a fresh Word/Acronym seal. Counted here —
        // the single fresh-seal chokepoint — so replays don't inflate it.
        funnel.tokens_sealed += 1;

        // C5b casing baseline. Count only fresh seals so backspace
        // replays don't double-count. Includes known-word seals — the
        // baseline reflects ALL of the user's real typing, which is
        // exactly the signal we need to decide if all-caps is rare
        // for them (rescue active) or routine (rescue suppressed).
        proposer.note_token_seal(matches!(tok.kind, TokenKind::Acronym));
        let _ = app.emit(EVT_CASING_BASELINE, proposer.casing_baseline());

        let row = lexicon_row_for(&tok.core, lexicon);
        let known = row.known;
        let _ = app.emit(EVT_LEXICON, row);

        // Compute the score report once, used for both CANDIDATES (display)
        // and DECISION (policy). Known words produce no candidates and the
        // decision short-circuits to LeaveAlone(Known) — but we still emit a
        // DECISION row so the FEED has one entry per Word token.
        let t_decide_start = Instant::now();
        let candidates = if known {
            Vec::new()
        } else {
            ranked_known_candidates(&tok.core, lexicon, CANDIDATES_TOP_N)
        };
        let report = score_candidates(&tok.core, &candidates, map);
        let outcome = decide(&tok.core, known, &report, ACTIVE_TIER);
        let decide_time_ms = t_decide_start.elapsed().as_secs_f64() * 1000.0;

        // Snapshot what the C5a resolver and C5b proposer will need
        // from the score report BEFORE we move `report.scored` into the
        // panel emission. All sourced from the report (not the decision
        // arm) so a `LeaveAlone(BelowActiveTier)` record still carries
        // the candidate + motor signal. Motor evidence is what C5b
        // reads to decide "clean vs slip" without re-fetching the
        // report.
        let top_candidate_word = report.scored.first().map(|s| s.word.clone());
        let top_motor_for_log = report.scored.first().map(|s| s.motor_evidence);
        let top_score_for_log = report.top_score;
        let top_confidence_for_log = report.top_confidence;

        // CANDIDATES only when there's something to show — known words
        // get no candidate set.
        if !known {
            let _ = app.emit(
                EVT_CANDIDATES,
                CandidatesPayload {
                    word: tok.core.clone(),
                    scored: report.scored,
                    top_score: report.top_score,
                    top_confidence: report.top_confidence,
                    candidates_version: CANDIDATES_VERSION,
                    score_version: SCORE_VERSION,
                },
            );
        }

        // DECISION fires for every Word token (known included — its reason
        // is `known`). The FEED needs one row per word so the builder can
        // see why each token did or didn't fire.
        // debug!, not info!: tok.core is the raw typed word (privacy).
        tracing::debug!("EMIT_DECISION tok_core={:?}", tok.core);
        let _ = app.emit(
            EVT_DECISION,
            DecisionPayload {
                outcome: outcome.clone(),
                active_tier: ACTIVE_TIER,
                decide_time_ms,
                decision_version: DECISION_VERSION,
            },
        );

        // Motor evidence: per-char dwells on this token's span. The privacy
        // guarantee is structural — no motor evidence (pasted / synthetic
        // text, dwell == 0) → no record in either ledger.
        let has_motor = has_motor_evidence(line_dwells, tok.start, tok.end);

        // Component 5c — MOTOR ledger admission. Unlike the decision ledger
        // (unknown words only, for the lexicon proposer), the motor map wants
        // EVERY motor-evidenced word — a cleanly-typed known word is prime
        // motor data. Gate is motor evidence alone (no Known-skip). One lean
        // record per fresh seal; the shared resolver verdicts it and the
        // motor map observes it (in `tick_resolver`'s motor pass).
        if has_motor {
            motor_ledger.append(now_ms(), anchor_id, tok.core.clone());
            funnel.records_admitted += 1;
        }

        // Component 4 — decision ledger (C5b lexicon proposer): UNKNOWN words
        // only, via `should_log`'s Known-skip. This gate stays where it
        // belongs — it's a lexicon concern, not a capture one.
        if should_log(&outcome, has_motor) {
            let ts = now_ms();
            // C5b fix: candidate-INDEPENDENT motor signal computed
            // from the dwell slice on the token's own keystrokes.
            // Populated for every loggable record so the fast
            // lane (no candidate) has a real motor verdict.
            let span_dwells = if tok.end <= line_dwells.len() {
                &line_dwells[tok.start..tok.end]
            } else {
                // Defensive — should be unreachable given C4's
                // motor-evidence gate above.
                &[][..]
            };
            let token_motor = Some(measure_token_motor(span_dwells));
            // debug!, not info!: tok.core is the raw typed word (privacy).
            tracing::debug!("LEDGER_APPEND anchor_id={} core={:?}", anchor_id, tok.core);
            let new_id = ledger.append(
                ts,
                outcome,
                anchor_id,
                ACTIVE_TIER,
                top_candidate_word,
                top_score_for_log,
                top_motor_for_log,
                top_confidence_for_log,
                token_motor,
            );
            // Emit the just-appended record. The ledger owns it and
            // may evict later, but the panel keeps its own copy in
            // its own bounded list.
            if let Some(rec) = ledger.get(new_id).cloned() {
                let _ = app.emit(EVT_LOG_RECORD, rec.clone());
                // Seed the proposer with the Pending record so a
                // subsequent resolver transition has a contribution
                // slot to credit. Pending notes are no-credit but
                // they cache the per-record state.
                emit_proposal_change(app, proposer, &rec);
            }
        }
    }
    let _ = app.emit(EVT_TOKEN, tok);
}

/// Build the lexicon-row payload for a Word token. Pure function — pulled
/// out so the v2 "membership vs frequency" invariant can be pinned by
/// tests. **Membership MUST come from [`Lexicon::is_known`], not from
/// `frequency > 0`** — the Norvig freq table contains web typos with real
/// counts that are not real words, and we must never let those pass as
/// known. This was a real regression (engine reported `teh known=yes,
/// freq 1.7M` even after the lexicon module was correctly split).
fn lexicon_row_for(core: &str, lexicon: &Lexicon) -> LexiconPayload {
    LexiconPayload {
        word: core.to_string(),
        known: lexicon.is_known(core),
        frequency: lexicon.frequency(core),
        lexicon_version: LEXICON_VERSION,
    }
}

/// Per-Word-token lexicon lookup. Emitted alongside `EVT_TOKEN` so the
/// debug panel can show known/freq next to the same words it lists in
/// TOKENS, without changing the L4 `Token` contract itself.
#[derive(Serialize, Clone)]
struct LexiconPayload {
    /// The token's core, case preserved. Lookup itself is case-insensitive.
    word: String,
    known: bool,
    frequency: u64,
    lexicon_version: u32,
}

/// Per-unknown-Word-token candidate set with confidence scoring
/// Per-unknown-Word-token candidate set with confidence scoring
/// (Components 3b + 3c-1 + 3c-3). Empty `scored` is emitted when the word
/// has no known edit-1 neighbour — the panel renders that as "(no known
/// candidates within edit-1)", a real outcome the brief wants visible.
///
/// `top_confidence` is the per-candidate label (`Low` / `Medium` / `High`)
/// — **the panel's badge**. The active-mode gate that drives the actual
/// decision lives in [`DecisionPayload`]. Modes and corrections use
/// separate vocabularies (3c-3): a candidate has confidence, a mode
/// chooses what confidence to act on.
#[derive(Serialize, Clone)]
struct CandidatesPayload {
    word: String,
    scored: Vec<ScoredCandidate>,
    top_score: Option<f64>,
    top_confidence: Option<Confidence>,
    candidates_version: u32,
    score_version: u32,
}

/// Max hard-restart attempts allowed within [`RESPAWN_WINDOW`]. Beyond
/// this the engine gives up auto-respawning and goes terminal
/// `Stopped`. The user can still recover via manual "Restart capture",
/// which resets this counter (per the design contract — they're
/// signaling fresh start).
const MAX_RESPAWN_ATTEMPTS: usize = 3;
/// Sliding window for [`MAX_RESPAWN_ATTEMPTS`]. Old attempts age out so
/// a sidecar that crashed once last hour but is fine now doesn't
/// count toward the cap.
const RESPAWN_WINDOW: std::time::Duration = std::time::Duration::from_secs(30);
/// Heartbeat ≥ this many ms old → Unhealthy. Sidecar emits every 2s,
/// so 6s = 3 missed heartbeats — meaningful staleness without
/// false-flagging brief stalls.
const HEARTBEAT_STALE_MS: u128 = 6_000;
/// Heartbeat ≥ this many ms old → Stopped + auto-respawn. 8s = 4
/// missed heartbeats (was 15s / 7): respawn sooner so a genuine stop
/// surfaces faster — paired with [`NOT_ACTIVE_DEBOUNCE_MS`] below (v1.5
/// health-latency cut). Tradeoff: slightly eager respawns on a long
/// stall that might have self-cleared, accepted because a respawn is
/// cheap and idempotent (same spawn shape as boot — see `spawn_sidecar`).
const HEARTBEAT_STOPPED_MS: u128 = 8_000;
/// How often the watchdog re-emits the current health state even
/// when nothing has changed — so a panel that just mounted converges
/// to truth without waiting for a transition.
const HEALTH_REPEAT_TICKS: u64 = 5;
/// How long capture must stay continuously non-`Live` before the menu-bar UI
/// declares it not-active (drives [`EVT_CAPTURE_UI`]). Measured from the moment
/// health *left* `Live` (~[`HEARTBEAT_STALE_MS`], 6s into an outage). Sized to
/// clear the self-heal window: a disabled tap re-arms in the sidecar within ~2s,
/// and a dead sidecar is auto-respawned at [`HEARTBEAT_STOPPED_MS`] (8s) with its
/// first fresh heartbeat ~2s later — so recovery lands ~10s into the outage. This
/// 9s debounce alarms at ~15s (leave-Live + 9s), keeping a ~5s margin past the
/// self-heal window so a recovering blip never strobes the icon, while a genuine
/// stop now surfaces ~7s sooner than the old 16s (v1.5 health-latency cut).
/// NOTE (v1.5): watch dogfooding — if a respawn ever briefly flashes not-active,
/// the respawn heartbeat is landing slower than ~2s and this must grow back
/// toward the [`HEARTBEAT_STOPPED_MS`] + heartbeat-interval sum.
const NOT_ACTIVE_DEBOUNCE_MS: u128 = 9_000;

/// Spawn (or respawn) the Swift sidecar via `app.shell().sidecar()`. Factored
/// out so commit O's hard-restart path uses the SAME spawn shape as the initial
/// boot — divergence here would be a fertile source of "works the first time,
/// then dies on restart" bugs.
///
/// We deliberately DO NOT set `TYPEASSIST_AX_PROMPT=1` here. Production must keep
/// the system Accessibility modal suppressed — the onboarding / Reconnect UI
/// owns that conversation and opens the Settings pane directly (see
/// `Accessibility.isTrusted(prompt:)` and `main.swift`). Forcing the prompt on
/// meant every respawn (the onboarding 3s `restart_capture` poll, the watchdog
/// auto-respawn) re-ran `AXIsProcessTrustedWithOptions(prompt: true)` and popped
/// a fresh modal — turning a single failed trust read into an endless prompt
/// loop. The `TYPEASSIST_AX_PROMPT` env still exists for the headless
/// walking-skeleton (no UI to drive the grant); the app just never sets it.
fn spawn_sidecar<R: Runtime>(
    app: &AppHandle<R>,
) -> Result<
    (
        tokio::sync::mpsc::Receiver<CommandEvent>,
        tauri_plugin_shell::process::CommandChild,
    ),
    Box<dyn std::error::Error>,
> {
    let mut cmd = app.shell().sidecar("typeassist-input-macos")?;
    // Phase 0 / M3 debug: propagate the AX-geometry probe flag to the
    // sidecar so it runs the feasibility probe under the app's *working*
    // Accessibility grant (a Terminal launch of the same binary hits
    // kAXErrorCannotComplete (-25204) — the grant is attributed to the
    // launch context, not the binary). Launch with `TYPEASSIST_AX_PROBE=1
    // just dev` and watch the sidecar's stderr in the dev console.
    if std::env::var("TYPEASSIST_AX_PROBE").as_deref() == Ok("1") {
        cmd = cmd.env("TYPEASSIST_AX_PROBE", "1");
    }
    Ok(cmd.spawn()?)
}

/// Try to respawn the sidecar, replacing the receiver and child handles
/// in place. Returns `true` on success.
///
/// Caps total attempts via the sliding window — once
/// [`MAX_RESPAWN_ATTEMPTS`] are recorded within [`RESPAWN_WINDOW`], the
/// next call refuses ("we've tried enough"). Manual
/// [`EngineControl::RestartCapture`] clears `attempts` before calling
/// this, so the user always gets at least one fresh chance.
///
/// On failure (either cap hit OR spawn errored), the existing handles
/// are left untouched — the caller should mark health Stopped and
/// continue the loop so the control channel stays live.
fn try_hard_restart<R: Runtime>(
    app: &AppHandle<R>,
    rx: &mut tokio::sync::mpsc::Receiver<CommandEvent>,
    child: &mut tauri_plugin_shell::process::CommandChild,
    attempts: &mut Vec<Instant>,
) -> bool {
    let now = Instant::now();
    attempts.retain(|t| now.duration_since(*t) < RESPAWN_WINDOW);
    if attempts.len() >= MAX_RESPAWN_ATTEMPTS {
        tracing::error!(
            "sidecar respawn refused — {}/{} attempts in last {}s",
            attempts.len(),
            MAX_RESPAWN_ATTEMPTS,
            RESPAWN_WINDOW.as_secs()
        );
        return false;
    }
    attempts.push(now);
    match spawn_sidecar(app) {
        Ok((new_rx, new_child)) => {
            *rx = new_rx;
            *child = new_child;
            tracing::info!(
                "sidecar respawned ({}/{} attempts in window)",
                attempts.len(),
                MAX_RESPAWN_ATTEMPTS
            );
            true
        }
        Err(e) => {
            tracing::error!("sidecar respawn failed: {e}");
            false
        }
    }
}

/// Transition `current` to `new` if they differ, emitting the
/// [`EVT_CAPTURE_HEALTH`] event on transition. Returns `true` iff a
/// transition fired. Side-effect free apart from the emit + the
/// mutation of `current`.
fn transition_capture_health<R: Runtime>(
    app: &AppHandle<R>,
    current: &mut CaptureHealth,
    new: CaptureHealth,
) -> bool {
    if *current != new {
        *current = new;
        let _ = app.emit(EVT_CAPTURE_HEALTH, CaptureHealthEvent { state: new });
        tracing::info!("capture health -> {:?}", new);
        true
    } else {
        false
    }
}

pub fn spawn<R: Runtime>(
    app: &AppHandle<R>,
) -> Result<EngineControlSender, Box<dyn std::error::Error>> {
    // `sidecar_child` owns the parent-side write-end of the sidecar's
    // stdin pipe. It is **moved into the async task below** and dropped
    // when that task ends — see the load-bearing comment at the bottom
    // of the closure for the lifetime contract.
    let (mut rx, mut sidecar_child) = spawn_sidecar(app)?;
    let app_handle = app.clone();

    // Control channel: Tauri commands → engine task. Unbounded so the
    // UI thread is never blocked. The returned sender is `manage`d by
    // Tauri and cloned per command invocation.
    let (control_tx, mut control_rx) = tokio::sync::mpsc::unbounded_channel::<EngineControl>();

    tauri::async_runtime::spawn(async move {
        // Before any store is read: protect newer files, migrate, expire.
        if let Some(dir) = typeassist_dir() {
            let r = crate::data_upgrade::upgrade(&dir, now_ms(), KEEP_GUESS_LEDGER);
            tracing::info!("DATA_UPGRADE {r:?}");
            if r.failures > 0 {
                tracing::warn!("DATA_UPGRADE_INCOMPLETE failures={}", r.failures);
            }
        }
        // Set by Delete everything: nothing is learned until onboarding is
        // completed again.
        let onboarding_pending_path =
            typeassist_dir().map(|d| d.join(crate::backup::ONBOARDING_PENDING_FILE));
        let mut awaiting_onboarding = onboarding_pending_path.as_deref().is_some_and(Path::exists);
        let mut setup_dropped: u64 = 0;
        // L2 lives here for the life of the engine. Single owner, single async
        // task — no sync needed.
        let mut model = BehaviouralModel::new();
        let rhythm_path = typeassist_dir().map(|d| d.join(RHYTHM_FILE));
        let mut rhythm = rhythm_path
            .as_deref()
            .map(rhythm_store::load)
            .unwrap_or_default();
        model.motor_baseline.restore(&rhythm.file.baseline);
        let mut last_rhythm_save_ms: u64 = 0;
        // L4 streaming tokenizer (Component 1 of the Observing brief) —
        // the SINGLE source of word-boundary truth. The lexicon / candidate
        // / score / decision pipeline all consume sealed Word tokens from
        // here; no parallel word-buffer exists. We do keep a tiny char
        // buffer for the current line so backspaces can rebuild cheaply
        // (the tokenizer itself is forward-only).
        let mut tokenizer = Tokenizer::new();
        let mut line_buf: Vec<char> = Vec::new();
        // Component 4 motor-evidence proxy. Parallel to `line_buf`: one
        // entry per char carrying that key's `dwell_ms`. Pasted /
        // auto-filled / synthetic chars arrive with no press/release
        // timing (dwell == 0) and fail [`has_motor_evidence`] by
        // construction, so the decision ledger never captures them.
        // Stays in lock-step with `line_buf` across inserts, backspaces,
        // and line resets; replays read it as the source of truth.
        let mut line_dwells: Vec<u32> = Vec::new();
        // L4 Observing brief, Component 2: span anchor tracker. The tracker
        // is engine-owned (not panel-side) so its edit-delta logic is pure
        // Rust and the panel just renders snapshots. Each sealed Word token
        // is offered to `try_register` (it dedupes replay).
        let mut anchors = AnchorTracker::new();
        // L4 Observing brief, Component 4: bounded in-memory decision
        // ledger. Owns Pending records keyed by anchor id; outcome
        // resolution is C5. Lives for the life of the engine; no disk
        // writes by design.
        let mut ledger = DecisionLedger::new();
        // L4 Observing brief, Component 5a: outcome resolver. Watches
        // each anchor's state + content, debounces, and transitions
        // ledger records through their final outcome. Ticked once per
        // edit alongside the anchor snapshot emit — the user typing
        // the next word's first letter is also what surfaces the
        // PREVIOUS word's resolution. No background timer in 5a:
        // resolutions land on the next keystroke after the debounce
        // window. Idle gaps with no further input leave the record
        // Pending until the next key arrives — fine for the debug
        // panel; revisit if real users notice.
        let mut resolver = OutcomeResolver::new();
        // C5c motor resolver — a SECOND resolver instance with its own
        // stability cache, resolving the motor ledger (every word). Kept
        // separate from the decision resolver so the two passes never share
        // per-anchor state. See `tick_resolver`.
        let mut motor_resolver = OutcomeResolver::new();
        // L4 Observing brief, Component 5b Phase 1: lexicon proposer.
        // Watches Kept outcomes from the resolver, classifies each
        // word's promotion lane and motor verdict, and emits per-word
        // proposals to the debug panel. **Observe-only** this phase —
        // does NOT touch `lexicon.is_known`. Reacts to revisable
        // resolver transitions: Kept-then-Corrected retracts the
        // contribution so a kept-then-corrected word never stays
        // promoted.
        let mut proposer = LexiconProposer::new();
        // Re-seat the Confirmed words saved by a previous run so a word the user
        // confirmed stays known (and a valid suggestion target) across restarts.
        // Entries that no longer belong (now in the bundled dictionary, or a
        // spelling variant) are dropped, and the file is rewritten to match.
        let learned_lexicon_path = learned_lexicon_path();
        let mut lex_last_persisted: usize = 0;
        let mut lex_restored_at_start: u64 = 0;
        if let Some(p) = learned_lexicon_path.as_deref() {
            let report = proposer.restore_state(correction_engine::load_learned_state(p));
            lex_last_persisted = report.restored;
            lex_restored_at_start = report.restored as u64;
            if report.skipped > 0 || report.merged > 0 {
                proposer.mark_dirty();
            }
            tracing::info!(
                "LEXICON_LOADED restored={} skipped={} merged={} path={:?}",
                report.restored,
                report.skipped,
                report.merged,
                p
            );
        }
        // L4 Observing brief, Component 5c: motor map. Learns this user's
        // per-key slip distribution from resolved Kept / CorrectedToOther
        // outcomes (fed in `tick_resolver`). Loaded from disk on startup;
        // saved every 100 observations + on graceful shutdown; a DAILY dated
        // snapshot is written by the watchdog, plus one at startup before any
        // writes (Principle #6 — every meaningful state is preserved).
        // **Observe-and-store only** — the L2→L3 kill-switch stays OFF; nothing
        // here feeds a correction back. Paths resolve under `~/.typeassist`;
        // `None` (HOME unset) degrades to an in-memory map with no durability.
        let motor_map_path = motor_map_path();
        let snapshots_dir = snapshots_dir();
        let mut motor_map = match motor_map_path.as_deref() {
            Some(path) if path.exists() => match MotorMap::load_from(path) {
                Ok(map) => {
                    tracing::info!(
                        "MOTOR_MAP_LOADED obs={} keys={} path={:?}",
                        map.total_observations(),
                        map.len(),
                        path
                    );
                    map
                }
                Err(e) => {
                    // Don't clobber a possibly-recoverable file by silently
                    // starting fresh — surface it and keep going in memory.
                    tracing::warn!("motor map load failed ({e}); starting fresh in memory");
                    MotorMap::new()
                }
            },
            _ => MotorMap::new(),
        };
        // Stats ledger: the durable per-key daily record, fed only from the
        // map's own writes (so the two cannot disagree). Its own file, the same
        // 30 s cadence as the other learning stores.
        motor_map.enable_tap();
        let stats_path = typeassist_dir().map(|d| d.join(stats_ledger::STATS_FILE));
        let mut stats = stats_path
            .as_deref()
            .map(stats_ledger::load)
            .unwrap_or_default();
        if let Some(dir) = typeassist_dir() {
            backfill_totals(&mut stats, &dir);
        }
        // Which insight rules have ever spoken, and which this Mac has shown.
        let seen_path = typeassist_dir().map(|d| d.join(insights_seen::SEEN_FILE));
        let mut seen = seen_path
            .as_deref()
            .map(insights_seen::load)
            .unwrap_or_default();
        let mut stats_device: Option<String> = None;
        let mut last_stats_save_ms: u64 = 0;
        // C5e local vocabulary tally — counts is_known words the user types
        // correctly and leaves in place, for a FUTURE personal-frequency
        // candidate-ranking experiment (observe-only; nothing reads it back
        // into correction yet). Its own file beside the motor map; load-fail
        // keeps going in memory rather than clobbering a recoverable file.
        // Privacy-gated to is_known words, so the file can never hold a name,
        // password, ID, or any out-of-dictionary string.
        let word_freq_path = word_freq_path();
        let word_freq_snapshots_dir = word_freq_snapshots_dir();
        let mut word_freq = match word_freq_path.as_deref() {
            Some(path) if path.exists() => match WordFreq::load_from(path) {
                Ok(wf) => {
                    tracing::info!(
                        "WORD_FREQ_LOADED words={} tokens={:.0} path={:?}",
                        wf.len(),
                        wf.total_count(),
                        path
                    );
                    wf
                }
                Err(e) => {
                    tracing::warn!("word-freq tally load failed ({e}); starting fresh in memory");
                    WordFreq::new()
                }
            },
            _ => WordFreq::new(),
        };
        let mut last_word_freq_save_ms: u64 = 0;
        // C5e: while a warm-up / Practice round is on screen, typed text is
        // app-generated, so the word-freq tally skips it (the motor map still
        // observes — that's the point of practice). Flipped by
        // `EngineControl::SetPromptedCaptureActive` from the panel's show/hide.
        let mut prompted_capture_active = false;
        // C5d word-pattern store — learns typed→target word corrections,
        // observe-only (kill-switch OFF). Its own file beside the motor map;
        // load-fail keeps going in memory rather than clobbering a recoverable
        // file. No dated snapshot (the live file is the durability this slice;
        // snapshots/ is motor-map-shaped — see `word_patterns_path`).
        let word_patterns_path = word_patterns_path();
        let mut word_patterns = match word_patterns_path.as_deref() {
            Some(path) if path.exists() => match WordPatternStore::load_from(path) {
                Ok(store) => {
                    tracing::info!(
                        "WORD_PATTERNS_LOADED patterns={} obs={} path={:?}",
                        store.len(),
                        store.total_observations(),
                        path
                    );
                    store
                }
                Err(e) => {
                    tracing::warn!(
                        "word-pattern store load failed ({e}); starting fresh in memory"
                    );
                    WordPatternStore::new()
                }
            },
            _ => WordPatternStore::new(),
        };
        // Per-pattern bubble-outcome tracking starts (idempotent; stamps the
        // 'tracked since' date the first time only).
        word_patterns.start_outcome_tracking(now_ms());
        let mut last_word_patterns_save_ms: u64 = 0;
        // Guesser accuracy scoreboard (M3 Phase 1, observe-only) — measures how
        // often the guesser's top guess matches the user's actual fix. Its own
        // file beside the word-pattern store; load-fail keeps going in memory
        // rather than clobbering a recoverable file. Never read back into
        // correction — measurement only.
        let guess_accuracy_path = guess_accuracy_path();
        let mut guess_ledger = match guess_accuracy_path.as_deref() {
            Some(path) if path.exists() => match GuessLedger::load_from(path) {
                Ok(ledger) => {
                    tracing::info!(
                        "GUESS_LEDGER_LOADED patterns={} tries={} hits={} path={:?}",
                        ledger.len(),
                        ledger.overall().tries,
                        ledger.overall().hits,
                        path
                    );
                    ledger
                }
                Err(e) => {
                    tracing::warn!("guess-accuracy ledger load failed ({e}); starting fresh");
                    GuessLedger::new()
                }
            },
            _ => GuessLedger::new(),
        };
        let mut last_guess_ledger_save_ms: u64 = 0;
        // M3 correction Step 1 — the manual correction allow-list + master
        // gate. The engine task is its sole writer; loaded once here, mutated
        // in-memory on EngineControl + Escape-undo, flushed atomically. A
        // load failure keeps going with the shipped-dark default (gate off, no
        // patterns) rather than clobbering the user's curated file — but, since
        // the default would silently disable corrections, it is logged loud.
        let allow_list_path = allow_list_path();
        let mut allow_list = match allow_list_path.as_deref() {
            Some(path) => match crate::allow_list::AllowList::load_from(path) {
                Ok(al) => {
                    tracing::info!(
                        "ALLOW_LIST_LOADED enabled={} patterns={} path={:?}",
                        al.correction_enabled,
                        al.patterns.len(),
                        path
                    );
                    al
                }
                Err(e) => {
                    tracing::warn!(
                        "allow-list load failed ({e}); corrections OFF this session (shipped-dark default)"
                    );
                    crate::allow_list::AllowList::new()
                }
            },
            None => crate::allow_list::AllowList::new(),
        };
        // C5c motor ledger — the motor map's own record stream: EVERY
        // motor-evidenced sealed word (known included), lean records the
        // shared resolver verdicts. Decouples the motor map from the
        // decision ledger's lexicon Known-skip (the sealed→verdict cliff).
        // In-memory only, like the decision ledger.
        let mut motor_ledger = MotorLedger::new();
        // Watch Dog Not Attack Dog (M3 autocorrect coexistence): behavioural
        // sense of an active competing corrector. Global (decision ii), so no
        // app identity is ever held. Fed by host-redundant footprints in
        // `tick_resolver`; read by the fire gate; reset on focus change; decayed
        // by the watchdog.
        let mut competitor_sense = CompetitorSense::default();
        // Early space-drift is NATIVE-ONLY: the latest surface verdict from L1
        // (`InputEvent::WebHost`, a single content-free bool — the focused field is a
        // web / contenteditable host or not). `None` until L1 has reported (and again
        // after a sidecar restart) — the drift check fails closed on `None`. The
        // TF-08b weld-suppression gate reads the SAME signal as `web_host == Some(true)`
        // (unreported ⇒ `None` ⇒ fire as today, exactly the old `false` default).
        let mut web_host: Option<bool> = None;
        // L1's latest re-split-surface verdict (`InputEvent::ResplitSurface`): `true` =
        // the surface is caret-blind and not one where a re-split was measured to land
        // by count, so space-drift offers (early and pair) are withheld. `false` until
        // reported and again after a sidecar restart; the helper's accept-time refusal
        // is the net for anything that slips through.
        let mut resplit_withhold = false;
        // TF-08 host-scoped suppression: the latest injection dead-zone verdict
        // from L1 (`InputEvent::InjectionZone`). `true` ⇒ the focused field is a
        // place a synthetic correction can't land (Safari web/contenteditable on
        // Intel — phantom AX caret), so the fire gate goes WATCH-ONLY there.
        // Level signal, updated on focus change + heartbeat; default `false` so
        // nothing changes for native fields, Chrome, or Apple Silicon.
        let mut injection_dead_zone = false;
        // Daily-snapshot bookkeeping (Principle #6): the calendar date whose
        // snapshot we've already handled this run, seeded from the newest dated
        // file on disk so the first event of a *new* calendar day is detected
        // correctly across restarts.
        let mut last_snapshot_date: Option<(i64, u32, u32)> = snapshots_dir
            .as_deref()
            .and_then(most_recent_snapshot_ms)
            .map(ymd_from_epoch_ms);
        // **Startup snapshot (Principle #6).** Preserve the as-loaded state
        // BEFORE the loop mutates the live map, so every launch leaves a
        // checkpoint — even a session that crashes before its first flush.
        // Dated files are NEVER overwritten or deleted by the engine: write
        // today's only if absent, so snapshots accumulate as durable history.
        if let Some(dir) = snapshots_dir.as_deref() {
            let now = now_ms();
            let today = dir.join(format!("{}.json", snapshot_date(now)));
            if !today.exists() {
                let _ = std::fs::create_dir_all(dir);
                match motor_map.write_snapshot(&today) {
                    Ok(()) => tracing::info!("MOTOR_SNAPSHOT_STARTUP path={today:?}"),
                    Err(e) => tracing::warn!("startup motor snapshot failed: {e}"),
                }
            }
            // Mark today handled (whether we wrote or it already existed), so
            // the watchdog only acts when the calendar day rolls over.
            last_snapshot_date = Some(ymd_from_epoch_ms(now));
        }
        // C5e word-tally daily snapshot bookkeeping (Principle #6) — its own
        // directory + date guard, mirroring the motor map. Startup snapshot
        // preserves the as-loaded tally before the loop mutates it.
        let mut last_word_freq_snapshot_date: Option<(i64, u32, u32)> = word_freq_snapshots_dir
            .as_deref()
            .and_then(most_recent_snapshot_ms)
            .map(ymd_from_epoch_ms);
        if let Some(dir) = word_freq_snapshots_dir.as_deref() {
            let now = now_ms();
            let today = dir.join(format!("{}.json", snapshot_date(now)));
            if !today.exists() {
                let _ = std::fs::create_dir_all(dir);
                match word_freq.write_snapshot(&today) {
                    Ok(()) => tracing::info!("WORD_FREQ_SNAPSHOT_STARTUP path={today:?}"),
                    Err(e) => tracing::warn!("startup word-freq snapshot failed: {e}"),
                }
            }
            last_word_freq_snapshot_date = Some(ymd_from_epoch_ms(now));
        }
        // Last time the live motor map was flushed to disk. Drives the
        // periodic flush (see `flush_motor_map`); 0 means "never this
        // session" so the first dirty watchdog tick flushes promptly.
        let mut last_motor_save_ms: u64 = 0;
        // Capture-integrity funnel (Principle #7). Per-session boundary
        // counters; dumped on the Cmd+Shift+F chord and every 60s.
        let mut funnel = Funnel::new(now_ms());
        funnel.lex_restored = lex_restored_at_start;
        // Build marker (Principle #7 observability): one line at engine startup so
        // the dev Terminal proves WHICH build is running — the bubble suggest path
        // (fire from the classifier, accept via ShiftTap), not a stale engine.
        tracing::info!(
            "ENGINE_BUILD feature=correction_bubble fire_lane=classifier \
             suggest_event=corrections://suggested accept=shift_tap undo=revert_only"
        );
        // M3 correction bubble: the last APPLIED fix, retained so a single Escape
        // within `UNDO_WINDOW_MS` reverts it (revert only — no teach-stop).
        // Disarmed on revert, on any other keystroke (implicit commit), and on
        // window timeout (watchdog).
        let mut last_correction: Option<LastCorrection> = None;
        // M3 correction bubble: the correction currently SUGGESTED (bubble up),
        // armed at seal and accepted by an isolated Shift tap. Cleared by any
        // keystroke past the word, a caret move, the ~5s timeout, or a newer
        // suggestion — so an accept only ever injects against the live caret.
        let mut pending_suggestion: Option<PendingSuggestion> = None;
        // Long-word two-drift offer: the worker, its counters, and what the seal knew
        // when it queued the word (see `LateSeal`). The answer is a `select!` arm below.
        let (mut two_drift, mut fire_rx) = crate::two_drift_fire::TwoDriftFire::open();
        let mut late_seal: Option<LateSeal> = None;
        let mut fire_seq: u64 = 0;
        // Ignored-bubble memory for SELF_MATCHED (in-memory only, text never persisted).
        let mut bubbles =
            BubbleLedger::with_diary(ResolutionDiary::open(typeassist_dir(), now_ms()));
        // Early space-drift (Build 3a): the per-user record + reconcile counters.
        bubbles.drift = DriftLedger::open(typeassist_dir());
        bubbles.pair = crate::pair_ledger::PairLedger::open(typeassist_dir());
        // Shadow reach: observe only. The worker gets the patterns and per-key
        // counts before the first word is polled.
        bubbles.reach = crate::reach_shadow::ReachShadow::open(typeassist_dir());
        bubbles.reach.refresh(&word_patterns, &stats, now_ms());
        let taps_path = typeassist_dir().map(|d| d.join(TAPS_FILE));
        if let Some(path) = taps_path.as_deref() {
            bubbles.taps = TapLedger::load(path);
            bubbles.taps.prune(&oldest_tap_day(now_ms()));
        }
        let mut last_taps_save_ms: u64 = 0;
        let mut last_pair_save_ms: u64 = 0;
        // UK English (v0.3.0): the spelling variant a suggestion should use for a
        // variant word, set from the OS locale by L5 via
        // `EngineControl::SetSpellingVariant`. Defaults to American until L5
        // reports — safe, since it only rewrites British-spelled targets and
        // leaves everything else as typed. Never persisted (Principle #8).
        let mut spelling_variant = SpellingVariant::default();
        // Count of injected events (backspaces + replacement chars) we still
        // expect to see echoed back through the L1 tap. The tap re-captures our
        // own injection (`.cgSessionEventTap` sees posted events), so each
        // correction's keystrokes stream back in; we skip exactly this many so
        // they never reach the pipeline (no re-learn, no buffer desync, and —
        // critically — they don't disarm the undo before the user's Escape).
        // Counting-based on purpose: an `eventSourceUserData` tag did NOT
        // survive the post→tap round-trip in practice. The echo arrives
        // back-to-back (~1 ms apart), far faster than a human, so it always
        // drains before the next real key.
        let mut pending_echo: u32 = 0;
        // The accept check: one request in flight at a time, every one counted.
        let mut in_flight: Option<InFlight> = None;
        let mut accept_ledger = AcceptLedger::default();
        let mut next_inject_id: u32 = 0;
        // Progress Statistics: the current day's live word/slip tally, seeded
        // from disk so a mid-day restart resumes today's counts rather than
        // resetting them. The watchdog upserts + rolls it (see `tick_progress`).
        let progress_path = progress_snapshots_path();
        let mut tally = load_daily_tally(progress_path.as_deref(), now_ms());
        tracing::info!(
            "PROGRESS_LOADED date={} words={} slips={} coord={} precis={}",
            tally.date_str(),
            tally.words,
            tally.slips,
            tally.coord,
            tally.precis
        );
        let mut last_progress_save_ms: u64 = 0;
        // L4 lexicon (Component 3a). Process-wide singleton — first touch
        // parses the ~50k-entry bundled list; subsequent reads are HashMap
        // lookups. Read-only this slice: scoring/correction come later.
        let lexicon: &'static Lexicon = Lexicon::shared();
        // Caret position in `line_buf` (char index). Anchor edit deltas
        // (p, d, i) are computed from this. Updated on inserts, backspaces,
        // and Left / Right / Home / End nav keys; mouse-click moves and
        // paste are intentionally out of scope (Component 5 AX backstop).
        let mut caret: usize = 0;
        // **Hard pause** — when true, Key/Backspace events from the
        // sidecar are dropped before model.ingest and never reach
        // tokenizer / decision / ledger / proposer. Lifecycle events
        // (Ready/PermissionRequired/Shutdown) flow through unchanged.
        // Toggled by [`EngineControl::SetInputPaused`]; transition to
        // true flushes line state (line_buf / line_dwells / caret /
        // anchors / tokenizer) so the engine wakes on a clean
        // boundary when input resumes.
        let mut input_paused: bool = false;
        // **C5 capture-health** — last heartbeat arrival from the
        // sidecar + the tap_enabled flag it carried. The watchdog in
        // commit O will read these on a timer to detect staleness;
        // commit M only emits transitions in response to incoming
        // heartbeats, so `Unknown` is the initial state (no heartbeat
        // seen yet) and only an explicit Heartbeat event can change it.
        // **Capture-health watchdog state.** `last_heartbeat_at` is
        // stamped each time the sidecar's Heartbeat event arrives;
        // the periodic watchdog tick reads it to derive staleness.
        // `respawn_attempts` is a sliding window of when we tried to
        // hard-restart the sidecar — capped at MAX_RESPAWN_ATTEMPTS
        // within RESPAWN_WINDOW so a crashing sidecar can't burn CPU
        // forever. Manual RestartCapture clears the window (the user
        // explicitly asked for a fresh start).
        let mut last_heartbeat_at: Option<Instant> = None;
        let mut current_capture_health: CaptureHealth = CaptureHealth::Unknown;
        let mut respawn_attempts: Vec<Instant> = Vec::new();
        // True while there is no sidecar to read from (a respawn was refused or
        // failed and `rx` is the old, closed receiver). A closed receiver is
        // ALWAYS ready, and the select below is `biased` toward it, so without
        // this flag it would starve the control channel and the watchdog: a
        // manual RestartCapture (Reconnect, or onboarding re-probing after the
        // permission is granted) would sit unread until the old attempt window
        // expired by itself (measured: ~30 s on macOS 13.0 first run).
        let mut sidecar_gone = false;
        let mut gone_retry = tokio::time::interval(std::time::Duration::from_secs(5));
        gone_retry.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        // Last time a keystroke (Key/Backspace) arrived — drives the idle
        // line-buffer reset (desync recovery). See [`LINE_IDLE_RESET_MS`].
        let mut last_text_input_at: Instant = Instant::now();

        // **Capture-health watchdog** — ticks every 1s, reads
        // `last_heartbeat_at` to derive freshness, and drives
        // `current_capture_health` to Unhealthy / Stopped on
        // staleness. Also auto-attempts hard restart when Stopped
        // (within the attempt window) and re-emits health state
        // every ~5s so panel reloads converge without waiting for
        // the next transition.
        let mut watchdog = tokio::time::interval(std::time::Duration::from_secs(1));
        watchdog.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut watchdog_ticks: u64 = 0;

        // Menu-bar icon state, driven by the single capture-stopped signal.
        // `last_tray_icon` is the last `(not_active, attention board)` actually
        // pushed to the OS (`None` until the first set): unchanged is a no-op.
        let mut last_tray_icon: Option<(bool, Board)> = None;

        // Debounced menu-bar "capture active?" state (drives EVT_CAPTURE_UI).
        // `non_live_since` = when health last LEFT Live (None while Live), so the
        // debounce is measured from the start of the outage; `ui_not_active` is
        // the settled flag the UI renders. `permission_ok` tracks the sidecar's
        // Accessibility grant — flipped false on a `PermissionRequired`, true on
        // any heartbeat (a heartbeat means the sidecar built a tap → grant in
        // effect) — and chooses the recovery action. `last_ui_emit` dedupes the
        // EVT_CAPTURE_UI emit.
        let mut non_live_since: Option<Instant> = None;
        // `ever_live` latches true on the first Live heartbeat. Until then the
        // menu-bar state is `NotStarted`, never `Active` — the tray must derive
        // "active" from an OBSERVED probe, not assume it (Principle #7).
        let mut ever_live = false;
        let mut permission_ok = true;
        // (a) QA-20: the sidecar's per-heartbeat Accessibility grant (from
        // `PermissionStatus`), tracked SEPARATELY from `permission_ok`. Revoking
        // Accessibility at runtime does NOT stop the already-built tap (it rides
        // on Input Monitoring), so heartbeats keep arriving and `permission_ok`
        // stays true — but corrections can no longer inject. This authoritative
        // per-grant read is what surfaces that degraded state to the tray.
        let mut accessibility_ok = true;
        let mut last_ui_emit: Option<CaptureUiEvent> = None;

        // The receive loop selects between the sidecar event stream,
        // the control channel, and the capture-health watchdog so:
        //   - keystroke events run fastest (biased ordering),
        //   - Tauri commands are processed without waiting for the
        //     next keystroke,
        //   - the watchdog detects silent capture death even when
        //     neither stream is active.
        // `biased` keeps sidecar events ahead of the other arms when
        // multiple are ready — input ordering matters, control and
        // watchdog ticks don't.
        'engine_loop: loop {
            tokio::select! {
                biased;
                // While the sidecar is gone this arm is off, so control commands
                // and the watchdog are read; the retry arm below re-spawns.
                event = rx.recv(), if !sidecar_gone => {
                    let Some(event) = event else {
                        // rx is closed but no Terminated arm fired —
                        // sidecar dropped its stdout / event stream
                        // without a clean signal. Treat as termination
                        // and try respawn through the same path.
                        tracing::warn!(
                            "sidecar event stream closed — attempting hard restart"
                        );
                        transition_capture_health(
                            &app_handle,
                            &mut current_capture_health,
                            CaptureHealth::Stopped,
                        );
                        if try_hard_restart(
                            &app_handle,
                            &mut rx,
                            &mut sidecar_child,
                            &mut respawn_attempts,
                        ) {
                            // A new sidecar has not reported its surface yet.
                            web_host = None;
                        resplit_withhold = false;
                            sidecar_gone = false;
                            last_heartbeat_at = Some(Instant::now());
                        } else {
                            // Respawn refused or failed — rx is still
                            // the old closed receiver. Sleep before
                            // the next loop iteration so we don't
                            // tight-loop on `rx.recv() -> None`. The
                            // attempt window keeps sliding; once 30s
                            // pass since the oldest attempt, the cap
                            // releases and we can try again. The
                            // control channel stays live throughout
                            // so manual Restart capture works.
                            sidecar_gone = true;
                        }
                        continue;
                    };
                    match event {
                CommandEvent::Stdout(bytes) => {
                    // Plugin already splits on newline; one event = one line.
                    let line = match std::str::from_utf8(&bytes) {
                        Ok(s) => s.trim(),
                        Err(_) => continue,
                    };
                    if line.is_empty() {
                        continue;
                    }
                    let Ok(parsed) = serde_json::from_str::<InputEvent>(line) else {
                        continue;
                    };

                    // FIRE_TIMING t0 — wall-clock instant the engine received this
                    // keystroke line from the L1 sidecar. `now_ms()` is UNIX-epoch
                    // ms, the SAME clock as the webview's `Date.now()`, so the t0..t4
                    // stamps logged across Rust + JS are directly comparable. Used
                    // only by the suggestion fire site below; harmless on other
                    // events. (Measurement only — does not affect firing.)
                    let t_recv = now_ms();

                    // Hard pause: drop keystrokes at the engine boundary.
                    // Lifecycle events (Ready/PermissionRequired/Shutdown)
                    // still flow — those aren't input, they're the sidecar
                    // telling us what state it's in. Continues the outer
                    // 'engine_loop so the next sidecar event (or control
                    // command) is awaited.
                    // M3 correction Step 1 — drop our own injection echo. The
                    // tap re-captures the keystrokes we posted to apply a
                    // correction (or its undo); skip exactly the number we
                    // injected so they never enter the pipeline. Echo is NOT
                    // user input, so this is BEFORE the funnel counts it — and
                    // before the undo block, so the echo can't disarm a pending
                    // Escape undo. See `pending_echo`.
                    if pending_echo > 0
                        && matches!(
                            parsed,
                            InputEvent::Key { .. } | InputEvent::Backspace { .. }
                        )
                    {
                        pending_echo -= 1;
                        continue;
                    }

                    // After Delete everything, until setup is done again.
                    if awaiting_onboarding
                        && matches!(
                            parsed,
                            InputEvent::Key { .. } | InputEvent::Backspace { .. }
                        )
                    {
                        setup_dropped += 1;
                        continue;
                    }

                    // M3 bubble gating: a pending suggestion stays ACCEPTABLE while
                    // the user types ON (anchored accept), but is dropped the moment
                    // they do anything that isn't a clean forward keystroke. The
                    // per-event keep/dismiss decision lives in the Key / Backspace
                    // arms (which know forward-vs-edit-vs-nav); here we only handle
                    // the simplest case — a Backspace is always an edit, so dismiss.
                    // (Bias hard toward dismiss: a missed accept is fine, a
                    // wrong-place edit is not.)

                    // Funnel L1 boundary: count every raw typing event from
                    // the sidecar BEFORE any filtering (pause / modifier /
                    // non-text), so `received` is the true denominator.
                    if matches!(
                        parsed,
                        InputEvent::Key { .. } | InputEvent::Backspace { .. }
                    ) {
                        funnel.keystrokes_received += 1;
                        // Mark activity for the idle line-buffer reset: any
                        // keystroke means the user is present, so the buffer
                        // is not stale yet.
                        last_text_input_at = Instant::now();
                        let escape = matches!(&parsed, InputEvent::Key { key, .. } if key == "\u{1b}");
                        if !escape && bubbles.taps.awaiting_key() {
                            bubbles.taps.typed(&local_date(now_ms()), now_ms());
                        }
                    }
                    // QA-15 space-drop reconciliation (observe-only): a space the
                    // engine RECEIVED here is matched against the tap's keyDown
                    // count (the `SpaceObserved` arm below). Counted pre-filter so
                    // it reconciles at the same L1 boundary as `received`.
                    if let InputEvent::Key { key, .. } = &parsed {
                        if key == " " {
                            funnel.note_space_accepted();
                        }
                    }

                    if input_paused
                        && matches!(
                            parsed,
                            InputEvent::Key { .. } | InputEvent::Backspace { .. }
                        )
                    {
                        tracing::info!(target: crate::debug_logging::TYPED, "PAUSED-DROP kind={:?} input_paused={}", parsed, input_paused);
                        continue;
                    }

                    // **C5c Layer A** — probe the motor baseline for this
                    // keystroke's anomaly BEFORE ingest mutates the
                    // baseline (otherwise the score reflects "the user
                    // including this keystroke," not "the user's prior
                    // model"). Lifecycle/Backspace events have no key
                    // to score → no event emitted.
                    let motor_keystroke_event: Option<MotorKeystrokeEvent> =
                        if let (
                            true,
                            InputEvent::Key {
                                key,
                                timestamp_ms,
                                dwell_ms,
                                ..
                            },
                        ) = (SEND_MODEL_SNAPSHOTS, &parsed)
                        {
                            let (hand, finger) = match volatility_map::finger_for(key) {
                                Some((h, f)) => (Some(h), Some(f)),
                                None => (None, None),
                            };
                            let anomaly = model.motor_baseline.keystroke_anomaly(
                                key,
                                *timestamp_ms,
                                *dwell_ms,
                            );
                            Some(MotorKeystrokeEvent {
                                key: key.clone(),
                                timestamp_ms: *timestamp_ms,
                                dwell_ms: *dwell_ms,
                                hand,
                                finger,
                                anomaly,
                            })
                        } else {
                            None
                        };

                    // Observe-only L2 dispatch. Only Key/Backspace flow into
                    // the model — sidecar lifecycle events (Ready/Shutdown/…)
                    // aren't keystrokes. Measured on its own so the debug view
                    // can show what L2 is costing per keystroke.
                    let ingest_latency_ms = if matches!(
                        parsed,
                        InputEvent::Key { .. } | InputEvent::Backspace { .. }
                    ) {
                        let t_ingest = Instant::now();
                        model.ingest(&parsed);
                        let lat = t_ingest.elapsed().as_secs_f64() * 1000.0;
                        // Drain any slips L2 confirmed during this ingest
                        // and broadcast them — one event per slip so the
                        // panel can mark each in the feed in order.
                        for slip in model.take_new_slips() {
                            let _ = app_handle.emit(EVT_SLIP, slip);
                        }
                        // Broadcast the new model state so the debug "Model
                        // state" tables update live as the user types.
                        // Debug view only: a release build neither builds nor
                        // sends model snapshots on each key.
                        if SEND_MODEL_SNAPSHOTS {
                            let _ = app_handle.emit(EVT_MODEL_SNAPSHOT, model.snapshot());
                        }
                        // C5c Layer A — separate, finer-grained events
                        // for the motor section. Panels that don't care
                        // about motor data can ignore these without
                        // re-parsing the full model snapshot.
                        if SEND_MODEL_SNAPSHOTS {
                            if let Some(ev) = motor_keystroke_event {
                                let _ = app_handle.emit(EVT_MOTOR_KEYSTROKE, ev);
                            }
                            let _ = app_handle.emit(
                                EVT_MOTOR_BASELINE,
                                model.motor_baseline.snapshot(),
                            );
                        }
                        lat
                    } else {
                        0.0
                    };

                    match parsed {
                        InputEvent::Ready => {
                            tracing::info!("sidecar ready — engine listening");
                            // The surface was reported BEFORE this; keep it.
                            web_host = surface_after(web_host, &parsed);
                        }
                        InputEvent::ResplitSurface { withhold } => {
                            if resplit_withhold != withhold {
                                resplit_withhold = withhold;
                                tracing::info!("RESPLIT_SURFACE withhold={withhold}");
                            }
                        }
                        InputEvent::WebHost { web } => {
                            // Level signal from L1 (re-evaluated on its heartbeat; only a
                            // flip is logged). Gates Early space-drift to native fields.
                            if web_host != Some(web) {
                                web_host = Some(web);
                                tracing::info!("WEB_HOST web={web}");
                            }
                        }
                        InputEvent::AutorepeatDropped => {
                            // L1 dropped a non-backspace auto-repeat keystroke.
                            // Count it so capture loss is visible (Principle #7);
                            // it carries no content and feeds no pipeline stage.
                            funnel.autorepeat_dropped += 1;
                        }
                        InputEvent::SpaceObserved { total } => {
                            // QA-15 space-drop detector (Step 1, OBSERVE-ONLY).
                            // The tap saw `total` deliberate space keyDowns; if the
                            // engine has received fewer space Keys than that (beyond
                            // one legitimately in flight), a space was dropped in
                            // capture — the suspected cause of the Google-Docs weld.
                            // Log it, content-free, so the flags can be correlated
                            // against the welds the user actually sees. CHANGES
                            // NOTHING — no compensation, no inject change.
                            if let Some(suspected) = funnel.note_space_observed(total) {
                                tracing::info!(
                                    "SPACE_DROP_SUSPECTED observed={} accepted={} drops_suspected={}",
                                    funnel.space_observed,
                                    funnel.space_accepted,
                                    suspected,
                                );
                            }
                        }
                        InputEvent::InjectionZone { dead } => {
                            // TF-08 host-scoped suppression: L1 reports whether the
                            // focused field is an injection dead zone (Safari
                            // web/contenteditable on Intel — phantom AX caret).
                            // Level signal, so only a flip is logged. Drives the
                            // watch-only fire gate; ingests nothing, counts nothing.
                            if dead != injection_dead_zone {
                                injection_dead_zone = dead;
                                tracing::info!("INJECTION_ZONE dead={dead}");
                            }
                        }
                        InputEvent::PermissionRequired => {
                            tracing::warn!(
                                "sidecar reports a capture permission missing — grant in \
                                 System Settings › Privacy & Security › Accessibility AND \
                                 Input Monitoring (capture needs both; an update can revoke \
                                 either independently)"
                            );
                            // A required grant is gone (Accessibility OR Input
                            // Monitoring — the tap needs Input Monitoring, the AX
                            // API needs Accessibility), revoked or never granted.
                            // Remember it so the not-active menu surfaces
                            // "Reconnect…" rather than "Restart capture" — only
                            // re-granting can recover.
                            permission_ok = false;
                        }
                        InputEvent::Heartbeat { tap_enabled, .. } => {
                            // Capture-health proof-of-life. Stamp the
                            // arrival time + tap_enabled flag and
                            // transition health via the shared helper
                            // (which only emits on actual transitions).
                            // Don't touch the FEED; heartbeats aren't
                            // input. The watchdog tick uses
                            // last_heartbeat_at to drive staleness
                            // transitions when this arm isn't firing.
                            last_heartbeat_at = Some(Instant::now());
                            // A heartbeat means the sidecar is alive and built a
                            // CGEventTap — which requires BOTH the Accessibility
                            // and Input Monitoring grants — so permissions are in
                            // effect again (clears a prior revoke once the
                            // re-grant(s) take hold).
                            permission_ok = true;
                            let new_health = if tap_enabled {
                                CaptureHealth::Live
                            } else {
                                CaptureHealth::Unhealthy
                            };
                            transition_capture_health(
                                &app_handle,
                                &mut current_capture_health,
                                new_health,
                            );
                        }
                        InputEvent::PermissionStatus {
                            accessibility,
                            input_monitoring,
                        } => {
                            // Per-grant snapshot from the sidecar (read-only AX +
                            // IOHID checks). Forward it verbatim to the UI so the
                            // onboarding / Reconnect permission rows can tick each
                            // grant the moment ITS own permission lands. Emitted on
                            // every receipt (not transition-gated) so a window that
                            // opens mid-flow converges to truth within a poll cycle.
                            // Independent of capture-health: `live` (both grants +
                            // tap armed) remains the gate for "capture is running".
                            // Not a keystroke — nothing to count in the funnel.
                            let _ = app_handle.emit(
                                EVT_PERMISSION_STATUS,
                                PermissionStatusEvent {
                                    accessibility,
                                    input_monitoring,
                                },
                            );
                            // (a) QA-20: latch the authoritative Accessibility grant
                            // so the capture-UI can surface a runtime revoke even
                            // while heartbeats (and thus `permission_ok`) stay healthy
                            // on the surviving Input-Monitoring tap.
                            accessibility_ok = accessibility;
                        }
                        InputEvent::Shutdown => break 'engine_loop,
                        InputEvent::CaretMoved { reason } => {
                            rhythm.interrupt();
                            // Fix-B: the L1 adapter saw a gesture that can move
                            // the caret somewhere we can't dead-reckon — a
                            // mouse/trackpad click or a focus/app change. Reset
                            // the line model so a live correction can't fire
                            // against a stale buffer. Content-free event: nothing
                            // to ingest, nothing to count in the funnel.
                            let trigger = reason.as_deref().unwrap_or("caret");
                            reset_line_for_caret_move(
                                &app_handle,
                                &mut tokenizer,
                                &mut line_buf,
                                &mut line_dwells,
                                &mut caret,
                                &mut anchors,
                                &mut last_correction,
                                &motor_ledger,
                                &mut tally,
                                &mut funnel,
                                trigger,
                            );
                            // Watch Dog re-arm: an app/focus change means a
                            // possibly different corrector regime, so hard-reset
                            // the competitor sense and fire normally again (fail
                            // toward firing). A mouse click or up/down within the
                            // same app keeps the sense (the same competitor is
                            // still active). Content-free.
                            //
                            // STEP 1 (observe-only): the single `"focus"` reason
                            // is now split at the L1 boundary into `"app"` (a real
                            // application switch) and `"focus-element"` (an in-app
                            // focused-element re-publish — noisy in rich-text/web
                            // surfaces). Behaviour is UNCHANGED here: both tags
                            // reset the sense exactly as the old `"focus"` did, so
                            // we can first MEASURE how often each fires before
                            // Step 2 narrows this to `"app"` only.
                            if trigger == "app" || trigger == "focus-element" {
                                competitor_sense.reset();
                            }
                            // The caret moved off the boundary — a pending bubble
                            // could no longer inject safely. Drop it and hide it.
                            end_pending_bubble(&mut pending_suggestion, &mut bubbles, &app_handle, Close::Caret);
                        }
                        InputEvent::InjectResult { id, status, deleted, reason } => {
                            let Some(flight) = in_flight.take_if(|f| f.id == id) else {
                                // Answered after we gave it up (already counted as
                                // no_result), or not ours.
                                tracing::warn!("INJECT_RESULT_STALE id={id} status={status:?}");
                                continue;
                            };
                            accept_ledger.note_result(status, reason.as_deref());
                            let injected = status != InjectStatus::Aborted;
                            if injected {
                                pending_echo += deleted + flight.replacement_len;
                            }
                            tracing::info!(
                                "INJECT_RESULT status={status:?} delete_count={deleted} reason={reason:?}"
                            );
                            match flight.request {
                                InjectRequest::Accept(ps) => {
                                    let typed_key = bubble_key(&ps.typed);
                                    let target_key = bubble_key(&ps.target);
                                    let is_drift = ps.span_edit.is_some() && !ps.pair;
                                    let is_pair = ps.pair;
                                    if !injected {
                                        bubbles.taps.injection_failed(&local_date(now_ms()));
                                        // Never claim a fix that didn't land — and never let the
                                        // bubble vanish as if it were ignored: say it was refused.
                                        // One exception: the user kept typing during the helper's
                                        // short second look (`typed_during_check`). They have moved
                                        // on, so a plain dismiss is the honest answer there.
                                        if reason.as_deref() == Some("typed_during_check") {
                                            let _ = app_handle.emit(EVT_CORRECTION_DISMISSED, ());
                                        } else {
                                            emit_accept_refused(&app_handle, reason.as_deref().unwrap_or("aborted"));
                                        }
                                        bubbles.end_unaccepted_bubble(
                                            ps.word_end.saturating_sub(ps.word_len),
                                            &typed_key,
                                            &target_key,
                                            is_drift,
                                            is_pair,
                                            now_ms(),
                                        );
                                        continue;
                                    }
                                    tracing::info!(target: crate::debug_logging::TYPED, 
                                        "CORRECTION_APPLIED typed={:?} target={:?} delete_count={deleted}",
                                        ps.typed,
                                        ps.target
                                    );
                                    funnel.corrections_applied += 1;
                                    tally.add_accepted();
                                    if is_pair {
                                        bubbles.pair.note_taken(now_ms());
                                    } else if is_drift {
                                        bubbles.drift.note_taken();
                                    } else {
                                        record_pattern_outcome(&mut word_patterns, &mut funnel, OutcomeEvent::Accepted, &typed_key, &target_key, now_ms());
                                    }
                                    bubbles.diary.record(DiaryOutcome::Taken, &typed_key, &target_key, None, now_ms());
                                    let undo_ok = undo_available(status, reason.as_deref());
                                    let _ = app_handle.emit(
                                        EVT_CORRECTION_APPLIED,
                                        CorrectionAppliedEvent {
                                            typed: ps.typed.clone(),
                                            target: ps.target.clone(),
                                            undo: false,
                                            undo_available: undo_ok,
                                        },
                                    );
                                    // Arm the 6s Esc-undo (revert only) — except on a
                                    // caret-blind surface, where the revert can't be
                                    // checked. Carry the punct (QA-17) so the revert
                                    // restores the quotes.
                                    if undo_ok {
                                    last_correction = Some(LastCorrection {
                                        after_len: ps.outer_trail_len + 1,
                                        typed: ps.typed,
                                        target: ps.target,
                                        boundary: ps.boundary,
                                        lead: ps.lead,
                                        trail: ps.trail,
                                        fired_at_ms: now_ms(),
                                        span_edit: ps.span_edit,
                                        pair: ps.pair,
                                    });
                                    }
                                }
                                InjectRequest::Revert(lc) => {
                                    if !injected {
                                        let _ = app_handle.emit(EVT_CORRECTION_DISMISSED, ());
                                        continue;
                                    }
                                    funnel.corrections_undone += 1;
                                    bubbles.taps.undone(&local_date(now_ms()));
                                    if lc.pair {
                                        bubbles.pair.note_undone(now_ms());
                                    } else if lc.span_edit.is_some() {
                                        bubbles.drift.note_undone();
                                    } else {
                                        record_pattern_outcome(&mut word_patterns, &mut funnel, OutcomeEvent::Undone, &lc.typed, &lc.target, now_ms());
                                    }
                                    tracing::info!("CORRECTION_UNDONE after_len={}", lc.after_len);
                                    // Bringing the word back is deliberate: it may count again.
                                    ledger.set_bubble_offered(&lc.typed, false);
                                    // The bubble shows the revert direction.
                                    let _ = app_handle.emit(
                                        EVT_CORRECTION_APPLIED,
                                        CorrectionAppliedEvent {
                                            typed: lc.target.clone(),
                                            target: lc.typed.clone(),
                                            undo: true,
                                            undo_available: false,
                                        },
                                    );
                                }
                            }
                            // The tap's echo of our injection is dropped, so the
                            // engine never sees the text change — reset the line.
                            rhythm.interrupt();
                            count_words_before_clear(
                                &anchors,
                                &line_buf,
                                &motor_ledger,
                                &mut tally,
                                &mut funnel,
                            );
                            tokenizer.reset_line();
                            line_buf.clear();
                            line_dwells.clear();
                            caret = 0;
                            anchors.clear();
                            let _ = app_handle.emit(EVT_LINE_RESET, ());
                            let snap = anchors.snapshot();
                            let _ = app_handle.emit(
                                EVT_ANCHOR_SNAPSHOT,
                                anchor_emit_payload(&snap, &line_buf),
                            );
                        }
                        InputEvent::ShiftPress {
                            seq,
                            held_ms,
                            result,
                            cancelled_after_ms,
                        } => {
                            if awaiting_onboarding || input_paused {
                                continue;
                            }
                            let line = bubbles.taps.report(
                                &local_date(now_ms()),
                                seq,
                                held_ms,
                                result,
                                cancelled_after_ms,
                                now_ms(),
                            );
                            if let (Some(line), Some(dir)) = (line, typeassist_dir()) {
                                crate::debug_logging::append(
                                    &dir.join(crate::debug_logging::BUBBLE_LOG),
                                    &line,
                                );
                            }
                        }
                        InputEvent::ShiftTap { .. } => {
                            // M3 bubble ACCEPT — an isolated Shift tap applies the
                            // pending suggestion. This is the ONLY path that
                            // injects (seal no longer auto-applies). Valid only
                            // while the suggestion is still armed (caret at the
                            // word boundary), so the deferred delete+retype lands
                            // in the right place. No suggestion → a bare Shift is a
                            // harmless no-op.
                            if awaiting_onboarding {
                                continue;
                            }
                            if pending_suggestion.is_none() {
                                bubbles.taps.tap(Verdict::NoSuggestion, now_ms());
                            }
                            if let Some(ps) = pending_suggestion.take() {
                                // Stands if the helper cannot be asked to inject.
                                let mut verdict = Verdict::RefusedSend;
                                // Bubble scorecard: remember this bubble's slot in case
                                // the accept doesn't land (noted unaccepted below).
                                let ended_slot = (
                                    ps.word_end.saturating_sub(ps.word_len),
                                    bubble_key(&ps.typed),
                                    bubble_key(&ps.target),
                                );
                                // Early space-drift: a two-word span edit. Its outcomes
                                // go to the drift ledger + diary, NEVER to the one-word
                                // pattern store (a pair key would pollute the Impact
                                // ledger).
                                let is_drift = ps.span_edit.is_some() && !ps.pair;
                                let is_pair = ps.pair;
                                let mut accepted_ok = false;
                                // `after_len` = chars from the word's end to the
                                // caret now (the boundary + anything typed since).
                                // 1 = immediate (caret still at the boundary);
                                // >1 = the caret moved on → anchored replace.
                                let after_len = caret.saturating_sub(ps.word_end);
                                // Fail-safe accept gate. Garbling the user's text is
                                // the one outcome we refuse, so Shift injects ONLY
                                // when the edit can be placed exactly:
                                //   * IMMEDIATE (after_len == 1) — caret still right
                                //     after the word; the proven no-arrows delete+
                                //     retype. Always allowed.
                                //   * ANCHORED (caret typed past the word) — allowed
                                //     only when ANCHORED_ACCEPT_ENABLED *and* the line
                                //     model still holds the original word at the
                                //     anchored position. Currently DISABLED (a drifted
                                //     dead-reckoned caret doubled a word); see
                                //     ANCHORED_ACCEPT_ENABLED / word_at_anchor.
                                // Anything else dismisses — a missed accept is fine.
                                // QA-17: the caret-at-rest distance is the boundary
                                // PLUS any closing punct beyond the word (a trailing
                                // `"` makes it 2, not 1) — so `immediate` keys off
                                // `outer_trail_len + 1`, not a bare 1. Without this a
                                // quoted word read as "anchored" and (anchored being
                                // off) was silently declined.
                                let rest_after_len = ps.outer_trail_len + 1;
                                let immediate = after_len == rest_after_len;
                                let anchored_ok = ANCHORED_ACCEPT_ENABLED
                                    && caret > ps.word_end
                                    && after_len > rest_after_len
                                    && after_len <= MAX_ANCHOR_CHARS
                                    && word_at_anchor(
                                        &line_buf,
                                        ps.word_end,
                                        ps.word_len,
                                        &ps.typed,
                                    );
                                // (c) QA-20: verify Accessibility is still granted
                                // BEFORE confirming. Injection posts synthetic
                                // CGEvents, which require Accessibility; if it was
                                // revoked at runtime the post silently no-ops while
                                // the pipe write "succeeds", so we'd falsely report
                                // "Fixed" over an unchanged field (the trust-breaker).
                                // A no-prompt `AXIsProcessTrusted` read (content-free,
                                // Principle #8) is the honest proxy — a field read-back
                                // would violate content-blindness. On loss: abort, hide
                                // the bubble (never claim success), and let the
                                // capture-UI permission-revoked path surface Reconnect.
                                let ax_ok = accessibility_granted();
                                if !ax_ok {
                                    verdict = Verdict::RefusedPermission;
                                    tracing::warn!(target: crate::debug_logging::TYPED, 
                                        "CORRECTION_ACCEPT_ABORTED reason=accessibility_revoked typed={:?} target={:?}",
                                        ps.typed,
                                        ps.target
                                    );
                                    emit_accept_refused(&app_handle, "permission");
                                } else if !immediate {
                                    verdict = Verdict::RefusedPosition;
                                    // Anchored accept stays off: it has no length check.
                                    // Stale / beyond-cap / anchored-disabled / model
                                    // mismatch — NEVER inject. A wrong-place edit is
                                    // the one outcome we refuse.
                                    tracing::info!(target: crate::debug_logging::TYPED, 
                                        "CORRECTION_ACCEPT_DECLINED typed={:?} after_len={} word_end={} caret={} anchored_eligible={}",
                                        ps.typed,
                                        after_len,
                                        ps.word_end,
                                        caret,
                                        anchored_ok
                                    );
                                    emit_accept_refused(&app_handle, "position");
                                } else {
                                    // Ask the sidecar to check the word's on-screen
                                    // length and inject only if it can be trusted. A
                                    // host rewrite sends no keystroke, so our delete
                                    // count alone is not enough (`Nt think`). Nothing
                                    // is counted as taken until it answers.
                                    let (delete_count, replacement) =
                                        immediate_accept_injection(&ps);
                                    let replacement_len = replacement.chars().count() as u32;
                                    let len_change = match &ps.span_edit {
                                        // `t think·` replaces ` tthink·`: the right word
                                        // changes by one less than the whole edit.
                                        Some(_) => replacement_len as isize - delete_count as isize - 1,
                                        None => ps.target.chars().count() as isize
                                            - ps.typed.chars().count() as isize,
                                    };
                                    let (expected_len, alternate_len) = segment_lengths(
                                        &line_buf,
                                        ps.word_end.saturating_sub(ps.word_len),
                                        ps.word_end,
                                        ps.outer_trail_len,
                                        len_change,
                                    );
                                    next_inject_id = next_inject_id.wrapping_add(1);
                                    if send_command(
                                        &mut sidecar_child,
                                        &OutboundCommand::InjectChecked {
                                            id: next_inject_id,
                                            delete_count,
                                            replacement,
                                            expected_len,
                                            alternate_len,
                                            span_edit: ps.span_edit.is_some(),
                                        },
                                    ) {
                                        accept_ledger.note_requested();
                                        accepted_ok = true;
                                        verdict = Verdict::Accepted;
                                        in_flight = Some(InFlight {
                                            id: next_inject_id,
                                            replacement_len,
                                            sent_at_ms: now_ms(),
                                            request: InjectRequest::Accept(ps),
                                        });
                                    }
                                }
                                // ACCEPTED counts only a successful injection. An
                                // aborted / declined / failed accept ended the bubble
                                // unaccepted — it can still be self-matched.
                                bubbles.taps.closed(
                                    if accepted_ok { Close::Accept } else { Close::Refused },
                                    now_ms(),
                                );
                                bubbles.taps.tap(verdict, now_ms());
                                if !accepted_ok {
                                    if verdict == Verdict::RefusedSend {
                                        emit_accept_refused(&app_handle, "send");
                                    }
                                    bubbles.end_unaccepted_bubble(
                                        ended_slot.0,
                                        &ended_slot.1,
                                        &ended_slot.2,
                                        is_drift,
                                        is_pair,
                                        now_ms(),
                                    );
                                }
                            }
                        }
                        InputEvent::Backspace { .. } => {
                            // M3 bubble: a backspace is always an edit — drop any
                            // pending suggestion and hide the bubble (bias toward
                            // dismiss; we can't safely tell a source-word edit from
                            // a forward fix-up, and a wrong-place accept is worse
                            // than a missed one).
                            end_pending_bubble(&mut pending_suggestion, &mut bubbles, &app_handle, Close::Backspace);
                            // Funnel: a backspace passed the pause filter and
                            // enters the edit pipeline (not a modifier drop).
                            funnel.keystrokes_accepted += 1;
                            rhythm.backspace();
                            // Emit so the debug feed shows backspaces — they're
                            // signal, not noise (CLAUDE.md: self-corrections).
                            let _ = app_handle.emit(
                                EVT_KEYSTROKE,
                                KeystrokePayload {
                                    key: "⌫".to_string(),
                                    dwell_ms: 0,
                                    ingest_latency_ms,
                                },
                            );

                            // Anchor delta — apply BEFORE mutating line_buf
                            // so we can read the deleted char (needed for
                            // Merge detection on boundary whitespace).
                            if caret > 0 && caret <= line_buf.len() {
                                let p = caret - 1;
                                let deleted = line_buf[p];
                                anchors.apply_delete(p, deleted);
                                line_buf.remove(p);
                                // Keep dwell buffer in lock-step with line_buf so
                                // the C4 motor-evidence gate stays accurate.
                                if p < line_dwells.len() {
                                    line_dwells.remove(p);
                                }
                                caret -= 1;
                            }

                            // Tokenizer is forward-only; rebuild the line
                            // and re-emit tokens. `try_register` dedupes
                            // replay so the anchor list isn't disturbed —
                            // the deltas above already updated existing
                            // anchors to their new positions.
                            tokenizer.reset_line();
                            let _ = app_handle.emit(EVT_LINE_RESET, ());
                            let replay: Vec<char> = line_buf.clone();
                            tracing::info!("REPLAY-BACKSPACE input_paused={} tokens_to_replay={}", input_paused, replay.len());
                            for c in replay {
                                if let Some(tok) = tokenizer.observe_char(c) {
                                    emit_sealed_token(
                                        &app_handle,
                                        tok,
                                        &mut anchors,
                                        lexicon,
                                        model.slip_detector.map(),
                                        &mut ledger,
                                        &mut motor_ledger,
                                        &line_dwells,
                                        &mut proposer,
                                        &mut funnel,
                                    );
                                }
                            }
                            // C5a outcome resolver tick. Backspaces are
                            // the canonical "user is correcting" signal;
                            // we must run the resolver immediately so
                            // Pending records flip the moment the user
                            // arrives at their final content.
                            tick_resolver(
                                &app_handle,
                                &mut resolver,
                                &mut motor_resolver,
                                &anchors,
                                &line_buf,
                                caret,
                                &mut ledger,
                                &mut motor_ledger,
                                &mut proposer,
                                &mut motor_map,
                                &mut word_freq,
                                prompted_capture_active,
                                &mut word_patterns,
                                &mut guess_ledger,
                                &mut funnel,
                                &mut tally,
                                &mut bubbles,
                                &mut competitor_sense,
                            );
                            let snap = anchors.snapshot();
                            let _ = app_handle.emit(
                                EVT_ANCHOR_SNAPSHOT,
                                anchor_emit_payload(&snap, &line_buf),
                            );
                        }
                        InputEvent::Key { key, dwell_ms, modifiers, timestamp_ms, .. } => {
                            // M3 bubble gating: a pending suggestion survives this
                            // keystroke ONLY if it's a clean FORWARD character append
                            // (typing on). Set true in that one branch below; the
                            // end-of-arm check (also enforcing the distance cap)
                            // dismisses otherwise — nav keys, mid-line edits, the
                            // Escape that isn't an undo, shortcuts all drop it.
                            let mut keep_pending = false;
                            // Diagnostic log of the raw incoming codepoint(s)
                            // and modifier flags, so we can verify what the
                            // sidecar is actually emitting. DEBUG level: this
                            // prints the raw keystroke, so it must stay below the
                            // default log level — never on the console in normal
                            // operation, only under RUST_LOG=debug (privacy).
                            tracing::debug!(
                                "key in: {:?} chars=[{}] fn={} shift={} ctrl={} opt={} cmd={}",
                                key,
                                key.chars()
                                    .map(|c| format!("U+{:04X}", c as u32))
                                    .collect::<Vec<_>>()
                                    .join(","),
                                modifiers.function,
                                modifiers.shift,
                                modifiers.control,
                                modifiers.option,
                                modifiers.command,
                            );
                            let _ = app_handle.emit(
                                EVT_KEYSTROKE,
                                KeystrokePayload {
                                    key: key.clone(),
                                    dwell_ms,
                                    ingest_latency_ms,
                                },
                            );

                            // macOS reports navigation / function keys as
                            // either C0 control codes (U+001C–U+001F for
                            // arrows on US English layout) or AppKit
                            // private-use codes (U+F700..=U+F8FF, with Fn
                            // on or other layouts). Neither form is text —
                            // they must never reach line_buf, the tokenizer
                            // core, or the skeleton word buffer (otherwise
                            // they render as box glyphs inside tokens).
                            // Filter first, then map the known nav codes.
                            let single_char = {
                                let mut it = key.chars();
                                match (it.next(), it.next()) {
                                    (Some(c), None) => Some(c),
                                    _ => None,
                                }
                            };
                            let is_non_text = matches!(
                                single_char,
                                Some(c) if is_non_text_key(c)
                            );

                            // Diagnostic chords (Principle #7) — consumed here,
                            // never reach the tokenizer / line buffer:
                            //   Cmd+Shift+F → dump the funnel, then auto-reset
                            //                 (closes this run, opens a fresh one).
                            //   Cmd+Shift+R → reset only (start a run from zero).
                            if modifiers.command && modifiers.shift {
                                if matches!(single_char, Some('f') | Some('F')) {
                                    outcome_integrity_check(&funnel, &mut word_patterns, now_ms());
                                    lexicon_integrity_check(
                                        &mut funnel,
                                        &mut proposer,
                                        learned_lexicon_path.as_deref(),
                                        &mut lex_last_persisted,
                                    );
                                    drain_stats(&mut motor_map, &mut stats, &mut stats_device);
                                    funnel.dump();
                                    stats.dump(funnel.motor_kept, funnel.motor_slip);
                                    rhythm_store::dump(&rhythm);
                                    bubbles.diary.dump();
                                    bubbles.drift.dump(pending_suggestion.is_some());
                                    bubbles.reach.dump();
                                    two_drift.dump();
                                    bubbles.pair.dump(pending_suggestion.as_ref().is_some_and(|p| p.pair));
                                    bubbles.taps.dump();
                                    accept_ledger.dump(in_flight.is_some());
                                    dump_classifications(&word_patterns, &motor_map);
                                    funnel.reset(now_ms());
                                    stats.reset_counts();
                                    two_drift.reset();
                                    bubbles.pair.reset_session();
                                    rhythm.counts = Default::default();
                                    bubbles.taps.reset_counts();
                                    continue;
                                }
                                if matches!(single_char, Some('r') | Some('R')) {
                                    drain_stats(&mut motor_map, &mut stats, &mut stats_device);
                                    funnel.reset(now_ms());
                                    stats.reset_counts();
                                    two_drift.reset();
                                    bubbles.pair.reset_session();
                                    rhythm.counts = Default::default();
                                    bubbles.taps.reset_counts();
                                    continue;
                                }
                            }

                            // M3 correction Step 1 — Escape-windowed undo +
                            // teach-stop. While a correction is armed, the FIRST
                            // real user keystroke decides its fate (the tap
                            // suppresses our own injection echo, so the next key
                            // we see is genuinely the user's): a bare Escape
                            // within the window reverts the fix and removes the
                            // pattern from the allow-list so it won't recur;
                            // anything else is an implicit accept and just
                            // disarms. `take()` disarms in every branch.
                            if let Some(lc) = last_correction.take() {
                                let expired =
                                    now_ms().saturating_sub(lc.fired_at_ms) > UNDO_WINDOW_MS;
                                let is_escape = matches!(single_char, Some(KEY_ESCAPE))
                                    && !modifiers.command
                                    && !modifiers.control;
                                if !expired && is_escape {
                                    // Revert, mirroring the accept — checked too: if the
                                    // caret is no longer where our fix left it, nothing is
                                    // deleted. Outcomes are recorded when it answers.
                                    let (delete_count, replacement) =
                                        immediate_revert_injection(&lc);
                                    let replacement_len = replacement.chars().count() as u32;
                                    next_inject_id = next_inject_id.wrapping_add(1);
                                    if send_command(
                                        &mut sidecar_child,
                                        &OutboundCommand::InjectRevert {
                                            id: next_inject_id,
                                            delete_count,
                                            replacement,
                                        },
                                    ) {
                                        accept_ledger.note_requested();
                                        in_flight = Some(InFlight {
                                            id: next_inject_id,
                                            replacement_len,
                                            sent_at_ms: now_ms(),
                                            request: InjectRequest::Revert(lc),
                                        });
                                    }
                                    continue;
                                }
                                // Not an undo — implicit accept. `lc` is dropped
                                // (disarmed); fall through to process this key
                                // normally.
                            }

                            if is_non_text {
                                rhythm.interrupt();
                                // Caret-only handling. Left/Right/Home/End
                                // map to caret moves; Up/Down and every
                                // other non-text codepoint are intentional
                                // no-ops for the single-line model. No
                                // edit, no token feed — and the buffer is
                                // never written.
                                let c = single_char.unwrap();
                                if is_vertical_nav(c) {
                                    // Fix-B: Up/Down/PageUp/PageDown move the
                                    // caret to another line/screen the single-
                                    // line model can't follow. `nav_action`
                                    // returns None for these (caret stays put =
                                    // silent desync); reset the line instead.
                                    tracing::info!(
                                        "non-text key U+{:04X} — vertical nav, line reset",
                                        c as u32
                                    );
                                    reset_line_for_caret_move(
                                        &app_handle,
                                        &mut tokenizer,
                                        &mut line_buf,
                                        &mut line_dwells,
                                        &mut caret,
                                        &mut anchors,
                                        &mut last_correction,
                                        &motor_ledger,
                                        &mut tally,
                                        &mut funnel,
                                        "updown",
                                    );
                                } else {
                                    tracing::info!(
                                        "non-text key U+{:04X} — caret-only handling",
                                        c as u32
                                    );
                                    // ONE coherent handler for the horizontal
                                    // nav keys. Anything not mapped (F1–F12,
                                    // other PU codepoints) returns `None` and
                                    // we no-op. The Command flag distinguishes
                                    // Cmd+Left/Right (= Home/End on macOS) from
                                    // plain arrow navigation.
                                    if let Some(new_caret) =
                                        nav_action(c, caret, line_buf.len(), modifiers.command)
                                    {
                                        caret = new_caret;
                                    }
                                    // Anchor positions don't move on pure
                                    // navigation, so no snapshot emit needed.
                                }
                            } else if modifiers.command || modifiers.control {
                                // System shortcut (Cmd+X, Ctrl+X, Cmd+Shift+D,
                                // etc.) — the key's character is the shortcut
                                // letter, not text the user means to type.
                                // Drop before the tokenizer / line_buf /
                                // anchor path so it can't seal as a literal
                                // character (the original bug: Cmd+Shift+D
                                // toggling the panel produced `tok_core =
                                // "dalpha"` because the "d" reached the
                                // line buffer).
                                //
                                // Scope: line_buf / tokenizer / anchors only.
                                // EVT_KEYSTROKE was already emitted upstream
                                // so the FEED still reflects the press with
                                // its modifier flags. The motor baseline
                                // probe also ran upstream and continues to
                                // observe the dwell — the press IS real
                                // biomechanical data, just not text. Option
                                // (Alt) is NOT filtered: on macOS,
                                // Option+letter is a text-producing dead-key
                                // sequence (Option+e then a → á). Shift and
                                // Caps Lock are text modifiers and stay.
                                tracing::info!(target: crate::debug_logging::TYPED, 
                                    "SHORTCUT-DROP key={:?} cmd={} ctrl={}",
                                    key,
                                    modifiers.command,
                                    modifiers.control,
                                );
                                rhythm.interrupt();
                            } else {
                                // Typing rhythm: only real typed text reaches
                                // here (echo, pause, shortcuts and navigation
                                // are already filtered out).
                                rhythm.key(
                                    &local_date(now_ms()),
                                    &key,
                                    timestamp_ms,
                                    dwell_ms,
                                );
                                // Feed the tokenizer + drive the anchor tracker.
                                // Component 1 (token) and Component 2 (anchor)
                                // both live downstream of this block.
                                let mut ch_iter = key.chars();
                                match (ch_iter.next(), ch_iter.next()) {
                                    (Some(c), None) => {
                                        if c == '\n' || c == '\r' {
                                            // Funnel: newline accepted as input.
                                            funnel.keystrokes_accepted += 1;
                                            // True line reset. Tokens panel clears,
                                            // anchors are dropped. Any token the
                                            // newline sealed goes through the same
                                            // helper as every other emission so the
                                            // lexicon panel sees that final word.
                                            // Note: we emit BEFORE clearing line_dwells
                                            // so the motor-evidence gate sees the
                                            // pre-newline char dwells.
                                            if let Some(tok) = tokenizer.observe_char(c) {
                                                time_sealed_word(&mut rhythm, &tok, &line_dwells, lexicon);
                                                emit_sealed_token(
                                                    &app_handle,
                                                    tok,
                                                    &mut anchors,
                                                    lexicon,
                                                    model.slip_detector.map(),
                                                    &mut ledger,
                                                    &mut motor_ledger,
                                                    &line_dwells,
                                                    &mut proposer,
                                                    &mut funnel,
                                                );
                                            }
                                            count_words_before_clear(
                                                &anchors,
                                                &line_buf,
                                                &motor_ledger,
                                                &mut tally,
                                                &mut funnel,
                                            );
                                            line_buf.clear();
                                            line_dwells.clear();
                                            caret = 0;
                                            anchors.clear();
                                            let _ = app_handle.emit(EVT_LINE_RESET, ());
                                            let snap = anchors.snapshot();
                                            let _ = app_handle.emit(
                                                EVT_ANCHOR_SNAPSHOT,
                                                anchor_emit_payload(&snap, &line_buf),
                                            );
                                        } else {
                                            // Normal char insert. The single
                                            // `insert_text_char` entry point
                                            // guards the buffer against PU
                                            // codepoints — anchor delta and
                                            // tokenizer feed only run if the
                                            // char was actually accepted.
                                            let was_end_of_line = caret == line_buf.len();
                                            // Mirror the insert position used inside
                                            // insert_text_char so line_dwells stays
                                            // in lock-step with line_buf.
                                            let insert_pos = caret.min(line_buf.len());
                                            let Some(new_caret) =
                                                insert_text_char(&mut line_buf, caret, c)
                                            else {
                                                continue;
                                            };
                                            // Funnel: a text char was accepted into
                                            // the line buffer (past all filters).
                                            funnel.keystrokes_accepted += 1;
                                            // C4 motor-evidence proxy: store this
                                            // char's dwell at the same index. A real
                                            // keystroke carries a non-zero dwell;
                                            // pasted / synthetic chars come through
                                            // with dwell == 0 and fail the gate.
                                            line_dwells.insert(insert_pos, dwell_ms);
                                            anchors.apply_insert(caret, c);
                                            caret = new_caret;

                                            // Always false now: the bubble defers
                                            // injection to the Shift-accept, so a
                                            // seal never resets the line and the
                                            // trailing resolver tick always runs.
                                            let corrected = false;
                                            if was_end_of_line {
                                                // Clean forward append (typing on) —
                                                // a pending suggestion survives this
                                                // keystroke, subject to the distance
                                                // cap enforced at the end of the arm.
                                                keep_pending = true;
                                                if let Some(tok) = tokenizer.observe_char(c) {
                                                    // M3 correction Step 1: a word
                                                    // just completed at a boundary
                                                    // (space / punctuation — NOT
                                                    // Return; see note below). If
                                                    // the master gate is on and the
                                                    // word is an enabled allow-list
                                                    // pattern, fire a correction.
                                                    // Capture what injection needs
                                                    // BEFORE `tok` moves into
                                                    // emit_sealed_token.
                                                    // M3 bubble: the ENGINE decides what to suggest — the dictionary/bold
                                                    // lane (a non-word converging on exactly one dictionary word, suggested
                                                    // immediately) then the learned classifier. This is the SAME decision the
                                                    // shadow log records below; the manual allow-list no longer gates a fire
                                                    // (its per-pattern enable was retired, so it's always empty). The master
                                                    // gate (`correction_enabled`) still arms the whole feature. Capture what
                                                    // the bubble needs BEFORE `tok` moves into emit_sealed_token.
                                                    let mut fire: Option<PendingSuggestion> = None;
                                                    let mut fire_meta = String::new();
                                                    // FIRE_TIMING t1 — set at the fire decision below; hoisted here
                                                    // so it stays in scope for the t2 emit log (measurement only).
                                                    let mut t1: u64 = 0;
                                                    if matches!(tok.kind, TokenKind::Word) {
                                                        let word_len = tok.end - tok.start;
                                                        let word_end = tok.end;
                                                        // QA-17: match on the word with any surrounding punctuation
                                                        // stripped, then re-attach it on inject. `inner`/`q_lead`/
                                                        // `q_trail` peel a matched straight-quote pair off the core
                                                        // (5a: `'waht'` → `waht` + `'`/`'`); `outer_trail` is the
                                                        // tokenizer's closing punct beyond the core (5b: the `"` in
                                                        // `"beleive"`), captured before `tok` moves into the seal.
                                                        let (inner, q_lead, q_trail) =
                                                            strip_matched_quotes(&tok.core);
                                                        let outer_trail = tok.trailing.clone();
                                                        // Early space-drift (Build 3a) — runs BEFORE both lanes.
                                                        // At the seal of the right-hand token (`tthink`) the left
                                                        // word (`no`) is already `tokenizer.tokens()[len-2]`; if
                                                        // sliding the space one slot right yields two valid words
                                                        // and the pair rule beats the single-word fix, the re-split
                                                        // wins. Otherwise it declines (counted, with a reason) and
                                                        // the lanes below run exactly as before. STRUCTURAL ONLY —
                                                        // no timing is read. Offer only; never auto-applied.
                                                        let drift_hit = early_drift_hit(
                                                            &tokenizer,
                                                            &tok,
                                                            lexicon,
                                                            &mut bubbles.drift,
                                                            allow_list.correction_enabled,
                                                            c,
                                                            web_host,
                                                            resplit_withhold,
                                                        );
                                                        // Obvious pair (`tha nthat` → `than that`): a SEPARATE path from the early-drift
                                                        // check above — its own counters, never its ledger. A few dictionary lookups (about
                                                        // a microsecond), so it runs inline at this seal, and is counted whether or not the
                                                        // Corrections switch is on. Only when early drift did not fire.
                                                        let pair_verdict = if drift_hit.is_none() {
                                                            let toks = tokenizer.tokens();
                                                            let left = (toks.len() >= 2 && toks.last().is_some_and(|t| t.start == tok.start))
                                                                .then(|| &toks[toks.len() - 2]);
                                                            let v = correction_engine::detect_pair_drift(left, &tok, lexicon);
                                                            bubbles.pair.note_verdict(&v, now_ms());
                                                            Some(v)
                                                        } else {
                                                            None
                                                        };
                                                        let pair_holds = pair_verdict.as_ref().is_some_and(|v| v.holds_single_word_lanes());
                                                        let pair_hit: Option<(correction_engine::PairDrift, SpanEdit)> = match &pair_verdict {
                                                            Some(correction_engine::PairVerdict::Confident(d)) => pair_offer(
                                                                d,
                                                                &mut bubbles.pair,
                                                                allow_list.correction_enabled,
                                                                web_host,
                                                                resplit_withhold,
                                                                tok.end - tok.start,
                                                                c,
                                                                now_ms(),
                                                            ),
                                                            _ => None,
                                                        };
                                                        // Lever 2 — LEARNED lane first. `shadow_suggestion` is a
                                                        // cheap lookup over the user's own confirmed `typed → target`
                                                        // patterns; only when it has nothing do we run the dictionary
                                                        // convergence scan (itself O(word) after Lever 1). Reordering
                                                        // keeps the hot path minimal for repeat slips AND lets a
                                                        // pattern the user has taught us win a tie over a generic
                                                        // dictionary convergence. (Before, convergence won the tie;
                                                        // for the same word both lanes almost always agree on the
                                                        // target — where they differ, the learned pattern is the more
                                                        // personal signal.) Raw suggestion: `inner` keeps the user's
                                                        // case (punctuation stripped, QA-17), target lowercase.
                                                        let raw: Option<(String, String)> = if let Some((d, _)) = &drift_hit {
                                                            // The competing single-word result, for the shadow
                                                            // log only (never fires when the re-split wins).
                                                            let competing = correction_engine::shadow_convergence_scan(
                                                                &inner,
                                                                lexicon,
                                                                &motor_map,
                                                            )
                                                            .target;
                                                            if let Some(p) = shadow_log_path() {
                                                                append_shadow_drift_log(
                                                                    &p,
                                                                    now_ms(),
                                                                    d,
                                                                    bubbles.drift.bar(),
                                                                    competing.as_deref(),
                                                                );
                                                            }
                                                            fire_meta = format!(
                                                                "lane=space_drift_early left_freq={} left_fixed_freq={} right_fixed_freq={} competing={}",
                                                                d.left_freq,
                                                                d.left_fixed_freq,
                                                                d.right_fixed_freq,
                                                                competing.as_deref().unwrap_or("-")
                                                            );
                                                            Some((d.typed_span(), d.target_span()))
                                                        } else if let Some((d, _)) = &pair_hit {
                                                            fire_meta = format!("lane=pair_drift slide=early moved={}", d.moved);
                                                            Some((d.typed_span(), d.target_span()))
                                                        } else if pair_holds {
                                                            // A valid re-split exists (offered, withheld or ambiguous): the single-word
                                                            // lanes keep their hands off this word. The pair is re-split together or not
                                                            // at all (`nthat → that` alone would leave `tha that`).
                                                            fire_meta = "lane=pair_drift_hold".to_string();
                                                            None
                                                        } else if let Some(cap) =
                                                            capital_only_lane(&inner, lexicon, &mut funnel)
                                                        {
                                                            fire_meta = format!("lane=capital_only target={cap}");
                                                            Some((inner.clone(), cap.to_string()))
                                                        } else if let Some(sh) =
                                                            shadow_suggestion(&inner, &word_patterns, lexicon, &motor_map)
                                                        {
                                                            if let Some(p) = shadow_log_path() {
                                                                append_shadow_log(&p, now_ms(), &sh);
                                                            }
                                                            fire_meta = format!(
                                                                "lane=learned tier={} evidence={:.1} bar={:.1}/{:.1} raw_target={}",
                                                                sh.tier, sh.evidence, sh.bar_used, sh.base_bar, sh.target
                                                            );
                                                            Some((inner.clone(), sh.target.clone()))
                                                        } else {
                                                            let scan = correction_engine::shadow_convergence_scan(
                                                                &inner,
                                                                lexicon,
                                                                &motor_map,
                                                            );
                                                            if scan.convergent {
                                                                if let Some(p) = shadow_log_path() {
                                                                    append_shadow_bold_log(&p, now_ms(), &inner, &scan);
                                                                }
                                                                // convergent ⇒ exactly one fire target (the lone
                                                                // candidate, or the frequency-dominant one).
                                                                fire_meta = format!(
                                                                    "lane=bold tier=convergence candidates={} nonword={} affected={:.2} raw_target={}",
                                                                    scan.candidates.len(),
                                                                    scan.typed_is_non_word,
                                                                    scan.affectedness,
                                                                    scan.target.as_deref().unwrap_or("")
                                                                );
                                                                scan.target.as_ref().map(|t| (inner.clone(), t.clone()))
                                                            } else {
                                                                None
                                                            }
                                                        };
                                                        // Contraction filter: drop apostrophe-only /
                                                        // possessive fixes — Auto-Correct's job, not
                                                        // ours (we own motor garbles).
                                                        let apostrophe_suppressed = drift_hit.is_none()
                                                            && raw
                                                                .as_ref()
                                                                .is_some_and(|(t, g)| is_apostrophe_fix(t, g));
                                                        let suggestion = if apostrophe_suppressed { None } else { raw };
                                                        // Long-word two-drift offer: nothing above found a fix, so ask the
                                                        // worker whether this long non-word has ONE real word two edits
                                                        // away and none one edit away. The answer comes back a moment
                                                        // later and is shown only if nothing has happened since this seal
                                                        // (`LateSeal`); it never blocks this thread. Offer only.
                                                        late_seal = None;
                                                        if allow_list.correction_enabled && suggestion.is_none() && drift_hit.is_none() && !pair_holds {
                                                            let seq = fire_seq;
                                                            fire_seq += 1;
                                                            if two_drift.submit(seq, &inner) {
                                                                late_seal = Some(LateSeal {
                                                                    seq,
                                                                    typed: inner.clone(),
                                                                    keys: funnel.keystrokes_received,
                                                                    last_input: last_text_input_at,
                                                                    line_len: line_buf.len(),
                                                                    caret,
                                                                    word_start: tok.start,
                                                                    boundary: c,
                                                                    word_len,
                                                                    word_end,
                                                                    lead: q_lead.clone(),
                                                                    trail: format!("{q_trail}{outer_trail}"),
                                                                    outer_trail_len: outer_trail.chars().count(),
                                                                });
                                                            }
                                                        }
                                                        // Watch Dog Not Attack Dog (M3 autocorrect
                                                        // coexistence): when a competing corrector is
                                                        // behaviourally sensed AND this is a
                                                        // host-redundant (common) fix, STAND DOWN — let
                                                        // the host make the fix rather than double-correct
                                                        // it. Idiosyncratic fixes are never host-redundant,
                                                        // so they fall straight through and fire (his core
                                                        // value — never suppressed). No app/settings read
                                                        // (Principle #8); the shadow intent log above still
                                                        // recorded what he WOULD suggest.
                                                        // (A re-split is never host-redundant — a host
                                                        // autocorrect doesn't slide spaces — so the stand-down
                                                        // never applies to it.)
                                                        let competitor_deferred = drift_hit.is_none()
                                                            && pair_hit.is_none()
                                                            && competitor_sense
                                                            .is_deferring(now_ms())
                                                            && suggestion.as_ref().is_some_and(|(t, g)| {
                                                                correction_engine::is_host_redundant(t, g, lexicon)
                                                            });
                                                        // TF-08b weld-risk: a LENGTH-CHANGING correction
                                                        // (len(typed) != len(target)) — doubling/omission,
                                                        // the exact set that welds when a web autocorrect
                                                        // shrinks the word before accept. Same-length slips
                                                        // (coordination + adjacent-key precision) are never
                                                        // at risk. Content-free (a char-count delta).
                                                        let weld_risk = suggestion
                                                            .as_ref()
                                                            .is_some_and(|(t, g)| {
                                                                t.chars().count() != g.chars().count()
                                                            });
                                                        // TF-08b: withhold iff web host AND length-changing
                                                        // AND the toggle is on. `&&` short-circuits, so the
                                                        // config file is read ONLY on a would-weld (rare) —
                                                        // never per keystroke. The toggle lives engine-side
                                                        // (authoritative data dir); the sidecar reports only
                                                        // the raw web-host fact.
                                                        let weld_suppress =
                                                            web_host == Some(true) && weld_risk && weld_suppress_enabled();
                                                        // TF-08: withhold ALL fixes in the Intel+Safari dead
                                                        // zone (not gated on weld_risk — the whole surface
                                                        // can't take an injection). Toggle read engine-side,
                                                        // short-circuited so the file is touched only in the
                                                        // dead zone (rare), never per keystroke.
                                                        let dead_zone_suppress =
                                                            injection_dead_zone && dead_zone_suppress_enabled();
                                                        // FIRE_TIMING t1 — the fire decision is resolved (Some/None).
                                                        t1 = now_ms();
                                                        // The master gate turns a suggestion into a live bubble. Log the
                                                        // decision so a no-fire is diagnosable from the dev Terminal.
                                                        // `competitor_deferred` is a content-free verdict bool
                                                        // (Principle #8): it never names the app or the reason's source.
                                                        tracing::info!(target: crate::debug_logging::TYPED, 
                                                            "FIRE_DECISION word={:?} gate_on={} suggestion={:?} apostrophe_suppressed={} competitor_deferred={} dead_zone={} dead_zone_suppress={} web_host={} weld_risk={} weld_suppress={} t1={} t1_minus_t0_ms={}",
                                                            tok.core,
                                                            allow_list.correction_enabled,
                                                            suggestion.as_ref().map(|(t, g)| format!("{t}->{g}")),
                                                            apostrophe_suppressed,
                                                            competitor_deferred,
                                                            injection_dead_zone,
                                                            dead_zone_suppress,
                                                            web_host == Some(true),
                                                            weld_risk,
                                                            weld_suppress,
                                                            t1,
                                                            t1.saturating_sub(t_recv),
                                                        );
                                                        if allow_list.correction_enabled {
                                                            if dead_zone_suppress {
                                                                // TF-08 dead zone (Safari-web/Intel
                                                                // phantom caret): a synthetic fix can't
                                                                // land, so WATCH-ONLY — withhold the bubble
                                                                // entirely (silent, no cue) while the
                                                                // observation/learning below runs as normal.
                                                                // Supersedes the competitor deferral (we
                                                                // inject nothing, so nothing double-corrects).
                                                                // A deliberate, counted drop (Principle #7);
                                                                // `fire` stays None.
                                                                funnel.dead_zone_suppressed += 1;
                                                                if pair_hit.is_some() {
                                                                    bubbles.pair.note_withheld(crate::pair_ledger::WITHHELD_DEAD_ZONE, now_ms());
                                                                }
                                                            } else if weld_suppress {
                                                                // TF-08b: a length-changing correction in a
                                                                // web host would weld (the host shrinks the
                                                                // word before accept; Jordan's dead-reckoned
                                                                // delete over-runs). WITHHOLD — cede this one
                                                                // word to the host. Silent, no bubble. A
                                                                // deliberate, counted drop (Principle #7);
                                                                // `fire` stays None. Only length-changing
                                                                // slips in web hosts land here — same-length
                                                                // and native fire below unchanged.
                                                                funnel.weld_suppressed += 1;
                                                            } else if competitor_deferred {
                                                                // A live bubble withheld to avoid
                                                                // double-correcting the host — a deliberate,
                                                                // counted drop (Principle #7). `fire` stays
                                                                // None.
                                                                funnel.competitor_deferred += 1;
                                                            } else {
                                                                // Preserve the user's capitalisation in the
                                                                // target — never change their casing. Build the
                                                                // full pending here (QA-17 punct carried through
                                                                // `lead`/`trail`/`outer_trail_len`) while the
                                                                // stripped-off quotes are still in scope.
                                                                fire = if let Some((d, edit)) = drift_hit.clone() {
                                                                    // Early space-drift: the pending carries the SPAN
                                                                    // edit. `word_len`/`word_end` still describe the
                                                                    // right token, so the caret-at-rest accept gate and
                                                                    // every dismissal rule are the ones the one-word
                                                                    // suggestion uses.
                                                                    Some(drift_pending(&d, edit, c, word_len, word_end, now_ms()))
                                                                } else if let Some((d, edit)) = pair_hit.clone() {
                                                                    Some(pair_pending(&d, edit, c, word_len, word_end, now_ms()))
                                                                } else { suggestion.map(|(t, g)| {
                                                                    // UK English (v0.3.0): rewrite the
                                                                    // suggested spelling to the system
                                                                    // locale's variant (color↔colour) —
                                                                    // suggestion only; membership already
                                                                    // accepts both. No-op for non-variant
                                                                    // words. This is the SINGLE place the
                                                                    // target spelling is finalised, so the
                                                                    // injected text and the Esc-undo (which
                                                                    // both read `ps.target`) stay in lockstep.
                                                                    let g = correction_engine::localize_spelling(
                                                                        &g,
                                                                        spelling_variant,
                                                                    )
                                                                    .unwrap_or(g);
                                                                    let g = match_source_case(&t, &g);
                                                                    // A target that is a capital-only word keeps its capital
                                                                    // (`britsh` -> `British`), whatever case was typed.
                                                                    let g = correction_engine::recase_target(&g);
                                                                    PendingSuggestion {
                                                                        typed: t,
                                                                        target: g,
                                                                        boundary: c,
                                                                        word_len,
                                                                        word_end,
                                                                        lead: q_lead.clone(),
                                                                        trail: format!("{q_trail}{outer_trail}"),
                                                                        outer_trail_len: outer_trail
                                                                            .chars()
                                                                            .count(),
                                                                        armed_at_ms: now_ms(),
                                                                        span_edit: None,
                                                                        pair: false,
                                                                    }
                                                                }) };
                                                            }
                                                        }
                                                    }
                                                    time_sealed_word(&mut rhythm, &tok, &line_dwells, lexicon);
                                                    emit_sealed_token(
                                                        &app_handle,
                                                        tok,
                                                        &mut anchors,
                                                        lexicon,
                                                        model.slip_detector.map(),
                                                        &mut ledger,
                                                        &mut motor_ledger,
                                                        &line_dwells,
                                                        &mut proposer,
                                                        &mut funnel,
                                                    );
                                                    if let Some(ps) = fire {
                                                        // M3 bubble: do NOT inject at seal — SUGGEST. The bubble shows
                                                        // `typed → target`; nothing changes on screen until the user
                                                        // accepts with an isolated Shift tap. Armed against the current
                                                        // caret (end of line here) and cleared by the next keystroke, a
                                                        // caret move, or the ~5s timeout — so an accept only ever injects
                                                        // while the caret is still at this word's boundary.
                                                        // The show itself is `show_suggestion`, shared with the
                                                        // long-word two-drift offer that arrives a moment after the seal.
                                                        let (typed_shown, target_shown) = (ps.typed.clone(), ps.target.clone());
                                                        let word_len_shown = ps.word_len;
                                                        // FIRE_TIMING t2 — EVT_CORRECTION_SUGGESTED handed to Tauri.
                                                        // One self-contained line carries the engine-side breakdown:
                                                        //   t0 = keystroke received from L1, t1 = fire decided,
                                                        //   t2 = event emitted; dwell_ms = the boundary key's
                                                        //   press→release hold (emitted on keyUp, so this hold is
                                                        //   part of physical-press → t0). os_ts is the CGEvent clock
                                                        //   (uptime-based, NOT comparable to t0..t2 — context only).
                                                        let t2 = show_suggestion(
                                                            &app_handle,
                                                            ps,
                                                            &fire_meta,
                                                            &mut tally,
                                                            &mut funnel,
                                                            &mut ledger,
                                                            &mut bubbles,
                                                            &mut word_patterns,
                                                            &mut pending_suggestion,
                                                        );
                                                        tracing::info!(target: crate::debug_logging::TYPED, 
                                                            "FIRE_TIMING typed={:?} target={:?} word_len={} t0_recv={} t1_decision={} t2_emit={} d_t0_t2_ms={} dwell_ms={} os_ts={}",
                                                            typed_shown,
                                                            target_shown,
                                                            word_len_shown,
                                                            t_recv,
                                                            t1,
                                                            t2,
                                                            t2.saturating_sub(t_recv),
                                                            dwell_ms,
                                                            timestamp_ms,
                                                        );
                                                    }
                                                }
                                            } else {
                                                // Mid-line insert: forward
                                                // streaming would produce
                                                // tokens whose cores don't
                                                // match the line. Rebuild
                                                // from line_buf. `try_register`
                                                // dedupes; the apply_insert
                                                // above already updated the
                                                // existing anchors' spans.
                                                tokenizer.reset_line();
                                                let _ = app_handle.emit(EVT_LINE_RESET, ());
                                                let replay: Vec<char> = line_buf.clone();
                                                tracing::info!("REPLAY-MIDLINE input_paused={} tokens_to_replay={}", input_paused, replay.len());
                                                for c in replay {
                                                    if let Some(tok) = tokenizer.observe_char(c) {
                                                        emit_sealed_token(
                                                            &app_handle,
                                                            tok,
                                                            &mut anchors,
                                                            lexicon,
                                                            model.slip_detector.map(),
                                                            &mut ledger,
                                                            &mut motor_ledger,
                                                            &line_dwells,
                                                            &mut proposer,
                                                            &mut funnel,
                                                        );
                                                    }
                                                }
                                            }

                                            // C5a resolver tick. Covers
                                            // both the fresh-anchor case
                                            // (a newly-sealed token's
                                            // debounce timer starts now)
                                            // and the revisit case (a
                                            // mid-line edit may have
                                            // flipped a previously-resolved
                                            // record). Skipped when a
                                            // correction just reset the line
                                            // (it emitted its own snapshot).
                                            if !corrected {
                                                tick_resolver(
                                                    &app_handle,
                                                    &mut resolver,
                                                    &mut motor_resolver,
                                                    &anchors,
                                                    &line_buf,
                                                    caret,
                                                    &mut ledger,
                                                    &mut motor_ledger,
                                                    &mut proposer,
                                                    &mut motor_map,
                                                    &mut word_freq,
                                                    prompted_capture_active,
                                                    &mut word_patterns,
                                                    &mut guess_ledger,
                                                    &mut funnel,
                                                    &mut tally,
                                                    &mut bubbles,
                                                    &mut competitor_sense,
                                                );
                                                let snap = anchors.snapshot();
                                                let _ = app_handle.emit(
                                                    EVT_ANCHOR_SNAPSHOT,
                                                    anchor_emit_payload(&snap, &line_buf),
                                                );
                                            }
                                        }
                                    }
                                    _ => {
                                        // Multi-char / unknown special key —
                                        // abandon current line context entirely.
                                        // This is also the engine-level paste
                                        // arm (e.g. a Cmd+V that arrives as a
                                        // single Key with the full pasted
                                        // string): nothing reaches the ledger
                                        // because no token is sealed here.
                                        rhythm.interrupt();
                                        count_words_before_clear(
                                            &anchors,
                                            &line_buf,
                                            &motor_ledger,
                                            &mut tally,
                                            &mut funnel,
                                        );
                                        tokenizer.reset_line();
                                        line_buf.clear();
                                        line_dwells.clear();
                                        caret = 0;
                                        anchors.clear();
                                        let _ = app_handle.emit(EVT_LINE_RESET, ());
                                        let snap = anchors.snapshot();
                                        let _ = app_handle.emit(
                                            EVT_ANCHOR_SNAPSHOT,
                                            anchor_emit_payload(&snap, &line_buf),
                                        );
                                    }
                                }
                            }

                            // No parallel word-buffer / boundary detection:
                            // the tokenizer above already sealed any token
                            // that this keystroke triggered, and
                            // `emit_sealed_token` ran the full L4 pipeline
                            // (lexicon → candidates → score → decide)
                            // emitting per-stage panel events. The skeleton
                            // tge→the lookup is retired.

                            // M3 bubble gating: keep the pending suggestion ONLY if
                            // this was a clean forward keystroke (keep_pending) AND
                            // the caret is still PAST the word and within the
                            // distance cap; otherwise drop + hide it. Catches nav
                            // keys, mid-line edits, a non-undo Escape, shortcuts,
                            // and the over-the-cap case in one place. Bias toward
                            // dismiss — a missed accept is fine, a wrong-place edit
                            // is not.
                            if let Some(ps) = &pending_suggestion {
                                // Drop the bubble the moment the caret leaves the
                                // accept-reachable rest position — a visible bubble
                                // must always mean Shift will work. The rest position
                                // is `outer_trail_len + 1` (boundary + any closing
                                // punct), so a trailing-quoted word (QA-17 5b) is not
                                // dropped the instant it seals. See `pending_survives`.
                                if !pending_survives(
                                    keep_pending,
                                    caret,
                                    ps.word_end,
                                    ps.outer_trail_len,
                                    ANCHORED_ACCEPT_ENABLED,
                                ) {
                                    end_pending_bubble(&mut pending_suggestion, &mut bubbles, &app_handle, Close::Key);
                                }
                            }
                        }
                    }
                }
                CommandEvent::Stderr(bytes) => {
                    if let Ok(s) = std::str::from_utf8(&bytes) {
                        let trimmed = s.trim_end();
                        if !trimmed.is_empty() {
                            tracing::info!(target: "sidecar", "{trimmed}");
                        }
                    }
                }
                CommandEvent::Error(msg) => {
                    tracing::error!("sidecar error: {msg}");
                }
                CommandEvent::Terminated(payload) => {
                    tracing::warn!(
                        "sidecar terminated (code={:?}, signal={:?}) — attempting hard restart",
                        payload.code,
                        payload.signal
                    );
                    // Always mark Stopped first so the panel reflects
                    // truth even if the respawn succeeds quickly —
                    // the user momentarily sees red, then green when
                    // the new sidecar's first heartbeat arrives.
                    transition_capture_health(
                        &app_handle,
                        &mut current_capture_health,
                        CaptureHealth::Stopped,
                    );
                    if try_hard_restart(
                        &app_handle,
                        &mut rx,
                        &mut sidecar_child,
                        &mut respawn_attempts,
                    ) {
                        // A new sidecar has not reported its surface yet.
                        web_host = None;
                        resplit_withhold = false;
                        sidecar_gone = false;
                        // Reset heartbeat clock so the watchdog
                        // doesn't immediately fire on staleness while
                        // the new sidecar is booting.
                        last_heartbeat_at = Some(Instant::now());
                    } else {
                        // Respawn refused (cap hit) or failed —
                        // terminal Stopped. Engine task LIVES so the
                        // control channel stays open; manual
                        // RestartCapture clears the attempt window
                        // and tries again. Sleep before the next
                        // loop iteration so the now-closed rx doesn't
                        // immediately tight-loop on .recv() → None.
                        tracing::error!(
                            "sidecar respawn unavailable — capture is terminal Stopped \
                             until manual Restart capture"
                        );
                        sidecar_gone = true;
                    }
                }
                _ => {}
                    }
                }
                _ = gone_retry.tick(), if sidecar_gone => {
                    // Every 5 s while the sidecar is gone: try again. The attempt
                    // window still limits a crash loop; it just no longer blocks
                    // the control channel while it waits.
                    if try_hard_restart(
                        &app_handle,
                        &mut rx,
                        &mut sidecar_child,
                        &mut respawn_attempts,
                    ) {
                        sidecar_gone = false;
                        web_host = None;
                        resplit_withhold = false;
                        last_heartbeat_at = Some(Instant::now());
                    }
                }
                cmd = control_rx.recv() => {
                    let Some(cmd) = cmd else { break 'engine_loop; };
                    match cmd {
                        EngineControl::Flush { done } => {
                            // A zeroed save clock makes each writer due now;
                            // each still writes only what has changed.
                            let now = now_ms();
                            if flush_motor_map(&mut motor_map, motor_map_path.as_deref(), now, &mut 0) {
                                funnel.motor_saves += 1;
                            }
                            if flush_word_patterns(&mut word_patterns, word_patterns_path.as_deref(), now, &mut 0) {
                                funnel.word_pattern_saves += 1;
                            }
                            flush_word_freq(&mut word_freq, word_freq_path.as_deref(), now, &mut 0);
                            flush_learned_lexicon(&mut proposer, learned_lexicon_path.as_deref(), &mut funnel, &mut lex_last_persisted);
                            flush_guess_ledger(&mut guess_ledger, guess_accuracy_path.as_deref(), now, &mut 0);
                            if let Some(path) = rhythm_path.as_deref() {
                                rhythm_store::save(&mut rhythm, &model.motor_baseline, path);
                            }
                            if let Some(path) = taps_path.as_deref() {
                                bubbles.taps.save(path);
                            }
                            bubbles.pair.save();
                            drain_stats(&mut motor_map, &mut stats, &mut stats_device);
                            note_totals(&tally, &mut stats, &mut stats_device);
                            if let Some(path) = stats_path.as_deref() {
                                stats_ledger::save(&mut stats, path);
                            }
                            if let Some(path) = seen_path.as_deref() {
                                insights_seen::save(&mut seen, path);
                            }
                            tick_progress(&mut tally, progress_path.as_deref(), now, &mut 0);
                            tracing::info!("FLUSHED");
                            let _ = done.send(());
                        }
                        EngineControl::ImportStats { path, done } => {
                            // Sole writer. This device's own writes are filed first so
                            // the merge sees them; then validate-all, copy aside, fold.
                            drain_stats(&mut motor_map, &mut stats, &mut stats_device);
                            note_totals(&tally, &mut stats, &mut stats_device);
                            let result = match typeassist_dir() {
                                None => Err("no data directory".to_string()),
                                Some(dir) => match stats_device_id(Some(dir.clone()), &mut stats_device) {
                                    None => Err("no device id".to_string()),
                                    Some(own) => crate::stats_import::run(
                                        &dir,
                                        Path::new(&path),
                                        &mut motor_map,
                                        &mut stats,
                                        &mut seen,
                                        own,
                                        local_noon_ms,
                                        now_ms(),
                                    ),
                                },
                            };
                            let answer = result.map(|r| {
                                format!(
                                    "rows read {} (added {}, raised {}, unchanged {}); folded {} correct, {} misses",
                                    r.merge.read, r.merge.added, r.merge.raised, r.merge.unchanged,
                                    r.folded.correct, r.folded.miss
                                )
                            });
                            if answer.is_ok() {
                                dump_insights(&earn_insights(&stats, &mut seen, now_ms()));
                                if let Some(path) = seen_path.as_deref() {
                                    insights_seen::save(&mut seen, path);
                                }
                                let _ = app_handle.emit(
                                    EVT_MOTOR_STABILITY,
                                    motor_map.stability_report(WEAKEST_PREVIEW_N),
                                );
                            }
                            let _ = done.send(answer);
                        }
                        EngineControl::MarkInsightsSeen { rules, done } => {
                            let now = now_ms();
                            mark_shown(&stats, &mut seen, &rules, now);
                            if let Some(path) = seen_path.as_deref() {
                                insights_seen::save(&mut seen, path);
                            }
                            // The dot goes out now, not on the next tick.
                            attention::set(&app_handle, attention::INSIGHT, insight_dot(&stats, &seen, awaiting_onboarding, now));
                            if let Some(not_active) = last_tray_icon.as_ref().map(|l| l.0) {
                                apply_tray_icon(&app_handle, not_active, attention::board(&app_handle), &mut last_tray_icon);
                            }
                            let _ = done.send(());
                        }
                        EngineControl::ResetLexicon => {
                            // True engine-side wipe — distinct from a
                            // panel-side "Clear" (panel mirrors only,
                            // engine retained the truth). After this:
                            // proposer state empty, lex.learned empty,
                            // is_known back to bundled-only.
                            proposer.reset_all();
                            // The reset is persisted by the next flush (an empty
                            // lexicon file), so a restart can't bring the words back.
                            let _ = app_handle.emit(EVT_LEXICON_RESET, ());
                            let _ = app_handle.emit(
                                EVT_LEARNED_SNAPSHOT,
                                proposer.learned_snapshot(),
                            );
                            tracing::info!("LEXICON reset by Tauri command");
                        }
                        EngineControl::SetLearningPaused(paused) => {
                            // Echo the engine's actual flag back to
                            // the panel after the set — covers the
                            // case where the panel's optimistic state
                            // diverges (e.g. webview reload restored
                            // a stale view of the flag).
                            proposer.set_credit_paused(paused);
                            let _ = app_handle.emit(
                                EVT_LEARNING_PAUSED,
                                LearningPausedEvent { paused: proposer.credit_paused() },
                            );
                        }
                        EngineControl::RestartCapture => {
                            // Manual recovery path. Per the design
                            // contract: clear the respawn attempt
                            // window FIRST — the user explicitly
                            // asked, so this is a fresh start signal
                            // even if we were terminal-Stopped.
                            respawn_attempts.clear();
                            // Try soft restart by writing to the
                            // sidecar's stdin. Common case: sidecar
                            // alive but tap stuck. Soft is enough.
                            const RESTART_LINE: &[u8] =
                                b"{\"type\":\"restart_tap\"}\n";
                            // With no sidecar a write to its pipe can still
                            // "succeed" and would only log a soft restart that
                            // goes nowhere: go straight to a hard restart.
                            let soft = if sidecar_gone {
                                Err(std::io::Error::new(
                                    std::io::ErrorKind::NotConnected,
                                    "sidecar is gone",
                                ))
                            } else {
                                sidecar_child
                                    .write(RESTART_LINE)
                                    .map_err(|e| std::io::Error::other(e.to_string()))
                            };
                            match soft {
                                Ok(_) => {
                                    tracing::info!(
                                        "soft capture restart requested"
                                    );
                                }
                                Err(e) => {
                                    // Soft restart failed — sidecar's
                                    // stdin is closed, which means
                                    // the sidecar process is dead.
                                    // Escalate to hard restart
                                    // immediately rather than waiting
                                    // for the watchdog.
                                    tracing::warn!(
                                        "soft restart failed ({e}) — escalating to hard restart"
                                    );
                                    transition_capture_health(
                                        &app_handle,
                                        &mut current_capture_health,
                                        CaptureHealth::Stopped,
                                    );
                                    if try_hard_restart(
                                        &app_handle,
                                        &mut rx,
                                        &mut sidecar_child,
                                        &mut respawn_attempts,
                                    ) {
                                        // A new sidecar has not reported its surface yet.
                                        web_host = None;
                        resplit_withhold = false;
                                        sidecar_gone = false;
                                        last_heartbeat_at = Some(Instant::now());
                                    }
                                }
                            }
                        }
                        EngineControl::SetInputPaused(paused) => {
                            let was_paused = input_paused;
                            input_paused = paused;
                            if !was_paused && paused {
                                // Pause-on transition: flush line state
                                // so the engine wakes on a clean boundary
                                // when input resumes. Same shape as the
                                // multi-char/paste reset path elsewhere
                                // in the loop. Ledger pendings are left
                                // alone — they'd just linger without
                                // anchors, same as any unmonitored gap.
                                tracing::info!(
                                    "PAUSE-ON-PRE line_buf.len={} line_dwells.len={} anchors.count={} caret={}",
                                    line_buf.len(),
                                    line_dwells.len(),
                                    anchors.anchors().len(),
                                    caret,
                                );
                                rhythm.interrupt();
                                count_words_before_clear(
                                    &anchors,
                                    &line_buf,
                                    &motor_ledger,
                                    &mut tally,
                                    &mut funnel,
                                );
                                tokenizer.reset_line();
                                line_buf.clear();
                                line_dwells.clear();
                                caret = 0;
                                anchors.clear();
                                tracing::info!(
                                    "PAUSE-ON-POST line_buf.len={} line_dwells.len={} anchors.count={} caret={}",
                                    line_buf.len(),
                                    line_dwells.len(),
                                    anchors.anchors().len(),
                                    caret,
                                );
                                let _ = app_handle.emit(EVT_LINE_RESET, ());
                                let snap = anchors.snapshot();
                                let _ = app_handle.emit(
                                    EVT_ANCHOR_SNAPSHOT,
                                    anchor_emit_payload(&snap, &line_buf),
                                );
                            }
                            let _ = app_handle.emit(
                                EVT_INPUT_PAUSED,
                                InputPausedEvent { paused: input_paused },
                            );
                            tracing::info!(
                                "engine input pause set to {input_paused}"
                            );
                        }
                        EngineControl::RequestMotorStability => {
                            // On-demand read-model emit (Practice pulls fresh
                            // weakest-keys at session start). Read-only.
                            let report: StabilityReport =
                                motor_map.stability_report(WEAKEST_PREVIEW_N);
                            let _ = app_handle.emit(EVT_MOTOR_STABILITY, report);
                        }
                        EngineControl::RequestPracticeTrend { keys } => {
                            // Reconstruct the per-key trend from daily snapshot
                            // archives. Read-only history scan; the Practice
                            // snapshot renders a key only if it has ≥2 points.
                            let trend = build_practice_trend(
                                snapshots_dir.as_deref(),
                                &keys,
                                now_ms(),
                            );
                            let _ = app_handle.emit(EVT_PRACTICE_TREND, trend);
                        }
                        EngineControl::SetPromptedCaptureActive(active) => {
                            // C5e: gate the word-freq tally while prompted
                            // (warm-up / Practice) text is on screen. Motor-map
                            // observation is untouched. Content-blind — a bare
                            // on/off, no app id, no text.
                            prompted_capture_active = active;
                            tracing::info!("PROMPTED_CAPTURE active={active}");
                        }
                        EngineControl::SetSpellingVariant(variant) => {
                            // UK English (v0.3.0): L5 resolved the OS locale to a
                            // spelling variant; adopt it for future suggestions.
                            // Content-free (a two-value enum), never persisted.
                            spelling_variant = variant;
                            // Flip the lexicon's locale gate: the opposite-locale
                            // spelling of every VarCon pair becomes unknown, so a
                            // garble converges only on the locale spelling and a
                            // cleanly-typed opposite variant routes through the
                            // slip engine toward it (LOCALE wins over incidental
                            // learning). Single source of truth for membership.
                            Lexicon::shared().set_spelling_variant(variant);
                            tracing::info!("SPELLING_VARIANT set to {variant:?}");
                        }
                        EngineControl::SetCorrectionEnabled(enabled) => {
                            // M3 Step 1 master gate — the instant global on/off.
                            // Persist + echo so the tray check and panel switch
                            // converge on the engine's authoritative state. Turn
                            // OFF disarms any pending undo (no fix to revert).
                            if allow_list.set_enabled(enabled) {
                                if !enabled {
                                    last_correction = None;
                                    end_pending_bubble(&mut pending_suggestion, &mut bubbles, &app_handle, Close::Pause);
                                }
                                tracing::info!("CORRECTION_GATE enabled={enabled}");
                                persist_and_emit_allow_list(
                                    &app_handle,
                                    &allow_list,
                                    allow_list_path.as_deref(),
                                );
                            } else {
                                // No change, but still echo so an optimistic UI
                                // that diverged reconverges.
                                let _ = app_handle.emit(EVT_CORRECTION_STATE, allow_list.clone());
                            }
                        }
                        EngineControl::RequestAllowList => {
                            // Panel/tray pull fresh state on open. Read-only.
                            let _ = app_handle.emit(EVT_CORRECTION_STATE, allow_list.clone());
                        }
                        EngineControl::SetResolutionDiary { enabled } => {
                            let payload = match bubbles.diary.set_enabled(enabled, now_ms()) {
                                Ok(()) => {
                                    tracing::info!("RESOLUTION_DIARY enabled={enabled}");
                                    serde_json::json!({ "ok": true, "message": "", "enabled": enabled })
                                }
                                Err(e) => {
                                    tracing::warn!("RESOLUTION_DIARY toggle failed: {e}");
                                    serde_json::json!({ "ok": false, "message": e, "enabled": bubbles.diary.enabled() })
                                }
                            };
                            let _ = app_handle.emit(EVT_RESOLUTION_DIARY, payload);
                        }
                        EngineControl::KeepWord { word } => {
                            let report = teach::keep_word(
                                &mut proposer,
                                learned_lexicon_path.as_deref(),
                                &word,
                                now_ms(),
                            );
                            if let Some(n) = report.saved_words {
                                lex_last_persisted = n;
                                funnel.lex_saves += 1;
                            }
                            tracing::info!(target: crate::debug_logging::TYPED, "LEXICON_KEEP ok={} saved={:?}", report.ok, report.saved_words);
                            let _ = app_handle.emit(EVT_LEARNED_SNAPSHOT, proposer.learned_snapshot());
                            let _ = app_handle.emit(EVT_LEXICON_TEACH, &report);
                        }
                        EngineControl::RemoveWord { word } => {
                            let report = teach::remove_word(
                                &mut proposer,
                                learned_lexicon_path.as_deref(),
                                &word,
                            );
                            if let Some(n) = report.saved_words {
                                lex_last_persisted = n;
                                funnel.lex_saves += 1;
                            }
                            tracing::info!(target: crate::debug_logging::TYPED, "LEXICON_REMOVE ok={} saved={:?}", report.ok, report.saved_words);
                            let _ = app_handle.emit(EVT_LEARNED_SNAPSHOT, proposer.learned_snapshot());
                            let _ = app_handle.emit(EVT_LEXICON_TEACH, &report);
                        }
                        EngineControl::ConsentResolutionDiary => {
                            // Sent only when onboarding completes.
                            if awaiting_onboarding {
                                if let Some(p) = onboarding_pending_path.as_deref() {
                                    let _ = std::fs::remove_file(p);
                                }
                                awaiting_onboarding = false;
                                // Idempotent; restarts tracking after a Delete.
                                word_patterns.start_outcome_tracking(now_ms());
                                tracing::info!("SETUP_COMPLETE keys_ignored_during_setup={setup_dropped}");
                                setup_dropped = 0;
                            }
                            let payload = match bubbles.diary.consent(now_ms()) {
                                Ok(on) => {
                                    tracing::info!("RESOLUTION_DIARY consent recorded enabled={on}");
                                    serde_json::json!({ "ok": true, "message": "", "enabled": on })
                                }
                                Err(e) => {
                                    tracing::warn!("RESOLUTION_DIARY consent failed: {e}");
                                    serde_json::json!({ "ok": false, "message": e, "enabled": bubbles.diary.enabled() })
                                }
                            };
                            let _ = app_handle.emit(EVT_RESOLUTION_DIARY, payload);
                        }
                        EngineControl::SetDebugLogging { enabled } => {
                            let Some(dir) = typeassist_dir() else { continue };
                            match crate::debug_logging::set(&dir, enabled) {
                                Ok(()) => tracing::info!("DEBUG_LOGGING enabled={enabled}"),
                                Err(e) => tracing::warn!("{e}"),
                            }
                        }
                        EngineControl::ImportResolutionDiary { path } => {
                            let payload = match bubbles.diary.import(Path::new(&path), now_ms()) {
                                Ok(report) => {
                                    tracing::info!("RESOLUTION_DIARY_IMPORTED {report:?}");
                                    serde_json::json!({ "ok": true, "message": "", "enabled": bubbles.diary.enabled(), "merge": report })
                                }
                                Err(e) => {
                                    tracing::warn!("RESOLUTION_DIARY import failed: {e}");
                                    serde_json::json!({ "ok": false, "message": e, "enabled": bubbles.diary.enabled() })
                                }
                            };
                            let _ = app_handle.emit(EVT_RESOLUTION_DIARY, payload);
                        }
                        EngineControl::RestoreData { path } => {
                            // Sole-writer restore. Validate-all-then-apply; the
                            // helper swaps the in-memory maps on success.
                            match restore_from_backup(
                                &path,
                                &mut motor_map,
                                &mut word_freq,
                                &mut word_patterns,
                            ) {
                                Ok(()) => {
                                    // The runtime lexicon isn't carried in the
                                    // bundle — start it clean so is_known relearns
                                    // rather than carrying the pre-restore session.
                                    proposer.reset_all();
                                    // The bundle carries the learned lexicon (when the
                                    // backup has one) and `apply_bundle` wrote it back to
                                    // disk — re-seat it so restored words are known again.
                                    if let Some(p) = learned_lexicon_path.as_deref() {
                                        let report = proposer.restore_state(
                                            correction_engine::load_learned_state(p),
                                        );
                                        lex_last_persisted = report.restored;
                                        if report.skipped > 0 || report.merged > 0 {
                                            proposer.mark_dirty();
                                        } else {
                                            proposer.take_dirty();
                                        }
                                    }
                                    // The bundle may carry the Early space-drift record
                                    // (`apply_bundle` wrote it back) — re-read it so the
                                    // bar follows the restored record, and a bundle
                                    // without one leaves the strict starting bar.
                                    bubbles.drift.reload_record();
                                    if let Some(path) = taps_path.as_deref() {
                                        bubbles.taps = TapLedger::load(path);
                                    }
                                    // The per-key daily record follows the backup too. The
                                    // run's counts carry over so the reconciliation holds.
                                    let run_counts = stats.counts;
                                    stats = stats_path
                                        .as_deref()
                                        .map(stats_ledger::load)
                                        .unwrap_or_default();
                                    stats.counts = run_counts;
                                    seen = seen_path
                                        .as_deref()
                                        .map(insights_seen::load)
                                        .unwrap_or_default();
                                    // Timing and its baseline follow the backup.
                                    rhythm = rhythm_path
                                        .as_deref()
                                        .map(rhythm_store::load)
                                        .unwrap_or_default();
                                    model = BehaviouralModel::new();
                                    model.motor_baseline.restore(&rhythm.file.baseline);
                                    tracing::info!("DATA_RESTORED from {path}");
                                    let _ = app_handle.emit(
                                        EVT_DATA_RESTORED,
                                        serde_json::json!({ "ok": true, "message": "" }),
                                    );
                                    let _ = app_handle
                                        .emit(EVT_LEARNED_SNAPSHOT, proposer.learned_snapshot());
                                    let _ = app_handle.emit(
                                        EVT_MOTOR_STABILITY,
                                        motor_map.stability_report(WEAKEST_PREVIEW_N),
                                    );
                                }
                                Err(e) => {
                                    tracing::warn!("DATA_RESTORE failed: {e}");
                                    let _ = app_handle.emit(
                                        EVT_DATA_RESTORED,
                                        serde_json::json!({ "ok": false, "message": e }),
                                    );
                                }
                            }
                        }
                        EngineControl::DeleteAllData => {
                            // Sole-writer delete → a true first-launch-clean state.
                            // Settle the open bubble first: ending it records an
                            // outcome, which must not land in the fresh stores.
                            end_pending_bubble(&mut pending_suggestion, &mut bubbles, &app_handle, Close::Reset);
                            match delete_all_local_data(
                                &mut motor_map,
                                &mut word_freq,
                                &mut word_patterns,
                            ) {
                                Ok(()) => {
                                    proposer.reset_all();
                                    // `delete_all_data` already removed the lexicon file;
                                    // don't let the reset's dirty flag write an empty one
                                    // back — a true first-launch-clean disk.
                                    proposer.take_dirty();
                                    lex_last_persisted = 0;
                                    // Genuine clean slate: corrections back to off
                                    // (default) + allow-list cleared, persisted and
                                    // echoed so the tray + Settings toggle converge.
                                    allow_list.set_enabled(false);
                                    allow_list.patterns.clear();
                                    last_correction = None;
                                    // Everything held in memory goes too, or the next
                                    // save writes it back.
                                    model = BehaviouralModel::new();
                                    rhythm = Rhythm::default();
                                    stats = StatsLedger::default();
                                    stats_device = None;
                                    seen = SeenFile::default();
                                    guess_ledger = GuessLedger::new();
                                    tally = DailyTally::new(local_ymd_from_epoch_ms(now_ms()));
                                    tokenizer.reset_line();
                                    line_buf.clear();
                                    line_dwells.clear();
                                    caret = 0;
                                    anchors.clear();
                                    ledger = DecisionLedger::new();
                                    resolver = OutcomeResolver::new();
                                    motor_resolver = OutcomeResolver::new();
                                    motor_ledger = MotorLedger::new();
                                    in_flight = None;
                                    accept_ledger = AcceptLedger::default();
                                    funnel = Funnel::new(now_ms());
                                    two_drift.reset();
                                    late_seal = None;
                                    bubbles = BubbleLedger::with_diary(ResolutionDiary::open(
                                        typeassist_dir(),
                                        now_ms(),
                                    ));
                                    bubbles.drift = DriftLedger::open(typeassist_dir());
                                    bubbles.pair = crate::pair_ledger::PairLedger::open(typeassist_dir());
                                    bubbles.reach = crate::reach_shadow::ReachShadow::open(typeassist_dir());
                                    bubbles.reach.refresh(&word_patterns, &stats, now_ms());
                                    awaiting_onboarding = true;
                                    // Emit only: no settings file until the user sets one.
                                    persist_and_emit_allow_list(&app_handle, &allow_list, None);
                                    tracing::info!("DATA_DELETED — fresh start");
                                    let _ = app_handle.emit(
                                        EVT_DATA_DELETED,
                                        serde_json::json!({ "ok": true, "message": "" }),
                                    );
                                    let _ = app_handle
                                        .emit(EVT_LEARNED_SNAPSHOT, proposer.learned_snapshot());
                                    let _ = app_handle.emit(
                                        EVT_MOTOR_STABILITY,
                                        motor_map.stability_report(WEAKEST_PREVIEW_N),
                                    );
                                }
                                Err(e) => {
                                    tracing::warn!("DATA_DELETE failed: {e}");
                                    let _ = app_handle.emit(
                                        EVT_DATA_DELETED,
                                        serde_json::json!({ "ok": false, "message": e }),
                                    );
                                }
                            }
                        }
                    }
                }
                Some(ans) = fire_rx.recv() => {
                    // Long-word two-drift offer: the worker answered. Count it, then
                    // show the bubble only if the seal's picture still holds.
                    two_drift.note_answered(&ans);
                    let ls = match late_seal.take() {
                        Some(l) if l.seq == ans.seq => Some(l),
                        other => {
                            late_seal = other;
                            None
                        }
                    };
                    if let Ok(target) = &ans.result {
                        let now = LateNow {
                            keys: funnel.keystrokes_received,
                            last_input: last_text_input_at,
                            line_len: line_buf.len(),
                            caret,
                            last_word_start: tokenizer.tokens().last().map(|t| t.start),
                        };
                        match ls {
                            None => two_drift.note_stale(),
                            Some(ls) if ls.typed != ans.typed || !late_seal_holds(&ls, &now) || !allow_list.correction_enabled => {
                                two_drift.note_stale()
                            }
                            Some(_) if pending_suggestion.is_some() => two_drift.note_bubble_up(),
                            Some(ls) => {
                                // The same gates every fix passes (see the seal path).
                                let weld_risk = ls.typed.chars().count() != target.chars().count();
                                if injection_dead_zone && dead_zone_suppress_enabled() {
                                    funnel.dead_zone_suppressed += 1;
                                    two_drift.note_withheld();
                                } else if web_host == Some(true) && weld_risk && weld_suppress_enabled() {
                                    funnel.weld_suppressed += 1;
                                    two_drift.note_withheld();
                                } else if competitor_sense.is_deferring(now_ms())
                                    && correction_engine::is_host_redundant(&ls.typed, target, lexicon)
                                {
                                    funnel.competitor_deferred += 1;
                                    two_drift.note_withheld();
                                } else {
                                    let g = correction_engine::localize_spelling(target, spelling_variant)
                                        .unwrap_or_else(|| target.clone());
                                    let g = match_source_case(&ls.typed, &g);
                                    let g = correction_engine::recase_target(&g);
                                    let fire_meta = format!(
                                        "lane=two_drift typed_len={} micros={} raw_target={}",
                                        ls.typed.chars().count(),
                                        ans.micros,
                                        target
                                    );
                                    let ps = PendingSuggestion {
                                        typed: ls.typed.clone(),
                                        target: g,
                                        boundary: ls.boundary,
                                        word_len: ls.word_len,
                                        word_end: ls.word_end,
                                        lead: ls.lead.clone(),
                                        trail: ls.trail.clone(),
                                        outer_trail_len: ls.outer_trail_len,
                                        armed_at_ms: now_ms(),
                                        span_edit: None,
                                        pair: false,
                                    };
                                    tracing::info!(target: crate::debug_logging::TYPED,
                                        "TWODRIFT_OFFER typed={:?} target={:?} micros={}", ps.typed, ps.target, ans.micros);
                                    show_suggestion(
                                        &app_handle,
                                        ps,
                                        &fire_meta,
                                        &mut tally,
                                        &mut funnel,
                                        &mut ledger,
                                        &mut bubbles,
                                        &mut word_patterns,
                                        &mut pending_suggestion,
                                    );
                                    two_drift.note_offered();
                                }
                            }
                        }
                    }
                }
                _ = watchdog.tick() => {
                    // Capture-health watchdog. Reads
                    // `last_heartbeat_at` to derive heartbeat
                    // staleness, transitions health state, attempts
                    // hard restart when Stopped, and re-emits current
                    // state every HEALTH_REPEAT_TICKS so panel
                    // reloads converge to truth without waiting for a
                    // transition.
                    watchdog_ticks = watchdog_ticks.wrapping_add(1);

                    // M3 bubble: drop a suggestion the user neither accepted (Shift)
                    // nor typed past within the timeout — the UI auto-fades on the
                    // same ~5s budget. Backstop for the pure-pause case; an active
                    // typist clears it eagerly on the next keystroke.
                    if let Some(ps) = &pending_suggestion {
                        if now_ms().saturating_sub(ps.armed_at_ms) > SUGGESTION_TIMEOUT_MS {
                            end_pending_bubble(&mut pending_suggestion, &mut bubbles, &app_handle, Close::Timeout);
                        }
                    }

                    // C5a verdict state machine: Kept / Abandoned fire on
                    // elapsed idle, so the resolver must tick even when no
                    // keystroke arrives (the user paused after a gesture).
                    // The keystroke handlers tick it on edits; this is the
                    // idle driver. Cheap — walks the bounded ledger and
                    // recomputes per-record observations.
                    tick_resolver(
                        &app_handle,
                        &mut resolver,
                        &mut motor_resolver,
                        &anchors,
                        &line_buf,
                        caret,
                        &mut ledger,
                        &mut motor_ledger,
                        &mut proposer,
                        &mut motor_map,
                        &mut word_freq,
                        prompted_capture_active,
                        &mut word_patterns,
                        &mut guess_ledger,
                        &mut funnel,
                        &mut tally,
                        &mut bubbles,
                        &mut competitor_sense,
                    );
                    // Shadow reach (observe only): take the worker's answers, expire
                    // the unanswered, refresh its inputs on a slow cadence.
                    bubbles.reach.tick(now_ms(), &word_patterns, &stats);

                    // Watch Dog re-arm: zero stale competitor evidence once a
                    // full idle window has passed with no footprint (the host
                    // corrector went quiet), so a fresh competitor must clear the
                    // N-footprint threshold again. The 1s watchdog is the idle
                    // driver — `is_deferring`'s own time guard already lapses
                    // deferral at the window edge; this keeps the counter honest.
                    competitor_sense.decay(now_ms());

                    // An injection the sidecar never answered: count it, never
                    // assume it landed.
                    if let Some(f) = in_flight.take_if(|f| {
                        now_ms().saturating_sub(f.sent_at_ms) > INJECT_RESULT_TIMEOUT_MS
                    }) {
                        accept_ledger.note_result(InjectStatus::Aborted, Some("no_result"));
                        tracing::warn!("INJECT_NO_RESULT id={}", f.id);
                        if let InjectRequest::Accept(ps) = f.request {
                            bubbles.taps.injection_failed(&local_date(now_ms()));
                            emit_accept_refused(&app_handle, "no_result");
                            bubbles.end_unaccepted_bubble(
                                ps.word_end.saturating_sub(ps.word_len),
                                &bubble_key(&ps.typed),
                                &bubble_key(&ps.target),
                                ps.span_edit.is_some() && !ps.pair,
                                ps.pair,
                                now_ms(),
                            );
                        }
                    }

                    // Idle line-buffer reset (desync recovery). tick_resolver
                    // above already fired any due Kept/Abandoned verdicts on
                    // this line, so clearing now drops only a stale, fully-
                    // resolved buffer. The next keystroke starts a clean line —
                    // breaking any desync that left a residual tail to the
                    // right of the caret (the "edndd" cascade). Mirrors the
                    // newline reset; the buffer is transient (Principle #7).
                    if !line_buf.is_empty()
                        && Instant::now()
                            .duration_since(last_text_input_at)
                            .as_millis() as u64
                            >= LINE_IDLE_RESET_MS
                    {
                        tracing::info!(
                            "IDLE-LINE-RESET cleared {} chars after >= {}ms idle",
                            line_buf.len(),
                            LINE_IDLE_RESET_MS
                        );
                        rhythm.interrupt();
                        count_words_before_clear(
                            &anchors,
                            &line_buf,
                            &motor_ledger,
                            &mut tally,
                            &mut funnel,
                        );
                        tokenizer.reset_line();
                        line_buf.clear();
                        line_dwells.clear();
                        caret = 0;
                        anchors.clear();
                        let _ = app_handle.emit(EVT_LINE_RESET, ());
                        let snap = anchors.snapshot();
                        let _ = app_handle.emit(
                            EVT_ANCHOR_SNAPSHOT,
                            anchor_emit_payload(&snap, &line_buf),
                        );
                    }

                    // Component 5c: maintain the live motor-map file on a
                    // time cadence (not only every 100 obs / on shutdown,
                    // which under `tauri dev` may never run — the task is
                    // aborted at this await on app exit). Bounds force-quit
                    // loss to ~MOTOR_FLUSH_INTERVAL_MS of observations.
                    if flush_motor_map(
                        &mut motor_map,
                        motor_map_path.as_deref(),
                        now_ms(),
                        &mut last_motor_save_ms,
                    ) {
                        funnel.motor_saves += 1;
                    }

                    // C5d: same cadence for the word-pattern store's own file.
                    if flush_word_patterns(
                        &mut word_patterns,
                        word_patterns_path.as_deref(),
                        now_ms(),
                        &mut last_word_patterns_save_ms,
                    ) {
                        funnel.word_pattern_saves += 1;
                    }

                    // C5e: same cadence for the local vocabulary tally's own
                    // file. Observe-only — no funnel counter (it's a downstream
                    // tally, not a capture stage that can silently drop data).
                    flush_word_freq(
                        &mut word_freq,
                        word_freq_path.as_deref(),
                        now_ms(),
                        &mut last_word_freq_save_ms,
                    );

                    // Learned lexicon: persist Confirmed words whenever the set
                    // changed (dirty flag), so a confirmed word survives a restart.
                    flush_learned_lexicon(
                        &mut proposer,
                        learned_lexicon_path.as_deref(),
                        &mut funnel,
                        &mut lex_last_persisted,
                    );
                    // …and only now tell the screens: the file holds the change.
                    if proposer.take_announce(learned_lexicon_path.is_some()) {
                        let _ = app_handle.emit(EVT_LEARNED_SNAPSHOT, proposer.learned_snapshot());
                    }

                    // Phase 1 guesser accuracy scoreboard: same cadence, its own
                    // file. Observe-only — measurement, no injection.
                    flush_guess_ledger(
                        &mut guess_ledger,
                        guess_accuracy_path.as_deref(),
                        now_ms(),
                        &mut last_guess_ledger_save_ms,
                    );

                    // Accept record: the same cadence, its own file.
                    if watchdog_ticks % 3600 == 0 {
                        bubbles.taps.prune(&oldest_tap_day(now_ms()));
                    }
                    if let Some(path) = taps_path.as_deref() {
                        if now_ms().saturating_sub(last_taps_save_ms) >= LEARNING_FLUSH_INTERVAL_MS
                            && bubbles.taps.save(path)
                        {
                            last_taps_save_ms = now_ms();
                        }
                    }
                    if now_ms().saturating_sub(last_pair_save_ms) >= LEARNING_FLUSH_INTERVAL_MS && bubbles.pair.save() {
                        last_pair_save_ms = now_ms();
                    }

                    // Typing rhythm: the same cadence, its own file.
                    if let Some(path) = rhythm_path.as_deref() {
                        if now_ms().saturating_sub(last_rhythm_save_ms) >= LEARNING_FLUSH_INTERVAL_MS
                            && rhythm_store::save(&mut rhythm, &model.motor_baseline, path)
                        {
                            last_rhythm_save_ms = now_ms();
                        }
                    }

                    // Stats ledger: file the map's new writes every tick (so a
                    // reconciliation never sees a stale ledger), write on the
                    // learning cadence.
                    drain_stats(&mut motor_map, &mut stats, &mut stats_device);
                    // Word totals too, before `tick_progress` can roll the day.
                    note_totals(&tally, &mut stats, &mut stats_device);
                    if let Some(path) = stats_path.as_deref() {
                        if now_ms().saturating_sub(last_stats_save_ms) >= LEARNING_FLUSH_INTERVAL_MS
                            && stats_ledger::save(&mut stats, path)
                        {
                            last_stats_save_ms = now_ms();
                        }
                    }

                    // Progress Statistics: persist today's tally on the same
                    // cadence and roll it at the calendar-day boundary. Watchdog
                    // runs every 1s, so even an idle day rolls over promptly.
                    tick_progress(
                        &mut tally,
                        progress_path.as_deref(),
                        now_ms(),
                        &mut last_progress_save_ms,
                    );

                    // Capture-integrity funnel (Principle #7): auto-dump
                    // every 60s (watchdog ticks every 1s) so the funnel is
                    // reconstructable from logs after the fact, in addition
                    // to the on-demand Cmd+Shift+F chord.
                    if watchdog_ticks % 60 == 0 {
                        outcome_integrity_check(&funnel, &mut word_patterns, now_ms());
                        lexicon_integrity_check(
                            &mut funnel,
                            &mut proposer,
                            learned_lexicon_path.as_deref(),
                            &mut lex_last_persisted,
                        );
                        funnel.dump();
                        stats.dump(funnel.motor_kept, funnel.motor_slip);
                        if !awaiting_onboarding {
                            dump_insights(&earn_insights(&stats, &mut seen, now_ms()));
                            if let Some(path) = seen_path.as_deref() {
                                insights_seen::save(&mut seen, path);
                            }
                        }
                        rhythm_store::dump(&rhythm);
                        if awaiting_onboarding {
                            tracing::info!("SETUP_PENDING keys_ignored={setup_dropped}");
                        }
                        bubbles.diary.dump();
                                    bubbles.drift.dump(pending_suggestion.is_some());
                                    bubbles.reach.dump();
                                    two_drift.dump();
                                    bubbles.pair.dump(pending_suggestion.as_ref().is_some_and(|p| p.pair));
                                    bubbles.taps.dump();
                                    accept_ledger.dump(in_flight.is_some());
                        // Read-only kill-switch observability (no injection).
                        dump_classifications(&word_patterns, &motor_map);
                        // Observe-only guesser accuracy readout (no injection).
                        dump_guess_accuracy(&guess_ledger);
                    }

                    // C5c motor stability: periodic read-model emit so a
                    // passive consumer (debug panel / future Practice) stays
                    // current. Skip while the map is empty (nothing to say).
                    if watchdog_ticks % MOTOR_STABILITY_EMIT_TICKS == 0 && !motor_map.is_empty() {
                        let report: StabilityReport =
                            motor_map.stability_report(WEAKEST_PREVIEW_N);
                        let _ = app_handle.emit(EVT_MOTOR_STABILITY, report);
                    }

                    // Compute desired state from heartbeat freshness.
                    let desired_health = match last_heartbeat_at {
                        // Still cold-start — no heartbeat yet. Leave
                        // current state (typically Unknown) alone.
                        None => current_capture_health,
                        Some(prev) => {
                            let elapsed_ms = Instant::now()
                                .duration_since(prev)
                                .as_millis();
                            if elapsed_ms >= HEARTBEAT_STOPPED_MS {
                                CaptureHealth::Stopped
                            } else if elapsed_ms >= HEARTBEAT_STALE_MS {
                                CaptureHealth::Unhealthy
                            } else {
                                // Fresh heartbeat. Don't override the
                                // heartbeat-driven state — that arm
                                // already set Live or Unhealthy
                                // correctly based on tap_enabled.
                                current_capture_health
                            }
                        }
                    };

                    let transitioned = transition_capture_health(
                        &app_handle,
                        &mut current_capture_health,
                        desired_health,
                    );

                    // Auto-respawn on Stopped. The respawn helper
                    // throttles via the attempt window so a crashing
                    // sidecar can't churn forever. If the cap is hit,
                    // we stay Stopped and wait for the user to click
                    // Restart capture (which clears the window).
                    if matches!(current_capture_health, CaptureHealth::Stopped)
                        && transitioned
                    {
                        if try_hard_restart(
                            &app_handle,
                            &mut rx,
                            &mut sidecar_child,
                            &mut respawn_attempts,
                        ) {
                            // A new sidecar has not reported its surface yet.
                            web_host = None;
                        resplit_withhold = false;
                            sidecar_gone = false;
                            last_heartbeat_at = Some(Instant::now());
                        }
                    }

                    // Periodic re-emit so a freshly-mounted panel
                    // sees the current state within seconds even if
                    // no transition has fired since it mounted.
                    if watchdog_ticks % HEALTH_REPEAT_TICKS == 0 {
                        let _ = app_handle.emit(
                            EVT_CAPTURE_HEALTH,
                            CaptureHealthEvent { state: current_capture_health },
                        );
                    }

                    // ---- Debounced menu-bar "capture active?" signal. --------
                    // The raw health above flips on every transient blip; the
                    // menu-bar icon/status must NOT strobe, so we settle it: not
                    // active only once capture has been continuously non-Live
                    // past NOT_ACTIVE_DEBOUNCE_MS (the self-heal window). Going
                    // back to Live flips active true immediately — good news
                    // isn't debounced.
                    let live_now = matches!(current_capture_health, CaptureHealth::Live);
                    if live_now {
                        non_live_since = None;
                        ever_live = true;
                    } else if non_live_since.is_none() {
                        non_live_since = Some(Instant::now());
                    }
                    let settled_stopped = non_live_since.is_some_and(|since| {
                        Instant::now().duration_since(since).as_millis() >= NOT_ACTIVE_DEBOUNCE_MS
                    });
                    // (a) QA-20: a runtime Accessibility revoke leaves capture
                    // reading (Input Monitoring keeps the tap alive → health stays
                    // Live) but corrections can no longer inject. Surface it as a
                    // settled Stop so the tray slashes and the menu offers Reconnect
                    // (re-granting is the only recovery) — no debounce, since an AX
                    // revoke is a deliberate Settings action, not a transient blip.
                    // Only once capture has actually started (`ever_live`), so a
                    // pre-grant boot still reads as NotStarted, not a false alarm.
                    let ax_revoked = ever_live && !accessibility_ok;
                    // Active only from an observed Live (or a transient drop still
                    // inside the anti-strobe debounce). Never-Live-yet is
                    // NotStarted, not Active; a settled outage — or an AX revoke — is
                    // Stopped.
                    let ui_state = if ax_revoked {
                        CaptureUiState::Stopped
                    } else if live_now || (ever_live && !settled_stopped) {
                        CaptureUiState::Active
                    } else if settled_stopped {
                        CaptureUiState::Stopped
                    } else {
                        CaptureUiState::NotStarted
                    };

                    // Push the menu-bar icon: the capture-stopped slash ONLY for a
                    // settled Stop. NotStarted keeps the neutral hand (no slash
                    // flicker while a normal boot is still reaching its first
                    // heartbeat). No-op when unchanged.
                    attention::set(
                        &app_handle,
                        attention::INSIGHT,
                        insight_dot(&stats, &seen, awaiting_onboarding, now_ms()),
                    );
                    apply_tray_icon(
                        &app_handle,
                        matches!(ui_state, CaptureUiState::Stopped),
                        attention::board(&app_handle),
                        &mut last_tray_icon,
                    );

                    // Emit the settled UI state on change, and periodically so a
                    // freshly-registered listener (the tray) converges. The
                    // recovery action only matters while Stopped.
                    let ui = CaptureUiEvent {
                        state: ui_state,
                        // Reconnect (not Restart) whenever a required grant is gone:
                        // the tap-dead case (`!permission_ok`) OR a runtime AX revoke
                        // that left the tap alive (`ax_revoked`, where permission_ok
                        // is still true). (a) QA-20.
                        permission_revoked: matches!(ui_state, CaptureUiState::Stopped)
                            && (!permission_ok || ax_revoked),
                    };
                    if last_ui_emit != Some(ui) || watchdog_ticks % HEALTH_REPEAT_TICKS == 0 {
                        let _ = app_handle.emit(EVT_CAPTURE_UI, ui);
                        last_ui_emit = Some(ui);
                    }

                    // Component 5c: daily motor-map snapshot (Principle #6).
                    // The watchdog ticks every 1s and is the only periodic timer,
                    // so it stands in for "the first event of a new calendar day":
                    // when the date rolls over from the one we last handled, write
                    // that day's snapshot. Dated files are NEVER overwritten — only
                    // written if absent — so snapshots accumulate. The in-memory
                    // date guard keeps this to a free compare on the common path
                    // (a stat only when the day actually changes). No-op when HOME
                    // is unset (snapshots_dir None).
                    if let Some(dir) = snapshots_dir.as_deref() {
                        let today = ymd_from_epoch_ms(now_ms());
                        if last_snapshot_date != Some(today) {
                            let path =
                                dir.join(format!("{:04}-{:02}-{:02}.json", today.0, today.1, today.2));
                            if !path.exists() {
                                match motor_map.write_snapshot(&path) {
                                    Ok(()) => tracing::info!("MOTOR_SNAPSHOT_DAILY path={path:?}"),
                                    Err(e) => tracing::warn!("motor map snapshot failed: {e}"),
                                }
                            }
                            last_snapshot_date = Some(today);
                        }
                    }

                    // C5e: daily word-tally snapshot (Principle #6), same
                    // calendar-roll logic as the motor map, its own directory +
                    // date guard. Never overwrites an existing dated file.
                    if let Some(dir) = word_freq_snapshots_dir.as_deref() {
                        let today = ymd_from_epoch_ms(now_ms());
                        if last_word_freq_snapshot_date != Some(today) {
                            let path =
                                dir.join(format!("{:04}-{:02}-{:02}.json", today.0, today.1, today.2));
                            if !path.exists() {
                                let _ = std::fs::create_dir_all(dir);
                                match word_freq.write_snapshot(&path) {
                                    Ok(()) => tracing::info!("WORD_FREQ_SNAPSHOT_DAILY path={path:?}"),
                                    Err(e) => tracing::warn!("word-freq snapshot failed: {e}"),
                                }
                            }
                            last_word_freq_snapshot_date = Some(today);
                        }
                    }

                    // The debug switch is re-read every tick; expiry runs hourly.
                    if let Some(dir) = typeassist_dir() {
                        crate::debug_logging::refresh(&dir);
                        if watchdog_ticks % 3600 == 0 {
                            let r = crate::data_upgrade::sweep(&dir, now_ms());
                            if r != crate::data_upgrade::Report::default() {
                                tracing::info!("DATA_EXPIRED {r:?}");
                            }
                        }
                    }
                }
            }
        }

        // ---- Sidecar lifetime guard — DO NOT REMOVE ---------------------
        //
        // Keep this drop here, at the END of the event loop. It is the
        // mechanism that ties the Swift sidecar's lifetime to this async
        // task's lifetime.
        //
        // `sidecar_child` owns the parent-side write-end of the sidecar's
        // stdin pipe. When it drops, that pipe closes; the sidecar's
        // input thread (`adapters/macos/.../Bridge.swift::runInputLoop`)
        // reads EOF on `stdin.availableData`, dispatches `.shutdown`,
        // and the sidecar exits cleanly via `EventTap::handleCommand`
        // → `exit(0)`. That EOF-as-shutdown path IS the intended
        // graceful teardown — firing it here when the loop ends (Tauri
        // quitting, panic unwind) means the sidecar dies with us
        // instead of leaking.
        //
        // **C5 commit O update.** The engine task now SURVIVES
        // CommandEvent::Terminated (it respawns the sidecar via
        // try_hard_restart). The loop end is no longer the ordinary
        // path — it's only reached on Tauri app shutdown / panic
        // unwind. The drop's job is unchanged, but now it ONLY runs
        // at app shutdown rather than mid-session. The respawn path
        // overwrites `sidecar_child` in place — the OLD CommandChild's
        // Drop runs at that point and closes the old stdin pipe (the
        // sidecar may already be dead, in which case the close is a
        // no-op). Net effect: NO orphaned sidecars on shutdown, NO
        // mid-session shutdown of a still-working sidecar.
        //
        // Why this can't move earlier or disappear:
        //   * Drop it before the loop runs (e.g. let it fall out of the
        //     outer `spawn()` function) → sidecar sees EOF instantly,
        //     `exit(0)` before any keystroke arrives, KEYS stays at 0
        //     forever. This was the 3c-2 regression — the binding
        //     looked unused, so it died with the outer function.
        //   * Replace with `let _ = sidecar_child;` or rename to
        //     `_sidecar_child` → same problem the moment a future
        //     refactor removes the "unused" line.
        //
        // If you're here to retire this drop, FIRST check that the
        // sidecar has another mechanism for staying alive — and read
        // `Bridge.swift` to understand the EOF=shutdown contract.
        drop(sidecar_child);

        if let Some(path) = rhythm_path.as_deref() {
            rhythm_store::save(&mut rhythm, &model.motor_baseline, path);
        }
        if let Some(path) = taps_path.as_deref() {
            bubbles.taps.save(path);
        }
        bubbles.pair.save();
        drain_stats(&mut motor_map, &mut stats, &mut stats_device);
        note_totals(&tally, &mut stats, &mut stats_device);
        if let Some(path) = stats_path.as_deref() {
            stats_ledger::save(&mut stats, path);
        }
        if let Some(path) = seen_path.as_deref() {
            insights_seen::save(&mut seen, path);
        }
        // Component 5c: graceful-shutdown save. The 100-observation cadence
        // can leave a tail of recent observations uncommitted; flush them so
        // the session's learning survives app quit. Only reached on real
        // shutdown / panic unwind (the loop survives sidecar restarts).
        if let Some(path) = motor_map_path.as_deref() {
            match motor_map.save_to(path) {
                Ok(()) => tracing::info!(
                    "MOTOR_MAP_SAVED (shutdown) obs={} path={:?}",
                    motor_map.total_observations(),
                    path
                ),
                Err(e) => tracing::warn!("motor map shutdown save failed: {e}"),
            }
        }
        // C5d word-pattern store: same graceful-shutdown flush.
        if let Some(path) = word_patterns_path.as_deref() {
            match word_patterns.save_to(path) {
                Ok(()) => tracing::info!(
                    "WORD_PATTERNS_SAVED (shutdown) patterns={} obs={} path={:?}",
                    word_patterns.len(),
                    word_patterns.total_observations(),
                    path
                ),
                Err(e) => tracing::warn!("word-pattern store shutdown save failed: {e}"),
            }
        }
        // Guesser accuracy scoreboard (M3 Phase 1): same graceful-shutdown flush.
        if let Some(path) = guess_accuracy_path.as_deref() {
            match guess_ledger.save_to(path) {
                Ok(()) => tracing::info!(
                    "GUESS_LEDGER_SAVED (shutdown) patterns={} tries={} hits={} path={:?}",
                    guess_ledger.len(),
                    guess_ledger.overall().tries,
                    guess_ledger.overall().hits,
                    path
                ),
                Err(e) => tracing::warn!("guess-accuracy ledger shutdown save failed: {e}"),
            }
        }
        // Progress Statistics: flush today's tally too, so a clean quit commits
        // the tail of today's words/slips (best-effort — the watchdog's ~2s
        // cadence is the primary durability, since this may not run under
        // `tauri dev`). Forced by zeroing the save clock.
        if tally.dirty {
            last_progress_save_ms = 0;
            tick_progress(
                &mut tally,
                progress_path.as_deref(),
                now_ms(),
                &mut last_progress_save_ms,
            );
        }
    });

    Ok(control_tx)
}

// ---- Tests -----------------------------------------------------------------

#[cfg(test)]
pub(crate) mod timing_hooks {
    use super::*;

    /// Drive the real motor-map writer on its real cadence.
    pub(crate) fn flush_motor(map: &mut MotorMap, path: &Path, now: u64, last: &mut u64) -> bool {
        flush_motor_map(map, Some(path), now, last)
    }
}

#[cfg(test)]
mod word_count_lock {
    use super::*;

    #[derive(Default)]
    struct Line {
        anchors: AnchorTracker,
        buf: Vec<char>,
        ledger: MotorLedger,
    }

    impl Line {
        /// Type each word and its space, sealing it as the engine does.
        fn typed(words: &[&str]) -> Self {
            let mut line = Self::default();
            for word in words {
                let start = line.buf.len();
                for c in word.chars().chain([' ']) {
                    line.anchors.apply_insert(line.buf.len(), c);
                    line.buf.push(c);
                }
                let end = start + word.chars().count();
                let id = line.anchors.try_register(start, end, word).unwrap();
                line.ledger.append(0, id, (*word).to_string());
            }
            line
        }

        fn clear(&mut self, tally: &mut DailyTally, funnel: &mut Funnel) {
            count_words_before_clear(&self.anchors, &self.buf, &self.ledger, tally, funnel);
            self.anchors.clear();
            self.buf.clear();
        }
    }

    fn counters() -> (DailyTally, Funnel) {
        (DailyTally::new((2026, 12, 1)), Funnel::new(0))
    }

    #[test]
    fn words_waiting_for_a_verdict_are_counted_when_the_line_clears() {
        let (mut tally, mut funnel) = counters();
        let mut line = Line::typed(&["this", "is", "a", "true", "test"]);
        line.clear(&mut tally, &mut funnel);
        assert_eq!(tally.words, 5);
        assert_eq!((funnel.clear_unverdicted, funnel.clear_counted), (5, 5));
        // Nothing is counted twice, and nothing is learned from it.
        line.clear(&mut tally, &mut funnel);
        assert_eq!(tally.words, 5);
        assert_eq!(tally.slips, 0);
        assert!(line.ledger.iter().all(|r| r.outcome == Outcome::Pending));
        assert_eq!((funnel.v_kept, funnel.motor_kept, funnel.motor_slip), (0, 0, 0));
    }

    #[test]
    fn a_word_that_already_has_a_verdict_is_not_counted_again() {
        let (mut tally, mut funnel) = counters();
        let mut line = Line::typed(&["done", "waiting"]);
        let first = line.ledger.iter().next().unwrap().id;
        line.ledger.resolve_outcome(first, Outcome::Kept);
        tally.add_word();
        line.clear(&mut tally, &mut funnel);
        assert_eq!(tally.words, 2);
        assert_eq!((funnel.clear_unverdicted, funnel.clear_counted), (1, 1));
    }

    #[test]
    fn an_edited_word_is_reported_as_discarded_but_not_counted() {
        let (mut tally, mut funnel) = counters();
        let mut line = Line::typed(&["half", "whole"]);
        line.buf[0] = 'c';
        line.clear(&mut tally, &mut funnel);
        assert_eq!(tally.words, 1);
        assert_eq!((funnel.clear_unverdicted, funnel.clear_counted), (2, 1));
    }

    /// Every place that drops the anchors counts first, while the line is still
    /// there. Delete everything is the one exception: it erases the count.
    #[test]
    fn every_line_clear_counts_first() {
        let source = include_str!("engine.rs");
        let live = &source[..source.find("mod word_count_lock").unwrap()];
        let mut checked = 0;
        for (at, _) in live.match_indices("anchors.clear();") {
            let before = &live[..at];
            let wiped = before.rfind("line_buf.clear();").unwrap();
            if before[wiped.saturating_sub(700)..wiped].contains("rhythm = Rhythm::default();") {
                continue;
            }
            let counted = before
                .rfind("count_words_before_clear(")
                .unwrap_or_else(|| panic!("a clear with no count"));
            assert!(
                counted < wiped && wiped - counted < 700,
                "a line clear at byte {at} drops words uncounted"
            );
            checked += 1;
        }
        assert_eq!(checked, 6, "the set of line clears changed");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---- Accept after delete-and-retype: what the helper is asked to find -----

    /// The engine's line through typing and Backspace (`<`), the way the live
    /// loop keeps it: edit the line, rebuild the tokenizer from it after a
    /// Backspace. Returns what an accept on the newest word would ask for.
    fn asked_after(keys: &str, target: &str) -> (String, u32, u32) {
        let mut line: Vec<char> = Vec::new();
        let mut caret = 0;
        let mut t = Tokenizer::new();
        let mut last = None;
        for c in keys.chars() {
            if c == '<' {
                caret -= 1;
                line.remove(caret);
                t.reset_line();
                last = None;
                for c in line.clone() {
                    let _ = t.observe_char(c);
                }
            } else {
                caret = insert_text_char(&mut line, caret, c).unwrap();
                if let Some(tok) = t.observe_char(c) {
                    last = Some(tok);
                }
            }
        }
        let tok = last.expect("the newest word sealed");
        let (expected, _) = segment_lengths(
            &line,
            tok.start,
            tok.end,
            tok.trailing.chars().count(),
            target.len() as isize - tok.core.len() as isize,
        );
        (tok.core.clone(), (tok.end - tok.start + 1) as u32, expected)
    }

    /// After every repair the engine deletes the retyped word and its space, and
    /// asks the helper to find exactly that much since a word start.
    #[test]
    fn after_delete_and_retype_the_engine_asks_for_the_whole_retyped_word() {
        for (keys, word) in [
            // typed past, Backspace x5, last letter retyped
            ("go bacj abc<<<<<j ", "bacj"),
            ("go bacj <<j <<j ", "bacj"),
            // two typos: back to the first, then the second retyped
            ("go bacj thw <<<<<<j ", "bacj"),
            ("go bacj thw <<<<<<j thw ", "thw"),
            // missing space repaired
            ("go thequick <<<<<< quicj ", "quicj"),
            // extra space inside a word repaired
            ("go qu icj <<<<<icj ", "quicj"),
            // double space
            ("go bacj  <<<j ", "bacj"),
        ] {
            let (core, delete, expected) = asked_after(keys, "xxxx");
            assert_eq!(core, word, "{keys:?}");
            assert_eq!(delete as usize, word.len() + 1, "{keys:?}");
            assert_eq!(expected, delete, "{keys:?}");
        }
    }

    /// Typing past the word still closes the bubble (accept-after-typing-on is
    /// not built): recovery is delete-and-retype.
    #[test]
    fn typing_past_the_word_still_closes_the_bubble() {
        assert!(pending_survives(true, 8, 7, 0, ANCHORED_ACCEPT_ENABLED), "at rest");
        for caret in 9..=12 {
            assert!(!pending_survives(true, caret, 7, 0, ANCHORED_ACCEPT_ENABLED));
        }
    }

    // ---- QA-17: quote/punctuation strip + re-attach --------------------------

    /// Straight-quote matched-pair stripping (5a). Only a WRAPPING pair peels;
    /// one-sided apostrophes (contractions, possessives) stay put.
    #[test]
    fn strip_matched_quotes_only_peels_wrapping_pairs() {
        // Wrapping straight-quote pair → strip, remember both runs.
        assert_eq!(
            strip_matched_quotes("'waht'"),
            ("waht".into(), "'".into(), "'".into())
        );
        // One-sided → kept verbatim (possessive, leading contraction).
        assert_eq!(
            strip_matched_quotes("dogs'"),
            ("dogs'".into(), String::new(), String::new())
        );
        assert_eq!(
            strip_matched_quotes("'em"),
            ("'em".into(), String::new(), String::new())
        );
        assert_eq!(
            strip_matched_quotes("parents'"),
            ("parents'".into(), String::new(), String::new())
        );
        // Internal apostrophe → untouched (the core QA-17 promise).
        for w in ["don't", "it's", "user's", "well-known"] {
            assert_eq!(
                strip_matched_quotes(w),
                (w.into(), String::new(), String::new()),
                "internal apostrophe/hyphen must be preserved: {w}"
            );
        }
        // Accepted tradeoff: a fully-quoted contraction loses its outer quotes.
        assert_eq!(
            strip_matched_quotes("'twas'"),
            ("twas".into(), "'".into(), "'".into())
        );
        // Degenerate all-quote token → never strip to empty.
        assert_eq!(
            strip_matched_quotes("''"),
            ("''".into(), String::new(), String::new())
        );
    }

    /// Apply an injection (delete N from the caret, then type `replacement`) to
    /// the text-before-caret — the field model the accept/revert operate on.
    fn apply_inject(before_caret: &str, delete_count: u32, replacement: &str) -> String {
        let mut chars: Vec<char> = before_caret.chars().collect();
        for _ in 0..delete_count {
            chars.pop();
        }
        chars.extend(replacement.chars());
        chars.into_iter().collect()
    }

    /// Build the pending exactly as the fire path does (strip + re-attach), so a
    /// geometry test exercises the same assembly the loop uses.
    fn pending_for(core: &str, outer_trail: &str, target: &str, boundary: char) -> PendingSuggestion {
        let (inner, q_lead, q_trail) = strip_matched_quotes(core);
        PendingSuggestion {
            typed: inner,
            target: target.into(),
            boundary,
            word_len: core.chars().count(),
            word_end: core.chars().count(),
            lead: q_lead,
            trail: format!("{q_trail}{outer_trail}"),
            outer_trail_len: outer_trail.chars().count(),
            armed_at_ms: 0,
            span_edit: None,
            pair: false,
        }
    }

    fn last_correction_for(ps: &PendingSuggestion) -> LastCorrection {
        LastCorrection {
            typed: ps.typed.clone(),
            target: ps.target.clone(),
            boundary: ps.boundary,
            lead: ps.lead.clone(),
            trail: ps.trail.clone(),
            after_len: ps.outer_trail_len + 1,
            fired_at_ms: 0,
            span_edit: ps.span_edit.clone(),
            pair: ps.pair,
        }
    }

    /// Accept then revert restores the original — for every QA-17 shape. `field`
    /// is the text before the caret at accept time (word + closing punct +
    /// boundary; any LEADING punct sits further back and is never touched).
    #[track_caller]
    fn assert_accept_revert(core: &str, outer_trail: &str, target: &str, field: &str, fixed: &str) {
        let ps = pending_for(core, outer_trail, target, ' ');
        let (dc, repl) = immediate_accept_injection(&ps);
        let after = apply_inject(field, dc, &repl);
        assert_eq!(after, fixed, "accept: {core:?}+{outer_trail:?} → {target:?}");
        let lc = last_correction_for(&ps);
        let (dc2, repl2) = immediate_revert_injection(&lc);
        let restored = apply_inject(&after, dc2, &repl2);
        assert_eq!(restored, field, "revert must restore the original: {core:?}");
    }

    #[test]
    fn accept_revert_plain_word_unchanged_geometry() {
        // No surrounding punctuation → old word+boundary / target+boundary.
        assert_accept_revert("teh", "", "the", "teh ", "the ");
    }

    #[test]
    fn accept_revert_single_quoted_typo_rewraps() {
        // 5a: straight quotes glued into the core → deleted with it, re-typed
        // around the target. (Without the fix this never fired at all.)
        assert_accept_revert("'waht'", "", "what", "'waht' ", "'what' ");
    }

    #[test]
    fn accept_revert_double_quoted_typo_keeps_trailing_quote() {
        // 5b: the trailing `"` sits beyond word_end (in tok.trailing). The
        // leading `"` is never in the delete window, so it survives untouched.
        assert_accept_revert("beleive", "\"", "believe", "\"beleive\" ", "\"believe\" ");
    }


    // ---- Bubble ledger (SELF_MATCHED tie-back) ----------------------------

    #[test]
    fn self_match_positive_counts_once() {
        let mut t = DailyTally::new((2026, 6, 3));
        let mut b = BubbleLedger::default();
        assert_eq!(t.self_matched, 0);
        b.note_ended(10, "teh", "the", 1_000);
        if b.note_correction(10, "teh", "the", 5_000) {
            t.add_self_matched();
        }
        assert_eq!(t.self_matched, 1, "ignored bubble then exact retype must count");
    }

    // ---- Early space-drift (Build 3a) ------------------------------------
    //
    // These run the SAME seam the live loop runs: a real `Tokenizer` fed the
    // keystream, `early_drift_hit` at the seal, `drift_pending`, and the accept /
    // revert geometry applied to a simulated field.

    /// Feed a keystream through a real tokenizer; return it plus the token the
    /// last boundary sealed — exactly what the engine holds at the seal.
    fn drift_seal(line: &str) -> (Tokenizer, correction_engine::Token, char) {
        let mut t = Tokenizer::new();
        let mut last = None;
        let mut boundary = ' ';
        for c in line.chars() {
            if let Some(tok) = t.observe_char(c) {
                last = Some(tok);
                boundary = c;
            }
        }
        (t, last.expect("a token sealed"), boundary)
    }

    #[test]
    fn early_drift_end_to_end_through_the_real_seam() {
        let (t, tok, b) = drift_seal("no tthink ");
        let mut ledger = DriftLedger::default();
        let (d, edit) = early_drift_hit(&t, &tok, Lexicon::shared(), &mut ledger, true, b, Some(false), false)
            .expect("no tthink → not think");
        assert_eq!(d.typed_span(), "no tthink");
        assert_eq!(d.target_span(), "not think");
        let ps = drift_pending(&d, edit, b, tok.end - tok.start, tok.end, 0);
        assert_eq!((ps.typed.as_str(), ps.target.as_str()), ("no tthink", "not think"));
        // Accept: the field before the caret reads `no tthink `.
        let (dc, repl) = immediate_accept_injection(&ps);
        assert_eq!(dc, 8, "deletes the space + tthink + boundary — never the left word");
        assert_eq!(repl, "t think ");
        let after = apply_inject("no tthink ", dc, &repl);
        assert_eq!(after, "not think ");
        // Esc undo restores the original exactly.
        let lc = last_correction_for(&ps);
        let (dc2, repl2) = immediate_revert_injection(&lc);
        assert_eq!(apply_inject(&after, dc2, &repl2), "no tthink ");
    }

    #[test]
    fn early_drift_geometry_keeps_text_before_the_left_word_and_casing() {
        for (line, field_fixed) in [
            ("so no tthink ", "so not think "),
            ("No tthink ", "Not think "),
        ] {
            let (t, tok, b) = drift_seal(line);
            let mut ledger = DriftLedger::default();
            let (d, edit) = early_drift_hit(&t, &tok, Lexicon::shared(), &mut ledger, true, b, Some(false), false)
                .unwrap_or_else(|| panic!("{line:?} should re-split"));
            let ps = drift_pending(&d, edit, b, tok.end - tok.start, tok.end, 0);
            let (dc, repl) = immediate_accept_injection(&ps);
            assert_eq!(apply_inject(line, dc, &repl), field_fixed);
        }
    }

    #[test]
    fn early_drift_declines_are_counted_and_the_lanes_run_unchanged() {
        // `no there`: both valid → quiet.
        let (t, tok, b) = drift_seal("no there ");
        let mut ledger = DriftLedger::default();
        assert!(early_drift_hit(&t, &tok, Lexicon::shared(), &mut ledger, true, b, Some(false), false).is_none());
        // `I tthink`: single-letter left.
        let (t, tok, b) = drift_seal("I tthink ");
        assert!(early_drift_hit(&t, &tok, Lexicon::shared(), &mut ledger, true, b, Some(false), false).is_none());
        assert!(ledger.mismatch(false).is_none(), "declines reconcile: checked == Σ rejected");
        // The learned/bold lanes still see `tthink` → `think` untouched.
        let scan = correction_engine::shadow_convergence_scan("tthink", Lexicon::shared(), &MotorMap::new());
        assert_eq!(scan.target.as_deref(), Some("think"), "the competing single-word fix is unaffected");
    }

    #[test]
    fn early_drift_is_native_only_and_fails_closed() {
        let lex = Lexicon::shared();
        let (t, tok, b) = drift_seal("no tthink ");
        // Native field → fires.
        let mut ledger = DriftLedger::default();
        assert!(early_drift_hit(&t, &tok, lex, &mut ledger, true, b, Some(false), false).is_some());
        // Web / contenteditable host (Google Docs, Gmail, any browser tab) → withheld.
        let mut ledger = DriftLedger::default();
        assert!(early_drift_hit(&t, &tok, lex, &mut ledger, true, b, Some(true), false).is_none());
        // Surface not yet reported (or sidecar restarted) → fail closed.
        assert!(early_drift_hit(&t, &tok, lex, &mut ledger, true, b, None, false).is_none());
        assert!(ledger.mismatch(false).is_none(), "withheld offers reconcile as named rejections");
        // The same text with the gate evaluated on a native surface still offers, and
        // the single-word lanes never consult the surface at all.
        let scan = correction_engine::shadow_convergence_scan("tthink", lex, &MotorMap::new());
        assert_eq!(scan.target.as_deref(), Some("think"), "one-word correction is unchanged on any surface");
    }

    #[test]
    fn early_drift_with_the_gate_off_is_counted_and_not_offered() {
        let (t, tok, b) = drift_seal("no tthink ");
        let mut ledger = DriftLedger::default();
        assert!(early_drift_hit(&t, &tok, Lexicon::shared(), &mut ledger, false, b, Some(false), false).is_some());
        assert!(ledger.mismatch(false).is_none(), "gate_off is its own reconciled bucket");
    }

    #[test]
    fn early_drift_diary_row_keeps_the_two_word_span() {
        // `normalize_word` alone would strip the space (`notthink`); the bubble key
        // must keep it so the row reads as the slipped span.
        assert_eq!(bubble_key("no tthink"), "no tthink");
        assert_eq!(bubble_key("teh"), normalize_word("teh"), "one word: unchanged");
        let dir = std::env::temp_dir().join(format!("tcd-drift-diary-{:?}", std::thread::current().id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(crate::resolution_diary::DIARY_FLAG), b"").unwrap();
        let mut b = BubbleLedger::with_diary(ResolutionDiary::open(Some(dir.clone()), 1_000));
        b.diary.record(DiaryOutcome::Taken, &bubble_key("no tthink"), &bubble_key("not think"), None, 2_000);
        let (rows, _) = crate::resolution_diary::parse_lines(
            &std::fs::read_to_string(dir.join(crate::resolution_diary::DIARY_FILE)).unwrap(),
        );
        assert_eq!(rows.len(), 1);
        assert_eq!((rows[0].typed.as_str(), rows[0].target.as_str()), ("no tthink", "not think"));
        assert_eq!(rows[0].outcome, DiaryOutcome::Taken);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_ignored_drift_offer_is_recorded_everywhere_it_must_be() {
        let dir = std::env::temp_dir().join(format!("tcd-drift-ign-{:?}", std::thread::current().id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(crate::resolution_diary::DIARY_FLAG), b"").unwrap();
        let mut b = BubbleLedger::with_diary(ResolutionDiary::open(Some(dir.clone()), 1_000));
        b.drift = DriftLedger::open(Some(dir.clone()));
        b.drift.note_offered();
        b.end_unaccepted_bubble(3, &bubble_key("no tthink"), &bubble_key("not think"), true, false, 2_000);
        // (1) the reconcile closes, (2) the per-user record moved, (3) the diary row.
        assert!(b.drift.mismatch(false).is_none(), "an ended offer must close the reconcile");
        assert_eq!(b.drift.stats().ignored, 1, "the record must see the ignore");
        let (rows, _) = crate::resolution_diary::parse_lines(
            &std::fs::read_to_string(dir.join(crate::resolution_diary::DIARY_FILE)).unwrap(),
        );
        assert_eq!(rows.len(), 1);
        assert_eq!((rows[0].typed.as_str(), rows[0].outcome), ("no tthink", DiaryOutcome::Ignored));
        // A one-word bubble leaves the drift ledger alone.
        let mut b2 = BubbleLedger::default();
        b2.end_unaccepted_bubble(3, "teh", "the", false, false, 2_000);
        assert_eq!(b2.drift.stats().ignored, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn no_delete_leaves_the_engine_unchecked() {
        // Source-level lock: accept and revert go through the checked commands, and
        // outcomes are recorded only in the sidecar's answer.
        let src = include_str!("engine.rs");
        let live = src.split("#[cfg(test)]\nmod tests {").next().unwrap();
        assert!(live.contains("&OutboundCommand::InjectChecked {"));
        assert!(live.contains("&OutboundCommand::InjectRevert {"));
        assert!(!live.contains("OutboundCommand::InjectCorrection"));
        assert!(!live.contains("OutboundCommand::InjectAnchored"));
        let answer = live.find("InputEvent::InjectResult {").expect("answer handled");
        let ask = live.find("InputEvent::ShiftTap { .. } => {").unwrap();
        for record in ["bubbles.drift.note_taken()", "DiaryOutcome::Taken", "bubbles.drift.note_undone()"] {
            let at = live.find(record).unwrap();
            assert!(answer < at && at < ask, "{record} must wait for the sidecar's answer");
        }
        assert!(live.contains("web_host = surface_after(web_host, &parsed);"));
    }

    #[test]
    fn the_esc_undo_is_armed_only_when_the_answer_allows_it() {
        // Source-level lock: a caret-blind apply must never arm the revert, and the
        // bubble is told so it can drop its "Esc to undo" hint.
        let src = include_str!("engine.rs");
        let live = src.split("#[cfg(test)]\nmod tests {").next().unwrap();
        let ok = live.find("let undo_ok = undo_available(status, reason.as_deref());").expect("decided");
        let emit = live.find("undo_available: undo_ok,").expect("bubble told");
        let arm = live.find("if undo_ok {\n").expect("arming is gated");
        let armed = live.find("last_correction = Some(LastCorrection {").expect("armed");
        assert!(ok < emit && emit < arm && arm < armed);
        // Every accept request says whether it is a span, so the adapter can refuse one.
        assert!(live.contains("span_edit: ps.span_edit.is_some(),"));
    }

    #[test]
    fn the_stats_ledger_is_fed_from_the_map_and_files_each_write_under_its_local_day() {
        // The real drain path: a word kept, a slip, then a word kept two days later.
        let mut map = MotorMap::new();
        map.enable_tap();
        let mut stats = StatsLedger::default();
        let mut device = Some("devdevdev".to_string());
        let day1 = 1_800_000_000_000u64;
        let day3 = day1 + 2 * 86_400_000;
        let kept = map.observe_outcome(Outcome::Kept, "word", None, day1);
        let slip = map.observe_outcome(Outcome::CorrectedToOther, "wprd", Some("word"), day1);
        let later = map.observe_outcome(Outcome::Kept, "word", None, day3);
        drain_stats(&mut map, &mut stats, &mut device);
        // Same quantities the capture funnel adds up (`motor_kept` / `motor_slip`).
        let kept_total = u64::from(kept.correct + slip.correct + later.correct);
        let slip_total = u64::from(kept.slips + slip.slips + later.slips);
        assert!(stats.reconciles(kept_total, slip_total), "ledger {:?} vs funnel {kept_total}/{slip_total}", stats.counts);
        let dates: Vec<_> = stats.file.rows.iter().map(|r| r.date.clone()).collect();
        assert_eq!(dates.len(), 2, "two days, two rows: {dates:?}");
        assert!(dates[0] < dates[1]);
        assert!(stats.file.rows.iter().all(|r| r.device == "devdevdev"));
        // wprd -> word: the intended `o` landed on `p`, on day one only.
        assert_eq!(stats.file.rows[0].keys["o"].miss["p"], 1);
        assert!(stats.file.rows[1].keys["o"].miss.is_empty());
        // Nothing left behind to be drained twice.
        drain_stats(&mut map, &mut stats, &mut device);
        assert!(stats.reconciles(kept_total, slip_total));
    }

    #[test]
    fn a_ledger_date_maps_to_local_noon_and_impossible_dates_are_refused() {
        let noon = local_noon_ms("2027-01-14").expect("a real date");
        assert_eq!(local_date(noon), "2027-01-14");
        // Half a day either side is still the same local day (±1h for DST).
        assert_eq!(local_date(noon - 10 * 3_600_000), "2027-01-14");
        assert_eq!(local_date(noon + 10 * 3_600_000), "2027-01-14");
        assert!(local_noon_ms("2027-02-30").is_none());
        assert!(local_noon_ms("soon").is_none());
    }

    #[test]
    fn nothing_typed_means_no_device_id_and_no_ledger_row() {
        let mut map = MotorMap::new();
        map.enable_tap();
        let mut stats = StatsLedger::default();
        let mut device: Option<String> = None;
        drain_stats(&mut map, &mut stats, &mut device);
        note_totals(&DailyTally::new((2027, 1, 14)), &mut stats, &mut device);
        assert!(device.is_none(), "an idle run must not create an id");
        assert!(stats.file.rows.is_empty() && !stats.has_unsaved());
    }

    #[test]
    fn todays_word_totals_ride_the_ledger_row_and_old_rows_are_backfilled() {
        let mut stats = StatsLedger::default();
        let mut device = Some("abcdef0123456789".to_string());
        let mut tally = DailyTally::new((2027, 1, 14));
        tally.words = 120;
        tally.coord = 1;
        tally.precis = 3;
        tally.slips = 4;
        note_totals(&tally, &mut stats, &mut device);
        let row = stats.row("2027-01-14", "abcdef0123456789").expect("a row");
        assert_eq!(row.totals, Some(day_totals(120, 1, 3)));

        // A version-1 row (no totals) takes the progress history's, own device only.
        let d = std::env::temp_dir().join(format!("tcd-backfill-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("device_id"), "abcdef0123456789").unwrap();
        std::fs::write(
            d.join("progress_snapshots.json"),
            r#"{"version":1,"days":[{"date":"2027-01-10","words":900,"slips":27,"coord":2,"precis":25},{"date":"2027-01-11","words":5,"slips":0,"coord":0,"precis":0}]}"#,
        )
        .unwrap();
        let mut old = StatsLedger::default();
        old.record("2027-01-10", "abcdef0123456789", correction_engine::motor_map::BumpKind::Correct('a'));
        old.record("2027-01-10", "ffff0000ffff0000", correction_engine::motor_map::BumpKind::Correct('a'));
        backfill_totals(&mut old, &d);
        assert_eq!(old.row("2027-01-10", "abcdef0123456789").unwrap().totals, Some(day_totals(900, 2, 25)));
        assert_eq!(old.row("2027-01-10", "ffff0000ffff0000").unwrap().totals, None, "another device's day");
        assert!(old.row("2027-01-11", "abcdef0123456789").is_none(), "backfill creates no row");
    }

    #[test]
    fn insights_are_earned_from_the_ledger_and_nothing_is_earned_while_silent() {
        let now = 1_800_000_000_000u64;
        let mut stats = StatsLedger::default();
        let mut seen = SeenFile::default();
        let e = earn_insights(&stats, &mut seen, now);
        assert!(e.reconciles() && e.insights.is_empty() && seen.earned.is_empty());
        stats.set_totals(&local_date(now - 86_400_000), "abcdef0123456789", day_totals(4_000, 5, 115));
        let e = earn_insights(&stats, &mut seen, now);
        use insights::RuleId::{FirstRead, Split};
        assert_eq!(e.rules(), vec![FirstRead, Split]);
        assert_eq!(seen.unseen(&e.rules()), vec![FirstRead, Split]);
        // A month on, the day has left the window: gone quietly, nothing new.
        let later = earn_insights(&stats, &mut seen, now + 40 * 86_400_000);
        assert!(later.insights.is_empty());
        assert!(seen.unseen(&later.rules()).is_empty());
    }

    #[test]
    fn only_what_was_shown_is_marked_and_the_dot_follows() {
        let now = 1_800_000_000_000u64;
        let mut stats = StatsLedger::default();
        let mut seen = SeenFile::default();
        use insights::RuleId::{FirstRead, Keys, Split};
        assert!(!insight_dot(&stats, &seen, false, now), "silence has no dot");
        stats.set_totals(&local_date(now - 86_400_000), "abcdef0123456789", day_totals(4_000, 5, 115));
        assert!(insight_dot(&stats, &seen, false, now));
        assert!(!insight_dot(&stats, &seen, true, now), "never before onboarding");
        earn_insights(&stats, &mut seen, now);
        mark_shown(&stats, &mut seen, &[FirstRead, Keys], now + 1);
        assert_eq!(seen.unseen(&[FirstRead, Split]), vec![Split], "only the shown one");
        assert!(seen.get(Keys).is_none(), "a silent rule can't be marked");
        assert!(!insight_dot(&stats, &seen, false, now + 2));
    }

    #[test]
    fn the_dot_gets_its_space_on_the_hand() {
        for off in [false, true] {
            let (plain, dotted) = (tray_image(off, false), tray_image(off, true));
            assert_eq!((plain.width(), plain.height()), (dotted.width(), dotted.height()));
            let n = plain.width();
            let alpha = |i: &tauri::image::Image, x: u32, y: u32| i.rgba()[((y * n + x) * 4 + 3) as usize];
            for (x, y) in [(n - 7, 6), (n - 4, 8), (n - 10, 4)] {
                assert_eq!(alpha(&dotted, x, y), 0, "space cleared top-right for the blue dot");
            }
            for y in 0..n {
                for x in 0..n / 2 {
                    assert_eq!(alpha(&dotted, x, y), alpha(&plain, x, y), "the rest of the hand is untouched");
                }
            }
        }
        if let Ok(out) = std::env::var("TRAY_PREVIEW") {
            for (name, off, dot) in [("plain", false, false), ("dot", false, true), ("off-dot", true, true)] {
                std::fs::write(format!("{out}/{name}.rgba"), tray_image(off, dot).rgba()).unwrap();
            }
        }
    }

    #[test]
    fn insights_are_wired_into_the_engine() {
        let src = include_str!("engine.rs");
        let live = src.split("#[cfg(test)]\nmod tests {").next().unwrap();
        // 60 s cadence (never before onboarding), mark-seen, import.
        assert!(live.contains("if !awaiting_onboarding {\n                            dump_insights(&earn_insights(&stats, &mut seen, now_ms()));"));
        assert!(live.contains("mark_shown(&stats, &mut seen, &rules, now);"));
        assert!(live.contains("attention::INSIGHT,\n                        insight_dot(&stats, &seen, awaiting_onboarding, now_ms()),"), "the tick drives the dot");
        // Saved on the cadence, flush, quit, import and mark-seen.
        assert_eq!(live.matches("insights_seen::save(&mut seen, path)").count(), 5);
        assert!(live.contains("seen = SeenFile::default();"), "Delete everything forgets it");
        assert!(live.contains(".map(insights_seen::load)\n                                        .unwrap_or_default();"), "restore reloads it");
    }

    // ---- Obvious pair (`tha nthat` -> `than that`): the offer, its edit and its books ----

    fn pair_seal(line: &str) -> (correction_engine::PairDrift, usize, char) {
        let (t, tok, boundary) = drift_seal(line);
        let toks = t.tokens();
        let left = (toks.len() >= 2).then(|| &toks[toks.len() - 2]);
        match correction_engine::detect_pair_drift(left, &tok, Lexicon::shared()) {
            correction_engine::PairVerdict::Confident(d) => (d, tok.end - tok.start, boundary),
            v => panic!("{line:?}: {v:?}"),
        }
    }

    /// The pair offer is for the Early slide on a native surface with Corrections on;
    /// every other case is counted by name and the books balance.
    #[test]
    fn a_confident_pair_is_offered_or_withheld_for_a_counted_reason() {
        use crate::pair_ledger::PairLedger;
        let now = 1_800_000_000_000;
        let (early, rl, b) = pair_seal("tha nthat ");
        let (late, rll, bl) = pair_seal("thent here ");
        let mut l = PairLedger::default();
        let v = |d: &correction_engine::PairDrift| correction_engine::PairVerdict::Confident(d.clone());
        // 1. offered
        l.note_verdict(&v(&early), now);
        assert!(pair_offer(&early, &mut l, true, Some(false), false, rl, b, now).is_some());
        l.note_offered(now);
        l.note_ignored(now);
        // 2. Corrections off: counted, not shown
        l.note_verdict(&v(&early), now);
        assert!(pair_offer(&early, &mut l, false, Some(false), false, rl, b, now).is_none());
        // 3. a web host and an unknown surface: withheld, each by its own label
        l.note_verdict(&v(&early), now);
        assert!(pair_offer(&early, &mut l, true, Some(true), false, rl, b, now).is_none());
        l.note_verdict(&v(&early), now);
        assert!(pair_offer(&early, &mut l, true, None, false, rl, b, now).is_none());
        // 4. the Late slide is never offered (see `pair_offer`), even native with the switch on
        l.note_verdict(&v(&late), now);
        assert!(pair_offer(&late, &mut l, true, Some(false), false, rll, bl, now).is_none());
        let c = l.session();
        assert_eq!((c.offered, c.gate_off, c.confident, c.confident_late), (1, 1, 5, 1));
        assert_eq!(c.withheld.get("web_host"), Some(&1));
        assert_eq!(c.withheld.get("surface_unknown"), Some(&1));
        assert_eq!(c.withheld.get("late_unverified"), Some(&1));
        assert_eq!(c.mismatch(false), None, "{c:?}");
    }

    /// A caret-blind surface where a re-split is not known to land by count (L1
    /// `ResplitSurface { withhold: true }`) gets NO space-drift offer, early or pair, and
    /// each refusal is counted under its own name so the books still balance. A surface
    /// that is not withheld (a readable one, or the proven Claude app) still offers.
    #[test]
    fn a_blind_unproven_surface_gets_no_space_drift_offer() {
        use crate::pair_ledger::PairLedger;
        // early drift
        let lex = Lexicon::shared();
        let (t, tok, b) = drift_seal("no tthink ");
        let mut ledger = DriftLedger::default();
        assert!(early_drift_hit(&t, &tok, lex, &mut ledger, true, b, Some(false), true).is_none(), "blind + unproven: withheld");
        assert!(early_drift_hit(&t, &tok, lex, &mut ledger, true, b, Some(false), false).is_some(), "not withheld: offered");
        assert!(ledger.mismatch(false).is_none(), "the withheld offer reconciles as a named rejection");
        // pair
        let now = 1_800_000_000_000;
        let (early, rl, bp) = pair_seal("tha nthat ");
        let mut l = PairLedger::default();
        l.note_verdict(&correction_engine::PairVerdict::Confident(early.clone()), now);
        assert!(pair_offer(&early, &mut l, true, Some(false), true, rl, bp, now).is_none());
        l.note_verdict(&correction_engine::PairVerdict::Confident(early.clone()), now);
        assert!(pair_offer(&early, &mut l, true, Some(false), false, rl, bp, now).is_some());
        l.note_offered(now);
        l.note_ignored(now);
        let c = l.session();
        assert_eq!(c.withheld.get("blind_surface"), Some(&1));
        assert_eq!(c.mismatch(false), None, "{c:?}");
    }

    /// The surface verdict must actually reach both joins and reset with the sidecar
    /// (source-level: a dropped event arm or an un-passed argument fails here).
    #[test]
    fn the_resplit_surface_verdict_reaches_both_joins() {
        let src = include_str!("engine.rs");
        let live = src.split("#[cfg(test)]\nmod tests {").next().unwrap();
        let flat: String = live.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(flat.contains("InputEvent::ResplitSurface { withhold } => {"), "event arm");
        assert!(flat.contains("resplit_withhold = withhold;"));
        assert!(flat.contains("c, web_host, resplit_withhold, );"), "early drift join not given the verdict");
        assert!(flat.contains("web_host, resplit_withhold, tok.end - tok.start,"), "pair join not given the verdict");
        assert!(flat.matches("resplit_withhold = false;").count() >= 5, "reset at every sidecar respawn");
    }

    /// Accept puts `than that ` where `tha nthat ` was; Esc puts it back. The edit
    /// starts at the space, so the first word's own letters are never touched, and it
    /// is the early-drift edit exactly (the helper's length check is unchanged).
    #[test]
    fn the_pair_edit_re_splits_and_reverts_and_is_the_early_drift_edit() {
        let (d, rl, b) = pair_seal("tha nthat ");
        let edit = SpanEdit::early_pair(&d, rl, b);
        assert_eq!((edit.delete_count, edit.replacement.as_str()), (7, "n that "));
        let after = apply_inject("tha nthat ", edit.delete_count, &edit.replacement);
        assert_eq!(after, "than that ");
        assert_eq!(apply_inject(&after, edit.undo_delete, &edit.undo_replacement), "tha nthat ");
        // len_change the accept check uses: the second word loses one letter
        let len_change = edit.replacement.chars().count() as isize - edit.delete_count as isize - 1;
        assert_eq!(len_change, d.right_fixed.chars().count() as isize - d.right.chars().count() as isize);
        // the very edit early drift builds for the same shape
        let early = correction_engine::EarlyDrift {
            left: d.left.clone(),
            right: d.right.clone(),
            moved: d.moved,
            left_fixed: d.left_fixed.clone(),
            right_fixed: d.right_fixed.clone(),
            left_fixed_freq: 0,
            left_freq: 0,
            right_fixed_freq: 0,
        };
        assert_eq!(SpanEdit::early_drift(&early, rl, b), edit);
        // its pending suggestion carries the pair mark, and only this constructor does
        let ps = pair_pending(&d, edit, b, rl, 9, 0);
        assert!(ps.pair && ps.span_edit.is_some());
        assert_eq!((ps.typed.as_str(), ps.target.as_str()), ("tha nthat", "than that"));
    }

    /// Source lock: the pair lane is its own path and its own books.
    #[test]
    fn the_pair_lane_is_a_separate_path_with_its_own_books() {
        let src = include_str!("engine.rs");
        let live = src.split("#[cfg(test)]\nmod tests {").next().unwrap();
        let early = live.find("let drift_hit = early_drift_hit(").unwrap();
        let verdict = live.find("let pair_verdict = if drift_hit.is_none() {").expect("pair verdict");
        let lever2 = live.find("// Lever 2 \u{2014} LEARNED lane first.").unwrap();
        assert!(early < verdict && verdict < lever2, "after early drift, before every lane");
        // its own books: nothing between the verdict and the lanes touches the early ledger
        let path = &live[verdict..lever2];
        for banned in ["bubbles.drift", "early_drift_hit(", "DriftLedger"] {
            assert!(!path.contains(banned), "the pair path must not touch {banned}");
        }
        assert!(path.contains("bubbles.pair.note_verdict("));
        // the raw chain: early drift, then the pair (or its hold), then every single-word lane
        let a = live.find("} else if let Some((d, _)) = &pair_hit {").expect("pair arm");
        let h = live.find("} else if pair_holds {").expect("hold arm");
        let cap = live.find("capital_only_lane(&inner, lexicon, &mut funnel)").unwrap();
        let learned = live.find("shadow_suggestion(&inner, &word_patterns, lexicon, &motor_map)").unwrap();
        assert!(early < a && a < h && h < cap && cap < learned, "lane order");
        // a re-split is never host-redundant, and a held word is not offered the worker's two-edit fix
        assert!(live.contains("let competitor_deferred = drift_hit.is_none()\n"));
        assert!(live.contains("&& pair_hit.is_none()"));
        assert!(live.contains("suggestion.is_none() && drift_hit.is_none() && !pair_holds"));
        // outcomes: offered / taken / ignored / undone go to the pair books for a pair
        for call in [
            "bubbles.pair.note_offered(now_ms());",
            "bubbles.pair.note_taken(now_ms());",
            "bubbles.pair.note_undone(now_ms());",
            "self.pair.note_ignored(now);",
        ] {
            assert!(live.contains(call), "unrouted: {call}");
        }
        // a pair never feeds the one-word pattern store (a pair key would pollute Impact)
        assert!(live.contains("if ps.pair {\n        bubbles.pair.note_offered(now_ms());\n    } else if ps.span_edit.is_some() {"));
        assert!(live.contains("if is_pair {\n                                        bubbles.pair.note_taken(now_ms());\n                                    } else if is_drift {"));
        // `pair: true` is set in exactly one place
        assert_eq!(live.matches("pair: true,").count(), 1);
        // counts persist and reconcile with the funnel's cadence
        assert!(live.matches("bubbles.pair.dump(").count() == 2 && live.matches("bubbles.pair.save()").count() >= 3);
    }

    // ---- Long-word two-drift offer: the late answer and where it joins the engine ----

    fn late_pair() -> (LateSeal, LateNow) {
        let at = Instant::now();
        (
            LateSeal {
                seq: 7,
                typed: "aplictaion".into(),
                keys: 41,
                last_input: at,
                line_len: 11,
                caret: 11,
                word_start: 0,
                boundary: ' ',
                word_len: 10,
                word_end: 10,
                lead: String::new(),
                trail: String::new(),
                outer_trail_len: 0,
            },
            LateNow { keys: 41, last_input: at, line_len: 11, caret: 11, last_word_start: Some(0) },
        )
    }

    /// The answer is shown only while nothing at all has happened since the seal.
    #[test]
    fn a_late_answer_is_shown_only_if_nothing_happened_since_the_seal() {
        let (ls, now) = late_pair();
        assert!(late_seal_holds(&ls, &now), "untouched: shown");
        let mut n = now;
        n.keys += 1;
        assert!(!late_seal_holds(&ls, &n), "a key arrived");
        let mut n = now;
        n.last_input = now.last_input + std::time::Duration::from_millis(1);
        assert!(!late_seal_holds(&ls, &n), "a key arrived (time)");
        let mut n = now;
        n.line_len = 0;
        assert!(!late_seal_holds(&ls, &n), "the line was cleared (click, app switch, focus)");
        let mut n = now;
        n.caret = 3;
        assert!(!late_seal_holds(&ls, &n), "the caret moved");
        let mut n = now;
        n.last_word_start = Some(11);
        assert!(!late_seal_holds(&ls, &n), "a newer word sealed");
        let mut n = now;
        n.last_word_start = None;
        assert!(!late_seal_holds(&ls, &n), "no word left on the line");
    }

    /// Source lock: the offer joins the existing bubble path, never its own.
    #[test]
    fn the_two_drift_offer_uses_the_ordinary_bubble_and_gates_and_never_blocks() {
        let src = include_str!("engine.rs");
        let live = src.split("#[cfg(test)]\nmod tests {").next().unwrap();
        // The pool walk is the worker's: the engine never calls it.
        assert!(!live.contains("unique_two_edit_target("), "the pool walk must stay off the engine loop");
        // One place shows a bubble, called from the seal and from the late answer.
        assert_eq!(live.matches("EVT_CORRECTION_SUGGESTED,").count(), 1, "one emit of the bubble");
        assert_eq!(live.matches("show_suggestion(\n").count(), 2, "the seal and the late answer");
        // The late answer passes the same gates every fix does.
        let a = live.find("Some(ans) = fire_rx.recv() => {").expect("the answer arm");
        let b = live[a..].find("_ = watchdog.tick() => {").unwrap() + a;
        let arm = &live[a..b];
        for needed in [
            "late_seal_holds(",
            "ls.typed != ans.typed",
            "dead_zone_suppress_enabled()",
            "weld_suppress_enabled()",
            "is_host_redundant(",
            "localize_spelling(",
            "match_source_case(",
            "recase_target(",
            "pending_suggestion.is_some()",
            "allow_list.correction_enabled",
        ] {
            assert!(arm.contains(needed), "the late answer must run {needed}");
        }
        // Offer only: it injects nothing and applies nothing.
        for banned in ["InjectChecked", "OutboundCommand", "inject_checked", "accept"] {
            assert!(!arm.contains(banned), "the late answer must not {banned}");
        }
        // The seal queues it only when nothing else found a fix, after every lane.
        let submit = live.find("two_drift.submit(seq, &inner)").expect("the submit");
        let guard = live[..submit].rfind("if allow_list.correction_enabled && suggestion.is_none() && drift_hit.is_none()").expect("the guard");
        assert!(submit - guard < 400);
        for lane in ["lane=space_drift_early", "lane=capital_only", "lane=learned", "lane=bold"] {
            assert!(live.find(lane).unwrap() < submit, "{lane} is tried before the two-drift offer");
        }
    }

    #[test]
    fn word_totals_and_imports_are_wired_into_the_engine() {
        let src = include_str!("engine.rs");
        let live = src.split("#[cfg(test)]\nmod tests {").next().unwrap();
        // watchdog, flush, quit, import.
        assert_eq!(live.matches("note_totals(&tally, &mut stats, &mut stats_device);").count(), 4);
        let watchdog = live.find("// Word totals too, before `tick_progress` can roll the day.").unwrap();
        assert!(live[watchdog..].find("tick_progress(").is_some());
        assert!(live.contains("backfill_totals(&mut stats, &dir);"));
        assert!(live.contains("crate::stats_import::run("));
    }

    #[test]
    fn the_stats_ledger_is_wired_everywhere_the_map_is() {
        // Source-level lock: the live loop is not unit-drivable. The map's tap must be
        // armed at every place a map is created, the ledger drained before each
        // reconciliation, saved on the cadence / flush / quit, and reset with the run
        // and with Delete everything.
        let src = include_str!("engine.rs");
        let live = src.split("#[cfg(test)]\nmod tests {").next().unwrap();
        // initial load, restore, delete-everything: three arming sites.
        assert_eq!(live.matches("motor_map.enable_tap();").count(), 3, "tap armed at every map creation");
        // watchdog tick, 60 s dump path is fed by the tick, F chord, R chord, Flush, quit.
        assert!(live.matches("drain_stats(&mut motor_map, &mut stats, &mut stats_device);").count() >= 5);
        // Both dumps reconcile against the funnel.
        assert_eq!(live.matches("stats.dump(funnel.motor_kept, funnel.motor_slip);").count(), 2);
        // The ledger's run counts reset exactly where the funnel's do.
        assert!(live.matches("funnel.reset(now_ms());\n                                    stats.reset_counts();").count() >= 1);
        assert!(live.contains("stats = StatsLedger::default();"), "Delete everything clears the ledger in memory");
        // Saved on the cadence, on Flush and on quit.
        assert!(live.matches("stats_ledger::save(&mut stats, path)").count() >= 3);
    }

    #[test]
    fn early_drift_outcomes_are_wired_at_every_join_and_skip_the_pattern_store() {
        // Source-level join lock (like `consent_lock.rs`): the live loop is not
        // unit-drivable, so assert each outcome site is wired to the drift ledger and
        // that the one-word pattern store is only reached on the `else` of that
        // branch — an unwired join, or a pair key leaking into Impact, fails here.
        let src = include_str!("engine.rs");
        let live = src.split("#[cfg(test)]\nmod tests {").next().unwrap();
        for call in [
            "bubbles.drift.note_offered()",  // shown
            "bubbles.drift.note_taken()",    // accepted
            "bubbles.drift.note_undone()",   // Esc revert
            "end_unaccepted_bubble(",        // ended unaccepted (timeout/keystroke/backspace)
        ] {
            assert!(live.contains(call), "unwired join: {call} missing from the live engine");
        }
        // Native-only: the surface verdict is received from L1 and passed into the
        // drift join (a dropped `WebHost` arm or an un-passed argument fails here).
        assert!(
            live.contains("InputEvent::WebHost { web } => {")
                && live.contains("if web_host != Some(web) {\n                                web_host = Some(web);"),
            "L1 web-host signal not consumed"
        );
        assert!(live.contains("                                                            web_host,\n                                                            resplit_withhold,\n                                                        );"), "drift join not given the surface verdict");
        // Precedence: the drift check runs BEFORE both lanes, and a hit wins the
        // `raw` chain ahead of the learned lane.
        let hit_at = live.find("let drift_hit = early_drift_hit(").expect("drift check present");
        let raw_at = live
            .find("let raw: Option<(String, String)> = if let Some((d, _)) = &drift_hit {")
            .expect("drift wins the raw chain first");
        let learned_at = live.find("shadow_suggestion(&inner, &word_patterns").expect("learned lane present");
        assert!(hit_at < raw_at && raw_at < learned_at, "drift must be checked and win BEFORE the lanes");
        // No pattern-store write for the pair on the shown/accepted/undone paths.
        for (guard, store_call) in [
            ("if ps.span_edit.is_some() {\n        bubbles.drift.note_offered();\n    } else {", "OutcomeEvent::Shown"),
            ("if is_drift {\n                                        bubbles.drift.note_taken();\n                                    } else {", "OutcomeEvent::Accepted"),
            ("if lc.span_edit.is_some() {\n                                        bubbles.drift.note_undone();\n                                    } else {", "OutcomeEvent::Undone"),
        ] {
            let at = live.find(guard).unwrap_or_else(|| panic!("guard for {store_call} missing"));
            assert!(live[at..at + 600].contains(store_call), "{store_call} must sit on the else branch");
        }
    }

    #[test]
    fn keep_stops_the_live_bubble_lane_and_remove_restores_it() {
        // `shadow_suggestion` is the learned lane the live bubble fires from.
        let _g = crate::teach::test_lock();
        let lex = Lexicon::shared();
        lex.clear_learned();
        let mm = MotorMap::new();
        let mut store = WordPatternStore::new();
        for _ in 0..13 {
            store.observe_correction(Outcome::CorrectedToOther, "wprd", "word", 1_000);
        }
        assert!(shadow_suggestion("wprd", &store, lex, &mm).is_some(), "precondition: the lane would fire");

        let mut p = correction_engine::LexiconProposer::new();
        crate::teach::keep_word(&mut p, None, "wprd", 5);
        assert!(shadow_suggestion("wprd", &store, lex, &mm).is_none(), "Keep: Jordan stops offering the wrong fix");

        crate::teach::remove_word(&mut p, None, "wprd");
        assert!(shadow_suggestion("wprd", &store, lex, &mm).is_some(), "Remove lifts it");
        lex.clear_learned();
    }

    #[test]
    fn diary_links_a_self_match_back_to_its_ignored_row() {
        let dir = std::env::temp_dir().join(format!(
            "tcd-ledger-diary-{:?}",
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(crate::resolution_diary::DIARY_FLAG), b"").unwrap();
        let mut b = BubbleLedger::with_diary(ResolutionDiary::open(Some(dir.clone()), 1_000));
        b.end_unaccepted(10, "teh", "the", 1_000);
        assert!(b.note_correction(10, "teh", "the", 2_000));
        let sup = b.last_matched_diary_id.take();
        assert!(
            sup.is_some(),
            "the ignored row's id must travel with the ended bubble"
        );
        b.diary
            .record(DiaryOutcome::Retyped, "teh", "the", sup.clone(), 2_000);
        let (rows, _) = crate::resolution_diary::parse_lines(
            &std::fs::read_to_string(dir.join(crate::resolution_diary::DIARY_FILE)).unwrap(),
        );
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].outcome, DiaryOutcome::Ignored);
        assert_eq!(rows[1].supersedes.as_deref(), Some(rows[0].id.as_str()));
        // With the diary off, the ledger behaves exactly as before.
        let mut off = BubbleLedger::default();
        off.end_unaccepted(10, "teh", "the", 1_000);
        assert!(off.note_correction(10, "teh", "the", 2_000));
        assert!(off.last_matched_diary_id.take().is_none());
    }

    #[test]
    fn self_match_breaks_on_wrong_slot() {
        let mut b = BubbleLedger::default();
        b.note_ended(10, "teh", "the", 1_000);
        assert!(!b.note_correction(40, "teh", "the", 5_000), "different slot must not count");
    }

    #[test]
    fn self_match_breaks_on_wrong_word() {
        let mut b = BubbleLedger::default();
        b.note_ended(10, "teh", "the", 1_000);
        assert!(!b.note_correction(10, "teh", "then", 5_000), "fixed to a different word must not count");
        let mut b2 = BubbleLedger::default();
        b2.note_ended(10, "teh", "the", 1_000);
        assert!(!b2.note_correction(10, "tej", "the", 5_000), "different typed word must not count");
    }

    #[test]
    fn self_match_breaks_outside_window() {
        let mut b = BubbleLedger::default();
        b.note_ended(10, "teh", "the", 1_000);
        assert!(
            !b.note_correction(10, "teh", "the", 1_000 + SELF_MATCH_WINDOW_MS + 1),
            "retype after the window must not count"
        );
    }

    #[test]
    fn self_match_inside_window_edge_counts() {
        let mut b = BubbleLedger::default();
        b.note_ended(10, "teh", "the", 1_000);
        assert!(b.note_correction(10, "teh", "the", 1_000 + SELF_MATCH_WINDOW_MS));
    }

    #[test]
    fn self_match_never_double_counts() {
        let mut b = BubbleLedger::default();
        b.note_ended(10, "teh", "the", 1_000);
        assert!(b.note_correction(10, "teh", "the", 2_000));
        assert!(!b.note_correction(10, "teh", "the", 3_000), "one bubble matches once");
    }

    #[test]
    fn pre_counter_rows_read_untracked_not_zero() {
        let old = r#"{"version":1,"days":[{"date":"2026-06-20","words":480,"slips":19,"coord":2,"precis":17}]}"#;
        let s: ProgressSnapshots = serde_json::from_str(old).unwrap();
        assert_eq!(s.days[0].bubbles_shown, None);
        assert_eq!(s.days[0].accepted, None);
        assert_eq!(s.days[0].self_matched, None);
        // And a running-but-zero day serialises as 0, distinguishable from absent.
        let t = DailyTally::new((2026, 6, 3));
        let e = serde_json::to_string(&t.to_entry()).unwrap();
        assert!(e.contains("\"bubbles_shown\":0"), "{e}");
        let legacy = serde_json::to_string(&s.days[0]).unwrap();
        assert!(!legacy.contains("bubbles_shown"), "{legacy}");
    }

    #[test]
    fn bubble_counters_resume_after_restart() {
        let scratch = ScratchDir::new("bubble_resume");
        let path = scratch.file();
        let now = epoch_ms_from_ymd(2026, 6, 3) + 5_000;
        let mut t = DailyTally::new(local_ymd_from_epoch_ms(now));
        t.add_bubble_shown();
        t.add_bubble_shown();
        t.add_accepted();
        t.add_self_matched();
        write_progress(&path, &t).unwrap();
        let r = load_daily_tally(Some(&path), now);
        assert_eq!((r.bubbles_shown, r.accepted, r.self_matched), (2, 1, 1));
    }


    #[test]
    fn bubble_debug_line_carries_exact_pair_and_meta() {
        let l = bubble_debug_line(1234, "Is", "Us", "lane=learned tier=real_word_source evidence=12.0 bar=11.6/12.0 raw_target=us");
        assert_eq!(
            l,
            "1234 bubble  Is -> Us  lane=learned tier=real_word_source evidence=12.0 bar=11.6/12.0 raw_target=us\n"
        );
    }



    // ---- Per-pattern outcome loop (data-only) -----------------------------

    fn outcome_fixture() -> (WordPatternStore, Funnel) {
        let mut st = WordPatternStore::new();
        st.start_outcome_tracking(1_000);
        (st, Funnel::default())
    }

    #[test]
    fn outcome_loop_accept_goes_zero_to_one_and_reconciles() {
        let (mut st, mut f) = outcome_fixture();
        record_pattern_outcome(&mut st, &mut f, OutcomeEvent::Shown, "Teh", "The", 2_000);
        match st.outcome_reading("teh", "the") {
            correction_engine::OutcomeReading::Tracked(o) => assert_eq!(o.accepted, 0.0),
            other => panic!("{other:?}"),
        }
        record_pattern_outcome(&mut st, &mut f, OutcomeEvent::Accepted, "teh", "the", 3_000);
        match st.outcome_reading("teh", "the") {
            correction_engine::OutcomeReading::Tracked(o) => {
                assert!(
                    (o.shown - 1.0).abs() < 1e-3 && (o.accepted - 1.0).abs() < 1e-3,
                    "accepted must go 0 -> 1: {o:?}"
                )
            }
            other => panic!("{other:?}"),
        }
        assert!(outcome_mismatch(&f.o_events, &f.o_recorded).is_none());
        assert!(!outcome_integrity_check(&f, &mut st, 4_000), "healthy run must not flag");
    }

    #[test]
    fn outcome_never_reads_a_false_zero_when_a_call_stops_landing() {
        // Invariant that must hold for healthy AND broken recording: a pattern is
        // either Tracked with accepted == the independent event count, or
        // Untracked. It may NEVER read Tracked with a count that disagrees.
        let (mut st, mut f) = outcome_fixture();
        record_pattern_outcome(&mut st, &mut f, OutcomeEvent::Shown, "teh", "the", 2_000);
        record_pattern_outcome(&mut st, &mut f, OutcomeEvent::Accepted, "teh", "the", 3_000);
        outcome_integrity_check(&f, &mut st, 4_000);
        match st.outcome_reading("teh", "the") {
            correction_engine::OutcomeReading::Untracked => {}
            correction_engine::OutcomeReading::Tracked(o) => {
                assert_eq!(o.accepted as u64, f.o_events.accepted, "false zero!")
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn outcome_dropped_record_call_is_flagged_and_reads_untracked() {
        // Simulates exactly what a removed `note_accept` call looks like at the
        // site: the independent event is counted, the store write never happens.
        let (mut st, mut f) = outcome_fixture();
        record_pattern_outcome(&mut st, &mut f, OutcomeEvent::Shown, "teh", "the", 2_000);
        f.o_events.bump(OutcomeEvent::Accepted); // event happened...
        // ...but no store.record_outcome(Accepted) ran.
        assert!(outcome_mismatch(&f.o_events, &f.o_recorded).is_some());
        assert!(outcome_integrity_check(&f, &mut st, 4_000), "must flag");
        assert_eq!(
            st.outcome_reading("teh", "the"),
            correction_engine::OutcomeReading::Untracked,
            "broken recording must read untracked, not a false 0"
        );
    }

    #[test]
    fn outcome_pair_guard_matches_store_guard() {
        assert!(!outcome_pair_recordable("Is", "is"), "case-only is not a pair");
        assert!(!outcome_pair_recordable("", "is"));
        assert!(outcome_pair_recordable("teh", "the"));
    }

    #[test]
    fn pending_survives_the_seal_of_a_trailing_quoted_word() {
        // QA-17 5b regression: the end-of-arm retention gate must keep a bubble
        // whose word carries a trailing `"` (caret rests 2 past word_end), not
        // just a bare word (rests 1 past). Anchored OFF for all of these.
        let anchored = false;
        // Plain word: caret one past the word → survives.
        assert!(pending_survives(true, 11, 10, 0, anchored));
        // Trailing double-quote: caret two past (word + `"` + boundary) → survives
        // (this is the exact case that regressed to "no bubble at all").
        assert!(pending_survives(true, 12, 10, 1, anchored));
        // Caret typed genuinely PAST the rest position → dropped (a plain word,
        // caret 2 past with no trailing punct, is a real move-on).
        assert!(!pending_survives(true, 12, 10, 0, anchored));
        // Not a clean forward keystroke (nav/edit) → dropped regardless.
        assert!(!pending_survives(false, 11, 10, 0, anchored));
        // Caret at or before the word → dropped.
        assert!(!pending_survives(true, 10, 10, 0, anchored));
        // Anchored ON keeps it up to the full cap, well past the rest position.
        assert!(pending_survives(true, 15, 10, 0, true));
    }

    #[test]
    fn quoted_word_rest_position_is_immediate() {
        // Regression for the real 5b bug: a trailing quote makes the caret rest
        // at outer_trail_len + 1 (= 2), which MUST read as immediate — not as an
        // "anchored" accept that the disabled path silently declines.
        let ps = pending_for("beleive", "\"", "believe", ' ');
        let rest_after_len = ps.outer_trail_len + 1;
        assert_eq!(rest_after_len, 2, "word + trailing quote rests two past word_end");
        // Plain word still rests at 1.
        let plain = pending_for("teh", "", "the", ' ');
        assert_eq!(plain.outer_trail_len + 1, 1);
    }

    // ---- QA-15 space-drop detector (Step 1, observe-only) ----------------

    #[test]
    fn space_reconciler_clean_stream_never_flags() {
        // Every observed space keyDown is followed by its accepted Key — no drop.
        let mut f = Funnel::new(0);
        for n in 1..=10u64 {
            assert_eq!(f.note_space_observed(n), None, "clean space {n} must not flag");
            f.note_space_accepted();
        }
        assert_eq!(f.space_drops_suspected, 0);
    }

    #[test]
    fn space_reconciler_flags_a_dropped_space_one_press_late() {
        // keyDowns 1..4 observed; the text key for space 3 is LOST (no accept).
        // The drop is provable only at the next keyDown, when the in-flight
        // tolerance no longer hides it.
        let mut f = Funnel::new(0);
        assert_eq!(f.note_space_observed(1), None);
        f.note_space_accepted();
        assert_eq!(f.note_space_observed(2), None);
        f.note_space_accepted();
        assert_eq!(f.note_space_observed(3), None); // space 3 keyDown; its char is dropped
        assert_eq!(f.note_space_observed(4), Some(1)); // now space 3's loss is evident
        f.note_space_accepted(); // space 4's char arrives
        assert_eq!(f.space_drops_suspected, 1);
    }

    #[test]
    fn space_reconciler_counts_two_separate_drops_and_not_in_flight() {
        // A single in-flight space (keyDown seen, keyUp pending) must never flag;
        // two genuinely dropped spaces must count as two.
        let mut f = Funnel::new(0);
        f.note_space_observed(1);
        f.note_space_accepted();
        f.note_space_observed(2);
        f.note_space_accepted();
        f.note_space_observed(3); // dropped (no accept)
        assert_eq!(f.note_space_observed(4), Some(1)); // drop #1 surfaces
        f.note_space_accepted();
        f.note_space_observed(5); // dropped (no accept)
        assert_eq!(f.note_space_observed(6), Some(2)); // drop #2 surfaces
        f.note_space_accepted();
        assert_eq!(f.space_drops_suspected, 2);
        // A trailing in-flight space (observed but not yet accepted) does not flag.
        assert_eq!(f.note_space_observed(7), None);
    }

    #[test]
    fn space_reconciler_tolerates_a_lost_observed_marker() {
        // If a SpaceObserved marker itself is lost, an accept can momentarily lead
        // observed; saturating arithmetic must not panic or under/over-flag, and
        // the next (cumulative) total re-syncs.
        let mut f = Funnel::new(0);
        f.note_space_accepted(); // accepted before any observed (marker lost)
        assert_eq!(f.note_space_observed(1), None); // re-sync, no false flag
        assert_eq!(f.space_drops_suspected, 0);
    }

    // ---- Watch Dog: competitor-sense state machine -----------------------

    #[test]
    fn competitor_sense_defers_after_threshold_and_rearms() {
        let mut s = CompetitorSense::default();
        // Armed (firing) until the threshold is cleared.
        assert!(!s.is_deferring(1_000));
        s.note_footprint(1_000);
        assert!(!s.is_deferring(1_000), "one footprint is below N=2");
        s.note_footprint(2_000);
        assert!(s.is_deferring(2_000), "two footprints -> defer common lane");

        // Stays deferring while footprints are recent.
        assert!(s.is_deferring(2_000 + COMPETITOR_REARM_IDLE_MS - 1));
        // The instant the idle window passes, deferral lapses (fire again).
        assert!(!s.is_deferring(2_000 + COMPETITOR_REARM_IDLE_MS));

        // Watchdog decay zeroes stale evidence, so re-arm needs N fresh
        // footprints again (not just one riding on a stale count).
        s.decay(2_000 + COMPETITOR_REARM_IDLE_MS);
        s.note_footprint(100_000);
        assert!(
            !s.is_deferring(100_000),
            "single fresh footprint must not re-defer"
        );
        s.note_footprint(101_000);
        assert!(s.is_deferring(101_000));

        // Focus/app change hard-resets immediately.
        s.reset();
        assert!(!s.is_deferring(101_000));
    }

    // ---- M3 bubble: casing preservation + contraction filter -------------

    #[test]
    fn match_source_case_preserves_user_casing() {
        assert_eq!(match_source_case("teh", "the"), "the");
        assert_eq!(match_source_case("Teh", "the"), "The");
        assert_eq!(match_source_case("WAHT", "what"), "WHAT");
        // Single leading capital, not all-caps.
        assert_eq!(match_source_case("Recieve", "receive"), "Receive");
        // A one-letter capital isn't "all caps" — leading-cap branch.
        assert_eq!(match_source_case("I", "i"), "I");
    }

    // ---- Capital-only words (proper_forms) --------------------------------

    #[test]
    fn capital_lane_offers_only_all_lowercase_and_reconciles() {
        let lex = Lexicon::load();
        let mut f = Funnel::new(0);
        assert_eq!(capital_only_lane("chinese", &lex, &mut f), Some("Chinese"));
        assert_eq!(capital_only_lane("Chinese", &lex, &mut f), None, "already right");
        assert_eq!(capital_only_lane("CHINESE", &lex, &mut f), None, "shouting");
        assert_eq!(capital_only_lane("china", &lex, &mut f), None, "dual-use, not listed");
        assert_eq!(capital_only_lane("the", &lex, &mut f), None, "not a table word: uncounted");
        assert_eq!((f.case_matched, f.case_proposed, f.case_kept, f.case_cased), (3, 1, 0, 2));
        // The user Kept it lowercase: never offered again, and counted.
        lex.learn("chinese");
        assert_eq!(capital_only_lane("chinese", &lex, &mut f), None);
        assert_eq!((f.case_matched, f.case_kept), (4, 1));
        assert_eq!(f.case_matched, f.case_proposed + f.case_kept + f.case_cased);
    }

    #[test]
    fn a_capital_only_fix_is_not_a_slip_and_never_a_pattern() {
        // Case-only: no slip class, no pattern/outcome record, so Progress
        // accuracy, the motor map and Impact never see it.
        assert!(correction_engine::classify_slip("chinese", "Chinese").is_none());
        assert!(!outcome_pair_recordable("chinese", "Chinese"));
        // The bubble marks the letter whose case changes.
        assert_eq!(highlight_indices("chinese", "Chinese"), vec![0]);
        assert_eq!(highlight_indices("teh", "the"), vec![1, 2]);
    }

    #[test]
    fn a_misspelt_capital_only_word_is_fixed_to_its_capital_form() {
        assert_eq!(correction_engine::recase_target(&match_source_case("britsh", "british")), "British");
        assert_eq!(correction_engine::recase_target(&match_source_case("BRITSH", "british")), "BRITISH");
    }

    /// Fail loud: every way a Shift accept can be refused tells the bubble
    /// "refused", never just "dismissed" (which reads as the user ignoring it).
    #[test]
    fn a_refused_accept_is_announced_not_dismissed() {
        let src = include_str!("engine.rs");
        let from = src.find("InputEvent::InjectResult {").expect("InjectResult arm");
        let to = src.find("InputEvent::Backspace { .. } =>").expect("Backspace arm");
        assert!(from < to, "the accept-handling arms moved: update this lock");
        let accept = &src[from..to];
        // Every refusal path inside the accept handling announces itself.
        for label in ["\"permission\"", "\"position\"", "\"send\"", "reason.as_deref().unwrap_or(\"aborted\")"] {
            assert!(accept.contains(&format!("emit_accept_refused(&app_handle, {label})")), "{label}");
        }
        // The helper-timeout path lives in the watchdog tick.
        assert!(src.contains("emit_accept_refused(&app_handle, \"no_result\")"));
        // The only plain dismissal left in the accept path is the user typing on.
        let res_from = src.find("InjectRequest::Accept(ps) =>").expect("accept result arm");
        let res_to = src.find("InjectRequest::Revert(lc) =>").expect("revert result arm");
        assert!(res_from < res_to);
        let tap_from = src.find("InputEvent::ShiftTap { .. } =>").expect("ShiftTap arm");
        assert!(tap_from < to);
        for region in [&src[res_from..res_to], &src[tap_from..to]] {
            assert!(!region.contains("emit(EVT_CORRECTION_DISMISSED") || region.contains("typed_during_check"));
        }
        assert_eq!(src[res_from..res_to].matches("emit(EVT_CORRECTION_DISMISSED").count(), 1);
        assert_eq!(src[tap_from..to].matches("emit(EVT_CORRECTION_DISMISSED").count(), 0);
    }

    /// Source-level lock: the lane runs after the space-drift check and before
    /// the learned and bold lanes (so a lowercase table word is never handed to
    /// them), and the pattern store is not fed case-only pairs.
    #[test]
    fn capital_lane_sits_between_drift_and_the_word_lanes() {
        let src = include_str!("engine.rs");
        let drift = src.find("let drift_hit = early_drift_hit(").unwrap();
        let cap = src.find("capital_only_lane(&inner, lexicon, &mut funnel)").unwrap();
        let learned = src.find("shadow_suggestion(&inner, &word_patterns, lexicon, &motor_map)").unwrap();
        assert!(drift < cap && cap < learned, "lane order");
    }

    #[test]
    fn apostrophe_filter_suppresses_contractions_not_motor_garbles() {
        // Pure apostrophe insertion (Auto-Correct's job) — suppressed.
        assert!(is_apostrophe_fix("todays", "today's"));
        assert!(is_apostrophe_fix("dont", "don't"));
        // Possessive completion after a typed apostrophe — suppressed.
        assert!(is_apostrophe_fix("key'", "key's"));
        assert!(is_apostrophe_fix("One'", "one's"));
        // Genuine MOTOR garble in an apostrophe word — NOT suppressed.
        assert!(!is_apostrophe_fix("doens't", "doesn't"));
        // No apostrophe in the target — never the filter's business.
        assert!(!is_apostrophe_fix("teh", "the"));
        assert!(!is_apostrophe_fix("haev", "have"));
    }

    // ---- Component 5c snapshot date helpers ------------------------------

    const DAY_MS: u64 = 86_400_000;

    #[test]
    fn ymd_from_epoch_known_dates() {
        assert_eq!(ymd_from_epoch_ms(0), (1970, 1, 1));
        // 2026-05-30 (today, per the build context) — midnight UTC.
        let ms = epoch_ms_from_ymd(2026, 5, 30);
        assert_eq!(ymd_from_epoch_ms(ms), (2026, 5, 30));
        // A leap day round-trips.
        assert_eq!(
            ymd_from_epoch_ms(epoch_ms_from_ymd(2024, 2, 29)),
            (2024, 2, 29)
        );
    }

    #[test]
    fn snapshot_date_round_trips_through_filename() {
        for &(y, m, d) in &[(1970, 1, 1), (2026, 5, 30), (2024, 2, 29), (1999, 12, 31)] {
            let ms = epoch_ms_from_ymd(y, m, d);
            let name = format!("{}.json", snapshot_date(ms));
            assert_eq!(parse_snapshot_date(&name), Some((y, m, d)));
        }
    }

    #[test]
    fn ymd_ignores_intraday_time() {
        // Any time within a day maps to that day's date.
        let base = epoch_ms_from_ymd(2026, 5, 30);
        assert_eq!(ymd_from_epoch_ms(base + DAY_MS - 1), (2026, 5, 30));
        assert_eq!(ymd_from_epoch_ms(base + DAY_MS), (2026, 5, 31));
    }

    #[test]
    fn parse_snapshot_date_rejects_non_snapshots() {
        assert_eq!(parse_snapshot_date("motor_map.json"), None);
        assert_eq!(parse_snapshot_date("2026-13-01.json"), None); // bad month
        assert_eq!(parse_snapshot_date("2026-05-30.txt"), None); // wrong ext
        assert_eq!(parse_snapshot_date("2026-05-30-extra.json"), None); // extra part
        assert_eq!(parse_snapshot_date("not-a-date.json"), None);
    }

    // ---- Each of the four nav keys ---------------------------------------

    #[test]
    fn left_moves_caret_back_one() {
        // Both forms macOS may emit (C0 cursor control and AppKit PU).
        assert_eq!(nav_action(KEY_C0_LEFT, 5, 10, false), Some(4));
        assert_eq!(nav_action(KEY_NS_LEFT, 5, 10, false), Some(4));
    }

    #[test]
    fn left_at_start_saturates_at_zero() {
        assert_eq!(nav_action(KEY_C0_LEFT, 0, 10, false), Some(0));
    }

    #[test]
    fn right_moves_caret_forward_one() {
        assert_eq!(nav_action(KEY_C0_RIGHT, 5, 10, false), Some(6));
        assert_eq!(nav_action(KEY_NS_RIGHT, 5, 10, false), Some(6));
    }

    #[test]
    fn right_at_end_clamps_at_line_len() {
        assert_eq!(nav_action(KEY_C0_RIGHT, 10, 10, false), Some(10));
    }

    #[test]
    fn home_moves_caret_to_zero() {
        // External-keyboard Home key (NSHomeFunctionKey).
        assert_eq!(nav_action(KEY_NS_HOME, 7, 10, false), Some(0));
        assert_eq!(nav_action(KEY_NS_HOME, 0, 10, false), Some(0));
    }

    #[test]
    fn end_moves_caret_to_line_len() {
        // External-keyboard End key (NSEndFunctionKey).
        assert_eq!(nav_action(KEY_NS_END, 3, 10, false), Some(10));
        assert_eq!(nav_action(KEY_NS_END, 10, 10, false), Some(10));
        assert_eq!(nav_action(KEY_NS_END, 0, 0, false), Some(0));
    }

    #[test]
    fn cmd_left_is_home_on_macos() {
        // The actual MacBook gesture: Cmd+Left = Home. Diagnosed from
        // the live "key in:" log — every Home press arrives as the Left
        // arrow codepoint with the Command modifier set.
        assert_eq!(nav_action(KEY_C0_LEFT, 7, 10, true), Some(0));
        assert_eq!(nav_action(KEY_NS_LEFT, 7, 10, true), Some(0));
    }

    #[test]
    fn cmd_right_is_end_on_macos() {
        assert_eq!(nav_action(KEY_C0_RIGHT, 3, 10, true), Some(10));
        assert_eq!(nav_action(KEY_NS_RIGHT, 3, 10, true), Some(10));
    }

    // ---- Cross-key regression guards --------------------------------------

    #[test]
    fn plain_arrows_never_jump_to_zero_unless_already_there() {
        // Regression: previously the Fn-modifier fallback routed Left to
        // Home. Plain Left from any non-zero caret must decrement by
        // exactly 1, regardless of any other state.
        for caret in 1..20 {
            assert_eq!(nav_action(KEY_C0_LEFT, caret, 30, false), Some(caret - 1));
            assert_eq!(nav_action(KEY_NS_LEFT, caret, 30, false), Some(caret - 1));
        }
    }

    #[test]
    fn plain_arrows_and_home_end_are_distinct_outcomes() {
        // Plain Left vs Cmd+Left at the same caret give different results
        // (except at caret=0). Same for Right vs Cmd+Right at line_len.
        assert_eq!(nav_action(KEY_C0_LEFT, 5, 10, false), Some(4));
        assert_eq!(nav_action(KEY_C0_LEFT, 5, 10, true), Some(0));
        assert_ne!(
            nav_action(KEY_C0_LEFT, 5, 10, false),
            nav_action(KEY_C0_LEFT, 5, 10, true)
        );
    }

    #[test]
    fn unmapped_function_key_returns_none() {
        // Up/Down arrows are PU codepoints we filter but don't map — they
        // must return None so the caller no-ops, NOT default to 0 or len.
        assert_eq!(nav_action(KEY_C0_UP, 5, 10, false), None);
        assert_eq!(nav_action(KEY_C0_DOWN, 5, 10, false), None);
        assert_eq!(nav_action(KEY_NS_UP, 5, 10, false), None);
        assert_eq!(nav_action(KEY_NS_DOWN, 5, 10, false), None);
        // Random unmapped PU codepoint (e.g. some F-key).
        assert_eq!(nav_action('\u{F710}', 5, 10, false), None);
        // Cmd modifier doesn't rescue an unmapped codepoint.
        assert_eq!(nav_action('\u{F710}', 5, 10, true), None);
    }

    // ---- Filter --------------------------------------------------------

    #[test]
    fn is_non_text_filters_the_full_pu_function_range() {
        // Every codepoint in U+F700..=U+F8FF must be non-text.
        assert!(is_non_text_key('\u{F700}'));
        assert!(is_non_text_key('\u{F702}'));
        assert!(is_non_text_key('\u{F729}'));
        assert!(is_non_text_key('\u{F72B}'));
        assert!(is_non_text_key('\u{F8FF}'));
    }

    #[test]
    fn is_non_text_filters_c0_cursor_codes() {
        // The actual codepoints macOS emits for arrows on US English.
        assert!(is_non_text_key('\u{001C}'));
        assert!(is_non_text_key('\u{001D}'));
        assert!(is_non_text_key('\u{001E}'));
        assert!(is_non_text_key('\u{001F}'));
    }

    #[test]
    fn is_non_text_allows_text_chars() {
        assert!(!is_non_text_key('a'));
        assert!(!is_non_text_key('Z'));
        assert!(!is_non_text_key('!'));
        assert!(!is_non_text_key(' '));
        assert!(!is_non_text_key('3'));
    }

    #[test]
    fn is_non_text_keeps_newline_tab_cr_as_text() {
        // These are control codepoints but the engine handles them upstream
        // — newline triggers a line reset, tab is a tokenizer whitespace
        // boundary. They must NOT be filtered out.
        assert!(!is_non_text_key('\n'));
        assert!(!is_non_text_key('\r'));
        assert!(!is_non_text_key('\t'));
    }

    #[test]
    fn insert_text_char_rejects_pu_and_c0() {
        // Defensive guard at the single line_buf entry point: any non-text
        // codepoint that somehow reaches here is rejected and the buffer
        // is unchanged.
        let mut line: Vec<char> = vec!['a', 'b', 'c'];
        assert_eq!(insert_text_char(&mut line, 1, '\u{F702}'), None);
        assert_eq!(line, vec!['a', 'b', 'c']);
        assert_eq!(insert_text_char(&mut line, 1, '\u{001C}'), None);
        assert_eq!(line, vec!['a', 'b', 'c']);
        // Plain text still works.
        assert_eq!(insert_text_char(&mut line, 1, 'X'), Some(2));
        assert_eq!(line, vec!['a', 'X', 'b', 'c']);
    }

    // ---- Lexicon row payload — v2 membership/frequency split -----------

    #[test]
    fn lexicon_row_known_comes_from_is_known_not_frequency() {
        // Regression: emit_sealed_token once computed `known = frequency
        // > 0`, which under lexicon v2 admits Norvig web typos. The
        // following must hold:
        //   - `teh`: in Norvig (count > 0) but NOT in SCOWL → known=false
        //   - `recieve`: same shape — Norvig has it, SCOWL doesn't
        //   - the freq field still carries the honest count (the engine
        //     reports the data; the panel suppresses display)
        let lex = correction_engine::Lexicon::shared();

        let row = lexicon_row_for("teh", lex);
        assert!(
            !row.known,
            "teh must be known=false even though Norvig has a count"
        );
        assert!(
            row.frequency > 0,
            "test premise: teh has a Norvig count — pin so this regression test isn't toothless"
        );

        let row = lexicon_row_for("recieve", lex);
        assert!(!row.known, "recieve must be known=false");
    }

    #[test]
    fn lexicon_row_known_words_keep_their_freq() {
        let lex = correction_engine::Lexicon::shared();
        for w in &["the", "because", "it", "should"] {
            let row = lexicon_row_for(w, lex);
            assert!(row.known, "{w} should be known");
            assert!(row.frequency > 0, "{w} should have a Norvig frequency");
        }
    }

    #[test]
    fn lexicon_row_contractions_are_known() {
        // The other v2 fix — SCOWL contractions list includes these, so
        // the engine never flags them as needing correction.
        let lex = correction_engine::Lexicon::shared();
        for w in &["didn't", "can't", "should've", "they're"] {
            let row = lexicon_row_for(w, lex);
            assert!(row.known, "contraction {w:?} should be known");
        }
    }

    #[test]
    fn lexicon_row_seed_proper_nouns_are_known() {
        let lex = correction_engine::Lexicon::shared();
        for w in &["Krutrim", "ZAMS", "ONDC"] {
            let row = lexicon_row_for(w, lex);
            assert!(row.known, "seed {w} should be known (case-insensitive)");
        }
    }

    #[test]
    fn lexicon_row_nonsense_is_unknown_with_zero_freq() {
        let lex = correction_engine::Lexicon::shared();
        for w in &["asdfqwerty", "qzxjvk"] {
            let row = lexicon_row_for(w, lex);
            assert!(!row.known);
            assert_eq!(row.frequency, 0);
        }
    }

    #[test]
    fn lexicon_row_carries_current_version() {
        let lex = correction_engine::Lexicon::shared();
        let row = lexicon_row_for("the", lex);
        assert_eq!(row.lexicon_version, correction_engine::LEXICON_VERSION);
    }

    // ---- Progress daily stats (Statistics tab) ---------------------------

    /// A throwaway temp dir for one test, removed on drop. Unique per call so
    /// parallel tests don't collide (no `tempfile` dev-dep needed).
    struct ScratchDir(PathBuf);
    impl ScratchDir {
        fn new(tag: &str) -> Self {
            static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "ta-progress-{}-{}-{}",
                tag,
                std::process::id(),
                n
            ));
            std::fs::create_dir_all(&dir).unwrap();
            ScratchDir(dir)
        }
        fn file(&self) -> PathBuf {
            self.0.join("progress_snapshots.json")
        }
    }
    impl Drop for ScratchDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn daily_tally_slip_split_sums_to_slips() {
        let mut t = DailyTally::new((2026, 6, 3));
        t.add_word();
        t.add_word();
        t.add_word();
        t.add_slip(SlipClass::Coordination);
        t.add_slip(SlipClass::Precision);
        assert_eq!(t.words, 3);
        assert_eq!(t.slips, 2);
        // The invariant the Statistics tab relies on: coord + precis == slips
        // (so coord% + precis% == slip rate).
        assert_eq!(t.coord + t.precis, t.slips);
        assert!(t.dirty);
    }

    #[test]
    fn write_progress_upserts_today_and_preserves_past() {
        let scratch = ScratchDir::new("upsert");
        let path = scratch.file();

        // Day 1 lands.
        let mut t = DailyTally::new((2026, 6, 1));
        t.add_word();
        write_progress(&path, &t).unwrap();

        // Day 2 starts; updating it must not touch day 1.
        let mut t2 = DailyTally::new((2026, 6, 2));
        t2.add_word();
        write_progress(&path, &t2).unwrap();
        // ... and updating day 2 again REPLACES its row (not append).
        t2.add_word();
        write_progress(&path, &t2).unwrap();

        let days = read_progress_days(&path);
        assert_eq!(days.len(), 2, "two distinct days, no duplicate rows");
        assert_eq!(days[0].date, "2026-06-01");
        assert_eq!(days[0].words, 1, "past day untouched");
        assert_eq!(days[1].date, "2026-06-02");
        assert_eq!(days[1].words, 2, "today's row replaced, not appended");
    }

    #[test]
    fn load_daily_tally_resumes_today() {
        let scratch = ScratchDir::new("resume");
        let path = scratch.file();
        let now = epoch_ms_from_ymd(2026, 6, 3) + 5_000;

        let mut t = DailyTally::new(ymd_from_epoch_ms(now));
        t.add_word();
        t.add_word();
        t.add_slip(SlipClass::Precision);
        write_progress(&path, &t).unwrap();

        // A "restart" mid-day must resume today's counts, not zero them.
        let resumed = load_daily_tally(Some(&path), now);
        assert_eq!(resumed.date, (2026, 6, 3));
        assert_eq!(resumed.words, 2);
        assert_eq!(resumed.slips, 1);
        assert_eq!(resumed.precis, 1);
        assert!(!resumed.dirty, "a freshly loaded tally is clean");
    }

    #[test]
    fn load_daily_tally_ignores_a_different_day() {
        let scratch = ScratchDir::new("otherday");
        let path = scratch.file();

        let mut yesterday = DailyTally::new((2026, 6, 2));
        yesterday.add_word();
        write_progress(&path, &yesterday).unwrap();

        // Loading on the 3rd starts today fresh (yesterday's row stays on disk).
        let now = epoch_ms_from_ymd(2026, 6, 3) + 1_000;
        let today = load_daily_tally(Some(&path), now);
        assert_eq!(today.date, (2026, 6, 3));
        assert_eq!(today.words, 0);
    }

    #[test]
    fn tick_progress_rolls_the_day() {
        let scratch = ScratchDir::new("roll");
        let path = scratch.file();
        let mut last_save = 0u64;

        // A tally still on the 2nd, with data, ticked with a "now" on the 3rd:
        // the old day must be flushed and the tally reset to the new day.
        let mut t = DailyTally::new((2026, 6, 2));
        t.add_word();
        t.add_slip(SlipClass::Coordination);
        let now = epoch_ms_from_ymd(2026, 6, 3) + 1_000;
        let wrote = tick_progress(&mut t, Some(&path), now, &mut last_save);
        assert!(wrote);
        assert_eq!(t.date, (2026, 6, 3), "tally rolled to the new day");
        assert_eq!(t.words, 0, "new day starts clean");

        let days = read_progress_days(&path);
        assert_eq!(days.len(), 1);
        assert_eq!(days[0].date, "2026-06-02");
        assert_eq!(days[0].words, 1, "the completed day was persisted on roll");
        assert_eq!(days[0].coord, 1);
    }

    #[test]
    fn tick_progress_skips_empty_day_rows() {
        let scratch = ScratchDir::new("empty");
        let path = scratch.file();
        let mut last_save = 0u64;

        // An idle day (no words) rolling over must NOT write a zero row.
        let mut t = DailyTally::new((2026, 6, 2));
        let now = epoch_ms_from_ymd(2026, 6, 3) + 1_000;
        tick_progress(&mut t, Some(&path), now, &mut last_save);
        assert_eq!(t.date, (2026, 6, 3));
        assert!(
            read_progress_days(&path).is_empty(),
            "empty days never clutter the history"
        );
    }

    // ---- Learned-lexicon persistence: flush + integrity (Principle #7) ----

    fn confirmed_proposal(word: &str) -> correction_engine::LexiconProposal {
        correction_engine::LexiconProposal {
            word: word.to_string(),
            lane: correction_engine::Lane::Fast,
            motor_verdict: correction_engine::MotorVerdict::Clean,
            tier: correction_engine::ProposalTier::Confirmed,
            occasions: 3,
            last_motor_evidence: None,
            last_record_id: 0,
            last_seen_ms: 1,
            plausibility: 0.0,
            proximity: correction_engine::ProximityVerdict::FarFromKnown,
            norvig_freq: 0,
            version: correction_engine::LEXICON_PROPOSAL_VERSION,
        }
    }

    /// Serialise against the process-wide `Lexicon::shared()` learned set.
    static LEX_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    fn lex_serial() -> std::sync::MutexGuard<'static, ()> {
        let g = LEX_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        Lexicon::shared().clear_learned();
        g
    }

    #[test]
    fn lexicon_flush_persists_and_reconciles() {
        let _g = lex_serial();
        let scratch = ScratchDir::new("lex_ok");
        let path = scratch.0.join("learned_lexicon.json");
        let mut p = LexiconProposer::new();
        p.restore_confirmed(vec![confirmed_proposal("Soumyo")]);
        p.mark_dirty();
        let mut f = Funnel::new(0);
        let mut last = 0usize;

        let bad = lexicon_integrity_check(&mut f, &mut p, Some(&path), &mut last);

        assert!(!bad, "memory and disk must reconcile after a flush");
        assert_eq!((f.lex_confirmed, f.lex_persisted, f.lex_saves), (1, 1, 1));
        assert!(path.exists(), "the word must be on disk");
        // A restart reads it back.
        Lexicon::shared().clear_learned();
        let mut p2 = LexiconProposer::new();
        let r = p2.restore_confirmed(correction_engine::load_learned_lexicon(&path));
        assert_eq!(r.restored, 1);
        assert!(Lexicon::shared().is_known("Soumyo"));
    }

    #[test]
    fn lexicon_save_failure_is_visible_not_silent() {
        let _g = lex_serial();
        let scratch = ScratchDir::new("lex_bad");
        // The parent "directory" is a file, so the write must fail.
        let blocker = scratch.0.join("blocker");
        std::fs::write(&blocker, b"x").unwrap();
        let path = blocker.join("learned_lexicon.json");
        let mut p = LexiconProposer::new();
        p.restore_confirmed(vec![confirmed_proposal("Soumyo")]);
        p.mark_dirty();
        let mut f = Funnel::new(0);
        let mut last = 0usize;

        let bad = lexicon_integrity_check(&mut f, &mut p, Some(&path), &mut last);

        assert!(bad, "a save that cannot land must be flagged, never silent");
        assert!(f.lex_save_errors >= 1);
        assert_eq!((f.lex_confirmed, f.lex_persisted), (1, 0));
    }

    #[test]
    fn lexicon_clean_when_nothing_changed() {
        let _g = lex_serial();
        let scratch = ScratchDir::new("lex_idle");
        let path = scratch.0.join("learned_lexicon.json");
        let mut p = LexiconProposer::new();
        let mut f = Funnel::new(0);
        let mut last = 0usize;
        assert!(!lexicon_integrity_check(&mut f, &mut p, Some(&path), &mut last));
        assert!(!path.exists(), "an idle lexicon must not write anything");
        assert_eq!(f.lex_saves, 0);
    }
}
