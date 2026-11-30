# Design mode v2 — Phase 5c: Directions and Adopt — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

> **Revision 1 (2026-11-29).** First draft. It plans the [Phase 5 plan](2026-11-29-design-mode-v2-p5-explore-consistency.md)'s 5c outline (S244–S252, as revised by S268) in full. It was written against `origin/t3/design-mode-v2-p5b` at `52202050f`, which holds 4a–4c, 5a (merged into 5b at `927aaa439`) and 5b as built. 5b is in code review and will keep moving, so the builder merges it again before each task and before every push (Stacking). The code shows the outline is wrong or open in nine places, and each decision below says what it amends. 5c uses its nine reserved numbers, S244–S252, and ten more from S330–S339.

> **Revision 2 (2026-11-29), after review-p5c-plan round 1** (Gemini: 5 blockers, 9 majors, 4 minors; the answers are in `review-p5c-plan-response.md`). The changes:
> - **Reads and the cap.** The plan and Adopt read the original and every direction, so `not-regular`, `too-large` and the 4 MiB cap are known before the dialog opens, and checked again under the locks before any byte is written (S247, S331).
> - **Lock ownership.** Rollback is split by who holds the locks, a write reports whether it touched the file, and a half-written original is restored through the same handle (S340).
> - **Single links.** Adopt's reads refuse hard links through a new `singleLink` option on `readRegularFileBytes` (S341).
> - **The set at the lock.** The mutator re-derives the set's directions and refuses `changed` when they differ from the plan (S247).
> - **Undo checks.** Undo's absence check is three-valued and accepts a removed last folder (S342). Outcomes carry `n` and `unrestored`.
> - **Locks and keys.** `lockAll` de-duplicates. `routeKeys` match `shownAppRoutes` exactly. Each ledger action advances the record's revision. `redonePages` follows every transition `undonePages` does (S330, S334).
> - **The rewrite.** `rewriteConfinedFile` gains EISDIR mapping, a `byHandle` argument on `holds`, a positional write loop, an `nlink` re-check and lifecycle guards (S333).
> - **The dialog.** It gains an `adopting` state, an `openSeq`, and opener-aware focus return. A stale reply shows no Undo. Adopt's own dim set is unioned with the Trash's, and the node context gets `directionInfo` (S343, S345).
> - **Joins and groups.** `joinAppVariant` has a full signature and old-group handling (S332). Groups are dissolved only when they are unlocked `group`s left with one member or none, and the set's own group shrinks (S335).
> - **Selection and listeners.** The original is selected in the renderer (S339). `useAppPageActions`' effects become layout effects (S336).
> - **The IPC request** is validated, and `expect.trashed` is compared in order (S344).
> - **Minor fixes.** The analytics test expects `{}`, the docs list grows, the fixture is described correctly, and the chip helpers announce and cap their fields.
>
> New decisions S340–S345.

> **Revision 3 (2026-11-29), after review-p5c-plan round 2** (Gemini: 0 blockers, 4 majors, 3 minors; the answers are in `review-p5c-plan-2-response.md`). Merged `origin/t3/design-mode-v2-p5b` at `c02e3e85f` (which holds 5a at `8c817442f`). The changes:
> - Adopt's success reply is no longer dropped as stale because its own frame is gone, and every `changed` carries a fresh plan (S346).
> - Refusals follow the data they need (S347).
> - The rollback helpers live in the ledger service, the redo confines its files and closes the handle before Trash moves, and Task 4 wires the new deps so every task type-checks.
> - `useAppAdopt` takes `revision` and `announce`, and Cancel works while adopting.
> - The popover's anchor and gating are specified (S348).
> - `checkAbsent` handles case-only folder names, Adopt's error mapping is stated, and there's a write test hook (S349).
> - The decision ranges and S335's wording are fixed.
>
> New decisions S346–S349.

> **Revision 4 (2026-11-29), after review-p5c-plan round 3** (Gemini: 0 blockers, 2 majors, 4 minors; the answers are in `review-p5c-plan-3-response.md`). The changes:
> - Each Adopt gesture has its own ticket, with a scope epoch that changes on every chat or workspace switch. Replies are judged as dialog-current, scope-current or dead, and pending Undo toasts are drained on a switch (S350).
> - `AppMoreMenu` resets a stale `adopt` layer, and gets a success-only confirmed signal and a header fallback (S351).
> - Re-planning happens after `store.update` settles (S352).
> - `openAdopt` handles a failed flush, and `moved` gets its wording.
> - `AdoptOwners.adopted` is in the type, and a written copy never attaches to another copy.
> - Stale lines are fixed.
>
> New decisions S350–S352.

