<!-- The menu-bar Progress window's shell. It chooses which of two views to show,
     and nothing else: the calm card or the fuller report. The choice is worked
     out from the person's own typing by `read_progress_view` each time the
     window is opened (nothing is stored, nothing is named):

       not earned, or the read failed  -> the report, with no toggle
       earned, no choice or "calm"     -> the card, with a toggle to the report
       earned, stored choice "rich"    -> the report, with a toggle to the card

     The data decides; a stored choice only moves someone who has earned the card
     between the two, and can never give it to anyone. -->
<script lang="ts">
  import { onMount, tick } from "svelte";
  import { listen, emit } from "@tauri-apps/api/event";
  import { invoke } from "@tauri-apps/api/core";
  import ProgressPanel from "./ProgressPanel.svelte";
  import ProgressRich from "./ProgressRich.svelte";
  import { progressCopy } from "../lib/progressCopy";
  import { richCopy } from "../lib/progressRichCopy";

  type View = "rich" | "calm";
  interface Choice {
    view: View;
    toggle: boolean;
  }

  const CHOICE_KEY = "ta.progressView";
  const OPEN = "progress://open";

  let current: Choice | null = null;
  // A view mounted after the open event was sent missed it, so the event is sent
  // again once the new view is there; the shell skips its own repeat.
  let skip = 0;

  function stored(): string | null {
    try {
      return localStorage.getItem(CHOICE_KEY);
    } catch {
      return null;
    }
  }

  async function decide(): Promise<Choice> {
    try {
      const answer = await invoke<{ calm_earned: boolean }>("read_progress_view");
      if (answer?.calm_earned === true) {
        return { view: stored() === "rich" ? "rich" : "calm", toggle: true };
      }
      return { view: "rich", toggle: false };
    } catch (e) {
      // Never promote on an error: the report reads its own files and says if it can't.
      console.error("progress view read failed:", e);
      return { view: "rich", toggle: false };
    }
  }

  async function show(next: Choice) {
    const swapped = current !== null && current.view !== next.view;
    current = next;
    if (swapped) {
      await tick();
      skip += 1;
      emit(OPEN).catch(() => (skip = 0));
    }
  }

  function flip() {
    if (!current?.toggle) return;
    const to: View = current.view === "calm" ? "rich" : "calm";
    try {
      localStorage.setItem(CHOICE_KEY, to);
    } catch {
      /* storage unavailable: the choice just won't be remembered */
    }
    show({ view: to, toggle: true });
  }

  onMount(() => {
    decide().then((c) => show(c));
    const off = listen(OPEN, () => {
      if (skip > 0) {
        skip -= 1;
        return;
      }
      decide().then((c) => show(c));
    });
    return () => {
      off.then((f) => f());
    };
  });
</script>

{#if current}
  {#if current.view === "calm"}
    <ProgressPanel toggleLabel={current.toggle ? progressCopy.toggle : null} onToggle={flip} />
  {:else}
    <ProgressRich toggleLabel={current.toggle ? richCopy.toggle : null} onToggle={flip} />
  {/if}
{/if}
