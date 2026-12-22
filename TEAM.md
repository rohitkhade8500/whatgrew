# WhatGrew · First working recorder

Open `C:\Coding\open source\WhatGrew` as the workspace in each IDE. Start a fresh conversation for each prompt. The shared files carry the results between IDEs. These assignments are prepared locally. There is no background synchronization of chat messages.

**Done means** a 15-second, user-initiated recording from one Windows drive produces real available-byte observations, and the desktop reader accepts its peak, recovery and signed final change. Folder attribution, the native window and public distribution have their own follow-up tasks. This milestone intentionally makes no claim about which process consumed the space.

## 1. Antigravity · Gemini Helium · Extra

Start here. [Helium settings](https://antigravity.google/docs/models/) call this thinking level Extra. Its job is the Rust recorder and native OS integration. [Core brief](.agents/rules/whatgrew-core.md)

```text
Implement WhatGrew M1 now. Read AGENTS.md, TEAM.md, .agents/rules/whatgrew-core.md and contracts/README.md. Own core/ only. Build the Rust library and whatgrew CLI, first replay and then the read-only Windows recorder. Run the M1 checks including the 15-second C: test if supported. If tools are missing, continue coding and list exactly what could not run. Write core/HANDOFF.md. Leave the UI, website and QA files alone.
```

## 2. Kiro · Claude Sonnet 5.5

Run this in parallel with step 1. This role writes independent tests based on the documented examples. Its work can start with Node alone. [QA brief](.kiro/steering/whatgrew-qa.md)

```text
Implement WhatGrew M1 acceptance tests. Read AGENTS.md, TEAM.md, .kiro/steering/whatgrew-qa.md and contracts/README.md. Own qa/ only. Create independent fixtures and a Node test suite for the replay CLI. Start now even if Rust is unavailable. Run what you can, distinguish skipped binary checks, and write qa/HANDOFF.md. Do not modify the engine or desktop.
```

## 3. Kiro · Claude Opus 5.5

Use a new chat once both handoffs exist. Reserve the deeper review for actual code, its tests and any remaining blockers. [Review brief](.kiro/steering/whatgrew-review.md) · [Kiro model list](https://kiro.dev/docs/models/available-models/)

```text
Review WhatGrew M1. Read AGENTS.md, TEAM.md, .kiro/steering/whatgrew-review.md and both HANDOFF.md files in core/ and qa/. Inspect the code and test evidence against contracts/README.md. Prioritize wrong disk measurements, missed samples, privacy leaks and false passing tests. Write only reviews/m1.md with severity, file and line, reproduction, owner and an integration verdict. Leave implementation unchanged.
```

## 4. Codex · Integration

Codex owns the session format, desktop client, integration tests, shared decisions and release readiness. Once the handoffs are present, Codex can read them directly in this workspace. No need to paste long transcripts.

```text
Integrate WhatGrew M1. Read core/HANDOFF.md, qa/HANDOFF.md and reviews/m1.md. Verify the actual source, resolve blocking findings with the owners, run the checks in TEAM.md and report what passed on Windows. If the recorder is ready, wire it to the desktop Record, Stop and Replay flow.
```

### M1 checks

Run from the root in PowerShell. Helium runs the Rust checks and both tools/check-core.mjs commands. Sonnet can run its fixture suite independently. Codex runs the full sequence after handoff. No test should write workloads to the user's disk to simulate growth.

```powershell
node --test desktop/test/session.test.mjs
cargo fmt --manifest-path core/Cargo.toml --check
cargo clippy --manifest-path core/Cargo.toml --all-targets -- -D warnings
cargo test --manifest-path core/Cargo.toml
cargo build --manifest-path core/Cargo.toml --bin whatgrew
$env:WHATGREW_BIN = (Resolve-Path 'core/target/debug/whatgrew.exe').Path
node --test qa/acceptance/replay.test.mjs
node tools/check-core.mjs
node tools/check-core.mjs --live C:
```

The last command is the only live test. Run it on Windows with a local fixed C: drive. If Cargo has a custom target directory, set WHATGREW_BIN to the actual executable location. Do not treat skipped tests as evidence of readiness. Capturing a flat line on a quiet drive is a valid result.

### Setup and next milestones

- The initial machine check found Node, Git and a WebView2 directory. Cargo, rustc, rustup, a Visual Studio C++ installation and the Windows SDK were not detected in the usual locations. Check again from the IDE terminal. The Rust MSVC build needs a working linker and SDK. The [Windows prerequisites for Tauri 2](https://v2.tauri.app/start/prerequisites/) cover Desktop development with C++, WebView2 and Rust. System installers are separate from the source tasks.
- Codex owns the proposed Tauri 2 shell. Use the Rust library in-process and send typed session data to the UI. The CLI is for testing and automation. Provide a visible recording state, Stop, gaps, replay and a local redacted report. Preserve the sample preview separately.
- Helium adds explicitly selected folder observations and native macOS and Linux adapters in follow-up work. Sonnet adds reproducible tests. Opus reviews cross-platform correctness. Verify each OS on its own hardware or runner.
- Codex owns the separate website. Leave the existing prototype untouched during M1. Use [CompressO](https://compresso.codeforreal.com/) as the reference for concise navigation, a plain-language promise, a prominent real app window and direct download and GitHub actions when available. Show actual results and specific tasks. Replace generic decorative effects and stock feature grids with original WhatGrew screenshots and clear explanations. Do not invent releases, stars or testimonials.
