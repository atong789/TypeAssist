// Every sentence the menu-bar Progress glance can say. A comparison is only ever
// printed when the numbers behind it say so (see progress_glance.rs).

export const progressCopy = {
  title: "Progress",
  // Said only when this week holds fewer corrected slips than the week before,
  // by more than days wander.
  fewer: {
    headline: "Your hands are coming back",
    line: "Fewer of your words needed a correction than the week before.",
  },
  plain: {
    headline: "Here’s your week",
    line: "Your last seven days of typing, just as they went.",
  },
  thin: {
    headline: "This view mirrors how you type",
    line: "It fills in once there’s a little more typing to reflect.",
  },
  unreadable: {
    headline: "I couldn’t read your progress just now",
    line: "Nothing has been changed. Try opening this again.",
  },
  accuracy: "Accuracy",
  accuracyCounts: "words with no corrected slip · last 7 days",
  coordination: "Coordination",
  coordinationCounts: "words with no letter-order slip",
  precision: "Precision",
  precisionCounts: "words with no wrong, extra or missing letter",
  // Beside an insight sentence the first time it is shown. The sentence itself
  // comes from the insight rules, never from here.
  newMarker: "new",
  noWords: "No words yet today",
  wordsAfterNumber: (n: number) => (n === 1 ? "word so far today" : "words so far today"),
  doorway: "See your full progress →",
  doorwayLine: "your keys, and the words behind them, in the app.",
};

// The app's Progress screen: the keyboard map. Plain counts of corrections,
// never a grade. The map and the keys sentence in the menu-bar view count
// different things over different windows, and say so.
export const mapCopy = {
  heading: "Your keys",
  lens: {
    coordination: {
      name: "Coordination",
      tag: "right keys, right order",
      line: "Keys in letter-order slips, where two neighbouring letters swapped. Shaded by your recent typing.",
    },
    precision: {
      name: "Precision",
      tag: "right key, clean hit",
      line: "Keys that came out as another key. Shaded by your recent typing.",
    },
  },
  different:
    "The keys sentence in the menu-bar view counts the last 28 complete days evenly, so it may name different keys.",
  fewer: "fewer corrections",
  more: "more corrections",
  faint: "faint = a key I haven’t seen you type yet",
  pick: "Pick a key, or use the arrow keys, to see the words behind it.",
  noData: "I haven’t seen you type yet, so there’s nothing on the map. The keys you use fill in as I learn how you type.",
  allWords: "Words behind the map",
  allWordsSub: "Each one is a fix you made as you typed. The shading is built from them.",
  showAll: "← Show all words",
  barNote: "Longer bar = comes up more often. Not an exact count.",
  unseen: (label: string) => `${label} — I haven’t seen you type this key yet.`,
  tooFew: (label: string) => `${label} · too few presses yet to read`,
  detail: {
    precision: (label: string, pct: string) => `${label} — came out as another key on about ${pct}% of presses.`,
    coordination: (label: string, pct: string) => `${label} — in a letter-order slip on about ${pct}% of presses.`,
  },
  summary: {
    precision: (label: string, pct: string, n: string) => `${label} · came out as another key on ${pct}% of presses · ${n} presses seen`,
    coordination: (label: string, pct: string, n: string) => `${label} · in a letter-order slip on ${pct}% of presses · ${n} presses seen`,
  },
};
