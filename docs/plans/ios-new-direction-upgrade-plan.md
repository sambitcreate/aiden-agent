# iOS new direction: concept-to-live upgrade plan

Status: **Partially shipped on `main` (`#934`, 2026-11-30).** Proposed 2026-11-24. Shipped on `main` via `#934`: the three-tab shell (Chats with its All / Inbox filter, Bots, Workspaces) and push drawer (03), Home (01) with Aurora, dock recents (02), Inbox (07), New chat (13), Live voice (09, Remote revision 72 `live:voice`), the Bot screens (04, 06, 10, 11, 25, 26), the workspace screens (15, 16, 17, 08, including Android run fold), Search (14), Scheduled (18), Computers sheet (12), Computer (22), Pair (23), Settings (19), Appearance (21) and Usage (24), with the revision 71 contract wired for 04, 10, 11, 12, 16, 22 and 24. Remaining scope (workspace `git` list fields, mode Option B, Workspace detail bottom composer, live-reply folding, Android Usage month/By Bot & Live call UI, and physical-device/Duo polish) is tracked in [`docs/plans/README.md`](README.md), the screen table, and Phase 3 below.

Scope: Aiden on the Go for iPhone and iPad (`ios/AidenOnTheGo`). It takes every shipped screen to its Figma concept one to one, and adds the Aurora ambient background. Android parity and server contract changes are called out wherever a concept needs them.

