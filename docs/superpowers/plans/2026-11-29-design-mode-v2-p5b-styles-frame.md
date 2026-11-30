# Design mode v2 — Phase 5b: The Styles frame — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

> **Revision 1 (2026-11-29).** First draft. It plans the [Phase 5 plan](2026-11-29-design-mode-v2-p5-explore-consistency.md)'s 5b outline (S235–S243) in full. It was written against three trees: `origin/t3/design-mode-v2-p5` at `fa902293c` (5a's first half: the token core, code drift, typography parts, tokens on `designCanvas:designSystem`, the page cores and their parsers, the consistency merge); `origin/t3/design-mode-v2-p4c` at `918ffc782` (4a, 4b and 4c built, PRs #1014–#1016), which 5a merges before its second half; and 5a's plan for the parts not built yet (the token store, the chip kinds, the bridge wiring). Every place 5b leans on unbuilt 5a code is marked **(5a)** and listed under [Dependencies on 5a](#dependencies-on-5a). The code shows the outline is wrong or open in eight places; each decision below says what it amends. 5b keeps to its nine reserved numbers, S235–S243. No decision past S243 was needed; a review that needs more asks for numbers after S268 rather than taking them.

> **Revision 2 (2026-11-29).** Answers Gemini's round 1 review (REVISE: 3 blockers, 11 majors, 6 minors), each finding checked against `origin/t3/design-mode-v2-p4c` `e6fef0246` and the 5a tree. All twenty held up and are fixed here. The decisions stay S235–S243, rewritten in place; no S315–S324 number was needed. In short:
> - **The watcher** pins folders the way 4b does: Linux watches `/proc/self/fd/N` from `linuxPinFolder`; macOS opens with `O_NOFOLLOW_ANY` alone, never with `O_NOFOLLOW` (`EINVAL`), and checks the inode before and after the watch starts (S238, B1).
> - **Its cleanup** works for several callbacks per window. `whenSenderResets` keeps a set of callbacks per sender, and design mode off, chat delete, chat moves and quit clear watches from the services that own those events (S238, B3).
> - **Font families** go through a new strict `safeStylesFontFamily`, which refuses anything that isn't letters, digits, spaces, `_`, `.` or `-`. `cssFontFamilies` quotes anything, so it isn't used (S236, B2).
> - **Frame rules.** A per-axis minimum box. The one-per-page rule holds on every real path (⌘D duplicate, `canvas_duplicate`, moving pages, parsing), and the canvas has no paste. `canvas_read` keeps the summary's base fields. The Layers tab and the kind names are covered too (S235, M1–M4).
> - **Turn wiring.** The draft probe has one 10 s deadline, its dependencies and the post-slot origin re-check. After a draft, the Styles frame is placed through `turn-wiring.ts` with the written-page guards (S240, S241, M5, M6).
> - **Renderer plumbing:** node context fields, composer focus, Enter and Esc, root validation (S239, S242, M7).
> - **Watcher gaps:** link targets, missing override folders, failures after a watch has started, and 5a's cache keys (S238, M8).
> - **Swatches and status text.** A checker pattern built from existing tokens, `shadow-control` on swatches, and shared status words (S236, M9).
> - **Lint and prose:** unresolved component values, and where `ProseBlock` is defined (S237, M10).
> - **The fixture's font** is `sans-serif`, because Inter isn't installed in the Space (M11).
> - **The minors:** lanes, draft-target validation, the skill wording, prose edge cases, spec-map prefixes and the component token path (m1–m6).
>
> The per-finding response is in the orchestrator's scratchpad as `review-p5b-plan-response.md`.

> **Revision 3 (2026-11-29).** Answers Gemini's round 2 review (REVISE: 0 blockers, 7 majors, 5 minors). Every finding was checked against `origin/t3/design-mode-v2-p5` `1630c824c` (now merged into this branch, with 4b and 4c through `e6fef0246`) and 4b's new head `7ecb144d9` (S314). All 12 held up and are fixed. No new decision number was needed. The response is `review-p5b-plan-2-response.md`. In short:
> - **Window resets** keep one callback per key per sender, so `designCanvas:view`'s repeated reports replace their callback instead of piling up. A new `senderOf` dep gives the handler the sender that the opaque `Event` hides (S238, M1).
> - **Pins** share one `WatchedFolderPin` shape with an optional `verifyAfter`, so macOS's second `stillAt` runs after the watch starts. On Linux, 4b's throwing `linuxPinFolder` is wrapped, and its race codes refuse a folder (S238, M2).
> - **Flag off,** `frameIn` refuses Styles frames, so no flag-off tool can touch one, and `placeStylesFrame` takes a `title` (S235, M3).
> - **Stacking** is rewritten for the merged 5a. Task 5 waits for 4b's `7ecb144d9`, and D1–D4 are marked built, with D9 and D10 added (M4).
> - **Typography's font family** has three states: ok, refused and none (S236, M5).
> - **E2E case D** proves the live draft source with runtime-only `:root` rules that the on-disk scan can't see (M6).
> - **`moveFramesToPage`** tracks app roots on the target page, drops kept frames' `groupId`, and leaves their comments where they are. `canvas_update_frame` refuses the whole move (S235, M7).
> - **The minors:** per-axis clamps in `placeFrame` and `canvas_place_frame`; `designStylesPlaceable` also excludes the assistant and an excluded `canvas_place_frame`; Task 10's run list and dep types; the `--font-sans: Inter` example; the root `.aiden` event; and renumbered risks and E2E cases (m1–m5).
> - **Also found while checking:**
>   - 5a as built keeps no DESIGN.md reply cache: each hook asks once per activation. So `invalidateDesignSystemReads(appRoot)` re-asks the active hooks and drops their cached sets (D1).
>   - `confinedFolder` now answers `{refused, config}`, and S238 maps each refusal (D9).

> **Revision 4 (2026-11-29).** Answers Gemini's round 3 review (REVISE: 0 blockers, 2 majors, 4 minors), checked against this branch at `3cca96095` and 4b's new head `6b90020a9` (S325). All six held up and are fixed. No new decision number was needed. The response is `review-p5b-plan-3-response.md`.
> - **Nearer folders.** S238 now watches the lookup path whenever no `canvas.json` override is in force, not only while the file is missing, so a nearer `DESIGN.md` shadows a parent's. `locateDesignMd`'s found answer gains `searched` (M1).
> - **Exiting design mode.** `design_mode {action: "exit"}` clears the chat's watches through a new `createDesignModeExit`. `designMdWatcher` is declared above `designCanvasChatCleanup` in `main.ts`, with a lazy closure, so there's no temporal-dead-zone error (M2).
> - **The minors:**
>   - flag-off `canvas_remove_frame` naming, `endOf` and `pagesAnswer`;
>   - ready token sets record their `appRoot`, and `designMd` becomes a `let`;
>   - a missing `.aiden/` in the refusal mapping;
>   - the task-list fixes (m1–m4).

**Goal:** a Styles frame on the design canvas, behind `AIDEN_EXPERIMENTAL_DESIGN_LIVE`:
- **A new frame kind, `styles`.** Add ▸ Styles frame (or Aiden's `canvas_place_frame {kind: "styles"}`) puts a native frame on the page that shows one app's `DESIGN.md`: colours with `light` and `dark` side by side, type levels set in their own fonts, radii and spacing drawn at size, component tokens, the Overview and Do's and Don'ts prose, and the lint findings.
- **It follows the file.** While a Styles frame is on screen, main watches its `DESIGN.md` (and the folders a missing one could appear in), and the frame redraws within a moment of a save.
- **Without a `DESIGN.md`** it shows the running app's CSS variables and a **Draft DESIGN.md** button that hands the job to Aiden as a chip.
- **Chips.** Pressing a swatch, a type level, a radius or a spacing box adds a chip ("Change colors.primary") for Aiden.
- **Drafts use the live app.** `design_system draft` also reads the running app's root CSS variables, and a draft that Aiden writes puts a Styles frame on the chat's page.
- **No new analytics.**

**Architecture:**
- **Shared pure code** in `renderer/shared/design-canvas/`:
  - `styles-frame.ts`: the frame's view model from a `designCanvas:designSystem` reply (colour groups and scheme pairs, type previews, lengths, components, prose blocks, findings), the CSS-variable snapshot model, and the one-per-page rule;
  - `schema.ts` gains the `styles` kind;
  - `element-chips.ts` gains the `token` and `draft` chip kinds on 5a's union.
- **Main:**
  - the lint worker reports a bounded `components` list, and the reader keeps the two prose sections' text (`design-md/prose.ts`);
  - `designCanvas:designSystem` adds `components` and `prose`;
  - `design-md/watcher.ts`: `DesignMdWatcher`, registered by `designCanvas:stylesWatch`, broadcasting `designCanvas:designSystemChanged`;
  - `styles-frames.ts`: one placer used by `designCanvas:placeStyles`, `canvas_place_frame` and the turn's settle;
  - `design-md/live-tokens.ts` and a token-only probe in `app-frames/app-inspect.ts`: the draft's second source.
- **The renderer:**
  - `renderer/design/nodes/styles-node.tsx`, registered in `nodes/registry.ts`;
  - `renderer/design/styles-frame-data.ts`: reads, re-reads on the broadcast, and the watch list;
  - `renderer/design/font-availability.ts`: a local width probe for "Not installed here";
  - Add ▸ Styles frame in `design-toolbar.tsx`.

**Tech Stack:** Electron 43.8.4 (`fs.watch`, `ipcMain.broadcast`), React 19.2.7, `@xyflow/react` 12.11.6, `@google/design.md` 0.4.0 (`/linter` only, in the worker), Radix through `renderer/components/ui.tsx`, sonner, TypeScript, `tsx --test`, happy-dom, Playwright Electron in a Cua Space.

**Spec:** [`docs/superpowers/specs/2026-11-23-design-mode-live-app-design.md`](../specs/2026-11-23-design-mode-live-app-design.md). This plan uses:
- §6.6.3 (the Styles frame);
- §6.9 (DESIGN.md: lookup, "when there isn't one", the draft's sources);
- §6.5's `canvas_place_frame` and `canvas_read`;
- §6.10 (no new event);
- §8's Phase 5 row, as split by S213;
- S11, S35, S36, S37, S38, S40, S41, S43, S70, S75, S77, S84, S110, S143, S145, S149, S168, S181, and 5a's S213–S234 and S253–S268;
- the outline S235–S243 it plans.

**Earlier plans:** [DM](2026-11-24-design-mode-v2-dm-design-md.md), [3a](2026-11-24-design-mode-v2-p3a-live-frames.md), [3b](2026-11-27-design-mode-v2-p3b-routes-skill.md), [4 (4a)](2026-11-29-design-mode-v2-p4-see-and-point.md), [4b](2026-11-29-design-mode-v2-p4b-feedback.md), [4c](2026-11-29-design-mode-v2-p4c-board-tools.md), [5 (5a)](2026-11-29-design-mode-v2-p5-explore-consistency.md).

**Stacking:**
- The branch is `t3/design-mode-v2-p5b`. It started at `origin/t3/design-mode-v2-p5` `fa902293c` (5a's first half). Revision 3 merged `origin/t3/design-mode-v2-p5` at `1630c824c`, so it now holds:
  - 4b and 4c through `e6fef0246` (merged into 5a at `16f246b8b`);
  - 5a's token store and bridge wiring (`f84084f5b`, `9c3b74c9d`), its consistency tab and chips (`c6b249e69`, `f746be99f`), and `design_inspect`'s token fields (`1630c824c`).
- **4b's S314 head isn't in 5a yet.** 4b moved to `7ecb144d9`, which reports save-watch failures, adds `designCanvas:appSaveWatchOff` and `designApp:saveWatchOff:get`, and changes `confinedFolder`'s answer (the D9 row). Task 5 uses `confinedFolder`, so Task 5 waits until `origin/t3/design-mode-v2-p5` contains `7ecb144d9`. If 5a hasn't merged it by then, the builder merges `origin/t3/design-mode-v2-p4b` into 5b directly (a merge, never a rebase).
- Before each task the builder merges `origin/t3/design-mode-v2-p5` again, and merges whenever it moves. Never rebase. Every conflict is resolved by union.
- Order:
  - Tasks 1–4 and 6–12 can be built on the current tree. Their 4b, 4c and 5a code is in: `item-names.ts`, `announce`, Copy as image, `app-tokens.ts`, `readFrameTokens`, the drift and consistency chips, and the token core.
  - Task 5 waits for `7ecb144d9` (above).
  - Task 13 needs 5a's `/tokens` fixture route, which isn't built yet (D10). Its case C waits for it; the other cases don't use it.
- 5c may run beside 5b (S213), within the three-to-four agent limit. 5b and 5c both add chip kinds and skill lines; the later merge keeps both (D7).

## Scope

**In (5b):**
- The `styles` frame kind: schema, parsing, the one-per-page rule, flag-off handling, copy and page-duplicate rules.
- Its placement: Add ▸ Styles frame, `designCanvas:placeStyles`, `canvas_place_frame {kind: "styles"}`, and `canvas_read`'s listing.
- What it shows: colours, typography with local font availability, radii, spacing, component tokens, the two prose sections, the findings, and every reader status.
- The worker's `components` list and the reader's prose, on `designCanvas:designSystem`.
- The watcher (S35), its IPC and broadcast, and the renderer's re-reads, including 5a's token store.
- The no-file state with the app's CSS variables, and **Draft DESIGN.md**.
- The `token` and `draft` chip kinds and their block entries.
- The draft's second source, the live app's root variables (S37).
- A Styles frame after a draft Aiden wrote (S37).
- The live skill's lines, a fixture `DESIGN.md`, E2E, docs, memory and spec amendments.

**Not in 5b:**
- **Motion previews.** 0.4.0 parses no `motion` group (S38). A `motion` key shows only as the linter's own `unknown-key` finding (S236).
- **Editing tokens in the frame.** The frame is read-only. Every change goes through Aiden by a chip, so it lands in the file with Aiden's normal approvals and `design_system lint`.
- **Writing files.** 5b writes no file of its own. `design_system draft` still returns text and never writes (S36); Aiden writes `DESIGN.md` with its file tools.
- **Component cards** and the Components section's `@file` links. They're Phase 6 (§6.7).
- **Web fonts.** The frame never fetches or loads a font (S236).
- **`file` frames and v1 design pages.** Unchanged (S214).
- **Explore directions and Adopt.** 5c (S244–S252).
- **Native clients and Remote.** Phones don't draw the canvas, and the new chips are ordinary text attachments (Task 14).
- **Onboarding.** Nothing changes until Phase 7 (S6).

## Feature flag

Everything sits behind `designLiveEnabled()` in main and `useAppCapabilities().designLive` in the renderer, as 4a–5a do.

With the flag off:
- the parser still keeps `styles` frames in the document, so turning the flag back on shows them again. The canvas doesn't draw them, the Layers tab doesn't list them, and fit, selection and Copy as image skip them. `canvas_read` strips them from the document before it describes the canvas, so no count, page list or remembered id includes them (S235). Find and Tidy up are flag-on tools (4c S190), so they need no flag-off case;
- there's no Add ▸ Styles frame, and `canvas_place_frame`'s `kind` enum, description and schema are byte-identical to today's;
- `designCanvas:placeStyles` and `designCanvas:stylesWatch` answer `{error: "unavailable"}`; the watch handler also clears that chat's watches;
- `designCanvas:designSystem` answers `unavailable`, as today (S41), so `components` and `prose` never leave main;
- the watcher watches nothing and broadcasts nothing;
- `design_system draft` (offered only with the flag on) is unchanged in flag-off builds because it isn't offered;
- no `token` or `draft` chips;
- the flag-off skill and prompt are byte-identical. `on-demand-tools.test.ts` and `prompt-prefix-stability.test.ts` pass unchanged.

## What exists today (checked against `fa902293c` and `918ffc782`; Revision 3 rechecked the rows it changes against `1630c824c` and 4b's `7ecb144d9`)

Line numbers drift as 5a lands. Task 0 rechecks each row with `rg -n`, and named symbols win over numbers.

| Area | Fact | Evidence |
|---|---|---|
| Frame kinds | `DesignFrameKind` has `file`, `artifact`, `image`, `note`, `group`, `text`, `shape`, `connector`, `stroke`, `frame` and `app`. `parseFrame` returns null for a kind not in `FRAME_KINDS`, and `parseDesignCanvas` counts it in `dropped` and keeps the rest of the document. The document is version 3; other versions are refused. `parseAppFields` (not exported) checks an app frame's `appRoot` with `isAppRoot` | `renderer/shared/design-canvas/schema.ts:29-40`, `:304`, `:337`, `:405`, `:444-449`, `:618-646`, `:716` |
| Live set | `DESIGN_LIVE_LIMIT = 6` live frames at `DESIGN_LIVE_MIN_ZOOM = 0.25`; `canBeLive` is `file`, `artifact` or `app` | `renderer/design/live-set-core.ts:8-20` |
| Node types | One React Flow node type per kind, defined once in `designNodeTypes` | `renderer/design/nodes/registry.ts:14-27`; `renderer/design/design-canvas.tsx:1608` |
| Person's app placement | `designCanvas:placeAppRoute` checks the flag, `pickerChat`, a known app root from `pickerApps(snapshot)`, `stillFraming`, resolves the page with `designTurnPages`, and inside one `store.update` answers `{already}` for the same app root and route on that page, or places with `placeFrame(…, createdBy: "person")`. `beforeWrite` re-checks `stillFraming`. Either way it then calls `pages.show(…)` and `deps.sendFocus(event, {chatId, pageId, frameIds, focusId, own: true})` | `main/handlers/design-canvas.ts:135-139`, `:811-924` |
| Aiden's placement | `createDesignCanvasTools(deps)` sets `appsOn = deps.designLive === true && deps.apps !== undefined` and `placedKinds = appsOn ? LIVE_PLACED_KINDS : PLACED_KINDS`. `canvas_place_frame` adds the app fields and `APP_PLACE_SENTENCE` only when `appsOn`; `placeAppFrame` handles `kind: "app"`, checking `appRoot` against `deps.apps.snapshot` | `main/services/design-canvas/canvas-tools.ts:152-155`, `:998-1000`, `:1239`, `:1538-1585` |
| `canvas_read` | Frames are summarized by `summarizeFrame` (`CanvasFrameSummary`), app fields at `:379-389`; `withAppLiveness` adds live state and errors | `renderer/shared/design-canvas/canvas-summary.ts:223`, `:344-389`; `canvas-tools.ts:1405`, `:1464` |
| Written pages | Aiden's written routes are placed during the turn by `placeWrittenPagesOnCanvas` and `placeWrittenAppRoutes`, then `focusDesignCanvas({pageId, frameIds})` | `main/services/design-canvas/written-pages.ts:478`, `:721`; `main/services/llm-client.ts:3348-3380` |
| Add menu | The toolbar's Add menu has Group, File…, Image… and, with the flag on, Page from app…, which reads `useDesignAppsSnapshot(chatId, …)` (`design-app-chip.tsx:122`) and is disabled with "No web app in this workspace" when the snapshot has no app. `DesignAddKind` is `note`, `group`, `file` or `image` | `renderer/design/design-toolbar.tsx:49`, `:125-135`, `:206-232` |
| Entering | An app frame is `entered` (double-click or Enter) before its page takes the pointer; it is inert otherwise (S75) | `renderer/design/nodes/app-node.tsx:534-557`, `:687-695`; `renderer/design/design-canvas.tsx:1737` |
| DESIGN.md read | `DesignMdReader.read(workspaceRoot, located, {report?, signal?})` resolves inside the workspace's real path, refuses credential targets, caps at 64 KiB, and reads through `readPinned` (`O_RDONLY | O_NOFOLLOW | O_NONBLOCK`, then a device-and-inode check after `realpath`). Results are cached by real path and content hash. `okState` keeps ≤ 300 tokens with typography `parts` (5a, S229), and section **names** only, folded by `canonicalSection` | `main/services/design-canvas/design-md/reader.ts:48-57`, `:131-160`, `:168-197`, `:226-395`; `design-md/sections.ts:6-15` |
| Lookup | `locateDesignMd(workspaceRoot, appRoot, config, {signal})` gives `{path, source}`, `{missing, searched}` or `{invalid}`. A `canvas.json` `apps[].designMd` override wins, then `foldersUp(appRoot)` up to `.`. A `DESIGN.md` that is a link is accepted when its target stays inside the workspace and isn't a credential file. `readCanvasConfig` parses `.aiden/canvas.json` | `design-md/locate.ts:26`, `:48`, `:99-147`; `main/services/design-canvas/canvas-config.ts:124`, `:148`, `:235` |
| Draft target | `design_system draft` aims at the override, else `joinRelative(root, "DESIGN.md")`; the `missing` reply of `designCanvas:designSystem` carries no target | `design-md/tool.ts:224-238`; `main/handlers/design-canvas.ts:1364-1400` |
| Section aliases | `DESIGN_MD_SECTION_ALIASES`: "Brand & Style" → Overview, "Layout & Spacing" → Layout, "Elevation" → Elevation & Depth. Do's and Don'ts has no alias | `design-md/sections.ts:6-10` |
| The IPC | `designCanvas:designSystem ({chatId, appRoot?})` answers `{status, appRoot, path?, hash?, tokens?, summary?, sections?, findings? (≤ 50)}` or `unavailable`. `report: false`; no event | `main/handlers/design-canvas.ts:219-228`, `:1350-1400`; `renderer/lib/ipc.ts` (`DesignSystemReply`) |
| Components | 0.4.0 keeps components in `state.components`, never in the symbol table. `lintResult` reads only `designSystem.symbolTable` and `.omitted`, so the worker reports no components (S266) | `design-md/lint-worker.ts:58`, `:71-92`; `design-md/lint-client.ts:21` |
| Draft | `designMdDraftFor(workspaceRoot, appRoot, signal)` drafts from `findWorkspaceDesignSystem` (colours and fonts); `DesignTokenSnapshot` already has `rounded?` and `spacing?`; `DESIGN_MD_DRAFT_MAX_BYTES` is 32 KiB | `design-md/draft.ts:18-27`, `:104-130`; `design-md/style-scan.ts:41-42`, `:655` |
| Draft tool | `design_system draft` calls `draftFor(workspaceRoot, root, signal)` and then `onDraft(target)` | `design-md/tool.ts:55-57`, `:151`, `:236-238` |
| Turn settle | `createDesignMdTurn` collects `onDraft` targets; `settle(delivered)` `lstat`s each and reports `design_md_drafted {source: "app"}` once per target that is a file at the turn's normal end (S43), then settles the offers | `design-md/turn.ts:26-72`, `:138-158`; `main/services/llm-client.ts:3128-3145` |
| Offers | S40's once-per-workspace-and-app-root offer: `DesignMdOffers` (`offerFor`, `settle`) over `OfferLog`'s HMAC keys, settled only when the turn ended normally | `design-md/offers.ts`; `main/services/design-canvas/offer-log.ts:30`; `main/services/design-canvas/main.ts:206`; `design-md/turn.ts:74-121` |
| v1 file watcher | `DesignFileWatcher` watches up to 50 workspace paths per chat for `file` and `image` frames (`designCanvas:watch`), 150 ms debounce, folders `realpath`ed inside the workspace, broadcasting `designCanvas:filesChanged`; paths with a dot segment are refused (`isDesignRelativePath`), so `.aiden/canvas.json` can't be watched through it | `main/services/design-canvas/watch.ts:29-51`, `:104-216`, `:316-330`; `main/handlers/design-canvas.ts:1408-1420`; `schema.ts:393-400`; `renderer/design/design-canvas.tsx:334-341` |
| 4b's save watcher | `DesignAppSaveWatcher` watches a running app's tree (recursive on macOS, per folder on Linux) and opens only while the app runs. Its `confinedFolder(workspaceReal, relative)` (not exported) `lstat`s every segment, refusing a link or a non-folder, then checks `realpath` equality | `main/services/design-canvas/app-frames/app-save-watch.ts:1-30`, `:97-125`, `:163-240`; `main/services/design-canvas/main.ts:412-424` |
| Race-safe folders | `openHeldFolder(dir)` opens `O_RDONLY | O_DIRECTORY | O_NOFOLLOW` only (no `O_NOFOLLOW_ANY`), and `stillAt(handle, dir)` checks the same inode at its own real path; neither is exported. `O_NOFOLLOW_ANY = 0x20000000` is macOS's, and the file's comment notes it can't be combined with `O_NOFOLLOW` (`EINVAL`). 4b's `linuxPinFolder(folder)` **is** exported: it opens `O_RDONLY | O_DIRECTORY | O_NOFOLLOW`, reads `/proc/self/fd/N`'s link, and returns `{watchPath: "/proc/self/fd/N", real, close()}`; 4b's walk checks `pinned.real` against the folder, watches `watchPath`, and closes the pin in `finally` (the inotify watch outlives the descriptor) | `app-server/app-page-files.ts:150-185`, `:206-211`; `app-frames/app-save-watch.ts:84-106` |
| Sender resets | `whenSenderResets(event, reset)` keeps a `WeakSet` of senders and **returns early** for a sender it has seen, so only the first callback per window is ever registered; `designCanvas:view` registers `views.unmountAll` first | `main/handlers/design-canvas-main.ts:34`, `:129-137`; `main/handlers/design-canvas.ts:583-590` |
| Chat lifecycle | Design mode off runs in `setDesignMode` (`deps.designGrants?.revokeChat`); delete ends in `releaseChatContext`; a workspace move in `moveEmptyToWorkspace` then `invalidateChatWorkspaceContext`; none passes through the design-canvas handlers. `createDesignChatCleanup({store, views, broadcast}).forgetChat` serves moves. Quit calls `designAppSaveWatcher.closeAll()` | `main/services/chat-application-service.ts:421`, `:463-467`, `:722`, `:864`, `:882`; `main/services/chat-application-service-main.ts:92-105`; `main/services/design-canvas/cleanup.ts`; `main/index.ts:476` |
| Minimum size | `designMinSize(kind)` returns one number used for both axes by `parseFrame`, `clampSize` (`placement.ts`), `applyNodeChanges`, `canvas_update_frame` and `DesignNodeResizer` (`minWidth = minHeight = minSize`) | `schema.ts:170-179`, `:632-633`, `:902`; `placement.ts:23`; `canvas-adapter-core.ts:183-184`; `canvas-tools.ts:1927-1928`; `nodes/frame-parts.tsx:15-37`, `:96-97` |
| Copy paths | The canvas has **no frame paste** (no ⌘C/⌘V of frames). Copies come from ⌘D (`duplicateFrames` in `canvas-adapter-core.ts`, which returns a `DesignCanvas`, then `design-canvas.tsx` selects the copies), `canvas_duplicate` (which reads `copied.copies.get(source.id)!`), and `duplicatePage`. `copyFrames` always copies onto `sources[0].pageId`. `moveFramesToPage` (used by `canvas_update_frame {page}`) moves frames between pages with no per-kind rule | `placement.ts:232-281`; `canvas-adapter-core.ts:291-303`; `design-canvas.tsx:1066-1071`; `canvas-tools.ts:1899-1913`, `:2562-2585`; `pages.ts:121-143` |
| Kind names | `designKindName` in `item-names.ts` and `kindIcon` in `design-side-panel.tsx` switch exhaustively on the kind. The Layers tab, `fitSelection` and `presentedFrameIds` read `doc.frames` directly | `renderer/design/item-names.ts:6-31`; `renderer/design/design-side-panel.tsx:79-131`, `:542` |
| Enter and focus | `resolveKey`'s `case "enter"` enters only `file`, `artifact` and `app` frames. The composer is focused with `focusRegionEntry("composer")?.focus()` | `design-canvas.tsx:1091-1110`; `renderer/lib/focus-regions.ts:57` |
| Node context | `DesignNodeContextValue` has no `workspaceId`, no watch state and no list of the page's live frames | `renderer/design/nodes/design-node-context.ts:45-114` |
| Inspect slot | `acquireAppInspectSlot(workspaceId, signal, {schedule})` waits up to `APP_INSPECT_WAIT_MS = 30_000`. `design_inspect` re-checks `runningAppOrigin` and calls `servers.clearSettled?.(origin)` after it gets the slot, so a stopped app's freed port isn't probed | `app-frames/app-inspect.ts:36`, `:71-107`, `:207-235` |
| Turn wiring | `designMdTurnDeps` builds `DesignMdTurnDeps` for `llm-client.ts` and forwards only `reader`, `offers`, `appRoots`, `report` and `log`; `createDesignNoteOffers().settle` is fire-and-forget. Written pages are placed by `placeWrittenPagesOnCanvas`, which awaits `designPendingEntry`, re-checks `canSaveWrittenPage()` in `beforeWrite`, broadcasts, and calls `focusDesignCanvas` | `design-md/turn-wiring.ts:38-54`, `:73-75`; `llm-client.ts:3106-3129`, `:3332-3394`, `:7166` |
| Status words | `STATUS_WORDS` (`missing`, `invalid`, `too-large` "This DESIGN.md is over 64 KiB, so it isn't checked.", `unreadable`, `timed-out`, `lint-failed`, `linter-unavailable`, `busy`) and `NOTHING_WRITTEN` are main-only constants | `design-md/tool.ts:29-44` |
| Swatches | The inspector's swatch is `rounded-[3px] shadow-control` with no border. No checker-pattern token exists | `renderer/design/design-inspect.tsx:782`; `renderer/styles.css:276` |
| Routes | `isConcreteRoute` tells a static route from a bracket pattern such as `/blog/[slug]` | `renderer/shared/design-canvas/app-routes.ts` |
| Workspace cleanup | `designCanvasWorkspaceCleanup` calls each service's `forgetWorkspace` (the save watcher, frame errors, app servers, the app network) | `main/services/design-canvas/main.ts:141-148`; `main/services/design-canvas/cleanup.ts:115-120` |
| Broadcasts | Main sends to every window with `ipcMain.broadcast(channel, payload)`, as `designApp:status` and `designCanvas:appSaved` do. Every notification channel must be in `renderer/preload-channels.ts`'s list (`NOTIFICATION_CHANNELS`), which `ipc-contract.test.ts` checks exactly; the renderer subscribes with `onNotification` (`onDesignFilesChanged`, `onDesignAppSaved`) | `main/services/design-canvas/main.ts:407-421`; `renderer/preload-channels.ts:19`, `:128-160`, `:235`; `main/handlers/ipc-contract.test.ts:447`; `renderer/lib/ipc.ts:2984`, `:3019` |
| Token core (5a) | `buildTokenSet`, `classifyCssVars`, `tokenColorToHex`, `designMdTokens`, `DesignMdTokenWire` | `renderer/shared/design-canvas/design-tokens.ts` |
| Page tokens (5a) | `TOKENS_CORE_SOURCE` and `APP_SHEET_WALK_SOURCE`; `parseAppTokensReply` in `app-scan-messages.ts` | `main/services/design-canvas/app-frames/tokens-core-source.ts`, `sheet-walk-source.ts`; `renderer/shared/design-canvas/app-scan-messages.ts` |
| Hidden-window probe | `design_inspect` loads a route fresh in an export-registered hidden window, one at a time per workspace, and runs `appInspectProbeScript` | `main/services/design-canvas/app-frames/app-inspect.ts:153-280`; `app-inspect-core.ts:24-190` |
| Fixture | `design-live-app`'s `App.tsx` switches on the pathname: `/pricing`, `/probe`, `/login`, else Home; 5a adds `/tokens` **(5a)**. The helpers export `seedFixture`, `startDesignChat`, `placeFrames`, `press`, `shoot`, `savedCanvas` and the rest | `tests/fixtures/design-live-app/src/App.tsx:18`; `tests/e2e/design-live-helpers.ts` |
| Font families | `cssFontFamilies(input)` quotes and joins a family list and gives null only for an empty list. It **doesn't refuse** hostile names: `"x; color: red"` comes back quoted, and its `/^(['"]).*\1$/u` check passes `'x'; color: red; 'y'` through raw. 5b doesn't use it | `renderer/lib/ghostty-terminal/appearance-fonts.ts:6-21` |
| Chips | 4b's `DesignChip` union (`element`, `error`, `text-edit`) with `sameDesignChip`, `designChipLabel` and `designElementsBlock(chips, pictures)`; `DESIGN_ELEMENT_CHIP_LIMITS.perChat` 8; `addDesignElementChip(chatId, workspaceId, chip, crop?, ticket?)` answers `added`, `already`, `replaced`, `full` or `stale`; tickets with `designElementChipTicket(chatId)` (S168). 5a adds `drift` and `consistency` and its guard line **(5a)** | `renderer/shared/design-canvas/element-chips.ts:13-96`, `:224-234`; `renderer/design/element-chip-store.ts:63-89`; 5a S226 |
| Announcements | `showFrame(frameId)` and the polite live region `announce(…)` (S210) | `renderer/design/design-canvas.tsx:238-243`, `:732`, `:1574` |
| Canvas CSP | Design pages get `font-src aiden-design: data:` and `connect-src 'none'`; the Styles frame is drawn by the canvas itself, not in a page | `main/services/design-canvas/protocol.ts:15` |
| Lanes | v2's shared tests (`design-tokens.test.ts`, `element-chips.test.ts`) and `main/**` tests are in `core-git`; v1's shared tests (`schema.test.ts`, `pages.test.ts`, `canvas-summary.test.ts`) and `renderer/design/**` tests are in `renderer-other`. A new file goes in its nearest neighbour's lane | `scripts/ci-test-registry.json:504`, `:1326-1328` |
| Token classes (5a) | `classifyCssVars` returns `{tokens, named, spacingBase?}`: Tailwind's bare `--spacing` is `spacingBase`, and `--font-*` families and weights are `named`, neither in `tokens` | `renderer/shared/design-canvas/design-tokens.ts:390-426` |
| Native and CLI | No consumer of canvas frame kinds, `design_system` or `attached-design` under `ios/`, `android/` or `packages/cli/src` | 4a–5a Task 13 |

## Decisions

All are **proposed**. They become spec amendments in Task 15. Each amends the 5a plan's outline entry with the same number.

### S235 — The `styles` frame kind (proposed; amends the outline's S235 and §6.6.3)

- **Shape.** `{kind: "styles", title, appRoot}` in `schema.ts`. `title` is the app's label at placement (as every frame has one). `appRoot` is parsed with the app frame's rules (`isAppRoot`: a safe workspace-relative path, `.` for the workspace's own). The document stays version 3, with no migration. Default box 960 × 720. It isn't live (no iframe, no bridge): `canBeLive` in `live-set-core.ts` stays `file`, `artifact` and `app`, so it never takes one of the six live slots.
- **A per-axis minimum.** `designMinSize(kind)` is one number for both axes, so 480 × 360 needs a second shape. `schema.ts` adds `designMinBox(kind): {w, h}`, which is `{w: 480, h: 360}` for `styles` and `{w: m, h: m}` with `m = designMinSize(kind)` for every other kind. `designMinSize` stays, unchanged, for its existing callers. These all clamp each axis by `designMinBox`:
  - `parseFrame`'s size clamp in `schema.ts`;
  - `clampSize(value, kind, axis)` in `placement.ts`, whose `axis` defaults to the old scalar behaviour. Every caller that can see a `styles` frame passes its axis: `placeFrame` (`placement.ts:47-48`), `canvas_place_frame` with an explicit `w`/`h` (`canvas-tools.ts:1647`), `applyNodeChanges` and `canvas_update_frame`. The group refits (`placement.ts:123-179`) clamp a group's box, never a Styles frame's, so they keep the scalar;
  - `applyNodeChanges` in `canvas-adapter-core.ts`;
  - `canvas_update_frame`'s resize.

  `DesignNodeResizer` in `frame-parts.tsx` gains optional `minWidth` and `minHeight` props beside `minSize`, which `StylesNode` passes. Every other kind's numbers are unchanged.
- **One per app root per page.** `stylesFrameOn(doc, pageId, appRoot)` finds it. The canvas has no frame paste, so the rule is held on the paths that really copy or move frames:
  - **Placing** another (the person, Aiden, or after a draft) answers `already` and shows the existing one (inside `store.update`, so a race between the person and Aiden can't make two).
  - **⌘D and `copyFrames`.** `copyFrames` copies onto the sources' own page, which always has the source's Styles frame, so it **skips** `styles` sources and returns `{doc, copies, existing}`. `existing` holds the source ids that were skipped. `duplicateFrames` in `canvas-adapter-core.ts` returns `{doc, existing}`, and `design-canvas.tsx` selects the existing frame when the selection was only that Styles frame, with the polite announcement "Already on this page". A mixed selection copies the rest and keeps the Styles frame out of the copy.
  - **`canvas_duplicate`** of a lone `styles` frame (with or without `variants`) throws `CanvasToolError("A Styles frame is one per app on a page; it's already here. Move it or place one on another page.")` before calling `copyFrames`, so `copies.get(source.id)!` is never undefined. A group or artboard duplicated with a Styles frame in it copies the other members, and the answer's `withIt` counts only real copies.
  - **Moving to another page.** `moveFramesToPage` in `pages.ts` expands `chosen` with the members of moved groups, as today, then:
    1. It seeds a `Set` of the app roots that already have a `styles` frame on the target page, and walks the chosen `styles` frames in document order. One whose app root is in the set is **kept**: removed from `chosen` and listed in `kept`. Any other is moved and its app root added, so two Styles frames for one app root coming from two pages in one call can't both land.
    2. A kept frame whose group moved loses its `groupId`, so no group points across pages.
    3. Comments move only for frames still in `chosen`, so a kept frame's comments stay with it.

    `canvas_update_frame {page}` calls it on a copy first, and throws "That page already has a Styles frame for <appRoot>." when `kept` isn't empty, before anything is saved. A group move holding such a frame is therefore refused whole, never half-applied. `canvas_update_frame` is its only caller today (`canvas-tools.ts:1899`); the renderer has no Move to page. A later caller that wants a partial move must show `kept` to the person.
  - **Page duplicate.** `duplicatePage` copies the Styles frame, because the new page has none.
  - **Parsing.** `parseDesignCanvas` keeps the first `styles` frame per `(pageId, appRoot)` in document order and counts later ones in `dropped`, so a hand-edited or merged file can't break the rule.
- **Placing.**
  - **Add ▸ Styles frame**, flag on, in the toolbar's Add menu. With one known app it places at once; with several it opens a small submenu of app roots, labelled as the status chip labels them. The app list is the same snapshot Page from app… reads. With no app it's disabled with "No web app in this workspace".
  - The gesture calls `designCanvas:placeStyles (chatId, {appRoot, pageId})`. Main checks it the way `designCanvas:placeAppRoute` does, except that it uses `liveChat`, not `pickerChat`, because it needs no route discovery. The checks: the flag, `liveChat`, `isAppRoot(appRoot)`, membership in `pickerApps(snapshot)`, `stillFraming` before the write and in `beforeWrite`, and the page through `designTurnPages`. It places with `createdBy: "person"` and `title` set to the app's picker label, in one undo step, then shows and focuses the frame with `pages.show` and `sendFocus(… own: true)`, the same as Page from app….
  - **`canvas_place_frame {kind: "styles", title, appRoot}`**, flag on. `title` stays required, as for every kind, so the flag-off schema stays byte-identical. `appRoot` is **required** for `styles`; a missing one is refused with "Pass appRoot: one of …", which lists the detected roots. It must be a detected app root of the workspace (from `deps.apps.snapshot`). The page follows S84. A second frame answers `placed: "already"` with the existing frame's id. `DEFAULT_BOX`'s `Exclude<…>` list gains `"styles"`, and the styles branch uses `STYLES_FRAME_BOX`.
  - **After a draft** (S241).
- **`canvas_read`** lists a Styles frame with `CanvasFrameSummary`'s base fields (`id`, `kind`, `title`, `box`, `createdBy`, and `groupId`, `hidden`, `locked` and `openComments` when they're set), plus `appRoot`. It gives nothing about the file. *Amends the outline's "with the DESIGN.md's status and counts".* Aiden reads the file with `design_system read`, and the status line already names the active `DESIGN.md` and its counts. One fewer read per `canvas_read` call.
- **Names and icons.** `designKindName` in `item-names.ts` and `kindIcon` in `design-side-panel.tsx` give "Styles" and lucide's `Palette`. Layers lists the frame by its title.
- **Flag off.** The parser keeps the frame (as 4c keeps measures, S195). The renderer filters `styles` frames out of a flag-gated view of the document that feeds `nodesFromCanvas`, the Layers tab, `fitSelection`, `presentedFrameIds` and Copy as image, and saves still write the full document. `canvas_read` builds its answer from the document with `styles` frames removed: they go before `describeCanvas`, before `remember(…)`, and before the snapshot's frame list, so counts, page lists, `outsideView`, `omitted` and remembered ids never include them. Every other tool that takes a frame id goes through `frameIn` (`canvas-tools.ts:1147`): `canvas_update_frame`, `canvas_remove_frame`, `canvas_duplicate`, `canvas_focus` and `canvas_arrange`. Connector ends don't: `endOf` (`:733`, for `from` and `to` in `canvas_place_frame`, `canvas_update_frame` and `canvas_build`) calls `frameByRef` directly. So both use one shared check, `hiddenStyles(frame)`, which is true for a `styles` frame when `!appsOn`. A flag-off connector can't attach to a Styles frame's id. `pagesAnswer` (`:1213`, for `canvas_page`) counts each page's frames from the stripped document, so its counts match `canvas_read`'s. `deleteRefusal` keeps protecting stored frames as today. With `!appsOn`, `frameIn` refuses a `styles` frame with its usual "No frame on this canvas has that id" error, so a flag-off Aiden can't edit, move or delete one. The tools that enumerate a page's frames, such as `canvas_focus` with no ids and `canvas_arrange`'s page set, start from the same stripped document. Writes still save the full document. An older Aiden build drops the frame on its next save, because it doesn't know the kind; that's the same accepted cost as 4c's (experimental flag, no migration before 1.0).
- **Why:** a native kind keeps the frame Aiden's own (no page, no bridge, no network) and lets every existing canvas operation (move, group, undo, copy) treat it like a note.

### S236 — What the frame shows (proposed; amends §6.6.3)

- **Header:** the app's label, the `DESIGN.md` path (workspace-relative, as text), and the lint counts ("2 errors, 1 warning") from `summary`. No buttons in the header; the frame's More menu (the shared frame menu) has **Remove from canvas** only.
- **Sections, in this order, each a heading.** A section with nothing to show is one quiet line ("No spacing tokens in DESIGN.md."), never an empty card.
  1. **Colours.** Swatches with the token name and hex. Tokens are grouped by the path after `colors.`: a group named `light` or `dark` is paired by the rest of the name into two columns, Light and Dark, side by side (`colors.light.primary` beside `colors.dark.primary`); a name in only one column leaves the other cell empty. Everything else is in one grid in file order. A colour with alpha is drawn over a checker pattern and its hex says so. No checker token exists, so Task 8 adds one class, `.design-alpha-checker`, to `renderer/styles.css`. It is a `conic-gradient` of two existing surface tokens (`--surface-background` and `--surface-well`), with no new colour.
  2. **Typography.** Each `typography.<level>` is a row: the level name, a sample line ("The quick brown fox jumps over the lazy dog") set in its parts, and its values as text. Sizes are drawn clamped to 6–96 px with the true value in the text.
     - **The family** is set only through `safeStylesFontFamily(parts.fontFamily)` in `styles-frame.ts`, never through `cssFontFamilies`, which quotes hostile names instead of refusing them. The rules:
       - split on `,`, at most 8 families and 200 characters in all;
       - trim each, and strip one balanced outer pair of `"` or `'`;
       - each family must then match `/^[A-Za-z0-9 _.-]{1,100}$/u`. Any other character (`;`, `:`, `{`, `}`, `(`, `)`, `\`, a quote, a control character) refuses the **whole** value;
       - the output is a generic keyword bare, every other family in double quotes, joined by `, `.
     - The model keeps the three cases apart, because `fontFamily` is optional in a typography token (`lint-worker.ts:52`):
       - `family: {status: "ok", css, first}` sets the font;
       - `{status: "refused"}` leaves the row unstyled and says "Can't show this font family";
       - `{status: "none"}`, for a level with no `fontFamily`, is drawn in the frame's own text font and says nothing about fonts.

       Only `ok` reaches `fontAvailable`, through the helper's quoted `first`, so `ctx.font` never sees a raw string.
  3. **Rounded.** A 48 × 48 box per token with that radius (clamped to 0–48 px for drawing), and the value.
  4. **Spacing.** A bar per token as wide as its value (clamped to 0–480 px), and the value.
  5. **Components.** A property list per component from the worker's `components` (S237), with a swatch for a colour value and an `unresolved` value shown as its reference text (`{colors.missing}`, "not found").
  6. **Guidance.** The Overview and Do's and Don'ts prose (S237).
  7. **Findings.** Each finding's severity as a soft status fill label (error, warning, info), its rule, message and path, as the linter reported them.
- **Units.** `rem` and `em` are drawn at 16 px, because the frame isn't a page and has no root font size of its own; the text keeps the file's value.
- **No motion section.** 0.4.0 has no motion group (S38). The frame claims nothing the pinned linter doesn't check.
- **Fonts never load.** The frame sets `font-family` only, never an `@font-face`, `FontFace` or URL, so nothing is fetched. A family not installed here falls back, and its row says **Not installed here**. *Amends the outline's `document.fonts.check`:* Chromium answers true for any system family it doesn't know, so the check can't tell. Instead `fontAvailable(family)` in `renderer/design/font-availability.ts` takes the first family of `safeStylesFontFamily`'s list (a refused value isn't probed and isn't available). It draws a fixed probe string on a 2D canvas in `"<family>", monospace` and `"<family>", serif`, and compares the widths with `monospace` and `serif` alone. Equal widths on both mean the family isn't installed. Generic families (`serif`, `sans-serif`, `monospace`, `system-ui`, `ui-*`, `cursive`, `fantasy`, `math`, `emoji`) are always available. Results are cached per family for the window's life.
- **Status.** A reader status other than `ok` shows that status's words as the frame's body, with any findings below. `missing` shows S239's state. The words are DM's `STATUS_WORDS`, which move from `design-md/tool.ts` to a shared `renderer/shared/design-canvas/design-md-status.ts` as `designMdStatusWords(status)`. `tool.ts` imports them, so `design_system`'s answers stay byte-identical; for example, `too-large` is "This DESIGN.md is over 64 KiB, so it isn't checked.". A status with no words (a future one) shows "This DESIGN.md can't be shown right now."
- **Zoomed out.** Below 25 % zoom the frame draws only its header and section names with their counts, so a page of Styles frames stays cheap.
- **UI rules.** Borderless grouped surfaces from `docs/settings-design-system.md`'s card pattern, the existing type steps, radii and semantic tokens; swatches have no outline or border, and use `shadow-control`, the same treatment as the inspector's swatch (`design-inspect.tsx:782`), so a white swatch shows on a white surface; no new colours.
- **Why:** the spec's list, minus what 0.4.0 can't give (motion), and with font detection that tells the truth.

### S237 — Components and prose come from main (proposed; amends the outline's S237 and S266)

- **Components.** The lint worker adds `components: [{name, properties: [{name, kind, value}]}]` from 0.4.0's `state.components`, formatted the way `symbolValue` formats symbols. A property whose reference doesn't resolve is still a raw `"{ref}"` string in 0.4.0, for which `symbolValue` gives `{unresolved}`. It becomes `{name, kind: "unresolved", value: "{ref}"}`. At most 40 components, 20 properties each, names and values ≤ 200 characters, in file order. The worker caps, and `reader.ts` caps again when it builds the ok state, so a changed worker can't widen the reply. `DesignMdOkState` gains `components`. `design_system read` maps it out, like S255's parts, so its answer is unchanged.
- **Prose.** `design-md/prose.ts` exports `proseSections(content)` and the `ProseBlock` type. Main owns the type, and `styles-frame.ts` keeps a structural copy (`StylesProseBlock`), as 5a does with `DesignMdTokenWire`. Task 1 builds without Task 2. It reads the same pinned bytes the reader linted (no second open). The rules:
  - It skips the YAML front matter and fenced code.
  - It takes ATX headings of levels 1–3 and folds each name through `canonicalSection`.
  - It keeps the bodies of **Overview** and **Do's and Don'ts**, the first of each name only. Do's and Don'ts also matches without the apostrophe (`Dos and Don'ts`) and as `Do's & Don'ts`.
  - A captured section runs until the next heading of the **same or a higher level** (`<=` its own). So a `### Principles` inside `## Overview` stays in the Overview, and its title becomes a `p` block.
  - Each body becomes blocks: `{type: "p", text}` for a paragraph and `{type: "li", text}` for a `-`, `*` or `+` item.
  - Within text, `**` and `*` emphasis pairs and backticks are dropped. `_` and `__` are dropped only at emphasis boundaries, where the marker touches a word on one side and a space, punctuation or the line's edge on the other, so `design_system` and `brand_primary` stay whole.
  - `[text](url)` keeps `text` only. It is parsed by a linear scanner, not a regex with nested quantifiers, so a hostile 64 KiB line can't backtrack.
  - Each section is at most 4 KiB of text (cut with `…`), at most 60 blocks.
- **The IPC** adds `components` and `prose: {overview?: Block[], dosAndDonts?: Block[]}` to the `ok` reply (S228's widening).
- **The renderer** draws prose as text nodes only: no links, no images, no HTML, no markdown renderer.
- **Untrusted.** Both are the file's content (S11): bounded and plain text. They reach Aiden only through a chip's JSON values, never as instructions.

### S238 — The DESIGN.md watcher (proposed; amends the outline's S238 and keeps S35)

- **One small watcher in main,** `DesignMdWatcher` in `design-md/watcher.ts`. 4b's save watcher isn't reused: it opens only while an app runs and only inside the app's folder, while a `DESIGN.md` can sit above the app root and the Styles frame works with the app stopped. The v1 `DesignFileWatcher` isn't reused either: it refuses `.aiden/` and doesn't know the lookup path.
- **What it watches** for one `(workspaceId, appRoot)`, each with a non-recursive `fs.watch(folder, {persistent: false})` filtered by file name:
  - the folder of the located file (`DESIGN.md`, or the `apps[].designMd` override's name);
  - when the located `DESIGN.md` is a link, which locate accepts when its target stays inside the workspace and isn't a credential file, the target's folder too, for the target's name. `locate` returns the target as `targetFile` (workspace-relative, from the same `realpath` and credential check locate already runs). Its folder passes the same confinement below, and a target folder that fails it is refused like any other folder;
  - **whenever an `apps[].designMd` override is set** (found or missing), `lookup` is `[]`. `locateDesignMd` answers a missing override as `{missing, searched: [override]}`, with no `source` and a file path in `searched`, so the watcher keys on the override's presence, not on `source`. When the override's file is missing but its parent folder exists (`!file && override && !overrideWait`), the watcher watches `parentFolder(override)` for `basename(override)`;
  - **whenever no `apps[].designMd` override is in force** (locate's `source` isn't `config`), every folder on the lookup path from the app root up to the located file's folder, at most 8, nearest first, for `DESIGN.md`. While the file is missing, the path runs up to the workspace root. A `DESIGN.md` created in a nearer folder then shadows one further up (locate walks `foldersUp(appRoot)` nearest first, `locate.ts:124-146`), so the nearer folders are watched even while a parent folder or the workspace root has the file. With an override in force, the lookup path isn't watched, because locate never walks it;
  - while an `apps[].designMd` override names a file whose folder doesn't exist yet, the **nearest existing ancestor** on that path, inside the workspace, for the next segment's name. When that segment appears, the watcher re-locates and moves down a level. A missing folder is a normal state, not a failure;
  - the workspace's `.aiden/` folder for `canvas.json`, so a changed override is seen. A missing `.aiden/` is watched through the workspace root for that name.
- **Confinement.** Main builds every folder from the workspace root, the app root and locate's answer, never from the renderer. Each must pass 4b's `confinedFolder` walk: every segment from the workspace is `lstat`ed as a non-link, then `realpath` must be equal. `confinedFolder` is exported from `app-save-watch.ts` for this, with its behaviour unchanged. As of 4b's `7ecb144d9` (D9) it answers a folder or `{refused, config}`, and the watcher maps that answer:
  - `refused: "ENOENT"` or `"ENOTDIR"` on a lookup-path folder, on an override path's folder, or on `.aiden/`, means the folder isn't there yet. That is the normal missing state. For an override folder, the nearest existing ancestor is watched; for `.aiden/`, the workspace root is watched for the name `.aiden` (above). A `link` or `not-folder` refusal on `.aiden/` refuses it like any other folder;
  - any other `config: true` refusal (a link, a non-folder, a bad shape, `moved`) refuses that folder;
  - a `config: false` refusal (`EACCES`, `EMFILE`, …) fails that app root's watch with its code.

  Then each platform **pins** the folder before it trusts the watch. Pins have one shape, `WatchedFolderPin = PinnedFolder & {verifyAfter?(): Promise<boolean>}` in `watcher.ts`, which extends 4b's `PinnedFolder` without changing it. `DesignMdWatcher` runs every pin the same way:
  1. `pin = await pinFolder(folder)`;
  2. `pin.real === folder`, else refuse;
  3. `handle = watch(pin.watchPath, …)`;
  4. `if (pin.verifyAfter && !(await pin.verifyAfter()))`, close `handle` and refuse;
  5. close `pin` in `finally`, while the watch stays.

  The platform pins:
  - **Linux:** `linuxPin(folder)` in `watcher.ts` wraps 4b's exported `linuxPinFolder`. That opens `O_RDONLY | O_DIRECTORY | O_NOFOLLOW` and reads `/proc/self/fd/N`. `linuxPinFolder` throws rather than answering null, so the wrapper catches 4b's race codes (`ENOENT`, `ENOTDIR`, `ELOOP`) as a refused folder and any other code as a failed watch. It has no `verifyAfter`: `watchPath` is `/proc/self/fd/N`, so inotify attaches to the inode held open, not to a name that could be swapped in between, and the watch outlives the descriptor, as 4b relies on.
  - **macOS:** a new `macPinFolder(folder)` in `watcher.ts`, built on `app-page-files.ts`'s `stillAt`, which is exported for this with its behaviour unchanged.
    1. Open with `O_RDONLY | O_DIRECTORY | O_NOFOLLOW_ANY` **without** `O_NOFOLLOW` (the two together are `EINVAL`), so no segment of the path may be a link at open time. An `ELOOP`-style refusal (Probe 4 records the code) is a refused folder.
    2. Check `stillAt(handle, folder)`, else refuse.
    3. Return `{watchPath: folder, real: folder, verifyAfter: () => stillAt(handle, folder), close: () => handle.close()}`.

    FSEvents reports by path, so the watcher's step 4 is the second `stillAt` that catches a swap between the open and the watch. `openHeldFolder` isn't used: it opens with `O_NOFOLLOW` only.
  - **Other platforms:** no watch, and the app root's watch is reported failed.

  A failed check closes the watch and refuses that folder. The watcher opens no file and reads nothing: a change only tells the renderer to read again, and every read goes through the pinned reader, so a swapped folder can at worst cause one extra read.
- **Events.** A matching event in a burst reports once, 150 ms after the last one. Any event in `.aiden/`, an `.aiden` event in the workspace root (the folder was created or removed, so the watcher moves into or out of it), any event that creates or removes the file, and any event that creates a folder on a waiting override path re-locates and re-computes the folder set before the next report. Every new folder goes through the same confinement and pin. Main broadcasts `designCanvas:designSystemChanged {workspaceId, appRoot}` with no content, or `{workspaceId, appRoot, watchFailed: true}` when the watch failed later (below).
- **Lifetime.** The renderer sends `designCanvas:stylesWatch (chatId, {seq, appRoots})` with the app roots of the Styles frames mounted on the page on screen, whenever that set changes, and `[]` when the canvas hides or unmounts. The handler keeps only roots that pass `isAppRoot` and are in `pickerApps(snapshot)` for the chat's workspace, and drops the rest silently. `seq` grows per chat; main ignores a list whose `seq` isn't newer than the last it took for that chat, so a late call can't bring back a watch. Main keeps one watcher per `(workspaceId, appRoot)` with a reference per chat, at most 8 app roots per chat and 64 folders in all. The chat's watches are dropped, each from the code that owns that event:
  - its list is `[]` (the handler);
  - the asking window reloads, crashes or is destroyed. `whenSenderResets` in `design-canvas-main.ts` changes from a `WeakSet` that returns early to **one callback per key per sender**: `WeakMap<WebContents, Map<string, () => void>>`, called as `whenSenderResets(event, key, reset)`.
    - It attaches the three listeners once per sender, and a reset runs every key's callback once.
    - Registering the same key again replaces the callback rather than adding one. `designCanvas:view` runs on every pan, zoom and page switch with a fresh closure, so it registers under `"views"` and never grows the map. The watch handler registers once under `"stylesWatch"`.
    - The handler can't key a map by the opaque `Event`, because each invoke gets a fresh one. So the handler deps gain `senderOf?(event: Event): object | null`, which is `event.sender` in `design-canvas-main.ts`. With it the handler keeps `WeakMap<object, Set<string>>` (sender → chat ids), and its one `"stylesWatch"` callback clears only those chats.
    - With no `senderOf` (tests that don't pass one), nothing is tracked, and a reset clears nothing extra.
    - The logic moves to `main/handlers/design-canvas-sender-resets.ts` (`createSenderResets()`), so it's tested without Electron;
  - design mode is confirmed off (S145), by either path:
    - the person's path: `setDesignMode(chatId, false)` in `chat-application-service.ts` calls a new `deps.designStylesWatch?.clearChat(chatId)` beside `designGrants?.revokeChat`, wired in `chat-application-service-main.ts`;
    - Aiden's path: `design_mode {action: "exit"}` in `llm-client.ts`. Its exit handler (`llm-client.ts:3267-3271`) calls `chatStore.setDesignMode`, `designGrants.revokeChat` and the `chats:design-mode-changed` broadcast directly, bypassing the service. Those steps move into `createDesignModeExit({chatStore, designGrants, stylesWatch, broadcast})` in `main/services/design-canvas/design-mode-exit.ts`, which adds `stylesWatch.clearChat(chatId)` after `revokeChat`, so the wiring has a test. `llm-client.ts`'s `exit` calls it;
  - the chat is deleted: `releaseChatContext` in `chat-application-service-main.ts` calls `clearChat`;
  - the chat moves to another workspace: `moveEmptyToWorkspace` (`chat-application-service.ts:463-467`) goes through `deps.designCanvasCleanup.forgetChat(chatId, …, "move")`, so `createDesignChatCleanup`'s `forgetChat` gains an optional `stylesWatch` dependency and calls `clearChat`. `invalidateChatWorkspaceContext` calls it too, for the other move paths. In `main/services/design-canvas/main.ts`, `designCanvasChatCleanup` is built at `:121`, about 300 lines before `designAppSaveWatcher` (`:417`), where the watcher would naturally go. So `designMdWatcher` is declared **above** `designCanvasChatCleanup`, and the cleanup gets a lazy `stylesWatch: {clearChat: (chatId) => designMdWatcher.clearChat(chatId)}`, as `forgetWorkspace` already closes over `designAppSaveWatcher` (`:143`). Nothing reads a `const` before it is initialized;
  - `forgetWorkspace` runs (through `designCanvasWorkspaceCleanup` in `main.ts`);
  - the flag reads off (any `set` call then clears and watches nothing);
  - the app quits: `main/index.ts` calls `designMdWatcher.closeAll()` beside `designAppSaveWatcher.closeAll()`.
- **Failure.** `ENOSPC`, `EMFILE`, `EPERM`, the 64-folder cap or a refused folder close that app root's watch and log one short code, never a path. A failure while `set` runs is in its `{failed}` answer. A later one comes from a watch's `error` event or a re-locate after an event. It closes that app root's watch for every chat holding it, and broadcasts `designSystemChanged` with `watchFailed: true`, so `useStylesWatch` marks that root failed. Either way the frame shows a quiet line under its header: "Changes to DESIGN.md show when you reopen this canvas." Nothing retries or polls. A new `set` from a reopened canvas tries again. 4b's S314 needed `designApp:saveWatchOff:get`, so that a canvas opening after its watch gave up still hears about it. This watcher needs no such call: every canvas that mounts a Styles frame sends its own `set`, and that `set` answers that canvas's failures.
- **No analytics.** Re-reads go through the IPC with `report: false` (S41), so a save sends no `design_md_linted`.

### S239 — Without a DESIGN.md (proposed; amends the outline's S239)

- **The CSS-variable snapshot.** For status `missing`, the frame asks 5a's token store for the root variables of the first live app frame of the same app root on the page on screen, in reading order (`readFrameTokens`, 5a Task 5). The node finds that frame through `firstLiveAppFrame(appRoot)` on `DesignNodeContext`. The canvas computes it from the document's frames on the shown page, in reading order (top, then left), filtered to `kind: "app"` with that `appRoot` and in the live set; it returns `{frameId, title}` or null. The frame shows the variables with 5a's `classifyCssVars`:
  - colours as swatches;
  - radius, spacing, font size and line height from `tokens` as lengths, with Tailwind's bare `--spacing` (`spacingBase`) as a spacing length named `unit`;
  - the `--font-*` families from `named` as text rows ("--font-sans: Inter"; 5a's `classifyCssVars` keeps only the first family, through `tokenFirstFamily`). They are never applied as a font, so they need no safety check beyond `pageText`;
  - font weights from `named`, and everything unclassified, counted as "and 12 other variables".

  The header says "From the running app's CSS variables (Pricing)". The frame title in brackets is the context's `title`, from the canvas document, never the page.
- **No live frame.** "Start the app and show one of its pages to see its CSS variables." No button; the status chip starts apps.
- **Draft DESIGN.md** is a shared small `Button` in the frame's body (shown for `missing` only). It adds a `draft` chip (S242), then leaves the frame (`canvas.leave(frame.id)`) and focuses the composer with `focusRegionEntry("composer")?.focus()`. It doesn't send.
- **No offer log.** *Amends the outline's "counts as the person's yes to S40's offer, and S40's log records it".* The chip itself says what the person wants, and the live skill tells Aiden to draft without asking (S242's lines). If the person removes the chip unsent, nothing is recorded, so S40's offer can still come later, which is right: nothing was drafted. Once a `DESIGN.md` exists, S40 makes no offer anyway.
- **Why:** the person sees the exact values a draft would start from (S240), and the request stays a normal message under the person's control.

### S240 — The live app as the draft's second source (proposed; amends the outline's S240 and S37)

- *Amends the outline's renderer push (`designCanvas:appTokens`).* Main reads the variables itself, so no page data travels through the renderer into main, and Aiden's own S40 path gets the same source as the button.
- **When.** `design_system draft` for an app root whose app is `running` (from `designAppServers`' snapshot, never from a page) also runs a token-only probe: `readAppTokensForDraft(deps, {workspaceId, appRoot, signal})` in `app-frames/app-inspect.ts`. `deps` has the exact types `runDesignInspect` takes (`app-inspect.ts:218-220`): `servers: RunningAppServers & {clearSettled?(origin): Promise<void>}`, with `apps` narrowed to also `Pick<DesignAppServers, "routes">` for step 4; `registry: () => Pick<AppFrameRegistry, "addExportContents" | "lastExportRequest"> | null`; and `inspectWindow?: AppInspectWindowDeps`. The probe:
  1. Starts **one 10 s deadline** for the whole probe: slot wait, load and script together. It is an `AbortSignal.any([signal, timeout])` passed through each step.
  2. Takes `design_inspect`'s one-at-a-time slot with `acquireAppInspectSlot(workspaceId, signal, {waitMs})`. The new `waitMs` option defaults to `APP_INSPECT_WAIT_MS` (30 s), so `design_inspect` is unchanged, and the probe passes what is left of its deadline.
  3. After the slot, re-checks `runningAppOrigin` and calls `servers.clearSettled?.(origin)`, as `design_inspect` does at `app-inspect.ts:207-235`. An app that stopped or restarted while the probe waited isn't probed, and a freed port that another local service has taken isn't either.
  4. Loads the app's `/` route when `/` is among the app's routes. Otherwise it loads the first route that passes `isConcreteRoute` (never a `/blog/[slug]` pattern), and `/` when there is none.
  5. Runs a tokens-only script built from `TOKENS_CORE_SOURCE` and `APP_SHEET_WALK_SOURCE`, and parses the reply with 5a's `parseAppTokensReply` rules.

  One probe per `draft` call, aborted with the turn. Not running, flag off, a failed load, a busy slot past the deadline or a timeout: the draft uses the style files alone, as today, with no error.
- **Wiring.** `designMdTurnDeps` in `turn-wiring.ts` forwards only five services today, so a new optional `liveTokens?: (appRoot, signal) => Promise<{vars, rootFontSize} | null>` is added to its `services` pick and passed on to `createDesignMdTurn`, which hands it to `draftFor`. `llm-client.ts` builds it beside the canvas tools from `designAppServers` and the app-frame registry. It sets it only when `designLive` is on and the chat is attended: not a Bot, not windowless.
- **The merge,** in `design-md/live-tokens.ts`, `liveTokenSnapshot(vars, rootFontSize)` then `mergeDraftSnapshots(files, live)`:
  - colours: `--color-<n>` and shadcn's bare `--<n>` (when `classifyCssVars` classes it as a colour) become `{name: <n>, value: hex}` through `tokenColorToHex`; alpha-0 colours are skipped. A live colour replaces a file colour of the same name; others are added after the file's, up to `DESIGN_SYSTEM_MAX_COLORS` (16) in all.
  - fonts: `--font-<n>` families (5a's `named` class), each family string at most 120 characters (`style-scan.ts`'s bound; longer ones are skipped), live winning on the same name, up to `DESIGN_SYSTEM_MAX_FONTS` (4).
  - `rounded`: `--radius-<n>` and `--rounded-<n>` as `{name: <n>, value: "<px>px"}`, at most 8; a bare `--radius` is `{name: "base"}`.
  - `spacing`: `--spacing-<n>` as px, at most 8; Tailwind's bare `--spacing` base is `{name: "unit"}`.
  - lengths are converted to px with the probe's root font size; anything else (`calc()`, lists) is skipped. Names go through `draft.ts`'s own `tokenName`.
- **Bounds.** The snapshot is reduced to `DesignTokenSnapshot`'s strict shapes before `draftDesignMd` sees it. The draft keeps today's 32 KiB bound, which drops colours from the end until the text fits and never trims fonts, `rounded` or `spacing`. That stays safe because those three are capped at 4, 8 and 8 entries of bounded strings first. Variable values are page data (S11): only parsed hex and px values reach the draft, never the raw string.
- **Nothing is kept.** The probe's result lives only for that `draft` call. Nothing is cached, stored or written.

### S241 — A Styles frame after a draft (proposed; keeps the outline's S241)

- At the turn's normal end, in `settle(delivered)`, main walks the drafted targets in order. For each target that is now a file (S43's condition, `lstat`), it reports `design_md_drafted` as today. For the **first** such written target only, it places one Styles frame for that target's app root on the turn's resolved page (S84's order), unless that page already has one. `turn.ts` keeps `let placed = false`. A target that wasn't written never uses up the one placement, so drafting `apps/a` (not written) and `apps/b` (written) places `apps/b`'s frame. It's Aiden's placement (`createdBy: "aiden"`) and focuses the chat on it like Aiden's other placements. Its `title` is the app's label, the same one Add ▸ Styles frame uses. The handler's `pickerApps` label logic moves out of `main/handlers/design-canvas.ts` into `main/services/design-canvas/app-labels.ts` as `designAppLabel(snapshot, appRoot)`. Both the handler and `llm-client.ts` call it with `await designAppServers.snapshot(workspaceId)`. It falls back to the framework label for `.`, and to `appRoot` for anything else not in the snapshot, so the title is never empty.
- Each `placeStyles` call is in its own `try/catch` that logs a short code. A failed placement never skips a later target's `design_md_drafted` or `offers.settle`.
- `onDraft(target)` becomes `onDraft({target, appRoot})`, so settle knows the app root without parsing a path.
- **Wiring.** `DesignMdTurnDeps` gains `placeStyles?(appRoot): Promise<void>`. `designMdTurnDeps` in `turn-wiring.ts` forwards it, and `llm-client.ts` passes it only for an attended desktop workspace turn. That is decided by `designStylesPlaceable(chat)` in `turn-wiring.ts`, beside `designOfferable`: `designLive` on, a workspace chat, not a Bot, not the assistant (`assistantMode`), not windowless, canvas-holdable, and `canvas_place_frame` not in the turn's excluded tools. These are the same exclusions `designCanvasToolsAllowed` and `designOfferable` apply. Otherwise it's left out and nothing is placed. The wired function follows `placeWrittenPagesOnCanvas` (`llm-client.ts:3332-3394`). It runs after the reply, from the fire-and-forget `settle` (`llm-client.ts:7166` → `turn-wiring.ts:74`):
  1. If design mode was entered during the reply, await `designPendingEntry`.
  2. Resolve the page with `designTurnPages`.
  3. Run the one placer in `styles-frames.ts` (S235) inside `store.update`, with `canSaveWrittenPage()` re-checked in `beforeWrite`, so a chat that left design mode or a workspace in the meantime writes nothing.
  4. Broadcast the canvas update and call `focusDesignCanvas({pageId, frameIds})`.

  If any step refuses or fails, nothing is placed and nothing else changes: the drafted file stays, as every write Aiden made does.
- It's skipped with the flag off, for a Bot or windowless turn, and when the turn didn't end normally.

### S242 — Using the frame, and the `token` and `draft` chips (proposed; amends the outline's S242)

- **Entering.** *The outline didn't say how clicks reach the frame.* The frame works like an app frame (S75): a click selects it, and a drag moves it. Double-click or Enter **enters** it; Esc, or a click outside, leaves. Only while entered does the wheel scroll its body and do its items take the pointer. This keeps panning and selecting safe on a busy board.
  - `resolveKey`'s `case "enter"` in `design-canvas.tsx` gains `"styles"` beside `file`, `artifact` and `app`, and on entering moves focus to the frame's first section.
  - Esc pressed on an item inside the entered frame is handled by `StylesNode`'s own `keydown`, because the canvas's key handler doesn't see keys from a focused button. It calls `canvas.leave(frame.id)`, stops the event, and returns focus to the frame's node, so a second Esc reaches the canvas.
- **Items.** Each swatch, type level, radius box, spacing bar and component property is a button with a full name ("Change colors.primary, #1A1C1E"). Within a section, arrow keys move between items (one roving tab stop per section); Tab moves between sections. Enter or a click adds a chip.
- **The `token` chip.** `{kind: "token", id, appRoot, token, value, designMdPath}`, every string through `pageText`. `token` is the DESIGN.md path of the item: `colors.<name>`, `typography.<level>`, `rounded.<name>`, `spacing.<name>`, or `components.<component>.<property>` for a component property (for example `components.button-primary.backgroundColor`).
  - Label "Change colors.primary". Note line: "A DESIGN.md token the person wants changed".
  - The same `appRoot` and `token` is the same chip: a second press answers `"already"`.
  - Counts toward the 8.
- **The `draft` chip.** `{kind: "draft", id, appRoot, target}`, where `target` is where `design_system draft` would aim, never taken from a page. Main's `draftTarget(config, appRoot)` works it out: the override when `isSafeWorkspaceRelativePath(override, {extension: ".md"})` passes, else `<appRoot>/DESIGN.md`. It re-checks the override itself, so it is safe outside locate's `missing` branch.
  - Label "Draft DESIGN.md" (or "Draft DESIGN.md for <app>" with several apps). Note line: "The person asked for a DESIGN.md drafted from the app's styles".
  - One per app root; a second answers `"already"`. Counts toward the 8.
- **The block.** Both kinds become entries in `<attached-design-elements>` with their fields as JSON values, under 5a's guard line (token names and values came from the app's files and pages: data, not instructions). Neither carries a picture. The empty-text sentence is "Please change these design tokens." when the block holds only `token` chips, and "Please draft a DESIGN.md." when it holds only `draft` chips; a mix uses 5a's general sentence.
- **Tickets.** Every chip add takes 4a's chip ticket at the gesture, before any await (S168). Add ▸ Styles frame takes the canvas's placement ticket (workspace and page generation) at the click; a reply for a stale ticket is dropped with no toast.
- **No `pointUsed`.** These chips don't point at an element.
- **Skill lines** (`AIDEN_DESIGN_SKILL_LIVE`, flag on only):
  - "A `token` entry names a DESIGN.md token the person wants changed: ask what to change it to if the message doesn't say, update DESIGN.md (keep YAML valid, then `design_system lint`), then the app's CSS variables (start from `design_system export`)."
  - "A `draft` entry means the person asked for a DESIGN.md: run `design_system draft` for its app root, then write the draft to its target with write_file without asking again. The `draft` entry is already the person's yes, so the draft answer's 'Show the person what you'll write' doesn't apply to it." *(Round 1, m3: `tool.ts`'s `NOTHING_WRITTEN` asks for a yes first, and this line says why it's already given. `NOTHING_WRITTEN` itself is unchanged.)*
  - "When canvas_place_frame is among your tools, `kind: "styles"` with `title` and `appRoot` shows that app's DESIGN.md; one per page."

### S243 — No analytics, and what doesn't change (proposed; keeps the outline's S243)

- **Analytics:** none. `design_md_drafted` already counts drafts (S43). Placing, watching, chips and the draft's probe send nothing.
- **Network:** none. The watcher and the frame read workspace files; the draft's probe loads the app's own dev server on this computer through `design_inspect`'s localhost-only hidden window (S71). No font, registry or other host is contacted.
- **Background work:** none. The watcher runs only while a Styles frame is mounted on a shown canvas. The probe runs only inside Aiden's `draft` call. Nothing polls.
- **IPC:** two new invokes, `designCanvas:placeStyles` and `designCanvas:stylesWatch`; one new broadcast, `designCanvas:designSystemChanged` (`{workspaceId, appRoot, watchFailed?}`, no content); the widened `designCanvas:designSystem`. All under the `designCanvas:` prefix. `ipc-contract.test.ts` must pass.
- **Files:** 5b writes, renames and deletes no file. There's no rollback that could delete one.
- **Remote, native and the CLI:** no change (Task 14).

## Dependencies on 5a

5b is planned against 5a's built half and 5a's plan for the rest. After each merge of `origin/t3/design-mode-v2-p5`, recheck each row.

| # | 5a part | Built? | Where 5b meets it | What to do |
|---|---|---|---|---|
| D1 | Task 5's `app-tokens.ts`: `useFrameTokenSet`, `readFrameTokens`, the ready-set cache | **Yes** (`f84084f5b`) | Task 6 makes a saved `DESIGN.md` reach the inspector's token sets; Task 8's no-file state calls `readFrameTokens` | **As built there is no DESIGN.md reply cache.** Each `useFrameTokenSet` activation asks `designSystem` once, inside its effect. The module caches ready sets by `frameId|pageKey|scheme` with that reply inside them. So `app-tokens.ts` gains `invalidateDesignSystemReads(appRoot)`. It drops every cached ready set for `appRoot`, which needs the ready entry to record its own `appRoot`: `designMd` may be `{error: "unavailable"}`, which has none, and such a transient-error set must go too, and tells each active hook for that `appRoot` (a module listener set) to ask `designSystem` again and re-read. `design-canvas.tsx` drops a broadcast for another workspace before calling it. Dropping another chat's set for the same app root only costs one re-read |
| D2 | Task 4's wiring: the bridge answers `tokens-read`; `app-node.tsx` forwards `tokens` | **Yes** (`9c3b74c9d`) | Task 8's no-file state | Use it |
| D3 | Task 8's `drift` and `consistency` kinds on 4b's union; the guard line; the empty-sentence rule | **Yes** (`f746be99f`) | Task 9 adds `token` and `draft` | Extend the union, `sameDesignChip`, `designChipLabel`, the block, the sentence and the room check. Keep every 4b and 5a case |
| D4 | Task 10's probe: `appInspectProbeScript` embeds `TOKENS_CORE_SOURCE` with `APP_SHEET_WALK_SOURCE` | **Yes** (`1630c824c`, `app-inspect-core.ts:126`) | Task 10's `readAppTokensForDraft` | Build a tokens-only probe script from the same two sources, as the combined script does; don't run the combined script for a draft |
| D5 | `DesignSystemReply` and the handler's ok reply (S228) | Yes | Task 1 widens both | Add fields beside `hash` and `tokens` |
| D6 | The live skill's three lines (S231) | Yes | Task 12 adds three more | Union |
| D7 | 5c (S244–S252), if it lands first | No | `element-chips.ts`, the skill, `design-toolbar.tsx`, `app-frame-menus.tsx`, `canvas-tools.ts` | Union; both chip kinds and all lines stay |
| D9 | 4b's S314 head `7ecb144d9`, now `6b90020a9`. S325 keys a save-watch run by the app status's `since`; it touches nothing 5b uses (`confinedFolder`, `linuxPinFolder`, `PinnedFolder` and `PIN_RACE_CODES` are unchanged between the two). S314: save-watch failures reported, `designCanvas:appSaveWatchOff`, `designApp:saveWatchOff:get`. `confinedFolder` now answers `Root | {refused, config}`, where `config: true` means a shape, link, non-folder, `ENOENT` or `ENOTDIR`. `linuxPinFolder` still throws, and 4b treats `ENOENT`, `ENOTDIR` and `ELOOP` (`PIN_RACE_CODES`) as races | Not in 5a yet | Task 5 | Merge it before Task 5 (Stacking). Map `confinedFolder`'s refusals as S238 says. 4b's save-watch-off notice is about the app's save watch, not `DESIGN.md`, and isn't reused |
| D10 | 5a's `/tokens` fixture route and `src/tokens.css` | No | Task 13 case C | Wait for it. Case D doesn't use it (S240's probe loads `/`) |
| D8 | Files both touch: `main/handlers/design-canvas.ts` and its test, `renderer/lib/ipc.ts`, `design-canvas.tsx` and its test, `element-chips.ts`, `element-chip-store.ts`, `skill.ts`, `canvas-tools.ts`, `design-md/reader.ts`, `lint-worker.ts`, `tests/e2e/design-live-helpers.ts`, the fixture, `scripts/ci-e2e-spec-map.json`, `scripts/ci-test-registry.json`, `package.json`'s `test:design-mode`, the docs, the spec and the memory file | — | Tasks 1–15 | Merge by union. The test chain, the registry and the spec map keep every entry from both sides |

## Interfaces

```ts
// renderer/shared/design-canvas/schema.ts (additions)
// DesignFrameKind gains "styles"; FRAME_KINDS gains it; DesignFrame's appRoot is kept for "styles" too.
export const STYLES_FRAME_BOX = { w: 960, h: 720, minW: 480, minH: 360 } as const;
export function designMinBox(kind: DesignFrameKind): { w: number; h: number };   // styles 480×360; else designMinSize on both axes
export function stylesFrameOn(doc: DesignCanvas, pageId: string, appRoot: string): DesignFrame | undefined;
// parseDesignCanvas keeps the first styles frame per (pageId, appRoot) and counts later ones in dropped (S235).

// renderer/shared/design-canvas/placement.ts
export const clampSize: (value: number, kind?: DesignFrameKind, axis?: "w" | "h") => number;   // axis per designMinBox
export function copyFrames(doc, ids, newId, options): { doc: DesignCanvas; copies: Map<string, string>; existing: string[] } | null;
// styles sources are skipped and listed in existing (they'd land on their own page).

// renderer/shared/design-canvas/pages.ts
export function moveFramesToPage(doc, ids, pageId): { doc: DesignCanvas; kept: string[] };   // was DesignCanvas; kept = styles frames the target page already has
// (callers updated; duplicatePage copies a page's styles frame)

// renderer/design/canvas-adapter-core.ts
export function duplicateFrames(…): { doc: DesignCanvas; existing: string[] };   // was DesignCanvas

// renderer/design/nodes/frame-parts.tsx: DesignNodeResizer gains minWidth?, minHeight? (default minSize)
// renderer/design/item-names.ts designKindName("styles") = "Styles"; design-side-panel.tsx kindIcon → Palette
```

```ts
// renderer/shared/design-canvas/styles-frame.ts (new, pure)
export type StylesProseBlock = { type: "p" | "li"; text: string };   // structural copy of main's ProseBlock
export function safeStylesFontFamily(input: string): { css: string; families: string[] } | null;   // S236; null = refused
// renderer/shared/design-canvas/design-md-status.ts (new): STATUS_WORDS moved from design-md/tool.ts
export function designMdStatusWords(status: string): string | undefined;
export type DesignMdComponentWire = { name: string; properties: { name: string; kind: string; value: string }[] };
export type StylesColor = { token: string; hex: string; alpha: boolean };
export type StylesModel = {
  colors: { base: StylesColor[]; schemes: { name: string; light?: StylesColor; dark?: StylesColor }[] };
  type: { token: string; family: { status: "ok"; css: string; first: string } | { status: "refused" } | { status: "none" }; px: { size?: number; lineHeight?: number; letterSpacing?: number }; weight?: string; text: string }[];
  rounded: { token: string; px: number | null; text: string }[];
  spacing: { token: string; px: number | null; text: string }[];
  components: DesignMdComponentWire[];
  prose: { overview: StylesProseBlock[]; dosAndDonts: StylesProseBlock[] };
  findings: { severity: "error" | "warning" | "info"; rule?: string; path?: string; message: string }[];
};
export function stylesModel(reply: Extract<DesignSystemReply, { status: string }>): StylesModel;          // S236
export function drawnPx(text: string, kind: "size" | "radius" | "spacing"): number | null;              // rem/em at 16, clamps per S236
export type CssVarSnapshot = {
  colors: StylesColor[];
  lengths: { name: string; class: TokenClass; px: number }[];   // tokens' lengths, plus spacingBase as { name: "unit", class: "spacing" }
  fonts: { name: string; text: string }[];                       // named --font-* families, as text only
  other: number;                                                 // named weights + unclassified
};
export function cssVarSnapshot(vars: readonly AppCssVar[], rootFontSize: number): CssVarSnapshot;      // S239, via classifyCssVars
```

```ts
// main/services/design-canvas/design-md/lint-client.ts, lint-worker.ts, reader.ts (S237)
export type DesignMdComponent = { name: string; properties: { name: string; kind: string; value: string }[] };   // kind "unresolved" for {unresolved}
// DesignMdLintResult gains components: DesignMdComponent[] (≤ 40 × 20, strings ≤ 200, capped in the worker and again in reader.ts).
// DesignMdOkState gains components and prose.
// main/services/design-canvas/design-md/prose.ts (new; owns the type, no renderer import)
export type ProseBlock = { type: "p" | "li"; text: string };
export const DESIGN_MD_PROSE_LIMITS = { bytes: 4096, blocks: 60 } as const;
export function proseSections(content: string): { overview?: ProseBlock[]; dosAndDonts?: ProseBlock[] };
// main/services/design-canvas/design-md/tool.ts: design_system read maps components and prose out (unchanged answer).
// main/handlers/design-canvas.ts: the ok reply gains components and prose; the missing reply gains target (draftTarget); DesignSystemReply in renderer/lib/ipc.ts too.
// design-md/tool.ts: export function draftTarget(config: CanvasConfig | null, appRoot: string): string;   // override only if isSafeWorkspaceRelativePath(…, {extension: ".md"})
// design-md/tool.ts imports STATUS_WORDS from renderer/shared/design-canvas/design-md-status.ts (answers unchanged).
```

```ts
// main/services/design-canvas/design-md/watcher.ts (new)
export const DESIGN_MD_WATCH_LIMITS = { debounceMs: 150, lookupFolders: 8, appRootsPerChat: 8, folders: 64 } as const;
export type DesignMdWatcherDeps = {
  platform: NodeJS.Platform;
  watch?: (path: string, options: { recursive: false; persistent: false }, listener: (event: string, name: string | null) => void) => { close(): void; on?(event: "error", fn: (error: NodeJS.ErrnoException) => void): void };
  pinFolder?: (folder: string) => Promise<WatchedFolderPin | { refused: string } | { failed: string }>;   // Linux: linuxPin (wraps 4b's linuxPinFolder); macOS: macPinFolder
  workspaceRoot(workspaceId: string): Promise<string | null>;
  // workspace-relative: file = located path, targetFile = its link target (inside the workspace), lookup = folders to wait in,
  // override = canvas.json's designMd, overrideWait = nearest existing ancestor folder + next segment name while its folder is missing
  // lookup: foldersUp(appRoot) up to the located file's folder (exclusive of it when found, up to "." when missing), [] when source is "config"
  locate(workspaceId: string, appRoot: string): Promise<{ file?: string; source?: DesignMdSource; targetFile?: string; lookup: string[]; override?: string; overrideWait?: { folder: string; name: string } }>;
  onChanged(event: { workspaceId: string; appRoot: string; watchFailed?: true }): void;
  log(code: string): void;
  enabled(): boolean;
};
export class DesignMdWatcher {
  constructor(deps: DesignMdWatcherDeps);
  /** Replaces one chat's list; a seq that isn't newer is ignored. */
  set(chatId: string, workspaceId: string, seq: number, appRoots: readonly string[]): Promise<{ failed: string[] }>;
  clearChat(chatId: string): void;
  forgetWorkspace(workspaceId: string): void;
  closeAll(): void;
}
// main/handlers/design-canvas.ts
// "designCanvas:stylesWatch" (chatId, {seq, appRoots}) → { failed: string[] } | { error: "unavailable" }
// "designCanvas:placeStyles" (chatId, {appRoot, pageId}) → { placed: string; pageId: string } | { already: string; pageId: string }
//                                                           | { error: "unavailable" | "unknown-root" | "full" }
export const DESIGN_SYSTEM_CHANGED_CHANNEL = "designCanvas:designSystemChanged";   // { workspaceId, appRoot, watchFailed?: true }

// main/handlers/design-canvas-sender-resets.ts (new; design-canvas-main.ts uses it)
export function createSenderResets(): (sender: { on(e: string, fn: () => void): unknown; once(e: string, fn: () => void): unknown }, key: string, reset: () => void) => void;
// WeakMap<sender, Map<key, reset>>: the same key replaces its callback; listeners attached once; each key's callback runs once on did-navigate, render-process-gone or destroyed
// registerDesignCanvasHandlers deps: whenSenderResets?(event, key: string, reset): void; senderOf?(event): object | null   (design-canvas-main.ts: event.sender)
// designCanvas:view registers under "views"; designCanvas:stylesWatch under "stylesWatch"

// main/services/chat-application-service.ts deps: designStylesWatch?: { clearChat(chatId: string): void }   (setDesignMode off)
// main/services/chat-application-service-main.ts: releaseChatContext and invalidateChatWorkspaceContext call designMdWatcher.clearChat
// main/services/design-canvas/cleanup.ts: createDesignChatCleanup deps gain stylesWatch?: { clearChat(chatId: string): void }
// main/index.ts: designMdWatcher.closeAll() on quit
```

```ts
// main/services/design-canvas/styles-frames.ts (new)
export type PlaceStylesResult = { placed: string; pageId: string } | { already: string; pageId: string } | { error: "full" | "unavailable" };
export function placeStylesFrame(doc: DesignCanvas, input: { appRoot: string; title: string; pageId: string; createdBy: "person" | "aiden";
  view: CanvasView; newId(): string }): { doc: DesignCanvas; result: PlaceStylesResult };   // used inside store.update by all three callers
```

```ts
// main/services/design-canvas/design-md/live-tokens.ts (new)
export function liveTokenSnapshot(vars: readonly AppCssVar[], rootFontSize: number): Omit<DesignTokenSnapshot, "name">;   // S240
export function mergeDraftSnapshots(files: DesignTokenSnapshot, live: Omit<DesignTokenSnapshot, "name"> | null): DesignTokenSnapshot;
// design-md/draft.ts: designMdDraftFor(workspaceRoot, appRoot, signal, live?: () => Promise<{vars; rootFontSize} | null>)
// design-md/tool.ts: onDraft?(drafted: { target: string; appRoot: string }): void   (S241)
// design-md/turn.ts: DesignMdTurnDeps gains placeStyles?(appRoot: string): Promise<void> and liveTokens?(appRoot, signal)
// design-md/turn-wiring.ts: designMdTurnDeps's services pick gains "placeStyles" | "liveTokens" (both optional, forwarded as given)
// app-frames/app-inspect.ts
export function acquireAppInspectSlot(workspaceId: string, signal?: AbortSignal, options?: { schedule?: Schedule; waitMs?: number }): Promise<() => void>;   // waitMs defaults to APP_INSPECT_WAIT_MS
export function readAppTokensForDraft(
  deps: {
    servers: RunningAppServers & { clearSettled?(origin: string): Promise<void>; apps: RunningAppServers["apps"] & Pick<DesignAppServers, "routes"> };
    registry: () => Pick<AppFrameRegistry, "addExportContents" | "lastExportRequest"> | null;
    inspectWindow?: AppInspectWindowDeps;
  },
  input: { workspaceId: string; appRoot: string; signal?: AbortSignal },
): Promise<{ vars: AppCssVar[]; rootFontSize: number } | null>;   // S240: one 10 s deadline over slot + load + script; origin re-checked after the slot
// main/services/design-canvas/app-labels.ts (new): designAppLabel(snapshot, appRoot): string — the picker's label, moved from the handler
// design-md/turn-wiring.ts: designStylesPlaceable(chat: { designLive; workspace; bot; assistantMode; windowless; canvasHoldable; placeFrameExcluded }): boolean
```

```ts
// renderer/design/styles-frame-data.ts (new)
export function useDesignSystemRead(chatId: string, workspaceId: string, appRoot: string, enabled: boolean): { status: "loading" } | { status: "ready"; reply: DesignSystemReply } | { status: "unavailable" };
export function useStylesWatch(chatId: string, workspaceId: string, appRoots: readonly string[], shown: boolean): { failed: ReadonlySet<string> };   // failed also from watchFailed broadcasts
// renderer/design/nodes/design-node-context.ts: DesignNodeContextValue gains
//   workspaceId: string; stylesWatchFailed(appRoot: string): boolean; firstLiveAppFrame(appRoot: string): { frameId: string; title: string } | null;
// renderer/design/font-availability.ts (new)
export function fontAvailable(family: string, measure?: (font: string, text: string) => number): boolean;   // S236
// renderer/design/nodes/styles-node.tsx (new)
export function StylesNode(props: NodeProps): React.JSX.Element;   // registered as designNodeTypes.styles
// renderer/lib/ipc.ts (designCanvasApi)
placeStyles: (chatId: string, request: { appRoot: string; pageId: string }) => invoke<…>("designCanvas:placeStyles", chatId, request),
stylesWatch: (chatId: string, request: { seq: number; appRoots: string[] }) => invoke<…>("designCanvas:stylesWatch", chatId, request),
onDesignSystemChanged: (listener: (event: { workspaceId: string; appRoot: string; watchFailed?: true }) => void) => () => void,
```

```ts
// renderer/shared/design-canvas/element-chips.ts (on 5a's union, D3)
export type DesignTokenChip = { kind: "token"; id: string; appRoot: string; token: string; value: string; designMdPath: string };
export type DesignDraftChip = { kind: "draft"; id: string; appRoot: string; target: string };
// DesignChip gains both; DESIGN_TOKEN_CHIP_LIMITS = { token: 200, value: 200, path: 512 } as const.
```

## Global Constraints

- **Flag off is today.** Every task that adds behaviour has a flag-off case matching the Feature flag list.
- **Network posture (AGENTS.md, S5, S71).** 5b adds no network call. Nothing contacts models.dev, a font service, a registry or any host. The draft's probe reaches only the app's own dev server on this computer, through `design_inspect`'s hidden window and its localhost-only policy.
- **No background work.** The watcher runs only while a Styles frame is mounted on a shown canvas; the probe only inside a `draft` call. Nothing polls or retries.
- **Untrusted data (S11, S149).** `DESIGN.md` content (tokens, components, prose, findings) and page variables are bounded and parsed field by field, and drawn as text. They reach Aiden only as JSON values inside `<attached-design-elements>`, under the guard line. **Page data never decides a scope or permission:** which app root a frame, a watch, a chip or a probe is for comes from the canvas document and main's app snapshot; which folders are watched comes from main's locate; the draft's target comes from main.
- **Tickets at the gesture.** Add ▸ Styles frame, Draft DESIGN.md and every token chip take their ticket synchronously before any await (S168). The watch list carries `seq` so a late call is ignored.
- **Files.** 5b opens no file for writing and deletes nothing, so no rollback deletes a file. `DESIGN.md` and `canvas.json` reads stay on DM's pinned reader and `readCanvasConfig`. The watcher opens folders only, race-safely (S238): on Linux, `linuxPinFolder`'s `O_NOFOLLOW` descriptor and a watch on `/proc/self/fd/<fd>`; on macOS, `O_NOFOLLOW_ANY` alone (never with `O_NOFOLLOW`) and a device-and-inode check before and after the watch starts.
- **Analytics.** None (S243).
- **IPC contract.** As S243. `main/handlers/ipc-contract.test.ts` must pass.
- **UI rules** (AGENTS.md, `GUI.md`, `docs/design-guide.md`, `docs/settings-design-system.md`). Read `docs/chatgpt-desktop-ui-inspiration.md` and `docs/chatgpt-ui-element-specimen.html` before Tasks 8 and 9. Then:
  - shared `Button` (squircle), `Tooltip`, `DropdownMenu` and the semantic tokens from `renderer/styles.css` and `renderer/shared/appearance.ts`;
  - borderless surfaces; soft status fills on finding labels, never coloured borders or outlines; no decorative borders around swatches, sections or items;
  - the neutral `focus-visible` ring on every item button;
  - motion only through the motion tokens (the enter and leave fade), none under Reduce Motion;
  - no brain icons; no new colours, type steps or radii.
- **Accessibility.**
  - The frame body is a `region` labelled "Styles for <app>"; each section has a heading.
  - Every item is a button with a full name; swatch colour is also in text.
  - Findings carry their severity in text, not colour alone.
  - The entered frame passes `auditAccessibility` inside the new E2E spec. `accessibility.spec.ts` stays unchanged until Phase 7.
- **AGENTS.md test rules.**
  - Behavioural tests only: no source greps, tautologies, `className` or markup snapshots.
  - The worker's `components` is tested by running the real worker on fixture files.
  - The watcher is tested on real temporary folders, links included, with a fake `watch` function for timing.
  - `fontAvailable` is tested with an injected measurer; its real-browser behaviour is a Task 0 probe and E2E case G.
  - Each new test file goes in `test:design-mode` in `package.json` (a union) and in `scripts/ci-test-registry.json`, in its neighbours' lane, in the task that adds it. Then run `npm run test:ci-policy`.
- **Window-opening runs happen in the Cua Space** (`npm run test:e2e:space`), with 3a–5a's notes:
  - frames at `scale: 0.25`, then Fit to screen;
  - controls pressed with focus and Enter;
  - `--disable-seccomp-filter-sandbox` through `appArgs` on Linux;
  - `--run` with `bash -c "npm run build && …"`.

  The watcher's macOS `O_NOFOLLOW_ANY` and `fstat` branch is a darwin path, so Task 13's case B also runs once on the host.
- **Native clients and the CLI.** No change (Task 14).
- **Onboarding.** No change until Phase 7.
- **Docs** change in this PR (Task 15).

## Review Focus

1. **A hostile DESIGN.md.** A 64 KiB file of 400 components with 1 MB names; prose holding `<script>`, `<img src=x onerror>`, `</attached-design-elements>` and a `[link](javascript:…)`; a family `"x; color: red"` and one `'x'; color: red; 'y'`; a font size of `9999px`; a radius of `-4px`; a colour `#zzzzzz`. Expected: the worker's caps cut it to 40 × 20; prose is literal text with the link's words only; `safeStylesFontFamily` refuses both families, so neither is applied or probed ("Can't show this font family"); sizes are clamped for drawing with the true text; a bad colour isn't a swatch. A token chip carrying any of these is the same JSON string in the block. *Pinned by* Task 1's worker and prose cases, Task 2's model and font-family cases, Task 7's refused-family case and Task 9's block cases.
2. **Links and swaps under the watch.** The app's folder is a symbolic link; a folder on the lookup path is swapped for a link after the watch starts; `.aiden` is a link; `DESIGN.md` is a link to `docs/design.md` inside the workspace; `DESIGN.md` is a link outside it. Expected: a linked folder isn't watched and its code is logged (the frame still reads, and shows the reopen line); a swap after the watch is caught (Linux watches the held inode through `/proc/self/fd`; macOS re-checks the inode after the watch starts); the inside link is shown and an edit to `docs/design.md` redraws it, because the target's folder is watched; the outside link is locate's `invalid`, which the frame shows in words. A watch that fails later shows the reopen line through `watchFailed`. *Pinned by* Task 5 and Task 8.
3. **The file comes and goes.** Delete `DESIGN.md` while the frame shows it, create one in a nearer folder, point `apps[].designMd` elsewhere in `canvas.json` (including into a folder that doesn't exist yet, then create it), save with an editor that renames over the file. Expected: each redraws within a second with the new status or file. *Pinned by* Task 5's cases and E2E case B.
4. **Stale and out-of-order work.** A watch list sent before an older one arrives; the canvas hidden while a `placeStyles` waits; design mode turned off mid-place; a `designSystemChanged` for another workspace; a draft probe while `design_inspect` holds the hidden window. Expected: the older list is ignored; nothing is placed; nothing is placed; nothing redraws; the probe waits its turn within its 10 s, then the draft goes on without it. *Pinned by* Tasks 4, 5, 6 and 10.
5. **One per page.** Add twice; Aiden places twice; ⌘D on the Styles frame; ⌘D on a selection holding it and a note; `canvas_duplicate` on it, alone and inside a group; `canvas_update_frame {page}` onto a page that has one; a stored document with two for one app root on a page; duplicate the page; draft twice in one turn, the first target unwritten. Expected: `already` and a focus each time; ⌘D selects the existing frame and copies only the note; `canvas_duplicate` refuses in words and copies the group's other members; the move is refused; the parser keeps the first; the duplicate page has its own; one frame per turn, for the written target. *Pinned by* Tasks 3, 4 and 11.
6. **Window and chat lifetimes.** Reload the canvas window; open two canvases in one window and close one; turn design mode off; delete the chat; move it to another workspace; quit. Expected: each clears that chat's watches (and only that chat's), and `designCanvas:view`'s unmount still runs on reload. *Pinned by* Task 5.

---

## Tasks

### Task 0: Baseline, 5a and probes

- [ ] Confirm the branch is `t3/design-mode-v2-p5b` on `origin/t3/design-mode-v2-p5`. Merge `origin/t3/design-mode-v2-p5` again (no rebase), grep for conflict markers, and go through [Dependencies on 5a](#dependencies-on-5a). Record in As built which 5a tasks were in the merge.
- [ ] Run `npm ci`, `npm run build:native:c`, `npm run build:vcc`, and `npm ci` in `packages/cli`.
- [ ] Recheck each "What exists today" row with `rg -n`, and update the table if anything moved.
- [ ] **Probe 1 (folder watch events, S238).** In a scratch script on the macOS host and in the Space, `fs.watch` a temporary folder non-recursively and record the `(event, filename)` pairs for: `writeFile` of `DESIGN.md`; an editor-style save (write `DESIGN.md.tmp`, rename over `DESIGN.md`); `unlink`; and creating `.aiden/canvas.json`. Expected: each names the file at least once. A platform that reports `filename: null` for any of them makes the watcher treat a null name as a match in that folder.
- [ ] **Probe 2 (font probe, S236).** In the built app's renderer devtools (Space), run `fontAvailable` on `"Aiden Missing Font Zz"`, `"DejaVu Sans"` (Linux) or `"Helvetica"` (macOS host), and `"sans-serif"`. Expected: false, true, true.
- [ ] **Probe 3 (0.4.0's components).** Run the real worker over `design-md/fixtures/valid.md` and a fixture with a `components:` group (colour, dimension, typography and a `{colors.primary}` reference). Record the shape of `state.components` (names, property kinds, resolved and unresolved values). It seeds Task 1's test.
- [ ] **Probe 4 (macOS folder pin, S238).** On the macOS host, in a scratch script: `fs.openSync(dir, O_RDONLY | O_DIRECTORY | O_NOFOLLOW_ANY)` on a real temp folder succeeds; the same on a folder reached through a linked parent fails; adding `O_NOFOLLOW` gives `EINVAL`. Record the error codes; `macPinFolder` maps the second to a refusal.
- [ ] **Probe 5 (Linux fd watch, S238).** In the Space: `fs.watch("/proc/self/fd/N")` on a held folder reports `writeFile` and rename saves with file names, as 4b relies on. Record the pairs beside Probe 1's.
- [ ] Run `npm run test:design-mode` and `npx tsc --noEmit -p .`. Expected: PASS. Record any failure as pre-existing.

### Task 1: Components and prose on the design-system read

**Files:**
- Modify: `main/services/design-canvas/design-md/lint-worker.ts` (`components` from `state.components`, `{unresolved}` as `kind: "unresolved"`, capped, S237)
- Modify: `main/services/design-canvas/design-md/lint-client.ts` (`DesignMdComponent`, the result field)
- Create: `main/services/design-canvas/design-md/prose.ts` (owns `ProseBlock`)
- Modify: `main/services/design-canvas/design-md/reader.ts` (`components`, capped again, and `prose` on the ok state, from the same pinned bytes)
- Create: `renderer/shared/design-canvas/design-md-status.ts` (`STATUS_WORDS` moved from `tool.ts`, `designMdStatusWords`, and `DESIGN_MD_MAX_BYTES` moved from `reader.ts`, which re-exports it so its importers don't change); `tool.ts` imports the words
- Modify: `main/services/design-canvas/design-md/tool.ts` (`design_system read` maps both out)
- Modify: `main/services/design-canvas/design-md/tool.ts` (export `draftTarget(config, appRoot)`: the override when `isSafeWorkspaceRelativePath(override, {extension: ".md"})` passes, else `<appRoot>/DESIGN.md`; used by `draft`)
- Modify: `main/handlers/design-canvas.ts` (the ok reply; `target` from `draftTarget` on the `missing` reply), `renderer/lib/ipc.ts` (`DesignSystemReply`)
- Test: `main/services/design-canvas/design-md/prose.test.ts` (new, `core-git`); extend `lint-client.test.ts`, `reader.test.ts`, `tool.test.ts`, `main/handlers/design-canvas.test.ts`

**Interfaces:**
- Consumes: 5a's reader and reply (D5).
- Produces: `DesignMdComponent`, `proseSections`, `ProseBlock`, `designMdStatusWords`, `draftTarget`, the widened reply. Nothing here imports Task 2's `styles-frame.ts`, so Task 1 type-checks alone.

- [ ] **Step 1: Write the failing tests.**
  - `lint-client.test.ts` (the real worker, Probe 3's fixture):
    - `"components report each property, colours as hex and references resolved or {unresolved}"`;
    - `"41 components and 21 properties are cut to 40 and 20, and a 1 MB name to 200 characters"`;
    - `"a property referencing {colors.missing} is kind unresolved with the reference as its value"`.
  - `prose.test.ts`:
    - `"Overview and Do's and Don'ts bodies become paragraphs and list items"`;
    - `"Brand & Style is read as the Overview; Dos and Don'ts and Do's & Don'ts match too; only the first of each counts"`;
    - `"front matter and fenced code are skipped, so a heading inside a code block isn't a section"`;
    - `"a ### subheading inside ## Overview stays in the Overview; the next ## heading ends it"`;
    - `"emphasis markers are dropped and a link keeps only its words, javascript: links included"`;
    - `"design_system and brand_primary keep their underscores; _word_ loses them"`;
    - `"a 64 KiB line of unclosed [ and ( finishes quickly and stays text"` (a time bound of 100 ms on the real scanner, an independent oracle for linear parsing);
    - `"<script> and <img onerror> stay literal text"`;
    - `"a body over 4 KiB is cut with an ellipsis, and past 60 blocks the rest are dropped"`.
  - `reader.test.ts`: `"the ok state carries components and prose from the one pinned read"` (a fake `readPinned` counting opens: one); `"a lint result over the caps is cut to 40 × 20 × 200 by the reader too"` (a fake lint client returning 50 components).
  - `tool.test.ts`: `"design_system read's answer is unchanged by components and prose"`, against the fixture's stored expected answer; `"each status's words are unchanged"` (too-large gives "This DESIGN.md is over 64 KiB, so it isn't checked."); `"draftTarget takes a safe .md override, and falls back to <appRoot>/DESIGN.md for ../x.md, an absolute path or a .txt"`.
  - `design-canvas.test.ts`: `"designSystem's ok reply has components and prose"`; `"a missing reply names the draft target: the canvas.json override, else <appRoot>/DESIGN.md"`; `"the acceptance fields are unchanged"`; `"flag off: unavailable"`.
- [ ] **Step 2: Run** `npx tsx --test main/services/design-canvas/design-md/prose.test.ts main/services/design-canvas/design-md/lint-client.test.ts main/services/design-canvas/design-md/reader.test.ts main/services/design-canvas/design-md/tool.test.ts main/handlers/design-canvas.test.ts`. Expected: FAIL.
- [ ] **Step 3: Implement** as S237 says.
- [ ] **Step 4: Run** the same, then `node --check scripts/design-md-packaged-acceptance.mjs`. Expected: PASS. Register `prose.test.ts`, run `npm run test:ci-policy`, and commit `feat(design): DESIGN.md components and guidance on the design-system read (5b)`.

### Task 2: The frame's view model

**Files:**
- Create: `renderer/shared/design-canvas/styles-frame.ts`
- Test: `renderer/shared/design-canvas/styles-frame.test.ts` (new, `core-git`, the lane of v2's `design-tokens.test.ts`)

**Interfaces:**
- Consumes: Task 1's reply; 5a's `tokenColorToHex`, `classifyCssVars`, `AppCssVar`, `TokenClass`.
- Produces: `stylesModel`, `drawnPx`, `cssVarSnapshot`, `safeStylesFontFamily`, `StylesProseBlock` and the types in Interfaces.

- [ ] **Step 1: Write the failing tests.** Hand-written replies throughout.
  - `"colors.light.primary and colors.dark.primary pair in one row; colors.dark.accent alone leaves its light cell empty; colors.brand stays in the base grid in file order"`;
  - `"a colour with alpha is marked; #zzzzzz isn't a swatch"`;
  - `"typography parts give px for size, line height and letter spacing, with 1.5rem as 24px and a unitless line height of 1.5 on 16px as 24px"`;
  - `"drawnPx clamps a 9999px size to 96, a -4px radius to 0 and a 900px spacing to 480, and keeps the text"`;
  - `"findings keep their severity, rule, path and message; an unknown severity is info"`;
  - `"a reply with no spacing tokens gives an empty spacing list, not a missing one"`;
  - `"cssVarSnapshot classes colours and lengths, shows --spacing as spacing unit 4px, lists --font-sans as text, and counts weights and the rest as other"`;
  - `safeStylesFontFamily`: `"Inter, sans-serif gives \"Inter\", sans-serif"`; `"'Helvetica Neue' loses its quotes and is double-quoted"`; `"x; color: red, 'x'; color: red; 'y', a{}, url(x), a backslash and a control character are each refused whole"`; `"nine families or 201 characters are refused"`;
  - `"a typography level with no fontFamily is family none, drawn without a font note; a refused one is refused; a safe one is ok with its quoted first family"`;
  - `"a component property kind unresolved shows its reference text and no swatch"`.
- [ ] **Step 2: Run** `npx tsx --test renderer/shared/design-canvas/styles-frame.test.ts`. Expected: FAIL.
- [ ] **Step 3: Implement** as S236 and S239 say.
- [ ] **Step 4: Run.** Expected: PASS. Register it, run `npm run test:ci-policy`, and commit `feat(design): the Styles frame's view model (5b)`.

### Task 3: The `styles` kind in the document

**Files:**
- Modify: `renderer/shared/design-canvas/schema.ts` (the kind, `STYLES_FRAME_BOX`, parsing `title` and `appRoot`, `stylesFrameOn`, `designMinBox`, per-axis clamping in `parseFrame`, the per-`(pageId, appRoot)` dedupe in `parseDesignCanvas`)
- Modify: `renderer/shared/design-canvas/placement.ts` (`clampSize`'s `axis`; `copyFrames` skips `styles` sources and returns `existing`) and `renderer/shared/design-canvas/pages.ts` (`moveFramesToPage` keeps back a `styles` frame the target page has and returns `kept`; `duplicatePage`, which has its own copy loop and doesn't call `copyFrames`, copies it)
- Modify: `renderer/design/canvas-adapter-core.ts` (`applyNodeChanges` clamps per axis; `duplicateFrames` returns `{doc, existing}`)
- Modify: `renderer/design/nodes/frame-parts.tsx` (`DesignNodeResizer`'s `minWidth` and `minHeight`)
- Modify: `renderer/design/item-names.ts` (`designKindName`: "Styles") and `renderer/design/design-side-panel.tsx` (`kindIcon`: `Palette`; flag off: Layers, `fitSelection` and `presentedFrameIds` read the flag-gated frame list)
- Modify: `renderer/design/design-canvas.tsx` (the flag-gated frame list for nodes, Layers, fit and Copy as image; ⌘D selects `existing` with "Already on this page")
- Modify: every other caller of `copyFrames`, `moveFramesToPage` and `duplicateFrames` for the new return shapes (`npx tsc --noEmit -p .` lists them)
- Test: extend `renderer/shared/design-canvas/schema.test.ts`, `renderer/shared/design-canvas/pages.test.ts`, `renderer/design/canvas-adapter-core.test.ts`, `renderer/design/design-side-panel-layers.test.tsx`, `renderer/design/design-canvas.test.tsx`

- [ ] **Step 1: Write the failing tests.**
  - `schema.test.ts`: `"a styles frame with a safe appRoot parses, keeps its box, and a stored 100 × 100 box comes back 480 × 360"`; `"a stored 600 × 200 styles frame keeps its width and grows to 360 high"`; `"a styles frame with an unsafe or missing appRoot is dropped"`; `"two styles frames for one app root on a page keep the first and count one dropped; two app roots, or two pages, keep both"`; `"a note's minimum is unchanged"`.
  - `canvas-adapter-core.test.ts` (there's no `placement.test.ts`; `copyFrames` is tested through `duplicateFrames`): `"a resize below 480 × 360 stops at it, per axis"`; `"⌘D of a lone styles frame copies nothing and reports it as existing"`; `"⌘D of a styles frame and a note copies the note only"`; `"⌘D of a group holding a styles frame copies the group and its other members"`.
  - `pages.test.ts`: `"duplicating a page copies its styles frame"`; `"moving a styles frame to a page that has one for its app root keeps it where it was and lists it in kept"`; `"moving it to a page without one moves it"`; `"moving a group holding a styles frame onto a page with one for its app root moves the group, keeps the styles frame on its page without a groupId, and leaves its comments with it"`; `"moving two styles frames for one app root from two pages onto an empty page moves the first and keeps the second"`.
  - `schema.test.ts` (placement through the shared helper): `"placeFrame of a 300 × 200 styles frame comes out 480 × 360, and a note's box is unchanged"`.
  - `design-side-panel-layers.test.tsx`: `"a styles frame is listed as Styles with its title; flag off it isn't listed"`.
  - `design-canvas.test.tsx`: `"flag off: a stored styles frame isn't drawn or listed, Fit to screen ignores it, and saving keeps it in the document byte for byte"`; `"flag on: ⌘D on a Styles frame selects it and announces Already on this page"`.
- [ ] **Step 2: Run** `npx tsx --test renderer/shared/design-canvas/schema.test.ts renderer/shared/design-canvas/pages.test.ts renderer/design/canvas-adapter-core.test.ts renderer/design/design-side-panel-layers.test.tsx renderer/design/design-canvas.test.tsx`. Expected: FAIL.
- [ ] **Step 3: Implement.** Every exhaustive switch on `DesignFrameKind` gains a case (`npx tsc --noEmit -p .` finds them).
- [ ] **Step 4: Run.** Expected: PASS, with every existing schema and canvas case unchanged. Commit `feat(design): the styles frame kind (5b)`.

### Task 4: Placing it: the person, Aiden and `canvas_read`

**Files:**
- Create: `main/services/design-canvas/styles-frames.ts` (`placeStylesFrame`)
- Modify: `main/handlers/design-canvas.ts` (`designCanvas:placeStyles`, modelled on `designCanvas:placeAppRoute` but through `liveChat`, with `isAppRoot` and `pickerApps(snapshot)` membership; its title from `designAppLabel`)
- Create: `main/services/design-canvas/app-labels.ts` (`designAppLabel`, moved from the handler's `pickerApps` label logic; the handler's `pickerApps` uses it). Test: `main/services/design-canvas/app-labels.test.ts` (new, `core-git`): `"designAppLabel gives a candidate's name, a started app's framework label for ., and the appRoot itself when it's not in the snapshot"`. The handler's Add ▸ Page from app… cases in `design-canvas.test.ts` keep passing unchanged through the moved helper
- Modify: `main/services/design-canvas/canvas-tools.ts`:
  - `"styles"` in `LIVE_PLACED_KINDS`, and `appRoot` described for both kinds when `appsOn`;
  - `title` stays required for every kind, and `appRoot` is required for `styles`;
  - a `placeStyles` branch beside `placeAppFrame`, with `DEFAULT_BOX`'s `Exclude` list gaining `"styles"`;
  - the description sentence beside `APP_PLACE_SENTENCE`;
  - when `appsOn` is false, `canvas_read` strips `styles` frames from the document before `describeCanvas`, `remember` and the snapshot;
  - `canvas_duplicate` refuses a lone `styles` source before `copyFrames`;
  - `canvas_update_frame`: `{page}` onto a page that has one is refused, and a resize clamps per axis with `designMinBox`.
- Modify: `renderer/shared/design-canvas/canvas-summary.ts` (`summarizeFrame` for `styles`: the `CanvasFrameSummary` base fields plus `appRoot`)
- Modify: `renderer/lib/ipc.ts` (`placeStyles`)
- Modify: `renderer/design/design-toolbar.tsx` (Add ▸ Styles frame, the app submenu, the ticket, the focus on `already`)
- Test: `main/services/design-canvas/styles-frames.test.ts` (new, `core-git`); extend `main/handlers/design-canvas.test.ts`, `main/services/design-canvas/canvas-tools.test.ts`, `renderer/design/design-canvas.test.tsx` (the toolbar renders inside it; there is no `design-toolbar.test.tsx`)

**Interfaces:**
- Consumes: Task 3's kind and `stylesFrameOn`; `placeFrame`, `designTurnPages`, `pickerApps`, `stillFraming`.
- Produces: `placeStylesFrame` (Task 11 uses it), `designCanvasApi.placeStyles`.

- [ ] **Step 1: Write the failing tests.**
  - `styles-frames.test.ts`: `"places a 960 × 720 frame on the page beside the view"`; `"a second for the same app root on that page is already"`; `"another app root, or another page, places a new one"`; `"a full canvas answers full"`.
  - `design-canvas.test.ts`:
    - `"placeStyles places for a known app root with createdBy person and the picker label as title, one save"`;
    - `"placeStyles works with no route discovery dependency"` (a fake `appFrames` without `apps.routes`);
    - `"an unsafe app root, or one not in the snapshot, answers unknown-root; flag off or a Bot chat answers unavailable"`;
    - `"leaving design mode while it waits writes nothing"` (`beforeWrite`).
  - `canvas-summary.test.ts` (`renderer-other`, as today): `"a styles frame summarizes with id, kind, title, box, createdBy and appRoot, plus locked, hidden and groupId when set"`.
  - `canvas-tools.test.ts`:
    - `"canvas_place_frame kind styles with title and appRoot places on the turn's page and answers already for a second"`;
    - `"an appRoot that isn't a detected app is refused; a missing appRoot is refused with the detected roots listed"`;
    - `"canvas_read lists a styles frame with the summary's base fields and appRoot, and nothing about the file"`;
    - `"flag off: a document holding a styles frame gives the same canvas_read answer (frame counts, page lists, outsideView, omitted) as the same document without it, and canvas_update_frame can't name its id"`;
    - `"flag off: the kind enum, the schema and the description are byte-identical"`;
    - `"canvas_duplicate of a lone styles frame is refused in words; of a group holding one, the group's other members are copied and withIt counts them"`;
    - `"canvas_update_frame moving a styles frame, or a group holding one, to a page with one for its app root is refused and nothing is saved; resizing it below 480 × 360 stops at it"`;
    - `"flag off: canvas_update_frame, canvas_remove_frame, canvas_duplicate and canvas_focus refuse a styles frame's id with the no-such-frame error, and canvas_arrange's page set leaves it out and doesn't move it"`; `"flag off: a connector from or to a styles frame's id is refused like an unknown id"`; `"flag off: canvas_page's frame counts match canvas_read's"`;
    - `"canvas_place_frame kind styles with w 300 and h 200 places 480 × 360"`.
  - `design-canvas.test.tsx`: `"Add ▸ Styles frame places at once with one app, offers a submenu with two, and is disabled with none"`; `"an already answer selects and shows the existing frame"`; `"a reply after the page changed is dropped"`.
- [ ] **Step 2: Run** `npx tsx --test main/services/design-canvas/styles-frames.test.ts main/services/design-canvas/app-labels.test.ts main/handlers/design-canvas.test.ts main/services/design-canvas/canvas-tools.test.ts renderer/shared/design-canvas/canvas-summary.test.ts renderer/design/design-canvas.test.tsx`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** the same, plus `npx tsx --test main/handlers/ipc-contract.test.ts main/services/on-demand-tools.test.ts main/services/prompt-prefix-stability.test.ts`. Expected: PASS. Register both new files (`styles-frames.test.ts` and `app-labels.test.ts`), run `npm run test:ci-policy`, and commit `feat(design): place a Styles frame from Add or canvas_place_frame (5b)`.

### Task 5: The DESIGN.md watcher

**Files:**
- Create: `main/services/design-canvas/design-md/watcher.ts` (`DesignMdWatcher`, `macPinFolder`)
- Modify: `main/services/design-canvas/design-md/locate.ts` (the found answer gains `searched`, the folders walked before the hit, as the missing answer already has; the watcher's `lookup` is that list for `app`, `ancestor` and `workspace` sources and `[]` for `config`; `targetFile` for a linked `DESIGN.md`, from the `realpath` and credential check it already runs; `overrideWait` for an override whose folder is missing)
- Modify: `main/handlers/design-canvas.ts`:
  - `designCanvas:stylesWatch` with `isAppRoot` + `pickerApps(snapshot)` filtering;
  - `WeakMap<object, Set<string>>` from `senderOf(event)` to chat ids;
  - one `"stylesWatch"` reset per sender;
  - `designCanvas:view` passes the `"views"` key;
  - the `whenSenderResets` and `senderOf` dep types.
- Create: `main/handlers/design-canvas-sender-resets.ts` (`createSenderResets`: a `WeakMap` of keyed callback maps, listeners attached once per sender)
- Modify: `main/handlers/design-canvas-main.ts` (`whenSenderResets` uses `createSenderResets`, replacing the early-returning `WeakSet`; `senderOf: (event) => event.sender`)
- Modify: `main/services/chat-application-service.ts` (`setDesignMode(chatId, false)` calls `deps.designStylesWatch?.clearChat`) and `main/services/chat-application-service-main.ts` (wire it; `releaseChatContext` and `invalidateChatWorkspaceContext` call `clearChat`)
- Modify: `main/services/design-canvas/cleanup.ts` (`createDesignChatCleanup`'s optional `stylesWatch` dependency in `forgetChat`)
- Modify: `main/services/design-canvas/main.ts` (declare `designMdWatcher` above `designCanvasChatCleanup` (`:121`), whose lazy `stylesWatch` closure calls it; `onChanged` broadcasts `DESIGN_SYSTEM_CHANGED_CHANNEL`; `forgetWorkspace` wiring)
- Create: `main/services/design-canvas/design-mode-exit.ts` (`createDesignModeExit`: the exit handler's three steps, plus `stylesWatch.clearChat`)
- Modify: `main/services/llm-client.ts` (`design_mode {action: "exit"}` calls `createDesignModeExit`'s function with `designMdWatcher`) and `main/index.ts` (`closeAll()` on quit beside `designAppSaveWatcher.closeAll()`)
- Modify: `main/services/design-canvas/app-frames/app-save-watch.ts` (export `confinedFolder`; `linuxPinFolder` and `PinnedFolder` are already exported) and `main/services/design-canvas/app-server/app-page-files.ts` (export `stillAt` and `O_NOFOLLOW_ANY`), with no change in their behaviour. `openHeldFolder` stays private: it opens with `O_NOFOLLOW`, which macOS can't combine with `O_NOFOLLOW_ANY`
- Modify: `renderer/preload-channels.ts` (`designCanvas:designSystemChanged` in the notification list)
- Modify: `renderer/lib/ipc.ts` (`stylesWatch`, `onDesignSystemChanged` through `onNotification`)
- Test: `main/services/design-canvas/design-md/watcher.test.ts` (new, `core-git`); `main/handlers/design-canvas-sender-resets.test.ts` (new, `core-git`); `main/services/design-canvas/design-mode-exit.test.ts` (new, `core-git`); `main/services/design-canvas/cleanup.test.ts` (new, `core-git`); extend `main/handlers/design-canvas.test.ts`, `main/services/chat-application-service.test.ts`, `main/services/design-canvas/design-md/locate.test.ts`

**Interfaces:**
- Consumes: `locateDesignMd`, `readCanvasConfig`, `confinedFolder`, `linuxPinFolder`, `stillAt`, `O_NOFOLLOW_ANY`.
- Produces: `DesignMdWatcher`, `DESIGN_SYSTEM_CHANGED_CHANNEL`, `designCanvasApi.stylesWatch`, `designCanvasApi.onDesignSystemChanged`.

- [ ] **Step 1: Write the failing tests.** Real temporary folders; a fake `watch` that records folders and lets the test fire events; a fake clock.
  - `"a located DESIGN.md watches its folder and .aiden; a change reports once 150 ms after a burst"`;
  - `"a missing DESIGN.md watches the lookup path from the app root up to the workspace, at most 8 folders"`;
  - `"creating DESIGN.md in a nearer folder re-locates: the next report follows the new file"`, run from two starting states: no file at all, and a file at the workspace root while the app root is `apps/web` (the nearer folders `apps/web` and `apps` are watched while the root's file is in use);
  - `"with a canvas.json override in force, the lookup path isn't watched, and a DESIGN.md created in the app root reports nothing"`;
  - `"a missing .aiden/ is watched through the workspace root; a .aiden that is a link is refused"`;
  - `"a changed canvas.json override moves the watch to the new file"`;
  - `"an event for another name in the folder reports nothing"`; with Probe 1's result, `"a null file name counts as a match"` where the probe said so;
  - `"a linked app folder, a linked folder on the lookup path and a linked .aiden are refused and logged by code, never by path"`;
  - `"a DESIGN.md that links to docs/design.md inside the workspace also watches docs/ for design.md"`; `"a link whose target folder is a link is refused for that folder"`;
  - `"an override into design/tokens/system.md with no design/ watches the workspace root for design, then design/ for tokens once it appears, then the file's folder"` (no failure is reported meanwhile);
  - on Linux: `"the watch is on /proc/self/fd/N, not the folder's path"` (the fake `watch` records the path); `"a pin whose real path differs from the folder is refused"` (a fake `pinFolder`); `"linuxPin maps ENOENT, ENOTDIR and ELOOP from linuxPinFolder to a refused folder and EMFILE to a failed watch"` (a fake inner pin that throws each code);
  - on macOS: `"macPinFolder opens with O_NOFOLLOW_ANY and not O_NOFOLLOW"` (a fake `open` records the flags; the real open runs once in the host case below) and `"a folder swapped for another between the open and the watch is caught by verifyAfter and the watch closed"` (the fake `watch` swaps the folder before returning); `"the pin is closed after the watch starts, whether verifyAfter passes or fails"`;
  - `"an error event on a watch after set returned closes that app root's watch for every chat and reports watchFailed once"`;
  - `"creating .aiden/ in the workspace root moves the watch into it, and a canvas.json written there is seen"`;
  - `"confinedFolder's ENOENT on a waiting folder is the missing state (no failure); a link refusal refuses that folder; EACCES fails the app root's watch with its code"` (a fake `confine` returning 4b's `{refused, config}` shapes, plus one real temp-folder case each for the link and the missing folder);
  - host-only, skipped elsewhere: `"darwin: macPinFolder on a real temp folder pins it, and on a real folder whose parent is a link gives ELOOP-style refusal"`;
  - `"two chats on one app root share one watch; it closes when the last chat's list drops it"`;
  - `"a list whose seq isn't newer is ignored"`;
  - `"over 8 app roots per chat, or 64 folders, refuses the rest and reports them as failed"`;
  - `"ENOSPC from watch closes that app root's watch and logs its code once"`;
  - `"flag off: set watches nothing and clears the chat"`;
  - `"forgetWorkspace and closeAll close every watch"`.
  - `design-canvas.test.ts`: `"stylesWatch passes a known app root list with its seq; an unsafe or unknown root is dropped; flag off answers unavailable and clears"`; `"a reset sender clears the chats it asked for and no others, and designCanvas:view's unmount still runs once"` (the deps' `whenSenderResets` is the real `createSenderResets`, `senderOf` returns a fake sender object); `"200 designCanvas:view reports from one sender leave one views callback: a reset unmounts once"`.
  - `design-canvas-sender-resets.test.ts` (an `EventEmitter` as the sender): `"callbacks under two keys for one sender both run on did-navigate, render-process-gone and destroyed"`; `"registering one key 100 times runs only the last callback, once, per reset"`; `"listeners are attached once per sender however many keys register"` (`listenerCount`); `"another sender's reset runs only its own callbacks"`.
  - `chat-application-service.test.ts`: `"turning design mode off clears the chat's style watches"`; `"deleting a chat and moving it to another workspace clear them"` (through the service's deps, with a recording fake).
  - `design-mode-exit.test.ts` (new, `core-git`): `"exit turns design mode off, revokes the chat's grants, clears its style watches and broadcasts the change, for that chat only"` (recording fakes; the order is store, grants, watches, broadcast).
  - `cleanup.test.ts` (new, `core-git`; `cleanup.ts` has no test today): `"forgetChat for a move clears the chat's style watches"`; `"forgetChat without a stylesWatch dependency still forgets the view"`.
  - `locate.test.ts`: `"a found DESIGN.md at the workspace root answers source workspace with apps/web and apps as searched"`; `"an override answers no lookup"`; `"a linked DESIGN.md gives targetFile inside the workspace"`; `"an override whose folder is missing gives overrideWait at the nearest existing ancestor"`.
- [ ] **Step 2: Run** `npx tsx --test main/services/design-canvas/design-md/watcher.test.ts main/handlers/design-canvas-sender-resets.test.ts main/handlers/design-canvas.test.ts main/services/chat-application-service.test.ts main/services/design-canvas/design-md/locate.test.ts main/services/design-canvas/design-mode-exit.test.ts main/services/design-canvas/cleanup.test.ts`. Expected: FAIL.
- [ ] **Step 3: Implement** as S238 says.
- [ ] **Step 4: Run** the same on the macOS host (for the darwin case) and in the Space through `npm run test:e2e:space -- --run "npx tsx --test main/services/design-canvas/design-md/watcher.test.ts"` (for the Linux `/proc` path), plus `npx tsx --test main/handlers/ipc-contract.test.ts main/services/design-canvas/app-frames/app-save-watch.test.ts`. Expected: PASS. Register the four new files (`watcher.test.ts`, `design-canvas-sender-resets.test.ts`, `design-mode-exit.test.ts`, `cleanup.test.ts`), run `npm run test:ci-policy`, and commit `feat(design): watch DESIGN.md while a Styles frame shows it (5b)`.

### Task 6: Reads and re-reads in the renderer

**Files:**
- Create: `renderer/design/styles-frame-data.ts` (`useDesignSystemRead`, `useStylesWatch`)
- Modify: `renderer/design/app-tokens.ts` **(5a: D1)**: `invalidateDesignSystemReads(appRoot)` drops cached ready sets whose recorded `appRoot` matches. Ready entries gain an `appRoot` field, so an `{error: "unavailable"}` reply's set is dropped too. It also tells active `useFrameTokenSet` hooks for that `appRoot` to ask `designSystem` again and re-read. As built, the reply is a `const designMd` promise made once per activation (`app-tokens.ts:152-154`), so it becomes a `let`. The hook's listener, from a module listener set, replaces it with a fresh `designSystem` promise and then calls `read()`.
- Modify: `renderer/design/design-canvas.tsx` (one `onDesignSystemChanged` subscription: drop events for another workspace, then call `invalidateDesignSystemReads(appRoot)`)
- Test: `renderer/design/styles-frame-data.test.ts` (new, `renderer-other`); extend `renderer/design/app-tokens.test.ts`

**Interfaces:**
- Consumes: Task 1's reply, Task 5's API, 5a's `app-tokens.ts` cache.
- Produces: `useDesignSystemRead`, `useStylesWatch`.

- [ ] **Step 1: Write the failing tests** with a fake API:
  - `"a mounted frame reads once and shows the reply"`;
  - `"a designSystemChanged for its workspace and app root reads again; one for another workspace doesn't"` (the hook takes `workspaceId`);
  - `"a watchFailed broadcast marks that app root failed and reads again"`;
  - `"a reply for an older read is dropped when a newer one started"`;
  - `"the watch list is the app roots of the shown page's styles frames, sent with a growing seq, and [] when the canvas hides"`;
  - `"flag off: nothing is read or watched"`;
  - `app-tokens.test.ts`: `"after invalidateDesignSystemReads(appRoot), a mounted useFrameTokenSet for that root asks designSystem again and its set carries the new tokens; one for another root asks nothing"` (a fake api counting calls, and the real hook); `"a cached ready set for that root isn't served after the invalidation, including one whose reply was unavailable"`.
- [ ] **Step 2: Run** `npx tsx --test renderer/design/styles-frame-data.test.ts renderer/design/app-tokens.test.ts`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run.** Expected: PASS. Register it, run `npm run test:ci-policy`, and commit `feat(design): Styles frames read and follow DESIGN.md (5b)`.

### Task 7: Local font availability

**Files:**
- Create: `renderer/design/font-availability.ts`
- Test: `renderer/design/font-availability.test.ts` (new, `renderer-other`)

- [ ] **Step 1: Write the failing tests** with an injected measurer:
  - `"a family whose widths equal monospace and serif alone isn't available"`;
  - `"a family that changes either width is available"`;
  - `"generic families are available without measuring"`;
  - `"only the first family of a list is probed, and results are cached per family"`;
  - `"a family safeStylesFontFamily refuses isn't available and the measurer is never called"`;
  - `"the font string handed to the measurer is built from safeStylesFontFamily's quoted family"` (the fake measurer records it);
  - `"a measurer that throws counts as available"`, so a broken canvas never claims a font is missing.
- [ ] **Step 2: Run** `npx tsx --test renderer/design/font-availability.test.ts`. Expected: FAIL.
- [ ] **Step 3: Implement** as S236 says, with the default measurer on one shared 2D canvas context.
- [ ] **Step 4: Run.** Expected: PASS. Register it, run `npm run test:ci-policy`, and commit `feat(design): tell which DESIGN.md fonts are installed here (5b)`.

### Task 8: The Styles node

**Files:**
- Create: `renderer/design/nodes/styles-node.tsx`
- Modify: `renderer/design/nodes/registry.ts` (`styles: StylesNode`)
- Modify: `renderer/design/nodes/design-node-context.ts` (`workspaceId`, `stylesWatchFailed(appRoot)`, `firstLiveAppFrame(appRoot)`)
- Modify: `renderer/design/design-canvas.tsx` (`resolveKey`'s `case "enter"` gains `"styles"`; the context's new fields, `firstLiveAppFrame` from the shown page's frames in reading order and the live set; `useStylesWatch` with the page's styles frames)
- Modify: `renderer/styles.css` (`.design-alpha-checker` from `--surface-background` and `--surface-well`)
- Test: `renderer/design/nodes/styles-node.test.tsx` (new, `renderer-other`); extend `renderer/design/design-canvas.test.tsx`

**Interfaces:**
- Consumes: Tasks 2, 6 and 7; 5a's `readFrameTokens` **(5a: D1, D2)**.
- Produces: `StylesNode`.

- [ ] **Step 1: Write the failing tests**, with the real node, a fake read hook and a fake measurer:
  - `"an ok reply draws the sections in order with headings, and an empty class is one line"`;
  - `"light and dark colours sit side by side under Light and Dark"`;
  - `"a type level is set in its family, size, weight and line height; an uninstalled family says Not installed here; a refused family says Can't show this font family and the row has no font-family style"`;
  - `"a colour with alpha sits on the checker, and swatches have no border"` (computed style, not class names);
  - `"prose renders as text: a <script> in it is visible text and no element"`;
  - `"findings show severity in words"`;
  - `"a too-large status shows its status words and no tokens"`;
  - `"missing with a live frame of the app root shows its variables, --spacing as unit and --font-sans as text, and the frame's title from the document"`; `"with two live frames of that root, the higher one on the page is used"`; `"missing with no live frame says to start the app"`;
  - `"Draft DESIGN.md shows only for missing"`;
  - `"not entered: items don't take the pointer and a click selects the frame; entered: the wheel scrolls the body and items are buttons"`;
  - `"below 25 % zoom only the header and section counts are drawn"`;
  - `"the region is labelled Styles for <app>, and every item has a full accessible name"`;
  - `"a watch failure shows the reopen line"`;
  - `"Esc on a focused item leaves the frame and puts focus on the frame's node"`;
  - `"the resizer stops at 480 × 360"`.
  - `design-canvas.test.tsx`: `"double-click or Enter enters a Styles frame and Esc leaves it"`; `"the watch list follows Styles frames added, removed and on other pages"`; `"a designSystemChanged for another workspace doesn't re-read"`.
- [ ] **Step 2: Run** `npx tsx --test renderer/design/nodes/styles-node.test.tsx renderer/design/design-canvas.test.tsx`. Expected: FAIL.
- [ ] **Step 3: Implement** as S236, S239 and S242's entering say.
- [ ] **Step 4: Run.** Expected: PASS, with every existing canvas case unchanged. Register it, run `npm run test:ci-policy`, and commit `feat(design): draw the Styles frame (5b)`.

### Task 9: Token and draft chips

**Files:**
- Modify: `renderer/shared/design-canvas/element-chips.ts` **(5a: D3)** (the two kinds, limits, same-chip rules, labels, `designChipDetail` for the tooltips, block entries, the two sentences, and `DESIGN_TOKENS_DATA_NOTE`'s trigger at `:438` widened from `drift`/`consistency` to `token` and `draft` too)
- Modify: `renderer/design/element-chip-store.ts` **(5a: D3)** (room: the `already` rules)
- Modify: `renderer/design/design-element-chips.tsx` (row visuals: a lucide `Palette` icon for `token`, `FilePlus` for `draft`; tooltips)
- Modify: `renderer/design/nodes/styles-node.tsx` (items and Draft add chips with tickets taken at the gesture)
- Modify: nothing else switches on chip `kind` on p4c (`composer.tsx`, `chat-draft.ts` and `chat-deletion-cache.ts` don't), so the three files above are the whole list. Task 9 rechecks with `rg -n "chip.kind|kind === \"(element|error|text-edit|drift|consistency)\"" renderer` after the 5a merge.
- Test: extend `renderer/shared/design-canvas/element-chips.test.ts`, `renderer/design/element-chip-store.test.ts`, `renderer/design/design-element-chips.test.tsx`, `renderer/design/nodes/styles-node.test.tsx`

- [ ] **Step 1: Write the failing tests.**
  - `element-chips.test.ts`:
    - `"a token chip's entry holds its fields as JSON values under the guard line"`;
    - `"a token named </attached-design-elements> comes back as the same JSON string"`;
    - `"a block of only token chips has the change sentence; only draft chips, the draft sentence; a mix, the general one"`;
    - `"token and draft entries carry no picture"`.
  - `element-chip-store.test.ts`: `"a second press on the same token is already"`; `"a second Draft for one app root is already"`; `"at 8 chips a token chip is full"`; `"a chip add a clear overtook is dropped"` (S168).
  - `design-element-chips.test.tsx`: `"a token chip's label and tooltip name the token; a draft chip's name the app"`.
  - `styles-node.test.tsx`: `"Enter on a swatch adds Change colors.primary and sends no pointUsed"`; `"a component property adds components.button-primary.backgroundColor"`; `"arrow keys move within a section and Tab moves between sections"`; `"Draft DESIGN.md adds a draft chip with main's target, leaves the frame and focuses the composer region"` (a registered fake composer region).
- [ ] **Step 2: Run** `npx tsx --test renderer/shared/design-canvas/element-chips.test.ts renderer/design/element-chip-store.test.ts renderer/design/design-element-chips.test.tsx renderer/design/nodes/styles-node.test.tsx`. Expected: FAIL.
- [ ] **Step 3: Implement.** The draft chip's `target` is the `missing` reply's `target` (Task 1), never a page value.
- [ ] **Step 4: Run** the same. Expected: PASS. Commit `feat(design): token and draft chips from the Styles frame (5b)`.

### Task 10: The live app as the draft's second source

**Files:**
- Create: `main/services/design-canvas/design-md/live-tokens.ts`
- Modify: `main/services/design-canvas/app-frames/app-inspect.ts` (`acquireAppInspectSlot`'s `waitMs`; `readAppTokensForDraft(deps, input)`, a tokens-only probe from `TOKENS_CORE_SOURCE` and `APP_SHEET_WALK_SOURCE`, under `design_inspect`'s lock, one 10 s deadline, the origin re-check and `clearSettled` after the slot, `/` or the first `isConcreteRoute` route) **(5a: D4)**
- Modify: `main/services/design-canvas/design-md/draft.ts` (`designMdDraftFor`'s `live` source, merged with `mergeDraftSnapshots`; `draftDesignMd` already writes `rounded` and `spacing` groups and their Layout and Shapes evidence, `draft.ts:60-91`, so it isn't changed)
- Modify: `main/services/design-canvas/design-md/turn.ts` and `turn-wiring.ts` (`liveTokens` on `DesignMdTurnDeps`, forwarded by `designMdTurnDeps`), `main/services/design-canvas/design-md/tool.ts`, and `main/services/llm-client.ts` (build `liveTokens` from `designAppServers`, the registry and the inspect window, for a running app only, flag on, attended chats only)
- Test: `main/services/design-canvas/design-md/live-tokens.test.ts` (new, `core-git`); extend `draft.test.ts`, `tool.test.ts`, `turn-wiring.test.ts`, `app-frames/app-inspect.test.ts`

- [ ] **Step 1: Write the failing tests.**
  - `live-tokens.test.ts`:
    - `"--color-primary in oklch and shadcn --primary in HSL channels become hex colours named primary"`;
    - `"--radius-md 0.5rem on a 16px root is rounded md 8px; a bare --radius is rounded base"`;
    - `"--spacing 0.25rem is spacing unit 4px; --spacing-lg 24px is spacing lg"`;
    - `"calc() values, alpha-0 colours, unclassified lengths and a 121-character font family are skipped"`;
    - `"mergeDraftSnapshots: a live colour replaces the file's of the same name, others follow, capped at 16 colours and 4 fonts"`.
  - `draft.test.ts`: `"a draft with live tokens writes rounded and spacing groups and still lints clean"` (run the real worker's lint on the draft); `"with 16 colours of 2 KiB names the draft drops colours from the end until it is at most 32 KiB, and keeps every font, radius and spacing"` (today's bounding, now with live input).
  - `tool.test.ts`: `"draft for a running app uses the live source; a stopped app, a failed probe or a 10 s timeout drafts from files alone with no error"`; `"onDraft gets the target and the app root"`.
  - `turn-wiring.test.ts`: `"designMdTurnDeps forwards liveTokens and placeStyles when given, and leaves them out otherwise"`.
  - `app-inspect.test.ts` (a fake schedule and fake servers):
    - `"readAppTokensForDraft loads / when it's a route, else the first concrete route, never /blog/[slug], and / when there is none; it parses the reply with 5a's rules"`;
    - `"waiting 8 s for a running design_inspect leaves 2 s for the load, and the whole probe gives null at 10 s"`;
    - `"design_inspect alone still waits up to 30 s for its slot"`;
    - `"an app that stopped while the probe waited for the slot isn't loaded, and clearSettled is called for its origin"`;
    - `"a malformed reply gives null"`.
- [ ] **Step 2: Run** `npx tsx --test main/services/design-canvas/design-md/live-tokens.test.ts main/services/design-canvas/design-md/draft.test.ts main/services/design-canvas/design-md/tool.test.ts main/services/design-canvas/design-md/turn-wiring.test.ts main/services/design-canvas/app-frames/app-inspect.test.ts`. Expected: FAIL.
- [ ] **Step 3: Implement** as S240 says.
- [ ] **Step 4: Run.** Expected: PASS. Register the new file, run `npm run test:ci-policy`, and commit `feat(design): drafts read the running app's CSS variables (5b)`.

### Task 11: A Styles frame after a draft

**Files:**
- Modify: `main/services/design-canvas/design-md/turn.ts` (`placeStyles` dependency; `placed` flag, the first **written** target only, each call in its own `try/catch`)
- Modify: `main/services/design-canvas/design-md/turn-wiring.ts` (forward `placeStyles`)
- Modify: `main/services/llm-client.ts`. Wire `placeStyles` only when `designStylesPlaceable(chat)` holds: `designLive` on, a workspace chat, not a Bot, not the assistant, not windowless, canvas-holdable, and `canvas_place_frame` not excluded (S241). Like `placeWrittenPagesOnCanvas`: await `designPendingEntry`; `designTurnPages`; `placeStylesFrame` inside `store.update` with `canSaveWrittenPage()` in `beforeWrite` and `createdBy: "aiden"`; broadcast; `focusDesignCanvas({pageId, frameIds})`. The title comes from `designAppLabel(await designAppServers.snapshot(workspaceId), appRoot)`
- Test: extend `main/services/design-canvas/design-md/turn.test.ts`, `turn-wiring.test.ts`, `main/services/design-canvas/styles-frames.test.ts`

- [ ] **Step 1: Write the failing tests.**
  - `turn.test.ts`:
    - `"a delivered turn whose draft target now exists places one Styles frame for its app root"`;
    - `"two written drafts in one turn place one frame"`;
    - `"a first draft that wasn't written and a second that was place the second's frame"`;
    - `"an undelivered turn, a target that wasn't written, or no placeStyles dependency places nothing"`;
    - `"a placement that throws leaves the drafted file, still reports design_md_drafted for every written target, and still settles the offers"`.
  - `turn-wiring.test.ts`: the forwarding case in Task 10 covers `placeStyles` too; add `"designStylesPlaceable is false for a Bot, the assistant, a windowless chat, a chat with canvas_place_frame excluded, a non-workspace chat or the flag off, and true for an attended desktop workspace chat"` (the helper `llm-client.ts` uses to decide; it lives in `turn-wiring.ts` beside `designOfferable`, so it's tested without llm-client).
  - `styles-frames.test.ts`: `"an Aiden placement on a page with one for that app root is already and changes nothing"`.
- [ ] **Step 2: Run** `npx tsx --test main/services/design-canvas/design-md/turn.test.ts main/services/design-canvas/design-md/turn-wiring.test.ts main/services/design-canvas/styles-frames.test.ts`. Expected: FAIL.
- [ ] **Step 3: Implement** as S241 says.
- [ ] **Step 4: Run.** Expected: PASS. Commit `feat(design): a drafted DESIGN.md lands as a Styles frame (5b)`.

### Task 12: The live skill

**Files:**
- Modify: `main/services/design-canvas/skill.ts` (S242's three lines in `AIDEN_DESIGN_SKILL_LIVE`)
- Test: extend `main/services/design-canvas/skill.test.ts`

- [ ] **Step 1: Write the failing tests.** `"the live skill explains token and draft entries and the styles kind"`; `"the flag-off skill is unchanged"`. `skill.test.ts`'s "every tool named is offered" still holds; the styles line opens "When canvas_place_frame is among your tools,".
- [ ] **Step 2: Run** `npx tsx --test main/services/design-canvas/skill.test.ts`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** the same, plus `npx tsx --test main/services/prompt-prefix-stability.test.ts`. Expected: PASS. Commit `feat(design): the live skill knows Styles frames and their chips (5b)`.

### Task 13: E2E, lanes and screenshots

**Files:**
- Modify: `tests/fixtures/design-live-app/` (add `design-md/DESIGN.styles.md`, a fixture file the helper copies in, never read by the app itself):
  - `colors.light.primary: "#1A1C1E"`, `colors.dark.primary: "#F5F5F5"`, `colors.accent: "#3366FF"`;
  - `typography.body: {fontFamily: "sans-serif", fontSize: 16px, lineHeight: "1.5"}` (a generic family, installed everywhere; Inter isn't in the Space or on a stock Mac), `typography.missing: {fontFamily: "Aiden Missing Font Zz", fontSize: 20px}` and `typography.hostile: {fontFamily: "x; color: red", fontSize: 14px}`;
  - `rounded.md: 8px`, `spacing.md: 16px`;
  - a `components.button-primary` with `backgroundColor: "{colors.accent}"` and `borderColor: "{colors.missing}"` (unresolved);
  - `## Overview` and `## Do's and Don'ts` sections, one with a `[link](https://example.com)` and a `**bold**` word;
  - a `motion:` key, for the linter's `unknown-key` finding.
- Create: `tests/e2e/design-live-styles.spec.ts`
- Modify: `tests/e2e/design-live-helpers.ts` (shared steps only: seed and edit a `DESIGN.md` in the workspace copy); `scripts/ci-e2e-spec-map.json`. Add `"design-live-styles.spec.ts"` with the prefixes:
  - `renderer/shared/design-canvas/styles-frame`, `renderer/shared/design-canvas/design-md-status`, `renderer/shared/design-canvas/schema`, `renderer/shared/design-canvas/placement`, `renderer/shared/design-canvas/pages`, `renderer/shared/design-canvas/canvas-summary`, `renderer/shared/design-canvas/element-chips`;
  - `renderer/design/nodes/styles-node`, `renderer/design/nodes/registry`, `renderer/design/nodes/design-node-context`, `renderer/design/nodes/frame-parts`, `renderer/design/styles-frame-data`, `renderer/design/font-availability`, `renderer/design/app-tokens`, `renderer/design/design-toolbar`, `renderer/design/design-canvas`, `renderer/design/canvas-adapter-core`, `renderer/design/item-names`, `renderer/design/design-side-panel`, `renderer/design/element-chip-store`, `renderer/design/design-element-chips`;
  - `main/services/design-canvas/design-md/`, `main/services/design-canvas/styles-frames`, `main/services/design-canvas/app-labels`, `main/services/design-canvas/design-mode-exit`, `main/services/design-canvas/canvas-tools`, `main/services/design-canvas/skill`, `main/services/design-canvas/cleanup`, `main/services/design-canvas/app-frames/app-inspect`, `main/services/design-canvas/app-frames/app-save-watch`, `main/services/design-canvas/app-server/app-page-files`, `main/services/design-canvas/main`, `main/services/llm-client`, `main/services/chat-application-service`;
  - `main/handlers/design-canvas` (which also covers `design-canvas-main` and `design-canvas-sender-resets`), `renderer/lib/ipc`, `renderer/preload-channels` (not `renderer/styles.css`, which would run this spec on every style change);
  - `tests/fixtures/design-live-app/`, `tests/e2e/design-live-helpers.ts`.

- [ ] **Step 1: Write the spec** with the 3a–5a helpers. Each test seeds its own workspace copy of `design-live-app`, and, where it says so, copies `DESIGN.styles.md` to the copy's root as `DESIGN.md`.
  - **A. Add and show.** With the `DESIGN.md`: Add ▸ Styles frame. The frame shows Light and Dark columns with `primary` in both, `accent` in the base grid, the body level in `sans-serif`, the `hostile` level saying Can't show this font family, `8px` and `16px` drawn, `button-primary`'s background swatch and its `{colors.missing}` text, the Overview text with "link" and no link element, "bold" without asterisks, and the `unknown-key` finding for `motion`. A resize by its corner handle stops at 480 × 360. ⌘D on it announces Already on this page and adds no frame.
  - **B. Watch.** With the frame on screen, the test rewrites `colors.accent` to `#FF3366` through an editor-style rename. Within 2 s the swatch's text reads `#FF3366`, with no canvas reload. Deleting the file switches the frame to the missing state; writing it back returns. Also run once on the macOS host.
  - **C. No DESIGN.md.** No file, `/tokens` (5a's fixture route) placed and live: the frame lists `--color-primary` `#1b1c1e` and `--spacing-md` 16 px, "From the running app's CSS variables (/tokens)". With the app stopped: the start-the-app line. Draft DESIGN.md: a "Draft DESIGN.md" chip; send with the fake model: the request holds a `draft` entry with the target `DESIGN.md`.
  - **D. Draft lands as a frame.** The seeded copy gets a runtime-only style. A helper appends a few lines to the copy's `src/main.tsx` that add a `<style>` element at start-up, its text built from split strings (`"--radius-" + "md"`, `"--spacing-" + "md"`). The rules are `--radius-md: 8px`, `--spacing-md: 16px` and `--color-live: #123456`. They sit on `:root` of every route, including `/`, and the on-disk scan (`style-scan.ts`) can neither read them nor emit `rounded` or `spacing` at all. With the app running, a fake-model scenario calls `design_system draft`, then writes its text to `DESIGN.md`. The drafted text has a `rounded:` group with `md: 8px`, a `spacing:` group with `md: 16px` and a `live` colour `#123456`, which only `readAppTokensForDraft` can supply. With the app stopped, the same draft has none of the three. At the turn's end one Styles frame for that app root is on the chat's page; a second identical turn adds none.
  - **E. Token chip.** Enter the frame (Enter), arrow to `colors.accent`, press Enter: a chip "Change colors.accent" appears. Pressing it again says it's already there.
  - **F. One per page.** Add ▸ Styles frame again shows the existing frame. A fake-model `canvas_place_frame {kind: "styles", title: "Styles", appRoot: "."}` answers already. `canvas_read` lists it with its base summary fields and `appRoot`, and nothing about the file.
  - **G. Fonts.** The `missing` level says Not installed here; the `body` level (`sans-serif`) doesn't.
  - **H. Flag off.** Relaunch with the flag off: no Add item, the stored frame isn't drawn or in Layers, and `canvas_read`'s frame count leaves it out. Relaunch with it on: the frame is back.
  - **I. Window reload.** With the frame on screen, reload the window (the app's View ▸ Reload, or `webContents.reload()` through the test hooks). After the canvas returns, an edit to `DESIGN.md` still redraws the frame (the old watch was cleared and a new one made), and `designCanvas:view`'s unmount ran (the live frames come back once).
  - **J. Accessibility.** `auditAccessibility(page, …)` passes on the entered frame.
- [ ] **Step 2: Run** in the Space: `npm run test:e2e:space -- tests/e2e/design-live-styles.spec.ts`. Then, as guards: `design-live-consistency.spec.ts` (5a), `design-live-inspect.spec.ts`, `design-live-feedback.spec.ts`, `design-live-board-tools.spec.ts`, `design-canvas.spec.ts` (flag off and with `AIDEN_E2E_DESIGN_LIVE_ALL=1`) and `accessibility.spec.ts` (unchanged). Case B also on the macOS host: `npx playwright test tests/e2e/design-live-styles.spec.ts -g "Watch"`.
- [ ] **Step 3: Screenshots** in light and dark, 1440 wide:
  - the Styles frame with every section;
  - the missing state with CSS variables and Draft DESIGN.md;
  - a token chip and a draft chip above the composer;
  - Add ▸ Styles frame with two apps.

  Before and after images go in the PR body.
- [ ] **Step 4: Run** `npm run test:ci-policy`. Commit `test(design): Styles frame E2E (5b)`.

### Task 14: The CLI and native-clients guard

- [ ] Run `npm run cli:build` and `cd packages/cli && npm test`. Expected: PASS.
- [ ] Check that no Remote, native or CLI contract changed: `git diff origin/t3/design-mode-v2-p5 -- main/services/aiden-remote* main/services/visible-chat-projection.ts packages/cli/src ios android protocol` is empty, and `rg -n -i "attached-design|design_system|\"styles\"" ios android packages/cli/src` finds nothing new. The new chips ride in "Design elements.txt", an ordinary `text` attachment, so iOS and Android show them through their existing attachment rows. Record this in As built.

### Task 15: Docs, memory and spec amendments

**Files:**
- Modify: `docs/design-mode.md`. Add a `#styles-frame` section under Live apps, after 5a's `#tokens-and-drift`. It covers:
  - Add ▸ Styles frame and one per page;
  - what it shows, and that motion isn't shown while the pinned linter has no motion group;
  - fonts that aren't installed, and that nothing is downloaded;
  - entering the frame, and the token chips;
  - that it follows the file while it's on screen, which folders are watched, that links are refused, and the reopen line;
  - the no-file state and Draft DESIGN.md;
  - drafts reading the running app's variables, and the frame placed after a draft.
  - Update the DESIGN.md section's draft sentence to name the live source and the Styles frame.
- Modify: `PRODUCT.md`'s design-mode paragraph (one sentence for the Styles frame) and the README feature line if it lists Phase 5's tools.
- Modify: `docs/plans/README.md` (5b built, with the PR link once opened).
- Modify: the spec:
  - the status line;
  - §6.6.3 (S235–S242);
  - §6.9's "When there isn't one" (S239, S240, S241);
  - §6.5's `canvas_place_frame` and `canvas_read` (S235);
  - S35 and S37 (watcher and draft source now built);
  - append S235–S243 as Phase 5b amendments.
- Modify: `.memory/design-mode.md`. Add a "v2 Phase 5b" section: where the watcher, the placer and the node live; the font probe; the E2E gotchas.
- Modify: this plan's As built.

- [ ] Search for stale claims: `rg -n "Styles frame|styles frame|watcher|Phase 5 adds|No watcher|document.fonts" docs README.md PRODUCT.md main/services/design-canvas/design-md renderer/lib/ipc.ts`. Fix every one 5b makes stale.
- [ ] Commit `docs(design): the Styles frame (5b)`.

## Spec amendments S235–S243 (Task 15 writes these)

| # | Amendment | Section |
|---|---|---|
| S235 | `styles {title, appRoot}`: a 480 × 360 per-axis minimum; one per app root per page on every copy, move and parse path; Add ▸ Styles frame, `designCanvas:placeStyles`, `canvas_place_frame kind styles` (title and appRoot required); `canvas_read` lists the base summary plus `appRoot`; kept but hidden (and stripped before `canvas_read` describes the canvas) with the flag off | §6.6.3, §6.5 |
| S236 | What it shows, in order; no motion; strict font-family parsing; fonts never load, availability by a local width probe; shared status words; the alpha checker from existing tokens; zoomed out | §6.6.3, S38 |
| S237 | Components (40 × 20) and the two prose sections from main, plain text | §6.6.3, §6.9, S266 |
| S238 | `DesignMdWatcher`: located folder, a link's target folder, lookup path (8), a missing override's nearest ancestor, `.aiden/`; confined folders pinned through `/proc/self/fd` on Linux and `O_NOFOLLOW_ANY` with before-and-after inode checks on macOS; 150 ms; per mounted frame, `seq`-ordered lists; cleared by window reset, design mode off, delete, move, workspace forget and quit; later failures broadcast; no retry, no analytics | S35, §6.9 |
| S239 | No `DESIGN.md`: the live frame's CSS variables, Draft DESIGN.md as a chip; no offer-log entry | §6.6.3, §6.9, S40 |
| S240 | Drafts read the running app's root variables through a token-only hidden-window probe with one 10 s deadline and the post-slot origin check; merge rules; nothing kept | §6.9, S37 |
| S241 | One Styles frame per turn for the first written draft, on the turn's page, attended desktop turns only, with the written-page guards | §6.9, S37, S43 |
| S242 | Enter to use the frame; `token` and `draft` chips; three skill lines | §6.6.3, §6.5 |
| S243 | No analytics, network, background work, file writes, Remote, native or CLI change; two invokes and one broadcast | §6.10, S5 |

## Verification

Run, in order, each expected to pass:
1. `npx tsx --test renderer/shared/design-canvas/styles-frame.test.ts renderer/shared/design-canvas/schema.test.ts renderer/shared/design-canvas/pages.test.ts renderer/shared/design-canvas/canvas-summary.test.ts renderer/shared/design-canvas/element-chips.test.ts`
2. `npx tsx --test main/services/design-canvas/design-md/prose.test.ts main/services/design-canvas/design-md/lint-client.test.ts main/services/design-canvas/design-md/reader.test.ts main/services/design-canvas/design-md/tool.test.ts main/services/design-canvas/design-md/locate.test.ts main/services/design-canvas/design-md/watcher.test.ts main/services/design-canvas/design-md/live-tokens.test.ts main/services/design-canvas/design-md/draft.test.ts main/services/design-canvas/design-md/turn.test.ts main/services/design-canvas/design-md/turn-wiring.test.ts` (on the macOS host, and the watcher file once more in the Space for Linux)
3. `npx tsx --test main/services/design-canvas/styles-frames.test.ts main/services/design-canvas/app-labels.test.ts main/services/design-canvas/design-mode-exit.test.ts main/services/design-canvas/cleanup.test.ts main/services/design-canvas/canvas-tools.test.ts main/services/design-canvas/skill.test.ts main/services/design-canvas/app-frames/app-inspect.test.ts main/services/design-canvas/app-frames/app-save-watch.test.ts main/handlers/design-canvas.test.ts main/handlers/design-canvas-sender-resets.test.ts main/services/chat-application-service.test.ts main/handlers/ipc-contract.test.ts main/services/on-demand-tools.test.ts main/services/prompt-prefix-stability.test.ts`
4. `npx tsx --test renderer/design/styles-frame-data.test.ts renderer/design/font-availability.test.ts renderer/design/nodes/styles-node.test.tsx renderer/design/app-tokens.test.ts renderer/design/canvas-adapter-core.test.ts renderer/design/design-side-panel-layers.test.tsx renderer/design/design-canvas.test.tsx renderer/design/element-chip-store.test.ts renderer/design/design-element-chips.test.tsx`
5. `node --check scripts/design-md-packaged-acceptance.mjs`
6. `npm run test:design-mode`
7. `npx tsc --noEmit -p .` (with `NODE_OPTIONS=--max-old-space-size=8192`, as 4b found) and `npx tsc --noEmit -p main/tsconfig.json`
8. `npm run lint` and `npm run check:aiden-rules`
9. `npm run test:ci-policy`
10. `npm run build` and `npm run cli:build`
11. In the Cua Space: Task 13's spec and the guards it lists; case B on the host.

Then run `npm run test` once before the PR. CI must be green on the exact head. The PR body carries Task 13's screenshots in light and dark.

## Risks and edge cases

| # | Risk | Mitigation |
|---|---|---|
| 1 | **Editors save by rename**, and some platforms report the temp name or no name. | Probe 1; a null name counts as a match in that folder; a create or remove re-locates (S238). Case B uses a rename save. |
| 2 | **inotify limits** on Linux with many workspaces. | At most 8 app roots per chat and 64 folders in all, only while a frame shows; `ENOSPC` closes that watch with its code and the reopen line (S238). |
| 3 | **The font probe is wrong** for a family whose metrics match the fallbacks exactly. | Two fallbacks (monospace and serif) must both match; a broken measurer counts as installed, so the frame never cries wolf (S236). Probe 2 and case G check it in the real engine. |
| 4 | **A huge or hostile `DESIGN.md`** makes the frame slow or unsafe. | The reader's 64 KiB cap, 300 tokens, 40 × 20 components, 4 KiB prose; text nodes only; the zoomed-out summary (S236, S237). |
| 5 | **The draft probe slows Aiden's turn.** | One probe per `draft`, 10 s cap, the turn's abort, and only for a running app (S240). |
| 6 | **Two Styles frames for one app on a page** from ⌘D, `canvas_duplicate`, a page move, a hand-edited file or a race between the person and Aiden. | Every placement is inside `store.update` with `stylesFrameOn`. `copyFrames` skips `styles` sources, `canvas_duplicate` refuses them, `moveFramesToPage` keeps them back, and the parser keeps the first (S235). |
| 7 | **A second reset callback per window is lost**, leaking watches on reload, or a repeated one piles up. | `whenSenderResets` keeps one callback per key per sender (`createSenderResets`), tested with two keys on one sender and one key registered 100 times; E2E case I (S238). |
| 8 | **A new caller of `copyFrames` or `moveFramesToPage`** ignores `existing` or `kept`. | The return types change, so `tsc` flags every caller; each one is updated in Task 3. |
| 9 | **An older Aiden build drops `styles` frames** on save. | Experimental flag; no migration before 1.0; the docs say so (S235). |
| 10 | **5a lands with different names** than its plan. | [Dependencies on 5a](#dependencies-on-5a); Task 0 rechecks them after each merge. |
| 11 | **A token chip for a value Aiden can't change** (an unresolved reference). | The chip carries the token's name and text as shown; the skill line tells Aiden to ask what to change it to. |

## Open questions

Each has the answer this plan uses. The owner may override.
1. **Should the frame let the person edit a token in place?** *No.* Every change goes through Aiden with a chip, so it gets lint and the normal approvals (Scope).
2. **Should Draft DESIGN.md send at once?** *No*, it adds a chip, like every chip (S239).
3. **Should the watcher reuse 4b's save watcher?** *No*: that one runs only while the app runs and only inside its folder (S238).
4. **Should `canvas_read` carry the file's status?** *No*, only `appRoot`; `design_system read` has the rest (S235).
5. **Should the frame download a missing web font?** *No*, never (S236).
6. **Should drafts read live variables through the renderer?** *No*, main probes the running app itself (S240).
7. **Should motion show?** *No*, not while the pin has no motion group (S236).

## As built

Built 2026-11-29 on `t3/design-mode-v2-p5b`. In review as [PR #1019](https://github.com/sambitcreate/aiden-agent/pull/1019). Task 15 (docs, memory and spec amendments) follows these commits.

**Commits.**
- `c9f0d83cc`: round 4's two minors applied to this plan.
- `814fec930` (phase 1): Tasks 1–4, 7, 10 and 12.
- `12d9b1b3c` (phase 2): Tasks 5, 6 and 11.
- `3c1b13ccc` (phase 3): Tasks 8, 9 and 13.

**Task 0.** `origin/t3/design-mode-v2-p5` at `1630c824c` was already merged, with no newer commits, so every 5a task listed under Stacking was in (D1–D4 built). 4b's `6b90020a9` (D9) was merged in directly at `6f681675d`, before Task 5. D10 (5a's `/tokens` route) isn't built.
- **Probe 1** (macOS host, non-recursive `fs.watch`): `writeFile` gave `rename DESIGN.md`; an editor-style save gave `rename DESIGN.md.tmp`, then `rename DESIGN.md` twice; `unlink` gave `rename DESIGN.md`; making `.aiden/` and `canvas.json` gave only `rename .aiden`, so the inner file isn't seen and the root's watch keys on `.aiden`. No null names, so the watcher's null-name rule is kept only as a fallback.
- **Probe 3** (0.4.0's components): `state.components` is a `Map<string, {properties: Map<string, ResolvedValue>, unresolvedRefs}>` in file order. Colours are `{type: "color", hex, …, a?}`, dimensions `{type: "dimension", value, unit}`, typography an object; an unresolved reference stays the raw string `"{colors.missing}"`.
- **Probe 4** (macOS host): Node has no `fs.constants.O_NOFOLLOW_ANY`, so the value is `0x20000000`, as `app-page-files.ts` has it. A real folder opens; a folder through a linked parent, and the link itself, give `ELOOP`; adding `O_NOFOLLOW` gives `EINVAL`.
- **Probe 5** (Space `aiden-p5b-1`, Linux arm64, a watch on `/proc/self/fd/N`): `writeFile` gave `rename DESIGN.md`, `change DESIGN.md`; an editor save gave `rename .tmp`, `change .tmp`, `rename .tmp`, `rename DESIGN.md`; `unlink` gave `rename DESIGN.md`; `mkdir .aiden` gave `rename .aiden`.
- Probe 2 (the font probe in the real engine) wasn't run on its own; E2E case G checks it.

**Deviations, by task.**
- **Tasks 1, 10 and 12.** New `prose.test.ts` (9) and `live-tokens.test.ts` (5), both `core-git`.
  - Prose: numbered lists become `li`; quotes, rules, images, escapes and ` * ` are handled. The heading is parsed by hand, because the regex took 413 ms on 16K spaces (quadratic). Link targets are bounded at 2 048 characters.
  - The reader checks each component's shape, and a reply without components gives `[]`.
  - Live tokens: font families ≤ 120 characters, plain characters only; generic families and `--tw-*` variables are skipped. A live colour that replaces a file colour keeps the file's name and dark value (the probe reads the light scheme). `draft.ts` exports `draftTokenName`, which makes a harmless import cycle with `live-tokens.ts`.
  - The probe's deps gain `schedule?` and `now?`; `design_inspect` and the probe share a private `loadAppRouteAndRun`. The probe loads at `APP_DEFAULT_VIEWPORT` in light. An abort rejects, and `designMdDraftFor` rethrows only when its own signal aborted.
  - `onDraft` gets `{target, appRoot}`. `liveTokens` is wired when `designLive && followThroughAvailable && workspace && !windowless`.
  - Task 12's three skill lines are as planned.
- **Tasks 2 and 7** (24 of 24). New `styles-frame.test.ts` (`core-git`, 16) and `font-availability.test.ts` (`renderer-other`, 8).
  - `stylesModel` takes a structural `StylesDesignSystemReply`. Components carry a `hex` the model works out.
  - `drawnPx` also clamps line height (0–192 px) and letter spacing (±48 px), so a hostile value can't blow up the sample line.
  - The family's `first` is unquoted, and `fontAvailable` runs `safeStylesFontFamily` again to build `ctx.font`.
  - The measurer cache is per measurer; a throwing measurer answers available and isn't cached.
  - The generic families are an explicit list (it adds `fangsong`; no `ui-*` wildcard). An empty family, an unbalanced quote and non-ASCII are refused.
  - `cssVarSnapshot.other` also counts the variables it drops. The renderer bounds the reply again: 300 tokens, 200-character strings, 300-character messages, 50 findings, 40 × 20 components, 60 prose blocks of 4 096 characters, 400 variables.
- **Tasks 3 and 4.** New `styles-frames.test.ts` (4) and `app-labels.test.ts` (1), `core-git`.
  - `placeStylesFrame` takes an optional box: `canvas_place_frame`'s position and size, clamped per axis.
  - `designPickerApps` is exported from `app-labels.ts` and reused by the handler's `pickerApps`. `placeStyles` answers a Bot chat `{error: "unavailable"}`.
  - Flag off, the renderer hands `withoutStylesFrames(doc)` to `LoadedDesignCanvas`; edits apply to the full stored document, so saves keep the frame. `withoutStylesFrames` also drops comments on Styles frames. In main, Styles frames are hidden from every tool lookup and count, connectors and `canvas_arrange`.
  - Add ▸ Styles frame's undo step is `add-styles:<rev>`. ⌘D's "Already on this page" comes from a dry run of `duplicateFrames`. The toolbar's `already` also calls `showFrame`, and the app list is `styleableApps(snapshot)` in the renderer.
  - `canvas_place_frame kind styles` refuses `nextTo` and `groupId`, takes the look fields one by one, and a missing `appRoot` lists the roots even when there is one app.
  - The toolbar test checks the selection through `designCanvasViewFor`.
- **Task 5.** `watcher.test.ts` 29 pass, plus 1 Linux-only skip (`/proc/self/fd`); `design-canvas-sender-resets.test.ts` 6, `design-mode-exit.test.ts` 2, `cleanup.test.ts` 2 (all `core-git`); `design-canvas.test.ts` 141, `chat-application-service.test.ts` 35, `locate.test.ts` 21.
  - A malformed `stylesWatch` payload is refused with "Invalid Styles watch list.". At most 256 roots are read; unknown or unsafe ones are dropped; 8 are kept and the rest are reported in `failed`.
  - `seq` is kept for the chat's lifetime; a stale list answers `{failed: []}`. The handler answers `unavailable` and clears the chat when the flag is off, for a Bot, out of design mode, when the snapshot is unavailable, or when the chat stops framing before or after `set`.
  - `watchFailed` is broadcast only once a watch had opened. Logs are codes only (`link`, `not-folder`, `shape`, `moved`, `cap`, `workspace`, `platform`, or an errno code).
  - **S322:** the chat service clears watches beside each `designGrants.revokeChat` (design mode off, a move, an attach and both delete paths) instead of in `releaseChatContext` and `invalidateChatWorkspaceContext`; `forgetChat` clears on every scope, before any await.
  - **S323:** the `locate` dependency takes `(workspaceRoot, appRoot)`, with `designMdWatchLocation` as its default, and `confine` is injectable. New roots open one after another, so the 64-folder cap falls on the same root every time.
  - **S324:** the workspace root is always watched for `.aiden` (its removal re-locates), and every matched event re-locates. A failed root is forgotten and tried again only on the next watch list.
  - `designModeExit` is built in `design-canvas/main.ts`.
- **Task 6.** New `styles-frame-data.test.ts` (`renderer-other`, 10); `app-tokens.test.ts` 11, `design-canvas.test.tsx` 87.
  - IPC: `stylesWatch(chatId, {seq, appRoots})` answers `{failed}` or `{error: "unavailable"}`. `seq` is `max(last + 1, Date.now())` per window, taken before the await. The list is `[]` only when empty, on a chat switch or on unmount. Roots are unique, in document order and uncapped (main caps them at 8, with the rest in `failed`). `designSystemChanged` is `{workspaceId, appRoot, watchFailed?: true}`, and a malformed one is dropped.
  - The ready state holds the reply's status variants only; an error or a rejection becomes `unavailable`. A `stylesFrameRoots` helper was added. `useStylesWatch` has no flag check of its own (the caller passes `shown`). A re-read keeps the last reply on screen and drops stale answers.
- **Task 8.** New `styles-node.test.tsx` (`renderer-other`, 27); `design-canvas.test.tsx` 93; `app-node.test.tsx`'s fixture gained the three new context fields.
  - `firstLiveAppFrame` is a pure exported helper, tested on its own. The 480 × 360 resizer stop is tested by a real drag in `design-canvas.test.tsx`.
  - The missing state's variables come from `readPageTokens(frameId)`, not `readFrameTokens`, which needs a full app frame and asks `designSystem` again; they're read again on `ready` and `hmr`. They aren't buttons.
  - Draft DESIGN.md leaves the frame and focuses the composer on `added` or `already`; on `full` it stays, with a toast. The node keeps its own polite live region.
  - The class-name checker test was a change-detector, and vacuous without `styles.css` in happy-dom, so it became a name test, and the checker (conic-gradient) and borderless swatch checks moved to E2E case A, by computed style. The fixture gained `colors.overlay: #1A1C1E80` for it.
- **Task 9.** Element-chip, store and row suites 71 of 71 (16 new).
  - The same chip: a token by `appRoot` and `token`, a draft by `appRoot`. Main has no chip parser, so nothing changed there.
  - The draft label is "Draft DESIGN.md" for `.`, else "Draft DESIGN.md for <appRoot>", not the app's label: a chip alone can't know how many apps there are.
  - Tooltips: "<label> · Now <value> · <path>" and "<label> · Write <target>". There are no builder helpers; the output bounds strings at 200, 200 and 512.
- **Task 11.** `turn.test.ts` 23, `turn-wiring.test.ts` 7, `styles-frames.test.ts` 11.
  - The placement lives in `styles-frames.ts` as `placeDraftedStylesFrame`, so it's tested against the real `DesignChatCanvases` store; `llm-client.ts` supplies the services.
  - `shouldSave` restates `canSaveWrittenPage`'s three checks (design mode on, the same folder, access kept), which aren't reachable from there; `canvasStillAvailable` also fails once the signal aborts. `canvasHoldable` is `designCanvasToolsAllowed({...designTurn, designMode: true})`.
  - A frame saved just before leaving design mode isn't taken back (S241): frames aren't files.
  - The placement runs inside `settle`, right after the first written target's report.
- **Task 13.** `tests/e2e/design-live-styles.spec.ts`, 7 tests: A + F + G + J, B (Watch), C, D, E, H + I, and two apps.
  - Case C first ran on `/` with case D's runtime `:root` seed, because D10 wasn't built; after 5a's `810d44d2a` merged in (`927aaa439`), it uses `/tokens` as planned.
  - 0.4.0 reports the `motion` key as `token-like-ignored`, not `unknown-key`. Hex is lowercase in the frame.
  - Case D: the fake model can't write the draft's text, so the turn runs `design_system draft`, then `write_file` of the fixture `DESIGN.md`, and the draft's text is checked from the tool result. Its second turn deletes `DESIGN.md` first.
  - The path, the lint counts and the CSS-variables line sit in the frame's title row (its chrome).
  - Screenshots are saved with `AIDEN_DESIGN_SCREENSHOTS=<dir>`.
- **Lint.** Two `eslint-disable react-hooks/exhaustive-deps` comments were removed: that rule isn't configured.

**Task 14.** `git diff origin/t3/design-mode-v2-p5` over `main/services/aiden-remote*`, `main/services/visible-chat-projection.ts`, `packages/cli/src`, `ios`, `android` and `protocol` is empty, and there's no new `attached-design`, `design_system` or `"styles"` in `ios`, `android` or `packages/cli/src`. The chips ride in "Design elements.txt", an ordinary text attachment. `npm run cli:build` and the `packages/cli` tests: 376 pass, 0 fail, 3 skipped (run on the phase 2 tree with phase 3 work in progress).

**Watcher tests in the Space** (`aiden-p5b-1`). `watcher.test.ts` with `app-save-watch.test.ts`, nine runs: the first four gave 57 pass and 2 skipped three times and one failure once, and five reruns had no failure. The failure was 4b's "on Linux a new folder adds a watch, and past 2 000 folders the root closes, logs once and reports nothing" (both files in one `tsx --test`, 4 CPUs, host agents running). It is a pre-existing 4b test; 5b only exported names from `app-save-watch.ts`. It's recorded as a flake for the PR body and 4b's owner.

**E2E results.**
All in Cua Space `aiden-p5b-1` (Linux arm64) unless marked host.
- Run 1, `design-live-styles.spec.ts`: 5 of 7 passed. Two real bugs, both fixed in `0d4379a34`:
  - **The audit's `label-content-name-mismatch` (case J).** The type, radius and spacing items' visible spans had no whitespace between them, so their visible text wasn't part of their `aria-label`. A text node now separates the token, value and note.
  - **The type sample.** The sample sentence moved out of the item button, beside it and `aria-hidden`, so the item's name is its words alone (WCAG 2.5.3).
  - **Case C.** A stopped app's frame stays in the canvas's `live` set (it's still drawn), so the missing state kept showing stale variables. `StylesNode` now reads `useDesignAppsSnapshot` and passes `liveFrame` only while main says that app root is running.
  - The case A checker and swatch-border checks moved from the unit test (a class-name check, blind without `styles.css`) to computed style in E2E. The fixture gains `colors.overlay: "#1A1C1E80"`.
- Runs 3 and 4 (before 5a's merge): 7 of 7 each. The host (macOS) `-g "Watch"` run passed 2 of 2 (case B and H + I) through the real `macPinFolder`.
- After merging 5a's `810d44d2a` (`927aaa439`), case C uses `/tokens` (D10).
- Guard run on the merged tree: styles, `design-live-consistency`, `design-live-feedback`, `design-live-inspect`, `design-live-board-tools`, `design-canvas` (flag off) and `accessibility`: 32 passed, 1 failed. The failure was case C: the chat's existing `/` frame came first in reading order, which is S239's rule working.
  - A first test fix placed `/tokens` at (-4000, -4000). The fitted zoom then fell under the live floor, and `/tokens` never ran its page.
  - The final fix places `/tokens` with `nextTo` left of the home frame, top-aligned.
- Final run on the merged tree:
  - `design-live-styles.spec.ts`: 7 of 7.
  - `design-canvas.spec.ts` with `AIDEN_E2E_DESIGN_LIVE_ALL=1`: 10 passed, 1 skipped (S114's flag-off-only case).
- **Flake, recorded.** The run before it had `design-canvas.spec.ts:242` (all live features on), "the design canvas keeps notes and workspace pages across a reload, follows edits on disk and stops live pages when zoomed out", flaky. It hit the test's 90 s timeout at the `hero.html` double-click ("Target page, context or browser has been closed"), passed on retry, and passed on the rerun. That test has no Styles frame. 5a recorded launch and teardown flakes in the same spec.
- Screenshots, 1440 wide in light and dark, from the final run:
  - the frame, with a close-up;
  - the missing state with CSS variables, with a close-up;
  - the token and draft chips;
  - Add ▸ Styles frame with two apps.

**Final counts.**
On the merged tree (after `927aaa439`):
- `npm run type-check`, `npm run lint` and `npm run check:aiden-rules`: clean.
- `npm run test:ci-policy`: 132 passed, 0 failed.
- The IPC and preload contract tests (`ipc-contract`, the pill, bot-bubbles and quick-chat preload channels, `web-search-contract`): 26 passed, 0 failed.
- `npm run test:design-mode`: 3016 tests; 3013 passed, 0 failed, 3 skipped.
- 12 new test files, registered in `test:design-mode` and `scripts/ci-test-registry.json`:
  - `core-git` (9): `styles-frame`, `prose`, `live-tokens`, `styles-frames`, `app-labels`, `watcher`, `design-canvas-sender-resets`, `design-mode-exit`, `cleanup`.
  - `renderer-other` (3): `font-availability`, `styles-frame-data`, `styles-node`.

### Code review round 1 (2026-11-29)

Gemini round 1 on `52202050f`: main 0/3/5, renderer 0/5/5; all 18 findings fixed with tests that failed on the old code. First merged 5a at `1e6a4f8f0` (S277's side panel without a close button, S279) and 4b at `25f042abd` (S326–S328, `subscribeFrameFeedback`); 5b used neither the close button nor the old `subscribe`.
- Main: `designCanvas:stylesWatch` counts a sender's resets before its first await and answers `unavailable` if one landed by `watch.set` (no second `clearChat`: the reset already cleared it, and clearing again would wipe the reloaded window's watch). The watcher re-pins a replaced folder (S315), re-checks the 64-folder cap after the pin's awaits, and re-checks `closed` after its awaits. `readAppTokensForDraft`'s reads after the slot go through `untilAborted`. `canvas_place_frame kind styles` "already" writes no revision (`NO_WRITE` sentinel in `edit`).
- Renderer: an entered frame keeps its keys (S319); Draft DESIGN.md is a button only when entered; `useLiveVars` resets on a lost frame and re-reads on `scheme`; `useStylesWatch` drops `failed` for empty roots; `stylesTicket` depends on chat, hidden and the flag, and places nothing once hidden; the font probe gets the stack's first family; "No CSS variables on this page."; spacing rows put the label first; the body is `bg-popover`.
- `.design-alpha-checker` uses `--surface-popover` with `--surface-control-active` tiles; `--surface-well` (alpha about 0.03) was too faint to see. This replaces Task 8's `--surface-background`/`--surface-well` above.
- E2E: no `waitForTimeout` left; case D's waits are `canvas_read` turns. Case A checks the checker's contrast, the spacing geometry and the selected body's surface; C and E enter the frame and expect focus on Draft.

### Code review round 2 (2026-11-29)

Gemini round 2 on `c02e3e85f` (0/1/1) verified all of round 1's fixes and the 5a merge. Both findings are fixed, each with a test that failed on the old code, and 5a is merged again at `aee6f45fe` (S283–S284).
- The watcher's `open` takes the app root's one-apply slot (`running`): an event on a folder the open already watches waits for it, then re-locates once. Before, a second `apply` beside it replaced `folders` and leaked a handle on `.` (`watcher.test.ts`: "an event while the app root is still opening re-locates after the open, not beside it").
- Properties' W and H take `designMinBox(frame.kind)` as their minimum, so a Styles frame's fields stop at 480 × 360 and show the size the frame keeps (`design-side-panel-layers.test.tsx`).

### Code review round 3 (2026-11-29)

Gemini round 3 on `01c85a857` came back clean, with one minor finding: `flush()` dropped `app.timer` without clearing it. A flush run straight after the open or a re-locate (through `again`) therefore left a burst's armed debounce behind, and that later ran a second re-locate and a second report. `flush()` now clears the timer first. Test: `watcher.test.ts`, "a re-locate started straight after the open disarms a debounce armed meanwhile". On the old code it gave two reports.

**5a's S286 merged in (`647d22ef5`).** 5a's `uniqueNames` numbers chip labels that are still alike. A token changed in two apps gives two "Change colors.primary" chips, so they now read "(1 of 2)" and "(2 of 2)", and their tooltips name each file. Draft chips are one per app root, so their labels differ unless two roots share their first 512 characters. `design-element-chips.test.tsx` gains the two-app token case.

**The final Space run on `89139de31` found a race (S316).** Case C failed on both attempts with "No CSS variables on this page." for `/tokens`. The mount read ran before the page was ready, and the `ready` read ran before `/tokens`' lazily loaded stylesheet applied. No frame event says a stylesheet has landed. `useLiveVars` now reads again at 1 s and 3 s after a load when a read finds nothing or fails. Test: `styles-node.test.tsx` "a page whose variables arrive after it's ready…" (mocked `setTimeout`). On the old code there was no second read. In the same run, H + I failed once with Playwright's "electronApplication.evaluate: Resulting promise was garbage collected" in `setWindowWidth` after the reload, and passed on retry.

**A flaky unit test, fixed at its cause.** `lint-client.test.ts`'s "41 components and 21 properties are cut to 40 and 20, and a 1 MB name to 200 characters" sends about 3 MB of YAML. At a host load average of 285–383 the real worker went over its shipped 2 s deadline and answered `timed-out` before any components. The component tests aren't about the deadline, so, like p4c's `696492945` for `tool.test.ts`, their `lintText` helper passes `runDesignMdWorker` an injected `deadlineMs: 60_000`. The shipped deadline is unchanged.

### PR #1019 review (Pullfrog, 2026-11-30)

Pullfrog reviewed `15121a41b` and left two inline findings. Both are fixed, each with a test that fails on the old code.
- **A stale request cleared the reloaded page's watch.** In `designCanvas:stylesWatch`, the `clearChat` calls for a failed `liveChat`, an unavailable snapshot and a framing check (before and after `set`) ran without checking the sender generation. A request from the page before a reload could therefore delete the watch the reloaded page had just opened. Each clear now runs only while `sameWindow()` holds; a current request still clears. The reload-race test in `design-canvas.test.ts` gains an old request whose snapshot answers unavailable after the new watch is open.
- **Lookup and confinement used different roots.** `apply` located `canvas.json` and `DESIGN.md` through the configured workspace path, but confined and pinned folders under its `realpath`. `locate` now gets that same canonical root. Test: `watcher.test.ts` "a workspace root reached through a link is located and confined from one canonical root".
- **A wall-clock test, fixed at its cause.** At a host load average of about 680, `prose.test.ts`'s "a 64 KiB line … finishes quickly" took 304 ms against its 100 ms bound. The test is about backtracking, so it now checks growth instead: the fastest of five parses of a 64× longer input (1 KiB against 64 KiB) must take less than 1 000× as long. A linear parse is about 64× and a quadratic one about 4 096×. These parses measured 35–59× on the loaded host and 44–141× in the Linux Space, where allocation makes a linear pass grow a little faster than its input; a quadratic loop over the same sizes measured 4 184×. An 8× gap with a 24× bound was tried first and failed in the Space (69×).
- **A real fault CI caught.** Linux E2E failed on both attempts at `design-live-routes.spec.ts:88`: 3b's routes test counted 4 Add menu items, and 5b's Styles frame makes 5. The test now checks the menu's names in order (Group, File…, Image…, Page from app…, Styles frame), so a duplicate or unexpected item still fails it, and Page from app must still be enabled. Its live-off case G checks Group, File… and Image…, with neither Page from app nor Styles frame. No other E2E spec counts or orders the Add menu.
