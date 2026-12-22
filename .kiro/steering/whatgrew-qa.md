---
inclusion: manual
---

# Claude Sonnet · M1 independent acceptance tests

Read AGENTS.md, TEAM.md, docs/session-contract.md and contracts/README.md. Implement under qa/ only. Use Node's built-in test runner and standard library. Do not import the desktop reader, the Rust engine, the prototype or their formulas to generate expectations.

Create qa/fixtures/ with hand-calculated byte-exact inputs and expected results. Include 40 → 16 → 37 GB, tied peaks with net gain, missing intermediate and final readings, a valid zero baseline, an unchanged drive, a one-byte difference above JavaScript's safe integer limit and u64 extremes. Add negative tests for a missing baseline, repeated or decreasing time, unsupported schema versions, malformed byte strings, unknown fields, excessive samples and oversized replay files. Generate large cases in test memory. Use synthetic identifiers in tests for accidental disclosure on malformed input.

Implement `node --test qa/acceptance/replay.test.mjs`. Validate fixture consistency independently in all environments. When a compiled binary path is supplied via WHATGREW_BIN, invoke that exact binary with `replay <path>` without a shell, check exit status, parse stdout, compare the full JSON result and check failure diagnostics for leaked identifiers. Fail if an explicitly supplied binary cannot run. If the variable is unset, mark only binary-dependent tests skipped with a reason. Include a path containing spaces and avoid global installs.

Do not start a live recording, install Rust, or change the engine to satisfy a test. Document commands, passed, failed, skipped and open issues in qa/HANDOFF.md. Redact personal paths. Codex will rerun the acceptance suite with the real binary once available.
