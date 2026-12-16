<!-- The richer Progress report: the two-tab Statistics / Impact view that the
     menu-bar window showed before the calm card, restored as its OWN component
     (step 2). It keeps its own wording ("Slip rate", lower is better) and may
     scroll inside the 400x600 window; the no-scroll rule belongs to the calm card
     only. Nothing here decides when it is shown (a later step does). Every
     sentence is in lib/progressRichCopy.ts, and src-tauri/src/progress_rich_lock.rs
     fails on grading, scoring, streak, finger or hand wording and on red.

       Statistics — today's words and slip rate, the last 7 days, and what the
                    slip rate is made of (each row opens the per-key keyboard).
       Impact     — the corrections behind the slip rate, top 5 in each of
                    Coordination / Precision, by how often. The full list lives
                    in the app, reached via "See the full list in the app".

     Above the tabs sits the one insight sentence (empty when nothing is earned),
     so the attention dot has something to clear over; it is marked shown only
     after it is on screen in an opened panel, exactly as on the calm card.

     Keyboard: Tab / Shift+Tab move through every control and wrap inside the
     window; Esc steps back, then closes; the tabs are one Tab stop, arrows move
     between them and Enter / Space (or a click, or 1 / 2) switch; no chords.
     Reduce Motion is honoured by having no tab-switch animation. -->
