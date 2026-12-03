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
  "stats_version": 1,
  "rows": [
    {
      "date": "2026-12-01",
      "device": "7f3a9c1e5b2d4a60",
      "keys": {
        "i": { "correct": 412, "miss": { "o": 9, "u": 2 }, "transposition": 3 },
        "o": { "correct": 380, "miss": { "i": 6 }, "adjacent_substitution": 4 }
      }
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

Zero fields are omitted. All counts are non-negative integers.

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
  person sums every device's rows for the same date. Nothing is ever overwritten.

## What a capture must supply

For each word the person types and keeps or corrects, per intended key: whether it
came out right, or which key it landed on instead, and (for a slip with a clean
single-motor shape) that shape. Plus the local date and a device id. Everything
else about how a capture works is its own business.

## Merging (step 2 of the stats work — not built yet)

Two machines' files merge by **union on `(date, device)`**, idempotently: applying
the same file twice changes nothing, and no merge ever lowers a count. The decayed
motor map is never merged directly; it is rebuilt from the merged ledger.

## Where it lives and how it travels

- `~/.typeassist/stats_ledger.json` (honours `TYPEASSIST_DATA_DIR`); the engine is
  the only writer, on the 30 s learning cadence and on quit.
- It rides in the backup bundle (envelope `schema_version` 3). An older bundle with
  no ledger restores with none (restore is a true replace).
- It is in the data manifest, so **Delete everything** and the Privacy page cover it.
- It is reconciled against the capture funnel (`LEDGER_DUMP`; a gap logs
  `LEDGER_INTEGRITY_BROKEN`): this run's ledger `correct` / `miss` must equal the
  funnel's motor-map `kept` / `slip` (Principle #7).

## History

The ledger starts the day it is first written. Typing from before it existed has no
per-key rows and is not reconstructed — the honest consequence is that anything
built on it appears only as real typing accumulates.
