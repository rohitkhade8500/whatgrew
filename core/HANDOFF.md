# Core & Desktop M3 Handoff

Status: **M3 (folder attribution, session format v2) is implemented, verified on Windows (`x86_64-pc-windows-msvc`), and committed step-by-step in local git with zero remotes/pushes. All automated checks, the live CLI `--folder` run, and all 7 live UI flows passed.**

Scope for M3: `core/`, `tools/`, `desktop/`, `contracts/`, and `docs/session-contract.md`, plus authorized M3 owner/scope lines in `AGENTS.md` and `.agents/rules/whatgrew-core.md`. No files in `qa/`, `reviews/`, or `preview/` were edited (confirmed via git history). Regarding M2-3 in `reviews/m2.md`: this contributor did not create or edit `qa/lib/cases/record-args-cases.mjs`.

## M4 Progress log

- [x] Step 0 · Commit uncommitted `qa/` suite, update M4 ownership, add M4 progress log
- [x] Step 1 · Fix `reviews/m3.md` (M3-1, M3-2, M3-3 a–d) and rerun all checks (598 QA)
- [x] Step 2 · Windows NSIS installer (`tauri.conf.json`, icons, `tauri build`, silent install/launch/uninstall test)
- [x] Step 3 · Real 90 s demo recording (`%TEMP%\wg-demo-target`), `docs/demo/demo-session.json`, and real screenshots (`idle.png`, `recording.png`, `result.png`, `result-light.png`)
- [ ] Step 4 · Public repo files (`README.md`, `LICENSE`, `CONTRIBUTING.md`, `.github/workflows/ci.yml`)
- [ ] Step 5 · Final M4 handoff in `core/HANDOFF.md`

## M3 Progress log

- [x] Step 0 · Git init, M2 baseline commit (`e1508a8`), M3 ownership, fix M2-1 and M2-2 (`db95737`)
- [x] Step 1 · Contract v2 in `contracts/README.md` and measurement limits in `docs/session-contract.md` (`c475e7e`)
- [x] Step 2 · Core scanner, v2 replay/measure/JSON codec, scheduler, CLI `--folder`, and tests (`0d2cc4d`)
- [x] Step 3 · Desktop reader (`session.mjs`) v2 support and tests (`8d4fd30`)
- [x] Step 4 · Desktop UI (folder picker, scan status, "What grew" table, scan bands, v2 save/open) (`d08f86a`)
- [x] Step 5 · Windows checks, live CLI `--folder` run, live UI automation, and dark/light screenshots
- [x] Step 6 · Final M3 handoff in `core/HANDOFF.md`

## Files changed in M3

### Repository & governance
- `.gitignore` — ignores `target/`, `node_modules/`, `desktop/dist/`, `desktop/src-tauri/gen/`.
- `AGENTS.md` — updated owner lines for M3.
- `.agents/rules/whatgrew-core.md` — updated scope line for M3.

### Contracts & docs
- `contracts/README.md` — added full `Session format v2` specification, CLI `--folder` flag, static errors, summary math, and scan limits (v1 unchanged).
- `docs/session-contract.md` — documented honest v2 folder measurement limits (logical sizes, hard links, scan intervals, cloud-only exclusion).

