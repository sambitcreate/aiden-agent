# Design mode v2 — Phase 5: Explore and consistency — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

> **Revision 1 (2026-11-29).** First draft. It was written against the code on `origin/t3/design-mode-v2-p4c` at `a3a4feeab`, which is 4a's code (PR #1014, `44090f1b1`) plus the 4b plan (revision 3, S150–S165 and S169–S189) and the 4c plan (revision 2, S190–S212). 4b and 4c are being built at the same time on their own branches, so none of their code exists yet. Every place Phase 5 depends on them is marked **(4b)** or **(4c)** and listed under [Dependencies on 4b and 4c](#dependencies-on-4b-and-4c). Phase 5 is too big for one PR, so S213 splits it the way S117 split Phase 4. **5a** (tokens, drift and the consistency check) is planned in full here. **5b** (the Styles frame) and **5c** (directions and Adopt) are outlined, and each gets a full plan before its own build. New decisions start at S213. Where the code shows the spec is wrong, the decision says which part it amends.

> **Revision 2 (2026-11-29)** answers plan review round 1 (Gemini 4 Neon high: 2 blockers, 14 majors, 6 minors). Every finding was checked against the code and accepted. The fixes are new decisions S253–S268 (see [Revision 2 decisions](#revision-2-decisions-s253s268)), with the earlier decisions they change edited in place and pointing to them. The minors are [builder notes](#builder-notes-revision-2). The response is in the review scratchpad, `review-p5-plan-response.md`.

**Goal (5a):** the canvas learns the app's design tokens and shows where the live app breaks them, behind `AIDEN_EXPERIMENTAL_DESIGN_LIVE`:
- **Token names in Inspect.** A value in the inspector that matches a token shows the token's name, such as `16px · spacing.md`. A value that's on no scale gets a soft **Off scale** label naming the nearest token.
- **Token sources.** Tokens come from the app's `DESIGN.md`, which is normative. When it has no tokens of a kind, they come from the CSS custom properties on the page's root, and after that from the values the frame uses most.
- **Code drift.** A `DESIGN.md` token can disagree with the CSS variable the running app gives the same name, such as `colors.primary` `#1a1c1e` against `--color-primary: #1b1c1e`. Each disagreement offers **Update code** and **Update DESIGN.md**. Both put a chip in the composer for Aiden.
- **Consistency check.** From a frame's or a page's menu, the visible elements of the live frames are checked. The off-scale values are listed by property and value, each with examples, alongside the code drifts. **Fix all with Aiden** sends them as one chip.
- **Aiden's side.** `design_inspect` reports token names and off-scale values, so Aiden can check its own work against the same rules.
- **Analytics.** `design_drift_checked {count_bucket}`.

**Architecture (5a):**
- **Shared pure code** in `renderer/shared/design-canvas/`:
  - `design-tokens.ts`: token classes, the three sources, CSS-variable classification, the frequency scale, matching, off-scale rules and CIEDE2000;
  - `code-drift.ts`: the CSS names a `DESIGN.md` token exports to, and the drift comparison;
  - `consistency.ts`: merging scan groups across frames into results.
- **The page.** Two new in-page cores are embedded in the v2 app bridge, both request-only:
  - `tokens-core-source.ts` collects the root's custom properties (`tokens-read`);
  - `scan-core-source.ts` groups the visible elements' values (`scan`).
- **Main:**
  - the DESIGN.md lint worker reports typography tokens as parts;
  - `designCanvas:designSystem` adds the tokens;
  - one new invoke, `designCanvas:driftChecked`, for analytics;
  - `design_inspect` adds token fields to its answer.
- **The renderer:**
  - a token-set store per app frame (`renderer/design/app-tokens.ts`);
  - token names and off-scale labels in the inspector;
  - the check runner (`renderer/design/consistency-check.ts`);
  - a **Consistency** tab in the side panel (`renderer/design/design-consistency-panel.tsx`);
  - two new chip kinds, `drift` and `consistency`, added to 4b's chip union.

**Tech Stack:** Electron 43.8.4, React 19.2.7, `@xyflow/react` 12.11.6, `@google/design.md` 0.4.0 (`/linter` only, in the worker), Radix through `renderer/components/ui.tsx` and `renderer/components/ui-primitives.tsx` (`Tabs`, `Tooltip`, `Segmented`), sonner, TypeScript, `tsx --test`, happy-dom, Playwright Electron in a Cua Space.

**Spec:** [`docs/superpowers/specs/2026-11-23-design-mode-live-app-design.md`](../specs/2026-11-23-design-mode-live-app-design.md). This plan uses:
- §6.6 (all of Phase 5's scope);
- §6.4.1's "a value matching a token shows the token name";
- §6.5's `design_inspect`;
- §6.9 (DESIGN.md);
- §6.10's `design_drift_checked` and `design_direction_adopted`;
- §7's DESIGN.md and "the token and drift scoring, Adopt file plans" bullets;
- §8's Phase 5 row;
- S11, S35, S37, S38, S40, S41, S43, S44, S86, S95–S97, S110, S118, S119, S126, S147, S149, S161, S168.

**Earlier plans:** [DM](2026-11-24-design-mode-v2-dm-design-md.md), [3b](2026-11-27-design-mode-v2-p3b-routes-skill.md), [3c](2026-11-27-design-mode-v2-p3c-viewports-actions.md), [3d](2026-11-27-design-mode-v2-p3d-mock-apps.md), [4 (4a)](2026-11-29-design-mode-v2-p4-see-and-point.md), [4b](2026-11-29-design-mode-v2-p4b-feedback.md), [4c](2026-11-29-design-mode-v2-p4c-board-tools.md).

**Stacking:**
- The branch is `t3/design-mode-v2-p5`. It starts at `origin/t3/design-mode-v2-p4c` `a3a4feeab`, which holds 4a's code and the 4b and 4c plans.
- Before Task 1, the builder merges `origin/t3/design-mode-v2-p4c` to take 4b's and 4c's code. 4c merges 4b first (4c's Stacking). The builder merges again whenever that branch moves. Never rebase.
- If 4b's and 4c's code isn't there yet when 5a starts:
  - Tasks 1–3 may be built first, because they use no 4b or 4c API;
  - Tasks 4 and 10 edit files 4b also edits, so they wait for 4b's merge;
  - Task 8 needs 4b's chip union, and Task 7's announcements need 4c's live region, so both wait;
  - every conflict is resolved by union.
- 5b stacks on 5a. 5c needs only 3c's code and 4b's chip union, so it may run beside 5a or 5b, within the three-to-four agent limit.

## Scope

**In (5a):**
- The token core: classes, sources, CSS-variable classification, the frequency scale, matching, off-scale rules and ΔE2000.
- The code-drift core and its check against the real linter's export.
- The worker's typography parts, and the token list on `designCanvas:designSystem`.
- The page's token collection (`tokens-read`) and the visible-element scan (`scan`), each with a parser.
- The per-frame token store.
- Token names and off-scale labels in the inspector.
- The consistency check: the frame and page menu items, the runner, the Consistency tab, and Show.
- The `drift` and `consistency` chip kinds and their block entries.
- `designCanvas:driftChecked` and `design_drift_checked`.
- Token fields in `design_inspect`.
- The live skill's lines.
- A fixture route, E2E, docs, memory and spec amendments.

**Not in 5a:**
- **The Styles frame**, the DESIGN.md watcher (S35), placing a Styles frame after a draft (S37), and the bridge's token collection as a draft source (S37). These are 5b's (S235–S243).
- **Explore directions, Adopt** and `design_direction_adopted`. These are 5c's (S244–S252).
- **Token names on `file` frames.** v1 design pages leave the live prompt in 3d (S114) and are retired in Phase 7. Their inspector is unchanged (S214).
- **A drift tool for Aiden.** Aiden gets drift through the person's chips and its own `design_inspect` (S232).
- **Margins, borders, shadows and z-index.** The check covers the properties §6.6.2 names (S223).
- **Native clients and Remote.** Phones don't draw the canvas, and the chips are ordinary text attachments (Task 13).
- **Onboarding.** Nothing changes until Phase 7 (S6).

## Feature flag

Everything sits behind `designLiveEnabled()` in main and `useAppCapabilities().designLive` in the renderer, as 4a–4c do.

With the flag off:
- the bridge isn't injected (as today), so neither `tokens-read` nor `scan` exists;
- `designCanvas:designSystem` already answers `unavailable` (S41). Nothing changes here;
- `designCanvas:driftChecked` answers `{error: "unavailable"}` and sends nothing;
- the inspector shows no token names or off-scale labels. It is flag-gated already (S118);
- no Check consistency menu items, and no Consistency tab;
- no `drift` or `consistency` chips;
- `design_inspect` isn't offered (S147), so its answer doesn't change;
- the flag-off skill and prompt are byte-identical. `on-demand-tools.test.ts` and `prompt-prefix-stability.test.ts` pass unchanged.

## What exists today (checked against `a3a4feeab`)

Line numbers drift as 4b and 4c land. Task 0 rechecks them with `rg -n`, and named symbols win over numbers.

| Area | Fact | Evidence |
|---|---|---|
| DESIGN.md reader | `DesignMdReader.read` resolves inside the workspace's real path, caps at 64 KiB, and reads through `readPinned`. That read is an `O_NOFOLLOW` open plus a device-and-inode re-check after `realpath`, so a swap fails closed. Results are cached by real path and content hash. `okState` keeps at most **300** tokens `{path, kind, value}`, sorted by path, each ≤ 200 characters. Kinds: `color`, `dimension`, `typography`, `value` | `main/services/design-canvas/design-md/reader.ts:34`, `:131-160`, `:172-197`, `:226-395` |
| Worker symbols | `symbolValue` turns a colour into its `hex`, a dimension into `"<n><unit>"`, and typography into **one string** `"fontFamily: …; fontSize: …; fontWeight: …; lineHeight: …"`. Letter spacing is dropped. An unresolved `{ref}` is `{unresolved}`. The exports `css-tailwind`, `css-vars`, `dtcg` and `json-tailwind` are worker ops | `main/services/design-canvas/design-md/lint-worker.ts:38-56`, `:94-116` |
| 0.4.0's CSS names | `CssVarsEmitterHandler`: colours `color-<name>` (dots become `-`), `spacing-<name>`, `rounded-<name>`; no typography. Tailwind v4 serializer: `--color-`, `--font-`, `--text-`, `--leading-`, `--tracking-`, `--font-weight-`, `--radius-`, `--spacing-`. It refuses any name not matching `/^[a-zA-Z0-9][a-zA-Z0-9-]*$/` (so `dark.primary` fails it) | `node_modules/@google/design.md/dist/linter/index.js` (`class CssVarsEmitterHandler`, `class TailwindV4EmitterHandler`, `var CATEGORIES`) |
| 0.4.0's rules | `broken-ref`, `missing-primary`, `contrast-ratio`, `orphaned-tokens`, `token-summary`, `missing-sections`, `section-order`, `missing-typography`, `unknown-key`, `token-like-ignored`, the omission rules, plus Aiden's `aiden/duplicate-section` and `aiden/unresolved-ref` (S38). No `motion` group | same file; `reader.ts:96-129` |
| The IPC | `designCanvas:designSystem ({chatId, appRoot?})` answers `{status, appRoot, path?, summary?, sections?, findings? (≤ 50)}` or `unavailable`. It needs the flag, an attended chat and a workspace folder. It reads with `report: false` and sends no event. **No tokens.** The renderer API comment says "No UI reads it yet (Phase 5 will)" | `main/handlers/design-canvas.ts:211-226`, `:1350-1391`; `renderer/lib/ipc.ts:2806-2823` |
| Acceptance | `scripts/design-md-packaged-acceptance.mjs` invokes `designCanvas:designSystem` in the release workflow and checks `status`, `summary` and an array `findings` | `scripts/design-md-packaged-acceptance.mjs:122-128` |
| Lookup | `locateDesignMd(root, appRoot, config)` gives `{path, source}`, `missing` or `invalid`. `apps[].designMd` wins, then the nearest `DESIGN.md` up to the workspace root | `main/services/design-canvas/design-md/locate.ts:99-147` |
| Draft | `DesignTokenSnapshot` has `rounded?` and `spacing?`, but `designMdDraftFor` fills only `colors` and `fonts` from `findWorkspaceDesignSystem` ("Phase 5 adds the bridge's token collection as a second source") | `main/services/design-canvas/design-md/draft.ts:1-27`, `:115-130`; `style-scan.ts:1-5` |
| Draft event | `settle(delivered)` reports `design_md_drafted {source: "app"}` for each drafted target that exists at the turn's normal end (S43) | `main/services/design-canvas/design-md/turn.ts:141-156` |
| Colours | `parseDesignColor` accepts hex, colour functions of numbers, and shadcn-style HSL channels (`222.2 47.4% 11.2%` → `hsl(…)`). 4a's `cssColorToHex` turns rgb, srgb, oklch, oklab and `transparent` into `#rrggbb(aa)` | `main/services/design-canvas/design-md/style-scan.ts:70-96`; `renderer/shared/design-canvas/inspect-values.ts:217-300` |
| Inspect contract | `DesignInspectValues` holds size, font (family, size, weight, line height, tracking), box (padding ×4, display, gap row/column, align, justify), radius ×4, colour and background, all parsed from raw strings. **No token fields** (S119: "no token names until Phase 5") | `renderer/shared/design-canvas/inspect-values.ts:26-70`, `:337-377` |
| Inspect core | `INSPECT_CORE_SOURCE` is one source string embedded by the app bridge, the v1 bridge and `design_inspect`'s probe. `valuesOf` reads 20 computed properties | `main/services/design-canvas/inspect-core-source.ts:1-168` |
| App bridge | It holds the v1 pick core, the inspect core, error capture, Vite HMR, `escape`, `scroll`, and the breakpoint walker. The walker covers same-origin sheets, `@media`, `@supports`, `@layer`, `@scope`, nested rules and `@import`, with caps of 64 sheets, 4 000 rules and 8 levels (S91). It sends `breakpoints` itself after `ready`. Commands include `locate` and `highlight {commentId, selector?}` | `main/services/design-canvas/app-frames/app-bridge-source.ts:25-75`, `:171-271`, `:346-360`; `main/services/design-canvas/bridge-core-source.ts:200-209` |
| Bridge messages | `AppBridgeMessage` and `AppBridgeCommand` unions; `parseAppBridgeMessage(data, origin)`; `APP_BRIDGE_LIMITS` | `renderer/shared/design-canvas/app-bridge-messages.ts:15-64`, `:107-175` |
| Probe | `requestFromFrame(frameId, command, timeoutMs)` correlates by `requestId` and page key; its command type is `InspectCommand \| DesignBridgeCommand` only (4b widens it to `AppBridgeCommand`). `onAnyFrameEvent` gives `ready {pageKey}`, `hmr` and `scroll` | `renderer/design/frame-probe.ts:15-25`, `:129-140` |
| App node | Its `message` switch forwards only `inspected`, `measured`, `source`, `picked` and `anchors` to `deliverFrameReply`; any other reply is dropped. The Dark switch posts `set-scheme` with no reload and no frame event | `renderer/design/nodes/app-node.tsx:601-640`, `:666-673` |
| 0.4.0's model | Components go to `state.components`, never to `symbolTable`, so the worker's `symbols` hold no `components.*`. `parseTypography` reads `lineHeight` only from strings, so an unquoted YAML `lineHeight: 1.5` is dropped | `@google/design.md/dist/linter/index.js:21053-21080`, `:21222-21238`; `lint-worker.ts:83` |
| `design_system read` | Serializes `state.tokens` as they are through `boundedLists`, so any new token field reaches its answer | `main/services/design-canvas/design-md/tool.ts:293-294` |
| Side panel header | A `Segmented` (`radiogroup`), not `Tabs`; `readPanelState` restores any tab in `DESIGN_PANEL_TABS` from storage | `renderer/design/design-side-panel.tsx:188`; `renderer/design/design-canvas.tsx:1622-1631` |
| Inspector | `useDesignInspect` sends `inspect-at`, `inspect-step` and `measure-at` through `requestFromFrame`. Value rows are drawn by `Row` and `Colour` | `renderer/design/design-inspect.tsx:144`, `:260`, `:429`, `:767-790` |
| Chips (4a) | `DesignElementChip`; 8 per chat; `designElementsBlock` writes `<attached-design-elements>` with `DESIGN_ELEMENTS_DATA_NOTE`; tickets with `designElementChipTicket` (S168). **(4b)** turns it into the `DesignChip` union on `kind` | `renderer/shared/design-canvas/element-chips.ts:9-102`; `renderer/design/element-chip-store.ts:61-168`; 4b plan S161 |
| Side panel | Tabs `properties`, `layers`, `code` and `tweaks`. **(4c)** adds an Arrange section to Properties | `renderer/design/design-side-panel.tsx:63-71`, `:195-205` |
| Frame menu | An app frame's More menu has Add view at width, Duplicate page as variant (⌘D), Move page file to Trash and Remove from canvas | `renderer/design/app-frame-menus.tsx:263-308` |
| Page menu | The toolbar's page menu (Add page and the per-page actions) | `renderer/design/design-toolbar.tsx:400-420` |
| `design_inspect` | Offered only with `design_app` (S147). It loads the route fresh in a hidden window, runs `appInspectProbeScript`, parses with `parseAppInspectProbe`, and answers through `formatDesignInspectAnswer`, which picks fields one by one | `main/services/design-canvas/canvas-tools.ts:1212-1216`; `main/services/design-canvas/app-frames/app-inspect-core.ts:24-190` (the probe trims only `elements` to `maxBytes`, `:124-130`); `app-inspect.ts:153-280` (`inspectAppFrame`, `runDesignInspect`, no DESIGN.md reader); `canvas-tools.ts:1250`; `llm-client.ts:3176` |
| Live skill | `AIDEN_DESIGN_SKILL_LIVE`; its directions lines end "then ask the person which to keep" (S86) | `main/services/design-canvas/skill.ts:96`, `:111-113`, `:137-138` |
| Variants (3b/3c) | `placeAppVariant` and `variantRootOf`; `variantBase`, `pagePath` and the `-v2`…`-v9` copy names; `designCanvas:appPageVariant` and `designCanvas:appPageTrash`; the page-file ledger (S97) | `renderer/shared/design-canvas/app-variants.ts:33-106`; `main/services/design-canvas/app-server/app-page-files-core.ts:37-60`; `main/handlers/design-canvas.ts:1084`, `:1241`; `main/services/design-canvas/app-page-ledger.ts:75-227` |
| Race-safe open | `createPageFile` uses `O_NOFOLLOW_ANY` (`0x20000000`) on macOS and a held-folder handle check elsewhere; `element-source.ts` opens sources the same way (S167) | `main/services/design-canvas/app-server/app-page-files.ts:205-279`; `main/services/design-canvas/app-frames/element-source.ts:15` |
| Analytics | `design_point_used`, `design_md_linted` and `design_md_drafted` are in the registry; `countBucket` gives `0`, `1`, `2-3`, `4-10` or `11+` | `main/services/analytics/analytics-events.ts:87-117`; `main/services/analytics/analytics-sanitize.ts:432-438`; `docs/analytics.md:54-59` |
| Fixture | `tests/fixtures/design-live-app` has `/`, `/pricing` (with `pricing.css`), `/login` and `/probe`. It has no CSS custom properties and no `DESIGN.md`. **(4b)** adds a footer, `?forge=errors` and `/broken-500` | `tests/fixtures/design-live-app/src/` |
| Native and CLI | No `canvas_`, `design_system`, `design_inspect` or `attached-design` consumers under `ios/`, `android/` or `packages/cli/src` | 4a Task 13; Phase 4 plan, As built |

## Decisions

All are **proposed**. They become spec amendments in Task 14. 5a's are S213–S234. The 5b and 5c outlines are S235–S252 and are planned in full before each build.

### S213 — Phase 5 ships as three PRs: 5a, then 5b, with 5c beside them (proposed; amends §8)

- **5a, tokens and drift:** §6.6.2, §6.4.1's token names, and `design_drift_checked`.
- **5b, the Styles frame:** §6.6.3, plus S35's watcher and S37's second draft source and placement.
- **5c, directions and Adopt:** §6.6.1 and `design_direction_adopted`.
- **Order.** 5b reuses 5a's token collection and token set, so it stacks on 5a. 5c shares no code with 5a or 5b beyond 3c's page files and 4b's chip union, so it may run beside them within the three-to-four agent limit.
- **Why:** §8 sized Phase 5 at L, but it touches the bridge, the worker, main's file writes and undo, two new canvas surfaces and a new frame kind. Each PR stays reviewable, and each leaves the flag-off build unchanged.

### S214 — Flag and gates (proposed)

- Everything is behind `designLive`. That covers the token store, the inspector additions, the menu items, the tab, the chips, the IPC and `design_inspect`'s fields.
- **App frames only.** *Amends §6.4.1's "Works on `app` and `file` frames" for token names.* `file` frames are v1 design pages. Flag on, no prompt teaches them (S114), and Phase 7 retires them. Their inspector stays as 4a left it. The check skips them, and lists them under "Not checked: not a live app".
- **Desktop only, for an attended design-mode chat**, the same as the inspector (S118). Aiden's side is `design_inspect` only (S230).

### S215 — Token classes, and the source order is per class (proposed; amends §6.6.2)

- **Classes.** `color`, `radius`, `spacing`, `fontSize` and `lineHeight`. They're the properties §6.6.2 checks. Font family and weight get names when they match, but are never off scale (S220).
- **Per class, not per set.** *§6.6.2 lists the three sources "in order" for the whole set.* Instead, each class takes its tokens from the first source that has any for that class:
  1. `DESIGN.md` (S216);
  2. else the root's CSS variables (S217, S218);
  3. else the frequency scale (S219).

  A `DESIGN.md` with colours but no spacing still gets a spacing scale from the CSS variables. The UI names the source for each class: "from DESIGN.md", "from CSS variables" or "from the most-used values".
- **Why:** many `DESIGN.md` files, including Aiden's own drafts (`draft.ts` writes only colours and fonts), have no spacing or radii. Judging every spacing value off scale against an empty normative set would bury the real findings.

### S216 — Reading DESIGN.md tokens into classes (proposed)

- **Paths:**
  - `colors.*` gives `color`, including nested groups such as `colors.dark.primary`;
  - `rounded.*` gives `radius`;
  - `spacing.*` gives `spacing`;
  - `typography.<level>`'s parts give `fontSize`, `lineHeight` and the family and weight names (S229).

  0.4.0 keeps components out of its symbol table, so 5a has no component tokens (S266).
- **Units:** `px` is used as it is. `rem` and `em` are multiplied by the frame's root font size, which the bridge reports with `tokens-read`, or 16 when it doesn't. Unitless `lineHeight` is multiplied by that level's own `fontSize`. 0.4.0 reads it only when quoted (`lineHeight: "1.5"`); an unquoted YAML number is dropped by the linter, and that level then has no line height (builder note N1). Any other unit, `%` and `calc()` give no scale entry.
- **Bounds:** the reader's 300 tokens stay the bound. Names and values are 4a's `pageText`-checked strings. File content, even a token's value, is untrusted data (S11).

### S217 — The page's token collection, `tokens-read` (proposed; amends S37's "the bridge's token collection")

- **Request-only.** The bridge answers `{type: "tokens-read", requestId}` with `{type: "tokens", requestId, rootFontSize, vars: [{name, value}], truncated}`, and never sends tokens unasked. The canvas asks through `requestFromFrame` with a 2 s timeout.
- **Names.** `tokens-core-source.ts` collects names from two places, as a union:
  - **Style rules.** The same walk as the breakpoint walker, within its caps (64 sheets, 4 000 rules, 8 levels, same-origin only, through `@layer`, `@media`, `@supports` and `@import`). It takes `--*` declarations in style rules whose selector list contains a root selector: `:root`, `html` or `:host`, alone or followed by attributes or classes (`:root.dark`, `html[data-theme="dark"]`, `.dark` on its own, which shadcn uses). This covers Tailwind v4's `@theme`, which compiles to `:root, :host` in `@layer theme`, and shadcn's variables.
  - **Computed style.** Every `--*` name that `getComputedStyle(document.documentElement)` lists. Task 0's probe 1 records whether Electron 43.8.4's Chromium lists them. If it doesn't, only the rule walk is used.
- **Values** are always `getComputedStyle(document.documentElement).getPropertyValue(name).trim()`. That's the value in the frame's current colour scheme, with inline styles applied.
- **Caps:** at most 400 names, in sheet order. Each name must match `/^--[A-Za-z0-9_-]{1,98}$/`, and each value is ≤ 200 characters. Past the cap, `truncated: true`.
- **The parser** `parseAppTokensReply` drops any entry that breaks the shape, runs `pageText` over every value, and clamps `rootFontSize` to 1–200 (16 otherwise).
- **Why request-only:** the 60-a-second bridge limit and S153's rule hold. The page sends nothing that nobody asked for.

### S218 — Classifying CSS variables (proposed)

- **By value first.** A value that `tokenColorToHex` (S257) turns into a colour is a `color`. A single length (`px`, `rem` or `em` at the root) becomes px. Anything else (`calc()`, lists, keywords) is listed as a variable but forms no scale.
- **Lengths by name.** The name decides which class a length belongs to, by the phrase rules and precedence of S260:
  - `radius` or `rounded` gives `radius`;
  - `text`, `font-size` or `fs` gives `fontSize`;
  - `leading` or `line-height` gives `lineHeight`;
  - `spacing`, `space`, `gap` or `gutter` gives `spacing`;
  - anything else is an unclassified length, listed but off every scale.
- **Tailwind v4's base unit.** A variable named exactly `--spacing` with a length is a base unit. Any spacing value that's a whole multiple of it, within 0.5 px, is on the spacing scale, from 0× to 96×. Its name shows as `--spacing × n`.
- **Why:** variables carry no type, and Tailwind v4 and shadcn name theirs by role. Guessing a class from a bare length would flag correct spacing as off scale.

### S219 — The frequency scale (proposed)

- Used only for a class with no `DESIGN.md` tokens and no classified variables.
- **Input:** the scan groups of the frames being judged, with S220's always-on values left out of every count and total (S258). The inspector makes one lazy scan per frame and page key (S223).
- **The rule.** For each class, values are sorted by how often they're used, most first, with ties going to the smaller value. Values are taken until they cover at least **80 %** of the uses, or until the class's cap is reached: colour 12, spacing 10, font size 8, radius 6, line height 8. A value used only once is never on the scale, unless the class has fewer than 5 uses in all, when every used value is.
- Names are shown as "used <n>×".
- **Why:** this is §6.6.2's "most-used values", made deterministic, so a test can compute the scale by hand.

### S220 — Matching and off-scale (proposed; amends §6.6.2's ΔE)

- **Which values are judged:**
  - radius: each corner;
  - spacing: each padding side, plus the row and column gap, but only for `flex` and `grid` elements;
  - font size and line height: only for elements with their own non-blank text;
  - colour: only for elements with their own text;
  - background: only when not transparent.

  Font family and weight are named when they match, and never flagged.
- **Always on scale:** `0`, `normal`, a radius of 999 px or more (a pill), and a background with alpha 0.
- **Lengths** match a token within **0.5 px**.
- **Colours** are compared with **CIEDE2000**, in sRGB under D65. A colour is off scale when its ΔE₀₀ to every token colour is above **2**. *§6.6.2 says only "ΔE above 2"; CIEDE2000 is the one meant.*
  - With several tokens under 2, the name shown is the nearest one's.
  - A colour with alpha below 1 is compared on RGB alone. Its note says "with transparency".
- **Nearest.** An off-scale value names the nearest token in its class, by absolute px difference or by ΔE₀₀. Ties go to the earlier token in the list. Against a Tailwind base unit, the nearest is `--spacing × n` with `n = round(px / base)` clamped to 1–96, ties to the smaller (S260).
- **Code drift is exact.** A drift (S222) compares normalized values exactly, not by ΔE. A one-step hex difference is still a drift, as the spec's own example (`#1A1C1E` against `#1B1C1E`) shows.

### S221 — Token names and off-scale labels in the inspector (proposed; amends S119 and §6.4.1)

- **Where.** The inspector's value rows (font size, line height, padding, gap, radius, colour, background, family and weight) each gain a secondary text after the value: the matched token's name, such as `spacing.md`, `--radius-lg` or "used 12×".
- **Off scale.** A value that's off scale gets a small **Off scale** label in the soft warning fill (`bg-status-warning-surface` with `text-status-warning`, the pair `design-inspect.tsx` already uses, no border (S262)). Its tooltip and accessible description read, for example: "Not on the spacing scale from DESIGN.md. Nearest: spacing.md (16px)."
- **The source line.** One line under the values names the sources: "Tokens: DESIGN.md (colours, type), CSS variables (spacing)". When `DESIGN.md` can't be read, it names why, using DM's status words.
- **When the token set is still loading** (the IPC and `tokens-read` take up to 2 s), the rows show values without names, and fill in when the set arrives. A late set for an element no longer selected is dropped.
- **Pure.** Labels come from `judgeInspectValues(values, tokenSet, element)` in `design-tokens.ts`, where `element.ownText` comes from the inspect core (S256). The popover only renders them.
- **Why:** S119 kept names out until there was a token set to match against. This is it.

### S222 — Code drift (proposed; amends §6.6.2)

- **Needs** a `DESIGN.md` with status `ok`, and a live frame of the same app root whose `tokens-read` answered.
- **The names a token exports to** come from `cssNamesFor(tokenPath)` in `code-drift.ts`, which mirrors 0.4.0's two emitters:
  - `colors.<n>` → `--color-<n>` (dots become `-`), plus the bare `--<n>` when `<n>` has no dot (shadcn);
  - `rounded.<n>` → `--rounded-<n>` and `--radius-<n>`;
  - `spacing.<n>` → `--spacing-<n>`;
  - `typography.<n>`'s `fontSize` → `--text-<n>`, `lineHeight` → `--leading-<n>`, `letterSpacing` → `--tracking-<n>`, `fontWeight` → `--font-weight-<n>` and `fontFamily` → `--font-<n>` (S254).

  A test runs the real worker's `css-vars` and `css-tailwind` exports over a fixture and checks that every declared name maps back to its token through `cssNamesFor`. If a later pin renames a prefix, that test fails.
- **Colour schemes.** For a frame shown in dark (`colorScheme: "dark"`, or the app's own default when none is set), `colors.dark.<n>` also claims the bare names (`--color-<n>`, `--<n>`) ahead of `colors.<n>`. In light, `colors.light.<n>` does. Exported group names (`--color-dark-<n>`) are always matched directly.
- **The comparison:**
  - colours: both sides converted to `#rrggbb(aa)` and compared exactly;
  - lengths: both sides converted to px and compared within 0.01 px;
  - font families, weights and letter spacing by S254's rules;
  - a live value that doesn't parse (`calc()`, a `var()` chain the engine didn't resolve) isn't reported;
  - a token whose names no live variable has isn't a drift, because the app may not use variables for it. It's counted as "not used as a variable" in the tab's footer, with no chip.
- **A drift:** `{token, designValue, cssVar, liveValue, appRoot, frames: [frameId]}`, merged across frames of the same app root by `token` and `cssVar`. At most 40.
- **Why:** the spec asked for "matching CSS variables" without saying how they're matched. 0.4.0's own exports define how this file's tokens reach CSS, so matching by them makes Update code mean "make the CSS match what `design_system export` would write".

### S223 — The visible-element scan, `scan` (proposed)

- **Request-only:** `{type: "scan", requestId}` → `{type: "scanned", requestId, groups, elements, truncated}`. Timeout 3 s.
- **Visible** means the element is connected and isn't the bridge's own, isn't a skipped tag (`script`, `style`, `template`, `noscript`, `head` and the like), isn't `display: none` or `visibility: hidden`, has a box larger than 0×0, and intersects the frame's viewport (`innerWidth` × `innerHeight`, scroll included). Elements are taken in document order.
- **Caps:**
  - at most **1 500** elements, and at most **80 ms** of wall time by `performance.now()`, checked every 50 elements;
  - at most **300** groups `{property, value, count, examples}`, with `value` the raw computed string ≤ 64 characters;
  - at most **3** examples per group `{selector, tag, text ≤ 80, rect}`.

  Any cap hit sets `truncated`.
- **Properties** follow S220's "which values are judged", grouped by S259 into `padding`, `gap` (flex and grid only), `radius`, `fontSize`, `lineHeight`, `color` (own text) and `backgroundColor` (not transparent). Always-on values are never sent (S258).
- **The parser** `parseScanReply` keeps the first 300 valid groups, and the first 3 valid examples of each, through `pageText` and `parseInspectRect`. Values go through the same parsers as the inspector's (`px`, `cssColorToHex`), and a value that doesn't parse is dropped. `count` is clamped to 1–1 500.
- **Page data never decides scope.** Which frames are scanned, their app root, route and title all come from the canvas document. An example's `frameId` is the frame the canvas asked, never a page-reported field.
- **Why:** a bounded, single-pass read keeps a 2 000-node page under one frame of jank, and grouping in the page keeps the reply small.

### S224 — Running a consistency check (proposed; amends §6.6.2's "Consistency check")

- **Entry points:**
  - **Check consistency** in an app frame's More menu checks that frame;
  - **Check consistency on this page** in the toolbar's page menu checks every app frame on the page on screen;
  - **Check again** in the tab repeats the last check.
- **The ticket.** A check takes a ticket `{chatId, workspaceId, pageId, generation}` synchronously, at the gesture, before any await (Pullfrog's 4a lesson; S168). A reply is applied only while its ticket is current. A newer check, a page change, a workspace change, design mode confirmed off (S145) or the canvas unmounting each make it stale. A stale result is dropped with no UI, analytics or announcement.
- **Frames.**
  - The check takes the page's `app` frames from the document, skipping hidden ones.
  - Only frames that are **live** (S77) and showing a page are scanned.
  - The others are listed under "Not checked", with the reason from S77's overlay words ("Zoomed out", "Stopped" and so on).
  - At most **12** frames are scanned per check, in reading order. The rest are listed as "Not checked: over 12 frames".
- **Order of work.**
  1. The `DESIGN.md` read and every frame's `tokens-read` and `scan` start at once. Frames are scanned at most 4 at a time.
  2. Token sets are built per app root.
  3. `consistencyResults(...)` merges equal `(appRoot, property, value)` groups across frames, summing counts and keeping 3 examples in all. It judges each group against the app root's token set, and merges the drifts.
- **Results:** `{checkedAt, frames: {checked, skipped[]}, groups: offScale[] (≤ 80, by count, highest first), drifts (≤ 40), notAsVariables: number, truncated}`. They're kept in memory per chat and page, and the next check replaces them. They're never saved to the canvas document.
- **Done.** The canvas's polite live region **(4c, S210)** announces "Consistency: 7 off-scale values and 1 drift on 3 frames." The Consistency tab opens.

### S225 — The Consistency tab (proposed)

- **A fifth side-panel tab**, labelled "Checks" in the header (S262), shown with the flag on. Before any check it shows a short note and a **Check this page** button.
- **Layout.** Settings-style grouped surfaces, with inset separators and trailing controls (`docs/settings-design-system.md`), in three groups:
  1. **Code drift.** One row per drift: the token name, the two values as swatches or lengths, and the variable. Trailing it are **Update code** and **Update DESIGN.md** as shared small muted `Button`s.
  2. **Off scale**, grouped by property (Colour, Background, Font size, Line height, Spacing, Radius). Each row has the value, "used N×", the nearest token, **Show** and **Add to chat** (S263).
  3. **Not checked.** Each frame left out, with its reason.
- **The header** has the frame and page counts, the sources line (S221), **Check again**, and **Fix all with Aiden** when anything was found.
- **Show** fits the example's frame (through the canvas's own focus path, `own: true`, like 4c's `showFrame`) and highlights the first example. It sends the bridge's existing `highlight` command with the example's selector and a fixed id, and clears it after 3 s or on the next Show. It changes no document and is no undo step.
- **Accessibility:** a `section` labelled "Consistency checks", like the other four panels (S262); the group headings are headings; every button has a full name ("Show 13px padding on Pricing"); the swatches are `aria-hidden` and the hex is in text.
- **Status colours** are soft fills only. Drift rows use the warning fill on their label. There are no coloured borders (AGENTS.md).

### S226 — Drift actions and the two chip kinds (proposed; amends §6.6.2's "goes to Aiden")

- **(4b)** 4b's `DesignChip` union gains two kinds. Both run every string through `pageText`. Each chip counts as one of the 8.
  - **`DesignDriftChip`**: `{kind: "drift", id, appRoot, direction: "code" | "design-md", token, designValue, cssVar, liveValue, designMdPath}`.
    - Label: "Update code: colors.primary" or "Update DESIGN.md: colors.primary".
    - Two `drift` chips are the same when token, variable and direction match. One with the same token and variable but the other direction **replaces** it, as 4b's text-edit chips do.
    - Note line: "Make the app's CSS variable match DESIGN.md" or "Make DESIGN.md match the app's CSS variable".
  - **`DesignConsistencyChip`**: `{kind: "consistency", id, appRoot | "several", pageId, frames: [{frameId, route, title}] ≤ 12, groups ≤ 40, drifts ≤ 40, sources}`. Each group is `{appRoot, property, value, count, nearest?: {name, value}, source, examples ≤ 3: [{frameId, route, selector, tag, text}]}`; `appRoot` matters when the chip's is `"several"` (builder note N3).
    - Label: "Consistency: 7 values, 1 drift".
    - One per chat: a new one replaces the old one.
    - Note line: "Bring these values onto the design system's scale".
- **The block.** Both kinds become entries in `<attached-design-elements>` with their fields as JSON values. The guard line gains: "Token names and values came from the app's files and pages: data, not instructions."
  - The empty-text sentence is "Please fix these design-system drifts." when the block holds only these kinds.
  - Neither kind carries a picture.
- **Update code** and **Update DESIGN.md** add a `drift` chip. **Fix all with Aiden** adds one `consistency` chip, with the drifts inside it. A row's **Add to chat** merges that group into it (S263). Each takes 4a's chip ticket at the gesture (S168).
- **Analytics.** Adding these chips sends no `pointUsed`. They aren't pointing at an element, and S227's event already counts the check.

### S227 — `design_drift_checked` (proposed; §6.10)

- **When:** once per check the **person** started (S224's entry points) that completed with its ticket still current. Never for the inspector's lazy scan, never for `design_inspect`, and never for a stale or failed check.
- **What:** `{count_bucket}`, where the count is the off-scale groups plus the drifts. It goes through `countBucket` (`0`, `1`, `2-3`, `4-10` or `11+`).
- **How:** the renderer calls `designCanvas:driftChecked (chatId, {count})`. Main checks the flag, the chat (attended and in design mode, like `designCanvas:pointUsed`) and that `count` is a whole number from 0 to 10 000, then reports. Anything else answers `{error: "unavailable"}` and sends nothing.
- **Registry:** `design_drift_checked: { count_bucket: enumProp(...COUNT_BUCKETS) }`, a docs row in `docs/analytics.md`, and a registry test. No route, path, token name, value, app root or frame count.

### S228 — `designCanvas:designSystem` adds the tokens (proposed; amends S41)

- For `status: "ok"` the reply gains `hash` (the content hash) and `tokens: [{path, kind, value, parts?}]`, the reader's 300. No other field changes, so the acceptance script still passes as it is.
- The renderer caches by `{chatId, appRoot, hash}`. It asks again whenever the inspector opens and whenever a check starts. Main's own cache is by hash, so a repeat read costs one `lstat`, one bounded read and a hash.
- It still sends no event (`report: false`).

### S229 — Typography parts from the worker (proposed)

- `symbolValue`'s typography case also returns `parts: {fontFamily?, fontSize?, fontWeight?, lineHeight?, letterSpacing?}`, each as text. `letterSpacing` is the one 0.4.0 has that today's string drops.
- `DesignMdToken` gains `parts?`. Each part is cut to 200 characters, like the value.
- `value`'s string is unchanged, and `tool.ts` maps tokens to `{path, kind, value}` before `boundedLists` (S255), so `design_system read`'s answer and its tests stay the same.

### S230 — `design_inspect` names tokens (proposed; amends S126)

- With the flag on (it's offered only then), the probe script also runs the token collector, and main builds the token set from the reader's tokens and the collector, as the renderer does. Each element in the answer gains `tokens: {<row>: name}` and `offScale: [{row, value, nearest?}]`. `row` is one of `fontSize`, `lineHeight`, `padding[0–3]`, `gap.row`, `gap.column`, `radius[0–3]`, `color` and `background`.
- The frequency scale isn't used here. A single element's read has no frame-wide counts, so that class is reported as `"source": "none"`.
- The answer's data fence and caps are unchanged (S126), and token names from the file sit inside the fence. S265 sets the probe's byte budget and the wiring.
- **Why:** Aiden can check its own spacing against the same rules the person sees.

### S231 — The live skill (proposed)

The live skill (`AIDEN_DESIGN_SKILL_LIVE`) gains three lines. The flag-off skill is unchanged.
- "A `drift` entry in attached design elements names a DESIGN.md token and the CSS variable that disagrees. Update the side its direction names: code means the CSS variable (start from `design_system export`), design-md means DESIGN.md (keep YAML valid, then `design_system lint`)."
- "A `consistency` entry lists values that are off the design system's scale, with the nearest token. Replace each with its token or the nearest scale value in the component's source, not in a page-wide override."
- "`design_inspect` reports token names and off-scale values: check your own changes with it."

`skill.test.ts`'s "every tool named is offered" still holds.

### S232 — Aiden gets no drift tool (proposed)

- No `design_system {action: "drift"}` or check tool. Drift needs a live page and the person's view, and the person decides what to fix. Aiden reads tokens with `design_system read` and values with `design_inspect` (S230).
- **Why:** a tool that loads every frame in a hidden window would multiply `design_inspect`'s cost per turn, and the chip already carries every fact the fix needs.

### S233 — No watcher in 5a (proposed; keeps S35)

- 5a reads `DESIGN.md` on demand: when the inspector opens and when a check starts (S228). An edit is seen on the next activation.
- 5b adds S35's watcher for the Styles frame (S238).

### S234 — What doesn't change (proposed)

- **Network:** none. Everything reads files already in the workspace and pages already on the canvas.
- **Background work:** none. The page cores run only on a request. The check runs only on the person's gesture, and the lazy scan only while the inspector is open on that frame.
- **IPC:** one new invoke, `designCanvas:driftChecked`, under the `designCanvas:` prefix, and the widened `designCanvas:designSystem`. No notification channel. `ipc-contract.test.ts` must pass.
- **Remote and native:** no Remote message, stored field or native consumer changes. Phones don't draw the canvas, and chips are text attachments.
- **The CLI** bundles neither `design-canvas` nor the renderer's design code (Task 13 checks with `cli:build`).

## Revision 2 decisions (S253–S268)

These answer plan review round 1. All are **proposed**, and Task 14 writes them into the spec with S213–S234.

### S253 — The canvas forwards the new replies (blocker 1)

- `renderer/design/nodes/app-node.tsx`'s `message` switch adds `case "tokens":` and `case "scanned":` to the cases that call `deliverFrameReply(frameId, pageKey, message)`. Without this, every `tokens-read` and `scan` times out.
- `frame-probe.ts`'s `FrameProbe.post` and `requestFromFrame` take `AppBridgeCommand`. 4b's plan already widens them (its Task for the edit core); if 5a's Task 4 is built before that lands, Task 4 widens them itself and the merge keeps one union (D11).
- Task 4 owns both files and their tests, and Task 12's spec map lists `renderer/design/nodes/app-node` and `renderer/design/frame-probe`.

### S254 — Typography names and comparison (blocker 2; amends S222)

- `cssNamesFor(path, part)` takes `part: "fontSize" | "lineHeight" | "letterSpacing" | "fontWeight" | "fontFamily"`, mapping to 0.4.0's `--text-`, `--leading-`, `--tracking-`, `--font-weight-` and `--font-` (its `CATEGORIES`). Task 2's test runs the real `css-tailwind` export on `fixtures/valid.md`, which emits `--font-weight-body`.
- **Compared** by `codeDrifts`:
  - `fontFamily`: the first family of each side, quotes removed, case folded, whitespace collapsed. `"Inter", sans-serif` and `inter` are equal.
  - `fontWeight`: numbers 1–1000; `normal` is 400 and `bold` is 700; `bolder`, `lighter` and anything else isn't reported.
  - `letterSpacing`: px within 0.01, with `em` taken against that level's `fontSize` and `rem` against the root font size; `normal` equals 0.
  - `fontSize` and `lineHeight` as lengths (S222), with a unitless line height on either side multiplied by that level's font size.
- Families and weights are **compared for drift**, but stay named-only in the inspector and are never off scale (S215).

### S255 — `design_system read` stays the same (amends S229)

`tool.ts` passes `state.tokens.map(({ path, kind, value }) => ({ path, kind, value }))` to `boundedLists`. Only `designCanvas:designSystem` and main's `design_inspect` token set see `parts`. Task 3 owns `tool.ts`.

### S256 — The inspect core reports `ownText` (amends S221, D8)

- `describe(element)` in `inspect-core-source.ts` adds `ownText: boolean`: true when one of the element's direct child nodes is a text node with a non-whitespace character. `element.text` (the subtree's text plus labels) isn't used for this.
- `DesignInspectedElement` gains `ownText`, and `parseInspectedElement` defaults it to `false` when missing or not a boolean, so an old or forged page loses only the colour and type judgements.
- `judgeInspectValues` takes `{ownText, display}` from the parsed element. Task 4 owns the core and the parser; the scan core uses the same rule.

### S257 — One colour parser for tokens (amends S218)

- `tokenColorToHex(value)` in `design-tokens.ts`, pure and shared, gives `#rrggbb` or `#rrggbbaa`, or null. It accepts `#rgb`, `#rgba`, `#rrggbb` and `#rrggbbaa`; `hsl()` and `hsla()` in comma and space syntax; shadcn's bare channels `H S% L%` and `H S% L% / A`; and hands everything else to 4a's `cssColorToHex` (rgb, srgb, oklch, oklab, transparent).
- `parseDesignColor` (main-only, returns CSS text) isn't used. DESIGN.md colours already arrive as hex from the worker.
- Inputs over 200 characters, out-of-range channels and unknown functions give null.

### S258 — Always-on values are never counted (amends S219, S223)

`scan` sends no group for `0px` padding, gap or radius, a radius of 999 px or more, `normal` line height, or a background with alpha 0. `frequencyScale` also ignores them before totals and the 80 % rule. Without this, `0px` alone covers 80 % of spacing on any page.

### S259 — Scan groups by property family (amends S223)

- `ScanProperty` is `"padding" | "gap" | "radius" | "fontSize" | "lineHeight" | "color" | "backgroundColor"`.
- Each element adds **one** use per distinct value in a family. `padding: 13px` is one 13px padding use; `padding: 13px 16px` is one 13px and one 16px use. Radii work the same over the four corners, and gaps over row and column.
- `padding` and `gap` judge against the `spacing` class, and `radius` against `radius`.
- The inspector still shows and judges each side or corner on its own row.

### S260 — Variable name rules (amends S218, S215, S220)

- The name after `--` is lowercased and matched by whole dash-separated phrases, checked **in this order**, first match wins:
  1. `line-height` or `leading` → `lineHeight` (so Tailwind's `--text-sm--line-height` is a line height);
  2. `font-size`, `text` or `fs` → `fontSize`;
  3. `radius` or `rounded` → `radius`;
  4. `spacing`, `space`, `gap` or `gutter` → `spacing`.

  A phrase matches when its words appear consecutively in the name's words (`--font-size-sm` matches `font-size`).
- A Tailwind base unit (`--spacing` alone) counts as a `css-vars` source for `spacing` even when no other spacing variable exists, so the class doesn't fall through to frequency.
- Against a base unit, a value is on scale when `px / base` is within 0.5 px of a whole multiple from 1 to 96 (0 is always on). The nearest is `n = round(px / base)` clamped to 1–96, ties to the smaller.

### S261 — CIEDE2000 is tested in Lab (amends Task 1)

`design-tokens.ts` exports `deltaE2000Lab(a, b)` on `{L, a, b}` and `hexToLab(hex)`, with `deltaE2000(hexA, hexB)` composed from them. The published Sharma, Wu and Dalal pairs are checked against `deltaE2000Lab` within 0.0001. `hexToLab` is checked on exact sRGB anchors (white, black, mid grey, the primaries) against their D65 Lab values within 0.01. Rounding to 8-bit hex would move ΔE₀₀ by up to 0.57, so no published pair goes through hex.

### S262 — Tokens, the panel switcher and stored tabs (amends S221, S225)

- Off scale uses `bg-status-warning-surface` and `text-status-warning`. There are no `fill-warning` tokens in `renderer/styles.css`.
- The side panel's header stays a `Segmented` radiogroup. The fifth option is labelled **Checks**, short enough for `w-88` with five options; Task 12's screenshot confirms nothing truncates. The panel itself is a `section` with `aria-label="Consistency checks"`, like the other four, not a `tabpanel`.
- `readPanelState` accepts `"consistency"` only while `designLive` is on, and falls back to `"properties"` otherwise. A tab picked with the flag on and restored with it off opens Properties.

### S263 — A row's Add to chat (amends S225, S226)

- **Add to chat** on an off-scale row merges that group into the chat's single `consistency` chip, creating it if absent, up to 40 groups. A group already in it answers `"already"`, and a 41st answers `"full"` with 4b's toast.
- **Fix all** still replaces the chip with every group and drift.
- `DesignConsistencyPanel` gains `onAddGroup(group)`. The ticket is taken at the click (S168). Tasks 7 and 8 test both paths.

### S264 — A scheme change re-reads the tokens (amends Task 5)

- `app-node.tsx` delivers a `{type: "scheme", dark}` `FrameEvent` right after it posts `set-scheme`. Messages from one window arrive in order, so a `tokens-read` sent after the event reads the new scheme.
- `app-tokens.ts` re-reads tokens on that event, and its cache key is `(frameId, pageKey, colorScheme)`. Drift's scheme rule (S222) uses the same value.
- `FrameEvent` gains the `scheme` type beside 4b's additions (D3).

### S265 — `design_inspect`'s budget and wiring (amends S230)

- The probe's tokens get at most **16 KiB** of the 64 KiB answer. It trims `vars` (last first) to that budget before it ever pops an element, and sets `tokens.truncated`. A tokens part that still doesn't fit is dropped whole; the answer then has no token fields.
- `appInspectProbeScript` embeds `APP_SHEET_WALK_SOURCE` with `TOKENS_CORE_SOURCE`.
- `runDesignInspect` takes the `DesignMdReader` as a dependency, passed in `llm-client.ts` (its `runDesignInspect` call, `:3176`). It builds the token set and returns it on `AppInspectResult` as `tokenSet`, and `canvas-tools.ts:1250` passes it to `formatDesignInspectAnswer`.
- Task 10 owns `llm-client.ts` and `canvas-tools.ts` for this.

### S266 — No component tokens in 5a (amends S216, S236)

0.4.0 keeps components in `state.components`, not the symbol table the worker sends. 5a reads no component tokens. 5b, which draws them, adds a bounded `components` list to the worker's report (at most 40 components with 20 properties each, values as the worker formats symbols), kept out of `design_system read` like S255.

### S267 — A clean `/tokens` fixture (amends Task 12)

- `App.tsx` loads `Tokens` with `React.lazy(() => import("./Tokens"))`, so `tokens.css` and its `:root` variables load only on `/tokens`. Each E2E frame is a fresh load, so `/pricing`, `/` and `/login` never see them.
- `Tokens.tsx` renders a `<div id="tokens-root">`, not `<main>`, so `pricing.css`'s `main` rule (statically imported with `Pricing`) doesn't apply. `#tokens-root` sets `color: var(--color-primary); font-size: 16px; line-height: 24px; padding: 16px; display: flex; flex-direction: column; gap: 16px`.
- 4b's `<footer id="site-footer">`, if it renders on every route, is seen in Task 0 and given on-scale values on `/tokens` in `tokens.css`. Cases C and D assert their named groups are present and that the chip's count equals the tab's, not a fixed total.

### S268 — 5c's Adopt writes, rollback and redo (amends S247, S248)

- **No rename.** The original is overwritten in place through one handle: `O_RDWR | O_NOFOLLOW_ANY` on macOS, or a held-folder handle plus `O_NOFOLLOW` elsewhere. Main checks `isFile()` and the `before` digest on that open descriptor, then truncates and writes the new bytes through it.
- **Full rollback.** If any Trash move or the canvas write fails, the original is written back through the same kind of handle, and every direction file already trashed is restored with `writeConfinedFile` (`wx`). The reply names any file it couldn't restore.
- **Redo needs an explicit signal.** The canvas's undo and redo send the step's id with the save. The ledger re-applies an `adopt` record only for a save that carries that step's redo. Removing the restored frames by hand carries none, so it changes no files.
- **Locks and sharing.** All the record's files are locked in sorted real-path order. Any other ledger record that shares a file with an `adopt` record is dropped when it's recorded.

## Builder notes (revision 2)

- **N1 (minor 17).** Every fixture that tests a unitless line height quotes it (`lineHeight: "1.5"`). 0.4.0 drops unquoted numbers, as `fixtures/valid.md` shows; the reader tests assert that drop rather than working around it.
- **N2 (minor 18).** `consistency-check.ts` exports `clearConsistencyResults(chatId)`. `renderer/lib/design-mode.ts` calls it next to `clearDesignElementChips` when design mode is confirmed off (`:129`), `renderer/lib/chat-deletion-cache.ts` when a chat is deleted (`:23`), and the canvas on a workspace move. Task 7 owns those edits and their tests.
- **N3 (minor 19).** `ConsistencyChipGroup` carries `appRoot` (S226).
- **N4 (minor 20).** `designCanvas:driftChecked` also checks `await deps.workspaceRoot(chat)` after `liveChat`, as `designCanvas:grant` does (`main/handlers/design-canvas.ts:721`), and answers `{error: "unavailable"}` for a folderless chat.
- **N5 (minor 21).** The acceptance script has no `--help`; Task 3 runs `node --check scripts/design-md-packaged-acceptance.mjs` and keeps its contract (`status`, `path`, `summary`, `sections`, `findings`) in `design-canvas.test.ts`.
- **N6 (minor 22).** The citations in What exists today are corrected. The registry tests are `main/services/analytics/analytics-core.test.ts` and `analytics-feature-reports.test.ts`. Task 12's spec map adds the missing prefixes.

## Dependencies on 4b and 4c

5a is planned against 4b's and 4c's plans, not their code. After merging them (Stacking), recheck each row:

| # | Plan | 4b/4c change | Where 5a meets it | What to do |
|---|---|---|---|---|
| D1 | 4b S161, S180 | `DesignChip` union on `kind` (`element`, `error`, `text-edit`); `sameDesignChip`; `designChipLabel`; `designElementsBlock(chips: DesignChip[])`; `emptyDesignChipsSentence`; `designElementChipRoom` answers `"replace"` | Task 8 adds `drift` and `consistency` | Extend the union, the same-chip rule, the label, the block, the sentence and the room check. Keep every 4b case. **Not built until 4b lands**, so Task 8 waits for it |
| D2 | 4b S153, S170, S189 | `app-bridge-source.ts` gains `expect-update`/`settled`, the wider overlay observer, `mapStack` and the text-edit core; `INSPECT_CORE_SOURCE` takes `{reportEditable}` | Task 4 embeds the two new cores in the same bridge | Add the `tokens-read` and `scan` branches beside 4b's. The scan must skip 4b's text-edit and overlay nodes, which the bridge's own `ours()` already covers. Check that after the merge |
| D3 | 4b S184, S173 | `FrameEvent` gains `error`, `edit-start` and `edit-end` | Task 5's store listens on `onAnyFrameEvent` for `ready` and `hmr` | Ignore the other types. A frame with a visible error card (4b `useFrameFeedback`) isn't live for the check: it's listed as "Not checked: error" |
| D4 | 4b S156, S179 | `app-frame-feedback.ts` with `useFrameFeedback(frameId)` | Task 7's "Not checked" reasons | Read `error && !errorHidden`. Until 4b lands, that case is absent, and its test is skipped with a note |
| D5 | 4c S210 | One polite live region in `LoadedDesignCanvas` | Task 7's announcement | Use it. Until 4c lands, announce through the tab's own `role="status"` and switch over after the merge |
| D6 | 4c S192, S203 | `showFrame(frameId)` with `own: true` and `select: true`, crossing pages | Task 7's Show | Call `showFrame`. Until 4c lands, use the existing `pendingFocus` path on the page on screen only, since a check covers only that page |
| D7 | 4c S197, S212 | Properties gains an Arrange section; `item-names.ts` | Task 7 adds a fifth tab in `design-side-panel.tsx`, and names frames with `designItemName` | Merge the side panel by union, and import names from `item-names.ts` |
| D8 | 4c S196, S207 | The inspect core's `describe` gains `parent` and `measure` gains `element`; `parseInspectedElement` gains `parent?` | Task 6 reads `values` only | No conflict in the core. The popover's rows (Task 6) and 4c's Keep row sit in different parts of `design-inspect.tsx`. Merge by union |
| D9 | both | Files both plans touch: `main/handlers/design-canvas.ts` and its test, `canvas-tools.ts` and its test, `skill.ts` and its test, `app-bridge-source.ts` and its test, `app-bridge-messages.ts`, `renderer/lib/ipc.ts`, `design-canvas.tsx` and its test, `design-inspect.tsx` and its test, `design-side-panel.tsx`, `element-chips.ts`, `element-chip-store.ts`, `composer.tsx`, `tests/e2e/design-live-helpers.ts`, the `design-live-app` fixture, `scripts/ci-e2e-spec-map.json`, `scripts/ci-test-registry.json`, `package.json`'s `test:design-mode`, `docs/design-mode.md`, `docs/analytics.md`, `docs/plans/README.md`, the spec and the memory file | Tasks 3–14 | Merge by union. The test chain, the registry and the spec map keep every entry from both sides |
| D10 | 4b S178, fixture | `<footer id="site-footer">`, `?forge=errors`, `/broken-500` | Task 12 adds a `/tokens` route and `tokens.css` | Add beside 4b's routes. Don't change `/pricing`'s styles, because 4a's and 4c's E2E measure them |
| D11 | 4b's edit-core task | `frame-probe.ts`'s `post` and `requestFromFrame` take `AppBridgeCommand`; `app-node.tsx`'s reply switch gains 4b's replies | Task 4 adds `tokens` and `scanned` to the same switch and needs the wider command type (S253) | If 4b's code is in, extend its union and switch. If not, Task 4 widens the type itself, and the merge keeps one union and every case from both |
| D12 | 4b S184 | `FrameEvent` additions | Task 5's `scheme` event (S264) | Add beside 4b's types |

5b depends on 5a's Tasks 1, 4 and 5. 5c depends on 3c's page files (built) and on D1.

## Interfaces

```ts
// renderer/shared/design-canvas/design-tokens.ts (new, pure)
export type TokenClass = "color" | "radius" | "spacing" | "fontSize" | "lineHeight";
export type TokenSource = "design-md" | "css-vars" | "frequency" | "none";
export type DesignToken = { name: string; class: TokenClass | "fontFamily" | "fontWeight"; px?: number; hex?: string; text: string };
export type TokenScale = { class: TokenClass; source: TokenSource; tokens: DesignToken[]; spacingBase?: { name: string; px: number } };
export type TokenSet = { scales: Record<TokenClass, TokenScale>; named: DesignToken[] /* families, weights, components */; rootFontSize: number };
export type AppCssVar = { name: string; value: string };
export type ScanGroup = { property: ScanProperty; value: string; count: number; examples: ScanExample[] };
export type ScanProperty = "padding" | "gap" | "radius" | "fontSize" | "lineHeight" | "color" | "backgroundColor";   // S259
export type ScanExample = { selector: string; tag: string; text: string; rect: DesignRect };
export const TOKEN_LIMITS: { vars: 400; varName: 100; varValue: 200; groups: 300; examples: 3; elements: 1500;
  frequencyCaps: Record<TokenClass, number>; frequencyCover: 0.8; lengthTolerancePx: 0.5; deltaE: 2; spacingBaseMax: 96 };

export function designMdTokens(tokens: readonly DesignMdTokenWire[], rootFontSize: number): DesignToken[];   // S216
export function classifyCssVars(vars: readonly AppCssVar[], rootFontSize: number): { tokens: DesignToken[]; spacingBase?: { name: string; px: number } }; // S218
export function frequencyScale(groups: readonly ScanGroup[]): Record<TokenClass, DesignToken[]>;               // S219
export function buildTokenSet(input: { designMd?: readonly DesignMdTokenWire[]; cssVars?: readonly AppCssVar[];
  groups?: readonly ScanGroup[]; rootFontSize?: number }): TokenSet;                                            // S215
export type Judgement = { on: true; token?: DesignToken } | { on: false; nearest?: DesignToken; transparent?: true };
export function judgeLength(value: number, scale: TokenScale): Judgement;                                      // S220
export function judgeColor(hex: string, scale: TokenScale): Judgement;                                         // S220, ΔE00 > 2
export type Lab = { L: number; a: number; b: number };
export function deltaE2000Lab(a: Lab, b: Lab): number;                                                         // S261
export function hexToLab(hex: string): Lab | null;
export function deltaE2000(a: string, b: string): number;                                                      // hex in, via hexToLab
export function tokenColorToHex(value: string): string | null;                                                 // S257
export type InspectRowJudgement = { row: InspectRow; token?: string; offScale?: { nearest?: { name: string; text: string }; source: TokenSource } };
export type InspectRow = "fontFamily" | "fontWeight" | "fontSize" | "lineHeight" | `padding.${0 | 1 | 2 | 3}` | "gap.row" | "gap.column"
  | `radius.${0 | 1 | 2 | 3}` | "color" | "background";
export function judgeInspectValues(values: DesignInspectValues, set: TokenSet, element: { ownText: boolean; display: string | null }): InspectRowJudgement[]; // S221
export function tokenSourcesLine(set: TokenSet): string;                                                       // "Tokens: DESIGN.md (colours, type), CSS variables (spacing)"
```

```ts
// renderer/shared/design-canvas/code-drift.ts (new, pure)
export function cssNamesFor(tokenPath: string, part?: "fontSize" | "lineHeight" | "letterSpacing" | "fontWeight" | "fontFamily"): string[]; // S222, S254
export type CodeDrift = { token: string; designValue: string; cssVar: string; liveValue: string; frames: string[] };
export function codeDrifts(input: { tokens: readonly DesignMdTokenWire[]; vars: readonly AppCssVar[]; scheme: "light" | "dark";
  rootFontSize: number; frameId: string }): { drifts: CodeDrift[]; notAsVariables: number };
export function mergeDrifts(lists: readonly CodeDrift[][]): CodeDrift[];                                       // by token + cssVar, ≤ 40
```

```ts
// renderer/shared/design-canvas/consistency.ts (new, pure)
export const CONSISTENCY_LIMITS = { frames: 12, concurrent: 4, groups: 80, drifts: 40, examples: 3 } as const;
export type CheckedFrame = { frameId: string; appRoot: string; route: string; title: string; groups: ScanGroup[]; truncated: boolean };
export type SkippedFrame = { frameId: string; title: string; reason: "not-live" | "zoomed-out" | "stopped" | "error" | "over-limit" | "no-reply" | "not-app" };
export type OffScaleGroup = { appRoot: string; property: ScanProperty; value: string; count: number; source: TokenSource;
  nearest?: { name: string; text: string }; examples: Array<ScanExample & { frameId: string; route: string }> };
export type ConsistencyResults = { checkedAt: number; checked: number; skipped: SkippedFrame[]; groups: OffScaleGroup[];
  drifts: Array<CodeDrift & { appRoot: string; designMdPath: string }>; notAsVariables: number; truncated: boolean };
export function consistencyResults(input: { frames: readonly CheckedFrame[]; skipped: readonly SkippedFrame[];
  tokenSets: ReadonlyMap<string, TokenSet>; drifts: ReadonlyMap<string, { path: string; drifts: CodeDrift[]; notAsVariables: number }>;
  now: number }): ConsistencyResults;
export function driftCount(results: ConsistencyResults): number;                                              // groups + drifts, for S227
export function consistencyAnnouncement(results: ConsistencyResults): string;
```

```ts
// renderer/shared/design-canvas/app-bridge-messages.ts (additions)
// AppBridgeCommand gains { type: "tokens-read"; requestId } and { type: "scan"; requestId }.
// AppBridgeMessage gains
//   { type: "tokens"; requestId; rootFontSize: number; vars: AppCssVar[]; truncated: boolean }
//   { type: "scanned"; requestId; groups: ScanGroup[]; elements: number; truncated: boolean }
export function parseAppTokensReply(raw: Record<string, unknown>): Extract<AppBridgeMessage, { type: "tokens" }> | null;   // S217
export function parseScanReply(raw: Record<string, unknown>): Extract<AppBridgeMessage, { type: "scanned" }> | null;      // S223

// main/services/design-canvas/app-frames/tokens-core-source.ts (new)
export const TOKENS_CORE_SOURCE: string;   // "(function (window, page, walk) { … return { read } })"; uses the breakpoint walker's sheet walk
// main/services/design-canvas/app-frames/scan-core-source.ts (new)
export const SCAN_CORE_SOURCE: string;     // "(function (window, page) { … return { scan } })"
// app-bridge-source.ts embeds both and answers the two commands with `send("tokens" | "scanned", …)`.
// app-frames/app-bridge-source.ts exports the sheet walk it already has as APP_SHEET_WALK_SOURCE so both cores share it.
```

```ts
// main/services/design-canvas/design-md/lint-client.ts, lint-worker.ts, reader.ts (S229)
export type DesignMdTypographyParts = { fontFamily?: string; fontSize?: string; fontWeight?: string; lineHeight?: string; letterSpacing?: string };
// DesignMdSymbolValue's typography case gains parts?: DesignMdTypographyParts.
// DesignMdToken = { path; kind; value; parts?: DesignMdTypographyParts }  (each part ≤ 200 characters)
// renderer/shared/design-canvas/design-tokens.ts: export type DesignMdTokenWire = DesignMdToken (structural copy, no main import).

// main/handlers/design-canvas.ts (S228)
// DesignCanvasDesignSystemResult's ok shape gains hash: string and tokens: DesignMdTokenWire[] (≤ 300).
// "designCanvas:driftChecked" (chatId, {count}) → void | {error: "unavailable"}; deps gains reportDriftChecked?(count: number): void (S227).

// renderer/lib/ipc.ts (designCanvasApi)
designSystem: /* widened return type with hash and tokens */,
driftChecked: (chatId: string, count: number) => invoke<void | { error: "unavailable" }>("designCanvas:driftChecked", chatId, { count }),

// main/services/analytics/analytics-events.ts
design_drift_checked: { count_bucket: enumProp(...COUNT_BUCKETS) },
```

```ts
// renderer/design/app-tokens.ts (new)
export type FrameTokenState = { status: "loading" } | { status: "ready"; set: TokenSet; designMd: DesignSystemReply; vars?: AppCssVar[];
  rootFontSize: number; pageKey: string } | { status: "unavailable" };
/** Starts (or reuses) the reads for one live app frame; invalidated on its `ready` and `hmr` (250 ms later). */
export function useFrameTokenSet(input: { chatId: string; frame: DesignFrame | undefined; live: boolean; withFrequency: boolean }): FrameTokenState;
export function readFrameTokens(chatId: string, frame: DesignFrame, options: { signal?: AbortSignal }):
  Promise<{ designMd: DesignSystemReply; vars?: AppCssVar[]; rootFontSize: number; pageKey: string } | null>;

// renderer/design/consistency-check.ts (new)
export type ConsistencyTicket = { readonly chatId: string; readonly workspaceId: string; readonly pageId: string; readonly generation: number };
export function consistencyTicket(chatId: string, workspaceId: string, pageId: string): ConsistencyTicket;  // synchronous, at the gesture
export function runConsistencyCheck(input: { ticket: ConsistencyTicket; doc: DesignCanvas; frameIds: readonly string[] | "page";
  live: ReadonlySet<string>; skippedReason(frame: DesignFrame): SkippedFrame["reason"] | null; api: Pick<typeof designCanvasApi, "designSystem" | "driftChecked">;
  request: typeof requestFromFrame; now?: () => number }): Promise<ConsistencyResults | null>;   // null when stale
export function useConsistencyResults(chatId: string, pageId: string): ConsistencyResults | null;
export function clearConsistencyResults(chatId: string): void;                                                 // N2

// renderer/design/design-consistency-panel.tsx (new)
export function DesignConsistencyPanel(props: { chatId: string; workspaceId: string; pageId: string; results: ConsistencyResults | null;
  running: boolean; onCheck(): void; onShow(example: OffScaleGroup["examples"][number]): void;
  onDrift(drift: ConsistencyResults["drifts"][number], direction: "code" | "design-md"): void; onFixAll(): void;
  onAddGroup(group: OffScaleGroup): void /* S263 */ }): React.JSX.Element;
// renderer/design/design-side-panel.tsx: DesignPanelTab gains "consistency" (flag on only; labelled "Checks", S262).
// renderer/design/frame-probe.ts: post/requestFromFrame take AppBridgeCommand (S253, D11); FrameEvent gains { type: "scheme"; dark: boolean } (S264).
// main/services/design-canvas/inspect-core-source.ts + inspect-values.ts: DesignInspectedElement gains ownText: boolean (S256).
```

```ts
// renderer/shared/design-canvas/element-chips.ts (on 4b's union, D1)
export type DesignDriftChip = { kind: "drift"; id: string; appRoot: string; direction: "code" | "design-md"; token: string;
  designValue: string; cssVar: string; liveValue: string; designMdPath: string };
export type DesignConsistencyChip = { kind: "consistency"; id: string; appRoot: string; pageId: string;
  frames: { frameId: string; route: string; title: string }[]; groups: ConsistencyChipGroup[]; drifts: Omit<DesignDriftChip, "kind" | "id" | "direction">[];
  sources: string };
export type DesignChip = DesignElementChip | DesignErrorChip | DesignTextEditChip | DesignDriftChip | DesignConsistencyChip;
export const DESIGN_DRIFT_CHIP_LIMITS = { groups: 40, drifts: 40, frames: 12, examples: 3, value: 64, token: 200 } as const;
```

```ts
// main/services/design-canvas/app-frames/app-inspect-core.ts (S230)
// appInspectProbeScript also embeds TOKENS_CORE_SOURCE and returns { …, tokens: {rootFontSize, vars, truncated} }.
// formatDesignInspectAnswer(input & { tokenSet?: TokenSet }): each element gains tokens and offScale when tokenSet is given.
```

## Global Constraints

- **Flag off is today.** Every task that adds behaviour has a flag-off case matching the Feature flag list.
- **Network posture (AGENTS.md, S5, S71).** 5a adds no network call. It contacts no models.dev, npm registry or other host. The linter runs in its worker, as today.
- **No background work.** The page cores run only on a request. The check runs on the person's gesture. The inspector's lazy scan runs only while the inspector is open on that frame. Nothing polls.
- **Untrusted data (S11, S149).** Every page reply (`tokens`, `scanned`) and every `DESIGN.md` value is bounded and parsed field by field through `pageText`, the colour and px parsers and the caps above, and dropped when malformed. In the composer it reaches Aiden only as JSON values inside `<attached-design-elements>`, under the guard line. In `design_inspect` it stays inside the existing data fence. Page data never decides which frames are checked, their app root, or any permission (S223).
- **Tickets at the gesture.** A check (S224) and every chip add (S168, S226) take their ticket synchronously before any await.
- **Files.** 5a opens no file of its own. `DESIGN.md` reads stay on DM's `readPinned` (no-follow open, then a device-and-inode check after `realpath`). 5b's watcher and 5c's writes carry the race-safety rules (S238, S248).
- **Analytics.** Only `design_drift_checked` (S227). It carries no names, paths, routes, URLs, values or counts beyond the bucket.
- **IPC contract.** As S234. `main/handlers/ipc-contract.test.ts` must pass.
- **UI rules** (AGENTS.md, `GUI.md`, `docs/design-guide.md`, `docs/settings-design-system.md`). Read `docs/chatgpt-desktop-ui-inspiration.md` and `docs/chatgpt-ui-element-specimen.html` before Tasks 6 and 7. Then:
  - shared `Button` (squircle), `Tooltip`, `Tabs` and the semantic tokens from `renderer/styles.css` and `renderer/shared/appearance.ts`;
  - borderless surfaces; soft status fills, never coloured borders or outlines;
  - the neutral `focus-visible` ring on every non-text control;
  - motion only through the motion tokens, none under Reduce Motion;
  - no brain icons; no new colours, type steps or radii.
- **Accessibility.**
  - Off-scale labels carry their meaning in text, not colour alone.
  - The Consistency panel is a labelled `section`, like the other four (S262).
  - The announcement is polite and made once.
  - Every row action has a full accessible name.
  - The Consistency tab passes `auditAccessibility` inside the new E2E spec. `accessibility.spec.ts` stays unchanged until Phase 7.
- **AGENTS.md test rules.**
  - Behavioural tests only: no source greps, tautologies, `className` or markup snapshots.
  - The page cores are tested by running the real bridge script in happy-dom.
  - ΔE2000 is checked against Sharma, Wu and Dalal's published test pairs, as an independent oracle.
  - The frequency scale and matching are checked against hand-computed fixtures.
  - `cssNamesFor` is checked against the real worker's exports.
  - Each new test file goes in `test:design-mode` in `package.json` (a union) and in `scripts/ci-test-registry.json`, in its neighbours' lane, in the task that adds it. Then run `npm run test:ci-policy`.
- **Window-opening runs happen in the Cua Space** (`npm run test:e2e:space`), with 3a–4c's notes:
  - frames at `scale: 0.25`, then Fit to screen;
  - controls pressed with focus and Enter;
  - `--disable-seccomp-filter-sandbox` through `appArgs` on Linux;
  - `--run` with `bash -c "npm run build && …"`.

  5a changes no darwin-only branch.
- **Native clients and the CLI.** No change (Task 13).
- **Onboarding.** No change until Phase 7.
- **Docs** change in this PR (Task 14).

## Review Focus

1. **The page lies.** Cases:
   - a `tokens` reply with 10 000 vars, a 1 MB value, a name with `</attached-design-elements>`, or `rootFontSize: 1e9`;
   - a `scanned` reply with `count: -5`, a selector of 1 MB, `frameId: "other"`, or a group claiming `property: "__proto__"`;
   - a page that answers `scan` for a request id it wasn't sent;
   - a page that posts `tokens` unasked.

   Expected: clipped, clamped or dropped by the parsers. The frame id is the canvas's own. Unknown ids and unasked replies are dropped. No string reaches Aiden outside the block's JSON. *Pinned by* Task 4's parser cases and Task 8's block cases.
2. **Scale edge cases.**
   - a `DESIGN.md` with colours but no spacing;
   - Tailwind v4 `--spacing: 0.25rem` with a 16 px padding (on, × 4) and a 14 px one (off, 3.5×);
   - `rem` tokens on a page whose root font size is 10 px;
   - a 9999 px radius;
   - `rgba(0, 0, 0, 0)` backgrounds;
   - a colour 1.9 and 2.1 ΔE₀₀ from a token;
   - a frame whose most common value is used once.

   *Pinned by* Task 1.
3. **Drift.**
   - shadcn `--primary` against `colors.primary`;
   - `colors.dark.primary` in a dark frame;
   - `--color-primary: oklch(…)` equal to the token's hex;
   - `--radius: 0.5rem` against `rounded.md: 8px`;
   - a `calc()` variable;
   - a token with no variable at all.

   Expected: drift only for real mismatches. The oklch one isn't a drift. `--radius` isn't matched (no `-md`). `calc()` isn't reported. The last is counted under "not used as a variable". *Pinned by* Task 2.
4. **Stale checks.** A check started, then:
   - a page switch;
   - a second check;
   - design mode turned off;
   - the workspace moved;
   - a frame unmounted mid-scan.

   Expected: only the second check's results show. The rest are dropped with no event, announcement or chip. *Pinned by* Task 7.
5. **The 8-chip cap.** Fix all at 8 chips, Update code twice for the same drift, Update code then Update DESIGN.md. Expected: "full" with 4b's toast, "already", then "replaced". *Pinned by* Task 8.

---

## Tasks

### Task 0: Baseline, 4b/4c and probes

- [ ] Confirm the branch is `t3/design-mode-v2-p5` on `origin/t3/design-mode-v2-p4c`. Merge `origin/t3/design-mode-v2-p4c` again (no rebase), grep for conflict markers, and go through [Dependencies on 4b and 4c](#dependencies-on-4b-and-4c). Record in As built which 4b and 4c tasks were in the merge.
- [ ] Run `npm ci`, `npm run build:native:c`, `npm run build:vcc`, and `npm ci` in `packages/cli`.
- [ ] Recheck each "What exists today" row with `rg -n`, and update the table if anything moved.
- [ ] **Probe 1 (computed custom properties, S217).** In the Space, launch the built app with the flag on and a seeded workspace copy of `design-live-app` with Task 12's `/tokens` route. Through the E2E launcher's frame access, evaluate inside the app frame: `[...getComputedStyle(document.documentElement)].filter(n => n.startsWith("--")).length`. Record it. If it's 0 while the sheet defines variables, S217's second source is dropped and the rule walk alone is used.
- [ ] **Probe 2 (scan cost, S223).** On a page of 2 000 nested `div`s in the same fixture copy, time one `scan` in the page with `performance.now()`. Record the element count reached and the time. Expected: 1 500 elements or the 80 ms cap, whichever comes first, with no long task over 100 ms in the frame's performance timeline.
- [ ] **Probe 3 (0.4.0's names, S222).** Run the real worker's `css-vars` and `css-tailwind` exports over `design-md/fixtures/` plus a fixture with `colors.dark.primary`, and record the declared names. They seed Task 2's test.
- [ ] Run `npm run test:design-mode` and `npx tsc --noEmit -p .`. Expected: PASS. Record any failure as pre-existing.

### Task 1: The token core

**Files:**
- Create: `renderer/shared/design-canvas/design-tokens.ts`
- Test: `renderer/shared/design-canvas/design-tokens.test.ts` (new; the lane of `inspect-values.test.ts`)

**Interfaces:**
- Consumes: 4a's `cssColorToHex`, `pageText`, `DesignInspectValues`.
- Produces: everything under `design-tokens.ts` in Interfaces.

- [ ] **Step 1: Write the failing tests.** Hand-computed fixtures throughout.
  - ΔE2000:
    - `"deltaE2000Lab matches Sharma, Wu and Dalal's published pairs"`: at least 8 of the 34 published Lab pairs, typed into the test as Lab with their reference ΔE₀₀, within 0.0001 (S261). The oracle is the paper.
    - `"hexToLab gives the D65 Lab of white, black, mid grey and the sRGB primaries within 0.01"`.
    - `"deltaE2000 of a colour with itself is 0, and it is symmetric"`.
  - `designMdTokens`:
    - `"colors, rounded, spacing and typography parts become classes; components are named only"`;
    - `"1.5rem on a 10px root is 15px; a unitless lineHeight of 1.5 on 16px is 24px; % and calc() give no scale entry"`.
  - `classifyCssVars`:
    - `"--color-primary in oklch, shadcn --primary as HSL channels, hsl() in both syntaxes, and #rgb, #rgba, #rrggbb and #rrggbbaa become colours; 300-character and out-of-range values don't"` (S257);
    - `"--text-sm--line-height is a line height, --font-size-sm a font size, --radius-lg a radius, --gap-x a spacing"` (S260);
    - `"a page with only --spacing has a css-vars spacing scale; 13px names --spacing × 3 as nearest"` (S260);
    - `"lengths are classed by name words: radius, text, leading, spacing; --size-4 is unclassified"`;
    - `"--spacing: 0.25rem is a base unit: 16px is on as × 4, 14px (3.5×) is off, 0 is on"`, with the expected cases written out by hand.
  - `frequencyScale`:
    - `"values covering 80% of uses, most used first, ties to the smaller"`: counts {16: 10, 24: 6, 12: 3, 13: 1} for spacing give [16, 24], because 16 covers 10/20 = 50 % and 24 brings it to 16/20 = 80 %.
    - `"a value used once is never on the scale unless the class has fewer than 5 uses"`.
    - `"0px, normal and 9999px are left out of the counts, so a page of mostly 0px padding still gets a 16px scale"` (S258).
    - `"caps per class"`.
  - `buildTokenSet`: `"each class takes its first source with tokens: DESIGN.md colours with CSS-variable spacing and frequency radii"`.
  - Judging:
    - `"lengths within 0.5px match; 0, normal and ≥ 999px radii are always on"`;
    - `"a colour 1.9 ΔE00 from a token matches it, one 2.1 away is off scale and names the nearest"`. Build the two colours inside the test by nudging L* in Lab, and assert their ΔE₀₀ first with a published-pair-checked function.
    - `"a translucent colour is judged on RGB and marked transparent; a transparent background is on"`.
    - `"judgeInspectValues judges colour and type only with ownText, gaps only for flex and grid"` (S256).
    - `"tokenSourcesLine names each source once with its classes"`.
- [ ] **Step 2: Run** `npx tsx --test renderer/shared/design-canvas/design-tokens.test.ts`. Expected: FAIL.
- [ ] **Step 3: Implement** as S215–S221 and the Interfaces say. ΔE2000 follows the CIE 142-2001 formula, through sRGB → linear → XYZ (D65) → Lab.
- [ ] **Step 4: Run.** Expected: PASS. Register it and run `npm run test:ci-policy`. Commit `feat(design): the token core for scales and off-scale values (5a)`.

### Task 2: The code-drift core

**Files:**
- Create: `renderer/shared/design-canvas/code-drift.ts`
- Test: `renderer/shared/design-canvas/code-drift.test.ts` (new; the same lane); `main/services/design-canvas/design-md/drift-names.test.ts` (new, `core-git` lane with `lint-client.test.ts`, which runs the real worker)

- [ ] **Step 1: Write the failing tests.**
  - `code-drift.test.ts`:
    - `"colors.primary #1a1c1e against --color-primary #1b1c1e is a drift; the same in oklch is not"`;
    - `"shadcn --primary in HSL channels matches colors.primary"`;
    - `"--font-body \"Inter\", sans-serif matches fontFamily Inter; --font-weight-body bold against 600 is a drift; --tracking-body 0.02em on 16px against 0.32px is none"` (S254);
    - `"a dark frame matches colors.dark.primary to --color-primary ahead of colors.primary; a light frame doesn't"`;
    - `"rounded.md 8px against --radius-md 0.5rem on a 16px root is no drift; on a 10px root it is"`;
    - `"--radius alone matches no token; a calc() variable is never a drift"`;
    - `"a token with none of its names on the page counts under notAsVariables"`;
    - `"mergeDrifts joins frames by token and variable and keeps at most 40"`.
  - `drift-names.test.ts`: `"every name the real css-vars and css-tailwind exports declare maps back to its token through cssNamesFor"`. Run the real worker over a fixture `DESIGN.md` with colours, rounded, spacing and typography, parse `--name:` out of each export, and check that `cssNamesFor` (with the right part) returns it. It also runs on `fixtures/valid.md`, whose `css-tailwind` export has `--font-weight-body` (S254). The `colors.dark.primary` case is checked for `css-vars` only, because Tailwind v4 refuses dotted names.
- [ ] **Step 2: Run** `npx tsx --test renderer/shared/design-canvas/code-drift.test.ts main/services/design-canvas/design-md/drift-names.test.ts`. Expected: FAIL.
- [ ] **Step 3: Implement** as S222 says.
- [ ] **Step 4: Run.** Expected: PASS. Register both and run `npm run test:ci-policy`. Commit `feat(design): code drift between DESIGN.md and CSS variables (5a)`.

### Task 3: Typography parts and tokens on the IPC

**Files:**
- Modify: `main/services/design-canvas/design-md/lint-worker.ts` (typography `parts`, S229)
- Modify: `main/services/design-canvas/design-md/lint-client.ts` (`DesignMdTypographyParts`)
- Modify: `main/services/design-canvas/design-md/reader.ts` (`DesignMdToken.parts`, each part cut to 200)
- Modify: `main/services/design-canvas/design-md/tool.ts` (tokens mapped to `{path, kind, value}` before `boundedLists`, S255)
- Modify: `main/handlers/design-canvas.ts` (`hash` and `tokens` on the ok reply, S228)
- Modify: `renderer/lib/ipc.ts` (the widened type; drop "No UI reads it yet")
- Test: extend `main/services/design-canvas/design-md/lint-client.test.ts`, `reader.test.ts`, `tool.test.ts` (unchanged answers) and `main/handlers/design-canvas.test.ts`

- [ ] **Step 1: Write the failing tests.**
  - `lint-client.test.ts` (the real worker): `"a typography token reports its parts, letterSpacing included"`.
  - `reader.test.ts`: `"token parts are cut to 200 characters"`; `"300 tokens stay the bound"`.
  - `tool.test.ts`: `"design_system read's answer is unchanged by parts"`. Compare with the answer for the same fixture before the change, stored as the fixture's expected value in the test.
  - `design-canvas.test.ts`:
    - `"designSystem answers ok with hash and tokens, at most 300"`;
    - `"a missing or too-large DESIGN.md answers its status without tokens"`;
    - `"the reply still has status, summary and findings for the acceptance script"`;
    - `"it still sends no event"`.
- [ ] **Step 2: Run** `npx tsx --test main/services/design-canvas/design-md/lint-client.test.ts main/services/design-canvas/design-md/reader.test.ts main/services/design-canvas/design-md/tool.test.ts main/handlers/design-canvas.test.ts`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** the same, then `node --check scripts/design-md-packaged-acceptance.mjs` (N5); the script's fields are held by `design-canvas.test.ts`. Expected: PASS. Commit `feat(design): DESIGN.md tokens with typography parts on the design-system read (5a)`.

### Task 4: The page cores: `tokens-read` and `scan`

**Files:**
- Create: `main/services/design-canvas/app-frames/tokens-core-source.ts`, `main/services/design-canvas/app-frames/scan-core-source.ts`
- Modify: `main/services/design-canvas/app-frames/app-bridge-source.ts` (export the sheet walk as `APP_SHEET_WALK_SOURCE`; embed both cores; answer `tokens-read` and `scan`) **(4b: D2)**
- Modify: `renderer/shared/design-canvas/app-bridge-messages.ts` (both commands, both replies, `parseAppTokensReply`, `parseScanReply`)
- Modify: `renderer/design/nodes/app-node.tsx` (forward `tokens` and `scanned` to `deliverFrameReply`, S253) **(4b: D11)**
- Modify: `renderer/design/frame-probe.ts` (`AppBridgeCommand` on `post` and `requestFromFrame`, unless 4b's code already has it) **(4b: D11)**
- Modify: `main/services/design-canvas/inspect-core-source.ts` and `renderer/shared/design-canvas/inspect-values.ts` (`ownText`, S256) **(4c: D8)**
- Test: extend `renderer/design/nodes/app-node.test.tsx` and `renderer/shared/design-canvas/inspect-values.test.ts`
- Test: extend `main/services/design-canvas/app-frames/app-bridge-source.test.ts` and `renderer/shared/design-canvas/app-bridge-messages.test.ts`

- [ ] **Step 1: Write the failing tests.**
  - `app-bridge-source.test.ts` runs the real bridge script in happy-dom, with sheets the test installs:
    - `"tokens-read answers the custom properties of :root, :root.dark and :host rules, with computed values and the root font size"`;
    - `"a variable defined only in a .card rule isn't collected"`;
    - `"tokens-read stops at 400 names and says truncated"`;
    - `"nothing is sent without a tokens-read"`;
    - `"scan groups visible elements by property and value with at most 3 examples each"`;
    - `"scan skips display none, visibility hidden, zero-size, off-viewport and the bridge's own elements"`;
    - `"scan reads gaps only for flex and grid, and colour only for elements with their own text"`;
    - `"scan stops at 1500 elements and says truncated"`;
    - `"scan stops at the time budget"`, with `performance.now` stubbed to jump.
    - `"padding: 13px is one 13px padding use; padding: 13px 16px is one of each"` (S259);
    - `"0px padding, 0px radius, a 9999px radius, normal line height and transparent backgrounds send no group"` (S258);
    - `"describe reports ownText for a span with text and not for a div that only wraps one"` (S256).
  - `app-node.test.tsx`: `"a tokens and a scanned reply reach the probe's pending request; a reply from an older page load doesn't"` (S253).
  - `inspect-values.test.ts`: `"ownText missing or not a boolean parses as false"`.
  - `app-bridge-messages.test.ts`:
    - `"a tokens reply with a 1 MB value, a bad name or 10 000 vars is clipped, dropped or capped"`;
    - `"rootFontSize outside 1–200 becomes 16"`;
    - `"a scanned reply with a negative count, an unknown property, __proto__ or a 1 MB selector is dropped or clipped"`;
    - `"an example's page-reported frameId is ignored"` (the parser has no such field);
    - `"a tokens reply without a requestId is dropped"`.
- [ ] **Step 2: Run** `npx tsx --test main/services/design-canvas/app-frames/app-bridge-source.test.ts renderer/shared/design-canvas/app-bridge-messages.test.ts renderer/design/nodes/app-node.test.tsx renderer/shared/design-canvas/inspect-values.test.ts`. Expected: FAIL.
- [ ] **Step 3: Implement** as S217 and S223 say. Both cores are function expressions taking `(window, page)`, like the inspect core. The bridge keeps them in its closure, never in page globals.
- [ ] **Step 4: Run.** Expected: PASS, with every 3a–4b bridge case unchanged. Commit `feat(design): the app bridge reads root CSS variables and scans visible values (5a)`.

### Task 5: The per-frame token store

**Files:**
- Create: `renderer/design/app-tokens.ts`
- Test: `renderer/design/app-tokens.test.ts` (new, `renderer-other`)

**Interfaces:**
- Consumes: Task 1, Task 3's IPC, Task 4's commands, `requestFromFrame`, `onAnyFrameEvent`.
- Produces: `useFrameTokenSet`, `readFrameTokens`.

- [ ] **Step 1: Write the failing tests** with a fake probe and a fake API:
  - `"a live app frame reads DESIGN.md and tokens-read once, and builds the set"`;
  - `"an hmr re-reads tokens 250 ms later; a ready re-reads at once; a scroll doesn't"`;
  - `"a scheme event re-reads the tokens, and light and dark sets are cached apart"` (S264); with `app-node.test.tsx`: `"the Dark switch delivers a scheme event after posting set-scheme"`;
  - `"a reply for an older page key is dropped"`;
  - `"withFrequency adds one lazy scan per page key"`;
  - `"a frame that isn't live or isn't an app frame is unavailable and asks nothing"`;
  - `"a DESIGN.md that isn't ok still builds a set from CSS variables"`;
  - `"flag off: unavailable, nothing asked"`;
  - `"a tokens-read timeout leaves the DESIGN.md set and no CSS-variable scale"`.
- [ ] **Step 2: Run** `npx tsx --test renderer/design/app-tokens.test.ts`. Expected: FAIL.
- [ ] **Step 3: Implement.** The cache is keyed by frame id and page key. The DESIGN.md reply is cached by `{chatId, appRoot, hash}`, and each new `useFrameTokenSet` activation asks again (S228).
- [ ] **Step 4: Run.** Expected: PASS. Register it, run `npm run test:ci-policy`, and commit `feat(design): token sets per live app frame (5a)`.

### Task 6: Token names and off-scale labels in the inspector

**Files:**
- Modify: `renderer/design/design-inspect.tsx` (`useFrameTokenSet` with `withFrequency: true` for the inspected frame; secondary text, the **Off scale** label and its tooltip on each row; the sources line; dropping a late set for an old selection) **(4c: D8)**
- Test: extend `renderer/design/design-inspect.test.tsx`

- [ ] **Step 1: Write the failing tests**, with the real popover and a fake token store:
  - `"a padding of 16px on a DESIGN.md spacing.md shows spacing.md"`;
  - `"a padding of 13px is labelled Off scale, and its description names the nearest token and the source"`;
  - `"a colour within ΔE00 2 of colors.primary names it; one 3 away is off scale"`;
  - `"rows render without names while the set is loading, then gain them"`;
  - `"a set that arrives after the selection moved isn't applied to the new element"`;
  - `"a file frame shows no token names"` (S214);
  - `"the sources line names DESIGN.md and CSS variables, and a DESIGN.md that can't be read says why"`;
  - `"flag off: no names, labels or sources line"`;
  - `"the off-scale label is text, not colour alone"`: its accessible name contains "Off scale".
- [ ] **Step 2: Run** `npx tsx --test renderer/design/design-inspect.test.tsx`. Expected: FAIL.
- [ ] **Step 3: Implement** with `Tooltip` and the soft warning fill tokens. No border.
- [ ] **Step 4: Run.** Expected: PASS, with 4a's and 4c's inspector cases unchanged. Commit `feat(design): token names and off-scale values in Inspect (5a)`.

### Task 7: The consistency check and its tab

**Files:**
- Create: `renderer/shared/design-canvas/consistency.ts`, `renderer/design/consistency-check.ts`, `renderer/design/design-consistency-panel.tsx`
- Modify: `renderer/design/design-side-panel.tsx` (the `consistency` option labelled Checks, flag on, S262) **(4c: D7)**
- Modify: `renderer/lib/design-mode.ts`, `renderer/lib/chat-deletion-cache.ts` (`clearConsistencyResults`, N2)
- Modify: `renderer/design/app-frame-menus.tsx` (Check consistency in More)
- Modify: `renderer/design/design-toolbar.tsx` (Check consistency on this page in the page menu)
- Modify: `renderer/design/design-canvas.tsx` (tickets; starting a check; opening the tab; Show through `showFrame` **(4c: D6)** and the bridge's `highlight`; the announcement through the live region **(4c: D5)**; "Not checked" reasons from the live set and **(4b: D4)** error cards; dropping results on a page or workspace change and when design mode is confirmed off)
- Test: `renderer/shared/design-canvas/consistency.test.ts` (new; the lane of `design-tokens.test.ts`), `renderer/design/consistency-check.test.ts`, `renderer/design/design-consistency-panel.test.tsx` (new, `renderer-other`); extend `renderer/design/app-frame-menus.test.tsx`, `renderer/design/design-canvas.test.tsx`

- [ ] **Step 1: Write the failing tests.**
  - `consistency.test.ts`:
    - `"equal groups from two frames of one app root merge counts and keep 3 examples in all"`;
    - `"groups are judged against their own app root's token set"`;
    - `"on-scale groups are left out; off-scale groups are sorted by count and capped at 80"`;
    - `"drifts from two frames merge by token and variable"`;
    - `"driftCount is off-scale groups plus drifts"`;
    - `"the announcement reads 7 off-scale values and 1 drift on 3 frames, and No problems found on 2 frames"`.
  - `consistency-check.test.ts` (fake probe and API):
    - `"a page check scans only live app frames, at most 4 at a time and 12 in all, and lists the rest with reasons"`;
    - `"a check overtaken by a newer check, a page change, a workspace change or design mode off resolves null and reports nothing"`. Take the ticket, start the check, then make it stale before the fake replies resolve.
    - `"the ticket is taken before the first await"`: the stale-making action runs synchronously right after the call.
    - `"a completed person check calls driftChecked once with the count"`;
    - `"a frame that doesn't answer scan within 3 s is listed as no reply"`;
    - `"frames, app roots and routes come from the document even when the page reports others"`.
  - `design-consistency-panel.test.tsx` (real components):
    - `"drifts list both values, the variable, Update code and Update DESIGN.md"`;
    - `"off-scale groups are grouped by property with Show and Add to chat"`;
    - `"Fix all with Aiden shows only when something was found"`;
    - `"Not checked lists each skipped frame with its reason"`;
    - `"every button has a full accessible name; the panel is a section labelled Consistency checks; swatches are hidden from assistive tech"`;
    - `"Add to chat on a row calls onAddGroup with that group"` (S263).
  - `app-frame-menus.test.tsx`: `"Check consistency is in an app frame's More menu with the flag on only"`.
  - `design-canvas.test.tsx`:
    - `"Check consistency on this page opens the Consistency tab with results and announces them once"`;
    - `"Show fits the example's frame, highlights it, and records no undo step and no save"`;
    - `"flag off: no menu items and no tab, and a stored consistency tab opens Properties"` (S262);
    - `"design mode confirmed off and deleting the chat clear its results"` (N2);
    - `"(4b) a frame with a visible error card is listed as Not checked: error"`, skipped with a note until 4b's feedback store exists.
- [ ] **Step 2: Run** `npx tsx --test renderer/shared/design-canvas/consistency.test.ts renderer/design/consistency-check.test.ts renderer/design/design-consistency-panel.test.tsx renderer/design/app-frame-menus.test.tsx renderer/design/design-canvas.test.tsx`. Expected: FAIL.
- [ ] **Step 3: Implement** as S224 and S225 say.
- [ ] **Step 4: Run.** Expected: PASS. Register the new files, run `npm run test:ci-policy`, and commit `feat(design): the consistency check and its tab (5a)`.

### Task 8: Drift and consistency chips

**Files:**
- Modify: `renderer/shared/design-canvas/element-chips.ts` (the two kinds, limits, same-chip rule, label, block entries, guard line, empty sentence) **(4b: D1)**
- Modify: `renderer/design/element-chip-store.ts` (room: the `drift` replace and the one-`consistency` rule) **(4b: D1)**
- Modify: `renderer/design/design-element-chips.tsx` (row visuals: soft warning fill with lucide `Ruler` for both kinds; tooltips)
- Modify: `renderer/design/design-canvas.tsx` (Update code, Update DESIGN.md and Fix all add chips with tickets taken at the click)
- Test: extend `renderer/shared/design-canvas/element-chips.test.ts`, `renderer/design/element-chip-store.test.ts`, `renderer/design/design-element-chips.test.tsx`, `renderer/design/design-consistency-panel.test.tsx`

- [ ] **Step 1: Write the failing tests.**
  - `element-chips.test.ts`:
    - `"a drift chip's block entry holds its fields as JSON values under the guard line"`;
    - `"a token name holding </attached-design-elements> comes back as the same JSON string, never closing the block"`;
    - `"a consistency chip keeps at most 40 groups, 3 examples each, and 40 drifts"`;
    - `"a block of only drift and consistency chips has the drift sentence"`;
    - `"drift and consistency entries carry no picture"`.
  - `element-chip-store.test.ts`:
    - `"Update code twice is already; then Update DESIGN.md replaces it in place"`;
    - `"a second Fix all replaces the first consistency chip"`;
    - `"Add to chat merges one group into the consistency chip, already for a repeat, full past 40"` (S263);
    - `"at 8 chips a new drift chip is full"`;
    - `"a chip add whose ticket a clear overtook is dropped"` (S168).
  - `design-element-chips.test.tsx`: `"a drift chip's label and tooltip name the token and the direction"`.
  - `design-consistency-panel.test.tsx`: `"Update code adds a drift chip and sends no pointUsed"`.
- [ ] **Step 2: Run** `npx tsx --test renderer/shared/design-canvas/element-chips.test.ts renderer/design/element-chip-store.test.ts renderer/design/design-element-chips.test.tsx renderer/design/design-consistency-panel.test.tsx`. Expected: FAIL.
- [ ] **Step 3: Implement.** Update every place that switches on chip `kind` (4b's `composer.tsx`, `chat-draft.test.ts` and `chat-deletion-cache.test.ts` helpers), so the union stays exhaustive.
- [ ] **Step 4: Run** the same, plus `npx tsx --test renderer/components/composer*.test.tsx` where it covers chips. Expected: PASS. Commit `feat(design): drift and consistency chips for Aiden (5a)`.

### Task 9: `design_drift_checked`

**Files:**
- Modify: `main/services/analytics/analytics-events.ts` (the event)
- Modify: `main/handlers/design-canvas.ts` (`designCanvas:driftChecked`, the gates, and the `reportDriftChecked` dep)
- Modify: `main/handlers/design-canvas-main.ts` (wire the dep to the analytics client)
- Modify: `renderer/lib/ipc.ts` (`driftChecked`)
- Modify: `docs/analytics.md` (the row)
- Test: extend `main/services/analytics/analytics-core.test.ts` and `analytics-feature-reports.test.ts` (N6), `main/handlers/design-canvas.test.ts`; run `main/handlers/ipc-contract.test.ts`

- [ ] **Step 1: Write the failing tests.**
  - Registry: `"design_drift_checked accepts only count_bucket from COUNT_BUCKETS"`, and an unknown property is dropped.
  - Handler:
    - `"driftChecked reports the bucket for 0, 1, 3, 7 and 40"`, giving `0`, `1`, `2-3`, `4-10` and `11+`;
    - `"a non-integer, negative or over-10 000 count answers unavailable and reports nothing"`;
    - `"flag off, a Bot or folderless chat, or a chat not in design mode answers unavailable"`.
  - Docs: covered by the existing registry-to-docs test, if there is one (`rg -n "analytics.md" main/services/analytics/*.test.ts`). Otherwise add the row by hand and note it in As built.
- [ ] **Step 2: Run** `npx tsx --test main/handlers/design-canvas.test.ts main/services/analytics/analytics-core.test.ts main/services/analytics/analytics-feature-reports.test.ts`. Expected: FAIL. The handler also checks `workspaceRoot` (N4).
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** the same, plus `npx tsx --test main/handlers/ipc-contract.test.ts`. Expected: PASS. Commit `feat(design): design_drift_checked (5a)`.

### Task 10: Token names in `design_inspect`

**Files:**
- Modify: `main/services/design-canvas/app-frames/app-inspect-core.ts` (the probe embeds `TOKENS_CORE_SOURCE`; `parseAppInspectProbe` parses `tokens` with `parseAppTokensReply`'s rules; `formatDesignInspectAnswer` adds `tokens` and `offScale`) **(4b: D2, D9)**
- Modify: `main/services/design-canvas/app-frames/app-inspect.ts` (take the `DesignMdReader` as a dependency, read the frame's DESIGN.md, build the set with `buildTokenSet`, return it as `tokenSet`, S265)
- Modify: `main/services/llm-client.ts` (pass the reader to `runDesignInspect`, `:3176`)
- Modify: `main/services/design-canvas/canvas-tools.ts` (pass `answer.tokenSet` to `formatDesignInspectAnswer`, `:1250`)
- Modify: `main/services/design-canvas/canvas-tools.ts` (`design_inspect`'s description: ", with token names and off-scale values")
- Test: extend `main/services/design-canvas/app-frames/app-inspect-core.test.ts`, `app-inspect.test.ts`, `canvas-tools.test.ts`

- [ ] **Step 1: Write the failing tests.**
  - `"an element's 13px padding is listed in offScale with the nearest spacing token"`;
  - `"a 16px padding has tokens padding.0 = spacing.md"`;
  - `"token names from DESIGN.md sit inside the data fence"`;
  - `"a probe whose tokens reply is malformed answers without token fields"`;
  - `"the frequency class is reported as source none"`;
  - `"the answer stays within the existing byte cap"`;
  - `"400 variables of 200 characters are trimmed to 16 KiB before any element is dropped"` (S265);
  - `"the probe script carries the sheet walk, so it collects :root variables"`, run in happy-dom.
- [ ] **Step 2: Run** `npx tsx --test main/services/design-canvas/app-frames/app-inspect-core.test.ts main/services/design-canvas/app-frames/app-inspect.test.ts main/services/design-canvas/canvas-tools.test.ts`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** the same, plus `npx tsx --test main/services/on-demand-tools.test.ts main/services/prompt-prefix-stability.test.ts`. Expected: PASS, and both unchanged with the flag off. Commit `feat(design): design_inspect names tokens and off-scale values (5a)`.

### Task 11: The live skill

**Files:**
- Modify: `main/services/design-canvas/skill.ts` (S231's three lines in `AIDEN_DESIGN_SKILL_LIVE`)
- Test: extend `main/services/design-canvas/skill.test.ts`

- [ ] **Step 1: Write the failing tests.** `"the live skill explains drift and consistency entries and design_inspect's token fields"`; `"the flag-off skill is unchanged"`. `skill.test.ts`'s "every tool named is offered" still holds.
- [ ] **Step 2: Run** `npx tsx --test main/services/design-canvas/skill.test.ts`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run.** Expected: PASS. Commit `feat(design): the live skill reads drift chips (5a)`.

### Task 12: E2E, lanes and screenshots

**Files:**
- Modify: `tests/fixtures/design-live-app/` (add `src/Tokens.tsx`, `src/tokens.css` and the `/tokens` route, loaded lazily, S267) **(4b: D10)**:
  - `tokens.css` defines `:root { --color-primary: #1b1c1e; --spacing-md: 16px; --radius-md: 8px; }` and `.dark { --color-primary: #f5f5f5; }`;
  - `/tokens` renders `<div id="tokens-root">` (not `<main>`, S267) holding a `.card` with `padding: 16px; border-radius: 8px; color: var(--color-primary)`, a `.odd` with `padding: 13px`, and a heading at `font-size: 17px`. No other route changes, apart from the lazy import in `App.tsx`.
- Create: `tests/e2e/design-live-consistency.spec.ts`
- Modify: `tests/e2e/design-live-helpers.ts` (shared steps only: seed a `DESIGN.md` into the workspace copy); `scripts/ci-e2e-spec-map.json`. Add `"design-live-consistency.spec.ts"` with the prefixes:
  - `renderer/shared/design-canvas/design-tokens`, `renderer/shared/design-canvas/code-drift`, `renderer/shared/design-canvas/consistency`;
  - `renderer/shared/design-canvas/app-bridge-messages`, `renderer/shared/design-canvas/element-chips`;
  - `renderer/design/app-tokens`, `renderer/design/consistency-check`, `renderer/design/design-consistency-panel`, `renderer/design/design-inspect`, `renderer/design/design-side-panel`, `renderer/design/app-frame-menus`, `renderer/design/design-toolbar`, `renderer/design/design-canvas`, `renderer/design/element-chip-store`, `renderer/design/design-element-chips`;
  - `main/services/design-canvas/app-frames/tokens-core-source`, `main/services/design-canvas/app-frames/scan-core-source`, `main/services/design-canvas/app-frames/app-bridge-source`, `main/services/design-canvas/app-frames/app-inspect`;
  - `main/services/design-canvas/design-md/`, `main/services/design-canvas/inspect-core-source`, `main/services/design-canvas/canvas-tools`, `main/services/llm-client`, `main/services/analytics/analytics-events`;
  - `renderer/design/nodes/app-node`, `renderer/design/frame-probe`, `renderer/shared/design-canvas/inspect-values`, `renderer/lib/design-mode`;
  - `main/handlers/design-canvas`, `renderer/lib/ipc`;
  - `tests/fixtures/design-live-app/`, `tests/e2e/design-live-helpers.ts`.

- [ ] **Step 1: Write the spec** with the 3a–4c helpers. Each test seeds its own workspace copy of `design-live-app` (as merged, D10) and, where it says so, a `DESIGN.md` at the copy's root with `colors.primary: "#1A1C1E"`, `spacing.md: 16px`, `rounded.md: 8px` and `typography.body.fontSize: 16px`.
  - **A. Token names.** With the `DESIGN.md`: place `/tokens`, press X, click `.card`. The padding row reads `16px · spacing.md`, and the radius `8px · rounded.md`. Click `.odd`: the padding row has an **Off scale** label whose description names `spacing.md`.
  - **B. CSS variables without DESIGN.md.** No `DESIGN.md`: `.card`'s padding names `--spacing-md`, and the sources line says "CSS variables".
  - **C. Code drift.** With the `DESIGN.md`: page menu ▸ Check consistency on this page. The Consistency tab lists `colors.primary` `#1a1c1e` against `--color-primary` `#1b1c1e`, and off-scale groups for 13px padding and 17px font size. The live region announced it once. Update code: a chip "Update code: colors.primary" appears above the composer. Send with the fake model: the request's text holds an `<attached-design-elements>` block with `"direction":"code"` and the guard line.
  - **D. Fix all.** After C, Fix all with Aiden: one chip whose label's counts equal the tab's (S267). A second Fix all replaces it. A row's Add to chat on a fresh chat makes a one-group chip.
  - **E. Dark frame.** Set the frame to dark (3c's colour scheme). Check again: `--color-primary` `#f5f5f5` is compared with `colors.dark.primary` when the `DESIGN.md` has one, and with `colors.primary` otherwise. Seed both variants in two sub-cases.
  - **F. Show.** Show on the 13px row fits the frame and highlights `.odd`. The saved canvas's revision didn't change.
  - **G. Stale.** Start a check, switch page before it finishes: no results and no announcement on either page. `design_drift_checked` isn't logged (with `AIDEN_ANALYTICS_DEBUG=1`, the debug log has no such line), then a full check logs exactly one.
  - **H. Aiden.** A fake-model scenario calls `design_inspect` on `/tokens` with selector `.odd`. Its result lists `offScale` with `spacing.md`.
  - **I. Flag off.** No menu items, no tab, no token names, and `design_inspect` isn't offered.
  - **J. Accessibility.** `auditAccessibility(page, …)` passes on the Consistency tab and on the inspector showing an off-scale label.
- [ ] **Step 2: Run** in the Space: `npm run test:e2e:space -- tests/e2e/design-live-consistency.spec.ts`. Then run, as guards: `design-live-inspect.spec.ts`, 4b's feedback spec, 4c's board-tools spec, `design-canvas.spec.ts` (flag off and with `AIDEN_E2E_DESIGN_LIVE_ALL=1`) and `accessibility.spec.ts` (unchanged).
- [ ] **Step 3: Screenshots** in light and dark:
  - the inspector with token names and one off-scale label;
  - the Consistency tab with a drift and off-scale groups;
  - the two chips above the composer.

  Before and after images go in the PR body.
- [ ] **Step 4: Run** `npm run test:ci-policy`. Commit `test(design): tokens, drift and consistency E2E (5a)`.

### Task 13: The CLI and native-clients guard

- [ ] Run `npm run cli:build` and `cd packages/cli && npm test`. Expected: PASS.
- [ ] Check that no Remote, native or CLI contract changed: `git diff origin/t3/design-mode-v2-p4c -- main/services/aiden-remote* main/services/visible-chat-projection.ts packages/cli/src ios android protocol` is empty, and `rg -n -i "attached-design|design_inspect|design_system" ios android packages/cli/src` finds nothing new. Record this in As built.

### Task 14: Docs, memory and spec amendments

**Files:**
- Modify: `docs/design-mode.md`. Add a `#tokens-and-drift` section under Live apps, after 4c's `#board-tools`. It covers:
  - where tokens come from, per class;
  - Tailwind v4's `--spacing`;
  - token names and Off scale in Inspect;
  - code drift and how variables are matched;
  - Check consistency, the tab, Show, Update code and Update DESIGN.md, and Fix all;
  - the caps (12 frames, visible elements only, 1 500 elements);
  - `design_inspect`'s token fields.
- Modify: `docs/analytics.md` (Task 9's row, if not already in).
- Modify: `PRODUCT.md`'s live-frames sentence and the README feature line, if they list Phase 4's or Phase 5's tools.
- Modify: `docs/plans/README.md` (5a built, with the PR link once opened).
- Modify: the spec:
  - the status line;
  - §6.6.2 (S215–S226);
  - §6.4.1's token-names bullet (S214, S221);
  - §6.5's `design_inspect` (S230);
  - §6.10 (S227);
  - §8's Phase 5 row split into 5a, 5b and 5c (S213);
  - append S213–S234 as Phase 5a amendments, with S235–S252 as the 5b and 5c outline.
- Modify: `.memory/design-mode.md`. Add a "v2 Phase 5a" section: where the token, drift and consistency code lives; the bridge commands; the E2E gotchas.
- Modify: this plan's As built.

- [ ] Search for stale claims: `rg -n "token name|drift|Consistency|Off scale|ΔE|Phase 5|No UI reads it yet" docs README.md PRODUCT.md renderer/lib/ipc.ts`. Fix every one 5a makes stale.
- [ ] Commit `docs(design): tokens, drift and consistency (5a)`.

## 5b outline: the Styles frame (S235–S243)

Planned in full before 5b's build, against 5a's code. These are proposed.

- **S235 — The `styles` frame kind.**
  - `{kind: "styles", appRoot}` in `schema.ts`, version 3, with no migration. Its default box is 960 × 720, and it can be resized. It isn't a live frame (no iframe) and doesn't count toward S70's live-frame cap.
  - It's placed by Add ▸ Styles frame (the toolbar's Add menu, for any known app), by `canvas_place_frame {kind: "styles", appRoot}` (flag on), and after a draft (S241).
  - At most one per app root per page: placing another focuses the existing one.
  - `canvas_read` lists it with `appRoot` and the DESIGN.md's `status` and counts. It carries no token values: Aiden reads those with `design_system read`.
- **S236 — What it shows.** *Amends §6.6.3.*
  - **Colours:** swatches with the token name and hex, with groups named `light` and `dark` side by side.
  - **Typography:** levels set in their own family, size, weight and line height. Aiden never fetches a web font: a family missing on this machine falls back, and its row says "Not installed here" (`document.fonts.check`).
  - **Rounded and spacing:** each shown as a box at its value.
  - **Component tokens:** a property list per component, with swatches for colours, from the worker's new `components` list (S266).
  - **Prose:** the Overview and Do's and Don'ts (S237).
  - **Lint findings,** exactly as the linter reported them, under soft severity fills.
  - **No motion group.** 0.4.0 has none (S38). A `motion` key shows only as the linter's own `unknown-key` finding. Motion previews wait for a pinned version that parses motion. So does any claim the frame would make about section checks 0.4.0 doesn't run.
- **S237 — Prose in main.** The reader keeps the Overview and Do's and Don'ts section bodies, taken from the same pinned read by heading (`canonicalSection` aliases). Each is at most 4 KiB, single-spaced, as plain text and `-` list items. The renderer draws them as text nodes only: no links followed, no images, no HTML and no markdown renderer. `designCanvas:designSystem` adds `prose` (S228's widening).
- **S238 — The watcher (S35).**
  - `DesignMdWatcher` in main watches the located file's folder and, while the file is missing, the folders on its lookup path, from the app root up to the workspace root, at most 8. Each watch is a non-recursive `fs.watch(…, {persistent: false})`, filtered by name, debounced 150 ms.
  - It runs only while a Styles frame of that app root is mounted in a shown canvas. The renderer registers its list through `designCanvas:stylesWatch (chatId, appRoots)`, like `designCanvas:watch`, and clears it on unmount, on hide, when design mode is confirmed off and when the flag reads off.
  - Each folder is `realpath`ed and must lie inside the workspace's real path, with every segment `lstat`ed as a non-link (S143's walk). A link refuses that folder.
  - It broadcasts `designCanvas:designSystemChanged {workspaceId, appRoot}` with no content. The frame then reads through the existing IPC, whose read is already pinned.
  - `.aiden/canvas.json` is watched too, so a changed `apps[].designMd` is seen.
- **S239 — Without a DESIGN.md.**
  - The frame shows the app's CSS-variable snapshot from 5a's `tokens-read`, taken from any live frame of that app root on the canvas, as swatches and lengths with "From the running app's CSS variables". With none live, it says "Start the app to see its CSS variables."
  - **Draft DESIGN.md** adds a `draft` chip (a new chip kind in the union) asking Aiden to draft and lint one for that app root. That chip counts as the person's yes to S40's offer, so Aiden doesn't ask again, and S40's log records it.
- **S240 — The bridge's collection as a second draft source (S37).**
  - The renderer reports the latest `tokens-read` per app root to main through `designCanvas:appTokens (chatId, {appRoot, frameId, vars, rootFontSize})`. Main parses it again with 5a's rules.
  - Main keeps it in memory per workspace and app root, drops it at the run's end (4b's run edges, S181) and on `forgetWorkspace`, and never writes it to disk.
  - `design_system draft` merges it with the style-file scan:
    - colours and fonts from both, with live values winning on the same name;
    - `rounded` and `spacing` from the classified variables (S218), which `DesignTokenSnapshot` already has room for.

    The snapshot is reduced to the scanner's strict shapes before `draftDesignMd` sees it.
- **S241 — A Styles frame after a draft (S37).** At the turn's normal end, under S43's condition (the drafted file exists where it didn't), main places one Styles frame for that app root on the turn's resolved page (S84's order), unless that page has one. At most one per turn. It counts as Aiden's placement.
- **S242 — Swatch and level chips.** Clicking or pressing Enter on a swatch, a type level, a radius or a spacing box adds a `token` chip ("Change colors.primary") with `{appRoot, token, value, designMdPath}`. The ticket is taken at the gesture (S168). Each item is a button with a full name, and the frame is navigable with Tab and the arrow keys.
- **S243 — No new analytics in 5b.** `design_md_drafted` already counts drafts. Placing and the chips send nothing.

## 5c outline: directions and Adopt (S244–S252)

Planned in full before 5c's build, against 3c's page-file code and 4b's chip union. These are proposed.

- **S244 — Explore directions.** *Amends §6.6.1's `/pricing-v1`.*
  - **Explore 3 directions…** in an app frame's More menu opens a small popover with an optional brief ("What should differ?") and a count (2 or 3, default 3).
  - **Explore** adds a `directions` chip (`{frameId, appRoot, route, count, brief}`), puts focus in the composer and doesn't send. The person sends it.
  - Aiden makes the copies with its ordinary file tools. Each is named `<route>-v2`…`-v4`, matching 3c's S95 rule, where the original is v1. Aiden places each with `canvas_place_frame` and `variantOf`. 3b's written-route placement also places them.
  - The skill says so (S251). The chip's route and title come from the document (S149).
- **S245 — What a direction is.** A direction is a member of the original's variant set (`variantRootOf`) whose page path is `variantBase(original)-v<n>`. Same-route frames at other widths (Add view at width, S93) are views, not directions. They stay, and Adopt keeps them.
- **S246 — Adopt.**
  - **Adopt v<n>** sits in a direction's More menu and on its header label (a button).
  - It is deterministic only when 3c's owner walk finds exactly one owner file for both the original's and the direction's page, under one file-router convention, with none of S95's refusals, both TanStack literals rewritable, and relative imports valid from the original's folder. Otherwise it is **Ask Aiden to adopt** (S250).
  - An `alertdialog` first lists the file whose contents will be replaced, the files going to the Trash and the frames to be removed.
  - The confirm takes the action's ticket at the click, before any await.
- **S247 — Adopt's writes** (revised by S268), in one main invoke `designCanvas:appAdopt (chatId, {frameId})`, inside one `store.update` and every file's lock, after `stillFraming` and a writable workspace:
  - **The original's file** gets the direction's bytes, with a TanStack route literal rewritten from the direction's id to the original's (S101). The write goes to a temporary sibling, created with `wx` through `O_NOFOLLOW_ANY` on macOS or a held-folder handle check elsewhere (`createPageFile`'s pattern), then renamed over the original in the same confined folder. The folder's handle is re-checked after the rename.
  - **Every direction's file** goes to the Trash, each re-read under its lock with its digest checked first.
  - **The canvas.** Every frame of every direction route of that app root is removed, workspace-wide (S96's rule). A group left holding only the original and its views is kept and refitted; one left with a single member is ungrouped.
  - **One step.** It's one canvas step, recorded by the person.
  - **Failures.** If the canvas write fails after the files changed, the original's bytes are written back the same way, and the reply names any file it couldn't restore. Aiden removes nothing it can't prove is its own (Pullfrog r4724929189).
- **S248 — Undo and redo** (revised by S268).
  - A new page-file ledger record, `adopt`, holds `{original: {file, before, after digests and bytes}, trashed: [{file, bytes, mode, digest, frameIds}]}`.
  - **Undo:** the direction frames come back in a committed save newer than the record. Then, under each lock, the original is written back, only if its digest still equals `after`, and each trashed file is restored with `wx`.
  - **Redo:** the frames are gone again. The original gets `after` again, only if its digest equals `before`, and the direction files are trashed again, only if their digests match.
  - Any mismatch fails that part, drops the record and broadcasts 3c's `designCanvas:pageFile` failure, which the canvas shows as a toast. The canvas keeps the undo it made.
  - *This differs from S96, where a redo of Trash never trashes again.* Adopt is one change of the app's code, and a redo that left the old page in place would show a canvas that lies about the files.
- **S249 — Refusals.** The dialog names S95's refusal in words ("This page is served by a config file…"). **Ask Aiden to adopt** is offered instead.
- **S250 — Config routers and Aiden.** **Ask Aiden to adopt** adds an `adopt` chip (`{original: {frameId, route}, direction: {frameId, route, label}}`). Aiden adopts with its ordinary file tools, under the workspace's normal approvals, then removes the direction frames with `canvas_remove`. Aiden gets no Adopt tool: a cardless tool that overwrites and trashes files would sidestep those approvals.
- **S251 — The skill.** *Replaces S86's "ask which to keep".* The live skill's directions lines become: "Make at most three directions that differ in a way that matters, named `<route>-v2`…`-v4`, each a copy of the route file placed with `variantOf`. Then tell the person to press Adopt on the one they choose; for a config router, or when they ask you to, adopt it yourself (copy its code into the original route, delete the copies, remove their frames)."
- **S252 — `design_direction_adopted {}`.** It fires once per committed Adopt by the person, from main after the canvas write and every file change succeeded. It doesn't fire for an undo, a redo, an `adopt` chip, Aiden's own adoption, or a failed or refused Adopt. Its registry entry has no properties, plus a docs row and a test.

## Spec amendments S213–S268 (Task 14 writes these)

| # | Amendment | Section |
|---|---|---|
| S213 | Phase 5 is 5a (tokens and drift), 5b (Styles frame) and 5c (directions and Adopt); 5b after 5a; 5c beside them | §8 |
| S214 | Behind the flag; token names on app frames only; desktop only | §6.4.1, §6.6 |
| S215 | Token classes; the source order applies per class | §6.6.2 |
| S216 | DESIGN.md tokens by path into classes; rem and em by the root font size | §6.6.2, §6.9 |
| S217 | `tokens-read`: root-rule and computed custom properties, request-only, capped | §6.6.2, S37, S11 |
| S218 | CSS variables classed by value, then by name words; Tailwind v4's `--spacing` base | §6.6.2 |
| S219 | The frequency scale: 80 % cover, per-class caps, no single uses | §6.6.2 |
| S220 | Which values are judged; 0.5 px; CIEDE2000 > 2; always-on values; exact drift | §6.6.2 |
| S221 | Token names and Off scale in the inspector | §6.4.1, S119 |
| S222 | Code drift by 0.4.0's export names, scheme groups, exact compare | §6.6.2 |
| S223 | `scan`: visible elements, 1 500 and 80 ms, 300 groups, 3 examples; scope from the document | §6.6.2, S11 |
| S224 | The check: entry points, ticket at the gesture, 12 live frames, merge, results in memory | §6.6.2 |
| S225 | The Consistency tab | §6.6.2 |
| S226 | `drift` and `consistency` chips and their block entries | §6.6.2, S161 |
| S227 | `design_drift_checked {count_bucket}` for completed person checks | §6.10 |
| S228 | `designCanvas:designSystem` adds `hash` and `tokens` | S41 |
| S229 | Typography parts from the worker | §6.9 |
| S230 | `design_inspect` reports token names and off-scale values | §6.5, S126 |
| S231 | Three live-skill lines | §6.5 |
| S232 | No drift tool for Aiden | §6.5 |
| S233 | No watcher in 5a | S35 |
| S234 | No network, background work, Remote, native or CLI change; one invoke | S5, §6.10 |
| S253–S268 | Revision 2: reply forwarding and the probe's command type; typography drift names and compare; `design_system read` unchanged; `ownText`; one token colour parser; always-on values never counted; property-family groups; variable name precedence and the base unit; CIEDE2000 in Lab; status tokens, the Checks option and stored tabs; a row's Add to chat; scheme re-reads; `design_inspect`'s budget and wiring; no 5a component tokens; a clean fixture; 5c's in-place write, rollback and explicit redo | §6.6.2, §6.4.1, §6.5, S119, S126, S222–S230, S236, S247, S248 |
| S235–S243 | 5b: the `styles` kind, what it shows (no motion), prose, the watcher, the no-file state, the second draft source, placing after a draft, token chips, no analytics | §6.6.3, §6.9, S35, S37, S38 |
| S244–S252 | 5c: Explore directions (`-v2`…`-v4`), what a direction is, Adopt and its writes, undo and redo, refusals, Ask Aiden to adopt, the skill, `design_direction_adopted` | §6.6.1, §6.10, S86, S95–S97 |

## Verification

Run, in order, each expected to pass:
1. `npx tsx --test renderer/shared/design-canvas/design-tokens.test.ts renderer/shared/design-canvas/code-drift.test.ts renderer/shared/design-canvas/consistency.test.ts renderer/shared/design-canvas/app-bridge-messages.test.ts renderer/shared/design-canvas/element-chips.test.ts renderer/shared/design-canvas/inspect-values.test.ts`
2. `npx tsx --test main/services/design-canvas/design-md/lint-client.test.ts main/services/design-canvas/design-md/reader.test.ts main/services/design-canvas/design-md/tool.test.ts main/services/design-canvas/design-md/drift-names.test.ts main/services/analytics/analytics-core.test.ts main/services/analytics/analytics-feature-reports.test.ts`
3. `npx tsx --test main/services/design-canvas/app-frames/app-bridge-source.test.ts main/services/design-canvas/app-frames/app-inspect-core.test.ts main/services/design-canvas/app-frames/app-inspect.test.ts main/services/design-canvas/canvas-tools.test.ts main/services/design-canvas/skill.test.ts main/handlers/design-canvas.test.ts main/handlers/ipc-contract.test.ts main/services/on-demand-tools.test.ts main/services/prompt-prefix-stability.test.ts`
4. `npx tsx --test renderer/design/nodes/app-node.test.tsx renderer/design/app-tokens.test.ts renderer/design/consistency-check.test.ts renderer/design/design-consistency-panel.test.tsx renderer/design/design-inspect.test.tsx renderer/design/app-frame-menus.test.tsx renderer/design/design-canvas.test.tsx renderer/design/element-chip-store.test.ts renderer/design/design-element-chips.test.tsx`
5. `node --check scripts/design-md-packaged-acceptance.mjs`
6. `npm run test:design-mode`
7. `npx tsc --noEmit -p .` and `npx tsc --noEmit -p main/tsconfig.json`
8. `npm run lint` and `npm run check:aiden-rules`
9. `npm run test:ci-policy`
10. `npm run build` and `npm run cli:build`
11. In the Cua Space: Task 12's spec and the guards it lists.

Then run `npm run test` once before the PR. CI must be green on the exact head. The PR body carries Task 12's screenshots in light and dark.

## Risks and edge cases

| # | Risk | Mitigation |
|---|---|---|
| 1 | **False off-scale flags** where a value comes from a scale the app uses but doesn't name (a component library's own spacing). | Per-class sources (S215), the Tailwind base unit (S218), and the 0.5 px tolerance. The label says which source it judged against, so a person can see why. Off scale is a soft warning, never an error. |
| 2 | **A page that defines thousands of variables** (a full design-token export). | 400 names and 200-character values (S217), with `truncated` shown as "Some CSS variables weren't read". |
| 3 | **A slow page during a scan.** | 1 500 elements and 80 ms, checked every 50 (S223); at most 4 frames at once; a 3 s timeout lists the frame as no reply. Probe 2 measures it. |
| 4 | **0.4.0's export names change** with a later pin. | `drift-names.test.ts` runs the real exports, so an upgrade fails it (S222). The pin is upgraded only deliberately (§6.9). |
| 5 | **Dark-mode drift is ambiguous** when the DESIGN.md has no dark group. | The light rule is used, and only exported names and bare names are matched (S222). E2E case E covers both variants. |
| 6 | **The Consistency tab grows past use** on a big page. | 80 groups and 40 drifts, sorted by count; the chip keeps 40 and 40. |
| 7 | **4b or 4c land with different names** than their plans. | [Dependencies on 4b and 4c](#dependencies-on-4b-and-4c) lists every meeting point; Task 0 rechecks them after the merge. |
| 8 | **Colour spaces the parser doesn't convert** (lab, display-p3). | They're shown as "Other colour space" (4a) and never judged or drifted. |
| 9 | **A forged reply from a page** claiming another frame's examples. | The canvas assigns the frame id; the parser has no such field (S223). |

## Open questions

Each has the answer this plan uses. The owner may override.
1. **Should token names show on v1 `file` frames?** *No* (S214). They're retired in Phase 7.
2. **Should a DESIGN.md with only colours make every spacing value off scale?** *No*, each class falls back to the next source (S215).
3. **ΔE76 or CIEDE2000?** *CIEDE2000* (S220).
4. **Should drift use the ΔE tolerance?** *No*, it's exact (S220), as the spec's example needs.
5. **Should Aiden get a drift or check tool?** *No* (S232). `design_inspect` names tokens instead.
6. **Should the check be saved on the canvas?** *No*. Results stay in memory per chat and page (S224).
7. **Should Fix all send at once?** *No*, it adds a chip. The person sends it, as with every chip.
8. **Should the Styles frame show motion?** *No*, not while the pin has no motion group (S236).
9. **Should Explore make the copies itself?** *No*. Aiden writes them, because identical copies aren't directions (S244).
10. **Should Adopt's redo re-apply the files?** *Yes*, with digest guards (S248).
11. **Should Aiden get an Adopt tool?** *No* (S250).

## As built

In review as [PR #1018](https://github.com/sambitcreate/aiden-agent/pull/1018). 5a was built on `t3/design-mode-v2-p5` in two phases, because 4b's and 4c's code wasn't on `origin/t3/design-mode-v2-p4c` when it started (that branch was still at the plan commit `a3a4feeab`). Phase 2 merged `origin/t3/design-mode-v2-p4c` (4b and 4c built, then 4c's PR-review fixes) and built the rest. All of Tasks 0–14 are done.

### Phase 1 (no 4b or 4c code)

**Task 0.** `origin/t3/design-mode-v2-p4` (4a's latest head) was merged; 4b and 4c weren't, since neither had code on origin. `npm ci` (root and `packages/cli`), `build:native:c` and `build:vcc` ran clean.
- **Probe 1** (computed custom properties): happy-dom lists them through `getComputedStyle(document.documentElement)`, so the tokens core takes both sources as a union. The Electron 43.8.4 check in the Space waits for Task 12's `/tokens` route; if Chromium lists none, the rule walk alone still collects every root-rule name.
- **Probe 2** (scan cost) waits for the Space run too.
- **Probe 3** (0.4.0's names). `css-vars` on `fixtures/valid.md` declares `--color-{primary,secondary,surface,on-surface}`, `--spacing-{sm,md}` and `--rounded-{sm,md}`. `css-tailwind` adds `--font-body`, `--font-headline`, `--text-body`, `--text-headline`, `--font-weight-body`, `--font-weight-headline` and `--radius-{sm,md}`; valid.md's unquoted `lineHeight` gives no `--leading-*` (N1). A `colors.dark.primary` fixture gives `--color-dark-primary` in `css-vars`, and `css-tailwind` refuses it (`INVALID_TOKEN_NAME`). These seed `drift-names.test.ts`.

**Built:** Task 1 (token core), Task 2 (code drift and `drift-names.test.ts` on the real worker), Task 3 (typography parts, tokens on `designCanvas:designSystem`), Task 9 (`design_drift_checked` and `designCanvas:driftChecked`), Task 11 (the live skill), Task 4's two page cores and their parsers, and Task 7's pure `consistency.ts`.

**Left for phase 2**, because each needs 4b's or 4c's code (D1–D12):
- **Task 4's wiring:** embedding both cores in the app bridge and answering `tokens-read`/`scan` (D2), joining the parsers into `AppBridgeMessage` and the command union, `app-node.tsx`'s forwarding and `frame-probe.ts`'s command type (D11, S253), and `ownText` in the inspect core (D8, S256).
- **Task 5** (token store; needs Task 4's wiring and D3/D12's `FrameEvent`).
- **Task 6** (Inspect labels; D8).
- **Task 7's rest:** the runner, the tab, the menu items and the canvas wiring (D4–D7).
- **Task 8** (chips; D1).
- **Task 10** (`design_inspect`; D2, since 4b changes the inspect core's call shape).
- **Tasks 12–14:** E2E, the fixture (D10), screenshots, the CLI guard, docs, memory and spec.

**Deviations so far** (product calls and review notes):
1. **`designCanvas:driftChecked`'s dependency** is `appFrames.onDriftChecked(bucket)`, beside 4a's `onPointUsed`, not a top-level `reportDriftChecked(count)`. The handler buckets the count, so only the bucket ever leaves the handler. `liveChat` gives the flag, attended and design-mode checks, and `workspaceRoot` is checked after it (N4).
2. **The reply parsers** live in a new `renderer/shared/design-canvas/app-scan-messages.ts` (with `app-scan-messages.test.ts`), not in `app-bridge-messages.ts`, so 4b's edits to that file don't conflict. Phase 2 joins them into `AppBridgeMessage`'s union and `parseAppBridgeMessage`.
3. **The sheet walk** is `APP_SHEET_WALK_SOURCE` in a new `app-frames/sheet-walk-source.ts`. The breakpoint walker keeps its own copy for now, because 4b edits `app-bridge-source.ts`. Both walks have the same caps and reach.
4. **Review round 2, minor 1:** `letter-spacing` and `tracking` are matched first and left unclassified. A base-unit value is on scale when it's within 0.5 px of `n × base` for some whole `n` from 1 to 96. The nearest is `n = clamp(ceil(px / base − 0.5), 1, 96)`, so a tie goes to the smaller multiple.
5. **Minor 2:** alpha-0 colours never join a scale, from DESIGN.md or from CSS variables. `tokenColorToHex` lowercases, expands short hex, and drops an `ff` alpha. `tokenColorToHex("transparent")` stays `#00000000` for drift.
6. **Inspect labels:** `classifyCssVars` also names font families and weights from `--font-*` and `--font-weight-*` variables, for the inspector's family and weight rows. `InspectRowJudgement.offScale` carries the `scale` class and `transparent`, and `offScaleDescription` builds S221's sentence from them.
7. **Theme selectors on their own** are only `.dark`, `.light`, `[data-theme…]`, `[data-mode…]` and `[data-color-scheme…]`. A lone `.card` rule isn't collected. A name with no computed value on the root (for example a `:root.dark` variable while the frame is light) is left out of `tokens`.
8. **The scan's colours.** A real bug was found under TDD: an alpha check on the trailing `, 0)` took `rgb(255, 0, 0)` for transparent. Only a fourth component, or a `/ 0` alpha, counts now.
9. **The scan parser** normalizes each value to `<n>px` or hex and merges values that are equal after parsing. A count below 1 drops its group, and a count above 1 500 is clamped.
10. **Wording.** An empty check says "Consistency: No problems found on 2 frames." A check with no checked frame says "Consistency: No frames could be checked." The sources line with no tokens reads "Tokens: none found". When font size and line height come from different sources, the line names them apart ("font sizes", "line heights").
11. **Units.** A typography `lineHeight` or `letterSpacing` in `em` is taken against that level's own font size, and `rem` against the root.
12. **The skill's third line** opens "When design_inspect is among your tools," like 4a's line, so `skill.test.ts`'s tool rule holds.
13. **Analytics docs.** No registry-to-docs test exists (`rg -n "analytics.md" main/services/analytics/*.test.ts` finds none), so the `docs/analytics.md` row was added by hand. The registry case is in `analytics-feature-reports.test.ts`.
14. **Long parts.** The reader's existing `cut` ends a cut part with `…` inside its 200 characters.

### Phase 2 (after 4b's and 4c's code merged in)

**Built:** Task 4's wiring (both cores in the bridge, `tokens-read` and `scan` answered, the parsers joined into the bridge union, `app-node.tsx` forwarding through `deliverFrameReply`, the probe's command type, `ownText`), Task 5 (`useFrameTokenSet`), Task 6 (token names and Off scale in Inspect), Task 7's runner, Checks tab and menu items, Task 8 (drift and consistency chips), Task 10 (`design_inspect`'s token fields), Task 12 (the `/tokens` fixture, `design-live-consistency.spec.ts`, the spec map, screenshots), Task 13 and Task 14. The final plan review's six minor notes are in: minors 1 and 2 are deviations 4 and 5 above; minor 3's `{report: false, signal}` read goes through `readCanvasConfig` and `locateDesignMd`; minor 4 holds (tsc is clean with the widened probe); minor 5's revision-1 leftovers were built to S253–S268; minor 6's `/tokens` route is lazy inside `<Suspense fallback={null}>`. Its 5c fd note is for 5c.

**Task 13 (CLI and native guard).** `git diff origin/t3/design-mode-v2-p4c -- packages/cli/src ios android` and the Remote protocol and visible-chat-projection paths is empty, and `rg` for `attached-design`, `design_inspect` and `design_system` in `ios`, `android` and `packages/cli/src` finds nothing. `npm run cli:build` passes, and `packages/cli`'s tests pass (376 of 379, 3 skipped).

**Deviations in phase 2:**
15. **`app-tokens`** is covered through `renderHook` on the real hook rather than a separate store module, and `useFrameTokenSet` takes an extra `enabled` input so a flag-off canvas reads nothing.
16. **The frame's scheme** is followed through the bridge's scheme event (S264), and the ready state carries `frameId`, so a reply for another frame is dropped. With no `colorScheme` set, drift uses the light group.
17. **An HMR update** clears the frame's scan cache as well as its tokens.
18. **The inspector's TokenNote** shows one label per row (a token name or Off scale), and the DESIGN.md note's wording is "This app has no DESIGN.md." with the sources line under it.
19. **Labelled regions.** Only the Checks panel is a labelled section (`Consistency checks`); the other side-panel tabs aren't, so S262's "like the other four" doesn't hold and wasn't added.
20. **`ConsistencyResults` gains `sources`,** the sources line for the frames checked, so the tab and the chip show where tokens came from.
21. **The panel opens at check start,** on the Checks tab, rather than when results land, so the person sees Checking….
22. **"Stopped"** is inferred from a live frame with no probe, which also covers a frame that's still starting or waiting for consent. The order is error, zoomed out, not live, stopped.
23. **The tab label is "Checks"** (S262's option name), and a stored `consistency` tab opens Properties when the flag is off.
24. **The chip adds** live in a new `renderer/design/consistency-chips.ts` (`addDriftChip`, `addFixAllChip`, `addConsistencyRow`), each synchronous with the ticket taken at the click. Announcements read "Added … to your message"; Add to chat past 40 groups toasts "Your message already has 40 values from this check. Send it, or use Fix all with Aiden."
25. **Drift entries carry `direction`** (`code` or `design-md`), so Aiden knows which side to change; the other direction for the same token replaces the chip.
26. **"Change only these elements"** shows for element and text-edit chips only, since drift and consistency chips name tokens and values, not elements.
27. **`formatDesignInspectAnswer`** reads `result.tokenSet` rather than taking a separate input, so `canvas-tools` needs no extra wiring. It also adds `tokenScales` (class → source), so "no scale for this class" is explicit; a class with no scale is never judged off scale.
28. **The `designMdTokens` dependency** of `runDesignInspect` is a function `(root, appRoot, signal)`, called only when the page sent tokens; tokens are used only when the read's status is ok.
29. **Row names** in `design_inspect` are `padding.0`-style, not `padding[0]`.
30. **E2E case G** (a stale check sends no event, and the analytics debug log) isn't in the E2E; `consistency-check.test.ts` covers both. Case D's "Add to chat on a fresh chat" is done after the send, on the now-empty message. The canvas's "design mode off clears results" test lives in `design-mode.test.tsx`, where `designModeSettled` is.
31. **Leaving Inspect in the E2E** uses the Inspect button after Esc closes the popover, because the screenshots' theme switch moves focus off the canvas.
32. **A row's Add to chat** is named "Add to chat: 17px font size", not "Add 17px font size to chat": axe's `label-content-name-mismatch` (WCAG 2.5.3) in the E2E found the visible label wasn't part of the name. The panel test now checks every button's name starts with its visible text.
33. **Resolved in the code review (S277):** with the Checks tab the side panel has five tabs, and at 1440 wide with the chat open their labels truncated ("Che…"). The panel's own close button is gone (the canvas's Hide side panel button and `I` remain; round 2 made `I` work from inside the panel too, S279), so the header row is the switcher's; `Segmented` gained a `whole` mode with 6 px segment padding, and the switcher scrolls under edge fades as a fallback. The E2E checks all five tabs sit whole inside the strip at 1440. Two attempts came first: scrolling alone (its shot showed a GTK bar, because the global unlayered `* { scrollbar-width: thin }` beats a Tailwind utility, hence `.scrollbar-hidden` in `styles.css`, and Properties scrolled out of view), then a 384 px panel, which at 1440 with the chat open folded the canvas's tool rail to one column, ran the Page and app pills together and pushed the Tokens frame off screen, so a page check skipped it.
34. **4a's inspect E2E** expected `Line height` and `Radius` to read exactly `40px` and `12px`. With 5a, a class with under 5 uses takes single-use values onto its frequency scale (S219), so the row reads `40px · used 1×` (with the space S278's wrapping row puts before the note). The spec now allows the token note after the value.

**E2E (Cua Space `aiden-p5a-1`, Linux):**
- `design-live-consistency.spec.ts`: 2 of 2 pass. The first two runs found the two Inspect exits (deviation 31) and the Add to chat name (deviation 32).
- Guards: `design-live-board-tools`, `design-live-feedback` and `design-canvas.spec` (flag off) pass, 19 passed in all. `design-canvas.spec` with `AIDEN_E2E_DESIGN_LIVE_ALL=1`: 10 passed, 1 skipped (S114's flag-off-only case). `design-live-inspect`: 4 of 4 pass after deviation 34.
- **Flakes, passed on retry:** `design-canvas.spec.ts:648` (drawing tools: `electronApplication.firstWindow` timed out after a relaunch), `design-live-feedback.spec.ts:295` (hostile flood: Fit to screen click timed out, with Electron PID 4723's teardown timing out at 35 s) and `:328` (500 route: the onboarding name field timed out at launch). All three are launch or teardown timeouts in a loaded Space, outside 5a's code. One `design-live-inspect` run timed out at 90 s with its time in ordinary UI steps (7.6 s to open the workspace picker); the rerun passed.

**Code review round 1 (S269–S278), E2E (Cua Spaces `aiden-p5a-2` to `-4`, Linux, `AIDEN_E2E_DESIGN_LIVE_ALL=1`):**
- Final run (`aiden-p5a-4`, on 00971067f): `design-live-consistency`, `design-live-inspect`, `design-canvas.spec` and `design-live-board-tools`: 19 passed, 1 flaky. The flaky one is `design-canvas.spec.ts:242`, the run's first test in a fresh Space, which hit the 90 s test timeout on a page-picker click and passed on retry (it passed first time in the two runs before).
- Earlier runs found two of our own faults, both fixed: 4a's inspect regexes expected `40px·`, but the wrapping note row now puts a space first; and a 384 px panel pushed the Tokens frame off screen, so the check skipped it (see deviation 33).
- `design-live-board-tools.spec.ts:235` timed out at 90 s on both attempts in `aiden-p5a-3`: the first passed every assertion and then ran out of time in its closing screenshots, and the retry stalled waiting 30 s for the first model turn. Another agent's Space was running at the same time. It passed in `aiden-p5a-2` and `aiden-p5a-4`.
- The round-1 flakes (`design-canvas.spec.ts:648`, `design-live-feedback.spec.ts:295` and `:328`) were checked: all three followed one Electron (PID 4723) whose teardown timed out at 35 s, and they failed at launch or the first click (`firstWindow`, the Fit to screen click and the onboarding name field). No spec is missing a wait.

**Code review round 2 (S279), E2E (Cua Spaces `aiden-p5a-5` and `-6`, Linux, live flag on):** `design-live-consistency` and `design-canvas.spec`. In `aiden-p5a-6`, on 2d3e7ab8b, 13 passed with no retries; the two consistency tests took 34 s and 25 s, and the new focus-ring and live font-size checks passed. `aiden-p5a-5` ran while the Mac's load average was 56, with three other agents' Spaces up. Untouched tests slowed several-fold (`design-canvas.spec.ts:1527` went from 14–19 s to a 95 s timeout, then 68 s on retry), and the long consistency test timed out at 90 s twice, the first time after its new checks had passed. With the load gone, every test passed first time in `-6`. No timeout was raised.

**Code review round 3 (CLEAN, one minor):** a closed Select's typeahead (p then i for Pink) closed the panel on `I`. `I` now leaves any combobox, list, menu or popup trigger alone, and the S279 test covers a Select trigger. Then `origin/t3/design-mode-v2-p4c` at `a5b4f451a` (4b's S326–S328) was merged. Results: tsc, lint and `check:aiden-rules` clean; `test:design-mode` 2,803/2,803; `design-live-consistency` in `aiden-p5a-7` 2/2 with no retries.

**PR review (Pullfrog on #1018, S280–S282):** three merges kept only the first of differing findings. `mergeDrifts` joined drifts by token and variable, so two pages whose variable held different values showed one row with the first value and every frame; it now keys on both values too (`driftKey`), and the drift chip's slot follows. `consistencyResults` joined off-scale groups by value, keeping the first frame's source and nearest token; it now keys on the judgement too (`offScaleKey`), and `withConsistencyGroup`'s "already" follows. `notAsVariables` was the smallest per-page count, which undercounts when pages use different tokens; `codeDrifts` now returns the unused token paths and the check intersects them. The panel names split rows by variable and live value, or by nearest token, so their buttons stay distinct; single rows keep their old names. Then (S283) two drift chips of one token had the same label and Remove name; `designChipLabels` works the labels out across the row and adds the live value to shared ones. A further Pullfrog finding (S284) showed a fixed suffix could still collide (drifts differing only in DESIGN.md value or app root, groups differing only in the nearest token's value), so `split-names.ts` builds each suffix from exactly the key fields that differ among the rows or chips sharing a name, for both the panel and the chips. The next finding (S285) was that chips compared values after their 64-character display cut; fields are now compared in full, shown around the first difference (`excerpt`), and names that still match are numbered "n of m". Then (S286) a suffix could render like another's, since values can hold ", " or " · ", so the guarantee moved to the rendered strings: `uniqueNames` numbers any identical Checks action names and chip labels (all chip kinds) in list order. A seeded property test of adversarial values covers both.

**CI on #1018, flaky tests:**
- `app-routes-core.test.ts`, "scanTsTokens and the readers stay linear on hostile text", had a 100 ms wall-clock bound on a 256 KiB input. 5b's builder saw it take 191 ms at a load average of 777, and 566 ms and 240 ms alone under load; it passed once the load dropped. The test claims linear time, so it now checks growth, as 5b's prose test does (`811e01ad0`): a 64× longer input (700 against 44 800 characters, under the 50 000-token cap) must take under 1 000× as long, with the small side timed as 64 runs so it's above the timer's resolution. Linear measured 64–136×; with `scanTsTokens`' push made quadratic on purpose, the test failed at 3 772×. It passed 3 of 3 alone at a load average of 13. The bound wasn't raised; the 256 KiB null results are still asserted.
- [Run 46324250906](https://github.com/sambitcreate/aiden-agent/actions/runs/46324250906), on `647d22ef5`. Attempt 2, the rerun, passed Linux E2E. The required [iOS build and simulator tests](https://github.com/sambitcreate/aiden-agent/actions/runs/46324250906/job/141552181493) job hung in `xcodebuild test-without-building`, with no output for about 40 minutes, and was cancelled at its 50-minute limit, so CI required failed. That job had passed on attempt 1, and the 4c/5a stack changes no iOS code. It's recorded here as a hung runner, not a test failure.

