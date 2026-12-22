# QA handoff · M3 independent acceptance tests (v1 + v2)

Owner: independent QA engineer. Scope: `qa/` only. No engine, desktop, contract, tool, review or coordination file was changed.

## Independence note

Every expected value, oracle rule, fixture derivation and mutant in this suite was derived strictly from `contracts/README.md` and `docs/session-contract.md`. Nothing under `core/`, `desktop/` or `tools/` (including `core/HANDOFF.md` and `desktop/HANDOFF.md`) was opened, read or imported.

## Test results

Ran on Windows with Node `v26.13.1`, Node's built-in test runner and standard library only (no dependencies, no live recording started, no engine build invoked).

| Command | Tests | Passed | Failed | Skipped | Duration | What it proves |
| --- | ---: | ---: | ---: | ---: | ---: | --- |
| `node --test qa/acceptance/replay.test.mjs` (`WHATGREW_BIN` unset) | 597 | 265 | 0 | 332 | 0.47 s | All 71 valid fixtures, 189 invalid fixtures and 5 meta-checks agree with the oracle and spec identities. All 332 binary cases skipped. |
| `node --test qa/acceptance/replay.test.mjs` (`WHATGREW_BIN` = `core/target/debug/whatgrew.exe`) | 598 | 598 | 0 | 0 | 12.01 s | Preflight plus all 332 binary cases (v1 replay, v2 replay, privacy, behavior, CLI errors, 9 `record-args`) and all 265 consistency checks pass against the real CLI. |
| `node --test qa/selftest/harness.test.mjs` | 364 | 364 | 0 | 0 | 49.29 s | The stand-in CLI passes all 332 cases and fails all 31 deliberately broken mutants (23 M1 + 3 `record-args` + 5 v2). |
| `node --test qa/selftest/entrypoint.test.mjs` | 6 | 6 | 0 | 0 | 54.14 s | `replay.test.mjs` skips only binary cases when `WHATGREW_BIN` is unset, fails when `WHATGREW_BIN` is empty/missing/directory/non-WhatGrew, and passes all cases with 0 skipped against a working executable. |

The two `selftest` suites use a QA-owned stand-in CLI (`qa/selftest/reference-cli.mjs`) to test the suite itself; they are not evidence about the Rust engine.

### Failing binary tests

**None.** All 598 tests passed and 0 were skipped with `WHATGREW_BIN` set to `core/target/debug/whatgrew.exe`.

Note on one QA self-test adjustment during this run: on the first `harness.test.mjs` run (363 passed, 1 failed), `v2-peak-uses-latest` survived `v2-incomplete-last-obs` because in that fixture the latest *complete* observation (`obs1`) also happens to be the closest to `peak_at_ms`. Its mutant target list in `qa/selftest/mutants.mjs` was updated to `v2-incomplete-middle-obs` (where the closest complete observation is `obs2` and the latest complete observation is `obs3`), after which `harness.test.mjs` passed 364/364. No acceptance test or assertion was weakened or deleted.

## M2-3 resolution: `record-args` coverage

This closes review finding **M2-3** (`reviews/m2.md`). `qa/lib/cases/record-args-cases.mjs` adds 9 process-level argument-validation cases for `whatgrew record` (all 9 ran and passed against `core/target/debug/whatgrew.exe`, and 3 matching mutants in `qa/selftest/mutants.mjs` catch lenient seconds, lenient drive and leaked drive errors):

| Case id | Arguments tested | Safety invariant |
| --- | --- | --- |
| `record-seconds-0` | `record --drive C: --seconds 0` | Invalid seconds; cannot start recording |
| `record-seconds-301` | `record --drive C: --seconds 301` | Invalid seconds; cannot start recording |
| `record-seconds-leading-zero` | `record --drive C: --seconds 015` | Invalid seconds spelling; cannot start recording |
| `record-drive-with-backslash` | `record --drive C:\ --seconds 15` | Invalid drive (path, not drive letter) |
| `record-drive-unc-share` | `record --drive \\server\share --seconds 15` | Invalid drive (UNC share); also verifies share is not echoed |
| `record-missing-drive` | `record --seconds 15` | Missing `--drive` |
| `record-missing-seconds` | `record --drive C:` | Missing `--seconds` |
| `record-duplicate-drive` | `record --drive C: --drive C:` | Duplicate `--drive`, missing `--seconds` |
| `record-duplicate-seconds` | `record --seconds 15 --seconds 15` | Duplicate `--seconds`, missing `--drive` |