### Core (`core/`, zero external dependencies)
- `core/src/error.rs` — added `FolderNotOnDrive`, `FoldersOverlap`, `FolderUnreadable`, and `TooManyFolders` static messages; updated `InvalidSchema` message to cover v1 or v2.
- `core/src/model.rs` — added v2 constants (`SCHEMA_VERSION_V2`, `MAX_FOLDERS`, `MAX_FOLDER_LABEL_CHARS`, `MAX_SCAN_ENTRIES`, `MAX_SCAN_DURATION_MS`, `SCAN_CANCEL_CHECK_INTERVAL`, `LOW_POINT_SCAN_DROP_BYTES`), `FolderObservation`, `FolderInput`, `FolderSummary`, `SessionInputV2`, `SessionSummaryV2`, `SessionResultV2`, `SessionInputDocument`, `SessionDocument`, and `validate_folder_label`.
- `core/src/measure.rs` — added `compute_session_v2`, `compute_session_document`, `compute_summary_v2` (exact integer midpoint comparison, tie-to-earlier, null propagation, `i128` signed arithmetic), and hand-calculated v2 unit tests.
- `core/src/json.rs` — added strict RFC 8259 v2 parser (`parse_session_document`, rejecting v1/v2 mixing, invalid labels, complete/bytes mismatch, unknown/duplicate fields), `serialize_session_result_v2`, `serialize_session_document`, and `serialize_session_input_document` (canonical input without `summary`).
- `core/src/folder.rs` — new portable iterative `FsFolderScanner` (no recursion, no symlink/junction/reparse-point traversal, no file opens/writes, cloud-only exclusion, entry/duration budgets, cancel check every 1,000 entries), `ValidatedFolder` (redacted `Debug`), `validate_watched_folders` / `validate_folders_for_drive`, `FolderScanner` and `ScanStatusObserver` traits, single-worker-thread `FolderScheduler`, real-disk tests (nested tree, entry budget, junction non-traversal, ACL-denied unreadable dir, overlap/prefix/volume/count validation), and cloud-attribute unit test.
- `core/src/record.rs` — added `record_session_with_folders` (start scan after baseline, low-point scan on >= 64 MiB new minimum when idle, end scan after final sample; Stop/finish wait within budget; cancel aborts immediately; non-blocking `try_recv()` keeps volume sampling unaffected).
- `core/src/platform/mod.rs`, `core/src/platform/windows.rs`, `core/src/platform/unsupported.rs` — added `GetVolumePathNameW` FFI inside `mod ffi`, `drive_volume_id`, `volume_id_for_path`, and `record_drive_with_folders` (non-Windows returns `None` / unsupported).
- `core/src/lib.rs` — added `replay_file_any`, `replay_bytes_any`, and re-exported v2/folder APIs (existing v1 APIs preserved).
- `core/src/main.rs` — `replay` accepts v1 and v2; `record` accepts repeatable `--folder <path>` up to 8 times with static privacy-safe errors; outputs v1 with 0 folders and v2 with 1–8 folders.
- `core/tests/recorder_fakes.rs` — added deterministic fake-scanner scheduler tests (`SyncedScanner` / `SyncedClock` verifying start, skip 63 MiB, trigger 64 MiB, trigger 128 MiB, end scan), prompt cancel during blocked scan, and empty-folder v1 output.

### Desktop (`desktop/`)
- `desktop/src/session.mjs` & `desktop/src/session.d.mts` — accepts v1 and v2; recomputes every folder summary field and `unexplained_final_bytes` with `BigInt`, rejects mismatches/overlaps/bad labels/`complete`-`bytes` mismatch, and computes merged `scanIntervals`.
- `desktop/test/session.test.mjs` — updated unsupported-version check from `2` to `3` (verifying version `2` without `folders` fails `/fields/`) and added v2 calculation, tie, null-propagation, and rejection tests.
- `desktop/src/format.mjs`, `desktop/src/format.d.mts`, `desktop/test/format.test.mjs` — added `formatSignedUsageGb` and tests.
- `desktop/src-tauri/src/controller.rs` — fixed M2-1 (spawn thread while holding state lock so `JoinHandle` is always stored before `cancel_and_wait`), added `ScanStatusEventPayload` / `ControllerEvent::ScanStatus` linearized with `emit_lock`, updated `RecorderFn` for folders and `SessionDocument`, and updated all 6 controller unit tests.
- `desktop/src-tauri/src/lib.rs` — fixed M2-2 (handle only `CloseRequested` and `ExitRequested`), added `WatchedFolderStore`, `pick_folder(drive)` (native dialog in Rust, returns `{ id, label }` only), `remove_folder(id)`, wired `start_recording` with `record_drive_with_folders` and `"recording-scan-status"`, and switched `open_session` / `save_session` to v1/v2 `replay_*_any` and `serialize_session_input_document` (never writing paths or `summary`). Added `saved_session_input_round_trips_v1_and_v2`.
- `desktop/src/components/SpaceChart.tsx` — added modular `MarkAreaComponent` to shade folder scan intervals and fixed fractional-second duplicate edge tick (M2-4).
- `desktop/src/App.tsx` — added Idle `"Watch folders (optional)"` with `Add folder` / `Remove`, Recording `"Measuring folders…"` / `"Finishing folder scan…"` status text, Result `"What grew"` table with `"Outside watched folders"` row and honest limits caption, shaded scan bands, and v1/v2 Save/Open support.

## Commands run and actual results

All commands ran on Windows (`x86_64-pc-windows-msvc`), with `WHATGREW_BIN` set to `core/target/debug/whatgrew.exe` for QA. PowerShell used `npm.cmd` due to script execution policy.

