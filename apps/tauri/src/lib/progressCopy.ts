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