Safety rule: no case combines a valid drive with valid seconds. Each runs with a 3-second timeout and asserts nonzero exit status (1–255), empty stdout, short stderr (1–300 chars, 1–3 lines), no forbidden diagnostics and no leaked paths/canaries.

## Files

```text
qa/acceptance/replay.test.mjs              entry point: consistency checks, then binary cases
qa/acceptance/consistency.mjs              fixture consistency checks for v1 and v2 (no binary needed)
qa/fixtures/valid/*.json                   45 v1 + 26 v2 = 71 hand-calculated sessions with derivations
qa/fixtures/invalid/*.json                 130 v1 + 59 v2 = 189 rejected inputs with reason codes and "why"
qa/lib/model.mjs                           independent v1 + v2 oracle from the written contract (BigInt)
qa/lib/strict-json.mjs                     strict JSON reader preserving duplicate keys and number spellings
qa/lib/{runner,checks,fixtures,generators}.mjs
qa/lib/cases/*.mjs                         332 binary cases across 8 groups
qa/selftest/*                              stand-in CLI, entrypoint test, harness test, 31 mutants
```

## Coverage

### v1 coverage (unchanged behavior)

- **Valid v1 fixtures (45):** `formatting.json` (4), `normal.json` (9), `precision-and-u64.json` (10), `spikes-and-negative-net.json` (9), `ties-and-missing.json` (13).
- **Invalid v1 fixtures (130):** `bytes.json` (46), `elapsed.json` (17), `privacy-canaries.json` (11), `schema.json` (36), `syntax-and-structure.json` (20).
  - **Contract update for `version-2`:** in `qa/fixtures/invalid/schema.json`, `version-2` (`{"version":2,"samples":[...]}` without `folders`) remains rejected, with its documented oracle reason updated from `version.invalid` to `schema.missing_field` ("Version 2 without folders field"). `any-version` in `qa/selftest/mutants.mjs` and the `REQUIRED` checklist in `qa/acceptance/consistency.mjs` now reference `v2-version-3` for unsupported schema version.
- **Generated / random / behavior / CLI / record-args:** 5 generated valid cases (including 10,000-sample cases and `gen-boundary-2mib-exact`), 6 v1 limit rejection cases (plus 1 v2 limit case below), 40 seeded random v1 sessions, 6 behavior cases, 5 CLI error cases, 9 `record-args` cases.

### New v2 coverage

Oracle (`qa/lib/model.mjs`), strict output shape and preservation checks (`qa/lib/checks.mjs`), fixture loader (`qa/lib/fixtures.mjs`), consistency spec-identity checks (`qa/acceptance/consistency.mjs`), and stand-in CLI (`qa/selftest/reference-cli.mjs`) now support both v1 and v2 while keeping v1 output and validation unchanged.

**Valid v2 fixtures (26):**

