// Words for the "Your words" group in Settings — all in one place, so a lock can
// read them. Voice: Jordan, first person, plain and warm; never describes the
// person by a condition, never calls a word a mistake.

export const yourWordsCopy = {
  label: "Your words",
  sub: "Words I treat as yours, so I don’t offer a fix for them. Take one out and I’ll treat it like any other word again.",
  /** The accessible name of each row's button. */
  removeLabel: (word: string) => `Remove ${word} from your words`,
  /** The visible text on each row's button. */
  remove: "Remove",
  /** Confirmation after a removal (the quiet blue check, ~5 s). */
  removed: (word: string) =>
    `Removed “${word}”. I’ll offer fixes for it again, and I won’t learn it again unless you keep it.`,
  /** The engine said no (its own plain note is used when it sends one). */
  notRemoved: "I couldn’t remove that just now. Nothing changed.",
  /** The learned list couldn’t be read — said, never an empty-looking list. */
  unreadable: "I couldn’t read your words just now.",
};
