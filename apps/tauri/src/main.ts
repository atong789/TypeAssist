import "./app.css";
// Tabler icon font — bundled locally from node_modules (NOT a CDN), so the
// app makes no network request for it (Principle #8). Vite bundles the woff2
// from the package at build time.
import "@tabler/icons-webfont/dist/tabler-icons.min.css";
import App from "./App.svelte";
import PracticePanel from "./routes/PracticePanel.svelte";
import ProgressPanel from "./routes/ProgressPanel.svelte";
import ProgressRich from "./routes/ProgressRich.svelte";
import Cue from "./routes/Cue.svelte";
import ReconnectPanel from "./routes/ReconnectPanel.svelte";
import { getCurrentWindow } from "@tauri-apps/api/window";

// One build, several windows. The menu-bar panels and the correction cue mount
// their own small surfaces; every other window (the "main" app) mounts the full
// app. Branching here avoids a separate Vite entry point per window.
const label = getCurrentWindow().label;
// TEMPORARY (step 2 of the two-view Progress dropdown): a build made with
// VITE_PROGRESS_RICH_PREVIEW=1 shows the richer view in the dropdown, so it can
// be looked at before the switch exists. Every other build shows the calm card,
// exactly as before. Step 3 replaces this with the real switch.
const richPreview = import.meta.env.VITE_PROGRESS_RICH_PREVIEW === "1";
const Component =
  label === "practice"
    ? PracticePanel
    : label === "progress"
      ? (richPreview ? ProgressRich : ProgressPanel)
      : label === "cue"
        ? Cue
        : label === "reconnect"
          ? ReconnectPanel
          : App;

const app = new Component({
  target: document.getElementById("app")!,
});

export default app;