Sources:
- Figma file `iUQn8UF5HHe3Esli4wIgsd`, page **ios working** (`120:3987`): <https://www.figma.com/design/iUQn8UF5HHe3Esli4wIgsd/?node-id=120-3987>. Each concept sits next to a live simulator capture of the closest screen shipping today. The captures were taken on an iPhone 17 Pro in demo mode (`-AidenDemoScenario busy -AidenDemoBotUX`).
- Eight code-grounded track reports in [`ios-new-direction/`](ios-new-direction/). Two reviewers per track read the code, the concepts and the live shots. Every claim in a track report cites `path:line`. This document is the synthesis. When it and a track report disagree, this document wins, and the reconciliation is written down in [Reconciled decisions](#reconciled-decisions).

| Track | Report | Screens |
|---|---|---|
| 1A Shell and IA | [t1a-shell.md](ios-new-direction/t1a-shell.md) | 01 Home, 02 Dock recents, 03 Drawer, 07 Inbox |
| 1B Composer and voice | [t1b-composer.md](ios-new-direction/t1b-composer.md) | 13 New chat, 05/20 Agent slider, 09 Live voice |
| 2A Bots | [t2a-bots.md](ios-new-direction/t2a-bots.md) | 04 Bot chat, 06 Meet your Bot, 10 Bots gallery |
| 2B Bot settings | [t2b-bot-settings.md](ios-new-direction/t2b-bot-settings.md) | 11 Bot profile, 25 Bot memory, 26 Delete Bot |
| 3A Workspaces | [t3a-workspaces.md](ios-new-direction/t3a-workspaces.md) | 15 Workspaces, 16 Workspace detail, 17 Git review, 08 Workspace run |
| 3B Devices and utilities | [t3b-devices.md](ios-new-direction/t3b-devices.md) | 14 Search, 18 Scheduled, 12 Computers sheet, 22 Computer, 23 Pair |
| 4A Settings foundation | [t4a-settings-foundation.md](ios-new-direction/t4a-settings-foundation.md) | 19 Settings, 21 Appearance, 24 Usage, and the shared design kit |
| 4B Aurora | [t4b-aurora.md](ios-new-direction/t4b-aurora.md) | The Aurora ambient theme |

## How to read this

1. Start with the [screen map](#screen-map). It lists every concept, the live screen it replaces, its track, the kind of gap and the effort.
2. Then read the [phases](#phases). Phase 0 is a set of fixes that can ship alone this week. Phase 1 is the foundation that every later screen needs.
3. Every server change is listed once, in [Server contract batches](#server-contract-batches). Each batch claims the next Aiden Remote protocol revision after the one on `main` when it merges. `main` is at revision 72 today (revisions 66–72 shipped through `#934`; the initial batch estimates below were written when `main` was at revision 65). Each batch updates the iOS client, the Android client and the fixtures together.
4. [Open questions](#open-questions-for-the-owner) closes the plan. Each question has a recommendation, so work can start before every answer is in.

The gap classes used throughout:

- **UI-only.** SwiftUI layout, copy and components.
- **Client model.** Phone-side state or a new demo or persistence key, with no wire change.
- **Server contract.** A new route or field, which needs a protocol revision bump with iOS, Android and fixtures.
- **Cross-platform.** Android or desktop must change too, such as shared copy.

## Screen map

Efforts are S (up to a day), M (a few days), L (a week or more) and XL (a project of its own).

| # | Concept | Live today | Track | Gap | Effort |
|---|---|---|---|---|---|
| 01 | Home: greeting, Bot sprites, "From your Bots" digest, composer | Chats list root (`AidenAppShellView.swift:283-442`) | 1A | UI + client model | M |
| 02 | Dock recents: a popover of recents when the selected tab is tapped again (built 2026-11-26 on the custom dock, see Phase 2) | Running sheet and running accessory | 1A | UI + spike (TabView has no reselect callback) | M, high risk |
| 03 | Drawer: Pinned, Recents, More, Settings, Search, Compose | No drawer; the Search and Settings tabs | 1A | UI + client model (device-local pins) | M |
| 07 | Inbox: triage, with All / Needs you / Done (built 2026-11-27 with Option A, see Phase 3) | Inbox filter of the Chats tab | 1A | UI + client (Option A) or server (Option B) | L |
| 13 | New chat sheet (built 2026-11-27 on `claude/ios-home-chrome`, see Phase 1) | Compose flow | 1B | UI-only | M |
| 05 / 20 | Agent slider: composer chip, track and Settings page | Model `Menu` with an effort submenu (`AidenChatComposer.swift:197-274`) | 1B | Server contract + UI on iOS and Android | L |
| 09 | Live voice: a call relayed through the computer, no screen share (built 2026-11-27 as revision 72, `live:voice`; see [Live voice through the computer](#live-voice-through-the-computer)) | Dictation in the composer only | 1B | Server contract (Live voice relay) + client | XL |
| 04 | Bot chat: intro header, status chip, suggestion cards, inline actions | Bot chat | 2A | UI + demo; memory text is a server contract | M · **Built (UI):** the bar's sprite and name pill over "Runs on {computer} · Remembers what you tell it" and the conversation's start time (hidden once older messages are out of view), "Message {name}" placeholder, routine suggestion card (Turn on, Not now) settling to a receipt line, "Saved to memory" line that names the saved fact ("Saved to memory: no mushrooms") from revision 71 `memory_update.text` and stays generic on an older Mac (built 2026-11-29) |
| 06 | Meet your Bot: a hatch flow of look, then name, then computer (built on iOS 2026-11-27: `AidenBotHatchView` and `AidenBotHatchFlow`, one card per step for look, name, computer when there is a choice, and what it can use; the picked look goes out as the `POST /bots` avatar. Whether the hatch shows is settled once per visit, and a computer without Bot templates cannot be picked) | New Bot form | 2A | UI-only (`POST /bots` already takes `avatar`) | M |
| 10 | Bots gallery grid and templates | Bots list | 2A | UI; "Done" tiles need a server contract | M (M+ with Done) · **Built (UI):** two-column tiles tinted in every theme, their small text deepened to 4.5:1 on the tint (one column at accessibility sizes) with Working / Needs you / Paused / Idle chips, "N Bots on {computer}" subtitle, New Bot tile, "Start from a template" from the Mac's presets (with several computers, once after every computer under All, named "on {computer}", and under the empty state); from revision 71 recency (`lastActiveAt`, `lastTurnEnd`, built 2026-11-29) a quiet Bot reads Done for a day after a clean turn and Failed after a failed one, and on an older Mac it rests as Idle |
| 11 | Bot profile at a glance | Built 2026-11-27 on `lane/bots-profile`, local only: a pushed page (see [Phase 3](#phase-3-screen-lanes-parallel)) | 2B | UI; editing moves to an Edit page. "active N ago" reads revision 71 `lastActiveAt` from the Bot list (built 2026-11-29), or a Bot chat's newest entry when opened from that chat and it is later; an older Mac leaves the time out | L |
| 25 | Bot memory (built on iOS 2026-11-27: `AidenBotMemoryView` in `AidenBotMemoryPageView.swift`, a large title over the Bot's sprite and name, captions with "N of M characters", plain rows that swipe to delete or edit, and a plain red Forget all at the foot behind `AidenConfirmCard`) | Memory page | 2B | Copy on three platforms + UI | S + M |
| 26 | Delete Bot (built on iOS 2026-11-27: `AidenConfirmCard` replaces the alert and dims the whole window, bars included, through `aidenConfirmCover`; `AidenBotDeleteQueue` hides the Bot at once and brings it back with a message when its Mac refuses. Delete from a Profile or a Bot chat closes the page at once too, and a refusal then shows in the app-wide alert. With more than one computer, the selected computer's rows in the Bots list keep the whole menu, Profile, Memory and Delete included) | System alert | 2B | UI + client model (optimistic delete) | M |
| 15 | Workspaces: Active / Archived, "branch · N changes" (UI built 2026-11-27: segmented Active and Archived, the row line from the list's own git fields, skeletons while any computer the strip shows is still bringing its first list, even before it has a section under All (Archived too when it has archived rows to bring), Archived lists every computer's archived workspaces under the same strip and headers as Active, search left to the drawer; the server fill is still open) | Workspaces list | 3A | Server fill (no revision) + UI | S + S/M |
| 16 | Workspace detail: Files, Git and Artifacts tiles, mode picker, running row (built 2026-11-27 on `lane/workspaces-detail-run`: Files, Git and Artifacts tiles, where Artifacts opens a coming-soon page; one None / Ask / Full access switch that confirms a change, shows it at once while it saves, falls back if the Mac refuses it and follows a change made on the Mac; the workspace's chats with the shared working spinner or a "Needs you" chip, a branch icon on forks and a context menu in place of swipe actions, since the page is a card stack, not a list. Artifacts wired to revision 71 on 2026-11-29 on `lane/wire-devices-workspace`: the tile lists the workspace's pages newest first with skeleton rows, and a row opens the page's HTML, drawn for the phone's light or dark look, in the sandboxed visual viewer; an older computer, `aiden serve` or a 404 says this computer keeps no pages. Mode Option B and the bottom composer wait) | Workspace detail, plus a **blank-sheet bug** | 3A | UI; Artifacts and mode Option B are server contracts | M + M |
| 17 | Git review (built 2026-11-27: the branch as the title with +/− totals, a file card whose marks follow the commit scope, a filled message field, Commit pinned at the bottom, Push, Compare and branches under More, diffs in semantic fills, a review that failed to load shown as unavailable with Try Again rather than "Nothing to commit", only the newest diff tap shown, and demo routes for commit, push, compare, checkout, branch and worktree) | Git screen with raw `.green` / `.red` / `.orange` (`:1541-1565`) | 3A | UI + demo routes | M |
| 08 | Workspace run: "Edited N files" card, headline with elapsed time (built 2026-11-27 on `lane/workspaces-detail-run`, iOS and Android: a settled reply folds its tool rows into one "Worked 2m 14s · …" line and the footer drops its duplicate "Worked for"; the latest reply's edits show a changes card inside that reply, above its footer, with Review, and Commit with `git:write`, which opens the Git review with its message field focused; the card goes once the tree is clean; on iOS and Android a status line with Details sits above the composer while a run works, and on iOS Send turns into Stop) | Run transcript with a duplicate "Worked for" footer | 3A | UI on iOS and Android, no server change | M + M |
| 14 | Search with All / Chats / Bots scopes (built 2026-11-27 as a page over the drawer, see Phase 3) | Search tab | 3B | UI-only (Files search deferred) | S–M |
| 18 | Scheduled tasks (built 2026-11-27: one card of names and switches that flip at once and save in the background; "Running" in place of the switch, "Failed" beside it) | Scheduled list | 3B | UI + demo route | S–M |
| 12 | Computers ("Run on") sheet (built 2026-11-27, see Phase 3; platform label wired to revision 71 on 2026-11-29) | Machine picker | 3B | UI; the platform label needs a server contract | M + M |
| 22 | Computer detail (built 2026-11-27: a one-dot status, one details card, rename through `AidenMachineEditSheet`, Forget as the only destructive action; keep-awake wired to revision 71 on 2026-11-29: a "Keep awake while Aiden works" switch that moves at once and puts itself back if the computer refuses, shown only where the computer can keep itself awake) | Machine detail | 3B | UI; the keep-awake switch needs a server contract | S–M (+M) |
| 23 | Pair (built 2026-11-27: the camera first in `AidenScanViewfinder`, then computers nearby on Wi-Fi, then "Enter address and code", which opens the fields) | Pairing screen | 3B | UI-only | S–M |
| 19 | Settings (built 2026-11-27 on the new kit, branch `lane/settings-appearance`: the Agent Slider card first, then Computers, Appearance, Providers, Memory and Voice input with a visible privacy footnote, the computer defaults, Read Aloud with its setup and retention note, This iPhone, and Privacy, Support, License and Version) | App settings | 4A | UI on the new kit | M |
| 21 | Appearance (built 2026-11-27 as the pushed `AidenAppRoute.appearance` page: pill Mode control, the ten themes as a labelled grid, Lock Screen excerpts, ambient background and Home's name; accent and app icon still wait for owner calls) | Appearance as a `.sheet` (`AidenAppSettingsView.swift:218-220`) | 4A | UI; accent and app icon need owner calls | M |
| 24 | Usage: monthly hero, By Bot, and a computer dropdown (All computers or one) (30-day layout built 2026-11-27, see Phase 3) | Usage view | 4A | UI + client model (sums hosts on the phone); the month range and By Bot read revision 71 (built 2026-11-29, see Phase 3) | M + M–L |
| — | **Aurora** ambient background | Nothing | 4B | Client-only | M–L |

The concepts for 05 and 20 are the same feature, so they are planned together. Neither has a live capture, and neither does 09.

## Prerequisites

1. **#925 (the Hi-bit sprite).** Still open on 2026-11-25; Home draws the current sprite until it merges. Once merged, Home, the Bot chat header, the gallery, the hatch and the profile all draw the Hi-bit Bot. It is the only Bot avatar. Never draw a brain icon.
2. **The design kit (4A, phase 1).** Every restyle builds on it. See [Shared components](#shared-components).
3. **Demo routes for the screens that cannot be captured today.** Served since Phase 1 step 2 by the `full` demo scenario (see [Phase 1 progress](#phase-1-foundation)). Before it, `AidenDemoHosts.swift` did not serve:
   - `GET /bots/routine-notifications`
   - scheduled tasks
   - `/usage`
   - `/bots/{id}/memory`
   - workspace git routes
   - an archived workspace
   - a second Bot and a Bot that is running

   The live captures for 12, 17, 18, 24 and 25 relied on scratch data that was not committed. Each screen's PR adds the demo data it needs and an `AidenStateMatrix` scenario, so its before and after screenshots can be reproduced.

## Phases

The phases run in order. The screens inside each phase can run in parallel, one PR per row, as long as each PR updates its own docs and tests.

### Phase 0: quick wins (each ships alone)

All seven shipped together in PR #928 (opened 2026-11-24, merged with `main` 2026-12-04). Workspace Settings went further than the row below: the shell owns the sheet so an iPhone Duo fold keeps its edits, and Save and Remove are optimistic. The Git summary comes from a background cache rather than a per-read timeout.

| Fix | Where | Track |
|---|---|---|
| Workspace menu → Workspace Settings opens a blank sheet. The action sets two `@State`s at once, and `.sheet(isPresented:)` reads the old `nil`. Replace them with one `@State var settingsPresentation: AidenWorkspaceSettingsPresentation?` (an `Identifiable` wrapper around `AidenRemoteRequestContext`) and present it with `.sheet(item:)`. Add an XCUITest that opens the sheet, cancels and reopens it. | `AidenWorkspaceDetailView.swift:32-34,47-74` | 3A |
| Fill `git` on the workspace projection. `projectAidenRemoteWorkspace` never sets it, even though OpenAPI already declares it (`openapi.json:11100`) and both clients already decode it. Fill it from the cached `GitService.info()` (`git.ts:2578`) through an injected `gitInfo` with a timeout, and wire the CLI server the same way. **No revision bump.** | `main/services/aiden-remote-workspaces.ts:102-125` | 3A |
| Change the `memorychip` symbol to `sdcard`, to follow the Memory icon rule. | `AidenBotSuggestionCards.swift:308` | 4A / 2A |
| Remove the decorative 0.5 pt stroke from the Usage view. Done 2026-11-27: the rebuilt page uses grouped cards with no stroke. | `AidenUsageView.swift` | 4A |
| Rename "Erase memory" to "Forget all" on iOS, Android and desktop in one PR, so the shared copy stays in step. | iOS, Android, desktop | 2B |
| Fix the Android copy that drifted to "this Mac". Also add Bot demo fixtures. | Android | 2B |
| Change the Bot chat placeholder to "Message {name}", and fix Title Case in Bot surfaces. | iOS | 2A |

### Phase 1: foundation

1. **Design kit (4A P1).** Add `AidenTypeScale`, `AidenSettingsTokens` and the components in [Shared components](#shared-components) to `ios/AidenOnTheGo/Config/AidenSettingsKit.swift` and `AidenDesignTokens.swift`. Mirror Android's `AidenSettings*` (`AidenSettingsComponents.kt:97-394`). Add behaviour tests and matrix captures for Settings and Appearance.
2. **Demo routes.** Fill every gap listed under [Prerequisites](#prerequisites).
3. **Shell and IA (1A P0 and P1).**
   - Spike first, for half a day: can a tap on the already-selected tab be detected under the system `TabView`? Concept 02 depends on it.
   - **Superseded 2026-11-27 (owner): three dock tabs, Chats · Bots · Workspaces**, with Inbox folded into Chats as an All / Inbox filter (see [`ios/PROJECT_SPEC.md`](../../ios/PROJECT_SPEC.md) §4 and [`t1a-shell.md`](ios-new-direction/t1a-shell.md) §0). Historical Phase 1 starting direction: move the tabs to **Chats · Bots · Workspaces · Inbox**.
   - Bump `aiden.product-navigation.v2` to `v3`, and migrate a saved `search` selection to `chats` (`AidenAppNavigation.swift:5-21,35-41,204-296`).
   - Add the drawer. It opens with an edge swipe at the root of a tab only. It holds device-local Pinned items, Recents, Scheduled, Usage and Computers as fixed buttons that stay in view above the bar (owner feedback 2026-11-29; they were a scrolling More section), Settings, Search and Compose.
   - Add `newChat` and `newChatVoice` to `AidenHomeAction`.
   - Update `AidenAppShellTests.swift` (95 tests) and `AidenShellUITests.swift:20,67,84,839`, which key on tab labels and the Search role.
   - Update `ios/PROJECT_SPEC.md:15,72-89` and `.memory/ios-client.md`.
4. **Ambient hooks (1A P5 and 4B steps 1-2).**
   - Add `AidenPalette.activity` per preset.
   - Add the pure `AidenAuroraState` reducer over `AidenActivitySignals`, with unit tests.
   - Add the `.aidenAmbientBackground {}` slot and the `\.aidenAmbientActivity` environment key.
   - Nothing is drawn yet.

**Phase 1 progress** (branch `claude/ios-new-direction`):

- Step 1, design kit: landed. `AidenTypeScale` and `AidenSettingsTokens` are in `AidenDesignTokens.swift`. The page, card and rows are in `Config/AidenSettingsKit.swift`; the chip, pill, swatches, stat hero, heatmap and circle button are in `Config/AidenSettingsKitControls.swift`, which keeps each file under 500 lines. The inbox's own `AidenStatusChip` merged into the kit's, so there is one chip. Neutral chips read in the foreground colour and accent chips in a new text-safe `accentTextHex`, because the raw secondary and accent miss 4.5:1 on their own tint in most presets. Type steps follow Dynamic Type and the in-app Text size through `.aidenType(_:)`. No screen uses the kit yet, so the Settings and Appearance matrix captures, and a UI test that card rows are buttons, wait for the first screen that adopts it (Phase 3, 4A P2).
  - Review fixes: the page title is the system large navigation title, so the kit has no `pageTitle` step and the title follows Dynamic Type but not the in-app Text size. Type steps scale once, through a `@ScaledMetric` relative to each step's text style, and the Humanist face uses a fixed size so it does not scale twice. Cards sit on a page background one tonal step off the card (`cardToPageContrast`, 1.07:1 in every theme), and each separator starts at its own row's title (56pt after an icon, 16pt after text). Section captions and footnotes are inset by the row padding inside the page padding, as Android's group titles are. At accessibility sizes a row's value moves under its title and wraps; the pill segmented control stacks and keeps 44pt targets; an empty heatmap day draws a visible dot. Usage's heatmap now uses the kit's `AidenHeatmap`, with one VoiceOver summary. The pill's per-segment VoiceOver traits get a UI test when a screen first adopts it.
- Step 2, demo routes: landed. A new `full` demo scenario (`-AidenDemoScenario full`, also in `AidenStateMatrix`) serves every gap under [Prerequisites](#prerequisites) from `Features/Remote/Demo/AidenDemoFoundationRoutes.swift`, on two machines that each answer as their own Mac would (the studio's running Bot is Relay, the laptop's is Courier, and usage, routines and tasks differ too), so a wrong-host answer shows on screen:
  - a second Bot that is running, with a partial reply and a session stream that opens with its snapshot frame and stays open;
  - `/bots/{id}/memory` and `/bots/{id}/routines` for both Bots, both Bots' chats in `/bot-conversations`, and `GET /bots/routine-notifications` with one succeeded and one failed routine, honouring `since`;
  - an archived workspace, archived on this device the way the person would archive it;
  - `/usage` computed per range, with sparse days, server-style streaks and model rows that add up to the totals;
  - scheduled tasks (an llm task, a running llm task with MCP servers on the studio, a paused script task), their finished runs, the run feed honouring `since`, settings, scripts and MCP servers, all built from one set of stored runs;
  - workspace git: review, diff, branches, push capability (each with the Mac's `capability`) and worktrees that are listed workspaces.

  Shapes follow the Mac's server (`main/services/aiden-remote-*.ts`), not only the phone's decoders, which are looser in places (an empty routine preview, a missing git `capability`, any run error code). `AidenDemoHostsTests` reads the full scenario's routes through the real `AidenRemoteClient` and checks that they agree the way one Mac's answers would: a routine the feed reports opens in its Bot's routines, a run alert is the same run as in its task's history, a task's last run is its newest run, and a worktree opens as a workspace. In a few places the phone requires more than `protocol/aiden-remote/v1/fixtures/contract.json` shows, and the demo follows the phone: a git `operationId` starts with `op_`, a scheduled-task revision with `rev_`, and a task with MCP servers must be an llm task with full access and no workspace. The contract fixture's Bot memory group also counts one character fewer in `usedChars` than its entries join to. These are fixture drift for the contract owner to reconcile, not demo bugs.
  - Review fixes: the per-host variation, routines and session stream above; failed runs carry `execution_failed` and their error as the summary; the release check now requires every file in `Features/Remote/Demo/` to be DEBUG-only; and the device's archived workspace no longer depends on the machine being online. The step 2 commit message names an `AIDEN_DEMO_SCENARIO` variable that does not exist; only the launch argument works. The `full` scenario joins the shell UI smoke loops now and gets its captures in step 3.

- Step 3, shell and IA: landed.
  - **Reselect spike: it works.** Under the system `TabView` with `.sidebarAdaptable` (iOS 27 simulator, iPhone), a custom `Binding` on `navigation.tab` gets its setter called again with the unchanged value on every tap of the already-selected tab. Taps on Bots, Bots, Bots, Inbox, Inbox logged select, reselect, reselect, select, reselect. Concept 02's dock recents can hang off that setter, so they stay in Phase 3 (Inbox lane); still check on a device and in the iPad sidebar before building on it. The spike code is removed; nothing reads reselect yet.
  - Historical Phase 1 state (superseded 2026-11-27 by the three-tab **Chats · Bots · Workspaces** shell, where Inbox is an All / Inbox filter inside Chats while retaining `AidenAppTab.inbox` internally): the tabs started as Chats · Bots · Workspaces · Inbox, with Chats first and the default. Chats (`AidenChatsTabView`) lists every shown machine's chats newest first (`AidenChatsList`), whatever their Inbox placement, and is a list and detail beside the list at regular width like the other three. A home-screen action that opens a chat lands on Chats. `newChat` and `newChatVoice` already existed in `AidenHomeAction`, so nothing was added.
  - Navigation persists in `aiden.product-navigation.v3`. A v2 record is migrated once: its `search` tab becomes `chats`, every other tab and every path is kept, and the first v3 write removes v2. A corrupt record starts on Chats.
  - The drawer (`AidenDrawerView`, `AidenDrawerOverlay`) lies under the content at compact width: since 2026-11-25, as in concept 03, the whole screen (tabs, dock and header) slides toward the trailing edge and shows the drawer beneath it, keeping a slice of the screen in view (`AidenDrawerPush`, `AidenDrawerReveal`, `AidenDrawerGeometry`). The drawer takes 330/402 of the window (at most 360 pt, always leaving at least 56 pt of slice; held sideways the drawer starts past the camera's inset and the screen moves past both, so the drawer's bar stays clear), the moved screen gets the concept's rounded corners, and the drawer drifts in from a quarter of its width behind. An edge swipe and a drag on the open drawer follow the finger, and letting go settles by where it is unless it was a flick. Beside the list it still lays over the content with a scrim. Each tab list's leading **Open menu** button opens it. A swipe from the leading edge (a system screen-edge gesture, the trailing edge in right-to-left languages) opens it only at a tab's root on a compact-width stack with no sheet up, and only when the touch starts within 10 pt of the screen's edge; on a pushed page the swipe stays the stack's Back, and a swipe that starts further in, like a row's own swipe actions, or a tap, goes to what's under it. A pinned Bot shows its own avatar and a dot when it needs you. It holds device-local Pinned Bots and workspaces (`AidenDrawerPinsStore`, pinned from a row's context menu, purged when a machine is unpaired, named from their own machine and hidden, not lost, while that machine is missing), Recents (12 newest chats and Show all chats), More (Scheduled tasks, Usage, Computers) and a bottom bar with Settings, the search entry and New chat. Since 2026-11-27 the search entry opens the Search page (concept 14, see Phase 3) over the drawer, and Computers opens the Run on sheet (concept 12). The Inbox's old menu is gone; Inbox keeps compose.
  - Drawer behaviour: it is presented as a clear full-screen cover that slides itself in, so VoiceOver reads only the drawer; since r4 (2026-11-25) the accessibility audit no longer reads the Inbox rows or the running accessory under the scrim. Escape closes it, focus goes to its heading on open and back to the menu button on close, a tap on the screen's slice (VoiceOver's **Close menu**; the scrim beside the list), a drag toward the edge or Escape closes it, and Reduce Motion keeps the screen still and fades the drawer in over it. The drawer's heading is just "Aiden"; its old X button is gone, since the slice is the close target. Closing slides the screen back before the cover goes away, so whatever was picked is already under it. It closes only on the person's actions (a drawer pick, a link, a Shortcut, a tab request), never because a chat updated in the background or the default computer changed, which can happen without the person, as when a machine is removed. Pages with no tab of their own (Settings, Scheduled tasks, Usage, Computers) open on the tab that's showing, leaving any other tab they were on. Show all chats keeps a chat open beside the Chats list. New chat opens on Chats, or on Workspaces from there.
  - **Regular width (iPad, open iPhone Duo): the drawer is an overlay there too.** Per the HIG, the `.sidebarAdaptable` sidebar is the app's top-level navigation, and the drawer is transient and secondary; merging it into the sidebar would put search and recents beside the tabs, and a third column would crowd the open Duo's list and chat. This answers t1a open question 6. Back keeps working across a fold: the drawer holds no path of its own, and its search query lives in the shell-owned `AidenSearchModel`, so the query survives a fold and the drawer closing.
  - Step 3 kept the system Liquid Glass tab bar, the iPad sidebar and the iPhone Duo rail unchanged. Search moved into the drawer, which answers t1a open question 5 in favour of the concept (1A). On 2026-11-25 the owner chose the concept's own Home header and a compact-width dock instead of the system tab bar; see [Owner decisions](#owner-decisions-2026-11-24) and Phase 2 below. The iPad sidebar and the open Duo keep the system `.sidebarAdaptable` view.
  - The Chats tab's root is one view (`AidenChatsTabView`, placed by `chatsList(selection:)` in `AidenAppShellView`), so Home (Phase 2) can replace its content without touching the shell's split or paths.
  - Loading is optimistic. The Chats tab, the drawer and search draw from what the Inbox store already holds. While nothing has loaded they show skeleton rows, not a spinner or an empty state: the Chats list, the drawer's Recents, and search's "Searching Bots". Drawer rows and pins act at once, because they only navigate or write the local pin list. Usage is disabled only when the machine can't report usage, never while it loads. Reopening the drawer keeps the last search's results on screen and refreshes them in the background after the debounce, so the menu tap makes no request. The Inbox poll runs at its fast rate whenever a chat list is on screen (Chats, Inbox or the open drawer), and a chat open beside the Chats list counts as open. Checked on the closed iPhone Duo with a cold launch: the skeleton is the first frame, and the rows replace it in place.
- Step 4, ambient hooks: moved out of Phase 1 to the Home and Aurora lane (branch `claude/ios-home-aurora`), which builds the activity palette, the `AidenAuroraState` reducer and the `.aidenAmbientBackground` slot with Home.
- Step 5, wave-1 shared components: landed on `claude/ios-home-chrome` (2026-11-27). The components every lane builds on are in `Features/Shared/`, one file each, built from the kit's tokens, with VoiceOver labels, Dynamic Type, Reduce Motion and `#Preview`s; see [Shared components](#shared-components) for the list.
  - `AidenComposerPrimaryAction` is one round button that is Send, Stop, the hold-to-talk microphone or a recording Stop. `AidenComposerPrimaryActionState.resolve` picks the state (recording, then text to send, then a run to stop, then talk), and `AidenHoldToTalkTracker` turns a press into exactly one tap or one hold, whichever order the release and the hold timer arrive in.
  - `AidenCapsuleButtonStyle` (primary, soft, raised, soft danger) is the shared solid-fill capsule button, and `.aidenBottomActionBar` pins one to the bottom of a page. `AidenSkeletonRow` is the cold-load placeholder row; `AidenStatHero` takes `isPlaceholder` and `AidenLargeTitlePage` takes a `titleDisplayMode`.
  - Bot memory chips use the `sdcard` symbol, as Memory does everywhere else.
  - A new `fleet` demo scenario (`-AidenDemoScenario fleet`, `Features/Remote/Demo/AidenDemoFleet.swift`) is `full`'s two Macs plus a build server that is asleep and a Bot computer that is off, both paired but unreachable, and four more Bots on the studio Mac (Ledger idle, Quill degraded and needing a model, Echo interrupted, Atlas unavailable), each with its own shape, colour, detail, session, memory and empty routines. The protocol has no word for sleep, so `AidenDemoFleet.computers` says which computer is a Mac, a server or a Bot computer and whether it is online, asleep or off. Fleet memory ids and revisions are built the way `full`'s are, from a SHA-256, so they decode and stay the same on every launch.
  - A DEBUG gallery (`-AidenComponentGallery <bots|chat|inbox|workspace|git|devices|voice|kit>`, `Features/Remote/Demo/AidenComponentGalleryView.swift`) shows every wave-1 component with fixture data, one section per lane, with a menu to switch sections; an unknown or missing section opens Kit.
  - `AidenFoundationComponentsTests` covers the composer's state and hold tracker, search scopes, the level meter, run-change totals, the scheduled-task row's status, machine-name drafts, the commit gate, the Bot wash's text contrast in every theme, the fleet scenario through the real `AidenRemoteClient`, and the gallery's section argument.
  - Not built yet: `AidenBotMemorySummaryCard` (Bots lane; built with screen 11 in `Features/Bots/AidenBotProfileSections.swift`) and `AidenAgentSlider*`, `AidenGitFileRow` and `AidenDiffText` (their lanes build them on the wave-1 pieces). `AidenBotReceiptLine` can move to `AidenInlineActionRow` when the Bots lane next touches it.

### Phase 2: Home, composer and Aurora

- **Home header and dock (01, 02; owner decision 2026-11-25).**
  - **Header.** The Chats root hides the system navigation bar and draws the concept's header: a round glass **Open menu** button, which opens the drawer and gets VoiceOver focus back when it closes, the round glass compose button (Add Computer with none paired), and the greeting, which VoiceOver reads as the screen's heading. Pushed pages and the other tabs keep the system navigation bar.
  - **Dock.** On a stack (an iPhone upright or sideways, a closed iPhone Duo, a narrow iPad window) the system tab bar is hidden and `AidenDock` draws the tabs as in concept 02: bare line icons spread along the bottom edge with no bar behind them, the chosen tab in a neutral pill with its name beside the icon, and a dot on the Inbox while chats need the person. One pill slides between the tabs on a spring.
    - Each screen of a tab's stack carries the dock in its own bottom bar (`safeAreaBar`), so lists end above it and scroll under its soft edge, and the aurora stays behind it. The running chats accessory sits above the dock.
    - It steps aside for a conversation, whose composer owns the bottom edge, and while a keyboard is docked along the bottom of the screen. A floating keyboard or a hardware keyboard's shortcut bar leaves it in place (`AidenTabChrome.keyboardTakesBottomEdge`).
    - **Landscape.** An iPhone keeps the stack and the dock when it turns. A Plus or Pro Max held sideways is regular width but compact height, and it used to switch to the list-beside-detail layout. Now the list sits beside its detail only at regular width and regular height (`AidenTabChrome.besideList`), so the chrome no longer swaps mid-session. An iPad and an open iPhone Duo are regular both ways and keep the sidebar.
    - The running chats accessory sits in the dock's bar on every supported iOS version, 26.0 included, since it no longer uses the system `tabViewBottomAccessory`.
    - The icons grow with Dynamic Type up to the dock's own cap (xxxLarge), so at the accessibility sizes every tab stays on screen.
    - Tapping the chosen tab again goes back to its root when a page is pushed over its list (`AidenAppNavigation.selectFromDock`). With the list already showing, it opens the tab's recents instead (below).
    - **Dock recents (02, built 2026-11-26).** `AidenDockHost` wraps the dock in each bar. A tap on the chosen tab at its root opens a card above the dock, on the tab's side of the screen, over the whitened page: up to four rows (`AidenDockRecents.cap`), work in progress first and then the newest, each with an icon, a title and a line under it, and a spinner on a row that is working or a dot on one that waits on the person.
      - Chats lists the newest chats and **New chat**; Bots the Bots last heard from, drawn as their sprites; Workspaces the workspaces last worked in (by their newest chat) and **New workspace chat**; Inbox what needs the person, then the updates.
      - A row opens its route on that tab. A tap outside, on the chosen tab, or VoiceOver's escape closes the card; another tab closes it and switches. The actions go through the shell's compose flow: a workspace chat asks which workspace (or names one with none to choose), a plain chat starts in the machine's Chats home when it has one.
      - The lists are built from what the phone already holds (the Inbox snapshots and each machine's workspace list) on the tap that opens them. Nothing is fetched, stored or observed while the dock just sits there, and `AidenDock` is `Equatable` on its plain inputs so a shell redraw leaves it alone.
      - The card is a transparent full-screen cover, so the page and its bars are out of reach, of VoiceOver too, while it's up. A copy of the dock is drawn exactly over the real one with the same identifiers. The chosen tab's hint says a second tap shows recents, or closes them. Reduce Motion drops the card's scale and fade.
    - VoiceOver reads it as a tab bar: each tab says its name, is marked chosen when it is, and the Inbox says "Inbox, 3 chats need you". Voice Control answers to the bare names. Its text stops growing at the largest non-accessibility size, and a held press shows the large content viewer. Reduce Motion drops the pill's slide.
    - Regular width (iPad, an open iPhone Duo) keeps the system `TabView` `.sidebarAdaptable` sidebar exactly as before. On the closed Duo the system's side rail still holds the status bar and the navigation bar's items; the tabs are in the dock.

- **Home (01).** The Chats root shows a greeting, the Bot sprites and a "From your Bots" digest. The digest shows at most three rows. It is built on the phone from Bot attention plus `GET /bots/routine-notifications`. The composer slot is `AidenHomeComposerSlot(flow:machine:)`.
- **Composer and New chat (13; 1B phase 1, client-only).**
  - Add `AidenComposerPrimaryAction`, which turns Voice into Send once there is text.
  - Add hold to talk.
  - Add `AidenComposerConfig.home()`.
  - Add the New chat sheet, built from `AidenRadioListRow`, `AidenSummaryChip` and the machine line.
  - Built 2026-11-26 (PR #934): opening Home's composer shows where the chat will run, as a chip ("Studio Mac · Just chat"). It opens a Where it runs sheet: the computer (listed only when more than one is paired), Just chat or one of that computer's folders, and New worktree when the folder can have one. The choice is remembered per computer, and Send starts the chat there and sends the words in it.
  - Built 2026-11-27 (local, `claude/ios-home-chrome`):
    - Compose opens a New chat sheet (`AidenNewChatSheet`) in place of the old popover, at medium and large detents. It holds the computer line, then where the chat runs as `AidenRadioListRow` choices with no borders: Just chat when the computer has a Chats home, its three latest workspaces, **All workspaces** (pushed inside the sheet when there are more), New workspace (with a name field) and Scratch. The choice falls back to the default when the computer stops offering it.
    - An `AidenSummaryChip` pair sits under the choices. The agent chip names the Agent Slider stop a new chat starts on, only where the computer offers the slider, with a skeleton while it loads. The permission chip shows the workspace's own permission; for a new or scratch workspace it is a menu, and the workspace is created with that permission (Settings → Defaults stays the starting value).
    - A full-width **Start chat** capsule closes the sheet at once and starts the chat; a workspace that has gone says so instead.
    - Home's composer uses `AidenComposerPrimaryAction` (`AidenComposerConfig.home()` sets `holdToTalk`). A tap still starts a voice chat, a hold dictates into the field with an `AidenAudioLevelMeter` beside the button, and letting go keeps the words in the field. When the chip's computer offers Live voice, Live takes Talk's place while the field is empty and the mic beside it still dictates. Chat composers keep their own Voice and Stop controls for now.
    - Review fixes (2026-11-28, local): the dock's New chat and New workspace chat open the same sheet (no more workspace picker and name alert); the sheet's detent fits its contents; Just chat with no home says why; the permission chip has a 44 pt target and a chevron; the name field sits in the title column. On Home, dictation goes to the chip's computer, the field stays editable during a hold (keyboard up), a hold ends on disappear, on leaving the foreground or when the recording stops by itself, the placeholder is "Ask anything or hold to talk", and a mic beside the voice button dictates with a tap (VoiceOver: "New voice chat" with a Dictate action).
- **Aurora renderer and settings (4B steps 3-6).** See [Aurora](#aurora).
- **Progress (2026-11-24, branch `claude/ios-home-aurora`).**
  - Step 1: `AidenAuroraState`, `AidenAmbientActivityModel`, the renderer and the Ambient background card.
  - Step 2: Home, first mounted on the Inbox root and now on the Chats root since the foundation merge, with the Home name setting.
  - Step 2 review fixes (2026-11-25):
    - Send starts a Just chat on the last-used computer and sends at once, with no second press. Each Send carries its own prompt, and a failure gives the words back ahead of anything typed since.
    - The Home draft is shell-owned and persisted, so it survives a fold and a relaunch.
    - Ranking: needs you, failed, working, then news. Resolved issues drop out. News has a 24-hour cutoff and an away subtitle, and fetches pass `since:`.
    - The routine feed reader dedupes fetches across Home and the notifier, and forgets a computer on unpair or narrowed access.
    - Loading, failed, quiet, no-Bots and all-offline states (the verify round below adds offline and partial card states).
    - See all shows only above three rows. The feed refreshes every minute while Home shows and on pull to refresh. Machines are read concurrently.
    - Kit type scale with one heading, wrapping digest rows at accessibility sizes, and a mic labeled "New voice chat".
  - Deviations and deferrals from the step 2 review:
    - See all opens Catch Up when something waits and the Bots tab otherwise. iOS Inbox has no Bots filter yet.
    - "Make your first Bot" opens the Bots tab, because iOS has no Bot-creation route yet.
    - The greeting is not a heading; the navigation title is the one heading.
    - The onboarding name field is deferred. The name stays in Settings → Appearance → Home so the first-run flow is not reworked in this lane; onboarding picks it up with the Phase 3 Meet your Bot work.
    - The spec composer's placeholder and controls (U-m4) wait for `AidenComposerConfig.home()` in the composer work.
    - Home draws the existing sprite until #925 (Hi-bit) merges, then switches with its waiting, error and thinking states.
  - Step 2 verify fixes (2026-11-25):
    - Words Home gives back never count as typing, so the reason stays under the field for a failure and for a workspace choice.
    - A slow Send opens its chat only if it is the latest Send and the person is still on Home; otherwise Home offers "Chat started. Tap to open it." The shell no longer navigates for Home's sends.
    - The notifier's delta page no longer counts as Home's read: only Home's own full read (the one that sets the cursor) can lead to "Nothing new". A skipped or failed read never does. New card states: offline (nothing read, computers offline) and partial (some answered, others failed or offline).
    - Send uses exactly the machine the chip shows; a hand pick survives Home re-aiming.
    - An offline computer resolves to the offline state instead of skeletons.
    - Words still on their way to a new chat stay in Home's saved draft until the chat exists, so a relaunch mid-send finds them in the field. If the app ends after the chat was made but before the draft was saved again, the words can show in both places; nothing is lost.
    - Smaller fixes: a cancelled wait on another fetch returns, the 60 s refresh takes an injected sleep, a Send fences on unpair before opening, the Aurora derives its colours only when the tone or palette changes and reuses one points buffer, and the composer note uses the type scale.
  - Known follow-ups from the step 2 verify round:
    - See all opens Catch Up even when what waits there is unrelated chats (m4).
    - "Your Bots worked while you were away" can vanish after a fold or a tab return (m3).
    - Widening a pairing's grants doesn't back-fill rows the narrower read left out until the next full read (m2).
    - The demo host reads a request body under its lock (m9).
  - Step 1 review fixes: per-stop contrast caps, accumulated drift, no live blur, 15/30 fps, the reconnect fence, real finishes only, manual-clock wake tests, Monochrome grey and the `aurora.phase` marker.
  - Not wired yet: nothing calls `setVoice`, so Listening does not show from Home until the voice work lands.

### Phase 3: screen lanes (parallel)

| Lane | Order | Notes |
|---|---|---|
| Bots (2A, 2B) | Primitives → Bot chat (04) with demo `routine_proposal` and `memory_update` entries → gallery (10) → Meet your Bot (06) → Memory (25) → Profile (11) → optimistic Delete (26) | Profile editing moves to an Edit page. The hatch uses `AidenBotLookPicker`. |
| Workspaces (3A) | 15 → 17 → 16 → 08 | Git review needs the demo git routes first. 08 ships on iOS and Android in one PR. |
| Devices (3B) | Computer (22) → Scheduled (18) → Pair (23) → Computers sheet (12) → Search (14) | 22, 18, 23, the Computers sheet (12) and Search (14) built 2026-11-27 (local, not yet merged); the platform label (12) and keep-awake (22) wired to revision 71 on 2026-11-29. The Bot computer row and the "Asleep" copy are dropped. |
| Settings (4A) | Settings (19) → Appearance (21) as a pushed route → Notifications page (phone-local) → Usage restyle (24) | Accent override and app icon wait for owner answers. 19 and 21 built 2026-11-27 (`lane/settings-appearance`). |
| Inbox (1A) | Inbox (07) → dock recents (02) | The Phase 1 spike succeeded: the tab selection setter sees a reselect. Check on a device and the iPad sidebar first. |

- **Bot profile (11), built 2026-11-27 on `lane/bots-profile` (local commits, not pushed).**
  - The profile is pushed from the Bot chat instead of opening as a sheet. The Bot's tint washes the top of the page in `AidenBotProfileHeader`, under the name and a line such as "Runs on Studio Mac". A paused or working Bot leads that line with "Paused" or "Working".
  - Chat, Voice and Pause are `AidenBotActionTiles`. Chat goes back to the chat. Voice goes back and starts dictation, and appears only when the chat could start it. Pause and Resume show at once and settle when the Mac answers; they appear only when the Mac serves `bot:handoffs`.
  - Routines sit in a kit section, each with a switch that flips in place, optimistically. A tap on the row edits the routine, and Add routine is the last row. A first read that fails shows a Try again row instead of shimmering, and a pull to refresh or a connection coming back reads the routines again.
  - Memory shows up to three remembered things as chips, what the Bot knows about the person first, then a Manage memory row with how many more there are. The SD-card symbol leads its caption and its row.
  - Can use (`AidenBotCanUseCard`) lists what the Bot may reach, worked out from its access and the Mac's catalog: everything offered for full access, or only what was chosen for custom access. Items show their names alone, with no Allowed or "Asks first", because that comes from approval rules this page does not read. Until the catalog arrives it shows skeleton rows (the saved catalog shows at once, offline too), and a Mac without a catalog gets the access summary instead.
  - Allowed without asking, Open work, Bot peers, Routine models and Watches move into a More card.
  - Photo, name, subtitle, character and instructions move to ••• → Edit Bot. Leaving the name or subtitle field (Done, the other field, or Back) saves it. The ••• menu holds Edit Bot, Advanced, Pause or Resume, and Delete.
  - The bar is clear over the header's wash and takes its background back once the header scrolls away. While the first read runs, the skeleton has the page's shape: the face and name, three tiles and card shells.
  - "active N ago" is left out until the Mac sends a last-active time (Phase 5).
  - The Bots tab's row menu still opens the profile as a sheet, where Chat opens the Bot's chat, also from its Memory and Advanced pages.
  - Demo: the full scenario serves each Bot's catalog and routines whose switches stick, plus a switched-off weekly routine for Scout. `-AidenDemoBotPause` adds a Mac that takes Pause and Resume and keeps a new name or subtitle for Scout.
  - Tests: `AidenBotProfileGlanceTests`, and `AidenBotProfileUITests` (the walk, a rename that reaches the Mac, and the light and dark captures).

- Devices (3B), 2026-11-27: the Computers sheet (12) and Search (14) are built.
  - **Run on (12)** (`AidenRunOnSheet`) is a medium-and-large sheet titled "Run on" with the copy "New chats and Bots start on the computer you choose. You can pick another each time." It opens from the Inbox's status item and the drawer's Computers button, which used to push the Computers page. Each paired computer is a row with its symbol, a soft-filled status dot and a line such as "Online · 3 Bots running", "Online · 1 Bot, 2 chats running", "Offline · last seen 2 hr. ago", "Connecting…", "Needs pairing" or "Access revoked". The counts come from what the Inbox store already holds (running chats, and running Bots where that machine's Bots are loaded), whether or not the Inbox shows that machine, so the sheet makes no request. A tap sets the default computer at once, so the check moves with it, and a choice that can't be saved stays on the sheet with the reason. An online computer closes the sheet straight away; one that is down keeps the sheet up while it is tried once, closes it if it answers, and otherwise keeps the choice and says it didn’t answer (new work starts there once it's back). Closing the sheet ends the try, and a late answer never closes another sheet. The app's error alert waits while the sheet is up, since presenting it would take the sheet down: an error raised meanwhile shows on the sheet's own line, and isn't repeated as an alert once the sheet closes. A computer that has to be paired again can't be chosen. **Add a computer** starts pairing in a sheet over it, and **Manage computers** pushes the Computers page for detail, hiding and forgetting. The phone can't tell asleep from off, so every unreachable computer reads "Offline", the `fleet` demo's sleeping server included, and there is no Bot computer row (the `fleet` demo's Bot computer is left out). **Platform label (2026-11-29).** A computer that reports `host` (revision 71) adds its platform to its line, as concept 12 draws it: "Linux · Online" for Linux (the desktop app or `aiden serve`), and "Mac · Online" for `aiden serve` on a Mac. `aiden serve` draws the server glyph in place of the person's symbol, and VoiceOver reads "Aiden Server" after its name. A Mac running the app gets no label, and a computer that predates revision 71 keeps the line and symbol it had.
  - **Search (14)** (`AidenSearchPage`) opens from the drawer's search entry and lies over the whole drawer cover: a round Back button, a filled field with no focus ring, the All / Chats / Bots scope bar (`AidenSearchScopeBar`), then titles that match (`AidenSearchResultsView`), each with its trailing time ("5m", a weekday this week, else a date). With more than one computer, a line under each title names its computer, so the same title on two computers reads apart, and a result that can't be reached adds "offline"; with one computer the titles stand alone. Chats is a local filter and asks no machine; Bots hides chats; going back to All shows what it found before without asking again. A loaded Bot whose name matches shows as soon as it is typed, before any machine answers, and a Bot conversation that matches too shows once, under its Bot's name and sprite. Back returns to the drawer with the query kept in its entry, and VoiceOver lands on that entry; picking a result closes the page and the drawer. Reduce Motion fades the page instead of sliding it. Files search is still deferred.

- **Usage (24), built 2026-11-27.** `AidenUsagePage` replaces the old dashboard. It has:
  - a computer dropdown: All computers by default, then each paired computer, shown only when more than one is paired;
  - one large figure, the tokens of the 30 days on the heatmap below it, so the two always cover the same window (`AidenStatHero`);
  - a 30-day heatmap (`AidenHeatmap`), drawn as pulsing skeleton squares with its legend hidden while loading;
  - the three most used models, by runs; two rows with one name also show their provider, or that they ran locally;
  - under All computers, one row per computer. A row narrows the page to that computer, as the dropdown does, and scrolls back to the dropdown, so it draws no chevron; the dropdown goes back to All computers.

  How the figures work:
  - `AidenUsageOverviewModel` asks each reachable computer for its own `GET /usage` at the same time and adds the answers up on the phone.
  - A pick shows only that computer's figures, never another's while it loads.
  - Each computer's last answer is kept in memory while the app runs (`AidenUsageMemory`). A computer that is offline or didn't answer shows those figures marked as saved; with none it is left out and named in the card footer, never counted as zero. A computer that is still answering shows its last figures unmarked, so reopening the page doesn't flash the note.
  - The drawer's Usage row and the page read the same computer list, so Usage is disabled only when none of the computers the page lists shares usage. Try again reloads through the page's own load task.
  - A late, older answer never replaces a newer one.
  - Skeletons show until the first figures arrive.

  This month and By Bot (revision 71), built 2026-11-29:
  - The page reads `range=month` when every computer it has heard from reports `host` on `GET /server` (the Aiden app or `aiden serve`); a `400 invalid_request` on the month marks that computer as older for the rest of the run, and the page asks every computer again for 30 days, so a month is never added to another computer's 30 days. Only an older computer without `host`, or one that answers the month with `400 invalid_request`, puts the page on 30 days. Figures are kept per span (`AidenUsageWindow`, `AidenUsageMemory`); over the month, a computer's saved figures from an earlier month (an offline computer last heard from before the month turned) are left out of the totals rather than counted as this month.
  - Tokens are the large figure ("Tokens · this month"), as on the desktop and the server. Over the month the hosted cost is a row under them, and the footer says how many hosted runs had no listed price. Below half a cent, and over 30 days, the cost row is left out, so it never reads "$0.00". (Until 2026-11-29 the cost was the large figure.)
  - By Bot, after the models, lists each Bot's spend this spending month from `GET /spending/bots?period=current`, named and drawn from that computer's own Bot list, most spent first, with its limit when it has one (`AidenUsageBotSpendModel`). A computer's spending month can start on any day, so the footer names the start ("since Nov 12") when it is not the 1st. Only a computer that is the Aiden app and lets the phone read Bots is asked; a connected computer whose `GET /server` has not answered yet is neither asked nor marked as not serving it, keeps its saved spend, and is asked once it answers; a 404 hides it for the run, an offline computer's last spend shows as "Last saved", and the section shows skeleton rows only while a computer that gives it is answering. Rows name their computer only when Bots on more than one have spend; the dropdown narrows the section with the page.
  - Tests: `AidenUsageMonthTests`, `AidenUsageMonthLoadTests` and `AidenUsageUITests`.

  Still deferred: keeping the last figures across launches, and provider icons on the model rows.

- **Inbox (07), built 2026-11-27 (client-only, Option A).** The Inbox filter of the Chats tab has All / Needs you · N / Done segments above its list (`AidenInboxSegment`); Done is offered only while a listed Mac supports triage. All is the Inbox as it was; Needs you is only what waits on the person; Done lists the chats marked Done, newest first, until a reply after Done brings one back.
  - A chat that needs approval or input shows as a card (`AidenInboxPromptCard`). While it is on screen the phone reads that chat's current run (`AidenPendingPromptLoader`, at most three reads at once, a stale read ignored, cancelled when the card leaves). The read replays the run, applying each later resolution, and settles once the stream has been quiet for a moment, so a prompt already answered elsewhere never lands, and the card shows the run's own words: the exact command in a filled box with Deny, the broadest other allow ("Always", which is `AidenApprovalScope.always`, remembered per workspace by the Mac) and Allow once, or a question with up to four quick replies when it is one single-choice question. The Mac words a remembered allow in full ("Allow in this workspace", "Allow in this chat"); the card's buttons shorten it to "Always" or "This chat" so three fit on a line, and VoiceOver and the More menu say the Mac's words. Any other allow the Mac offers sits under More; a card the phone may only read, or can't allow (a Mac-only card, a scheduled task without the schedule grant), says why.
  - Answers are optimistic: the card shows the answer at once and puts the prompt back with "Your answer wasn't sent. Try again." when the Mac refuses it. When another device answered first, the card says so and stays answered. An answered card leaves the Needs you count, the Chats badge and the catch-up line at once, for the version of the row it answered: once the Mac lists a newer version of that chat (it asked again), the row counts again, and the phone refreshes that Mac's chat list so the row moves on. VoiceOver hears the answer, or the other device's answer, once.
  - Without `runs:observe` on that Mac the row stays the plain row, and becomes a card once the grant arrives. Before a read lands the card shows skeleton bars where its answers go. Nothing is read for a chat off screen.
  - Demo: `-AidenDemoInboxPrompts` gives every needs-approval chat the `npm run test:remote` card and every needs-input chat the seat question, and marks one earlier chat Done; `-AidenDemoInboxPromptsFail` makes every answer fail. Tests: `AidenPendingPromptTests`, `AidenPendingPromptLoaderTests`, `AidenInboxSegmentTests` and `AidenInboxPromptsUITests`.
  - Not done here: Bot approvals and questions stay plain rows, because a Bot's waits live on its own `/bots/{id}` routes, not on a chat's run; the concept's Bot sprites on cards (rows are chats, which have no Bot), date-bucketed "Earlier today" headers (I5) and Android.

### Phase 4: server contract batches

Ship the [server batches](#server-contract-batches) one at a time. Each claims the next revision when it merges. The Agent slider batch goes first, because the owner asked for the phone slider now.

### Phase 5: UI that needs the server

- Agent slider UI and a read-only Settings page on iOS and Android (1B phase 3).
- Live voice through the computer (1B, after the Live voice relay batch).
- Usage hero and By Bot (4A P7). Never show "$0.00" as the hero. Built on iOS 2026-11-29.
- Bot tiles that show Done, and "active N ago". Built on iOS 2026-11-29, with the saved fact on the memory line.
- The Computers sheet platform label and the keep-awake switch (iOS, built 2026-11-29).

### Phase 6: Android parity and optional items

Android's navigation is organised around Bots and Workspaces (`AidenProductNavigationStore.kt:11-14`). Whether the new IA goes to Android is an owner decision. Until then, Android gets only the shared contract work, the copy changes and 08.

## Server contract batches

| Batch | Changes | Revision | Unblocks |
|---|---|---|---|
| Workspace git | Fill `git` in `projectAidenRemoteWorkspace` (desktop and CLI) | **None**: the field is already in the contract | 15, 16 |
| Agent slider | `agentSlider` on `GET /models` (`aiden-remote-models.ts:44-61`); `thinkingLevel` in chat metadata (`aiden-remote-chats.ts:723-735`); `setChatModelSelection`; `inputSource: "voice"` | +1 | 05/20, 09 |
| Bots | `memory_update.text`; `lastTurnEnd` and `lastActiveAt` on `GET /bots` | **71** (provisional), with Usage, Devices and Workspace artifacts: opt-ins `bot:memory-text` (with `bot:cards`) and `bot:last-active`. Host, CLI, iOS and Android decoding built 2026-11-27; iOS UI built 2026-11-29 (tile Done and Failed, the memory line's fact, the profile's "active N ago") | 04, 10, 11 |
| Usage | `range=month` on usage; `GET /spending/bots?period=current` from the spending ledger, never the usage store (it has no Bot ids, `usage-store-core.ts:29-45`) | **71** (provisional, same batch). Rows for every Bot that spent this month, limit or not (`limitUsd` null without one); `bot:read`; `aiden serve` answers 404. Built 2026-11-27; iOS UI built 2026-11-29 | 24 |
| Devices | `host.platform` and `host.kind` on `GET /server`; a remote "Keep this computer awake" switch | **71** (provisional, same batch). `host` on every `GET /server`; `GET\|PATCH /server/keep-awake` with `schedule:read`/`schedule:write`, `If-Match` and `confirmedForeground`; `aiden serve` answers 404. Built 2026-11-27; iOS UI built 2026-11-29 | 12, 22 |
| Live voice relay | A Live session started on the host for a chat; a stream that carries microphone and reply audio plus transcripts; a Live device grant; a feature token | +1 | 09 |
| Workspace artifacts | `GET /workspaces/{id}/artifacts` and an artifact content route that returns self-contained HTML | **71** (provisional, same batch). Backed by the desktop's workspace artifact store; `.../artifacts/{artifactId}/document` is a read-only snapshot in the sandboxed visual viewer document; `workspace:read`; `aiden serve` answers 404. Built 2026-11-27; iOS UI built 2026-11-29 | 16 |
| Optional | An inline-approval summary (07, Option B); a per-workspace approval mode (16, Option B); per-file commit (17); Files search (14); Wake-on-LAN (22) | Each +1 | Only if the owner asks |

The owner dropped the Terminal tile on 2026-11-24, so there is no Terminal route.

Every revision bump updates the iOS client, the Android client, the contract fixtures, `docs/aiden-remote-api-v1.md` and the OpenAPI document in the same PR.

## Aurora

Aurora is a soft gradient behind the Home root that shows what Aiden is doing. Full design: [t4b-aurora.md](ios-new-direction/t4b-aurora.md).

| State | Colour | Lightness | Speed | Trigger |
|---|---|---|---|---|
| Idle | secondary | 0.32 | 0.12× | Nothing is running |
| Working | activity blue | 0.80 | 0.5× | A chat, Bot or routine is running |
| Listening | activity blue | 0.85 | Follows the mic level | Voice input is on |
| Needs you | warning | 0.75 | 0.3× | An approval or question is waiting |
| Done | success | 0.65 | 0.25× | A working → idle edge; shows for 2 s, then Idle |
| Failed | danger | 0.42 | 0.1× | An unread failed run |

**Layout and motion**
- It covers the bottom 400 pt (or the whole view when shorter) and fades out by 45% of the view height. There is no live blur: the mesh is soft on its own.
- States cross-fade over 600 ms.

**Accessibility and power**
- Reduce Motion, Reduce Transparency and VoiceOver show a still gradient. A still gradient is dimmed to 60%, except under Reduce Transparency, which is already capped.
- Increase Contrast and Reduce Transparency cap it at half of Subtle.
- Low Power Mode turns it off.
- It is `accessibilityHidden`. Debug builds forced with `-AidenAuroraForcePhase` expose the shown phase as an `aurora.phase` element beside it for UI tests.
- Contrast: over every colour the mesh draws (each state's centre and its ±16% lighter and darker stops), body text keeps 4.5:1 and secondary text 3:1 against the canvas (the rule in `t4b-aurora.md`, Accessibility). Vivid is the highest opacity that holds for the preset, capped at 0.6; Subtle is Vivid × 0.35 / 0.6, rounded down. An independent oracle in `AidenAuroraStateTests` checks every preset and rejects the earlier fixed 0.28 cap.
- Monochrome's working colour is its secondary grey, so the theme stays colourless.

**How the state is chosen**
- Priority: listening > needs you > failed > done > working > idle.
- A 600 ms debounce stops Working from flickering to Idle.
- Done is inferred from a working → idle edge (`Models/AidenChat.swift:2701-2707`), never on first load or a reconnect. Only an item that comes to rest counts: a chat that leaves the list (archive, delete), a Bot that pauses or goes unavailable, and a machine going offline do not. After a reconnect, rows older than the machine's fresh read are fenced off until it arrives. The person's own open chat beside the list never shows Done.
- Done's hold extends to the latest finish rather than restarting. One wake task, retained and cancelled on each new read, moves Done to Idle; nothing polls.
- v1 relies on the inbox poll, every 15–60 s (`AidenInboxPollPolicy.swift:24-38`). v2 gets Done faster from the open run's stream.
- The reducer sits next to `AidenUnifiedInbox.make` (`Models/AidenUnifiedInbox.swift:112-254`).

**Rendering and settings**
- `AidenAuroraView` is a `MeshGradient` in a `TimelineView` at 30 fps, or 15 fps for slow states (speed under 0.2×). Its colours are worked out once per state, not per frame, and its drift phase accumulates so a state change never jumps. Listening holds the mesh still and lifts its centre with the mic level; a level change redraws only the level. It is gated the same way as `AidenBotSemanticAvatarView.swift:128-170`, through a shared `AidenAmbientGate`.
- Settings → Appearance gets an "Ambient background" card with:
  - Off / Subtle / Vivid as a system segmented picker, stored in `aiden.appearance.aurora`, default Subtle. A change applies at once.
  - "Follow activity", stored in `aiden.appearance.auroraFollowsActivity`.
- Working blue is a new `AidenPalette.activity` token per preset, defaulting to `#006AD6` light and `#3E97F6` dark. The iOS accent is ink (`#1F2228`), so it cannot be used.

**Microphone level**
- Nothing measures the mic level today (`ComposerVoiceInputController.swift:629-639`).
- A new `AidenAudioLevelMeter` feeds both Listening and the voice rings.

**Testing**
- Other UI tests run with Aurora Off.
- A Debug-only launch argument forces a state for screenshots.

**Scope**
- Client-only, with no server change. Android follows later with a Compose `radialGradient`. There is no desktop version.

## Shared components

The track reports proposed some components twice under different names. These are the canonical names.

| Canonical | Replaces | Home |
|---|---|---|
| `AidenGroupedCard` | `AidenSettingsGroupCard` (2B) | Kit |
| `AidenStatusChip` | `AidenStatusLabel` (3B) and the 2A chip | Kit; soft semantic fill, no coloured border |
| `AidenMachineLine` family | `AidenMachineChip` (1A) and `AidenMachineStatusLine` (3B) | Shell |
| `AidenBotProfileHeader` | `AidenBotIntroHeader` (2A); one header with a chat variant and a profile variant | Bots |
| `AidenRelativeTimestampView` (existing, compact style) | `AidenRelativeTimeLabel` (3B) | Kit |
| `AidenSettingsRow`, `AidenNavigationRow`, `AidenAvatarValueRow`, `AidenLargeTitlePage`, `AidenSectionCaption`, `AidenPillSegmentedControl`, `AidenSwatch` / `AidenSwatchGrid`, `AidenStatHero`, `AidenHeatmap`, `AidenCircleIconButton` | — | Kit (4A) |
| `AidenRadioListRow`, `AidenSummaryChip`, `AidenComposerPrimaryAction`, `AidenAgentSlider*` | — | Composer (1B) |
| `AidenSuggestionCard`, `AidenInlineActionRow`, `AidenBotActionTiles`, `AidenBotMemorySummaryCard`, `AidenBotCanUseCard`, `AidenConfirmCard` | — | Bots (2A, 2B) |
| `AidenGitReviewScreen`, `AidenGitFileRow`, `AidenDiffText`, `AidenRunChangesCard` | — | Workspaces (3A); diff colours come from tokens |
| `AidenScheduledTaskRow`, `AidenScanViewfinder`, `AidenMachineEditSheet` | — | Devices (3B) |
| `AidenAuroraView`, `AidenAmbientGate`, `AidenActivitySignals`, `AidenAudioLevelMeter` | — | Ambient (4B) |

Wave 1 (Phase 1, step 5) built `AidenBotProfileHeader`, `AidenRadioListRow`, `AidenSummaryChip`, `AidenComposerPrimaryAction`, `AidenSuggestionCard`, `AidenInlineActionRow`, `AidenBotActionTiles`, `AidenBotCanUseCard`, `AidenConfirmCard`, `AidenGitReviewScreen` (a skeleton the Workspaces lane fills), `AidenRunChangesCard`, `AidenScheduledTaskRow`, `AidenScanViewfinder`, `AidenMachineEditSheet` and `AidenAudioLevelMeter` in `Features/Shared/`, plus `AidenBotLookPicker`, `AidenSearchScope` (the drawer search's scope bar), `AidenSkeletonRow` and `AidenCapsuleButtonStyle`. Each lane adopts them from there; the rest of the table is still to build.

## Reconciled decisions

- **Search.** 1A moves Search into the drawer and drops the Search tab. 3B keeps the system search tab. The plan follows the concept and 1A, and the drawer's Search opens the 3B scoped search screen. This is still the owner's call, as question 1.
- **Aurora priority.** The plan uses 4B's order. 1A defers to it.
- **Activity source.** 1A's `AidenAmbientActivitySource` and 4B's `AidenActivitySignals` become one model. 1A owns the slot and the environment key. 4B owns the reducer, the view and the gate.
- **Faithful versions where a concept contradicts the product.**
  - "Asks first" is shown as enabled capabilities plus an "Allowed without asking" count.
  - The Bot computer row is dropped from the Computers sheet.
  - The Terminal tile is dropped, because there is no Remote route.
  - Per-file commit becomes a read-only file list with an All / Staged scope.
  - The Meet your Bot copy says what Full Access means.
  - Swatches stay mode-following discs, as `settings-design-system.md:63` requires.

## Demo and test strategy

- Every screen PR adds its demo data and an `AidenStateMatrix` scenario. It attaches before and after screenshots from that scenario to the PR.
- Tests are behavioural only:
  - XCUITest flows for navigation and sheets.
  - Unit tests for reducers and resolvers, such as `AidenAuroraState` and `AidenAgentSliderResolver`, which ports `renderer/shared/agent-slider.ts:255,285`.
  - Contract fixtures for every revision bump.
  - No tests that grep source text, and no snapshots of class strings.
- New test files go in the right `package.json` script and in `scripts/ci-test-registry.json` where they apply.
- Android changes are checked on a headless AVD.

## Owner decisions (2026-11-24)

These answers override the recommendations below where they differ.

- **Order.** Merge #925 (Hi-bit) first, and start this plan in parallel.
- **Tabs (Q1).** Initially (2026-11-24): Chats · Bots · Workspaces · Inbox, with Search and Settings in the drawer. **Superseded 2026-11-27 (owner, shipped in `#934`):** three tabs (**Chats · Bots · Workspaces**), with Inbox folded into Chats as an **All / Inbox** filter (see [`ios/PROJECT_SPEC.md`](../../ios/PROJECT_SPEC.md) §4 and [`t1a-shell.md`](ios-new-direction/t1a-shell.md) §0).
- **Agent slider (Q6).** Build the phone slider in this plan. Desktop PRs 0–4 merged (#888, #889, #892, #893, #896); the phone PR was left to the owner and has not been opened, so the slider server batch and the iOS slider UI are scheduled now (1B phases 2–3). Android decodes the new fields and its fixtures move with the revision; its slider UI comes with the later Android pass.
- **Voice (Q7).** True Gemini Live, relayed through the computer: a live voice call only, with **no screen-share button**. This replaces the turn-based v1. It reuses the desktop's Aiden Live session on the host, and the phone streams microphone audio to it and plays the reply audio. It needs its own design pass and a server contract batch. See [Live voice through the computer](#live-voice-through-the-computer).
- **Greeting name (Q3).** Use a name the host already sends, if it sends one. It does not today: `GET /server` carries only the computer's display name, and the desktop's `Profile.name` (`main/services/types.ts:1067`), which defaults to the macOS account's full name, is not on the wire, and the DTO allowlist forbids local usernames. So the phone gets an optional, device-local "Call me…" setting, also offered in onboarding, and the greeting is nameless until it is set.
- **Aurora (Q19–Q20).** Subtle by default, on the Home root only. Needs you outranks Failed.
- **Android (Q5).** Later. Android gets only the contract work and shared copy for now.
- **Usage (24).** Keep the new direction, and add a computer dropdown at the top: **All computers** (the default) plus each paired desktop and `aiden serve` host. All computers sums each reachable host's own usage and spending on the phone, so no host ever sees another host's data. A host that is offline or too old to answer is listed with its last cached figures and marked as such, and it is never counted as zero. This builds on the existing multi-host machine list and adds no server route beyond the Usage batch.
- **Home header and dock (Q2, 2026-11-25).** Build the concept's own Home header (Open menu button and greeting) on the Chats root, and the icon-only dock at compact width, the closed iPhone Duo included. Regular width keeps the system sidebar. See Phase 2.
- **Workspace detail (16).** Remove the Terminal tile. The tiles are **Files**, **Git** and **Artifacts**. Artifacts lists the workspace's HTML artifacts and opens one in a locked-down web view on the phone. This needs a new server batch; see [Workspace artifacts](#workspace-artifacts).

### Live voice through the computer

- **Host.** The desktop already runs voice-only Aiden Live with Google's Live API. The phone asks the paired computer to start a Live session tied to a chat. The computer holds the Google credential and the Live socket, and the phone never sees either.
- **Transport.** Microphone audio goes from the phone to the host, and reply audio and transcripts come back, over the existing authenticated Remote connection as a new stream. The design pass must measure round-trip latency on the LAN and through the relay before committing to the codec and frame size.
- **Phone UI.** Concept 09's call screen with Mute, End and a transcript, but no screen-share button. It uses `AidenVoiceRings` and `AidenAudioLevelMeter`, and drives Aurora's Listening state.
- **Gating.** It is shown only when the host advertises the Live feature and the device has a new Live grant. The host's existing Live kill switch (`AIDEN_EXPERIMENTAL_GEMINI_LIVE=0`) turns it off.
- **Server batch.** Live voice relay (+1 revision, iOS, Android decode and fixtures). `aiden serve` support is a separate decision, because it has no Live session today.
- **Built 2026-11-27 (revision 72, provisional).**
  - **Host.** `main/services/aiden-remote-live-voice.ts` holds up to four calls, one per phone, with the computer's own Google API key, approved Live model and chosen voice. It reads the key locally and opens nothing until a phone posts `POST /live/sessions`. A Google sign-in (OAuth) isn't used, and `GET /live` says so. The phone gets fixed sentences for a failed start, never the provider's own text.
  - **Routes.** `GET /live`, `POST /live/sessions`, audio and still-frame posts, an SSE event stream and `DELETE`, behind the phone-only `live:voice` opt-in. The phone sends whole 40 ms chunks of 16 kHz PCM, up to ten per post, and gets 24 kHz PCM back. A call ends after 15 minutes, or after 60 seconds without audio. A muted or paused phone sends silence, at least every 15 seconds, so a held call isn't ended as idle. See "Live voice on phones, revision 72" in [the Remote API doc](../aiden-remote-api-v1.md).
  - **Changes from the plan.**
    - A call isn't tied to a chat.
    - No feature token was added (the server-feature budget is full). Whether to add one is an open owner decision; see [Open questions](#open-questions-for-the-owner).
    - The kill switch, the Settings Aiden Live switch and the absence of an approved Live model each keep `live:voice` unadvertised or `GET /live` unavailable.
    - There's no LAN or relay latency measurement yet. The 40 ms chunks batched into posts of up to 400 ms are the first guess.
  - **Phone.** Home's composer shows a waveform Live button in Send's place while the field is empty (the concept's trailing dark waveform slot), only while the computer picked on Home is connected and offers `live:voice` (another computer's Live never stands in for it). Tapping it opens a full-screen call with Aiden, not a Bot: Aiden's avatar rings that follow the speech level, the caption card scrolling inside a capped height so the controls stay on screen, the last two caption lines, Camera (one still from the camera, when the computer allows it), Mute and End. `AidenLiveVoiceAudioEngine` records and plays through `AVAudioEngine` with voice processing. It pauses for a phone call or Siri, and it ends the call when the app goes to the background. VoiceOver announces a pause, a resume and the end of a call.
  - **Android** decodes the contract only.
  - **Demo.** `-AidenDemoLiveVoice` offers calls on the demo Macs with simulated levels and captions, and opens no microphone.

### Workspace artifacts

- **Server batch (+1 revision).** It needs two routes, both scoped to a workspace the device can read and both capped in size:
  - `GET /workspaces/{id}/artifacts` lists the artifacts by id, title, kind and update time. It never returns a path.
  - A content route returns one artifact's self-contained HTML.
- **Phone rendering.** The phone shows the HTML in a `WKWebView` that is locked down:
  - It uses a non-persistent data store.
  - It has no network access, enforced by a content rule list that blocks every load except the document itself.
  - It never runs `file://` loads or app bridges.
  - Links go out to the system browser only after the person confirms.
- **Snapshots.** Inline chat visuals keep using their snapshots (`chat-visuals-v1`). The artifact list is for opening an artifact in full.
- **Before building.** The design pass confirms which desktop store backs workspace artifacts (`main/services/generative-ui-artifact-store.ts` or the design-mode artifacts) and how `aiden serve` answers.
- **iOS built 2026-11-29.** `AidenWorkspaceArtifactsModel` asks only a revision-71 desktop with `workspace:read`, and drops an older read's answer. A failed refresh keeps the list on screen. The viewer gets the page drawn for the phone's look and theme, and shows the last copy for that look if the computer drops off, but never for a page that is gone. Android has not been built yet.

## Open questions for the owner

The owner answered several of these on 2026-11-24; see [Owner decisions](#owner-decisions-2026-11-24). Each question has a recommendation, so work can proceed unless the owner says otherwise. The full lists are at the end of each track report.

**Shell and navigation**
1. **Tabs.** Historical proposal: Chats · Bots · Workspaces · Inbox, with Search and Settings in the drawer. *Recommended yes* (loses the iOS 26 search-tab affordance). **Superseded 2026-11-27 (owner, shipped in `#934`):** three tabs (**Chats · Bots · Workspaces**), with Inbox folded into Chats as an **All / Inbox** filter.
2. **Dock.** Keep the system Liquid Glass tab bar, which keeps the iPad sidebar and the Duo rail, or build the concept's icon-only dock? *Recommended the system bar.* **Answered 2026-11-25:** the concept's dock at compact width and the system sidebar at regular width; see [Owner decisions](#owner-decisions-2026-11-24).
3. **Greeting name.** The API forbids usernames (`docs/aiden-remote-api-v1.md:128`). *Recommend an optional, device-local "Call me…" setting, also offered in onboarding, with a nameless greeting by default.*
4. **Inline approvals in Inbox.** Option A: fetch approvals for the visible rows, iOS-only. Option B: a summary field, which bumps the revision. *Recommend A first.*
5. **Android.** Does the new IA go to Android now, later or never? *Recommend later. Android gets contract work, copy changes and 08 now.*

**Composer and voice**

6. **Agent slider.** The plans index says the owner is building the phone slider by hand (`docs/plans/README.md:91`). Should this plan schedule the slider, or only reserve the chip slot? *Recommend reserving the slot and planning the server batch only.*
7. **Voice.** Turn-based voice for v1 (dictate, send, Read Aloud), or true Gemini Live through the Mac (XL)? Can the screen-share button go? *Recommend turn-based v1 and dropping screen share.*
8. **Hold to talk.** On release, keep the words in the field or send them? *Recommend keeping them in the field.*

**Open, 2026-11-27: Live voice feature token.** Revision 72 shipped `live:voice` as a phone opt-in that the host lists in `serverCapabilities`, with no `/server` feature token, because the server-feature budget is full. Should a token be added, freeing a slot, so a client can tell from `/server` alone? *Recommend leaving it out until the budget is reworked.* This is the owner's call.

**Bots**

9. **Done on Bot tiles.** This needs `lastTurnEnd`, a revision bump. *Recommend yes, in the Bots batch.*
10. **Profile editing.** Should it move to ••• → Edit Bot, with the profile as a pushed page? *Recommend yes.*
11. **Meet your Bot copy.** New Bots get Full Access, so the copy must say so. Alternatively, the hatch could offer an access choice. *Recommend honest copy, with no new step.*
12. **Forget all.** Rename it on all three platforms. *Recommend yes; this is Phase 0.*

**Workspaces and devices**

13. **Mode picker.** Option A: Full / Ask / None tiers, UI-only. Option B: a per-workspace approval mode, which bumps the revision. *Recommend A.*
14. **Terminal tile.** *Recommend dropping it.*
15. **"Run on" sheet.** Does it set the default computer, or only where the next piece of work runs? *Recommend the default, with the copy "where new work starts".*
16. **Waking a computer.** A remote keep-awake switch, which bumps the revision, or Wake-on-LAN? *Recommend the switch only.*

**Settings and Aurora**

17. **Accent override.** iOS-only, or parity with Android and desktop? Also: how many app icon variants, and in which sprite tints? *Recommend iOS-only first.*
18. **"This month" on Usage.** *Recommend the host's local calendar month.*
19. **Aurora default.** Subtle or Off? *Recommend Subtle, on the Home root only.*
20. **Aurora priority.** Does Failed outrank Needs you? *Recommend Needs you first.*
21. **Aurora with Reduce Transparency or VoiceOver.** *Recommend a dimmed, still gradient rather than hiding it.*
22. **Working blue.** *Recommend a per-preset `activity` token. Monochrome stays grey.*
