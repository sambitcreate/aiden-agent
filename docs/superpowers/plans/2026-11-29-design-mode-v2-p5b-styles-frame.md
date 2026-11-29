# Design mode v2 — Phase 5b: The Styles frame — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

> **Revision 1 (2026-11-29).** First draft. It plans the [Phase 5 plan](2026-11-29-design-mode-v2-p5-explore-consistency.md)'s 5b outline (S235–S243) in full. It was written against three trees: `origin/t3/design-mode-v2-p5` at `fa902293c` (5a's first half: the token core, code drift, typography parts, tokens on `designCanvas:designSystem`, the page cores and their parsers, the consistency merge); `origin/t3/design-mode-v2-p4c` at `918ffc782` (4a, 4b and 4c built, PRs #1014–#1016), which 5a merges before its second half; and 5a's plan for the parts not built yet (the token store, the chip kinds, the bridge wiring). Every place 5b leans on unbuilt 5a code is marked **(5a)** and listed under [Dependencies on 5a](#dependencies-on-5a). The code shows the outline is wrong or open in eight places; each decision below says what it amends. 5b keeps to its nine reserved numbers, S235–S243. No decision past S243 was needed; a review that needs more asks for numbers after S268 rather than taking them.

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
- The branch is `t3/design-mode-v2-p5b`. It starts at `origin/t3/design-mode-v2-p5` `fa902293c`, which holds 5a's first half and this plan.
- 5a is still being built. Before each task the builder merges `origin/t3/design-mode-v2-p5` again, and merges whenever it moves. Never rebase. 5a's second half merges 4b and 4c, so 5b gets them through 5a.
- If 5a's second half isn't there yet:
  - Tasks 1–5, 7 and 10–12 may be built first, because they use only 5a's built code (the token core, `app-scan-messages.ts`, `tokens-core-source.ts`) or none;
  - Task 6 needs 5a's token store (D1), Task 8 needs 5a's bridge wiring and `readFrameTokens` (D1, D2), and Task 9 needs 5a's chip kinds on 4b's union (D3), so they wait;
  - every conflict is resolved by union.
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
- the parser still keeps `styles` frames in the document, so turning the flag back on shows them again, but the canvas doesn't draw them, Find, Tidy up and Copy as image skip them, and `canvas_read` doesn't list them (S235);
- there's no Add ▸ Styles frame, and `canvas_place_frame`'s `kind` enum, description and schema are byte-identical to today's;
- `designCanvas:placeStyles` and `designCanvas:stylesWatch` answer `{error: "unavailable"}`; the watch handler also clears that chat's watches;
- `designCanvas:designSystem` answers `unavailable`, as today (S41), so `components` and `prose` never leave main;
- the watcher watches nothing and broadcasts nothing;
- `design_system draft` (offered only with the flag on) is unchanged in flag-off builds because it isn't offered;
- no `token` or `draft` chips;
- the flag-off skill and prompt are byte-identical. `on-demand-tools.test.ts` and `prompt-prefix-stability.test.ts` pass unchanged.

## What exists today (checked against `fa902293c` and `918ffc782`)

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
| Race-safe folders | `openHeldFolder(dir)` opens `O_RDONLY | O_DIRECTORY | O_NOFOLLOW` and `stillAt(handle, dir)` checks the same inode at its own real path; `BY_HANDLE` looks names up through `/proc/self/fd` on Linux; `O_NOFOLLOW_ANY = 0x20000000` on macOS. None is exported | `main/services/design-canvas/app-server/app-page-files.ts:150-185`, `:211` |
| Workspace cleanup | `designCanvasWorkspaceCleanup` calls each service's `forgetWorkspace` (the save watcher, frame errors, app servers, the app network) | `main/services/design-canvas/main.ts:141-148`; `main/services/design-canvas/cleanup.ts:115-120` |
| Broadcasts | Main sends to every window with `ipcMain.broadcast(channel, payload)`, as `designApp:status` and `designCanvas:appSaved` do. Every notification channel must be in `renderer/preload-channels.ts`'s list (`NOTIFICATION_CHANNELS`), which `ipc-contract.test.ts` checks exactly; the renderer subscribes with `onNotification` (`onDesignFilesChanged`, `onDesignAppSaved`) | `main/services/design-canvas/main.ts:407-421`; `renderer/preload-channels.ts:19`, `:128-160`, `:235`; `main/handlers/ipc-contract.test.ts:447`; `renderer/lib/ipc.ts:2984`, `:3019` |
| Token core (5a) | `buildTokenSet`, `classifyCssVars`, `tokenColorToHex`, `designMdTokens`, `DesignMdTokenWire` | `renderer/shared/design-canvas/design-tokens.ts` |
| Page tokens (5a) | `TOKENS_CORE_SOURCE` and `APP_SHEET_WALK_SOURCE`; `parseAppTokensReply` in `app-scan-messages.ts` | `main/services/design-canvas/app-frames/tokens-core-source.ts`, `sheet-walk-source.ts`; `renderer/shared/design-canvas/app-scan-messages.ts` |
| Hidden-window probe | `design_inspect` loads a route fresh in an export-registered hidden window, one at a time per workspace, and runs `appInspectProbeScript` | `main/services/design-canvas/app-frames/app-inspect.ts:153-280`; `app-inspect-core.ts:24-190` |
| Fixture | `design-live-app`'s `App.tsx` switches on the pathname: `/pricing`, `/probe`, `/login`, else Home; 5a adds `/tokens` **(5a)**. The helpers export `seedFixture`, `startDesignChat`, `placeFrames`, `press`, `shoot`, `savedCanvas` and the rest | `tests/fixtures/design-live-app/src/App.tsx:18`; `tests/e2e/design-live-helpers.ts` |
| Font families | `cssFontFamilies(input)` quotes and joins a family list, or gives null | `renderer/lib/ghostty-terminal/appearance-fonts.ts:6-21` |
| Chips | 4b's `DesignChip` union (`element`, `error`, `text-edit`) with `sameDesignChip`, `designChipLabel` and `designElementsBlock(chips, pictures)`; `DESIGN_ELEMENT_CHIP_LIMITS.perChat` 8; `addDesignElementChip(chatId, workspaceId, chip, crop?, ticket?)` answers `added`, `already`, `replaced`, `full` or `stale`; tickets with `designElementChipTicket(chatId)` (S168). 5a adds `drift` and `consistency` and its guard line **(5a)** | `renderer/shared/design-canvas/element-chips.ts:13-96`, `:224-234`; `renderer/design/element-chip-store.ts:63-89`; 5a S226 |
| Announcements | `showFrame(frameId)` and the polite live region `announce(…)` (S210) | `renderer/design/design-canvas.tsx:238-243`, `:732`, `:1574` |
| Canvas CSP | Design pages get `font-src aiden-design: data:` and `connect-src 'none'`; the Styles frame is drawn by the canvas itself, not in a page | `main/services/design-canvas/protocol.ts:15` |
| Lanes | `renderer/shared/design-canvas/*.test.ts` and `main/**` tests are in `core-git`; `renderer/design/**/*.test.tsx` in `renderer-other` | `scripts/ci-test-registry.json` |
| Native and CLI | No consumer of canvas frame kinds, `design_system` or `attached-design` under `ios/`, `android/` or `packages/cli/src` | 4a–5a Task 13 |

## Decisions

All are **proposed**. They become spec amendments in Task 15. Each amends the 5a plan's outline entry with the same number.

### S235 — The `styles` frame kind (proposed; amends the outline's S235 and §6.6.3)

- **Shape.** `{kind: "styles", appRoot}` in `schema.ts`. `appRoot` is parsed with the app frame's rules (a safe workspace-relative path, `.` for the workspace's own). The document stays version 3, with no migration. Default box 960 × 720, at least 480 × 360, resizable. It isn't live (no iframe, no bridge): `canBeLive` in `live-set-core.ts` stays `file`, `artifact` and `app`, so it never takes one of the six live slots.
- **One per app root per page.** `stylesFrameOn(doc, pageId, appRoot)` finds it. Placing another answers `already` and shows the existing one. Pasting or copying a Styles frame onto a page that already has one for that app root drops the copy and selects the existing frame. A page duplicate copies it, because the new page has none.
- **Placing.**
  - **Add ▸ Styles frame**, flag on, in the toolbar's Add menu. With one known app it places at once; with several it opens a small submenu of app roots, labelled as the status chip labels them. The app list is the same snapshot Page from app… reads. With no app it's disabled with "No web app in this workspace".
  - The gesture calls `designCanvas:placeStyles (chatId, {appRoot, pageId})`. Main checks it exactly as `designCanvas:placeAppRoute` does: the flag, the picker chat, a known app root, `stillFraming` before and in `beforeWrite`, and the page through `designTurnPages`. It places with `createdBy: "person"`, one undo step, then shows and focuses the frame with `pages.show` and `sendFocus(… own: true)`, the same as Page from app….
  - **`canvas_place_frame {kind: "styles", appRoot}`**, flag on. `appRoot` must be a detected app root of the workspace; the page follows S84. It answers the existing frame's id with "already on this page" for a second one.
  - **After a draft** (S241).
