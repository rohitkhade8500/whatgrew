# WhatGrew

See where your disk space went during a task, and what stayed behind.

![WhatGrew session result showing Peak, Returned, Still used, and What grew](docs/screenshots/result.png)

## What it does

Pick a local volume (a fixed drive on Windows, or a local volume on Linux/macOS), set a duration (1 to 300 seconds), and optionally add up to 8 folders to watch. WhatGrew samples free space roughly once a second and summarizes:

- **Peak** — largest observed drop in free space from the starting reading, and when it happened.
- **Returned** — free space recovered from the lowest point by the end of the run.
- **Still used** — net change at finish (shown as **More free at finish** when free space ends higher than it started).
- **What grew** — per-folder change near the peak and at finish, plus **Unexplained change**. New folder recordings emit session format **v3** (`allocated_unique`), reporting estimated OS-reported file allocation with a **Watched total (deduplicated)** row that counts shared hard links once across watched folders. Existing **v2** recordings keep their original logical-size semantics and are never migrated.

A real 2:36 recording (158 readings) of a from-scratch debug build of the WhatGrew desktop app ([docs/demo/demo-session.json](docs/demo/demo-session.json)). The build used **2.43 GB** at its peak (at `1:59`); deleting its intermediate files (`debug\build` and `debug\incremental`; `debug\deps` was not created by this Cargo version) returned **1.97 GB**; **0.46 GB** stayed behind — **+0.43 GB** in `wg-demo-target` (**+2.70 GB** logical change at the low point) and **+0.02 GB** unexplained change (volume change minus watched logical totals). The final folder scan was complete, with 1 of 22 scans incomplete (1 unreadable directory reported mid-build).

<p>
  <img src="docs/screenshots/idle.png" alt="WhatGrew idle screen with drive, duration, and watched folder picker" width="48%" />
  <img src="docs/screenshots/recording.png" alt="WhatGrew live recording chart" width="48%" />
</p>

## What it measures and what it doesn't

- **Logical sizes (v2) vs. allocated sizes (v3).** Existing v2 sessions record logical file sizes (where hard links may be counted more than once). New folder recordings emit v3, which uses OS-reported file allocation (`FileStandardInfo.AllocationSize` on Windows, checked `st_blocks * 512` on Linux and macOS), deduplicates hard links within each folder and across all watched folders in a batch, and reports sparse/compressed files according to OS-reported allocation. Individual folder rows may still overlap when links are shared between two watched folders; the deduplicated watched total counts each file once.
- **Allocation is an estimate.** Sparse files, compressed files, clones, snapshots, quotas, APFS shared container capacity, filesystem metadata, hard links reaching outside watched roots, and scan interval timing can all cause differences from whole-volume free-space changes.
- **Folder scans represent intervals, not one instant.** Shaded bands on the chart show when each scan started and finished; the scan closest to the peak may span a different interval than the peak sample.
- **Unexplained change is a residual.** In v2 it equals volume change minus watched logical totals; in v3 it equals volume change minus the deduplicated watched total. It does not identify what wrote the bytes or guarantee recoverable space.
- **Cloud-only and dataless items are excluded safely.** Placeholder files (`RECALL_ON_DATA_ACCESS`, `RECALL_ON_OPEN`, `OFFLINE` on Windows; `SF_DATALESS` on macOS) are counted in `cloud_only_files` and excluded from both `files` and `bytes`. Unsafe cloud/dataless directories are never queued or enumerated and mark the affected observation incomplete. `files` counts measured local files only.
- **Redirects and nested mounts are never followed.** Symlinks, junctions, unknown reparse points, special files (FIFOs, sockets, devices on Unix), and nested mounts (including Linux same-device bind mounts) are skipped.
- **Unreadable directories make a scan incomplete.** An observation with `complete: true` always has `unreadable_dirs == 0`; incomplete observations store `bytes: null`.
- **Metadata-only access.** The scanner never reads file contents or writes; it opens metadata-only handles to get current sizes (so NTFS does not return stale directory-entry sizes for actively growing files).
- **Bounded scans.** Each folder scan is capped at 2,000,000 entries and 60 seconds.
- **Sampling gap limit.** A shorter spike could have happened between ~1-second volume samples.

