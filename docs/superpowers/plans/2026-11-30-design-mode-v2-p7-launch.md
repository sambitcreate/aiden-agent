# Design mode v2 — Phase 7: Launch — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

> **Revision 1 (2026-11-30).** First draft. Planned Phase 7 (launch) of the [design mode v2 spec](../specs/2026-11-23-design-mode-live-app-design.md) (§5.4, §6.10, §6.11, §7, §8, S6, S114) against `origin/t3/design-mode-v2-p5c` at `d68d9c161` (local `t3/design-mode-v2-p5c` matched origin).
>
> **Revision 2 (2026-11-30), after Opus plan review round 1** (`review-p7-plan-r1.md`: 0 blocker, 2 major, 8 minor, 5 nits). Changes:
> - **M1 (renumbering):** renumbered all Phase 7 decisions to **S380–S387** (leaving S370–S379 for Phase 5c fixes; S370 is already taken on 5c).
> - **M2 (regression coverage):** widened Task 6 to run the **full** Electron E2E suite in a Cua Space under default env, a kill-switch (`AIDEN_DESIGN_LIVE=0`) pass of the design specs, and the full `macos` spec list plus darwin Meta-modifier shortcut and This Mac checks on the macOS host; added `feature-flags.ts`, `app-network-main.ts`, and `app-frame-switches.ts` to `scripts/ci-e2e-spec-map.json`'s `full` list; corrected Risk 1's claim about `AIDEN_E2E_DESIGN_LIVE_ALL=1`.
> - **m1 (packaged acceptance):** added a macOS host step building `npm run package` and running `npm run test:design-md:packaged` (default env) and `npm run test:e2e:diagnostics:packaged`.
> - **m2 (startup timing):** added an N ≥ 5 startup-milestone comparison (`electron-ready` → `renderer-ready` and `startup-reconciled`, live on vs `AIDEN_DESIGN_LIVE=0`) with a stated tolerance, recorded in `As built`.
> - **m3 (ACP test):** picked option (b) cleanly for `main/services/acp/runtime.test.ts:581` (add a `src/routes/home.tsx` write and assert routes return while `design/*.html` stays excluded).
> - **m4 (`removedPagePaths`):** deleted `removedPagePaths` (and `shownPagePaths`, `withRemovedPagePaths`, and the `undone` HTML-path save option) under the pre-1.0 rule while verifying tolerant parsing of stored v3 files containing the retired field (S382).
> - **m5 (no hedges in Task 3):** stated plainly that `workspaceRoot`, `limit`, `paths`, `onRemoved`, `removed`, and `reportRemoved` are dropped from `placeWrittenPagesOnCanvas` and all remaining callers (`entry.ts`, `mock-home.ts`, `llm-client.ts`), and `WrittenPageInspector.removed` / `WrittenPageReport.removed` are deleted from `inspect-note.ts` and `inspect.test.ts`.
> - **m6 (prompt-cache stability):** added a one-off byte-equality check comparing rebuilt `LIVE_DESIGN_MODE_PROMPT_SECTION` and `LIMITED_DESIGN_MODE_PROMPT_SECTION` against `d68d9c161`, and expanded Risk 2 to note the one-time system-prompt miss on pre-launch design chats.
> - **m7 (onboarding art):** cut real-word labels in `DesignModeArt` to `/pricing`, `/pricing-v2`, `PlanCard`, `Ask Aiden`, and `Vite · :5173` (token rows drawn as borderless swatch + skeleton bars; `v2` tag removed), dropped the 1px accent outline (soft fill only), and placed the inspector popover so the highlighted element stays uncovered.
> - **m8 (docs & comment sweep):** added `docs/plans/README.md:70` (the spec's own index row), added the "`AIDEN_EXPERIMENTAL_DESIGN_LIVE` no longer does anything" line to `docs/design-mode.md`, and added a production comment sweep in Task 7.8.
> - **n1–n5 (nits):** dropped the wrong char counts, kept `guided-setup.spec.ts` to focus/fit/Reduce Motion/no-`<img>`/screenshots, had `onboarding-flow.test.tsx` render `<OnboardingFlow />` with `designLive: false`, documented the two `S383` edge cases (`platform === "other"` and kill-switch art), and fixed Verification ordering (`npm run test` independent of CI hold, `npm run build` before host Playwright, optional darwin `design-live-frames` spot check).
>
> **Revision 3 (2026-11-30), after Opus plan review round 2** (`review-p7-plan-r2.md`: 0 blocker, 1 major, 4 minor, 6 nits). Changes:
> - **MAJ-1 (kill-switch pass & `--run` build):** replaced `AIDEN_E2E_DESIGN_LIVE_ALL` in `tests/e2e/fixtures.ts:1207` with its inverse `AIDEN_E2E_DESIGN_LIVE_OFF_ALL` (placed before `...extraAppEnvironment` so per-test env wins), added a positive control in `tests/e2e/design-mode.spec.ts` asserting Inspect and the status chip are absent when `AIDEN_E2E_DESIGN_LIVE_OFF_ALL=1`, and updated Task 6.4's `--run` command to run `npm run type-check:e2e && npm run build`, set `CI=1 AIDEN_E2E_DESIGN_LIVE_OFF_ALL=1`, pass `--fail-on-flaky-tests`, and omit the redundant inner `xvfb-run`.
> - **min-1 (startup timing & isolation):** anchored timing at `session-started` (`main/bootstrap.ts:24`, before `applyDesignLiveSwitches` and `installAppNetwork`), recording `session-started → electron-ready`, `session-started → renderer-ready` (tolerance target), and `session-started → startup-reconciled` from `aiden.log` (`aiden-dev.log` if unpackaged); isolated launches via an uncommitted scratchpad script copying `scripts/design-md-packaged-acceptance.mjs:70–94`; replaced the unverifiable log network claim with zero `design`-area events and `pgrep -P <pid>` showing no `vite`/`node` child; added warm-up discard, interleaved A/B order, and breach stop rule.
> - **min-2 (post-merge `tooLarge` invariant):** ported `store.test.ts:236–253` to 30 long `removedAppRoutes` keys instead of deleting it, and dropped `{ undone: [] }` at `store.test.ts:464`.
> - **min-3 (full-suite sharding & post-hold CI gate):** dropped the ineffective `--grep-invert` (`playwright.config.ts` already ignores `**/*.live.spec.ts`), specified concrete `CUA_SPACE_KEEP=1` sequential shards (`--shard=<i>/<n>`) and flake recording, and added an explicit rule that the PR cannot merge until hosted macOS E2E is green on its exact head after the release hold lifts.
> - **min-4 (`OnboardingFlow` render harness):** moved the mounted `<OnboardingFlow />` `designLive: false` test to `renderer/components/onboarding-bots-step.test.tsx` (which already mounts the flow with mocked IPC and `AppCapabilitiesProvider`), leaving source-grep `onboarding-flow.test.tsx` untouched.
> - **n-1–n-6 (nits):** reconciled the per-feature `LIVE_OFF` count to **9** everywhere and noted a reader comment at `design-live-styles.spec.ts:820`; added `renderer/lib/ipc.ts:2931,2939`, `store.ts:532–548`, and `schema.ts:285–289,606–609` to Task 3.5; added Task 0.4 to dump the four `d68d9c161` prompt strings to a scratchpad JSON before Task 2 edits; tightened `DesignModeArt` geometry so `/pricing-v2` (`height: 24`, ends at `y = 58`) stays completely clear of the popover (`left: 102, top: 62`); kept screenshots out of committed `guided-setup.spec.ts` as a one-off PR capture; documented `npm run package` vendor/native steps, `osascript` Accessibility permission, and deferral logging in `As built`.
>
> **Revision 4 (2026-11-30), folding round-3 READY notes** (`review-p7-plan-r3.md`: READY — 0 blocker, 0 major, 2 minor, 4 nits):
> - **min-A:** Task 0.1 and Stacking merge local `t3/design-mode-v2-p5c` (`af569de11`, S370–S374, local-only during the hold) before Task 0.2, and merge local `t3/design-mode-v2-p5c` / `origin/t3/design-mode-v2-p5c` whenever it moves.
> - **min-B:** `mountOnboarding` in `onboarding-bots-step.test.tsx` also takes `platform` (since `DISABLED_APP_CAPABILITIES.platform` is `"other"`), and tests the pair `platform: "darwin", designMode: true` with `designLive: false` (non-live copy) vs `designLive: true` (live copy) so the test fails if `onboarding-flow.tsx` stops threading `designLive`.
> - **n-1..n-4:** dropped the vacuous "zero `design`-area log events" check and walked the full process tree (`ps -A -o pid=,ppid=,comm=`) for `vite`/`node` descendants (Task 6.7, S387); updated Test F (Task 5.2) to mirror Test G by checking `design/home.html` on disk and `savedCanvas(userDataDir)` before `toHaveCount(0)`; preserved Task 6.4 `test-results` tarball on failure and added Space deletion (`cua sb rm aiden-p7-e2e`) after Task 6; wrote Task 0.4 baseline JSON to the session scratchpad directory instead of `/tmp`.

**Goal:** launch design mode v2 (the live app canvas) on by default:
- **Flag flip to kill switch (`AIDEN_DESIGN_LIVE=0`).** Live apps, `DESIGN.md`, Inspect, save feedback, board tools, tokens & drift, Styles frames, and directions & Adopt are on by default whenever design mode is on. `AIDEN_DESIGN_LIVE=0` (or `false`, `off`, `no`) turns them off as an operational kill switch, mirroring v1's `AIDEN_DESIGN_MODE=0`. The pre-launch `AIDEN_EXPERIMENTAL_DESIGN_LIVE` flag is retired and no longer turns anything on or off.
- **Remove v1's HTML mockup path.** Delete the v1 `design/*.html` skill method, the v1 prompt bullets (`"v1"` prompt mode), automatic placement of written/command-created `design/*.html` pages, `WrittenPageInspector.removed`, and the now-write-only `removedPagePaths` / `undone` HTML-path bookkeeping in both flag states (§5.4, S114). Static `file` frames (`Add ▸ File…`, `canvas_place_frame kind: "file"`, file watcher reload, edit-time check reports on placed `file` frames, Tweaks, plain word edits) keep working.
- **Redraw onboarding.** Update the Design Mode feature-tour bento tile and code-drawn `DesignModeArt` in `renderer/components/onboarding-art/` to show live route frames (`/pricing`, `/pricing-v2`), the live status chip (`Vite · :5173`), and an element inspector popover (`PlanCard`, borderless colour swatch + skeleton bars, `Ask Aiden`) positioned so it never covers either route frame's body, built from the art kit, theme tokens, `mint` tint, skeleton bars, no coloured outlines, and shared `oa-anim-*` classes only. Adapt the tile copy when `designLive` is off or on platforms without live dev servers; leave onboarding steps 1–2 unchanged (no first-run setup or network calls).
- **Default-on E2E, full regression, startup timing, and packaged acceptance.** Replace `AIDEN_E2E_DESIGN_LIVE_ALL` with `AIDEN_E2E_DESIGN_LIVE_OFF_ALL` in `fixtures.ts` and drop `LIVE_ON` so all 12 live E2E specs and `scripts/design-md-packaged-acceptance.mjs` exercise the default-on configuration; convert all 9 per-feature kill-switch E2E checks to `LIVE_OFF` (`AIDEN_DESIGN_LIVE=0`); delete the retired v1 HTML auto-placement E2E test; run the full Electron E2E suite in a Cua Space (sharded), a kill-switch design pass (`AIDEN_E2E_DESIGN_LIVE_OFF_ALL=1` with a positive control), the darwin host specs, packaged acceptance (`test:design-md:packaged` and `test:e2e:diagnostics:packaged`), and an isolated, interleaved N ≥ 5 startup-timing comparison.
- **Final docs and comment pass.** Remove experimental flags and build-phase scaffolding from `docs/design-mode.md`, `README.md`, `PRODUCT.md`, `docs/keyboard.md`, `docs/analytics.md`, `docs/linux.md`, `docs/README.md`, `docs/plans/README.md` (both the Phase 7 row and the spec row at line 70), the spec, `.memory/design-mode.md`, and stale production code comments, matching `hostPlatformCapabilities().backgroundJobs` (`darwin || linux`) and `studioCapabilities()`.

**Architecture:**
- **Feature flags:** `main/services/studio/feature-flags.ts` replaces `DESIGN_LIVE_FEATURE_FLAG` / `designFlagOn` with `DESIGN_LIVE_KILL_SWITCH = "AIDEN_DESIGN_LIVE"` (`designModeEnabled(env) && !flagOff(env, DESIGN_LIVE_KILL_SWITCH)`). `renderer/lib/app-capabilities.tsx` updates its comment only (`AppCapabilities.designLive` stays).
- **Skill, prompt, written-file routing, and retired `removedPagePaths` cleanup (main + shared + renderer):**
  - `main/services/design-canvas/skill.ts`: collapses to one `AIDEN_DESIGN_SKILL` (v2 text); deletes `HTML_METHOD`, `COMMENTS_ARRIVE`, `AIDEN_DESIGN_SKILL_LIVE`, `aidenDesignSkill`, and the `GENERATIVE_UI_HOST_LIBS` import; `designCanvasSkills({ designMode })`.
  - `main/services/design-canvas/canvas-tools.ts`: deletes v1 `DESIGN_MODE_PROMPT_SECTION`, `flagOnSection`, `DESIGN_MD_BULLET_PREFIX`, and `"v1"` from `DesignPromptMode` (`"live" | "limited"`, default `"limited"`), keeping the rebuilt live and limited sections byte-identical to `d68d9c161`.
  - `main/services/design-canvas/design-md/turn.ts`: simplifies `withDesignModeSection(messages, text, now)` to `latest === text` so stored pre-launch v1 sections upgrade once and subsequent matching turns keep the prompt cache byte-identical.
  - `main/services/design-canvas/written-pages.ts`, `entry.ts`, `mock-home.ts`, `inspect-note.ts`, `main/services/llm-client.ts`: removes HTML page auto-placement (`placeWrittenPageFrames`, `createDesignPageScanner`, `scanDesignPages`, `changedDesignPages`, `readDesignWidthHint`, `inferDesignWidth`, `isShowablePage`, `placeWrittenPage`, `commandPages`, `DESIGN_PAGE_COMMAND_TOOLS`, `paths`/`workspaceRoot`/`limit`/`onRemoved` on `placeWrittenPagesOnCanvas`, rule 2 in `entryPlacement`, `WrittenPageInspector.removed` / `WrittenPageReport.removed`); keeps `writtenPagePath`, `isDesignHtmlPath` (renamed from `isAutoPlacedPagePath`), `routeWrittenFile({ inspectPage?, placeRoute? })`, `writtenPageInspector`, and route auto-placement.
  - `renderer/shared/design-canvas/schema.ts`, `main/services/design-canvas/store.ts`, `main/handlers/design-canvas.ts`, `renderer/lib/ipc.ts`, `renderer/design/use-design-canvas.ts`: deletes dead `removedPagePaths`, `shownPagePaths`, `withRemovedPagePaths`, and the `undone` HTML-path save option while keeping `parseDesignCanvas` tolerant of stored v3 files that still contain `removedPagePaths` (dropping the field on next save, no schema version bump).
- **Onboarding (renderer):**
  - `renderer/components/onboarding-art/create-art.tsx` & `create-art.css`: redraws `DesignModeArt` with live route frames and an unobstructed inspector popover.
  - `renderer/components/onboarding-feature-gallery.tsx`, `renderer/lib/onboarding-provider.ts`, `renderer/components/onboarding-flow.tsx`: updates the Design Mode tile description and threads `capabilities.designLive` into `visibleOnboardingFeatures` for the non-live fallback copy.
- **E2E, acceptance, CI map, and docs:** updates the 12 live E2E specs, `design-canvas.spec.ts`, `design-mode.spec.ts`, `guided-setup.spec.ts`, `fixtures.ts` (`AIDEN_E2E_DESIGN_LIVE_OFF_ALL`), `design-live-helpers.ts`, `scripts/design-md-packaged-acceptance.mjs`, `scripts/ci-e2e-spec-map.json`, production code comments, and all user-facing docs.

**Tech Stack:** Electron 43.8.4, React 19.2.7, TypeScript, `tsx --test`, `@testing-library/react`, happy-dom, Playwright Electron in a Cua Space (`npm run test:e2e:space`) and macOS host for darwin paths and packaged acceptance.

**Spec:** [`docs/superpowers/specs/2026-11-23-design-mode-live-app-design.md`](../specs/2026-11-23-design-mode-live-app-design.md). This plan uses:
- §5.4 (removing the v1 mockup path while keeping `file` frames);
- §6.10 (all v2 analytics events already landed in earlier phases; no new event in Phase 7);
- §6.11 (onboarding Design Mode tile and `DesignModeArt` redraw, final pass over `docs/design-mode.md`, `docs/keyboard.md`, `README.md`, `PRODUCT.md`, `docs/plans/README.md`);
- §7 (testing and E2E);
- §8's Phase 7 row;
- S6 (flag on by default, onboarding changes once at launch) and S114 (v1 HTML method deleted in Phase 7).

**Earlier plans:** [1a](2026-11-23-design-mode-v2-p1a-workspace-canvas.md) through [5c](2026-11-29-design-mode-v2-p5c-directions-adopt.md). Precedent for v1 launch: commit `56c067cb7` ("Design mode: launch, on by default").

**Stacking:**
- The branch is `t3/design-mode-v2-p7`, created from `origin/t3/design-mode-v2-p5c` (`d68d9c161`).
- Phase 5c is still taking local-only review fixes during the hold (`t3/design-mode-v2-p5c` is at `af569de11`, S370–S374, with S375–S379 still reserved for 5c). Merge the local `t3/design-mode-v2-p5c` into `t3/design-mode-v2-p7` before Task 0.2 (never rebase), and merge local `t3/design-mode-v2-p5c` / `origin/t3/design-mode-v2-p5c` whenever it moves; resolve conflicts in `package.json`, `scripts/ci-test-registry.json`, `scripts/ci-e2e-spec-map.json`, and `docs/plans/README.md` by union.
- **Operational constraint during the release hold:** do not `git push`, open PRs, or trigger/rerun hosted CI while the shared CI runners are running a release; commit locally only until cleared to publish.
- **Post-hold merge gate:** Cua Spaces run Linux and the local macOS host run covers only the 9 `macos` specs plus 3 darwin shortcut/settings specs (the other ~90 specs do not run on macOS locally with the default-on Blink switch and `webRequest` hooks). **The PR must not be merged until hosted macOS E2E is green on its exact head commit after the release hold lifts; local evidence does not replace that gate.**

---

## Scope

**In (Phase 7):**
- Flip `designLiveEnabled()` to on by default with kill switch `AIDEN_DESIGN_LIVE=0` (`0`, `false`, `off`, `no`), retiring `AIDEN_EXPERIMENTAL_DESIGN_LIVE` as a no-op (S380).
- Delete the v1 HTML mockup skill (`HTML_METHOD`, `AIDEN_DESIGN_SKILL_LIVE`, `aidenDesignSkill`), v1 prompt bullets (`DESIGN_MODE_PROMPT_SECTION`, `"v1"` mode), and simplify `withDesignModeSection` while preserving byte equality of the rebuilt live and limited sections (S381).
- Delete v1 HTML page auto-placement (`placeWrittenPageFrames`, `createDesignPageScanner`, `scanDesignPages`, `changedDesignPages`, `readDesignWidthHint`, `inferDesignWidth`, `isShowablePage`, `placeWrittenPage`, `commandPages`, `DESIGN_PAGE_COMMAND_TOOLS`), `WrittenPageInspector.removed` / `WrittenPageReport.removed`, and write-only `removedPagePaths` / `shownPagePaths` / `withRemovedPagePaths` / `undone` HTML-path save option (with tolerant v3 parsing), while keeping manually placed `file` frames and their edit-time `writtenPageInspector` checks (S382).
- Redraw the onboarding feature-tour Design Mode tile and `DesignModeArt` for live route frames + unobstructed inspector popover, with `designLive` / platform-aware description fallback (S383).
- Remove experimental annotations from `docs/analytics.md` (no new analytics event; S384).
- Update E2E specs, `fixtures.ts`, `design-live-helpers.ts`, `scripts/design-md-packaged-acceptance.mjs`, and `scripts/ci-e2e-spec-map.json` (including `full` triggers for launch-wide gates) for default-on live apps and `AIDEN_DESIGN_LIVE=0` kill-switch verification (S385).
- Full Electron E2E regression in a Cua Space under default env, kill-switch design pass, darwin host specs, packaged acceptance (`test:design-md:packaged` and `test:e2e:diagnostics:packaged`), and N ≥ 5 startup-timing measurement (S385, S387).
- Final user-facing docs pass (`docs/design-mode.md`, `README.md`, `PRODUCT.md`, `docs/keyboard.md`, `docs/linux.md`, `docs/README.md`, `docs/plans/README.md` including line 70's spec row), stale production comment sweep, spec Phase 7 amendments, and `.memory/design-mode.md` (S386).

**Not in Phase 7:**
- **Removing the `designLive` capability/plumbing across all 40+ files.** Keeping `AIDEN_DESIGN_LIVE=0` preserves emergency rollback for process-wide startup effects (Blink switch, default-session subscribers, fail-closed frameless cancel), graceful degradation for stored `app`/`styles` frames, and bounded PR size (M per §8) (S380).
- **Schema v4 bump.** Deleting `removedPagePaths` needs no schema version bump because `parseDesignCanvas` already ignores unknown top-level keys (S382).
- **Removing static `file` frames, `aiden-design:`, `DesignFileWatcher`, `Tweaks`, or `canvas_inspect`.** Explicitly kept by §5.4.
- **Changes to onboarding steps 1–2 (`profile`, `provider`).** Design mode v2 adds no first-run setup and makes zero network calls during onboarding (S383).
- **New analytics events.** All eight v2 events shipped in their respective phases per §6.10 (S384).
- **Phase 6 (Component cards `*.canvas.tsx`).** Independent spike and spec, last in §8.
- **Remote protocol, iOS, Android, or `aiden serve` CLI changes.** Design mode remains desktop-only and out of the Remote projection (S387).
- **Fixing 5c's non-blocking toast-stacking follow-up** (4b save toast stacking on Adopt/Trash/⌘D toasts). Separate follow-up outside launch scope.

---

## Kill-switch behavior (`AIDEN_DESIGN_LIVE=0`)

After Phase 7:
- **Default (unset):** `designModeEnabled() === true`, `designLiveEnabled() === true`. Full v2 design mode is active on macOS and Linux; `DESIGN.md`, Inspect on `file` frames, and board tools are active on every platform while dev servers / `design_app` / `design_inspect` / page-file actions stay gated by `hostPlatformCapabilities().backgroundJobs` (`darwin || linux`) and `DesignAppServers.available()`.
- **`AIDEN_DESIGN_LIVE=0` (or `false`, `off`, `no`):**
  - `designModeEnabled() === true`, `designLiveEnabled() === false`.
  - No `BlockingFocusWithoutUserActivation` Blink switch, no default-session `webRequest` / permission subscribers for app frames (S76 startup service-worker clear still runs), no `DesignAppServers` / `DesignMdWatcher` / `DesignAppSaveWatcher` activity, no `design_app` / `design_system` / `design_inspect` tools, no status chip, no Inspect / board-tools / live shortcuts (`designLive` capability unavailable), stored `app` frames render `"Live apps are off"` over their last snapshot, stored `styles` frames are hidden and preserved on save, and live `designCanvas:*` / `designApp:*` IPCs answer `unavailable`.
  - **Unlike pre-launch flag-off:** v1's `design/*.html` mockup skill, prompt, and auto-placement are **gone**. Turns receive `LIMITED_DESIGN_MODE_PROMPT_SECTION` and the single `AIDEN_DESIGN_SKILL` (which directs Aiden to use notes, shapes, flows, images, and existing `file` frames when `design_app` is absent). The onboarding Design Mode tile shows the non-live description.
- **`AIDEN_DESIGN_MODE=0`:** both `designModeEnabled()` and `designLiveEnabled()` are `false`, hiding design mode and its onboarding tile entirely.
- **`AIDEN_EXPERIMENTAL_DESIGN_LIVE=0|1`:** ignored (retired no-op).

---

## What exists today (checked against `d68d9c161`)

Task 0 rechecks each row with `rg -n`; named symbols win over line numbers.

| Area | Fact | Evidence |
|---|---|---|
| Feature flags | `DESIGN_MODE_KILL_SWITCH = "AIDEN_DESIGN_MODE"` (on unless `flagOff`). `DESIGN_LIVE_FEATURE_FLAG = "AIDEN_EXPERIMENTAL_DESIGN_LIVE"` (off unless `designFlagOn`). `studioCapabilities()` exports `{ createImages, designMode, designLive }` | `main/services/studio/feature-flags.ts:2-57` |
| Flag tests | `feature-flags.test.ts` tests `OLD_DESIGN_MODE_FLAG` as a retired no-op and `DESIGN_LIVE_FEATURE_FLAG` as opt-in | `main/services/studio/feature-flags.test.ts:14-120` |
| Renderer capabilities | `AppCapabilities.designLive` JSDoc cites `AIDEN_EXPERIMENTAL_DESIGN_LIVE` | `renderer/lib/app-capabilities.tsx:34-37` |
| Host platform | `hostPlatformCapabilities()` has `backgroundJobs: darwin \|\| platform === "linux"`; `DesignAppServers.available()` checks `platform !== "win32" && enabled()` | `main/services/host-platform-capabilities.ts:55-81`; `main/services/design-canvas/app-server/app-server-main.ts:1080-1082` |
| Startup wiring & milestones | `main/bootstrap.ts:24` initializes the diagnostic journal (`aiden.log` in production, `aiden-dev.log` in development) and writes `session-started` *before* `main/index.ts` loads; `main/index.ts` reads `designLiveEnabled()` for `applyDesignLiveSwitches` (`:285`), `setUnavailableCommandCapabilities`, `installMainWindowConsole`, `installMainWindowNavigation`, `installAppBridge`, `installAppNetwork` (`:2484`), and writes `electron-ready` (`:2509`), `renderer-ready` (`:1915`), and `startup-reconciled` (`:3071`) | `main/bootstrap.ts:19-35`; `main/index.ts:285-292,1915,1985-2009,2484-2509,3071` |
| Design skill | `skill.ts` defines `HTML_METHOD` (`COMMENTS_ARRIVE`, `GENERATIVE_UI_HOST_LIBS`), `AIDEN_DESIGN_SKILL` (v1), `AIDEN_DESIGN_SKILL_LIVE` (v2), `aidenDesignSkill(live)`, `designCanvasSkills({ designMode, designLive })`. Only caller: `skill-registry-main.ts:22` | `main/services/design-canvas/skill.ts:1-165`; `main/services/skill-registry-main.ts:11-23` |
| Design prompt | `canvas-tools.ts` defines v1 `DESIGN_MODE_PROMPT_SECTION`, `flagOnSection`, `DESIGN_MD_BULLET_PREFIX`, `LIVE_DESIGN_MODE_PROMPT_SECTION`, `LIMITED_DESIGN_MODE_PROMPT_SECTION`, `DesignPromptMode = "v1" \| "live" \| "limited"`, `designModePromptSection(designMd, mode = "v1")` | `main/services/design-canvas/canvas-tools.ts:261-346` |
| Section patching | `withDesignModeSection(messages, text, now, { live })` keeps an arbitrary older non-flag-on section when `live: false`, checking `DESIGN_MD_BULLET_PREFIX` / `LIVE_APP_PROMPT_MARKER` / `LIMITED_APP_PROMPT_MARKER` | `main/services/design-canvas/design-md/turn.ts:192-215` |
| Written pages, entry & inspect note | `written-pages.ts` exports v1 HTML auto-placement (`placeWrittenPageFrames`, `createDesignPageScanner`, `scanDesignPages`, `changedDesignPages`, `inferDesignWidth`, `readDesignWidthHint`, `isShowablePage`, `DESIGN_WIDTH_HINT_BYTES`, `DESIGN_PAGE_SCAN_LIMITS`, `DESIGN_PAGE_CLOCK_SLACK_MS`) alongside route placement (`createWrittenRouteTurn`, `placeWrittenAppRoutes`, `placeWrittenPagesOnCanvas`). `workspaceRoot` and `limit` inside `placeWrittenPagesOnCanvas` feed only HTML resolution; `onRemoved` feeds only `WrittenPageInspector.removed` (`inspect-note.ts:38,43-52,96,137-141`). `entry.ts:62` returns HTML `paths` when `!live`. `mock-home.ts:54` passes `paths: []` | `main/services/design-canvas/written-pages.ts:60-360,568-951`; `main/services/design-canvas/entry.ts:55-95`; `main/services/design-canvas/mock-home.ts:51-64`; `main/services/design-canvas/inspect-note.ts:30-141` |
| `removedPagePaths` | `schema.ts:284,288,313,533-535,550,558-581,607` parses/maintains `removedPagePaths` and references it in comments; `store.ts:191,236,537,547` runs `withRemovedPagePaths` and forwards `undone` through both `DesignCanvasStore.save` and `DesignChatCanvasStore.save`; `handlers/design-canvas.ts:461-477` parses `saveOptions.undone`; `renderer/lib/ipc.ts:2931,2939` types `undone?`; `use-design-canvas.ts:38,460,1159` tracks `shownPagePaths` and sends `undone`. Only readers are `written-pages.ts:325,700` | `renderer/shared/design-canvas/schema.ts`; `main/services/design-canvas/store.ts`; `main/handlers/design-canvas.ts`; `renderer/lib/ipc.ts`; `renderer/design/use-design-canvas.ts` |
| Turn wiring | `llm-client.ts` wires `designPromptMode` (`"v1"` when `!designLive`), `placeWrittenPage` + `pageScanner` + `commandPages` + `DESIGN_PAGE_COMMAND_TOOLS` when `!designLive`, and `inspectWrittenPage` only when `designLive` | `main/services/llm-client.ts:668,3110-3116,3346,3360-3512,3571-3574,6487,6548-6556,7033-7039` |
| ACP tests | `acp/runtime.test.ts:570-585` writes `design/home.html` and `design/about.html` and calls `pagesWrittenInChat([{ timeline }])`; `acp/generation-host.test.ts:256` calls `writtenPagePath` | `main/services/acp/runtime.test.ts:570-585`; `main/services/acp/generation-host.test.ts:252-258` |
| Prefix stability test | `prompt-prefix-stability.test.ts:1425-1444` mutates `process.env[DESIGN_LIVE_FEATURE_FLAG] = "1"` and calls `designModePromptSection(designLiveEnabled(), ...)` | `main/services/prompt-prefix-stability.test.ts:54,1412-1474` |
| Onboarding tile & art | `onboarding-feature-gallery.tsx:127-134` describes v1 pages & comments; `DesignModeArt` in `create-art.tsx:607-641` + `create-art.css:267-342` draws `hero.html` with a comment pin and tray (`mint` tint in `feature-art.tsx:71`). `onboarding-provider.ts:69-74` checks `designMode` only; `onboarding-flow.tsx:126-135` passes `designMode`. `onboarding-bots-step.test.tsx:44-106` mounts `<OnboardingFlow />` with mocked IPC and `AppCapabilitiesProvider` | `renderer/components/onboarding-feature-gallery.tsx:127-134`; `renderer/components/onboarding-art/create-art.tsx:605-641`; `renderer/components/onboarding-art/create-art.css:267-342`; `renderer/lib/onboarding-provider.ts:65-96`; `renderer/components/onboarding-bots-step.test.tsx:44-106` |
| Analytics | All 8 v2 events exist in `analytics-events.ts` and `analytics-feature-reports.test.ts`. `docs/analytics.md:57-61` still mark 5 of them `Experimental (AIDEN_EXPERIMENTAL_DESIGN_LIVE).` | `main/services/analytics/analytics-events.ts:90-127`; `docs/analytics.md:50-61` |
| E2E, CI map & packaged scripts | `fixtures.ts:1207` handles `AIDEN_E2E_DESIGN_LIVE_ALL` (dropping any raw `AIDEN_DESIGN_LIVE` from host env via `isolatedAppEnvironment()`); `design-live-helpers.ts:26` exports `LIVE_ON`; 12 live specs pass `LIVE_ON` or `AIDEN_EXPERIMENTAL_DESIGN_LIVE: "1"`; 9 per-feature flag-off tests pass `{}` or `AIDEN_EXPERIMENTAL_DESIGN_LIVE: "0"` (including `design-mock-app.spec.ts:379` Test F, plus `design-live-styles.spec.ts:820` re-enabling); `design-canvas.spec.ts:1527` tests v1 HTML auto-placement; `scripts/design-md-packaged-acceptance.mjs:87` sets `AIDEN_EXPERIMENTAL_DESIGN_LIVE: "1"`; both packaged acceptance scripts accept an `.app` path arg (from `npm run package` → `release/development/mac-arm64/Aiden Agent.app`); `playwright.config.ts:14-16` already ignores `**/*.live.spec.ts`; `ci-e2e-spec-map.json` has `macos` list (`:3-13`) and `full` list (`:14-38`) | `tests/e2e/fixtures.ts:76-88,1186-1209,1260`; `tests/e2e/design-live-helpers.ts:26`; `tests/e2e/design-*.spec.ts`; `scripts/design-md-packaged-acceptance.mjs:62,70-94`; `scripts/run-packaged-diagnostics-acceptance.mjs:99`; `playwright.config.ts:14-16`; `scripts/ci-e2e-spec-map.json:1-38` |
| Docs | `docs/design-mode.md`, `PRODUCT.md:71`, `README.md:55`, `docs/keyboard.md:89-129`, `docs/linux.md:80-84`, `docs/README.md:20-21`, `docs/plans/README.md:70` describe v1 HTML auto-placement as default and v2 as experimental behind `AIDEN_EXPERIMENTAL_DESIGN_LIVE` | Verified in all 7 files |

---

## Decisions (S380–S387)

Numbers S370–S379 are left free for Phase 5c fixes (S370 is already taken there). Phase 7 decisions start at **S380**.

| # | Decision | Spec ref |
|---|---|---|
| **S380** | **Launch flag becomes kill switch `AIDEN_DESIGN_LIVE=0`; `AIDEN_EXPERIMENTAL_DESIGN_LIVE` is retired.** `main/services/studio/feature-flags.ts` replaces `DESIGN_LIVE_FEATURE_FLAG` and `designFlagOn` with `DESIGN_LIVE_KILL_SWITCH = "AIDEN_DESIGN_LIVE"`. `designLiveEnabled(env = process.env)` returns `designModeEnabled(env) && !flagOff(env, DESIGN_LIVE_KILL_SWITCH)` (mirroring `AIDEN_DESIGN_MODE=0`). `AIDEN_EXPERIMENTAL_DESIGN_LIVE` is ignored (`0` and `1` both have no effect). Keeping `designLive` behind an emergency kill switch preserves rollback for process-wide startup effects (Blink switch, default-session subscribers, fail-closed frameless cancel), graceful degradation (`"Live apps are off"`, stored `app`/`styles` frames intact, `unavailable` IPCs), and Phase 7's size-M scope. | §8, S6 |
| **S381** | **Remove v1 HTML mockup skill and prompt paths in both flag states; preserve byte equality of rebuilt live/limited sections.** Delete `HTML_METHOD`, `COMMENTS_ARRIVE`, the unused `GENERATIVE_UI_HOST_LIBS` import, `AIDEN_DESIGN_SKILL_LIVE`, and `aidenDesignSkill` from `skill.ts`, promoting the v2 text to `AIDEN_DESIGN_SKILL` (`designCanvasSkills({ designMode })`). Delete v1 `DESIGN_MODE_PROMPT_SECTION`, `flagOnSection`, `DESIGN_MD_BULLET_PREFIX`, and `"v1"` from `DesignPromptMode` (`"live" \| "limited"`, default `"limited"`), capturing `d68d9c161`'s four strings before editing (Task 0.4) and verifying byte-for-byte equality after rebuilding (Task 2.6). Simplify `withDesignModeSection(messages, text, now)` to compare `latest === text` so pre-launch chats with stored v1 sections upgrade once while unchanged turns keep the prompt cache byte-identical. Under `AIDEN_DESIGN_LIVE=0` or without `design_app`, turns get `LIMITED_DESIGN_MODE_PROMPT_SECTION`. | §5.4, S114 |
| **S382** | **Remove v1 HTML page auto-placement, `WrittenPageInspector.removed`, and write-only `removedPagePaths`; keep static `file` frames and their edit checks.** Delete `placeWrittenPageFrames`, `createDesignPageScanner`, `scanDesignPages`, `changedDesignPages`, `readDesignWidthHint`, `inferDesignWidth`, `isShowablePage`, `DESIGN_WIDTH_HINT_BYTES`, `DESIGN_PAGE_SCAN_LIMITS`, `DESIGN_PAGE_CLOCK_SLACK_MS`, `DesignPageStamps`, `paths`/`workspaceRoot`/`limit`/`onRemoved`/`removed`/`reportRemoved` on `placeWrittenPagesOnCanvas` (updating all remaining callers: `entry.ts`, `mock-home.ts`, `llm-client.ts`), rule 2 in `entryPlacement`, `placeWrittenPage`, `pageScanner`, `commandPages`, `DESIGN_PAGE_COMMAND_TOOLS`, and `WrittenPageInspector.removed` / `WrittenPageReport.removed` (`inspect-note.ts`). Rename `isAutoPlacedPagePath` → `isDesignHtmlPath` (kept alongside `writtenPagePath` so `routeWrittenFile({ inspectPage, placeRoute })` still inspects manually placed `file` frames on edit in both flag states and never mistakes `design/*.html` for an app route). Simplify `pagesWrittenInChat(messages, isRouteFile)` to routes only; `createDesignEntry` without `live` claims and focuses the chat's page without placing files. Under the pre-1.0 rule (delete old shapes), delete `removedPagePaths`, `shownPagePaths`, `withRemovedPagePaths`, and the `undone` HTML-path save option across `schema.ts`, `store.ts` (both store and chat-store `save`), `handlers/design-canvas.ts`, `renderer/lib/ipc.ts`, and `use-design-canvas.ts` (cleaning leftover comments in `schema.ts:285–289,606–609`); `parseDesignCanvas` already ignores unknown top-level keys, so stored v3 canvas files with `removedPagePaths` load cleanly and drop the field on next save (no schema version bump). Port `store.test.ts:236–253` to `removedAppRoutes` so the post-merge `tooLarge` guard stays covered. | §5.4, S114 |
| **S383** | **Redraw the onboarding Design Mode tile and `DesignModeArt` for live route frames and an unobstructed inspector popover.** `DesignModeArt` keeps the `mint` Bot avatar tint and `ArtProps` signature, and draws a dot-grid canvas with a toolbar (`ScanSearch` Inspect selected), live status chip (`Vite · :5173` with `--status-green` dot), two live route frames (`/pricing` with a soft-fill inspected element — zero coloured borders or outlines — and `/pricing-v2` shortened cleanly above the popover with a distinct two-column skeleton layout), and a raised floating inspector popover positioned strictly right of `/pricing` and below `/pricing-v2` so neither frame's body is obscured, carrying only the meaningful labels (`PlanCard`, a borderless colour swatch + skeleton `Bar`s for token values, and `Ask Aiden` `ArtButton`). Zero `<img>`, zero `<button>`, zero brain icons, zero coloured outlines, `oa-anim-*` classes only (`oa-anim-pop`, `oa-anim-press`) so Reduce Motion holds a complete still pose. Update the tile description concisely (validated by `guided-setup.spec.ts`'s narrow-width bounds check); pass `designLive` through `visibleOnboardingFeatures` (verified by a mounted `<OnboardingFlow />` test in `onboarding-bots-step.test.tsx`) so `AIDEN_DESIGN_LIVE=0` or `platform === "other"` shows a non-live description while `designMode === false` hides the tile. Accepted edge cases: (a) on `platform === "other"`, `designLive` remains true (so `DESIGN.md` and Inspect on static files still work) even though the fallback copy omits them because live dev servers don't run there; (b) under `AIDEN_DESIGN_LIVE=0`, `DesignModeArt` still renders the live-canvas illustration (only the tile copy adapts) to avoid widening `ArtProps` across all 40 tiles. Onboarding steps 1–2 need no changes (no first-run setup, no network calls). | §6.11, AGENTS.md |
| **S384** | **No new analytics event in Phase 7; remove experimental tags from `docs/analytics.md`.** All eight v2 events (`design_md_linted`, `design_md_drafted`, `design_app_started`, `design_app_frame_added`, `design_app_scaffolded`, `design_point_used`, `design_drift_checked`, `design_direction_adopted`) already live in `analytics-events.ts` with tests. Strip `Experimental (AIDEN_EXPERIMENTAL_DESIGN_LIVE).` from lines 57–61 of `docs/analytics.md`. | §6.10 |
| **S385** | **Default-on E2E, full regression, packaged acceptance, and `LIVE_OFF` kill-switch coverage.** Replace `AIDEN_E2E_DESIGN_LIVE_ALL` in `tests/e2e/fixtures.ts:1207` with its inverse `AIDEN_E2E_DESIGN_LIVE_OFF_ALL` (placed before `...extraAppEnvironment` so per-test env still wins), replace `LIVE_ON` with `LIVE_OFF = { AIDEN_DESIGN_LIVE: "0" }` in `tests/e2e/design-live-helpers.ts`, remove `AIDEN_EXPERIMENTAL_DESIGN_LIVE: "1"` from all 12 live E2E specs and `scripts/design-md-packaged-acceptance.mjs`, switch all 9 per-feature kill-switch E2E checks to `LIVE_OFF` (including `design-mock-app.spec.ts` Test F, updated to assert no `design/` auto-placement under `LIVE_OFF`, plus `design-live-styles.spec.ts:820` returning to default `{}`), delete the retired v1 auto-placement test in `design-canvas.spec.ts:1527–1598`, add a positive control in `design-mode.spec.ts` asserting Inspect and the status chip are absent under `AIDEN_E2E_DESIGN_LIVE_OFF_ALL=1`, and extend `guided-setup.spec.ts` to verify keyboard focus, narrow-width bounds fit under Reduce Motion, and zero `<img>` on the Design Mode tile (PR before/after screenshots are captured one-off, not committed into the spec). Add `renderer/lib/onboarding-provider` to `guided-setup.spec.ts` and add `main/services/studio/feature-flags.ts`, `main/services/design-canvas/app-frames/app-network-main.ts`, and `main/services/design-canvas/app-frames/app-frame-switches.ts` to `full` in `scripts/ci-e2e-spec-map.json`. Because hosted CI is on release hold, run the full Electron E2E suite in a Cua Space (sharded via `--shard=<i>/<n>`) under default env, a kill-switch (`AIDEN_E2E_DESIGN_LIVE_OFF_ALL=1`) design pass that builds inside the guest, the full `macos` spec list plus darwin shortcut/This Mac checks on the host, and packaged acceptance (`test:design-md:packaged` + `test:e2e:diagnostics:packaged`) against `npm run package` (recording deferral in `As built` if host prerequisites block either packaged step). The PR must not merge until hosted macOS E2E is green on its exact head after the release hold lifts. | §7 |
| **S386** | **Final user-facing docs and production comment sweep aligned with host capabilities.** Rewrite `docs/design-mode.md` lead and headings (`## DESIGN.md`, `## Live apps`, `#designmd` / `#live-apps` anchors), remove experimental/phase-history framing, state plainly that `AIDEN_EXPERIMENTAL_DESIGN_LIVE` no longer does anything, and keep `.aiden/canvas.json`, localhost-only rules and known limits clear; update `README.md`, `PRODUCT.md`, `docs/keyboard.md`, `docs/linux.md` (remove "experimental", add Adopt to `gio`), `docs/README.md`, `docs/plans/README.md` (both the Phase 7 row and line 70's spec row), the spec header + Phase 7 amendments (S380–S387), `.memory/design-mode.md`, and stale production code comments describing the live flag as default-off. Platform claims match `hostPlatformCapabilities().backgroundJobs` (`darwin \|\| linux`) and `studioCapabilities()`. | §6.11, AGENTS.md |
| **S387** | **Desktop-only boundary, no new network calls, startup timing evidence, no new test files.** Zero edits to `protocol/`, `main/services/aiden-remote*`, `visible-chat-projection.ts`, `ios/`, `android/`, or `packages/cli/src`. All new coverage extends existing test files already registered in `package.json` and `scripts/ci-test-registry.json`. Launch-time network inactivity holds by construction (dev servers never start without consent and `DesignMdWatcher` opens nothing until asked). Record an isolated, interleaved N ≥ 5 startup-timing comparison (default vs `AIDEN_DESIGN_LIVE=0`, after discarding the first warm-up launch) measuring `session-started` → `electron-ready`, `session-started` → `renderer-ready` (tolerance median ≤ +50 ms or ≤ +10%; investigate and block ship on a reproducible regression), and `session-started` → `startup-reconciled`, plus a full process-tree walk (`ps -A -o pid=,ppid=,comm=`) confirming zero `vite`/`node` descendants, in `As built`. | §3, §4, S5 |

---

## Tasks

### Task 0: Recheck anchors and baseline

- [ ] **0.1** Confirm the branch is `t3/design-mode-v2-p7` (`git status`, `git log --oneline -n 3`) and merge the local `t3/design-mode-v2-p5c` (currently `af569de11`, 5c review fixes S370–S374, local-only during the hold) into `t3/design-mode-v2-p7` before Task 0.2 (never rebase), then merge local `t3/design-mode-v2-p5c` or `origin/t3/design-mode-v2-p5c` whenever it moves.
- [ ] **0.2** Recheck the symbols in "What exists today" with `rg -n` to confirm no drift from the merged base.
- [ ] **0.3** Run the fast unit baseline on the host:
  `npx tsx --test main/services/studio/feature-flags.test.ts main/services/design-canvas/skill.test.ts main/services/design-canvas/written-pages.test.ts main/services/design-canvas/design-md/turn.test.ts renderer/components/onboarding-feature-gallery.test.tsx`
- [ ] **0.4** Capture the four baseline prompt strings from `canvas-tools.ts` *before* Task 2 edits it, writing them to a temporary file in the session scratchpad directory (e.g. `<scratch>/p7-prompt-baseline.json`, never `/tmp` or inside the repo) via `npx tsx -e`:
  ```ts
  // Capture LIVE_DESIGN_MODE_PROMPT_SECTION, LIMITED_DESIGN_MODE_PROMPT_SECTION,
  // designModePromptSection(true, "live"), designModePromptSection(true, "limited")
  ```
  (If re-verifying after Task 2 has already run, extract the same four strings from a detached temporary `git worktree` at `d68d9c161`.) Delete the scratchpad file after Task 2.6 passes (never commit it).

---

### Task 1: Flip `designLive` on by default with kill switch `AIDEN_DESIGN_LIVE=0` (S380)

**Files:**
- Modify: `main/services/studio/feature-flags.ts`
- Modify: `main/services/studio/feature-flags.test.ts`
- Modify: `renderer/lib/app-capabilities.tsx`
- Modify: `main/services/prompt-prefix-stability.test.ts`

- [ ] **1.1 (Red)** Update `main/services/studio/feature-flags.test.ts`:
  - Replace the `DESIGN_LIVE_FEATURE_FLAG` / `designFlagOn` imports with `DESIGN_LIVE_KILL_SWITCH` and a local `const OLD_DESIGN_LIVE_FLAG = "AIDEN_EXPERIMENTAL_DESIGN_LIVE";`.
  - Rewrite the live-apps tests (lines 93–120) to assert:
    - `DESIGN_LIVE_KILL_SWITCH === "AIDEN_DESIGN_LIVE"`;
    - `designLiveEnabled({}) === true`;
    - `designLiveEnabled({ [DESIGN_LIVE_KILL_SWITCH]: value }) === false` for `["0", " false ", "OFF", "no"]`;
    - `designLiveEnabled({ [DESIGN_LIVE_KILL_SWITCH]: value }) === true` for `["1", "", "true", "yes", "maybe"]`;
    - `designLiveEnabled({ [OLD_DESIGN_LIVE_FLAG]: "0" }) === true` and `designLiveEnabled({ [DESIGN_LIVE_KILL_SWITCH]: "0", [OLD_DESIGN_LIVE_FLAG]: "1" }) === false` (retired flag has no effect);
    - `designLiveEnabled({ ...DESIGN_OFF }) === false`, `designLiveEnabled({ ...DESIGN_OFF, [DESIGN_LIVE_KILL_SWITCH]: "1" }) === false`, and `designLiveEnabled({ ...DESIGN_OFF, [OLD_DESIGN_LIVE_FLAG]: "1" }) === false`;
    - `studioCapabilities({})` reports `{ createImages: false, designMode: true, designLive: true }`;
    - `studioCapabilities({ [DESIGN_LIVE_KILL_SWITCH]: "0" })` reports `{ createImages: false, designMode: true, designLive: false }`;
    - `studioCapabilities({ ...DESIGN_OFF })` reports `{ createImages: false, designMode: false, designLive: false }`.
  - Run `npx tsx --test main/services/studio/feature-flags.test.ts` and confirm it fails against the old code.
- [ ] **1.2 (Green)** Update `main/services/studio/feature-flags.ts`:
  - Replace `DESIGN_LIVE_FEATURE_FLAG` and `designFlagOn` with:
    ```ts
    /** Live apps, DESIGN.md and v2 canvas tools are on by default with design mode; `AIDEN_DESIGN_LIVE=0` turns them off. */
    export const DESIGN_LIVE_KILL_SWITCH = "AIDEN_DESIGN_LIVE";

    /** Read on every check, so a changed environment takes effect at the next turn. */
    export function designLiveEnabled(environment: Environment = process.env): boolean {
      return designModeEnabled(environment) && !flagOff(environment, DESIGN_LIVE_KILL_SWITCH);
    }
    ```
  - Update the JSDoc on `studioCapabilities`'s `designLive` field to name `AIDEN_DESIGN_LIVE=0`.
- [ ] **1.3** Update `renderer/lib/app-capabilities.tsx:36` comment to `/** Design mode v2's DESIGN.md and live apps (on with design mode unless \`AIDEN_DESIGN_LIVE=0\`). */`.
- [ ] **1.4** Update `main/services/prompt-prefix-stability.test.ts` (lines 54, 1412–1444):
  - Replace `DESIGN_LIVE_FEATURE_FLAG` import with `DESIGN_LIVE_KILL_SWITCH`.
  - Delete `process.env[DESIGN_LIVE_KILL_SWITCH]` during the test (restoring in `t.after`) so it verifies default-on behavior (`assert.equal(designLiveEnabled(), true)` with no flag set).
- [ ] **1.5 (Verify)** Run:
  `npx tsx --test main/services/studio/feature-flags.test.ts main/services/prompt-prefix-stability.test.ts`
  and verify `rg -n 'DESIGN_LIVE_FEATURE_FLAG|designFlagOn' main/ renderer/` returns zero matches.

---

### Task 2: Remove the v1 HTML mockup skill and prompt paths (S381)

**Files:**
- Modify: `main/services/design-canvas/skill.ts`
- Modify: `main/services/design-canvas/skill.test.ts`
- Modify: `main/services/design-canvas/canvas-tools.ts`
- Modify: `main/services/design-canvas/canvas-tools.test.ts`
- Modify: `main/services/design-canvas/design-md/turn.ts`
- Modify: `main/services/design-canvas/design-md/turn.test.ts`
- Modify: `main/services/skill-registry-main.ts`
- Modify: `main/services/llm-client.ts`
- Modify: `main/services/prompt-prefix-stability.test.ts`

- [ ] **2.1 (Red)** Update tests first so they assert the post-v1 contracts and fail on old code:
  - `main/services/design-canvas/skill.test.ts`:
    - Remove `DESIGN_MODE_PROMPT_SECTION` and `aidenDesignSkill` imports; import `AIDEN_DESIGN_SKILL`, `AIDEN_DESIGN_SKILL_ID`, `designCanvasSkills`, `LIVE_DESIGN_MODE_PROMPT_SECTION`, `LIMITED_DESIGN_MODE_PROMPT_SECTION`, `LIVE_APP_PROMPT_MARKER`, `LIMITED_APP_PROMPT_MARKER`, `LIVE_DESIGN_MD_PROMPT_BULLET`, `designModePromptSection`.
    - Assert `AIDEN_DESIGN_SKILL.instructions` never mentions `design/tokens.css`, `design/assets/`, `/__aiden/lib/`, or `application/aiden-tweaks`, and teaches live routes, `design_app`, `design_system`, `design_inspect`, `kind: "styles"`, `directions`, `adopt`, `measures`, and notes/shapes/flows when `design_app` is absent.
    - Assert every `canvas_*` and `design_*` tool named in `AIDEN_DESIGN_SKILL.instructions` and `LIVE_DESIGN_MODE_PROMPT_SECTION` is a real tool name.
    - Assert `designCanvasSkills({ designMode: true })` returns `[AIDEN_DESIGN_SKILL]` with `stableId: AIDEN_DESIGN_SKILL_ID`, and `designCanvasSkills({ designMode: false })` returns `[]`.
    - Assert `designModePromptSection(false)` defaults to `LIMITED_DESIGN_MODE_PROMPT_SECTION` (never v1 HTML bullets), `designModePromptSection(true, "live")` includes `LIVE_APP_PROMPT_MARKER` and `LIVE_DESIGN_MD_PROMPT_BULLET`, and neither `live` nor `limited` contains v1's `"workspace HTML files under design/"` or `"Pick the design width"`.
  - `main/services/design-canvas/canvas-tools.test.ts`:
    - Update the prompt-section tests around line 2619–2635 to drop `V1_SECTION` (`DESIGN_MODE_PROMPT_SECTION`) and assert that `designModePromptSection(false)` equals `LIMITED_DESIGN_MODE_PROMPT_SECTION`, `designModePromptSection(true, "limited")` appends `LIVE_DESIGN_MD_PROMPT_BULLET`, and neither mode teaches `design/` HTML mockups.
  - `main/services/design-canvas/design-md/turn.test.ts`:
    - Update the `withDesignModeSection` tests (lines 355–435) to drop the `{ live }` option and assert:
      - appends when absent;
      - returns the exact same array reference when `latest === text` (prompt cache preserved);
      - replaces a stored pre-launch v1 section (containing `"workspace HTML files under design/"`) once with `LIMITED_DESIGN_MODE_PROMPT_SECTION` or `LIVE_DESIGN_MODE_PROMPT_SECTION`, and then stays unchanged on the following turn;
      - transitions cleanly between `limited`, `live`, and `+ DESIGN.md` bullet.
  - Run `npx tsx --test main/services/design-canvas/skill.test.ts main/services/design-canvas/design-md/turn.test.ts` and confirm failures on old code.
- [ ] **2.2 (Green) `main/services/design-canvas/skill.ts`:**
  - Delete `GENERATIVE_UI_HOST_LIBS` import, `COMMENTS_ARRIVE`, `HTML_METHOD`, `AIDEN_DESIGN_SKILL_LIVE`, and `aidenDesignSkill`.
  - Export the v2 skill directly as `export const AIDEN_DESIGN_SKILL = Object.freeze({ ... })`.
  - Simplify `designCanvasSkills(flags: { designMode: boolean })` to return `[]` when `!flags.designMode`, else `[{ ...AIDEN_DESIGN_SKILL, stableId: AIDEN_DESIGN_SKILL_ID, source: "builtin", enabled: true }]`.
- [ ] **2.3 (Green) `main/services/design-canvas/canvas-tools.ts`:**
  - Delete v1 `DESIGN_MODE_PROMPT_SECTION`, `DESIGN_MD_BULLET_PREFIX`, `isHtmlPagesBullet`, `isDesignWidthBullet`, `isInspectBullet`, and `flagOnSection`.
  - Inline `LIVE_DESIGN_MD_PROMPT_BULLET` directly and construct `LIVE_DESIGN_MODE_PROMPT_SECTION` and `LIMITED_DESIGN_MODE_PROMPT_SECTION` from a single non-v1 `designModeBaseSection(modeLines: readonly string[])` helper, preserving **exact byte-for-byte equality** with today's flag-on live and limited strings so no existing v2 chat suffers a prompt-cache miss.
  - Narrow `export type DesignPromptMode = "live" | "limited";` and default `designModePromptSection(designMd: boolean, mode: DesignPromptMode = "limited"): string`.
- [ ] **2.4 (Green) `main/services/design-canvas/design-md/turn.ts`:**
  - Remove the unused `DESIGN_MD_BULLET_PREFIX`, `LIMITED_APP_PROMPT_MARKER`, `LIVE_APP_PROMPT_MARKER` imports.
  - Simplify `withDesignModeSection(messages: AgentMessage[], text: string, now: number): AgentMessage[]`:
    ```ts
    if (latest === text) return messages;
    return [...messages, { role: "system", content: "", sections: { [DESIGN_MODE_SECTION]: text }, timestamp: now } as unknown as AgentMessage];
    ```
- [ ] **2.5 (Green) Callers:**
  - `main/services/skill-registry-main.ts`: drop `designLiveEnabled` import and call `designCanvasSkills({ designMode: designModeEnabled() })`.
  - `main/services/llm-client.ts`:
    - Line 3116: `const designPromptMode = (): DesignPromptMode => (liveAppsOn ? "live" : "limited");`
    - Line 3571: `const messages = withDesignModeSection(context.messages, designModePromptSection(designMdOn, designPromptMode()), Date.now());`
  - `main/services/prompt-prefix-stability.test.ts:1443`: `systemPrompt: designModePromptSection(designLiveEnabled(), "limited")`.
- [ ] **2.6 (Verify)**
  - Run a one-off byte-equality check (not a committed golden test) comparing `LIVE_DESIGN_MODE_PROMPT_SECTION`, `LIMITED_DESIGN_MODE_PROMPT_SECTION`, `designModePromptSection(true, "live")`, and `designModePromptSection(true, "limited")` in the working tree against the scratchpad JSON dumped in Task 0.4 (`assert.equal` on all four keys), delete the scratchpad file, and record the result in `As built`.
  - Run:
    `npx tsx --test main/services/design-canvas/skill.test.ts main/services/design-canvas/canvas-tools.test.ts main/services/design-canvas/design-md/turn.test.ts main/services/design-canvas/design-md/turn-wiring.test.ts main/services/on-demand-tools.test.ts main/services/prompt-prefix-stability.test.ts`

---

### Task 3: Remove v1 HTML auto-placement, `WrittenPageInspector.removed`, and `removedPagePaths` (S382)

**Files:**
- Modify: `main/services/design-canvas/written-pages.ts`
- Modify: `main/services/design-canvas/entry.ts`
- Modify: `main/services/design-canvas/mock-home.ts`
- Modify: `main/services/design-canvas/inspect-note.ts`
- Modify: `main/services/llm-client.ts`
- Modify: `renderer/shared/design-canvas/schema.ts`
- Modify: `main/services/design-canvas/store.ts`
- Modify: `main/handlers/design-canvas.ts`
- Modify: `renderer/lib/ipc.ts`
- Modify: `renderer/design/use-design-canvas.ts`
- Modify: `main/services/design-canvas/written-pages.test.ts`
- Modify: `main/services/design-canvas/inspect.test.ts`
- Modify: `main/services/acp/runtime.test.ts`
- Modify: `renderer/shared/design-canvas/schema.test.ts`
- Modify: `main/services/design-canvas/store.test.ts`
- Modify: `main/handlers/design-canvas.test.ts`
- Modify: `renderer/design/use-design-canvas.test.tsx`

- [ ] **3.1 (Red)** Update tests first:
  - `main/services/design-canvas/written-pages.test.ts`:
    - Remove imports and tests for deleted v1 HTML auto-placement helpers (`placeWrittenPageFrames`, `createDesignPageScanner`, `scanDesignPages`, `changedDesignPages`, `inferDesignWidth`, `readDesignWidthHint`, `isShowablePage`, `DESIGN_WIDTH_HINT_BYTES`, `DESIGN_PAGE_SCAN_LIMITS`, `DESIGN_PAGE_CLOCK_SLACK_MS`, rule 2 HTML-frame matching in `entryPlacement`, HTML `removedPagePaths` auto-placement, and `3d: flag off: today's placement, a design/ page placed and never routed`).
    - Migrate the invariants-covering `placeWrittenPagesOnCanvas` tests (lines 324–475, 576–1043: `shouldSave` guard, retraction on design-mode exit before/after save, lazy claim, message page > kept page, Page 1 claim, chat B new page + numbering, other-chat view guard, gone-chat claim/mark cleanup, page-limit fallback, concurrent entry, workspace-move races, `pendingEntry` ordering, `titleFollow`) from `paths: ["design/home.html"]` to `routes: [{ appRoot: ".", route: "/pricing" }]` (and `routes: []` for pure entry tests), dropping `workspaceRoot` and `limit` from those calls, so zero concurrency, claiming, or retraction coverage is lost.
    - Update `routeWrittenFile` tests: assert `write_file`/`edit_file` on `design/home.html` calls `inspectPage` ONLY (never `placeRoute`), and a route file calls `placeRoute` ONLY (never `inspectPage`).
    - Update `pagesWrittenInChat` tests: assert `pagesWrittenInChat(messages, isRouteFile)` returns only matching non-`design/*.html` route files.
    - Update `createDesignEntry` tests: assert that without `live` (i.e. `AIDEN_DESIGN_LIVE=0`), entry still claims and focuses the chat's page and places **no** `design/*.html` pages even when the chat's history wrote `design/home.html`.
  - `main/services/design-canvas/inspect.test.ts`: delete the dead `inspector.removed(...)` test (lines 530–555).
  - `main/services/acp/runtime.test.ts` (lines 570–585): add one `src/routes/home.tsx` write to the fixture alongside the existing `design/home.html` / `design/about.html` edits, assert `pagesWrittenInChat([{ timeline: finishedTimeline }], (p) => p.startsWith("src/routes/"))` returns `["src/routes/home.tsx"]`, and assert `pagesWrittenInChat([{ timeline: finishedTimeline }], () => true)` returns only `["src/routes/home.tsx"]` (proving both ACP `producedFile` route provenance and `isDesignHtmlPath` exclusion). (`main/services/acp/generation-host.test.ts:256` calls `writtenPagePath`, which stays for `inspectPage`, so it passes unchanged.)
  - `renderer/shared/design-canvas/schema.test.ts`, `main/services/design-canvas/store.test.ts`, `main/handlers/design-canvas.test.ts`, `renderer/design/use-design-canvas.test.tsx`:
    - Add a behavioral test in `schema.test.ts` proving a stored v3 JSON document holding a legacy `removedPagePaths: ["design/old.html"]` parses with `ok: true` and omits `removedPagePaths` from the returned document (no error, no dropped frames).
    - In `store.test.ts`: **port** lines 236–253 (the post-merge `tooLarge` check) from `removedPagePaths` to `removedAppRoutes` rather than deleting it — seed 30 long `appRouteKey`s (e.g. `appRouteKey("apps/web", \`/\${"p".repeat(80)}-\${index}\`)`), verify the saved document without `removedAppRoutes` fits under 4096 bytes on its own, assert `store.save` refuses it (`ok: false, reason: "invalid"`), `current.revision === 1`, and `current.removedAppRoutes?.length === 30`. At line 464, drop the `{ undone: [] }` argument (`await saveOk(store, before);`).
    - Remove the `removedPagePaths` and HTML-path `undone` assertions in `main/handlers/design-canvas.test.ts` (`:282, 431–434, 484–490`) and `renderer/design/use-design-canvas.test.tsx` (`:323–378`), keeping all `removedAppRoutes` / `undoneRoutes` / `redoneRoutes` coverage intact.
  - Run `npx tsx --test main/services/design-canvas/written-pages.test.ts main/services/design-canvas/inspect.test.ts main/services/acp/runtime.test.ts renderer/shared/design-canvas/schema.test.ts` and confirm failures on old code.
- [ ] **3.2 (Green) `main/services/design-canvas/written-pages.ts`:**
  - Delete `DESIGN_WIDTH_HINT_BYTES`, `DESIGN_PAGE_SCAN_LIMITS`, `DESIGN_PAGE_CLOCK_SLACK_MS`, `DesignPageStamps`, `widthFromPixels`, `metaContent`, `inferDesignWidth`, `readDesignWidthHint`, `scanDesignPages`, `changedDesignPages`, `createDesignPageScanner`, `basename`, `placeWrittenPageFrames`, `isShowablePage`, and unused imports (`fs`, `fsConstants`, `Dirent`, `path`, `DESIGN_DEFAULT_FILE_WIDTH`, `defaultFileBox`, `DesignWidth`, `resolveDesignFile`).
  - Rename `isAutoPlacedPagePath` → `isDesignHtmlPath` (kept alongside `writtenPagePath` for edit-time `writtenPageInspector` checks on manually placed `file` frames and so `createWrittenRouteTurn` never mistakes `design/*.html` for an app route).
  - Simplify `routeWrittenFile(toolName, details, sinks: { inspectPage?: (relativePath: string) => void; placeRoute?: (relativePath: string) => void })` (drop `placePage`).
  - Simplify `pagesWrittenInChat(messages, isRouteFile: (relativePath: string) => boolean)`: keeps only completed `write_file`/`edit_file` paths where `!isDesignHtmlPath(p) && isRouteFile(p)`, newest last, deduplicated.
  - Simplify `entryPlacement(doc, view, rules, newId)`: drop `paths`, `holding`, and `missing` (rules become: keep own live claim → take free resolved page via `takeAsItIs` → add new page named after chat, falling back to sharing at the page limit).
  - Simplify `placeWrittenPagesOnCanvas`: drop `paths`, `workspaceRoot`, `limit`, `onRemoved`, `removed`, and `reportRemoved` from the input type and implementation (routes are already capped by `entry.ts`'s `EARLIER_PAGES_LIMIT` loop and `routeTurn.room()` in `llm-client.ts`). Keep `routes`, `fallbackRoute`, `workspaceId`, `shouldSave`, `store`, `pages`, `broadcast`, `newId`, `entry`, `pendingEntry`, `isLive`, and `retractPlacedFrames`.
- [ ] **3.3 (Green) `main/services/design-canvas/entry.ts`, `mock-home.ts`, and `inspect-note.ts`:**
  - `entry.ts`: import `isDesignHtmlPath`; when `!live || workspaceId === null`, return `{}` (no HTML `paths`); when `live` is present, call `pagesWrittenInChat(chat.messages, (relativePath) => writtenRoutePattern(relativePath, data) !== null)` and filter out `isDesignHtmlPath` from `recent.merged(...)`; drop `workspaceRoot`, `paths`, and `limit` from `placeWrittenPagesOnCanvas`.
  - `mock-home.ts`: drop `workspaceRoot` and `paths: []` from `placeWrittenPagesOnCanvas`.
  - `inspect-note.ts`: delete `removed?: true` from `WrittenPageReport`, the `removed` branch in `designInspectNoteText`, and `removed(path)` from `WrittenPageInspector` and `createWrittenPageInspector`.
- [ ] **3.4 (Green) `main/services/llm-client.ts`:**
  - Remove `createDesignPageScanner` import, `DESIGN_PAGE_COMMAND_TOOLS` constant (line 668), `placeWrittenPage`, `pageScanner`, `commandPages` declarations and wiring (lines 3360, 3376, 3415–3445, 3498–3511, 3618, 4039, 6487, 6556), and the `placePage` sink at lines 6550 and 7035.
  - Drop `workspaceRoot` and `paths: []` from the remaining `placeWrittenPagesOnCanvas` call in `placeWrittenRoute` (lines 3466–3480).
  - Always wire `inspectWrittenPage = (relativePath) => inspector.written(relativePath)` when `writtenPageInspector` is created, so manually placed `file` frames of `design/*.html` still get inspected after edits in both flag states.
- [ ] **3.5 (Green) Delete write-only `removedPagePaths` and HTML `undone` bookkeeping:**
  - `renderer/shared/design-canvas/schema.ts`: delete `removedPagePaths?: string[]` from `DesignCanvas`, `removedPagePaths: 200` from `DESIGN_CANVAS_LIMITS`, parse lines 533–535/550, `shownPagePaths`, and `withRemovedPagePaths`; update the comments at lines 285–289 (`"Kept like removedPagePaths"` → `"Kept by the store only"`) and 606–609 (`"kept exactly as withRemovedPagePaths keeps pages:"` → remove the deleted helper reference).
  - `main/services/design-canvas/store.ts`: remove `withRemovedPagePaths` import/calls (lines 26, 191, 236) and `undone` from both `DesignCanvasStore.save` options and the chat-level `DesignChatCanvasStore.save` wrapper (lines 532–548, dropping `undone?: readonly string[]` and line 547's forwarding), keeping `withRemovedAppRoutes`, `undoneRoutes`, and `redoneRoutes`.
  - `main/handlers/design-canvas.ts`: remove `undone` from `saveOptions` (keeping `undoneRoutes`, `redoneRoutes`, `workspaceId`).
  - `renderer/lib/ipc.ts`: remove `undone?: string[]` from `saveDesignCanvas`'s `options` type (line 2939) and drop `"undone names pages, and"` from its JSDoc (line 2931).
  - `renderer/design/use-design-canvas.ts`: drop `shownPagePaths` import, simplify `shownUndoKeys` to `shownAppRoutes(doc)`, and send only `undoneRoutes` / `redoneRoutes` in `startSave`.
- [ ] **3.6 (Verify)** Run:
  `npx tsx --test renderer/shared/design-canvas/schema.test.ts main/services/design-canvas/store.test.ts main/services/design-canvas/written-pages.test.ts main/services/design-canvas/mock-home.test.ts main/services/design-canvas/inspect.test.ts main/services/acp/runtime.test.ts main/services/acp/generation-host.test.ts main/handlers/design-canvas.test.ts renderer/design/use-design-canvas.test.tsx`

---

### Task 4: Redraw onboarding Design Mode tile and `DesignModeArt` (S383)

**Files:**
- Modify: `renderer/components/onboarding-art/create-art.tsx`
- Modify: `renderer/components/onboarding-art/create-art.css`
- Modify: `renderer/components/onboarding-feature-gallery.tsx`
- Modify: `renderer/lib/onboarding-provider.ts`
- Modify: `renderer/components/onboarding-flow.tsx`
- Modify: `renderer/components/onboarding-feature-gallery.test.tsx`
- Modify: `renderer/components/onboarding-bots-step.test.tsx`
- Modify: `scripts/ci-e2e-spec-map.json`

- [ ] **4.1 (Red)** Update `renderer/components/onboarding-feature-gallery.test.tsx` (lines 134–152) and `renderer/components/onboarding-bots-step.test.tsx`:
  - In `onboarding-feature-gallery.test.tsx`:
    - Assert the Design Mode tile renders with `designMode: true, designLive: true` on `darwin` and `linux`, with accessible label mentioning live routes, localhost-only approval, inspect/tokens, directions, and Adopt.
    - Render `<DesignModeArt platform="darwin" />` directly (mirroring `BotsArt` / `ScheduledAutomationsArt` tests) and assert:
      - status chip group shows `Vite · :5173`;
      - two live route frame groups show `/pricing` and `/pricing-v2`;
      - inspector popover group shows `PlanCard` and `Ask Aiden`;
      - `hero.html` and `1 comment` are gone;
      - zero `<img>` elements (code-drawn only);
      - zero elements with role `"button"` (no fake keyboard actions);
      - every element with an `anim` class matches `/^oa-anim-[a-z]+$/u` (only shared motion classes, so Reduce Motion leaves a complete still pose).
    - Assert `visibleOnboardingFeatures` with `designMode: false` omits `designMode` (`AIDEN_DESIGN_MODE=0`).
    - Assert `visibleOnboardingFeatures` with `{ ...hostPlatformCapabilities("linux"), designMode: true, designLive: false }` AND with `hostPlatformCapabilities("win32", "x64")` keeps the `designMode` tile with the non-live description (notes, shapes, flows, images, static files — not promising live dev servers).
  - In `renderer/components/onboarding-bots-step.test.tsx` (which already mounts `<OnboardingFlow />` inside `QueryClientProvider` + `AppCapabilitiesProvider` with mocked `app:getOnboardingState` IPC at lines 44–106; do **not** touch `onboarding-flow.test.tsx`, which has no render harness and uses legacy source-grep checks):
    - Extend `mountOnboarding` with optional `platform`, `designMode?: boolean`, and `designLive?: boolean` capability fields (defaulting to `DISABLED_APP_CAPABILITIES` values so existing tests stay unchanged — passing `platform` is essential because `DISABLED_APP_CAPABILITIES.platform` is `"other"`, which triggers the non-live fallback regardless of `designLive`).
    - Add a discriminating pair of tests mounting `<OnboardingFlow />` with `bots: [], botsCapability: false, platform: "darwin", designMode: true`:
      - with `designLive: false`, wait for `screen.findByRole("heading", { name: tourHeading })` (`"Finish setup"`) and assert `[data-onboarding-feature="designMode"]` carries the non-live description;
      - with `designLive: true`, wait for `"Finish setup"` and assert `[data-onboarding-feature="designMode"]` carries the live-app description.
    - Verify the pair fails if `onboarding-flow.tsx` stops passing `designLive` through.
  - Run `npx tsx --test renderer/components/onboarding-feature-gallery.test.tsx renderer/components/onboarding-bots-step.test.tsx` and confirm failures on old code.
- [ ] **4.2 (Green) `renderer/components/onboarding-art/create-art.tsx` & `create-art.css`:**
  - Import `ScanSearch` from `lucide-react` in `create-art.tsx` (remove unused `Frame`, `PenLine`, `Type` if no other vignette in `create-art.tsx` uses them — verify with `tsc` / `lint`).
  - Redraw `DesignModeArt` (keeping `mint` tint in `FEATURE_ART.designMode` — distinct from neighbours `workspaceArtifacts` lilac, `filesEditor` sun, `inlineVisuals` rose; keeping `ArtProps` signature):
    - Outer `<ArtWindow className="oa-design-canvas" style={{ left: 10, top: 8, width: 204, height: 150 }}>`:
      - Top bar:
        - `.oa-design-toolbar` (`left: 8, top: 6`): `[MousePointer2, ScanSearch (oa-selected), MessageCircle, Square]`.
        - `.oa-design-status` (`right: 8, top: 6`, `role="group" aria-label="Running app status"`): status dot (`background: var(--status-green)`) + `Vite · :5173`.
      - Route frame 1 (`role="group" aria-label="Live route frame /pricing"`, `left: 8, top: 34, width: 88, height: 64` → title at `y = 24..33`, body `x = 8..96`, `y = 34..98`):
        - Title row: `/pricing`.
        - `.oa-design-page`: heading `<Bar width="58%" tone="ink" />`, inspected element box `.oa-design-inspected` (soft accent fill `color-mix(in srgb, var(--accent) 16%, var(--surface-popover))` with **zero border and zero outline**, obeying the no-coloured-outlines rule) holding `<Bar width="74%" tone="soft" />` and `<span className="oa-design-cta" />`.
      - Route frame 2 (`role="group" aria-label="Live direction frame /pricing-v2"`, `left: 104, top: 34, width: 92, height: 24` → title at `y = 24..33`, body `x = 104..196`, `y = 34..58`, compact padding `4px 6px`):
        - Title row: `/pricing-v2` (no `v2` tag — minimal real words).
        - `.oa-design-page`: compact two-column skeleton bars seated cleanly above `y = 58` so the distinct direction layout stays completely unobstructed.
      - Floating inspector popover (`<ArtWindow raised className="oa-design-inspector oa-anim-pop" style={{ left: 102, top: 62, width: 96 }}>` with `role="group" aria-label="Element inspector popover"` — sits strictly right of Frame 1 [`96 < 102`] and strictly below Frame 2 [`58 < 62`], bottom ≈ `y = 106` well above the standard tile's bottom fade):
        - Header: `<span className="oa-mono oa-strong">PlanCard</span>`.
        - Token rows (no noisy extra words): one row with a borderless colour swatch (`background: var(--fill-accent)`, zero border/outline) + `<Bar width="54%" tone="soft" />`, and one spacing row with `<Bar width="22%" tone="ink" />` + `<Bar width="46%" tone="soft" />`.
        - Footer: `<ArtButton variant="primary" className="oa-anim-press">Ask Aiden</ArtButton>`.
  - Update the `/* Design mode */` block in `renderer/components/onboarding-art/create-art.css`:
    - Use ONLY theme tokens (`--surface-popover`, `--elevation-control`, `--elevation-popover`, `--text-primary`, `--text-secondary`, `--text-tertiary`, `--status-green`, `--fill-accent`, `--accent`, `--oa-surface`, `--oa-fill`, `--oa-bar-soft`).
    - Zero literal `cubic-bezier(`, zero custom `@keyframes`, zero decorative coloured borders or outlines on cards, badges, inspected elements, or swatches.
- [ ] **4.3 (Green) `onboarding-feature-gallery.tsx`, `onboarding-provider.ts`, `onboarding-flow.tsx`, `ci-e2e-spec-map.json`:**
  - `renderer/components/onboarding-feature-gallery.tsx`: update `designMode.description`:
    `"Turn a chat into a design canvas with the Design button or /design. Run your web app's routes live (localhost only, after approval), inspect real values and tokens, compare directions, and adopt one."`
  - `renderer/lib/onboarding-provider.ts`:
    - Add `designLive?: boolean` to `visibleOnboardingFeatures`'s `capabilities` parameter.
    - When `feature.id === "designMode"` and `(capabilities.designLive === false || capabilities.platform === "other")`, replace `description` with `"Turn a chat into a design canvas with the Design button or /design. Arrange notes, shapes, flows, images, and static files beside your chat, and send comments back to Aiden."`.
  - `renderer/components/onboarding-flow.tsx`: pass `designLive: capabilities.designLive` to `visibleOnboardingFeatures` and include `capabilities.designLive` in the `useMemo` deps.
  - `scripts/ci-e2e-spec-map.json`:
    - Add `"renderer/lib/onboarding-provider"` under `"guided-setup.spec.ts"`.
    - Add `"main/services/studio/feature-flags.ts"`, `"main/services/design-canvas/app-frames/app-network-main.ts"`, and `"main/services/design-canvas/app-frames/app-frame-switches.ts"` to `"full"` so future launch-wide flag or startup-hook changes automatically trigger the full E2E suite.
- [ ] **4.4 (Verify)** Run:
  `npm run test:onboarding && npm run check:aiden-rules && npm run test:ci-policy`

---

### Task 5: Update E2E suites and packaged acceptance for default-on live apps (S385)

**Files:**
- Modify: `tests/e2e/fixtures.ts`
- Modify: `tests/e2e/design-live-helpers.ts`
- Modify: `tests/e2e/design-app-server.spec.ts`
- Modify: `tests/e2e/design-app-status.spec.ts`
- Modify: `tests/e2e/design-live-frames.spec.ts`
- Modify: `tests/e2e/design-live-routes.spec.ts`
- Modify: `tests/e2e/design-live-viewports.spec.ts`
- Modify: `tests/e2e/design-mock-app.spec.ts`
- Modify: `tests/e2e/design-live-inspect.spec.ts`
- Modify: `tests/e2e/design-live-feedback.spec.ts`
- Modify: `tests/e2e/design-live-board-tools.spec.ts`
- Modify: `tests/e2e/design-live-consistency.spec.ts`
- Modify: `tests/e2e/design-live-styles.spec.ts`
- Modify: `tests/e2e/design-live-directions.spec.ts`
- Modify: `tests/e2e/design-mode.spec.ts`
- Modify: `tests/e2e/design-canvas.spec.ts`
- Modify: `tests/e2e/guided-setup.spec.ts`
- Modify: `scripts/design-md-packaged-acceptance.mjs`

- [ ] **5.1** Update shared E2E helpers and packaged acceptance:
  - `tests/e2e/fixtures.ts:1205–1208`: replace `AIDEN_E2E_DESIGN_LIVE_ALL` with its kill-switch inverse, placed immediately before `...extraAppEnvironment` so a test's own environment still wins (needed because `isolatedAppEnvironment()` drops raw `AIDEN_DESIGN_LIVE` from the Playwright host environment):
    ```ts
    // Kill-switch runs (design mode v2 Phase 7): every launch gets live apps off,
    // and a test's own environment still decides.
    ...(process.env.AIDEN_E2E_DESIGN_LIVE_OFF_ALL === "1" ? { AIDEN_DESIGN_LIVE: "0" } : {}),
    ```
  - `tests/e2e/design-live-helpers.ts:26`: replace `export const LIVE_ON = { AIDEN_EXPERIMENTAL_DESIGN_LIVE: "1" };` with `export const LIVE_OFF = { AIDEN_DESIGN_LIVE: "0" } as const;`.
  - `scripts/design-md-packaged-acceptance.mjs:87`: remove `AIDEN_EXPERIMENTAL_DESIGN_LIVE: "1",` so packaged acceptance verifies DESIGN.md under default production flags.
- [ ] **5.2** Switch all 12 live E2E specs to run with default env (no `LIVE_ON` / `AIDEN_EXPERIMENTAL_DESIGN_LIVE: "1"`) and switch all **9** per-feature flag-off checks to `LIVE_OFF`:
  - `design-app-server.spec.ts` (lines 107, 170): keep only `AIDEN_E2E_DESIGN_APP_GRACE_MS`.
  - `design-app-status.spec.ts` (lines 173, 403): keep only `AIDEN_E2E_DESIGN_APP_GRACE_MS`.
  - `design-live-frames.spec.ts` (line 58: `live.use({ workspaceSeed: true })`; line 166: `relaunch(undefined, LIVE_OFF)`).
  - `design-live-routes.spec.ts` (line 74: `live.use({ workspaceSeed: true })`; line 275: `appEnvironment: LIVE_OFF`).
  - `design-live-viewports.spec.ts` (line 82: `live.use({ workspaceSeed: true })`; line 292: `appEnvironment: LIVE_OFF`).
  - `design-live-inspect.spec.ts` (line 48: `live.use({ workspaceSeed: true })`; line 227: `relaunch(undefined, LIVE_OFF)`).
  - `design-live-feedback.spec.ts` (line 27: `live.use({ workspaceSeed: true })`; line 153: `relaunch(undefined, LIVE_OFF)`).
  - `design-live-board-tools.spec.ts` (line 29: `live.use({ workspaceSeed: true })`; line 400: `relaunch(undefined, LIVE_OFF)`).
  - `design-live-consistency.spec.ts` (line 27: `live.use({ workspaceSeed: true })`; line 291: `relaunch(undefined, LIVE_OFF)`).
  - `design-live-styles.spec.ts` (line 68: `live.use({ workspaceSeed: true })`; line 783: `relaunch(undefined, LIVE_OFF)`; line 820: `relaunch(undefined, {})` with a short comment noting that `{}` is truthy in `fixtures.ts:1260`, so it replaces `LIVE_OFF` and restores default-on).
  - `design-live-directions.spec.ts` (line 45: `live.use({ workspaceSeed: true })`).
  - `design-mock-app.spec.ts`:
    - Line 38: `const LINKED = { AIDEN_E2E_DESIGN_APP_NODE_MODULES: path.join(REPOSITORY_ROOT, "node_modules") };`.
    - Line 343: `mock.use({ workspaceSeed: true })`.
    - Lines 379–396 (Test F, the 9th per-feature `LIVE_OFF` check): set `mock.use({ workspaceSeed: true, appEnvironment: LIVE_OFF })`, rename to `"F: with AIDEN_DESIGN_LIVE=0, no chip, no design_app, and a design/ page Aiden writes does not auto-place"`, and mirror Test G (`design-mock-app.spec.ts:426–433`): assert `design/home.html` exists on disk, assert `savedCanvas(userDataDir)` frames contain no `home.html` frame, and assert `frameGroup(page, "home.html")` has count `0` (proving S382 holds even under the kill switch).
- [ ] **5.3** Update `tests/e2e/design-mode.spec.ts` and `tests/e2e/design-canvas.spec.ts`:
  - `tests/e2e/design-mode.spec.ts`: in the first test (right after `/design` opens the split canvas around line 345), add a positive control so Task 6.4's kill-switch pass can never be vacuous: when `process.env.AIDEN_E2E_DESIGN_LIVE_OFF_ALL === "1"`, assert both `designCanvas(page).getByRole("button", { name: "Inspect", exact: true })` and `page.getByRole("button", { name: /^Live app:/u })` have count `0`; otherwise assert `Inspect` has count `1`.
  - `tests/e2e/design-canvas.spec.ts`: delete the retired v1 HTML auto-placement test at lines 1527–1598 (`"pages Aiden writes land on the canvas by themselves and follow its edits, including pages it wrote before design mode opened"`).
- [ ] **5.4** Update `tests/e2e/guided-setup.spec.ts`:
  - Add `/^Design Mode\./u` to the narrow-width focus/fit/reduced-motion loop in `"feature gallery reveals complete descriptions through keyboard focus at narrow widths"` (line 208), and assert `[data-onboarding-feature="designMode"] img` has count `0` (leaving exact art-label assertions to the unit test in `onboarding-feature-gallery.test.tsx`).
  - Do **not** commit assertionless screenshot steps into `guided-setup.spec.ts`. Capture light, dark, and preset before/after screenshots of the Design Mode onboarding tile for the PR description via a one-off local capture run (verifying neither frame's body is obscured and contrast holds across modes).
- [ ] **5.5 (Verify)** Type-check E2E (`npx tsc --noEmit -p tests/e2e/tsconfig.json`), confirm `rg -n 'AIDEN_EXPERIMENTAL_DESIGN_LIVE|AIDEN_E2E_DESIGN_LIVE_ALL|LIVE_ON' tests/ scripts/` returns zero matches, run `npm run build`, then run the 12 live design specs in a dedicated Cua Space:
  - `CUA_SPACE_KEEP=1 CUA_SPACE=aiden-p7-e2e npm run test:e2e:space -- tests/e2e/design-app-server.spec.ts tests/e2e/design-app-status.spec.ts tests/e2e/design-live-frames.spec.ts tests/e2e/design-live-routes.spec.ts tests/e2e/design-live-viewports.spec.ts tests/e2e/design-mock-app.spec.ts`
  - `CUA_SPACE_KEEP=1 CUA_SPACE=aiden-p7-e2e npm run test:e2e:space -- tests/e2e/design-live-inspect.spec.ts tests/e2e/design-live-feedback.spec.ts tests/e2e/design-live-board-tools.spec.ts tests/e2e/design-live-consistency.spec.ts tests/e2e/design-live-styles.spec.ts tests/e2e/design-live-directions.spec.ts`

---

### Task 6: Full default-on regression, kill-switch pass, darwin host specs, packaged acceptance, and startup timing (S385, S387)

Because hosted CI is unavailable during the release hold and flipping `designLive` on by default activates `BlockingFocusWithoutUserActivation`, default-session `webRequest`/permission subscribers, and five `designLive` keybindings on every launch, Task 6 runs full local verification:

- [ ] **6.1 Desktop-only boundary & CLI check:**
  - Confirm `git diff origin/t3/design-mode-v2-p5c -- protocol/ main/services/aiden-remote* renderer/shared/visible-chat-projection.ts ios/ android/ packages/cli/src/` is empty.
  - Run `npm run cli:build && npm --prefix packages/cli test`.
- [ ] **6.2 Fast first E2E gate in Cua Space (default env):**
  - Run the highest-exposure non-design and shared specs first (iframes, focus, permissions, `webRequest`, shortcuts):
    `CUA_SPACE_KEEP=1 CUA_SPACE=aiden-p7-e2e npm run test:e2e:space -- tests/e2e/accessibility.spec.ts tests/e2e/studio-foundation.spec.ts tests/e2e/design-mode.spec.ts tests/e2e/design-canvas.spec.ts tests/e2e/design-containment.spec.ts tests/e2e/inline-visuals.spec.ts tests/e2e/live-app-control.spec.ts tests/e2e/browser.spec.ts tests/e2e/browser-grab.spec.ts tests/e2e/browser-lifecycle.spec.ts`
- [ ] **6.3 Full Electron E2E suite in Cua Space (default env, sharded):**
  - `playwright.config.ts:14–16` already excludes `**/*.live.spec.ts` unless `AIDEN_E2E_LIVE_LMSTUDIO=1`, so pass no `--grep-invert` filter.
  - Because the suite has ~100 spec files running serially (`workers: 1`), shard sequentially on one warm Space (`CUA_SPACE_KEEP=1` skips repeated `npm ci` between shards; drop `CUA_SPACE_KEEP=1` on the final shard or after 6.4 so the Space suspends cleanly):
    - `CUA_SPACE_KEEP=1 CUA_SPACE=aiden-p7-e2e npm run test:e2e:space -- --shard=1/4`
    - `CUA_SPACE_KEEP=1 CUA_SPACE=aiden-p7-e2e npm run test:e2e:space -- --shard=2/4`
    - `CUA_SPACE_KEEP=1 CUA_SPACE=aiden-p7-e2e npm run test:e2e:space -- --shard=3/4`
    - `CUA_SPACE_KEEP=1 CUA_SPACE=aiden-p7-e2e npm run test:e2e:space -- --shard=4/4`
    (At most two shards may run concurrently on distinct Space names such as `aiden-p7-e2e-1` / `aiden-p7-e2e-2` only if `runtime.linux_memory_gib` is sized up, because all Linux Spaces share one cua VM.)
  - Under `CI=1`, Playwright retries once and `--fail-on-flaky-tests` is active. Record pass/skip/fail counts and any flake (spec, symptom, artifact path, per AGENTS.md) in `As built`.
  - **Post-hold CI gate:** Cua Spaces run Linux; the ~90 specs outside Task 6.5 do not run on macOS locally. **Do not merge the PR until hosted macOS E2E is green on its exact head commit after the release hold lifts.**
- [ ] **6.4 Kill-switch pass (`AIDEN_DESIGN_LIVE=0`) of the design specs in Cua Space:**
  - `scripts/cua-space-e2e-guest.sh:53,68–71` wipes the checkout except `node_modules` on every run, skips the build on `--run`, already wraps `--run` in `xvfb-run --auto-servernum dbus-run-session --`, and sets neither `CI=1` nor `--fail-on-flaky-tests`. Because `--run` does not pack `test-results`, keep `CUA_SPACE_KEEP=1` and tar `test-results` into `~/p7-killswitch.tgz` on exit so failure artifacts can be copied back with `cua sb cp`:
    `CUA_SPACE_KEEP=1 CUA_SPACE=aiden-p7-e2e npm run test:e2e:space -- --run sh -c 'npm run type-check:e2e && npm run build && CI=1 AIDEN_E2E_DESIGN_LIVE_OFF_ALL=1 npx playwright test --config=playwright.config.ts --fail-on-flaky-tests tests/e2e/design-mode.spec.ts tests/e2e/design-canvas.spec.ts tests/e2e/design-containment.spec.ts; s=$?; tar -czf ~/p7-killswitch.tgz test-results 2>/dev/null || true; exit $s'`
  - Confirm `design-mode.spec.ts`'s positive control runs and passes (Inspect and status chip count `0`), proving `AIDEN_DESIGN_LIVE=0` reached Electron. (The **9** per-feature `LIVE_OFF` checks inside the live specs are already verified by Task 5.5.)
  - Once Task 6's Space runs are complete (and any failure tarball copied out), delete the custom Space (`cua sb rm aiden-p7-e2e`) so disk returns to macOS.
- [ ] **6.5 macOS host darwin specs (after `npm run build`):**
  - Run the full `macos` list from `scripts/ci-e2e-spec-map.json`:
    `npx playwright test tests/e2e/bots-persistence.spec.ts tests/e2e/environment-devices-agent.spec.ts tests/e2e/environment-devices-android.spec.ts tests/e2e/environment-devices-features.spec.ts tests/e2e/environment-devices-stream.spec.ts tests/e2e/environment-devices-tab.spec.ts tests/e2e/guided-setup.spec.ts tests/e2e/keep-going-goals-computer-use.spec.ts tests/e2e/settings-simulator-ssh-hosts.spec.ts`
  - Run darwin Meta-modifier shortcut and This Mac settings checks on the host:
    `npx playwright test tests/e2e/design-live-board-tools.spec.ts tests/e2e/design-live-viewports.spec.ts tests/e2e/settings-unification.spec.ts`
  - *(Optional spot check)* `npx playwright test tests/e2e/design-live-frames.spec.ts -g "two routes run live"`.
- [ ] **6.6 Packaged acceptance on macOS host (default env):**
  - **Host prerequisites:** `npm run package` also executes `computer-use:vendor`, `bot-computers:vendor`, and `build:native`; `scripts/run-packaged-diagnostics-acceptance.mjs` drives `osascript` to click "Enable until restart", so the terminal running it needs macOS Accessibility permission. If either prerequisite blocks execution on this Mac, record that step as **deferred (not passed)** in `As built` with the exact blocker.
  - Build the local development macOS `.app`: `npm run package` (outputs `release/development/mac-arm64/Aiden Agent.app` on Apple silicon, or `release/development/mac/Aiden Agent.app` on x64).
  - Run DESIGN.md packaged acceptance with NO experimental env var:
    `npm run test:design-md:packaged -- "release/development/mac-arm64/Aiden Agent.app"`
  - Run packaged startup diagnostics acceptance (exercises default-on Blink switch and default-session hooks in a fused production-profile app):
    `npm run test:e2e:diagnostics:packaged -- "release/development/mac-arm64/Aiden Agent.app"`
- [ ] **6.7 Startup-timing comparison (isolated, interleaved N ≥ 5 each, default vs `AIDEN_DESIGN_LIVE=0`):**
  - Write a one-off scratchpad script (not committed) copying the full isolation block from `scripts/design-md-packaged-acceptance.mjs:70–94`:
    - fresh temp root per launch with `--user-data-dir`, `AIDEN_CONFIG_DIR`, `HOME`, `XDG_CACHE_HOME`, `XDG_CONFIG_HOME`, and `XDG_DATA_HOME` (never touching the owner's real portable config, Remote Access, Bots, schedules, or MCP servers);
    - `AIDEN_RUNTIME_PROFILE=production` and `AIDEN_ANALYTICS=0`;
    - stripped environment allowlist (`LANG`, `LC_ALL`, `LC_CTYPE`, `LOGNAME`, `PATH`, `SHELL`, `TEMP`, `TMP`, `TMPDIR`, `TZ`, `USER`), adding `AIDEN_DESIGN_LIVE=0` on B launches.
  - Using the packaged `.app` from Task 6.6 on the macOS host:
    1. Run and **discard** 1 warm-up launch of the fresh `.app` (eliminating first-run Gatekeeper and disk-cache skew).
    2. Run **N ≥ 5** interleaved launches (`A, B, A, B, …`, where `A` = default env and `B` = `AIDEN_DESIGN_LIVE=0`).
    3. For each launch, wait until `<userData>/logs/aiden.log` contains `startup-reconciled` (note: an unpackaged dev-profile launch writes `aiden-dev.log`), walk the full process tree from the launched PID (`ps -A -o pid=,ppid=,comm=`, walking all descendants so shell-spawned grandchildren are caught too) before terminating the app, and parse `DiagnosticEventV1.at` (ISO ms) for:
       - `session-started` (`main/bootstrap.ts:24`, before `applyDesignLiveSwitches` and `installAppNetwork`) → `electron-ready` (`main/index.ts:2509`),
       - `session-started` → `renderer-ready` (`main/index.ts:1915`),
       - `session-started` → `startup-reconciled` (`main/index.ts:3071`).
  - **Checks & tolerance:**
    - Median `session-started` → `renderer-ready` regression (A vs B) must be **≤ +50 ms or ≤ +10%** (whichever is larger). **On breach:** stop and investigate; do not ship on a reproducible regression.
    - Confirm every A-run full process-tree walk shows zero `vite` or `node` descendants. (Zero launch-time network calls holds by construction per S387.)
  - Record all N interleaved sample deltas and medians for all three windows (A and B) in `As built`, then delete the scratchpad script.

---

### Task 7: Final docs pass, comment sweep, analytics docs, spec amendments, plan index, and memory (S384, S386)

**Files:**
- Modify: `docs/design-mode.md`
- Modify: `README.md`
- Modify: `PRODUCT.md`
- Modify: `docs/keyboard.md`
- Modify: `docs/analytics.md`
- Modify: `docs/linux.md`
- Modify: `docs/README.md`
- Modify: `docs/plans/README.md`
- Modify: `docs/superpowers/specs/2026-11-23-design-mode-live-app-design.md`
- Modify: `.memory/design-mode.md`
- Modify: `docs/superpowers/plans/2026-11-30-design-mode-v2-p7-launch.md` (fill in `## As built`)
- Modify: production code comments surfaced by the Task 7.8 sweep (e.g., `main/services/design-canvas/app-frames/app-frame-switches.ts`, `main/services/llm-client.ts`, `main/services/design-canvas/entry.ts`, `main/services/design-canvas/written-pages.ts`, `main/services/design-canvas/main.ts`)

- [ ] **7.1 `docs/design-mode.md`:**
  - Rewrite lines 1–35: lead with what Design mode does today (live running web apps on macOS and Linux, or a small Vite + React design app for non-web folders, on one shared workspace canvas beside the chat, with `DESIGN.md`, Inspect, save feedback, board tools, tokens & drift, Styles frames, and directions & Adopt; static HTML/images remain supported via `Add ▸ File…` / `Image…`).
  - Document the kill switches clearly once (`AIDEN_DESIGN_MODE=0` turns design mode off; `AIDEN_DESIGN_LIVE=0` turns live apps and `DESIGN.md` off while keeping notes, shapes, flows, images and static file frames) and state plainly that `AIDEN_EXPERIMENTAL_DESIGN_LIVE` no longer does anything.
  - Rename `## DESIGN.md (experimental)` → `## DESIGN.md` (update internal anchor `#designmd-experimental` → `#designmd`) and `## Live apps (experimental)` → `## Live apps`.
  - Remove `"Start Aiden with AIDEN_EXPERIMENTAL_DESIGN_LIVE=1"`, remove the Phase 2b–5c build-history paragraph on line 31, and trim redundant `"With live apps on,"` prefixes throughout while keeping `"With AIDEN_DESIGN_LIVE=0,"` where explaining degraded/hidden state.
  - Confirm `.aiden/canvas.json`, the localhost-only rule, and all known limits (WebTransport/QUIC, WebRTC TURN over TCP, dev-server server-side requests, IPv6 `[::1]`) are clear and complete.
- [ ] **7.2 `README.md`:**
  - Update the **Design mode & Artifacts** bullet (line 55) to describe live web-app routes on the canvas (macOS and Linux, localhost-only after approval), Inspect & tokens, `DESIGN.md` & Styles frames, live directions & Adopt, design apps for non-web workspaces, static files/notes/shapes/flows, and live [workspace artifacts](docs/workspace-artifacts.md), linking [Design mode](docs/design-mode.md).
- [ ] **7.3 `PRODUCT.md`:**
  - Rewrite line 71 cleanly for shipped v2 design mode: remove the stale v1 `design/` HTML auto-placement claim, remove the repeated `"With AIDEN_EXPERIMENTAL_DESIGN_LIVE"` / `"With the same flag"` clauses, update the anchor link from `#live-apps-experimental` to `#live-apps`, state `AIDEN_DESIGN_MODE=0` and `AIDEN_DESIGN_LIVE=0`, note macOS and Linux for live dev servers / design apps / `design_inspect` / page-file actions, and confirm static `file` frames, tweaks, and plain word edits remain supported.
- [ ] **7.4 `docs/keyboard.md`:**
  - Remove `"With live apps on,"` qualifiers on lines 89, 104–105, 112, 125 (add one concise note that `X`, `⌥`/`⌥S`, `⌘F` Find a frame, `⇧T`, `⇧⌘C`/`⌥⇧⌘C`, and live-page `⌘D` are off when `AIDEN_DESIGN_LIVE=0`). Verify every shortcut from §6.11 is accurately listed.
- [ ] **7.5 `docs/analytics.md`:**
  - Remove `Experimental (\`AIDEN_EXPERIMENTAL_DESIGN_LIVE\`).` from lines 57–61 (`design_app_frame_added`, `design_app_scaffolded`, `design_point_used`, `design_drift_checked`, `design_direction_adopted`).
- [ ] **7.6 `docs/linux.md` & `docs/README.md`:**
  - `docs/linux.md:80–84`: remove `"experimental"` from the `gio` bullet and include Adopt alongside Move page file to Trash and undoing Duplicate page as variant.
  - `docs/README.md:20–21`: update to `[Design mode guide](design-mode.md)` and link both the v2 live-app spec and v1 spec.
- [ ] **7.7 `docs/superpowers/specs/2026-11-23-design-mode-live-app-design.md`, `docs/plans/README.md`, `.memory/design-mode.md`, and this plan's `As built`:**
  - Update the spec's status paragraph (line 3) for Phase 7 launch and append a `### Phase 7 amendments` section recording S380–S387 (plus any build deviations).
  - Update `docs/plans/README.md:70` (the spec's own index row, currently `"Approved 2026-11-23"`) to mark Design mode v2 launched on `t3/design-mode-v2-p7` (Phases 1a–5c + Phase 7, on by default unless `AIDEN_DESIGN_LIVE=0`).
  - Update Phase 7's table row in `docs/plans/README.md` from `Planned` to `Built, PR pending` (or `In review` once published).
  - Append a `## v2 Phase 7: launch` section to `.memory/design-mode.md`.
  - Fill in `## As built` below with final commits, prompt-section byte-equality check, deviations, unit/CLI counts, full Space/host E2E runs, packaged acceptance results, startup-timing table, and onboarding screenshots.
- [ ] **7.8 (Docs & production comment sweep):**
  - Run `rg -n 'AIDEN_EXPERIMENTAL_DESIGN_LIVE' docs/ README.md PRODUCT.md` and confirm remaining hits exist only in historical/dated records (`docs/superpowers/plans/`, `docs/superpowers/specs/` historical text, `docs/plans/README.md` earlier phase descriptions, release notes).
  - Run `rg -n 'only with the flag|flag (on|off)|AIDEN_EXPERIMENTAL_DESIGN_LIVE' main/ renderer/` and update production code comments (skipping tests) that still misstate the default as flag-off (e.g. `app-frame-switches.ts:10`, `llm-client.ts`, `entry.ts`, `written-pages.ts`, `design-canvas/main.ts`).

---

## Verification

Run in this order (every build step before any Playwright host run; full local `npm run test` runs locally before the build is called done, independent of the CI release hold):

1. **Focused unit suites:**
   - `npx tsx --test main/services/studio/feature-flags.test.ts main/services/design-canvas/skill.test.ts main/services/design-canvas/canvas-tools.test.ts renderer/shared/design-canvas/schema.test.ts main/services/design-canvas/store.test.ts main/services/design-canvas/written-pages.test.ts main/services/design-canvas/mock-home.test.ts main/services/design-canvas/inspect.test.ts main/services/design-canvas/design-md/turn.test.ts main/services/design-canvas/design-md/turn-wiring.test.ts main/handlers/design-canvas.test.ts renderer/design/use-design-canvas.test.tsx`
   - `npx tsx --test main/services/acp/runtime.test.ts main/services/acp/generation-host.test.ts main/services/on-demand-tools.test.ts main/services/prompt-prefix-stability.test.ts main/services/analytics/analytics-feature-reports.test.ts main/services/analytics/analytics-core.test.ts`
2. **Onboarding & design-mode suites:**
   - `npm run test:onboarding`
   - `npm run test:design-mode`
3. **Type-checks, lint, rules, and CI policy:**
   - `NODE_OPTIONS=--max-old-space-size=8192 npx tsc --noEmit -p .`
   - `npx tsc --noEmit -p tests/e2e/tsconfig.json`
   - `npx tsc --noEmit -p main/tsconfig.json`
   - `npm run lint && npm run check:aiden-rules && npm run test:ci-policy`
4. **Full local test suite:**
   - `npm run test`
5. **Production builds & CLI:**
   - `npm run build`
   - `npm run cli:build && npm --prefix packages/cli test`
6. **Electron E2E in Cua Space (`CUA_SPACE=aiden-p7-e2e`):**
   - Fast gate (Task 6.2) + all 12 live design specs (Task 5.5).
   - Full non-live Electron E2E suite under default env, sharded via `--shard=1/4`..`4/4` with `CUA_SPACE_KEEP=1` (Task 6.3; `playwright.config.ts` already ignores `**/*.live.spec.ts`).
   - Kill-switch pass (`AIDEN_E2E_DESIGN_LIVE_OFF_ALL=1`, built inside the guest with `CI=1` and `--fail-on-flaky-tests`) of `design-mode`, `design-canvas`, `design-containment`, confirming `design-mode.spec.ts`'s positive control (Task 6.4).
7. **macOS host darwin E2E (uses fresh `npm run build` from step 5):**
   - Full `macos` spec list from `scripts/ci-e2e-spec-map.json` + `design-live-board-tools`, `design-live-viewports`, `settings-unification` (Task 6.5).
   - *(Optional)* `npx playwright test tests/e2e/design-live-frames.spec.ts -g "two routes run live"`.
8. **Packaged acceptance & startup timing on macOS host (Tasks 6.6–6.7):**
   - `npm run package` (also runs `computer-use:vendor`, `bot-computers:vendor`, `build:native`; record deferred in `As built` if host prerequisites block)
   - `npm run test:design-md:packaged -- "release/development/mac-arm64/Aiden Agent.app"`
   - `npm run test:e2e:diagnostics:packaged -- "release/development/mac-arm64/Aiden Agent.app"` (requires terminal macOS Accessibility permission for `osascript`; record deferred if unavailable)
   - Isolated, interleaved N ≥ 5 startup-timing comparison (`session-started` → `electron-ready` / `renderer-ready` / `startup-reconciled`, default vs `AIDEN_DESIGN_LIVE=0`, after 1 discarded warm-up launch) + full process-tree walk confirming zero `vite`/`node` descendants.
9. **Post-hold hosted CI gate (before merge):**
   - Once the release hold lifts and the PR is opened, do **not** merge until hosted macOS E2E (which runs the full ~100-spec suite on macOS) is green on the PR's exact head commit.

---

## Risks and edge cases

| # | Risk | Mitigation |
|---|---|---|
| 1 | **Startup side effects and overhead when `designLive` defaults to `true`.** `BlockingFocusWithoutUserActivation`, default-session `onBeforeRequest`/`onHeadersReceived` (including `frameless-unknown` → cancel), the shared permission dispatcher, and five `designLive` keybindings now run on every launch, including non-design chats and every E2E spec. (The retired `AIDEN_E2E_DESIGN_LIVE_ALL=1` previously covered only the design suites and a `chat-message-queue` smoke, not the other ~85 specs; we replace it with `AIDEN_E2E_DESIGN_LIVE_OFF_ALL=1` so the kill-switch pass stays testable.) | S57 leaves Aiden's renderer initiator and non-network schemes untouched; S9/S60 preserves Gemini Live's permission slot; dev servers never start without consent and `DesignMdWatcher` opens nothing until asked (zero launch-time network calls by construction). Task 6.3 runs the **full** sharded E2E suite in a Cua Space under default env, Task 6.4 verifies the kill switch via `AIDEN_E2E_DESIGN_LIVE_OFF_ALL=1` with a positive control, Task 6.5 runs all darwin host specs including Meta shortcuts, Task 6.7 measures isolated interleaved N ≥ 5 startup timings from `session-started` vs `AIDEN_DESIGN_LIVE=0` (stopping to investigate on breach), hosted macOS E2E must be green before merge after the hold lifts, and `AIDEN_DESIGN_LIVE=0` provides an immediate kill switch (S380). |
| 2 | **One-time prompt-cache miss on pre-launch design chats.** Every pre-launch design chat whose earlier turns ran under v1 gets a new `aiden.design-canvas` extension `systemPrompt` (`llm-client.ts:3346`, v1 → live/limited) and, if it entered design mode mid-reply, one appended `DESIGN_MODE_SECTION` via `withDesignModeSection` (S381). | One miss per pre-launch design chat is expected and unavoidable when v1 prompt text is retired. To ensure existing v2 chats suffer zero misses, Task 0.4 captures `d68d9c161`'s four prompt strings before editing, Task 2.6 asserts byte equality against that dump, and `withDesignModeSection` returns `messages` unchanged on every subsequent matching turn (`turn.test.ts` + `prompt-prefix-stability.test.ts`). |
| 3 | **Silent breakage of `AIDEN_EXPERIMENTAL_DESIGN_LIVE=0` in developers' shells or scripts.** | Retiring the experimental flag matches v1's launch (`AIDEN_EXPERIMENTAL_DESIGN_MODE` → `AIDEN_DESIGN_MODE`). `feature-flags.test.ts` pins the contract, `scripts/design-md-packaged-acceptance.mjs` and all E2E specs drop the old var, and `docs/design-mode.md` states plainly that `AIDEN_EXPERIMENTAL_DESIGN_LIVE` no longer does anything. |
| 4 | **Loss of page-claiming/retraction or post-merge size-cap test coverage when trimming v1 tests, or regressions loading older v3 canvases with `removedPagePaths`.** | Task 3.1 migrates all claiming, lazy-claim, retraction, move-race, `pendingEntry`, and `titleFollow` tests in `written-pages.test.ts` to routes, ports `store.test.ts:236–253` (post-merge `tooLarge` guard) to `removedAppRoutes`, and adds a `schema.test.ts` test verifying stored v3 files carrying legacy `removedPagePaths` parse cleanly and drop the field on save. |
| 5 | **Onboarding tile overflow at narrow widths (600 px / 390 px), popover overlapping either route frame, or Reduce Motion failure.** | Description is concise and validated by `guided-setup.spec.ts`'s narrow-width bounds check under Reduce Motion (Task 5.4); art uses only `oa-anim-*` classes, soft fill with zero coloured outlines, and a popover seated strictly right of `/pricing` and below `/pricing-v2`, verified visually with one-off light, dark, and theme-preset PR screenshots. |
| 6 | **Packaged-build DESIGN.md or startup regression under production runtime profile.** | Task 6.6 builds `npm run package` on the macOS host and runs both `npm run test:design-md:packaged` (with default env, no experimental flag) and `npm run test:e2e:diagnostics:packaged` against the built `.app`, recording any host-prerequisite deferral honestly rather than marking passed. |
| 7 | **Non-macOS/Linux (`win32` / `other`) capability claims.** | `DesignAppServers.available()` and `hostPlatformCapabilities().backgroundJobs` gate dev servers, `design_app`, `design_inspect`, and page-file actions to macOS and Linux; `visibleOnboardingFeatures` switches the Design Mode tile to its non-live description when `platform === "other"` or `designLive === false` (tested end-to-end in `onboarding-bots-step.test.tsx`). |

---

## Open questions

Each has the answer this plan uses; the owner or reviewer may override before build:

1. **Keep `AIDEN_DESIGN_LIVE=0` as a kill switch, or remove `designLive` completely?** *Keep `AIDEN_DESIGN_LIVE=0` and retire `AIDEN_EXPERIMENTAL_DESIGN_LIVE` (S380).* Mirrors v1's `AIDEN_DESIGN_MODE=0`, preserves emergency rollback for startup Chromium/default-session hooks, keeps stored-frame degradation working, and keeps Phase 7 size M.
2. **Delete v1 `design/*.html` auto-placement in both flag states?** *Yes (S381, S382).* Matches §5.4 and S114 ("flag off keeps v1's HTML method until Phase 7 deletes it"); manually placed `file` frames (`Add ▸ File…`) remain supported.
3. **Delete `removedPagePaths` or keep it as dead bookkeeping?** *Delete it with tolerant parsing (S382).* Follows the owner's standing pre-1.0 rule (delete old shapes, no migrations); `parseDesignCanvas` already ignores unknown top-level keys so old v3 files load cleanly and drop the field on save.
4. **Swap `DesignModeArt` illustration when `designLive` is off?** *No (S383).* Only the tile description adapts via `visibleOnboardingFeatures`; `DesignModeArt` stays on the standard `ArtProps` interface used by all 40 tiles.

---

## As built

Built locally on branch `t3/design-mode-v2-p7` (2026-11-30, unpushed during the release hold; stacked on final local `t3/design-mode-v2-p5c` at `7505e40d0`).

### Commits (local on `t3/design-mode-v2-p7`)

1. `db73cf4a4` — Initial Phase 7 plan.
2. `00489ce86`, `02fa1d087`, `b3392df59` — Plan Revisions 2–4 (Opus plan reviews rounds 1–3; round 3 verdict READY).
3. `70f45541d` — Task 0.1: Merge local `t3/design-mode-v2-p5c` (`af569de11`); resolved `docs/plans/README.md` by union.
4. `31785431e` — Task 1 (S380): Turn `designLiveEnabled()` on by default with `DESIGN_LIVE_KILL_SWITCH = "AIDEN_DESIGN_LIVE"`; retire `AIDEN_EXPERIMENTAL_DESIGN_LIVE`.
5. `cf061da66` — Task 2 (S381): Remove v1 HTML mockup skill & prompt paths (`HTML_METHOD`, `COMMENTS_ARRIVE`, `AIDEN_DESIGN_SKILL_LIVE`, `aidenDesignSkill`, `DESIGN_MODE_PROMPT_SECTION`, `flagOnSection`, `"v1"` mode).
6. `82c471a38` — Task 3 (S382): Remove v1 HTML auto-placement, `WrittenPageInspector.removed`, and write-only `removedPagePaths` / `shownPagePaths` / `withRemovedPagePaths` / HTML `undone` plumbing while keeping manual `file` frames, `isDesignHtmlPath`, edit-time `writtenPageInspector`, and tolerant v3 parsing.
7. `432c87c1c` — Merge updated local `t3/design-mode-v2-p5c` (`0895d6cfe`, 5c code review round 2).
8. `70f0220af` — Task 4 (S383): Redraw onboarding Design Mode tile and `DesignModeArt` (`mint` tint, live route frames `/pricing` and `/pricing-v2`, `Vite · :5173`, unobstructed `PlanCard` / `Ask Aiden` popover), thread `capabilities.designLive` through `OnboardingFlow` → `visibleOnboardingFeatures`, update `scripts/ci-e2e-spec-map.json`.
9. `0ee452a70` — Task 5 (S385): Switch all 12 live E2E specs and `scripts/design-md-packaged-acceptance.mjs` to default-on env, replace `AIDEN_E2E_DESIGN_LIVE_ALL` / `LIVE_ON` with `AIDEN_E2E_DESIGN_LIVE_OFF_ALL` / `LIVE_OFF` (converting all 9 per-feature flag-off checks), add kill-switch positive control in `design-mode.spec.ts`, delete retired v1 auto-placement test in `design-canvas.spec.ts`, add Design Mode to `guided-setup.spec.ts`'s narrow-width loop.
10. `1b08388f8` — Merge final local `t3/design-mode-v2-p5c` (`7505e40d0`, 5c code review round 3, zero conflicts).
11. `357d06b37` — Task 4 polish (from visual inspection of AFTER screenshots): tightened `DesignModeArt` horizontal geometry (`width: 174`, `left: 78` chip, `68`/`76` frames, `left: 80, width: 76` popover) so `Vite · :5173`, `PlanCard`, and `Ask Aiden` render completely unclipped inside the real narrow 1-column bento tile while remaining strictly clear of `/pricing` and `/pricing-v2`.
12. `ccfa43aa9` — Task 7 (S384, S386): User docs, analytics docs, spec Phase 7 amendments, plan index, `.memory/design-mode.md`, production comment sweep, and initial `As built`.
13. *(Round-1 review polish commit)* — Addressed all minors and nits from both round-1 code reviews (main `0B/0M/2m/4n`, UI `0B/0M/1m/4n`): tightened `DesignModeArt` to fit even the `761–800 px` 3-column band (`cardWidth` 136.3 px at 761 px, right edges ≤ 133 px), raised 6.5 px labels to 7 px, dropped duplicate inspector background/shadow (inherited from `ArtWindow raised`), matched canvas height `250` to sibling tiles, added `780 px` + art right-edge bounds check to `guided-setup.spec.ts`, fixed S381 spec wording (`AIDEN_DESIGN_SKILL` / `designModePromptSection`), swept leftover flag comments (`composer.tsx`, `design-app.ts`, `app-frame-guard.ts`), replaced `fixtures.ts` line number in `design-live-styles.spec.ts`, inlined `shownUndoKeys` and renamed `undonePages` → `undoneRoutes` in `use-design-canvas.ts`, restored `(Ctrl+Shift+C off a Mac)` in `PRODUCT.md`, and recorded `test:e2e:diagnostics:packaged` as an open pre-merge item.

### Prompt-section byte-equality check (Task 0.4 / Task 2.6, S381)

Verified exact byte-for-byte equality (`assert.equal`) between rebuilt Task 2 exports and the pre-Task-2 baseline dumped from `70f45541d` (matching `d68d9c161`):
- `LIVE_DESIGN_MODE_PROMPT_SECTION`: **4,156 chars** — identical.
- `LIMITED_DESIGN_MODE_PROMPT_SECTION`: **3,020 chars** — identical.
- `designModePromptSection(true, "live")`: **4,524 chars** — identical.
- `designModePromptSection(true, "limited")`: **3,388 chars** — identical.

Baseline scratchpad JSON deleted after verification.

### Deviations by task

- **Task 4 (`DesignModeArt` horizontal crop & height):** Visual inspection of the first AFTER onboarding screenshots at `1200×860` showed the rendered 1-column bento card is `174 px` wide (`357d06b37`), and round-1 UI review flagged the `761–800 px` 3-column band (`cardWidth` 136.3–142.7 px) and bottom-edge mask. Tightened horizontal coordinates so all labelled content sits inside `x ≤ 133 px` (`left: 4`, status chip `left: 62`, `/pricing` `left: 4, width: 57`, `/pricing-v2` `left: 65, width: 64`, inspector `left: 65, width: 64`), raised all 6.5 px labels to the 7 px kit minimum, set canvas `height: 250` to match sibling tiles under the fade mask, and added `780 px` + art right-edge bounds assertions to `guided-setup.spec.ts`.
- **Verification #3 (`npx tsc --noEmit -p main/tsconfig.json`):** As noted in Phase 5c's `As built` and `docs/plans/README.md` (B23), `main/tsconfig.json` is load-bearing for esbuild and emits pre-existing TS6059 (`renderer/shared/*` outside `rootDir: main`). Root `NODE_OPTIONS=--max-old-space-size=8192 npx tsc --noEmit -p .` (which checks all of `main/` and `renderer/`) and `npx tsc --noEmit -p tests/e2e/tsconfig.json` both passed with 0 errors.
- **CLI tests `TMPDIR` on macOS:** The agent sandbox's `TMPDIR` path exceeds macOS's 104-byte Unix domain socket limit (`serve.sock` `ENOENT` on `chmod`); ran `TMPDIR=/tmp npm --prefix packages/cli test` to exercise all CLI suites cleanly.

### Desktop-only boundary & verification results

- **Desktop-only boundary:** `git diff t3/design-mode-v2-p5c -- protocol/ 'main/services/aiden-remote*' renderer/shared/visible-chat-projection.ts ios/ android/ packages/cli/src/ main/services/analytics/` → empty (0 files).
- **Focused unit suites (Verification #1):**
  - Core design-canvas 12 suites: **579 passed, 0 failed**.
  - ACP / on-demand / prompt-prefix / analytics 6 suites: **185 passed, 0 failed** (3 pre-existing `todo`).
- **Onboarding, studio-foundation, & design-mode suites (Verification #2):**
  - `npm run test:onboarding`: **86 passed, 0 failed**.
  - `npm run test:studio-foundation`: **97 passed, 0 failed**.
  - `npm run test:design-mode`: **3,235 passed, 1 failed (flake), 4 skipped (Linux-only)**; rerun of `main/services/design-canvas/app-server/app-server-process.test.ts` passed **15/15**.
- **Static checks (Verification #3):**
  - `NODE_OPTIONS=--max-old-space-size=8192 npx tsc --noEmit -p .`: **pass (0 errors)**.
  - `npx tsc --noEmit -p tests/e2e/tsconfig.json`: **pass (0 errors)**.
  - `npm run lint`: **pass (0 errors/warnings)**.
  - `npm run check:aiden-rules`: **pass** (111 allowlist entries, 8 inline allowances).
  - `npm run test:ci-policy`: **132 passed, 0 failed**.
- **Full `npm run test` (Verification #4, all 4 CI lanes + all 8 preserved modes across 1,764 files):**
  - `core-git` (509 files): **7,007 passed, 0 failed, 10 skipped** (`184.7s`).
  - `renderer-other` (665 files): **6,919 passed, 0 failed, 1 skipped** (`123.4s`).
  - `macos` (24 files): **527 passed, 0 failed, 1 skipped** (`113.1s`).
  - `runtime-subagents` (483 files): **7,337 passed, 2 skipped, 3 pre-existing `todo`, 5 failed** (`326.3s`): 3 from `main/services/bot-runtime/bot-execution.test.ts` (timed out under concurrent Space CPU load; clean rerun passed **100%**, all 92 tests in `10s`), plus 2 pre-existing macOS host-environment failures unrelated to design mode (`main/services/mcp-failure-diagnostics.test.ts:142` `EPIPE` race classified as `'network'` vs `'stdio-exit'`; `main/services/bot-computers/guest-driver-install.test.ts:330` `guestDriverSuspendScript` iterating `codesign -d -v` over all user PIDs exceeding its 20 s timeout on the owner's Mac). **0 design-mode failures across all 21,790+ unit tests.**
  - All 8 preserved modes: `browser` (**311 passed, 0 failed**), `generative-ui-chromium` (**548 unit + 2 vendor + 23 Chromium passed**, `24.9s`), `terminal-coverage` (**54 passed, 100%/97.55% coverage**, `1.6s`), `ios-release-policy` (**20 Ruby + 33 Node passed**, `0.6s`), `worktree-remover-native` (**pass**, `0.6s`), `subagent-file-mutator-native` (**pass**, `0.7s`), `computer-use-rust-native` (**42 passed + fmt + clippy**, `3.4s`), `cli-package` (**376 passed, 0 failed, 3 skipped**, `146.6s`).
- **CLI build & tests (Task 6.1):**
  - `npm --prefix packages/cli ci && npm run cli:build`: **pass** (`Built dist/app (307 files, 28.5 MiB)`).
  - `TMPDIR=/tmp npm --prefix packages/cli test`: **375 passed, 3 skipped, 1 failed (flake)**; single rerun of `packages/cli/tests/parity.test.mjs` (`durable CLI Bots can message each other`) passed **1/1** (`23.2 s`).
- **Electron E2E — Cua Space `local:aiden-p7-e2e` (Tasks 5.5, 6.2, 6.3, 6.4):**
  - Task 5.5 Batch 1 (6 live specs: `design-app-server`, `design-app-status`, `design-live-frames`, `design-live-routes`, `design-live-viewports`, `design-mock-app`): **31 passed, 1 flaky (`design-app-status.spec.ts:284`), 1 failed (`design-app-status.spec.ts:230`)** during concurrent host CPU saturation; clean single rerun of `tests/e2e/design-app-status.spec.ts` passed **9/9 (1.8m, 0 flakes)**.
  - Task 5.5 Batch 2 (6 live specs: `design-live-inspect`, `design-live-feedback`, `design-live-board-tools`, `design-live-consistency`, `design-live-styles`, `design-live-directions`): **28 passed (12.7m, 0 failed, 0 flakes)**.
  - Task 6.2 Fast E2E gate (10 specs: `accessibility`, `studio-foundation`, `design-mode`, `design-canvas`, `design-containment`, `inline-visuals`, `live-app-control`, `browser`, `browser-grab`, `browser-lifecycle`): **66 passed, 1 flaky (`browser-lifecycle.spec.ts:479`), 1 failed (`browser-grab.spec.ts:388`)** while concurrent host `run-ci-tests` saturated CPU (`19.9m`); clean single rerun of `tests/e2e/browser-grab.spec.ts` on an idle host passed **3/3 (24.4s, 0 flakes)**.
  - Task 6.3 Full sharded Electron E2E (`--shard=1/4`..`4/4`, default env):
    - Shard 1/4 (`17.6m`): **118 passed, 1 skipped (`bot-computer-tab` darwin-only), 0 flaky, 2 failed** — both failures are standalone hidden-window (`show: false`) native-Electron browser-service specs (`tests/e2e/bot-browser.spec.ts:22` and `tests/e2e/bot-sign-in.spec.ts:75`, zero design-mode imports) hitting Cua Space's Linux-arm64 Chromium `seccomp-bpf` (`sigsys_handlers.cc` syscall `0x79`/`0x7b`); artifacts in `test-results/p7-shard-1`. Both verified directly on the macOS host (`3 passed (16.6s)`). **0 failures and 0 flakes across all 118 full Aiden Electron app tests in Shard 1/4.**
    - Shard 2/4 (`21.4m`): **95 passed, 0 skipped, 0 flaky, 2 failed** — both failures (`tests/e2e/chat-top-bar.spec.ts:155` and `:342`, managed worktree creation) hit gVisor's synthetic filesystem `fs.statfs()` `WorktreeCapacityUnavailableError` (`"Disk capacity could not be verified"`) inside the Cua Space (`runtime: "gvisor"`); artifacts in `test-results/p7-shard-2`. **0 failures and 0 flakes across all 95 other tests in Shard 2/4** (including `design-app-server`, `design-app-status` 9/9, `design-canvas` 10/10, `design-containment` 2/2).
    - Shard 3/4 (`28.2m`): **102 passed, 7 skipped (darwin-only `environment-devices-*` / `guided-setup`), 0 flaky, 1 failed** — the sole failure (`tests/e2e/follow-through-lifecycle.spec.ts:86`, `git:createWorktree`) hit the same gVisor `fs.statfs()` `WorktreeCapacityUnavailableError` (`"Disk capacity could not be verified"`); artifacts in `test-results/p7-shard-3`. **0 failures and 0 flakes across all 102 other tests in Shard 3/4** (including every `design-live-*`, `design-mock-app`, `design-mode`, `guided-setup`, `inline-visuals`, and `inbox-sidebar` spec on attempt 1).
    - Shard 4/4 (`15.3m`): **102 passed, 3 skipped (darwin-only `keep-going-goals-computer-use` / `settings-simulator-ssh-hosts` / `settings-unification`), 0 flaky, 1 failed** — the sole failure (`tests/e2e/worktree-folder-deleted.spec.ts:15`, managed worktree creation) hit the same gVisor `fs.statfs()` `WorktreeCapacityUnavailableError` (`"Aiden couldn't create the new worktree. Disk capacity could not be verified."`); artifacts in `test-results/p7-shard-4`. **0 failures and 0 flakes across all 102 other tests in Shard 4/4.**
    - **Shards 1–4 total:** **417 passed, 11 skipped (darwin-only, covered by Task 6.5 on the macOS host), 0 flaky, 6 gVisor Space-only failures** (2 standalone `show: false` Chromium seccomp failures verified **3/3** on the macOS host + 4 gVisor `fs.statfs()` managed-worktree capacity failures; **0 real Aiden or design-mode regressions, 0 flakes**). Custom Space `local:aiden-p7-e2e` deleted after completion.
  - Task 6.4 Kill-switch pass (`AIDEN_E2E_DESIGN_LIVE_OFF_ALL=1`, `CI=1`, `--fail-on-flaky-tests` on `design-mode`, `design-canvas`, `design-containment`): **15 passed (4.4m, 0 failed, 0 flakes)**, including `design-mode.spec.ts`'s positive control (`Inspect` and `Live app:` chip count `0`).
- **Electron E2E — macOS host darwin specs (Task 6.5):**
  - Part 1 (`guided-setup`, `design-live-board-tools`, `design-live-viewports`, `settings-unification`): **35 passed (4.9m, 0 flakes)**; re-ran `guided-setup.spec.ts` after `357d06b37` art layout polish: **12 passed (48.8s, 0 flakes)**.
  - Part 2 (`bots-persistence`, `environment-devices-*`, `keep-going-goals-computer-use`, `settings-simulator-ssh-hosts`): **8 passed, 2 skipped (1.2m, 0 flakes)**.
  - Optional darwin spot check (`design-live-frames.spec.ts -g "two routes run live"`): **1 passed (21.7s)**.
- **Packaged acceptance on macOS host (Task 6.6):**
  - `npm run package` + `npm run package:verify`: **pass** (`Verified hardened macOS package: release/development/mac-arm64/Aiden Agent.app`, vendored `cua-driver 0.36.0` and `Lume 0.6.1`, built both Swift helpers).
  - `npm run test:design-md:packaged -- "release/development/mac-arm64/Aiden Agent.app"` (default production flags, no experimental env var): **pass** (`Verified the packaged DESIGN.md linter: 0 errors, 0 warnings, 8 sections.`).
  - `npm run test:e2e:diagnostics:packaged -- "release/development/mac-arm64/Aiden Agent.app"`: **OPEN PRE-MERGE ITEM (deferred, not passed)** — packaged app launched cleanly under `production` profile with `--enable-blink-features=BlockingFocusWithoutUserActivation` active and recorded `session-started` / `electron-ready` / `renderer-ready`, then blocked on `osascript` driving `"System Events"` to click the native `"Enable until restart"` sheet because the non-interactive agent terminal lacks macOS Automation/Accessibility permission (exact host prerequisite noted in Task 6.6). **Action before merge:** run `npm run test:e2e:diagnostics:packaged -- "release/development/mac-arm64/Aiden Agent.app"` from an Automation/Accessibility-authorized macOS terminal and list it as an open checklist item in the PR description until it passes.
- **Startup-timing comparison on macOS host (Task 6.7, S387):** **pass (`TIMING_OK`)** on `release/development/mac-arm64/Aiden Agent.app` (`AIDEN_RUNTIME_PROFILE=production`, `AIDEN_ANALYTICS=0`, isolated temp `HOME`/`XDG_*`/`--user-data-dir`/`AIDEN_CONFIG_DIR`, allowlisted env, 1 discarded warm-up launch [`160 / 539 / 864 ms`], then N = 5 interleaved `A, B, A, B, …` pairs, full `ps -A -o pid=,ppid=,comm=` descendant walk before exit):
  - **A (default, `designLive` on):**
    - `session-started → electron-ready`: `166, 168, 152, 148, 172` ms (median **166 ms**)
    - `session-started → renderer-ready`: `531, 522, 518, 498, 587` ms (median **522 ms**)
    - `session-started → startup-reconciled`: `810, 784, 768, 732, 862` ms (median **784 ms**)
    - `vite`/`node` descendants on all 5 A runs: **0** (6 Electron/helper descendants each)
  - **B (`AIDEN_DESIGN_LIVE=0` kill switch):**
    - `session-started → electron-ready`: `156, 154, 168, 160, 170` ms (median **160 ms**)
    - `session-started → renderer-ready`: `515, 521, 536, 510, 553` ms (median **521 ms**)
    - `session-started → startup-reconciled`: `768, 764, 793, 766, 798` ms (median **768 ms**)
    - `vite`/`node` descendants on all 5 B runs: **0**
  - **Median `renderer-ready` delta (A − B):** **+1 ms (+0.19%)**, well within `max(+50 ms, +10%)` (**52.1 ms**). Scratchpad script deleted after recording.

### Recorded flakes (per `AGENTS.md`)

1. `main/services/design-canvas/app-server/app-server-process.test.ts:188` — `assert.ok(listening.length > 0)` failed once during the 3,240-test parallel `npm run test:design-mode` run under load; single rerun of `app-server-process.test.ts` passed **15/15**.
2. `packages/cli/tests/parity.test.mjs:2480` (`durable CLI Bots can message each other`) — timed out at 29.6 s under concurrent host CPU load (`Pong` already in ledger); single rerun passed **1/1** (`23.2 s`).
3. `tests/e2e/design-app-status.spec.ts:230` (`a crashing app shows Crashed…`) and `:284` (`the Connect list leaves out Aiden's own processes…`) — timed out at 90 s (`:230`, both attempt 1 and retry #1) and `toHaveCount(1)` 2 s timeout on attempt 1 (`:284`, passed on retry #1) in `task-800` while host CPU was saturated by parallel `eslint` + CLI tests (artifacts under `test-results/cua-space-aiden-p7-e2e`). Clean single rerun of `design-app-status.spec.ts` with idle host CPU passed **9/9 (1.8m, 0 flakes)**.
4. `tests/e2e/browser-grab.spec.ts:388` (`shortcut, unstoppable Escape, Shift+Click multi-grab, DevTools-open capture…`) and `tests/e2e/browser-lifecycle.spec.ts:479` (`current native crash during a subsequent held main-frame response still recovers after an unrelated global stop`) — failed/timed out on `guest.isDevToolsOpened()` 10 s poll / 90 s test timeout in Task 6.2 (`task-1623`) while concurrent host `run-ci-tests` saturated CPU (artifacts under `test-results/cua-space-aiden-p7-e2e`). `browser-lifecycle.spec.ts:479` passed on retry #1; clean single rerun of `tests/e2e/browser-grab.spec.ts` on an idle host passed **3/3 (24.4s, 0 flakes)**.
5. `main/services/bot-runtime/bot-execution.test.ts` (3 tests timed out under concurrent Space CPU load during the `runtime-subagents` lane of `npm run test`) — clean single rerun on an idle host passed **92/92** (`10s`).

### Onboarding Design Mode PR screenshots (before & after)

Captured under reduced motion (Light, Dark, Berry preset):
- Before (`432c87c1c`, off-screen in `local:aiden-p7-e2e` at `1200×860` under `--force-prefers-reduced-motion=reduce`):
  - `onboarding-design-mode-before-light.png`
  - `onboarding-design-mode-before-dark.png`
  - `onboarding-design-mode-before-berry.png`
- After (round-1 polish, captured on macOS host Electron app at `1200×860` and `780×800` under `reducedMotion: "reduce"` — `● Vite · :5173`, `/pricing`, `/pricing-v2`, `PlanCard`, and `Ask Aiden` all unclipped at `7 px`, canvas `height: 250` fading seamlessly under the mask, unobstructed, zero decorative coloured outlines, high contrast across all three themes):
  - `onboarding-design-mode-after-light.png`
  - `onboarding-design-mode-after-dark.png`
  - `onboarding-design-mode-after-berry.png`
  - `onboarding-design-mode-after-780-light.png` (narrow 3-column check)
