<!-- Settings — observing strip, warm-up language, state-aware Corrections, and the
     on-device data controls (Back up / Restore / Delete) with real confirm
     modals. Warm-up language reuses the existing locale pref (Practice reads it).
     The Corrections toggle is the SAME state as the menu-bar dropdown's — read +
     synced via corrections://state, written via set_correction_enabled (the
     engine is the sole writer). Everything stays on-device; no network.

     NOTE: "Back up" now opens the native save dialog and writes a real file
     (placeholder bundle contents — see TODO(data-layer) in lib/dataActions).
     Restore / Delete FILE I/O is still stubbed. The full screen + all three
     dialog flows are built and wired to clearly-named functions. -->
<script lang="ts">
  import { onMount, tick } from "svelte";
  import { fade } from "svelte/transition";
  import { invoke } from "@tauri-apps/api/core";
  import { listen } from "@tauri-apps/api/event";
  import Modal from "../lib/Modal.svelte";
  import RestoreDialog from "../lib/RestoreDialog.svelte";
  import {
    backUp,
    dataInventory,
    deleteEverything,
    type DataGroup,
    pickAndPreviewBackup,
    type RestoreSummary,
  } from "../lib/dataActions";
  import { resolveVariant, loadSpellingPref } from "../lib/locale";
  import { showSpeed } from "../lib/previewSettings";
  import { speedCopy } from "../lib/progressCopy";
  import { yourWordsCopy, UNDO_MS, NOTE_MS } from "../lib/yourWordsCopy";

  // ---- Language — the active English spelling, resolved from the system
  // locale (or an override in lib/locale). Read-only by design: no picker
  // (Principle #5). It drives both the warm-up/Practice spelling AND the
  // engine's correction-suggestion spelling (v0.3.0 locale gate). Resolved on
  // mount; Settings is recreated on navigation, so it reflects the current OS.
  const activeLanguage =
    resolveVariant(loadSpellingPref()) === "british"
      ? "English (UK)"
      : "English (US)";

  // ---- Corrections master gate — the SAME on/off as the menu-bar toggle and
  // Today's offer card (one source of truth). Off by default; the engine never
  // flips it on. Always available — no unlock/readiness gate. Read on mount +
  // sync via corrections://state; write via set_correction_enabled.
  interface AllowListState {
    correction_enabled: boolean;
  }
  let correctionEnabled = false;
  function toggleCorrections() {
    const next = !correctionEnabled;
    correctionEnabled = next; // optimistic; the engine echo confirms
    invoke("set_correction_enabled", { enabled: next }).catch(() => {});
  }

  // ---- Open at login — read from macOS each time (the user can also change it
  // in System Settings), never a cached preference. Disabled in a dev/sandbox run,
  // where there is no installed app to register. ON by default (applied once by
  // the engine on first launch); this is where the user turns it off.
  interface LoginItemState {
    enabled: boolean;
    status: "on" | "off" | "needs_approval" | "unavailable";
    available: boolean;
  }
  let loginItem: LoginItemState = { enabled: false, status: "unavailable", available: false };
  let loginItemBusy = false;
  let loginItemError = "";
  function loadLoginItem() {
    invoke<LoginItemState>("get_login_item")
      .then((s) => (loginItem = s))
      .catch(() => {});
  }
  async function toggleLoginItem() {
    if (!loginItem.available || loginItemBusy) return;
    loginItemBusy = true;
    loginItemError = "";
    try {
      loginItem = await invoke<LoginItemState>("set_login_item", { enabled: !loginItem.enabled });
    } catch (e) {
      loginItemError = typeof e === "string" ? e : "Couldn’t change this just now.";
      loadLoginItem(); // show what macOS actually says
    } finally {
      loginItemBusy = false;
    }
  }
  function openLoginItemsSettings() {
    invoke("open_login_items_settings").catch(() => {});
  }

  // ---- 14-day progress note (the resolution diary) — a consent-gated, on-device
  // note of the words the user slips on and what they did with each suggestion.
  // Read on mount (the engine is the sole writer) and kept in sync via
  // resolution-diary://changed. Turning it OFF deletes the note and stops it for good
  // (until switched back on here) — the user can stop it anytime.
  interface DiaryEcho {
    ok: boolean;
    enabled: boolean;
  }
  let diaryEnabled = false;
  function toggleDiary() {
    const next = !diaryEnabled;
    diaryEnabled = next; // optimistic; the engine echo confirms (or reverts)
    invoke("set_resolution_diary", { enabled: next }).catch(() => {
      diaryEnabled = !next;
    });
  }

  // ---- Your words — the words Jordan treats as the person's own (learned by quiet
  // auto-grow, or kept). Read-only list from learned_lexicon.json; Remove asks the
  // engine (the sole writer), which tombstones the word so it isn't quietly
  // re-learned. Nothing is ever sent to macOS: every word stays inside Jordan.
  interface TeachReport {
    action: string;
    word: string;
    ok: boolean;
    message: string;
  }
  let words: string[] = [];
  let wordsState: "loading" | "ok" | "unreadable" = "loading";
  let removingIndex = -1;
  let restoringWord = "";
  // The group's own quiet line: what just happened, and (for an unpin) Undo.
  let wordsNote = "";
  let undoWord = "";
  let noteTimer: ReturnType<typeof setTimeout>;
  function showNote(msg: string, undo = "", ms = NOTE_MS) {
    wordsNote = msg;
    undoWord = undo;
    clearTimeout(noteTimer);
    noteTimer = setTimeout(() => {
      wordsNote = "";
      undoWord = "";
    }, ms);
  }
  function loadWords() {
    return invoke<string[]>("read_learned_lexicon")
      .then((w) => {
        words = [...w].sort((a, b) => a.localeCompare(b, undefined, { sensitivity: "base" }));
        wordsState = "ok";
      })
      .catch(() => {
        wordsState = "unreadable";
      });
  }
  /** Unpin = Remove (the engine drops it and tombstones it so it isn't re-learned). */
  function removeWord(word: string, index: number) {
    removingIndex = index;
    invoke("remove_word", { word }).catch(() => showNote(yourWordsCopy.notUnpinned));
  }
  /** Undo: put the word straight back through the engine's existing pin command. */
  function undoRemove() {
    const word = undoWord;
    if (!word) return;
    restoringWord = word;
    invoke("keep_word", { word }).catch(() => {
      restoringWord = "";
      showNote(yourWordsCopy.notRestored);
    });
  }
  /** The engine answered: say so, refresh, and keep focus where it helps. */
  async function onTeachReport(r: TeachReport) {
    if (r.action === "keep") {
      if (restoringWord !== r.word) return;
      restoringWord = "";
      if (!r.ok) {
        showNote(r.message || yourWordsCopy.notRestored);
        return;
      }
      await loadWords();
      showNote(yourWordsCopy.restored(r.word));
      await tick();
      document
        .querySelector<HTMLButtonElement>(`.words .word-remove[data-word="${CSS.escape(r.word)}"]`)
        ?.focus();
      return;
    }
    if (r.action !== "remove") return;
    const at = removingIndex;
    removingIndex = -1;
    if (!r.ok) {
      showNote(r.message || yourWordsCopy.notUnpinned);
      return;
    }
    await loadWords();
    showNote(yourWordsCopy.unpinned(r.word), r.word, UNDO_MS);
    await tick();
    // The next word's pin; the last one's neighbour; or, with none left, Undo (the
    // one control left in the group).
    const buttons = document.querySelectorAll<HTMLButtonElement>(".words .word-remove");
    if (buttons.length) buttons[Math.min(Math.max(at, 0), buttons.length - 1)].focus();
    else document.querySelector<HTMLButtonElement>(".word-undo")?.focus();
  }

  onMount(() => {
    loadLoginItem();
    loadWords();
    const offTeach = listen<TeachReport>("lexicon://changed", (e) => {
      if (e.payload) onTeachReport(e.payload);
    });
    // Quiet auto-grow can add a word while Settings is open.
    const offSnap = listen("engine://learned-snapshot", () => {
      if (removingIndex < 0 && !restoringWord) loadWords();
    });
    invoke<{ enabled: boolean }>("read_resolution_diary")
      .then((s) => (diaryEnabled = !!s?.enabled))
      .catch(() => {});
    const offDiary = listen<DiaryEcho>("resolution-diary://changed", (e) => {
      if (e.payload) diaryEnabled = !!e.payload.enabled;
    });
    invoke<AllowListState>("read_allow_list")
      .then((al) => (correctionEnabled = !!al?.correction_enabled))
      .catch(() => {});
    invoke("request_allow_list").catch(() => {});
    const off = listen<AllowListState>("corrections://state", (e) => {
      correctionEnabled = !!e.payload?.correction_enabled;
    });
    return () => {
      off.then((f) => f());
      offDiary.then((f) => f());
      offTeach.then((f) => f());
      offSnap.then((f) => f());
      clearTimeout(noteTimer);
    };
  });

  // ---- Data actions — Back up / Restore / Delete, wired to the Rust data layer. ----
  let restoreOpen = false;
  let deleteOpen = false;
  let lastBackup: string | null = null;
  let deleteCancelBtn: HTMLButtonElement | undefined;

  // The picked-and-previewed backup, handed to the guarded confirm so it can
  // describe the ACTUAL file (date + contents) instead of warning blind.
  let restorePath = "";
  let restoreSummary: RestoreSummary | null = null;
  // A transient error if a picked file is invalid / a newer schema (shown inline
  // by the data actions, not in a dialog that never opened).
  let restoreError = "";

  // Quiet, self-dismissing confirmation — a blue check (NEVER green, per locked
  // design) that fades on its own after ~5s. Shared by Back up + Restore.
  let confirmMsg = "";
  let confirmTimer: ReturnType<typeof setTimeout> | undefined;
  function flashConfirm(msg: string) {
    confirmMsg = msg;
    clearTimeout(confirmTimer);
    confirmTimer = setTimeout(() => (confirmMsg = ""), 5000);
  }

  // The main "Back up" button + the delete-guardrail backup record the filename
  // locally so the delete dialog can show "Backed up — …".
  async function doBackup() {
    const name = await backUp();
    lastBackup = name;
    // Only confirm on a real write — a cancelled save dialog shows nothing.
    if (name) flashConfirm("Backed up");
  }

  // Restore, reordered: pick the file → preview (read-only) → THEN the guarded
  // confirm describes that file → apply on confirm. A cancelled pick shows
  // nothing; a bad/newer file surfaces inline without ever opening the confirm.
  async function openRestore(e: MouseEvent) {
    (e.currentTarget as HTMLElement | null)?.focus();
    restoreError = "";
    const r = await pickAndPreviewBackup();
    if (r.status === "cancelled") return;
    if (r.status === "error") {
      restoreError = r.message;
      return;
    }
    restorePath = r.path;
    restoreSummary = r.summary;
    restoreOpen = true;
  }
  function onRestored() {
    restoreOpen = false;
    restoreSummary = null;
    flashConfirm("Restored — your data’s back");
  }
  // What the warning lists — read from the data manifest, never hand-written.
  let erased: DataGroup[] = [];
  async function openDelete(e: MouseEvent) {
    (e.currentTarget as HTMLElement | null)?.focus();
    erased = await dataInventory().catch(() => []);
    deleteOpen = true;
  }
  // "Back up now" inside the delete modal removes its own button (the guardrail
  // flips to "Backed up — …"), so move focus to a stable control in the dialog.
  async function backupNow() {
    await doBackup();
    tick().then(() => deleteCancelBtn?.focus());
  }

  async function confirmDelete() {
    // On success the app reloads into onboarding, so only a failure returns here.
    const r = await deleteEverything();
    deleteOpen = false;
    if (!r.ok) flashConfirm("Nothing was erased — please try again");
  }
