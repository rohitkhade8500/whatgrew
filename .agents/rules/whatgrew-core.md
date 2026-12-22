---
trigger: always_on
description: WhatGrew M1 recorder implementation in core/
---

# Gemini Helium · M1 implementation

This is an implementation assignment. Read AGENTS.md, TEAM.md, docs/session-contract.md and contracts/README.md. For M4, write only under core/, tools/, desktop/, contracts/, docs/, the root README.md, LICENSE, CONTRIBUTING.md and .github/ (do not edit qa/, reviews/, preview/ or website/). The Rust crate is independent, with core/Cargo.toml, a library, a thin whatgrew CLI and a lockfile. Keep native code behind platform-specific compilation boundaries.

1. Check cargo, rustc, rustup, the MSVC linker and the Windows SDK. Check the user Cargo directory and Visual Studio discovery tools if PATH is incomplete. If unavailable, give the precise missing components and continue writing code and tests. Do not install system software or report an unrun build as passed.
2. Implement replay first. Separate the state machine and typed measurements from I/O. Inject time and volume providers for deterministic tests. Match v1 exactly. Compute signed differences with i128 or equivalent. No hardcoded fixture answers. Reject malformed, oversized and out-of-order inputs without panicking. Keep diagnostics free of personal information.
3. Implement the bounded Windows record command in the same milestone. Use the caller's available bytes from [GetDiskFreeSpaceExW](https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-getdiskfreespaceexw). Check the local fixed drive root and use [a stable volume identifier](https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-getvolumenameforvolumemountpointw) internally across reads. Do not mix measurements across devices. Test identity change, missed deadlines, cancellation and recovery via fakes. Use a monotonic clock and preserve actual measurement times. No file enumeration or filesystem writes by the recorder.
4. Format and run clippy with warnings denied, unit tests, the fixture check and the explicit 15-second local Windows smoke test from TEAM.md when supported. Replay must remain portable. Keep the Windows integration optional for test environments.
5. Write core/HANDOFF.md with changed paths, commands, results, blocked checks and assumptions. Include deidentified duration and sample count for the live run if executed. Do not touch the UI, independent tests, contracts, prototype, website or root workspace settings.