| File | Count | Coverage |
| --- | ---: | --- |
| `qa/fixtures/valid/v2-core-arithmetic.json` | 10 | `v2-folders-grow`, `v2-folders-shrink`, `v2-growth-and-shrink-mix`, `v2-folders-zero-unexplained` (canonical `"0"` and `cloud_only_files`), `v2-unexplained-negative`, `v2-unexplained-negative-volume-gain`, `v2-unexplained-above-2p53` (`19999999999999999`), `v2-unexplained-above-2p53-neg` (`-20000000000000001`), `v2-unexplained-beyond-i64-neg` (`-3 * u64::MAX`), `v2-unexplained-beyond-i64-pos` (`+3 * u64::MAX`) |
| `qa/fixtures/valid/v2-peak-and-incomplete.json` | 11 | `v2-peak-midpoint-closest` (midpoint beats closer endpoint and latest), `v2-peak-midpoint-tie` (exact tie, earlier wins), `v2-peak-midpoint-tie-nonfirst` (tie between middle observations), `v2-peak-midpoint-half-ms` (exact `|(s+f)-2*peak_at_ms|` beats integer floor), `v2-peak-midpoint-large-ms` (`started_ms + finished_ms > 2^54`), `v2-peak-single-obs` (1 obs, `started_ms === finished_ms`), `v2-obs-adjacent-no-gap` (`obs[i].started_ms === obs[i-1].finished_ms`), `v2-incomplete-first-obs` (volume `incomplete` stays `false`, folder & unexplained `null`), `v2-incomplete-last-obs` (peak kept, final & unexplained `null`), `v2-incomplete-middle-obs` (incomplete obs centered on `peak_at_ms` skipped), `v2-null-volume-net` (folder changes kept, unexplained `null`) |
| `qa/fixtures/valid/v2-limits-and-labels.json` | 5 | `v2-folders-8-max` (8 folders in order), `v2-label-64-chars` (64 ASCII), `v2-label-64-unicode-chars` (64 `é` = 128 UTF-8 bytes), `v2-duplicate-folder-labels` (`[interpretation]`), `v2-obs-max-counts` (`files` and `cloud_only_files` at `9007199254740991`) |

**Invalid v2 fixtures (59) + generated v2 limit (1):**

| File | Count | Coverage |
| --- | ---: | --- |
| `qa/fixtures/invalid/v2-schema.json` | 22 | `version: 3` with and without `folders`, `version: 2.0`, `version: 1` with `folders`, missing `samples`, unknown top-level field, duplicate `folders`, `folders` object/null/0/9, folder non-object/missing/unknown/duplicate, `observations` object/empty, observation non-object/missing/unknown/duplicate |
| `qa/fixtures/invalid/v2-labels.json` | 12 | Empty, 65 ASCII, 65 `é`, non-string, `/`, `\`, `:`, `\u0000` (NUL), `\n` control, `\u007f` (DEL), `.`, `..` (note: `/`, `\`, `:`, NUL, control chars, `.`, `..` are explicitly forbidden by `contracts/README.md`, not interpretations) |
| `qa/fixtures/invalid/v2-observations.json` | 18 | `started_ms > finished_ms`, overlap, out-of-order, negative/over-max/string times, `bytes` non-null while `complete: false`, `bytes` null while `complete: true`, leading zero / over-u64 / number `bytes`, negative/over-max/string counts, string/number `complete` |
| `qa/fixtures/invalid/v2-privacy.json` | 7 | `privacy-v2-*` synthetic canaries inside label with path separator, overlong label, label with control char, unknown top-level key/value, unknown folder key/value, unknown observation key/value, observation `bytes` string |
| Generated limit (`generated-cases.mjs`) | 1 | `limit-v2-10001-observations` (10,001 observations in one folder, under 2 MiB total) |

**New v2 self-test mutants (5, bringing total from 26 to 31):**

- `v2-peak-tie-latest`: uses `<=` instead of `<` on midpoint distance — fails `v2-peak-midpoint-tie`, `v2-peak-midpoint-tie-nonfirst`.
- `v2-peak-uses-latest`: picks the latest complete observation for `peak_change_bytes` — fails `v2-peak-midpoint-closest`, `v2-growth-and-shrink-mix`, `v2-incomplete-middle-obs`.
- `v2-missing-null-handling`: treats `null` observation `bytes` and `null` volume `net_bytes` as `0` — fails `v2-incomplete-first-obs`, `v2-incomplete-last-obs`, `v2-incomplete-middle-obs`, `v2-null-volume-net`.
- `v2-unexplained-sign-flip`: computes `sum(final_change_bytes) - net_bytes` — fails `v2-folders-grow`, `v2-folders-shrink`, `v2-unexplained-negative`, `v2-unexplained-above-2p53`.
- `v2-loose-folder-limit`: accepts 9 folders — fails `v2-folders-9`.

Binary case totals by group (332): `valid` 71, `generated` 5, `limits` 7, `random` 40, `invalid` 171, `privacy` 23, `behavior` 6, `record-args` 9.

## Commands

Run from the repository root in PowerShell:

```powershell
# Consistency only (no binary; 332 binary cases skipped)
node --test qa/acceptance/replay.test.mjs