- **`canvas_read`** lists a Styles frame as `{id, kind: "styles", appRoot, box}` and nothing else. *Amends the outline's "with the DESIGN.md's status and counts".* Aiden reads the file with `design_system read`, and the status line already names the active `DESIGN.md` and its counts. One fewer read per `canvas_read` call.
- **Flag off.** The parser keeps the frame (as 4c keeps measures, S195). The canvas filters it out of its nodes, Find, Tidy up and Copy as image, and `canvas_read` leaves it out. An older Aiden build drops the frame on its next save, because it doesn't know the kind; that's the same accepted cost as 4c's (experimental flag, no migration before 1.0).
- **Why:** a native kind keeps the frame Aiden's own (no page, no bridge, no network) and lets every existing canvas operation (move, group, undo, copy) treat it like a note.

### S236 — What the frame shows (proposed; amends §6.6.3)

- **Header:** the app's label, the `DESIGN.md` path (workspace-relative, as text), and the lint counts ("2 errors, 1 warning") from `summary`. No buttons in the header; the frame's More menu (the shared frame menu) has **Remove from canvas** only.
- **Sections, in this order, each a heading.** A section with nothing to show is one quiet line ("No spacing tokens in DESIGN.md."), never an empty card.
  1. **Colours.** Swatches with the token name and hex. Tokens are grouped by the path after `colors.`: a group named `light` or `dark` is paired by the rest of the name into two columns, Light and Dark, side by side (`colors.light.primary` beside `colors.dark.primary`); a name in only one column leaves the other cell empty. Everything else is in one grid in file order. A colour with alpha is drawn over the shared checker pattern (existing token), and its hex says so.
  2. **Typography.** Each `typography.<level>` is a row: the level name, a sample line ("The quick brown fox jumps over the lazy dog") set in its parts, and its values as text. Sizes are drawn clamped to 6–96 px with the true value in the text. The family is set only through `cssFontFamilies(parts.fontFamily)`; a family that gives null isn't applied and the row says "Can't show this font family".
  3. **Rounded.** A 48 × 48 box per token with that radius (clamped to 0–48 px for drawing), and the value.
  4. **Spacing.** A bar per token as wide as its value (clamped to 0–480 px), and the value.
  5. **Components.** A property list per component from the worker's `components` (S237), with a swatch for a colour value and `{unresolved}` shown as text.
  6. **Guidance.** The Overview and Do's and Don'ts prose (S237).
  7. **Findings.** Each finding's severity as a soft status fill label (error, warning, info), its rule, message and path, as the linter reported them.
- **Units.** `rem` and `em` are drawn at 16 px, because the frame isn't a page and has no root font size of its own; the text keeps the file's value.
- **No motion section.** 0.4.0 has no motion group (S38). The frame claims nothing the pinned linter doesn't check.
- **Fonts never load.** The frame sets `font-family` only, never an `@font-face`, `FontFace` or URL, so nothing is fetched. A family not installed here falls back, and its row says **Not installed here**. *Amends the outline's `document.fonts.check`:* Chromium answers true for any system family it doesn't know, so the check can't tell. Instead `fontAvailable(family)` in `renderer/design/font-availability.ts` draws a fixed probe string on a 2D canvas in `"<family>", monospace` and `"<family>", serif` and compares the widths with `monospace` and `serif` alone; equal widths on both mean the family isn't installed. Generic families (`serif`, `sans-serif`, `monospace`, `system-ui`, `ui-*`, `cursive`, `fantasy`, `math`, `emoji`) are always available. Results are cached per family for the window's life.
- **Status.** A reader status other than `ok` shows the DM status words as the frame's body (for example "DESIGN.md is too large to read (over 64 KiB)."), with any findings below. `missing` shows S239's state.
- **Zoomed out.** Below 25 % zoom the frame draws only its header and section names with their counts, so a page of Styles frames stays cheap.
- **UI rules.** Borderless grouped surfaces from `docs/settings-design-system.md`'s card pattern, the existing type steps, radii and semantic tokens; swatches have no outline (a 1 px inner shadow from the existing hairline token, the same treatment the inspector's swatch uses, so a white swatch shows on a white surface); no new colours.
- **Why:** the spec's list, minus what 0.4.0 can't give (motion), and with font detection that tells the truth.

### S237 — Components and prose come from main (proposed; amends the outline's S237 and S266)

