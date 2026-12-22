# Core & Desktop M3 Handoff

Status: **M3 (folder attribution, session format v2) is implemented, verified on Windows (`x86_64-pc-windows-msvc`), and committed step-by-step in local git with zero remotes/pushes. All automated checks, the live CLI `--folder` run, and all 7 live UI flows passed.**

Scope for M3: `core/`, `tools/`, `desktop/`, `contracts/`, and `docs/session-contract.md`, plus authorized M3 owner/scope lines in `AGENTS.md` and `.agents/rules/whatgrew-core.md`. No files in `qa/`, `reviews/`, or `preview/` were edited (confirmed via git history). Regarding M2-3 in `reviews/m2.md`: this contributor did not create or edit `qa/lib/cases/record-args-cases.mjs`.

## M5 Progress log

- [x] Step 0 · Add M5 progress log to `core/HANDOFF.md`
- [x] Step 1 · Fixes from `reviews/m4.md` (M4-2 identifier, M4-3 zip & `preview/README.md`, M4-4 compact 960×680 @ 125% layout)
- [x] Step 2 · Dry run of offline desktop build workload (free space check, timing, final size, cleanup)
- [x] Step 3 · Real recorded demo (`C:`, 300 s, `wg-demo-target`), `docs/demo/demo-session.json`, and 4 new screenshots
- [x] Step 4 · Honest `README.md` caption with real numbers and `preview/` prototype link
- [x] Step 5 · Rerun all checks (598 QA), `npm run tauri build`, and final M5 handoff

## M5 Handoff (real launch demo + release polish)

Status: **M5 is complete and committed step-by-step in local git with zero remotes/pushes. All findings from `reviews/m4.md` (M4-1 through M4-4) are resolved, the real 2.43 GB build demo and 4 crisp 125%-scaled native screenshots are saved, every check passed offline (598/598 QA), and the Windows NSIS installer rebuilt cleanly with zero identifier warnings.**

Scope for M5: `core/`, `tools/`, `desktop/`, `contracts/`, `docs/`, `preview/README.md` (new file only), root `README.md`, `CONTRIBUTING.md`, `.github/`, and `.gitignore` + `git rm WhatGrew-Preview.zip`. `qa/`, `reviews/`, and `website/` were not edited (`reviews/m3.md` and `reviews/m4.md` remain untracked as left by the reviewer).

### M4 review fixes (`reviews/m4.md`)

- **M4-1 (launch demo & honest README):** Replaced `docs/demo/demo-session.json` and all 4 screenshots (`idle.png`, `recording.png`, `result.png`, `result-light.png`) with a real offline debug build of `desktop/src-tauri` showing **2.43 GB** peak, **1.97 GB** returned, and **0.46 GB** remaining. Updated root `README.md` caption with the exact figures displayed by the app.
- **M4-2 (bundle identifier):** Changed `desktop/src-tauri/tauri.conf.json` identifier from `dev.whatgrew.app` to `dev.whatgrew.desktop`. Confirmed the Tauri bundler `.app` suffix warning is gone.
- **M4-3 (repo hygiene):** Removed `WhatGrew-Preview.zip` via `git rm`, added it to `.gitignore`, created `preview/README.md` (`"Design prototype with simulated data. Not the real app."`), and linked it from root `README.md` as `"design prototype (simulated data)"`.
- **M4-4 (compact 960×680 @ 125% layout):** Tightened header (`h-11`), main padding (`py-3`), chart height (`h-44` in `SpaceChart.tsx`), Result spacing (`space-y-2.5`), cards, and `"What grew"` table padding in `desktop/src/App.tsx`. Verified via native screenshot at default `960×680` with `--force-device-scale-factor=1.25` (`client=1200x850`): full v2 Result fits with zero scrollbar.

### Chosen workload and dry run (Step 2)

