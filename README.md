# WhatGrew

See where your disk space went during a task, and what stayed behind.

![WhatGrew session result showing Peak, Returned, Still used, and What grew](docs/screenshots/result.png)

## What it does

Pick a local fixed drive, set a duration (1 to 300 seconds), and optionally add up to 8 folders to watch. WhatGrew samples free space roughly once a second and summarizes:

- **Peak** — largest observed drop in free space from the starting reading, and when it happened.
- **Returned** — free space recovered from the lowest point by the end of the run.
- **Still used** — net change at finish (shown as **More free at finish** when free space ends higher than it started).
- **What grew** — per-folder change near the peak and at finish, plus **Outside watched folders** for the difference between the volume change and watched folder totals.

The screenshot above comes from a real 90-second Windows recording saved in [docs/demo/demo-session.json](docs/demo/demo-session.json) while running `cargo build --release` on `core/` and deleting `release\build` midway through.

<p>
  <img src="docs/screenshots/idle.png" alt="WhatGrew idle screen with drive, duration, and watched folder picker" width="48%" />
  <img src="docs/screenshots/recording.png" alt="WhatGrew live recording chart" width="48%" />
</p>

## What it measures and what it doesn't

- **Logical file sizes, not allocated clusters.** Small files and sparse files can differ from actual space on disk.
- **Hard links may be counted more than once.** Toolchains such as `pnpm` stores can over-attribute growth across watched directories.
- **Folder scans represent intervals, not one instant.** Shaded bands on the chart show when each scan started and finished.
- **Cloud-only and offline files are excluded.** Placeholders (`RECALL_ON_DATA_ACCESS`, `RECALL_ON_OPEN`, `OFFLINE`) are counted in `cloud_only_files` and excluded from both `files` and `bytes`. `files` counts measured local files only.
- **Reparse points are never followed.** Symlinks, junctions, and other reparse points are skipped.
- **Unreadable directories make a scan incomplete.** An observation with `complete: true` always has `unreadable_dirs == 0`; incomplete observations store `bytes: null`.
- **Metadata-only access.** The scanner never reads file contents or writes; it opens metadata-only handles to get current sizes (so NTFS does not return stale directory-entry sizes for actively growing files).
- **Bounded scans.** Each folder scan is capped at 2,000,000 entries and 60 seconds.
- **Sampling gap limit.** A shorter spike could have happened between ~1-second volume samples.

WhatGrew never guesses which process wrote a file, never deletes anything, and never recommends what to remove.

## Privacy

- **Local only.** No network requests, no telemetry, no accounts, and no background service.
- **Read-only.** The recorder never writes to watched drives or folders.
- **User-initiated and cancellable.** Recordings start only when you press **Record** (or run the CLI) and can be stopped or discarded at any time.
- **No paths in saved sessions.** Session files store folder base names only — never full paths, user names, host names, or volume identifiers.

## Install

- **Windows:** Per-user NSIS installer built from version `0.1.0` (`WhatGrew_0.1.0_x64-setup.exe`, installs into `%LOCALAPPDATA%\WhatGrew` without admin rights).
  - **Note:** This build is currently **unsigned**, so Windows SmartScreen will show a warning when you run the installer.
- **macOS and Linux:** Planned for desktop recording. Session `replay` already works cross-platform.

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

Replay a saved v1 or v2 session JSON file (portable, no OS disk probes):

```powershell
whatgrew replay docs/demo/demo-session.json
```

Record on Windows (optional `--folder` is repeatable up to 8 times):

```powershell
whatgrew record --drive C: --seconds 15
whatgrew record --drive C: --seconds 15 --folder "C:\path\to\watch"
```

### CLI exit and stdout contract

- **Success (exit `0`):** writes exactly one compact JSON object to stdout with no banners (v1 when no folders are watched, v2 when 1–8 folders are watched). Sessions with missing readings still exit `0` with `incomplete: true`.
- **Error or cancel (nonzero exit):** writes nothing to stdout and prints a short static classification to stderr with no file paths, user names, or volume identifiers. First `Ctrl+C` or `Ctrl+Break` cancels cleanly; a second terminates the process.

Full schema rules are in [contracts/README.md](contracts/README.md) and measurement definitions are in [docs/session-contract.md](docs/session-contract.md).

## Light theme

WhatGrew follows your operating system light or dark theme automatically.

![WhatGrew session result in light theme](docs/screenshots/result-light.png)

## License

[MIT](LICENSE)
