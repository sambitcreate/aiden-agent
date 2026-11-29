# Design mode v2 — Phase 5c: Directions and Adopt — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

> **Revision 1 (2026-11-29).** First draft. It plans the [Phase 5 plan](2026-11-29-design-mode-v2-p5-explore-consistency.md)'s 5c outline (S244–S252, as revised by S268) in full. It was written against `origin/t3/design-mode-v2-p5b` at `52202050f`, which holds 4a–4c, 5a (merged into 5b at `927aaa439`) and 5b as built. 5b is in code review and will keep moving, so the builder merges it again before each task and before every push (Stacking). The code shows the outline is wrong or open in nine places, and each decision below says what it amends. 5c uses its nine reserved numbers, S244–S252, and ten more from S330–S339.

**Goal:** the person can ask for a few real directions of an app page, compare them live, and make one of them the page, behind `AIDEN_EXPERIMENTAL_DESIGN_LIVE`:
- **Explore 3 directions.** An app frame's More menu adds an **Explore directions** chip to the composer and puts focus there. It doesn't send. Aiden writes up to three route copies (`/pricing-v2`…`-v4`), and they land beside the original in one group, all live.
- **Directions stay together.** A direction Aiden writes now always joins its original's set, whether the turn's written-route placement or Aiden's own `canvas_place_frame` placed it first.
- **Adopt v2.** A direction's More menu, and a small **Adopt** button in its header, open a confirmation. It lists the file whose code will be replaced, the files going to the Trash and the frames leaving the canvas. Confirming:
  - copies the direction's code into the original route file, in place;
  - moves every direction's file of that set to the Trash;
  - takes their frames off the canvas.
  
  It's one canvas step. ⌘Z puts the code, the files and the frames back, and ⇧⌘Z adopts again, each only while the files are as Adopt left them.
- **When Adopt can't prove what to change** (a config router, an import that would break, a link, more than one file), the dialog says why in words and offers **Ask Aiden to adopt**. That adds an `adopt` chip, and Aiden does it with its ordinary file tools under the workspace's normal approvals.
- **Analytics.** `design_direction_adopted {}`.

**Architecture:**
- **Shared pure code** in `renderer/shared/design-canvas/`:
  - `app-directions.ts` (new): what a direction is, the set's directions, and Adopt's canvas change (frames removed workspace-wide, the group refitted or dissolved);
  - `element-chips.ts` gains the `directions` and `adopt` chip kinds on 5b's union.
- **Main:**
  - `app-server/app-adopt-core.ts` (new, pure): the Adopt file plan from the owner walk, and every refusal;
  - `app-server/app-page-files.ts` gains `rewriteConfinedFile`, a race-safe in-place write through one handle;
  - `app-page-ledger.ts` gains multi-file `adopt` records, an all-files lock in sorted order, and the redo signal;
  - `main/handlers/design-canvas.ts` gains `designCanvas:appAdoptPlan` and `designCanvas:appAdopt`, and parses `redoneRoutes` on save;
  - `canvas-tools.ts` and `written-pages.ts` place a direction in its original's set;
  - `skill.ts` and the live prompt section get the directions and Adopt lines;
  - the analytics registry gains `design_direction_adopted`.
- **The renderer:**
  - `use-design-canvas.ts` sends `redoneRoutes`, the app routes a redo took off;
  - `renderer/design/app-adopt.ts` (new): `useAppAdopt`, which runs the plan, the confirmation, the call and its toasts;
  - `renderer/design/direction-chips.ts` (new): `addExploreChip` and `addAdoptChip`, each synchronous with its ticket taken at the gesture;
  - `app-frame-menus.tsx` gains Explore directions, Adopt v<n>… and the Adopt `alertdialog`;
  - `nodes/frame-actions.tsx` gains the header's Adopt button.

**Tech Stack:** Electron 43.8.4 (`shell.trashItem`), React 19.2.7, `@xyflow/react` 12.11.6, Radix through `renderer/components/ui.tsx` (`DropdownMenu`, `Popover`, `Button`), sonner, TypeScript, `tsx --test`, happy-dom, Playwright Electron in a Cua Space.

**Spec:** [`docs/superpowers/specs/2026-11-23-design-mode-live-app-design.md`](../specs/2026-11-23-design-mode-live-app-design.md). This plan uses:
- §6.6.1 (Directions and Adopt);
- §6.5's skill lines ("Show at most 3 directions, then Adopt");
- §6.10's `design_direction_adopted`;
- §7's "Adopt file plans";
- §8's 5c row;
- S11, S84, S85, S86, S93–S101, S108, S149, S161, S168, S180, S210;
- 5a's S226 and S268, and 5b's S242;
- the outline S244–S252 it plans.

**Earlier plans:** [3b](2026-11-27-design-mode-v2-p3b-routes-skill.md), [3c](2026-11-27-design-mode-v2-p3c-viewports-actions.md), [3d](2026-11-27-design-mode-v2-p3d-mock-apps.md), [4b](2026-11-29-design-mode-v2-p4b-feedback.md), [4c](2026-11-29-design-mode-v2-p4c-board-tools.md), [5 (5a)](2026-11-29-design-mode-v2-p5-explore-consistency.md), [5b](2026-11-29-design-mode-v2-p5b-styles-frame.md).

**Stacking:**
- The branch is `t3/design-mode-v2-p5c`. It starts at `origin/t3/design-mode-v2-p5b` `52202050f`.
- 5b is in code review. Before each task, and before every push, the builder merges `origin/t3/design-mode-v2-p5b` again. Never rebase. Every conflict is resolved by union, and the test chain, the registry and the spec map keep every entry from both sides.
- When 5b merges to its base, 5c's PR is retargeted the same way and keeps merging that base.
- 5c needs no 5b-only code beyond the chip union's `token` and `draft` kinds, so every task can be built on the current tree. [Dependencies on 5a and 5b](#dependencies-on-5a-and-5b) lists each meeting point.

## Scope

**In (5c):**
- What a direction is, and the set's directions (pure).
- **Explore directions** in an app frame's More menu, and the `directions` chip.
- Directions joining their set when Aiden writes them: written-route placement, and `canvas_place_frame`'s reuse with `variantOf`.
- **Adopt v<n>…** in a direction's More menu and header, and its confirmation.
- The Adopt file plan (pure), every refusal and its words.
- `designCanvas:appAdoptPlan` and `designCanvas:appAdopt`: the in-place rewrite, the Trash moves, the canvas change in one store update, and full rollback.
- `rewriteConfinedFile`, the race-safe in-place write.
- The ledger's `adopt` record: undo, redo with an explicit signal, conflicts.
- `redoneRoutes` on the canvas save.
- **Ask Aiden to adopt** and the `adopt` chip.
- The live skill's and live prompt section's directions lines.
- `design_direction_adopted`, with a docs row and a test.
- E2E, docs, memory and spec amendments.

**Not in 5c:**
- **Explore writing the copies itself.** Identical copies aren't directions. Aiden writes them, as the outline decided (S244).
- **An Adopt tool for Aiden.** A tool that overwrites and trashes files without a card would sidestep the workspace's approvals (S250).
- **A count or brief picker.** Explore always asks for up to three. The person writes what should differ in the message itself (S244).
- **Adopting across apps or pages.** A direction is adopted only into its own set's original on the same canvas page (S245).
- **Removing emptied folders.** A folder left empty by Adopt's Trash stays (S338).
- **v1 `file` frames.** Unchanged (S214).
- **Native clients, Remote and the CLI.** Phones don't draw the canvas, and the new chips are ordinary text attachments (Task 13).
- **Onboarding.** Nothing changes until Phase 7 (S6).

## Feature flag

Everything sits behind `designLiveEnabled()` in main and `useAppCapabilities().designLive` in the renderer, as 4a–5b do.

With the flag off:
- no Explore directions or Adopt items in any menu, and no Adopt header button. App frames aren't live with the flag off, so `AppMoreMenu` isn't drawn at all (`frame-actions.tsx` shows it only for live frames);
- `designCanvas:appAdoptPlan` and `designCanvas:appAdopt` answer `{error: "unavailable"}`, read nothing and write nothing;
- the save's `redoneRoutes` is still parsed (it's a document-level option, like `undoneRoutes`), but the ledger records nothing to act on, because only flag-on actions record;
- no `directions` or `adopt` chips;
- `canvas_place_frame`'s reuse and the written-route placement behave as today, because `variantOf` and app frames are flag-on only;
- the flag-off skill and prompt are byte-identical. `on-demand-tools.test.ts` and `prompt-prefix-stability.test.ts` pass unchanged.

## What exists today (checked against `52202050f`)

Line numbers drift as 5b moves. Task 0 rechecks each row with `rg -n`, and named symbols win over numbers.

