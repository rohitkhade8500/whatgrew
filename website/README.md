# WhatGrew Website

Standalone static marketing and interactive demo site for WhatGrew. It has zero runtime frameworks, zero telemetry, zero remote fonts, and no dependency on the Tauri desktop app, `core/`, or `preview/`.

## Scripts

Run from `website/` (on Windows PowerShell with restricted script policy, use `npm.cmd`):

```bash
npm ci
npm run generate-demo   # Sanitizes ../docs/demo/demo-session.json into src/generated/demo-series.json
npm run dev             # Starts local Vite dev server on http://127.0.0.1:4173
npm run build           # Type-checks and emits static assets into dist/
npm run preview         # Serves dist/ locally on http://127.0.0.1:4174
npm test                # Runs pure demo/timeline/release tests and dist/ privacy checks
npm run verify:subpath  # Builds into a temp dir with SITE_BASE=/whatgrew/ and verifies asset refs
```

## Subpath hosting

Assets use relative paths (`./`) by default. To host under a fixed subpath, set `SITE_BASE`:

```bash
SITE_BASE=/whatgrew/ npm run build
```

## Privacy of the demo series

`scripts/generate-demo-data.mjs` reads `../docs/demo/demo-session.json` at build time using exact `BigInt` math and outputs only relative byte deltas (`deltaBytes = baseline - available_bytes`) and timestamps (`ms`). Raw disk capacity, folder names, paths, and volume identifiers are never copied into `src/generated/demo-series.json` or `dist/`.

## Enabling public downloads later

Downloads are centralized in `src/release.ts` and disabled by default (`downloadsEnabled: false`, `publicVersion: null`). Only enable downloads after verified, signed GitHub Release assets and 64-character lowercase SHA-256 digests exist. `resolvePublicDownloadUrl` requires the exact HTTPS origin, canonical repository, matching SemVer `v<version>` tag, platform/architecture/format filename allowlist, and valid lowercase 64-char SHA-256 format, rejecting traversal, encoded separators, extra path segments, query strings, fragments, local paths, HTTP URLs, and GitHub Actions artifact links.