</script>

<header class="screen-header"><h1>Settings</h1></header>

<!-- 1) Observing strip -->
<div class="observe">
  <i class="ti ti-eye" aria-hidden="true"></i>
  <span>Observing your typing · Everything stays on this Mac</span>
</div>

<!-- 2) Language — the active English spelling, resolved from the system locale.
     Read-only by design: no picker (Principle #5). Drives warm-up spelling and
     correction suggestions alike. -->
<section class="group">
  <h2 class="group-label">Language</h2>
  <p class="lang-fixed">{activeLanguage}</p>
</section>

<!-- 3) Corrections — one always-available On/Off (no readiness gate). Same state
     as the menu-bar toggle and Today's offer card. -->
<section class="group">
  <div class="row">
    <div class="row-text">
      <div class="row-title">Corrections</div>
      <p class="row-desc">
        When this is on, I’ll suggest a fix right after a word — tap Shift to accept, Esc to undo.
        The fixes I’m still learning will join in over time. You’re always the one typing.
      </p>
    </div>
    <button
      class="switch"
      class:on={correctionEnabled}
      role="switch"
      aria-checked={correctionEnabled}
      aria-label="Corrections"
      on:click={toggleCorrections}
    >
      <span class="knob" aria-hidden="true"></span>
    </button>
  </div>