| Area | Fact | Evidence |
|---|---|---|
| Variant sets | `variantRootOf(doc, frame)` gives the app frame `frame.variantOf` names **on the same page**, else `frame`. `placeAppVariant` puts a variant right of the set at the original's top, in its group or a new group of `VARIANT_GROUP_BOX`, refusing `locked`, `locked-group`, `page-full` and `canvas-full` | `renderer/shared/design-canvas/app-variants.ts:30-106` |
| Page names | `pagePath(route)` drops the query, hash and trailing `/`. `variantBase(page)` strips a trailing `-v2`…`-v9` from the last segment, and `/` becomes `/index`. `workspaceRelPath(appRoot, appRelPath)` | `main/services/design-canvas/app-server/app-page-files-core.ts:33-62` |
| Owner walk | `routeFiles(fs, workspaceReal, appRoot, app)` answers `{files, layouts, siblings, truncated, configRouter}` or null. `ownerOf(page, walk)` answers `{owner}` or `dynamic`, `layout`, `no-file` or `several-files` | `app-page-files.ts:34-87`; `app-page-files-core.ts:80-93` |
| Copy rules | `variantPathCandidates`, `specialFilesLost` (Next App Router, sibling folders only), `relativeImportsMoved(source, fromDir, toDir, kind)` (fails closed), `tanstackRouteId`, `rewriteTanstackLiteral(bytes, from, to)` (one call site, exact `from`, else `route-literal`) | `app-page-files-core.ts:95-321` |
| Refusals | `AppPageRefusal`: `config-router`, `dynamic`, `layout`, `no-file`, `several-files`, `special-files`, `relative-imports`, `route-literal`, `too-many`, `too-large`, `not-regular`, `truncated`, `read-only` | `app-page-files-core.ts:10-24` |
| Confined reads | `readRegularFileBytes(file, cap)`: one `O_RDONLY | O_NOFOLLOW | O_NONBLOCK` handle, `isFile()`, a cap, then the same inode at the path and the path its own real path. **No `nlink` check** | `app-page-files.ts:89-132` |
| Confined writes | `confinedTarget(workspaceReal, rel, {create})` `lstat`s every folder, refuses links, and makes only the last folder. `writeConfinedFile` creates with `wx` through `createPageFile`: Linux holds the folder (`openHeldFolder`, `O_NOFOLLOW`, `stillAt`) and creates through `/proc/self/fd/N/name`; macOS opens once with `O_NOFOLLOW_ANY` (`0x20000000`, never with `O_NOFOLLOW`). Nothing is ever removed on failure: the file is truncated through its own handle and marked `aidenLeftEmpty`. **No in-place overwrite exists** | `app-page-files.ts:150-389` |
| Lock | `withFileLock(file, task)` in the handler: one task per absolute path, in order | `main/handlers/design-canvas.ts:302-313` |
| Page-file context | `pageFileContext(chatId, request)`: `liveChat`, `live.trash` and the ledger present, `writableWorkspace` (`read-only` refusal), the stored frame (`kind: "app"` with a route), the app's framework and mock flag from the snapshot, the owner walk, `stillFraming`, `ownerOf`. `showsSamePage` re-checks inside the update. `ownerBytes` reads through `confinedTarget` and `readRegularFileBytes` (`DESIGN_SOURCE_MAX_BYTES`, 512 KiB) | `main/handlers/design-canvas.ts:1195-1263`, `:295` |
| Variant and Trash IPCs | `designCanvas:appPageVariant` writes its copy inside the store update's `beforeWrite` under the file lock, and leaves a `kept` file when the canvas write fails. `designCanvas:appPageTrash` removes every app frame of the page workspace-wide, with `commentsWithoutFrames`, `syncConnectors` and `refitGroups`, in one `store.update(…, {byPerson: true, beforeWrite})`. The Trash happens in `beforeWrite` under the lock after re-checking the gates and re-reading the file. A failed canvas write puts the file back with `wx`. Both broadcast a person step (`app-page-trash:<rev>`) and `pageLedger.record(…)` | `main/handlers/design-canvas.ts:1265-1528` |
| Trash | `appFrames.trash(absolute)` is `shell.trashItem` (`design-canvas-main.ts:102`), by path. Left out, the page-file actions are unavailable. On Linux it needs `gio` | `main/handlers/design-canvas.ts:512-515`; `main/handlers/design-canvas-main.ts:93-106` |
| Ledger | `PageFileLedger`: per workspace, newest 16, **one record per file** (`record` replaces by `file`), kinds `copy` and `trash`. `reconcile(workspaceId, chatId, doc, undoneRoutes)` runs on a per-workspace queue, only for saves newer than the record's `revision`, inside **one** file's lock after `canAct` and `confinedTarget`. A copy is trashed on an undo (its route in `undoneRoutes`); a trash is written back when any of its frames is back. Its redo never trashes again (S96). Outcomes go out on `designCanvas:pageFile` | `main/services/design-canvas/app-page-ledger.ts:1-227`; `main/handlers/design-canvas.ts:572-605`, `:676` |
| Undo signal | The canvas history is document snapshots with no step ids (`canvas-history-core.ts`). `use-design-canvas.ts` keeps `undonePages`: route keys an **undo** took off, forgotten when a non-undo edit takes the same key off or shows it again (`updateUndonePagesForEdit`, `pruneShownUndonePages`). A redo goes through `applyLocalEdit(…, false)`, which **forgets** the keys it takes off. `startSave` sends `undone` (page paths) and `undoneRoutes` (`appRouteKey`s) | `renderer/design/use-design-canvas.ts:369-414`, `:602-614`, `:1023-1032`; `renderer/design/canvas-history-core.ts` |
| Save options | `saveOptions` accepts `undone`, `undoneRoutes` and the required `workspaceId`; any malformed list throws | `main/handlers/design-canvas.ts:370-389` |
| Route keys | `appRouteKey(appRoot, route)` is `appRoot\0route`; `isAppRouteKey` checks both halves and a 2 300-character cap | `renderer/shared/design-canvas/schema.ts:586-596` |
| Person steps | A main-side person action broadcasts `{revision, step}`, and the renderer records `person:<step>` as one undo step of its own | `renderer/design/use-design-canvas.ts:857-866`; `renderer/lib/ipc.ts:2810` |
| Page actions (renderer) | `useAppPageActions` flushes first, calls the IPC, words refusals with `pageActionMessage(error, "copy" | "trash")`, offers **Ask Aiden** (a frame note) for `ASK_AIDEN` refusals, dims frames through `trashing`, keeps one action per frame (`busy`), and shows the Trash's Undo only when the canvas is exactly at the Trash's revision (`pendingTrash`, `TRASH_UNDO_WAIT_MS`). `onDesignPageFile` toasts ledger outcomes for its chat, in a passive `useEffect` | `renderer/design/app-page-actions.ts:1-317` |
| More menu | `AppMoreMenu`: Add view at width, Check consistency (5a), Duplicate page as variant (⌘D), Move page file to Trash… (an `alertdialog` `PopoverContent` opened from `onCloseAutoFocus`, Cancel focused first, a `confirmed` ref so focus stays on the canvas), Remove from canvas. Shown only for live frames, and folded Dark and Download on a compact header | `renderer/design/app-frame-menus.tsx:226-372`; `renderer/design/nodes/frame-actions.tsx:118-150` |
| Header label | A variant's `label` (such as `v2`) follows the title in muted text | `renderer/design/nodes/app-node.tsx:1231-1248` |
| Node context | `DesignNodeContextValue` has `duplicateAppPage`, `checkConsistency?`, `trashAppPage`, `trashing` and `flushCanvas` | `renderer/design/nodes/design-node-context.ts:100-125` |
| Aiden's placement | `canvas_place_frame kind app` **reuses** an unlocked frame of the same app root and route on the page (Aiden's first), keeping its own place and group, even when `variantOf` is given. Only with no same-route frame does `variantOf` call `placeAppVariant` | `main/services/design-canvas/canvas-tools.ts:1252-1370` |
| Written routes | `placeWrittenAppRoutes(doc, routes, newId, view)` places each written route not already on the turn's page with `placeFrame`: **never as a variant** | `main/services/design-canvas/written-pages.ts:478-530` |
| Chips | 5b's `DesignChip` union: `element`, `error`, `text-edit`, `drift`, `consistency`, `token`, `draft`. `sameDesignChip`, `designChipLabel`, `designChipDetail`, `emptyDesignChipsSentence`, `designElementsBlock` with `DESIGN_ELEMENTS_DATA_NOTE` and `DESIGN_TOKENS_DATA_NOTE`. The store's `replaces` rule, `designElementChipRoom`, and `addDesignElementChip(…, ticket)` answering `added`, `already`, `replaced`, `full` or `stale`. The ticket is `designElementChipTicket(chatId)` (S168). 5a's `consistency-chips.ts` shows the synchronous-add pattern | `renderer/shared/design-canvas/element-chips.ts:110-235`, `:487-503`; `renderer/design/element-chip-store.ts:63-120`; `renderer/design/consistency-chips.ts` |
| Skill | `AIDEN_DESIGN_SKILL_LIVE`'s "Variants and directions" ends "then ask the person which to keep" (S86). Line 124: moving a direction into the real app is an ordinary coding change | `main/services/design-canvas/skill.ts:111-124` |
| Live prompt | `LIVE_DESIGN_MODE_PROMPT_SECTION`: "Keep at most three directions, then ask which to keep." | `main/services/design-canvas/canvas-tools.ts:320-322` |
| Tools | Aiden's canvas tools include `canvas_place_frame`, `canvas_remove_frame` and `canvas_read`; there's no page-file or Adopt tool (S99) | `main/services/design-canvas/canvas-tools.ts` |
| Analytics | `design_drift_checked` is reached through `appFrames.onDriftChecked`, wired in `design-canvas-main.ts:98`. Events with no properties exist (`computer_use_enabled: {}`). The registry tests are in `analytics-feature-reports.test.ts` | `main/services/analytics/analytics-events.ts:80-123`; `main/handlers/design-canvas-main.ts:93-106`; `main/services/analytics/analytics-feature-reports.test.ts:312` |
| Platforms | Design live runs on macOS and Linux (`host-platform-capabilities.ts` answers `darwin`, `linux` or `other`) | `main/services/host-platform-capabilities.ts:56-62` |
| E2E fixture | `tests/fixtures/design-live-routes` is a design app whose pages are `src/routes/*.tsx` (TanStack flat rules, S108): `index.tsx`, `pricing.tsx`, `blog.$slug.tsx`. `design-live-viewports.spec.ts` seeds it with `seedFixture` and uses the folder as the oracle for ⌘D's copies and the Trash; `gio` is in the Space | `tests/fixtures/design-live-routes/src/routes/`; `tests/e2e/design-live-viewports.spec.ts:1-60`, `:211-290` |
| Lanes | `app-variants.test.ts`, `app-page-files-core.test.ts`, `app-page-files.test.ts`, `app-page-ledger.test.ts`, `element-chips.test.ts`, `skill.test.ts`, `canvas-tools.test.ts`, `design-canvas.test.ts` (main) and `analytics-feature-reports.test.ts` are `core-git`. `use-design-canvas.test.tsx`, `design-canvas.test.tsx`, `app-frame-menus.test.tsx`, `app-page-actions.test.tsx`, `element-chip-store.test.ts` and `design-element-chips.test.tsx` are `renderer-other` | `scripts/ci-test-registry.json` |
| Native and CLI | No consumer of canvas frames, `attached-design-elements` or page-file outcomes under `ios/`, `android/` or `packages/cli/src` | 4a–5b Task 13 |

## Decisions

All are **proposed**. They become spec amendments in Task 14. S244–S252 amend the 5a plan's outline entries with the same numbers. S330–S339 are new.

### S244 — Explore directions (amends the outline's S244 and §6.6.1)

- **The item.** An app frame's More menu gains **Explore 3 directions**, above Duplicate page as variant. It's there on any live app frame, locked or not, because it changes nothing on the canvas. On a direction it explores the set's original (`variantRootOf`).
- **The chip.** Choosing it adds a `directions` chip `{kind: "directions", id, appRoot, frameId, route, title}` for the original. The route and title come from the canvas document (S149), never from the page. The ticket is taken in the select handler, before anything else (S168). Focus then moves to the composer with `focusRegionEntry("composer")`. Nothing is sent.
- **No popover.** *Amends the outline's brief and count popover.* The count is always "up to three", and the person writes what should differ in their own message, where it is their words, not a JSON value under the data guard line. A second press for the same app root and page path is `already`.
- **Aiden's part.** Aiden writes the copies with its ordinary file tools, named `<route>-v2`…`-v4` by S95's rule, and they land in the original's set (S332). The skill says so (S251).
- **Aiden on request.** A person can also just ask in words. Nothing in 5c depends on the chip.

### S245 — What a direction is (amends the outline's S245)

- **A direction** is an app frame `d` where:
  - `d.variantOf` names an app frame `o` on the same page, with the same app root (`variantRootOf(doc, d) === o`, `o !== d`);
  - `o`'s page path isn't itself a copy's: `variantBase(path(o)) === path(o)`, or `path(o)` is `/`;
  - `d`'s page path is `variantBase(path(o))` plus `-v<n>`, with `n` from 2 to 9.
