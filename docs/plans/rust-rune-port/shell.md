# Rust/Rune port spec: app shell, windows and navigation

> Revised 2026-12-05 by the plan review. Where this spec and the master plan disagree, the master plan wins; see its section 13 (Review dispositions).

Status: draft for v0.1 (planner-shell, 2026-12-05). Part of the master plan
[`../rust-rune-port-plan.md`](../rust-rune-port-plan.md).

This spec covers the process lifecycle, the main window and its chrome, the
secondary windows (Quick Chat, dictation pill, Bot bubble overlays, the visual
viewer, design widening), menus, the command/keybinding catalog and keyboard
dispatch, window state restore, Dock/taskbar, in-app routing and history, and
the sidebar (chat rows, workspace groups, Recent, Inbox, Organize). Sibling
specs own the rest:

| Concern | Owner spec |
| --- | --- |
| Token values (colors, radii, type scale, motion curves, glass), `aiden-theme` | `design.md` |
| Chat pane, transcript, composer, the chat top bar contents (`renderer/components/chat-top-bar.tsx`) | `transcript.md` |
| Settings route, onboarding | `settings.md` |
| Config/chat stores, `DataStore`, preference persistence engine | `storage.md` |
| Agent runtime, run activity, approvals | `agent-runtime.md` |
| Paired hosts, Remote API, remote chat routes' content | `remote.md` |

Line references are to this worktree at `bdb4b26c6`. Rune references are to the
local checkout `~/.cargo/git/checkouts/rune-c9b805e9ed8a3730/0d2cad2` (see Risk R1:
it is **not** the pinned rev).

---

## 1. Inventory

### 1.1 Process and app lifecycle (backend)

| Surface / capability | Behaviour | Source |
| --- | --- | --- |
| `--version` fast path | Prints app version and exits before anything else. | `main/bootstrap.ts:19-21`, `main/desktop-cli-core.ts` |
| Runtime profile | `production` vs `development`; `AIDEN_RUNTIME_PROFILE`, `AIDEN_CONFIG_DIR`, `AIDEN_DEV_GLOBAL_SHORTCUTS`; picks userData, logs, crash dumps paths. | `main/runtime-profile-core.ts:3-55`, `main/runtime-profile.ts`, `main/runtime-mode-core.ts` |
| Diagnostics bootstrap | Diagnostic journal (`aiden.log` / `aiden-dev.log`), health file, crash-dump pruning, subagent runtime journal; fatal-only mode when `AIDEN_DISABLE_PRODUCTION_DIAGNOSTICS=1`. | `main/bootstrap.ts:22-41` |
| Startup admission | Renderer invokes are held until startup reconciliation finishes; the window starts loading in parallel. | `main/bootstrap.ts:59-62`, `main/services/startup-ipc-admission.ts`, `main/index.ts:2875-2898` |
| Single instance | `requestSingleInstanceLock`; a second launch quits and the first shows its main window. | `main/index.ts:338`, `:2577-2578`, `:2615` |
| macOS keep-alive | Closing the last window does not quit on macOS, nor anywhere while Aiden Remote keeps the app alive. | `main/application-lifecycle-core.ts:1-7`, `main/index.ts:2632-2646` |
| Auxiliary windows | Pill, Quick Chat, bubbles and the snapshot renderer never keep the app open, never get focus as "the app window". | `main/windows/auxiliary-windows.ts`, `main/application-lifecycle-core.ts:14-24`, `main/index.ts:2617-2630` |
| Dock reopen (`activate`) | Re-shows (or recreates) the main window; refreshes Foundation Models status. | `main/index.ts:2648-2651` |
| Guarded close / reload / quit | One lifecycle check at a time; asks renderer close guard (dirty Files editor, Git op, saving), confirms in-flight image requests, saves window state within a 2 s budget, seals Computer Use (quit), then closes. | `main/index.ts:1280-1440`, `:2653-2675`, `main/application-lifecycle-core.ts:26-160` |
| Update install on quit | Install intent survives a renderer veto and retries. | `main/application-lifecycle-core.ts:74-160` |
| Renderer crash recovery | Back-off reload, crash-loop destroy. | `main/index.ts:2010-2095` (N/A in Rune: one process; see §3.9) |
| Linux graphics flags | Chromium Ozone/Vulkan suppression under Wayland. | `main/linux-graphics-flags.ts`, `main/linux-wayland-vulkan-core.ts` (N/A: wgpu backend selection instead) |

### 1.2 Main window

| Surface | Behaviour | Source |
| --- | --- | --- |
| Construction | 1000×700 constructor size, min 390×456, hidden until ready-to-show. macOS: `hiddenInset` title bar, traffic lights at (14, 20), transparent, `vibrancy: "sidebar"` when the active variant has `translucentSidebar`. Linux/other: opaque `#181b21` dark / `#f6f7f9` light; `titleBarStyle: "hidden"` for the "aiden" chrome. | `main/windows/main-window-options.ts:54-94` |
| Window chrome kind | `mac` / `aiden` (Linux, Aiden draws controls) / `system` (compositor title bar); `auto` picks `system` on tiling WMs. | `renderer/shared/window-chrome.ts:5-58` |
| Vibrancy sync | Re-applied when appearance or system dark mode changes. | `main/windows/main-window-options.ts:33-51`, `main/index.ts:2581-2586` |
| Window state restore | `main-window-state.json` v1 {bounds, maximized, fullScreen}; default 1280×800 centred; restore onto display with largest overlap, clamp into work area; maximize/full screen applied at ready-to-show. | `main/services/main-window-state-core.ts`, `main/services/main-window-state.ts`, `main/index.ts:1920-1925`, `:2171-2181` |
| Linux window controls | Minimize / Maximize-Restore / Close drawn at the right of the 52 px top bar, hidden in full screen; `Main menu` (☰) button leads the cluster. | `renderer/components/window-controls.tsx:40-130`, `main/handlers/window-controls.ts`, `renderer/components/ui.tsx:864-892` |
| Link handling | `window.open` and off-origin navigations go to the system browser; loopback subframes refused. | `main/windows/main-window-navigation.ts`, `main/index.ts:2264-2280` |
| Design-mode widening | Widens the window for the design canvas when the display has room. | `main/windows/design-window-core.ts` |

### 1.3 Secondary windows

| Window | Behaviour | Source |
| --- | --- | --- |
| Quick Chat (floating chat starter) | Global `⇧⌘Space`; transparent frameless stage; modes `starter` 624×240, `starter-popover` 624×600, `modal` 572×700 (56 px shadow gutter); placed on the cursor display, bottom-anchored at ~72 % height; hides on blur unless a modal keeps open; "expand" opens the chat in the main window. | `main/windows/quick-chat-window-core.ts:15-158`, `main/windows/quick-chat-window.ts`, `renderer/quick-chat/*` |
| Dictation pill | Frameless, transparent, always-on-top, non-focusable, skip-taskbar pill centred at the bottom of the work area; pre-warmed hidden; `showInactive`. | `main/windows/pill-window.ts`, `main/windows/pill-window-platform.ts`, `renderer/pill/*` |
| Bot bubble overlays | One transparent, click-through overlay per display; heads draggable, mini chat, grow/shrink transitions to and from the main window, rebuild limit 3/min. | `main/windows/bot-bubbles-window*.ts`, `main/windows/bot-bubbles-overlay-*.ts`, `renderer/bot-bubbles/*`, `docs/bot-bubbles.md` |
| Visual viewer | Phone visual viewer HTML page served beside the renderer build. | `renderer/visual-viewer/main.tsx`, `main/windows/window-paths.ts:46-48` |
| Hidden visual snapshot renderer | Offscreen BrowserWindow for transcript visuals. | `main/index.ts` (`disposeVisualSnapshots`) — transcript spec |

### 1.4 Menus, keys, Dock

