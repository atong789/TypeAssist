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
  back: "← Back",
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

// What sits beneath the keyboard. Each section is simply absent until its data is
// meaningful (see progress_story.rs); there is no placeholder wording. The value
// view is a rolling "last 28 days" and never says "this month".
export const storyCopy = {
  words: {
    title: "Your most-slipped words",
    showing: (shown: number, total: number, lens: string) =>
      `Showing ${shown} of ${total} ${lens} words, the ones that come up most. These are some of them, not all.`,
    every: (total: number, lens: string) => `All ${total} ${lens} words, the ones that come up most first.`,
    seeAll: (total: number) => `See all ${total} words →`,
    seeAllKey: (total: number, key: string) => `See all ${total} ${key} words →`,
    fewer: "Show fewer words",
    listLabel: (total: number) => `All ${total} words`,
  },
  noticing: { title: "What I’m noticing" },
  recovery: {
    title: "Your recovery",
    sub: "Words with no corrected slip, week by week. The scale stays fixed from 80% to 100%, so small wobbles stay small.",
    thin: "hollow = a week with too little typing to read",
    gap: "a gap = no typing that week",
    change: (date: string) => `Counting changed ${date}`,
    changeNote: "Words were counted differently before then, so weeks either side of it aren’t directly comparable.",
    chart: (first: string, last: string, low: string, high: string) =>
      `Weekly accuracy from the week of ${first} to the week of ${last}, on a fixed scale from 80% to 100%. Readable weeks range from ${low} to ${high}.`,
  },
  plate: {
    title: "What I’ve taken off your plate",
    window: "last 28 days",
    taken: "Taken",
    takenNote: "offers you accepted",
    retyped: "Retyped",
    retypedNote: "offers you typed yourself after seeing them",
    answered: (n: number) => `${n.toLocaleString()} offers taken or retyped in the last 28 days`,
    footer:
      "Counted from the offers I showed you in the last 28 days. Retyped can read low.",
  },
};
