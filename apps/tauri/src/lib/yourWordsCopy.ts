// Words for the "Words Jordan learned" group in Settings — all in one place, so a lock
// can read them. Voice: Jordan, first person, plain and warm; never describes the
// person by a condition, never calls a word a mistake.

export const yourWordsCopy = {
  label: "Words Jordan learned",
  sub: "Words I’ve learned from your typing and no longer correct. Unpin one to drop it.",
  /** The accessible name (and tooltip) of each row's pin button. */
  unpinLabel: (word: string) => `Unpin ${word}`,
  /** Confirmation after an unpin (shown with Undo for `UNDO_MS`). */
  unpinned: (word: string) => `Unpinned “${word}”. I’ll offer fixes for it again, and I won’t learn it again.`,
  /** The Undo button's visible text and accessible name. */
  undo: "Undo",
  /** After Undo: the word is back. */
  restored: (word: string) => `Put “${word}” back. I won’t correct it.`,
  /** The engine said no (its own plain note is used when it sends one). */
  notUnpinned: "I couldn’t unpin that just now. Nothing changed.",
  notRestored: "I couldn’t put that back just now.",
  /** The learned list couldn’t be read — said, never an empty-looking list. */
  unreadable: "I couldn’t read your words just now.",
};

/** How long Undo stays up after an unpin (ms) — long enough for a slow second look. */
export const UNDO_MS = 10_000;
/** How long the "put back" note stays (ms). */
export const NOTE_MS = 5_000;