| Surface | Behaviour | Source |
| --- | --- | --- |
| Application menu | App (macOS), File, Edit, View, Go, Chat, Window, Help. `commandItem` registers its key; `shownItem` shows the key but lets the renderer own it, disabled when the renderer says it can't run. Rebuilt when keybindings or the renderer's available set change. Off entirely when accelerators are disabled. | `main/services/application-menu-core.ts:41-209`, `main/index.ts:2517-2575` |
| Command catalog | 69 command ids with title, description, category, default binding, scope (`global`/`app`/`chat`/`fileEditor`), flags (`allowInEditable`, `allowRepeat`, `requiresCapability`, `paletteWhenAvailable`, `focusArea`). | `renderer/shared/keybindings.ts:10-757` |
| Keybinding overrides | `KeybindingOverridesV1`, normalize, effective bindings, conflict validation, legacy migration, repair, mutations; platform pretty-print and ARIA forms. | `renderer/shared/keybindings.ts:759-1564` |
| Built-in (fixed) keys | F6/⇧F6 areas, sidebar row keys, approval keys, `/`, `↑` history, etc., listed in Settings and ⌘/. | `renderer/shared/built-in-keys.ts` |
| Key dispatch | `resolveCommandForKeyEvent` gates by editable, terminal, modal, palette, repeat, composing, recording, design canvas focus. | `renderer/lib/command-system-core.ts:60-89`, `renderer/lib/command-system.tsx` |
| Global shortcuts | `composer.focus` ⌥⌘Space, `quickChat.toggle` ⇧⌘Space, `dictation.toggle` ⇧⌘D, `assistant.open` ⌥⌘A; registered from settings, transactional, suspended while recording a new key; Linux hold-to-talk. | `main/services/shortcut.ts`, `main/index.ts:3362-3420`, `docs/keyboard.md:96-97` |
| Focus regions | F6/⇧F6 cycle sidebar → chat → composer → panel; ⌘K "Focus sidebar/conversation/side panel" with toasts when absent. | `renderer/lib/focus-regions.ts`, `renderer/components/keyboard-regions.tsx` |
| Layer stack | `modal`/`menu`/`popover`/`sheet`/`panel` tiers; Escape goes to the topmost uncovered layer. | `renderer/lib/layer-stack.ts` |
| Dock / launcher | Dock icon preference; Inbox "Needs you" count as Dock badge (macOS) or Unity count (Linux); `DEV` badge in development. | `main/services/inbox-dock-badge.ts`, `main/index.ts:1827-1832`, `:2828` |
| Tray | None. Aiden has no tray icon (no `Tray` in `main/`). | — |
| Deep links | None registered (no `setAsDefaultProtocolClient` / `open-url`). In-app path opener (`registerAppPathOpener`) delivers `app:navigate` from notifications, Quick Chat "expand", Bot bubbles. Custom schemes (`aiden-attachment://`, `aiden-design://`, generative UI) are webview loaders. | `main/services/app-navigation.ts`, `main/index.ts:2513-2515`, `:2880-2896` |

### 1.5 Routing and history (renderer)

| Route | Title (`staticData.title`) | Notes / source `renderer/main/router.tsx` |
| --- | --- | --- |
| `/` | Aiden Agent | `ChatIndex`: opens the newest chat of the active workspace or a fresh draft (`chat-layout.tsx:210-264`) |
| `/chat/$chatId` | Chat | `beforeLoad` reopens a closed draft; pane not remounted per chat (`:88-104`) |
| `/profile` | Profile | lazy |
| `/scheduled?task=` | Scheduled tasks | task id ≤ 200 chars (`:113-121`) |
| `/bots`, `/bots/$botId`, `/bots/$botId/chat` | Bots / Bot / Bot conversation | gated by `capabilities.bots`, else redirect `/` |
| `/host/$hostId/chat/$chatId`, `/host/$hostId/bots/$botId/chat`, `/host/$hostId/new?workspaceId=` | Remote chat / Remote Bot conversation / New remote chat | remote spec |
| `/images`, `/images/$workflowId` | Images / Image workflow | experimental flag |
| `/design`, `/design/$projectId` | — | retired: redirect `/` |
| `/settings?section=` | Settings | outside the chat shell (no sidebar) |
| not found | — | `EmptyState title="Route not found"` with a 52 px drag band |

History: in-memory (`createMemoryHistory`), with guarded traversal
(`renderer/lib/guarded-history.ts`) and availability from the entry index
(`renderer/lib/history-navigation.ts`). Back/forward buttons and ⌘[ / ⌘]
(`renderer/components/history-nav.tsx`, `renderer/main/root-view.tsx:270-285`).

### 1.6 Shell layout (renderer)

| Surface | Source |
| --- | --- |
| Provider stack and global hosts (palette, ⌘/ dialog, workspace settings dialog, pairing sheet, Bot setup, bubble host, window controls, keyboard regions, assistant dock) | `renderer/main/root-view.tsx:84-892` |
| Global command handlers (settings, bots, scheduled, profile, quick chat, back/forward, terminal, environment, quick view, new chat, new chat in…) | `renderer/main/root-view.tsx:180-440` |
| `SplitView` (sidebar + divider + main + leading cluster) | `renderer/components/ui.tsx:561-924` |
| `Sidebar`, `SidebarFooter`, `SidebarList`, `SidebarListGroup`, `SidebarListItem` | `renderer/components/ui.tsx:926-1096` |
| `ChatLayout` (title reveal, fork summary patch, design scope, terminal drawer slot) | `renderer/main/chat-layout.tsx:46-205` |
| Chat sidebar (workspaces view, recent view, inbox view, search, drafts, delete/rename dialogs, bulk selection, drag reorder, remote hosts) | `renderer/components/chat-sidebar.tsx` (2806 lines) |
| Primary nav (New Agent, New chat in…, Scheduled, Bots, Images) | `renderer/components/sidebar-primary-nav.tsx` |
| Chat row and its status | `renderer/components/sidebar/chat-row.tsx`, `renderer/components/chat-row-status.tsx`, `renderer/shared/chat-row-state.ts` |
| Row group, section header, selection bar, overflow menu | `renderer/components/sidebar/{row-group,section-header,selection-bar,sidebar-overflow-menu}.tsx` |
| Organize menu | `renderer/components/sidebar-organize-menu.tsx` |
| Inbox view and triage | `renderer/components/sidebar/inbox-view.tsx`, `inbox-triage-menu.tsx`, `renderer/lib/sidebar-inbox*.ts`, `renderer/lib/inbox-triage.ts`, `renderer/shared/inbox-state.ts` |
| Sidebar data model | `renderer/lib/sidebar-organization.ts`, `sidebar-workspace-groups.ts`, `sidebar-remote-groups.ts`, `use-sidebar-view.ts`, `sidebar-chat-shortcuts.ts`, `roving-rows.ts`, `chat-row-context.ts` |
| Chat drafts and title reveal | `renderer/lib/chat-draft.ts`, `renderer/lib/chat-title-reveal.ts` |
| Divider resize | `renderer/lib/use-resize-handle.ts`, `renderer/lib/compact-sidebar-focus.ts` |

---

## 2. Exact UX contract

Units: CSS px at 100 % zoom = Rune logical points. Tailwind `N` spacing = `N × 4 px`
(`h-13` = 52, `h-9` = 36, `h-7` = 28, `px-2.5` = 10). Named colors and curves
(`bg-sidebar`, `list-hover`, `ease-emphasized`…) resolve through `aiden-theme`
(design spec); they are cited here by token name, never hard-coded.

### 2.1 Window

- Min content size **390 × 456** (`main/windows/main-window-options.ts:62-63`,
  `main/services/main-window-state-core.ts:23-26`). First launch: **1280 × 800**
  centred on the primary work area (`main-window-state-core.ts:18-21`, `:85-124`).
- Restore rules = `restoredMainWindowBounds` exactly: largest-overlap work area,
  fallback primary; width/height clamp to `[min(min, workArea), workArea]`; x/y clamp
  into the work area; bounds rejected when not finite, `|x|,|y| > 1e6`, size
  `> 16384` or below min (`main-window-state-core.ts:39-61`). Maximized/full screen
  restored on first show; normal bounds survive maximize/full-screen/minimize
  (`trackMainWindowState`, `:139-185`).
- macOS: full-size content, traffic lights' top-left at **(14, 20)**
  (`main-window-options.ts:84-86`), drag only from drag regions, sidebar vibrancy
  when `translucentSidebar` (light/dark variant), else opaque.