- **Free space on `C:`:** `332.01 GB` decimal (`309.23 GiB`), well above the 20 GB minimum.
- **Chosen command:** `cargo build --offline --manifest-path desktop/src-tauri/Cargo.toml --target-dir %TEMP%\wg-demo-target` (primary debug variant; no fallback needed because it succeeded offline in `101.06 s`, well under the 220 s limit).
- **Dry-run duration:** `101.06 s` (exit `0`).
- **Dry-run final size:** `2,833,803,526` bytes (`2.834 GB` decimal / `2.64 GiB`).
  - `debug\deps`: not present in this Cargo version (`1.100.1`).
  - `debug\build`: `2,037,039,295` bytes (`2.037 GB` decimal).
  - `debug\incremental`: `362,844,691` bytes (`0.363 GB` decimal).
  - Remaining (final exe + other files): `433,919,540` bytes (`0.434 GB` decimal).
- `%TEMP%\wg-demo-target` deleted immediately after measuring.

### Real recorded demo (Step 3)

- Take 1 completed the `cargo build --offline` in `1m 55s`, but the automation script aborted because PowerShell 5.1 leaves `$buildProc.ExitCode` null unless `$buildProc.Handle` is cached beforehand. One retry was executed with `$null = $buildProc.Handle` and succeeded cleanly.
- **Timeline:** 300 s run on `C:` watching `%TEMP%\wg-demo-target`; build started at `5 s`, `recording.png` captured mid-build at `55 s`, build exited `0` at `117 s` (`1m 51s`), pre-deletion folder total `2,833,737,802` bytes (`2.834 GB`), `debug\build` and `debug\incremental` deleted at `136 s` (`debug\deps` absent), `Stop` pressed at `157 s`, and `%TEMP%\wg-demo-target` deleted completely afterwards (`TEMP_DEMO_EXISTS=False`).
- Note on saving: the Windows Save dialog saved the file under its default filename `whatgrew-session.json` (`11,536` bytes), which was then moved to `docs/demo/demo-session.json` and privacy-scanned (`0` matches).
- **Exact session figures (`whatgrew.exe replay docs/demo/demo-session.json`):**
  - Format: `version = 2`, `158` samples, duration `156,860 ms` (`2:36` as shown in app), `incomplete = false`.
  - Volume peak: `2,427,092,992` bytes (**`2.43 GB`**) at `119,001 ms` (**`1:59`**).
  - Volume returned: `1,970,331,648` bytes (**`1.97 GB`**).
  - Volume net / still used: `456,761,344` bytes (**`0.46 GB`**).
  - `wg-demo-target` (`22` observations; `first_obs` `0` bytes complete, `last_obs` `433,902,979` bytes / `9` files complete; `1` mid-build scan `#4` at `26,002–26,443 ms` had `unreadable_dirs: 1` / `complete: false` during active compilation):
    - Change at low point: `2,698,667,390` bytes (**`+2.70 GB`** logical).
    - Change at finish: `433,902,979` bytes (**`+0.43 GB`**).
  - Outside watched folders: `22,858,365` bytes (**`+0.02 GB`**).
- **Screenshots (all native WebView2 `WhatGrew` window, `1218×897` outer / `1200×850` client = `960×680` logical @ `125%` scaling, zero scrollbars, zero personal data):**
  - `docs/screenshots/idle.png` (`39,640` bytes) — Dark theme Idle screen with `C:`, `300`, `wg-demo-target`.
  - `docs/screenshots/recording.png` (`45,974` bytes) — Dark theme live recording screen at `0:55` mid-build (~`0.9 GB` and climbing).
  - `docs/screenshots/result.png` (`82,986` bytes) — Dark theme Result screen with Peak/Returned/Still used cards, shaded scan bands, full `"What grew"` table, and zero scrollbar.
  - `docs/screenshots/result-light.png` (`84,448` bytes) — Light theme Result screen loaded from `docs/demo/demo-session.json` (captured with `--force-device-scale-factor=1.25 --blink-settings=preferredColorScheme=1` on the capture launch only; OS theme untouched).

### Commands run and actual results (M5 Step 5, `CARGO_NET_OFFLINE=true`)

