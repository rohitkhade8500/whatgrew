# WhatGrew Â· Delivery plan

## Working arrangement

| Who | Responsibility |
| --- | --- |
| Codex | Product priorities, architecture, exact prompts, acceptance criteria and decisions after reviewing evidence |
| Antigravity Â· Gemini Helium Extra | Day-to-day engineering across the repository, including implementation, debugging, tests, UI, CI, website and release preparation |
| Kiro Â· Claude Opus 5.5 | A narrowly scoped second opinion only if the user chooses to escalate a specific issue |
| Project owner | Publishing decisions, GitHub pushes and releases |

One active engineering assignment at a time. Helium reports results in the workspace. Codex reads the handoff, checks evidence and prepares the next prompt. Routine development does not consume Kiro credits. If an issue remains after Helium reproduces it and tries a fix, include the smallest failing example, attempted fix and remaining decision. Codex can then advise whether Opus would add value.

## M13 Â· Source review and hosted verification

Review the candidate source against the M12 checks. Keep the replay-first website active and leave public downloads disabled until release approval. The owner controls branch creation, commits, pushes, pull requests, workflow dispatch and publication. Review native Windows, Linux, macOS and website checks on the same revision before test packaging. Report pending checks explicitly.

The measurement rules are in [the session contract](docs/session-contract.md) and the recording formats are in [contracts](contracts/README.md). See [the contribution guide](CONTRIBUTING.md) for clean checkout commands. Internal development notes and optional IDE skills are maintained separately.

## Verification

Use [CONTRIBUTING.md](CONTRIBUTING.md) for format, Clippy, Rust tests, CLI build and frontend build. In a Windows PowerShell terminal at the repository root, run the remaining checks with the compiled CLI selected.

```powershell
node --test desktop/test/ tools/test/
$env:WHATGREW_BIN = (Resolve-Path 'core/target/debug/whatgrew.exe').Path
node --test qa/acceptance/replay.test.mjs
node tools/check-core.mjs
& $env:WHATGREW_BIN replay docs/demo/demo-session.json
node --test qa/selftest/harness.test.mjs
node --test qa/selftest/entrypoint.test.mjs
```

Check for zero skipped binary cases. A local pass cannot confirm hosted status. If the Windows junction test cannot create its temporary fixture, report the environmental cause and retry in an appropriate local development environment. Do not remove the assertion.

## Queued work Â· Wait for the next prompt

- **Launch** â€” Owner review of hosted evidence, public distribution and publishing.