- Linux `aiden` chrome: no system title bar; window controls cluster fixed at top-right,
  `h-13`, `gap-1 pl-1 pr-3`, a 1×16 separator before it, three 28 px bar buttons
  labelled **Minimize**, **Maximize**/**Restore**, **Close**; hidden in full screen
  (`renderer/components/window-controls.tsx:40-130`). Leading **Main menu** button
  (`aria-label="Main menu"`, opens the app menu under the button +4 px; failure toast
  "Aiden couldn't open the menu.") (`ui.tsx:864-892`).
- Window is shown only after the first frame is ready (no white flash) — Rune `visible:false` + show on first presented frame.

### 2.2 Shell geometry (`SplitView`, `ui.tsx:616-861`)

| Element | Contract |
| --- | --- |
| Top band | 52 px (`h-13`), a window-drag region across the sidebar header and every top bar (`.drag-region`, `styles.css:931-938`); buttons/inputs inside are not drag. |
| Leading cluster | Absolute at top 0, height 52, left **90** on macOS / **12** elsewhere (`renderer/lib/window-chrome.ts:21-23`), `gap-0.5`, z above content. Order: [Main menu (Linux aiden)] → sidebar toggle → Go back → Go forward. Stays put whether the sidebar is open or collapsed. |
| Sidebar toggle | 28×28 `bar` button, `PanelLeft` 16 px, `aria-label` "Hide sidebar"/"Show sidebar", `aria-pressed` = open, tooltip `Toggle sidebar (⌘B)`; pressed state draws no fill (`ui.tsx:894-922`). |
| History buttons | 28×28 `bar`, `ArrowLeft`/`ArrowRight`, labels "Go back"/"Go forward", tooltip `Go back (⌘[)`; unavailable = `aria-disabled` + opacity 45 %, keeps focus (`history-nav.tsx:17-84`). |
| Collapsed header inset | `leadingClusterOffset + (aiden ? 30 : 0) + 88 + 12` → 190 mac / 112 system / 142 aiden (`window-chrome.ts:25-36`). Every full-width header pads left by this while collapsed. |
| Sidebar width | default **272**, min **236**, max **340** (`chat-layout.tsx:172`); persisted as `aiden-agent.sidebar-width`, collapsed as `aiden-agent.sidebar-collapsed` ("1"/"0") (`ui.tsx:623-641`). Out-of-range saved width → default. |
| Collapse motion | sidebar `width` and `opacity` over **300 ms** `ease-emphasized` (`cubic-bezier(0.22,1,0.36,1)`); the reserved spacer animates width with it; none under reduced motion (`ui.tsx:796-816`). Collapsed: width 0, opacity 0, `inert`, no pointer events. |
| Divider | 7 px hit strip, `-3px` margins, 1 px `separator` line at x=3; hover line `primary/20`; keyboard focus line 2 px `focus-ring`; `aria-label="Resize sidebar"`, hidden when collapsed/compact/modal (`ui.tsx:822-830`). Keys: ←/→ 16 px, ⇧ 40 px, Home/End min/max, ↩ collapses and focus moves to the toggle (`use-resize-handle.ts:10-11`, `ui.tsx:676-694`). |
| Compact mode | viewport **< 700 px**: auto-collapse on entering; opening slides the sidebar **over** content at `min(width, viewport − 56)`, `shadow-dialog`, z 30, with a full-window `bg-scrim` + 1 px backdrop blur button "Close sidebar"; Esc closes; Tab is trapped in sidebar + leading cluster; first control focused when opened by the user; focus restored on close (`ui.tsx:646-780`, `renderer/lib/compact-sidebar-focus.ts`). |
| Main | `bg-background`, `inert` while the compact sidebar is open. |

### 2.3 Sidebar (`ui.tsx:926-1096`, `chat-sidebar.tsx:2207-2640`)

- Surface `glass-surface` (glass fill + 12 px backdrop blur, saturate 1.2, `styles.css:1223-1227`) over `bg-sidebar`; `data-focus-region="sidebar"`.
- Header: 52 px drag band, `px-3`, actions right-aligned.
- Search: `px-3 pb-3`; field 32 px tall, pill radius, `bg-input` → hover `control/70` → focus `control`, `px-2.5`, `Search` 16 px `tertiary`, placeholder & label **"Search chats…"**; Esc with text clears and blurs.
- Scroll list: top/bottom edge masks while scrolled (`data-scroll-top/bottom`, threshold 2 px).
- Primary nav (`sidebar-primary-nav.tsx`): `px-2.5 pb-2 gap-0.5`; rows **New Agent** (`SquarePen`) with a hover/focus-only 28 px chevron **"New chat in…"** (`aria-haspopup="dialog"`), **Scheduled** (`Clock3`), **Bots** (Bot icon, when `capabilities.bots`; not selected while the open Bot shows in Inbox), **Images** (only with the experimental flag).
- `SidebarListItem`: min-height **36**, `gap-2.5`, radius `control` (12), `px-2.5 py-1.5`, `text-regular` (UI font size, default 14, line +6), icon 18 px `secondary`; hover `list-hover`; pressed/focus-visible/selected `list-selection`; background transition `--motion-duration` (200 ms) `ease-standard` (`cubic-bezier(0.16,1,0.3,1)`); trailing slot hidden when empty; `aria-current="page"` when selected.
- `SidebarList`: `px-2.5 pb-3`. `SidebarListGroup`: `mt-5` (not first), title `mb-1.5 px-2.5 text-small-strong font-medium tertiary`.
- Section header (`section-header.tsx`): label, optional tabular `quaternary` count, optional chip, trailing actions; collapsible variant with 14 px chevrons.
- Workspaces view: header **"Workspaces"** + Organize (`aria-label="Organize sidebar"`) + **Add workspace** (`FolderPlus`) menu with **"Open folder as workspace…"**, **"New empty workspace"**. Each workspace is a `RowGroup`: chevron + `Folder` (or `MessageCircle` for the no-workspace group), `aria-label` "Expand/Collapse {name}", up to **4** chats while collapsed-preview (`COLLAPSED_WORKSPACE_CHAT_LIMIT`, `chat-sidebar.tsx:208`), **"Show {n} more"**, trailing **New chat** (`aria-label` "New chat in {name}" / "New chat without a workspace") and ••• (New chat, Workspace settings…, Open latest chat, Show in file manager, Delete worktree…, Remove…, Move up/down when sort is Manual). Search expands every group. Drag to reorder only under Manual sort; 2 px `accent` drop line.
- Recent view: day sections "Recent" (today), "Yesterday", month names this year, "Older" (`sidebar-organization.ts:161-175`).
- Organize menu (`sidebar-organize-menu.tsx:70-155`): **View** = Workspaces / Recent / Inbox (+ "Beta" chip, `aria-label="Inbox (Beta)"`); **Sort chats** = Last activity / Created; **Sort workspaces** = Last activity / Created / Manual; **Computers** and **Group across computers** only with paired hosts.
- Preferences `aiden-agent.sidebar.v1` (`use-sidebar-view.ts:15`), defaults `view=projects, chatSort=last_activity, projectSort=last_activity, machineFilter=all, projectGrouping=separate, workingShelfCollapsed=false, dockBadge=true`, caps 500 order keys / 200 expansions (`sidebar-organization.ts:380-494`). Changes broadcast to other windows.
- Chat row (`chat-row.tsx`): indented rows `pl-8`; title truncates; fork rows prefix a 14 px `GitFork`, "started by chat" rows a `MessagesSquare`; trailing: ⌘-number hint (`kbd`, min 20×32, pill, `bg-control`, `text-mini`, `tertiary`) only while the modifier is held ≥ **500 ms** (`sidebar-chat-shortcuts.ts:3-4`), context glyphs, remote marker, status. ••• button 28 px at `right-1.5`, appears on hover/focus/open, fades the trailing slot out, row reserves `pr-10` while it shows; `aria-label "More for {title}"`. Same actions in the right-click context menu; ⇧F10 / Menu key opens it.
- Status (`chat-row-status.tsx`): `needs_approval` → warning pill `ShieldAlert` + "Approve" (label "Needs approval"); `needs_input` → accent pill `MessageCircleQuestion` + "Reply" ("Needs input"); `working` → 14 px `helix-twist` activity mark ("Working"); unread failed → red pill `CircleAlert` "Failed" (title "The last run failed"); unread → 8 px accent dot (label "Unread", title "New reply"). Pills 20 px tall, `px-1.5`, `text-mini font-medium`. The open chat never shows unread. Precedence `chatRowState` (`chat-row-state.ts:26-31`).
- Chat menu: **Rename** (pencil), **Rename with Apple** (Apple FM only; "Checking…"/"Unavailable"), separator, **Delete** (trash, red) (`chat-sidebar.tsx:1769-1812`).
- Draft row: italic **"New chat"** under its workspace (`chat-sidebar.tsx:1608`).
- Empty / loading / error: **"Loading chats…"** / "Reading workspace history."; **"Chats couldn’t load"** / "Retry before starting a chat from an empty workspace." + **Retry** row (`role="alert"`); **"No workspaces yet"** / "Add a folder or create an empty workspace to begin."; **"No matches"** / "Try a different search."; **"No chats yet"** row (disabled, `pl-9`) (`chat-sidebar.tsx:2075`, `:2305-2350`).
- Footer (`chat-sidebar.tsx:2234-2268`): 40 px gradient fade from `sidebar` above; update-ready banner; **Profile** (`UserRound`), **Settings** (`Settings`) + Remote connection popover; both disabled with tooltip = settings-blocked reason.
- Selection: ⌘/Ctrl-click toggles, Shift-click range, ⇧↑/⇧↓; selection bar at ≥ 2: `"{n} selected"`, **Delete** (Trash2), **Clear selection** (X, Esc) (`selection-bar.tsx`). Bulk dialog **"Delete {n} chats?"**.
- Dialogs: **"Rename chat"** / "Choose the name shown for this conversation in the sidebar." / placeholder "Chat name" / **Save**; **"Delete this chat?"** / "“{title}” and its messages will be permanently removed." / destructive **Delete**, focus returns to the row (`chat-sidebar.tsx:2660-2722`).
- Generated title reveal: old title fades out, new title reveals (`CHAT_TITLE_FADE_OUT_MS`, `CHAT_TITLE_REVEAL_DURATION_MS`, `renderer/lib/chat-title-reveal.ts`; `chat-layout.tsx:118-147`).

### 2.4 Keyboard and focus (normative: `docs/keyboard.md`)

- Every default binding in `COMMANDS` (69 ids) and every built-in key in `BUILT_IN_KEYS` is part of the contract, including platform mapping (`⌘`→Ctrl, `Control`→Super off macOS; `keybindings.ts:885-1070`), conflict rules (`commandScopesOverlap`, `validateEffectiveBindings`), the "new key never steals a saved key" migration, and dispatch gating (`command-system-core.ts:60-89`).
- Sidebar list is one Tab stop (roving tabindex), ↑/↓ rows, Home/End, ←/→ folders (RTL-swapped), typeahead after keyboard movement with a **500 ms** buffer (`roving-rows.ts:31`); deleting the focused row moves focus to its successor or predecessor.
- F6/⇧F6 cycle visible regions; nothing while a menu or dialog is open (`focus-regions.ts:98-130`). Toasts: "Show the sidebar first (⌘B).", "There’s no conversation on this page.", "No side panel is open." (`keyboard-regions.tsx:13-23`).
- Navigation guards block route changes with toasts: "Wait for the current Git operation to finish before leaving the chat." / "Wait for the open file to finish saving before leaving the chat." / "Save or discard the open file's edits before leaving the chat." (`root-view.tsx:117-123`).
- Escape goes to the topmost uncovered layer, tiers panel < sheet < menu/popover/modal (`layer-stack.ts:9-60`).
- Non-text focus always visible (AGENTS.md); focus-visible styles: rows → `list-selection` fill, divider → 2 px focus ring.

### 2.5 Menus (macOS bar; Linux popup via ☰)

Item labels, order, separators and key visibility exactly as
`applicationMenuTemplate` (`application-menu-core.ts:41-209`): App menu (About,
Check for Updates…, Command Palette…, Settings…, Services, Hide…, Quit); File (New
Chat, New Chat in…, Open Folder…, Open Workspace in Preferred Editor, Close /
Settings… + Quit off macOS); Edit (role); View (Toggle Sidebar, Toggle Terminal,
Toggle Environment, Focus Sidebar/Conversation/Side Panel, Reload ⌘R, Force Reload
⇧⌘R, Developer Tools, zoom, full screen); Go (Back, Forward, Previous Chat, Next
Chat, Search Chats…, Bots, Open a Bot…, Scheduled, Profile); Chat (Change Model…,
Attach Files…, Find in Chat, Stop Reply, Rename…, Duplicate, Fork…, Compact,
Export, Copy Last Reply, Chat Details, Change Folder Access, Delete…); Window
(role); Help (Keyboard Shortcuts; off macOS also Command Palette…, About).
"Shown" items ignore a press that `firedByShortcut` (modifier held) so the in-app
dispatcher owns the key (`application-menu-core.ts:28-31`, `:70-79`). In Rune,
**Reload/Force Reload/Toggle DevTools** have no meaning: Reload maps to "rebuild
view state from stores" (open question Q3), DevTools to Rune's inspector in dev
builds only.

The desktop app runs every command of the catalog; a command that cannot run now is
off in the menu and, when it belongs to what is on screen (`paletteWhenAvailable`),
absent from the palette. `menu::follow_commands` rebuilds the native menu when that
set changes, as `app:setMenuCommands` does. Attach Files, Stop Reply and Find in Chat
(`commands/conversation.rs`) act on the message box and find bar on screen: a workspace
chat, a chat on a paired computer, or a Bot's chat here or there. While the sidebar
shows the Bot list, Previous Chat, Next Chat and ⌘1–⌘9 go through the Bots. The Linux
popup fills in the Edit and Window roles itself; its About opens Settings' About page.
Actual Size, Zoom In and Zoom Out
(`window_state/zoom.rs`) draw the main window through `rune::Cx::zoom` in Chromium's steps
(half a level, 1.2 per level, 25% to 500%). The level is `aiden-agent.window-zoom-level`
in `rust-ui-state.json`; before the first change it is the one Electron keeps for its
main window in the profile's `Preferences`, which is only read. A picture, a diagram
or a page of the browser tab that has the keyboard zooms itself.

### 2.6 Motion summary

| Motion | Duration / curve | Source |
| --- | --- | --- |
| Sidebar collapse/expand, spacer | 300 ms `ease-emphasized` | `ui.tsx:798`, `:814` |
| Row hover/selection fill, search field, ••• fade | `--motion-duration` 200 ms `ease-standard` | `ui.tsx:1075`, `chat-row.tsx:143` |
| Compact scrim fade | 200 ms `ease-standard` | `ui.tsx:791` |
| Reduced motion | all durations 0 (`styles.css:615-618`) | |

Rune's default enter/exit springs (`el/motion.rs:212-234`) must **not** leak into
shell surfaces: every animated shell element sets `transition_motion(Curve::tween(d, Easing::cubic(..)), …)`
from `aiden-theme` motion tokens, and instant commits are used where React would not animate.

---

## 3. Rust/Rune design

### 3.1 Crates

| Crate | Kind | Responsibility |
| --- | --- | --- |
| `aiden-keymap` | headless, `#![forbid(unsafe_code)]`, no Rune | Command catalog (`CommandId` enum, `COMMANDS`), accelerators (normalize, pretty per platform, ARIA, from key event), overrides v1 + migration + repair + mutation + validation, built-in keys, dispatch gate (`resolve_command_for_key_event`), palette filter, menu **model** (`MenuNode` tree from `application_menu_template`), sidebar ⌘-number assignment. 1:1 with `keybindings.ts`, `built-in-keys.ts`, `command-system-core.ts`, `application-menu-core.ts`, `sidebar-chat-shortcuts.ts`. |
| `aiden-shell-core` | headless, `#![forbid(unsafe_code)]`, no Rune | `Route` + parser/serializer + titles; `History` (memory history + guarded traversal); `WindowState` (normalize/restore/track); `WindowChrome` resolution; lifecycle decisions (`should_quit_after_all_windows_close`, `LifecycleCheck`, `UpdateInstallIntent`, close/quit state machine); `StartupGate` (startup admission); focus-region cycle; layer stack; sidebar organization (`organize_sidebar`, `visible_project_chats`, project order moves, preferences parse/serialize), chat row state, workspace/remote groups, chat drafts registry, title reveal timing, Quick Chat geometry + mode machine, pill/bubble geometry (later milestones). |
| `aiden-shell` | Rune UI (`rune`, `opencode-kernel`-style registries in-tree) | `SplitView`, `Sidebar*` primitives, `ChatRow`, `RowGroup`, `SectionHeader`, `SelectionBar`, overflow/context menus, primary nav, history buttons, Linux window controls, leading cluster, compact sheet, divider, roving rows, typeahead, focus regions binding, key dispatch adapter (Rune `KeyEvent` → `KeyboardEventLike`), native menubar installer (`MenuNode` → `rune::MenuItem`), dialogs for rename/delete. Depends on `aiden-theme` (design spec) for every token. |
| `aiden-desktop` (`rust/apps/aiden-desktop`) | binary + lib | `AppSpec`, window specs (main, later quick-chat/pill/bubbles), single instance, global shortcuts, Dock badge, lifecycle hooks, `--snap` scenes, wiring to backend services owned by other specs. |

Workspace placement: `rust/crates/aiden-keymap`, `rust/crates/aiden-shell-core`,
`rust/crates/aiden-shell`, `rust/apps/aiden-desktop`. The root `rust/Cargo.toml`
copies opencode-rune's `rune` dependency line and the `[patch.crates-io]` block
(wgpu-hal, winit, sctk-adwaita, accesskit_windows, accesskit_macos, parley_engine,
naga, accesskit_atspi_common, all at rev `15041b21d7f9728c9c9284be4871d6c0924f11b9`)
verbatim (`/Users/sambitbiswas/projects/opp/opencode-rune/Cargo.toml:91-140`);
the shell needs `rune` with `accessibility`, `dbus`, `metal-backend`, `svg`.

### 3.2 `aiden-keymap` key types

```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum CommandId { ComposerFocus, QuickChatToggle, /* … 69 variants, same order as COMMAND_IDS */ }
impl CommandId { pub const ALL: [CommandId; 69]; pub fn as_str(self) -> &'static str; pub fn parse(s: &str) -> Option<Self>; }

pub enum CommandScope { Global, App, Chat, FileEditor }
pub enum CommandCategory { Aiden, Chat, Navigate, Tools, Settings }
pub struct CommandDefinition { pub id: CommandId, pub title: &'static str, pub description: &'static str,
  pub category: CommandCategory, pub keywords: &'static [&'static str], pub default_binding: Option<&'static str>,
  pub default_enabled: bool, pub scope: CommandScope, pub global: bool, pub allow_in_editable: bool,
  pub allow_repeat: bool, pub native_menu: bool, pub requires_capability: Option<CommandCapability>,
  pub palette_when_available: bool, pub focus_area: Option<FocusArea>, pub show_in_palette: bool, pub show_in_settings: bool }
