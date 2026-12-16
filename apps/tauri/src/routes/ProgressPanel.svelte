<!-- The menu-bar Progress glance: a calm 400×600 dark card. One headline, the
     week's accuracy, one insight sentence, accuracy's two parts, today's words,
     and a doorway into the app. No charts, tabs or lists: detail lives in the
     app. It changes nothing but which insights count as shown. Numbers arrive
     ready to print from `read_progress_glance` and the insight sentence from
     `read_insights`; every other sentence is in lib/progressCopy.ts. -->
<script lang="ts">
  import { onMount, tick } from "svelte";
  import { listen } from "@tauri-apps/api/event";
  import { invoke } from "@tauri-apps/api/core";
  import { getCurrentWindow } from "@tauri-apps/api/window";
  import { progressCopy as copy } from "../lib/progressCopy";

  // Given only to someone who has earned this card: a plain control that opens
  // the fuller report. Without them the card is exactly what it was.
  export let toggleLabel: string | null = null;
  export let onToggle: (() => void) | null = null;

  interface Share {
    label: string;
    percent: number;
  }
  interface Glance {
    words_today: number;
    accuracy: Share | null;
    coordination: Share | null;
    precision: Share | null;
    fewer_slips_than_week_before: boolean;
  }

  interface Featured {
    rule: string;
    text: string;
    new: boolean;
  }

  let glance: Glance | null = null;
  /** `null` is silence: the space stays empty. */
  let insight: Featured | null = null;
  let opening = 0;
  let unreadable = false;

  // "Tuesday, 3 June". Recomputed on every open: the window is reused.
  const buildDateLabel = (d: Date) =>
    `${d.toLocaleDateString(undefined, { weekday: "long" })}, ${d.getDate()} ${d.toLocaleDateString(undefined, { month: "long" })}`;
  let dateLabel = buildDateLabel(new Date());

  $: words = unreadable
    ? copy.unreadable
    : !glance
      ? null
      : !glance.accuracy
        ? copy.thin
        : glance.fewer_slips_than_week_before
          ? copy.fewer
          : copy.plain;

  $: parts =
    glance?.coordination && glance?.precision
      ? [
          { lens: "coordination" as const, name: copy.coordination, counts: copy.coordinationCounts, share: glance.coordination },
          { lens: "precision" as const, name: copy.precision, counts: copy.precisionCounts, share: glance.precision },
        ]
      : [];

  function load() {
    invoke<Glance>("read_progress_glance")
      .then((g) => {
        glance = g;
        unreadable = false;
      })
      .catch(() => {
        // Never show zeros for numbers that couldn't be read.
        glance = null;
        unreadable = true;
      });
  }

  // Only for a panel the person has opened: this window also loads, hidden, when
  // the app starts. A sentence is marked shown after it is on screen.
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

  let rootEl: HTMLElement;
  let doorEl: HTMLButtonElement;

  function close() {
    getCurrentWindow()
      .hide()
      .catch((e) => console.error("progress panel hide failed:", e));
  }

  // The doorway opens the app's Progress screen; a Coordination or Precision row
  // opens it on that lens.
  function openFull(lens?: "coordination" | "precision") {
    invoke("open_main_progress", { lens: lens ?? null }).catch(() => {});
    close();
  }

  const tabbables = () => Array.from(rootEl?.querySelectorAll<HTMLElement>("button") ?? []);

  function onKeydown(event: KeyboardEvent) {
    if (event.metaKey || event.ctrlKey || event.altKey) return;
    if (event.key === "Escape") {
      event.preventDefault();
      close();
      return;
    }
    // Focus trap: Tab never leaves the panel.
    if (event.key !== "Tab") return;
    const t = tabbables();
    if (t.length === 0) return;
    const i = t.indexOf(document.activeElement as HTMLElement);
    event.preventDefault();
    t[(i + (event.shiftKey ? -1 : 1) + t.length) % t.length].focus();
  }

  function arrive() {
    dateLabel = buildDateLabel(new Date());
    load();
    // The doorway is the one thing to do here, so focus lands on it.
    tick().then(() => doorEl?.focus());
  }

  onMount(() => {
    arrive();
    const unlisten = listen("progress://open", () => {
      arrive();
      showInsight();
    });
    return () => {
      unlisten.then((f) => f());
    };
  });
