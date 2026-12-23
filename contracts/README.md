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

## Session format v3

v1 and v2 remain valid and unchanged. Do not migrate old data or infer allocated bytes from a v2 file. `replay` accepts v1, v2, and v3 portably with no OS disk probes. On Windows, new `record` runs with no watched folders still emit v1, and new `record` runs with 1 to 8 watched folders emit v3. Existing `--drive`, `--seconds`, and repeatable `--folder` CLI flags remain unchanged.

### v3 input

v3 input has exactly five required fields (bounded to 2 MiB total; reject unknown and duplicate fields):

1. `version`: number `3`. A v2-shaped object with only `version` changed to `3` is rejected.
2. `folder_metric`: exact string `"allocated_unique"`. Reject any other value or type, and reject `folder_metric` on v1/v2 inputs.
3. `samples`: identical rules to v1/v2 (2 to 10,000 samples, `elapsed_ms` strictly increasing from `0`, valid baseline).
4. `folders`: array of 1 to 8 entries using the same `label` and observation object fields and invariants as v2 (`started_ms <= finished_ms`, non-overlapping ordered intervals, `bytes` is `null` iff `complete` is `false`, `complete: true` requires `unreadable_dirs == 0`).
   - Every folder's `observations` array must have the exact same nonzero length (`1..=10,000`) as `watched_allocated_bytes`.
   - For each folder observation, `bytes` and `files` count each local file identity once **within that folder root** using Windows-reported allocation size (`FileStandardInfo.AllocationSize`). A file hard-linked into two watched roots may appear in both folder rows.
5. `watched_allocated_bytes`: array of per-batch deduplicated union totals (`canonical unsigned decimal u64 string` or `null`), indexed in the same order as each folder's `observations` (length `1..=10,000`, equal to every folder's `observations.length`). Reject `watched_allocated_bytes` on v1/v2 inputs.
   - Each batch `k` counts each local file identity **once across all watched roots in that batch**. Root order does not change a stable result, and shared bytes are never assigned arbitrarily to the first folder.
   - If any folder `i` has `folders[i].observations[k].complete === false`, then `watched_allocated_bytes[k]` must be `null`.
   - If all folders in batch `k` have `complete === true`, then `watched_allocated_bytes[k]` must be a canonical unsigned decimal `u64` string satisfying:
     $$\max_i(\text{folders}[i].\text{observations}[k].\text{bytes}) \le \text{watched\_allocated\_bytes}[k] \le \sum_i(\text{folders}[i].\text{observations}[k].\text{bytes})$$
     evaluated in wide integer arithmetic (`u128` / `BigInt`). Reject values outside this interval and reject `null` when all folders in batch `k` are complete.
   - If identity, allocation, overflow, or the batch deduplication budget makes a union unreliable during recording, the recorder marks the affected scan incomplete and emits `null` for that batch's union total (never a best guess).

### v3 output and summary

v3 output has exact fields `version` (`3`), `folder_metric` (`"allocated_unique"`), `samples`, `folders`, `watched_allocated_bytes` (all five input fields preserved verbatim), and `summary`. Saved input files omit `summary` and preserve the five input fields verbatim.

v3 `summary` keeps all v2 summary keys and volume calculations (`peak_bytes`, `peak_at_ms`, `net_bytes`, `returned_bytes`, `incomplete` reflecting volume samples only, and `folders[i]` with midpoint selection and earlier tie-break), adds `watched_final_change_bytes`, and defines `unexplained_final_bytes` against the union total:

| Field | Type | Calculation |
| --- | --- | --- |
| `watched_final_change_bytes` | signed decimal string or null | `watched_allocated_bytes[last] - watched_allocated_bytes[0]`. `null` if either baseline or final union is `null`. |
| `unexplained_final_bytes` | signed decimal string or null | `net_bytes - watched_final_change_bytes`. `null` if `net_bytes` is `null` or `watched_final_change_bytes` is `null`. |

Use wide signed integer arithmetic (`i128` / `BigInt`) and canonical decimal output. Do not sum independently selected per-folder peaks into a simultaneous total.

### v3 Windows measurement and error accounting (recorder behavior)

- Opens metadata-only handles (`desiredAccess = 0`, `FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE`, `FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS`, RAII `CloseHandle`). Never reads file contents, writes, follows redirects, hydrates cloud files, or recurses into unknown reparse points.
- Uses `FileStandardInfo` for allocation size and link count, and `FileIdInfo` (volume serial + full 128-bit file ID) on the same handle when identity is needed (`number_of_links > 1`; single-link fast path skips the dedup table). File identities stay in memory only and are never logged or saved.
- Uses directory-entry metadata and reparse tags (`WIN32_FIND_DATAW.dwReserved0`) to distinguish recognized cloud placeholder tags (`IO_REPARSE_TAG_CLOUD`..=`CLOUD_F`, `(tag & 0xFFFF_0FFF) == 0x9000_001A`) from symlinks, junctions, name-surrogate redirects, and unknown reparse points before skipping. Never treats `0x40000` (`FILE_ATTRIBUTE_EA` vs `FILE_ATTRIBUTE_RECALL_ON_OPEN`) from `FileBasicInfo` as recall-on-open.
- Deduplicates within each folder and across all roots per scheduled batch; resets state between batches with an explicit memory cap (`1,000,000` multi-link identities per batch). Treats inconsistent allocation sizes for the same identity within a batch, `number_of_links == 0`, negative allocation, overflow, and identity/metadata failures conservatively as incomplete (`bytes: null`, union `null`). Never substitutes logical length, cluster rounding, zero, or paths.
- Only actual directory-open / directory-enumeration failures increment `unreadable_dirs`. Timeouts, worker loss, metadata errors, budget exhaustion, dedup overflow, and drive loss/identity change mark scans incomplete with their real `unreadable_dirs` count (including `0`).

### Cross-platform recording targets (M7)

- Windows keeps `record --drive <X:> --seconds <1..300> [--folder <path>]...`.
- Linux and macOS support `record --volume <absolute-local-path> --seconds <1..300> [--folder <path>]...`. The selected path chooses its containing local filesystem only and never authorizes scanning that path.
- Reject wrong-platform, conflicting (`--drive` and `--volume`), duplicate, missing, or unsupported filesystem targets before recording. No v4 format, fabricated drive letter, or serialized OS field is introduced: volume-only sessions emit v1 and watched-folder sessions emit v3 (`allocated_unique`).
- On Windows, directories carrying `FILE_ATTRIBUTE_OFFLINE`, `FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS`, or directory-entry `FILE_ATTRIBUTE_RECALL_ON_OPEN` (with or without a cloud reparse tag) are never queued or enumerated; affected scans are marked incomplete with `bytes: null`, `union_bytes: null`, and their real `unreadable_dirs` / `cloud_only_files` counts. `0x40000` from `FileBasicInfo` remains treated as `FILE_ATTRIBUTE_EA`.
- On Linux and macOS, regular-file allocated bytes are computed from checked `st_blocks * 512`, deduplicated by `(device, inode)` within each root and independently across roots per batch. Symlinks, special files (FIFOs, sockets, devices), nested mounts (including Linux same-device bind mounts via `statx` mount ID), and macOS `SF_DATALESS` items are never opened or traversed.
