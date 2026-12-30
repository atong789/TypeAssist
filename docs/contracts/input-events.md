# L1 ↔ L2 wire format

Line-delimited JSON. Each line is one event (sidecar → core) or one command (core → sidecar). Rust source of truth: `crates/behavioural-model/src/events.rs`. Swift encoder: `adapters/macos/Sources/typeassist-input-macos/Bridge.swift`.

## Sidecar → core (events)

### `key`

A character-producing key event. Emitted on key-up so `dwell_ms` is known.

```json
{
  "type": "key",
  "key": "a",
  "timestamp_ms": 1729000000000,
  "modifiers": {
    "shift": false,
    "control": false,
    "option": false,
    "command": false,
    "caps_lock": false,
    "function": false
  },
  "dwell_ms": 82
}
```

- `key` is the printable Unicode string the OS resolved (e.g. `"a"`, `"A"`, `"é"`). For non-printable keys (arrows, escape, etc.) the sidecar will emit a symbolic name or omit the event; the precise list is TBD.
- `timestamp_ms` is sourced from the OS event clock, monotonic within a session.
- `dwell_ms` is press-to-release duration.

### `backspace`

Broken out from `key` because self-corrections are signal, not noise. L4 records these as evidence of `SelfCorrected` outcomes.

Emitted on **keyDown, including OS auto-repeat** — so a held backspace produces one event per deletion. (Text keys are emitted on keyUp to measure dwell, but backspace dwell is unused, so it rides keyDown to keep the engine's dead-reckoned line buffer in step with reality when the user holds it down.)

```json
{ "type": "backspace", "timestamp_ms": 1729000000123 }
```

### `autorepeat_dropped`

Emitted when the adapter **drops a non-backspace auto-repeat keyDown**. A held text key fires repeated OS keyDowns, but the adapter only emits that key once (on keyUp, for dwell), so the repeats are lost. This content-free marker lets the engine's capture funnel count that loss instead of hiding it (Principle #7), and reveals whether held *letter* keys drop in real use. Carries no key, no count, no timing. Backspace is exempt — it forwards every keyDown (above).

```json
{ "type": "autorepeat_dropped" }
```

### `space_observed`

Emitted on every **deliberate (non-auto-repeat) space keyDown**, carrying the adapter's cumulative count of such presses. The keyDown is observed reliably even when the space's text key (emitted later, on keyUp) is lost, so the core reconciles this running total against the spaces it actually receives to flag an intermittently **dropped space** (the QA-15 Google-Docs weld). **Observe-only** — drives no behaviour. Content-free (Principle #8/#9): a count, never the character, its timing, or the focused app.

```json
{ "type": "space_observed", "total": 42 }
```

### `injection_zone`

**TF-08 host-scoped suppression.** Reports whether the focused field is a place a synthetic delete+retype correction **cannot** land. The confirmed case is a Safari web/contenteditable surface on **Intel (x86_64)**, whose AX caret is a pinned phantom (`loc=1`, no tracking — TF-08 probe), so blind dead-reckoned injection garbles or no-ops. In the dead zone the core goes **watch-only**: it keeps observing/learning slips but withholds the bubble entirely (no cue), rather than fire a "worse autocorrect" (Principle #9). Derived in the adapter from arch + frontmost bundle (Safari) + focused role (`AXTextArea`) — a structural gate that cannot fire on Chrome (different bundle), native apps (different app/field), or Apple Silicon (different arch). `dead` is the **raw** structural fact; the core applies the `suppress` toggle (read core-side from `~/.typeassist/inject_config`, default on). A **level** signal, re-evaluated on the adapter heartbeat and emitted only when it flips. Content-free (Principle #8): a single bool, never the app id, field role, or arch.

```json
{ "type": "injection_zone", "dead": true }
```

### `web_host`

**TF-08b weld suppression.** Reports whether the focused field lives inside a web/contenteditable host — an `AXWebArea` ancestor **or** (fallback) the frontmost app is a browser. The AXWebArea walk covers normal contenteditable (Gmail) and Electron; the browser-bundle fallback rescues **Google Docs**, whose canvas editor keeps an offscreen input target with a degraded AX subtree that the walk can't reach. In such a host a competing **web** autocorrect can shrink a word a beat before the user's accept, so the core's dead-reckoned delete over-deletes into the previous word (the weld). The core pairs this with a length-delta test (`len(typed) != len(target)`) and **withholds only length-changing corrections in web hosts**, ceding that word to the host. `web` is the **raw** fact; the core applies the `weld_suppress` toggle (read engine-side from `~/.typeassist/inject_config`, default on). A **level** signal, re-evaluated on the adapter heartbeat and emitted only when it flips. Content-free (Principle #8): a single bool, never the app id or field role.

```json
{ "type": "web_host", "web": true }
```

### `resplit_surface`

**Space-drift offers on caret-blind surfaces.** `withhold` is `true` when the frontmost surface is **caret-blind** (an Electron/Chromium field with its accessibility tree off: the caret never answers, so a re-split cannot be measured) **and is not one where a re-split was measured to land by count**. The core then makes no space-drift offer (early drift or the obvious pair) there, so no bubble appears that cannot be placed; each withheld offer is counted `blind_surface`. The proven list lives in the helper (`AcceptGuard.provenBlindSurfaces`, by bundle id, one surface at a time, each only after the placement probe came out exact on it: currently the Claude app and Slack). It is `true` only on positive evidence (this app has never answered a caret read and at least one read came back empty); a readable surface, an unseen one and a proven one are `false`. A **level** signal, emitted when it flips and re-checked on the heartbeat. Unreported (an older helper, or just after a restart) means no withhold; the helper's accept-time refusal (`caret_blind_span`) is the net. Content-free (Principle #8): a single bool, never the bundle id that decided it.

```json
{ "type": "resplit_surface", "withhold": true }
```

### `inject_result`

The answer to `inject_checked` / `inject_revert`, sent **before** any key is posted. `status` is `applied`, `adjusted` (delete count moved to match a host rewrite), `unverified` (injected on the engine's count with no measurement: a web field, with no `reason`; or a surface that exposes no caret, with `reason` `caret_blind`, for which the core withholds the Esc undo) or `aborted` (`reason` says why: `no_baseline`, `caret_unreadable`, `field_changed`, `selection`, `length_changed`, `caret_blind_span`). Content-free. The core counts nothing as accepted until this arrives.

```json
{ "type": "inject_result", "id": 1, "status": "adjusted", "deleted": 6 }
```

### `shift_tap`

An **isolated Shift tap** — Shift pressed and released with no other key in between (either Shift, reachable one-handed). The accept gesture for a pending correction suggestion (the M3 bubble). The adapter derives it from `.flagsChanged` transitions and cancels the in-progress tap on any real key / mouse-down, so a `Shift+key` chord never produces it. Content-free.

```json
{ "type": "shift_tap", "timestamp_ms": 1729000000123 }
```

### `permission_required`

Emitted at startup if a required OS-level permission is missing (Accessibility OR Input Monitoring — capture needs both). The sidecar exits with status 2 immediately after. A `permission_status` (below) is emitted just *before* this, so a partial grant is observable even on a spawn that's about to exit.

```json
{ "type": "permission_required" }
```

### `permission_status`

Reports the two **independent** macOS grants the capture pipeline needs — `accessibility` (the AX API: secure-field focus + correction injection) and `input_monitoring` (the CGEventTap that captures keystrokes). Both are read-only, no-prompt checks (`AXIsProcessTrusted` / `IOHIDCheckAccess(kIOHIDRequestTypeListenEvent)`), safe to poll. Emitted **before** the startup permission gates (on every spawn) and again on each `heartbeat`. Unlike the aggregate capture-health `live` flag — which can only be observed once *both* grants are in effect, because the sidecar exits before its first heartbeat otherwise — this surfaces a partial grant, so first-run onboarding and the Reconnect panel can tick each permission row the moment its own grant lands.

```json
{ "type": "permission_status", "accessibility": true, "input_monitoring": false }
```

### `ready`

Emitted once when the event tap is installed and events will start flowing.

```json
{ "type": "ready" }
```

### `shutdown`

Emitted just before the sidecar exits cleanly.

```json
{ "type": "shutdown" }
```

## Core → sidecar (commands)

### `inject_checked`

Replace the just-typed word **only if its on-screen length checks out**. The sidecar measures the characters from the word's start (after the last whitespace) to the caret. `expected_len` = the field still holds what was typed: delete `delete_count`. `alternate_len` = the host already rewrote it to the target: delete `delete_count + alternate_len - expected_len`. Anything else, an unreadable caret, a changed field, a selection or no baseline: inject nothing. `replacement` includes the trailing boundary character. Web fields are injected unchecked and reported `unverified`. A surface whose focused element never answers a caret read (an Electron app with its accessibility tree off) is also injected on the count and reported `unverified` / `caret_blind` — but only after several empty reads and never for an app that has answered one; `span_edit` (default false) marks a re-split, which such a surface refuses (`caret_blind_span`) **unless it is one where a re-split was measured to land by count** (`AcceptGuard.provenBlindSurfaces`; currently the Claude app and Slack), where it is placed on the count and reported `unverified` / `caret_blind` like a single word. See `resplit_surface`.

```json
{ "type": "inject_checked", "id": 1, "delete_count": 7, "replacement": "think ", "expected_len": 7, "alternate_len": 6, "span_edit": false }
```

### `inject_revert`

Revert the last injection, only if the caret is still where it left it.

```json
{ "type": "inject_revert", "id": 2, "delete_count": 6, "replacement": "tthink " }
```

Both are answered with an [`inject_result`](#inject_result) event.

### `shutdown`

Tell the sidecar to stop the event tap and exit. EOF on stdin has the same effect.

```json
{ "type": "shutdown" }
```

## Versioning

There is no explicit `version` field on the wire today; the event-type tags are versioned by their `type` string. Breaking changes will introduce a new type rather than mutate an existing shape. If the wire grows complex enough to warrant a version header, that change must be tracked in both `events.rs` and `Bridge.swift` in the same PR.