| Command | Result | Counts / details |
| --- | --- | --- |
| `cargo fmt --manifest-path core/Cargo.toml --check` | **Passed** | Exit 0 |
| `cargo clippy --offline --manifest-path core/Cargo.toml --all-targets -- -D warnings` | **Passed** | Exit 0 |
| `cargo test --offline --manifest-path core/Cargo.toml` | **Passed** | 62 passed, 0 failed, 0 ignored (28 lib + 4 bin + 25 `recorder_fakes` + 5 `replay_contract` + 0 doc-tests) |
| `cargo build --offline --manifest-path core/Cargo.toml --bin whatgrew` | **Passed** | Exit 0 |
| `cargo fmt --manifest-path desktop/src-tauri/Cargo.toml --check` | **Passed** | Exit 0 |
| `cargo clippy --offline --manifest-path desktop/src-tauri/Cargo.toml --all-targets -- -D warnings` | **Passed** | Exit 0 |
| `cargo test --offline --manifest-path desktop/src-tauri/Cargo.toml` | **Passed** | 7 passed, 0 failed, 0 ignored |
| `npm.cmd run build` (in `desktop/`) | **Passed** | `tsc --noEmit` exit 0; Vite `dist/index.html` (0.39 kB), CSS (13.03 kB), JS (751.06 kB / 245.46 kB gzip; ECharts >500 kB warning) |
| `node --test desktop/test/session.test.mjs desktop/test/format.test.mjs tools/test/live-checks.test.mjs` | **Passed** | 21 passed, 0 failed, 0 skipped |
| `node --test qa/acceptance/replay.test.mjs` (`WHATGREW_BIN` set) | **Passed** | 598 passed, 0 failed, 0 skipped |
| `node tools/check-core.mjs` | **Passed** | Exit 0; 25 observations |
| `whatgrew.exe replay docs/demo/demo-session.json` | **Passed** | `version=2`, `158` samples, `22` observations, `peak=2427092992`, `net=456761344`, `returned=1970331648` |
| `npm.cmd run tauri build` (offline, in `desktop/`) | **Passed** | Exit 0; zero identifier warning; `whatgrew-desktop.exe` = `9,646,080` bytes (`9.20 MiB`); `WhatGrew_0.1.0_x64-setup.exe` = `2,256,428` bytes (`2.15 MiB`) |

### Open questions for Kiro

1. **Mid-build transient `unreadable_dirs: 1` (observed in `demo-session.json` scan `#4`):** During active compilation, `fs::read_dir`/`symlink_metadata` encountered a transient entry that vanished or denied access mid-scan, so `Coverage` honestly shows `Incomplete (1 unreadable dir)` even though the first and last scans were complete. Confirm whether keeping that strict behavior is preferred (recommended for honesty) or whether transient `NotFound` errors during a walk should be skipped distinctly from permission-denied errors.
2. **QA fixture for M3-3(a):** Still pending for the QA owner (`complete: true` with `unreadable_dirs > 0` rejected).
3. **Why `+2.70 GB` logical folder peak > `2.43 GB` volume drop:** Honest real-world difference (hard links / sparse or compressed files / filesystem metadata / scan timing across the interval). Documented transparently in `README.md`.
4. **Silent installer rerun after identifier change:** Not rerun in M5 since the Step 5 list requested `npm run tauri build` only; the M4 silent `/S` install/launch/uninstall cycle passed prior to the `dev.whatgrew.desktop` rename (same NSIS config and `currentUser` mode).
5. **Code signing, CI execution & macOS/Linux recording:** Windows `0.1.0` remains unsigned (SmartScreen warning in `README.md`), `.github/workflows/ci.yml` has not run on GitHub Actions (no remote/push), and macOS/Linux recording remains planned.

## M4 Progress log

- [x] Step 0 · Commit uncommitted `qa/` suite, update M4 ownership, add M4 progress log
- [x] Step 1 · Fix `reviews/m3.md` (M3-1, M3-2, M3-3 a–d) and rerun all checks (598 QA)
- [x] Step 2 · Windows NSIS installer (`tauri.conf.json`, icons, `tauri build`, silent install/launch/uninstall test)
- [x] Step 3 · Real 90 s demo recording (`%TEMP%\wg-demo-target`), `docs/demo/demo-session.json`, and real screenshots (`idle.png`, `recording.png`, `result.png`, `result-light.png`)
- [x] Step 4 · Public repo files (`README.md`, `LICENSE`, `CONTRIBUTING.md`, `.github/workflows/ci.yml`)
- [x] Step 5 · Final M4 handoff in `core/HANDOFF.md`

