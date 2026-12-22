# Core M1 Handoff

Status: **M1 checks passed on Windows, including all 418 QA acceptance tests (0 skipped) and one live 15-second `C:` recording.**

Scope for this pass: `core/`, `tools/`, `contracts/README.md`, plus the authorized ownership/scope line updates in `AGENTS.md` and `.agents/rules/whatgrew-core.md`. No files in `qa/`, `reviews/`, `preview/`, or `desktop/` were edited.

## M3 Progress log

- [x] Step 0 · Git init, M2 baseline commit, M3 ownership, fix M2-1 and M2-2
- [x] Step 1 · Contract v2 in `contracts/README.md` and measurement limits in `docs/session-contract.md`
- [x] Step 2 · Core scanner, v2 replay/measure/JSON codec, scheduler, CLI `--folder`, and tests
- [x] Step 3 · Desktop reader (`session.mjs`) v2 support and tests
- [x] Step 4 · Desktop UI (folder picker, scan status, "What grew" table, scan bands, light/dark screenshots)
- [ ] Step 5 · Windows checks, live CLI `--folder` run, and live UI automation
- [ ] Step 6 · Final M3 handoff in `core/HANDOFF.md`

## Progress log

- [x] Step 1 · Toolchain and first compile (F1)
- [x] Step 2 · Review fixes in `core/` (F9, F6, F4, F3, F5, F7, F8)
- [x] Step 3 · `tools/` live checks and build safety (F2, F10)
- [x] Step 4 · Full M1 sequence on Windows and single live `C:` run
- [x] Step 5 · Rewrite `core/HANDOFF.md` with final results

## Status of findings F1–F10

F11 (QA `record`-argument process tests) is owned outside this assignment and was left untouched.

| ID | Status | Summary & verification test(s) |
| --- | --- | --- |
| F1 | **Fixed** | Toolchain verified (`cargo 1.100.1`, `rustc 1.100.1`, default target `x86_64-pc-windows-msvc`, `rustfmt`, `clippy`, Visual Studio 2022 Build Tools C++, Windows SDK `10.0.26100.0`). Generated `core/Cargo.lock`, clean `fmt`, clean `clippy -D warnings`, built `whatgrew.exe`, and ran the full M1 sequence. During the first test run, `json::tests::rejects_bom_duplicate_keys_unknown_fields_and_trailing_data` caught a trailing-comma error classification bug in `core/src/json.rs` (`InvalidSchema` instead of `InvalidJson`), which was fixed. |
| F2 | **Fixed** | Extracted pure live-validation helpers into `tools/live-checks.mjs` and wired `tools/check-core.mjs` to read `fs.statfsSync(..., { bigint: true })` (`bavail * bsize`) before and after recording. Enforces baseline within `[min(before, after) - T, max(before, after) + T]` (default `T = 512 MiB`, override `WHATGREW_LIVE_TOLERANCE_BYTES`), consecutive gaps in `500..=2000` ms (exact `1000` ms gaps accepted), sample count `14..=18`, duration `14500..=18000` ms, and `incomplete === false`. Verified by `tools/test/live-checks.test.mjs` (6 tests: exact 1000 ms plausible session passes, +5 GiB / -5 GiB baseline fails, 3000 ms gap fails, <500 ms gap fails, count/duration/incomplete checks enforced, bigint helpers/parser validated) and by the live run below. |
| F3 | **Fixed** | (a) `handle_ctrl_event` / `ctrl_handler` in `core/src/platform/windows.rs` returns `TRUE` only on the first `CTRL_C_EVENT` or `CTRL_BREAK_EVENT` and returns `FALSE` once `CTRL_CANCELLED` is already set (or for other control events). Verified by `platform::windows::ffi::tests::ctrl_handler_returns_true_once_then_false`. (b) Added `ThreadedVolumeProvider` in `core/src/record.rs`, running probes on one long-lived worker thread over `std::sync::mpsc` with `<= 50 ms` `recv_timeout` slices checking cancellation between slices, no locks held across probes, no `join()` on drop, and injectable timeout (`DEFAULT_PROBE_TIMEOUT = 10 s`). Timeout ends with one `null` end marker and stops (skips slow-read marker on fatal read errors). Cancellation during a blocked baseline or sample read returns `Err(CoreError::Cancelled)` within 1 s (in practice ~50–65 ms). Verified by `blocking_sample_probe_cancels_within_one_second`, `blocking_baseline_probe_cancels_within_one_second`, `blocking_probe_past_timeout_ends_with_single_null_marker`, and `blocking_probe_timeout_with_late_sample_clock_emits_only_one_null_marker`. |
| F4 | **Fixed** | Moved baseline, sample, and identity-recheck decision logic into portable `core/src/platform/volume_logic.rs` (`CheckedVolumeProvider<S>` generic over `pub(super) trait VolumeSyscalls` with `drive_is_fixed`, `volume_name`, `free_bytes_for_caller`). `core/src/platform/windows.rs` retains only `Win32Syscalls` FFI and `ConsoleCtrlGuard`; all `unsafe` stays inside `mod ffi`. Verified on every OS by `platform::volume_logic::tests::sample_decision_table_covers_every_branch` and `platform::volume_logic::tests::baseline_decision_table_covers_every_branch` (covering every branch listed in F4). |
| F5 | **Fixed** | Added separate library-only early `Stop` API (`StopSignal`, `StopToken`, `record_session_with_stop`, `record_drive_with_stop`). `Stop` takes one final observation immediately through the normal read path, appends it, and computes the summary normally (`incomplete` still means only that some sample is `null`). CLI remains cancel-only (Ctrl+C aborts with empty stdout and nonzero exit). `contracts/README.md` updated with a short Stop-versus-cancel paragraph. Verified by `stop_after_second_tick_takes_final_observation_and_finishes` and `stop_preserves_incomplete_flag_and_cancel_takes_precedence`. |
| F6 | **Fixed** | `core/src/record.rs` skips emitting the slow-read `null` marker when `next_deadline_ms == end_ms` (as well as on `early_stop` or fatal `DriveLost`/`IdentityChanged`). Verified by `slow_final_read_does_not_add_null_marker` (`SlowReadClock` with `[1500]` on a 1 s recording produces `[0: value, 2500: value]` and `incomplete == false`). |
| F7 | **Fixed** | Added `wall_ms(&self) -> Result<u64, CoreError>` to `Clock` (`SystemTime`-based in `MonotonicClock`). On each tick wake and after non-fatal reads, if `|wall_delta - mono_delta| > 2 * SAMPLE_INTERVAL_MS` or `wall_ms()` returns an error, appends a `null` end marker and stops as for drive loss. Verified by `wall_clock_jump_or_error_ends_session_with_null_marker` (forward +60 s jump, backward -60 s jump, and `SystemTime` error) and `wall_clock_drift_equal_to_two_intervals_is_allowed`. |
| F8 | **Fixed** | Retained `GetDriveTypeW == DRIVE_FIXED` as the M1 rule and updated `contracts/README.md` to state: local fixed as reported by Windows; external disks that Windows reports as fixed are accepted; disconnection ends the session. |
| F9 | **Fixed** | `replay_file` in `core/src/lib.rs` rejects any non-regular file (`!metadata.is_file()`) with `CoreError::InputUnreadable`. Verified by `rejects_null_device` in `core/tests/replay_contract.rs` (`"NUL"` on Windows, `"/dev/null"` elsewhere). |
| F10 | **Fixed** | `tools/check-core.mjs` builds once with `spawnSync('cargo', ['build', '--manifest-path', 'core/Cargo.toml', '--bin', 'whatgrew'], { stdio: 'ignore' })` without a shell, printing only `"Rust build failed. Run cargo build to see details."` and exiting `1` on build failure. Runs `WHATGREW_BIN` (or `core/target/debug/whatgrew.exe`) directly without a shell and prints only the binary's own static stderr on nonzero exit. No dedicated failing-build or path-printing-stub subprocess test was run for `check-core.mjs`; verified by code inspection. |