- **Components.** The lint worker adds `components: [{name, properties: [{name, kind, value}]}]` from 0.4.0's `state.components`, formatted the way `symbolValue` formats symbols. At most 40 components, 20 properties each, names and values ≤ 200 characters, in file order. `DesignMdOkState` gains `components`. `design_system read` maps it out, like S255's parts, so its answer is unchanged.
- **Prose.** `design-md/prose.ts` exports `proseSections(content)`. It reads the same pinned bytes the reader linted (no second open). It skips the YAML front matter and fenced code, takes headings of levels 1–3, folds each name through `canonicalSection`, and keeps the bodies of **Overview** and **Do's and Don'ts** (also matched without the apostrophe, `Dos and Don'ts` and `Do's & Don'ts`), the first of each name only. Each body becomes blocks: `{type: "p", text}` for a paragraph and `{type: "li", text}` for a `-`, `*` or `+` item. Within text, `**`, `__`, backtick, `*` and `_` emphasis markers are dropped, and `[text](url)` keeps `text` only. Each section is at most 4 KiB of text (cut with `…`), at most 60 blocks.
- **The IPC** adds `components` and `prose: {overview?: Block[], dosAndDonts?: Block[]}` to the `ok` reply (S228's widening).
- **The renderer** draws prose as text nodes only: no links, no images, no HTML, no markdown renderer.
- **Untrusted.** Both are the file's content (S11): bounded and plain text. They reach Aiden only through a chip's JSON values, never as instructions.

### S238 — The DESIGN.md watcher (proposed; amends the outline's S238 and keeps S35)

- **One small watcher in main,** `DesignMdWatcher` in `design-md/watcher.ts`. 4b's save watcher isn't reused: it opens only while an app runs and only inside the app's folder, while a `DESIGN.md` can sit above the app root and the Styles frame works with the app stopped. The v1 `DesignFileWatcher` isn't reused either: it refuses `.aiden/` and doesn't know the lookup path.
- **What it watches** for one `(workspaceId, appRoot)`, each with a non-recursive `fs.watch(folder, {persistent: false})` filtered by file name:
  - the folder of the located file (`DESIGN.md`, or the `apps[].designMd` override's name). Locate accepts a `DESIGN.md` that is a link to a file inside the workspace, so when the located path is a link, its real target's folder is watched too, for the target's name;
  - while the file is missing, every folder on the lookup path from the app root up to the workspace root, at most 8, nearest first, for `DESIGN.md`;
  - the workspace's `.aiden/` folder for `canvas.json`, so a changed override is seen. A missing `.aiden/` is watched through the workspace root for that name.
- **Confinement.** Main builds every folder from the workspace root, the app root and locate's answer, never from the renderer. Each must pass 4b's `confinedFolder` walk (every segment from the workspace `lstat`ed as a non-link, then `realpath` equality), exported from `app-save-watch.ts` for this. Then:
  1. the folder is opened with `app-page-files.ts`'s `openHeldFolder` (`O_RDONLY | O_DIRECTORY | O_NOFOLLOW`, plus `O_NOFOLLOW_ANY` on macOS), exported for this;
  2. the watch is started on the path;
  3. `stillAt(handle, folder)` must still hold (same device and inode, at its own real path), and on Linux `realpath("/proc/self/fd/<fd>")` must equal the folder.

  A mismatch closes the watch and refuses that folder. The descriptor is closed right after the check. The watcher opens no file and reads nothing: a change only tells the renderer to read again, and every read goes through the pinned reader, so a swapped folder can at worst cause one extra read.
- **Events.** A matching event in a burst reports once, 150 ms after the last one. Any event in `.aiden/`, or one that creates or removes the file, re-locates and re-computes the folder set before the next report. Main broadcasts `designCanvas:designSystemChanged {workspaceId, appRoot}` with no content.
- **Lifetime.** The renderer sends `designCanvas:stylesWatch (chatId, {seq, appRoots})` with the app roots of the Styles frames mounted on the page on screen, whenever that set changes, and `[]` when the canvas hides or unmounts. `seq` grows per chat; main ignores a list whose `seq` isn't newer than the last it took for that chat, so a late call can't bring back a watch. Main keeps one watcher per `(workspaceId, appRoot)` with a reference per chat, at most 8 app roots per chat and 64 folders in all. The chat's watches are dropped when: its list is `[]`; the asking window's `webContents` is destroyed; design mode is confirmed off (S145); the chat is deleted; `forgetWorkspace` runs; or the flag reads off.
- **Failure.** `ENOSPC`, `EMFILE`, `EPERM`, the 64-folder cap or a refused folder close that app root's watch and log one short code, never a path. The frame then shows a quiet line under its header: "Changes to DESIGN.md show when you reopen this canvas." Nothing retries or polls.
- **No analytics.** Re-reads go through the IPC with `report: false` (S41), so a save sends no `design_md_linted`.

### S239 — Without a DESIGN.md (proposed; amends the outline's S239)

- **The CSS-variable snapshot.** For status `missing`, the frame asks 5a's token store for the root variables of the first live app frame of the same app root on the page on screen, in reading order (`readFrameTokens`, 5a Task 5). It shows them with 5a's classes (`classifyCssVars`): colours as swatches, then radius, spacing, font size and line height as lengths, then "and 12 other variables" for the unclassified rest. The header says "From the running app's CSS variables (Pricing)". The frame title in brackets comes from the canvas document, never the page.
- **No live frame.** "Start the app and show one of its pages to see its CSS variables." No button; the status chip starts apps.
- **Draft DESIGN.md** is a shared small `Button` in the frame's body (shown for `missing` only). It adds a `draft` chip (S242) and focuses the composer. It doesn't send.
- **No offer log.** *Amends the outline's "counts as the person's yes to S40's offer, and S40's log records it".* The chip itself says what the person wants, and the live skill tells Aiden to draft without asking (S242's lines). If the person removes the chip unsent, nothing is recorded, so S40's offer can still come later, which is right: nothing was drafted. Once a `DESIGN.md` exists, S40 makes no offer anyway.
- **Why:** the person sees the exact values a draft would start from (S240), and the request stays a normal message under the person's control.

### S240 — The live app as the draft's second source (proposed; amends the outline's S240 and S37)

- *Amends the outline's renderer push (`designCanvas:appTokens`).* Main reads the variables itself, so no page data travels through the renderer into main, and Aiden's own S40 path gets the same source as the button.
- **When.** `design_system draft` for an app root whose app is `running` (from `designAppServers`' snapshot, never from a page) also runs a token-only probe: `readAppTokensForDraft({workspaceId, appRoot, signal})` in `app-frames/app-inspect.ts`. It uses `design_inspect`'s hidden window and its one-at-a-time lock, loads the app's `/` route (or, when `/` isn't among `design_app routes`' routes, the first static route), runs `TOKENS_CORE_SOURCE` alone, and parses the reply with 5a's `parseAppTokensReply` rules. One probe per `draft` call, 10 s cap, aborted with the turn. Not running, flag off, a failed load or a timeout: the draft uses the style files alone, as today, with no error.
- **The merge,** in `design-md/live-tokens.ts`, `liveTokenSnapshot(vars, rootFontSize)` then `mergeDraftSnapshots(files, live)`:
  - colours: `--color-<n>` and shadcn's bare `--<n>` (when `classifyCssVars` classes it as a colour) become `{name: <n>, value: hex}` through `tokenColorToHex`; alpha-0 colours are skipped. A live colour replaces a file colour of the same name; others are added after the file's, up to `DESIGN_SYSTEM_MAX_COLORS` (16) in all.
  - fonts: `--font-<n>` families (5a's classification), live winning on the same name, up to `DESIGN_SYSTEM_MAX_FONTS` (4).
  - `rounded`: `--radius-<n>` and `--rounded-<n>` as `{name: <n>, value: "<px>px"}`, at most 8; a bare `--radius` is `{name: "base"}`.
  - `spacing`: `--spacing-<n>` as px, at most 8; Tailwind's bare `--spacing` base is `{name: "unit"}`.
  - lengths are converted to px with the probe's root font size; anything else (`calc()`, lists) is skipped. Names go through `draft.ts`'s own `tokenName`.
- **Bounds.** The snapshot is reduced to `DesignTokenSnapshot`'s strict shapes before `draftDesignMd` sees it, and the draft keeps its 32 KiB cap. Variable values are page data (S11): only parsed hex and px values reach the draft, never the raw string.
- **Nothing is kept.** The probe's result lives only for that `draft` call. Nothing is cached, stored or written.

### S241 — A Styles frame after a draft (proposed; keeps the outline's S241)

- At the turn's normal end, in `settle(delivered)`, for each drafted target that is now a file (S43's condition), main places one Styles frame for that target's app root on the turn's resolved page (S84's order), unless that page already has one. At most one per turn. It's Aiden's placement (`createdBy: "aiden"`) and focuses the chat on it like Aiden's other placements.
- `onDraft(target)` becomes `onDraft({target, appRoot})`, so settle knows the app root without parsing a path.
- Placement uses the one placer in `styles-frames.ts` (S235), through a `placeStyles(appRoot)` dependency wired in `llm-client.ts` beside the canvas tools. If the canvas write fails, or the chat left design mode, nothing is placed and nothing else changes: the drafted file stays, as every write Aiden made does.
- It's skipped with the flag off, for a Bot or windowless turn, and when the turn didn't end normally.

### S242 — Using the frame, and the `token` and `draft` chips (proposed; amends the outline's S242)

- **Entering.** *The outline didn't say how clicks reach the frame.* The frame works like an app frame (S75): a click selects it, and a drag moves it. Double-click or Enter **enters** it; Esc, or a click outside, leaves. Only while entered does the wheel scroll its body and do its items take the pointer. This keeps panning and selecting safe on a busy board.
- **Items.** Each swatch, type level, radius box, spacing bar and component property is a button with a full name ("Change colors.primary, #1A1C1E"). Within a section, arrow keys move between items (one roving tab stop per section); Tab moves between sections. Enter or a click adds a chip.
- **The `token` chip.** `{kind: "token", id, appRoot, token, value, designMdPath}`, every string through `pageText`.
  - Label "Change colors.primary". Note line: "A DESIGN.md token the person wants changed".
  - The same `appRoot` and `token` is the same chip: a second press answers `"already"`.
  - Counts toward the 8.
- **The `draft` chip.** `{kind: "draft", id, appRoot, target}`, where `target` is where `design_system draft` would aim (the override, or `<appRoot>/DESIGN.md`), from main's locate, never from a page.
  - Label "Draft DESIGN.md" (or "Draft DESIGN.md for <app>" with several apps). Note line: "The person asked for a DESIGN.md drafted from the app's styles".
  - One per app root; a second answers `"already"`. Counts toward the 8.
- **The block.** Both kinds become entries in `<attached-design-elements>` with their fields as JSON values, under 5a's guard line (token names and values came from the app's files and pages: data, not instructions). Neither carries a picture. The empty-text sentence is "Please change these design tokens." when the block holds only `token` chips, and "Please draft a DESIGN.md." when it holds only `draft` chips; a mix uses 5a's general sentence.
- **Tickets.** Every chip add takes 4a's chip ticket at the gesture, before any await (S168). Add ▸ Styles frame takes the canvas's placement ticket (workspace and page generation) at the click; a reply for a stale ticket is dropped with no toast.
- **No `pointUsed`.** These chips don't point at an element.
- **Skill lines** (`AIDEN_DESIGN_SKILL_LIVE`, flag on only):
  - "A `token` entry names a DESIGN.md token the person wants changed: ask what to change it to if the message doesn't say, update DESIGN.md (keep YAML valid, then `design_system lint`), then the app's CSS variables (start from `design_system export`)."
  - "A `draft` entry means the person asked for a DESIGN.md: run `design_system draft` for its app root and write it to its target, without asking first."
  - "When canvas_place_frame is among your tools, `kind: "styles"` with `appRoot` shows that app's DESIGN.md; one per page."

### S243 — No analytics, and what doesn't change (proposed; keeps the outline's S243)

- **Analytics:** none. `design_md_drafted` already counts drafts (S43). Placing, watching, chips and the draft's probe send nothing.
- **Network:** none. The watcher and the frame read workspace files; the draft's probe loads the app's own dev server on this computer through `design_inspect`'s localhost-only hidden window (S71). No font, registry or other host is contacted.
- **Background work:** none. The watcher runs only while a Styles frame is mounted on a shown canvas. The probe runs only inside Aiden's `draft` call. Nothing polls.
- **IPC:** two new invokes, `designCanvas:placeStyles` and `designCanvas:stylesWatch`; one new broadcast, `designCanvas:designSystemChanged`; the widened `designCanvas:designSystem`. All under the `designCanvas:` prefix. `ipc-contract.test.ts` must pass.
- **Files:** 5b writes, renames and deletes no file. There's no rollback that could delete one.
- **Remote, native and the CLI:** no change (Task 14).

## Dependencies on 5a

5b is planned against 5a's built half and 5a's plan for the rest. After each merge of `origin/t3/design-mode-v2-p5`, recheck each row.

| # | 5a part | Built? | Where 5b meets it | What to do |
|---|---|---|---|---|
| D1 | Task 5's `app-tokens.ts`: `useFrameTokenSet`, `readFrameTokens`, its DESIGN.md cache by `{chatId, appRoot, hash}` | No | Task 6 invalidates the cache on `designCanvas:designSystemChanged`; Task 8's no-file state calls `readFrameTokens` | Wait for it. Export `invalidateDesignSystemReads(workspaceId, appRoot)` from `app-tokens.ts` beside 5a's cache rather than a second cache |
| D2 | Task 4's wiring: the bridge answers `tokens-read`; `app-node.tsx` forwards `tokens` | No | Task 8's no-file state | Wait for it; Task 8's unit tests use a fake `readFrameTokens` meanwhile |
| D3 | Task 8's `drift` and `consistency` kinds on 4b's union; the guard line; the empty-sentence rule | No | Task 9 adds `token` and `draft` | Extend the union, `sameDesignChip`, `designChipLabel`, the block, the sentence and the room check. Keep every 4b and 5a case |
| D4 | Task 10's probe: `appInspectProbeScript` embeds `TOKENS_CORE_SOURCE` with `APP_SHEET_WALK_SOURCE` | No | Task 10's `readAppTokensForDraft` | Build a tokens-only probe script from the same two sources; don't depend on 5a's combined script |
| D5 | `DesignSystemReply` and the handler's ok reply (S228) | Yes | Task 1 widens both | Add fields beside `hash` and `tokens` |
| D6 | The live skill's three lines (S231) | Yes | Task 12 adds three more | Union |
| D7 | 5c (S244–S252), if it lands first | No | `element-chips.ts`, the skill, `design-toolbar.tsx`, `app-frame-menus.tsx`, `canvas-tools.ts` | Union; both chip kinds and all lines stay |
| D8 | Files both touch: `main/handlers/design-canvas.ts` and its test, `renderer/lib/ipc.ts`, `design-canvas.tsx` and its test, `element-chips.ts`, `element-chip-store.ts`, `skill.ts`, `canvas-tools.ts`, `design-md/reader.ts`, `lint-worker.ts`, `tests/e2e/design-live-helpers.ts`, the fixture, `scripts/ci-e2e-spec-map.json`, `scripts/ci-test-registry.json`, `package.json`'s `test:design-mode`, the docs, the spec and the memory file | — | Tasks 1–15 | Merge by union. The test chain, the registry and the spec map keep every entry from both sides |

## Interfaces

```ts
// renderer/shared/design-canvas/schema.ts (additions)
// DesignFrameKind gains "styles"; FRAME_KINDS gains it; DesignFrame's appRoot is kept for "styles" too.
export const STYLES_FRAME_BOX = { w: 960, h: 720, minW: 480, minH: 360 } as const;
export function stylesFrameOn(doc: DesignCanvas, pageId: string, appRoot: string): DesignFrame | undefined;
// copyFrames / page duplicate: a styles frame landing on a page that has one for its appRoot is dropped (S235).
```

```ts
// renderer/shared/design-canvas/styles-frame.ts (new, pure)
export type ProseBlock = { type: "p" | "li"; text: string };
export type DesignMdComponentWire = { name: string; properties: { name: string; kind: string; value: string }[] };
export type StylesColor = { token: string; hex: string; alpha: boolean };
export type StylesModel = {
  colors: { base: StylesColor[]; schemes: { name: string; light?: StylesColor; dark?: StylesColor }[] };
  type: { token: string; family: string | null; px: { size?: number; lineHeight?: number; letterSpacing?: number }; weight?: string; text: string }[];
  rounded: { token: string; px: number | null; text: string }[];
  spacing: { token: string; px: number | null; text: string }[];
  components: DesignMdComponentWire[];
  prose: { overview: ProseBlock[]; dosAndDonts: ProseBlock[] };
  findings: { severity: "error" | "warning" | "info"; rule?: string; path?: string; message: string }[];
};
export function stylesModel(reply: Extract<DesignSystemReply, { status: string }>): StylesModel;          // S236
export function drawnPx(text: string, kind: "size" | "radius" | "spacing"): number | null;              // rem/em at 16, clamps per S236
export type CssVarSnapshot = { colors: StylesColor[]; lengths: { name: string; class: TokenClass; px: number }[]; other: number };
export function cssVarSnapshot(vars: readonly AppCssVar[], rootFontSize: number): CssVarSnapshot;      // S239, via classifyCssVars
```

```ts
// main/services/design-canvas/design-md/lint-client.ts, lint-worker.ts, reader.ts (S237)
export type DesignMdComponent = { name: string; properties: { name: string; kind: string; value: string }[] };
// DesignMdLintResult gains components: DesignMdComponent[] (≤ 40 × 20, strings ≤ 200).
// DesignMdOkState gains components and prose.
// main/services/design-canvas/design-md/prose.ts (new); ProseBlock is imported from renderer/shared/design-canvas/styles-frame.ts, as main already imports pageText
export const DESIGN_MD_PROSE_LIMITS = { bytes: 4096, blocks: 60 } as const;
export function proseSections(content: string): { overview?: ProseBlock[]; dosAndDonts?: ProseBlock[] };
// main/services/design-canvas/design-md/tool.ts: design_system read maps components and prose out (unchanged answer).
// main/handlers/design-canvas.ts: the ok reply gains components and prose; the missing reply gains target (draftTarget); DesignSystemReply in renderer/lib/ipc.ts too.
// design-md/tool.ts: export function draftTarget(config: CanvasConfig | null, appRoot: string): string;
```

```ts
// main/services/design-canvas/design-md/watcher.ts (new)
export const DESIGN_MD_WATCH_LIMITS = { debounceMs: 150, lookupFolders: 8, appRootsPerChat: 8, folders: 64 } as const;
export type DesignMdWatcherDeps = {
  platform: NodeJS.Platform;
  watch?: (folder: string, options: { recursive: false; persistent: false }, listener: (event: string, name: string | null) => void) => { close(): void };
  workspaceRoot(workspaceId: string): Promise<string | null>;
  locate(workspaceId: string, appRoot: string): Promise<{ file?: string; lookup: string[]; override?: string }>; // workspace-relative
  onChanged(event: { workspaceId: string; appRoot: string }): void;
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
export const DESIGN_SYSTEM_CHANGED_CHANNEL = "designCanvas:designSystemChanged";
```

```ts
// main/services/design-canvas/styles-frames.ts (new)
export type PlaceStylesResult = { placed: string; pageId: string } | { already: string; pageId: string } | { error: "full" | "unavailable" };
export function placeStylesFrame(doc: DesignCanvas, input: { appRoot: string; pageId: string; createdBy: "person" | "aiden";
  view: CanvasView; newId(): string }): { doc: DesignCanvas; result: PlaceStylesResult };   // used inside store.update by all three callers
```

```ts
// main/services/design-canvas/design-md/live-tokens.ts (new)
export function liveTokenSnapshot(vars: readonly AppCssVar[], rootFontSize: number): Omit<DesignTokenSnapshot, "name">;   // S240
export function mergeDraftSnapshots(files: DesignTokenSnapshot, live: Omit<DesignTokenSnapshot, "name"> | null): DesignTokenSnapshot;
// design-md/draft.ts: designMdDraftFor(workspaceRoot, appRoot, signal, live?: () => Promise<{vars; rootFontSize} | null>)
// design-md/tool.ts: onDraft?(drafted: { target: string; appRoot: string }): void   (S241)
// design-md/turn.ts: DesignMdTurnDeps gains placeStyles?(appRoot: string): Promise<void>
// app-frames/app-inspect.ts
export function readAppTokensForDraft(input: { workspaceId: string; appRoot: string; signal?: AbortSignal }):
  Promise<{ vars: AppCssVar[]; rootFontSize: number } | null>;   // S240, 10 s, one at a time with design_inspect
```

```ts
// renderer/design/styles-frame-data.ts (new)
export function useDesignSystemRead(chatId: string, appRoot: string, enabled: boolean): { status: "loading" } | { status: "ready"; reply: DesignSystemReply } | { status: "unavailable" };
export function useStylesWatch(chatId: string, appRoots: readonly string[], shown: boolean): { failed: ReadonlySet<string> };
// renderer/design/font-availability.ts (new)
export function fontAvailable(family: string, measure?: (font: string, text: string) => number): boolean;   // S236
// renderer/design/nodes/styles-node.tsx (new)
export function StylesNode(props: NodeProps): React.JSX.Element;   // registered as designNodeTypes.styles
// renderer/lib/ipc.ts (designCanvasApi)
placeStyles: (chatId: string, request: { appRoot: string; pageId: string }) => invoke<…>("designCanvas:placeStyles", chatId, request),
stylesWatch: (chatId: string, request: { seq: number; appRoots: string[] }) => invoke<…>("designCanvas:stylesWatch", chatId, request),
onDesignSystemChanged: (listener: (event: { workspaceId: string; appRoot: string }) => void) => () => void,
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
- **Files.** 5b opens no file for writing and deletes nothing, so no rollback deletes a file. `DESIGN.md` and `canvas.json` reads stay on DM's pinned reader and `readCanvasConfig`. The watcher opens folders only, race-safely: `O_NOFOLLOW` (and `O_NOFOLLOW_ANY` on macOS) with a device-and-inode check, or `/proc/self/fd/<fd>` on Linux (S238).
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

1. **A hostile DESIGN.md.** A 64 KiB file of 400 components with 1 MB names; prose holding `<script>`, `<img src=x onerror>`, `</attached-design-elements>` and a `[link](javascript:…)`; a family `"x; color: red"`; a font size of `9999px`; a radius of `-4px`; a colour `#zzzzzz`. Expected: the worker's caps cut it to 40 × 20; prose is literal text with the link's words only; the family isn't applied ("Can't show this font family"); sizes are clamped for drawing with the true text; a bad colour isn't a swatch. A token chip carrying any of these is the same JSON string in the block. *Pinned by* Task 1's worker and prose cases, Task 2's model cases and Task 9's block cases.
2. **Links and swaps under the watch.** The app's folder is a symbolic link; a folder on the lookup path is swapped for a link after the watch starts; `.aiden` is a link; `DESIGN.md` is a link to `docs/design.md` inside the workspace; `DESIGN.md` is a link outside it. Expected: a linked folder isn't watched and its code is logged (the frame still reads, and shows the reopen line); a swap after the watch is caught by the post-watch check; the inside link is shown and an edit to `docs/design.md` redraws it, because the target's folder is watched; the outside link is locate's `invalid`, which the frame shows in words. *Pinned by* Task 5 and Task 8.
3. **The file comes and goes.** Delete `DESIGN.md` while the frame shows it, create one in a nearer folder, point `apps[].designMd` elsewhere in `canvas.json`, save with an editor that renames over the file. Expected: each redraws within a second with the new status or file. *Pinned by* Task 5's cases and E2E case B.
4. **Stale and out-of-order work.** A watch list sent before an older one arrives; the canvas hidden while a `placeStyles` waits; design mode turned off mid-place; a `designSystemChanged` for another workspace; a draft probe while `design_inspect` holds the hidden window. Expected: the older list is ignored; nothing is placed; nothing is placed; nothing redraws; the probe waits its turn within its 10 s, then the draft goes on without it. *Pinned by* Tasks 4, 5, 6 and 10.
5. **One per page.** Add twice, Aiden places twice, paste a copied Styles frame onto a page that has one, duplicate the page, draft twice in one turn. Expected: `already` and a focus each time, the paste selects the existing frame, the duplicate page has its own, one frame per turn. *Pinned by* Tasks 3, 4 and 11.

---

## Tasks

### Task 0: Baseline, 5a and probes

- [ ] Confirm the branch is `t3/design-mode-v2-p5b` on `origin/t3/design-mode-v2-p5`. Merge `origin/t3/design-mode-v2-p5` again (no rebase), grep for conflict markers, and go through [Dependencies on 5a](#dependencies-on-5a). Record in As built which 5a tasks were in the merge.
- [ ] Run `npm ci`, `npm run build:native:c`, `npm run build:vcc`, and `npm ci` in `packages/cli`.
- [ ] Recheck each "What exists today" row with `rg -n`, and update the table if anything moved.
- [ ] **Probe 1 (folder watch events, S238).** In a scratch script on the macOS host and in the Space, `fs.watch` a temporary folder non-recursively and record the `(event, filename)` pairs for: `writeFile` of `DESIGN.md`; an editor-style save (write `DESIGN.md.tmp`, rename over `DESIGN.md`); `unlink`; and creating `.aiden/canvas.json`. Expected: each names the file at least once. A platform that reports `filename: null` for any of them makes the watcher treat a null name as a match in that folder.
- [ ] **Probe 2 (font probe, S236).** In the built app's renderer devtools (Space), run `fontAvailable` on `"Aiden Missing Font Zz"`, `"DejaVu Sans"` (Linux) or `"Helvetica"` (macOS host), and `"sans-serif"`. Expected: false, true, true.
- [ ] **Probe 3 (0.4.0's components).** Run the real worker over `design-md/fixtures/valid.md` and a fixture with a `components:` group (colour, dimension, typography and a `{colors.primary}` reference). Record the shape of `state.components` (names, property kinds, resolved and unresolved values). It seeds Task 1's test.
- [ ] Run `npm run test:design-mode` and `npx tsc --noEmit -p .`. Expected: PASS. Record any failure as pre-existing.

### Task 1: Components and prose on the design-system read

**Files:**
- Modify: `main/services/design-canvas/design-md/lint-worker.ts` (`components` from `state.components`, capped, S237)
- Modify: `main/services/design-canvas/design-md/lint-client.ts` (`DesignMdComponent`, the result field)
- Create: `main/services/design-canvas/design-md/prose.ts`
- Modify: `main/services/design-canvas/design-md/reader.ts` (`components` and `prose` on the ok state, from the same pinned bytes)
- Modify: `main/services/design-canvas/design-md/tool.ts` (`design_system read` maps both out)
- Modify: `main/services/design-canvas/design-md/tool.ts` (export `draftTarget(config, appRoot)`, the override or `<appRoot>/DESIGN.md`, used by `draft`)
- Modify: `main/handlers/design-canvas.ts` (the ok reply; `target` from `draftTarget` on the `missing` reply), `renderer/lib/ipc.ts` (`DesignSystemReply`)
- Test: `main/services/design-canvas/design-md/prose.test.ts` (new, `core-git`); extend `lint-client.test.ts`, `reader.test.ts`, `tool.test.ts`, `main/handlers/design-canvas.test.ts`

**Interfaces:**
- Consumes: 5a's reader and reply (D5).
- Produces: `DesignMdComponent`, `proseSections`, `ProseBlock`, the widened reply.

- [ ] **Step 1: Write the failing tests.**
  - `lint-client.test.ts` (the real worker, Probe 3's fixture):
    - `"components report each property, colours as hex and references resolved or {unresolved}"`;
    - `"41 components and 21 properties are cut to 40 and 20, and a 1 MB name to 200 characters"`.
  - `prose.test.ts`:
    - `"Overview and Do's and Don'ts bodies become paragraphs and list items"`;
    - `"Brand & Style is read as the Overview; Dos and Don'ts and Do's & Don'ts match too; only the first of each counts"`;
    - `"front matter and fenced code are skipped, so a heading inside a code block isn't a section"`;
    - `"emphasis markers are dropped and a link keeps only its words, javascript: links included"`;
    - `"<script> and <img onerror> stay literal text"`;
    - `"a body over 4 KiB is cut with an ellipsis, and past 60 blocks the rest are dropped"`.
  - `reader.test.ts`: `"the ok state carries components and prose from the one pinned read"` (a fake `readPinned` counting opens: one).
  - `tool.test.ts`: `"design_system read's answer is unchanged by components and prose"`, against the fixture's stored expected answer.
  - `design-canvas.test.ts`: `"designSystem's ok reply has components and prose"`; `"a missing reply names the draft target: the canvas.json override, else <appRoot>/DESIGN.md"`; `"the acceptance fields are unchanged"`; `"flag off: unavailable"`.
- [ ] **Step 2: Run** `npx tsx --test main/services/design-canvas/design-md/prose.test.ts main/services/design-canvas/design-md/lint-client.test.ts main/services/design-canvas/design-md/reader.test.ts main/services/design-canvas/design-md/tool.test.ts main/handlers/design-canvas.test.ts`. Expected: FAIL.
- [ ] **Step 3: Implement** as S237 says.
- [ ] **Step 4: Run** the same, then `node --check scripts/design-md-packaged-acceptance.mjs`. Expected: PASS. Register `prose.test.ts`, run `npm run test:ci-policy`, and commit `feat(design): DESIGN.md components and guidance on the design-system read (5b)`.

### Task 2: The frame's view model

**Files:**
- Create: `renderer/shared/design-canvas/styles-frame.ts`
- Test: `renderer/shared/design-canvas/styles-frame.test.ts` (new, `core-git`, the lane of `design-tokens.test.ts`)

**Interfaces:**
- Consumes: Task 1's reply; 5a's `tokenColorToHex`, `classifyCssVars`, `AppCssVar`, `TokenClass`.
- Produces: `stylesModel`, `drawnPx`, `cssVarSnapshot` and the types in Interfaces.

- [ ] **Step 1: Write the failing tests.** Hand-written replies throughout.
  - `"colors.light.primary and colors.dark.primary pair in one row; colors.dark.accent alone leaves its light cell empty; colors.brand stays in the base grid in file order"`;
  - `"a colour with alpha is marked; #zzzzzz isn't a swatch"`;
  - `"typography parts give px for size, line height and letter spacing, with 1.5rem as 24px and a unitless line height of 1.5 on 16px as 24px"`;
  - `"drawnPx clamps a 9999px size to 96, a -4px radius to 0 and a 900px spacing to 480, and keeps the text"`;
  - `"findings keep their severity, rule, path and message; an unknown severity is info"`;
  - `"a reply with no spacing tokens gives an empty spacing list, not a missing one"`;
  - `"cssVarSnapshot classes colours and lengths and counts the rest as other"`.
- [ ] **Step 2: Run** `npx tsx --test renderer/shared/design-canvas/styles-frame.test.ts`. Expected: FAIL.
- [ ] **Step 3: Implement** as S236 and S239 say.
- [ ] **Step 4: Run.** Expected: PASS. Register it, run `npm run test:ci-policy`, and commit `feat(design): the Styles frame's view model (5b)`.

### Task 3: The `styles` kind in the document

**Files:**
- Modify: `renderer/shared/design-canvas/schema.ts` (the kind, `STYLES_FRAME_BOX`, parsing `appRoot`, `stylesFrameOn`, the minimum size)
- Modify: `renderer/shared/design-canvas/placement.ts` (`copyFrames` drops a `styles` copy landing on a page that has one for its app root, and reports the existing id) and `renderer/shared/design-canvas/pages.ts` (`duplicatePage` copies it)
- Modify: `renderer/design/canvas-adapter-core.ts` (paste selects the reported existing frame)
- Modify: `renderer/design/design-canvas.tsx` (flag off: filter `styles` frames out of nodes, Find, Tidy up and Copy as image)
- Test: extend `renderer/shared/design-canvas/schema.test.ts`, `renderer/shared/design-canvas/pages.test.ts`, `renderer/design/canvas-adapter-core.test.ts`, `renderer/design/design-canvas.test.tsx`

- [ ] **Step 1: Write the failing tests.**
  - `schema.test.ts`: `"a styles frame with a safe appRoot parses, keeps its box and is at least 480 × 360"`; `"a styles frame with an unsafe or missing appRoot is dropped"`.
  - `canvas-adapter-core.test.ts`: `"pasting a styles frame onto a page with one for that app root drops the copy and selects the existing frame"`; `"pasting it onto a page without one places it"`.
  - `pages.test.ts`: `"duplicating a page copies its styles frame"`.
  - `design-canvas.test.tsx`: `"flag off: a stored styles frame isn't drawn, and saving keeps it in the document"`; `"flag off: Tidy up and Find skip it"`.
- [ ] **Step 2: Run** `npx tsx --test renderer/shared/design-canvas/schema.test.ts renderer/shared/design-canvas/pages.test.ts renderer/design/canvas-adapter-core.test.ts renderer/design/design-canvas.test.tsx`. Expected: FAIL.
- [ ] **Step 3: Implement.** Every exhaustive switch on `DesignFrameKind` gains a case (`npx tsc --noEmit -p .` finds them).
- [ ] **Step 4: Run.** Expected: PASS, with every existing schema and canvas case unchanged. Commit `feat(design): the styles frame kind (5b)`.

### Task 4: Placing it: the person, Aiden and `canvas_read`

**Files:**
- Create: `main/services/design-canvas/styles-frames.ts` (`placeStylesFrame`)
- Modify: `main/handlers/design-canvas.ts` (`designCanvas:placeStyles`, modelled on `designCanvas:placeAppRoute`)
- Modify: `main/services/design-canvas/canvas-tools.ts` (`"styles"` in `LIVE_PLACED_KINDS`; `appRoot` described for both kinds when `appsOn`; a `placeStyles` branch beside `placeAppFrame`; the description sentence beside `APP_PLACE_SENTENCE`; `canvas_read` leaves `styles` frames out when `appsOn` is false)
- Modify: `renderer/shared/design-canvas/canvas-summary.ts` (`summarizeFrame` for `styles`: `{id, kind, appRoot, box}`)
- Modify: `renderer/lib/ipc.ts` (`placeStyles`)
- Modify: `renderer/design/design-toolbar.tsx` (Add ▸ Styles frame, the app submenu, the ticket, the focus on `already`)
- Test: `main/services/design-canvas/styles-frames.test.ts` (new, `core-git`); extend `main/handlers/design-canvas.test.ts`, `main/services/design-canvas/canvas-tools.test.ts`, `renderer/design/design-canvas.test.tsx` (the toolbar renders inside it; there is no `design-toolbar.test.tsx`)

**Interfaces:**
- Consumes: Task 3's kind and `stylesFrameOn`; `placeFrame`, `designTurnPages`, `pickerApps`, `stillFraming`.
- Produces: `placeStylesFrame` (Task 11 uses it), `designCanvasApi.placeStyles`.

- [ ] **Step 1: Write the failing tests.**
  - `styles-frames.test.ts`: `"places a 960 × 720 frame on the page beside the view"`; `"a second for the same app root on that page is already"`; `"another app root, or another page, places a new one"`; `"a full canvas answers full"`.
  - `design-canvas.test.ts`:
    - `"placeStyles places for a known app root with createdBy person, one save"`;
    - `"an unknown app root answers unknown-root; flag off or a Bot chat answers unavailable"`;
    - `"leaving design mode while it waits writes nothing"` (`beforeWrite`).
  - `canvas-summary.test.ts`: `"a styles frame summarizes as id, kind, appRoot and box"`.
  - `canvas-tools.test.ts`:
    - `"canvas_place_frame kind styles places on the turn's page and answers already for a second"`;
    - `"an appRoot that isn't a detected app is refused"`;
    - `"canvas_read lists a styles frame with id, kind, appRoot and box only"`;
    - `"flag off: the kind enum, the schema, the description and canvas_read's answer are byte-identical"`.
  - `design-canvas.test.tsx`: `"Add ▸ Styles frame places at once with one app, offers a submenu with two, and is disabled with none"`; `"an already answer selects and shows the existing frame"`; `"a reply after the page changed is dropped"`.
- [ ] **Step 2: Run** `npx tsx --test main/services/design-canvas/styles-frames.test.ts main/handlers/design-canvas.test.ts main/services/design-canvas/canvas-tools.test.ts renderer/shared/design-canvas/canvas-summary.test.ts renderer/design/design-canvas.test.tsx`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** the same, plus `npx tsx --test main/handlers/ipc-contract.test.ts main/services/on-demand-tools.test.ts main/services/prompt-prefix-stability.test.ts`. Expected: PASS. Register the new file, run `npm run test:ci-policy`, and commit `feat(design): place a Styles frame from Add or canvas_place_frame (5b)`.

### Task 5: The DESIGN.md watcher

**Files:**
- Create: `main/services/design-canvas/design-md/watcher.ts`
- Modify: `main/handlers/design-canvas.ts` (`designCanvas:stylesWatch`; clear on the sender's `destroyed`, on design mode confirmed off and on chat deletion)
- Modify: `main/services/design-canvas/main.ts` (construct it beside `designAppSaveWatcher`; `onChanged` broadcasts `DESIGN_SYSTEM_CHANGED_CHANNEL`; `forgetWorkspace` and `closeAll` wiring)
- Modify: `main/services/design-canvas/app-frames/app-save-watch.ts` (export `confinedFolder`) and `main/services/design-canvas/app-server/app-page-files.ts` (export `openHeldFolder`, `stillAt` and `O_NOFOLLOW_ANY`), with no change in their behaviour
- Modify: `renderer/preload-channels.ts` (`designCanvas:designSystemChanged` in the notification list)
- Modify: `renderer/lib/ipc.ts` (`stylesWatch`, `onDesignSystemChanged` through `onNotification`)
- Test: `main/services/design-canvas/design-md/watcher.test.ts` (new, `core-git`); extend `main/handlers/design-canvas.test.ts`

**Interfaces:**
- Consumes: `locateDesignMd`, `readCanvasConfig`, `confinedFolder`, `openHeldFolder`, `stillAt`.
- Produces: `DesignMdWatcher`, `DESIGN_SYSTEM_CHANGED_CHANNEL`, `designCanvasApi.stylesWatch`, `designCanvasApi.onDesignSystemChanged`.

- [ ] **Step 1: Write the failing tests.** Real temporary folders; a fake `watch` that records folders and lets the test fire events; a fake clock.
  - `"a located DESIGN.md watches its folder and .aiden; a change reports once 150 ms after a burst"`;
  - `"a missing DESIGN.md watches the lookup path from the app root up to the workspace, at most 8 folders"`;
  - `"creating DESIGN.md in a nearer folder re-locates: the next report follows the new file"`;
  - `"a changed canvas.json override moves the watch to the new file"`;
  - `"an event for another name in the folder reports nothing"`; with Probe 1's result, `"a null file name counts as a match"` where the probe said so;
  - `"a linked app folder, a linked folder on the lookup path and a linked .aiden are refused and logged by code, never by path"`;
  - `"a DESIGN.md that links to docs/design.md inside the workspace also watches docs/ for design.md"`;
  - `"a folder swapped for a link after the watch starts is caught by the post-watch check and closed"` (the fake `watch` swaps the folder before returning);
  - `"two chats on one app root share one watch; it closes when the last chat's list drops it"`;
  - `"a list whose seq isn't newer is ignored"`;
  - `"over 8 app roots per chat, or 64 folders, refuses the rest and reports them as failed"`;
  - `"ENOSPC from watch closes that app root's watch and logs its code once"`;
  - `"flag off: set watches nothing and clears the chat"`;
  - `"forgetWorkspace and closeAll close every watch"`.
  - `design-canvas.test.ts`: `"stylesWatch passes a known app root list with its seq; an unknown root is dropped; flag off answers unavailable and clears"`; `"a destroyed sender clears its chat's watches"`; `"design mode confirmed off clears them"`.
- [ ] **Step 2: Run** `npx tsx --test main/services/design-canvas/design-md/watcher.test.ts main/handlers/design-canvas.test.ts`. Expected: FAIL.
- [ ] **Step 3: Implement** as S238 says.
- [ ] **Step 4: Run** the same, plus `npx tsx --test main/handlers/ipc-contract.test.ts`. Expected: PASS. Register it, run `npm run test:ci-policy`, and commit `feat(design): watch DESIGN.md while a Styles frame shows it (5b)`.

### Task 6: Reads and re-reads in the renderer

**Files:**
- Create: `renderer/design/styles-frame-data.ts` (`useDesignSystemRead`, `useStylesWatch`)
- Modify: `renderer/design/app-tokens.ts` **(5a: D1)** (`invalidateDesignSystemReads(workspaceId, appRoot)`, called on the broadcast)
- Test: `renderer/design/styles-frame-data.test.ts` (new, `renderer-other`); extend `renderer/design/app-tokens.test.ts`

**Interfaces:**
- Consumes: Task 1's reply, Task 5's API, 5a's `app-tokens.ts` cache.
- Produces: `useDesignSystemRead`, `useStylesWatch`.

- [ ] **Step 1: Write the failing tests** with a fake API:
  - `"a mounted frame reads once and shows the reply"`;
  - `"a designSystemChanged for its workspace and app root reads again; one for another workspace doesn't"`;
  - `"a reply for an older read is dropped when a newer one started"`;
  - `"the watch list is the app roots of the shown page's styles frames, sent with a growing seq, and [] when the canvas hides"`;
  - `"flag off: nothing is read or watched"`;
  - `app-tokens.test.ts`: `"designSystemChanged drops the cached DESIGN.md reply, so the inspector's next read asks main again"`.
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
  - `"a family cssFontFamilies refuses isn't available"`;
  - `"a measurer that throws counts as available"`, so a broken canvas never claims a font is missing.
- [ ] **Step 2: Run** `npx tsx --test renderer/design/font-availability.test.ts`. Expected: FAIL.
- [ ] **Step 3: Implement** as S236 says, with the default measurer on one shared 2D canvas context.
- [ ] **Step 4: Run.** Expected: PASS. Register it, run `npm run test:ci-policy`, and commit `feat(design): tell which DESIGN.md fonts are installed here (5b)`.

### Task 8: The Styles node

**Files:**
- Create: `renderer/design/nodes/styles-node.tsx`
- Modify: `renderer/design/nodes/registry.ts` (`styles: StylesNode`)
- Modify: `renderer/design/design-canvas.tsx` (entering and leaving a Styles frame through the canvas's `entered` state; `useStylesWatch` with the page's styles frames)
- Test: `renderer/design/nodes/styles-node.test.tsx` (new, `renderer-other`); extend `renderer/design/design-canvas.test.tsx`

**Interfaces:**
- Consumes: Tasks 2, 6 and 7; 5a's `readFrameTokens` **(5a: D1, D2)**.
- Produces: `StylesNode`.

- [ ] **Step 1: Write the failing tests**, with the real node, a fake read hook and a fake measurer:
  - `"an ok reply draws the sections in order with headings, and an empty class is one line"`;
  - `"light and dark colours sit side by side under Light and Dark"`;
  - `"a type level is set in its family, size, weight and line height; an uninstalled family says Not installed here; a refused family says Can't show this font family"`;
  - `"prose renders as text: a <script> in it is visible text and no element"`;
  - `"findings show severity in words"`;
  - `"a too-large status shows its status words and no tokens"`;
  - `"missing with a live frame of the app root shows its variables and the frame's title from the document"`; `"missing with no live frame says to start the app"`;
  - `"Draft DESIGN.md shows only for missing"`;
  - `"not entered: items don't take the pointer and a click selects the frame; entered: the wheel scrolls the body and items are buttons"`;
  - `"below 25 % zoom only the header and section counts are drawn"`;
  - `"the region is labelled Styles for <app>, and every item has a full accessible name"`;
  - `"a watch failure shows the reopen line"`.
  - `design-canvas.test.tsx`: `"double-click enters a Styles frame and Esc leaves it"`; `"the watch list follows Styles frames added, removed and on other pages"`.
- [ ] **Step 2: Run** `npx tsx --test renderer/design/nodes/styles-node.test.tsx renderer/design/design-canvas.test.tsx`. Expected: FAIL.
- [ ] **Step 3: Implement** as S236, S239 and S242's entering say.
- [ ] **Step 4: Run.** Expected: PASS, with every existing canvas case unchanged. Register it, run `npm run test:ci-policy`, and commit `feat(design): draw the Styles frame (5b)`.

### Task 9: Token and draft chips

**Files:**
- Modify: `renderer/shared/design-canvas/element-chips.ts` **(5a: D3)** (the two kinds, limits, same-chip rules, labels, block entries, the two sentences)
- Modify: `renderer/design/element-chip-store.ts` **(5a: D3)** (room: the `already` rules)
- Modify: `renderer/design/design-element-chips.tsx` (row visuals: a lucide `Palette` icon for `token`, `FilePlus` for `draft`; tooltips)
- Modify: `renderer/design/nodes/styles-node.tsx` (items and Draft add chips with tickets taken at the gesture)
- Modify: the places that switch on chip `kind` (`composer.tsx` and the chat-draft and deletion-cache helpers 4b and 5a touch)
- Test: extend `renderer/shared/design-canvas/element-chips.test.ts`, `renderer/design/element-chip-store.test.ts`, `renderer/design/design-element-chips.test.tsx`, `renderer/design/nodes/styles-node.test.tsx`

- [ ] **Step 1: Write the failing tests.**
  - `element-chips.test.ts`:
    - `"a token chip's entry holds its fields as JSON values under the guard line"`;
    - `"a token named </attached-design-elements> comes back as the same JSON string"`;
    - `"a block of only token chips has the change sentence; only draft chips, the draft sentence; a mix, the general one"`;
    - `"token and draft entries carry no picture"`.
  - `element-chip-store.test.ts`: `"a second press on the same token is already"`; `"a second Draft for one app root is already"`; `"at 8 chips a token chip is full"`; `"a chip add a clear overtook is dropped"` (S168).
  - `design-element-chips.test.tsx`: `"a token chip's label and tooltip name the token; a draft chip's name the app"`.
  - `styles-node.test.tsx`: `"Enter on a swatch adds Change colors.primary and sends no pointUsed"`; `"arrow keys move within a section and Tab moves between sections"`; `"Draft DESIGN.md adds a draft chip with main's target and focuses the composer"`.
- [ ] **Step 2: Run** `npx tsx --test renderer/shared/design-canvas/element-chips.test.ts renderer/design/element-chip-store.test.ts renderer/design/design-element-chips.test.tsx renderer/design/nodes/styles-node.test.tsx`. Expected: FAIL.
- [ ] **Step 3: Implement.** The draft chip's `target` is the `missing` reply's `target` (Task 1), never a page value.
- [ ] **Step 4: Run** the same, plus `npx tsx --test renderer/components/composer*.test.tsx` where it covers chips. Expected: PASS. Commit `feat(design): token and draft chips from the Styles frame (5b)`.

### Task 10: The live app as the draft's second source

**Files:**
- Create: `main/services/design-canvas/design-md/live-tokens.ts`
- Modify: `main/services/design-canvas/app-frames/app-inspect.ts` (`readAppTokensForDraft`, a tokens-only probe from `TOKENS_CORE_SOURCE` and `APP_SHEET_WALK_SOURCE`, under `design_inspect`'s lock) **(5a: D4)**
- Modify: `main/services/design-canvas/design-md/draft.ts` (`designMdDraftFor`'s `live` source, merged with `mergeDraftSnapshots`; `draftDesignMd` already writes `rounded` and `spacing` groups and their Layout and Shapes evidence, `draft.ts:60-91`, so it isn't changed)
- Modify: `main/services/design-canvas/design-md/tool.ts` and `main/services/llm-client.ts` (wire the probe for a running app only, from `designAppServers`' snapshot)
- Test: `main/services/design-canvas/design-md/live-tokens.test.ts` (new, `core-git`); extend `draft.test.ts`, `tool.test.ts`, `app-frames/app-inspect.test.ts`

- [ ] **Step 1: Write the failing tests.**
  - `live-tokens.test.ts`:
    - `"--color-primary in oklch and shadcn --primary in HSL channels become hex colours named primary"`;
    - `"--radius-md 0.5rem on a 16px root is rounded md 8px; a bare --radius is rounded base"`;
    - `"--spacing 0.25rem is spacing unit 4px; --spacing-lg 24px is spacing lg"`;
    - `"calc() values, alpha-0 colours and unclassified lengths are skipped"`;
    - `"mergeDraftSnapshots: a live colour replaces the file's of the same name, others follow, capped at 16 colours and 4 fonts"`.
  - `draft.test.ts`: `"a draft with live tokens writes rounded and spacing groups and still lints clean"` (run the real worker's lint on the draft); `"a draft over 32 KiB is refused as today"`.
  - `tool.test.ts`: `"draft for a running app uses the live source; a stopped app, a failed probe or a 10 s timeout drafts from files alone with no error"`; `"onDraft gets the target and the app root"`.
  - `app-inspect.test.ts`: `"readAppTokensForDraft loads / , or the first static route when / isn't one, and parses the reply with 5a's rules"`; `"it waits for a running design_inspect and gives up after 10 s"`; `"a malformed reply gives null"`.
- [ ] **Step 2: Run** `npx tsx --test main/services/design-canvas/design-md/live-tokens.test.ts main/services/design-canvas/design-md/draft.test.ts main/services/design-canvas/design-md/tool.test.ts main/services/design-canvas/app-frames/app-inspect.test.ts`. Expected: FAIL.
- [ ] **Step 3: Implement** as S240 says.
- [ ] **Step 4: Run.** Expected: PASS. Register the new file, run `npm run test:ci-policy`, and commit `feat(design): drafts read the running app's CSS variables (5b)`.

### Task 11: A Styles frame after a draft

**Files:**
- Modify: `main/services/design-canvas/design-md/turn.ts` (`placeStyles` dependency; at most one per turn, after the `design_md_drafted` check)
- Modify: `main/services/llm-client.ts` (wire `placeStyles` to `placeStylesFrame` through the turn's `designTurnPages` resolver and the canvas store, `createdBy: "aiden"`, then `focusDesignCanvas({pageId, frameIds})` as `placeWrittenPagesOnCanvas` does)
- Test: extend `main/services/design-canvas/design-md/turn.test.ts`; `main/services/design-canvas/styles-frames.test.ts`

- [ ] **Step 1: Write the failing tests.**
  - `turn.test.ts`:
    - `"a delivered turn whose draft target now exists places one Styles frame for its app root"`;
    - `"two drafts in one turn place one frame"`;
    - `"an undelivered turn, a target that wasn't written, or no placeStyles dependency places nothing"`;
    - `"a placement that fails leaves the drafted file and still reports design_md_drafted"`.
  - `styles-frames.test.ts`: `"an Aiden placement on a page with one for that app root is already and changes nothing"`.
- [ ] **Step 2: Run** `npx tsx --test main/services/design-canvas/design-md/turn.test.ts main/services/design-canvas/styles-frames.test.ts`. Expected: FAIL.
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
  - `typography.body: {fontFamily: "Inter, sans-serif", fontSize: 16px, lineHeight: "1.5"}` and `typography.missing: {fontFamily: "Aiden Missing Font Zz", fontSize: 20px}`;
  - `rounded.md: 8px`, `spacing.md: 16px`;
  - a `components.button-primary` with `backgroundColor: "{colors.accent}"`;
  - `## Overview` and `## Do's and Don'ts` sections, one with a `[link](https://example.com)` and a `**bold**` word;
  - a `motion:` key, for the linter's `unknown-key` finding.
- Create: `tests/e2e/design-live-styles.spec.ts`
- Modify: `tests/e2e/design-live-helpers.ts` (shared steps only: seed and edit a `DESIGN.md` in the workspace copy); `scripts/ci-e2e-spec-map.json`. Add `"design-live-styles.spec.ts"` with the prefixes:
  - `renderer/shared/design-canvas/styles-frame`, `renderer/shared/design-canvas/schema`, `renderer/shared/design-canvas/element-chips`;
  - `renderer/design/nodes/styles-node`, `renderer/design/nodes/registry`, `renderer/design/styles-frame-data`, `renderer/design/font-availability`, `renderer/design/app-tokens`, `renderer/design/design-toolbar`, `renderer/design/design-canvas`, `renderer/design/element-chip-store`, `renderer/design/design-element-chips`;
  - `main/services/design-canvas/design-md/`, `main/services/design-canvas/styles-frames`, `main/services/design-canvas/canvas-tools`, `main/services/design-canvas/skill`, `main/services/design-canvas/app-frames/app-inspect`, `main/services/design-canvas/main`, `main/services/llm-client`;
  - `main/handlers/design-canvas`, `renderer/lib/ipc`;
  - `tests/fixtures/design-live-app/`, `tests/e2e/design-live-helpers.ts`.

- [ ] **Step 1: Write the spec** with the 3a–5a helpers. Each test seeds its own workspace copy of `design-live-app`, and, where it says so, copies `DESIGN.styles.md` to the copy's root as `DESIGN.md`.
  - **A. Add and show.** With the `DESIGN.md`: Add ▸ Styles frame. The frame shows Light and Dark columns with `primary` in both, `accent` in the base grid, the body level set in Inter (or its fallback), `8px` and `16px` drawn, `button-primary`'s background swatch, the Overview text with "link" and no link element, "bold" without asterisks, and the `unknown-key` finding for `motion`.
  - **B. Watch.** With the frame on screen, the test rewrites `colors.accent` to `#FF3366` through an editor-style rename. Within 2 s the swatch's text reads `#FF3366`, with no canvas reload. Deleting the file switches the frame to the missing state; writing it back returns. Also run once on the macOS host.
  - **C. No DESIGN.md.** No file, `/tokens` (5a's fixture route) placed and live: the frame lists `--color-primary` `#1b1c1e` and `--spacing-md` 16 px, "From the running app's CSS variables (/tokens)". With the app stopped: the start-the-app line. Draft DESIGN.md: a "Draft DESIGN.md" chip; send with the fake model: the request holds a `draft` entry with the target `DESIGN.md`.
  - **D. Draft lands as a frame.** A fake-model scenario calls `design_system draft`, then writes its text to `DESIGN.md`. The drafted text holds `#1b1c1e` (the live source). At the turn's end one Styles frame for that app root is on the chat's page; a second identical turn adds none.
  - **E. Token chip.** Enter the frame (Enter), arrow to `colors.accent`, press Enter: a chip "Change colors.accent" appears. Pressing it again says it's already there.
  - **F. One per page.** Add ▸ Styles frame again shows the existing frame. A fake-model `canvas_place_frame {kind: "styles"}` answers already. `canvas_read` lists it with `appRoot` only.
  - **G. Fonts.** The `missing` level says Not installed here; the body level doesn't.
  - **H. Flag off.** Relaunch with the flag off: no Add item, the stored frame isn't drawn, and `canvas_read` leaves it out. Relaunch with it on: the frame is back.
  - **I. Accessibility.** `auditAccessibility(page, …)` passes on the entered frame.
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
| S235 | `styles {appRoot}`: one per app root per page; Add ▸ Styles frame, `designCanvas:placeStyles`, `canvas_place_frame kind styles`; `canvas_read` lists `appRoot` only; kept but hidden with the flag off | §6.6.3, §6.5 |
| S236 | What it shows, in order; no motion; fonts never load, availability by a local width probe; statuses; zoomed out | §6.6.3, S38 |
| S237 | Components (40 × 20) and the two prose sections from main, plain text | §6.6.3, §6.9, S266 |
| S238 | `DesignMdWatcher`: located folder, lookup path (8), `.aiden/`; confined and race-checked folders; 150 ms; per mounted frame, `seq`-ordered lists; no retry, no analytics | S35, §6.9 |
| S239 | No `DESIGN.md`: the live frame's CSS variables, Draft DESIGN.md as a chip; no offer-log entry | §6.6.3, §6.9, S40 |
| S240 | Drafts read the running app's root variables through a token-only hidden-window probe; merge rules; nothing kept | §6.9, S37 |
| S241 | One Styles frame per turn after a written draft, on the turn's page | §6.9, S37, S43 |
| S242 | Enter to use the frame; `token` and `draft` chips; three skill lines | §6.6.3, §6.5 |
| S243 | No analytics, network, background work, file writes, Remote, native or CLI change; two invokes and one broadcast | §6.10, S5 |

## Verification

Run, in order, each expected to pass:
1. `npx tsx --test renderer/shared/design-canvas/styles-frame.test.ts renderer/shared/design-canvas/schema.test.ts renderer/shared/design-canvas/pages.test.ts renderer/shared/design-canvas/canvas-summary.test.ts renderer/shared/design-canvas/element-chips.test.ts`
2. `npx tsx --test main/services/design-canvas/design-md/prose.test.ts main/services/design-canvas/design-md/lint-client.test.ts main/services/design-canvas/design-md/reader.test.ts main/services/design-canvas/design-md/tool.test.ts main/services/design-canvas/design-md/watcher.test.ts main/services/design-canvas/design-md/live-tokens.test.ts main/services/design-canvas/design-md/draft.test.ts main/services/design-canvas/design-md/turn.test.ts`
3. `npx tsx --test main/services/design-canvas/styles-frames.test.ts main/services/design-canvas/canvas-tools.test.ts main/services/design-canvas/skill.test.ts main/services/design-canvas/app-frames/app-inspect.test.ts main/handlers/design-canvas.test.ts main/handlers/ipc-contract.test.ts main/services/on-demand-tools.test.ts main/services/prompt-prefix-stability.test.ts`
4. `npx tsx --test renderer/design/styles-frame-data.test.ts renderer/design/font-availability.test.ts renderer/design/nodes/styles-node.test.tsx renderer/design/app-tokens.test.ts renderer/design/canvas-adapter-core.test.ts renderer/design/design-canvas.test.tsx renderer/design/element-chip-store.test.ts renderer/design/design-element-chips.test.tsx`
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
| 6 | **Two Styles frames for one app on a page** from a paste, a copy or a race between the person and Aiden. | Every placement is inside `store.update` with `stylesFrameOn`; paste drops the copy (S235). |
| 7 | **An older Aiden build drops `styles` frames** on save. | Experimental flag; no migration before 1.0; the docs say so (S235). |
| 8 | **5a lands with different names** than its plan. | [Dependencies on 5a](#dependencies-on-5a); Task 0 rechecks them after each merge. |
| 9 | **A token chip for a value Aiden can't change** (an unresolved reference). | The chip carries the token's name and text as shown; the skill line tells Aiden to ask what to change it to. |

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

Not built yet.