WhatGrew never guesses which process wrote a file, never deletes anything, and never recommends what to remove.

## Privacy

- **Local only.** No network requests, no telemetry, no accounts, and no background service.
- **Read-only.** The recorder never writes to watched drives or folders.
- **User-initiated and cancellable.** Recordings start only when you press **Record** (or run the CLI) and can be stopped or discarded at any time.
- **No full paths in saved sessions.** Session files store folder base names only — never full paths, host names, or volume identifiers. Saved folder base names may themselves contain personal information (such as a user name), so review them before sharing a session file.

## Install

No public release installers are published yet.

- **Windows:** Local unsigned test builds target `0.1.0` (`WhatGrew_0.1.0_x64-setup.exe`, per-user NSIS installer into `%LOCALAPPDATA%\WhatGrew` without admin rights). Hosted CI verification and Windows code signing are still pending, so an unsigned test build triggers Windows SmartScreen.
- **Linux and macOS:** Native recording adapters (`--volume <absolute-local-path>`), desktop picker integration, and Tauri packaging configs (`deb`/`appimage` on Linux x64, `dmg` on macOS native runner arch) are in source. Native hosted CI verification and macOS signing/notarization remain pending. Session `replay` works cross-platform.

## Website

The standalone static website lives in [`website/`](website/README.md) with zero runtime frameworks, zero telemetry, and relative (`./`) or GitHub Pages subdirectory (`SITE_BASE=/whatgrew/`) builds. Public download links remain disabled until verified, signed release assets are published.

## Build from source

Prerequisites:

- Rust toolchain (`x86_64-pc-windows-msvc` on Windows, with VS Build Tools and the Windows SDK)
- Node.js (20+)
- WebView2 runtime (bundled on Windows 11)

Build and run the CLI:

```powershell
cargo build --manifest-path core/Cargo.toml --bin whatgrew
```

Build or run the desktop app (in PowerShell with restricted script policy, use `npm.cmd`):

```powershell
cd desktop
npm ci
npm run build
npm run tauri dev
npm run tauri build
```

## CLI usage

Replay a saved v1, v2, or v3 session JSON file (portable, no OS disk probes):

```powershell
whatgrew replay docs/demo/demo-session.json
```

Record on Windows, Linux, or macOS (optional `--folder` is repeatable up to 8 times):

```powershell
# Windows
whatgrew record --drive C: --seconds 15
whatgrew record --drive C: --seconds 15 --folder "C:\path\to\watch"

# Linux and macOS (selects the containing local filesystem only; does not scan the target path)
whatgrew record --volume /path/on/local/volume --seconds 15
whatgrew record --volume /path/on/local/volume --seconds 15 --folder /path/on/local/volume/watch
```

### CLI exit and stdout contract

- **Success (exit `0`):** writes exactly one compact JSON object to stdout with no banners (v1 when no folders are watched, v3 with `allocated_unique` when 1–8 folders are watched on Windows). Sessions with missing readings still exit `0` with `incomplete: true`.
- **Error or cancel (nonzero exit):** writes nothing to stdout and prints a short static classification to stderr with no file paths, user names, or volume identifiers. First `Ctrl+C` or `Ctrl+Break` cancels cleanly; a second terminates the process.

Full schema rules are in [contracts/README.md](contracts/README.md) and measurement definitions are in [docs/session-contract.md](docs/session-contract.md).

## Light theme

WhatGrew follows your operating system light or dark theme automatically.

![WhatGrew session result in light theme](docs/screenshots/result-light.png)

## Earlier prototype

For historical UI exploration only, see the [design prototype (simulated data)](preview/README.md). It is not the real app and contains no real measurements.

## License

[MIT](LICENSE)