# Full acceptance run with the built CLI (expect 598 tests, 0 skipped)
$env:WHATGREW_BIN = (Resolve-Path 'core/target/debug/whatgrew.exe').Path
node --test qa/acceptance/replay.test.mjs

# Self-tests (Node only; ~50 s each)
node --test qa/selftest/harness.test.mjs
node --test qa/selftest/entrypoint.test.mjs
```

## Interpretation calls and open contract questions for Kiro

| Item | QA expectation / handling | Why it is noted |
| --- | --- | --- |
| `v2-duplicate-folder-labels` (`[interpretation]`) | Two folders with the same `label` (`"build"`) are accepted. | `contracts/README.md` does not require labels in v2 replay input to be unique, and two watched paths can share a basename. |
| `complete: true` with `unreadable_dirs > 0` (not asserted) | Oracle does not reject it; valid fixtures with `complete: true` always use `unreadable_dirs: 0`. | "Unreadable directories ... `complete: true` only when `unreadable_dirs == 0`" appears under *Folder scan limits (recorder behavior)*, not under *v2 input* validation rules (unlike `bytes` is `null` iff `complete` is `false`). Confirm whether `replay` should reject it. |
| `v2-label-control-del` | Rejects `U+007F` (DEL) and C0/C1 control characters (`U+0000..=U+001F`, `U+007F..=U+009F`). | Matches Unicode control category `Cc` / Rust `char::is_control()`. The engine agreed on `v2-label-control-del`. |
| `gen-boundary-2mib-exact` (`[interpretation]`) | Exact 2,097,152 bytes accepted; 2,097,153 rejected. | "Bound replay input to 2 MiB." |
| Duplicate keys (`duplicate-version`, `duplicate-samples`, `sample-duplicate-field`, `privacy-duplicate-unknown-key`, `v2-duplicate-folders-field`, `v2-folder-duplicate-field`, `v2-obs-duplicate-field`) | Rejected. | Contract specifies exact field sets and rejects unknown/duplicate fields. |
| `format-escaped-digit-string` | `"\u0031\u0030\u0030"` accepted and output as `"100"`. | Decoded value is canonical. |
| Rejected cases stderr / exit code | Exit 1–255, empty stdout, stderr 1–300 chars and 1–3 lines (argument misuse exempt from length limit). | QA reading of "nonzero with empty stdout and a short classification on stderr". |
| CLI errors (`cli-missing-file`, `cli-directory-as-input`, `cli-no-arguments`, `cli-replay-without-path`, `cli-unknown-command`) | Nonzero, empty stdout, no path repeated. | Contract does not enumerate these specific CLI failure messages. |

## Not covered

- **Live recording and `--folder` CLI flag validation.** No live recording was started. `--folder` path checks (non-existent path, reparse point, wrong drive, overlapping pairs, >8 `--folder` flags) are not tested here because this suite never touches real watched paths on disk or starts recordings.
- **macOS and Linux.** Ran on Windows only.
- **Memory usage on oversized inputs.** Verified for rejection, not peak RSS.
- **Extra positional arguments** (`replay a.json b.json`).
- **Desktop reader and UI.** Covered by `desktop/` tests and `tools/check-core.mjs`.

## Privacy of this suite

All canaries are synthetic (for example `canary_user_qa7`, `canary_v2_user_qa7`). Sandboxes live under the OS temp directory and are cleaned up after each run. Runtime leak checks read the current OS user name and host name in memory only and never write them to disk, fixtures, logs or this handoff.