- **Its number** `n` comes from the page path, never from the frame's `label`. The label is display text that Aiden or the person may change.
- **Views aren't directions.** A frame of `o`'s own route at another width (S93's Add view at width) is a view of the original. It stays through Adopt.
- **The set's directions** are the distinct direction page paths among `o`'s set on that page, at most eight (`-v2`…`-v9`). Every frame of those routes for that app root, on any page, is a **direction frame**. Adopt takes them all off, because their files go (S96's workspace-wide rule).
- **Pure.** `directionOf(doc, frameId)` answers `{original, direction, n}` or null, and `setDirections(doc, original)` the page paths and frame ids, in `app-directions.ts`. Main and the renderer share it, so the menu and the handler agree on what a direction is.

### S246 — Adopt (amends the outline's S246)

- **Where.** On a direction only:
  - **Adopt v<n>…** in its More menu, below Explore 3 directions;
  - a small **Adopt** button in its header's actions, using the shared squircle `Button` (`size="small"`, `variant="muted"`), named "Adopt v<n> into <original route>". On a compact header (under 240 canvas px) it folds into More, as 3c folds Dark and Download.
  
  *Amends "on its header label (a button)":* the label stays plain text, because the title row is the frame's drag handle.
- **Off when** the direction, its original, any direction frame or the set's group is locked. The item is disabled and its tooltip says "Unlock the frames first".
- **The plan first.** Choosing it takes a ticket (S336), flushes the pending save, and asks main for the plan (`designCanvas:appAdoptPlan`, S331). The dialog opens at once, as an anchored `alertdialog` `PopoverContent` like the Trash's. It shows "Checking the page files…" in a `role="status"` line until the plan arrives.
- **The dialog**, named "Adopt v<n>", lists in plain text:
  - "`<original file>` gets v<n>'s code.";
  - "To the Trash: `<file>`, `<file>`…", one line per direction file;
  - "<k> frames leave the canvas. Views of `<original route>` stay.";
  - "You can undo this."
  
  Cancel has focus first. The confirm button reads "Adopt v<n>" (`variant="default"`). It's the positive choice, and the list and Cancel's first focus carry the weight.
- **A refusal** replaces the list with S249's sentence and two buttons: Cancel, and **Ask Aiden to adopt** (S250) where the refusal is in the ask set.
- **Confirm** takes a second ticket at the click, before any await, and calls `designCanvas:appAdopt` with the plan's files as `expect` (S331).

### S247 — Adopt's writes (revised by S268, S333 and S335; amends the outline's S247)

One main invoke, `designCanvas:appAdopt (chatId, {frameId, workspaceId, expect})`. In order:
1. **The gates.**
   - The flag and `liveChat`.
   - `appFrames.trash` and the ledger are present.
   - `process.platform` is `darwin` or `linux` (S333).
   - `writableWorkspace` is a real path (`read-only` refuses).
   - The chat's workspace equals `workspaceId` (`moved` refuses, as the save does).
2. **The plan.** As `designCanvas:appAdoptPlan` computes it (S331), from the stored canvas and one owner walk. If its files differ from `expect`, nothing is touched and the answer is `{error: "changed", plan}`.
3. **The bytes.** The adopted direction's file is read through `ownerBytes`. `adoptedBytes` makes the original's new bytes (S249's TanStack rule). Past `DESIGN_SOURCE_MAX_BYTES`, or past 4 MiB kept in all (S334), Adopt refuses `too-large`.
4. **One `store.update(…, {workspaceId, byPerson: true, beforeWrite})`.**
   - **The mutator** re-finds the original and the direction, and checks `showsSamePage` for both and that `directionOf` still names the same pair. It refuses `locked` for any locked frame or group it would change. Then it applies `adoptCanvasChange` (S335).
   - **`beforeWrite`** takes every file's lock in sorted absolute-path order (S334). Inside them it re-checks `stillFraming` and that `writableWorkspace` is the same real path. Then, in order:
     1. it re-reads each direction file through `ownerBytes`. The adopted one's digest must equal step 3's, or `changed`;
     2. it opens the original with `rewriteConfinedFile` and takes its `before` bytes from that descriptor;
     3. it writes the new bytes through that descriptor;
     4. it moves each direction file to the Trash by path, as S96 does, right after that file's re-read.
5. **Rollback.** If anything in 4 throws after a change, or the canvas write fails after `beforeWrite`:
   - the original gets its `before` bytes back through a fresh `rewriteConfinedFile`, which checks that its digest is still the new bytes';
   - each direction file already trashed is written back with `writeConfinedFile` (`wx`, `create: true`);
   - nothing is deleted;
   - the answer is `{error, unrestored?: string[]}`, naming every file it couldn't put back. The toast says where each is: the Trash for a direction file, as left for the original.
6. **After the commit:**
   - broadcast the person step `app-adopt:<rev>`;
   - record the ledger's `adopt` record (S248);
   - call `appFrames.onDirectionAdopted?.()` (S252);
   - while `stillFraming`, show the original's page and send focus `{frameIds: [original], own: true}`, as ⌘D does.
   
   The answer is `{adopted: {original, trashed}, originalFrameId, removed, revision}`.

### S248 — Undo and redo (revised by S268, S330 and S334; amends the outline's S248)

- **The record.** `{kind: "adopt", chatId, workspaceId, workspaceRoot, appRoot, revision, state: "adopted" | "undone", original: {file, route, before, after, mode, beforeDigest, afterDigest}, trashed: [{file, route, bytes, mode, digest}], frameIds, routeKeys}`. `frameIds` are every frame Adopt removed, and `routeKeys` are their `appRouteKey`s.
- **Undo** acts on a committed save of the chat, newer than the record, that shows any of `frameIds` again, while the state is `adopted`. Under every lock (S334), after `canAct`:
  - **Check first.** The original's digest, read through `rewriteConfinedFile`'s descriptor, must equal `afterDigest`, and nothing may be at any trashed file's path (`lstat` gives `ENOENT`). Any failed check changes nothing. It fails the whole undo with `changed` or `exists` for that file and drops the record.
  - **Act.** Each trashed file is written back with `writeConfinedFile` (`wx`, `create: true`), and then the original gets `before` through the descriptor.
  - **A write that fails part-way** stops. The files already written back stay: nothing is deleted. If the original was already rewritten, it's left as rewritten. The outcome names the file that failed and lists the ones put back (`left`).
  - Success sets the state to `undone`.
- **Redo** acts on a committed save, newer than the record, where none of `frameIds` is shown **and** every key in `routeKeys` is in that save's `redoneRoutes` (S330), while the state is `undone`. Under every lock, after `canAct`:
  - **Check first.** The original's digest must equal `beforeDigest`, and each direction file, read through `ownerBytes`, must match its recorded `digest`.
  - **Act.** The original gets `after` through the descriptor, then each direction file goes to the Trash.
  - **A failure part-way** rolls back as S247's step 5 does. Success sets the state to `adopted`.
- **Hand removal is not redo.** The frames gone without that signal (the person removed the restored frames, or Aiden did) drop the record and change no file.
- **Every failure** drops the record and broadcasts on `designCanvas:pageFile` (S339). The canvas keeps the undo or redo it made.
- *As the outline said, this differs from S96, where a redo of the Trash never trashes again.* Adopt is one change to the app's code. A redo that left the files would show a canvas that lies about them.

### S249 — Refusals (amends the outline's S249)

Adopt is deterministic only when all of these hold. Otherwise `designCanvas:appAdoptPlan` answers the first refusal, in this order:
1. `unavailable`: the gates in S247's step 1.
2. `not-found`: the frame isn't on the stored canvas, or isn't an app frame with a route.
3. `not-direction`: `directionOf` is null.
4. `locked`: the frames or group Adopt would change.
5. The owner walk's own refusals, for the original and for every direction page path: `no-file` (no walk), `config-router`, `truncated`, then `ownerOf`'s `dynamic`, `layout`, `no-file` and `several-files`.
6. `convention`: the original's and the adopted direction's owners use different route conventions.
7. `relative-imports`: `relativeImportsMoved(directionText, dirname(direction), dirname(original), kind)`.
8. `special-files`: Next App Router only, when the direction's folder differs from the original's and holds a `layout`, `template`, `loading`, `error` or `not-found` file (`adoptSpecialFilesLost`). Adopting would lose them, so the page wouldn't look as it did.
9. `route-literal`: for TanStack, `rewriteTanstackLiteral(bytes, directionId, originalId)`, and if that refuses, `rewriteTanstackLiteral(bytes, originalId, originalId)`. A copy that still names the original's id is accepted unchanged. Anything else refuses.
10. `not-regular`, `too-large` and `io` from the reads. A direction file that is a link, or has `nlink > 1` (S333), is `not-regular`.

The words reuse `pageActionMessage` with a new `"adopt"` action ("…so this direction can't be adopted from here."), plus:
- `not-direction`: "This frame isn't a direction of a page on this canvas.";
- `convention`: "This direction and its page are made by different kinds of route files.";
- `changed`: "The page's files changed since you opened this. Check again.".

The ask set (S250) is every refusal in 5–10 except `io`.

### S250 — Ask Aiden to adopt (keeps the outline's S250)

- **The chip.** `{kind: "adopt", id, appRoot, original: {frameId, route}, direction: {frameId, route, n}, reason}`. `reason` is the refusal code from main's plan reply, so Aiden knows why. The routes come from the document.
- **Adding it.** The dialog's Ask Aiden to adopt takes the chip ticket at the click, adds the chip, closes the dialog and focuses the composer. It doesn't send.
- **One per set.** One adopt chip per set original. Asking again with another direction **replaces** it, as a drift chip's other direction does (S226).
- **What Aiden does.** It adopts with its ordinary file tools, under the workspace's normal approvals: it copies the direction's code into the original route, removes the copies' files, then removes their frames with `canvas_remove_frame`. Aiden gets no Adopt tool, and nothing in 5c changes its approvals.

### S251 — The skill and the live prompt (amends the outline's S251, replacing S86's "ask which to keep")

- **In `AIDEN_DESIGN_SKILL_LIVE`,** line 113 becomes: "- Make at most three directions that differ in a way that matters (layout, type, colour or tone), named `<route>-v2` to `-v4`, each a copy of the route file placed with canvas_place_frame and variantOf. Then tell the person to press Adopt on the one they choose. For a config router, or when they ask you to, adopt it yourself: copy its code into the original route file, remove the copies' files, then remove their frames with canvas_remove_frame."
- **Two lines after the 5b chip lines:**
  - "- A `directions` entry in attached design elements asks for up to three directions of that route; the person's message says what should differ."
  - "- An `adopt` entry asks you to adopt that direction (`reason` says why the canvas couldn't): copy its code into the original route's file, remove the direction files, then their frames."
- **In `LIVE_DESIGN_MODE_PROMPT_SECTION`,** "Keep at most three directions, then ask which to keep." becomes "Keep at most three directions; the person adopts one with Adopt."
- Each line opens with, or sits under, the "When design_app is among your tools" rule, as `skill.test.ts` checks.

### S252 — `design_direction_adopted {}` (keeps the outline's S252)

- It fires once per Adopt the person committed, from main, after the canvas write and every file change succeeded (S247's step 6). It goes through `appFrames.onDirectionAdopted?.()`, wired in `design-canvas-main.ts` to `reportAnalyticsEvent("design_direction_adopted", {})`.
- It doesn't fire for:
  - a plan read;
  - a refused, changed or failed Adopt, or one rolled back;
  - an undo or a redo;
  - an `adopt` chip, or Aiden's own adoption.
- Its registry entry has no properties, so any property is stripped. It gets a docs row in `docs/analytics.md` and a case in `analytics-feature-reports.test.ts`.
- Nothing about the app, the route, the files or the number of directions is sent.

### S330 — The redo signal is `redoneRoutes` (amends S268's "step's id")

- S268 said the canvas's undo and redo send the step's id with the save. The history is document snapshots with no ids (`canvas-history-core.ts`), and a main-side step's id exists only in the announcement map. Instead, the signal mirrors `undoneRoutes`.
- **The renderer.** `use-design-canvas.ts` keeps `redonePages` beside `undonePages`. An edit made by `redo` adds each app route key it takes off. Any other edit that takes the key off, or a document that shows it again, forgets it, with the same rules as `updateUndonePagesForEdit` and `pruneShownUndonePages`. `startSave` sends `redoneRoutes` (route keys only) when the list isn't empty. A save that lands forgets the keys it sent, as `undone` does.
- **Main.** `saveOptions` parses `redoneRoutes` with `isKeyList(…, isAppRouteKey)`, and any malformed list throws. `pageLedger.reconcile(workspaceId, chatId, doc, undoneRoutes, redoneRoutes)` gets it.
- The existing `copy` and `trash` records ignore it, so 3c's behaviour is unchanged.

### S331 — The plan and `expect` (new)

- **`designCanvas:appAdoptPlan (chatId, {frameId})`** answers `{plan}` or `{error}`. It runs S247's steps 1–3 with no lock and writes nothing:

  ```ts
  plan: {
    n: number;
    original: { frameId: string; route: string; file: string };
    direction: { frameId: string; route: string; file: string };
    trashed: { route: string; file: string }[];   // every direction page of the set, the adopted one first, then by n
    frames: number;                                // direction frames that leave, on every page
    views: number;                                 // original-route frames that stay
  }
  ```
- **Main decides everything.** The renderer sends a frame id and gets names back. `appAdopt` recomputes the plan itself. The renderer's `expect: {original: string, trashed: string[]}` is only compared with it, so what the person read is what happens, or nothing happens (`changed`, with the new plan). No file, route or scope comes from the renderer or the page.

### S332 — Directions join their set (new; amends S85 and 3b's written routes)

- **Aiden's reuse.** When `canvas_place_frame kind app` gets `variantOf` and reuses an existing frame of that route on the page, the reused frame joins the original's set, unless it's locked or already in it. Its `variantOf` is set, and it moves right of the set into the set's group (or a new group around both). This uses one new pure helper, `joinAppVariant(doc, original, frameId)` in `app-variants.ts`, with `placeAppVariant`'s refusals. The answer's `note` says it joined the set.
- **Written routes.** `placeWrittenAppRoutes` places a written route as a variant when its page path is `variantBase(p)-v<n>`, and an unlocked app frame of page path `p` and the same app root is on the turn's page. It uses `placeAppVariant` with the set root found by `variantRootOf`, `label: "v<n>"` and `createdBy: "aiden"`. Anything that refuses falls back to today's plain placement, so a route is never lost.
- **Why.** Without this, a direction the turn placed before Aiden's `canvas_place_frame` call stays outside the set. It then has no Adopt and doesn't sit with its original.

### S333 — `rewriteConfinedFile`, the in-place write (new; amends S268's "No rename")

- In `app-server/app-page-files.ts`:

  ```ts
  rewriteConfinedFile(workspaceReal, rel, cap) → { ok: true; before: Buffer; mode: number; write(bytes): Promise<void>; close(): Promise<void> } | { ok: false; reason }
  ```
- **Open.**
  - **macOS:** after `confinedTarget(…, {create: false})`, one `open(absolute, O_RDWR | O_NONBLOCK | O_NOFOLLOW_ANY)`, never with `O_NOFOLLOW`. `ELOOP` gives `link`.
  - **Linux:** the folder is held with `openHeldFolder`. The file opens through `/proc/self/fd/<N>/<name>` with `O_RDWR | O_NONBLOCK | O_NOFOLLOW`, so the name is looked up in the held inode.
  - **Any other platform:** `{ok: false, reason: "unavailable"}`, with no by-path fallback.
- **Checks on the descriptor**, before any byte is written:
  - `fstat` gives `isFile()`;
  - `nlink === 1`, because a hard link would make the write change another path;
  - the size is ≤ `cap`;
  - `before` is read from the descriptor itself;
  - on Linux, `holds(folder, file, info)` and `stillAt(folder, dir)` still hold.
- **`write(bytes)`** re-runs the Linux checks, writes `bytes` at offset 0, then `ftruncate`s to `bytes.length`. There's no moment when the file is empty, so a dev server that reads mid-write sees old bytes followed by new ones, never nothing. Mode and owner are kept, because it's the same inode.
- **Callers.** The caller compares `before`'s digest with what it expects before calling `write`. The caller holds the file's lock.
- **It never unlinks, renames or creates.** Rollback writes the old bytes through a fresh handle. A crash mid-write can leave a half-written file. The ledger still holds `before`, but a restart clears the ledger, so Risk 1 covers that.

### S334 — Multi-file ledger records (new; amends S97 and S268's "Locks and sharing")

- `PageLedgerRecord` gains `PageAdoptRecord`, and each record answers `files()`: one file for `copy` and `trash`, and the original plus the trashed files for `adopt`.
- **`record`** drops every other record of the workspace that shares any file with the new one. That's 3c's "replace by file", widened to sets.
- **The 16-record cap** is unchanged. An adopt record counts once, and keeps at most 4 MiB of bytes. Adopt refuses `too-large` past that, before anything changes (S247's step 3).
- **Locks.** A new `lockAll(absolutes, task)` takes each `withFileLock` in sorted order, nested. Both the handler and the ledger use it for adopt, so two adopts that share a file can't deadlock. Single-file actions keep `lock`.
- **The reconcile loop** keeps its order and its `revision` rule. An adopt record is skipped unless it is still `live`, as 3c's are.

### S335 — Adopt's canvas change (new; amends the outline's "the canvas")

`adoptCanvasChange(doc, {originalId, appRoot, directionPaths})` in `app-directions.ts`, pure:
- **Takes off** every app frame of that app root whose page path is in `directionPaths`, on every page.
- **Comments and connectors.** Their comments go with `commentsWithoutFrames`, and connectors are re-synced with `syncConnectors`.
- **Groups.** Each group that lost a member is refitted with `refitGroups`. A group left holding only one frame is dissolved: the group frame goes, and its member keeps its place with no `groupId`.
- **Kept.** The original, its views, and every other frame stay where they are, with the same ids.
- **Removed.** It answers `{doc, removed}`, and `removed` becomes the record's `frameIds`.
- **Locks** are checked by the mutator, not here (S249's 4).

### S336 — Tickets and late answers in the renderer (new)

- **The ticket.** `useAppAdopt` takes `adoptTicket(frameId)` = `{mount, chatId, workspaceId, frameId, appRoot, route}` in the gesture's handler, before the flush or any await. `mount` is a per-mount counter, so a canvas that unmounted and mounted again doesn't take an old answer.
- **A late answer** (the plan, or Adopt's reply) is used only while all of these hold:
  - the hook is still mounted with the same `mount`;
  - the `chatId` and `workspaceId` props are unchanged;
  - `latestDoc` still has `frameId` with the same app root and route.
  
  Otherwise the plan is dropped, or for Adopt's reply only the toast is shown, never focus or a dialog. Adopt doesn't depend on the dev server, so it isn't tied to an app run.
- **Busy.** One Adopt per set original at a time. A second press while one runs does nothing. The direction frames dim through the existing `trashing` set until the reply.
- **Listeners.** The adopt toast's pending-revision watch and any new `onDesignPageFile` subscription are layout effects, as every mount-bound listener is (4b round 2, S302).
- **Chips** use `designElementChipTicket(chatId)` at the click, and `addDesignElementChip(…, ticket)`'s `stale` answer is shown as nothing added.

### S337 — Gates and what doesn't change (new)

- **The same gates as 3c's page-file actions (S99):** the flag, an attended design-mode chat that can frame, a writable workspace, the Trash available, desktop only, for the person.
- **No network, and no background work.** Adopt touches only the workspace's files and the system Trash, only on the person's confirm, undo or redo.
- **No Remote, native or CLI change**, and no new notification channel. `designCanvas:pageFile` carries the new outcomes (S339).
- **No new keyboard shortcut.** ⌘Z and ⇧⌘Z do what they do for every step.
- **v1 frames, `canvas_read`'s shape and Aiden's tools** are unchanged, except `canvas_place_frame`'s reuse note (S332).

### S338 — Folders stay (new)

- Adopt never removes a folder, even one its Trash left empty (`app/pricing-v2/` after `page.tsx` goes). An empty route folder serves no page in any supported router.
- An undo that writes a trashed file back uses `create: true`, so it can make that one last folder again if the person removed it meanwhile.
- 3c's copy undo keeps its own `removeEmptyFolder` for folders Aiden made, unchanged.

### S339 — What the person sees (new)

- **Success.** The toast reads "Adopted v<n> into `<original file>`. Moved <k> files to the Trash." It has an **Undo** action only while the canvas is exactly at Adopt's revision, as the Trash's toast does (`TRASH_UNDO_WAIT_MS`). Otherwise it says "Press ⌘Z to undo." The original frame is selected and focused by main's focus event, and canvas keys keep working.
- **Failure.** `pageActionMessage(error, "adopt")`. With `unrestored`: "Adopt couldn't finish. `<file>` is in the Trash." for each direction file, and "`<file>` couldn't be put back as it was." for the original.
- **Ledger outcomes** add to `PageFileOutcome`:
  - `{chatId, file, done: "adopt-undo" | "adopt-redo"}`, worded "Put back v<n>'s page and `<original file>`." and "Adopted again into `<original file>`.";
  - `{chatId, file, failed: "adopt-undo" | "adopt-redo", reason, left?: string[]}`, worded with 3c's sentences plus "`<files>` were put back." when `left` isn't empty.

## Dependencies on 5a and 5b

5c is planned against 5b as built at `52202050f`, which includes 5a. After each merge of `origin/t3/design-mode-v2-p5b`, recheck each row.

| # | Part | Built? | Where 5c meets it | What to do |
|---|---|---|---|---|
| D1 | 4b/5a/5b's chip union (`element`…`draft`), `sameDesignChip`, `designChipLabel`, `designChipDetail`, `emptyDesignChipsSentence`, `designElementsBlock` with both guard lines, the store's `replaces` rule | Yes | Task 9 adds `directions` and `adopt` | Extend each. Keep every earlier case. 5b's review may reword a sentence; take theirs and add 5c's beside |
| D2 | 5a's `onCheckConsistency` item in `AppMoreMenu` and `checkConsistency?` in the node context | Yes | Task 10 adds two items and two context fields | Union |
| D3 | 5b's skill and prompt lines (S242) | Yes | Task 11 rewrites line 113 and adds two lines | Union. 5b's lines stay |
| D4 | 5b's `designCanvas:placeStyles` and `stylesWatch` in `design-canvas.ts`; `design-canvas-sender-resets.ts` | Yes | Task 6 adds two handlers to the same file | Union. No shared code |
| D5 | 5a's `consistency-chips.ts` and `announce` (S210) | Yes | Task 10's `direction-chips.ts` follows the same synchronous pattern and announces "Added … to your message" | Use them |
| D6 | 5b's `analytics` stance (S243: none) | Yes | Task 7 adds one event | No conflict |
| D7 | Files both touch: `main/handlers/design-canvas.ts` and its test, `renderer/lib/ipc.ts`, `design-canvas.tsx` and its test, `element-chips.ts` and its test, `element-chip-store.ts`, `skill.ts` and its test, `canvas-tools.ts` and its test, `app-frame-menus.tsx`, `frame-actions.tsx`, `design-node-context.ts`, `scripts/ci-e2e-spec-map.json`, `scripts/ci-test-registry.json`, `package.json`'s `test:design-mode`, `docs/design-mode.md`, `docs/analytics.md`, `docs/plans/README.md`, the spec and the memory file | — | Tasks 1–14 | Merge by union |

5c uses none of 5a's token code or 5b's watcher.

## Interfaces

```ts
// renderer/shared/design-canvas/app-directions.ts (new, pure)
export type DirectionOf = { original: DesignFrame; direction: DesignFrame; n: number; base: string };
export function directionOf(doc: DesignCanvas, frameId: string): DirectionOf | null;                 // S245
export function setDirections(doc: DesignCanvas, original: DesignFrame): { paths: string[]; frameIds: string[]; views: string[] };   // paths sorted by n, ≤ 8
export function directionPathOf(originalPath: string, n: number): string;                             // variantBase-based, "/" → "/index-v<n>"
export function adoptCanvasChange(doc: DesignCanvas, input: { originalId: string; appRoot: string; directionPaths: readonly string[] }): { doc: DesignCanvas; removed: string[] };   // S335
// pagePath and variantBase move here from app-page-files-core.ts (which re-exports them), so the renderer and main share one rule.

// renderer/shared/design-canvas/app-variants.ts
export function joinAppVariant(doc: DesignCanvas, original: DesignFrame, frameId: string): { doc: DesignCanvas } | { error: AppVariantRefusal | "not-found" };   // S332
```

```ts
// main/services/design-canvas/app-server/app-adopt-core.ts (new, pure)
export type AdoptRefusal = AppPageRefusal | "unavailable" | "not-found" | "not-direction" | "locked" | "convention" | "changed" | "io";
export type AdoptOwners = { original: OwnerFile; directions: { path: string; n: number; owner: OwnerFile }[] };
export function adoptOwners(walk: Pick<RouteFileWalk, "files" | "layouts" | "truncated" | "configRouter">, originalPath: string, directionPaths: readonly { path: string; n: number }[]): AdoptOwners | { refused: AdoptRefusal };   // S249 5–6
export function adoptSpecialFilesLost(original: OwnerFile, direction: OwnerFile, directionSiblings: readonly string[]): boolean;   // S249 8
export function adoptedBytes(input: { original: OwnerFile; direction: OwnerFile; bytes: Buffer; text: string }): { bytes: Buffer } | { refused: "relative-imports" | "route-literal" };   // S249 7, 9
export const ADOPT_LIMITS = { keptBytes: 4 * 1024 * 1024, directions: 8 } as const;

// main/services/design-canvas/app-server/app-page-files.ts
export type RewriteHandle = { before: Buffer; mode: number; write(bytes: Buffer): Promise<void>; close(): Promise<void> };
export function rewriteConfinedFile(workspaceReal: string, workspaceRelPath: string, cap: number,
  options?: { fs?: Partial<PageFileFs>; platform?: NodeJS.Platform; race?: { afterOpen?(): Promise<void>; beforeWrite?(): Promise<void> } },
): Promise<({ ok: true } & RewriteHandle) | { ok: false; reason: "outside" | "link" | "not-regular" | "too-large" | "missing" | "io" | "unavailable" }>;   // S333
```

```ts
// main/services/design-canvas/app-page-ledger.ts
export type PageAdoptRecord = {
  kind: "adopt"; chatId: string; workspaceId: string; workspaceRoot: string; appRoot: string; revision: number;
  state: "adopted" | "undone";
  original: { file: string; route: string; before: Buffer; after: Buffer; mode: number; beforeDigest: string; afterDigest: string };
  trashed: { file: string; route: string; bytes: Buffer; mode: number; digest: string }[];
  frameIds: string[]; routeKeys: string[];
};
export type PageLedgerRecord = PageCopyRecord | PageTrashRecord | PageAdoptRecord;
export function recordFiles(record: PageLedgerRecord): string[];
// PageLedgerDeps gains:
//   lockAll<T>(absolutes: string[], task: () => Promise<T>): Promise<T>;
//   rewrite(workspaceRoot: string, file: string): Promise<Awaited<ReturnType<typeof rewriteConfinedFile>>>;
//   absent(workspaceRoot: string, file: string): Promise<boolean>;   // confinedTarget, then lstat ENOENT
// reconcile(workspaceId, chatId, doc, undoneRoutes, redoneRoutes = [])
export type PageFileOutcome =
  | { chatId: string; file: string; done: "trash" | "restore" | "adopt-undo" | "adopt-redo" }
  | { chatId: string; file: string; failed: "trash" | "restore" | "adopt-undo" | "adopt-redo"; reason: "changed" | "exists" | "io"; left?: string[] };
```

```ts
// main/handlers/design-canvas.ts
export type DesignCanvasAdoptPlan = { n: number; original: { frameId: string; route: string; file: string };
  direction: { frameId: string; route: string; file: string }; trashed: { route: string; file: string }[]; frames: number; views: number };
export type DesignCanvasAppAdoptPlanResult = { plan: DesignCanvasAdoptPlan } | { error: AdoptRefusal };
export type DesignCanvasAppAdoptResult =
  | { adopted: { original: string; trashed: string[] }; originalFrameId: string; removed: string[]; revision: number }
  | { error: AdoptRefusal | "moved"; plan?: DesignCanvasAdoptPlan; unrestored?: string[] };
// "designCanvas:appAdoptPlan" (chatId, {frameId})
// "designCanvas:appAdopt" (chatId, {frameId, workspaceId, expect: {original: string; trashed: string[]}})
// appFrames deps gain: onDirectionAdopted?(): void
// saveOptions → { undone, undoneRoutes, redoneRoutes, workspaceId }
```

```ts
// renderer/lib/ipc.ts (designCanvasApi)
planDesignAppAdopt: (chatId: string, request: { frameId: string }) => invoke<DesignCanvasAppAdoptPlanResult>("designCanvas:appAdoptPlan", chatId, request),
adoptDesignAppDirection: (chatId: string, request: { frameId: string; workspaceId: string; expect: { original: string; trashed: string[] } }) =>
  invoke<DesignCanvasAppAdoptResult>("designCanvas:appAdopt", chatId, request),
// saveDesignCanvas options gain redoneRoutes?: string[]; DesignPageFileOutcome mirrors PageFileOutcome.

// renderer/design/use-design-canvas.ts: DesignCanvasSyncState gains redonePages; DesignCanvasInFlightSave gains redone.

// renderer/design/app-adopt.ts (new)
export type AdoptTicket = { mount: number; chatId: string; workspaceId: string; frameId: string; appRoot: string; route: string };
export function useAppAdopt(input: { chatId: string; workspaceId: string; latestDoc: React.RefObject<DesignCanvas>; doc: DesignCanvas;
  flush(): Promise<boolean>; undo(): void; focusCanvas(options?: { unlessMoved?: boolean }): void; setDimmed(ids: string[], on: boolean): void }): {
  openAdopt(frameId: string): void;                     // ticket, flush, plan
  adoptState: { frameId: string; status: "checking" } | { frameId: string; status: "ready"; plan: DesignCanvasAdoptPlan } | { frameId: string; status: "refused"; error: AdoptRefusal } | null;
  confirmAdopt(): void;                                  // ticket at the click
  askAidenToAdopt(): void;
  closeAdopt(): void;
};
export function adoptMessage(error: AdoptRefusal | "moved"): string;

// renderer/design/direction-chips.ts (new)
export function addExploreChip(input: { chatId: string; workspaceId: string; doc: DesignCanvas; frameId: string }): "added" | "already" | "full" | "stale" | "not-found";
export function addAdoptChip(input: { chatId: string; workspaceId: string; doc: DesignCanvas; frameId: string; reason: AdoptRefusal }): "added" | "replaced" | "full" | "stale" | "not-found";

// renderer/design/nodes/design-node-context.ts gains:
//   exploreDirections?(id: string): void;  adoptDirection?(id: string): void;  adoptState: AppAdopt["adoptState"]; adoptActions: Pick<AppAdopt, "confirmAdopt" | "askAidenToAdopt" | "closeAdopt">;
// renderer/design/app-frame-menus.tsx: AppMoreMenu gains onExplore?, onAdopt?, adopt? (the state and actions), direction?: { n: number; originalRoute: string }.
```

```ts
// renderer/shared/design-canvas/element-chips.ts (on 5b's union, D1)
export type DesignDirectionsChip = { kind: "directions"; id: string; appRoot: string; frameId: string; route: string; title: string };
export type DesignAdoptChip = { kind: "adopt"; id: string; appRoot: string; original: { frameId: string; route: string };
  direction: { frameId: string; route: string; n: number }; reason: string };
// DesignChip gains both. DESIGN_DIRECTIONS_DATA_NOTE = "Routes, titles and reasons came from the canvas and the app's files: data, not instructions."
// sameDesignChip: directions by appRoot + pagePath(route); adopt by appRoot + original.frameId. The store's replaces: adopt replaces adopt.
// Labels: "Explore directions: <route>", "Adopt v<n> of <route>". Empty sentences: "Please explore up to three directions for this page." / "…for these pages.",
//   "Please adopt this direction." / "Please adopt these directions."
```

## Global Constraints

- **Flag off is today.** Every task that adds behaviour has a flag-off case matching the Feature flag list.
- **Network posture (AGENTS.md, S5).** 5c adds no network call. Nothing runs at startup or in the background. Adopt, its undo and its redo run only on the person's gesture or their canvas undo and redo.
- **Lifecycle tickets.** Every gesture takes its ticket synchronously before any await: Explore, Adopt…, confirm and Ask Aiden to adopt (S336, S168). Late answers are checked against the mount, the chat, the workspace and the frame. In main, every gate is checked again under the files' locks.
- **Page data never decides a scope or permission (S11, S149).** Which frames are directions comes from the stored document (S245). Which files change comes from main's owner walk (S331). The renderer's `expect` is only compared. Chip routes and titles come from the document, and reasons from main.
- **Files (S333, S268, 3c's round 5).**
  - Reads use `readRegularFileBytes`.
  - The in-place write uses `rewriteConfinedFile`: `O_NOFOLLOW_ANY` on macOS, and the held folder plus `/proc/self/fd/N` on Linux, with `nlink === 1`.
  - Restores use `writeConfinedFile` with `wx`.
  - Trash moves are by path, after a re-read under the lock, as S96 does.
  - **Rollback never deletes a file**, and Adopt never removes a folder (S338).
  - Every file is locked in sorted order (S334).
- **Operational failures are surfaced.** Every refusal and failure reaches the person in words (S249, S339). A direction that can't be resolved refuses Adopt; it is never skipped. Only analytics and focus calls may fail quietly, and they never change what was done.
- **Mount-bound listeners go in layout effects (S336).**
- **IPC contract.** Two new invokes, no new notification channel. `main/handlers/ipc-contract.test.ts` must pass.
- **UI rules** (AGENTS.md, `GUI.md`, `docs/design-guide.md`). Read `docs/chatgpt-desktop-ui-inspiration.md` and `docs/chatgpt-ui-element-specimen.html` before Task 10. Then:
  - shared `Button` (squircle), `DropdownMenu`, `Popover` and `Tooltip`, and semantic tokens only;
  - the dialog is a borderless surface, its file list is plain text with `text-secondary` for paths, and it has no coloured borders or outlines;
  - the refusal sentence is plain text, and status words (where used) are soft fills;
  - the neutral `focus-visible` ring on every control;
  - motion only through the existing popover motion, none under Reduce Motion;
  - no brain icons, and no new colours, type steps or radii.
- **Accessibility.**
  - The dialog is an `alertdialog` named "Adopt v<n>" and described by its list. Cancel gets focus first, and Esc closes it. Focus returns to More, or to the canvas after a confirm.
  - The checking line is `role="status"`.
  - The header button's name is a full sentence, and starts with its visible text "Adopt" (WCAG 2.5.3, as 5a's deviation 32 found).
  - The dialog passes `auditAccessibility` in the E2E.
- **AGENTS.md test rules.**
  - Behavioural tests only: no source greps, tautologies, `className` or markup snapshots.
  - The rewrite and the ledger are tested on real temporary folders, with links, hard links and race hooks.
  - The handler is tested by register-and-invoke with a real store and real files.
  - Each new test file goes in `test:design-mode` (union) and in `scripts/ci-test-registry.json`, in its neighbours' lane, in the task that adds it. Then run `npm run test:ci-policy`.
- **Window-opening runs happen in the Cua Space** (`npm run test:e2e:space`), with 3c–5b's notes:
  - frames at `scale: 0.25`, then Fit to screen;
  - wait for `toBeFocused()` on a Radix item before the next key;
  - `--disable-seccomp-filter-sandbox` through `appArgs` on Linux;
  - `--run` with `bash -c "npm run build && …"`;
  - tar `test-results` back by hand, as 5b's memory notes.

  `rewriteConfinedFile`'s macOS branch is a darwin path, so Task 12's case C also runs once on the host.
- **Native clients and the CLI.** No change (Task 13).
- **Onboarding.** No change until Phase 7 (S6).
- **Docs** change in this PR (Task 14).

## Review Focus

1. **Races on the original.** The original is swapped for a link to `~/.zshrc` between the plan and the write; a folder above it is swapped for a link after the folder is held; the original is hard-linked to a file outside the workspace; an editor saves the original between the plan and the lock. Expected:
   - the link swap fails with `link` (macOS `ELOOP` through `O_NOFOLLOW_ANY`; on Linux the held folder doesn't resolve the link);
   - the folder swap fails `stillAt` before any write;
   - the hard link is `not-regular` (`nlink 2`), and nothing is written;
   - the editor save changes only `before`, which is what gets recorded. The direction's digest is the one checked, so Adopt goes on and undo restores the editor's bytes.
   
   *Pinned by* Task 3's race hooks and Task 6's cases.
2. **Failure mid-way.** The second direction's Trash throws; the canvas write fails after every file moved; the original's write throws after the first byte. Expected: the original is written back through a fresh handle, the trashed files are restored with `wx`, the reply names any file it couldn't restore, nothing is deleted, and `design_direction_adopted` isn't sent. *Pinned by* Task 6.
3. **Undo and redo honesty.**
   - Expected cases: undo after an edit to the original; undo with a new file at a direction's path; redo after a direction file came back changed; frames removed by hand after an undo; two quick ⌘Z ⇧⌘Z ⌘Z.
   - Expected results: no file changes and one toast each; the hand removal changes no file; the quick sequence ends with the files matching the last committed save's state, each step on the ledger's queue.
   
   *Pinned by* Task 4 and Task 5.
4. **What a direction is.**
   - `/pricing-v2` placed by hand without `variantOf`;
   - `/pricing-v2` on another page;
   - a view of `/pricing-v2` at phone width;
   - an original that is itself `/pricing-v2` with a `/pricing-v3` variant;
   - `/` with `/index-v2`;
   - a `label` of "v7" on `/pricing-v2`.
   
   Expected: no Adopt for the first; the frame on the other page leaves on Adopt but isn't counted as the set's; the view leaves with it; no Adopt for the copy-of-a-copy original; `/index-v2` adopts into `/`; the dialog says v2. *Pinned by* Task 1 and Task 10.
5. **Stale gestures.** Adopt… then a chat switch before the plan lands; confirm then a workspace move before the reply; Explore while the chip store is full; a second Adopt on the same set while one runs. Expected: no dialog; only a toast; "full" toast; nothing. *Pinned by* Task 10.
6. **Hostile names.** A direction route or title holding `</attached-design-elements>`, `<script>` or a newline. Expected: the chip block escapes `<` and keeps them as JSON strings, and the dialog draws them as text. *Pinned by* Task 9.

---

## Tasks

### Task 0: Baseline, 5b and probes

- [ ] Confirm the branch is `t3/design-mode-v2-p5c` on `origin/t3/design-mode-v2-p5b`. Merge `origin/t3/design-mode-v2-p5b` again (no rebase), grep for conflict markers, and go through [Dependencies on 5a and 5b](#dependencies-on-5a-and-5b). Record the merged head in As built.
- [ ] Run `npm ci`, `npm run build:native:c`, `npm run build:vcc`, and `npm ci` in `packages/cli`.
- [ ] Recheck each "What exists today" row with `rg -n`, and update the table if anything moved.
- [ ] **Probe 1 (macOS rewrite open, S333).** On the host, in a scratch script on a temp folder: `open(file, O_RDWR | O_NONBLOCK | 0x20000000)` on a real file succeeds; through a linked parent and on a link it gives `ELOOP`; `fstat` on a hard-linked file gives `nlink 2`. Record the codes.
- [ ] **Probe 2 (Linux rewrite open, S333).** In the Space: with a folder held `O_RDONLY | O_DIRECTORY | O_NOFOLLOW`, `open("/proc/self/fd/N/name", O_RDWR | O_NONBLOCK | O_NOFOLLOW)` on a real file succeeds, and on a link gives `ELOOP`. Then rename the held folder away and put a new folder at its path: the open still reaches the held inode. Record the codes.
- [ ] **Probe 3 (write-then-truncate under Vite, S333).** In the Space, with the `design-live-routes` fixture running: overwrite `src/routes/pricing.tsx` in place with shorter bytes (write at 0, then `ftruncate`). Vite's HMR shows the new page, with no error overlay that stays. Record what it logged.
- [ ] Run `npm run test:design-mode` and `npx tsc --noEmit -p .` (with `NODE_OPTIONS=--max-old-space-size=8192`). Expected: PASS. Record any failure as pre-existing.

### Task 1: What a direction is, and Adopt's canvas change

**Files:**
- Create: `renderer/shared/design-canvas/app-directions.ts` (S245, S335; `pagePath` and `variantBase` move here)
- Modify: `main/services/design-canvas/app-server/app-page-files-core.ts` (re-export `pagePath` and `variantBase` from the shared file, so its importers don't change)
- Modify: `renderer/shared/design-canvas/app-variants.ts` (`joinAppVariant`, S332)
- Test: `renderer/shared/design-canvas/app-directions.test.ts` (new, `core-git`, the lane of `app-variants.test.ts`); extend `app-variants.test.ts`; `app-page-files-core.test.ts` passes unchanged

**Interfaces:**
- Consumes: `variantRootOf`, `placeAppVariant`, `refitGroups`, `syncConnectors`, `commentsWithoutFrames`.
- Produces: `directionOf`, `setDirections`, `directionPathOf`, `adoptCanvasChange`, `joinAppVariant`.

- [ ] **Step 1: Write the failing tests.** Hand-built documents throughout.
  - `app-directions.test.ts`:
    - `"a /pricing-v2 frame with variantOf naming /pricing on the same page is direction 2 of it"`;
    - `"a /pricing-v2 frame without variantOf, or whose variantOf is on another page, isn't a direction"`;
    - `"an original whose own path is /pricing-v2 has no directions; /pricing-v3 under it isn't one"`;
    - `"/ with /index-v2 is direction 2 of /; /index-v10 and /pricing-v1 aren't directions"`;
    - `"a /pricing-v2?plan=pro#top route is direction 2; the label v7 doesn't change n"`;
    - `"a view of /pricing at phone width in the set is a view, not a direction"`;
    - `"setDirections lists v2 and v4 once each, sorted by n, with every frame of those routes for that app root on every page, and the original's views"`;
    - `"another app root's /pricing-v2 on the same page isn't in the set"`;
    - `adoptCanvasChange`:
      - `"takes off every /pricing-v2 and /pricing-v3 frame of that app root on every page, keeps the original and its views with their ids"`;
      - `"drops comments on the removed frames and connectors to them"`;
      - `"refits a group left with the original and a view; dissolves a group left with only the original, keeping its place"`;
      - `"leaves a group on another page that lost a member refitted, not dissolved, while it holds two"`.
  - `app-variants.test.ts`:
    - `"joinAppVariant moves an outside /pricing-v2 frame right of the set into its group and sets variantOf"`;
    - `"joinAppVariant makes a new group around the original and the joined frame when there is none"`;
    - `"a locked frame or group refuses, and the document is unchanged"`.
- [ ] **Step 2: Run** `npx tsx --test renderer/shared/design-canvas/app-directions.test.ts renderer/shared/design-canvas/app-variants.test.ts main/services/design-canvas/app-server/app-page-files-core.test.ts`. Expected: FAIL.
- [ ] **Step 3: Implement** as S245, S332 and S335 say.
- [ ] **Step 4: Run** the same. Expected: PASS. Register `app-directions.test.ts`, run `npm run test:ci-policy`, and commit `feat(design): what a direction is, and Adopt's canvas change (5c)`.

### Task 2: The Adopt file plan

**Files:**
- Create: `main/services/design-canvas/app-server/app-adopt-core.ts` (S249's 5–9)
- Test: `main/services/design-canvas/app-server/app-adopt-core.test.ts` (new, `core-git`)

**Interfaces:**
- Consumes: `ownerOf`, `relativeImportsMoved`, `tanstackRouteId`, `rewriteTanstackLiteral`, `RouteFileWalk`'s fields, and `OwnerFile`.
- Produces: `adoptOwners`, `adoptSpecialFilesLost`, `adoptedBytes`, `ADOPT_LIMITS`, `AdoptRefusal`.

- [ ] **Step 1: Write the failing tests.** Hand-built walks and real byte buffers.
  - `"TanStack /pricing with pricing-v2.tsx and pricing-v3.tsx gives one owner each, under one convention"`;
  - `"configRouter and truncated walks refuse config-router and truncated, before any owner lookup"`;
  - `"a direction page with two owner files refuses several-files; one served by a [slug] pattern refuses dynamic; a layout path refuses layout"`;
  - `"a direction page with no owner refuses no-file, even when the adopted one has an owner"`;
  - `"Next app/pricing/page.tsx with a direction at pages/pricing-v2.tsx refuses convention"`;
  - `"adoptedBytes rewrites createFileRoute('/pricing-v2') to createFileRoute('/pricing') and keeps every other byte"`;
  - `"a direction that still says createFileRoute('/pricing') is taken unchanged; one that says '/blog' refuses route-literal"`;
  - `"a direction in app/pricing-v2/ importing ./Cards refuses relative-imports; the same import from a flat sibling file is fine"`;
  - `"adoptSpecialFilesLost: app/pricing-v2/layout.tsx beside the direction is lost; in the original's own folder nothing is; other conventions never"`;
  - `"a file with no route call is taken as is, even when it doesn't tokenize"` (3c's own rule, through `adoptedBytes`).
- [ ] **Step 2: Run** `npx tsx --test main/services/design-canvas/app-server/app-adopt-core.test.ts`. Expected: FAIL.
- [ ] **Step 3: Implement** as S249 says.
- [ ] **Step 4: Run.** Expected: PASS. Register it, run `npm run test:ci-policy`, and commit `feat(design): the Adopt file plan (5c)`.

### Task 3: `rewriteConfinedFile`

**Files:**
- Modify: `main/services/design-canvas/app-server/app-page-files.ts` (`rewriteConfinedFile`, `RewriteHandle`, S333)
- Test: extend `main/services/design-canvas/app-server/app-page-files.test.ts`

**Interfaces:**
- Consumes: `confinedTarget`, `openHeldFolder`, `stillAt`, `holds`, `O_NOFOLLOW_ANY`.
- Produces: `rewriteConfinedFile`.

- [ ] **Step 1: Write the failing tests.** All on real temporary folders. The platform branch is chosen with `options.platform`, so both run on either host where the syscalls allow it. Linux-only cases skip with a reason elsewhere, as 5b's watcher tests do, and Task 12 runs the file in the Space.
  - `"before is the file's bytes from the descriptor, and write puts new bytes in place: same inode, same mode, the new length"`;
  - `"a shorter write leaves no old tail, and a longer one no truncation"` (independent oracle: `readFile` after);
  - `"a link at the file, or at a folder above it, is link and nothing is written"` (the target's bytes are unchanged);
  - `"a hard-linked file (nlink 2) is not-regular and neither path changes"`;
  - `"a folder, a FIFO and a missing file are not-regular, not-regular and missing"`;
  - `"a file over the cap is too-large"`;
  - `"on Linux, the held folder renamed away and replaced by another folder between open and write fails, and the new folder's file is untouched"` (race hook `beforeWrite`);
  - `"a platform other than darwin and linux is unavailable"`;
  - `"close after write leaves the bytes; close without write leaves the file as it was"`.
- [ ] **Step 2: Run** `npx tsx --test main/services/design-canvas/app-server/app-page-files.test.ts`. Expected: FAIL.
- [ ] **Step 3: Implement** as S333 says.
- [ ] **Step 4: Run** on the host. Expected: PASS. Commit `feat(design): a race-safe in-place page file write (5c)`.

### Task 4: The ledger's `adopt` record

**Files:**
- Modify: `main/services/design-canvas/app-page-ledger.ts` (S248, S334: `PageAdoptRecord`, `recordFiles`, `record` drops sharers, `lockAll`, `rewrite` and `absent` deps, `reconcile`'s `redoneRoutes`, the new outcomes)
- Test: extend `main/services/design-canvas/app-page-ledger.test.ts`

**Interfaces:**
- Consumes: Task 3's `rewriteConfinedFile` (through deps).
- Produces: the adopt record and its reconcile rules.

- [ ] **Step 1: Write the failing tests.** Real temp workspace, real `writeConfinedFile` and `rewriteConfinedFile`. The trash is a fake that moves the file into a scratch folder, so the test can check what went.
  - `"undo of an adopt (a save showing the frames again) writes the trashed files back with wx, then the original's before bytes, and broadcasts adopt-undo"`;
  - `"undo when the original changed since is changed: nothing is written, the record is dropped"`;
  - `"undo with a file already at a trashed path is exists: nothing is written"`;
  - `"redo (frames gone, every route key in redoneRoutes) writes after and trashes the direction files again"`;
  - `"frames gone without redoneRoutes drops the record and changes no file"`;
  - `"redo when a direction file came back changed is changed: nothing moves"`;
  - `"a trash that fails during redo rolls back: the original gets before again, already-trashed files are written back, and failed names the file"`;
  - `"a save not newer than the record's revision never acts on it"`;
  - `"recording an adopt drops a copy or trash record that shares any of its files, and keeps one that doesn't"`;
  - `"two adopts sharing a file take their locks in sorted order and both finish"` (an injected `lockAll` that records order; both reconciles settle);
  - `"copy and trash records ignore redoneRoutes"`: 3c's redo-of-Trash still writes nothing.
- [ ] **Step 2: Run** `npx tsx --test main/services/design-canvas/app-page-ledger.test.ts`. Expected: FAIL.
- [ ] **Step 3: Implement** as S248 and S334 say.
- [ ] **Step 4: Run.** Expected: PASS. Commit `feat(design): Adopt's undo and redo in the page-file ledger (5c)`.

### Task 5: The redo signal on save

**Files:**
- Modify: `renderer/design/use-design-canvas.ts` (`redonePages`, `redone` on the in-flight save, `redoneRoutes` in `startSave`, S330)
- Modify: `renderer/lib/ipc.ts` (`saveDesignCanvas`'s options type)
- Modify: `main/handlers/design-canvas.ts` (`saveOptions` parses `redoneRoutes`; `onCommitted` passes it to `reconcile`)
- Test: extend `renderer/design/use-design-canvas.test.tsx` and `main/handlers/design-canvas.test.ts`

- [ ] **Step 1: Write the failing tests.**
  - `use-design-canvas.test.tsx` (the real hook, with a fake `saveDesignCanvas` recording its options):
    - `"undo of a step that added an app frame, then redo, sends the route key in redoneRoutes once"`;
    - `"removing that frame by hand after an undo sends no redoneRoutes"`;
    - `"a redone key that is shown again (an undo, Aiden, another window) is forgotten before the next save"`;
    - `"a save that fails keeps redoneRoutes for the retry; one that lands forgets the keys it sent"`;
    - `"a document change alone never adds to redoneRoutes"` (only the `redo` event does).
  - `design-canvas.test.ts`:
    - `"a save's redoneRoutes reaches the ledger with the committed document"` (a real ledger with an adopt record, Task 4);
    - `"a malformed redoneRoutes (a non-key string, 600 keys over the frame cap, a number) is refused"`.
- [ ] **Step 2: Run** `npx tsx --test renderer/design/use-design-canvas.test.tsx main/handlers/design-canvas.test.ts`. Expected: FAIL.
- [ ] **Step 3: Implement** as S330 says.
- [ ] **Step 4: Run.** Expected: PASS. Commit `feat(design): canvas saves name the app routes a redo took off (5c)`.

### Task 6: `designCanvas:appAdoptPlan` and `designCanvas:appAdopt`

**Files:**
- Modify: `main/handlers/design-canvas.ts` (both handlers, the `lockAll` helper beside `withFileLock`, the ledger's new deps, `onDirectionAdopted` in `appFrames`, the reply types)
- Modify: `renderer/lib/ipc.ts` (`planDesignAppAdopt`, `adoptDesignAppDirection`, the types, `DesignPageFileOutcome`)
- Test: extend `main/handlers/design-canvas.test.ts`; `main/handlers/ipc-contract.test.ts` passes

**Interfaces:**
- Consumes: Tasks 1–4; `pageFileContext`'s parts (`liveChat`, `writableWorkspace`, `routeFiles`, `ownerBytes`, `showsSamePage`, `stillFraming`).
- Produces: the two invokes and their answers.

- [ ] **Step 1: Write the failing tests.** Register-and-invoke on the real handler, with a real canvas store, a real temp workspace (a TanStack design app with `pricing.tsx`, `pricing-v2.tsx`, `pricing-v3.tsx`), the fake Trash, and a fake `onDirectionAdopted` counter.
  - **Plan:**
    - `"the plan for v2 names pricing.tsx, trashes v2 then v3, counts their frames on every page and the original's views"`;
    - `"a frame that isn't a direction is not-direction; a missing frame is not-found"`;
    - `"each S249 refusal in order"`: a table, one fixture change per row;
    - `"flag off, a read-only workspace, a Bot chat and no Trash each answer unavailable or read-only and read no file"` (a counting `pageFs`).
  - **Adopt:**
    - `"Adopt v2: pricing.tsx holds v2's bytes with the route literal rewritten, v2 and v3 are in the Trash, their frames are gone on every page, the original and its view stay, and onDirectionAdopted ran once"`;
    - `"a person step app-adopt:<rev> is broadcast, the record is kept, and focus goes to the original"`;
    - `"expect that differs from main's plan is changed, with the new plan, and touches nothing"`;
    - `"a workspaceId the chat has left is moved"`;
    - `"v2 edited on disk between the plan and the lock is changed and nothing moves"`;
    - `"a locked direction frame on another page is locked"`;
    - `"the second Trash throwing rolls back: pricing.tsx has its old bytes, v2 is written back, v3 never moved, no event"`;
    - `"the canvas write failing after beforeWrite rolls back the same way"` (a store whose `save` rejects after `beforeWrite`);
    - `"a direction file that can't be written back is named in unrestored"` (a file put at its path before the rollback);
    - `"then ⌘Z: a save showing the frames writes everything back; ⇧⌘Z with redoneRoutes adopts again; neither sends the event"` (through `designCanvas:save`);
    - `"an Adopt while design mode turns off between the plan and beforeWrite is unavailable and touches nothing"`.
- [ ] **Step 2: Run** `npx tsx --test main/handlers/design-canvas.test.ts main/handlers/ipc-contract.test.ts`. Expected: FAIL.
- [ ] **Step 3: Implement** as S247, S249 and S331 say.
- [ ] **Step 4: Run.** Expected: PASS. Commit `feat(design): Adopt a direction into its page, in one undoable step (5c)`.

### Task 7: `design_direction_adopted`

**Files:**
- Modify: `main/services/analytics/analytics-events.ts` (`design_direction_adopted: {}`, with a comment like its neighbours)
- Modify: `main/handlers/design-canvas-main.ts` (`onDirectionAdopted: () => reportAnalyticsEvent("design_direction_adopted", {})`)
- Modify: `docs/analytics.md` (a row after `design_drift_checked`)
- Test: extend `main/services/analytics/analytics-feature-reports.test.ts`

- [ ] **Step 1: Write the failing test.** `"design_direction_adopted carries no properties"`: report it bare, then with `{route: "/pricing", files: 2}` and `{n: 2}`. Expected events: three, each with `props` undefined.
- [ ] **Step 2: Run** `npx tsx --test main/services/analytics/analytics-feature-reports.test.ts main/services/analytics/analytics-core.test.ts`. Expected: FAIL.
- [ ] **Step 3: Implement**, and add the docs row:

  > `design_direction_adopted` | The person confirmed Adopt on a direction of a live app page on the design canvas, and its code change, Trash moves and canvas change all finished. A refused, changed or rolled-back Adopt, its undo and redo, Ask Aiden to adopt and Aiden's own adoption send nothing. Experimental (`AIDEN_EXPERIMENTAL_DESIGN_LIVE`). | None. The app, route, files and number of directions stay on your device.
- [ ] **Step 4: Run.** Expected: PASS. The Settings "What's sent" sheet renders from the registry, so `renderer` tests that list events pass unchanged (run `npm run test:design-mode`). Commit `feat(analytics): design_direction_adopted (5c)`.

### Task 8: Directions join their set

**Files:**
- Modify: `main/services/design-canvas/canvas-tools.ts` (the reuse branch calls `joinAppVariant` when `variantOf` is given, S332)
- Modify: `main/services/design-canvas/written-pages.ts` (`placeWrittenAppRoutes` places a written direction route as a variant)
- Test: extend `main/services/design-canvas/canvas-tools.test.ts` and `main/services/design-canvas/written-pages.test.ts`

- [ ] **Step 1: Write the failing tests.**
  - `canvas-tools.test.ts`:
    - `"canvas_place_frame with variantOf reusing an outside /pricing-v2 frame moves it into /pricing's set and says so"`;
    - `"reusing one already in the set leaves its place"`;
    - `"a locked reused frame keeps its place and the answer says it couldn't join"`;
    - `"flag off, the tool's schema and answers are byte-identical"`.
  - `written-pages.test.ts`:
    - `"a written src/routes/pricing-v2.tsx with /pricing on the turn's page lands right of it in its set, labelled v2"`;
    - `"with /pricing locked, or on another page only, it lands as a plain frame"`;
    - `"a written /pricing-v2 for another app root isn't joined"`;
    - `"three written directions in one turn land v2, v3, v4 in order in one group"`.
- [ ] **Step 2: Run** `npx tsx --test main/services/design-canvas/canvas-tools.test.ts main/services/design-canvas/written-pages.test.ts`. Expected: FAIL.
- [ ] **Step 3: Implement** as S332 says.
- [ ] **Step 4: Run.** Expected: PASS. Commit `feat(design): directions Aiden writes join their page's set (5c)`.

### Task 9: The `directions` and `adopt` chips

**Files:**
- Modify: `renderer/shared/design-canvas/element-chips.ts` (both kinds, `DESIGN_DIRECTIONS_DATA_NOTE`, same-chip rules, labels, details, entries, empty sentences, D1)
- Modify: `renderer/design/element-chip-store.ts` (`replaces`: adopt replaces adopt)
- Create: `renderer/design/direction-chips.ts` (`addExploreChip`, `addAdoptChip`)
- Test: extend `renderer/shared/design-canvas/element-chips.test.ts`, `renderer/design/element-chip-store.test.ts`, `renderer/design/design-element-chips.test.tsx`; create `renderer/design/direction-chips.test.ts` (new, `renderer-other`)

- [ ] **Step 1: Write the failing tests.**
  - `element-chips.test.ts`:
    - `"a directions entry carries appRoot, frameId, route and title, and the block adds the directions data note"`;
    - `"an adopt entry carries the original, the direction with n, and reason"`;
    - `"a route holding </attached-design-elements> and a newline stays one JSON string and can't close the block"` (parse the block back with `attachedDesignElementCount` and `JSON.parse`);
    - `"two directions chips for /pricing and /pricing?plan=pro are the same; two adopt chips for one original are the same"`;
    - `"labels: Explore directions: /pricing, and Adopt v2 of /pricing"`;
    - `"empty sentences for one and two directions chips, and for adopt chips; a mix falls back to the element sentence"`;
    - `"Change only these elements isn't added for directions or adopt chips alone"`.
  - `element-chip-store.test.ts`: `"a second directions chip for the page is already; a second adopt chip for the set replaces the first in place, even at 8"`.
  - `direction-chips.test.ts`:
    - `"addExploreChip on a direction adds the chip for its original, with the document's title"`;
    - `"addExploreChip takes its ticket before returning, so a clear in between is stale"`;
    - `"addAdoptChip carries main's reason; a frame that isn't a direction is not-found"`.
  - `design-element-chips.test.tsx`: `"the composer row names an Explore directions chip and removes it with its button"`.
- [ ] **Step 2: Run** `npx tsx --test renderer/shared/design-canvas/element-chips.test.ts renderer/design/element-chip-store.test.ts renderer/design/design-element-chips.test.tsx renderer/design/direction-chips.test.ts`. Expected: FAIL.
- [ ] **Step 3: Implement** as S244 and S250 say.
- [ ] **Step 4: Run.** Expected: PASS. Register `direction-chips.test.ts`, run `npm run test:ci-policy`, and commit `feat(design): Explore directions and Adopt chips (5c)`.

### Task 10: The menu items, the header button and the dialog

**Files:**
- Create: `renderer/design/app-adopt.ts` (`useAppAdopt`, `adoptTicket`, `adoptMessage`, S336, S339)
- Modify: `renderer/design/app-page-actions.ts` (`pageActionMessage` gains the `"adopt"` action; `pageFileMessage` gains the adopt outcomes)
- Modify: `renderer/design/app-frame-menus.tsx` (Explore 3 directions; Adopt v<n>…; the Adopt `alertdialog` layer, opened from `onCloseAutoFocus` like the Trash's)
- Modify: `renderer/design/nodes/frame-actions.tsx` (passes the handlers; the header's Adopt button, folded on a compact header)
- Modify: `renderer/design/nodes/design-node-context.ts` (the new fields)
- Modify: `renderer/design/design-canvas.tsx` (wires `useAppAdopt` and the chip adds into the node context; Explore and Adopt only with `designLive`)
- Test: create `renderer/design/app-adopt.test.tsx` (new, `renderer-other`); extend `renderer/design/app-frame-menus.test.tsx`, `renderer/design/app-page-actions.test.tsx`, `renderer/design/design-canvas.test.tsx`

- [ ] **Before Step 1**, read `docs/chatgpt-desktop-ui-inspiration.md` and `docs/chatgpt-ui-element-specimen.html` for the confirmation dialog's states and motion, and note in As built what was taken from them.
- [ ] **Step 1: Write the failing tests.**
  - `app-adopt.test.tsx` (`renderHook` on the real hook; IPC faked with `installBotTestIpc`):
    - `"openAdopt flushes, shows checking, then ready with main's plan"`;
    - `"a plan that lands after a chat switch, a workspace change or an unmount is dropped"`;
    - `"a plan for a frame that was retargeted meanwhile is dropped"`;
    - `"confirmAdopt sends main's plan files as expect, dims the direction frames, and undims on reply"`;
    - `"a changed reply shows the new plan in the dialog, not a toast"`;
    - `"a success toast has Undo only when the canvas is at the reply's revision; Undo calls undo"`;
    - `"unrestored names each file in the error toast"`;
    - `"a second confirm while one runs does nothing"`;
    - `"askAidenToAdopt adds an adopt chip with the refusal's reason and focuses the composer"`.
  - `app-frame-menus.test.tsx` (rendered, real Radix):
    - `"a direction's More menu has Explore 3 directions and Adopt v2…; the original's has Explore only"`;
    - `"Adopt v2… opens an alertdialog named Adopt v2 with Cancel focused, the checking status, then the file list as text"`;
    - `"a refusal shows its sentence and Ask Aiden to adopt; io shows no Ask Aiden"`;
    - `"Esc closes the dialog and returns focus to More; confirming leaves focus with the canvas"`;
    - `"a locked direction's Adopt item is disabled with Unlock the frames first"`.
  - `app-page-actions.test.tsx`: `"adopt-undo and adopt-redo outcomes toast in their own chat only, with left files named"`.
  - `design-canvas.test.tsx`:
    - `"the header's Adopt button on a direction is named Adopt v2 into /pricing and opens the dialog"`;
    - `"on a compact frame the button folds into More"`;
    - `"flag off: no Explore or Adopt anywhere"`;
    - `"Explore puts focus in the composer and sends nothing"` (no `chat:send` call).
- [ ] **Step 2: Run** `npx tsx --test renderer/design/app-adopt.test.tsx renderer/design/app-frame-menus.test.tsx renderer/design/app-page-actions.test.tsx renderer/design/design-canvas.test.tsx`. Expected: FAIL.
- [ ] **Step 3: Implement** as S244, S246, S336 and S339 say, under the Global Constraints' UI and accessibility rules.
- [ ] **Step 4: Run.** Expected: PASS. Register `app-adopt.test.tsx`, run `npm run test:ci-policy`, and commit `feat(design): Explore 3 directions and Adopt on app frames (5c)`.

### Task 11: The skill and the live prompt

**Files:**
- Modify: `main/services/design-canvas/skill.ts` (S251)
- Modify: `main/services/design-canvas/canvas-tools.ts` (`LIVE_DESIGN_MODE_PROMPT_SECTION`'s directions line)
- Test: extend `main/services/design-canvas/skill.test.ts` and `canvas-tools.test.ts`; `main/services/on-demand-tools.test.ts` and `main/services/prompt-prefix-stability.test.ts` pass unchanged

- [ ] **Step 1: Write the failing tests.**
  - `skill.test.ts`: `"the live skill tells Aiden to name directions -v2 to -v4, place them with variantOf and let the person Adopt, and names directions and adopt entries"` (on `aidenDesignSkill(true)`); `"the flag-off skill is unchanged"` (the existing byte-identity case).
  - `canvas-tools.test.ts`: `"the live prompt section says the person adopts one with Adopt and no longer asks which to keep"` (on the exported section).
- [ ] **Step 2: Run** `npx tsx --test main/services/design-canvas/skill.test.ts main/services/design-canvas/canvas-tools.test.ts main/services/on-demand-tools.test.ts main/services/prompt-prefix-stability.test.ts`. Expected: FAIL on the two new cases only.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run.** Expected: PASS. Commit `feat(design): the live skill teaches Adopt (5c)`.

### Task 12: E2E, lanes and screenshots

**Files:**
- Create: `tests/e2e/design-live-directions.spec.ts` (on a `seedFixture` copy of `tests/fixtures/design-live-routes`, launched with `--disable-seccomp-filter-sandbox` on Linux)
- Modify: `tests/e2e/design-live-helpers.ts` (shared steps only, if a second spec needs them); `scripts/ci-e2e-spec-map.json`. Add `"design-live-directions.spec.ts"` with the prefixes:
  - `renderer/shared/design-canvas/app-directions`, `renderer/shared/design-canvas/app-variants`, `renderer/shared/design-canvas/element-chips`;
  - `renderer/design/app-adopt`, `renderer/design/direction-chips`, `renderer/design/app-frame-menus`, `renderer/design/app-page-actions`, `renderer/design/nodes/frame-actions`, `renderer/design/use-design-canvas`, `renderer/design/design-canvas`;
  - `main/services/design-canvas/app-server/app-adopt-core`, `main/services/design-canvas/app-server/app-page-files`, `main/services/design-canvas/app-page-ledger`, `main/services/design-canvas/written-pages`, `main/services/design-canvas/canvas-tools`, `main/handlers/design-canvas`;
  - `tests/fixtures/design-live-routes/`, `tests/e2e/design-live-helpers.ts`.
- Add the same new prefixes to `design-live-viewports.spec.ts`'s entry where they're missing, since its ⌘D and Trash share the ledger and the save options.

Cases, each starting from a fresh workspace copy with `/pricing` placed through Add ▸ Page from app:
- **A. Explore.** More ▸ Explore 3 directions. The chip "Explore directions: /pricing" is above the composer, and the composer has focus. Nothing was sent (the fake model saw no request). Send "Make them bolder": the request's text holds an `<attached-design-elements>` block with `"kind":"directions"` and the directions data note.
- **B. Directions land in the set.** The fake model's turn `write_file`s `src/routes/pricing-v2.tsx` and `-v3.tsx`, then calls `canvas_place_frame {kind: "app", route: "/pricing-v2", variantOf}`. In the saved canvas, both are in `/pricing`'s group, right of it, labelled v2 and v3, with `variantOf` set. Each frame's page shows its own `<h1>`.
- **C. Adopt.** On v2, More ▸ Adopt v2…. The alertdialog "Adopt v2" lists `src/routes/pricing.tsx`, then `src/routes/pricing-v2.tsx` and `src/routes/pricing-v3.tsx` to the Trash, and "2 frames leave the canvas". Cancel has focus, and `auditAccessibility` passes on the open dialog. Press Adopt v2. Then:
  - `pricing.tsx`'s bytes equal v2's seeded bytes;
  - neither copy file exists, and on Linux `gio trash --list` names both;
  - the saved canvas holds `/pricing` and no group;
  - the `/pricing` frame's page shows v2's `<h1>` after HMR;
  - the toast reads "Adopted v2 into src/routes/pricing.tsx. Moved 2 files to the Trash.".
  
  Also run on the macOS host once (`-g "C:"`), for `rewriteConfinedFile`'s darwin branch.
- **D. Undo and redo.** After C:
  - ⌘Z: the v2 and v3 frames and their group are back, `pricing.tsx` has its first bytes, and both copy files exist with their bytes. The toast reads "Put back v2's page and src/routes/pricing.tsx.".
  - ⇧⌘Z: the state of C again.
  - ⌘Z again, then remove the v3 frame with ⌫: `pricing-v3.tsx` is still on disk.
- **E. A conflicting undo.** After C, write new bytes to `pricing.tsx` on disk, wait for HMR, then ⌘Z. The frames come back. `pricing.tsx` keeps the new bytes, the copy files stay absent, and the toast reads "src/routes/pricing.tsx changed since, so it was left as it is.".
- **F. A refusal.** Seed `src/routes/pricing-v2.tsx` as a symbolic link to `pricing.tsx`, and place `/pricing-v2` with ⌘D's set (or by the fake model with `variantOf`). Adopt v2… shows "This page's file is a link or not a regular file, so it was left alone." and **Ask Aiden to adopt**. Pressing it adds "Adopt v2 of /pricing" to the composer, and nothing on disk changed.
- **G. The header button.** On v2's header, the button named "Adopt v2 into /pricing" opens the same dialog. Esc closes it and returns focus to the button.

- [ ] **Step 1:** Write the spec and its helpers, and register it in the spec map.
- [ ] **Step 2:** Run in the Space: `npm run test:e2e:space -- --run bash -c "npm run build && npx playwright test tests/e2e/design-live-directions.spec.ts"`. Expected: 7 of 7.
- [ ] **Step 3:** Guards in the Space: `design-live-viewports`, `design-live-routes`, `design-live-styles`, `design-live-consistency`, and `design-canvas.spec.ts` flag off and with `AIDEN_E2E_DESIGN_LIVE_ALL=1`. Expected: PASS. Also `main/services/design-canvas/app-server/app-page-files.test.ts` and `app-page-ledger.test.ts` in the Space, for the Linux branch.
- [ ] **Step 4:** Screenshots, 1440 wide, light and dark, with `AIDEN_DESIGN_SCREENSHOTS=<dir>`: the set with three frames and the header button; the dialog; the refusal with Ask Aiden to adopt; the canvas after Adopt with its toast; the Explore chip in the composer.
- [ ] **Step 5:** Commit `test(design): directions and Adopt end to end (5c)`.

### Task 13: The CLI and native-clients guard

- [ ] `git diff origin/t3/design-mode-v2-p5b -- packages/cli/src ios android protocol main/services/aiden-remote* main/services/visible-chat-projection.ts` is empty.
- [ ] `rg -n "attached-design|appAdopt|design_direction_adopted|\"directions\"|\"adopt\"" ios android packages/cli/src` finds nothing new.
- [ ] `npm run cli:build` and `packages/cli`'s tests pass.
- [ ] The chips ride in "Design elements.txt", an ordinary text attachment that phones already show by name, so no mobile suite changes. Record that in As built.

### Task 14: Docs, memory and spec amendments

- [ ] **`docs/design-mode.md`.** A **Directions and Adopt** paragraph under `#app-viewports`, after Duplicate page as variant. It covers:
  - Explore 3 directions and the chip;
  - how Aiden's directions join the set;
  - Adopt v<n>… and the header button;
  - what the dialog lists;
  - what Adopt changes and how ⌘Z and ⇧⌘Z behave, including the conflict cases;
  - the refusals in words, and Ask Aiden to adopt;
  - that Adopt needs write access and the Trash, as the page actions do;
  - that emptied folders stay.
  
  Also update "Who can" to name Adopt, and say Aiden has no Adopt tool.
- [ ] **`docs/analytics.md`.** Task 7's row.
- [ ] **`docs/keyboard.md`.** No new key. Search it for "variant" and keep the ⌘D line accurate.
- [ ] **`docs/plans/README.md`.** The 5c row becomes "Built, PR pending" with the deviations pointer.
- [ ] **The spec.**
  - §8's 5c row notes "Built 2026-11-29" once built.
  - §6.6.1 gets an *As amended for 5c* paragraph.
  - Add "Phase 5c amendments (2026-11-29)" with S244–S252 and S330–S339, the way 5b's section reads.
- [ ] **`.memory/design-mode.md`.** A "v2 Phase 5c: directions and Adopt" section with where things live, the probes' results and the gotchas.
- [ ] **Search the docs** for stale claims: `rg -n "ask which to keep|ask the person which to keep|Adopt" docs README.md PRODUCT.md`, and fix any this change makes stale.
- [ ] Commit `docs(design): directions and Adopt (5c)`.

## Spec amendments S244–S252 and S330–S339 (Task 14 writes these)

| # | Amendment | Section |
|---|---|---|
| S244 | Explore 3 directions in More, on any live app frame (for the set's original); a `directions` chip with document route and title; no brief or count popover; Aiden writes `-v2`…`-v4` | §6.6.1 |
| S245 | A direction: `variantOf` on the same page, the original not itself a copy, page path `variantBase-v<n>`; `n` from the path; views stay; direction frames on every page | §6.6.1, S93, S95 |
| S246 | Adopt v<n>… in More and an Adopt header button (folds when compact); the plan first; an `alertdialog` listing files and frames, Cancel focused; refusals offer Ask Aiden to adopt | §6.6.1 |
| S247 | `designCanvas:appAdopt`: gates, plan, `expect`, bytes; one `store.update` with every lock in sorted order; in-place rewrite then Trash moves; rollback that never deletes, naming `unrestored`; step, record, event, focus | §6.6.1, S96 |
| S248 | The `adopt` ledger record; undo on frames back, redo on `redoneRoutes`; check-all-then-act; hand removal drops the record; failures broadcast | S97, §6.6.1 |
| S249 | Refusals in order, including `not-direction`, `convention`, `special-files` for the direction's folder, and the TanStack literal accepted from either id; their words | S95, S101 |
| S250 | Ask Aiden to adopt: an `adopt` chip with main's reason, one per set original (replaced by another direction); Aiden adopts with its normal tools; no Adopt tool | §6.6.1, §6.5 |
| S251 | The live skill's and live prompt section's directions and chip lines | §6.5, S86 |
| S252 | `design_direction_adopted {}` once per committed Adopt, from main | §6.10 |
| S330 | The redo signal is `redoneRoutes` on the save, mirroring `undoneRoutes` | S268 |
| S331 | `designCanvas:appAdoptPlan`; main decides; the renderer's `expect` is only compared | §6.6.1 |
| S332 | Directions Aiden writes join their set: `canvas_place_frame`'s reuse with `variantOf`, and written routes | S85, 3b |
| S333 | `rewriteConfinedFile`: `O_NOFOLLOW_ANY` on macOS, the held folder and `/proc/self/fd` on Linux, `nlink === 1`, write then truncate, never unlink; other platforms unavailable | S268 |
| S334 | Multi-file ledger records; sharers dropped; `lockAll` in sorted order; 4 MiB kept per adopt | S97, S268 |
| S335 | `adoptCanvasChange`: direction frames off on every page, comments and connectors, groups refitted or dissolved | §6.6.1, S96 |
| S336 | Renderer tickets (mount, chat, workspace, frame); late answers dropped; one Adopt per set; layout-effect listeners | S168 |
| S337 | 3c's gates; no network, background work, Remote, native, CLI or shortcut change | S5, S99 |
| S338 | Folders stay; undo may make the last folder again | S96 |
| S339 | Toasts, Undo only at Adopt's revision, the new page-file outcomes | S96, S97 |

## Verification

Run, in order, each expected to pass:
1. `npx tsx --test renderer/shared/design-canvas/app-directions.test.ts renderer/shared/design-canvas/app-variants.test.ts renderer/shared/design-canvas/element-chips.test.ts`
2. `npx tsx --test main/services/design-canvas/app-server/app-adopt-core.test.ts main/services/design-canvas/app-server/app-page-files-core.test.ts main/services/design-canvas/app-server/app-page-files.test.ts main/services/design-canvas/app-page-ledger.test.ts` (on the macOS host, and the last two once more in the Space for Linux)
3. `npx tsx --test main/handlers/design-canvas.test.ts main/handlers/ipc-contract.test.ts main/services/design-canvas/canvas-tools.test.ts main/services/design-canvas/written-pages.test.ts main/services/design-canvas/skill.test.ts main/services/analytics/analytics-feature-reports.test.ts main/services/analytics/analytics-core.test.ts main/services/on-demand-tools.test.ts main/services/prompt-prefix-stability.test.ts`
4. `npx tsx --test renderer/design/use-design-canvas.test.tsx renderer/design/app-adopt.test.tsx renderer/design/direction-chips.test.ts renderer/design/app-frame-menus.test.tsx renderer/design/app-page-actions.test.tsx renderer/design/design-canvas.test.tsx renderer/design/element-chip-store.test.ts renderer/design/design-element-chips.test.tsx`
5. `npm run test:design-mode`
6. `npx tsc --noEmit -p .` (with `NODE_OPTIONS=--max-old-space-size=8192`) and `npx tsc --noEmit -p main/tsconfig.json`
7. `npm run lint` and `npm run check:aiden-rules`
8. `npm run test:ci-policy`
9. `npm run build` and `npm run cli:build`
10. In the Cua Space: Task 12's spec and its guards; case C on the host.

Then run `npm run test` once before the PR. CI must be green on the exact head. The PR body carries Task 12's screenshots in light and dark, and any flake with its spec, symptom and run link.

## Risks and edge cases

| # | Risk | Mitigation |
|---|---|---|
| 1 | **A crash between the write and the Trash moves**, or mid-write, leaves the original changed or half-written with the directions still there, and the ledger (memory only) is gone after a restart. | Write then truncate, so the file is never empty (S333). The window is a few syscalls under one lock. The docs say a crash during Adopt can leave it half done, and the directions' files are still there to compare. Git covers most workspaces. Accepted, as 3c accepted its own crash windows. |
| 2 | **The Trash is by path**, so a racer could swap a direction file between the re-read and `trashItem`. | Same as S96: the re-read is under the lock, and the person chose these files in the dialog. A swap can only send a file the racer put there to the Trash, from where it can be restored. Nothing is ever unlinked. |
| 3 | **A dev server reloading mid-change** shows an error for a moment on the original or a removed route. | Probe 3. The original's frame recovers on the next HMR, and the direction frames are gone in the same canvas step. 4b's error card isn't kept for a frame that left. |
| 4 | **A direction Aiden wrote that imports from beside it** (`./Cards`) can't be adopted. | `relative-imports` refusal with Ask Aiden to adopt. The skill tells Aiden to keep directions to one file where it can. |
| 5 | **Next App Router directions in sibling folders with their own layout** can't be adopted. | `special-files`, with Ask Aiden (S249). |
| 6 | **Big pages** fill the ledger's memory. | 512 KiB per file and 4 MiB per adopt record (S334). Past that, Adopt refuses `too-large` before anything changes. |
| 7 | **Redo signal drift**: a redo whose keys are lost (a failed save, then a reload) is taken as a hand removal. | It drops the record and changes no file: the safe side. The toast-free outcome is documented. |
| 8 | **Written-route joining surprises** a person who placed `/pricing-v2` on its own. | It joins only for routes Aiden writes during a turn, and only when the original is on the turn's page and unlocked (S332). The person's own frames are never moved. |
| 9 | **5b moves during review** and conflicts on shared files. | D7's union rule; merge before every task and push. |

## Open questions

Each has the answer this plan uses. The owner may override.
1. **Should Explore ask for a brief or a count?** *No.* The person writes it in their message, where it is their own words (S244).
2. **Should Adopt keep the other directions?** *No.* The spec says the variant files go, and a set with an adopted direction and stale siblings would be confusing. The dialog lists them first, and ⌘Z brings them back (S247).
3. **Should Adopt rename instead of writing in place?** *No* (S268, S333): a rename would replace the inode and lose the original's identity and hard-link check.
4. **Should Adopt remove emptied folders?** *No* (S338).
5. **Should a redo without a signal still re-adopt?** *No* (S248, S330).
6. **Should the confirm button be destructive red?** *No.* It's the positive choice, with Cancel focused first (S246).
7. **Should Aiden get an Adopt tool?** *No* (S250).

## As built

Not built yet. The builder records the merged 5b head, the probes' results, every deviation by task, the E2E runs and flakes, and the final counts here, as 5b's As built does.