<script lang="ts">
  import { onMount, tick } from "svelte";
  import { listen } from "@tauri-apps/api/event";
  import { invoke } from "@tauri-apps/api/core";
  import { getCurrentWindow } from "@tauri-apps/api/window";
  import CorrectionPair from "../lib/CorrectionPair.svelte";
  import { richCopy as copy, type Score } from "../lib/progressRichCopy";

  // Given only to someone who has earned the calm card: a plain control back to it.
  export let toggleLabel: string | null = null;
  export let onToggle: (() => void) | null = null;

  type Tab = "statistics" | "impact";

  // One learned correction, as the engine sees it. `obs` is the DECAYED weight
  // (matches the kill-switch's view); `class` groups it (coord/precis); `highlight`
  // are the target char indices the fix changed (soft-blue mark). Derived on read.
  interface ImpactPattern {
    typed: string;
    target: string;
    obs: number;
    ready: boolean;
    // "coord" | "precis", derived engine-side from the pair; null for the rare
    // pair that isn't a clean motor slip.
    class: string | null;
    highlight: number[];
  }

  // The Impact tab is a glance: the top few corrections in each group, by count.
  const TOP_N = 5;

  // One calendar day's typing rollup, as the engine persists it (LOCAL-dated —
  // rolls at the user's local midnight, v1.5 item 3; the dated motor snapshots
  // stay UTC, an accepted near-midnight divergence). coord + precis === slips.
  interface ProgressDay {
    date: string;
    words: number;
    slips: number;
    coord: number;
    precis: number;
  }

  // ---- Keyboard sub-view (per-key expansion of the two scores) -----------
  //
  // Tapping the Coordination or Precision row opens a QWERTY map coloured by
  // that score per key. `precision`/`coordination` are RAW decayed rates in
  // 0..1 (engine-side); colour intensity is scaled *relative to the user's own
  // worst key* here, so a board of small rates still reads. A key we've never
  // seen typed (`productions === 0`) is rendered neutral, never "good" — the
  // same `isSeen` gate the main-window Progress map uses (NOT `well_sampled`).
  interface KeyScore {
    key: string;
    precision: number;
    coordination: number;
    productions: number;
    well_sampled: boolean;
  }

  // "main" = the Statistics/Impact tabs; "keyboard" = the per-key drill-down.
  let view: "main" | "keyboard" = "main";
  let kbScore: Score = "precision";
  let keyScores: KeyScore[] = [];
  // The figure is revealed only on tap/focus/hover (brief: no numbers on keys).
  let selectedKey: string | null = null;
  let hoveredKey: string | null = null;
  // Roving tabindex over the QWERTY board: it's a spatial grid, so it's ONE Tab
  // stop and the arrow keys move between keys (Tab → arrows). Exactly one key
  // has tabindex 0 (the roving key); the rest are -1.
  let rovingKey = "q";
  let keyEls: Record<string, HTMLButtonElement> = {};
  // The score whose row opened the keyboard, so focus is restored to that exact
  // row on back. We track the score (not the DOM node) because the overview is
  // torn down while the keyboard is shown — the old button is detached, so
  // focusing it would silently drop the ring to <body>. `compRowEls` holds the
  // freshly-rendered row buttons by score so we can re-find the live one.
  let openerScore: Score | null = null;
  let compRowEls: Partial<Record<Score, HTMLButtonElement>> = {};

  let activeTab: Tab = "statistics";
  let patterns: ImpactPattern[] = [];
  let progressDays: ProgressDay[] = [];

  // The one insight sentence, as on the calm card. `null` is silence: no sentence,
  // no marker, no placeholder.
  interface Featured {
    rule: string;
    text: string;
    new: boolean;
  }
  let insight: Featured | null = null;
  let opening = 0;
  // True when the days could not be read: said plainly, never shown as an empty view.
  let unreadable = false;

  // The command returns patterns sorted by obs desc, so each group is already
  // ranked by count; the glance shows the top few in each.
  $: topCoord = patterns.filter((p) => p.class === "coord").slice(0, TOP_N);
  $: topPrecis = patterns.filter((p) => p.class === "precis").slice(0, TOP_N);
  $: hasImpact = topCoord.length > 0 || topPrecis.length > 0;

  // Impact rows show a proportional weight BAR instead of a raw ×N count. Width
  // is relative to the largest decayed weight shown across BOTH groups, so a
  // Coordination bar and a Precision bar are directly comparable ("longer =
  // comes up more often"). A nonzero slip keeps a visible sliver.
  $: maxImpactObs = Math.max(
    0,
    ...topCoord.map((p) => p.obs),
    ...topPrecis.map((p) => p.obs),
  );
  const IMPACT_BAR_MIN = 8; // % of the bar zone — a nonzero slip still reads
  $: barWidth = (obs: number) =>
    maxImpactObs > 0 ? Math.max(IMPACT_BAR_MIN, (obs / maxImpactObs) * 100) : 0;

  // ---- Statistics derivations -------------------------------------------
  //
  // Match the engine's LOCAL civil date for "today" — its rows roll at the
  // user's local midnight (v1.5 item 3), so "today" must use the same local
  // calendar, not UTC (a UTC key would pick the wrong row for the offset window
  // either side of local midnight). The two metric cards and the two
  // composition %s are all TODAY's live numbers — and because the engine
  // guarantees coord + precis === slips, coord% + precis% === slip rate exactly.
  // The trend sparklines are the historical shape (weekly rollup).
  //
  // `todayKey`/`dateLabel` are `let`, recomputed on every `progress://open`
  // (item 7): the panel window is reused (show/hide, never recreated), so a
  // `const` fixed at mount froze "today" on the day the app launched — a tester
  // running overnight saw yesterday until quit+relaunch.
  const pad2 = (n: number) => String(n).padStart(2, "0");
  const localDayKey = (d: Date) =>
    `${d.getFullYear()}-${pad2(d.getMonth() + 1)}-${pad2(d.getDate())}`;
  // "Tuesday, 3 June" — day-before-month, locale-stable (not en-US "June 3").
  const buildDateLabel = (d: Date) =>
    `${d.toLocaleDateString(undefined, { weekday: "long" })}, ${d.getDate()} ${d.toLocaleDateString(undefined, { month: "long" })}`;
  let todayKey = localDayKey(new Date());

  const round1 = (x: number) => Math.round(x * 10) / 10;
  const fmt1 = (x: number) => x.toFixed(1);

  $: today = progressDays.find((d) => d.date === todayKey) ?? null;
  $: wordsToday = today?.words ?? 0;
  $: hasToday = today !== null && today.words > 0;
  $: coordPct = hasToday ? round1((today!.coord / today!.words) * 100) : null;
  $: precisPct = hasToday ? round1((today!.precis / today!.words) * 100) : null;
  // Slip rate shown = the sum of the two displayed parts, so the brief's
  // "X% + Y% = Z%" holds EXACTLY on screen (rounding each independently could
  // otherwise make 6.2 + 8.3 ≠ 14.6). The engine guarantees coord+precis==slips.
  $: slipPct =
    coordPct !== null && precisPct !== null ? round1(coordPct + precisPct) : null;

  // Last 7 calendar days ending today (local), absent days drawn as empty bars.
  // The block is hidden until ≥2 days of data exist (brief). The arithmetic is
  // pure date-string math anchored on the local `todayKey`: parsing it as a UTC
  // midnight and stepping back in whole days round-trips the same YYYY-MM-DD
  // strings the engine writes, so no timezone skew — it just needs `todayKey`
  // itself to be the local day (above). Re-runs whenever `todayKey` changes.
  $: last7 = (() => {
    const map = new Map(progressDays.map((d) => [d.date, d]));
    const base = Date.parse(`${todayKey}T00:00:00Z`);
    const out: { weekday: string; words: number }[] = [];
    for (let i = 6; i >= 0; i--) {
      const dt = new Date(base - i * 86_400_000);
      const key = `${dt.getUTCFullYear()}-${pad2(dt.getUTCMonth() + 1)}-${pad2(dt.getUTCDate())}`;
      out.push({
        weekday: dt.toLocaleDateString(undefined, { weekday: "short", timeZone: "UTC" }),
        words: map.get(key)?.words ?? 0,
      });
    }
    return out;
  })();
  $: maxBar = Math.max(1, ...last7.map((d) => d.words));
  // Nonzero days get a small floor so a light day still reads as a bar.
  const barHeight = (words: number, max: number) =>
    words === 0 ? 0 : Math.max(8, (words / max) * 100);

  // Weekly rollup for the trend lines: fixed 7-day buckets (epoch-aligned).
  // A line needs ≥2 weeks of points; below that the row shows just the %.
  $: weekly = (() => {
    const buckets = new Map<number, { words: number; coord: number; precis: number }>();
    for (const d of progressDays) {
      const day = Math.floor(Date.parse(`${d.date}T00:00:00Z`) / 86_400_000);
      const b = buckets.get(Math.floor(day / 7)) ?? { words: 0, coord: 0, precis: 0 };
      b.words += d.words;
      b.coord += d.coord;
      b.precis += d.precis;
      buckets.set(Math.floor(day / 7), b);
    }
    return [...buckets.keys()]
      .sort((a, b) => a - b)
      .map((k) => {
        const b = buckets.get(k)!;
        return {
          coord: b.words ? (b.coord / b.words) * 100 : 0,
          precis: b.words ? (b.precis / b.words) * 100 : 0,
        };
      });
  })();
  $: coordSeries = weekly.map((w) => w.coord);
  $: precisSeries = weekly.map((w) => w.precis);

  // Decayed aggregate for the composition rows. SAME source the keyboard paints
  // (`read_key_scores`): per-key decayed correction weight over decayed
  // productions. Aggregate = Σ(rate·productions) / Σ(productions) over seen keys
  // = Σ(weight)/Σ(productions) — a productions-weighted mean, so a row's % and
  // its per-key keyboard drill-down agree. Null until any key has productions.
  // (Deliberately NOT today's coord/precis — those now live in the Today box.)
  $: decayedAgg = (() => {
    let coordW = 0;
    let precisW = 0;
    let prod = 0;
    for (const k of keyScores) {
      if (k.productions > 0) {
        coordW += k.coordination * k.productions;
        precisW += k.precision * k.productions;
        prod += k.productions;
      }
    }
    return { coordW, precisW, prod };
  })();
  $: coordDecayedPct =
    decayedAgg.prod > 0 ? round1((decayedAgg.coordW / decayedAgg.prod) * 100) : null;
  $: precisDecayedPct =
    decayedAgg.prod > 0 ? round1((decayedAgg.precisW / decayedAgg.prod) * 100) : null;

  // The two composition rows, each a tap target into its per-key keyboard map.
  // Built in the script (not the template) so the `Score` typing is clean. The
  // `pct` is the DECAYED value (matches the keyboard); the trend `series` stays
  // the weekly history from the daily snapshots.
  $: compRows = [
    {
      name: copy.parts.coordination.name,
      caption: copy.parts.coordination.caption,
      pct: coordDecayedPct,
      series: coordSeries,
      score: "coordination" as Score,
    },
    {
      name: copy.parts.precision.name,
      caption: copy.parts.precision.caption,
      pct: precisDecayedPct,
      series: precisSeries,
      score: "precision" as Score,
    },
  ];

  // Sparkline geometry. Neutral shape only — never good/bad colored; a flat
  // series reads as steady (drawn mid-height).
  const TREND_W = 120;
  const TREND_H = 26;
  function trendPoints(series: number[]): string {
    if (series.length < 2) return "";
    const min = Math.min(...series);
    const max = Math.max(...series);
    const span = max - min || 1;
    const n = series.length;
    return series
      .map((v, i) => {
        const x = (i / (n - 1)) * TREND_W;
        const y = max === min ? TREND_H / 2 : TREND_H - ((v - min) / span) * TREND_H;
        return `${x.toFixed(1)},${y.toFixed(1)}`;
      })
      .join(" ");
  }
  function trendEnd(series: number[]): { x: number; y: number } | null {
    const pts = trendPoints(series);
    if (!pts) return null;
    const last = pts.split(" ").pop()!.split(",");
    return { x: parseFloat(last[0]), y: parseFloat(last[1]) };
  }

  // Today's date, e.g. "Tuesday, 3 June" (see buildDateLabel). `let` +
  // recomputed on each `progress://open` (item 7) so the header never freezes on
  // the launch day.
  let dateLabel = buildDateLabel(new Date());

  // Focus anchors. The scroll region is focusable so a no-mouse user can scroll
  // the Impact ledger with ↑/↓/space (it shows a ring when focused).
  let rootEl: HTMLElement;
  let statTabEl: HTMLButtonElement;
  let impactTabEl: HTMLButtonElement;
  let scrollEl: HTMLElement;

  function loadPatterns() {
    invoke<ImpactPattern[]>("read_word_patterns")
      .then((p) => {
        patterns = p ?? [];
      })
      .catch(() => {
        // A read failure leaves the last-known list rather than blanking the
        // ledger; the panel is read-only so there's nothing to retry.
      });
  }

  function loadProgress() {
    invoke<ProgressDay[]>("read_progress_stats")
      .then((d) => {
        progressDays = d ?? [];
        unreadable = false;
      })
      .catch(() => {
        // Read-only; keep the last-known days, and say so rather than look empty.
        unreadable = true;
      });
  }

  function loadKeyScores() {
    invoke<KeyScore[]>("read_key_scores")
      .then((k) => {
        keyScores = k ?? [];
      })
      .catch(() => {
        // Read-only; keep the last-known board rather than blanking.
      });
  }

  // Only for a panel the person has opened: this window also loads, hidden, when
  // the app starts. A sentence is marked shown only after it is on screen.
  async function showInsight() {
    const mine = ++opening;
    insight = null;
    try {
      const view = await invoke<{ featured: Featured | null }>("read_insights");
      if (mine !== opening) return;
      insight = view.featured;
      if (!insight?.new) return;
      const shown = insight.rule;
      await tick();
      if (mine !== opening || !(await getCurrentWindow().isVisible())) return;
      await invoke("mark_insights_seen", { rules: [shown] });
    } catch (e) {
      console.error("insight read failed:", e);
    }
  }

  // ---- Keyboard derivations ---------------------------------------------
  //
  // QWERTY home rows, lowercase (the app is content-blind and all-lowercase).
  // Row stagger mirrors a real keyboard so the map is recognisable at a glance.
  const KB_ROWS = ["qwertyuiop", "asdfghjkl", "zxcvbnm"];
  const KB_STAGGER = [0, 0.5, 1.5]; // half-key offsets per row

  $: scoreByKey = new Map(keyScores.map((k) => [k.key, k]));
  const rawOf = (k: KeyScore | undefined, s: Score) =>
    !k ? 0 : s === "precision" ? k.precision : k.coordination;

  // A key "has data" the moment it's been typed at all (`productions > 0`) —
  // the SAME rule the main-window Progress map uses (`isSeen`). We deliberately
  // do NOT gate per-key state on `well_sampled` (productions ≥ MIN_SAMPLES):
  // that higher bar made this popover disagree with the main window about which
  // state a low-but-nonzero-press key (e.g. `j`) is in — the main window showed
  // its real corrections while this surface said "too few presses". Precision
  // reflects the full motor-map per-key signal, not a corrections-only subset,
  // so any key the map has actually seen reads here, however few its presses.
  const isSeen = (k: KeyScore | undefined): k is KeyScore =>
    !!k && k.productions > 0;

  // The brightest key sets the top of the ramp (relative scaling). Only keys
  // we've actually seen can set it, so an unseen key can't blow out the scale.
  $: maxRaw = Math.max(
    0,
    ...keyScores.filter(isSeen).map((k) => rawOf(k, kbScore)),
  );

  // 0 (quiet, ~background) → 1 (bright blue, needs attention). Unseen keys
  // return null → painted neutral, not on the ramp.
  function intensity(letter: string): number | null {
    const k = scoreByKey.get(letter);
    if (!isSeen(k)) return null;
    if (maxRaw <= 0) return 0;
    return Math.min(1, rawOf(k, kbScore) / maxRaw);
  }

  // Background per key. Quiet keys sit just above the background; the worst key
  // reaches bright blue. The letter stays `canvastext` (the system foreground):
  // it contrasts cleanly over the whole ramp in BOTH light and dark mode
  // (dark-on-blue in light mode, light-on-blue in dark), where a fixed white
  // would fail on light-blue mid-tones.
  function keyStyle(letter: string): string {
    const i = intensity(letter);
    if (i === null) {
      // Neutral: we have too little data to say anything (never "good").
      return "background: color-mix(in srgb, canvastext 5%, canvas); color: var(--text-secondary);";
    }
    const mix = 4 + i * 80; // 4%..84% of the blue accent over the background
    return `background: color-mix(in srgb, var(--focus-ring) ${mix.toFixed(0)}%, canvas); color: canvastext;`;
  }

  const scoreLabel = (s: Score) =>
    s === "precision" ? copy.parts.precision.name : copy.parts.coordination.name;
  const scoreCaption = (s: Score) =>
    s === "precision" ? copy.parts.precision.caption : copy.parts.coordination.caption;

  // The figure revealed on tap (and announced to screen readers, so the map
  // never relies on colour alone). Coordination/precision share one phrasing
  // shape; an unsampled key says so plainly.
  function keyReadout(letter: string): string {
    const k = scoreByKey.get(letter);
    if (!isSeen(k)) {
      return copy.keyboard.tooFew(letter);
    }
    const pct = rawOf(k, kbScore) * 100;
    const pctStr = pct === 0 ? "0.0" : pct < 0.1 ? "<0.1" : fmt1(pct);
    const presses = Math.round(k.productions).toLocaleString();
    const what =
      kbScore === "precision"
        ? copy.keyboard.precisionWhat(pctStr)
        : copy.keyboard.coordinationWhat(pctStr);
    return copy.keyboard.seen(letter, what, presses);
  }

  // One plain-language line: where the trouble clusters for the active score.
  // Names only keys that are a real part of the cluster (≥25% of the worst),
  // so a lone hot key reads as "on x", not a misleading list.
  $: clusterSummary = (() => {
    const noun =
      kbScore === "precision" ? copy.keyboard.nounPrecision : copy.keyboard.nounCoordination;
    const sampled = keyScores.filter(isSeen);
    if (sampled.length === 0) {
      return copy.keyboard.noneYet(noun);
    }
    const ranked = sampled
      .map((k) => ({ key: k.key, raw: rawOf(k, kbScore) }))
      .filter((k) => k.raw > 0)
      .sort((a, b) => b.raw - a.raw);
    if (ranked.length === 0) {
      return copy.keyboard.steady(noun);
    }
    const top = ranked
      .filter((k) => k.raw >= ranked[0].raw * 0.25)
      .slice(0, 3)
      .map((k) => k.key);
    const list =
      top.length === 1
        ? top[0]
        : `${top.slice(0, -1).join(", ")} and ${top[top.length - 1]}`;
    return copy.keyboard.cluster(noun, list);
  })();

  // What the detail line shows: the hovered/focused key's figure, else the
  // cluster summary (so the line is never empty).
  $: shownKey = hoveredKey ?? selectedKey;
  $: detailLine = shownKey ? keyReadout(shownKey) : clusterSummary;

  // The tabs are ONE Tab stop (roving tabindex): the one that holds focus, or the
  // active one when focus is elsewhere. Arrows only MOVE focus between them;
  // Enter, Space, a click or 1 / 2 switch (manual activation, so a stray arrow
  // never changes what is on screen).
  let tabStop: Tab = "statistics";
  const tabEl = (tab: Tab) => (tab === "statistics" ? statTabEl : impactTabEl);

  // `moveFocus` is set for 1 / 2 so the focus ring follows the selected tab. A
  // click already focuses its button natively, so it doesn't need this.
  function selectTab(tab: Tab, moveFocus = false) {
    activeTab = tab;
    tabStop = tab;
    if (moveFocus) {
      tick().then(() => {
        (tab === "statistics" ? statTabEl : impactTabEl)?.focus();
      });
    }
  }

  function close() {
    getCurrentWindow()
      .hide()
      .catch((e) => console.error("progress panel hide failed:", e));
  }

  // "See the full list in the app →" — hand off to the main window's Progress
  // tab (the integrated keyboard + corrections view, default all-corrections
  // state) and dismiss this glance. Rust shows + routes the main window.
  function openFullList() {
    invoke("open_main_progress").catch(() => {});
    close();
  }

  // Open the per-key keyboard for a score. Remembers which score's row opened it
  // so focus can be restored to that exact row on the way back (in-app sub-view
  // rule), and lands the ring on the back chevron (the sub-view's primary
  // anchor).
  let backEl: HTMLButtonElement;
  function openKeyboard(score: Score) {
    kbScore = score;
    openerScore = score;
    selectedKey = null;
    hoveredKey = null;
    rovingKey = "q"; // predictable: Tab into the board lands on the top-left key
    view = "keyboard";
    tick().then(() => backEl?.focus());
  }

  function goBack() {
    const score = openerScore;
    openerScore = null;
    view = "main";
    // Restore the ring to the row drilled in from. The overview re-renders on
    // this transition, so we focus the freshly-mounted button (looked up by
    // score), never a stale node — the ring must never fall to <body> here.
    // Fall back to the Statistics tab if the row isn't present, so focus is
    // still visible. scrollIntoView in case the row sits below the fold.
    tick().then(() => {
      const el = (score && compRowEls[score]) || statTabEl;
      el?.focus();
      el?.scrollIntoView({ block: "nearest" });
    });
  }

  // Switch which score the keyboard shows (one-hand: 1/2, no chord).
  function setScore(score: Score) {
    kbScore = score;
    selectedKey = null;
    hoveredKey = null;
  }

  // Arrow navigation across the QWERTY board (the board is a spatial grid, so
  // keys move with arrows, not Tab). Left/Right step within the row; Up/Down
  // land on the nearest key in the row above/below (clamped to that row's
  // length). Row ends are predictable: Left at column 0 / Right at the last
  // column stays put, and Up from the top row / Down from the bottom row is a
  // no-op (left to bubble — the window handler ignores ↑/↓ in this view).
  // stopPropagation keeps the window-level ←/→ handler from also firing.
  function onKeyKeydown(event: KeyboardEvent, r: number, c: number) {
    let nr = r;
    let nc = c;
    switch (event.key) {
      case "ArrowLeft":
        nc = Math.max(0, c - 1);
        break;
      case "ArrowRight":
        nc = Math.min(KB_ROWS[r].length - 1, c + 1);
        break;
      case "ArrowUp":
        if (r === 0) return;
        nr = r - 1;
        nc = Math.min(c, KB_ROWS[nr].length - 1);
        break;
      case "ArrowDown":
        if (r === KB_ROWS.length - 1) return;
        nr = r + 1;
        nc = Math.min(c, KB_ROWS[nr].length - 1);
        break;
      default:
        return;
    }
    event.preventDefault();
    event.stopPropagation();
    keyEls[KB_ROWS[nr][nc]]?.focus();
  }

  // Minimal focus trap — a separate window, so App.svelte's trap doesn't cover
  // it (same pattern as PracticePanel). Also owns the one-hand tab switching.
  function tabbables(): HTMLElement[] {
    if (!rootEl) return [];
    // Exclude tabindex="-1" everywhere — the QWERTY board is a roving-tabindex
    // grid, so only its one roving key is a real Tab stop (the rest are -1 and
    // must not count as trap boundaries).
    const sel =
      'a[href]:not([tabindex="-1"]), button:not([disabled]):not([tabindex="-1"]), [tabindex]:not([tabindex="-1"])';
    return Array.from(rootEl.querySelectorAll<HTMLElement>(sel)).filter(
      (el) => !!(el.offsetWidth || el.offsetHeight || el.getClientRects().length),
    );
  }

  function onRootKeydown(event: KeyboardEvent) {
    // Never react to a modifier combo — the brief bans chords everywhere.
    if (event.metaKey || event.ctrlKey || event.altKey) return;

    if (event.key === "Escape") {
      event.preventDefault();
      // In the keyboard sub-view, Escape steps back to the tabs first (a second
      // Escape then closes the panel); on the tabs it closes.
      if (view === "keyboard") goBack();
      else close();
      return;
    }

    // 1/2 commit immediately, no chord. In the keyboard sub-view they switch
    // which score is shown; on the tabs they switch tab. ↑/↓/space are left
    // alone so they scroll natively.
    if (event.key === "1") {
      event.preventDefault();
      if (view === "keyboard") setScore("precision");
      else selectTab("statistics", true);
      return;
    }
    if (event.key === "2") {
      event.preventDefault();
      if (view === "keyboard") setScore("coordination");
      else selectTab("impact", true);
      return;
    }
    // On the tabs, ← → Home End move focus between them (they do not switch).
    // Anywhere else the arrows belong to the control that has focus.
    const onTab = document.activeElement === statTabEl || document.activeElement === impactTabEl;
    if (view === "main" && onTab && ["ArrowLeft", "ArrowRight", "Home", "End"].includes(event.key)) {
      event.preventDefault();
      const to: Tab =
        event.key === "Home" ? "statistics"
        : event.key === "End" ? "impact"
        : document.activeElement === statTabEl ? "impact" : "statistics";
      tabEl(to)?.focus();
      return;
    }

    // Focus trap on Tab.
    if (event.key !== "Tab" || !rootEl) return;
    const t = tabbables();
    if (t.length === 0) return;
    const first = t[0];
    const last = t[t.length - 1];
    const active = document.activeElement as HTMLElement | null;
    if (!active || !rootEl.contains(active)) {
      // Focus is on the host window, not on a control: bring it back in.
      event.preventDefault();
      (event.shiftKey ? last : first).focus();
      return;
    }
    if (!event.shiftKey && active === last) {
      event.preventDefault();
      first.focus();
    } else if (event.shiftKey && active === first) {
      event.preventDefault();
      last.focus();
    }
  }

  // Land the ring on the active tab on open, so the panel never opens ringless.
  async function focusActiveTab() {
    await tick();
    tabStop = activeTab;
    (activeTab === "statistics" ? statTabEl : impactTabEl)?.focus();
  }

  onMount(() => {
    // Re-open always returns to Statistics (the primary mirror) and refreshes
    // the learned-pattern read.
    const offOpen = listen("progress://open", () => {
      activeTab = "statistics";
      view = "main";
      // Item 7: recompute the day on every open so "today" and the header roll
      // over for a session left running past (local) midnight. The window is
      // reused, so this listener — not a remount — is the refresh point.
      const now = new Date();
      todayKey = localDayKey(now);
      dateLabel = buildDateLabel(now);
      loadPatterns();
      loadProgress();
      loadKeyScores();
      focusActiveTab();
      showInsight();
    });
    loadPatterns();
    loadProgress();
    loadKeyScores();
    focusActiveTab();
    return () => {
      offOpen.then((off) => off());
    };
  });
