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