## `fs.statfsSync` Windows verification (F2)

Confirmed directly from the upstream `libuv/libuv` `v1.x` source (`src/win/fs.c`, function `fs__statfs`):

- On Windows, `uv_fs_statfs` calls `NtQueryVolumeInformationFile` with `FileFsFullSizeInformation` (`FILE_FS_FULL_SIZE_INFORMATION`).
- `f_bsize` is set to `(uint64_t)info.SectorsPerAllocationUnit * info.BytesPerSector` (with `f_frsize = f_bsize`).
- `f_blocks` is `info.TotalAllocationUnits.QuadPart`.
- `f_bfree` is `info.ActualAvailableAllocationUnits.QuadPart`.
- `f_bavail` is `info.CallerAvailableAllocationUnits.QuadPart`.

Therefore `bavail * bsize` from `fs.statfsSync('C:\\', { bigint: true })` is the caller-available free space (quota-aware, in allocation-unit multiples).

## Files changed

- `AGENTS.md` — updated owner lines only.
- `.agents/rules/whatgrew-core.md` — updated scope line only.
- `contracts/README.md` — updated `DRIVE_FIXED` wording (F8) and added Stop-versus-cancel paragraph (F5).
- `core/Cargo.lock` — generated by Cargo during first build/test (zero external dependencies).
- `core/src/lib.rs` — `!metadata.is_file()` check (F9); re-exported Stop and threaded-probe APIs.
- `core/src/json.rs` — fixed trailing-comma error classification in `parse_samples_array` to return `CoreError::InvalidJson`.
- `core/src/record.rs` — `StopSignal` / `StopToken` / `record_session_with_stop` (F5), `ThreadedVolumeProvider` / `DEFAULT_PROBE_TIMEOUT` (F3), `Clock::wall_ms` sleep/error detection (F7), skipped slow-read marker at `end_ms` / `early_stop` / fatal read errors (F6, F3, F5), and cancellation check before propagating baseline errors (F3).
- `core/src/platform/mod.rs` — wired portable `volume_logic` module (`#[cfg(any(windows, test))]`) and re-exported `record_drive_with_stop`.
- `core/src/platform/volume_logic.rs` — new portable `VolumeSyscalls` trait, `CheckedVolumeProvider<S>`, and table tests covering every branch (F4).
- `core/src/platform/windows.rs` — `handle_ctrl_event` single-catch `ctrl_handler` with test (F3a), `Win32Syscalls` FFI-only implementation (F4), `ThreadedVolumeProvider` wrapping (F3b), and `record_drive_with_stop` (F5).
- `core/src/platform/unsupported.rs` — added `record_drive_with_stop` (F5).
- `core/tests/replay_contract.rs` — added `rejects_null_device` (F9).
- `core/tests/recorder_fakes.rs` — added `wall_ms` to fake clocks and added regression tests for F3, F5, F6, and F7.
- `tools/live-checks.mjs` — new pure live-session assertion helpers (F2).
- `tools/check-core.mjs` — separated `cargo build` (redacted failure output), direct binary invocation, and statfs-backed live checks (F2, F10).
- `tools/test/live-checks.test.mjs` — new Node built-in unit tests for `live-checks.mjs` (F2).
- `core/HANDOFF.md` — this handoff.