</script>

<svelte:window on:keydown={onRootKeydown} />

<div class="panel" bind:this={rootEl}>
  <button class="close" aria-label={copy.close} on:click={close}>
    <svg viewBox="0 0 24 24" width="18" height="18" aria-hidden="true" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round">
      <line x1="6" y1="6" x2="18" y2="18" /><line x1="18" y1="6" x2="6" y2="18" />
    </svg>
  </button>

  <header class="panel-header">
    <h1>{copy.title}</h1>
    <span class="date">{dateLabel}</span>
  </header>

  <!-- The one insight sentence (empty, and taking no room, when nothing is earned). -->
  {#if insight}
    <p class="insight" aria-live="polite">
      {#if insight.new}<span class="chip">{copy.newMarker}</span>{/if}
      {insight.text}
    </p>
  {/if}

  {#if view === "main"}
    <div class="tabs" role="tablist" aria-label={copy.tabsLabel}>
      <button
        class="tab"
        class:active={activeTab === "statistics"}
        role="tab"
        id="tab-statistics"
        aria-selected={activeTab === "statistics"}
        aria-controls="panel-progress"
        tabindex={tabStop === "statistics" ? 0 : -1}
        bind:this={statTabEl}
        on:focus={() => (tabStop = "statistics")}
        on:click={() => selectTab("statistics")}
      >
        {copy.tabs.statistics}
      </button>
      <button
        class="tab"
        class:active={activeTab === "impact"}
        role="tab"
        id="tab-impact"
        aria-selected={activeTab === "impact"}
        aria-controls="panel-progress"
        tabindex={tabStop === "impact" ? 0 : -1}
        bind:this={impactTabEl}
        on:focus={() => (tabStop = "impact")}
        on:click={() => selectTab("impact")}
      >
        {copy.tabs.impact}
      </button>
    </div>
  {:else}
    <!-- Keyboard sub-view header: a back chevron + the score name. The chevron
         is the sub-view's primary anchor (focused on arrival). -->
    <div class="subhead">
      <button
        class="screen-back"
        aria-label={copy.keyboard.back}
        bind:this={backEl}
        on:click={goBack}
      >
        <svg viewBox="0 0 24 24" width="22" height="22" aria-hidden="true" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round">
          <polyline points="15 18 9 12 15 6" />
        </svg>
      </button>
      <div class="subhead-titles">
        <div class="subhead-title">{scoreLabel(kbScore)}</div>
        <div class="subhead-caption">{scoreCaption(kbScore)} · {copy.keyboard.byKey}</div>
      </div>
    </div>
  {/if}

  <div
    class="scroll"
    role="tabpanel"
    id="panel-progress"
    tabindex={view === "keyboard" ? -1 : 0}
    aria-labelledby={activeTab === "statistics" ? "tab-statistics" : "tab-impact"}
    bind:this={scrollEl}
  >
    {#if view === "keyboard"}
      <!-- Per-key keyboard map. NO numbers on the keys (brief) — the figure is
           revealed in the detail line on tap/focus/hover. Colour ramps deep→
           bright blue, relative to the user's own worst key; keys with too
           little data are neutral, never falsely "good". -->
      <div class="kb">
        <div class="kb-board" role="group" aria-label={copy.keyboard.boardLabel(scoreLabel(kbScore))}>
          {#each KB_ROWS as rowKeys, r}
            <div class="kb-row" style="padding-left: {KB_STAGGER[r] * 2.5}rem">
              {#each rowKeys.split("") as letter, c}
                {@const k = scoreByKey.get(letter)}
                <button
                  class="kb-key"
                  class:muted={!isSeen(k)}
                  class:selected={selectedKey === letter}
                  style={keyStyle(letter)}
                  tabindex={rovingKey === letter ? 0 : -1}
                  aria-label={keyReadout(letter)}
                  aria-pressed={selectedKey === letter}
                  bind:this={keyEls[letter]}
                  on:click={() => (selectedKey = selectedKey === letter ? null : letter)}
                  on:keydown={(e) => onKeyKeydown(e, r, c)}
                  on:focus={() => {
                    rovingKey = letter;
                    hoveredKey = letter;
                  }}
                  on:blur={() => (hoveredKey = null)}
                  on:mouseenter={() => (hoveredKey = letter)}
                  on:mouseleave={() => (hoveredKey = null)}
                >
                  {letter}
                </button>
              {/each}
            </div>
          {/each}
        </div>

        <!-- Legend: quiet → needs attention, plus the neutral "too few" swatch.
             Pairs with the tap-to-reveal number so colour is never the only
             signal. -->
        <div class="kb-legend" aria-hidden="true">
          <div class="legend-ramp">
            <span class="legend-label">{copy.keyboard.fewer}</span>
            <span class="legend-bar"></span>
            <span class="legend-label">{copy.keyboard.more}</span>
          </div>
          <div class="legend-muted">
            <span class="legend-swatch"></span>
            <span class="legend-label">{copy.keyboard.tooFewSwatch}</span>
          </div>
        </div>

        <!-- Detail line: the focused/hovered key's real figure, else the
             plain-language cluster summary. aria-live so it's announced. -->
        <p class="kb-detail" aria-live="polite">{detailLine}</p>
      </div>
    {:else if activeTab === "statistics"}
      <!-- Statistics — how I type. Live today numbers + accumulated trends.
           Mirror not scoreboard: neutral single color, never red, no targets;
           a flat trend reads as steady. -->
      {#if unreadable}
        <div class="empty">
          <p class="empty-sub">{copy.unreadable}</p>
        </div>
      {:else if progressDays.length === 0}
        <div class="empty">
          <p class="empty-lead">{copy.stats.emptyLead}</p>
          <p class="empty-sub">{copy.stats.emptySub}</p>
        </div>
      {:else}
        <div class="stats">
          <!-- Today — live same-day numbers only (left: Words; right: today's
               slip rate + its two parts). Decoupled from the decayed section
               below. -->
          <div class="today-area">
            <div class="area-label">{copy.stats.today}</div>
            <div class="cards today-cards">
              <div class="card">
                <div class="card-label">{copy.stats.words}</div>
                <div class="card-value">{wordsToday.toLocaleString()}</div>
              </div>
              <div class="card today-slip">
                <div class="today-slip-top">
                  <span class="card-label">{copy.stats.slipRate}</span>
                  <span class="today-slip-value">
                    {slipPct === null ? "—" : `${fmt1(slipPct)}%`}
                  </span>
                </div>
                <div class="today-parts">
                  <div class="today-part">
                    <span>{copy.stats.coordination}</span>
                    <span class="today-part-val">
                      {coordPct === null ? "—" : `${fmt1(coordPct)}%`}
                    </span>
                  </div>
                  <div class="today-part">
                    <span>{copy.stats.precision}</span>
                    <span class="today-part-val">
                      {precisPct === null ? "—" : `${fmt1(precisPct)}%`}
                    </span>
                  </div>
                </div>
              </div>
            </div>
          </div>

          {#if progressDays.length >= 2}
            <section class="block">
              <h2 class="block-title">{copy.stats.last7}</h2>
              <div class="bars">
                {#each last7 as d}
                  <div class="bar-col">
                    <div class="bar-track">
                      <div class="bar" style="height: {barHeight(d.words, maxBar)}%"></div>
                    </div>
                    <div class="bar-label">{d.weekday}</div>
                  </div>
                {/each}
              </div>
            </section>
          {/if}

          <!-- What the slip rate is made of — the two parts, now on the DECAYED
               motor-map values (the same source the keyboard paints), so a row's
               % and its per-key keyboard agree. The trend line stays the weekly
               history from the daily snapshots. -->
          <section class="block">
            <h2 class="block-title">{copy.stats.madeOf}</h2>
            <p class="block-caption">{copy.stats.madeOfCaption}</p>
            {#if coordDecayedPct === null && precisDecayedPct === null}
              <p class="quiet-line">{copy.stats.notEnough}</p>
            {:else}
              {#each compRows as row}
                {@const pts = trendPoints(row.series)}
                {@const end = trendEnd(row.series)}
                <!-- Whole row is the tap target (brief: large, mouse-forgiving)
                     — opens the per-key keyboard map for this score. -->
                <button
                  class="comp-row"
                  bind:this={compRowEls[row.score]}
                  on:click={() => openKeyboard(row.score)}
                  aria-label={copy.stats.rowAria(row.name, fmt1(row.pct ?? 0))}
                >
                  <div class="comp-head">
                    <div class="comp-name">{row.name}</div>
                    <div class="comp-caption">{row.caption}</div>
                  </div>
                  <div class="comp-trend">
                    {#if pts}
                      <svg viewBox="0 0 {TREND_W} {TREND_H}" width={TREND_W} height={TREND_H} aria-hidden="true">
                        <polyline points={pts} fill="none" stroke="var(--trend-line)" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" />
                        {#if end}
                          <circle cx={end.x} cy={end.y} r="2.5" fill="var(--trend-line)" />
                        {/if}
                      </svg>
                    {/if}
                  </div>
                  <div class="comp-pct">{fmt1(row.pct ?? 0)}%</div>
                  <svg class="comp-chevron" viewBox="0 0 24 24" width="16" height="16" aria-hidden="true" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round">
                    <polyline points="9 6 15 12 9 18" />
                  </svg>
                </button>
              {/each}
              <p class="comp-hint">{copy.stats.rowHint}</p>
            {/if}
          </section>
        </div>
      {/if}
    {:else}
      <!-- Impact — the glance: the top few corrections in each group, by count.
           Read-only (no pills, no thresholds); the full list lives in the app. -->
      <div class="impact">
        <p class="impact-lead">{copy.impact.lead}</p>

        {#if !hasImpact}
          <p class="impact-empty">{copy.impact.empty}</p>
        {:else}
          <!-- Tell the user this is a subset (and its time window) before the rows. -->
          <p class="t5">{copy.impact.subset}</p>
          {#if topCoord.length > 0}
            <div class="grp">
              <div class="grp-head">
                <span class="grp-name">{copy.parts.coordination.name}</span>
                <span class="grp-cap">{copy.parts.coordination.caption}</span>
              </div>
              <ul class="rows">
                {#each topCoord as p}
                  <li class="crow">
                    <CorrectionPair typed={p.typed} target={p.target} highlight={p.highlight} />
                    <span class="wbar-zone" aria-hidden="true">
                      <span class="wbar" style="width: {barWidth(p.obs)}%"></span>
                    </span>
                  </li>
                {/each}
              </ul>
            </div>
          {/if}

          {#if topPrecis.length > 0}
            <div class="grp">
              <div class="grp-head">
                <span class="grp-name">{copy.parts.precision.name}</span>
                <span class="grp-cap">{copy.parts.precision.caption}</span>
              </div>
              <ul class="rows">
                {#each topPrecis as p}
                  <li class="crow">
                    <CorrectionPair typed={p.typed} target={p.target} highlight={p.highlight} />
                    <span class="wbar-zone" aria-hidden="true">
                      <span class="wbar" style="width: {barWidth(p.obs)}%"></span>
                    </span>
                  </li>
                {/each}
              </ul>
            </div>
          {/if}

          <p class="impact-note">{copy.impact.note}</p>
          <button class="impact-link" on:click={openFullList}>
            {copy.impact.link}
          </button>
        {/if}
      </div>
    {/if}
  </div>

  <footer class="panel-footer">
    <svg class="kbd" viewBox="0 0 24 16" width="20" height="14" aria-hidden="true" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round">
      <rect x="1" y="2" width="22" height="12" rx="2" />
      <line x1="5" y1="6" x2="5" y2="6" /><line x1="9" y1="6" x2="9" y2="6" />
      <line x1="13" y1="6" x2="13" y2="6" /><line x1="17" y1="6" x2="17" y2="6" />
      <line x1="8" y1="10" x2="16" y2="10" />
    </svg>
    <span>{copy.footer}</span>
    {#if toggleLabel && onToggle}
      <button class="switch" on:click={onToggle}>{toggleLabel}</button>
    {/if}
  </footer>
</div>

<style>
  /* The progress window is transparent + frameless: paint our own rounded card
     and let the corners outside it be see-through (same as PracticePanel; this
     component only ever mounts in the progress window). */
  :global(body) {
    background: transparent !important;
  }

  .panel {
    position: relative;
    box-sizing: border-box;
    height: 100vh;
    padding: 1.25rem 1.25rem 1rem;
    border-radius: 16px;
    background: canvas;
    border: 1px solid var(--hairline);
    color: canvastext;
    overflow: hidden;
    display: flex;
    flex-direction: column;
    /* Neutral trend-line color — a mirror, never a scoreboard. Single tone,
       never red/green; a flat line just reads as steady. */
    --trend-line: color-mix(in srgb, canvastext 45%, canvas);
  }

  /* The one insight sentence. Same look as on the calm card; absent when silent. */
  .insight {
    margin: 0 0 0.75rem;
    font-size: 0.8125rem;
    line-height: 1.3;
    color: var(--text-secondary);
  }
  .chip {
    float: right;
    margin: 0 0 0.15rem 0.6rem;
    padding: 0.05rem 0.45rem;
    border-radius: 5px;
    background: #1a66d9;
    color: #ffffff;
    font-size: 0.6875rem;
    font-weight: 700;
    letter-spacing: 0.04em;
    text-transform: uppercase;
  }

  .switch {
    margin-left: auto;
    min-height: 44px;
    padding: 0 0.85rem;
    border: 1px solid var(--hairline);
    border-radius: 9px;
    background: transparent;
    color: canvastext;
    font: inherit;
    font-size: 0.85rem;
    font-weight: 600;
    cursor: pointer;
  }
  .switch:hover {
    background: color-mix(in srgb, canvastext 8%, canvas);
  }
  .switch:focus {
    outline: 3px solid var(--focus-ring);
    outline-offset: 2px;
  }

  .close {
    position: absolute;
    top: 0.35rem;
    right: 0.35rem;
    width: 44px;
    height: 44px;
    display: flex;
    align-items: center;
    justify-content: center;
    border: none;
    border-radius: 8px;
    background: transparent;
    color: var(--text-secondary);
    cursor: pointer;
  }
  .close:hover {
    background: color-mix(in srgb, canvastext 8%, canvas);
    color: canvastext;
  }
  .close:focus {
    outline: 3px solid var(--focus-ring);
    outline-offset: 2px;
  }

  /* ---- header: "Progress" + today's date ---- */
  .panel-header {
    display: flex;
    align-items: baseline;
    justify-content: space-between;
    gap: 0.75rem;
    padding-right: 2rem; /* clear the close button */
    margin-bottom: 1rem;
  }
  .panel-header h1 {
    margin: 0;
    font-size: 1.5rem;
    font-weight: 700;
    letter-spacing: -0.02em;
  }
  .date {
    color: var(--text-secondary);
    font-size: 0.9rem;
  }

  /* ---- segmented control. No tab-switch animation: the active highlight just
     jumps (honours Reduce Motion by construction). ---- */
  .tabs {
    display: flex;
    gap: 0.25rem;
    padding: 0.25rem;
    border: 1px solid var(--hairline);
    border-radius: 12px;
    margin-bottom: 1rem;
  }
  .tab {
    flex: 1;
    min-height: 44px;
    padding: 0.5rem 1rem;
    font: inherit;
    font-weight: 600;
    color: var(--text-secondary);
    background: transparent;
    border: none;
    border-radius: 9px;
    cursor: pointer;
  }
  .tab.active {
    color: canvastext;
    background: color-mix(in srgb, canvastext 10%, canvas);
  }
  .tab:hover:not(.active) {
    background: color-mix(in srgb, canvastext 5%, canvas);
  }
  .tab:focus {
    outline: 3px solid var(--focus-ring);
    outline-offset: 2px;
  }

  /* ---- the internal scroll region — the only thing that scrolls, so the panel
     never grows down toward the Dock. Focusable so ↑/↓/space scroll it. ---- */
  .scroll {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    outline: none;
  }
  /* Subtle focus cue only — a thin, faint inset hint so a keyboard user can tell
     the list has focus (↑/↓/space scroll it), WITHOUT the bold blue box that
     crowded the rows against the border. */
  .scroll:focus-visible {
    outline: 2px solid color-mix(in srgb, var(--focus-ring) 30%, transparent);
    outline-offset: -2px;
    border-radius: 10px;
  }

  /* ---- Statistics placeholder (replaced in step 4) ---- */
  .empty {
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    height: 100%;
    text-align: center;
    gap: 0.4rem;
    padding: 1rem;
  }
  .empty-lead {
    margin: 0;
    font-size: 1.05rem;
    font-weight: 600;
  }
  .empty-sub {
    margin: 0;
    color: var(--text-secondary);
    font-size: 0.95rem;
    max-width: 18rem;
  }

  /* ---- Statistics ---- */
  .stats {
    display: flex;
    flex-direction: column;
    gap: 1.25rem;
  }
  .cards {
    display: grid;
    grid-template-columns: 1fr 1fr;
    gap: 0.75rem;
  }
  .card {
    padding: 0.85rem 1rem;
    border: 1px solid var(--hairline);
    border-radius: 12px;
  }
  /* Headline labels ("Words", "Slip rate") — primary-label treatment: a step
     larger + brighter than secondary text, so they read as the headline while
     the Coordination/Precision parts below stay supporting detail. */
  .card-label {
    color: canvastext;
    font-size: 1rem;
    font-weight: 600;
    margin-bottom: 0.35rem;
  }
  .card-value {
    font-size: 1.9rem;
    font-weight: 700;
    letter-spacing: -0.02em;
    font-variant-numeric: tabular-nums;
  }

  /* ---- Today area: small muted label above a 1/3 : 2/3 pair of boxes ---- */
  .area-label {
    margin-bottom: 0.4rem;
    font-size: 0.8rem;
    font-weight: 600;
    color: var(--text-secondary);
  }
  .today-cards {
    grid-template-columns: 1fr 2fr;
  }
  /* Right box: "Slip rate" + today's % on top, its two parts stacked beneath. */
  .today-slip {
    display: flex;
    flex-direction: column;
    gap: 0.45rem;
  }
  .today-slip-top {
    display: flex;
    align-items: baseline;
    justify-content: space-between;
    gap: 0.5rem;
  }
  .today-slip-value {
    font-size: 1.9rem;
    font-weight: 700;
    letter-spacing: -0.02em;
    font-variant-numeric: tabular-nums;
  }
  .today-parts {
    display: flex;
    flex-direction: column;
    gap: 0.15rem;
  }
  .today-part {
    display: flex;
    align-items: baseline;
    justify-content: space-between;
    gap: 0.5rem;
    font-size: 0.85rem;
    color: var(--text-secondary);
  }
  .today-part-val {
    color: var(--text-secondary);
    font-variant-numeric: tabular-nums;
    text-align: right;
  }

  .block-title {
    margin: 0 0 0.7rem;
    font-size: 0.9rem;
    font-weight: 600;
    color: var(--text-secondary);
  }
  /* Caption sits directly under a block title (pulled up under its baseline). */
  .block-caption {
    margin: -0.5rem 0 0.8rem;
    font-size: 0.8rem;
    color: var(--text-secondary);
  }

  /* Last 7 days — uniform neutral bars, no highlighted "today". */
  .bars {
    display: flex;
    align-items: flex-end;
    gap: 0.5rem;
    height: 92px;
  }
  .bar-col {
    flex: 1;
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 0.35rem;
    height: 100%;
  }
  .bar-track {
    flex: 1;
    width: 100%;
    display: flex;
    align-items: flex-end;
  }
  .bar {
    width: 100%;
    border-radius: 5px 5px 0 0;
    background: color-mix(in srgb, canvastext 22%, canvas);
    min-height: 0;
  }
  .bar-label {
    color: var(--text-secondary);
    font-size: 0.78rem;
  }

  /* Composition — each row is a button (whole row tappable, opens the per-key
     keyboard): name + caption, a neutral trend line, the %, a chevron. */
  .comp-row {
    width: 100%;
    display: grid;
    grid-template-columns: 1fr auto auto auto;
    align-items: center;
    gap: 0.9rem;
    padding: 0.6rem 0.4rem;
    min-height: 44px;
    /* No negative bleed: a row that overhangs the scroll region's clip box had
       its focus ring cut off on the left. Sitting flush inside the clip lets the
       inset ring below draw on all four sides. */
    margin: 0;
    border: none;
    border-bottom: 1px solid var(--hairline);
    border-radius: 8px;
    background: transparent;
    color: inherit;
    font: inherit;
    text-align: left;
    cursor: pointer;
  }
  .comp-row:hover {
    background: color-mix(in srgb, canvastext 5%, canvas);
  }
  .comp-row:focus {
    outline: 3px solid var(--focus-ring);
    /* Inset by the full ring width so the ring lands just inside the clip box
       (not painted outward past it, where the scroll region would clip it). */
    outline-offset: -3px;
  }
  .comp-chevron {
    color: var(--text-secondary);
    flex-shrink: 0;
  }
  .comp-hint {
    margin: 0.6rem 0 0;
    color: var(--text-secondary);
    font-size: 0.82rem;
  }
  .comp-name {
    font-size: 1rem;
    font-weight: 600;
  }
  .comp-caption {
    color: var(--text-secondary);
    font-size: 0.82rem;
  }
  .comp-trend {
    width: 120px;
    height: 26px;
    display: flex;
    align-items: center;
  }
  .comp-pct {
    font-size: 1.05rem;
    font-weight: 700;
    font-variant-numeric: tabular-nums;
    min-width: 3.5rem;
    text-align: right;
  }
  .quiet-line {
    margin: 0;
    color: var(--text-secondary);
    font-size: 0.95rem;
  }

  /* ---- Keyboard sub-view header (replaces the tabs while drilling in) ---- */
  .subhead {
    display: flex;
    align-items: center;
    gap: 0.5rem;
    margin-bottom: 1rem;
    min-height: 44px;
  }
  /* The shared back chevron is 36 px; every control here is at least 44. */
  .subhead .screen-back {
    width: 44px;
    height: 44px;
  }
  .subhead-titles {
    display: flex;
    flex-direction: column;
  }
  .subhead-title {
    font-size: 1.05rem;
    font-weight: 700;
    letter-spacing: -0.01em;
  }
  .subhead-caption {
    color: var(--text-secondary);
    font-size: 0.82rem;
  }

  /* ---- Keyboard map ---- */
  .kb {
    display: flex;
    flex-direction: column;
    gap: 1rem;
    /* The focused-key ring is outset (outline-offset: 2px + 3px outline = 5px
       beyond the key). The board is the scroll region's content and `.scroll`
       clips overflow (overflow-y: auto makes overflow-x compute to auto too),
       so without room the top-row and edge rings get clipped. This padding
       gives the ring space to draw fully on every edge. */
    padding: 6px;
  }
  .kb-board {
    display: flex;
    flex-direction: column;
    gap: 0.35rem;
  }
  .kb-row {
    display: flex;
    gap: 0.35rem;
  }
  .kb-key {
    flex: 1;
    min-width: 0;
    height: 44px;
    display: flex;
    align-items: center;
    justify-content: center;
    border: 1px solid var(--hairline);
    border-radius: 8px;
    font: inherit;
    font-size: 0.95rem;
    font-weight: 600;
    /* background + color come from the inline keyStyle() ramp */
    cursor: pointer;
  }
  /* Keys with too little data: neutral, dashed edge so they read as "no
     evidence yet", never as a good (quiet) score. */
  .kb-key.muted {
    border-style: dashed;
  }
  .kb-key:focus {
    outline: 3px solid var(--focus-ring);
    outline-offset: 2px;
  }
  .kb-key.selected {
    outline: 3px solid var(--focus-ring);
    outline-offset: 2px;
  }
  @media (prefers-reduced-motion: no-preference) {
    .kb-key {
      transition: background-color 120ms ease;
    }
  }

  /* Legend — the ramp the keys use, plus the neutral "too few" swatch. */
  .kb-legend {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: 0.5rem 1rem;
  }
  .legend-ramp {
    display: flex;
    align-items: center;
    gap: 0.5rem;
    flex: 1;
    min-width: 0;
  }
  .legend-bar {
    flex: 1;
    min-width: 0;
    height: 10px;
    border-radius: 5px;
    /* the 4%..84% blue ramp the keys span */
    background: linear-gradient(
      to right,
      color-mix(in srgb, var(--focus-ring) 4%, canvas),
      color-mix(in srgb, var(--focus-ring) 84%, canvas)
    );
    border: 1px solid var(--hairline);
  }
  .legend-muted {
    display: flex;
    align-items: center;
    gap: 0.4rem;
  }
  .legend-swatch {
    width: 14px;
    height: 14px;
    border-radius: 4px;
    border: 1px dashed var(--hairline);
    background: color-mix(in srgb, canvastext 5%, canvas);
  }
  .legend-label {
    color: var(--text-secondary);
    font-size: 0.78rem;
    white-space: nowrap;
  }

  /* Detail line — the focused/hovered key's real figure, else the cluster
     summary. The mono key reads clearly against the warm prose. */
  .kb-detail {
    margin: 0;
    padding: 0.7rem 0.85rem;
    border-radius: 10px;
    background: color-mix(in srgb, canvastext 4%, canvas);
    border: 1px solid var(--hairline);
    color: canvastext;
    font-size: 0.9rem;
    line-height: 1.45;
    min-height: 2.6rem;
    display: flex;
    align-items: center;
  }

  /* ---- Impact ---- */
  .impact {
    display: flex;
    flex-direction: column;
  }
  .impact-lead {
    margin: 0 0 0.25rem;
    font-size: 0.98rem;
    font-weight: 600;
    letter-spacing: -0.01em;
    color: canvastext;
  }
  /* Quiet secondary sub-line: "this is a subset" before the rows. */
  .t5 {
    margin: 0 0 0.2rem;
    font-size: 0.8rem;
    color: var(--text-secondary);
  }
  .impact-empty {
    margin: 0;
    color: var(--text-secondary);
    font-size: 0.92rem;
    line-height: 1.5;
  }
  .grp {
    margin-top: 0.55rem;
  }
  .grp-head {
    display: flex;
    align-items: baseline;
    gap: 0.5rem;
    padding-bottom: 0.25rem;
    border-bottom: 1px solid var(--hairline);
  }
  .grp-name {
    font-size: 0.92rem;
    font-weight: 600;
  }
  .grp-cap {
    font-size: 0.78rem;
    color: var(--text-secondary);
  }
  .rows {
    margin: 0;
    padding: 0;
    list-style: none;
  }
  /* Compact rows so all ten (5 + 5) fit the fixed window with no inner scroll. */
  .crow {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 0.75rem;
    padding: 0.3rem 0;
    border-bottom: 1px solid color-mix(in srgb, var(--hairline) 60%, transparent);
  }
  /* Proportional weight bar (replaces the ×N count). Fixed ~90px zone, the bar
     fills a fraction of it; same muted tone as the 7-day chart bars. */
  .wbar-zone {
    flex-shrink: 0;
    width: 90px;
    display: flex;
    align-items: center;
  }
  .wbar {
    height: 4px;
    border-radius: 2px;
    background: color-mix(in srgb, canvastext 22%, canvas);
    min-width: 0;
  }
  .impact-note {
    margin: 0.7rem 0 0;
    font-size: 0.82rem;
    color: var(--text-secondary);
  }
  /* Quiet link to the full list — app blue, never a heavy button. */
  .impact-link {
    align-self: flex-start;
    margin-top: 0.4rem;
    /* Room for the inset focus ring (below) to sit around the text without
       reaching the text. */
    padding: 0.35rem 0.4rem;
    min-height: 44px;
    font: inherit;
    font-size: 0.85rem;
    font-weight: 500;
    color: var(--focus-ring);
    background: transparent;
    border: none;
    cursor: pointer;
  }
  .impact-link:hover {
    text-decoration: underline;
  }
  .impact-link:focus {
    outline: 3px solid var(--focus-ring);
    /* Inset (not outward): at the scroll region's bottom/left edge an outward
       ring was clipped. Drawing inside the padding keeps the full ring visible. */
    outline-offset: -3px;
    border-radius: 5px;
  }

  /* ---- footer hint ---- */
  .panel-footer {
    display: flex;
    align-items: center;
    gap: 0.5rem;
    padding-top: 0.85rem;
    margin-top: 0.5rem;
    border-top: 1px solid var(--hairline);
    color: var(--text-secondary);
    font-size: 0.82rem;
  }
  .kbd {
    flex-shrink: 0;
  }
</style>