## M4 Handoff (M3 fixes + Windows release readiness)

Status: **M4 is complete and committed step-by-step in local git with zero remotes/pushes. All Step 1 checks (598/598 QA), the Windows NSIS installer build and silent install/launch/uninstall cycle, the real 90 s demo recording and 4 native screenshots, and the public repo files (including YAML-checked CI workflow) are complete.**

Scope for M4: `core/`, `tools/`, `desktop/`, `contracts/`, `docs/`, root `README.md`, `LICENSE`, `CONTRIBUTING.md`, and `.github/`, plus authorized owner/scope lines in `AGENTS.md` and `.agents/rules/whatgrew-core.md`. Uncommitted `qa/` changes from the independent v2 suite were committed as-is in `a6d2de7` with zero edits. `reviews/`, `preview/`, and `website/` were not edited.

### M3 review fixes (`reviews/m3.md`)

- **M3-1 (`core/src/folder.rs`, `core/src/record.rs`, `core/tests/recorder_fakes.rs`):** Added `abnormal_end` flag for `IdentityChanged`, `DriveLost`, and wall-clock jump/error exits. Calls `FolderScheduler::abort_and_append_incomplete(last_elapsed_ms, scan_status)` which cancels any in-flight scan, drops `req_tx`, starts no end scan, emits `(false, false)` status, and appends one incomplete observation per folder at `last_elapsed_ms` (`complete: false`, `bytes: None`, `unreadable_dirs: 1`). Covered by regression test `abnormal_volume_end_skips_end_scan_and_appends_incomplete_observation` (covers all 3 exit causes; deterministically waits for the start scan and asserts `calls == 1` and last observation `complete == false`).
- **M3-2 (`contracts/README.md`, `docs/session-contract.md`, `core/src/folder.rs`, `core/HANDOFF.md`):** Updated wording to `"never reads file contents or writes; opens metadata-only handles to get current sizes"` and corrected the `fs::symlink_metadata` comment in `core/src/folder.rs` explaining NTFS metadata-only handles.
- **M3-3 (a) (`contracts/README.md`, `core/src/json.rs`, `core/src/measure.rs`, `desktop/src/session.mjs`, `desktop/test/session.test.mjs`):** Added and enforced the schema invariant that `complete: true` requires `unreadable_dirs == 0` (rejects otherwise). Added unit tests in `core/src/json.rs`, `core/src/measure.rs`, and `desktop/test/session.test.mjs`.
- **M3-3 (b) (`contracts/README.md`, `docs/session-contract.md`):** Documented that `files` counts measured local files only (cloud-only / offline placeholders are counted in `cloud_only_files` and excluded from both `files` and `bytes`).
- **M3-3 (c) (`desktop/src/App.tsx`):** Added UI-only `formatDisplayLabels` so duplicate folder labels render as `"logs"`, `"logs (2)"`, etc. in both the Idle watched-folder list (including Remove button `aria-label`) and the Result `"What grew"` table without modifying stored/saved JSON labels.
- **M3-3 (d) (`desktop/src-tauri/src/lib.rs`, `desktop/src/App.tsx`):** Added `clear_folders` Tauri command; switching the Drive dropdown clears both frontend and backend watched folders and displays `"Folders were cleared because the drive changed."`.

### Commands run and actual results (M4)

