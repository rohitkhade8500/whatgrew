# Contributing to WhatGrew

Thank you for helping improve WhatGrew. Keep all changes local-only, read-only toward watched drives and folders, and free of network calls, telemetry, or personal identifiers in logs, errors, and fixtures.

## Prerequisites

- Rust (with `rustfmt` and `clippy`)
- Node.js (20+)
- On Windows: MSVC Build Tools, Windows SDK, and WebView2 (for `desktop/src-tauri`)

## Build

```powershell
# Core library and CLI (zero external dependencies)
cargo build --manifest-path core/Cargo.toml --bin whatgrew

# Desktop frontend and Tauri app (use npm.cmd on Windows if PowerShell blocks npm.ps1)
cd desktop
npm ci
npm run build
npm run tauri build
```

## Run tests

Run these from the repository root:

```powershell
# Core (Rust)
cargo fmt --manifest-path core/Cargo.toml --check
cargo clippy --manifest-path core/Cargo.toml --all-targets -- -D warnings
cargo test --manifest-path core/Cargo.toml

# Desktop backend (Rust / Tauri)
cargo fmt --manifest-path desktop/src-tauri/Cargo.toml --check
cargo clippy --manifest-path desktop/src-tauri/Cargo.toml --all-targets -- -D warnings
cargo test --manifest-path desktop/src-tauri/Cargo.toml

# Desktop frontend build and Node unit tests
cd desktop
npm run build
cd ..
node --test desktop/test/session.test.mjs desktop/test/format.test.mjs tools/test/live-checks.test.mjs tools/test/verify-packages.test.mjs

# Independent QA acceptance suite and self-tests
$env:WHATGREW_BIN = (Resolve-Path 'core/target/debug/whatgrew.exe').Path
node --test qa/acceptance/replay.test.mjs
node --test qa/selftest/harness.test.mjs
node --test qa/selftest/entrypoint.test.mjs

# End-to-end replay check through the desktop reader
node tools/check-core.mjs

# Standalone website build, tests, and GitHub Pages subdirectory verification
npm --prefix website ci
npm --prefix website run build
npm --prefix website test
npm --prefix website run verify:subpath
```

On Linux and macOS, run the same checks with `WHATGREW_BIN=core/target/debug/whatgrew` (CLI recording uses `--volume <absolute-local-path>`). Native Linux and macOS CI jobs are configured in `.github/workflows/ci.yml`; verify hosted status on the target platform after pushing.

## Contract-driven QA rule

Tests and fixtures under `qa/` are **derived strictly from the contract** ([contracts/README.md](contracts/README.md) and [docs/session-contract.md](docs/session-contract.md)), not from reading implementation code in `core/` or `desktop/`.

- If a behavior changes or a new schema invariant is added, update the contract first.
- Keep fixtures free of real paths, user names, host names, and volume identifiers; use synthetic canaries for privacy tests.

## Filing issues

Please include:

- Your OS and WhatGrew version (`0.1.0` or commit hash).
- Steps to reproduce, expected behavior, and actual behavior.
- Any relevant test output — **strip personal paths, user names, host names, and volume identifiers** before posting.

## License

Contributions are licensed under the [MIT License](LICENSE).
