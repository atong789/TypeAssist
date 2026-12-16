// Every sentence the richer Progress view (the Statistics / Impact report) can
// say. It keeps its OWN wording: "Slip rate", lower is better. That is on
// purpose and is not the calm card's "Accuracy" (see progressCopy.ts). It still
// never grades, scores or counts a streak, names a finger or a hand, or paints a
// slip red; src-tauri/src/progress_rich_lock.rs reads this file and the view and
// fails if any of that appears.

export type Score = "precision" | "coordination";

export const richCopy = {
  title: "Progress",
  close: "Close progress",
  tabsLabel: "Progress views",
  tabs: { statistics: "Statistics", impact: "Impact" },
  // Beside an insight sentence the first time it is shown. The sentence itself
  // comes from the insight rules, never from here.
  newMarker: "new",

  stats: {
    emptyLead: "This view mirrors how you type.",
    emptySub: "It fills in once there’s a day of typing to reflect.",
    today: "Today",
    words: "Words",
    slipRate: "Slip rate",
    coordination: "Coordination",
    precision: "Precision",
    last7: "Words — last 7 days",
    madeOf: "What the slip rate is made of",
    madeOfCaption: "Based mostly on your last few weeks of typing.",
    notEnough: "Not enough typing yet to show this.",
    rowHint:
      "Tap a row to see your keyboard, key by key. Trend line: since we started, week by week.",
    rowAria: (name: string, pct: string) =>
      `${name}, ${pct} percent. Open the per-key keyboard map.`,
  },

  parts: {
    coordination: { name: "Coordination", caption: "right keys, right order" },
    precision: { name: "Precision", caption: "right key, clean hit" },
  },

  impact: {
    lead: "What’s behind your slip rate",
    empty: "Nothing to show yet — the corrections you make as you type will gather here.",
    subset: "Based mostly on your last few weeks of typing. Your top 5 of each.",
    note: "Longer bar = comes up more often. Not an exact count.",
    link: "See the full list in the app →",
  },

  keyboard: {
    back: "Back to statistics",
    byKey: "by key",
    boardLabel: (score: string) => `${score} by key`,
    // The legend pairs with the figure revealed on tap, so colour is never alone.
    fewer: "fewer corrections",
    more: "more corrections",
    tooFewSwatch: "too few presses",
    tooFew: (letter: string) => `${letter} · too few presses yet to read`,
    seen: (letter: string, what: string, presses: string) =>
      `${letter} · ${what} · ${presses} presses seen`,
    precisionWhat: (pct: string) => `came out as another key on ${pct}% of presses`,
    coordinationWhat: (pct: string) => `in a letter-order slip on ${pct}% of presses`,
    noneYet: (noun: string) => `Not enough typing yet to show where your ${noun} cluster.`,
    steady: (noun: string) => `Your ${noun} are steady across every key — nothing stands out.`,
    cluster: (noun: string, list: string) => `Your ${noun} cluster on ${list}.`,
    nounPrecision: "other-key slips",
    nounCoordination: "letter-order slips",
  },

  footer: "Switch views — click, or press 1 / 2",
  // A plain control word, back to the card; offered only to someone who has earned it.
  toggle: "Show summary",
  // Said when the days could not be read; never an empty-looking view.
  unreadable: "I couldn’t read your progress just now. Nothing has been changed. Try opening this again.",
};