| Command | Result | Counts / details |
| --- | --- | --- |
| `cargo fmt --manifest-path core/Cargo.toml --check` | **Passed** | Exit 0 (after formatting 1 wrap in `recorder_fakes.rs`) |
| `cargo clippy --manifest-path core/Cargo.toml --all-targets -- -D warnings` | **Passed** | Exit 0 |
| `cargo test --manifest-path core/Cargo.toml` | **Passed** | 62 passed, 0 failed, 0 ignored (28 lib + 4 bin + 25 `recorder_fakes` + 5 `replay_contract` + 0 doc-tests) |
| `cargo build --manifest-path core/Cargo.toml --bin whatgrew` | **Passed** | Exit 0 |
| `cargo fmt --manifest-path desktop/src-tauri/Cargo.toml --check` | **Passed** | Exit 0 |
| `cargo clippy --manifest-path desktop/src-tauri/Cargo.toml --all-targets -- -D warnings` | **Passed** | Exit 0 |
| `cargo test --manifest-path desktop/src-tauri/Cargo.toml` | **Passed** | 7 passed, 0 failed, 0 ignored |
| `npm.cmd run build` (in `desktop/`) | **Passed** | `tsc --noEmit` exit 0; Vite built `dist/index.html` (0.39 kB), CSS (12.33 kB), JS (750.89 kB / 245.40 kB gzip; ECharts >500 kB chunk warning) |
| `node --test desktop/test/session.test.mjs desktop/test/format.test.mjs tools/test/live-checks.test.mjs` | **Passed** | 21 passed, 0 failed, 0 skipped |
| `node --test qa/acceptance/replay.test.mjs` (`WHATGREW_BIN` set) | **Passed** | 598 passed, 0 failed, 0 skipped |
| `node tools/check-core.mjs` | **Passed** | Exit 0; 25 observations |
| `npx.cmd tauri icon ..\preview\dist\shared\mark.svg` | Failed (expected) | `"Source image must be square; pass --fit cover or --fit contain to convert a non-square source"` |
| `npx.cmd tauri icon ..\preview\dist\shared\mark.svg --fit contain` | **Passed** | Exit 0; full icon set generated in `desktop/src-tauri/icons/` |
| `npm.cmd run tauri build` (in `desktop/`) | **Passed** | Exit 0 in 3m 1s; Tauri bundler downloaded NSIS `3.13` and `nsis_tauri_utils` `v0.6.1` into its own cache |
| Silent NSIS install / launch / close / uninstall test | **Passed** | `INSTALL_EXIT=0`, `INSTALLED_WINDOW_OPENED=True`, `INSTALLED_CLOSED_CLEANLY=True`, `UNINSTALL_EXIT=0`, zero remnants |
| `whatgrew.exe replay docs/demo/demo-session.json` | **Passed** | Valid v2 replay output (`91` samples, `2` observations) |
| Python PyYAML parse of `.github/workflows/ci.yml` | **Passed** | `jobs=windows,ubuntu` |

### Windows installer facts

- Config (`desktop/src-tauri/tauri.conf.json`): `productName: "WhatGrew"`, `version: "0.1.0"`, `bundle.active: true`, `bundle.targets: ["nsis"]`, `bundle.windows.nsis.installMode: "currentUser"`.
- Release executable: `whatgrew-desktop.exe` — `9,645,568` bytes (`9.20 MiB`).
- NSIS installer: `WhatGrew_0.1.0_x64-setup.exe` — `2,258,624` bytes (`2.15 MiB`).
- Silent `/S` install created `%LOCALAPPDATA%\WhatGrew` with `whatgrew-desktop.exe` and `uninstall.exe`; neither `Program Files` nor `Program Files (x86)` was touched.
- Launched installed app, confirmed `WhatGrew` window opened and closed cleanly, ran `uninstall.exe /S`, confirmed `%LOCALAPPDATA%\WhatGrew` removed, `Program Files` clean, and `HKCU\...\Uninstall` entries = `0`.
- Build is **unsigned**; `README.md` notes that Windows SmartScreen will warn.
- Tauri bundler emitted one non-fatal warning: bundle identifier `"dev.whatgrew.app"` ends with `.app` (conflicts with macOS bundle extension convention).

### Demo session and screenshots

All files contain real measurements only, with zero personal paths, user names, host names, or volume IDs:

