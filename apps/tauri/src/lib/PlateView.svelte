<!-- Taken and Retyped over a rolling last 28 days. Counts from the daily totals
     (no words); a neutral bar shows each one's share of the two together.
     Read-only. -->
<script lang="ts">
  import { storyCopy } from "./progressCopy";

  export let plate: { taken: number; retyped: number; answered: number; days: number };

  $: rows = [
    { name: storyCopy.plate.taken, note: storyCopy.plate.takenNote, n: plate.taken },
    { name: storyCopy.plate.retyped, note: storyCopy.plate.retypedNote, n: plate.retyped },
  ];
</script>

<ul class="rows">
  {#each rows as r}
    <li class="row">
      <div class="head">
        <span class="name">{r.name}</span>
        <span class="n">{r.n.toLocaleString()}</span>
      </div>
      <div class="track" aria-hidden="true">
        <div class="fill" style="width: {plate.answered ? Math.max(r.n ? 2 : 0, (100 * r.n) / plate.answered) : 0}%"></div>
      </div>
      <p class="note">{r.note}</p>
    </li>
  {/each}
</ul>
<p class="offers">{storyCopy.plate.answered(plate.answered)}</p>

<style>
  .rows {
    margin: 0;
    padding: 0;
    list-style: none;
    display: flex;
    flex-direction: column;
    gap: 0.8rem;
  }
  .head {
    display: flex;
    justify-content: space-between;
    align-items: baseline;
  }
  .name {
    font-size: 0.95rem;
    font-weight: 600;
  }
  .n {
    font-size: 1.05rem;
    font-weight: 700;
    font-variant-numeric: tabular-nums;
  }
  .track {
    height: 4px;
    margin: 0.3rem 0;
    border-radius: 2px;
    background: rgba(var(--ink-rgb), 0.1);
    background: color-mix(in srgb, canvastext 10%, canvas);
    overflow: hidden;
  }
  .fill {
    height: 100%;
    border-radius: 2px;
    background: rgba(var(--ink-rgb), 0.45);
    background: color-mix(in srgb, canvastext 45%, canvas);
  }
  .note {
    margin: 0;
    font-size: 0.82rem;
    color: var(--text-secondary);
  }
  .offers {
    margin: 0.9rem 0 0;
    font-size: 0.85rem;
    color: var(--text-secondary);
  }
</style>