</script>

<svelte:window on:keydown={onKeydown} />

<div class="panel" bind:this={rootEl}>
  <button class="close" aria-label="Close progress" on:click={close}>
    <svg viewBox="0 0 24 24" width="18" height="18" aria-hidden="true" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round">
      <line x1="6" y1="6" x2="18" y2="18" /><line x1="18" y1="6" x2="6" y2="18" />
    </svg>
  </button>

  {#if toggleLabel && onToggle}
    <button class="switch" on:click={onToggle}>{toggleLabel}</button>
  {/if}

  <header class="top">
    <h1>{copy.title}</h1>
    <p class="date">{dateLabel}</p>
  </header>

  <div class="greeting" aria-live="polite">
    {#if words}
      <p class="headline">{words.headline}</p>
      <p class="line">{words.line}</p>
    {/if}
  </div>

  {#if glance?.accuracy}
    <section class="hero">
      <h2>{copy.accuracy}</h2>
      <p class="big">{glance.accuracy.label}</p>
      <p class="counts">{copy.accuracyCounts}</p>
    </section>
  {/if}

  <div class="insight-slot" aria-live="polite">
    {#if insight}
      <p class="insight">
        {#if insight.new}<span class="chip">{copy.newMarker}</span>{/if}
        {insight.text}
      </p>
    {/if}
  </div>

  {#each parts as part}
    <button class="part" on:click={() => openFull(part.lens)}>
      <span class="part-head">
        <span class="part-name">{part.name}</span>
        <span class="part-value">{part.share.label}</span>
        <svg class="more" viewBox="0 0 24 24" width="14" height="14" aria-hidden="true" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round"><polyline points="9 6 15 12 9 18" /></svg>
      </span>
      <span class="track" aria-hidden="true">
        <span class="fill" style="width: {part.share.percent}%"></span>
      </span>
      <span class="counts">{part.counts}</span>
    </button>
  {/each}

  <div class="bottom">
    {#if glance}
      <p class="today">
        {#if glance.words_today === 0}
          {copy.noWords}
        {:else}
          <strong>{glance.words_today.toLocaleString()}</strong>
          {copy.wordsAfterNumber(glance.words_today)}
        {/if}
      </p>
    {/if}

    <button class="door" bind:this={doorEl} on:click={() => openFull()}>
      <span class="door-main">{copy.doorway}</span>
      <span class="door-line">{copy.doorwayLine}</span>
    </button>
  </div>
</div>

<style>
  /* The window is transparent and frameless: paint a rounded card and leave the
     corners see-through. */
  :global(body) {
    background: transparent !important;
  }

  /* Dark in both system appearances. Text colours clear WCAG AA on --card. */
  .panel {
    --card: #1c1c1f;
    --ink: #ffffff;
    --soft: #b6b6bf;
    --accent: #6eaeff;
    --track: #3a3a40;
    --focus-ring: #4c9dff;
    color-scheme: dark;
    position: relative;
    box-sizing: border-box;
    height: 100vh;
    padding: 1rem 1.5rem 1.1rem;
    border-radius: 16px;
    border: 1px solid #38383e;
    background: var(--card);
    color: var(--ink);
    overflow: hidden;
    display: flex;
    flex-direction: column;
  }

  h1,
  h2,
  p {
    margin: 0;
  }

  .close {
    position: absolute;
    top: 0.75rem;
    right: 0.75rem;
    width: 36px;
    height: 36px;
    display: flex;
    align-items: center;
    justify-content: center;
    border: none;
    border-radius: 9px;
    background: transparent;
    color: var(--soft);
    cursor: pointer;
  }
  .close:hover {
    background: #2c2c31;
    color: var(--ink);
  }

  /* Beside the close button, in the header row. Absolute, so the card's layout
     (nothing to scroll) is exactly what it was. */
  .switch {
    position: absolute;
    top: 0.5rem;
    right: calc(0.75rem + 36px + 0.4rem);
    min-height: 44px;
    padding: 0 0.85rem;
    border: 1px solid #38383e;
    border-radius: 9px;
    background: transparent;
    color: var(--soft);
    font: inherit;
    font-size: 0.8125rem;
    font-weight: 600;
    cursor: pointer;
  }
  .switch:hover {
    background: #2c2c31;
    color: var(--ink);
  }

  .top h1 {
    font-size: 1.5rem;
    font-weight: 700;
    letter-spacing: -0.02em;
    line-height: 1.25;
  }
  .date {
    color: var(--soft);
    font-size: 0.875rem;
  }

  .greeting {
    margin-top: 0.7rem;
    min-height: 3.6rem;
  }
  .headline {
    font-size: 1.125rem;
    font-weight: 600;
    line-height: 1.35;
  }
  .line {
    margin-top: 0.15rem;
    color: var(--soft);
    font-size: 0.9375rem;
    line-height: 1.4;
  }

  .hero {
    margin-top: 0.5rem;
  }
  .hero h2 {
    color: var(--soft);
    font-size: 0.875rem;
    font-weight: 500;
  }
  .big {
    color: var(--accent);
    font-size: 4.125rem;
    font-weight: 700;
    letter-spacing: -0.03em;
    line-height: 1.1;
  }
  .counts {
    display: block;
    color: var(--soft);
    font-size: 0.8rem;
    line-height: 1.35;
  }

  /* Empty when silent. A long sentence takes a little of the space above
     today's words. */
  .insight-slot {
    flex: 0 0 auto;
    box-sizing: border-box;
    min-height: 5.75rem;
    padding: 0.35rem 0 0.3rem;
  }
  .insight {
    color: #e2e2e8;
    font-size: 0.8125rem;
    line-height: 1.3;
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

  /* A whole row opens the app's Progress screen on its lens. The padding is
     cancelled by a negative margin, so the text stays where it was. */
  .part {
    display: block;
    width: calc(100% + 1rem);
    margin: 0 -0.5rem;
    padding: 0 0.5rem;
    border: none;
    border-radius: 8px;
    background: transparent;
    color: inherit;
    font: inherit;
    text-align: left;
    cursor: pointer;
  }
  .part + .part {
    margin-top: 0.55rem;
  }
  .part:hover {
    background: #26262b;
  }
  .part-head {
    display: flex;
    align-items: baseline;
    gap: 0.5rem;
  }
  .part-name {
    flex: 1;
    font-size: 0.95rem;
    font-weight: 600;
  }
  .part-value {
    font-size: 0.95rem;
    font-weight: 600;
    font-variant-numeric: tabular-nums;
  }
  .more {
    align-self: center;
    color: var(--soft);
  }
  .track {
    display: block;
    height: 4px;
    margin: 0.3rem 0;
    border-radius: 2px;
    background: var(--track);
    overflow: hidden;
  }
  .fill {
    display: block;
    height: 100%;
    border-radius: 2px;
    background: var(--accent);
  }

  .bottom {
    margin-top: auto;
  }
  .today {
    margin-bottom: 0.45rem;
    color: var(--soft);
    font-size: 0.9375rem;
  }
  .today strong {
    color: var(--ink);
    font-size: 1.15rem;
    font-weight: 700;
  }

  .door {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: 0.1rem;
    width: 100%;
    min-height: 56px;
    padding: 0.5rem 0.9rem;
    border: none;
    border-radius: 12px;
    background: #24344a;
    color: var(--ink);
    font: inherit;
    text-align: left;
    cursor: pointer;
  }
  .door:hover {
    background: #2a3f5c;
  }
  .door-main {
    font-weight: 600;
    font-size: 0.95rem;
  }
  .door-line {
    color: #c3cede;
    font-size: 0.8rem;
  }

  .close:focus,
  .switch:focus,
  .part:focus,
  .door:focus {
    outline: 3px solid var(--focus-ring);
    outline-offset: 2px;
  }
</style>