> **Revision 5 (2026-11-29), after review-p5c-plan round 4** (Gemini: 0 blockers, 2 majors, 3 minors; the answers are in `review-p5c-plan-4-response.md`). Merged `origin/t3/design-mode-v2-p5b` at `01c85a857`. The changes:
> - **The orchestrator's product decision, S353.** The toast's Undo shows only for a dialog-current success, and acts only when the canvas history's top entry is Adopt's own (object identity, never `doc.revision`). Every other success toasts without Undo, and ⌘Z and the ledger cover the rest.
> - The opener is kept in a ref, and Ask Aiden keeps the composer's focus through the shared `focusMovedAway` guard (S354).
> - One plan helper with `moved` and locked reads (S355).
> - A dialog closes when its frame goes, `openAdopt` while busy only focuses, the effects run in a fixed order, and the wording is fixed (S356).
>
> New decisions S353–S356.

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
| v1 text writes | `replaceWorkspaceText` (v1 `file` frames' word edits) writes a temp file and renames it over the page. 5c doesn't use it: a rename gives the original a new inode, which S268 rules out | `main/services/design-canvas/text-write.ts:12-43`; `main/handlers/design-canvas.ts:1897-1940` |
| Group fit | `refitGroups(doc, ids)` skips locked groups, fits Aiden's groups to their members exactly, and **never shrinks** a person's group (`createdBy: "person"`, which ⌘D's variant group is). `fitGroupToMembers` always fits | `renderer/shared/design-canvas/placement.ts:140-164`; `main/handlers/design-canvas.ts:1281` |
| Focus from main | `designCanvas:focus` fits the view to the frames and **doesn't select them**. Only Find's local focus sets `pendingFocus.select` | `renderer/design/design-canvas.tsx:702-760` |
| Linux by-handle flag | `BY_HANDLE = process.platform === "linux"` is a module constant read inside `holds()`, `makePageFolder()` and `createPageFile()`; `openHeldFolder` doesn't read it | `main/services/design-canvas/app-server/app-page-files.ts:153-200` |
| Page-action effects | `useAppPageActions` owns `trashing` privately, and its pending-Trash watch and `onDesignPageFile` subscription are passive `useEffect`s | `renderer/design/app-page-actions.ts:131-138`, `:287-316` |
| Ledger revisions | Each ledger action replaces the record with `revision` set to the acting save's (`trashCopy`, `writeBack`), so a queued older save can't act twice | `main/services/design-canvas/app-page-ledger.ts:188-226` |
| `undonePages` transitions | Pruned or reset on `loaded`, a local edit, `save_succeeded`, `save_conflicted`, `save_moved` and `refetch_succeeded`, and sent through the `start_save` effect | `renderer/design/use-design-canvas.ts:460`, `:544-553`, `:580`, `:665-691`, `:737`, `:822`, `:924` |
| Analytics capture | `captureAnalyticsEvents` records `pickValidProps`' answer: `{}` for an event kept with no properties, `undefined` for one the registry drops | `main/services/analytics/test-support.ts:4-16` |
| E2E fixture | `tests/fixtures/design-live-routes` is a TanStack Router web app fixture (`@tanstack/router-plugin`, Vite; not a mock design app) whose pages are `src/routes/*.tsx` (TanStack flat rules, S108): `index.tsx`, `pricing.tsx`, `blog.$slug.tsx`. `design-live-viewports.spec.ts` seeds it with `seedFixture` and uses the folder as the oracle for ⌘D's copies and the Trash; `gio` is in the Space | `tests/fixtures/design-live-routes/src/routes/`; `tests/e2e/design-live-viewports.spec.ts:1-60`, `:211-290` |
| Lanes | `app-variants.test.ts`, `app-page-files-core.test.ts`, `app-page-files.test.ts`, `app-page-ledger.test.ts`, `element-chips.test.ts`, `skill.test.ts`, `canvas-tools.test.ts`, `design-canvas.test.ts` (main) and `analytics-feature-reports.test.ts` are `core-git`. `use-design-canvas.test.tsx`, `design-canvas.test.tsx`, `app-frame-menus.test.tsx`, `app-page-actions.test.tsx`, `element-chip-store.test.ts` and `design-element-chips.test.tsx` are `renderer-other` | `scripts/ci-test-registry.json` |
| Native and CLI | No consumer of canvas frames, `attached-design-elements` or page-file outcomes under `ios/`, `android/` or `packages/cli/src` | 4a–5b Task 13 |

## Decisions

All are **proposed**. They become spec amendments in Task 14. S244–S252 amend the 5a plan's outline entries with the same numbers. S330–S356 are new (S340–S356 from plan review rounds 1–4).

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
- **Off when** the direction, its original, any direction frame (on any page) or any group Adopt would change (S335) is locked. The node context's `directionInfo(frameId)` answers this (S345). Both controls are then disabled, and each says why (S348):
  - **The menu item** stays a plain disabled `DropdownMenuItem`, with a second line of muted text, "Unlock the frames first". `role="menu"` keeps only menu items as focus targets.
  - **The header button** sits inside a focusable wrapper `span` that carries that text as a Tooltip, because a disabled button gets no pointer events.
- **Lifecycle:** S343 covers the dialog's states, its opener and its focus.
- **The plan first.** Choosing it takes a ticket (S336), flushes the pending save, and asks main for the plan (`designCanvas:appAdoptPlan`, S331). The dialog opens at once, as an anchored `alertdialog` `PopoverContent` like the Trash's. It shows "Checking the page files…" in a `role="status"` line until the plan arrives.
  - A flush that answers `false` or throws asks for no plan. If the ticket is still dialog-current, the dialog closes and the toast is `UNSAVED`, "The canvas couldn't be saved, so nothing was changed.", as `useAppPageActions` says it.
  - The confirm flushes again under its own ticket, with the same rule.
- **The dialog**, named "Adopt v<n>", lists in plain text:
  - "`<original file>` gets v<n>'s code.";
  - "To the Trash: `<file>`, `<file>`…", one line per direction file;
  - "<k> frames leave the canvas.", followed by " Views of `<original route>` stay." only when `views > 0`;
  - "You can undo this."
  
  Cancel has focus first. The confirm button reads "Adopt v<n>" (`variant="default"`). It's the positive choice, and the list and Cancel's first focus carry the weight.
- **A refusal** replaces the list with S249's sentence and two buttons: Cancel, and **Ask Aiden to adopt** (S250) where the refusal is in the ask set.
- **Confirm** takes a second ticket at the click, before any await, and calls `designCanvas:appAdopt` with the plan's files as `expect` (S331).

### S247 — Adopt's writes (revised by S268, S333 and S335; amends the outline's S247)

One main invoke, `designCanvas:appAdopt (chatId, {frameId, workspaceId, expect})`. In order:
1. **The gates.**
   - The request parses (S344).
   - The flag and `liveChat`.
   - `appFrames.trash` and the ledger are present.
   - `process.platform` is `darwin` or `linux` (S333).
   - `writableWorkspace` is a real path (`read-only` refuses).
   - The chat's workspace equals `workspaceId` (`moved` refuses, as the save does).
2. **The plan.** As `designCanvas:appAdoptPlan` computes it (S331), from the stored canvas and one owner walk. It reads **every** file: the original and each direction, all through `ownerBytes` with `{singleLink: true}` (S341), each within `DESIGN_SOURCE_MAX_BYTES`. If its files differ from `expect`, compared in order (S344), nothing is touched and the answer is `{error: "changed", plan}`.
3. **The bytes.** `adoptedBytes` makes the original's new bytes `after` from the adopted direction's bytes (S249's TanStack rule). Adopt refuses `too-large` when either of these holds:
   - `after` is over `DESIGN_SOURCE_MAX_BYTES`;
   - `original + after + every direction` is over `ADOPT_LIMITS.keptBytes` (4 MiB, S334).
4. **One `store.update(…, {workspaceId, byPerson: true, beforeWrite})`.**
   - **The mutator** checks, against the latest document:
     - it re-finds the original and the direction, checks `showsSamePage` for both, and checks that `directionOf` still names the same pair;
     - it **recomputes `setDirections(latest, original).paths`**, and if they differ from the plan's direction paths (same paths, same order), it throws `UNCHANGED` and the answer is `{error: "changed", plan}`, with the plan computed again;
     - it refuses `locked` for any locked frame it would remove, the original, or any group it would refit or dissolve, on any page.
     
     Then it applies `adoptCanvasChange` (S335).
   - **`beforeWrite`** takes every file's lock with `lockAll` (de-duplicated, sorted, S334). Inside them it re-checks `stillFraming`, and that `writableWorkspace` is the same real path. Then, in order:
     1. **Re-read the directions.** Every direction file is read again through `ownerBytes` with `{singleLink: true}`. Each digest must equal step 2's. Otherwise nothing is written, and the answer is S346's `changed` reply.
     2. **Open the original.** `rewriteConfinedFile` opens it and takes its `before` from the descriptor. Adopt checks the cap again with this `before`. If it's over, the handle is closed and the answer is `too-large`, with nothing written. A `before` that differs from step 2's is accepted and recorded: the person chose the direction, not the original's old bytes, and undo puts back what was really there.
     3. **Write `after`** through that descriptor, then close it (in a `finally`).
     4. **Trash the directions.** Each direction file goes to the Trash by path, in plan order, still under the locks taken in 1. No second read happens: 1's read was under the same locks, and S96's Trash-by-path window (Risk 2) is the same.
5. **Rollback** (S340). It never deletes a file.
   - **Inside `beforeWrite`, under the locks** (`rollbackWhileLocked`):
     - a `write` that reports `touched: false` needs no rollback: Adopt closes the handle and answers its reason;
     - a `write` that throws with `touched: true` restores `before` through **the same open handle** at offset 0, then truncates. There's no digest check, because the file is half-written and the locks are held;
     - a Trash move that throws restores the original through a fresh `rewriteConfinedFile`, which checks its digest is `afterDigest`, so an outside edit made meanwhile isn't overwritten. Each direction already trashed is written back with `writeConfinedFile` (`wx`, `create: true`).
   - **After `store.update` throws** (the canvas write failed after `beforeWrite` returned, and its locks are released), the same restore runs inside a **new** `lockAll` over the same files, as `appPageTrash` does.
   - **The answer** is `{error, unrestored?: string[]}`, naming every file it couldn't put back. The toast says where each is: the Trash for a direction file, as left for the original.
6. **After the commit:**
   - broadcast the person step `app-adopt:<rev>`;
   - record the ledger's `adopt` record (S248);
   - call `appFrames.onDirectionAdopted?.()` (S252);
   - while `stillFraming`, show the original's page and send focus `{frameIds: [original], own: true}`, as ⌘D does.
   
   The answer is `{adopted: {original, trashed}, originalFrameId, removed, revision, n}`.

### S248 — Undo and redo (revised by S268, S330 and S334; amends the outline's S248)

- **The record:**

  ```ts
  {kind: "adopt", chatId, workspaceId, workspaceRoot, appRoot, revision, n,
   state: "adopted" | "undone",
   original: {file, route, before, after, mode, beforeDigest, afterDigest},
   trashed: [{file, route, bytes, mode, digest}],
   frameIds, routeKeys}
  ```

  - `frameIds` are every frame Adopt removed.
  - `routeKeys` are `[...new Set(removed.map((f) => appRouteKey(f.appRoot, f.route)))]`. The keys are exact, query and hash included, so they match what `shownAppRoutes` and `redoneRoutes` carry.
- **Undo** acts on a committed save of the chat, newer than the record, that shows any of `frameIds` again, while the state is `adopted`. Under `lockAll` over every file (S334), after `canAct`:
  - **Check first.**
    - The original's digest, read through a `rewriteConfinedFile` descriptor, must equal `afterDigest`.
    - Each trashed file's path must be `"absent"` by `checkAbsent` (S342).
    
    Any failed check changes nothing, closes the handle (in a `finally`), and fails the whole undo with `changed`, `exists` or `io` for that file. The record is dropped.
  - **Act.** Each trashed file is written back with `writeConfinedFile` (`wx`, `create: true`), then the original gets `before` through the still-open descriptor.
  - **A write that fails part-way** stops. The files already written back stay, because nothing is deleted. If the original was already rewritten, it's left as rewritten. The outcome names the file that failed, and lists in `left` the ones put back.
  - **Success** sets the state to `undone` and `revision` to the acting save's, as `writeBack` does.
- **Redo** acts on a committed save, newer than the record, where none of `frameIds` is shown **and** every key in `routeKeys` is in that save's `redoneRoutes` (S330), while the state is `undone`. Under `lockAll`, after `canAct`:
  - **Confine.** Each direction file goes through `deps.target(workspaceRoot, file)` first, which must answer `ok` with the absolute path the record expects, as `trashCopy` checks today. A mismatch is `changed`. The read and the Trash move use that `target.absolute`.
  - **Check first.**
    - The original's digest, read through the descriptor, must equal `beforeDigest`.
    - Each direction file, read with `deps.readSingle` (`{singleLink: true}`), must match its recorded `digest`.
    
    A failed check closes the handle in a `finally` and changes nothing.
  - **Act.** The original gets `after` through the descriptor, and the handle is **closed right after that write succeeds**, before any Trash move. Then each direction file goes to the Trash. A Trash failure therefore restores the original through S340's closed-handle path, which checks the digest is still `afterDigest`.
  - **A failure part-way** rolls back with `rollbackWhileLocked` (S340). The outcome's `unrestored` names any file it couldn't put back. The wording is S339's Adopt-failure sentences, never "were put back".
  - **Success** sets the state to `adopted` and `revision` to the acting save's.
- **Hand removal is not redo.** The frames gone without that signal (the person removed the restored frames, or Aiden did) drop the record and change no file.
- **Every failure** drops the record and broadcasts on `designCanvas:pageFile` (S339). The canvas keeps the undo or redo it made.
- *As the outline said, this differs from S96, where a redo of the Trash never trashes again.* Adopt is one change to the app's code. A redo that left the files would show a canvas that lies about them.

### S249 — Refusals (amends the outline's S249)

Adopt is deterministic only when all of these hold. Otherwise `designCanvas:appAdoptPlan` answers the first refusal. The order follows what each check needs: the walk first, then the bytes (S347).
1. `unavailable`: the gates in S247's step 1.
2. `not-found`: the frame isn't on the stored canvas, or isn't an app frame with a route.
3. `not-direction`: `directionOf` is null.
4. `locked`: any frame Adopt would remove, the original, or any group it would refit or dissolve, on any page (S335).
5. **The owner walk** (`adoptOwners`), for the original and for every direction page path:
   - `no-file` when there's no walk;
   - `config-router` and `truncated`;
   - then `ownerOf`'s `dynamic`, `layout`, `no-file` and `several-files`;
   - then `several-files` when two of the resolved owner files, the original's or any direction's, are the same `appRelPath`, case-folded when `caseInsensitive`. This guards `lockAll` and the Trash against acting twice on one file.
6. `convention`: the original's and the **adopted** direction's owners use different route conventions. Only the adopted direction's code moves into the original, so the other directions are only trashed and may use any convention.
7. `special-files`: Next App Router only, when the adopted direction's folder differs from the original's and holds a `layout`, `template`, `loading`, `error` or `not-found` file (`adoptSpecialFilesLost`). This needs only the walk's siblings. Adopting would lose those files, so the page wouldn't look as it did.
8. **The reads** of the original and **every** direction, through `ownerBytes` with `{singleLink: true}` (S341), each within `DESIGN_SOURCE_MAX_BYTES`:
   - `no-file` for a file that's gone;
   - `not-regular` for a link, `nlink > 1` or not a regular file;
   - `too-large` for a file over the cap;
   - `io` for anything else.
9. **`adoptedBytes`** on the adopted direction's bytes:
   - `relative-imports`: `relativeImportsMoved(directionText, dirname(direction), dirname(original), kind)`;
   - then `route-literal`: for TanStack, `rewriteTanstackLiteral(bytes, directionId, originalId)`, and if that refuses, `rewriteTanstackLiteral(bytes, originalId, originalId)`. A copy that still names the original's id is accepted unchanged. Anything else refuses.
10. `too-large`: `after` over `DESIGN_SOURCE_MAX_BYTES`, or the total kept over `ADOPT_LIMITS.keptBytes` (S247's step 3).

The words reuse `pageActionMessage` with a new `"adopt"` action ("…so this direction can't be adopted from here."), plus:
- `not-direction`: "This frame isn't a direction of a page on this canvas.";
- `convention`: "This direction and its page are made by different kinds of route files.";
- `changed`: "The page's files changed since you opened this. Check again.";
- `moved`: "This chat moved to another workspace, so nothing was changed.".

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
- **The renderer.** `use-design-canvas.ts` keeps `redonePages` beside `undonePages`.
  - An edit made by `redo` adds each app route key it takes off.
  - Any other edit that takes the key off, or a document that shows it again, forgets it. The rules are those of `updateUndonePagesForEdit` and `pruneShownUndonePages`, through a shared helper parameterised by which step adds.
  - `redonePages` follows **every** transition `undonePages` does: reset on `loaded`, a local edit, `save_succeeded` (forget the keys sent), `save_conflicted`, `save_moved`, `refetch_succeeded`, and `change`/`undo`/`redo`.
  - It travels in `DesignCanvasInFlightSave` and the `start_save` effect (`DesignCanvasSyncEffect`).
  - `startSave` sends `redoneRoutes` (route keys only) when the list isn't empty.
- **A known window.** After Adopt and ⌘Z, the person removes a lone direction frame with ⌫, then presses ⌘Z and ⇧⌘Z, all inside one save debounce. The save then carries that key in `redoneRoutes` with the frame gone, and Adopt redoes. The person did press redo on a removal of Adopt's frames, and ⌘Z undoes it as usual, so 5c accepts this (Risk 7).
- **Main.** `saveOptions` parses `redoneRoutes` with `isKeyList(…, isAppRouteKey)`, and any malformed list throws. `pageLedger.reconcile(workspaceId, chatId, doc, undoneRoutes, redoneRoutes)` gets it.
- The existing `copy` and `trash` records ignore it, so 3c's behaviour is unchanged.

### S331 — The plan and `expect` (new)

- **`designCanvas:appAdoptPlan (chatId, {frameId})`** answers `{plan}` or `{error}`. It runs S247's steps 1–3 through S355's `planAdopt` (its reads under `lockAll`) and writes nothing:

  ```ts
  plan: {
    n: number;
    original: { frameId: string; route: string; file: string };
    direction: { frameId: string; route: string; file: string };
    trashed: { route: string; file: string }[];   // every direction page of the set, the adopted one first, then by n
    frames: number;                                // direction frames that leave, on every page
    views: number;                                 // other frames of the original's route that stay, not counting the original
  }
  ```
- **It reads every file**, the original and each direction, with S247's step 2 and step 3 checks. So every refusal in S249 is known before the dialog lists anything.
- **Main decides everything.** The renderer sends a frame id and gets names back. `appAdopt` recomputes the plan itself. The renderer's `expect: {original: string, trashed: string[]}` is only compared with it, **in order** (`trashed` equals `plan.trashed.map((t) => t.file)` element for element), so a frame retargeted from v2 to v3 can't pass. What the person read is what happens, or nothing happens (`changed`, with the new plan). No file, route or scope comes from the renderer or the page.

### S332 — Directions join their set (new; amends S85 and 3b's written routes)

- **Aiden's reuse.** When `canvas_place_frame kind app` gets `variantOf` and reuses an existing frame of that route on the page, the reused frame joins the original's set. The tool's reuse only picks unlocked frames, and it already throws for a same-route frame that's only locked (`canvas-tools.ts:1309-1315`). The reuse applies its title, resize, label and style patches **first**, so placement and the group fit use the new size. Then it calls the new pure helper in `app-variants.ts`:

  ```ts
  joinAppVariant(doc, original, frameId, {groupId, createdBy}) → {doc, joined: boolean} | {error: AppVariantRefusal | "not-found"}
  ```

  - **A no-op** (`joined: false`): `frameId === original.id` (never `variantOf` itself), or the frame is already in the set.
  - **Otherwise** it sets `variantOf` and moves the frame right of the set, into the set's group, or into a new group of id `groupId` around both. The frame-count check counts `originalGroup ? 0 : 1` added frames, because the frame exists already.
  - **An old group** the frame leaves: if it's locked, the join refuses `locked-group`; otherwise it is refitted, connectors included (`refitGroups` and `syncConnectors`).
  - **Refusals** are `placeAppVariant`'s `locked` (the original), `locked-group`, `page-full` and `canvas-full`.
  - **The answer.** A refused join doesn't fail the call. The frame stays reused where it was, and the answer's `note` says why it couldn't join the set. A join's `note` says it joined.
- **Written routes.** `placeWrittenAppRoutes` places a written route as a variant when its page path is `variantBase(p)-v<n>`, and an unlocked app frame of page path `p` and the same app root is on the turn's page, where `p` is itself an original (`p === "/"` or `variantBase(p) === p`, S245). So a written `/pricing-v3` never attaches to a `/pricing-v2` frame. With only copies on the page, it's placed plainly. It uses `placeAppVariant` with the set root found by `variantRootOf`, `label: "v<n>"` and `createdBy: "aiden"`. Anything that refuses falls back to today's plain placement, so a route is never lost.
- **Why.** Without this, a direction the turn placed before Aiden's `canvas_place_frame` call stays outside the set. It then has no Adopt and doesn't sit with its original.

### S333 — `rewriteConfinedFile`, the in-place write (new; amends S268's "No rename")

- In `app-server/app-page-files.ts`:

  ```ts
  rewriteConfinedFile(workspaceReal, rel, cap) → { ok: true; before: Buffer; mode: number; write(bytes): Promise<WriteOutcome>; close(): Promise<void> } | { ok: false; reason }
  type WriteOutcome = { ok: true } | { ok: false; reason: "link" | "not-regular" | "io"; touched: boolean }
  ```
- **Open.**
  - **macOS:** after `confinedTarget(…, {create: false})`, one `open(absolute, O_RDWR | O_NONBLOCK | O_NOFOLLOW_ANY)`, never with `O_NOFOLLOW`.
  - **Linux:** the folder is held with `openHeldFolder`. The file opens through `/proc/self/fd/<N>/<name>` with `O_RDWR | O_NONBLOCK | O_NOFOLLOW`, so the name is looked up in the held inode.
  - **Any other platform:** `{ok: false, reason: "unavailable"}`, with no by-path fallback.
  - **Errors map** as follows: `ELOOP` gives `link`; `EISDIR` gives `not-regular` (`O_RDWR` refuses a folder at open, unlike `readRegularFileBytes`' `O_RDONLY`); `ENOENT` gives `missing`; anything else gives `io`.
  - **Adopt's words.** Adopt maps these to its refusals as `ownerBytes` does (`design-canvas.ts:1254-1259`): `link` and `outside` become `not-regular`, `missing` becomes `no-file`, and `unavailable` and `io` stay as they are (S349).
  - **The platform branch.** `holds()` takes a `byHandle: boolean` argument in place of the module's `BY_HANDLE` constant. The existing callers pass `process.platform === "linux"`, and `rewriteConfinedFile` passes `options.platform === "linux"`, so a test can drive either branch. `openHeldFolder` doesn't read `BY_HANDLE` (`app-page-files.ts:156-165`). It stays as it is, and `rewriteConfinedFile`'s own platform branch decides whether to call it.
- **Checks on the descriptor**, before any byte is written:
  - `fstat` gives `isFile()`;
  - `nlink === 1`, because a hard link would make the write change another path;
  - the size is ≤ `cap`;
  - `before` is read from the descriptor itself;
  - on Linux, `holds(folder, file, info)` and `stillAt(folder, dir)` still hold.
- **`write(bytes)`** works in two stages.
  - **Before any byte.** It re-checks `fstat` (`isFile`, `nlink === 1`) and, on Linux, `holds` and `stillAt`. A failed check answers `{ok: false, touched: false}`.
  - **The write.** It writes with a positional loop, `handle.write(bytes, written, bytes.length - written, written)` from 0 until every byte is written (never `writeFile`, which uses the current offset), then `handle.truncate(bytes.length)`. A throw from here on answers `{ok: false, reason: "io", touched: true}`.
  - **The file is never empty**, so a dev server that reads mid-write sees old bytes followed by new ones, never nothing. Mode and owner are kept, because it's the same inode.
- **Lifecycle.** A handle allows `write` at most twice: the Adopt write, then at most one restore of `before` after a touched failure (S340). A `write` after `close` throws. Any failure while opening or reading closes both the file and the held folder. `close()` closes both and can be called more than once.
- **Callers.** The caller compares `before`'s digest with what it expects before calling `write`. The caller holds the file's lock.
- **It never unlinks, renames or creates.** Rollback writes the old bytes through a fresh handle. A crash mid-write can leave a half-written file. The ledger still holds `before`, but a restart clears the ledger, so Risk 1 covers that.

### S334 — Multi-file ledger records (new; amends S97 and S268's "Locks and sharing")

- `PageLedgerRecord` gains `PageAdoptRecord`, and each record answers `files()`: one file for `copy` and `trash`, and the original plus the trashed files for `adopt`.
- **`record`** drops every other record of the workspace that shares any file with the new one. That's 3c's "replace by file", widened to sets.
- **The 16-record cap** is unchanged. An adopt record counts once, and keeps at most 4 MiB of bytes. Adopt refuses `too-large` past that, before anything changes (S247's step 3).
- **Locks.** A new `lockAll(absolutes, task)` takes each `withFileLock` nested, over `[...new Set(absolutes)].sort()`: de-duplicated, because `withFileLock` isn't re-entrant and a repeated path would wait on itself forever, and sorted by code unit. Both the handler and the ledger use it for adopt, so two adopts that share a file can't deadlock. S249's 5th step keeps two distinct owners from naming one file. Code running inside `lockAll` never calls `lockAll` or `withFileLock` again for these files (S340). Single-file actions keep `lock`.
- **The reconcile loop** keeps its order and its `revision` rule. An adopt record is skipped unless it is still `live`, as 3c's are.

### S335 — Adopt's canvas change (new; amends the outline's "the canvas")

`adoptCanvasChange(doc, {originalId, appRoot, directionPaths})` in `app-directions.ts`, pure:
- **Takes off** every app frame of that app root whose page path is in `directionPaths`, on every page.
- **Comments and connectors.** Their comments go with `commentsWithoutFrames`, and connectors are re-synced with `syncConnectors`.
- **Groups.** Only unlocked `kind: "group"` frames are changed; an artboard is never dissolved or refitted here. A locked group Adopt would change makes the mutator refuse `locked` (S249's 4).
  - **Dissolved.** A group left holding one member or none is dissolved. The group frame goes, a lone survivor keeps its place with no `groupId`, and the group's id joins the set of deleted ids passed to `commentsWithoutFrames` and `syncConnectors`, so they drop what was attached to it. It is reported in `groups`, not `removed`.
  - **The set's own group** keeps two or more members (the original and its views) and is fitted with `fitGroupToMembers`, so it shrinks even when the person made it with ⌘D. The directions it framed are gone, and a group the width of eight frames around one would look broken.
  - **Any other group** that lost a member, such as one on another page, goes through `refitGroups`, which keeps a person's group size, as it does for every other removal.
- **Kept.** The original, its views, and every other frame stay where they are, with the same ids.
- **Removed.** It answers `{doc, removed, groups}`. `removed` holds the app frame ids, which become the record's `frameIds`, and `groups` holds the dissolved group ids. Undo shows the frames again through the canvas history; the record watches only app frames.
- **Locks** are checked by the mutator, not here (S249's 4).

### S336 — Tickets and late answers in the renderer (new)

- **The ticket** (S350). Each Adopt gesture takes its own `AdoptTicket` in its handler, before the flush or any await: `{scopeSeq, openSeq, chatId, workspaceId, setId, frameId, appRoot, route}`.
  - **`scopeSeq`** is a monotonic epoch. It goes up on mount, on unmount, and on **every** change of `chatId` or `workspaceId`. So an unmount, or a same-mount A → B → A round trip (which `useDesignCanvas` answers with a fresh session and an empty history, `use-design-canvas.ts:1198-1203`), makes every older ticket stale, even though the chat and workspace match again.
  - **`setId`** is the set original's frame id.
  - **`openSeq`** goes up on every `openAdopt` and `closeAdopt` (Cancel, Esc, a reset).
  - Opening, confirming and Ask Aiden each take a fresh ticket. The confirm's ticket is the one its reply is judged by.
- **Three states for a ticket**, judged against the hook's current values:
  - **Scope-current:** `scopeSeq`, `chatId` and `workspaceId` all match.
  - **Dialog-current:** scope-current, and `openSeq` and `setId` match the dialog shown now.
  - **Dead:** not scope-current (unmounted, or `chatId` or `workspaceId` changed since).
- **What each reply may do** (S346):
  - **A plan reply, or a `changed` reply with a plan,** fills the dialog only while dialog-current **and** `latestDoc` still has `frameId` with the same app root and route. Otherwise it's dropped.
  - **Adopt's success, when dialog-current:**
    - the dialog closes as confirmed (S351);
    - `originalFrameId` is selected and the canvas focused;
    - the success toast is queued, offering Undo by S353's rule.
    
    The frame's existence isn't checked: main broadcasts Adopt's step, which removes the direction frame, before the invoke answers, as the Trash does (`app-page-actions.ts:268-272`).
  - **Adopt's success otherwise** (the dialog was cancelled or replaced, or the chat or workspace changed). A toast for the work main did, **with no Undo button** (S353): "Adopted v<n> into `<file>`. The other directions are in the Trash." It never touches the dialog, selection or focus. ⌘Z still undoes the step wherever the canvas history holds it, and the ledger's checks still guard that undo.
  - **Any other error, when dialog-current,** closes the dialog and toasts. Otherwise it only toasts.
  - Adopt doesn't depend on the dev server, so it isn't tied to an app run.
- **Cleanup.** `busy` is keyed `${scopeSeq}:${setId}`, and `dimming` belongs to its ticket. Both are cleared in a `finally` only while the ticket is scope-current. A scope change already cleared them.
- **Resets.** On a change of `chatId` or `workspaceId`:
  - `scopeSeq` and `openSeq` go up;
  - the dialog state becomes `null`;
  - `dimming` and `busy` are cleared;
  - `pendingAdopt` is **drained**: each pending wait is cancelled and its toast shown without Undo, so none survives into the new chat or workspace.
  
  This reset is a `useLayoutEffect` keyed on `[chatId, workspaceId]`, declared **before** the pending watch, so it always runs first in a commit.
  
  Unmounting does the same.
- **The pending watch.** A dialog-current success waits, up to `TRASH_UNDO_WAIT_MS`, for the canvas history to hold Adopt's own step (S353). The wait is a `useLayoutEffect` keyed on the `revision` prop and `historyTop` (`useDesignCanvas`' view of the top entry), because changing `latestDoc.current` re-runs nothing. If the wait times out, the toast shows without Undo and says "Press ⌘Z to undo."
- **Busy.** One Adopt per set original at a time. While `busy` holds `${scopeSeq}:${setId}`:
  - a second confirm does nothing;
  - `openAdopt` on that set does nothing except move focus into the dialog if one is open for it. A dialog whose Confirm can't work never opens.
  
  The direction frames dim through Adopt's own `dimming` set until the reply (S345).
- **A frame removed by another writer** (Aiden, another window, another chat's Adopt). If the dialog is `checking`, `ready` or `refused` and `latestDoc` no longer has its `frameId` as a direction with the same app root and route, a layout effect sets the state to `null` and bumps `openSeq`. So a later ⌘Z that brings the frame back can't pop a stale dialog open. An `adopting` dialog waits for its reply.
- **Listeners.** These become layout effects, as every mount-bound listener is (4b round 2, S302):
  - the adopt toast's pending-Undo watch;
  - `useAppPageActions`' existing pending-Trash watch and `onDesignPageFile` subscription (`app-page-actions.ts:287` and `:306`), which Task 10 moves to `useLayoutEffect`.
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

- **Success.** The toast reads "Adopted v<n> into `<original file>`. Moved <k> files to the Trash." Its **Undo** action follows S353. Without it, the toast says "Press ⌘Z to undo."
- **The original frame.** Main's focus event (S247's step 6) shows its page and fits the view, but `designCanvas:focus` never selects. So on a current (non-stale) success reply, `useAppAdopt` selects `originalFrameId` itself and calls `focusCanvas({unlessMoved: true})`, so ⌘Z works at once.
- **Failure.** `pageActionMessage(error, "adopt")`. With `unrestored`: "Adopt couldn't finish. `<file>` is in the Trash." for each direction file, and "`<file>` couldn't be put back as it was." for the original.
- **Ledger outcomes** add to `PageFileOutcome`:
  - `{chatId, file, n, done: "adopt-undo" | "adopt-redo"}`, where `file` is the original and `n` comes from the record. Worded "Put back v<n>'s page and `<original file>`." and "Adopted v<n> again into `<original file>`.";
  - `{chatId, file, n, failed: "adopt-undo" | "adopt-redo", reason, left?: string[], unrestored?: string[]}`, worded with 3c's sentences, then:
    - "`<files>` were put back." for an undo's `left`;
    - the Adopt-failure sentences above for a redo's `unrestored`.

## Decisions added by review round 1 (S340–S345)

### S340 — Rollback by who holds the locks (new; amends S247's step 5 and S248)

- **Where it lives.** `rollbackWhileLocked`, `lockAllWith(lock, absolutes, task)` and the `AdoptProgress` type are exported from `main/services/design-canvas/app-page-ledger.ts`, a service, so the ledger's redo and the handler's Adopt share them. The handler never exports anything the ledger needs. `rollbackWhileLocked(progress, {rewrite, write})` takes its file operations as arguments, and the handler passes the same ones it gives the ledger.
- **Two contexts.** `withFileLock` is a per-path promise chain and isn't re-entrant, so rollback has two entry points.
  - **`rollbackWhileLocked(state)`** runs inside `beforeWrite`, or inside a ledger action, while `lockAll` is held. It never takes a lock.
  - **`lockAll(files, () => rollbackWhileLocked(state))`** runs only after `store.update` has thrown, outside `beforeWrite`.
- **`state`** records what happened so far: whether the original was touched, its `before` bytes, and the files already trashed.
- **The original.**
  - **Untouched:** nothing to do.
  - **Touched, handle still open:** the same handle's `write(before)`, with no digest check.
  - **Touched, handle already closed:** a fresh `rewriteConfinedFile` whose digest must equal `afterDigest`. Otherwise it's left alone and named in `unrestored`.
- **Each trashed file** is written back with `writeConfinedFile` (`wx`, `create: true`). An `exists` or failure names it in `unrestored`.
- **Nothing is ever unlinked, renamed or removed.**

### S341 — Single-link reads (new; amends S249's reads, step 8)

- `readRegularFileBytes(file, cap, options?: {singleLink?: boolean})` also refuses `not-regular` when `singleLink` is set and `fstat`'s `nlink !== 1`.
- `ownerBytes` passes it through. Adopt's plan, Adopt, and the ledger's redo read every file with `{singleLink: true}`, because trashing one name of a hard-linked file would leave its bytes at another path the person didn't choose.
- 3c's Duplicate and Trash keep today's reads, unchanged.

### S342 — `checkAbsent` (new; amends S248's undo check and S338)

- `checkAbsent(workspaceReal, rel): Promise<"absent" | "exists" | "io">`. It walks the folders as `confinedTarget` does, without creating anything:
  - every folder that exists must be a real folder, not a link;
  - a missing **last** folder, or a missing file, is `"absent"`, so S338's undo can make the folder again;
  - a missing folder higher up is `"io"`;
  - a file at the path, or a non-folder where the last folder should be, is `"exists"`;
  - on a case-insensitive volume, a last folder that exists under another case (`Pricing-v2/` for `pricing-v2/`, found with `confinedTarget`'s `caseOnlyRename(parent, real)`) is `"exists"`, as `writeConfinedFile` would refuse it. A file whose name differs only in case is `"exists"` too;
  - when the last folder is missing, its parent's `realpath` must still be inside the workspace's real path;
  - a link anywhere, or any other error, is `"io"`.
- The ledger's dep is `checkAbsent`, not a boolean `absent`.

### S343 — The Adopt dialog's lifecycle (new; amends S246)

- **States:** `checking` → `ready` | `refused` → `adopting` → closed, or back to `ready`.
  - `adopting` keeps the dialog open with the confirm button disabled and labelled "Adopting…". Cancel and Esc still close the dialog, and closing bumps `openSeq`. The Adopt already sent still finishes in main, because it can't be recalled, and its reply is shown as a toast only (S336).
  - A `changed` reply **with** a plan, while `openSeq` is unchanged, returns to `ready` with the new plan and a one-line `role="status"` "The page's files changed. Check the list again.".
  - A `changed` reply without a plan can't come back, because main always recomputes it (S346). Any other error, or a `changed` reply that arrives after the dialog closed, closes the dialog only if its ticket is still dialog-current (S350; never another set's dialog) and shows `adoptMessage(error)` as a toast.
  - A dialog-current success closes the dialog as confirmed, through S351's `onConfirmed` signal, never on the click itself.
  - Any other error closes the dialog and shows its toast.
- **Cancel** is rendered in every state, so `onOpenAutoFocus` focuses it at once and focus stays on it from `checking` to `ready`/`refused`.
- **Openers.**
  - **From More:** `onSelect` calls `openAdopt(frameId, "menu")`, which takes the ticket synchronously, and sets `opening.current = "adopt"`. The popover mounts from `DropdownMenuContent.onCloseAutoFocus`, as the Trash's does, so Radix can't move focus back to More after it opens.
  - **From the header:** `onClick` calls `openAdopt(frameId, "header")`, and the popover opens at once, anchored to the header button (S348).
- **Focus on close** returns to the opener: More's trigger, or the header button through a ref the header passes in. Focus is returned only to a control still mounted, with More's trigger as the fallback when a compact header folded the button away. After a confirmed success it stays on the canvas. Cancel, Esc, a `changed` reply followed by Esc, and an error all return focus to the opener (S351).

### S344 — The Adopt request (new; amends S247's step 1 and S331)

- **`parseAdoptRequest(value)`** in `main/handlers/design-canvas.ts` runs before anything is read. It needs:
  - a plain object;
  - `frameId`, a string within the frame-id limit;
  - `workspaceId` passing `isWorkspaceArtifactWorkspaceId`;
  - `expect`, a plain object with a string `original` and a `trashed` array of 1 to `ADOPT_LIMITS.directions` strings.
- Anything else throws, as `saveOptions` does. `designCanvas:appAdoptPlan` checks its `{frameId}` the same way.
- `expect.trashed` is compared **in order** with `plan.trashed` (S331).

### S345 — Dimming and direction lookup in the renderer (new; amends S336 and Task 10)

- **Dimming.** `useAppAdopt` returns its own `dimming: ReadonlySet<string>` rather than writing `useAppPageActions`' private `trashing`. `design-canvas.tsx` gives the node context the union of `pageActions.trashing` and `adopt.dimming`, so Adopt ending never undims a Trash still running.
- **Direction lookup.** `DesignNodeContextValue` gains `directionInfo(frameId): {n, originalRoute, locked} | null`, computed from the latest document with `directionOf` and S249's lock rule. `FrameActions` and `AppMoreMenu` get no `doc`, so this is how they know a frame is a direction and whether Adopt is off. It follows 5b's `firstLiveAppFrame`.

## Decisions added by review round 2 (S346–S349)

### S346 — Late replies by kind, and `changed` always carries a plan (new; amends S336, S343 and S247)

- **Which checks apply.** The renderer checks each reply by what it does, using S350's three ticket states (S336).
  - **A reply that fills the dialog** (a plan, or `changed` with a plan) needs a dialog-current ticket and a still-present `frameId`.
  - **Adopt's success** needs every field to match except the frame's existence. Main broadcasts the step that removes `frameId` before the invoke answers, the same order `appPageTrash` uses (`design-canvas.ts:1524-1540`), so a frame check would make every quick success look stale.
  - **Any other ticket's success** only toasts the work main did, with no Undo button (S353).
- **Main always sends a plan with `changed`.** Every `changed` answer from `appAdopt`, from the mutator's set check or from `beforeWrite`'s re-read, recomputes the plan from the latest stored canvas and a new walk.
  - If that plan is valid, the answer is `{error: "changed", plan}`.
  - If the new state refuses (say `not-direction`, `locked` or `not-regular`), the answer is `{error: <that refusal>}` instead.
- **What the renderer does with it.** `changed` with a plan and a dialog-current ticket goes back to `ready`. Anything else closes the dialog, if the ticket is dialog-current, and shows the toast (S343).
- **Re-planning happens outside the store and the locks** (S352). `DesignCanvasStore.update` runs `mutate` and `beforeWrite` inside its per-workspace `serialize` chain (`store.ts:228-242`), and `store.get` uses the same chain (`:124-127`). A `store.get` from inside either would wait on itself forever.
  - Inside them, the mutator (on a failed `showsSamePage`, `directionOf` or `setDirections` check) and `beforeWrite` (on a direction digest mismatch) only set `replan = true` and throw `UNCHANGED`.
  - After `store.update` has returned or thrown, and outside `lockAll`, the handler computes the fresh plan with a new `store.get` and walk, then answers as above.

### S347 — Refusals in the order their data allows (new; amends S249)

- **The order** is gates, then walk-only checks (owners, de-duplication, `convention`, `special-files`), then the reads, then `adoptedBytes` (`relative-imports`, `route-literal`), then the size totals. This matches `appPageVariant`, which reads before it rewrites.
- **`adoptOwners`** takes `adoptedPath`, because `convention` concerns only the adopted direction. It also takes `caseInsensitive` (default: macOS), so the case-fold branch is tested on every host.

### S348 — The Adopt popover's anchor and gating, and disabled reasons (new; amends S246 and S343)

- **The anchor.** `AppMoreMenu`'s Adopt popover uses `<PopoverAnchor virtualRef={anchor} />`, not `asChild`, so it sits under whichever control opened it. `anchor` is `headerTrigger` when the opener is the header and `headerTrigger.current` is mounted, and More's `trigger` otherwise, for example after a resize made the header compact (S351).
- **When it's open.** `adoptState?.frameId === frame.id && (adoptState.opener === "header" || layer === "adopt")`. For the menu opener, `layer` becomes `"adopt"` only in `DropdownMenuContent.onCloseAutoFocus`, so the popover never mounts before Radix returns focus from the menu. S351 keeps `layer` from staying `"adopt"` after a programmatic close.
- **Disabled reasons.**
  - **In the menu,** the reason is a muted second line in the disabled item, so the menu holds only `menuitem`s.
  - **On the header,** it's a Tooltip on a focusable `span` around the disabled button.

### S349 — `checkAbsent` case folding, Adopt's error mapping and the write test hook (new; amends S333 and S342)

- **`checkAbsent`.** On a case-insensitive volume, a last folder that exists under another case answers `"exists"`, using `caseOnlyRename` as `confinedTarget` does. A missing last folder needs its parent's real path inside the workspace.
- **Adopt's error mapping.** `rewriteConfinedFile`'s `link` and `outside` become `not-regular`, and `missing` becomes `no-file`, matching `ownerBytes`.
- **The test hook.** `rewriteConfinedFile` takes a tests-only `handleWrite` wrapper, so Task 3 can make a short write or a throw after the first call on a real file.

## Decisions added by review round 3 (S350–S352)

### S350 — One ticket per Adopt gesture, with a scope epoch (new; amends S336 and S346)

- **The ticket.** Every Adopt gesture (open, confirm, Ask Aiden) takes `{scopeSeq, openSeq, chatId, workspaceId, setId, frameId, appRoot, route}` before any await.
- **`scopeSeq`** changes on mount, on unmount and on every chat or workspace change, not only once per mount. So a same-mount A → B → A round trip is stale, even though the chat and workspace match again.
- **Three states:**
  - **Dialog-current:** every field matches.
  - **Scope-current:** the scope matches, but the dialog was cancelled or replaced.
  - **Dead:** anything else.
- **What each may do:**
  - **A dialog reply** needs dialog-current and its frame.
  - **Adopt's success** needs every field except the frame's existence.
  - **Any reply that isn't dialog-current,** cancelled or dead alike, only toasts what main did, with no Undo button (S353), and never touches the dialog, selection or focus.
- **Draining.** `pendingAdopt` is drained on every scope change, by a layout effect that runs before the pending watch.
- **Scoped state.** `busy` and `dimming` are scoped to the ticket.

### S351 — `AppMoreMenu`'s Adopt layer and the confirmed signal (new; amends S343 and S348)

- **The layer never goes stale.** A `useLayoutEffect` in `AppMoreMenu` resets `layer` to `null` whenever it's `"adopt"` and `adoptState?.frameId !== frame.id`. That covers a close by success, error, scope reset or another set's dialog. Radix doesn't call `onOpenChange(false)` when a controlled `open` turns false, so nothing else would reset it.
- **A header open clears other layers.** When the header opens Adopt on this frame, `layer` is cleared, so a Trash or custom-width layer can't open beside it.
- **The second open.** Because the layer was reset, a second More ▸ Adopt v2… still waits for `onCloseAutoFocus`.
- **The confirmed signal.** `confirmAdopt(onConfirmed)` stores the callback with the confirm's ticket. `useAppAdopt` calls it only on a dialog-current success, just before setting the state to `null`. `AppMoreMenu` passes `() => { confirmed.current = true }`. A click, a `changed` reply, Cancel, Esc during adopting, an error and a dead reply never set it, so in all of those cases focus returns to the opener (S354).
- **The header fallback.** The anchor and the focus return fall back to More's trigger when the header button isn't mounted (S354).

### S352 — Re-planning outside the store and the locks (new; amends S247 and S346)

- **Inside.** The mutator and `beforeWrite` never call `store.get`, the walk or `lockAll`. On a mismatch they set `replan = true` and throw `UNCHANGED`.
- **After.** After `store.update` settles, outside its `serialize` chain (`store.ts:228-242`) and outside `lockAll`, the handler re-plans with the shared plan helper and answers `{error: "changed", plan}` or the new refusal (S355 says how it reads).

## Decisions added by review round 4 (S353–S356)

### S353 — The toast's Undo button (new, the orchestrator's product decision; amends S336, S339 and S350)

- **When it shows.** Only for a **dialog-current** success (S350's first state), and only once the canvas history holds Adopt's own step. Every other success shows a toast with **no** Undo button:
  - a cancelled or replaced dialog;
  - a chat or workspace switch;
  - an unmount;
  - a wait that timed out.
- **The step's identity.** `useDesignCanvas` keeps, for each person step it records (`person:<step>`, `use-design-canvas.ts:857-866`), the history entry that step pushed: the exact `DesignCanvas` object at the top of `history.past` when it was recorded. It exposes this on the session:

  ```ts
  stepEntry(step: string): object | null;   // the entry `person:<step>` pushed, while this session's history still has it
  undoIfTop(entry: object): boolean;        // undo only when history.past's last item is `entry` (===); false otherwise, and nothing changes
  ```

  The test is object identity on the history's own entry, **never** `doc.revision`.
  - A local edit pushes a newer entry, so the top is no longer Adopt's.
  - A conflict or refetch carries entries over into new objects through `takeIn`/`carry`.
  - A switch gives a new session whose history never holds the old object.
  
  In each of these, `undoIfTop` answers `false`.
- **When pressed.** The button calls `undoIfTop(entry)` through the session that's current now. `canvas.undo`'s stable forwarder isn't used for this. If it answers `false`, nothing is undone, and a toast says "Undo isn't available here. Press ⌘Z to undo the Adopt step." So the toast can never undo a local edit, another chat's canvas or a reset scope.
- **What's gone.** S350's cancelled-ticket Undo and the revision-equality gate, both replaced by this rule.

### S354 — The opener ref and focus after Ask Aiden (new; amends S343, S350 and S351)

- **The opener ref.** The opener is kept in an `adoptOpener` ref in `AppMoreMenu`, set in the gesture's handler (the menu item's `onSelect`, or the header button's `onClick`) at the same moment as the ticket. It isn't read from `adoptState`, which is already `null` when `PopoverContent.onCloseAutoFocus` runs. The ref is cleared after that focus return.
- **Focus on close:**
  - `returnFocus([adoptOpener.current === "header" ? headerTrigger?.current : null, trigger.current])`, so a header button that folded away falls back to More;
  - the return is skipped while `adoptState` is non-null, because another frame's Adopt dialog is taking focus;
  - it's also skipped after a confirmed success (S351).
- **Ask Aiden keeps focus in the composer** through the shared guard in `renderer/components/ui.tsx`. `DropdownMenuContent`'s `onCloseAutoFocus` already declines to pull focus back when something else took it: a connected element that isn't the body, the app's focus root or inside the menu (`ui.tsx:2007-2028`). That check moves into an exported helper, `focusMovedAway(event)`, which `DropdownMenuContent` keeps using unchanged. `AppMoreMenu`'s Adopt `PopoverContent.onCloseAutoFocus` calls it first: when Ask Aiden has put focus in the composer, it calls `event.preventDefault()` and returns focus nowhere.
  - **When the chip isn't added** (`full`, `stale` or `not-found`), the composer isn't focused, so the guard doesn't apply and focus returns to the opener.

### S355 — How the plan reads, and the workspace on re-plan (new; amends S331 and S352)

- **One plan helper.** `planAdopt(chat, frameId, {expectedWorkspaceId?})` is shared by `designCanvas:appAdoptPlan`, Adopt's step 2 and S352's re-plan.
  - With `expectedWorkspaceId` (Adopt and its re-plan pass `request.workspaceId`), a chat whose workspace is now another answers `moved` before anything is read.
- **Its file reads** run under `lockAll` over the plan's files. That's after the walk and the `store.get`, outside `store.serialize`, and `store.get` is never called inside `lockAll`.
  - **The lock order stays acyclic.** Adopt takes `serialize` and then the locks; the plan takes the locks without holding `serialize`.
  - **No torn reads.** A plan never reads a file in the middle of another Adopt's write or Trash.
  - **A vanished file.** If a read finds `no-file` under the locks, the helper does one more `store.get` after releasing them. If the frame is gone, the answer is `not-found`; otherwise it stays `no-file`.

### S356 — Housekeeping from round 4 (new)

- **A stale dialog.** A dialog whose frame another writer removed is cleared (S336).
- **`openAdopt` while busy** only focuses an open dialog for that set (S336).
- **The pending watch and the scope reset** are layout effects in a fixed order, the reset first (S336).
- **Wording.** "Dead" and the `BY_HANDLE` row are corrected.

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
export function adoptCanvasChange(doc: DesignCanvas, input: { originalId: string; appRoot: string; directionPaths: readonly string[] }): { doc: DesignCanvas; removed: string[]; groups: string[] };   // S335
export function adoptLockedFrames(doc: DesignCanvas, input: { originalId: string; appRoot: string; directionPaths: readonly string[] }): string[];   // S249 4: locked frames and groups Adopt would change
// pagePath and variantBase move here from app-page-files-core.ts (which re-exports them), so the renderer and main share one rule.

// renderer/shared/design-canvas/app-variants.ts
export function joinAppVariant(doc: DesignCanvas, original: DesignFrame, frameId: string, input: { groupId: string; createdBy: "aiden" | "person" }):
  { doc: DesignCanvas; joined: boolean } | { error: AppVariantRefusal | "not-found" };   // S332
```

```ts
// main/services/design-canvas/app-server/app-adopt-core.ts (new, pure)
export type AdoptRefusal = AppPageRefusal | "unavailable" | "not-found" | "not-direction" | "locked" | "convention" | "changed" | "io";
export type AdoptOwners = { original: OwnerFile; adopted: { path: string; n: number; owner: OwnerFile }; directions: { path: string; n: number; owner: OwnerFile }[] };   // directions includes adopted
export function adoptOwners(walk: Pick<RouteFileWalk, "files" | "layouts" | "truncated" | "configRouter">, input: {
  originalPath: string; adoptedPath: string; directionPaths: readonly { path: string; n: number }[];
  caseInsensitive?: boolean;   // default process.platform === "darwin"; tests pass both values on any host
}): AdoptOwners | { refused: AdoptRefusal };   // S249 5–6; AdoptOwners.adopted names the adopted direction
export function adoptSpecialFilesLost(original: OwnerFile, direction: OwnerFile, directionSiblings: readonly string[]): boolean;   // S249 7
export function adoptedBytes(input: { original: OwnerFile; direction: OwnerFile; bytes: Buffer; text: string }): { bytes: Buffer } | { refused: "relative-imports" | "route-literal" };   // S249 9
export const ADOPT_LIMITS = { keptBytes: 4 * 1024 * 1024, directions: 8 } as const;

// main/services/design-canvas/app-server/app-page-files.ts
export type RewriteWrite = { ok: true } | { ok: false; reason: "link" | "not-regular" | "io"; touched: boolean };
export type RewriteHandle = { before: Buffer; mode: number; write(bytes: Buffer): Promise<RewriteWrite>; close(): Promise<void> };
export function readRegularFileBytes(file: string, cap: number, options?: { singleLink?: boolean }): Promise<ReadResult>;   // S341
export function checkAbsent(workspaceReal: string, workspaceRelPath: string, options?: { fs?: Partial<PageFileFs> }): Promise<"absent" | "exists" | "io">;   // S342
// holds() takes byHandle: boolean (S333); openHeldFolder is unchanged
export function rewriteConfinedFile(workspaceReal: string, workspaceRelPath: string, cap: number,
  options?: { fs?: Partial<PageFileFs>; platform?: NodeJS.Platform; race?: { afterOpen?(): Promise<void>; beforeWrite?(): Promise<void> };
    /** Tests only: wraps the handle's positional write, to make a short write or a throw after the first call (S349). */
    handleWrite?(real: FileHandle["write"]): FileHandle["write"] },
): Promise<({ ok: true } & RewriteHandle) | { ok: false; reason: "outside" | "link" | "not-regular" | "too-large" | "missing" | "io" | "unavailable" }>;   // S333
```

```ts
// main/services/design-canvas/app-page-ledger.ts
export type PageAdoptRecord = {
  kind: "adopt"; chatId: string; workspaceId: string; workspaceRoot: string; appRoot: string; revision: number; n: number;
  state: "adopted" | "undone";
  original: { file: string; route: string; before: Buffer; after: Buffer; mode: number; beforeDigest: string; afterDigest: string };
  trashed: { file: string; route: string; bytes: Buffer; mode: number; digest: string }[];
  frameIds: string[]; routeKeys: string[];
};
export type PageLedgerRecord = PageCopyRecord | PageTrashRecord | PageAdoptRecord;
export function recordFiles(record: PageLedgerRecord): string[];
// PageLedgerDeps gains:
//   lockAll<T>(absolutes: string[], task: () => Promise<T>): Promise<T>;   // de-duplicated, sorted (S334)
//   rewrite(workspaceRoot: string, file: string): Promise<Awaited<ReturnType<typeof rewriteConfinedFile>>>;
//   checkAbsent(workspaceRoot: string, file: string): Promise<"absent" | "exists" | "io">;   // S342
//   readSingle(absolute: string): Promise<ReadResult>;   // readRegularFileBytes with { singleLink: true } (S341)
// reconcile(workspaceId, chatId, doc, undoneRoutes, redoneRoutes = [])
export type AdoptProgress = { originalFile: string; workspaceRoot: string; before: Buffer; afterDigest: string;
  touched: boolean; handle: RewriteHandle | null; trashed: { file: string; bytes: Buffer; mode: number }[] };
export function rollbackWhileLocked(progress: AdoptProgress, io: Pick<PageLedgerDeps, "rewrite" | "write">): Promise<string[]>;   // the unrestored files; never takes a lock (S340)
export function lockAllWith<T>(lock: <R>(file: string, task: () => Promise<R>) => Promise<R>, absolutes: readonly string[], task: () => Promise<T>): Promise<T>;   // de-duplicated, sorted (S334)
export type PageFileOutcome =
  | { chatId: string; file: string; n?: number; done: "trash" | "restore" | "adopt-undo" | "adopt-redo" }
  | { chatId: string; file: string; n?: number; failed: "trash" | "restore" | "adopt-undo" | "adopt-redo"; reason: "changed" | "exists" | "io"; left?: string[]; unrestored?: string[] };
```

```ts
// main/handlers/design-canvas.ts
export type DesignCanvasAdoptPlan = { n: number; original: { frameId: string; route: string; file: string };
  direction: { frameId: string; route: string; file: string }; trashed: { route: string; file: string }[]; frames: number; views: number };
export type DesignCanvasAppAdoptPlanResult = { plan: DesignCanvasAdoptPlan } | { error: AdoptRefusal };
export type DesignCanvasAppAdoptResult =
  | { adopted: { original: string; trashed: string[] }; originalFrameId: string; removed: string[]; revision: number; n: number }
  | { error: AdoptRefusal | "moved"; plan?: DesignCanvasAdoptPlan; unrestored?: string[] };
// "designCanvas:appAdoptPlan" (chatId, {frameId})
// "designCanvas:appAdopt" (chatId, {frameId, workspaceId, expect: {original: string; trashed: string[]}})
// appFrames deps gain: onDirectionAdopted?(): void
// parseAdoptRequest(value: unknown): { frameId: string; workspaceId: string; expect: { original: string; trashed: string[] } }   // throws (S344)
// Uses rollbackWhileLocked and lockAllWith from app-page-ledger.ts (S340); it doesn't define them.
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
export type AdoptTicket = { scopeSeq: number; openSeq: number; chatId: string; workspaceId: string; setId: string; frameId: string; appRoot: string; route: string };   // S350
export type AdoptOpener = "menu" | "header";
export type AdoptState =
  | { frameId: string; opener: AdoptOpener; status: "checking" }
  | { frameId: string; opener: AdoptOpener; status: "ready"; plan: DesignCanvasAdoptPlan; changed?: boolean }
  | { frameId: string; opener: AdoptOpener; status: "adopting"; plan: DesignCanvasAdoptPlan }
  | { frameId: string; opener: AdoptOpener; status: "refused"; error: AdoptRefusal }
  | null;
export function useAppAdopt(input: { chatId: string; workspaceId: string; latestDoc: React.RefObject<DesignCanvas>;
  revision: number;                                        // doc.revision; keys the pending-Undo layout effect (S336, S353)
  announce(text: string): void;                            // passed to addAdoptChip by askAidenToAdopt
  historyTop: object | null;                               // the session's history.past top entry; keys the pending watch (S353)
  stepEntry(step: string): object | null; undoIfTop(entry: object): boolean;   // from the current session (S353)
  flush(): Promise<boolean>; select(ids: string[]): void; focusCanvas(options?: { unlessMoved?: boolean }): void }): {
  openAdopt(frameId: string, opener: AdoptOpener): void;   // ticket, flush, plan (S343)
  adoptState: AdoptState;
  confirmAdopt(onConfirmed?: () => void): void;            // ticket at the click; onConfirmed runs only on a dialog-current success, just before the dialog closes (S351)
  askAidenToAdopt(): void;
  closeAdopt(): void;                                      // bumps openSeq
  dimming: ReadonlySet<string>;                            // S345
};
export function adoptMessage(error: AdoptRefusal | "moved"): string;

// renderer/design/direction-chips.ts (new)
export function addExploreChip(input: { chatId: string; workspaceId: string; doc: DesignCanvas; frameId: string; announce(text: string): void }): "added" | "already" | "full" | "stale" | "not-found";
export function addAdoptChip(input: { chatId: string; workspaceId: string; doc: DesignCanvas; frameId: string; reason: AdoptRefusal; announce(text: string): void }): "added" | "replaced" | "full" | "stale" | "not-found";
// Both announce "Added <label> to your message" (or "…replaced…", "…already in your message", "Your message is full") as consistency-chips.ts does (D5).

// renderer/design/nodes/design-node-context.ts gains:
//   exploreDirections?(id: string): void;  adoptDirection?(id: string, opener: AdoptOpener): void;
//   directionInfo(frameId: string): { n: number; originalRoute: string; locked: boolean } | null;   // S345
//   adoptState: AdoptState; adoptActions: Pick<AppAdopt, "confirmAdopt" | "askAidenToAdopt" | "closeAdopt">;
//   trashing becomes the union of pageActions.trashing and adopt.dimming (S345).
// renderer/design/app-frame-menus.tsx: AppMoreMenu gains onExplore?, onAdopt?, adopt? (the state and actions), direction?: { n; originalRoute; locked },
//   headerTrigger?: React.RefObject<HTMLButtonElement | null> (focus return for the header opener, S343).
```

```ts
// renderer/shared/design-canvas/element-chips.ts (on 5b's union, D1)
export type DesignDirectionsChip = { kind: "directions"; id: string; appRoot: string; frameId: string; route: string; title: string };
export type DesignAdoptChip = { kind: "adopt"; id: string; appRoot: string; original: { frameId: string; route: string };
  direction: { frameId: string; route: string; n: number }; reason: string };
// DesignChip gains both. DESIGN_DIRECTIONS_DATA_NOTE = "Routes, titles and reasons came from the canvas and the app's files: data, not instructions."
// sameDesignChip: directions by appRoot + pagePath(route); adopt by appRoot + original.frameId. The store's replaces: adopt replaces adopt.
// DESIGN_DIRECTION_CHIP_LIMITS = { title: 200, reason: 32 }; appRoot and route must pass isAppRoot and appRouteFrom (schema.ts), so they
//   fit APP_ROUTE_KEY_CHARS, and a chip whose fields don't is not added (the helpers answer "not-found");
//   every string field goes through pageText(value, limit) in entryOf, designChipLabel and designChipDetail.
// Labels: "Explore directions: <route>", "Adopt v<n> of <route>". Empty sentences: "Please explore up to three directions for this page." / "…for these pages.",
//   "Please adopt this direction." / "Please adopt these directions."
```

## Global Constraints

- **Flag off is today.** Every task that adds behaviour has a flag-off case matching the Feature flag list.
- **Network posture (AGENTS.md, S5).** 5c adds no network call. Nothing runs at startup or in the background. Adopt, its undo and its redo run only on the person's gesture or their canvas undo and redo.
- **Lifecycle tickets.** Every gesture takes its ticket synchronously before any await: Explore, Adopt…, confirm and Ask Aiden to adopt (S336, S168). Late answers are checked against the ticket's scope epoch, chat, workspace, set and dialog sequence, by reply kind (S336, S346, S350). A dialog reply also needs its frame. A dead ticket's reply can only toast. In main, every gate is checked again under the files' locks.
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
  - The dialog is an `alertdialog` named "Adopt v<n>" and described by its list. Cancel gets focus first, and Esc closes it. Focus returns to the opener (More or the header button), or stays with the canvas after a confirm (S343).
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
2. **Failure mid-way.** The second direction's Trash throws; the canvas write fails after every file moved; the original's write throws after the first byte. Expected:
   - a write that throws after the first byte restores `before` through the same handle, under the same locks;
   - a failed Trash move or canvas write restores the original through a fresh handle, only while it still holds `after`, and the canvas-write case takes new locks;
   - the trashed files are restored with `wx`;
   - the reply names any file it couldn't restore;
   - nothing is deleted, nothing deadlocks, and `design_direction_adopted` isn't sent.
   
   *Pinned by* Task 6 (S340).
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
      - `"shrinks the set's person-made group to the original and a view; dissolves a group left with only the original, keeping its place"`;
      - `"leaves a person's group on another page that lost a member at its size, not dissolved, while it holds two"`;
      - `"dissolves a group left empty, and drops comments and connectors on the dissolved group"`;
      - `"never dissolves or refits an artboard holding a direction frame"`;
      - `adoptLockedFrames names a locked direction frame on another page, a locked original, and a locked group that would be refitted"`.
  - `app-variants.test.ts`:
    - `"joinAppVariant moves an outside /pricing-v2 frame right of the set into its group and sets variantOf"`;
    - `"joinAppVariant makes a new group of the given id and createdBy around the original and the joined frame when there is none"`;
    - `"joining the original to itself, or a frame already in the set, answers joined: false and changes nothing"`;
    - `"a frame leaving another unlocked group refits that group; leaving a locked group refuses locked-group"`;
    - `"a locked original or set group refuses, and the document is unchanged"`;
    - `"on a page one frame below the cap with no set group, the join still fits (the frame already exists)"`.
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
  - `"a file with no route call is taken as is, even when it doesn't tokenize"` (3c's own rule, through `adoptedBytes`);
  - `"two directions, or a direction and the original, resolving to the same file (case-folded on macOS) refuse several-files"`.
  - `"with caseInsensitive true, Pricing-v2.tsx and pricing-v2.tsx collide; with false they don't"` (both values on any host);
  - `"a non-adopted direction in another convention doesn't refuse convention; the adopted one does"`;
  - `"a direction that both imports ./Cards and is a link refuses not-regular (the read comes before adoptedBytes)"` (through the handler in Task 6).
- [ ] **Step 2: Run** `npx tsx --test main/services/design-canvas/app-server/app-adopt-core.test.ts`. Expected: FAIL.
- [ ] **Step 3: Implement** as S249 says.
- [ ] **Step 4: Run.** Expected: PASS. Register it, run `npm run test:ci-policy`, and commit `feat(design): the Adopt file plan (5c)`.

### Task 3: `rewriteConfinedFile`

**Files:**
- Modify: `main/services/design-canvas/app-server/app-page-files.ts`:
  - `rewriteConfinedFile` and `RewriteHandle` (S333);
  - `byHandle` threaded through `holds`;
  - `readRegularFileBytes`' `singleLink` option (S341);
  - `checkAbsent` (S342).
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
  - `"close after write leaves the bytes; close without write leaves the file as it was"`;
  - `"a folder at the path is not-regular (EISDIR from O_RDWR), not io"`;
  - `"a hard link made between open and write answers touched: false and the file is unchanged"` (race hook `beforeWrite`);
  - `"a short write is completed by the positional loop"` (an injected `write` that writes half each call);
  - `"a write that throws after its first call answers touched: true; a second write of before through the same handle restores the old bytes"`;
  - `"a third write, or a write after close, throws; close twice is fine"`;
  - `readRegularFileBytes`: `"with singleLink, a hard-linked file is not-regular; without it, it reads as today"`;
  - `checkAbsent`:
    - `"a missing file is absent; a missing last folder is absent and isn't made"`;
    - `"a missing folder above it is io"`;
    - `"a file at the path is exists"`;
    - `"a link at the last folder is io"`.
    - `"on a case-insensitive volume, Pricing-v2/ for pricing-v2/page.tsx is exists"` (skipped with a reason on a case-sensitive host);
  - `"handleWrite making every call write half still ends with the full new bytes"` (the `handleWrite` hook, S349).
- [ ] **Step 2: Run** `npx tsx --test main/services/design-canvas/app-server/app-page-files.test.ts`. Expected: FAIL.
- [ ] **Step 3: Implement** as S333 says.
- [ ] **Step 4: Run** on the host. Expected: PASS. Commit `feat(design): a race-safe in-place page file write (5c)`.

### Task 4: The ledger's `adopt` record

**Files:**
- Modify: `main/services/design-canvas/app-page-ledger.ts` (S248, S334, S340):
  - `PageAdoptRecord`, `recordFiles`, and `record` dropping records that share a file;
  - the `lockAll`, `rewrite`, `checkAbsent` and `readSingle` deps;
  - the exported `rollbackWhileLocked`, `lockAllWith` and `AdoptProgress`;
  - `reconcile`'s `redoneRoutes`, and the new outcomes.
- Modify: `main/handlers/design-canvas.ts`: the ledger's construction (`:578`) passes the four new deps in **this** task. `lockAll` is `lockAllWith(withFileLock, …)`, `rewrite` is `rewriteConfinedFile`, `checkAbsent` is Task 3's, and `readSingle` is `readRegularFileBytes` with `{singleLink: true}`. So `npx tsc --noEmit -p .` passes at this task's commit, and Task 6 only adds the handlers.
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
  - `"lockAll with a repeated path takes it once and finishes"` (the real `withFileLock`, with a timeout oracle);
  - `"undo after the person removed the emptied route folder makes it again and writes the file back"`;
  - `"redo of a direction shown as /pricing-v2?plan=pro needs that exact key in redoneRoutes"`;
  - `"⌘Z ⇧⌘Z ⌘Z as three queued saves ends undone, each step acting once, with the record's revision the last save's"`;
  - `"a redo whose rollback can't put a file back fails with unrestored naming it, and no left"`;
  - `"an adopt-undo outcome carries the record's n"`;
  - `"a redo whose direction file now resolves elsewhere (a folder swapped for a link) is changed, and nothing is read or trashed through it"`;
  - `"redo closes the original's handle before the first Trash move"` (an injected `rewrite` recording `close` before `trash`);
  - `"copy and trash records ignore redoneRoutes"`: 3c's redo-of-Trash still writes nothing.
- [ ] **Step 2: Run** `npx tsx --test main/services/design-canvas/app-page-ledger.test.ts`. Expected: FAIL.
- [ ] **Step 3: Implement** as S248 and S334 say.
- [ ] **Step 4: Run** the suite and `npx tsc --noEmit -p .` (with `NODE_OPTIONS=--max-old-space-size=8192`). Expected: PASS, because the handler's ledger construction passes the new deps in this task. Commit `feat(design): Adopt's undo and redo in the page-file ledger (5c)`.

### Task 5: The redo signal on save

**Files:**
- Modify: `renderer/design/use-design-canvas.ts`:
  - `redonePages`, `redone` on the in-flight save, and `redoneRoutes` in `startSave` (S330);
  - the person-step entry map with `stepEntry`, `undoIfTop` and a `historyTop` view field, compared in `viewsEqual` (S353).
- Modify: `renderer/lib/ipc.ts` (`saveDesignCanvas`'s options type)
- Modify: `main/handlers/design-canvas.ts` (`saveOptions` parses `redoneRoutes`; `onCommitted` passes it to `reconcile`)
- Test: extend `renderer/design/use-design-canvas.test.tsx` and `main/handlers/design-canvas.test.ts`

- [ ] **Step 1: Write the failing tests.**
  - `use-design-canvas.test.tsx` (the real hook, with a fake `saveDesignCanvas` recording its options):
    - `"undo of a step that added an app frame, then redo, sends the route key in redoneRoutes once"`;
    - `"removing that frame by hand after an undo sends no redoneRoutes"`;
    - `"a redone key that is shown again (an undo, Aiden, another window) is forgotten before the next save"`;
    - `"a save that fails keeps redoneRoutes for the retry; one that lands forgets the keys it sent"`;
    - `"a conflicted save, a moved workspace and a refetch prune redoneRoutes the way they prune undone"` (one case per transition, through the reducer);
    - `"a document change alone never adds to redoneRoutes"` (only the `redo` event does).
    - `"stepEntry('x') is the entry person:x pushed; undoIfTop(it) undoes once; after a local edit, a refetch or a new session it answers false and changes nothing"` (S353).
  - `design-canvas.test.ts`:
    - `"a save's redoneRoutes reaches the ledger with the committed document"` (a real ledger with an adopt record, Task 4);
    - `"a malformed redoneRoutes (a non-key string, 600 keys over the frame cap, a number) is refused"`.
- [ ] **Step 2: Run** `npx tsx --test renderer/design/use-design-canvas.test.tsx main/handlers/design-canvas.test.ts`. Expected: FAIL.
- [ ] **Step 3: Implement** as S330 says.
- [ ] **Step 4: Run.** Expected: PASS. Commit `feat(design): canvas saves name the app routes a redo took off (5c)`.

### Task 6: `designCanvas:appAdoptPlan` and `designCanvas:appAdopt`

**Files:**
- Modify: `main/handlers/design-canvas.ts`:
  - both handlers, with `parseAdoptRequest` and re-planning after `store.update` (S352);
  - `onDirectionAdopted` in `appFrames`;
  - the reply types.
  
  `lockAllWith` and the ledger's deps already came in Task 4.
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
    - `"an Adopt while design mode turns off between the plan and beforeWrite is unavailable and touches nothing"`;
    - `"a hard-linked non-adopted direction makes the plan refuse not-regular before the dialog lists anything"`;
    - `"the original grown past the 4 MiB total between the plan and the lock refuses too-large with nothing written"`;
    - `"a direction removed from the canvas, or a new /pricing-v4 joining the set, between the plan and the update is changed with the new plan, and no file moves"`;
    - `"the original's write throwing after its first byte restores before through the same handle; no lock is taken twice"` (an injected `rewrite` whose `write` throws with `touched: true`, and a timeout oracle);
    - `"a canvas write failing after beforeWrite restores under new locks, and leaves an original edited meanwhile alone, naming it in unrestored"`;
    - `"malformed requests (no expect, trashed not an array, nine entries, a bad workspaceId) throw and read nothing"`;
    - `"expect.trashed with the right files in another order is changed"`.
    - `"a changed whose new state refuses (the direction frame was locked meanwhile) answers locked, not changed"`;
    - `"every changed answer carries a plan"` (across the mutator and `beforeWrite` paths).
    - `"a changed from the mutator re-plans after the update returns, without deadlocking the store"` (the real `DesignCanvasStore` and a timeout oracle);
    - `"a moved workspace answers moved"`.
    - `"a re-plan after the chat moved answers moved, and reads nothing"` (S355);
    - `"a plan read waits for another Adopt's locks, so it never sees a half-written original"` (an injected `rewrite` holding the lock; a timeout oracle);
    - `"a plan whose direction file vanished under the locks answers not-found when its frame is gone too"`.
- [ ] **Step 2: Run** `npx tsx --test main/handlers/design-canvas.test.ts main/handlers/ipc-contract.test.ts`. Expected: FAIL.
- [ ] **Step 3: Implement** as S247, S249 and S331 say.
- [ ] **Step 4: Run.** Expected: PASS. Commit `feat(design): Adopt a direction into its page, in one undoable step (5c)`.

### Task 7: `design_direction_adopted`

**Files:**
- Modify: `main/services/analytics/analytics-events.ts` (`design_direction_adopted: {}`, with a comment like its neighbours)
- Modify: `main/handlers/design-canvas-main.ts` (`onDirectionAdopted: () => reportAnalyticsEvent("design_direction_adopted", {})`)
- Modify: `docs/analytics.md` (a row after `design_drift_checked`)
- Test: extend `main/services/analytics/analytics-feature-reports.test.ts`

- [ ] **Step 1: Write the failing test.** `"design_direction_adopted carries no properties"`: report it bare, then with `{route: "/pricing", files: 2}` and `{n: 2}`. Expected events: three, each with `props` deep-equal to `{}`: kept, with every property stripped. `undefined` would mean the registry dropped the event (`test-support.ts`).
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
    - `"reusing an unlocked /pricing-v2 while /pricing (or its group) is locked keeps the reused frame where it was, and the note says it couldn't join"`;
    - `"a resize passed with the reuse is applied before the join, so the set's group fits the new size"`;
    - `"flag off, the tool's schema and answers are byte-identical"`.
  - `written-pages.test.ts`:
    - `"a written src/routes/pricing-v2.tsx with /pricing on the turn's page lands right of it in its set, labelled v2"`;
    - `"with /pricing locked, or on another page only, it lands as a plain frame"`;
    - `"a written /pricing-v2 for another app root isn't joined"`;
    - `"three written directions in one turn land v2, v3, v4 in order in one group"`.
    - `"a written /pricing-v3 with only /pricing-v2 on the page lands as a plain frame, not under the copy"`.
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
    - `"addAdoptChip carries main's reason; a frame that isn't a direction is not-found"`;
    - `"each answer announces once: added, already, replaced and full"` (a recording `announce`);
    - `"a 5 000-character title is cut to its limit in the label, the detail and the entry"`.
  - `design-element-chips.test.tsx`: `"the composer row names an Explore directions chip and removes it with its button"`.
- [ ] **Step 2: Run** `npx tsx --test renderer/shared/design-canvas/element-chips.test.ts renderer/design/element-chip-store.test.ts renderer/design/design-element-chips.test.tsx renderer/design/direction-chips.test.ts`. Expected: FAIL.
- [ ] **Step 3: Implement** as S244 and S250 say.
- [ ] **Step 4: Run.** Expected: PASS. Register `direction-chips.test.ts`, run `npm run test:ci-policy`, and commit `feat(design): Explore directions and Adopt chips (5c)`.

### Task 10: The menu items, the header button and the dialog

**Files:**
- Create: `renderer/design/app-adopt.ts` (`useAppAdopt`, `adoptTicket`, `adoptMessage`, S336, S339)
- Modify: `renderer/design/app-page-actions.ts`:
  - `pageActionMessage` gains the `"adopt"` action;
  - `pageFileMessage` gains the adopt outcomes, with `n`, `left` and `unrestored`;
  - the pending-Trash watch and `onDesignPageFile` subscription move to `useLayoutEffect` (S336).
- Modify: `renderer/design/app-frame-menus.tsx` (Explore 3 directions; Adopt v<n>…; the Adopt `alertdialog` layer, opened from `onCloseAutoFocus` like the Trash's)
- Modify: `renderer/design/nodes/frame-actions.tsx` (passes the handlers; the header's Adopt button, folded on a compact header)
- Modify: `renderer/design/nodes/design-node-context.ts` (the new fields, including `directionInfo`, S345)
- Modify: `renderer/components/ui.tsx`: `DropdownMenuContent`'s focus check moves into an exported `focusMovedAway(event)`, and its behaviour is unchanged (S354). `dropdown-menu` and `ui` tests pass unchanged.
- Modify: `renderer/design/design-canvas.tsx`:
  - wires `useAppAdopt` and the chip adds into the node context;
  - unions `trashing` with `adopt.dimming`;
  - computes `directionInfo` from the latest document;
  - selects the original on a current success (S339);
  - Explore and Adopt only with `designLive`.
- Test: create `renderer/design/app-adopt.test.tsx` (new, `renderer-other`); extend `renderer/design/app-frame-menus.test.tsx`, `renderer/design/app-page-actions.test.tsx`, `renderer/design/design-canvas.test.tsx`

- [ ] **Before Step 1**, read `docs/chatgpt-desktop-ui-inspiration.md` and `docs/chatgpt-ui-element-specimen.html` for the confirmation dialog's states and motion, and note in As built what was taken from them.
- [ ] **Step 1: Write the failing tests.**
  - `app-adopt.test.tsx` (`renderHook` on the real hook; IPC faked with `installBotTestIpc`):
    - `"openAdopt flushes, shows checking, then ready with main's plan"`;
    - `"a plan that lands after a chat switch, a workspace change or an unmount is dropped"`;
    - `"a plan for a frame that was retargeted meanwhile is dropped"`;
    - `"a plan that lands after Esc, or after Adopt was opened on another direction, is dropped (openSeq)"`;
    - `"confirm moves to adopting with confirm disabled; a changed reply returns to ready with the new plan; success closes"`;
    - `"an Adopt reply after a chat switch toasts without Undo and selects nothing"`;
    - `"a current success selects originalFrameId and focuses the canvas"`;
    - `"Adopt's dim ending doesn't undim a frame a Trash still dims"` (rendered through `design-canvas.tsx`);
    - `"a success whose step already removed the frame from latestDoc still gets Undo, selection and focus"` (S346);
    - `"Esc while adopting closes the dialog; the late success shows only its toast"`;
    - `"the Undo button appears only once stepEntry('app-adopt:<rev>') exists, and pressing it undoes that step"` (the real `useDesignCanvas` session through `design-canvas.tsx`);
    - `"a local edit after Adopt's step makes the toast's Undo answer 'Undo isn't available here' and undo nothing"` (S353; `doc.revision` unchanged during the debounce);
    - `"pressing an Adopt toast's Undo after a chat switch, or after a refetch carried the history over, undoes nothing in either canvas"`;
    - `"the scope reset runs before the pending watch: switching to a chat at the same revision shows the old toast without Undo"`;
    - `"a dialog whose frame another writer removed closes; ⌘Z bringing the frame back doesn't reopen it"`;
    - `"openAdopt on a set whose Adopt is still running opens nothing, and focuses that set's open dialog if there is one"`;
    - `"a reply queued in pendingAdopt doesn't offer Undo after a switch to another chat at the same revision"` (S350);
    - `"a success that lands after chat-1 → chat-2 → chat-1 on one mount is dead: toast without Undo, no selection"`;
    - `"Esc on set A while adopting, then opening set B: A's success leaves B's dialog open, selects nothing, and its toast has no Undo button"`;
    - `"busy and dimming from before a switch don't block or dim anything after it"`;
    - `"a flush that fails while checking closes the dialog with the unsaved toast and asks for no plan"`;
    - `"onConfirmed runs only on a dialog-current success, not on changed, an error or a dead reply"`;
    - `"confirmAdopt sends main's plan files as expect, dims the direction frames, and undims on reply"`;
    - `"a changed reply shows the new plan in the dialog, not a toast"`;
    - `"a dialog-current success toast has Undo only once its step's entry is the history's top; any other success toast has no Undo button"` (S353);
    - `"unrestored names each file in the error toast"`;
    - `"a second confirm while one runs does nothing"`;
    - `"askAidenToAdopt adds an adopt chip with the refusal's reason and focuses the composer"`.
  - `app-frame-menus.test.tsx` (rendered, real Radix):
    - `"a direction's More menu has Explore 3 directions and Adopt v2…; the original's has Explore only"`;
    - `"Adopt v2… opens an alertdialog named Adopt v2 with Cancel focused, the checking status, then the file list as text"`;
    - `"a refusal shows its sentence and Ask Aiden to adopt; io shows no Ask Aiden"`;
    - `"opened from More, the dialog keeps focus on Cancel after the menu closes"` (the Radix close-autofocus race, S343);
    - `"from More the popover sits under More, from the header under the header button"` (S348, by bounding boxes in happy-dom's layout stubs or by the anchor's ref);
    - `"after a programmatic close (success or error), a second More ▸ Adopt v2… still keeps focus on Cancel"` (S351);
    - `"Cancel while adopting, and closing after an error, return focus to the opener; a confirmed success leaves it on the canvas"`;
    - `"a header-opened dialog whose button folded away (compact) anchors to and returns focus to More"`;
    - `"Esc and an error on a header-opened dialog return focus to the header button, after adoptState is already null"` (S354);
    - `"Ask Aiden to adopt leaves focus in the composer; when the chip store is full, focus returns to the opener"`;
    - `"a locked direction's menu item is a disabled menuitem whose text includes Unlock the frames first; the menu has no other focus targets"`;
    - `"Cancel has focus while checking, and still has it when the plan arrives"`;
    - `"Esc closes the dialog and returns focus to More; confirming leaves focus with the canvas"`;
    - `"with the set's group locked, the header Adopt button is disabled, and hovering or focusing its wrapper shows Unlock the frames first"`.
  - `app-page-actions.test.tsx`: `"adopt-undo and adopt-redo outcomes toast in their own chat only, with left files named"`.
  - `design-canvas.test.tsx`:
    - `"the header's Adopt button on a direction is named Adopt v2 into /pricing and opens the dialog; Esc returns focus to it"`;
    - `"with the original locked, the header button is disabled with the same tooltip"`;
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
  
  Also update "Who can" to name Adopt, and say Aiden has no Adopt tool. Also:
  - **The phase summary** at `docs/design-mode.md:31`, which lists every live-apps phase through 5b, gains 5c.
  - **The Privacy paragraph** at `docs/design-mode.md:208` names `design_direction_adopted`, carrying nothing about the app, route or files. It also says the bytes Adopt keeps for undo stay in memory on the device.
  - **A crash note:** a crash or power loss during Adopt can leave it half done. The original may hold the direction's code while some direction files are still in place. Undo memory doesn't survive a restart, but the directions' files are still on disk, or in the Trash, to compare (Risk 1).
- [ ] **`docs/analytics.md`.** Task 7's row.
- [ ] **`docs/keyboard.md`.** No new key. Search it for "variant" and keep the ⌘D line accurate.
- [ ] **`docs/plans/README.md`.**
  - The 5c row in the phase-plans table (beside 5b's row) becomes "Built, PR pending" with the deviations pointer.
  - The Design mode v2 bullet's Phase 5 sentence says 5c is built.
- [ ] **The spec.**
  - §8's 5c row notes "Built 2026-11-29" once built.
  - §6.6.1 gets an *As amended for 5c* paragraph.
  - Add "Phase 5c amendments (2026-11-29)" with S244–S252 and S330–S356, the way 5b's section reads.
- [ ] **`.memory/design-mode.md`.** A "v2 Phase 5c: directions and Adopt" section with where things live, the probes' results and the gotchas.
- [ ] **Search the docs** for stale claims: `rg -n "ask which to keep|ask the person which to keep|Adopt" docs README.md PRODUCT.md`, and fix any this change makes stale.
- [ ] Commit `docs(design): directions and Adopt (5c)`.

## Spec amendments S244–S252 and S330–S356 (Task 14 writes these)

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
| S339 | Toasts with Undo by S353's rule, the original selected by the renderer, the new page-file outcomes with `n` and `unrestored` | S96, S97 |
| S340 | Rollback by lock ownership: `rollbackWhileLocked` inside the locks, a new `lockAll` only after the update threw; a touched original restored through its own handle | S96, S268 |
| S341 | `readRegularFileBytes`' `singleLink`; every Adopt read refuses hard links | S95, S268 |
| S342 | `checkAbsent`: three-valued, a missing last folder is absent | S96, S338 |
| S343 | The Adopt dialog's states, Cancel in every state, opener-aware open and focus return | §6.6.1, S168 |
| S344 | `parseAdoptRequest`; `expect.trashed` compared in order | S11, S149 |
| S345 | Adopt's own dim set, unioned with the Trash's; `directionInfo` in the node context | S168 |
| S346 | Late replies checked by kind (dialog replies need `frameId`, Adopt's answer doesn't); every `changed` carries a fresh plan or becomes the new refusal | S168, §6.6.1 |
| S347 | Refusals ordered by the data they need; `adoptOwners` takes `adoptedPath` and `caseInsensitive` | S95 |
| S348 | The Adopt popover's virtual anchor and open gating; disabled reasons as a menu line and a header tooltip | §6.6.1 |
| S349 | `checkAbsent` case folding and parent confinement; `rewriteConfinedFile` errors mapped like `ownerBytes`; a tests-only write hook | S268, S338 |
| S350 | One ticket per Adopt gesture with a scope epoch that changes on every chat or workspace switch; dialog-current, scope-current and dead replies; `pendingAdopt` drained on switch; `busy` and `dimming` scoped | S168 |
| S351 | `AppMoreMenu` resets a stale `adopt` layer; `confirmAdopt(onConfirmed)` marks only a committed success; the header anchor and focus fall back to More | §6.6.1 |
| S352 | Re-planning after `store.update` settles, outside its serialize chain and the locks | S247 |
| S353 | The toast's Undo only for a dialog-current success, pressed through `undoIfTop(entry)` by history-entry identity, never `doc.revision`; every other success toasts without Undo | S96, S339 |
| S354 | The Adopt opener kept in a ref set at the gesture; Ask Aiden keeps the composer's focus through the shared `focusMovedAway` guard | §6.6.1 |
| S355 | One `planAdopt` helper with `expectedWorkspaceId` (`moved`); its reads under `lockAll` outside the store | S247, S331 |
| S356 | A dialog cleared when its frame goes; `openAdopt` while busy focuses the open dialog; layout-effect order; wording | S168 |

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
| 7 | **Redo signal drift.** A redo whose keys are lost (a failed save, then a reload) is taken as a hand removal. The opposite case: after Adopt and ⌘Z, the person removes a lone direction frame with ⌫, then presses ⌘Z and ⇧⌘Z inside one save debounce. The save then says "redo took these routes off", so Adopt redoes. | The first case drops the record and changes no file, which is the safe side; this outcome shows no toast and is documented. The second case is a real redo of a removal of Adopt's frames. Its files follow, and ⌘Z undoes it as usual (S330). |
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

Built 2026-11-29 on `t3/design-mode-v2-p5c`, in TDD order, by parallel builders on separate files. Each wave was committed by the lead:
- `85eeed2c6`: Tasks 1, 8 and 11.
- `f008be255`: Tasks 2–4 and Task 5's main side.
- `6e9a254ef`: Task 9 and Task 5's renderer side.
- `a0b12fea6`: Tasks 6, 7 and 10.
- `467605245`: Task 14's docs.
- `b71d2c9b2`: Task 12.

`origin/t3/design-mode-v2-p5b` was merged at `15121a41b`, which holds 5a's S286, in `6dfc36c50`. Its two conflicts were resolved by union:
- `docs/plans/README.md`: 5b's PR #1019 row and bullet, plus 5c's.
- `renderer/design/design-element-chips.test.tsx`: 5c's directions and adopt chip tests, plus 5a's S286 adversarial test.

After the merge, the two duplicate-name chip tests that needed S286 pass.

### Probes

- **Probe 1 (macOS, host).** `open(O_RDWR | O_NONBLOCK | O_NOFOLLOW_ANY)` gave:
  - a real file opens, and `fstat` gives `nlink 2` while it has a hard link;
  - through a linked parent: `ELOOP`;
  - on a link: `ELOOP`;
  - on a folder: `EISDIR`.
- **Probe 2 (Linux, Space).** On gVisor (Linux 4.19), with the routes folder held, `open("/proc/self/fd/17/real.tsx", O_RDWR | O_NONBLOCK | O_NOFOLLOW)` opens the real file (ino 119342, nlink 1), and on a link gives `ELOOP`. After the held folder is renamed away and a new folder is put at its path, the same open still reaches the held inode (119342, old bytes); the new folder's file is ino 119345.
- **Probe 3 (Vite HMR, Space).** Against Vite on the `design-live-routes` fixture, four steps each logged one `hmr update /src/routes/pricing.tsx` and reached the page within one 250 ms sample, with no error overlay at any point:
  - a write at 0 then `ftruncate` (936 → 76 bytes, same inode);
  - the same write through the held folder's `/proc/self/fd` path;
  - two plain `writeFile`s.

### Deviations, by task

- **Task 1.**
  - `app-directions.ts` also exports `stripVariant` and `isOriginalPath`.
  - The code was written before its tests (the tests then covered every branch).
- **Task 2.**
  - `adoptOwners` accepts a null walk (answering `no-file`).
  - It refuses `not-direction` and `too-many` before the walk.
  - It lists the adopted direction first.
- **Task 3.**
  - `rewriteConfinedFile` has a `PositionalWrite` type for its tests-only `handleWrite` hook.
  - Errors map as follows:
    - `EMLINK` → link;
    - `ENXIO` and `EOPNOTSUPP` → not-regular;
    - `ENOTDIR` → missing;
    - a missing folder → io;
    - a write that makes no progress → io with `touched`.
  - `checkAbsent` answers io for a link at the file and `exists` for a folder there.
- **Task 4.**
  - **S365:** a gate refusal, or a `lockAll` throw, on an adopt record's undo or redo drops the record and broadcasts an `io` failure.
  - **S366:** an undo whose restore of the original failed after it touched the file writes `after` back through the same handle, and otherwise names the file in `unrestored`.
  - `ReadResult` is exported.
  - Task 5's ledger test spies on `PageFileLedger.prototype.reconcile`.
  - The two-adopts test uses two workspace ids.
- **Task 5.**
  - **S357:** an edit with no undo step of its own moves the remembered history entry to its new object, so `undoIfTop` still knows Adopt's step.
  - `redonePages` holds route keys only.
  - The test uses a person-step removal, then ⌘Z and ⇧⌘Z.
  - Round 5's m2 is built: a person step fetched before its announcement gets its entry through `historyAfter`, with a test.
- **Task 6.**
  - **S360:** a tests-only `pageRewrite {race, handleWrite}` dependency passes `rewriteConfinedFile`'s hooks to Adopt and the ledger, so the real function always runs.
  - **S361:** a direction that `beforeWrite` can't re-read re-plans, as a changed digest does.
  - **S362:** each `expect` string is capped at 4096 characters.
  - `moved` is checked right after `liveChat`, before the writable-workspace check (S355's "before any read").
  - `beforeWrite` also re-checks both flags.
  - Anything thrown under the locks is rolled back under those locks and answers `io`.
  - A Bot chat rejects, as the other page-file handlers do.
  - The plan handler maps `moved`, which it can't produce, to `unavailable`.
  - A non-adopted direction's `trashed[].route` is its set member's route.
  - Route keys follow `shownAppRoutes`.
  - The handler's refusal table covers:
    - `locked` (4 ways), `config-router`, `no-file`, `several-files`, `convention`, `special-files`;
    - `not-regular` (2 ways), both `too-large` cases, `relative-imports` and `route-literal`.
    
    `dynamic`, `layout`, `truncated` and `io` are covered by the core tests.
  - An existing temp-file read in `design-canvas.test.ts` got its missing rule annotation.
- **Task 7.** As planned. The IPC and preload contracts needed no change, because the `designCanvas:` prefix covers both invokes.
- **Task 8.**
  - `joinAppVariant` refuses `locked` for a locked joining frame, and answers `not-found` for a frame that isn't an app frame on the page.
  - It joins to `variantRootOf`.
  - `views` counts only same-page frames of the original's path.
  - A written route joins only when the set root it finds is unlocked and shows the same path.
  - An artboard only grows downward.
- **Task 9.**
  - The long-title check is on the tooltip and the entry, not the label.
  - The announcements read:
    - "Added <label> to your message";
    - "<label> is already in your message";
    - "Replaced the earlier Adopt chip with <label>".
  - An `n` outside 2–9 is written as 0.
  - `addAdoptChip`'s `reason` is typed `DesignAdoptRefusal`.
- **Task 10.**
  - **S367:** Explore's composer focus moves in More's `onCloseAutoFocus`, because the open modal menu hides the composer. `onExplore` returns whether a chip was added.
  - **S368:** a success's toast has three forms:
    - with Undo;
    - with "Press ⌘Z to undo." when the wait timed out, the step isn't on top, or the reply is only scope-current;
    - "… The other directions are in the Trash." once the scope has ended.
    
    Undo is decided in the pending watch against a committed `historyTop`. Esc during the confirm's flush sends nothing.
  - **S369:** `AdoptState` has an optional `focus` counter, and the node context's Adopt fields are optional.
  - More uses one virtual `PopoverAnchor` for every layer.
  - A confirm click moves focus to Cancel, because the confirm button is disabled while adopting.
  - The header Adopt button is first in the header.
  - Refusals with Adopt-specific sentences: `special-files`, `relative-imports`, `route-literal`, `too-large`, `locked` and `io`. A redo's `unrestored` reads "Adopt couldn't finish. X couldn't be put back as it was.", because the outcome doesn't say which file is the original.
  - Round 5's m1 is built: `adoptOpener` syncs from `adoptState`, and `onCloseAutoFocus` resets `confirmed` and `adoptOpener` first.
  - `design-canvas.test.tsx`'s mount wraps the tree in `TooltipProvider`, as the app root does.
  - The Undo cases run the real `useDesignCanvas` session inside `app-adopt.test.tsx`.
- **Task 11.** As planned.
- **Task 12.**
  - **S363:** focus came back to nothing after a confirmed Adopt. A closing popover keeps its content mounted, so `focusCanvas({unlessMoved: true})` on the next frame saw Cancel still focused and took it for focus the person had moved; the dialog then skipped its own return because Adopt was confirmed. `canvasFocusLost(active, host)` in `canvas-focus-requests.ts` now counts focus inside closing popover content (`[data-slot="popover-content"][data-state="closed"]`) as lost. A DOM-fixture test covers it.
  - **F:** the plan's symbolic link can't give the expected refusal, because the route walk skips symlinked files (`app-routes.ts`) and answers `no-file`. The spec seeds a second hard link instead, which Adopt's single-link read refuses with "This page's file is a link or not a regular file, so it was left alone.".
  - The spec takes the app's home frame off first. Four fitted frames otherwise land at 22 %, below the 25 % live floor.
  - C, D and E are `live.slow()`.
  - E's new bytes keep the component's name: the fixture's `App.tsx` holds components from an eager glob, so Fast Refresh doesn't show a renamed component.
  - Spec-map: the new entry, plus `element-chips`, `app-adopt`, `direction-chips`, `app-adopt-core`, `written-pages` and `canvas-tools` on the viewports entry. One `no-source-grep-test` allowlist entry covers the spec, which edits the seeded workspace copy.
  - **Space runs (`aiden-p5c-e2e`):**

    | Run | Result | Cause |
    |---|---|---|
    | 1 | A passed, B and C failed | The live zoom floor (the spec) |
    | 2 | A–C timed out | Host load 600–900 from other sessions' VMs |
    | 3 | 6/7 | E's component rename |
    | 4 | 6/7 | C, the S363 race |
    | 5 | **7/7 (2.7 min)** | — |

  - **Guards (run 5):**
    - viewports, routes, styles, consistency and design-canvas with the flag off: 28/29. The failure is `design-live-routes.spec.ts:88` expecting 4 Add items where 5b's Styles frame makes 5. It's a known 5b failure, being fixed on 5b.
    - design-canvas with `AIDEN_E2E_DESIGN_LIVE_ALL=1`: 10 passed, 1 skipped (S114).
    - `app-page-files` and `app-page-ledger` tests on Linux: 72 pass, 1 skipped. The case-insensitive `checkAbsent` case skips because the volume is case-sensitive.
  - **macOS host:** `-g "C:"` passed once (15.2 s).
  - **Screenshots:** 1440 wide, light and dark: More, the set with the header button, the dialog, the refusal, the toast and the Explore chip.
  - **Follow-up (fixed in code review 1 by S371):** 4b's save feedback treated Adopt's own write, like ⌘D's and the Trash's, as a save. About 600 ms later it stacks "Updated 1 frame / Show" on the Adopt toast, which hides Undo until the stack is hovered; ⌘Z still works. Changing it means changing 4b's save-watcher contract for every page action.
  - **Also seen, from before 5c:** the fixture's pages draw dark text on the dark frame. The Adopt and Trash dialogs are named by `aria-label` with no visible title.
- **Task 13.** As planned:
  - `git diff origin/t3/design-mode-v2-p5b` over `packages/cli/src`, `ios`, `android`, `protocol`, `main/services/aiden-remote*` and `visible-chat-projection.ts` is empty;
  - the `rg` finds nothing;
  - `npm run cli:build` builds;
  - `packages/cli` tests: 376 pass, 3 skipped.
  
  The chips ride in "Design elements.txt", an ordinary text attachment phones already show by name, so no mobile suite changes.
- **Task 14.** Besides the planned docs, `PRODUCT.md` gained a 5c sentence. Round 5's m3 wording fixes (S331, S336, Interfaces) are applied. The spec's Phase 5c amendments record S244–S252 and S330–S374 (S358, S359 and S364 unused).

### Final counts

On the macOS host, after merging `origin/t3/design-mode-v2-p5b` at `74d33f012` (5b's PR fixes, including the routes spec's Add-menu check, in `693f4d4ba`):
- `npm run test:design-mode`: 3260 tests, 3256 pass, 0 fail, 4 skipped.
  - Before the last merge, `prose.test.ts`'s 64 KiB timing case failed once with the host's load average near 300, and passed when rerun alone.
  - 5b's `e31be4cc8` has since replaced its wall-time bound.
- `test:ci-policy`: 132/132.
- `ipc-contract`, `analytics-feature-reports`, `analytics-core`, `on-demand-tools` and `prompt-prefix-stability`: 144 pass, 3 todo.
- The three preload-channel suites: 9/9.
- `tsc --noEmit -p .` and `-p tests/e2e/tsconfig.json`, `npm run lint` and `check:aiden-rules` are clean.
- `tsc -p main/tsconfig.json` reports only the rootDir and extension errors 5b already has, none in a file 5c added.
- Unit counts for new and extended files:
  - `app-directions` 15, `app-variants` 12, `app-adopt-core` 14;
  - `app-page-files` 32 + 1 skip, `app-page-ledger` 40, `design-canvas` (handler) 168;
  - `use-design-canvas` 69, `direction-chips` 6;
  - `app-adopt` 30, `app-frame-menus` 23, `app-page-actions` 9, `design-canvas` (renderer) 103.
- The E2E runs are above.

### Code review round 1 (2026-11-30)

Two Opus reviewers read `d68d9c161`: the renderer and UI reviewer found 0 blockers, 1 major, 7 minors and 8 nits; the main-side reviewer found 0 blockers, 0 majors, 2 minors and 3 nits. Fixed locally, unpushed (a release held the shared runners):

- **UI M1 → S371.**
  - What changed: a page action's own write no longer toasts as a save. `notePageActionWrite`/`pageActionWrote` live in `app-frame-feedback.ts`. `confirmAdopt` opens the window at the click and ends it on the reply or an error. `useAppSaveFeedback` skips the toast but keeps the frames' dots.
  - Tests: a unit test, plus E2E C, which now clicks the toast's own Undo without hovering.
- **UI m1–m4 → S372:**
  - the dialog's visible title, with `aria-labelledby`;
  - one persistent `aria-live` region;
  - `aria-disabled` locked Adopt in the header (no span wrapper) and in More, reachable by keyboard;
  - `openAdopt` answers whether it opened or focused a dialog, and says "Adopt is still finishing for this page." otherwise;
  - Explore focuses the composer only when it's mounted.
  - Duplicate's 3c `disabled={locked}` keeps the same keyboard gap, which is out of 5c's scope.
- **UI m5, m6 and n1 → S373:**
  - main's plan and Adopt refusals carry `route` or `file`: `adoptOwners` names the page in `at`, and a read names its file;
  - the renderer's Adopt sentences name it;
  - a failed undo that put nothing back adds "v<n>'s file and any other direction files are still in the Trash.";
  - every success form says "Moved <k> files to the Trash.".
  
  This supersedes the older wording in S336, S339, S368 and Task 12's F sentence, which stay above as history.
- **UI m7 and n7 → S374:** the E2E's fixed sleeps are replaced with positive sync points, and so are the unit tests' 20–30 ms waits.
- **UI nits.**
  - n2: "Views of" falls back to the original's route.
  - n3: an unknown n reads "Adopt this direction?".
  - n4: a `changed` reply for a frame that's gone says not-found or not-direction.
  - n5: `directionInfo` is one `Map` per `doc.frames`.
  - n6: the header button only focuses its open dialog.
  - n8: the scope reset sets no state on mount. It has no test, because counting renders would only lock the implementation.
- **Main m2 → S370 (owner decision):** `joinAppVariant` refuses `person`, so a frame the person placed is never moved into a set, and `canvas_place_frame`'s note says it stays where they put it. There are tests in `app-variants` and `canvas-tools`.
- **Main n1:** `docs/design-mode.md` now says only frames Aiden placed join a set, and a direction route that Adopt or the Trash took off lands again only through `canvas_place_frame`.
- **Main n2, fixed:** on macOS, `rewriteConfinedFile`'s `intact()` also compares the path's `lstat` with the descriptor's `fstat`. A file renamed away between open and write is refused untouched. A new `app-page-files` race test fails without the fix.
- **Main m1, deferred:** a forward-merge item for when `lazy-main.ts` (`designCanvasLoader`) reaches this stack. Add `designCanvas:appAdopt` (and 3c's `appPageTrash` and `appPageVariant`) to its tracked channels, and drain the ledger's reconcile on quit. Until then, a quit in the middle of Adopt or a ledger undo is the same accepted risk as a crash.
- **Main n3, accepted:** the ledger may keep up to 16 adopt records of 4 MiB per workspace, with no budget across workspaces (S334).
- **Docs updated:** `docs/design-mode.md` covers the dialog title, locked Adopt, still finishing, the absent "Updated" toast after Adopt, refusals naming the file, and the failed-undo Trash sentence. The spec has S370–S374.

### Code review round 2 (2026-11-30)

Two Opus reviewers read `af569de11`. The renderer and UI reviewer resolved all 16 round-1 items and found 0 blockers, 0 majors, 3 minors and 5 nits. The main-side reviewer found it clean, with 3 optional nits. All were fixed locally and left unpushed (the release hold is still on):

- **UI mi1 → S375.** Once Adopt's invoke is sent, any reply ends the page-action window a save window after it. An error's rollback saves therefore don't toast over the error. Only a confirm that sent nothing clears it at once. The Adopt unit test now covers an `io` reply with `unrestored`, and a flush that fails. It fails on `af569de11`.
- **UI mi2 → S375.** The window is now the shared `quietPageActionWrites` in `app-page-actions.ts`, used by Adopt, Move page file to Trash and Duplicate page as variant (⌘D). `useAppPageActions` takes `workspaceId`. A new unit test covers the Trash and a copy refusal, scoped to the action's app, and a flush that fails. It fails on `af569de11`. The follow-up that round 1 dropped from `.memory` is therefore done, not restored.
- **UI mi3, n1, n2 → S376.** Pressing the locked header Adopt toasts the same reason as the More item, through `toastAdoptLocked(frameId)`, with one toast id per frame. The no-op `onClick` is gone. `design-canvas.test.tsx` checks the toast and that a second press leaves one toast, and `app-frame-menus.test.tsx` checks the same for the menu item.
- **UI n3.** The dialog title uses the shared dialog title tokens (`text-heading2 font-semibold`, as `ui.tsx`'s Dialog and AlertDialog titles), retaken in the Linux screenshots.
- **UI n4 → S377.** The ledger's adopt undo that stops at a direction file sends `inTrash` (that file and the ones after it), and the toast names them. The ledger and toast tests cover it.
- **UI n5.** `docs/design-mode.md` now quotes the toasts as they read: the undo's Trash sentences, the locked toast, and the changed-plan line "The page's files changed. Check the list again." (the doc had an older wording).
- **Main r2-n1, fixed.** On macOS, `intact()` also requires `realpath(dir) === dir`. A folder renamed away and linked back is refused untouched, and an `lstat` or `realpath` error other than ENOENT or ENOTDIR is `io`. A new `app-page-files` race test fails on `af569de11` on macOS, and passes on Linux through the held folder.
- **Main r2-n2.** The `docs/plans/README.md` 5c row says S370–S374 came from code review round 1 and S375–S377 from round 2.
- **Main r2-n3.** `docs/design-mode.md` "Where they land" now says a written route that's already shown stays in its frame. Only `canvas_place_frame` with `variantOf` reuses and joins a frame Aiden placed.
- **Still deferred from round 1:** main m1 (the `lazy-main.ts` quit drain) and n3 (the ledger budget).

### Code review round 3 (2026-11-30)

The main-side reviewer found it clean, with 2 nits. The renderer and UI reviewer found 1 minor and 2 nits. All were fixed locally and left unpushed:

- **UI mi1.** The two "one toast however many presses" tests now let Sonner's `setTimeout(0)` run before they count. Each fails when `toastAdoptLocked` loses its id, and passes with it.
- **UI n1.** An undo that stops at a direction file names that file once: "… couldn't be put back. … was put back. It and src/routes/pricing-v4.tsx are still in the Trash."
- **UI n2.** `.memory` records that the ledger's outcome toasts (Adopt's undo and redo, and the Trash's ⌘Z "Put back") aren't kept quiet. This is cosmetic, because they carry no action.
- **Main nit 1.** The macOS real-path check is cited as "main r2-n1". It has no decision number.
- **Main nit 2.** A macOS test covers a folder that can't be searched between open and write: `io`, `touched: false`, and the file unchanged. It fails when that error is mapped to `link`.
