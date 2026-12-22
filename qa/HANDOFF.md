# QA handoff · M1 acceptance tests for `whatgrew replay`

Owner: Kiro (Claude Sonnet). Scope: `qa/` only. No engine, desktop, contract, tool or documentation file was changed.

## Status

**The Rust replay CLI has not been tested.** No `whatgrew` binary exists. Cargo, the MSVC linker and the Windows SDK are missing on this machine (`core/HANDOFF.md` says the same), so `WHATGREW_BIN` could not be set to a real executable. All 237 binary cases are skipped. Skipped is not passed. No readiness verdict can be given until Codex runs the suite with the real binary.

What did run (Windows, Node v26.13.1, Node's built-in test runner, no dependencies):

| Command | Tests | Passed | Failed | Skipped | What it proves |
| --- | ---: | ---: | ---: | ---: | --- |
| `node --test qa/acceptance/replay.test.mjs` (`WHATGREW_BIN` unset) | 417 | 180 | 0 | 237 | Fixtures are internally consistent. Binary cases skipped. |
| `node --test qa/selftest/harness.test.mjs` | 261 | 261 | 0 | 0 | The suite passes a correct stand-in CLI and fails 23 deliberately broken ones. |
| `node --test qa/selftest/entrypoint.test.mjs` | 6 | 6 | 0 | 0 | `replay.test.mjs` skips with no binary and fails when `WHATGREW_BIN` is wrong. It passes fully against a working executable. |

The two `selftest` suites test the tests. They use a QA-written stand-in CLI (`qa/selftest/reference-cli.mjs`). They are not evidence about the Rust engine.

The 180 passing acceptance tests are: 45 valid fixtures checked against the oracle and spec identities, 130 invalid fixtures each rejected by the oracle for the documented reason, the scenario checklist, the generated-case constants, the generated-limit cases, the fixture-id check, and the contract-drift check. The drift check confirms `contracts/export.input.json` and `contracts/export.summary.json` still match the QA hand calculation.

## Files

```text
qa/acceptance/replay.test.mjs      entry point: consistency checks, then binary cases
qa/acceptance/consistency.mjs      fixture consistency checks (no binary needed)
qa/fixtures/valid/*.json           45 hand-calculated sessions with derivations
qa/fixtures/invalid/*.json         130 rejected inputs with the expected reason code
qa/lib/model.mjs                   independent oracle from the written spec (BigInt)
qa/lib/strict-json.mjs             strict JSON reader that keeps duplicate keys and number spellings
qa/lib/{runner,checks,fixtures,generators}.mjs
qa/lib/cases/*.mjs                 the 237 binary cases (shared by acceptance and self-tests)
qa/selftest/*                      harness checks, stand-in CLI, 23 fault variants
```

## Commands

Run from the repository root in PowerShell.

```powershell
# Fixture consistency only. Works without Rust. Binary cases are reported as skipped.
node --test qa/acceptance/replay.test.mjs

# With the real binary (Codex, after the Rust build works)
cargo build --manifest-path core/Cargo.toml --bin whatgrew
$env:WHATGREW_BIN = (Resolve-Path 'core/target/debug/whatgrew.exe').Path
node --test qa/acceptance/replay.test.mjs

# One area only, by test name
node --test --test-name-pattern="precision" qa/acceptance/replay.test.mjs

# Harness self-checks. Node only. About 25 s and 40 s.
node --test qa/selftest/harness.test.mjs
node --test qa/selftest/entrypoint.test.mjs
```

If Cargo uses a custom target directory, point `WHATGREW_BIN` at the real executable. The path is used as given. It is never looked up on `PATH` and never run through a shell. It may contain spaces. If `WHATGREW_BIN` is set but empty, missing, a directory or not startable, the suite fails. It does not skip.

With a real binary the expected totals are 418 tests (417 cases plus one startup check) and 0 skipped.

## Coverage

All expected values come from the written spec. `contracts/README.md` and `docs/session-contract.md` are the only inputs. The Rust source, the desktop reader, the preview and `tools/` were not read or imported.

| Area | Fixture ids (prefix) | Count |
| --- | --- | ---: |
| Normal recordings, including 40 → 16 → 37 GB, the 25-sample contract export, two shared-table rows, a 16-sample jittered 15 s session | `normal-*` | 9 |
| Temporary spikes, including 40 → 16 → 16 → 42 GB | `spike-*` | 5 |
| Negative net usage | `negative-net-*`, plus tie and precision cases that end above the baseline | 4+ |
| Tied peaks, including ties with the baseline, across a gap, final equal to minimum, three-way | `tie-*`, `spike-recovers-above-start`, `u64-max-dip-by-one-and-tie` | 5+ |
| Missing samples: middle, final, both, all after baseline, several gaps, gap right after baseline | `missing-*`, `tie-across-missing-reading`, `zero-baseline-gap-then-gain` | 9 |
| Zero baseline, unchanged drive | `zero-baseline-*`, `negative-net-zero-baseline-gain`, `normal-unchanged-drive` | 4 |
| Precision above 2^53 and u64 extremes, including net below −2^63 | `precision-*`, `u64-*` | 10 |
| Input formatting: minified, CRLF and tabs, reordered keys, escaped digits, surrounding whitespace | `format-*` | 4 |
| Invalid: syntax, encoding, structure | `invalid` group | 20 |
| Invalid: version, fields, samples, sample objects | | 36 |
| Invalid: elapsed time (first nonzero, repeated, decreasing, negative, fraction, type, range) | | 17 |
| Invalid: byte strings (null baseline, type, sign, whitespace, leading zero, fraction, exponent, hex, Unicode digits, over u64) | | 46 |
| Limits generated in memory: 10,001 samples rejected, 2 MiB exact accepted, 2 MiB + 1 and 8 MiB rejected, 100,000-deep nesting, 1,000,000 unclosed brackets, 100,000-digit byte count | `gen-boundary-2mib-exact`, `limit-*` | 7 |
| 10,000-sample cases with hand-derived answers: V shape, flat, gaps with valid final, gaps with missing final | `gen-10000-*` | 4 |
| Seeded random sessions (ties, gaps, values near 2^53 and 2^64) checked against the oracle | `random-seed-*` | 40 |
| Privacy: synthetic canaries in unknown keys, values, byte strings, version, elapsed, syntax errors, invalid UTF-8 | `privacy-*` | 11 |
| Privacy and CLI errors: missing file, directory, no arguments, `replay` with no path, unknown command | `cli-*` | 5 |
| Behavior: path with spaces and non-ASCII, relative path, read-only input, no file changes, byte-identical output on repeat, no waiting on a 9,007,199,254,740,991 ms timestamp | `behavior-*` | 6 |

Every fixture file carries a `derivation` (valid) or a `why` and a `reason` code (invalid). Consistency tests fail if a hand calculation disagrees with the oracle. They also fail if the oracle rejects an invalid fixture for a different reason than documented, or if a canary string is missing from its input.

### What each binary case checks

- **Accepted input:** no signal, exit 0, stdout is one JSON object. A strict reader checks the exact field set, canonical decimal strings (`"0"`, no `+`, no leading zeros, `"-…"` only for nonzero), integer `elapsed_ms` and `peak_at_ms`, and a boolean `incomplete`. The parsed result must equal the expected result, and every input sample must be preserved as given. Stdout and stderr must not repeat the input path, file or directory names, temp directory, working directory, home directory, OS user name, host name or an environment canary.
- **Rejected input:** no signal and no timeout. Exit status 1 to 255. **Stdout empty.** Stderr non-empty, at most 300 characters and 3 lines. Argument misuse is exempt from the length limit. Stderr must not contain panic or backtrace text, raw OS error text, an absolute path or a source-file reference. It must not repeat any value from the input, including the synthetic canaries.
- **No side effects:** the input file hash and modification time are unchanged and the directory listing is unchanged. A read-only input is accepted.

## Not covered

- **`record` and live recording.** Argument validation (`--seconds 0`, `301`, `C:\`, shares) is not tested because a faulty binary could start a real recording. Live behavior belongs to `node tools/check-core.mjs --live C:`. Identity change, missed deadlines and cancellation belong to `core/tests/recorder_fakes.rs`.
- **macOS and Linux.** The contract says replay must work there. This suite ran on Windows only. Run it on each OS with its own binary.
- **Bounded memory.** Oversized input is checked for rejection, not for how much memory the binary used.
- **Extra arguments** (`replay a.json b.json`). The contract does not say.
- **The desktop reader.** `desktop/test/session.test.mjs` and `tools/check-core.mjs` cover it.

## Interpretation calls

The contract does not settle these. A failing test in this list may be a spec question, not an engine bug. Codex owns the contract, so please decide.

| Test id | QA expectation | Why |
| --- | --- | --- |
| `gen-boundary-2mib-exact` | A file of exactly 2,097,152 bytes is accepted. 2,097,153 is rejected. | "Bound replay input to 2 MiB." |
| `duplicate-version`, `duplicate-samples`, `sample-duplicate-field`, `privacy-duplicate-unknown-key` | Duplicate keys are rejected. | "Exactly two fields" and "reject unknown fields". Last-one-wins parsers would accept. |
| `format-escaped-digit-string` | `"\u0031\u0030\u0030"` is accepted and output as `"100"`. | The decoded value is canonical. `core/HANDOFF.md` says the engine agrees. |
| every rejected case | Stderr is 1 to 300 characters and 1 to 3 lines. | QA reading of "short classification". Argument misuse is exempt. |
| every rejected case | Exit status 1 to 255. | The contract only says nonzero. Crash codes and signals fail. |
| `cli-missing-file`, `cli-directory-as-input`, `cli-no-arguments`, `cli-replay-without-path`, `cli-unknown-command` | Nonzero, empty stdout, short stderr, no path repeated. | The contract does not name these failures. |

Deliberately **not asserted** because the contract is silent: `1.0` or `1e0` as `version`, `-0` or exponent forms for `elapsed_ms`, and a UTF-8 BOM. `core/HANDOFF.md` says the engine rejects all of these.

## Discovered problems

- **None in the engine.** It has not been run.
- **Own fixture error, fixed.** `privacy-duplicate-unknown-key` documented the wrong reason code. The consistency check caught it on the first run.
- **Stale statement in `core/HANDOFF.md`.** It says `qa/acceptance/replay.test.mjs` is not present. It is now.
- **Risk to watch for, not an observed failure.** Common Rust parsers put the offending key or value in error text, for example "unknown field `…`" or "invalid type: string \"…\"". The eleven `privacy-*` fixtures would catch that. `core/HANDOFF.md` says the engine uses fixed messages. Only a run with the real binary can confirm it.

## Integration instructions for Codex

1. Build the binary and set `WHATGREW_BIN` (see Commands).
2. Run `node --test qa/acceptance/replay.test.mjs`. Expect 418 tests and 0 skipped. Treat any skipped binary test as not ready.
3. Reading a failure: a title starts with the fixture id. For valid fixtures, open the id in `qa/fixtures/valid/*.json` and compare `derivation` with the output. For invalid fixtures the title shows the documented reason code, for example `(bytes.format)`. If a test in the interpretation table fails, decide whether the contract or the engine should change.
4. Add this command to the M1 sequence after `cargo build`. The existing line in `TEAM.md` already matches.
5. Run `node tools/check-core.mjs --live C:` yourself. This suite never records.
6. Report back if a QA fixture looks wrong. QA owns `qa/`, so file the question in this handoff or ask QA. Please do not edit fixtures to make a test pass.

## Fixture format

`qa/fixtures/valid/*.json` is an array of `{ id, title, derivation, samples, summary }`. `samples` is `[[elapsed_ms, "bytes" or null], …]`. The test writes it out as a v1 document. The expected full result is `{ version: 1, samples (as given), summary }`. A case may add `inputRaw` (the exact file text) for formatting variants. Then `samples` is the hand-written expected list, and a check confirms the two agree.

`qa/fixtures/invalid/*.json` is an array of `{ id, reason, why, canaries? }` plus exactly one of:

- `text`: the file text.
- `latin1`: text whose characters become single bytes (for invalid UTF-8).
- `template` and `value`: a raw JSON `value` dropped into a valid document. Templates are `bytes@0`, `bytes@1`, `elapsed@1`, `sample@1`, `version`, `samples`.

Tokens `@B@`, `@S0@`, `@S1@`, `@S2@` expand to a valid base document and its samples.

## Privacy of this suite

All canaries are synthetic (for example `canary_user_qa7`). Test sandboxes live under the OS temp directory in a folder with spaces and are removed afterwards. At run time the leak checks read the current OS user name and host name to make sure the binary does not repeat them. They are held in memory only. They are never written to a fixture, a log or this file. No test writes workloads to disk, starts a recording or installs anything.