</section>

<!-- 14-day progress note — consent-gated (starts when onboarding completes); this
     switch is the way to stop it anytime. Turning it off deletes the note. -->
<section class="group">
  <div class="row">
    <div class="row-text">
      <div class="row-title">14-day progress note</div>
      <p class="row-desc">
        A quiet note of the words you slip on and whether you took the word I offered — never your
        passwords, never the sentences around them, and never off this Mac. Turning it off deletes it.
      </p>
    </div>
    <button
      class="switch"
      class:on={diaryEnabled}
      role="switch"
      aria-checked={diaryEnabled}
      aria-label="14-day progress note"
      on:click={toggleDiary}
    >
      <span class="knob" aria-hidden="true"></span>
    </button>
  </div>
</section>

<!-- Open at login — a real macOS login item (System Settings ▸ General ▸ Login
     Items), so the app is already running after a restart or an update. ON by
     default; this switch is the one place to turn silent auto-start off. -->
<section class="group">
  <div class="row">
    <div class="row-text">
      <div class="row-title">Open at login</div>
      <p class="row-desc">
        {#if !loginItem.available}
          Available in the installed app.
        {:else}
          Start TenCalmDigits when you log in, so it’s already running after a restart or an update.
        {/if}
      </p>
      {#if loginItem.status === "needs_approval"}
        <p class="row-desc">
          macOS needs your OK first.
          <button class="link" on:click={openLoginItemsSettings}>Open Login Items</button>
        </p>
      {/if}
      {#if loginItemError}
        <p class="data-error" role="alert">
          <i class="ti ti-alert-circle" aria-hidden="true"></i> {loginItemError}
        </p>
      {/if}
    </div>
    <button
      class="switch"
      class:on={loginItem.enabled}
      role="switch"
      aria-checked={loginItem.enabled}
      aria-label="Open at login"
      disabled={!loginItem.available || loginItemBusy}
      on:click={toggleLoginItem}
    >
      <span class="knob" aria-hidden="true"></span>
    </button>
  </div>
</section>

<!-- Show my typing speed — off unless turned on; adds the speed numbers to the
     app's Progress screen and nothing else. -->
<section class="group">
  <div class="row">
    <div class="row-text">
      <div class="row-title">{speedCopy.setting.label}</div>
      <p class="row-desc">{speedCopy.setting.note}</p>
    </div>
    <button
      class="switch"
      class:on={$showSpeed}
      role="switch"
      aria-checked={$showSpeed}
      aria-label={speedCopy.setting.label}
      on:click={() => showSpeed.update((v) => !v)}
    >
      <span class="knob" aria-hidden="true"></span>
    </button>
  </div>
</section>

<!-- 4) Your Typing Data — one caption above the button; Restore / Delete sit as
     two discreet links directly beneath it, on one row. -->
<!-- Words Jordan learned — only when there is something to say: nothing learned (and
     nothing just unpinned) = no group. An unreadable list says so (never an empty-looking
     list). -->
{#if wordsState === "unreadable"}
  <section class="group">
    <h2 class="group-label">{yourWordsCopy.label}</h2>
    <p class="group-sub">{yourWordsCopy.unreadable}</p>
  </section>
{:else if wordsState === "ok" && (words.length > 0 || wordsNote)}
  <section class="group" aria-labelledby="your-words-h">
    <h2 class="group-label" id="your-words-h">{yourWordsCopy.label}</h2>
    <p class="group-sub">{yourWordsCopy.sub}</p>
    {#if wordsNote}
      <p class="words-note" role="status">
        <span>{wordsNote}</span>
        {#if undoWord}
          <button class="word-undo" on:click={undoRemove}>{yourWordsCopy.undo}</button>
        {/if}
      </p>
    {/if}
    {#if words.length > 0}
      <ul class="words">
        {#each words as w, i (w)}
          <li class="word">
            <span class="word-text">{w}</span>
            <button
              class="word-remove"
              data-word={w}
              aria-label={yourWordsCopy.unpinLabel(w)}
              title={yourWordsCopy.unpinLabel(w)}
              on:click={() => removeWord(w, i)}
            >
              <svg viewBox="0 0 24 24" width="20" height="20" aria-hidden="true" fill="currentColor"
                ><path
                  d="M16 3a1 1 0 0 1 .7 1.7L15.4 6l1.8 5.1a2 2 0 0 1 .1.7V13H13v7l-1 2-1-2v-7H6.7v-1.2a2 2 0 0 1 .1-.7L8.6 6 7.3 4.7A1 1 0 0 1 8 3h8z"
                /></svg
              >
            </button>
          </li>
        {/each}
      </ul>
    {/if}
  </section>
{/if}

<section class="group">
  <h2 class="group-label">Your Typing Data</h2>
  <p class="group-sub">
    A copy of what TenCalmDigits has learned about your hands — kept only on this Mac. Saves a
    file you can keep anywhere: a drive, a cloud folder, or a new Mac.
  </p>
  <div class="backup-row">
    <button class="btn-primary" on:click={doBackup}>
      <i class="ti ti-download" aria-hidden="true"></i> Back up
    </button>
    <!-- Quiet, self-dismissing confirmation — blue check, NOT green; fades ~5s. -->
    {#if confirmMsg}
      <span class="data-confirm" out:fade={{ duration: 350 }}>
        <i class="ti ti-circle-check" aria-hidden="true"></i> {confirmMsg}
      </span>
    {/if}
  </div>
  {#if restoreError}
    <p class="data-error" role="alert" out:fade={{ duration: 350 }}>
      <i class="ti ti-alert-circle" aria-hidden="true"></i> {restoreError}
    </p>
  {/if}
  <div class="data-links">
    <button class="link" on:click={openRestore}>Restore from a backup</button>
    <button class="link danger" on:click={openDelete}>Delete everything</button>
  </div>
</section>

<!-- Restore — the guarded confirm, opened only AFTER a file is picked + previewed
     so it describes the actual backup (date + contents). -->
{#if restoreOpen && restoreSummary}
  <RestoreDialog
    path={restorePath}
    summary={restoreSummary}
    on:close={() => (restoreOpen = false)}
    on:restored={onRestored}
  />
{/if}

<!-- Delete — confirm modal -->
{#if deleteOpen}
  <Modal titleId="delete-title" on:cancel={() => (deleteOpen = false)}>
    <div class="dlg-head">
      <i class="ti ti-alert-triangle warn-icon" aria-hidden="true"></i>
      <h2 id="delete-title" class="dlg-title">Delete everything I’ve learned?</h2>
    </div>
    <p class="dlg-body">This permanently erases everything I keep on this Mac:</p>
    <ul class="erase-list">
      {#each erased as g}
        <li>{g.title}</li>
      {/each}
      <li>Your name and setup choices</li>
    </ul>
    <p class="dlg-body">
      You’ll start again like the first time you opened the app. Backup files you saved yourself stay
      where you put them, and they contain your words. This can’t be undone.
    </p>
    <div class="guardrail">
      {#if lastBackup}
        <span class="ok"><i class="ti ti-circle-check" aria-hidden="true"></i> Backed up — {lastBackup}</span>
      {:else}
        <span class="warn">Not backed up yet</span>
        <button class="link" on:click={backupNow}>Back up now</button>
      {/if}
    </div>
    <div class="dlg-actions">
      <button class="btn-danger" on:click={confirmDelete}>Delete everything</button>
      <div class="dlg-spacer"></div>
      <button
        class="btn-primary"
        data-autofocus
        bind:this={deleteCancelBtn}
        on:click={() => (deleteOpen = false)}>Cancel</button
      >
    </div>
  </Modal>
{/if}

<style>
  .erase-list {
    columns: 2;
    column-gap: 1.2rem;
    margin: 0.5rem 0;
    padding-left: 1.1rem;
    font-size: 0.88rem;
    line-height: 1.6;
  }
  .erase-list li {
    break-inside: avoid;
  }

  /* ---- observing strip ---- */
  .observe {
    display: flex;
    align-items: center;
    gap: 0.55rem;
    max-width: 34rem;
    margin: 0.25rem 0 0.5rem;
    padding: 0.6rem 0.85rem;
    border-radius: 8px;
    border: 1px solid var(--hairline);
    background: rgba(var(--ink-rgb), 0.03);
    background: color-mix(in srgb, canvastext 3%, canvas);
    color: var(--text-secondary);
    font-size: 0.9rem;
  }
  .observe .ti {
    font-size: 1.05rem;
  }

  /* ---- groups ---- */
  .group {
    max-width: 34rem;
    margin-top: 1.5rem;
  }
  .group-label {
    margin: 0 0 0.6rem;
    font-size: 0.82rem;
    font-weight: 600;
    color: var(--text-secondary);
  }
  .group-sub {
    margin: -0.3rem 0 0.85rem;
    font-size: 0.9rem;
    line-height: 1.5;
    color: var(--text-secondary);
  }

  /* ---- language (read-only active spelling; no picker) ---- */
  .lang-fixed {
    margin: 0;
    font-size: 0.95rem;
    font-weight: 600;
  }

  /* ---- corrections row ---- */
  .row {
    display: flex;
    align-items: flex-start;
    gap: 1rem;
    padding: 0.9rem 1rem;
    border: 1px solid var(--hairline);
    border-radius: 12px;
  }
  .row-title {
    display: flex;
    align-items: center;
    gap: 0.45rem;
    font-weight: 600;
  }
  .row-desc {
    margin: 0.4rem 0 0;
    font-size: 0.9rem;
    line-height: 1.55;
    color: var(--text-secondary);
  }
  .row-text {
    flex: 1;
    min-width: 0;
  }

  /* ---- toggle switch ---- */
  .switch {
    position: relative;
    flex-shrink: 0;
    width: 42px;
    height: 24px;
    margin-top: 0.1rem;
    padding: 0;
    border: none;
    border-radius: 12px;
    background: rgba(var(--ink-rgb), 0.22);
    background: color-mix(in srgb, canvastext 22%, canvas);
    cursor: pointer;
  }
  .switch .knob {
    position: absolute;
    top: 3px;
    left: 3px;
    width: 18px;
    height: 18px;
    border-radius: 50%;
    background: #fff;
  }
  .switch.on {
    background: var(--focus-ring);
  }
  .switch.on .knob {
    left: 21px;
  }
  .switch:disabled {
    opacity: 0.5;
    cursor: default;
  }
  .switch:focus {
    outline: 3px solid var(--focus-ring);
    outline-offset: 2px;
  }
  @media (prefers-reduced-motion: no-preference) {
    .switch,
    .switch .knob {
      transition:
        background-color 120ms ease,
        left 120ms ease;
    }
  }

  /* ---- buttons + links ---- */
  .btn-primary,
  .btn-danger {
    display: inline-flex;
    align-items: center;
    gap: 0.4rem;
    min-height: 38px;
    padding: 0.5rem 1.05rem;
    font: inherit;
    font-size: 0.92rem;
    font-weight: 500;
    border-radius: 9px;
    cursor: pointer;
  }
  .btn-primary {
    border: none;
    background: var(--focus-ring);
    color: #fff;
  }
  .btn-primary:hover {
    background: #0974e0;
    background: color-mix(in srgb, #0a84ff 88%, black);
  }
  /* Destructive action — NEUTRAL muted outline (never red; the app avoids red/green
     for colour-blind safety). Destructiveness is carried by the amber alert icon,
     the copy, the confirm step, and Cancel being the highlighted blue default. */
  .btn-danger {
    background: transparent;
    border: 1px solid rgba(var(--ink-rgb), 0.28);
    border: 1px solid color-mix(in srgb, canvastext 28%, canvas);
    color: var(--text-secondary);
  }
  .btn-danger:hover {
    background: rgba(var(--ink-rgb), 0.06);
    background: color-mix(in srgb, canvastext 6%, canvas);
    color: canvastext;
  }
  .btn-primary:focus,
  .btn-danger:focus {
    outline: 3px solid var(--focus-ring);
    outline-offset: 2px;
  }
  /* Back up button + its self-dismissing confirmation, on one baseline row. */
  .backup-row {
    display: flex;
    align-items: center;
    gap: 0.7rem;
  }
  /* Quiet confirmation — the app BLUE accent + a check, never green (locked
     design: green is reserved out of the colour-blind-safe palette). */
  .data-confirm {
    display: inline-flex;
    align-items: center;
    gap: 0.4rem;
    font-size: 0.9rem;
    font-weight: 500;
    color: var(--focus-ring);
  }
  /* The check is the eye-catcher — ~double the label — so the confirmation is
     hard to miss, while staying the calm app blue (never green) with the label
     understated beside it: a quiet confirmation, not a loud banner. */
  .data-confirm i {
    font-size: 1.8rem;
    line-height: 1;
  }
  .data-error {
    display: flex;
    align-items: flex-start;
    gap: 0.4rem;
    margin: 0.65rem 0 0;
    font-size: 0.88rem;
    line-height: 1.5;
    color: #d23f3f;
  }
  /* Discreet text links (Restore / Delete) — directly beneath the Back up
     button, on one row. */
  .data-links {
    display: flex;
    gap: 1.4rem;
    margin-top: 1rem;
  }
  .link {
    padding: 0.3rem 0.1rem;
    font: inherit;
    font-size: 0.9rem;
    color: var(--link);
    background: transparent;
    border: none;
    cursor: pointer;
  }
  .link:hover {
    text-decoration: underline;
  }
  /* Neutral muted, not red — destructiveness is made clear by the confirm dialog,
     not by colour alone. */
  .link.danger {
    color: var(--text-secondary);
  }
  .link:focus {
    outline: 3px solid var(--focus-ring);
    outline-offset: 2px;
    border-radius: 5px;
  }

  /* ---- dialog content ---- */
  .dlg-head {
    display: flex;
    align-items: center;
    gap: 0.55rem;
    margin-bottom: 0.6rem;
  }
  /* Amber caution — never red (colour-blind-safe). */
  .warn-icon {
    font-size: 1.3rem;
    color: var(--warning);
  }
  .dlg-title {
    margin: 0 0 0.6rem;
    font-size: 1.1rem;
    font-weight: 600;
  }
  .dlg-head .dlg-title {
    margin: 0;
  }
  .dlg-body {
    margin: 0;
    font-size: 0.92rem;
    line-height: 1.55;
    color: var(--text-secondary);
  }
  .guardrail {
    display: flex;
    align-items: center;
    gap: 0.7rem;
    margin-top: 1rem;
    padding: 0.6rem 0.8rem;
    border-radius: 9px;
    background: rgba(var(--ink-rgb), 0.04);
    background: color-mix(in srgb, canvastext 4%, canvas);
    font-size: 0.86rem;
  }
  .guardrail .warn {
    color: var(--text-secondary);
  }
  /* Confirmation reads in the blue accent, never green (colour-blind-safe). */
  .guardrail .ok {
    display: inline-flex;
    align-items: center;
    gap: 0.4rem;
    color: var(--link);
  }
  .dlg-actions {
    display: flex;
    align-items: center;
    gap: 0.6rem;
    margin-top: 1.3rem;
  }
  .dlg-spacer {
    flex: 1;
  }

  /* ---- your words: a bounded list (about five rows), 44px rows and buttons ---- */
  .words {
    list-style: none;
    margin: 0;
    padding: 0;
    max-height: 15rem;
    overflow-y: auto;
    border: 1px solid var(--hairline);
    border-radius: 9px;
  }
  .word {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 1rem;
    min-height: 44px;
    padding: 0 0.4rem 0 0.85rem;
  }
  .word + .word {
    border-top: 1px solid var(--hairline);
  }
  .word-text {
    min-width: 0;
    overflow-wrap: anywhere;
    font-size: 0.95rem;
  }
  .word-remove {
    flex-shrink: 0;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    min-width: 44px;
    min-height: 44px;
    padding: 0 0.5rem;
    color: var(--link);
    background: transparent;
    border: none;
    border-radius: 7px;
    cursor: pointer;
  }
  .word-remove:hover {
    background: var(--hairline);
  }
  .word-remove:focus {
    outline: 3px solid var(--focus-ring);
    outline-offset: -3px;
  }
  .words-note {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 1rem;
    margin: 0 0 0.5rem;
    font-size: 0.9rem;
    color: var(--text-secondary);
  }
  .word-undo {
    flex-shrink: 0;
    min-width: 44px;
    min-height: 44px;
    padding: 0 0.9rem;
    font: inherit;
    font-size: 0.9rem;
    color: var(--link);
    background: transparent;
    border: none;
    border-radius: 7px;
    cursor: pointer;
  }
  .word-undo:hover {
    text-decoration: underline;
  }
  .word-undo:focus {
    outline: 3px solid var(--focus-ring);
    outline-offset: -3px;
  }
</style>
