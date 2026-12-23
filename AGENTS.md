# WhatGrew project instructions

Work from the WhatGrew repository root. Use [TEAM.md](TEAM.md) for the active assignment, [contracts/README.md](contracts/README.md) for session formats and [docs/session-contract.md](docs/session-contract.md) for measurements. The Windows app and portable replay tool exist. The earlier `preview/` is simulated. The separate website is pending.

## Division of work

- Codex leads product strategy, architecture, task sequencing and review. Codex writes precise assignments and acceptance criteria for Antigravity, reviews handoffs and resolves decisions. Leave implementation and routine testing to Antigravity.
- Antigravity with Gemini Helium Extra is the primary engineer across the repository. Own implementation, tests, bug fixes, UI, documentation, CI, future website and release preparation within the current assignment. Follow `.agents/rules/whatgrew-core.md`. A broad role does not activate all milestones at once.
- Kiro is reserved for Claude Opus 5.5 only, on request for a specific difficult blocker or high-impact review. There is no scheduled Kiro work or mandatory review step. Do not automatically invoke another model.

These instructions replace earlier ownership assignments in milestone plans, reviews and handoffs. Keep the QA oracle independent by deriving it from the written contract. Preserve others' changes. Report changed files, reproducible evidence, skipped checks and unresolved decisions.

## Operating rules

Keep recording local, read-only toward watched data, explicitly started and cancellable. Use synthetic fixtures or saved examples for automated checks. New live drive recordings require an explicit user request. Keep session data and personal identifiers out of handoffs. Preserve v1 and v2 replay semantics. Avoid OS-hardcoded paths (`\` vs `/`), keep line endings consistent across platforms, and run the relevant build and unit tests before opening a PR. The user handles pushes and publication. Do not deploy, publish, push or install system-wide tools.

## Website UI/UX workflow (`website/`)

Use the active TEAM.md assignment for scope. The standalone site uses Vite, TypeScript, semantic HTML and plain CSS. Keep the desktop workflow below separate. Read the relevant workspace `.agents/skills/<folder>/SKILL.md` before each pass and follow its companion references as needed. Use the installed frontmatter name when invoking a skill. Never reinstall skills as part of design work.

1. Inspect the current page, CSS tokens, demo data, interactions and existing screenshots. If available use Gravitas for context, Superpowers `executing-plans` for the existing brief and Context Mode for lengthy logs. Otherwise follow the brief directly. No subagents or /goal.
2. Use `gemini-frontend-design` as the single design lead. Compare the current page to [CompressO](https://compresso.codeforreal.com/) for hierarchy and pacing. Identify a specific user problem before selecting a component.
3. Consult [React Bits](https://reactbits.dev/) for components and micro-interactions. Preview relevant examples, inspect dependencies and choose the smallest useful behavior. For the static site implement an original HTML/CSS/TypeScript equivalent using existing tokens. Avoid framework migrations, remote embeds and decorative bundles. For separately authorized React desktop work, consider the TypeScript variant with existing styling, review source, license, dependencies and Tauri constraints first. Document the reference URL and adoption decision.
4. Run `impeccable` critique and polish on the rendered result, then `web-design-guidelines` for layout and interaction and `accessibility` as the authority for WCAG 2.2 AA. Fix findings and retest. Use `cicd-automation-workflow-automate` for workflow changes only. If available use `seo-best-practices` and `playwright-skill` for metadata and browser checks. Otherwise check metadata manually and use the IDE browser. Report unavailable checks honestly.
5. From repo root run `npm.cmd --prefix website run build` then `npm.cmd --prefix website test`. Preview with `npm.cmd --prefix website run preview`. Verify responsive layout, keyboard, focus, reduced motion, loading and console errors. The build includes typechecking. Check package.json before assuming lint or browser scripts exist.

## Frontend UI/UX workflow (`desktop/src/`)

- **Detected stack:** React 19.3, TypeScript 7.1, Vite 8.4, Tailwind CSS 4.3 (`@tailwindcss/vite`), ECharts 6.1, Tauri 2.13 (`@tauri-apps/api`). No shadcn/ui, Radix, ESLint, Vitest, or Playwright in `desktop/package.json`.
- **Commands (from repo root; use `npm.cmd` on Windows when PowerShell blocks `npm.ps1`):**
  - Dev: `npm --prefix desktop run dev`
  - Typecheck + build: `npm --prefix desktop run build` (`tsc --noEmit && vite build`; no separate lint script configured)
  - Unit tests: `node --test desktop/test/session.test.mjs desktop/test/format.test.mjs`
  - Tauri static lint: `bash .agents/skills/tauri/scripts/verify.sh desktop`
  - Accessibility lint (skips cleanly until tooling is installed): `bash .agents/skills/accessibility/scripts/verify.sh desktop`
- **Skill routing (repo docs, `tauri`, and `accessibility` take precedence):**
  - `gemini-frontend-design`: primary design craft (layout, typography, color, motion; adapt for desktop utility ergonomics).
  - `impeccable`: critique, audit, polish, hardening, and slop detection (Operate mode).
  - `web-design-guidelines`: layout, typography, interaction polish, and visual states (defer WCAG 2.2 AA to `accessibility`).
  - `accessibility`: WCAG 2.2 AA semantics, keyboard navigation, focus management, ARIA, and contrast.
  - `react-best-practices`: client-side React 19 rendering and bundle hygiene (ignore Next.js/SSR/RSC rules).
  - `tailwind-4-docs`: Tailwind CSS v4.3 utilities, `@theme`, and gotchas.
  - `tauri`: IPC boundary, default-deny v2 capabilities, CSP, and WebView constraints.
- **Workflow order:** read existing components first (`gravitas`) → plan multi-file UI changes (`executing-plans`) → build with `gemini-frontend-design` (plus `react-best-practices` / `tailwind-4-docs`) → audit with `impeccable`, `accessibility`, and `web-design-guidelines` → verify with the detected frontend build/tests.
