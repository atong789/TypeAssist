<!-- Weekly accuracy as a plain line: a FIXED vertical scale, one neutral colour,
     weeks too thin to read drawn hollow and never joined up, empty weeks left as
     gaps, and the day word counting changed marked. Read-only, no interaction. -->
<script lang="ts">
  import { storyCopy } from "./progressCopy";

  interface Week {
    label: string;
    kind: "ok" | "thin" | "none";
    percent: number | null;
    shown: string | null;
    words: number;
  }
  export let weeks: Week[];
  export let scaleMin: number;
  export let scaleMax: number;
  export let change: { week: number; date: string } | null;

  const W = 640;
  const H = 176;
  const L = 42;
  const R = 12;
  const T = 22;
  const B = 24;

  $: n = weeks.length;
  const clamp = (v: number) => Math.min(scaleMax, Math.max(scaleMin, v));
  $: x = (i: number) => L + ((i + 0.5) * (W - L - R)) / n;
  $: y = (v: number) => T + ((scaleMax - clamp(v)) / (scaleMax - scaleMin)) * (H - T - B);

  // Runs of consecutive readable weeks are joined; nothing else is.
  $: runs = (() => {
    const out: string[] = [];
    let cur: string[] = [];
    weeks.forEach((w, i) => {
      if (w.kind === "ok" && w.percent !== null) {
        cur.push(`${x(i).toFixed(1)},${y(w.percent).toFixed(1)}`);
      } else {
        if (cur.length > 1) out.push(cur.join(" "));
        cur = [];
      }
    });
    if (cur.length > 1) out.push(cur.join(" "));
    return out;
  })();

  // A label wherever the month changes.
  $: ticks = weeks
    .map((w, i) => ({ i, month: w.label.split(" ")[1], label: w.label }))
    .filter((t, k, all) => k === 0 || t.month !== all[k - 1].month);

  $: readable = weeks.filter((w) => w.kind === "ok" && w.percent !== null);
  $: summary =
    storyCopy.recovery.chart(
      weeks[0].label,
      weeks[n - 1].label,
      `${Math.min(...readable.map((w) => w.percent as number)).toFixed(1)}%`,
      `${Math.max(...readable.map((w) => w.percent as number)).toFixed(1)}%`,
    ) + (change ? ` ${storyCopy.recovery.change(change.date)}.` : "");
  $: changeX = change ? x(change.week) : 0;
  $: changeAnchor = change && change.week > n / 2 ? "end" : "start";
</script>

<svg class="chart" viewBox="0 0 {W} {H}" role="img" aria-label={summary}>
  {#each [scaleMax, (scaleMax + scaleMin) / 2, scaleMin] as g}
    <line class="grid" x1={L} x2={W - R} y1={y(g)} y2={y(g)} />
    <text class="axis" x={L - 6} y={y(g) + 4} text-anchor="end">{g}%</text>
  {/each}

  {#if change}
    <line class="change" x1={changeX} x2={changeX} y1={T - 8} y2={H - B} />
    <text class="axis change-label" x={changeX + (changeAnchor === "end" ? -5 : 5)} y={T - 10} text-anchor={changeAnchor}
      >{storyCopy.recovery.change(change.date)}</text
    >
  {/if}

  {#each runs as points}
    <polyline class="line" {points} />
  {/each}
  {#each weeks as w, i}
    {#if w.kind === "ok" && w.percent !== null}
      <circle class="dot" cx={x(i)} cy={y(w.percent)} r="3" />
    {:else if w.kind === "thin" && w.percent !== null}
      <circle class="dot hollow" cx={x(i)} cy={y(w.percent)} r="3" />
    {:else}
      <line class="gap" x1={x(i) - 3} x2={x(i) + 3} y1={H - B - 3} y2={H - B - 3} />
    {/if}
  {/each}

  {#each ticks as t}
    <text class="axis" x={x(t.i)} y={H - 6} text-anchor="middle">{t.label}</text>
  {/each}
</svg>

<style>
  /* One neutral colour for everything that carries data. */
  .chart {
    --ink: rgba(var(--ink-rgb), 0.58);
    width: 100%;
    height: auto;
    display: block;
  }
  /* A custom property is always "valid", so a color-mix() value would beat the
     plain one above on WebKit < 16.2 and then fail at use. Only offer it where
     color-mix() exists. */
  @supports (color: color-mix(in srgb, red, blue)) {
    .chart {
      --ink: color-mix(in srgb, canvastext 58%, canvas);
    }
  }
  .grid {
    stroke: var(--hairline);
    stroke-width: 1;
  }
  .axis {
    fill: var(--text-secondary);
    font-size: 10.5px;
  }
  .line {
    fill: none;
    stroke: var(--ink);
    stroke-width: 1.6;
    stroke-linejoin: round;
  }
  .dot {
    fill: var(--ink);
    stroke: var(--ink);
    stroke-width: 1.5;
  }
  .dot.hollow {
    fill: canvas;
  }
  .gap {
    stroke: var(--text-secondary);
    stroke-width: 1.5;
    stroke-linecap: round;
    opacity: 0.6;
  }
  .change {
    stroke: var(--text-secondary);
    stroke-width: 1;
    stroke-dasharray: 3 3;
  }
  .change-label {
    font-style: italic;
  }
</style>
