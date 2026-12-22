# Desktop M2 Handoff

Status: **M2 implementation, automated checks, and all 8 live Windows desktop checks passed (`x86_64-pc-windows-msvc`). A real bug in `save_session` (writing the 3-field output schema instead of the 2-field v1 input schema) was caught and fixed during live verification. OS light-theme pixel inspection was not run (tested in the system dark theme).**

Scope: `core/`, `tools/`, `desktop/`, plus the authorized M2 owner/scope lines in `AGENTS.md` and `.agents/rules/whatgrew-core.md`. No files in `qa/`, `reviews/`, or `preview/` were edited.

## Progress log

- [x] Step 1 · Core fixes (N1, N2, `SampleObserver`, `list_fixed_drives`) and M1 checks green
- [x] Step 2 · Tauri 2 app scaffold in `desktop/` (Vite, React, TS, Tailwind v4, ECharts, `desktop/src-tauri`)
- [x] Step 3 · Rust commands, events, capabilities, CSP, and tested recording state machine
- [x] Step 4 · Desktop UI (Idle, Recording, Result), `format.mjs`, and `format.test.mjs`
- [x] Step 5 · Verification checks on Windows (no live recording executed)
- [x] Step 6 · Finalize `desktop/HANDOFF.md`

## Files changed

### Ownership & rules
- `AGENTS.md` — updated owner lines for M2 (`desktop/` added to Gemini Helium's scope).
- `.agents/rules/whatgrew-core.md` — updated scope line for M2.

### Core & tools (`core/` remains zero-dependency)
- `core/src/lib.rs` — re-exported `list_fixed_drives`, `record_drive_with_observer`, `record_session_with_observer`, and `SampleObserver`.
- `core/src/record.rs` — N1 fix (`wait_until(last_elapsed_ms + 1, cancel)` on early `Stop` when `clock.now_ms() <= last_elapsed_ms`); added `SampleObserver` trait (`on_sample(&mut self, &RawSample)` called on every pushed sample including baseline and `null` markers) and `record_session_with_observer` while keeping `record_session` and `record_session_with_stop` unchanged.
- `core/src/platform/mod.rs` — exported `list_fixed_drives` and `record_drive_with_observer` for Windows and non-Windows.
- `core/src/platform/windows.rs` — added `GetLogicalDrives` FFI and `list_fixed_drives()` (`GetLogicalDrives` + `GetDriveTypeW == DRIVE_FIXED`, never exposes volume GUIDs) with `collect_fixed_drives` unit test; added `record_drive_with_observer`.
- `core/src/platform/unsupported.rs` — returns empty `Vec` from `list_fixed_drives()` and added `record_drive_with_observer`.
- `core/tests/recorder_fakes.rs` — added N1 regression test (`stop_before_first_tick_with_zero_latency_clock_returns_two_samples`) and `observer_receives_baseline_readings_and_null_markers_in_order`.
- `tools/live-checks.mjs` — N2 fix: checks `live.end` (when non-null) against `[afterBytes - toleranceBytes, afterBytes + toleranceBytes]`, with static privacy-safe error message.
- `tools/test/live-checks.test.mjs` — added `session with final value 5 GiB away from after-reading fails`.

### Desktop frontend (`desktop/`)
- `desktop/package.json` & `desktop/package-lock.json` — pinned exact versions (`react` `19.3.1`, `react-dom` `19.3.1`, `echarts` `6.1.0`, `@tauri-apps/api` `2.13.0`, `@tauri-apps/cli` `2.13.1`, `vite` `8.4.5`, `@vitejs/plugin-react` `6.3.1`, `typescript` `7.1.2`, `@types/react` `19.3.4`, `@types/react-dom` `19.3.0`, `tailwindcss` `4.3.5`, `@tailwindcss/vite` `4.3.5`).
- `desktop/vite.config.ts`, `desktop/tsconfig.json`, `desktop/index.html` — Vite + React + Tailwind v4 configuration (`port: 1420`, `strictPort: true`, `allowJs: false`).
- `desktop/src/vite-env.d.ts`, `desktop/src/session.d.mts`, `desktop/src/format.d.mts` — TypeScript declarations without modifying `session.mjs`.
- `desktop/src/format.mjs` — pure formatting and chart helpers (decimal GB with `1 GB = 1,000,000,000 bytes`, `BigInt` rounding half-away-from-zero, `m:ss` elapsed formatting, `Still used` / `More free at finish` classification, `Returned`, chart point mapping, `1..=300` duration validator).
- `desktop/test/format.test.mjs` — Node built-in tests for `format.mjs`.
- `desktop/src/index.css` — Tailwind v4 entry, graphite-and-mint light/dark tokens following `prefers-color-scheme`, visible `:focus-visible` outline, and `prefers-reduced-motion` rules.
- `desktop/src/components/SpaceChart.tsx` — modular ECharts canvas line chart (`echarts/core`, `LineChart`, `GridComponent`, `TooltipComponent`, `MarkPointComponent`, `CanvasRenderer`), `connectNulls: false`, peak marker, uniform Y-axis decimal precision, `minInterval: 1000` X-axis formatting (with millisecond fallback for `< 1 s` runs), `max` clamped on Result screen, resize observer, and reduced-motion support.
- `desktop/src/App.tsx` & `desktop/src/main.tsx` — Idle, Recording, and Result screens; Discard confirmation `<dialog>`; every opened or finished session validated through `readSession()` with static `"This session file is not valid"` on failure; sends the 2-field v1 input JSON (`version`, `samples`) to `save_session`; tightened spacing so Result fits at `960x680` with no scrollbar; no paths, user names, or volume identifiers rendered.
- `desktop/src/session.mjs` & `desktop/test/session.test.mjs` — kept in place, untouched.

### Desktop Tauri backend (`desktop/src-tauri/`)
- `desktop/src-tauri/Cargo.toml` & `desktop/src-tauri/Cargo.lock` — pinned exact versions (`whatgrew` path dep `../../core`, `tauri = "=2.13.1"`, `tauri-build = "=2.8.1"`, `tauri-plugin-dialog = "=2.9.0"`, `serde = "=1.0.230"`, `serde_json = "=1.0.157"`).
- `desktop/src-tauri/build.rs` — `tauri_build::build()`.
- `desktop/src-tauri/tauri.conf.json` — identifier `dev.whatgrew.app`, title `"WhatGrew"`, `withGlobalTauri: false`, strict CSP, `bundle.active: false`.
- `desktop/src-tauri/capabilities/default.json` — `core:default` and `core:event:default` only.
- `desktop/src-tauri/icons/{32x32.png,128x128.png,128x128@2x.png,icon.ico}` — generated local geometric mint-on-graphite icons.
- `desktop/src-tauri/src/main.rs` — thin `#![deny(unsafe_code)]` launcher.
- `desktop/src-tauri/src/controller.rs` — portable `RecordingController` state machine with injectable `RecorderFn`, linearized cancellation, bounded shutdown wait, and 6 unit tests.
- `desktop/src-tauri/src/lib.rs` — Tauri commands, event wiring, Rust-side open/save dialogs, and window-close/exit cancellation hooks (`#![deny(unsafe_code)]`).
- `desktop/HANDOFF.md` — this handoff.

## Commands run and actual results

PowerShell blocks `npm.ps1` by execution policy on this machine, so npm commands ran as `npm.cmd`. `tauri.conf.json` uses cross-platform `npm run dev` / `npm run build` and was verified working via `cmd.exe` during `tauri dev`. `WHATGREW_BIN` was set to `core/target/debug/whatgrew.exe` for QA.

| Command | Result | Counts / details |
| --- | --- | --- |
| `cargo fmt --manifest-path core/Cargo.toml --check` | **Passed** | Exit 0 |
| `cargo clippy --manifest-path core/Cargo.toml --all-targets -- -D warnings` | **Passed** | Exit 0 |
| `cargo test --manifest-path core/Cargo.toml` | **Passed** | 47 passed, 0 failed, 0 ignored (18 lib + 3 bin + 21 `recorder_fakes` + 5 `replay_contract` + 0 doc-tests) |
| `cargo build --manifest-path core/Cargo.toml --bin whatgrew` | **Passed** | Exit 0 (Step 1) |
| `npm.cmd ci` (in `desktop/`) | **Passed** | 47 packages added, 0 vulnerabilities |
| `npm.cmd run build` (in `desktop/`) | **Passed** | `tsc --noEmit` exit 0; Vite built `dist/index.html` (0.39 kB), CSS (18.36 kB), JS (736.36 kB / 241.55 kB gzip; Vite emitted chunk-size >500 kB warning due to ECharts) |
| `cargo fmt --manifest-path desktop/src-tauri/Cargo.toml --check` | **Passed** | Exit 0 |
| `cargo clippy --manifest-path desktop/src-tauri/Cargo.toml --all-targets -- -D warnings` | **Passed** | Exit 0 |
| `cargo test --manifest-path desktop/src-tauri/Cargo.toml` | **Passed** | 7 passed, 0 failed, 0 ignored (6 `controller::tests` + 1 `saved_session_input_round_trips_through_replay_bytes`) |
| `node --test desktop/test/session.test.mjs desktop/test/format.test.mjs` | **Passed** | 12 passed, 0 failed, 0 skipped (6 session + 6 format) |
| `node --test tools/test/live-checks.test.mjs` | **Passed** | 7 passed, 0 failed, 0 skipped |
| `node --test qa/acceptance/replay.test.mjs` | **Passed** | 427 passed, 0 failed, 0 skipped (includes 9 `binary record-args` tests added in `qa/`) |
| `node tools/check-core.mjs` | **Passed** | Exit 0; 25 observations |
| `npm.cmd run tauri dev` (smoke launch & close) | **Passed** | `WINDOW_OPENED=true title='WhatGrew' responding=True`, `CLOSE_REQUESTED=True`, `APP_EXITED=True`, `LEFTOVER_APP=False` |

### Live end-to-end verification (UI Automation + `PrintWindow` screenshots)

All 8 flows below were executed directly against the running `WhatGrew` WebView2 window on Windows (user authorized) with no leftover test files or background processes:
- **Bug caught and fixed:** During the initial run, `Save session` returned `"Session input does not match schema version 1"` because `App.tsx` passed the 3-field `SessionResult` (`version`, `samples`, `summary`) to `save_session`, and `save_session` validated via `replay_bytes` (2-field input only) and wrote `serialize_session_result` (which `open_session` would also reject). Fixed by sending and writing the canonical 2-field v1 input JSON (`version`, `samples`) with a unit test (`saved_session_input_round_trips_through_replay_bytes`).
- **Visual polish fixed from screenshots:** Uniform Y-axis decimal precision, `minInterval: 1000` X-axis ticks (fixing duplicate `0:00`/`0:01` ticks during live recording) and `max` clamp on the Result chart, and tighter vertical padding so the Result screen fits without a scrollbar at the default window size.
- **Results after rebuild:**
  - Defaults & invalid durations (`0`, `301`): passed (`C:`, default `15`, static error banner).
  - 15 s recording on `C:`: passed (`0:15 duration · 16 readings`, chart with `Peak` marker, note present, no paths/names/volume IDs).
  - Save then Open (+ Cancel): passed (saved JSON keys `samples,version`, version `1`, `16` samples, `15001 ms`, gaps `999..1001 ms`; Cancel stayed quietly on Idle; reopened Result matched the recorded Result identically).
  - Open invalid file (`{bad`): passed (showed `"This session file is not valid"` and cleared Result screen).
  - Stop at 5 s: passed (`0:05 duration · 7 readings`, valid Result screen, no error).
  - Record and immediately Stop (N1): passed (`0:00 duration · 2 readings`, valid Result screen, no `ClockError`).
  - Discard flow: passed (modal opened, **Keep recording** kept recording active, **Discard** returned cleanly to Idle).
  - Close window while recording (60 s run): passed (`WM_CLOSE` exited cleanly in `75 ms`, no leftover `whatgrew-desktop` process).
  - Minor visual note remaining: on a sub-second-past-integer Stop (`0:05` at e.g. `5.3 s`), ECharts renders both `5000 ms` and the `max` edge tick as `0:05` at the far right of the X-axis.

Issues hit and fixed during initial scaffolding:
- First `npm.cmd run build` failed `tsc --noEmit` because `allowJs: true` bypassed ambient declarations and `./index.css` lacked Vite client types. Fixed with `allowJs: false`, `desktop/src/vite-env.d.ts`, `desktop/src/session.d.mts`, and `desktop/src/format.d.mts`.
- First `cargo test` in `desktop/src-tauri` had 1 dead-code warning (`state()` used only in tests) and 3 `E0277` errors (`mpsc::Receiver<()>` not `Sync` inside `RecorderFn` test closures). Fixed with `#[cfg(test)]` on `state()` and `Mutex::new(release_rx)` in tests.

## Architecture

### Tauri commands (`desktop/src-tauri/src/lib.rs`)
- `list_drives() -> Vec<String>` — calls `whatgrew::list_fixed_drives()` and returns letters such as `["C:"]` (no volume GUIDs).
- `start_recording(drive: String, seconds: u64) -> Result<(), String>` — validates via `DriveLetter::parse` and `parse_record_seconds`, rejects concurrent starts, spawns one `std::thread`, calls `record_drive_with_observer`, and emits events below.
- `stop_recording() -> Result<(), String>` — triggers `StopToken` (idempotent when not recording) so one final observation is taken and a normal session finishes.
- `cancel_recording()` — triggers `CancelToken`, resets state to `Idle`, and discards the recording.
- `open_session() -> Result<Option<String>, String>` — opens the native JSON file dialog on `spawn_blocking`, calls `whatgrew::replay_file` in Rust, and returns the serialized JSON string (or `null` if cancelled). No path is sent to the webview.
- `save_session(json: String) -> Result<bool, String>` — validates `json` via `whatgrew::replay_bytes` first, then opens the native save dialog on `spawn_blocking` and writes the canonical 2-field v1 input JSON (`version`, `samples`) in Rust so saved files reopen cleanly in `open_session` and `whatgrew replay`. Returns `false` if cancelled. No path is sent to or from the webview.

### Events
- `recording-sample` — `{ elapsed_ms: number, available_bytes: string | null }`, emitted from `SampleObserver::on_sample` for every pushed observation (including baseline and `null` markers).
- `recording-finished` — canonical JSON string from `serialize_session_result(&result)` (authoritative session result).
- `recording-failed` — static `CoreError::message()` string only.

### State machine (`desktop/src-tauri/src/controller.rs`)
- States: `Idle`, `Recording`, `Finished`, `Failed`.
- Transitions:
  - `Idle` / `Finished` / `Failed` -> `start()` -> validates drive & duration -> `Recording`.
  - `Recording` -> `start()` -> rejected (`"A recording is already running"`).
  - `Recording` -> `stop()` -> signals `StopToken` -> worker finishes and transitions to `Finished` (or `Failed` on error).
  - `Recording` -> `cancel()` -> sets `cancelled = true`, signals `CancelToken`, transitions to `Idle`, clears active run, then acquires/releases `emit_lock` so no `Sample`, `Finished`, or `Failed` event can be emitted after `cancel()` returns.
  - Window close (`CloseRequested` / `Destroyed`) and app exit (`ExitRequested` / `Exit`) call `cancel_and_wait(Duration::from_secs(1))`, polling `JoinHandle::is_finished()` without blocking indefinitely on a hung OS call.
- Guarded by `run_id` so stale worker runs cannot overwrite state from a subsequent recording.
- Tested with an injectable `RecorderFn` across 6 unit tests: invalid args, double start, stop flow, cancel with post-cancel event suppression, failure + restart, and bounded `cancel_and_wait`.

### Capabilities & CSP
- `desktop/src-tauri/capabilities/default.json`:
  - `windows`: `["main"]`
  - `permissions`: `["core:default", "core:event:default"]`
  - No `shell`, `fs`, `http`, or `dialog` permissions exposed to JavaScript (`tauri-plugin-dialog` is invoked strictly from Rust commands).
- `desktop/src-tauri/tauri.conf.json`:
  - `identifier`: `"dev.whatgrew.app"`
  - Window title: `"WhatGrew"`
  - `withGlobalTauri`: `false`
  - `csp`: `"default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; font-src 'self'; connect-src 'self' ipc: http://ipc.localhost; object-src 'none'; base-uri 'self'; form-action 'self'; frame-ancestors 'none'"`

## Manual test checklist (status after authorized automated run)

Run `npm.cmd run tauri dev` from `desktop/` (or `npm run tauri dev` from `cmd.exe`) to re-check or inspect the light theme:

- [x] **Record 15 s on `C:`:** Verified live (`0:15 duration · 16 readings`, Peak usage with `m:ss`, Returned, Still used, Peak marker, note, zero leaks).
- [x] **Stop at 5 s:** Verified live (`0:05 duration · 7 readings`, valid Result screen).
- [x] **Discard:** Verified live (confirmation dialog opened, **Keep recording** continued recording, **Discard** returned to Idle).
- [x] **Record and immediately Stop:** Verified live (`0:00 duration · 2 readings`, valid Result screen, no `ClockError`).
- [x] **Save then Open the saved file:** Verified live (saved canonical 2-field v1 JSON, Cancel stayed on Idle, reopened Result matched exactly with no path shown).
- [x] **Open an invalid file:** Verified live (`"This session file is not valid"` only, Result cleared).
- [x] **Close the window while recording:** Verified live (`WM_CLOSE` exited in `75 ms`, zero leftover `whatgrew-desktop` process).
- [ ] **Light theme visual check:** Dark theme and keyboard focus outlines were inspected in screenshots; switch Windows to Light theme briefly to verify light-mode contrast visually.

## Open questions for Kiro

1. **Visual pixel check:** `tauri dev` was verified programmatically (window created, titled `"WhatGrew"`, responding, closed cleanly). Layout, contrast, and ECharts rendering in both light and dark OS themes should be reviewed visually during the manual run.
2. **Bundle size warning:** Vite reports the single JS chunk at `736.00 kB` (`241.35 kB` gzip) because of ECharts. Confirm whether splitting ECharts into its own chunk is wanted or acceptable as-is for an offline desktop app.
3. **Packaging config:** `bundle.active` is currently `false` in `desktop/src-tauri/tauri.conf.json`. Confirm target installer formats and icon set (including macOS `.icns` if needed) when packaging starts in a later milestone.
4. **Double validation on open:** `open_session` validates via `whatgrew::replay_file` in Rust and `App.tsx` validates again via `readSession()` in JS. Confirm keeping this defense-in-depth matches expectations.
5. **Note on `qa/` count:** `qa/acceptance/replay.test.mjs` now reports 427 tests (418 from M1 plus 9 `binary record-args` tests); all 427 pass with 0 skipped.
6. **Note on CSP `style-src 'unsafe-inline'`:** Included for ECharts tooltip inline positioning styles with no remote origins and strict `script-src 'self'` / `object-src 'none'`. Review if you prefer a tighter alternative.
