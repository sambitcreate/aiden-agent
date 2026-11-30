# Audit (39 claims): confirmed fixes

Status: In review (2026-11-29) on `fix/audit-39-confirmed-fixes`, one PR.

## Background

On 2026-11-29 a 39-claim performance and cleanup audit, already reviewed once by a second model, was re-verified against `main` at `ad7751b81`. Results: 26 confirmed, 8 partly right, 1 wrong (#8), and 4 already done or out of date (#31 mostly, #32, #33; #36's count had fallen from 47 to 27). The audit had read an older snapshot (`f2fd27640`), so its line numbers have drifted; the locations below are current.

This plan covers the confirmed fixes that keep behavior identical and need no product decision. Everything else is listed under "Not in this plan" with the reason.

## Ground rules

- **Behavior:** unchanged, except that the performance fixes do less work for the same output.
- **Tests:** follow AGENTS.md → Tests. No source-grep tests and no tautological tests. Add or extend a behavioral test only where a fix changes a contract that is not already covered. A new test file is registered in `package.json` and `scripts/ci-test-registry.json`, then checked with `npm run test:ci-policy`.
- **Wrong findings:** if a finding turns out wrong once the change is attempted, leave the code as it is and record why under "Outcome".
- **Docs:** update any doc or `.memory/` note a change makes stale.

## Units

Units A–E2 own disjoint files and run in parallel. F touches files that A and B also touch, so it runs after them.

**A: desktop startup (`main/index.ts`)**

- #1: run the three independent service inits (`TerminalHistoryStore.create`, `initializeAidenLiveService`, `initializeHookService`) together, each keeping its own catch-and-warn. The three store inits stay sequential and keep failing startup on error.
- #2: run `reconcilePendingProviderCredentialRotation` alongside the two MCP credential steps, which stay in order with each other. Each keeps its own catch-and-log.
- #3: fold the twin image and HTML artifact-recovery blocks into one helper that takes the store and the payload key.

**B: desktop handlers**

- #4: `webSearch:existingAuth:get` computes only `existingAuth`, through a helper shared with `readWebSearchSnapshot`, including its fallback to no options and an `invalid` status.
- #5: build the Settings → Memory facts service once (`main/handlers/workspaces.ts`), retrying after a failed import.
- #6: one `asString` in `main/shared/guards.ts`; the four copies and their importers use it.
- #7: make `settings:set` (`main/handlers/providers.ts`) table-driven where fields share a shape, keeping every error message, the fields that silently ignore a wrong type, and the special cases.

**C: main services**

- #9: `visualDocument` skips messages that cannot hold the visual (no matching `htmlArtifacts[].mediaId` or `uiVisuals[].id`), then runs the full projection on candidates, so the 40-visual cap, ordering and dedupe still apply.
- #11: in `bot-routine-models.ts`, compute each loop-invariant `digest()` once outside its `find`/`filter`, and digest each row once before sorting instead of on every comparison.
- #12: merge the three identical web-search `boundedText` copies (Gemini, Parallel MCP, Perplexity), and the seven identical `ownRecord` copies that return `null`, into shared exports. The other variants stay.
- #38: `workflow-evidence-store.ts:282` loads once instead of twice.
- #39: `github-pull-request-reader.ts` replaces the `indexOf` joins with maps.

**D1: renderer `isRecord`**

- #13: one renderer `isRecord` in `renderer/shared`; the 27 equivalent copies use it. `renderer/shared/tts.ts` keeps its stricter plain-object check.

**D2: renderer hot paths and dead code**

- #14: `resolveCommandForKeyEvent` derives the event's accelerator once per key event, not once per command, and the code-to-key map is a module constant.
- #15: `formatRelativeTime` reuses one `Intl.RelativeTimeFormat`.
- #17, #18: memoize the inline context values in `app-controls-panel.tsx` and `settings-view.tsx`.
- #19: `useNow` (`renderer/lib/use-now.ts`) runs on the shared second clock, and `peer-hosts-settings.tsx` drops its duplicate copy. The 15-second copy in `follow-through-chips.tsx` stays.
- #31: remove the unused `HtmlArtifactList` and `useSplitViewCollapsed`.

**E1: CLI**

- #22: write all of a turn's usage records under one lease and one file write, in `daemon-chats`, `scheduled-inference` and `subagent-process`.
- #26: `render_artifact` reads each vendored library once per process instead of on every call, and the still image reuses those sources.
- #27: the CLI `build` script stops running `patch-branding.mjs` itself, since `build.mjs` already runs it on every build; the TS rewrite plugin caches its `existsSync` checks.

**E2: build and CI scripts**

- #28: the vendored `katex.min.css` inlines only the woff2 fonts, which every surface that loads it reads.
- #29: `executePlan` runs the selected prerequisites in parallel.
- #34: remove the unused `@renderer`, `@main` and `@shared` path aliases from `tsconfig.json`, the Vite configs and `scripts/ci-related-tests.mjs`. `"*"` stays.

**F: IPC registration shim (after A and B)**

- #36: the 27 inline `(channel, handler) => ipcMain.handle(channel, handler)` shims use one shared registrar.

## Not in this plan

- #8: wrong. The merged-result parse is the torn-journal fallback, and `restore()` relies on it to validate and clone.
- #10: no safe win. The window path is already incremental, and the second stringify keeps the stripped reasoning offsets counted correctly.
- #16: memoizing `ChatRow` only helps once its ten or so per-row closures are made stable; profile first.
- #20: an observation, not a fix. Making `readJson` async would change every synchronous caller.
- #21: the reasoning is correct. Removing the legacy-PID branch is a separate decision about old CLI processes.
- #23, #24: these re-reads are how scheduled runs and MCP connections keep enforcing their permissions. A cheaper check needs its own design.
- #25: caching the per-turn runtime, memory store and MCP pool changes their lifecycle; it needs its own plan.
- #30: the JSON is the contract the phones read; the test is the drift guard.
- #35: kept apart on purpose.
- #37: the second stat is a deliberate re-check before the terminal starts; the saving is two syscalls.
- #32, #33 and 18 of #31's 20 symbols were already done on main.

## Checks

`npm run type-check`, `npm run lint`, `npm run test:ci-policy`, the suites for each touched surface, `npm run cli:build` with the CLI tests, and `npm run generative-ui:vendor` followed by the generative-ui suites.

## Outcome

All units landed on `fix/audit-39-confirmed-fixes`, one commit per unit.

- **A:** done as planned. The two recovery blocks now call `recoverStagedArtifactsAtStartup` (`main/services/staged-artifact-startup-recovery.ts`), which has its own behavioral tests. Those tests replace the source-grep test "startup marks crash-recovered image generations as interrupted", which is removed from `display-image-artifact-store.test.ts`. After `main` split the main-process bundle and lazy-loaded startup subsystems (#1009), the merge kept those lazy `load()` calls inside the parallel steps of #1 and #2.
- **B:** done as planned. `settings:set` now calls `parseSettingsPatch` (`main/handlers/settings-patch.ts`, with tests), which keeps every field, error message and lenient field in the old order. Two edge cases changed. The settings read that records the approval mode before a change now happens after the whole patch is validated, so a patch that fails validation no longer reads settings first. #4 was later superseded on `main`, which deleted the unused `webSearch:existingAuth:get` endpoint (#999), so the merge of `main` dropped this branch's shared existing-auth helper and kept `readWebSearchSnapshot` as it is there.
- **C:** done as planned, except the `ownRecord` half of #12, which moved to F. The `boundedText` half was later superseded on `main` by `web-search-adapter-kit.ts`, which all three web-search cores now share, so the merge of `main` took those files as they are there and removed this branch's `web-search-bounded-text.ts`.
- **D1, D2:** done as planned. D1 was later superseded on `main` by the structural-guard consolidation (#1001), which points renderer code at `main/shared/guards.ts`; merging `main` removed this branch's `renderer/shared/guards.ts` and its test and moved its importers there.
- **E1:** done as planned. The CLI `build` script is now `node scripts/build.mjs`.
- **E2:** done as planned. The vendored `katex.min.css` drops from 1,458,920 to 367,968 bytes. The visual viewer's `woff2OnlyFonts` Vite plugin stays, because the viewer imports KaTeX's CSS from `node_modules`, not the vendored copy.
- **F:** done as planned. The 27 inline adapters pass `handleIpc` from `main/platform.ts`; `create-images` keeps its own wrapper, which is not a plain pass-through. The six null-returning `ownRecord` copies, which behaved identically, and the export in `run-event-projection.ts` became one `ownRecord` in `main/shared/guards.ts`, so the Remote services no longer import `run-event-projection`. That consolidation on `main` (#1001) then replaced every `ownRecord` call with `isRecord`, so the merge dropped this branch's `ownRecord` export. The new lazy IPC registrar from #1009 (`main/handlers/lazy-ipc.ts`) also uses `handleIpc`.