pub static COMMANDS: &[CommandDefinition];

pub struct Accelerator(String);            // canonical "Command+Shift+K" form; normalize_accelerator()
pub enum KeyboardPlatform { Darwin, Linux, Other }
pub struct KeyboardEventLike { pub key: String, pub code: String, pub meta: bool, pub ctrl: bool, pub alt: bool, pub shift: bool }
pub struct KeybindingOverridesV1 { pub version: u8, pub bindings: BTreeMap<CommandId, KeybindingOverride> }
pub fn effective_bindings(o: &KeybindingOverridesV1) -> BTreeMap<CommandId, Option<Accelerator>>;
pub fn apply_keybinding_mutation(o: &KeybindingOverridesV1, m: KeybindingMutation) -> Result<KeybindingOverridesV1, KeybindingValidationError>;
pub fn resolve_command_for_key_event(ev: &KeyboardEventLike, b: &Bindings, cx: &CommandDispatchContext, p: KeyboardPlatform) -> Option<CommandId>;
pub enum MenuNode { Command { label: &'static str, id: CommandId, mode: MenuItemMode /* Registered|Shown */, enabled: bool, accel: Option<String> },
  Role(MenuRole), Separator, Submenu { label: String, items: Vec<MenuNode> }, Action { label, accel, action: MenuAction } }
pub fn application_menu_template(platform, app_name, bindings, available: Option<&BTreeSet<CommandId>>) -> Vec<MenuNode>;
```

Persisted JSON keeps the TS string ids so settings files round-trip with the
Electron app (`serde(rename = "chat.newIn")` per variant).

### 3.3 `aiden-shell-core` state machines

**Route** (`route.rs`)

```rust
pub enum Route { Index, Chat { chat_id: ChatId }, Profile, Scheduled { task: Option<String> },
  Bots, Bot { bot_id: BotId, search: BotPageSearch }, BotChat { bot_id: BotId },
  HostChat { host_id: HostId, chat_id: String }, HostBotChat { host_id: HostId, bot_id: String },
  HostNew { host_id: HostId, workspace_id: Option<String> }, Images { view: ImagesView },
  ImagesWorkflow { workflow_id: String }, Settings { section: Option<SettingsSection> }, NotFound { path: String } }
impl Route { pub fn parse(path_and_query: &str) -> Route; pub fn href(&self) -> String; pub fn title(&self) -> &'static str;
  pub fn in_chat_shell(&self) -> bool /* false only for Settings */; }
```
`/design*` parses to `Index` (retired redirect). Capability-gated routes resolve
through `resolve(route, &AppCapabilities) -> Route` (Bots off → `Index`).

**History** (mirrors TanStack memory history + `guarded-history.ts`; opencode-rune
`shell/nav/history.rs` is the structural model)

```rust
pub struct History { entries: Vec<Route>, index: usize }
pub enum NavigateMode { Push, Replace }
pub enum Traverse { Back, Forward }
impl History {
  pub fn navigate(&mut self, to: Route, mode: NavigateMode);           // push drops forward entries
  pub fn traverse(&mut self, dir: Traverse, guard: &dyn NavigationGuard) -> Result<&Route, Blocked>;
  pub fn availability(&self) -> (bool /*back*/, bool /*forward*/);       // historyNavigationAvailability
}
pub trait NavigationGuard { fn blocked_reason(&self) -> Option<&'static str>; } // git busy / saving / dirty copy
```

**Sidebar split** (`split.rs`): `SplitState { collapsed, width, viewport_width,
content_modal_open }` with derived `compact = viewport < 700`,
`compact_open`, `rendered_width`, `reserved_width`; events `Toggle`, `SetCollapsed`,
`Resize(px)`, `Commit(px)`, `Viewport(w)`, `Escape`; effects `PersistCollapsed`,
`PersistWidth`, `FocusToggle`, `FocusFirstControl`, `RestoreFocus`. The focus-intent
rules port `compactSidebarAutoFocusIntent` (`renderer/lib/compact-sidebar-focus.ts`).

**Window state** (`window_state.rs`): `MainWindowState { version: 1, bounds:
Option<WindowBounds>, maximized, full_screen }`, `normalize`, `restored_bounds(saved,
work_areas)`, and a `Tracker` fed by `rune::WindowPlacement` (`window/spec.rs:1131-1150`)
reproducing `trackMainWindowState` (keep normal bounds while maximized/full screen,
ignore minimized captures, take normal bounds at maximize completion). File name
and JSON shape stay `main-window-state.json` v1 so a user's Electron state carries
over (storage spec decides the directory).

**Lifecycle** (`lifecycle.rs`): `LifecycleCheck { in_flight }` + `try_begin/release/after_release`;
`CloseFlow` states `Idle → Asking(ImageRequests) → Guard(Close|Quit) → PersistingState(deadline 2 s)
→ SealingComputerUse(quit only) → Done | Declined(reason)`. Pure decisions
(`should_quit_after_all_windows_close(platform, remote_keep_alive)`,
`should_release_auxiliary_windows`) port 1:1.

**StartupGate** (`startup_gate.rs`): replaces IPC admission. The view may render from
cached stores immediately; backend commands submitted before `reconciled()` queue
and run in order after it; a failed reconciliation fails them with the same error.

**Layer stack** (`layers.rs`): `LayerKind { Modal, Menu, Popover, Sheet, Panel }`,
tier rule and `is_top`; Escape routing. Mirrors opencode-kernel `OverlayStack`/
`OverlayDispatcher` (`crates/opencode-kernel/src/overlay/dispatcher.rs`) but keeps
Aiden's tier semantics (tested by `layer-stack.test.tsx`).

**Focus regions** (`focus.rs`): `FocusRegion { Sidebar, Chat, Composer, Panel }`,
`cycle(current, visible, backwards) -> Option<FocusRegion>`.

**Sidebar model** (`sidebar/`): `organize_sidebar`, `visible_project_chats`,
`latest_project_chat`, `displayed_sidebar_chats`, `move_project_key(_to)`,
`SidebarPreferences` (parse/serialize with caps and legacy migration),
`chat_row_state`, `is_chat_unread`, workspace and remote grouping, chat draft
registry (`createChatDraft`, `findReusableChatDraft`, `discardChatDraft`,
`reopenClosedChatDraft`), `RowSelection` (toggle / range / clear).

### 3.4 `aiden-shell` view composition (Rune primitives, verified)

| Aiden element | Rune mapping | Verified at (rune checkout `crates/rune/src`) |
| --- | --- | --- |
| App + main window | `rune::App::new(AppSpec::new(title, (1280.0, 800.0), init, view))`; `.titlebar(Titlebar::new(52.0).traffic_lights(14.0, 20.0))`; `.chrome(Chrome { full_size_content: true, traffic_lights: Some((14.0, 20.0)), drag_regions: true })` | `app.rs:365-380`, `window/titlebar.rs:32-67`, `tooling.rs:67-87`; opencode-rune `apps/desktop/src/lib.rs:252-258` |
| Min size, hidden-until-ready, maximized/full screen restore | `WindowOptions { min_size: Some((390.0, 456.0)), visible: false, position, physical_size, .. }`, `.maximized(..)`, `.full_screen(..)` | `window/spec.rs:169-207`, `:811-814` |
| Window placement read/save | `rune::WindowPlacement` from the window handle at close/quit | `window/spec.rs:1131-1150`; opencode-rune `workspace/windows/placement.rs` |
| Drag band | `el().window_drag()` on the 52 px header strips | `el/layout.rs:712` |
| macOS sidebar vibrancy | `el().system_material(SystemMaterial::Sidebar)` on the sidebar when `translucentSidebar`, else opaque fill | `el/backdrop.rs:71`, `system_material/mod.rs:28-40` |
| `glass-surface` blur | `el().backdrop_blur(12.0).fill(glass_fill)` (no saturate: see R4) | `el/backdrop.rs` (`backdrop_blur`) |
| Linux "aiden" chrome | `Titlebar::new(52.0).controls(false)` (keeps resize edges where the backend can) + Aiden-drawn controls calling `Tx::minimize`, `Tx::toggle_maximized`, `Tx::close_window` | `window/titlebar.rs:58-66`, `el/tx.rs:468-535` |
| Keyboard | `AppSpec.on_key` global dispatcher → `aiden_keymap::resolve_command_for_key_event`; per-element `.on_key` / `.on_key_preview`; `.focusable(true)` rows; `App::tab_visits_controls(true)` | `el/focus.rs:132-191`; opencode-rune `lib.rs:247` |
| Native menu bar | `rune::MenuItem::new/submenu/separator().key_equivalent(..).enabled(..)`, `AppHandle::set_menu` on keymap/availability change | `native_menu/mod.rs:121-240`, `:461` |
| Linux ☰ menu | `Tx::popup_menu(PopupMenu, anchor, on_pick)` | `popup_menu/mod.rs:400-420` |
| Row/overflow/context menus, dialogs, tooltips | Rune-drawn overlays (not native menus) to match Radix styling; opencode-ui `popover`/`dialog` patterns | opencode-rune `crates/opencode-ui/src/{popover,dialog.rs,tooltip.rs}` |
| Motion | `.transition_motion(Curve::tween(0.3, Easing::cubic(0.22, 1.0, 0.36, 1.0)), …)` and width tweens | `el/motion.rs:232-258`, `rune-motion/src/easing.rs:7-37` |
| Single instance / second launch | `rune::single_instance(id)`; second launch → show main window | `open_url/instance.rs:64-89` |
| Dock reopen, keep running on macOS | `App::keep_running()`, `App::on_reopen` | `app.rs:745`, `:980` |
| Close / quit guards | `App::on_close_request(.. -> CloseResponse::{Close, Defer})`, `App::on_quit_request(.. -> QuitResponse)` | `app.rs:60-71`, `:923`, `app/quit_request.rs:21`, `:68` |
| Global shortcuts | `App::global_shortcut_named(accel, id, description, handler)` at start; `AppHandle::register_shortcut` / `unregister_shortcut` when settings change | `shortcuts/mod.rs:224-279` |
| Dock badge | `WindowHandle::set_taskbar(Taskbar::new().badge(count, desc))` (macOS sums window counts) | `taskbar.rs:1-54`, `window/handle.rs:135` |
| Quick Chat (later) | `WindowOptions::launcher_panel()` + `open_window(WindowSpec)` | `window/spec.rs:210-219`, `:1114` |
| Pill (later) | `WindowOptions { borderless, transparent, always_on_top, .. }` + `WindowSpec::inactive` | `window/spec.rs:169-207`, `:807-810` |
| Bubble overlays (later) | `WindowOptions::overlay(&Display)` per display, `click_through` | `window/spec.rs:240-250` |
| Offscreen render | `--snap` tooling flag (golden PNGs) and `rune::runtime::Runtime` for headless component tests | `tooling/flags.rs:135`, `runtime.rs:453`, `runtime/input/api.rs:22-232`, `runtime/api.rs:525`, `:771-791` |

View tree (main window):

```
root (w_full h_full, bg = background)
├─ SplitView
│  ├─ scrim button (compact open only)
│  ├─ aside[sidebar] (width tween, opacity tween, system_material/glass)
│  │   └─ Sidebar { header(window_drag, actions=SidebarToggle portal), search, list(roving), below_list, footer }
│  ├─ spacer (reserved width tween)
│  ├─ divider (7 px, focusable, on_key arrows/Home/End/Enter, drag)
│  ├─ main (Outlet = route view; chat pane from transcript spec)
│  └─ leading cluster (absolute, left = 90|12, h 52) [☰] [toggle] [back] [forward]
├─ overlay layers (palette, dialogs, menus, toasts) via LayerStack
└─ Linux window controls (absolute top-right, z 80) when chrome = aiden
```

`SidebarToggle` is rendered in the leading cluster (React portals it); the sidebar
header keeps an empty 52 px drag band in its place.

State: one `App` struct with tracked field clusters (opencode-rune
`shell/app_state.rs` pattern): `shell: ShellState { route, history, split, layers,
focus, prefs }`, `sidebar: SidebarViewState { search, expanded, revealed, selection,
dialogs, title_reveal }`, `keymap: KeymapState { overrides, effective, available }`,
plus slots owned by other specs (chat store, run activity, appearance).

### 3.5 Key dispatch pipeline

1. Rune delivers a `KeyEvent` to `AppSpec.on_key` before element handlers (as the
   React app's document `keydown` listener).
2. Adapter builds `KeyboardEventLike` + `CommandDispatchContext` from shell state
   (`editable` = focused element is a text input; `terminal`, `file_editor`,
   `design_canvas` from focus region tags; `modal`/`palette_open` from `LayerStack`;
   `composing` from IME; `recording` from Settings key recorder).
3. `resolve_command_for_key_event` → `CommandId`; `command_execution_allowed`;
   registered handler (`CommandRegistry`, opencode-kernel `commands.rs` shape) runs.
4. Unclaimed keys fall to built-in handlers (F6, ⌥↑/⌥↓, roving rows) and then to
   the focused element. Saved shortcuts beat built-in focus keys when their command
   can run (`docs/keyboard.md:89-95`).
5. Menu bar items in `Shown` mode deliver `CommandId` only on mouse/menu choice
   (`firedByShortcut` port); `Registered` items deliver on both.

### 3.6 Persistence keys

| Electron key | Rust storage key (storage spec owns the engine) |
| --- | --- |
| localStorage `aiden-agent.sidebar-collapsed` | `shell.sidebar.collapsed` (bool) |
| localStorage `aiden-agent.sidebar-width` | `shell.sidebar.width` (f32, validated 236..=340) |
| localStorage `aiden-agent.sidebar.v1` | `shell.sidebar.v1` (same JSON) |
| userData `main-window-state.json` | same file, same JSON |
| settings `keybindings` | same settings field, same JSON |

Electron's localStorage lives in Chromium LevelDB; importing it is open question Q1.

### 3.7 Reuse from opencode-rune (MIT)

| opencode-rune | Use |
| --- | --- |
| `Cargo.toml` rune pin + `[patch.crates-io]`, lints, dev profiles | copy verbatim into `rust/Cargo.toml` |
| `apps/desktop/src/lib.rs` (`spec`, `rune_app`, `run_native`, `quit_last`) | template for `aiden-desktop` bootstrap (single instance, fast exit, chrome) |
| `crates/opencode-kernel` (`StateSlots`, `OverlayDispatcher`, `CommandRegistry`, `Feature<S>`) | mirror as `aiden-shell` internals (copy, rename, trim; keep `#![forbid(unsafe_code)]`) |
| `apps/desktop/src/shell/nav/history.rs` | structure for `History` (Aiden semantics differ: no Settings-collapse rule) |
| `apps/desktop/src/workspace/windows/placement.rs`, `store.rs` | `WindowPlacement` → saved frame machine |
| `apps/desktop/src/shell/menus/menubar.rs`, `app_menu.rs` | native menu install and rebuild pattern |
| `crates/opencode-ui` (`popover`, `dialog`, `tooltip`, `scroller`, `focus`, `toast`, `keymap/`) | widget skeletons; restyled to Aiden tokens |
| `features/projects` (sidebar organize/customize) | reference only; Aiden's organize rules are ported from TS |
| `--snap` scenes (`stories/scenes`) | golden-render harness pattern |

Not adopted: Luau plugin lane, multi-server tabs, opencode's "no automated tests" policy.

### 3.8 Network and privacy

The shell makes no network calls. Global shortcut registration, Dock badge and
window placement are local. Analytics events from shell actions (if any) go only
through the registry crate owned by the analytics/agent spec, never with titles,
paths or prompts.

### 3.9 Things that disappear in Rune

Renderer process crash recovery, preload channel allowlists, webContents
navigation guards, Chromium console forwarding, `will-prevent-unload`, Wayland
Vulkan flags, custom URL protocols for images. Their **intent** is kept where it
still applies: UI-thread panics write a fatal diagnostic and the window shows an
error state (`ErrorBoundaryView` equivalent); external links always open in the
system browser via one `open_external(url)` that accepts only `http(s)`/`mailto`.

---

## 4. Test mapping

86 TS test files in this area (81 unit/component + 5 Playwright e2e), 812 test cases.
Port style key: **U** = Rust unit test in a headless crate (same cases, same names
in snake_case); **C** = component test on `rune::runtime::Runtime` (mount view,
`frame`, `pointer_down/up`, `key`, assert via `accessibility_json` / `find` /
state); **G** = golden render (`--snap` PNG vs reference PNG captured from the
React UI with headless Playwright Chromium, tolerance per design spec); **E** =
scripted end-to-end (`--script` JSON + snap) on the desktop binary; **N/A** = the
behaviour does not exist in Rune, replaced as noted. Every N/A file is listed in
`rust/tests/PARITY.md` with its replacement.

| TS file (cases) | Port | Rust target |
| --- | --- | --- |
| `main/application-lifecycle-core.test.ts` (11) | U | `aiden-shell-core::lifecycle` |
| `main/desktop-cli-core.test.ts` (2) | U | `aiden-desktop::cli` |
| `main/handlers/window-controls.test.ts` (6) | U | `aiden-shell-core::window_controls` (state projection) |
| `main/linux-wayland-vulkan-core.test.ts` (3) | N/A | replaced by `aiden-desktop::gpu` backend selection test |
| `main/native-ipc-core.test.ts` (6) | partial U | media-status parse → `aiden-desktop::native`; broadcast receivers N/A |
| `main/runtime-mode.test.ts` (3) | U | `aiden-shell-core::runtime_profile` |
| `main/runtime-profile-bootstrap.test.ts` (9) | U | `aiden-desktop::bootstrap` |
| `main/runtime-profile-core.test.ts` (9) | U | `aiden-shell-core::runtime_profile` |
| `main/windows/bot-bubbles-overlay-access.test.ts` (8) | U (M4) | `aiden-shell-core::bubbles` |
| `main/windows/bot-bubbles-window-core.test.ts` (14) | U (M4) | `aiden-shell-core::bubbles` |
| `main/windows/bot-bubbles-window-security.test.ts` (3) | N/A | no webview; type-level |
| `main/windows/design-window-core.test.ts` (6) | U (M3) | `aiden-shell-core::design_window` |
| `main/windows/main-window-console.test.ts` (4) | N/A | no Chromium console |
| `main/windows/main-window-navigation.test.ts` (22) | partial U | external-link policy cases → `aiden-shell-core::links`; frame cases N/A |
| `main/windows/main-window-options.test.ts` (6) | U | `aiden-desktop::window_options` (vibrancy/background per platform) |
| `main/windows/pill-window-platform.test.ts` (1) | U (M4) | `aiden-shell-core::pill` |
| `main/windows/pill-window-security.test.ts` (1) | N/A | no preload |
| `main/windows/quick-chat-window-core.test.ts` (10) | U (M2) | `aiden-shell-core::quick_chat` |
| `main/services/aiden-app-navigation.test.ts` (3) | U | `aiden-shell-core::app_navigation` |
| `main/services/application-menu-core.test.ts` (8) | U | `aiden-keymap::menu` |
| `main/services/inbox-dock-badge.test.ts` (14) | U (M2) | `aiden-shell-core::dock_badge` |
| `main/services/main-window-state-core.test.ts` (9) | U | `aiden-shell-core::window_state` |
| `main/services/native-menu-command-contract.test.ts` (5) | U | `aiden-keymap::menu` (every `shownItem` id is a catalog id with `native_menu`) |
| `main/services/renderer-readiness-core.test.ts` (3) | U | `aiden-shell-core::startup_gate` (readiness wait) |
| `main/services/shortcut-registration-core.test.ts` (6) | U | `aiden-desktop::global_shortcuts` (registration diff, pure part) |
| `main/services/shortcut-transaction-core.test.ts` (3) | U | same |
| `main/services/startup-ipc-admission.test.ts` (4) | U | `aiden-shell-core::startup_gate` |
| `renderer/{bot-bubbles,pill,quick-chat}-preload-channels.test.ts` (4+1+4) | N/A | no preload |
| `renderer/bot-bubbles/bot-bubble-heads.test.tsx` (26) | C (M4) | `aiden-shell::bubbles` |
| `renderer/bot-bubbles/head-layout.test.ts` (16) | U (M4) | `aiden-shell-core::bubbles::layout` |
| `renderer/bot-bubbles/overlay-transition.test.tsx` (4) | C (M4) | `aiden-shell::bubbles` |
| `renderer/pill/pill-app.test.tsx` (10), `pill-copied-notice` (4), `pill-error-notice` (3) | C (M4) | `aiden-shell::pill` |
| `renderer/quick-chat/floating-chat-app.test.tsx` (13) | C (M2) | `aiden-shell::quick_chat` |
| `renderer/main/chat-transition.test.tsx` (39) | C (shared with transcript) | `aiden-shell` route switch + transcript pane; shell owns no-remount/scroll-keep cases |
| `renderer/main/studio-capability-route.test.tsx` (2) | U | `aiden-shell-core::route` (capability resolve) |
| `renderer/components/sidebar/chat-list-selection.test.tsx` (10) | C | `aiden-shell::sidebar` |
| `renderer/components/sidebar/chat-row.test.tsx` (22) | C + G | `aiden-shell::sidebar::chat_row` |
| `renderer/components/sidebar/inbox-view.test.tsx` (24) | C (M2) | `aiden-shell::sidebar::inbox` |
| `renderer/components/sidebar/sidebar-overflow-menu.test.ts` (5) | C | `aiden-shell::sidebar::overflow` |
| `renderer/components/chat-row-context.test.tsx` (4) | C | `aiden-shell::sidebar::chat_row` |
| `renderer/components/chat-row-status.test.tsx` (5) | C + G | `aiden-shell::sidebar::status` |
| `renderer/components/chat-sidebar-scope.test.tsx` (7) | C (M3, design scope) | `aiden-shell::sidebar` |
| `renderer/components/chat-sidebar.test.tsx` (20) | C | `aiden-shell::sidebar` |
| `renderer/components/command-palette.test.tsx` (4) | C (M2) | palette (shell owns host; content may move to its own spec) |
| `renderer/components/keyboard-shortcuts-dialog.test.tsx` (7) | C (M2) | `aiden-shell::shortcuts_dialog` |
| `renderer/components/sidebar-organize-menu.test.tsx` (4) | C | `aiden-shell::sidebar::organize` |
| `renderer/components/sidebar-primary-nav.test.tsx` (6) | C | `aiden-shell::sidebar::primary_nav` |
| `renderer/components/sidebar-remote.test.tsx` (5) | C (M3, remote) | `aiden-shell::sidebar::remote` |
| `renderer/components/window-controls.test.tsx` (2) | C | `aiden-shell::window_controls` |
| `renderer/lib/bot-routes.test.ts` (8), `bot-sidebar-preferences.test.ts` (9) | U (M3, Bots) | `aiden-shell-core::bots_nav` |
| `renderer/lib/chat-draft.test.ts` (19), `chat-draft-git-mode.test.ts` (5) | U | `aiden-shell-core::drafts` |
| `renderer/lib/chat-title-reveal.test.ts` (3) | U | `aiden-shell-core::title_reveal` |
| `renderer/lib/command-system-core.test.ts` (18) | U | `aiden-keymap::dispatch` |
| `renderer/lib/command-system.test.tsx` (3) | C | `aiden-shell::commands` |
| `renderer/lib/focus-regions.test.tsx` (13) | U + C | `aiden-shell-core::focus` + `aiden-shell::focus` |
| `renderer/lib/roving-rows.test.tsx` (12) | C | `aiden-shell::roving` |
| `renderer/lib/sidebar-chat-shortcuts.test.ts` (7) | U | `aiden-keymap::chat_shortcuts` |
| `renderer/lib/sidebar-inbox-view.test.ts` (23), `sidebar-inbox.test.ts` (20), `inbox-triage.test.ts` (18), `use-inbox-triage.test.tsx` (7) | U (M2) | `aiden-shell-core::inbox` |
| `renderer/lib/sidebar-organization.test.ts` (15) | U | `aiden-shell-core::sidebar::organize` |
| `renderer/lib/sidebar-remote-groups.test.ts` (13) | U (M3) | `aiden-shell-core::sidebar::remote_groups` |
| `renderer/lib/sidebar-workspace-groups.test.ts` (4) | U | `aiden-shell-core::sidebar::workspace_groups` |
| `renderer/lib/use-sidebar-view.test.tsx` (7) | U | `aiden-shell-core::sidebar::prefs` |
| `renderer/lib/chat-row-context.test.ts` (10) | U | `aiden-shell-core::sidebar::row_context` |
| `renderer/lib/command-palette-{contract,recent,results}.test.ts` (5+3+4) | U (M2) | `aiden-shell-core::palette` |
| `renderer/lib/focus-recovery.test.ts` (4), `focus-return.test.tsx` (11) | C | `aiden-shell::focus` |
| `renderer/lib/guarded-history.test.ts` (4) | U | `aiden-shell-core::history` |
| `renderer/lib/layer-stack.test.tsx` (14) | U | `aiden-shell-core::layers` |
| `renderer/lib/use-resize-handle.test.tsx` (14) | U + C | `aiden-shell-core::split` + divider component |
| `renderer/lib/app-capabilities.test.ts` (7) | U | `aiden-shell-core::capabilities` |
| `renderer/shared/chat-row-state.test.ts` (4) | U | `aiden-shell-core::sidebar::row_state` |
| `renderer/shared/keybindings.test.ts` (37) | U | `aiden-keymap` |
| `renderer/shared/window-chrome.test.ts` (6) | U | `aiden-shell-core::window_chrome` |
| `renderer/shared/studio-routes.test.ts` (1) | U | `aiden-shell-core::route` |
| `tests/e2e/chat-shell-interactions.spec.ts` (31) | E + G | `rust/apps/aiden-desktop/tests/shell_e2e.rs` |
| `tests/e2e/draft-agent-chats.spec.ts` (10) | E | same |
| `tests/e2e/inbox-sidebar.spec.ts` (6) | E (M2) | same |
| `tests/e2e/linux-window-controls.spec.ts` (5) | E (Linux CI) | same |
| `tests/e2e/floating-chat.spec.ts` (2) | E (M2) | same |

Golden renders for v0.1 (each at 1280×800 and 600×800 compact, light + dark,
macOS and Linux-aiden chrome): empty first launch, sidebar with 3 workspaces
(expanded / collapsed / "Show 3 more"), Recent view, row states (approve, reply,
working, failed, unread, selected, multi-selected, ⌘-hints), collapsed sidebar,
compact sheet open, rename and delete dialogs, Linux window controls.

New-file registration follows the repo policy: Rust test targets are listed in
`scripts/ci-test-registry.json` once the CI spec adds a Rust lane.

---

## 5. v0.1 cut

v0.1 goal (with the other areas): launch → sidebar of existing chats → open chat →
send to a real provider → streamed reply with tool calls and approvals → settings
basics. In this area v0.1 ships, UX-identical:

1. `aiden-desktop` binary on macOS (Apple silicon) and Linux (X11/Wayland, `system`
   chrome in v0.1; `aiden` chrome is v0.2, master plan D23): single instance, macOS keep-running +
   Dock reopen, version flag, runtime profile paths, diagnostics journal hook.
2. Main window: options, min size, hidden-until-ready, traffic lights, vibrancy
   toggle, window state save/restore (same JSON), guarded close/quit with the
   lifecycle check, the 2 s state-save budget and the editor/git guard hook
   (guard sources may be stubs until Files/Git land).
3. `SplitView` complete: leading cluster (toggle, back, forward; ☰ on Linux-aiden),
   collapse animation, divider drag + keys, persisted width/collapsed, compact
   mode with scrim and focus trap.
4. Sidebar: search, primary nav (New Agent, New chat in… opens palette mode when the
   palette exists, else hidden; Scheduled and Bots rows hidden until their routes
   exist), Workspaces view (groups, expand/collapse, preview 4 + "Show n more",
   New chat per group, ••• with New chat / Open latest chat / Show in file manager),
   Recent view, Organize menu (View: Workspaces/Recent; sorts), chat rows with all
   status pills, unread, ⌘1–⌘9 hints, ••• and context menu with Rename/Delete +
   dialogs, draft "New chat" rows, empty/loading/error states, multi-select +
   bulk delete, roving keyboard + typeahead, footer Settings (the Profile button is
   hidden until the profile route exists, D10). The "Add workspace" menu and "New chat
   in…" ship (master plan D26); the chat top bar (`chat-top-bar.tsx`: title menu with
   Rename… and Copy title, display-only workspace chip, 52 px band) is owned here.
   `ChatTopBarHost` adds defaulted `title_reveal` (auto-title reveal on the sidebar row), `top_bar_editors`,
   `open_preferred_editor` and `open_editor_menu` (the Open in editor control); hosts that do
   not override them show no reveal and no `Open` control.
5. Routes `/`, `/chat/:id`, `/settings` (content from settings spec), not-found;
   `ChatIndex` behaviour; memory history with guards; ⌘[ / ⌘].
6. `aiden-keymap` complete (all 69 commands, overrides, migration, conflicts) and
   dispatch wired for: `chat.new`, `chat.previous/next`, `chat.jump.1-9`,
   `sidebar.toggle`, `navigate.back/forward`, `settings.open`, `chat.stop`,
   `chat.rename`, `chat.delete`, `focus.sidebar/chat`, `shortcuts.show` (list
   dialog may be M2), F6/⇧F6, `model.change`, `composer.attach`,
   `agentSlider.previous/next` and `workspace.openFolder`. Commands without a v0.1
   surface are filtered out of the Shortcuts page and menus through
   `requiresCapability`.
7. Native menu bar (macOS) and ☰ popup (Linux-aiden) from the menu model, with
   unavailable items disabled.
8. Title reveal on generated titles; Dock badge **off** (Inbox is M2).

Explicitly later:

| Milestone | Items |
| --- | --- |
| M2 | Inbox view + triage + Dock/Unity badge, command palette (all modes) and ⌘/ dialog, Quick Chat window + global ⇧⌘Space, global ⌥⌘Space / ⌥⌘A, keybinding editor in Settings, Scheduled and Profile routes, update-ready banner |
| M3 | Bots routes/rows and Bot panel, paired hosts (remote groups, machine filter, host routes, Remote connection popover), design-mode sidebar scope + window widening, drag-to-reorder workspaces (Manual sort), Images route, Rename with Apple, worktree delete / workspace remove dialogs |
| M4 | Dictation pill + ⇧⌘D + Linux hold-to-talk, Bot bubble overlays, visual viewer, Aiden Live assistant dock, Windows (if ever) |

---

## 6. Risks and open questions

### Risks

- **R1 Rune rev not available locally.** The pin `15041b21d7…` is absent from
  `~/.cargo/git/db/rune-c9b805e9ed8a3730`; the only checkout is `0d2cad2`
  (2026-11-25). All APIs above were read at `0d2cad2`. First build must fetch the
  pinned rev (network) and re-verify `Titlebar`, `WindowPlacement`, `Taskbar`,
  `register_shortcut`, `popup_menu` signatures there.
- **R2 Pixel identity.** Text shaping (parley vs Chromium/CoreText), font
  hinting and subpixel AA will differ; "exactly the same" must be defined as
  geometry-exact (layout boxes from `Runtime::elements()` vs DOM rects ±0.5 px) plus
  perceptual golden diff, not byte-identical PNGs.
- **R3 Linux "aiden" chrome.** Rune's `Titlebar` only replaces the frame on macOS
  and Windows ("Elsewhere: the native frame stays", `window/titlebar.rs:25`). A
  borderless window gives Aiden-drawn controls but may lose resize edges on
  X11/Wayland. v0.1 may ship `system` chrome on Linux by default until resolved.
- **R4 Glass.** `.glass-surface` is `blur(12px) saturate(1.2)`; Rune's
  `backdrop_blur` has no saturate stage. Needs a compositor effect or a design
  sign-off on the difference.
- **R5 Motion semantics.** Rune animates only input-caused commits and uses springs
  by default; React/CSS animates every state change with timed curves. Every shell
  transition needs explicit tweens and, where a non-input change animates in Aiden
  (title reveal from a backend event), `Tx::animated()`.
- **R6 Linux Dock/launcher badge** is not implemented in Rune (`taskbar.rs:13-14`);
  Aiden shows a Unity count on Linux. String badge "DEV" is not expressible
  (count + description only).
- **R7 Menu keys vs in-app dispatch.** macOS menu key equivalents fire before the
  view; `firedByShortcut` logic depends on Rune telling menu picks from key
  equivalents (`MenuItem::keys_first`, `native_menu/mod.rs:233`). Must be proven
  with a test before relying on it.
- **R8 Accessibility parity.** Aiden relies on ARIA roles/labels (`aria-current`,
  `aria-pressed`, `aria-keyshortcuts`, `aria-description`, `role="status"`). Rune's
  AccessKit mapping must cover each; `aria-keyshortcuts` and `aria-description` may
  have no AccessKit equivalent.
- **R9 Size of `chat-sidebar.tsx`.** 2806 lines of interleaved state; porting it
  1:1 without first extracting its pure logic risks drift. Port the pure modules
  first (organization, drafts, row context), then the view.

### Open questions

- **Q1** Should the Rust app import the Electron app's localStorage sidebar
  preferences (Chromium LevelDB) on first run, or start from defaults?
- **Q2** Can the Electron app and the Rust app run side by side on one machine
  (shared userData, single-instance ids, global shortcuts)? Proposed: different
  instance id and a separate profile directory until cut-over.
- **Q3** What do View → Reload / Force Reload / Toggle Developer Tools become?
  Proposed: Reload = drop view caches and re-read stores; DevTools = Rune inspector
  in dev builds only; menu item hidden in release.
- **Q4** Is Windows in scope? `host-platform-capabilities.ts` describes macOS and
  Linux; Rune supports Windows. Proposed: out of scope for v0.1–M4.
- **Q5** Who owns the command palette: shell (it hosts global navigation) or its own
  spec? This spec assumes shell hosts it from M2.
- **Q6** Golden reference capture: the React UI must run in headless Chromium with a
  fixture backend; which fixture set (e2e `fixtures.ts`) becomes canonical for both
  Playwright references and Rust `--snap` scenes?