| Command | Result | Counts / details |
| --- | --- | --- |
| `cargo fmt --manifest-path core/Cargo.toml --check` | **Passed** | Exit 0 |
| `cargo clippy --manifest-path core/Cargo.toml --all-targets -- -D warnings` | **Passed** | Exit 0 |
| `cargo test --manifest-path core/Cargo.toml` | **Passed** | 61 passed, 0 failed, 0 ignored (28 lib + 4 bin + 24 `recorder_fakes` + 5 `replay_contract` + 0 doc-tests) |
| `cargo build --manifest-path core/Cargo.toml --bin whatgrew` | **Passed** | Exit 0 |
| `cargo fmt --manifest-path desktop/src-tauri/Cargo.toml --check` | **Passed** | Exit 0 |
| `cargo clippy --manifest-path desktop/src-tauri/Cargo.toml --all-targets -- -D warnings` | **Passed** | Exit 0 |
| `cargo test --manifest-path desktop/src-tauri/Cargo.toml` | **Passed** | 7 passed, 0 failed, 0 ignored (6 `controller::tests` + 1 `saved_session_input_round_trips_v1_and_v2`) |
| `npm.cmd run build` (in `desktop/`) | **Passed** | `tsc --noEmit` exit 0; Vite built `dist/index.html` (0.39 kB), CSS (12.33 kB), JS (750.36 kB / 245.21 kB gzip; chunk >500 kB warning due to ECharts) |
| `node --test desktop/test/session.test.mjs desktop/test/format.test.mjs tools/test/live-checks.test.mjs` | **Passed** | 21 passed, 0 failed, 0 skipped (8 session + 6 format + 7 live-checks) |
| `node --test qa/acceptance/replay.test.mjs` | **Passed** | 427 passed, 0 failed, 0 skipped |
| `node tools/check-core.mjs` | **Passed** | Exit 0; 25 observations (v1 unchanged) |

### Live CLI v2 run (1 run, temp folder under `%TEMP%`, cleaned up)
- Status: **Pass** (`version=2`)
- Samples: **16**
- Folder observations: **2** (start + end scans)
- Note: a follow-up check piping PowerShell 5.1 `Set-Content -Encoding UTF8` into `whatgrew replay` exited `1` because PowerShell 5.1 writes a UTF-8 BOM, which the strict parser rejects by design. Saved files from Rust (`save_session`) and CLI stdout have no BOM and round-trip cleanly.

### Live UI automation on the real `WhatGrew` window
Both `C:` and `D:` are fixed local drives (`DriveType = 3`) on this machine; no files were written to `D:`. All temporary folders and JSON files were deleted afterward.

- **Add folder:** passed (displayed base label only; no path leaked).
- **Overlapping folder rejected:** passed (`"Watched folders overlap"` banner shown; list stayed at 1 folder).
- **Folder on another drive (`D:`) rejected:** passed (`"Folder is not on the recorded drive"` banner shown; list stayed at 1 folder).
- **15 s v2 recording & `"What grew"` table:** passed (Result displayed folder row, `"Outside watched folders"` row, shaded scan bands on chart, honest caption, zero path/host/volume leaks).
- **Save and reopen v2 session:** passed (saved JSON had `version=2`, `2` observations, no full path, no `summary`; reopening loaded the matching Result and `"What grew"` table).
- **Stop during scan:** passed (30 s run stopped immediately after start; finished with valid Result screen, `"What grew"` table, and shaded start scan band).
- **Discard during scan:** passed (confirmation dialog opened and returned cleanly to Idle).
- **Close window:** passed (`WM_CLOSE` exited cleanly with no leftover process).
- **Themes inspected via screenshots:** Dark theme captured directly from native WebView2 via `PrintWindow` across Idle, overlap error, cross-drive error, v2 Result, reopened v2 Result, and Stop Result. Light theme captured via headless Edge rendering the built `desktop/dist` bundle (with dark media disabled in an in-memory HTTP server so OS theme settings were left untouched); Light-theme Idle contrast checked cleanly.

## v2 contract summary

- Recording with 0 watched folders outputs v1 unchanged; 1–8 watched folders outputs v2. `replay` accepts both.
- v2 input adds `folders` (`1..=8` entries of `{ label, observations }`); labels are 1–64 Unicode chars, base name only (no path separators, `:`, control chars, `.` or `..`).
- Observations (`1..=10,000` per folder) carry `{ started_ms, finished_ms, bytes, files, unreadable_dirs, cloud_only_files, complete }`, ordered and non-overlapping (`obs[i].started_ms >= obs[i-1].finished_ms`), with `bytes === null` iff `complete === false`.
- v2 summary adds `folders: [{ peak_change_bytes, final_change_bytes }]` (growth is positive: `current - first`; `peak_change_bytes` picks the complete observation with midpoint closest to `peak_at_ms` using exact `|(started + finished) - 2 * peak_at_ms|`, earlier wins ties) and `unexplained_final_bytes = net_bytes - sum(final_change_bytes)` (null if `net_bytes` or any folder final change is null).

