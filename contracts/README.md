# WhatGrew session format v1

This is the interface between Helium's Rust library, the independent acceptance suite and the Codex desktop client. [Measurement definitions](../docs/session-contract.md) apply. The first milestone observes **one local volume**. Folder attribution comes later.

## Commands for the first milestone

From the WhatGrew project root, run these commands after Helium builds the Rust crate.

```powershell
cargo run --quiet --manifest-path core/Cargo.toml --bin whatgrew -- replay contracts/export.input.json
cargo run --quiet --manifest-path core/Cargo.toml --bin whatgrew -- record --drive C: --seconds 15
```

- `replay` uses the supplied JSON file only. It does not query the OS for disk measurements, wait between samples, or guess missing values.
- `record` is the Windows pilot. Accept a local fixed drive letter followed by a colon (local fixed as reported by Windows; external disks that Windows reports as fixed are accepted; disconnection ends the session). Normalize to an absolute drive root internally. Reject paths, shares and drives Windows does not report as fixed. Accept an integer from 1 through 300 seconds. Take an immediate baseline, sample approximately once a second and take a final observation at the deadline. Use actual elapsed milliseconds, not a synthetic list of ticks. Stop after the requested interval or on cancellation. No writes to the watched volume by the recorder, cleanup, directory enumeration, elevation, network work or background service. The build itself creates normal build artifacts.
- On success, write one JSON object to stdout, with no banners. A valid session with missing data is a success with `incomplete: true`. Invalid input, unsupported platform for live recording, cancellation or failure to establish a baseline must return nonzero with empty stdout and a short classification on stderr. Omit paths, identifiers, command lines and raw OS error strings. Non-Windows systems must still support replay.

Early Stop (library only) is distinct from cancel. In the CLI, cancellation (including the first Ctrl+C or Ctrl+Break; a second signal lets the OS terminate the process) aborts the recording, discards collected samples, writes nothing to stdout and exits nonzero. In-process library callers may instead request an early Stop through a separate token (`record_drive_with_stop` / `record_session_with_stop`): the recorder immediately takes one final observation through the normal read path, appends it, computes the summary as usual and returns a normal session where `incomplete` still means only that at least one sample is `null`.

## Input and output

The [input example](export.input.json) has exactly two fields. `version` is the number 1. `samples` contains 2 to 10,000 observations. Bound replay input to 2 MiB. Reject unknown fields.

Each sample has exactly two fields.

- `elapsed_ms` is a nonnegative integer between 0 and 9,007,199,254,740,991 inclusive. It starts at zero and increases strictly.
- `available_bytes` is a canonical unsigned decimal string in the u64 range, or JSON `null` for an unavailable reading. The first observation must be valid. Reject whitespace, sign prefixes, leading zeroes except "0", fractions and scientific notation in byte strings. This preserves byte precision across Rust and JavaScript.

The successful result has exactly three fields. They are `version`, `samples` and `summary`. Preserve all replay samples as given. Live output uses the same sample format. The [reference summary](export.summary.json) contains exactly these fields.

| Field | Type | Calculation |
| --- | --- | --- |
| `peak_bytes` | unsigned decimal string | Baseline minus minimum valid available bytes, including baseline |
| `peak_at_ms` | integer | Earliest time of that minimum |
| `net_bytes` | signed decimal string or null | Baseline minus final reading. Use null if the last reading failed. |
| `returned_bytes` | unsigned decimal string or null | Final reading minus minimum. Use null if the last reading failed. |
| `incomplete` | boolean | True if any sample is missing |

Use signed wide arithmetic for subtraction. Decimal output is canonical, so zero is `"0"`. Missing intermediate samples break the line on the chart, even if the end is valid. For the live pilot, on a missed one-second tick due to a long wait, add a null marker at the first missed deadline before the next measured point. On an identity change or loss of the drive, append a null end marker and stop. Never blend two volumes. A temporary read failure with confirmed identity can recover on the next tick. Keep detailed reasons inside the recorder until the format evolves.

## Integration check

`node --test desktop/test/session.test.mjs` runs before Rust is available. Later, `node tools/check-core.mjs` runs the Rust replay command and sends its output through the same desktop reader. The checked-in result is independently specified. `node tools/check-core.mjs --live C:` also records for 15 seconds on Windows and reports coverage without printing raw device identifiers. No live recording runs by default.

## Session format v2

v1 remains valid and unchanged. `replay` accepts both v1 and v2. A `record` run with no watched folders still outputs v1; a `record` run with 1 to 8 watched folders outputs v2.

### CLI flag for folder attribution