## Commands run and actual results

All commands ran from the project root on Windows (`x86_64-pc-windows-msvc`), with `WHATGREW_BIN` set to `core/target/debug/whatgrew.exe` for QA and `check-core.mjs`.

| Command | Result | Counts / details |
| --- | --- | --- |
| `node --test desktop/test/session.test.mjs` | **Passed** | 6 passed, 0 failed, 0 skipped |
| `cargo fmt --manifest-path core/Cargo.toml --check` | **Passed** | Exit 0 |
| `cargo clippy --manifest-path core/Cargo.toml --all-targets -- -D warnings` | **Passed** | Exit 0 |
| `cargo test --manifest-path core/Cargo.toml` | **Passed** | 44 passed, 0 failed, 0 ignored (17 lib + 3 bin + 19 `recorder_fakes` + 5 `replay_contract` + 0 doc-tests) |
| `cargo build --manifest-path core/Cargo.toml --bin whatgrew` | **Passed** | Exit 0 |
| `node --test qa/acceptance/replay.test.mjs` | **Passed** | 418 passed, 0 failed, 0 skipped |
| `node tools/check-core.mjs` | **Passed** | Exit 0; 25 observations |
| `node --test tools/test/live-checks.test.mjs` | **Passed** | 6 passed, 0 failed, 0 skipped |
| `node tools/check-core.mjs --live C:` | **Passed** | Executed once; 16 readings in 15000 ms |

Initial Step 1 runs (before Step 2 fixes) also recorded: `cargo fmt --check` exit 1 (2 minor line wraps, fixed with `cargo fmt`), `cargo clippy` exit 0, and `cargo test` failed 1 test (`rejects_bom_duplicate_keys_unknown_fields_and_trailing_data`, trailing comma returned `InvalidSchema` instead of `InvalidJson`, fixed in `core/src/json.rs`).

An intermediate Step 2 `cargo clippy` run flagged 2 `clippy::type_complexity` errors in the new table test tuples in `core/src/platform/volume_logic.rs`, fixed by introducing `SampleCase` and `BaselineCase` structs before the final green sequence above.

## Live run result

- Status: **Pass**
- Readings: **16**
- Duration: **15000 ms**
- Runs executed: **1** (no disk write workload was created; no byte values, drive identifiers, or paths were printed)

## Open questions for Kiro

1. **Cross-platform CI/hardware check:** Replay, `volume_logic` table tests, and `ThreadedVolumeProvider` tests were executed only on Windows (`x86_64-pc-windows-msvc`). Confirm macOS and Linux builds/tests (including `"/dev/null"` in `rejects_null_device`) on their own platforms.
2. **F10 subprocess test and F11:** Decide whether to add a subprocess test for `tools/check-core.mjs` against a failing build / path-printing stub binary. F11 (`qa/` process-level `record` argument validation) remains open for QA.
3. **Unverified hardware behaviors:** Real external USB `DRIVE_FIXED` unplug/hang cancellation, `subst` drive baseline rejection, whether Windows `Instant` pauses or advances across system suspend, and interactive-console Ctrl+C / second-Ctrl+C behavior remain unverified on hardware.
4. **Stop API & contract wording review:** Confirm the new `contracts/README.md` wording for F5 (Stop vs cancel) and F8 (`DRIVE_FIXED`), and confirm the `early_stop && sample_ms == last_elapsed_ms && samples.len() >= MIN_SAMPLES` safeguard in `record_session_with_stop` (prevents a duplicate-timestamp error if a library caller invokes Stop within the same millisecond as the previous sample).
5. **Abandoned worker thread lifetime:** If a Windows storage call truly hangs indefinitely on a failing device, `ThreadedVolumeProvider` abandons that single worker thread without joining so callers return promptly; verify this matches expectations for repeated desktop recordings against failing hardware.