- `docs/demo/demo-session.json` (`5,221` bytes) — real 90 s recording on `C:` watching `wg-demo-target` (`version=2`, `91` samples, `1` folder, `2` observations, no `summary`, `0` privacy matches). Activity ran `cargo build --release --manifest-path core/Cargo.toml --target-dir %TEMP%\wg-demo-target` (7–10 s; finished in `2.57 s`), confirmed `release\build` existed, deleted `release\build` at 45 s, and deleted `%TEMP%\wg-demo-target` after saving. Note honestly: the zero-dep `core` build created a small `release\build`, and later background OS activity caused the final dip and peak (`0.0078 GB` at `1:26`, `wg-demo-target` `+0.0033 GB`, `Outside watched folders` `+0.0045 GB`).
- `docs/screenshots/idle.png` (`980x940`) — native WebView2 Dark theme Idle screen showing `C:`, `90`, `wg-demo-target`, and the new window icon.
- `docs/screenshots/recording.png` (`980x780`) — native WebView2 Dark theme live recording screen at `0:28` showing the real `cargo build --release` spike.
- `docs/screenshots/result.png` (`980x940`) — native WebView2 Dark theme Result screen opened from `docs/demo/demo-session.json` showing cards, chart with shaded scan bands and Peak marker, full `"What grew"` table, and honest captions (captured with `--force-device-scale-factor=1` on the launch only so the full table fits cleanly without a scrollbar on a 125% DPI display).
- `docs/screenshots/result-light.png` (`980x940`) — native WebView2 Light theme Result screen opened from `docs/demo/demo-session.json` (captured with `--force-device-scale-factor=1 --blink-settings=preferredColorScheme=1` on the launch only; OS theme settings untouched).

### Public repo files

- `README.md` — concise public README in CompressO style with `result.png` at top, honest measurement limits, privacy guarantees, Windows unsigned-installer note, build/CLI/exit-contract docs, and `result-light.png`.
- `LICENSE` — MIT (`Copyright (c) 2026 WhatGrew contributors`).
- `CONTRIBUTING.md` — build, all test suites, issue guidance, and contract-derived QA rule.
- `.github/workflows/ci.yml` — `windows-latest` (core fmt/clippy/test/build, desktop build, `src-tauri` fmt/clippy/test, Node unit tests, QA with built binary, `check-core.mjs`) and `ubuntu-latest` (core fmt/clippy/test/build, replay QA). Syntax checked locally via Python PyYAML; not pushed.

### Open questions for Kiro

1. **QA fixture for M3-3(a):** Add an invalid v2 fixture with `complete: true` and `unreadable_dirs > 0` (`qa/` was untouched here).
2. **Bundle identifier `.app` suffix:** Confirm whether to keep `dev.whatgrew.app` for Windows `0.1.0` or change it (e.g. `dev.whatgrew.desktop`) before macOS packaging.
3. **M3-4 finishing timeout:** `per_batch_timeout` remains `60 s × folder_count + 5 s`; revisit with real timings on large multi-folder runs.
4. **Compact Result layout for 125% DPI laptops:** At `1536x816` logical (`125%` DPI), the full v2 Result screen slightly scrolls at default `960x680`; consider tightening chart/card spacing slightly in a future UI polish pass.
5. **Code signing & macOS/Linux recording:** Windows installer is unsigned for `0.1.0`; confirm signing and cross-platform recording timeline for future milestones.
6. **CI execution & root artifact:** `.github/workflows/ci.yml` has not run on GitHub Actions (no remote / no push). Pre-existing `WhatGrew-Preview.zip` at the repo root was left untouched.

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
- `core/src/folder.rs` — new portable iterative `FsFolderScanner` (no recursion, no symlink/junction/reparse-point traversal, never reads file contents or writes; opens metadata-only handles to get current sizes, cloud-only exclusion, entry/duration budgets, cancel check every 1,000 entries), `ValidatedFolder` (redacted `Debug`), `validate_watched_folders` / `validate_folders_for_drive`, `FolderScanner` and `ScanStatusObserver` traits, single-worker-thread `FolderScheduler`, real-disk tests (nested tree, entry budget, junction non-traversal, ACL-denied unreadable dir, overlap/prefix/volume/count validation), and cloud-attribute unit test.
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
