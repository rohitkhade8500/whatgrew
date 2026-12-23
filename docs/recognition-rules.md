# Contributing Storage Recognition Rules

WhatGrew classifies recent investigation results offline using static, declarative, component-aware rules. Rules never read file contents, never follow symlinks, never download updates at runtime, and never execute scripts or regular expressions.

## Where rules live

- Declarative catalog: `core/data/recognition-rules.json`
- Zero-dependency Rust evaluator: `core/src/recognition.rs`
- Offline validator: `tools/validate-recognition-rules.mjs`
- Validator tests: `tools/test/recognition-rules.test.mjs`

A Rust unit test (`recognition::tests::json_spec_matches_rust_rule_ids_and_order`) verifies that `core/data/recognition-rules.json` and `RULES` stay strictly in sync.

## Supported platforms & categories

- **Platforms:** `windows`, `macos`, `linux`
- **Categories:** `development`, `local-ai`, `games`, `archives`, `media`

## Matching model & precedence

Rules are evaluated strictly by descending `priority` (integer `1..=1000`):

1. **`anchored_parent` (typically priority 100):** Matches verified OS/environment root anchors (`home`, `xdg_or_home_cache`, `ollama_models_or_home`, `cargo_or_home`, `local_app_data_or_home`, `platform_pnpm_store`, `platform_pip_cache`) followed by exact directory components.
2. **`parent_sequence` (typically priority 90):** Matches an exact contiguous sequence of 2+ parent directory components (e.g. `["steamapps", "common"]`).
3. **`parent_segment` (typically priority 50):** Matches one uniquely distinctive directory component (e.g. `node_modules`). Generic names (`models`, `chrome`, `target`, `cache`, `downloads`, `temp`, `build`, `dist`, `data`, `games`) are rejected.
4. **`extension` (typically priority 20–25):** Matches exact lowercase file extensions on the basename only (e.g. `gguf`, `safetensors`, `tar.gz`).

The file's own name is always excluded from parent-directory matching so a file named `node_modules` is never misclassified as a directory cache.

## Naming, wording & privacy rules

- `id`: lowercase kebab-case (`a-z`, `0-9`, `-`), globally unique.
- `explanation`: 10–160 characters, calm and cautious (`"Often contains …"`).
  - Never claim a process caused disk growth (`caused by`, `written by`).
  - Never state data is `safe to delete`.
- Examples must use **synthetic paths only** (`/home/alex/...`, `/Users/alex/...`, `C:\Users\alex\...`). Never include real usernames, hostnames, drive serials, or personal folder names.
- Never add executable/remote fields (`script`, `command`, `exec`, `regex`, `url`, `shell`).

## How to add a rule (complete synthetic example)

1. Add a declarative entry to `core/data/recognition-rules.json`:

```json
{
  "id": "example-sdk-cache",
  "display_name": "Example SDK cache",
  "category": "development",
  "platforms": ["windows", "macos", "linux"],
  "priority": 100,
  "match": {
    "kind": "anchored_parent",
    "anchor": "home",
    "components": [".example-sdk", "cache"]
  },
  "explanation": "Often contains cached SDK packages and downloads.",
  "positive_examples": [
    { "platform": "linux", "path": "/home/alex/.example-sdk/cache/pkg.bin" }
  ],
  "negative_examples": [
    { "platform": "linux", "path": "/home/alex/projects/example-sdk/cache/pkg.bin" }
  ]
}
```

2. Add the matching `ActivityCategory` constant and `RuleSpec` entry in `core/src/recognition.rs` (same order and priority).
3. Add positive and negative assertions to `p18_p19_p20_positives_negatives_and_precedence`.
4. Run validation locally:

```powershell
node tools/validate-recognition-rules.mjs
node --test tools/test/recognition-rules.test.mjs
cargo test --manifest-path core/Cargo.toml --locked
```

5. Open a narrowly scoped pull request citing official documentation for the path assumption.

## Intentionally deferred rules

The following locations are deferred rather than guessed:

- **Rust `target`, Python virtual environments, generic `build`/`dist`:** Ambiguous without reading sibling marker files (`Cargo.toml`, `pyvenv.cfg`).
- **Generic `Downloads`, `temp`, `cache`, `models`, `Chrome`:** Too broad without verified root/ownership evidence.
- **Docker Desktop disk images, Yarn Berry/global caches, ComfyUI, browser profiles, Telegram media:** Locations vary significantly across versions, installers, or sandboxes.
- **Screen recordings & video exports:** Indistinguishable from ordinary `.mp4`/`.mov` files without reading metadata or app state.
