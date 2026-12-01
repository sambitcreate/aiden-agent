# Design mode v2 — Phase 6b: Next.js bundled runtime & `DESIGN.md` component links — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

> **Revision 1 (2026-12-01, `e010fdf87`).** Initial full Phase 6b plan + Probe 3a–3d empirical verification on `t3/design-mode-v2-p6b` (branched from Phase 6a CLEAN `d29a2969f`).
>
> **Revision 2 (2026-12-01), after Opus 5.5 plan review round 1** (`review-p6b-plan-r1.md`: `0B / 6M / 11m / 7n`) and orchestrator decisions (**OQ1**, **OQ2**):
> - **OQ1 & OQ2 resolved:** Keep the single esbuild-bundled `build/main/design-board-runner.mjs` with direct `isProtectedCredentialPath` import (no dead generated `credential-rule.mjs` copy, S421); fold safe no-follow post-stamp pruning of stale `.tmp-*` (>1 h & dead PID) and superseded `<otherLockHash>` dirs into Task 4.2.10, Task 4.6, and Task 9.1 (M5, S424).
> - **M1 (S426, Task 4.5):** Always show the `kind: "board"` consent card (`reason: "install"`) whenever `runtime === "bundled-vite" && needsInstall`, regardless of stored `installShown`; install only when this attempt's approved card displayed `installCommand` (refuse with `interrupted` if readiness flips mid-start).
> - **M2 (S423, Task 3.1/3.3, Probe 3e):** Empirically verified Vite 8.3.5 supports `envDir: false` with **0** `statSync`/`readFileSync` calls on `.env*`; enforce `envDir: false` + `envPrefix: "__AIDEN_DISABLED_ENV_PREFIX__"` for `bundled-vite` and assert `expected.envDir` in `assertResolvedBoardConfig` (leaving `app-vite` unchanged).
> - **M3 (S424–S425, Task 4.2/4.6):** Add `source: "npm" | "e2e"` to `.aiden-runtime-complete.json`, isolate E2E installs into `<lockHash>-e2e/`, and require `isPackaged === true` readiness to enforce `source === "npm"`, non-symlink `node_modules`, realpaths inside `runtimeDir`, and exact pin version match.
> - **M4 (S424, Task 4.2/4.5/4.6):** Define shared-install waiter isolation (`untilAborted` pattern), reference-counted internal `AbortController` (aborts only when last waiter leaves or on `dispose`/quit), detached process-group spawn (`process.kill(-pid)` on abort/timeout/dispose/quit), and exact `doStart` placement (after `approveBoardShown` + `dirsUnchanged`, inside `gate.admit`, before `choosePort`).
> - **M5 (S424, Task 4.2/4.6/9.1):** Specify the full no-follow pruning & stale-rename algorithm (refuse symlinked `design-board-runtime` root, regex-allowlisted names only, dead-PID + >1 h `.tmp-*`, `inUseRuntimeHashes` guard, rename-aside before `rm`, symlink-survival sentinel test).
> - **M6 (S427–S428, Task 5.2–5.3/6.4/8.2):** Refresh `status` live in the renderer via best-effort `DesignMdWatcher` watches on referenced canvas file folders (within remaining 64-folder budget, never failing `DESIGN.md`'s watch) plus `useDesignSystemRead` refresh on Styles frame enter and after `activate`, verified in Scenario C's live `"File not found" → Show cards` flip.
> - **Minors & nits (`m1–m11`, `n1–n7`):** Added `"installing"` handling to `app-tool.ts` (`m1`) and `component-node.tsx` (`m2`); integrated ref buttons into `Section`'s single Tab stop + roving focus (`m3`); made `StylesFrame` prop-driven with reactive `frameIds`, unified deduped `placeComponents` action, and per-ref in-flight guard (`m4`); allowed confined `..` inside `appRoot`, DESIGN.md-relative with `appRoot`-relative fallback, and flexible YAML indentation (`m5`); intercepted unshimmed `next`/`next/*` with a virtual error module (`m6`); added `useMemo` in `navigation.mjs` + direct `pluginContainer.resolveId` single-React test (`m7`); fixed Scenario C/D seeding, `HttpObserver` `counts.connections`/`paths` assertions, and `readBundledRunnerSpec` helper (`m8`); made `DesignMdReader` ref resolution opt-in (`options.componentRefs`) with separate cache key and lint-failure visibility (`m9`); added `"name": "aiden-design-board-runner"` and read `engines.node` from `package-lock.json` (`m10`); adopted `prose.test.ts`'s 64× linear-growth harness (`m11`); applied `n1–n7` (dev profile paths, RegExp tsconfig aliases + documented limits, `prompt-prefix-stability.test.ts` run line, 3-state `"Can't read file"` vs `"File not found"`, explicit plugin array order, two-pass wording alignment, and `main/index.ts:2488–2492` second-layer network containment citation).

**Goal (Phase 6b):** extend Phase 6a's component cards (`*.canvas.{tsx,jsx}`) to **Next.js apps (`framework === "next"`, React ≥ 18)** using a consented, Aiden-bundled Vite 8.3.5 + `@vitejs/plugin-react` 6.0.3 runtime with zero-network `next/*` shims and confined `tsconfig.json` `paths`, AND connect **`DESIGN.md` `@*.canvas.tsx` component references** directly to the Styles frame's `Components` section (§6.9, S397):
- **Bundled runner resources (`resources/design-board-runner/`).** Exact pins (`"name": "aiden-design-board-runner"`, `vite: "8.3.5"`, `@vitejs/plugin-react: "6.0.3"`, NO `react`/`react-dom` pin — always uses the app's own React ≥ 18), committed `package-lock.json` (`npm run design-board-runner:lock`), `.npmrc` (`ignore-scripts=true`, `audit=false`, `fund=false`, `update-notifier=false`, `loglevel=http`), zero-network `shims/next/*.mjs`, packaged via `build.extraResources` with explicit dotfiles filter (`["**/*", ".npmrc"]`), and verified on both macOS and Linux.
- **Zero-network Next.js shims & confined JSONC `tsconfig.json` `paths`.** Reuses Phase 6a's single hardened, `asarUnpack`-ed `build/main/design-board-runner.mjs` (which already bundles `isProtectedCredentialPath` directly from `main/services/model-file-policy.ts`, OQ1) in a new `mode: "bundled-vite"` path: resolves `next/link`, `next/image` (both string URL and `{ src, width, height }` static-import shape), `next/navigation`, `next/router`, `next/head`, `next/dynamic`, `next/script`, virtual `next/font/google` (any Google Font name via a linear O(n) import rewriter, zero network), and `next/font/local`; intercepts all other unshimmed `next`/`next/*` imports with a clear virtual error module (never crawling `node_modules/next`, m6); delegates React imports from shims back to `appReal/package.json` so shims always share the app's single React copy (m7); parses JSONC `tsconfig.json` / `jsconfig.json` `paths` (with confined relative `extends` chain and strict `workspaceReal` + credential confinement, emitted as `RegExp` aliases, n2); enforces `envDir: false` (never opening `.env*` files at all, M2), `envPrefix: "__AIDEN_DISABLED_ENV_PREFIX__"`, and `define: { "process.env": JSON.stringify({ NODE_ENV: "development" }) }`. Aiden's loopback-only app-frame network containment (`main/index.ts:2488–2492`) provides the second defense-in-depth layer behind Aiden's zero-network shims (n7).
- **Consented `<userData>/design-board-runtime/<lockHash>/` installer.** Installs once into Aiden's `userData` (never inside the user's repo) strictly after the person clicks **Allow** on a `bundled-vite` `kind: "board"` consent card displaying `installCommand` and exact pins (always re-prompting whenever `needsInstall` is true, regardless of prior `installShown`, M1). Concurrent-safe across workspaces via waiter-isolated ref-counted shared `AbortController`, detached process-group `npm ci --ignore-scripts --no-audit --no-fund`, per-attempt `0700` temp dir, atomic rename, post-rename S8 completion stamp (`source: "npm" | "e2e"`, M3/M4), and best-effort no-follow post-stamp pruning of stale `.tmp-*` and superseded `<otherLockHash>` dirs (OQ2, M5). Unpackaged-only `AIDEN_E2E_DESIGN_BOARD_NODE_MODULES` hook uses an isolated `<lockHash>-e2e/` folder and `source: "e2e"` stamp that packaged builds unconditionally reject (M3, m10).
- **`DESIGN.md` `@*.canvas.tsx` refs & Styles links (S397).** Pure O(n) linear scanner `main/services/design-canvas/design-md/component-refs.ts` extracting `@<path>` + optional `#<ExportName>` from `DESIGN.md`'s YAML `components:` block (any consistent indentation) and prose `## Components` section, resolving DESIGN.md-relative with `appRoot`-relative fallback and confined `..` inside `appRoot` (m5), cap 40, with opt-in live confined status checks (`"ok" | "missing" | "unreadable"`, m9/n4) in `DesignMdReader` and `designCanvas:designSystem` (including on lint-failure states) plus live renderer refresh via `DesignMdWatcher` ref-folder watches and Styles enter/action re-reads (M6). `StylesNode`'s `ComponentsSection` renders an entered-only **Show cards** / **Focus cards** button (S242 roving single Tab stop, S319, m3/m4) invoking a unified deduped `placeComponents` + focus action, or muted `"File not found"` / `"Can't read file"` when unavailable.
- **Offline E2E & docs.** Offline Electron E2E scenarios **C** (Styles **Show cards** / **Focus cards** + live `"File not found" → Show cards` flip) and **D** (Next.js zero-network shims + `bundled-vite` consent + `tsconfig` `paths` + `process.env` + `.env` 403), Light/Dark/Berry screenshots + axe, and full doc updates including `<userData>/design-board-runtime/` removal instructions (production, dev profile, and `--user-data-dir`, n1).

**Architecture (Phase 6b):**
- **Packaged resource (`resources/design-board-runner/`, copied via `build.extraResources` with `["**/*", ".npmrc"]`):**
  - `resources/design-board-runner/package.json` (new): `"name": "aiden-design-board-runner"`, exact `vite: "8.3.5"` + `@vitejs/plugin-react: "6.0.3"`, NO `react`/`react-dom`, `"aiden": { "designBoardRunner": 1 }`.
  - `resources/design-board-runner/package-lock.json` (new): committed lockfile generated by `scripts/design-board-runner-lock.mjs` (`npm run design-board-runner:lock`).
  - `resources/design-board-runner/.npmrc` (new): `ignore-scripts=true`, `audit=false`, `fund=false`, `update-notifier=false`, `loglevel=http`.
  - `resources/design-board-runner/shims/next/{link,image,navigation,router,head,dynamic,script,font}.mjs` (new): zero-network ESM shims (`navigation.mjs` uses `React.useMemo` so duplicate React fails loudly, m7).
- **Build & packaging verification:**
  - `scripts/design-board-runner-lock.mjs` (new): regenerates `resources/design-board-runner/package-lock.json` by hand (`npm run design-board-runner:lock`).
  - `package.json`: adds `design-board-runner:lock` script, `build.extraResources` entry for `resources/design-board-runner` with `filter: ["**/*", ".npmrc"]`, and registers new test files in `test:design-mode`.
  - `scripts/verify-macos-package.mjs` (+ `.test.mjs`) & `scripts/verify-linux-package.mjs` (+ `.test.mjs`): verifies `extraResources` dotfiles filter, regular non-symlinked runner files, exact pins + absence of `react`/`react-dom`, `.npmrc` `ignore-scripts=true`, and `node --check` on every `shims/next/*.mjs`.
- **Main — Next.js runner, confined `tsconfig` `paths` & runtime installer (`main/services/design-canvas/components/`):**
  - `tsconfig-paths-core.ts` (new, pure + fs, zero npm imports so it bundles into `build/main/design-board-runner.mjs`): two-pass linear O(n) `stripJsonc`, confined relative `extends` chain (depth cap 5, cycle detection, ≤ 512 KiB, no symlinks), `loadConfinedTsconfigPaths` confined strictly inside `workspaceReal` + `!refused` returning `RegExp` aliases (n2).
  - `board-runner-core.ts` & `board-runner.ts`: adds `mode: "app-vite" | "bundled-vite"`, `shimsDir`, `reactPluginEntry`, `runtimeNodeModulesDir`; registers plugins in explicit order `[aidenGuardPlugin, aidenCardPlugin, aidenNextShimsPlugin, ...reactPlugins, aidenEnforcePlugin]` (n5); `aiden-next-shims` resolves shimmed `next/*`, intercepts unshimmed `next`/`next/*` with a virtual error module (m6), delegates bare `react`/`react-dom` imports from `shimsReal` to `appReal/package.json` (m7), and rewrites static `next/font/google` imports linearly; enforces `envDir: false` (M2), `envPrefix: "__AIDEN_DISABLED_ENV_PREFIX__"`, and `define: { "process.env": JSON.stringify({ NODE_ENV: "development" }) }`, asserted in `assertResolvedBoardConfig`.
  - `board-runtime-install.ts` (new): `designBoardRunnerDir`, `e2eDesignBoardNodeModules` (strictly `!runtime.isPackaged`), `readBundledRunnerSpec` (reading `engines.node` from `package-lock.json`'s `packages["node_modules/vite"].engines.node`, m10), `isBundledRuntimeReady` (enforcing `source: "npm"`, non-symlink `node_modules`, realpath confinement, and exact pin versions when `isPackaged === true`, M3), concurrent-safe waiter-isolated `installBundledBoardRuntime` with ref-counted `AbortController`, detached process-group `npm ci`, post-rename S8 stamp, `cancelAllRuntimeInstalls` on `dispose`/quit (M4), and safe no-follow post-stamp pruning of stale `.tmp-*` and superseded `<otherLockHash>` dirs (M5, OQ2).
  - `board-runtime.ts`: replaces `isViteFamilyApp` with `resolveBoardAppSupport` (adding `framework === "next"` → `"bundled-vite"`), resolves app's own `react` ≥ 18 + `react-dom` ≥ 18 confined inside `workspaceReal`, checks standalone `node` against lockfile's `vite` `engines.node`, and resolves `npm` when install is needed.
  - `board-fingerprint.ts`: includes `runtime`, bundled `lockHash`, and confined relative `tsconfig` `extends` files; skips `vite.config.*` for `bundled-vite`.
  - `board-server-main.ts`, `app-server/app-records.ts`, `app-server/app-tool.ts`, `main.ts`: widens `DesignBoardRuntime` to `"app-vite" | "bundled-vite"` (including `approveBoardShown`), always prompts on `needsInstall` (M1), runs shared install inside `gate.admit` after `approveBoardShown` + `dirsUnchanged` (M4), tracks `inUseRuntimeHashes` (M5), and handles `phase: "installing"` in `app-tool.ts` (m1).
- **Main — `DESIGN.md` `@*.canvas.tsx` refs (`main/services/design-canvas/design-md/`):**
  - `component-refs.ts` (new, pure O(n) + confined fs status check): `extractDesignMdComponentRefs(content, designMdPath, appRoot)` scanning YAML `components:` (any consistent indentation) + prose `## Components`, allowing confined `..` inside `appRoot` with DESIGN.md-relative → `appRoot`-relative fallback (m5), cap 40; `resolveDesignMdComponentRefStatus(workspaceRoot, appRoot, refs)` returning `status: "ok" | "missing" | "unreadable"` (n4).
  - `reader.ts`, `watcher.ts`, `main/handlers/design-canvas.ts`: opt-in `options.componentRefs?: { appRoot }` on `DesignMdReader.read` with separate parsed-ref cache (m9), returned on both `ok` and lint-failure states; `DesignMdWatcher` best-effort watches referenced canvas file folders within remaining 64-folder budget (M6).
- **Shared & Renderer (`renderer/shared/` & `renderer/design/`):**
  - `renderer/shared/design-app.ts`: widens `DesignBoardRuntime = "app-vite" | "bundled-vite"`, widens `kind: "board"` consent request (`installCommand?`, `packages?`, `reason: "first" | "changed" | "install"`), updates `not-supported` copy.
  - `renderer/shared/design-canvas/styles-frame.ts` & `renderer/lib/ipc.ts`: adds bounded `DesignMdComponentRefWire` (`{ file, exportName?, componentName?, status: "ok" | "missing" | "unreadable" }`, cap 40) to `DesignSystemReply` and `StylesModel`.
  - `renderer/design/design-app-consent.tsx`: renders `bundled-vite` install section (matching 3d's scaffold card layout).
  - `renderer/design/design-app-chip.tsx` & `renderer/design/nodes/component-node.tsx`: handles `phase: "installing"` in chip/menu AND `componentNodeOverlay` (m2).
  - `renderer/design/design-toolbar.tsx` & `renderer/design/component-card-picker.tsx`: enables Next.js apps (`hasComponentBoardApp` including `"next"`), updates disabled sublabel to `"No Vite or Next.js React app in this workspace"`.
  - `renderer/design/styles-frame-data.ts`, `renderer/design/nodes/styles-node.tsx`, `nodes/design-node-context.ts`, `design-canvas.tsx`: refreshes `useDesignSystemRead` on enter/action (M6); passes prop-driven `componentCards` from `StylesNode` to `StylesFrame` with reactive `frameIds`, single-Tab-stop roving focus (`SectionContext`, m3), unified deduped `activate` action + per-ref in-flight guard (m4), and muted `"File not found"` / `"Can't read file"` (n4).
  - `main/services/design-canvas/components/component-discovery.ts`, `skill.ts`, `canvas-tools.ts`: widens discovery eligibility, skill, and static prompt copy for Vite-family + Next.js React apps and `@*.canvas.tsx` links in `DESIGN.md`.

**Tech Stack:** Electron 43.8.4, React 19.2.7, bundled Vite `8.3.5` + `@vitejs/plugin-react` `6.0.3`, `@xyflow/react` 12.11.6, Radix via `renderer/components/ui.tsx`, TypeScript, `tsx --test`, `@testing-library/react`, happy-dom, Playwright Electron in Cua Space (`CUA_SPACE=aiden-p6b-e2e`).

**Spec:** [`docs/superpowers/specs/2026-11-23-design-mode-live-app-design.md`](../specs/2026-11-23-design-mode-live-app-design.md) (§6.7, §6.9, §8 row 6, §9, S8, S105–S106, S236–S238, S242, S319, S390–S413).

**Earlier plans:** [3d](2026-11-27-design-mode-v2-p3d-mock-apps.md), [5b](2026-11-29-design-mode-v2-p5b-styles-frame.md), [6a](2026-11-30-design-mode-v2-p6-component-cards.md), [7](2026-11-30-design-mode-v2-p7-launch.md).

**Stacking:**
- Branch: `t3/design-mode-v2-p6b`, created locally from local `t3/design-mode-v2-p6` (`d29a2969f`, Phase 6a CLEAN).
- **Release hold:** Do NOT `git push`, open PRs, or trigger/rerun CI while the shared CI runners are running a release. Commit locally only.
- When `t3/design-mode-v2-p6` moves or lands on `origin/main`, merge it into `t3/design-mode-v2-p6b` (never rebase); resolve conflicts in `package.json`, `scripts/ci-test-registry.json`, `scripts/ci-e2e-spec-map.json`, and `docs/plans/README.md` by union.

---

## Scope

**In (Phase 6b — this plan):**
- Pre-build Spike Gate (Probes 3a–3e) — **completed before plan finalization (see Spike Outcomes below)**.
- `resources/design-board-runner/` (`package.json` `"name": "aiden-design-board-runner"` + exact pins `vite: "8.3.5"` + `@vitejs/plugin-react: "6.0.3"`, NO `react`/`react-dom`, committed `package-lock.json` + `npm run design-board-runner:lock`, `.npmrc`, zero-network `shims/next/*.mjs`), `package.json` `build.extraResources` (`["**/*", ".npmrc"]`), and macOS + Linux package verifiers.
- Confined JSONC `tsconfig.json` / `jsconfig.json` `paths` loader (`tsconfig-paths-core.ts`, `RegExp` aliases) + `mode: "bundled-vite"` in `board-runner-core.ts` / `board-runner.ts` (`aiden-next-shims`, virtual/rewritten `next/font/google` & `next/font/local`, unshimmed `next/*` error module, `envDir: false`, `envPrefix` disabled, `process.env` define, full 6a security invariants preserved).
- Consented `<userData>/design-board-runtime/<lockHash>/` installer (`board-runtime.ts`, `board-runtime-install.ts`, `board-server-main.ts`, `app-records.ts`, `app-tool.ts`) with always-prompt-on-`needsInstall`, waiter-isolated ref-counted shared install, detached process-group kill, `--ignore-scripts --no-audit --no-fund`, atomic rename, post-rename S8 stamp (`source: "npm" | "e2e"`), safe no-follow post-stamp pruning (OQ2), and isolated `<lockHash>-e2e/` unpackaged-only `AIDEN_E2E_DESIGN_BOARD_NODE_MODULES` hook.
- `DESIGN.md` `@*.canvas.tsx` linear scanner (`design-md/component-refs.ts`), opt-in live confined status (`"ok" | "missing" | "unreadable"`) in `DesignMdReader` & `designCanvas:designSystem`, live renderer refresh via `DesignMdWatcher` ref-folder watches + enter/action re-reads, and `StylesNode` `ComponentsSection` entered-only **Show cards** / **Focus cards** button (S242 roving focus, unified deduped `placeComponents` action) + muted `"File not found"` / `"Can't read file"`.
- Offline Next.js fixture (`tests/fixtures/design-live-next-components/`) + Playwright Electron E2E Scenarios **C** & **D** in `tests/e2e/design-live-components.spec.ts` + Light/Dark/Berry screenshots + axe.
- Docs (`docs/design-mode.md` incl. `<userData>/design-board-runtime/` removal instructions for prod, dev profile & `--user-data-dir`, `docs/linux.md`, `README.md`, `PRODUCT.md`, `docs/plans/README.md`, spec `S420–S430`, `.memory/design-mode.md`).

**Deferred to Phase 6c (unchanged from 6a outline):**
- Sequential per-card offscreen snapshots via `renderAppFrame` for visible component cards outside the 6-live iframe cap (gated by Probe 5).

**Out of scope for Phase 6b:**
- Executing `next.config.*`, Next.js Server Components (`async` server components, `next/headers`, `next/cookies`, `next/cache`), or Next.js middleware/API routes — cards render client-renderable React components in Vite; unshimmed `next/*` imports throw a clear card error (m6).
- `tsconfig.json` `paths` multi-target fallbacks (`targets[1..]`), bare `baseUrl`-only non-`paths` imports, and package-style `extends` (e.g. Turborepo `@repo/typescript-config`) — documented in `docs/design-mode.md` (n2).
- CRA, Gatsby, classic Remix, vinxi TanStack Start, `remix-3`, Vue, Svelte, Angular, Nuxt, plain Astro (stay `not-supported` / `not-react`).
- React < 18 (stays `board-react-unsupported`).
- New analytics events (§6.10 defines none; zero metric drift) or `DesignModeArt` redraw.
- Remote protocol, iOS, Android, or `aiden serve` CLI changes (desktop-only).

---

## Pre-build Spike Outcomes (Probes 3a–3e — Completed 2026-12-01)

Executed on macOS arm64 (`Node v22.23.4`, Vite `8.3.5`, `@vitejs/plugin-react` `6.0.3`, React `19.2.7`, `react-dom` `19.2.7`, Playwright Chromium) in an isolated `/tmp` scratchpad (cleaned up prior to commit) importing the real `detectWebApp` and `board-runner-core.ts` helpers from commit `d29a2969f`:

| Probe | Target & Test | Result | Empirical Evidence | Stated Fallback (if future drift breaks it) |
|---|---|---|---|---|
| **P3a (Next.js shims, JSONC `tsconfig` `paths`, `process.env`, HMR & security boundaries)** | Next.js-shaped fixture with ONLY `react@19.2.7` + `react-dom@19.2.7` in `node_modules` (NO `vite`, NO `@vitejs/plugin-react`, NO `next`), `.aiden/canvas/setup.tsx`, JSONC `tsconfig.json` (comments, trailing commas, `extends: "./tsconfig.base.json"`, valid `@/*` & `@base/*`, hostile `@escape/*: ["../*"]`, `@abs/*: ["/etc/*"]`, `@symlink/*: ["./src/escape-dir/*"]`, `@secret: ["./.env"]`), `.env` with `NEXT_PUBLIC_FOO=leaked_from_dotenv`, card importing `next/link`, `next/image` (string `"/logo.png"` AND `{ src: "/logo.png", width: 24, height: 24 }`), `next/navigation`, `next/font/google` (`Inter`, `Geist_Mono as MonoFont`), `next/font/local`, `next/head`, `next/script` (`https://evil.example.com/tracker.js`), `@/lib/greeting`, `@base/greeting`, and `process.env.NEXT_PUBLIC_FOO`. | **PASS** | Listening on `127.0.0.1:63875`; `guardIsStack0: true`; `assertResolvedBoardConfig` + `assertListeningLoopback` PASS; `tsconfigAliasesKept: ["@base/", "@/"]`, `tsconfigAliasesDropped: ["@escape/*", "@abs/*", "@symlink/*", "@secret"]`; HTTP 403s: `envStatus: 403`, `hooksStatus: 403`, `canvasJsonStatus: 403`, `escapeStatus: 403`, `apiSecretStatus: 403`; `load(id)` refusals: `.env?raw` (`"Denied ID ..."`), `api_secret.json?raw` (`"Aiden board server refuses to load this file."`); rendered: `setupAttr: "active"`, `fontVar: "--font-inter"`, `fontFamily: "\"Inter\", system-ui, sans-serif"`, `monoFamily: "\"Geist Mono\", system-ui, sans-serif"`, `localVar: "--font-custom"`, `envFoo: "unset"`, `nodeEnv: "development"`, `pathname: "/"`, `alias: "Hello from @/lib"`, `baseAlias: "from-extends"`, `imgStrNaturalWidth: 1`, `imgObjWidth: "24"`, `imgObjHeight: "24"`, `imgObjNaturalWidth: 1`; `<Link>` click kept URL at `/__aiden/card` and updated React state `"Go Pricing (0)"` → `"Go Pricing (1)"`; HMR on `src/lib/greeting.ts` updated to `"Hello HMR from @/lib"`; `externalRequests: []` (0 of 40 requests left loopback), `consoleErrors: []`, `pageErrors: []`, `repoDotViteCreated: false`. | If a future Next.js release breaks `next/*` shims or Vite compatibility, Next.js falls back to `not-supported` while `DESIGN.md` component refs + Styles links remain unaffected. |
| **P3b (`next/dynamic`, `next/router`, multiline `next/font/google`, static image import, `envPrefix` isolation)** | Next.js card importing `next/dynamic` (`() => import("./LazyBox")`), `next/router`, multiline `next/font/google` (`Plus_Jakarta_Sans`, `JetBrains_Mono as CodeFont`), static PNG import `import iconAsset from "../assets/icon.png"` into `<Image src={iconAsset} />`, destructured `const { NEXT_PUBLIC_FOO, NODE_ENV } = process.env`, and `import.meta.env.VITE_SECRET` with `.env` containing `VITE_SECRET=secret2` + `envPrefix: "__AIDEN_DISABLED_ENV_PREFIX__"`. | **PASS** | `pagesRoute: "/"`, `destructuredFoo: "unset"`, `destructuredEnv: "development"`, `viteSecret: "not-loaded"`, `sans: "\"Plus Jakarta Sans\", system-ui, sans-serif"`, `code: "\"JetBrains Mono\", system-ui, sans-serif"`, `lazyText: "Loaded dynamically"`, `imgImportedSrcPrefix: "/src/assets/icon.png"`, `imgImportedNaturalWidth: 1`, `errors: []`, `external: []`. | Same as P3a. |
| **P3c (`detectWebApp` on Next.js fixtures with/without `node_modules/next`)** | Real `detectWebApp` on 3 Next.js fixtures (`dependencies: { next: "15.2.0", react: "19.2.7", "react-dom": "19.2.7" }`, `scripts: { dev: "next dev" }`): (1) `node_modules` with ONLY `react` + `react-dom` (NO `next`), (2) `node_modules/next` present, (3) NO `node_modules` folder at all. | **PASS** | (1) Without `node_modules/next`: `{ root: ".", kind: "web", reason: "ok", framework: "next", usesReact: true, installed: true }`. (2) With `node_modules/next`: identical (`installed: true`). (3) With NO `node_modules` at all: `{ root: ".", kind: "web", reason: "ok", framework: "next", usesReact: true, installed: false }`. **Confirmed (m14):** offline E2E Next.js fixture needs ONLY `react` + `react-dom` in its `node_modules`. | N/A (`detectWebApp` classifies from `package.json` `dependencies`/`devDependencies` and `scripts`). |
| **P3d (`@google/design.md/linter` 0.4.0 with `@*.canvas.tsx` refs)** | Ran real `@google/design.md/linter` 0.4.0 `lint(md)` on `DESIGN.md` with `@src/components/Button.canvas.tsx` in both YAML `components.button-primary` and prose `## Components`. | **INFO (verified)** | Prose `## Components` `@src/components/Button.canvas.tsx` produces **0 linter warnings**. Extra sub-keys under YAML `components.<name>` emit `broken-ref` warning in 0.4.0. Scanner reads **both** YAML `components:` and prose `## Components`; Aiden's skill, docs, and E2E fixtures recommend `## Components` prose so `DESIGN.md` stays 100% lint-clean. | Scanner stays tolerant of both YAML and prose formats. |
| **P3e (Vite 8.3.5 `envDir: false` `.env*` non-read verification; M2)** | Spied on `fs.readFileSync` and `fs.statSync` (plus tested `chmod 0o000` `.env` & `.env.local`) while booting Vite 8.3.5 `createServer({ configFile: false, root: appDir, cacheDir, envDir: false, envPrefix: "__AIDEN_DISABLED_ENV_PREFIX__" })`. | **PASS** | `cfgEnvDir: false`, `touched: []` (0 `statSync` and 0 `readFileSync` calls on `.env` or `.env.local`), `envKeys: ["BASE_URL", "MODE", "DEV", "PROD"]`. | Fallback if a future Vite version drops `envDir: false`: point `envDir` at a dedicated empty `0700` folder `<appBoardCacheDir>/env-empty/`. |

---

## What exists today (checked against `d29a2969f`, Phase 6a CLEAN)

Named symbols win over line numbers.

| Area | Fact | Evidence |
|---|---|---|
| Runner bundle & guard | `build/main/design-board-runner.mjs` (bundled self-contained from `board-runner.ts` + `board-runner-core.ts`, `asarUnpack`, 0 bare imports, imports `isProtectedCredentialPath` directly from `model-file-policy.ts`); `createBoardServeGuard`, `isCandidateAllowed`, `assertResolvedBoardConfig`, `assertListeningLoopback`, `BOARD_FS_DENY`, `aiden-board-serve-guard` (`stack[0]` + `load(id)` `order: "pre"`), `aiden-board-enforce` (`order: "post"`). | `main/services/design-canvas/components/board-runner-core.ts:16-995`, `board-runner.ts:1-43` |
| Board runtime & eligibility | `isViteFamilyApp`, `resolveBoardRuntime`, `checkNodeSatisfiesViteEngines`, `findPackageInWalk`, `resolveViteEntry`, `resolveBoardRunnerPath`. Currently accepts only `VITE_FAMILY_FRAMEWORKS` + `vite.config.*` (or `mock: true`). | `main/services/design-canvas/components/board-runtime.ts:12-278` |
| Board server, consent & agent tool | `createDesignBoardServers`, `DesignBoardServers`, `workspaceBoardCacheDir`, `appBoardCacheDir`; `DesignBoardConsentRecord` (`runtime: "app-vite"`, `approveBoardShown` typed `"app-vite"`); `boardConsentKey`; `waitForBoardAttempt` / `boardAttemptResult` in `app-tool.ts` (currently handles only `"consent"` and `"starting"`). | `main/services/design-canvas/components/board-server-main.ts:54-796`; `app-server/app-records.ts:41-130,224-235`; `app-server/app-consent.ts:31-51`; `app-server/app-tool.ts:400-465` |
| Board fingerprint & network policy | `readBoardSurface` hashes `package.json`, lockfiles, RC files, `vite.config.*`, `postcss.config.*`, `tailwind.config.*`, `tsconfig.json`, `jsconfig.json`, `aiden.mock.json`. Board origins already compose into the loopback-only app-frame network policy (`isAppOrigin … \|\| designBoardServers.isBoardOrigin`). | `main/services/design-canvas/components/board-fingerprint.ts:20-152`; `main/index.ts:2488-2492` |
| 3d template & E2E hook patterns | `resources/design-app-template/` (`package.json`, `package-lock.json`, `.npmrc`, `vite.config.js`), `scripts/design-app-template-lock.mjs`, `designAppTemplateDir`, `e2eDesignAppNodeModules` (`isPackaged` guard), `package.json` `build.extraResources`, `verifyPackagedDesignAppTemplate` in `verify-macos-package.mjs` & `verify-linux-package.mjs`. Repo `package-lock.json` pins `vite 8.3.5` and `@vitejs/plugin-react 6.0.3`. | `scripts/design-app-template-lock.mjs:1-29`; `main/services/design-canvas/app-server/mock-app.ts:31-86,371-385`; `scripts/verify-macos-package.mjs:207-240`; `scripts/verify-linux-package.mjs:212-223` |
| Shared types, consent UI & node overlay | `DesignBoardStatus`, `DesignAppConsentRequest` (`kind: "board"`), `DESIGN_APP_SCAFFOLD_NETWORK`, `DESIGN_APP_SCAFFOLD_NO_SCRIPTS`; `DesignBoardConsentCard` & `DesignAppScaffoldCard`; `designBoardStatusLine` (currently `"Starting…"` for `"installing"`); `componentNodeOverlay` (currently falls through to `"Not running"` for `"installing"`). | `renderer/shared/design-app.ts:106-122,312-326,429-433`; `renderer/design/design-app-consent.tsx:150-165,308-371`; `renderer/design/design-app-chip.tsx:238-256`; `renderer/design/nodes/component-node.tsx:105-141` |
| Toolbar & picker | `hasViteBoardApp` in `design-toolbar.tsx:306-323` (`"No Vite React app in this workspace"`), `ComponentCardPicker`, `discoverWorkspaceComponentsWith` in `component-discovery.ts:304-364`. | `renderer/design/design-toolbar.tsx:147,245-262,306-323`; `renderer/design/component-card-picker.tsx:361`; `main/services/design-canvas/components/component-discovery.ts:304-364` |
| `DESIGN.md`, watcher & Styles frame | `DesignMdReader` (`reader.ts`: `DesignMdOkState`, `shared`/`untilAborted`), `proseSections` (`prose.ts` + 64× linear-growth harness in `prose.test.ts:94–112`), `DesignMdWatcher` (`watcher.ts`: `DESIGN_MD_WATCH_LIMITS.folders = 64`, `overrideWait`), `designCanvas:designSystem` (`main/handlers/design-canvas.ts:2230-2280`), `useDesignSystemRead` (`renderer/design/styles-frame-data.ts:45-83`), `stylesModel` (`renderer/shared/design-canvas/styles-frame.ts:33-70,228-281`), `StylesFrame` / `Section` / `ComponentsSection` (`renderer/design/nodes/styles-node.tsx:207-269,444-483,699-868`), `componentCardPlacer` (`renderer/design/design-canvas.tsx:1126-1137`). | Cited paths |

---

## Decisions (S420–S430)

Numbers `S390–S413` belong to Phase 6a (`S414–S419` left spare). Phase 6b owns **`S420–S430`**:

| # | Decision | Spec ref |
|---|---|---|
| **S420** | **Next.js eligibility & Probe 3 gate.** `resolveBoardAppSupport` (replacing `isViteFamilyApp`) accepts: (1) `mock: true` → `"app-vite"`, (2) Vite-family framework + `vite.config.*` → `"app-vite"`, (3) `framework === "next"` → `"bundled-vite"` (requires `usesReact === true` and app's own `react` ≥ 18 + `react-dom` ≥ 18 confined inside `workspaceReal`; requires neither `vite.config.*` nor `node_modules/next`). Non-React apps return `not-react`; CRA, Gatsby, classic Remix, vinxi TanStack Start, `remix-3`, Astro, Nuxt, and Angular remain `not-supported` (M9). Confirmed empirically in Probes 3a–3c. | §6.7, M9, m14 |
| **S421** | **Bundled runner resources (`resources/design-board-runner/`), packaging & single credential guard (OQ1, m3, m10).** `resources/design-board-runner/` ships via `package.json` `build.extraResources` (`from: "resources/design-board-runner"`, `to: "design-board-runner"`, `filter: ["**/*", ".npmrc"]`) containing: (1) `package.json` with `"name": "aiden-design-board-runner"`, exact pins `"vite": "8.3.5"` and `"@vitejs/plugin-react": "6.0.3"`, NO `react`/`react-dom`, `"private": true`, `"type": "module"`, `"aiden": { "designBoardRunner": 1 }`; (2) committed `package-lock.json` regenerated by hand with `npm run design-board-runner:lock` (`scripts/design-board-runner-lock.mjs`, normalizing both `lock.name` and `lock.packages[""].name`); (3) `.npmrc` (`ignore-scripts=true`, `audit=false`, `fund=false`, `update-notifier=false`, `loglevel=http`); (4) `shims/next/{link,image,navigation,router,head,dynamic,script,font}.mjs`. **OQ1 (resolved):** Phase 6b reuses Phase 6a's single esbuild-bundled, `asarUnpack`-ed `build/main/design-board-runner.mjs` (importing `isProtectedCredentialPath` directly from `main/services/model-file-policy.ts`) — no dead generated `credential-rule.mjs` copy. Both `scripts/verify-macos-package.mjs` and `scripts/verify-linux-package.mjs` verify `extraResources` `.npmrc` filter, regular non-symlinked runner files, exact pins + absence of `react`/`react-dom`, `.npmrc` `ignore-scripts=true`, and `node --check` on every `shims/next/*.mjs`. | §6.7, S105, OQ1, m3, m10 |
| **S422** | **Zero-network `shims/next/`, unshimmed `next/*` guard & `aiden-next-shims` plugin (M9, m6, m7, n5, n7).** `resources/design-board-runner/shims/next/` provides zero-network ESM shims for `next/link` (`forwardRef` `<a>`, string & object `href`, calls `onClick` then `e.preventDefault()`), `next/image` (`forwardRef` `<img>`, accepts BOTH string URL and `{ src, width, height }` static-import shape, supports `fill`/`priority`, strips Next-only props, exports `getImageProps`), `next/navigation` (`useRouter` using `React.useMemo` so a duplicate React copy fails loudly, `usePathname` → `"/"`, `useSearchParams`, `useParams`, `useSelectedLayoutSegment(s)`, `redirect`, `permanentRedirect`, `notFound`, `ReadonlyURLSearchParams`), `next/router` (`useRouter`, `withRouter`, default `Router`), `next/head` (no-op returning `null`), `next/dynamic` (`React.lazy` + `Suspense` + `loading` fallback), `next/script` (no-op returning `null` — never fetches external scripts), and `font.mjs` (`__aidenCreateGoogleFont`, `__aidenGoogleFontNamespace`, and `localFont` returning `{ className, variable, style: { fontFamily } }` with zero network requests). Plugin array order in `board-runner-core.ts` is explicitly `[aidenGuardPlugin, aidenCardPlugin, aidenNextShimsPlugin, ...reactPlugins, aidenEnforcePlugin]` (n5) so `aidenGuardPlugin`'s `load: { order: "pre" }` always runs first. `aiden-next-shims` (`enforce: "pre"`): (1) resolves shimmed `next/*` (with optional `.js`); (2) intercepts EVERY other bare `next` or `next/*` import (`next/headers`, `next/server`, `next/cache`, `next/config`, `next/form`, `next/legacy/image`, etc.) to a virtual module `\0aiden-next-unsupported:<spec>` that throws `"<spec> isn't available in component cards."` so Vite never crawls or pre-bundles `node_modules/next` (m6); (3) delegates bare `react`/`react/*`/`react-dom`/`react-dom/*` imports originating from `shimsReal` through `this.resolve(source, path.join(appReal, "package.json"))` so shims always share the app's single React copy (m7); (4) rewrites static `next/font/google` imports (named, aliased, multiline, and `import * as`) via a linear O(n) import-statement scanner. `shimsReal` and `runtimeNodeModulesReal` join `unruled` and `fsAllow`, while `served` stays strictly `[workspaceReal]`. Aiden's loopback-only app-frame network policy (`main/index.ts:2488–2492`) provides the second containment layer behind Aiden's zero-network shims (n7). | §6.7, M9, m6, m7, n5, n7 |
| **S423** | **Confined JSONC `tsconfig.json` `paths` loader & true `.env` non-read isolation (M2, M9, n2, n6).** `main/services/design-canvas/components/tsconfig-paths-core.ts` (zero npm imports, bundled into `build/main/design-board-runner.mjs`) parses `tsconfig.json` (fallback `jsconfig.json`) using a two-pass strictly linear O(n) character scanner `stripJsonc` (pass 1 strips `//` and `/* */` outside strings; pass 2 removes trailing commas before `}`/`]` outside strings, n6). Follows ONLY relative (`./` / `../`) `extends` targets that are regular non-symlink files ≤ 512 KiB inside `workspaceReal` (depth cap 5, cycle-checked, `!refused`), silently skipping package-style `extends` (e.g. `@tsconfig/next/tsconfig.json`, `@repo/typescript-config`). Every `compilerOptions.paths` entry (`targets[0]` only; multi-target fallbacks and bare `baseUrl`-only non-`paths` imports are documented as unsupported, n2) resolves against `baseUrl` (defaulting to the declaring config's folder), must pass `isCandidateAllowed(resolved, [workspaceReal], refused)` (lexical + realpath + nearest-existing-ancestor + credential refusal; drops escapes/symlinks/credentials with `AIDEN_BOARD_WARN alias-dropped <pattern>`), and emits `RegExp` aliases (`^@/(.*)$` → `${dir}/$1`, exact `^@config$`, sorted longest-prefix-first, n2). In `bundled-vite` mode, Vite starts with `configFile: false` (never executes `next.config.*` or `vite.config.*`; Vite still picks up `postcss.config.*`/`tailwind.config.*`), and `aiden-board-enforce` forces `envDir: false` (verified in Probe 3e to make **0** `statSync`/`readFileSync` calls on `.env*`, M2), `envPrefix: "__AIDEN_DISABLED_ENV_PREFIX__"` (second layer), and `define: { "process.env": JSON.stringify({ NODE_ENV: "development" }) }` (M9), all asserted in `assertResolvedBoardConfig` (`expected.envDir: string \| false`, leaving `app-vite` unchanged). | §6.7, S406, M2, M9, n2, n6 |
| **S424** | **Consented `<userData>/design-board-runtime/<lockHash>/` installer, concurrency/abort ownership, S8 stamp & safe post-stamp pruning (M3, M4, M5, OQ2, S8, m4).** Bundled Vite `8.3.5` + `@vitejs/plugin-react` `6.0.3` install into `<userData>/design-board-runtime/<lockHash>/` (where `lockHash = sha256(packageJson + "\0" + packageLock + "\0" + npmrc).slice(0, 16)`) **only after** Allow on a `bundled-vite` consent card displaying `installCommand` — never on startup, discovery, or onboarding, and never inside the user's workspace. (1) **Root check:** if `<userData>/design-board-runtime` exists and `lstat` shows a symlink, refuse install (`install-failed`) and skip pruning (M5). (2) **Waiter-isolated ref-counted shared install (M4):** one in-flight entry per `${path.resolve(userDataDir)}\0${dirName}` owns an internal `AbortController` and `waiters` counter; each caller's `attempt.signal` aborts *only that caller's wait* (returning `interrupted`, mirroring `DesignMdReader.shared`/`untilAborted`), while the shared install aborts ONLY when `waiters` drops to `0` OR on `DesignBoardServers.dispose()` / app `will-quit`. Runs in `doStart` **after** `approveBoardShown` and `dirsUnchanged`, **inside** `deps.gate.admit(workspaceId)`, and **before** `choosePort`. (3) **Non-workspace detached spawn:** installs into a unique `0700` temp dir `.tmp-<lockHash>-<pid>-<uuid>/` via `spawn(npm, ["ci", "--ignore-scripts", "--no-audit", "--no-fund"], { cwd: tempDir, env: launchEnvironment(...), detached: true, stdio: ["ignore", "pipe", "pipe"] })`, 5-minute timeout (`install-timeout`), bounded tail capture (`install-failed`), killing the whole process group (`process.kill(-pid, "SIGTERM")` → 2 s → `SIGKILL`) on abort/timeout/dispose/quit. (4) **Atomic rename & S8 stamp (M3, S8):** atomically `rename(tempDir, finalDir)` (on collision: if `isBundledRuntimeReady(finalDir)` reuse it; else only if `lstat(finalDir)` is a real non-symlink dir with `mtime` older than the 5-minute install timeout, rename aside to `.tmp-stale-<uuid>` before retrying `rename` once and removing `.tmp-stale-<uuid>`), then atomically write `.aiden-runtime-complete.json` (`{ version: 1, lockHash, source: "npm" \| "e2e", viteVersion, pluginReactVersion, installedAt }`, mode `0o600`) **strictly AFTER** rename. Always clean up `tempDir` in `finally`. (5) **Readiness (`isBundledRuntimeReady`, M3):** verifies regular non-symlink stamp matching `version === 1` and `lockHash`, plus installed `vite` and `@vitejs/plugin-react` versions matching the exact pins; when `isPackaged === true`, ALSO requires `stamp.source === "npm"`, `lstat(node_modules)` is a real non-symlink directory, and realpaths of `vite` and `plugin-react` entries stay strictly inside `realpath(runtimeDir)`. (6) **Safe no-follow post-stamp pruning (M5, OQ2):** runs best-effort ONLY after the step-7 stamp succeeds and re-verifies (never on startup/discovery/onboarding): verify `lstat(runtimeRoot)` is a real folder; `readdir` matching ONLY `/^[0-9a-f]{16}(-e2e)?$/u` or `/^\.tmp-[0-9a-f]{16}-\d+-[0-9a-f-]{36}$/u` (plus `.tmp-stale-*` / `.tmp-prune-*`), skipping current dir, symlink top-level entries, and any hash in `inUseRuntimeHashes`; prune `.tmp-*` only if `mtime > 1 h` AND embedded PID is dead (`process.kill(pid, 0)` → `ESRCH`); rename sibling `<otherLockHash>` dirs to `.tmp-prune-<uuid>` before `fs.rm({ recursive: true, force: true })` (never following symlinks inside `node_modules`). `forgetWorkspace` never deletes shared `<userData>/design-board-runtime/`. | §6.7, S8, M3–M5, OQ2, m4 |
| **S425** | **Unpackaged-only E2E hook (`AIDEN_E2E_DESIGN_BOARD_NODE_MODULES`, M3, m10).** `e2eDesignBoardNodeModules(runtime)` returns `undefined` unconditionally when `runtime.isPackaged === true` (and returns an absolute path only when `!runtime.isPackaged`), covered by unit tests. When active in unpackaged E2E runs, it installs into a **separate** folder `<userData>/design-board-runtime/<lockHash>-e2e/` with stamp `source: "e2e"`, still strictly **after** Allow on the `bundled-vite` consent card, so an unpackaged run sharing a production `--user-data-dir` can never poison a packaged build (M3). | M3, m10 |
| **S426** | **`bundled-vite` consent card (no reinstall bypass), `app-records.ts`, `board-fingerprint.ts` & `"installing"` phase (M1, m1, m2, m10).** Widens `DesignBoardRuntime` to `"app-vite" \| "bundled-vite"` across `renderer/shared/design-app.ts`, `app-records.ts` (`DesignBoardConsentRecord`, `validBoardConsent`, `approveBoardShown`), `board-server-main.ts`, and `design-app-consent.tsx`. Widens `kind: "board"` consent card with optional `installCommand?: string`, `packages?: Array<{ name: string; version: string }>`, and `reason: "first" \| "changed" \| "install"`. **M1:** ALWAYS prompt whenever `runtime.runtime === "bundled-vite" && runtime.needsInstall` (even if `existingConsent.installShown === true`, using `reason: "install"` when stored consent exists with matching fingerprint/runtime); install ONLY when THIS attempt's approved card showed `installCommand` (if readiness flips between card and install, refuse with `interrupted`). When `installCommand` is shown, the card displays `Installs` (`npm ci --ignore-scripts --no-audit --no-fund`), exact pins (`vite 8.3.5`, `@vitejs/plugin-react 6.0.3`), `DESIGN_APP_SCAFFOLD_NETWORK`, `DESIGN_APP_SCAFFOLD_NO_SCRIPTS`, and `"Saved once in Aiden's app data (never inside your workspace)."` alongside `Runs` and `Also reads`. `board-fingerprint.ts` hashes `runtime`, bundled `lockHash`, and confined relative `tsconfig` `extends` files (skipping `vite.config.*` for `bundled-vite`). `readBundledRunnerSpec` reads `vite`'s `engines.node` from `package-lock.json` (`packages["node_modules/vite"].engines.node`, m10). During `phase: "installing"`: chip shows `"Board · Installing…"` / `"Installing component board runtime…"`, `componentNodeOverlay` shows `"Installing…"` / `"Installing the component board runtime."` with no start action (m2), and `app-tool.ts` `waitForBoardAttempt` + `boardAttemptResult` treat `"installing"` like `"starting"` returning `{ status: "installing", root, next: "Aiden is installing the component board runtime; check components in a moment." }` (m1). | S26, S106, S394, S411, M1, m1, m2, m10 |
| **S427** | **`DESIGN.md` `@*.canvas.tsx` linear scanner, opt-in live confined status & watcher refresh (M6, m5, m9, m11, n4, S397).** Pure O(n) linear scanner `main/services/design-canvas/design-md/component-refs.ts` scans the already-pinned `DESIGN.md` bytes (zero second opens, zero backtracking regexes, verified with `prose.test.ts`'s 64× linear-growth harness, m11) across two regions: (1) YAML frontmatter `components:` block (any consistent indentation, m5, associating each ref with its enclosing component key) and (2) prose `## Components` section (`canonicalSection(heading) === "Components"`, scanning inline backticks, skipping fenced code blocks, associating optional `### <name>` subheadings). Matches `@<path>[#<ExportName>]` only at token boundaries (never inside emails). Resolves `<path>` `DESIGN.md`-relative first (`path.posix.dirname(designMdPath)`), allowing `..` segments whenever the POSIX-normalized result stays strictly inside `appRoot` (rejecting hidden dot-segments like `.git`/`.env` and credentials), and falls back to `appRoot`-relative when the `DESIGN.md`-relative path leaves `appRoot` or does not match an `appRoot` file (m5). Requires `isComponentCanvasFile` + optional `isComponentExportName`, deduplicates by `(file, exportName ?? "")`, caps at **40**. **Opt-in & lint-failure visibility (m9):** `DesignMdReader.read` resolves refs ONLY when `options.componentRefs?: { appRoot }` is passed (used exclusively by `designCanvas:designSystem`, zero overhead for `design_system` tool/turn reads), caching parsed refs in a dedicated map keyed by `${realPath}\0${hash}\0${appRoot}\0${located.path}` (never mutating `entry.state`), evaluating confined live `status: "ok" \| "missing" \| "unreadable"` (`"unreadable"` for > 256 KiB, symlink, or unreadable regular file, n4) fresh on every read, and returning `componentRefs` on lint-failure states (`lint-failed`/`timed-out`/`linter-unavailable`) as well as `ok`. **Live refresh (M6):** `DesignMdWatcher` watches parent folders (or nearest existing confined ancestor) of up to 40 referenced canvas files strictly within the remaining `DESIGN_MD_WATCH_LIMITS.folders` (64) budget (ref-watch failures never fail the `DESIGN.md` watch), emitting `designCanvas:designSystemChanged`; `useDesignSystemRead` also refreshes on Styles frame enter and after `activate`. | §6.9, S237–S238, S397, M6, m5, m9, m11, n4 |
| **S428** | **`StylesNode` `ComponentsSection` **Show cards** / **Focus cards**, roving Tab stop & unified action (S242, S319, S397, m3, m4, n4).** `stylesModel` re-bounds `componentRefs` (cap 40, `isComponentCanvasFile`, optional `isComponentExportName`, `componentName` ≤ 200 chars, `status: "ok" \| "missing" \| "unreadable"`). `StylesFrame` receives an optional `componentCards?: { frameIds(file, exportName?): string[]; activate(file, exportName?): Promise<void> }` prop from `StylesNode` (never calling `useDesignNodeContext()` inside `StylesFrame`, m4), with `frameIds` computed reactively in `design-canvas.tsx` (`[doc.frames, pageId]`). In `ComponentsSection`, matched refs render on their YAML component group header and remaining refs render under a `"Component cards"` list (shown even when YAML `components:` is empty). Status rendering: `"missing"` → muted `"File not found"`, `"unreadable"` → muted `"Can't read file"` (n4), `"ok"` → **`Focus cards`** if `frameIds` is non-empty else **`Show cards`**. **Single Tab stop & entered-only interactivity (S242, S319, m3):** each `"ok"` ref adds `componentRef:${ref.file}#${ref.exportName ?? ""}` to `ComponentsSection`'s `keys`; while entered, renders `<Button size="small" variant="muted" data-styles-item="" tabIndex={section.stop === key ? 0 : -1} onFocus={() => section.setStop(key)}>` (stopping non-⌘ keys inside entered `StylesFrame`); while unentered, renders non-interactive `<Button asChild size="small" variant="muted"><span>{label}</span></Button>`. **Unified race-free action (m4):** both **Show cards** and **Focus cards** invoke the same `activate(file, exportName?)` guarded by a per-ref in-flight set: leaves Styles frame, calls `placeComponents` (`evenIfRemoved: true` — main dedupes and returns `{ placed, already, pageId }`), starts the board if needed, selects & fits `placed ∪ already`, calls `focusCanvas()`, and toasts cleanly on errors or when `placed.length === 0 && already.length === 0`. | §6.9, S242, S319, S397, m3, m4, n4 |
| **S429** | **UI, discovery & agent widening for Next.js + `DESIGN.md` refs.** `discoverWorkspaceComponentsWith` accepts Next.js alongside Vite-family apps; `DesignToolbar` widens `hasViteBoardApp` → `hasComponentBoardApp` (including `"next"`, updating disabled sublabel to `"No Vite or Next.js React app in this workspace"`); `ComponentCardPicker` & `designAppProblemMessage("not-supported")` name `"Vite-family React apps (with vite.config.*) and Next.js React apps"`; `AIDEN_DESIGN_SKILL` & `LIVE_DESIGN_MODE_PROMPT_SECTION` document Next.js zero-network shims, confined `tsconfig` `paths`, non-supported Server Component APIs, and referencing `@src/components/Button.canvas.tsx` in `DESIGN.md`'s `## Components` prose section (with DESIGN.md-relative → `appRoot`-relative resolution). | §6.5, §6.7, §6.9, m5 |
| **S430** | **Offline E2E (Scenarios C & D), zero analytics/remote drift & docs (m8, n1, n7).** Adds offline Next.js fixture `tests/fixtures/design-live-next-components/` (only `react` + `react-dom` symlinked in `node_modules`, NO `next`, NO `vite`, using `AIDEN_E2E_DESIGN_BOARD_NODE_MODULES` pointing at the repo's `node_modules`) and adds **Scenario C** (seeding `DESIGN.md` inside the test so `design-live-components/` stays untouched for A/B/E/F; Styles **Show cards** / **Focus cards** + live `"File not found" → Show cards` flip when `Missing.canvas.tsx` is created) and **Scenario D** (Next.js `bundled-vite` consent + `<lockHash>-e2e` S8 stamp read via `readBundledRunnerSpec` + `next/link`, `next/image` string & object, `next/navigation`, `next/font/google`, `process.env`, JSONC `tsconfig` `paths`, `.env` 403, `external.counts.connections === 0 && external.paths.length === 0`, Light/Dark/Berry screenshots + axe) to `tests/e2e/design-live-components.spec.ts`. Zero new analytics events; zero edits to `protocol/`, `main/services/aiden-remote*`, `visible-chat-projection.ts`, `ios/`, `android/`, or `packages/cli/src`. Updates `docs/design-mode.md` (documenting Next.js bundled runtime, `<userData>/design-board-runtime/` removal paths for production, dev profile `Aiden Agent Dev`, and `--user-data-dir`, post-stamp pruning, "Aiden's shims never fetch" scoped with frame containment, `tsconfig` `paths` limits, and `DESIGN.md` `@*.canvas.tsx` links), `docs/linux.md`, `README.md`, `PRODUCT.md`, `docs/plans/README.md`, spec `S420–S430`, and `.memory/design-mode.md`. | §6.10, §6.11, m8, n1, n7 |

---

## Task Plan (9 Tasks)

### Task 1: Bundled runner resources (`resources/design-board-runner/`), lockfile script, `extraResources`, and macOS/Linux package verification

**Files:**
- Create: `resources/design-board-runner/package.json`
- Create: `resources/design-board-runner/.npmrc`
- Create: `resources/design-board-runner/package-lock.json` (generated by `npm run design-board-runner:lock`)
- Create: `resources/design-board-runner/shims/next/link.mjs`
- Create: `resources/design-board-runner/shims/next/image.mjs`
- Create: `resources/design-board-runner/shims/next/navigation.mjs`
- Create: `resources/design-board-runner/shims/next/router.mjs`
- Create: `resources/design-board-runner/shims/next/head.mjs`
- Create: `resources/design-board-runner/shims/next/dynamic.mjs`
- Create: `resources/design-board-runner/shims/next/script.mjs`
- Create: `resources/design-board-runner/shims/next/font.mjs`
- Create: `scripts/design-board-runner-lock.mjs`
- Modify: `package.json` (`scripts.design-board-runner:lock`, `build.extraResources`)
- Modify: `scripts/verify-macos-package.mjs` & `scripts/verify-macos-package.test.mjs`
- Modify: `scripts/verify-linux-package.mjs` & `scripts/verify-linux-package.test.mjs`
- Create: `main/services/design-canvas/components/design-board-runner-resources.test.ts`

**Steps:**
- [ ] **1.1 Create `resources/design-board-runner/package.json` and `.npmrc` (m10).**
  - `package.json`: `"name": "aiden-design-board-runner"`, `"private": true`, `"type": "module"`, `"aiden": { "designBoardRunner": 1 }`, `"dependencies": { "@vitejs/plugin-react": "6.0.3", "vite": "8.3.5" }`, NO `react` or `react-dom`.
  - `.npmrc` (exact match to `resources/design-app-template/.npmrc`):
    ```ini
    ignore-scripts=true
    audit=false
    fund=false
    update-notifier=false
    loglevel=http
    ```
- [ ] **1.2 Create `scripts/design-board-runner-lock.mjs` and add `"design-board-runner:lock"` to `package.json`.**
  - Mirror `scripts/design-app-template-lock.mjs`: copy `package.json` + `.npmrc` into an `os.tmpdir()` scratch folder, run `npm install --package-lock-only --ignore-scripts --no-audit --no-fund`, normalize both `lock.name = "aiden-design-board-runner"` and `lock.packages[""].name = "aiden-design-board-runner"` (m10), write formatted `resources/design-board-runner/package-lock.json`, remove scratch folder.
  - Run `npm run design-board-runner:lock` once to generate and commit `resources/design-board-runner/package-lock.json`. Verify lockfile contains zero `react` or `react-dom` packages, pins `vite@8.3.5` and `@vitejs/plugin-react@6.0.3`, and records `packages["node_modules/vite"].engines.node`.
- [ ] **1.3 Create all 8 zero-network shims in `resources/design-board-runner/shims/next/`.**
  - `link.mjs`: `forwardRef` `<a>`, string & `{ pathname, query, hash }` `href` serializer, calls `onClick` then `e.preventDefault()`, strips Next-only props (`as`, `replace`, `scroll`, `shallow`, `passHref`, `prefetch`, `locale`, `legacyBehavior`).
  - `image.mjs`: `forwardRef` `<img>`, supports string `src` AND `{ src, width, height, blurDataURL? }` static-import object shape, inherits `width`/`height` from object when not overridden, supports `fill` (`position: "absolute", height: "100%", width: "100%", inset: 0`), `priority` → `loading="eager"`, strips Next-only props (`loader`, `quality`, `priority`, `placeholder`, `blurDataURL`, `unoptimized`, `overrideSrc`, `onLoadingComplete`, `fill`), exports `getImageProps`.
  - `navigation.mjs`: imports `React` from `"react"` and uses `React.useMemo` inside `useRouter` (so a second React copy immediately throws `"Invalid hook call"`, m7); exports `useRouter`, `usePathname` (`"/"`), `useSearchParams` (`new URLSearchParams()`), `useParams` (`{}`), `useSelectedLayoutSegment` (`null`), `useSelectedLayoutSegments` (`[]`), `redirect`, `permanentRedirect`, `notFound`, `ReadonlyURLSearchParams`.
  - `router.mjs`: Pages Router `useRouter`, `withRouter`, default `Router` object.
  - `head.mjs`: default export returning `null`.
  - `dynamic.mjs`: `React.lazy` + `React.Suspense` wrapper supporting `options.loading` and both default and direct component exports.
  - `script.mjs`: default export returning `null` (never fetches external scripts).
  - `font.mjs`: `__aidenCreateGoogleFont(name)`, `__aidenGoogleFontNamespace` (Proxy returning `__aidenCreateGoogleFont(prop)` for `import * as fonts from "next/font/google"`), and `localFont` (both named and default export) returning `{ className, variable, style: { fontFamily } }` with zero network requests.
- [ ] **1.4 Wire `package.json` `build.extraResources` and update macOS & Linux package verifiers (m3).**
  - Add to `package.json` `build.extraResources`:
    ```json
    {
      "from": "resources/design-board-runner",
      "to": "design-board-runner",
      "filter": ["**/*", ".npmrc"]
    }
    ```
  - In `scripts/verify-macos-package.mjs` and `scripts/verify-linux-package.mjs`:
    - Assert `build.extraResources` copies `resources/design-board-runner` → `design-board-runner` with `".npmrc"` explicitly in `filter`.
    - Export `PACKAGED_DESIGN_BOARD_RUNNER_RESOURCE_FILES` (`package.json`, `package-lock.json`, `.npmrc`, `shims/next/{link,image,navigation,router,head,dynamic,script,font}.mjs`) and `verifyPackagedDesignBoardRunnerResources(resourcesDirectory)` checking regular non-symlinked non-empty files, `.npmrc` `ignore-scripts=true`, exact pins `vite: "8.3.5"` & `@vitejs/plugin-react: "6.0.3"`, absence of `react`/`react-dom`, `"aiden": { "designBoardRunner": 1 }`, and `node --check` on every `shims/next/*.mjs`.
    - Add unit coverage to `scripts/verify-macos-package.test.mjs` and `scripts/verify-linux-package.test.mjs` (including failure cases: missing `.npmrc`, missing `ignore-scripts=true`, unexpected `react` pin, symlinked shim file).
- [ ] **1.5 Add behavioral test `design-board-runner-resources.test.ts` (and register in `package.json` + `scripts/ci-test-registry.json`).**
  - Verify `resources/design-board-runner/package.json`, `package-lock.json`, `.npmrc`, and every shim passes syntax + behavioral checks (`link` prevents default, `image` renders both string & `{ src, width, height }` shapes without unknown DOM props, `font` returns deterministic `className`/`variable`/`style` with zero network).
  - Run: `TMPDIR=/tmp node --test scripts/verify-macos-package.test.mjs scripts/verify-linux-package.test.mjs` and `npx tsx --test main/services/design-canvas/components/design-board-runner-resources.test.ts`.

---

### Task 2: Confined JSONC `tsconfig.json` / `jsconfig.json` `paths` loader (`tsconfig-paths-core.ts`)

**Files:**
- Create: `main/services/design-canvas/components/tsconfig-paths-core.ts`
- Create: `main/services/design-canvas/components/tsconfig-paths-core.test.ts`
- Modify: `package.json` (`test:design-mode`) & `scripts/ci-test-registry.json`

**Steps:**
- [ ] **2.1 Implement `tsconfig-paths-core.ts` (zero third-party npm imports so esbuild bundles it cleanly into `build/main/design-board-runner.mjs`; n2, n6).**
  - `stripJsonc(raw: string): string`: two-pass strictly linear O(n) character scanner (pass 1 strips `//` and `/* ... */` outside quoted JSON strings; pass 2 removes trailing commas before `}` / `]` outside strings, preserving `"https://..."`, `"@/*"`, and escaped quotes `\"`).
  - `readConfinedTsconfigChain(workspaceReal, appReal, refused)`:
    - Picks `tsconfig.json`, else `jsconfig.json` in `appReal`.
    - Reads each file via `lstat` (regular non-symlink file ≤ 512 KiB) + `realpath` inside `workspaceReal` + `!refused(real)`.
    - Follows ONLY relative (`./` or `../`) `extends` strings (trying exact path and `${ext}.json`), max depth 5, cycle detection via `visited` realpath set; silently skips package-style `extends` (e.g. `"@tsconfig/next/tsconfig.json"`, `"@repo/typescript-config/nextjs.json"`) or missing extends.
    - Returns merged `{ baseUrlDir, paths, configFiles }` (where `configFiles` is the ordered list of realpaths read — reused by `board-fingerprint.ts`!).
  - `loadConfinedTsconfigPaths(workspaceReal, appReal, refused)`:
    - Resolves every `paths` entry (`targets[0]` only; multi-target fallbacks and bare `baseUrl`-only imports are unsupported and documented in `docs/design-mode.md`, n2) against `baseUrlDir`.
    - Validates every resolved path using lexical `isInside(workspaceReal, resolved)`, `!refused(resolved)`, AND `realpath` (or nearest-existing-ancestor `realpath` for non-existent prefix targets) strictly inside `workspaceReal` and `!refused(real)`.
    - Drops any escape (`../*` leaving `workspaceReal`, `/etc/*`), symlink pointing outside `workspaceReal`, or credential file (`.env`), returning `{ aliases, dropped }` so the runner logs `AIDEN_BOARD_WARN alias-dropped <pattern>`.
    - Emits `RegExp` aliases (n2): wildcard `"@/*": ["./src/*"]` → `{ find: new RegExp("^@/(.*)$"), replacement: "${resolved}/$1" }` (with `$` escaped in `resolved` and regex-metacharacters escaped in prefix); exact `"@config": ["./src/config.ts"]` → `{ find: new RegExp("^@config$"), replacement: resolved }`. Sorted longest-prefix-first so `@/components/*` wins over `@/*`.
- [ ] **2.2 Write behavioral tests in `tsconfig-paths-core.test.ts` (m11).**
  - Test JSONC with `//`, `/* ... */`, URLs inside strings (`"https://example.com"`), `"@/*"`, and trailing commas.
  - Test `extends` chain (`tsconfig.json` → `./tsconfig.base.json`), cycle detection (`a.json` ↔ `b.json`), depth > 5 cutoff, package-style extends (`"@tsconfig/next/tsconfig.json"`) skipped cleanly, symlinked `tsconfig.json` / `extends` refused.
  - Test monorepo `../packages/ui/src/*` allowed inside `workspaceReal` while `../../outside/*`, `/etc/*`, symlinked dir pointing outside `workspaceReal`, and `./.env` are all dropped and reported in `dropped`.
  - Test `RegExp` alias matching (exact vs wildcard, longest-prefix ordering `@/components/*` before `@/*`, prefix with regex metacharacters like `$lib/*`).
  - Test O(n) linear scaling using the `prose.test.ts:94–112` 64× harness (`1_024` vs `65_536`, warmup, `fastest(large) / Math.max(fastest(small), 0.05) < 1_000`, recording measured ranges, m11).
  - Run: `npx tsx --test main/services/design-canvas/components/tsconfig-paths-core.test.ts`.

---

### Task 3: Runner engine `bundled-vite` mode (`board-runner-core.ts` & `board-runner.ts`)

**Files:**
- Modify: `main/services/design-canvas/components/board-runner-core.ts`
- Modify: `main/services/design-canvas/components/board-runner.ts`
- Modify: `main/services/design-canvas/components/board-runner.test.ts`

**Steps:**
- [ ] **3.1 Extend `BoardRunnerOptions` and `startBoardViteServer` for `mode: "app-vite" | "bundled-vite"` (M2, m6, m7, n5).**
  - Add optional fields to `BoardRunnerOptions`:
    - `mode?: "app-vite" | "bundled-vite"` (defaults to `"app-vite"` for full 6a backwards compatibility).
    - `shimsDir?: string` (required when `mode === "bundled-vite"`: realpath to `<resources>/design-board-runner/shims/next`).
    - `reactPluginEntry?: string` (required when `mode === "bundled-vite"`: realpath to `<runtimeDir>/node_modules/@vitejs/plugin-react/...`).
    - `runtimeNodeModulesDir?: string` (required when `mode === "bundled-vite"`: realpath to `<runtimeDir>/node_modules`).
  - When `mode === "bundled-vite"`:
    - Do **NOT** call `viteMod.loadConfigFromFile` (never execute `vite.config.*` or `next.config.*`).
    - Load `@vitejs/plugin-react` strictly from `reactPluginEntry` (verifying `isInside(runtimeNodeModulesReal, reactPluginReal)`).
    - Add `shimsReal` and `runtimeNodeModulesReal` to `unruled` and `fsAllow` (keeping `served` strictly `[workspaceReal]` so user workspace credentials stay 100% protected by `createBoardServeGuard` and `load(id)`).
    - Load confined `RegExp` aliases via `loadConfinedTsconfigPaths(workspaceReal, appReal, refused)` (logging `AIDEN_BOARD_WARN alias-dropped <pattern>` to stderr for each dropped entry).
    - Add `aiden-next-shims` plugin (`enforce: "pre"`), registered in explicit order `[aidenGuardPlugin, aidenCardPlugin, aidenNextShimsPlugin, ...reactPlugins, aidenEnforcePlugin]` (n5) so `aidenGuardPlugin`'s `load: { order: "pre" }` stays first among `pre` plugins:
      - `resolveId(source, importer)`:
        - Maps shimmed `next/{link,image,navigation,router,head,dynamic,script,font/local,font/google}` (with optional `.js`) to `shimsReal/*.mjs`.
        - Intercepts EVERY other bare `next` or `next/*` specifier (`source === "next" || source.startsWith("next/")`) and returns `\0aiden-next-unsupported:${source}` (m6).
        - Delegates bare `react`, `react/*`, `react-dom`, `react-dom/*` imports originating from `shimsReal` through `this.resolve(source, path.join(appReal, "package.json"), { skipSelf: true })` so shims always bind to the app's single React instance (m7).
      - `load(id)`: for `\0aiden-next-unsupported:<spec>`, returns `throw new Error(${JSON.stringify(`${spec} isn't available in component cards.`)});` (m6).
      - `transform(code, id)`: fast-path `if (!code.includes("next/font/google") || isInside(shimsReal, id)) return null;`, then runs a linear O(n) `rewriteNextFontGoogleImports(code)` scanner (skipping comments and string/template literals) rewriting `import { Inter, Geist_Mono as Mono } from "next/font/google"` (including multiline) and `import * as fonts from "next/font/google"` into `__aidenCreateGoogleFont(...)` / `__aidenGoogleFontNamespace` imports from `next/font/google`.
    - Enforce in `aiden-board-enforce` (`config: { order: "post" }`):
      - `c.envDir = false` (M2 — never opens `.env*` files; `app-vite` keeps `c.envDir = appReal`).
      - `c.envPrefix = "__AIDEN_DISABLED_ENV_PREFIX__"` (defense in depth).
      - `c.define = { ...(c.define as Record<string, unknown> | undefined), "process.env": JSON.stringify({ NODE_ENV: "development" }) }`.
      - `c.resolve = { ...(c.resolve as Record<string, unknown> | undefined), dedupe: ["react", "react-dom"] }`.
    - Extend `assertResolvedBoardConfig` with `expected.envDir?: string | false` and `expected.bundledVite?: boolean`:
      - When `expected.envDir === false`, assert `cfg.envDir === false` (throwing `board-config-refused: envDir=...` otherwise); when string, assert `path.resolve(cfg.envDir) === path.resolve(expected.envDir)`.
      - When `expected.bundledVite === true`, assert `cfg.define?.["process.env"] === JSON.stringify({ NODE_ENV: "development" })` and `cfg.envPrefix === "__AIDEN_DISABLED_ENV_PREFIX__"`.
- [ ] **3.2 Rebuild `build/main/design-board-runner.mjs` and verify zero bare imports.**
  - Run `npm run build:electron` and verify `build/main/design-board-runner.mjs` passes `node --check` with 0 non-`node:` bare imports.
- [ ] **3.3 Extend `board-runner.test.ts` with real-Vite `bundled-vite` integration tests (M2, m6, m7, durable Probe 3 reproduction).**
  - Test `rewriteNextFontGoogleImports` unit cases: named, aliased, multiline, namespace `import * as`, and strings/comments mentioning `next/font/google` left untouched.
  - Test real Vite 8.3.5 + `@vitejs/plugin-react` 6.0.3 in `mode: "bundled-vite"` against a Next.js-shaped temp fixture (ONLY `react` + `react-dom` in fixture's `node_modules`):
    - **M2 `.env` non-read proof:** place `.env` and `.env.local` in `appReal` and spy on `fs.readFileSync`/`fs.statSync` (or `chmod 0o000`), asserting zero `.env*` paths in `appReal` are opened and `server.config.envDir === false`.
    - **m6 unshimmed `next/*`:** assert `transformRequest` on a module importing `next/headers` resolves to `\0aiden-next-unsupported:next/headers` and throws `"next/headers isn't available in component cards."` (even when a fake `node_modules/next/headers.js` exists in the fixture!).
    - **m7 single-React proof:** assert `await server.pluginContainer.resolveId("react", path.join(shimsReal, "link.mjs"))` and `resolveId("react-dom/client", path.join(shimsReal, "link.mjs"))` resolve inside the fixture's React realpath, and render `useRouter()` (which calls `React.useMemo`) inside the card with zero hook errors.
    - Serves `/__aiden/card` transforming `next/link`, `next/image` (string & object), `next/navigation`, `next/router`, `next/head`, `next/dynamic`, `next/script`, `next/font/google`, `next/font/local`, `@/*` JSONC `tsconfig.json` `paths`, and `process.env.NEXT_PUBLIC_FOO`.
    - Verifies 403s on `/.env`, `/.aiden/hooks.json`, `/.aiden/canvas.json`, symlink escape, and `api_secret.json`; verifies `load(id)` refuses `api_secret.json?raw`; verifies hostile `tsconfig` `paths` escapes are dropped; verifies `guardIsStack0` and zero repo `.vite` writes.
  - Run: `npx tsx --test main/services/design-canvas/components/board-runner.test.ts`.

---

### Task 4: Consented `<userData>/design-board-runtime/<lockHash>/` installer, Next.js eligibility, `app-records.ts`, `board-server-main.ts`, and `app-tool.ts`

**Files:**
- Create: `main/services/design-canvas/components/board-runtime-install.ts`
- Modify: `main/services/design-canvas/components/board-runtime.ts`
- Modify: `main/services/design-canvas/components/board-fingerprint.ts`
- Modify: `main/services/design-canvas/components/board-server-main.ts`
- Modify: `main/services/design-canvas/app-server/app-records.ts`
- Modify: `main/services/design-canvas/app-server/app-tool.ts`
- Modify: `main/services/design-canvas/main.ts`
- Modify: `renderer/shared/design-app.ts`
- Modify: `main/services/design-canvas/components/board-runtime.test.ts`
- Modify: `main/services/design-canvas/components/board-server-main.test.ts`
- Modify: `main/services/design-canvas/components/board-fingerprint.test.ts`
- Modify: `main/services/design-canvas/app-server/app-records.test.ts`
- Modify: `main/services/design-canvas/app-server/app-tool.test.ts`

**Steps:**
- [ ] **4.1 Widen shared board types in `renderer/shared/design-app.ts` and `app-records.ts`.**
  - Add `export type DesignBoardRuntime = "app-vite" | "bundled-vite";`.
  - Update `DesignBoardStatus.runtime: DesignBoardRuntime`.
  - Update `DesignAppConsentRequest` (`kind: "board"`):
    - `reason: "first" | "changed" | "install"`
    - `runtime: DesignBoardRuntime`
    - `installCommand?: string` (set to `"npm ci --ignore-scripts --no-audit --no-fund"` when bundled runtime install is needed)
    - `packages?: Array<{ name: string; version: string }>` (exact pins from bundled runner's `package.json`, shown when `installCommand` is set)
  - Update `designAppProblemMessage` for `not-supported`: `"Component cards currently support Vite-family React apps (with vite.config.*) and Next.js React apps."`
  - Update `app-records.ts`: widen `DesignBoardConsentRecord.runtime`, `validBoardConsent`, AND `approveBoardShown`'s `consent.runtime` parameter to `"app-vite" | "bundled-vite"`.
- [ ] **4.2 Create `board-runtime-install.ts` (M3, M4, M5, OQ2, S8, m4, m10).**
  - `designBoardRunnerDir(runtime: { isPackaged: boolean; resourcesPath: string; appPath: string }): string` (mirrors `designAppTemplateDir`).
  - `e2eDesignBoardNodeModules(runtime: { isPackaged: boolean; env: NodeJS.ProcessEnv }): string | undefined`: returns `undefined` unconditionally when `runtime.isPackaged === true`; returns trimmed absolute path from `AIDEN_E2E_DESIGN_BOARD_NODE_MODULES` only when `!runtime.isPackaged`.
  - `readBundledRunnerSpec(runnerDir: string)`: bounded no-follow read of `package.json`, `package-lock.json`, `.npmrc`; validates `.npmrc` includes `ignore-scripts=true`, `package.json` has `"name": "aiden-design-board-runner"`, `"aiden": { "designBoardRunner": 1 }`, exact `vite` & `@vitejs/plugin-react` pins, and NO `react`/`react-dom`; reads `enginesNode` directly from `package-lock.json`'s `packages["node_modules/vite"].engines.node` (m10); computes `lockHash = sha256(pkg + "\0" + lock + "\0" + npmrc).slice(0, 16)`; returns `{ lockHash, packages, viteVersion, pluginReactVersion, enginesNode, files, shimsDir }`.
  - `bundledRuntimeDir(userDataDir: string, lockHash: string, options?: { e2e?: boolean }): string`:
    - Normal: `<userData>/design-board-runtime/<lockHash>`.
    - E2E (`!isPackaged && e2eNodeModules`): `<userData>/design-board-runtime/<lockHash>-e2e` (M3).
  - `isBundledRuntimeReady(runtimeDir: string, spec: Pick<BundledRunnerSpec, "lockHash" | "viteVersion" | "pluginReactVersion">, options: { isPackaged: boolean }): Promise<{ ready: true; viteEntry: string; reactPluginEntry: string; nodeModulesDir: string } | { ready: false }>` (M3):
    - Verifies `.aiden-runtime-complete.json` is a regular non-symlink file with `{ version: 1, lockHash: spec.lockHash, source: "npm" | "e2e" }`.
    - Reads installed `node_modules/vite/package.json` and `node_modules/@vitejs/plugin-react/package.json` and asserts their `version` fields equal `spec.viteVersion` and `spec.pluginReactVersion`.
    - When `options.isPackaged === true`: ALSO asserts `stamp.source === "npm"`, `lstat(path.join(runtimeDir, "node_modules"))` is a real directory (`!isSymbolicLink()`), and `realpath(viteEntry)` & `realpath(reactPluginEntry)` stay strictly inside `realpath(runtimeDir)`.
  - `installBundledBoardRuntime(input)` & `cancelAllRuntimeInstalls()` (M4, M5, OQ2):
    - Module-level `inFlightInstalls = new Map<string, SharedInstall>()` keyed by `${path.resolve(userDataDir)}\0${dirName}`, where `SharedInstall` holds `{ promise, controller: AbortController, waiters: number }`.
    - Each caller increments `waiters`, awaits `untilAborted(shared.promise, input.signal)` (mirroring `DesignMdReader.shared`/`untilAborted` so one caller's abort ONLY ends that caller's wait and returns `{ ok: false, problem: "interrupted" }`, M4), and decrements `waiters` in `finally`; when `waiters === 0`, calls `shared.controller.abort()`. `cancelAllRuntimeInstalls()` aborts every active `SharedInstall` (wired to `DesignBoardServers.dispose()` and Electron `will-quit`).
    - Inside the single install task (driven by `shared.controller.signal`):
      1. **Root check (M5):** if `<userData>/design-board-runtime` exists and `lstat` shows a symlink (or non-directory), refuse with `{ ok: false, problem: "install-failed", exitCode: null, tail: "Runtime folder is not a regular directory." }`.
      2. Re-check `isBundledRuntimeReady(finalDir, spec, { isPackaged })` first.
      3. Create `<userData>/design-board-runtime/` (`0o700`) and unique per-attempt temp dir `.tmp-${spec.lockHash}-${process.pid}-${randomUUID()}` (`0o700`).
      4. Write `package.json`, `package-lock.json`, and `.npmrc` into `tempDir`.
      5. If `e2eNodeModules` (strictly `!isPackaged`, installing into `<lockHash>-e2e`): symlink `tempDir/node_modules` → `e2eNodeModules` (`stampSource = "e2e"`).
         Else (`stampSource = "npm"`): spawn `npm` with `["ci", "--ignore-scripts", "--no-audit", "--no-fund"]`, `cwd: tempDir`, `env: launchEnvironment(...)`, `{ detached: true, stdio: ["ignore", "pipe", "pipe"] }`, 5-minute timeout (`install-timeout`), bounded tail capture (`install-failed`). On `shared.controller.signal` abort or timeout, kill the whole process group (`process.kill(-child.pid, "SIGTERM")` → 2 s timer → `SIGKILL`).
      6. Atomically `rename(tempDir, finalDir)`. On `EEXIST`/`ENOTEMPTY`/`EPERM`: first check `isBundledRuntimeReady(finalDir, spec, { isPackaged })` (reuse if another process finished & stamped it); else only if `lstat(finalDir)` is a real non-symlink dir whose `mtimeMs` is older than the 5-minute install timeout, atomically rename `finalDir` aside to `.tmp-stale-${randomUUID()}`, retry `rename(tempDir, finalDir)` once, and `rm` the `.tmp-stale-*` folder (M5).
      7. Write `.aiden-runtime-complete.json` (`{ version: 1, lockHash: spec.lockHash, source: stampSource, viteVersion: spec.viteVersion, pluginReactVersion: spec.pluginReactVersion, installedAt: now() }`, mode `0o600`, atomic via `writeJsonAtomic`) **strictly AFTER** the rename succeeds (S8).
      8. Re-verify `isBundledRuntimeReady(finalDir, spec, { isPackaged })`.
      9. In `finally`: `rm(tempDir, { recursive: true, force: true })` (no-op if renamed; cleans up on error/abort).
      10. **Best-effort safe no-follow post-stamp prune (M5, OQ2):** runs ONLY after step 8 succeeds (never on startup, discovery, or onboarding):
          - Verify `lstat(runtimeRoot)` is a real non-symlink directory (skip if not).
          - `readdir(runtimeRoot)` and consider ONLY names matching `/^[0-9a-f]{16}(-e2e)?$/u`, `/^\.tmp-[0-9a-f]{16}-\d+-[0-9a-f-]{36}$/u`, `/^\.tmp-(?:stale|prune)-[0-9a-f-]{36}$/u`. Skip the current `dirName` (`<lockHash>` or `<lockHash>-e2e`), skip any unmatched name, and skip any top-level symlink (`lstat`).
          - For `.tmp-<hash>-<pid>-<uuid>`: prune only if `mtime` is > 1 hour old **and** `process.kill(pid, 0)` throws `ESRCH` (dead PID).
          - For sibling `<otherLockHash>` / `<otherLockHash>-e2e`: skip if its hash is in `input.inUseHashes` (in-process set of running/starting/installing board hashes); rename to `.tmp-prune-${randomUUID()}` first so deletion never races a reader, then `fs.rm(renamed, { recursive: true, force: true })` on the lstat-verified path (unlinking any inner `node_modules` symlink without following it).
- [ ] **4.3 Widen `board-runtime.ts` for Next.js (`resolveBoardAppSupport` & `resolveBoardRuntime`, m10).**
  - Add `resolveBoardAppSupport(workspaceRoot, app)` returning `"app-vite" | "bundled-vite" | "not-react" | "not-supported"`.
  - For `"bundled-vite"` (`framework === "next"`):
    - Confine `workspaceReal` and `appReal`.
    - Walk upward stopping at `workspaceReal` for `react` AND `react-dom` (refusing missing with `not-installed` + optional `hint: "open-repo-root"` if hoisted above `workspaceReal`; checking `react` major ≥ 18 → `board-react-unsupported`).
    - Read bundled runner spec via `readBundledRunnerSpec(runnerDir)`.
    - Resolve standalone `node` (`resolveDesignNode`) and verify `checkNodeSatisfiesViteEngines(nodeRes.version, spec.enginesNode)` (from `package-lock.json`, m10).
    - Determine `e2eNodeModules = e2eDesignBoardNodeModules(runtime)` and `targetRuntimeDir = bundledRuntimeDir(userDataDir, spec.lockHash, { e2e: Boolean(e2eNodeModules) })`.
    - Check `isBundledRuntimeReady(targetRuntimeDir, spec, { isPackaged: runtime.isPackaged })`.
    - If NOT ready and `!e2eNodeModules`, also resolve `npm` (`besideNode` first, else `resolveExecutable("npm")`), returning `{ ok: false, problem: "manager-missing", manager: "npm" }` before showing the consent card.
    - Return discriminated `BoardRuntimeReady`:
      - `{ ok: true, runtime: "app-vite", node, nodeVersion, viteEntry, viteMajor, reactMajor }`
      - `{ ok: true, runtime: "bundled-vite", node, nodeVersion, npm?, viteMajor: 8, reactMajor, spec, runtimeDir: targetRuntimeDir, e2eNodeModules?, readyRuntime?, needsInstall: boolean }`
- [ ] **4.4 Update `board-fingerprint.ts` for `bundled-vite`.**
  - Accept optional `options: { runtime?: DesignBoardRuntime; bundledLockHash?: string }`.
  - For `bundled-vite`: skip `vite.config.*`, hash `postcss.config.*`, `tailwind.config.*`, `tsconfig.json`, `jsconfig.json`, plus any confined relative `extends` chain files from `readConfinedTsconfigChain`, and include `runtime` + `bundledLockHash` in the SHA-256 payload.
- [ ] **4.5 Update `board-server-main.ts`, `app-tool.ts` (m1), and `main/services/design-canvas/main.ts`.**
  - In `board-server-main.ts`:
    - Track `runtime: DesignBoardRuntime` and `runtimeLockHash?: string` on `BoardState`; maintain `inUseRuntimeHashes()` helper returning hashes of all active/starting/installing boards for M5 pruning.
    - **M1 consent rule:** `const showInstall = runtime.runtime === "bundled-vite" && runtime.needsInstall;` and `const needsConsent = showInstall || !existingConsent || existingConsent.fingerprint !== surface.fingerprint || existingConsent.runtime !== runtime.runtime;`.
    - `reason`: `!existingConsent ? "first" : (showInstall && existingConsent.fingerprint === surface.fingerprint && existingConsent.runtime === runtime.runtime ? "install" : "changed")`.
    - Build consent card with `runtime`, `reason`, `runCommand`, and when `showInstall`: `installCommand: "npm ci --ignore-scripts --no-audit --no-fund"`, `packages: runtime.spec.packages`.
    - On Allow: persist `{ runtime: runtime.runtime, installShown: showInstall || existingConsent?.installShown === true }`.
    - **M4 placement in `doStart`:** AFTER `approveBoardShown` and `dirsUnchanged(surface.dirs)`, INSIDE `deps.gate.admit(input.workspaceId)`, BEFORE `choosePort`:
      - If `runtime.runtime === "bundled-vite"`:
        - If `runtime.readyRuntime` was ready before the card, re-verify `isBundledRuntimeReady`; if readiness flipped to not-ready without `showInstall === true`, refuse with `{ problem: "interrupted" }` (M1 — never install without a card that displayed `installCommand`!).
        - If `!runtime.readyRuntime` (which guarantees `showInstall === true` was just approved): `setState(state, { phase: "installing", startedBy: input.by, problem: undefined })`, await `deps.installBundledRuntime({ ..., signal: attempt.signal, inUseHashes: inUseRuntimeHashes() })`, refuse on error (`install-failed` / `install-timeout` / `interrupted`).
    - Write `board-config-*.json` with `mode: runtime.runtime` and, for `bundled-vite`, `shimsDir`, `reactPluginEntry`, `runtimeNodeModulesDir`.
    - In `dispose()` / `stopAll()`: call `deps.cancelRuntimeInstalls?.()` (M4).
  - In `app-tool.ts` (m1):
    - In `waitForBoardAttempt`: accept `match.phase === "installing"` alongside `"starting"` (so consent → installing re-arms `settleMs` instead of leaving `latest` stuck at `"consent"`!).
    - In `boardAttemptResult`: add `if (board.phase === "installing") return { status: "installing", root: board.appRoot, next: "Aiden is installing the component board runtime; check components in a moment." };`.
  - Wire `runnerDir`, `installBundledRuntime`, `cancelRuntimeInstalls`, and quit cleanup in `main/services/design-canvas/main.ts` (and `main/index.ts` `will-quit` if needed).
- [ ] **4.6 Write comprehensive unit tests (`board-runtime.test.ts`, `board-server-main.test.ts`, `board-fingerprint.test.ts`, `app-records.test.ts`, `app-tool.test.ts`).**
  - **M1:** `board-server-main.test.ts`: stored consent has `installShown: true` + matching fingerprint, runtime not ready → consent card IS requested (`reason: "install"` with `installCommand` & `packages`), install runner is NOT called before Allow; readiness flip without `installCommand` refuses with `interrupted`.
  - **M3 & m10:** `board-runtime.test.ts`: `e2eDesignBoardNodeModules` returns `undefined` when `isPackaged: true`; `isBundledRuntimeReady({ isPackaged: true })` returns `{ ready: false }` for an E2E-made dir (symlinked `node_modules` OR `source: "e2e"` stamp OR mismatched `vite` version).
  - **M4:** `board-runtime.test.ts`: two concurrent waiters share ONE install — when waiter 1 aborts, waiter 1 returns `interrupted` while install continues and waiter 2 succeeds; when ALL waiters abort, child process group is killed and temp dir is removed; `cancelAllRuntimeInstalls()` kills child and cleans temp dir.
  - **M5:** `board-runtime.test.ts`: pruning an old `<otherLockHash>-e2e` dir whose `node_modules` is a symlink to a sentinel folder deletes the old runtime dir while the sentinel folder & contents survive intact; symlinked `design-board-runtime` root refuses install and skips pruning; live-PID `.tmp-*` and `inUseHashes` siblings are preserved; fresh unstamped `finalDir` (< 5 min) is not clobbered.
  - **m1:** `app-tool.test.ts`: `design_app { action: "board_start" }` transitions `consent` → `installing` → returns `{ status: "installing", next: ... }` instead of `"The person hasn't answered..."`.
  - `app-records.test.ts`: round-trips both `"app-vite"` and `"bundled-vite"`, rejects unknown runtimes.
  - Run: `npx tsx --test main/services/design-canvas/components/board-runtime.test.ts main/services/design-canvas/components/board-server-main.test.ts main/services/design-canvas/components/board-fingerprint.test.ts main/services/design-canvas/app-server/app-records.test.ts main/services/design-canvas/app-server/app-tool.test.ts`.

---

### Task 5: `DESIGN.md` `@*.canvas.tsx` linear scanner, opt-in live confined status, watcher refresh, and IPC wire contract (S397, M6, m5, m9, m11, n4)

**Files:**
- Create: `main/services/design-canvas/design-md/component-refs.ts`
- Create: `main/services/design-canvas/design-md/component-refs.test.ts`
- Modify: `main/services/design-canvas/design-md/reader.ts` & `reader.test.ts`
- Modify: `main/services/design-canvas/design-md/watcher.ts` & `watcher.test.ts`
- Modify: `main/handlers/design-canvas.ts` & `main/handlers/design-canvas.test.ts`
- Modify: `renderer/lib/ipc.ts`
- Modify: `renderer/shared/design-canvas/styles-frame.ts` & `renderer/shared/design-canvas/styles-frame.test.ts`
- Modify: `package.json` (`test:design-mode`) & `scripts/ci-test-registry.json`

**Steps:**
- [ ] **5.1 Implement `main/services/design-canvas/design-md/component-refs.ts` (m5, n4).**
  - Constants: `DESIGN_MD_COMPONENT_REF_LIMIT = 40`, `DESIGN_MD_COMPONENT_REF_MAX_BYTES = 256 * 1024`.
  - Types:
    - `ParsedDesignMdComponentRef = { file: string; exportName?: string; componentName?: string; rawPath: string }`
    - `DesignMdComponentRefStatus = "ok" | "missing" | "unreadable"` (n4)
    - `DesignMdComponentRef = { file: string; exportName?: string; componentName?: string; status: DesignMdComponentRefStatus }`
  - `extractDesignMdComponentRefs(content: string, designMdPath: string, appRoot: string): ParsedDesignMdComponentRef[]`:
    - Pure, strictly O(n) single-pass scanner (line-by-line + forward character scan per line, zero backtracking regexes).
    - Region 1 (YAML frontmatter between opening `---` and closing `---`/`...`): tracks top-level `components:` section and any consistent child indentation for `<componentName>:` keys (not hard-coded to 2 spaces, m5), scanning values on each line for `@<path>[#<ExportName>]`.
    - Region 2 (prose `## Components` / `### Components` section where `canonicalSection(heading) === "Components"`): skips fenced code blocks (` ``` ` / `~~~`), tracks nested subheadings (`### button-primary` → optional `componentName`), scans lines including inline backticks (`` `@src/components/Button.canvas.tsx` ``).
    - Token rules: `@` must be at index 0 or preceded by whitespace, `"`, `'`, `` ` ``, `(`, `[`, or `:` (never matches emails); stops at whitespace, `"`, `'`, `` ` ``, `)`, `]`, `,`, `;`, or trailing sentence `.` after `.canvas.tsx`/`.canvas.jsx` or `#Export`.
    - Path resolution (m5):
      - Rejects leading `/`, backslashes, NUL, or hidden dot-segments (`.git`, `.env`, etc. — while ALLOWING `..` segments before POSIX normalization!).
      - Computes candidate 1 relative to `path.posix.dirname(designMdPath)`, normalized via `path.posix.normalize`, then re-expressed relative to `appRoot` (`"."` or `"apps/web"`).
      - Computes candidate 2 (fallback when candidate 1 escapes `appRoot`) directly relative to `appRoot`, normalized via `path.posix.normalize`.
      - Validates normalized `appRoot`-relative `file` via `isComponentCanvasFile(file)` (rejecting any remaining `..` or hidden dot-segment), optional `isComponentExportName(exportName)`, and `!isProtectedCredentialPath(wsRel, "file")`.
      - Note: when `designMdPath` is at workspace root (`"DESIGN.md"`) and `appRoot` is `"apps/web"`, both `@apps/web/src/Button.canvas.tsx` (candidate 1) AND `@src/Button.canvas.tsx` (candidate 2 fallback) resolve cleanly to `file: "src/Button.canvas.tsx"` while `@apps/other/src/Button.canvas.tsx` is rejected! And when `designMdPath` is `"docs/DESIGN.md"` and `appRoot` is `"."`, `@../src/Button.canvas.tsx` resolves cleanly to `file: "src/Button.canvas.tsx"`!
    - Deduplicates by `${file}\0${exportName ?? ""}` preserving first-seen order; caps at 40 entries.
  - `resolveDesignMdComponentRefStatus(workspaceRoot: string, appRoot: string, refs: readonly ParsedDesignMdComponentRef[]): Promise<DesignMdComponentRef[]>` (n4):
    - Resolves `workspaceReal` and `appReal` (returning `status: "unreadable"` for all if unconfined).
    - For each ref (≤ 40): walks path segments inside `appReal` checking `lstat`:
      - `ENOENT` on any segment → `"missing"`.
      - Symlink on any segment, non-regular file, size > 256 KiB, `realpath` outside `appReal`, credential path, or `EACCES` → `"unreadable"`.
      - Regular non-symlink file ≤ 256 KiB inside `appReal` → `"ok"`.
- [ ] **5.2 Wire opt-in `componentRefs` through `DesignMdReader` (`reader.ts`), `DesignMdWatcher` (`watcher.ts`), `designCanvas:designSystem` (`main/handlers/design-canvas.ts`), `renderer/lib/ipc.ts`, and `styles-frame.ts` (M6, m9, n4).**
  - In `DesignMdReader` (m9):
    - Add optional `componentRefs?: { appRoot: string }` to `read(workspaceRoot, located, options)`. When omitted (e.g. `design_system` tool and turn reads), performs **0** ref extraction and **0** `lstat` calls!
    - Keep a separate bounded LRU cache `parsedRefsCache` keyed by `${realPath}\0${hash}\0${appRoot}\0${located.path}` (max 32 entries, never mutating cached `entry.state`).
    - When `options.componentRefs` is supplied and `loaded.ok` is true (even if lint returned `lint-failed` / `timed-out` / `linter-unavailable`!): read/populate `parsedRefsCache`, run `resolveDesignMdComponentRefStatus(workspaceRoot, appRoot, parsed)` live on disk, and attach `componentRefs` to the returned copy.
  - In `DesignMdWatcher` (`watcher.ts`, M6):
    - Extend `DesignMdWatchLocation` with `componentRefTargets?: Array<{ folder: string; name: string }>` populated from the located `DESIGN.md`'s parsed `componentRefs` (for each ref's workspace-relative path: if its parent folder exists and is confined, watch `{ folder: parentRel, name: basename }`; if missing, walk up to nearest existing confined ancestor inside `appRoot` and watch for the next missing segment just like `overrideWait`).
    - Attach `componentRefTargets` watches strictly **after** `DESIGN.md`'s own watch folders and **only while `totalFolders < DESIGN_MD_WATCH_LIMITS.folders` (64)**; any refusal/failure on a ref folder logs/skips that ref watch WITHOUT marking the `DESIGN.md` watch itself as `watchFailed`. Matched events fire `onChanged({ workspaceId, appRoot })`.
  - In `main/handlers/design-canvas.ts` (`designCanvas:designSystem`): pass `componentRefs: { appRoot: app }` to `designMd.reader.read(...)` and include `componentRefs` on `ok` AND on lint-failure states (`lint-failed`, `timed-out`, `linter-unavailable`) when present.
  - In `renderer/lib/ipc.ts` & `renderer/shared/design-canvas/styles-frame.ts`: add `DesignMdComponentRefWire = { file: string; exportName?: string; componentName?: string; status: "ok" | "missing" | "unreadable" }` and `StylesComponentRef` to `StylesModel` (re-bounded in `stylesModel`: cap 40, `isComponentCanvasFile`, optional `isComponentExportName`, `componentName` ≤ 200 chars, valid 3-state `status`).
- [ ] **5.3 Write thorough behavioral tests (`component-refs.test.ts`, `reader.test.ts`, `watcher.test.ts`, `design-canvas.test.ts`, `styles-frame.test.ts`; M6, m5, m9, m11, n4).**
  - `component-refs.test.ts`: YAML `components:` (2-space and 4-space indentation), prose `## Components` (plain + inline backticks + `### button-primary` subheading + `#ExportName`), fenced code block skipping, email non-matching, trailing punctuation, `docs/DESIGN.md` with `@../src/Button.canvas.tsx` (confined `..` allowed), workspace-root `DESIGN.md` with both `@apps/web/src/Button.canvas.tsx` and `@src/Button.canvas.tsx` (fallback) while rejecting `@apps/other/...`, path escape (`@../../outside.canvas.tsx`), 3-state status (`"ok"`, `"missing"`, `"unreadable"` for symlink or > 256 KiB), credential path rejection, dedupe, 40-ref cap, and **64× linear-growth test** mirroring `prose.test.ts:94–112` (`1_024` vs `65_536`, ratio `< 1_000`, m11).
  - `reader.test.ts`: verifies `componentRefs` is omitted when `options.componentRefs` is not passed (0 extra I/O), live status flips when a canvas file is created/deleted without editing `DESIGN.md`, and `componentRefs` still returns on `lint-failed`/`timed-out`.
  - `watcher.test.ts`: creating/deleting a referenced `*.canvas.tsx` triggers `designSystemChanged`; hitting the 64-folder budget skips extra ref watches without marking `DESIGN.md` watch failed.
  - Run: `npx tsx --test main/services/design-canvas/design-md/component-refs.test.ts main/services/design-canvas/design-md/reader.test.ts main/services/design-canvas/design-md/watcher.test.ts renderer/shared/design-canvas/styles-frame.test.ts`.

---

### Task 6: Renderer UI (`DesignBoardConsentCard`, `DesignAppChip`, `ComponentNode`, `DesignToolbar`, `ComponentCardPicker`, `StylesNode`, `styles-frame-data`, & `DesignCanvas`)

**Files:**
- Modify: `renderer/design/design-app-consent.tsx` & `renderer/design/design-app-consent.test.tsx`
- Modify: `renderer/design/design-app-chip.tsx` & `renderer/design/design-app-chip.test.tsx`
- Modify: `renderer/design/nodes/component-node.tsx` & `renderer/design/nodes/component-node.test.tsx`
- Modify: `renderer/design/design-toolbar.tsx` & `renderer/design/design-toolbar.test.tsx`
- Modify: `renderer/design/component-card-picker.tsx`
- Modify: `renderer/design/styles-frame-data.ts` & `renderer/design/styles-frame-data.test.ts`
- Modify: `renderer/design/nodes/styles-node.tsx` & `renderer/design/nodes/styles-node.test.tsx`
- Modify: `renderer/design/nodes/design-node-context.ts`
- Modify: `renderer/design/design-canvas.tsx`

**Steps:**
- [ ] **6.1 Update `DesignBoardConsentCard` in `renderer/design/design-app-consent.tsx` (S426).**
  - Widen `isBoardRequest` to accept `runtime === "app-vite" || runtime === "bundled-vite"`, optional `installCommand`, and optional `packages` array (`{ name: string; version: string }[]`).
  - When `request.installCommand` is present: render `ScriptWell label="Installs"` + pinned package list (`vite 8.3.5, @vitejs/plugin-react 6.0.3`) + `${DESIGN_APP_SCAFFOLD_NETWORK} ${DESIGN_APP_SCAFFOLD_NO_SCRIPTS}` + `"Saved once in Aiden's app data (never inside your workspace)."` above `Runs` and `Also reads`.
  - Keep **Not now** holding initial focus, Escape dismissing, and zero decorative borders (`Callout` + `ScriptWell` tokens only).
- [ ] **6.2 Update `DesignAppChip` and `ComponentNode` for `phase: "installing"` (m2).**
  - In `design-app-chip.tsx`: show `"Installing component board runtime…"` (menu line) and `"Board · Installing…"` (closed chip fallback) when `board.phase === "installing"`.
  - In `component-node.tsx` (`componentNodeOverlay`, m2): add `if (board?.phase === "installing") return { title: "Installing…", detail: "Installing the component board runtime." };` (no `action` button).
- [ ] **6.3 Widen `DesignToolbar` & `ComponentCardPicker` for Next.js (S429).**
  - In `design-toolbar.tsx`: rename `VITE_BOARD_FRAMEWORKS` → `COMPONENT_BOARD_FRAMEWORKS` adding `"next"`, rename `hasViteBoardApp` → `hasComponentBoardApp`, update disabled sublabel to `"No Vite or Next.js React app in this workspace"`.
  - In `component-card-picker.tsx`: update `answer.error === "no-app"` copy to `"No Vite or Next.js React app in this workspace"`.
- [ ] **6.4 Implement `StylesNode` `ComponentsSection` **Show cards** / **Focus cards**, roving Tab stop, unified action, and enter-refresh (M6, m3, m4, n4, S242, S319).**
  - In `styles-frame-data.ts` (M6): add an optional `refreshTrigger?: number` parameter (or returned `refresh()` function) to `useDesignSystemRead` so `StylesNode` triggers a fresh `designCanvas:designSystem` read on enter transition (`!wasEntered && entered`) and after `activate` finishes.
  - Add optional callbacks to `DesignNodeContextValue` (`design-node-context.ts`) and provide them in `design-canvas.tsx`:
    - `componentCardFrameIds?(appRoot: string, componentFile: string, exportName?: string): string[]` (reactive via `React.useCallback(..., [doc.frames, pageId])`, mirroring `firstLiveApp`, m4).
    - `activateComponentCards?(appRoot: string, componentFile: string, exportName?: string): Promise<void>` (unified race-free action: flushes, calls `designCanvasApi.placeComponents(chatId, { appRoot, componentFile, ...(exportName ? { exportName } : {}), pageId, evenIfRemoved: true })`, starts board via `designAppApi.boardStart` if needed, selects & fits `placed ∪ already`, calls `focusCanvas()`, and toasts cleanly on errors or when `placed.length === 0 && already.length === 0`, m4).
  - In `renderer/design/nodes/styles-node.tsx`:
    - Add optional `componentCards?: { frameIds(file: string, exportName?: string): string[]; activate(file: string, exportName?: string): Promise<void> }` prop on `StylesFrameProps` (passed by `StylesNode` from `useDesignNodeContext()`, so `StylesFrame` stays 100% prop-driven and testable without the context provider, m4).
    - Maintain a per-ref `busyRefs: Set<string>` in `StylesFrame` to guard against double-clicks (m4).
    - Add `componentRef:${ref.file}#${ref.exportName ?? ""}` keys for `"ok"` refs to `ComponentsSection`'s `keys` array (m3).
    - Add `ComponentRefRow` helper using `SectionContext` (`tabIndex={section.stop === itemKey ? 0 : -1}`, `onFocus={() => section.setStop(itemKey)}`, `data-styles-item=""`, m3):
      - `ref.status === "missing"` → muted `<span className="shrink-0 text-small text-tertiary">File not found</span>`.
      - `ref.status === "unreadable"` → muted `<span className="shrink-0 text-small text-tertiary">Can&apos;t read file</span>` (n4).
      - `ref.status === "ok"` → `existingIds = componentCards?.frameIds(ref.file, ref.exportName) ?? []`; `label = existingIds.length > 0 ? "Focus cards" : "Show cards"`; when `entered === true`, renders interactive `<Button size="small" variant="muted" data-styles-item="" tabIndex={...} onFocus={...} disabled={busy} aria-label={`${label} for ${displayName}`} onClick={...}>{label}</Button>`; when `entered === false`, renders non-interactive `<Button asChild size="small" variant="muted"><span>{label}</span></Button>`.
      - On click: `onLeave()`, then `void componentCards?.activate(ref.file, ref.exportName)` (followed by `onRefreshRead?.()`).
    - Render matched refs on their `DESIGN.md` component group header, and unmatched/prose refs in a clean `"Component cards"` list inside `ComponentsSection`. Also show `ComponentsSection` ref list on lint-failure states when `model.componentRefs.length > 0` (m9). Update `SectionCounts` (`Components`) so refs count when YAML `components` is empty.
- [ ] **6.5 Add behavioral React Testing Library tests (`design-app-consent.test.tsx`, `design-app-chip.test.tsx`, `component-node.test.tsx`, `design-toolbar.test.tsx`, `styles-frame-data.test.ts`, `styles-node.test.tsx`).**
  - `design-app-consent.test.tsx`: `bundled-vite` variant shows `npm ci --ignore-scripts --no-audit --no-fund`, `vite 8.3.5`, `@vitejs/plugin-react 6.0.3`, no-scripts disclosure, userData disclosure, and focuses `Not now`.
  - `design-app-chip.test.tsx` & `component-node.test.tsx`: `"Board · Installing…"`, `"Installing component board runtime…"`, and `ComponentNode` `"Installing…"` overlay with no Start button (m2).
  - `design-toolbar.test.tsx`: enables `Add ▸ Component cards…` for `framework: "next"` and disables with `"No Vite or Next.js React app in this workspace"` when no Vite/Next app exists.
  - `styles-frame-data.test.ts`: refresh trigger invokes a fresh `designCanvas:designSystem` read (M6).
  - `styles-node.test.tsx`: standalone prop-driven `StylesFrame` renders unentered non-button spans; entered renders interactive **Show cards** / **Focus cards** buttons sharing `Section`'s single Tab stop + ArrowUp/ArrowDown roving focus (m3); double-click guarded by in-flight state (m4); `"missing"` → `"File not found"`, `"unreadable"` → `"Can't read file"` (n4); non-⌘ keys stay trapped inside entered Styles frame (S319).
  - Run: `npx tsx --test renderer/design/design-app-consent.test.tsx renderer/design/design-app-chip.test.tsx renderer/design/nodes/component-node.test.tsx renderer/design/design-toolbar.test.tsx renderer/design/styles-frame-data.test.ts renderer/design/nodes/styles-node.test.tsx`.

---

### Task 7: Agent discovery, `AIDEN_DESIGN_SKILL`, and static prompt updates

**Files:**
- Modify: `main/services/design-canvas/components/component-discovery.ts` & `component-discovery.test.ts`
- Modify: `main/services/design-canvas/skill.ts` & `skill.test.ts`
- Modify: `main/services/design-canvas/canvas-tools.ts` & `canvas-tools.test.ts`

**Steps:**
- [ ] **7.1 Update `discoverWorkspaceComponentsWith` in `component-discovery.ts`.**
  - Use `resolveBoardAppSupport` (accepting `"app-vite"` and `"bundled-vite"`, i.e. Next.js).
  - Prefer Vite-family or Next.js React apps when `appRoot` is omitted.
  - Update `"not-supported"` message to `"Component cards currently support Vite-family React apps (with vite.config.*) and Next.js React apps."`.
- [ ] **7.2 Update `AIDEN_DESIGN_SKILL` (`skill.ts`) and `LIVE_DESIGN_MODE_PROMPT_SECTION` (`canvas-tools.ts`).**
  - Document that component cards support both Vite-family React apps (`vite.config.*`) and Next.js React apps (using Aiden's consented bundled Vite runtime with zero-network `next/*` shims and confined `tsconfig.json` `paths`, keeping `process.env` free of `.env` secrets; avoid Server Component `async` functions or unshimmed server modules like `next/headers`).
  - Document linking canvas files from `DESIGN.md`'s `## Components` prose section (`@src/components/Button.canvas.tsx` or `@src/components/Button.canvas.tsx#Primary`; resolved DESIGN.md-relative with `appRoot`-relative fallback, m5) so the Styles frame shows **Show cards** / **Focus cards** while keeping `DESIGN.md` lint-clean under `@google/design.md` 0.4.0.
- [ ] **7.3 Update/run unit tests (`component-discovery.test.ts`, `skill.test.ts`, `canvas-tools.test.ts`, `prompt-prefix-stability.test.ts`; n3).**
  - Run: `npx tsx --test main/services/design-canvas/components/component-discovery.test.ts main/services/design-canvas/skill.test.ts main/services/design-canvas/canvas-tools.test.ts main/services/prompt-prefix-stability.test.ts`.

---

### Task 8: Offline Next.js fixture & Electron E2E Scenarios C & D (plus Light/Dark/Berry screenshots & axe)

**Files:**
- Create: `tests/fixtures/design-live-next-components/package.json`
- Create: `tests/fixtures/design-live-next-components/tsconfig.json`
- Create: `tests/fixtures/design-live-next-components/DESIGN.md`
- Create: `tests/fixtures/design-live-next-components/public/logo.png`
- Create: `tests/fixtures/design-live-next-components/.aiden/canvas/setup.tsx`
- Create: `tests/fixtures/design-live-next-components/src/lib/copy.ts`
- Create: `tests/fixtures/design-live-next-components/src/components/Hero.canvas.tsx`
- Modify: `tests/e2e/design-live-components.spec.ts`
- Modify: `scripts/ci-e2e-spec-map.json`
- Modify: `package.json` & `scripts/ci-test-registry.json`

**Steps:**
- [ ] **8.1 Create offline Next.js fixture `tests/fixtures/design-live-next-components/`.**
  - `package.json`: `"dependencies": { "next": "15.2.0", "react": "19.2.7", "react-dom": "19.2.7" }`, `"scripts": { "dev": "next dev" }` (NO `vite`, NO `@vitejs/plugin-react`!). At test setup, symlink ONLY `react` and `react-dom` into the fixture's `node_modules` (NO `node_modules/next`, verifying m14 end-to-end).
  - `tsconfig.json`: JSONC with `//` comments, `/* */` comment, trailing comma, `"@/*": ["./src/*"]`, and a hostile `"@escape/*": ["../*"]` entry.
  - `DESIGN.md`: lint-clean `DESIGN.md` whose `## Components` prose section references `@src/components/Hero.canvas.tsx`.
  - `src/components/Hero.canvas.tsx`: imports `next/link`, `next/image` (both string `"/logo.png"` and `{ src: "/logo.png", width: 24, height: 24 }`), `next/navigation` (`useRouter` + `usePathname`), `next/font/google` (`Inter`), `next/script` (`https://external.example/blocked.js`), `@/lib/copy`, and reads `process.env.NEXT_PUBLIC_FOO ?? "unset"`.
- [ ] **8.2 Add Scenarios C & D to `tests/e2e/design-live-components.spec.ts` (M6, m8).**
  - **Scenario C (Styles **Show cards** / **Focus cards** + live `"File not found" → Show cards` flip):**
    - Seed `tests/fixtures/design-live-components/` and write `DESIGN.md` inside Scenario C's test workspace (leaving the fixture itself untouched so Scenarios A, B, E, F stay unchanged, m8), referencing `@src/components/Button.canvas.tsx` and `@src/components/Missing.canvas.tsx`.
    - Place a Styles frame (`Add ▸ Styles frame`).
    - Verify unentered Styles frame draws `"Show cards"` and `"File not found"` without interactive buttons.
    - **M6 live-refresh check:** while the Styles frame is mounted, write `src/components/Missing.canvas.tsx` on disk and assert `"File not found"` flips to `"Show cards"` without editing `DESIGN.md`!
    - Enter the Styles frame (double-click / Enter): click **Show cards** for `Button.canvas.tsx` → board consent card appears → click **Allow** → `Button` cards appear on canvas and render live!
    - Re-enter the Styles frame: verify button now reads **Focus cards** → click **Focus cards** → Styles frame leaves entered state and focuses the component cards.
    - Capture Light/Dark/Berry screenshots + `auditAccessibility`.
  - **Scenario D (Next.js bundled Vite 8.3.5 runtime & zero-network shims):**
    - Launch Electron with `AIDEN_E2E_DESIGN_BOARD_NODE_MODULES` set to the repo's `node_modules` (unpackaged E2E hook) and `external` `HttpObserver` active.
    - Seed `tests/fixtures/design-live-next-components/` + `.env` containing `NEXT_PUBLIC_FOO=secret-must-not-leak`.
    - Compute expected `lockHash` via the real exported `readBundledRunnerSpec` helper (never duplicating the hash formula in the spec, m8).
    - Open `Add ▸ Component cards…` → pick `Hero.canvas.tsx` → assert `bundled-vite` consent card shows `npm ci --ignore-scripts --no-audit --no-fund`, `vite 8.3.5`, `@vitejs/plugin-react 6.0.3`, and no-scripts disclosure → click **Allow**.
    - Verify `<userData>/design-board-runtime/<lockHash>-e2e/.aiden-runtime-complete.json` S8 stamp exists (`source: "e2e"`) and NO `node_modules/.vite` or `.next` was created in the workspace.
    - Verify live `Hero` card renders inside its iframe: `next/font/google` class/style applied, `next/image` string & object images loaded (`naturalWidth > 0`), `next/link` click stays on `/__aiden/card` and updates React state, `@/lib/copy` resolved, `process.env.NEXT_PUBLIC_FOO` evaluated to `"unset"` (not `"secret-must-not-leak"`), `/.env` returns 403, and `expect(external.counts.connections).toBe(0)` & `expect(external.paths).toEqual([])` (m8).
    - Run `auditAccessibility` + Light/Dark/Berry screenshots.
- [ ] **8.3 Update `scripts/ci-e2e-spec-map.json` to map `resources/design-board-runner/`, `tests/fixtures/design-live-next-components/`, `tsconfig-paths-core`, `board-runtime-install`, and `design-md/component-refs` to `design-live-components.spec.ts`.**
- [ ] **8.4 Run E2E in Linux Cua Space (`CUA_SPACE=aiden-p6b-e2e npm run test:e2e:space -- tests/e2e/design-live-components.spec.ts`) and visually inspect all Light/Dark/Berry screenshots.**

---

### Task 9: Documentation, spec amendments (`S420–S430`), and `.memory/design-mode.md`

**Files:**
- Modify: `docs/design-mode.md`
- Modify: `docs/linux.md`
- Modify: `README.md`
- Modify: `PRODUCT.md`
- Modify: `docs/plans/README.md`
- Modify: `docs/superpowers/specs/2026-11-23-design-mode-live-app-design.md`
- Modify: `.memory/design-mode.md`

**Steps:**
- [ ] **9.1 Update `docs/design-mode.md` (M5, m8, n1, n2, n7):**
  - Update the **Component cards** section to cover Next.js React apps (React ≥ 18) alongside Vite-family React apps:
    - Explain the one-time consented bundled Vite 8.3.5 + `@vitejs/plugin-react` 6.0.3 runtime installed via `npm ci --ignore-scripts --no-audit --no-fund` into `<userData>/design-board-runtime/<lockHash>/` (never touching the repo), using the app's own React ≥ 18, with safe automatic pruning of superseded runtime versions after a new version installs.
    - **Document exact removal instructions for `<userData>/design-board-runtime/`** across all profiles (n1):
      - macOS: `~/Library/Application Support/Aiden Agent/design-board-runtime/` (dev builds: `~/Library/Application Support/Aiden Agent Dev/design-board-runtime/`)
      - Linux: `~/.config/Aiden Agent/design-board-runtime/` (dev builds: `~/.config/Aiden Agent Dev/design-board-runtime/`)
      - Custom profile: `<--user-data-dir>/design-board-runtime/`
      - State clearly that deleting it is always safe and Aiden always asks on a fresh consent card before reinstalling (M1).
    - Document that Aiden's `next/*` shims never contact the network — and card frames stay contained by Aiden's loopback-only frame policy (n7) — covering `next/link`, `next/image`, `next/navigation`, `next/router`, `next/head`, `next/dynamic`, `next/script`, `next/font/google`, `next/font/local`, plus clear card errors for unshimmed server-only `next/*` modules (`next/headers`, `next/server`, etc., m6).
    - Document confined JSONC `tsconfig.json` `paths` (noting `targets[0]`-only, bare `baseUrl`-only imports, and package-style `extends` like Turborepo `@repo/typescript-config` are not resolved, n2) and `.env` non-read (`process.env` is `{ NODE_ENV: "development" }`).
  - Update the **Styles frame** / `DESIGN.md` section to document `@src/components/Button.canvas.tsx` (and optional `#ExportName`) links in `DESIGN.md`'s `## Components` prose section (DESIGN.md-relative with `appRoot`-relative fallback, m5), the entered-only **Show cards** / **Focus cards** button, and `"File not found"` / `"Can't read file"` states.
- [ ] **9.2 Update `docs/linux.md`, `README.md`, `PRODUCT.md`, and `docs/plans/README.md`.**
  - Update every Phase 6a "Vite-family only" claim across `docs/linux.md`, `README.md`, and `PRODUCT.md` to "Vite-family and Next.js React apps" + `DESIGN.md` component links.
  - Update `docs/plans/README.md` Phase 6b row status to Built (local, PR pending).
- [ ] **9.3 Record Phase 6b amendments `S420–S430` in `docs/superpowers/specs/2026-11-23-design-mode-live-app-design.md` and update `.memory/design-mode.md`.**

---

## Verification Gate (before marking Phase 6b complete)

- [ ] `NODE_OPTIONS=--max-old-space-size=8192 npx tsc --noEmit -p .` — 0 errors
- [ ] `npx tsc --noEmit -p tests/e2e/tsconfig.json` — 0 errors
- [ ] `npm run lint` — 0 errors, 0 warnings
- [ ] `npm run check:aiden-rules` — PASS
- [ ] `npm run test:ci-policy` — PASS (including `scripts/ci-test-registry.json` and `scripts/ci-e2e-spec-map.json`)
- [ ] `npm run build` — PASS (`build/main/design-board-runner.mjs` 0 non-`node:` bare imports, `node --check` PASS)
- [ ] `TMPDIR=/tmp node --test scripts/verify-macos-package.test.mjs scripts/verify-linux-package.test.mjs` — PASS
- [ ] `npm run test:design-mode` — PASS (0 failed)
- [ ] `CUA_SPACE=aiden-p6b-e2e npm run test:e2e:space -- tests/e2e/design-live-components.spec.ts` — PASS (Scenarios A–G incl. C & D, 0 retries, 0 flakes; Light/Dark/Berry screenshots visually verified)
- [ ] `CUA_SPACE=aiden-p6b-e2e npm run test:e2e:space -- tests/e2e/design-live-styles.spec.ts` — PASS (confirming Styles frame regression parity)
- [ ] Boundary check: `git diff --stat d29a2969f -- protocol/ 'main/services/aiden-remote*' renderer/shared/visible-chat-projection.ts ios/ android/ packages/cli/src/ main/services/analytics/` — 0 files changed.

---

## Risks & Mitigations

| # | Risk | Mitigation |
|---|---|---|
| 1 | **Shims outside `appReal` failing to resolve the app's single React copy (or pulling duplicate React).** | `resources/design-board-runner/package.json` strictly omits `react` and `react-dom` (enforced by macOS/Linux package verifiers); `aiden-next-shims` delegates bare `react`/`react-dom` imports from `shimsReal` through `this.resolve(source, path.join(appReal, "package.json"))`, Vite sets `resolve.dedupe: ["react", "react-dom"]`, `navigation.mjs` uses `React.useMemo`, and Task 3.3 asserts `pluginContainer.resolveId` directly (m7). |
| 2 | **Concurrent workspaces racing to install or prune `<userData>/design-board-runtime/<lockHash>/`, or an abort killing another workspace's install.** | Waiter-isolated ref-counted `AbortController` + detached process-group `npm ci --ignore-scripts --no-audit --no-fund` + per-attempt `0700` temp dir + atomic `rename` (stale-rename only after 5-min timeout) + post-rename S8 stamp (`source: "npm" \| "e2e"`) + safe no-follow post-stamp pruning (`lstat` root check, regex allowlist, dead-PID >1 h `.tmp-*`, `inUseRuntimeHashes` guard, rename-aside before `rm`, symlink-sentinel test; M3–M5, OQ2, m4). |
| 3 | **Malicious `tsconfig.json` `paths` or `extends` escaping `workspaceReal` or exposing credentials.** | `tsconfig-paths-core.ts` uses two-pass linear O(n) `stripJsonc` (64× growth-tested), rejects symlinks/non-regular files/files > 512 KiB, caps `extends` depth at 5 with cycle detection, ignores package-style `extends`, validates every target's lexical + realpath + nearest-ancestor inside `workspaceReal` and `!refused`, emits `RegExp` aliases, and drops escapes with `AIDEN_BOARD_WARN alias-dropped` (proved in Probe 3a; n2, n6). |
| 4 | **`process.env` throwing `ReferenceError` or Vite opening `.env*` files in Next.js cards.** | `aiden-board-enforce` forces `envDir: false` (verified 0 `statSync`/`readFileSync` calls on `.env*` in Probe 3e, M2), `envPrefix: "__AIDEN_DISABLED_ENV_PREFIX__"`, and `define: { "process.env": JSON.stringify({ NODE_ENV: "development" }) }`, asserted in `assertResolvedBoardConfig`; `aiden-board-serve-guard` + `load(id)` + `BOARD_FS_DENY` continue blocking `.env` HTTP/module reads. |
| 5 | **Packaged build honoring `AIDEN_E2E_DESIGN_BOARD_NODE_MODULES`, reading a dev E2E stamp, or omitting `.npmrc`.** | `e2eDesignBoardNodeModules` returns `undefined` unconditionally when `isPackaged === true`; E2E installs into `<lockHash>-e2e/` with `source: "e2e"`; packaged `isBundledRuntimeReady` requires `source === "npm"`, non-symlink `node_modules`, realpaths inside `runtimeDir`, and exact pin versions (M3, m10); `build.extraResources` names `["**/*", ".npmrc"]` explicitly and both macOS + Linux verifiers enforce `.npmrc` presence & `ignore-scripts=true` (m3). |
| 6 | **Stale `status` on `DESIGN.md` component refs or quadratic scanning on hostile `DESIGN.md`.** | `component-refs.ts` is strictly linear O(n) with a 64× growth test (`prose.test.ts` harness, m11); `DesignMdReader` caches parsed refs separately by `${realPath}\0${hash}\0${appRoot}\0${located.path}` (opt-in via `options.componentRefs`, m9), checks live confined 3-state status on every read, and refreshes the renderer via best-effort `DesignMdWatcher` ref-folder watches + enter/action re-reads (M6, n4). |
| 7 | **Extra YAML keys under `DESIGN.md` `components:` triggering `@google/design.md` 0.4.0 warnings, or unshimmed `next/*` crawling `node_modules/next`.** | Scanner reads both YAML `components:` (any consistent indentation) and prose `## Components`, while skill/docs/E2E guide authors to `## Components` prose (0 warnings in Probe 3d); `aiden-next-shims` intercepts all unshimmed `next`/`next/*` with a clear virtual error module (m6). |

---

## Open Questions

All open questions resolved by orchestrator decisions **OQ1** & **OQ2** (2026-12-01):
1. **OQ1 (Resolved → S421):** Keep the single esbuild-bundled `build/main/design-board-runner.mjs` with direct `isProtectedCredentialPath` import (no dead generated `credential-rule.mjs` copy).
2. **OQ2 (Resolved → S424, Task 4.2.10, Task 4.6, Task 9.1):** Prune stale `.tmp-*` (>1 h & dead PID) and superseded `<otherLockHash>` dirs best-effort only after a new `<lockHash>` S8 stamp succeeds and re-verifies, using the no-follow safety algorithm in S424, and document manual deletion for all profiles in `docs/design-mode.md`.

---

## As built (Phase 6b)

Implemented locally on `t3/design-mode-v2-p6b` (2026-12-01) from Revision 2 with all round-2 review builder notes folded directly into the implementation:
- **`m-r2-1` (watch budget eviction):** `DesignMdWatcher` tracks ref-folder watches distinctly (`kind: "ref"`) and evicts existing ref-folder watches (from any app root) before rejecting a primary `DESIGN.md` watch at the 64-folder cap.
- **`m-r2-2` (pinned `refTargets`):** `DesignMdWatcher` resolves ref-folder targets through an injected `refTargets` dependency wired to `DesignMdReader.readComponentRefs`, reading the located `DESIGN.md` through the same confined single-handle checks rather than duplicating path traversal.
- **`m-r2-3` (`inFlightInstalls` lifecycle & detached prune):** `inFlightInstalls` deletes entries on settle using an identity check (`inFlightInstalls.get(key) === entry`) and immediately removes/aborts when waiters drop to zero; post-stamp pruning runs detached (`void pruneStaleAndSupersededRuntimes(...)`) so callers are never blocked on cleanup I/O.
- **`m-r2-4` (two-candidate ref fallback & post-resolution dedupe):** `extractDesignMdComponentRefs` emits ordered `(designMdRel, appRootRel)` candidates when `DESIGN.md` is not at `appRoot`, tries primary then fallback in `resolveDesignMdComponentRefStatus`, and dedupes by resolved `(file, exportName)` after resolution.
- **`n-r2-1` (stale header wording):** Updated Revision 2 M6 note from `Refresh exists` to `Refresh status`.
- **`n-r2-2` (prune temp prefixes):** Pruner removes stale `.tmp-stale-*` and `.tmp-prune-*` directories older than 1 hour in addition to `.tmp-<pid>-<rand>`.
- **`n-r2-3` (`aria-disabled` on Styles ref buttons):** `ComponentRefRow` sets `aria-disabled={busy || undefined}` instead of `disabled` so the roving Tab stop stays intact if the Styles frame is re-entered while placement/start is in flight, and clicking while busy announces `"Already adding those cards."` in the live region.
- **`n-r2-4` (`getInUseHashes` getter):** `installBundledBoardRuntime` accepts a `getInUseHashes: () => ReadonlySet<string>` getter evaluated inside the detached pruner right before deleting superseded runtimes.
- **`n-r2-5` (cross-process prune residual risk):** Documented in `docs/design-mode.md` that pruning checks active boards in the current Aiden process only.
- **E2E & packaging gotchas discovered during build (`aa5ec5114`, `b5b7b3ac5`, `278cca5f8`):**
  - `verify-macos-package.mjs`'s `findBareExternalImports` scanner needed regex-literal and nested-template tracking so bundled regexes containing quotes or backticks (`/"/gu`, `` /`/g ``) never false-positive as bare imports.
  - Scenario C's `Fit to screen` over Styles + 8 Button cards can land below the 25% live zoom floor; re-entering Styles uses `Shift+2` (Zoom to selection) so Styles stays above 25%, and Scenario D activates `<Link>` inside the CSS-scaled iframe after `dblclick()` drops `inert`.
- **Round-1 Opus 5.5 code review fixes (2026-12-01):**
  - Main/Security: blocked catch-all `"*"` and reserved (`react`, `react-dom`, `next`, `next/*`, `/@vite/*`, `/@fs/*`) `tsconfig.json` `paths` aliases in `tsconfig-paths-core.ts` (Main M1); extended `verify-macos-package.mjs` `findBareExternalImports` regex skipping to nested `${...}` templates and post-`if (...)`/`while (...)`/`for (...)`/`with (...)` parens (Main m1); replaced wall-clock `setTimeout` in `board-runtime.test.ts` with deterministic `onSettledForTest` callback (Main m2); added real child-process tests for `defaultRunBundledNpmCi` detached process-group kill, timeout, and exit-code/tail capture (Main m3); tightened `canvas-tools.ts` `#ExportName` example (`@src/components/Button.canvas.tsx#Primary`), `skill.ts` shimmed `next/*` list + `next/server`, and `package.json` `!node_modules/**` `extraResources` exclusion (Main n1/n2/n5).
  - Renderer/UI/E2E/Docs: added runtime-specific bundled-Vite consent scope copy in `design-app.ts` / `design-app-consent.tsx` (UI M1); moved focus to `.react-flow__node` before `onLeave()` in `StylesFrame` `activateRef` and announced `"Already adding those cards."` on busy click (UI M2/m5); added `componentCardFrameIds` and `activateComponentCards` to `DesignNodeContext` `useMemo` deps (UI m4); updated zoomed-out `SectionCounts` to include unmatched `componentRefs` (UI n2); deduplicated `openComponentsChat` with deterministic `runCard` wait/decline, added `external` zero-network and positive/dedupe/selection assertions to Scenario C, themed Next.js fixture `setup.tsx` for light/dark contrast, removed unused `@escape/*` from Next.js fixture `tsconfig.json`, and documented `${XDG_CONFIG_HOME:-~/.config}` Linux path in `docs/design-mode.md` (UI m1–m3, n1, n4, n5).
- **No deviations from scope:** Desktop-only (`darwin || linux`); zero changes to `protocol/`, `main/services/aiden-remote*`, `renderer/shared/visible-chat-projection.ts`, `ios/`, `android/`, `packages/cli/src/`, or `main/services/analytics/`; zero new analytics events; `DesignModeArt` untouched.
