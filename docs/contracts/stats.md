# Stats contract (`stats_ledger.json`)

The durable, per-key, per-day record of how a person's hands type. It is the one
shape that insights, week-over-week trends and the cross-machine merge read. It is
**capture-agnostic and OS-neutral on purpose**: a future Windows (or any other)
build reuses the rules and rebuilds only its capture and UI, as long as it can
supply what is listed under *What a capture must supply*.

The Rust types in `crates/correction-engine/src/stats_ledger.rs` are the source of
truth. Nothing here depends on macOS, a path, an application, a word, a hand or a
finger.

## Why it exists beside the motor map

`motor_map.json` answers "how do you type **now**" and forgets (30-day half-life).
It cannot be merged across machines (it is a decayed running total with one clock
per key) and it keeps no history. The ledger is the other half: plain counts, one
row per `(date, device)`, **never decayed and never pruned** (Principle #6). The
motor map can be rebuilt from it; the reverse is not possible.

## Shape

```json
{
  "stats_version": 2,
  "rows": [
    {
      "date": "2026-12-01",
      "device": "7f3a9c1e5b2d4a60",
      "keys": {
        "i": { "correct": 412, "miss": { "o": 9, "u": 2 }, "transposition": 3 },
        "o": { "correct": 380, "miss": { "i": 6 }, "adjacent_substitution": 4 }
      },
      "totals": { "words": 1510, "slips": 44, "coord": 3, "precis": 41 }
    }
  ]
}
```

| Field | Meaning |
|---|---|
| `stats_version` | Integer shape version. A file with a **newer** version than the reader knows is left untouched and read as empty — never overwritten. |
| `rows` | One per `(date, device)`, sorted by `(date, device)`. |
| `date` | The **local** calendar day of the typing, `YYYY-MM-DD`. |
| `device` | A random per-install id. Never hardware-derived, never a user or machine name. Its only job is to keep two machines' rows apart so a merge cannot double-count one of them. |
| `keys` | Intended key (exactly one character) → that day's counts. |
| `correct` | Times the intended key came out right. |
| `miss` | Times it came out as another key: `miss["o"]` = how often it landed on `o`. Keys are one character. |
| `adjacent_substitution`, `transposition`, `dropped_letter`, `extra_letter` | How often a slip on this key had that single-motor-edit shape. A description of a slip, not an extra observation. |

| `totals` | That device's word totals for the day (added in version 2): `words`, `slips`, `coord`, `precis`, with `coord + precis == slips`. **Absent means not recorded** (a version-1 row), never zero. |

Zero key counters are omitted. All counts are non-negative integers.

**Versions.** 1: `keys` only. 2: adds `totals`. A reader of version 2 loads a
version-1 file and saves it as 2. This device fills `totals` on its own older rows
from its own daily history; it never invents them for another device.

`keys` and `totals` are two different measures: `totals` counts every word the day
recorded, while `keys` holds only what was learned (a word cleared before it was
judged is counted but teaches nothing). Don't derive one from the other.

## Numbers only

The file holds a date, an opaque id, single-character keys and counts. It holds no
word, no sentence, no application, no position, no timing and no hand or finger.
(The keys are the same single characters `motor_map.json` already holds, so this
adds no new kind of data to the device.) A lock test walks the serialized file and
fails on anything else.

## Reading it

- **Observed** for a key = `correct` + the sum of `miss`. The edit-shape counts
  describe slips and are not added in.
- **Coordination** = `transposition` (right keys, wrong order); **precision** = the
  other three. This mirrors the app's own coordination / precision split.
- **Display sums devices.** The rows stay stored per device; anything shown to a
  person sums every device's rows (keys and totals) for the same date.

## What a capture must supply

For each word the person types and keeps or corrects, per intended key: whether it
came out right, or which key it landed on instead, and (for a slip with a clean
single-motor shape) that shape. Plus the local date and a device id. Everything
else about how a capture works is its own business.

## Merging

**Union on `(date, device)`; the same row twice takes the larger of each counter**
(`totals` too, with `slips` kept as `coord + precis`). A day's counts on one device
only grow, so the larger is the later copy. This makes a merge idempotent
(`merge(a, a) == a`; applying a file twice equals once) and order-independent, and
it never lowers a count or double-counts. The one cost: if one device's history
**forked** (an old backup restored, then more typing), the two branches of a day
are not added, so the merge reads low.

The whole incoming file is checked before anything is accepted: a newer version, a
malformed date or device id, a key that isn't one character, or totals that don't
add up refuse all of it.

**Limit: device ids.** If a whole data folder is copied to a second machine, both
carry the same id, their days merge as one device and read low. It can't be
detected from the data. Move data between machines with a backup or ledger file.

## Folding into the motor map

The decayed map is **never merged and never replaced** — it holds history from
before the ledger. An import adds only the **other** devices' counts that are new:
beyond what the map records it already folded (`folded` in `motor_map.json`, saved
in the same atomic write as the counts) and beyond what the local ledger already
had for that row (rows that arrived with a restore came with their map). This
device's own rows are merged into the ledger but never folded. The map is saved
before the ledger, so a crash between them cannot double-count.

**Accuracy.** A ledger knows the day, not the hour, so a folded day is aged from
local noon. Relative error of any decayed counter against a map that saw the
typing live, by the 30-day half-life:

| Case | Bound (locked in tests) | Worst measured |
|---|---|---|
| Replay at the same instant | 0.01 % (rounding) | 0.0000 % |
| Day only, same time zone (≤ 12 h out) | 1.17 % | 1.162 % |
| Day only, time zone unknown (≤ 26 h out) | 2.6 % | 2.535 % |

Typing spread through a day measures far lower (under 0.1 % same zone); the worst
cases are a whole day's typing at one end of it. Measured on synthetic typing.

## Versions older builds can open

| What | Written as | An older build (0.4.2) |
|---|---|---|
| Motor map with nothing imported | `version` 2 | uses it normally |
| Motor map holding `folded` | `version` 3 | freezes it at startup: reads it, never rewrites it (so it also stops saving new learning to it) |
| Backup whose maps hold `folded` | envelope `schema_version` 4 | refuses to restore it (restoring would let a later save drop the record) |
| Any other backup | envelope 3 | restores it |
| Stats ledger | `stats_version` 2 | leaves the file untouched and records no ledger |

## Insights (the rules that read this contract)

`insights(ledger, as_of_date)` is a pure function of the shape above and a local
date: no clock, OS, network or model, so another build reuses it as is. The
window is the **28 complete days before `as_of`**; every device's rows for a date
are summed; only single **letter** keys are considered. Silence is the default.

| Rule id | Speaks when | Says exactly |
|---|---|---|
| `first_read` | `totals.words` ≥ 3,000 **and** `totals.slips` ≥ 100 | slips of words, and the percentage |
| `split` | `first_read` speaks | precision and coordination counts; "most" for a side at ≥ 60 %, otherwise a mix |
| `keys` | a letter counted ≥ 20 times, with ≥ 8 `miss`, whose miss rate's one-sided Wilson bound (z = 3.3) is above the letters' overall rate; at most 3, most misses first | each letter's `miss` of times counted |
| `pair` | `miss[B]` of intended A ≥ 8 **and** ≥ 50 % of all A's misses; the largest | "meant A, came out B", n of m. Directed |
| `change` | the two latest complete 7-day buckets (counted from 1970-01-01), each ≥ 4,000 words over ≥ 3 typing days, with rates further apart than their days wander (95 %, Student's t, spread never below that of independent words) | both weeks' percentage and counts |

**What a slip is** (`totals`): a word corrected by a small letter change —
coordination is two neighbouring letters swapped; precision is any other (a
wrong, extra or missing letter). `keys` and `pair` see only `miss` (a letter that
came out as another key): **dropped, doubled and swapped letters are not in
them**, and the sentences say so.

Why z = 3.3: with about 26 letters tested at once, it keeps the chance of naming
*any* letter when all are alike under 5 % (about 4 % in simulation; "merely above
average" would name one essentially always). With nothing changing and days that
wander, `change` spoke in 3.3 % of simulated week pairs.

**Each insight stands alone.** They are shown one at a time, so none may refer
to another ("those", "that"), and each states its own period (locked).

**Wording.** Every sentence lives in `insights_copy.rs`, states what it counted,
and never judges, advises, promises or points at a body part (a locked whole-word
scan covers every template and branch).

### `insights_seen.json`

```json
{ "version": 1, "earned": [ { "rule_id": "keys", "first_earned_at": 1796000000000, "seen_at": 1796000500000 } ] }
```

Rule ids and times only; unknown ids or fields refuse the file. A rule is recorded
the first time it speaks. `seen_at` is when **this** machine showed it. "New" is
only ever a rule speaking **now** with no `seen_at`, so nothing silent can be
anticipated. A rule that stops speaking just isn't listed; when it returns it is
not new again (and, because records are per rule, a different letter, pair or
week doesn't make it new either). Across machines the earned sets **union**,
earliest `first_earned_at` winning; `seen_at` never travels through an import. It
rides in backups (a restore replaces it); a bare ledger file carries none. Builds
before it ignore it.

## Where it lives and how it travels

- `~/.typeassist/stats_ledger.json` (honours `TYPEASSIST_DATA_DIR`); the engine is
  the only writer, on the 30 s learning cadence and on quit.
- It rides in the backup bundle. An older bundle with no ledger restores with none
  (restore is a true replace; **import is the merge**: the `import_stats` command
  takes a ledger file or a backup and reads only its ledger — no screen calls it
  yet).
- Before an import changes anything, the map and ledger are copied to
  `pre-import/<ms>/`. The app never prunes these; Delete everything removes them.
- Every import logs `IMPORT_DUMP` (rows read = added + raised + unchanged; counts
  folded = counts the rows called for; a mismatch changes nothing and logs
  `IMPORT_INTEGRITY_BROKEN`).
- It is in the data manifest, so **Delete everything** and the Privacy page cover it.
- It is reconciled against the capture funnel (`LEDGER_DUMP`; a gap logs
  `LEDGER_INTEGRITY_BROKEN`): this run's ledger `correct` / `miss` must equal the
  funnel's motor-map `kept` / `slip` (Principle #7).

## History

The ledger starts the day it is first written. Typing from before it existed has no
per-key rows and is not reconstructed — the honest consequence is that anything
built on it appears only as real typing accumulates.