```powershell
whatgrew record --drive C: --seconds 15 --folder "C:\path\to\watch"
```

- `--folder <path>` is optional and repeatable up to 8 times.
- Folder paths are validated locally and never echoed in errors or written into session JSON.
- Each watched folder must be an existing non-reparse-point directory on the recorded fixed volume, and no watched pair may overlap (normalized case-insensitive canonical paths).
- Static error classifications: `"Folder is not on the recorded drive"`, `"Watched folders overlap"`, `"Folder could not be read"`, `"Too many folders"`.

### v2 input

v2 input has the v1 fields (`version: 2`, `samples`) plus `"folders"`, bounded to 2 MiB total with unknown and duplicate fields rejected:

- `folders`: array of 1 to 8 folder objects. Each object has exactly two fields:
  - `label`: string of 1 to 64 Unicode characters holding the folder's own name only (never a path; reject empty strings, control characters, `/`, `\`, `:`, NUL, `.` and `..`).
  - `observations`: array of 1 to 10,000 folder observation objects.
- Each observation object has exact fields:
  - `started_ms`: integer in `0..=9,007,199,254,740,991`
  - `finished_ms`: integer in `0..=9,007,199,254,740,991`, with `started_ms <= finished_ms`
  - `bytes`: canonical unsigned decimal `u64` string or `null`
  - `files`: integer in `0..=9,007,199,254,740,991` (measured local files only; cloud-only placeholders are excluded from both `files` and `bytes`)
  - `unreadable_dirs`: integer in `0..=9,007,199,254,740,991`
  - `cloud_only_files`: integer in `0..=9,007,199,254,740,991`
  - `complete`: boolean
- Observations within each folder are ordered by `started_ms` and must not overlap (`obs[i].started_ms >= obs[i - 1].finished_ms`).
- `bytes` is `null` if and only if `complete` is `false`.
- An observation with `complete: true` must have `unreadable_dirs == 0` (reject otherwise).

### v2 output and summary

v2 output has exact fields `version` (`2`), `samples`, `folders` (preserved as given), and `summary`.

v2 `summary` contains all v1 summary fields unchanged (`peak_bytes`, `peak_at_ms`, `net_bytes`, `returned_bytes`, `incomplete`, where `incomplete` still reflects only whether any volume sample is `null`), plus:

| Field | Type | Calculation |
| --- | --- | --- |
| `folders` | array | One entry per input folder, in the same order |
| `folders[i].peak_change_bytes` | signed decimal string or null | `obs.bytes - first.bytes` for the `complete` observation whose midpoint is closest to `peak_at_ms` (compared via exact `|(started_ms + finished_ms) - 2 * peak_at_ms|` in wide integer math; earlier observation wins ties). `null` if the first observation is incomplete or no observation is complete. |
| `folders[i].final_change_bytes` | signed decimal string or null | `last.bytes - first.bytes`. `null` if the first or last observation is incomplete. |
| `unexplained_final_bytes` | signed decimal string or null | `net_bytes - sum(folders[i].final_change_bytes)`. `null` if `net_bytes` is `null` or any `final_change_bytes` is `null`. |

Growth is positive for `peak_change_bytes` and `final_change_bytes` (`current - first`). Use wide signed integer arithmetic (`i128` / `BigInt`) and canonical decimal output (`"0"` for zero, `"-"` only for negative nonzero values).

### Folder scan limits (recorder behavior)

- Iterative walk only (no recursion), never follows symlinks, junctions, or any reparse point, and never reads file contents or writes; opens metadata-only handles to get current sizes.
- Files marked with `FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS` (`0x400000`), `FILE_ATTRIBUTE_RECALL_ON_OPEN` (`0x40000`), or `FILE_ATTRIBUTE_OFFLINE` (`0x1000`) are counted in `cloud_only_files`, and excluded from both `files` and `bytes` (`files` counts measured local files only).
- Unreadable directories are counted in `unreadable_dirs`; an observation is `complete: true` only when `unreadable_dirs == 0` and the scan finishes within budget (2,000,000 entries and 60 seconds per scan; cancelled every 1,000 entries).
- Scheduling runs on one scanner worker thread separate from volume sampling: start scan after the volume baseline, a low-point scan when free space hits a new minimum at least 64 MiB below the previous low-point trigger while no scan is in flight, and an end scan after the final volume observation. Stop and normal finish wait for the end scan within its budget; cancel aborts everything. If the volume loop ends abnormally (`IdentityChanged`, `DriveLost`, or a wall-clock jump), any in-flight scan is cancelled, no end scan is started, and one incomplete observation is appended per folder at the final volume timestamp.