## Known limits

- Folder sizes are logical file sizes (`metadata.len()`), not allocated disk clusters.
- Hard links (such as `pnpm` stores) may be counted more than once across directory entries.
- Scans take time, so folder observations represent intervals (`started_ms..=finished_ms`) rather than a single instant.
- Symlinks, junctions, and all Windows reparse points are skipped and never followed.
- Cloud-only / offline placeholders (`0x400000`, `0x40000`, `0x1000`) are counted in `cloud_only_files` and excluded from `bytes` (not counted in `files`).
- Each scan is capped at `2,000,000` entries and `60 s`; exceeding either marks the observation incomplete (`bytes: null`).
- Cross-platform volume-lookup (`volume_id_for_path`) is Windows-only for M3; macOS and Linux return `None` (`FolderNotOnDrive`) while v2 replay works on all OSes.
- Light-theme ECharts canvas Result view (shaded scan bands and table) was not captured on native WebView2 because the host OS is set to Dark mode.
- Vite still emits the single-chunk >500 kB warning (`750.36 kB` / `245.21 kB` gzip) because of ECharts.

## Open questions for Kiro

1. **v2 `files` count vs `cloud_only_files`:** Currently `cloud_only_files` are excluded from both `bytes` and `files`. Confirm whether `files` should stay "measured local files" or mean "all files including cloud-only placeholders".
2. **Duplicate `label` values across non-overlapping folders:** Two distinct folders on the same drive (e.g. `foo\logs` and `bar\logs`) can both have label `"logs"`. Both are allowed today (keyed by internal canonical path, rendered with React index key). Confirm whether disambiguating labels is desired in M4.
3. **End scan after `DriveLost` / wall-clock jump:** Today, exiting the volume loop after a non-cancelled stop triggers an end scan within budget before computing v2. Confirm whether `DriveLost` should skip the end scan instead (emitting an incomplete observation) to avoid probing a failing drive.
4. **Drive-dropdown switch after picking folders:** `start_recording` re-validates stored folder paths against the selected drive and rejects mismatches with `"Folder is not on the recorded drive"`. Confirm whether switching the dropdown should instead auto-clear the folder list.
5. **M3 QA handoff (`qa/`):** Note M2-3 (`qa/HANDOFF.md` out of date for the 9 `record-args` tests) remains for the QA owner.

## Recommended v2 QA fixtures for Sonnet

1. **Valid v2 calculation:** 2 folders matching exact volume net (`unexplained_final_bytes == "0"`).
2. **Valid v2 positive & negative unexplained:** folder shrinks (`final_change_bytes < 0`), unexplained > 0, and over-attributed case (`unexplained_final_bytes < 0`, e.g. hard links / moves).
3. **Midpoint tie-breaking:** exact even-sum tie and odd-sum half-ms tie (`[0,1]` vs `[1,2]` around `peak_at_ms = 1`) — earlier observation wins.
4. **Incomplete propagation:** first observation incomplete (peak, final, unexplained all `null`); middle observation incomplete (skipped for peak midpoint); last observation incomplete (peak computed, final & unexplained `null`); `net_bytes` null with complete folders (`unexplained_final_bytes` null).
5. **Cloud-only & unreadable counts:** `complete: true` with `cloud_only_files > 0` accepted; `complete: false` with `unreadable_dirs > 0` and `bytes: null` accepted.
6. **Precision & limits:** `u64::MAX` / `0` folder swings (`±18446744073709551615`), 8 folders exact accepted, 1 observation per folder accepted, adjacent non-overlapping intervals (`finished_ms == next.started_ms`) accepted, reordered JSON keys accepted.
7. **Invalid v2 rejections:** version `2` without `folders`, version `1` with `folders`, `0` or `9` folders, `0` observations, overlapping intervals (`started_ms < prev.finished_ms`), `started_ms > finished_ms`, `complete: true` with `bytes: null`, `complete: false` with non-null `bytes`, invalid labels (empty, 65 chars, `.`, `..`, `/`, `\`, `:`, control char), unknown/duplicate fields in folder or observation objects, non-canonical `bytes` strings, and privacy canaries in invalid labels / unknown keys (must never be echoed on stderr).
8. **CLI `--folder` argument validation (process-level, safe):** 9 `--folder` flags (`"Too many folders"`), empty `--folder ""` (`"Folder could not be read"`), missing `--folder` value (`Invalid command arguments`), never echoing synthetic canary paths.
