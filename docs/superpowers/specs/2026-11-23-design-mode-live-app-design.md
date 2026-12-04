# Design mode v2: the live app canvas

Status: approved by the owner, 2026-11-23. Pre-build checks recorded in §11, and the PR split revised in §8. Phase 1a is in progress; its plan is [`2026-11-23-design-mode-v2-p1a-workspace-canvas.md`](../plans/2026-11-23-design-mode-v2-p1a-workspace-canvas.md). Phase 2a (app detection) is built from [`2026-11-24-design-mode-v2-p2a-app-detection.md`](../plans/2026-11-24-design-mode-v2-p2a-app-detection.md); its decisions are S19–S24. Phase DM (DESIGN.md) is built from [`2026-11-24-design-mode-v2-dm-design-md.md`](../plans/2026-11-24-design-mode-v2-dm-design-md.md) behind `AIDEN_EXPERIMENTAL_DESIGN_LIVE`; its decisions are S33–S44. Phase 2b (the dev server process) is built from [`2026-11-24-design-mode-v2-p2b-dev-server.md`](../plans/2026-11-24-design-mode-v2-p2b-dev-server.md) behind the same flag; its decisions are S25–S32. Phase 2c (app status, logs and attaching) is built from [`2026-11-24-design-mode-v2-p2c-app-status.md`](../plans/2026-11-24-design-mode-v2-p2c-app-status.md) behind the same flag; its decisions are S45–S56. Phase 3a (live app frames) is built from [`2026-11-24-design-mode-v2-p3a-live-frames.md`](../plans/2026-11-24-design-mode-v2-p3a-live-frames.md) behind the same flag; its decisions are S57–S77, with S75's focus guard decided on 2026-11-27. The two gaps found in its E2E were decided the same day: Blink's `BlockingFocusWithoutUserActivation` stops a page's `focus()` loop (S75), and a redirect out is refused with a toast and the frame put back (S1). Phase 3b (routes and skill) is built from [`2026-11-27-design-mode-v2-p3b-routes-skill.md`](../plans/2026-11-27-design-mode-v2-p3b-routes-skill.md) behind the same flag; its decisions are S78–S88. Phase 3c (viewports and actions) is built from [`2026-11-27-design-mode-v2-p3c-viewports-actions.md`](../plans/2026-11-27-design-mode-v2-p3c-viewports-actions.md) behind the same flag; its decisions are S89–S101. Phase 3d (mock apps) is built from [`2026-11-27-design-mode-v2-p3d-mock-apps.md`](../plans/2026-11-27-design-mode-v2-p3d-mock-apps.md) behind the same flag; its decisions are S102–S116. Phase 4 (see and point) is planned in [`2026-11-29-design-mode-v2-p4-see-and-point.md`](../plans/2026-11-29-design-mode-v2-p4-see-and-point.md), split into 4a (Inspect and point), 4b (feedback) and 4c (board tools). 4a is built behind the same flag (2026-11-29); its decisions S117–S128, S142–S149 and S166–S168 (the last three from the PR review) are recorded below as the Phase 4a amendments, with the deviations in the plan's As built. 4b (feedback) is built behind the same flag (2026-11-29) from [`2026-11-29-design-mode-v2-p4b-feedback.md`](../plans/2026-11-29-design-mode-v2-p4b-feedback.md); its decisions S129–S136, S150–S165 and S169–S189 are recorded below as the Phase 4b amendments, with the deviations in that plan's As built. 4c (board tools) is built behind the same flag (2026-11-29) from [`2026-11-29-design-mode-v2-p4c-board-tools.md`](../plans/2026-11-29-design-mode-v2-p4c-board-tools.md); its decisions S137–S141, S190–S212 and the PR review's S300–S303 are recorded below as the Phase 4c amendments, with the deviations in that plan's As built. Phase 5 (explore and consistency) is planned in [`2026-11-29-design-mode-v2-p5-explore-consistency.md`](../plans/2026-11-29-design-mode-v2-p5-explore-consistency.md), split into 5a (tokens and drift), 5b (the Styles frame) and 5c (directions and Adopt). 5a is built behind the same flag (2026-11-29); its decisions S213–S234, S253–S268 (from its plan review), S269–S279 (from its code review) and S280–S286 (from its PR review) are recorded below as the Phase 5a amendments, with the deviations in the plan's As built. 5b and 5c are outlined (S235–S252, proposed) and each gets a full plan before its build. 5b (the Styles frame) was then planned in full in [`2026-11-29-design-mode-v2-p5b-styles-frame.md`](../plans/2026-11-29-design-mode-v2-p5b-styles-frame.md) and built behind the same flag (2026-11-29); its decisions S235–S243 and S322–S324 are recorded below as the Phase 5b amendments, with the deviations in that plan's As built. 5c (directions and Adopt) was planned in full in [`2026-11-29-design-mode-v2-p5c-directions-adopt.md`](../plans/2026-11-29-design-mode-v2-p5c-directions-adopt.md) and built behind the same flag (2026-11-29); its decisions S244–S252 and S330–S377 are recorded below as the Phase 5c amendments, with the deviations in that plan's As built. Phase 7 (launch) is built on `t3/design-mode-v2-p7` (2026-11-30, PR pending) from [`2026-11-30-design-mode-v2-p7-launch.md`](../plans/2026-11-30-design-mode-v2-p7-launch.md): live apps and `DESIGN.md` are on by default with kill switch `AIDEN_DESIGN_LIVE=0` (`AIDEN_EXPERIMENTAL_DESIGN_LIVE` retired), v1 `design/*.html` auto-placement/skill/prompt and `removedPagePaths` are deleted while manual `file` frames stay, onboarding and docs are updated for v2; its decisions S380–S387 are recorded below as the Phase 7 amendments. Phase 6a (component cards for Vite-family React apps) is built on `t3/design-mode-v2-p6` (2026-12-01, PR pending; 6b Next.js/Styles links and 6c offscreen snapshots planned) from [`2026-11-30-design-mode-v2-p6-component-cards.md`](../plans/2026-11-30-design-mode-v2-p6-component-cards.md); its decisions S390–S413 are recorded below as the Phase 6a amendments. Builds on [Design mode v1](2026-10-31-design-mode-design.md) (P0–P5 shipped, on by default). Project memory: `.memory/design-mode.md`.

## 1. Intent

The owner wants design mode to put a project's **real, running web app** on an infinite canvas. Every route becomes a live, interactive frame. The person can inspect any element's real values, measure, spot values that break the design system, compare live directions side by side and see component variants. All of it updates within a second of a file save.

Tools of this kind usually have no agent of their own: the person copies an element reference and pastes it into a separate coding agent. Aiden's edge is that the agent sits in the same window. Pointing goes straight into the composer, errors get a **Fix with Aiden** button, and Aiden itself starts the app, writes routes and arranges the board.

Why now: v1 draws HTML mockups under `design/`. People building real React apps can't use them for their actual product, and the mockups have to be translated into code afterwards. v2 makes the canvas the app.

## 2. Owner decisions (2026-11-23)

1. Frames show the **live interactive app**: dev-server routes, not HTML mockups.
2. **One canvas per workspace.** Each design chat gets its own page on it, and Aiden can change which page a chat uses.
3. App-frame network is **localhost only** for now.
4. **Aiden can start and control everything** in design mode (dev server start, stop, restart, install and config) without per-call approval. (Refined in §12 S2: one consent per workspace and app root before the first start, renewed when the script text changes; never per call.)
5. A workspace with no web app: Aiden **asks before scaffolding** a small React app into the repo (§6.8).
6. **Comment stays on C, exactly as today.** Inspect is a separate tool with its own key, X (§6.4.1).
7. The dev server **starts by itself when the person turns design mode on** (toggle, ⇧⌘L, `/design`, or Enter on Aiden's card). It never starts just because Aiden relaunched (§6.2.3).
8. **Monorepos:** Aiden asks which apps to start and work in (§6.2.1).
9. **Live frames are for web apps only.** For a React project that isn't a web app (Electron, for example), Aiden makes React mocks in a mock app to iterate on (§6.8).
10. **Design mode uses the [DESIGN.md](https://github.com/google-labs-code/design.md) standard** for the app's design system (§6.9).

Standing preferences that apply: pre-1.0 means no migrations (delete old shapes), autonomous phase-by-phase execution, and Opus implementers with reviews in the main session.

## 3. Goals, non-goals, anti-goals

**Goals**
- G1. Run or attach to the workspace's dev server from design mode. Aiden and the person can both start, stop, restart and read logs.
- G2. Show any route of the app as a live, interactive frame at a real viewport that reflows on resize.
- G3. Point, comment, inspect, measure and edit text inside live app frames, with React component and `file:line` source mapping.
- G4. One shared canvas per workspace. A chat's page is its working area, and every chat can see the whole board.
- G5. Feedback loops: a "saved · N frames updated" toast, changed-frame dots, and error frames with Fix with Aiden.
- G6. Explore live directions (route variants) and **Adopt** one. Run a drift check against the app's own tokens, and show a Styles frame.
- G7. Component cards from `*.canvas.tsx` files (Phase 6, its own spec before build).
- G8. A workspace with no web app can still design: Aiden scaffolds a small React app (see §6.8).

**Non-goals (v2)**
- Remote, iOS and Android, and Telegram: design mode stays desktop-only and out of the Remote projection.
- Internet access for app frames (decision 3). Apps that fetch remote APIs, fonts or images show those requests failing. This is a known limit, surfaced in the frame (§6.3.5).
- A native GPU canvas, a plugin runtime, or project tabs.
- Non-React frameworks beyond showing their pages. Vue, Svelte and Astro routes can render as frames, but source mapping and component cards are React-only.
- Collaboration beyond what a shared workspace canvas gives (no multi-user presence).

**Anti-goals** (a failure even if it technically works)
- An app frame whose renderer-side HTTP or WebSocket requests reach the internet, or that navigates the canvas away, touches Aiden's own renderer, or gets device permissions. Transports outside `webRequest` (WebRTC TURN over TCP) and the dev server's own server-side network are outside this guarantee; see §12 S5.
- A dev server that keeps running after the person has left design mode everywhere in that workspace, or after quit.
- Two chats or windows fighting over the shared canvas: page jumps, lost edits or save-conflict storms.
- Aiden running arbitrary shell commands without approval under the "design mode" banner. Only the fixed dev-server actions skip approval (§6.2.4).
- Losing anything v1 does well: comments, drawing and flows, notes, present and export, tweaks and text edit all keep working on the new canvas.

## 4. Constraints

- Electron 43, default session, main window `sandbox: true`, `contextIsolation`, no `webviewTag`. The main-window CSP `frame-src` today is `'self' aiden-genui: aiden-design:` (`main-window.html:8`).
- No `defaultSession.webRequest` handlers exist yet. Electron allows one listener per event per session, so the new filter must own each event through one dispatcher.
- Aiden does not bundle Node. Agent commands use the user's PATH with no login-shell lookup today. `main/services/node-toolchain.ts` (lifted out of `devices/device-toolchain.ts` in 2a, S24) resolves `node` and the package managers through `$SHELL -ilc` and rejects the Electron binary.
- `backgroundJobs` (`main/services/follow-through/background-jobs.ts`) already supervises long-running processes: process groups, logs, port polling via lsof or `/proc`, crash reaping, and teardown on quit, chat delete and workspace removal. `hostPlatformCapabilities().backgroundJobs` is true on darwin and linux.
- AGENTS.md:
  - New analytics events go in the registry, with a docs row and a test.
  - The onboarding gallery tile and art must be updated for a materially changed core capability.
  - Docs change in the same PR.
  - No source-grep tests.
  - New test files are registered in `scripts/ci-test-registry.json` and the `package.json` scripts.
  - Window-opening E2E runs in a Cua Space, and darwin-specific paths on the host.

## 5. Approaches considered

### 5.1 Hosting a live app frame

| | A. iframe on the canvas, injected from main (**chosen**) | B. Loopback reverse proxy in main | C. `WebContentsView` per frame on its own partition |
|---|---|---|---|
| How | `<iframe src="http://localhost:PORT/route">`. Main injects the bridge with `webFrameMain.executeJavaScript` and filters the network with one default-session `webRequest` dispatcher | A main-owned `127.0.0.1:0` server proxies HTTP and WS, rewrites HTML to add the bridge, and sets a strict CSP | Native views over the canvas, like the browser panel. CDP injection and a partition `webRequest` |
| Canvas fit | Keeps xyflow transforms, DOM overlays (pins, popovers), `event.source` checks, snapshots and the live set | Same as A | Native views sit above the DOM, can't follow zoom transforms and cover pins and toolbars |
| Risks | Shares the default session's cookie jar, though storage is per origin. The bridge runs in the page's main world. Injection lands after first paint | Changes the app's origin and port: absolute `localhost:3000` calls go cross-origin, and HMR client ports need rewriting. Streaming and compression edge cases | Bounds syncing, heavy at 6 frames, and a rewrite of the bridge transport |

A wins because everything v1 built (pins, popovers, comment geometry, the live set, snapshots) assumes DOM iframes. B remains the fallback for export if per-frame filtering proves leaky. C is rejected.

### 5.2 Running the dev server

Reuse `backgroundJobs` (**chosen**), not a new process supervisor: it brings group kill, reaping and teardown, plus the person's Stop chip, for free. A thin `DesignAppServers` layer adds workspace ownership, script detection, the Node toolchain and URL discovery.

### 5.3 Workspace canvas: where a chat's page lives

- **On the canvas document as `chatPages: {chatId: pageId}` (chosen).** It is atomic with page edits, needs no change to the `Chat` shape, and stays out of the Remote projection.
- A field on `Chat` is rejected: it can go stale when a page is deleted, and it touches chat-store and Remote code for nothing.

### 5.4 What happens to HTML mockup pages

**Chosen:** keep `file` frames as a supported kind (static HTML and images still frame fine through `aiden-design:`), but Aiden stops writing `design/*.html` mockups. Its default is the real app, or the scaffolded app of §6.8. The auto-placement of written pages (`written-pages.ts`) switches from HTML files to routes (§6.3.7).

The v1 mockup path is removed. That covers the skill and prompt text, the automatic placement of HTML pages, and the offer to write `design/tokens.css` and `specimen.html`, which the app's `DESIGN.md` (§6.9) and the Styles frame (§6.6) replace.

Without Node, design mode still opens. Notes, shapes, flows, images and existing `file` frames work, and Aiden explains how to install Node (§6.8).

- *Delete file frames:* rejected, because static HTML and images remain useful on a board and cost nothing to keep.
- *Keep mockups as the default:* rejected by decision 1.

## 6. Design

### 6.1 Workspace canvas (foundation)

**Document v3** (`renderer/shared/design-canvas/schema.ts`)
- File: `userData/design-canvases/<workspaceId>.json`. The workspace id is validated like `isWorkspaceArtifactWorkspaceId`.
- Old per-chat files (`<chatId>.json`) are deleted on first start, with no migration.
- Worktrees and no-workspace chats are their own workspace records, so each gets its own canvas. That is correct, because frame paths are relative to the checkout.
- `version: 3`. Removed: `activePageId` and `pages[].viewport`.
- Added: `chatPages: Record<chatId, pageId>`.
- Optional `chatId` (the chat that created it) on:
  - artifact frames, needed to load media from the right chat;
  - comments, to filter the tray to the chat that queued them.
- Optional `app` fields on frames (§6.3.1).
- Limits:
  - `pages`: 50 → 200.
  - Frames: 1 000 → 4 000, per page 400 unchanged.
  - Comments: 500 → 2 000.
  - The 16 MiB file cap stays.

**View state leaves the document**
- **Owner:** main owns each chat's current page and per-page viewports, and persists them per workspace in `userData/design-canvas-views/<workspaceId>.json`, separate from the canvas document. *(Revised 2026-11-23 after review: an earlier draft kept them in renderer `localStorage` as well, and the two copies raced on mount, chat switch, restart and attach.)* Panning, zooming and switching pages never call `change()`, so they never save or cause conflicts. Undo stops tracking the active page.
- **Main:** `DesignCanvasViews` holds, per chat, `{pageId, viewports, focusId, mounted, size}`. The renderer reads it on mount (`designCanvas:view:get`) and feeds it through a debounced `designCanvas:view` IPC.
- Tools read the view from that map:
  - `pageOf` defaults to the chat's view page, then `chatPages[chatId]`, then the first page.
  - `canvasView`, `canvasPromptLine` and the `onScreen` check use the map.
  - Placement uses the chat's page and view.
- `canvas_focus`, `canvas_arrange` and `canvas_page show` send `designCanvas:focus {chatId, pageId, frameIds}` to that chat's window. They no longer write view state into the document.

**Identity and IPC**
- Handlers keep `chatId` as the argument. It is the authority check: an attended chat with design mode on. Main resolves `workspaceId` through `persistedChatWorkspaceId` and keys the store with it.
- `designCanvas:updated` becomes `{workspaceId, chatId, revision, aidenTurn?, step?}`, with `chatId` naming the chat whose action caused the change, and every mounted canvas on that workspace refetches. Only the origin chat records it as its own undo step. `designCanvas:focus` stays per chat.

**A chat's page**
- On design-mode entry (`designPagesOnEntry`), Aiden claims a page for the chat when it has none in `chatPages`: a new page named after the chat title (renamed with the chat until someone renames the page by hand).
- Aiden can change it with a new `canvas_page {action: "use", page}`, which sets `chatPages[chatId]` and shows the page.
- Several chats may share a page.
- Deleting a page reassigns its chats to the first page. `canvas_page delete` refuses a page that other chats use unless `force: true`.
- Chat delete removes its `chatPages` entry, its queued comments and its artifact frames, but keeps the page and every other frame. Moving a chat (only empty chats can move) just drops its entry.
- Workspace remove and managed-worktree delete or rollback delete the canvas file.

**Sharing in practice.** Every chat sees every page. The page picker marks which chats use each page. Written pages and app frames are placed on the acting chat's page. Dedupe of existing frames checks only the target page.

**Comments tray.** `queuedComments` and `markCommentsSent` filter by `comment.chatId === chatId`. Auto-resolve stays per window, as today.

### 6.2 App server

**6.2.1 Detection** (`main/services/design-canvas/app-server/app-server-core.ts`, pure)
- `detectWebApp(root)` reads `package.json`:
  - **Framework**, from dependencies: `next`, `vite`, `@remix-run/dev`, `react-router` v7 framework mode, `@tanstack/react-start` or `@tanstack/router-plugin`, `astro`, `react-scripts`, `gatsby`.
  - **Dev script**: `dev`, then `start`, then `serve`.
  - **Package manager**, from the lockfile: pnpm, yarn, bun or npm.
  - **Whether `node_modules` exists.**
- It looks one level down for monorepos (`apps/*`, `packages/*`, `web/`, `frontend/`, `site/`) and returns every candidate.
- **Monorepos (owner, 2026-11-23):** when there is more than one candidate and `.aiden/canvas.json` doesn't already name the apps, **Aiden asks the person** through the question card which apps to start and work in. Several can be picked. The answer is saved in `.aiden/canvas.json` as `apps: [{root, script}]`, so the question comes up once.
  - Until it is answered, the person's design-mode toggle starts nothing, and the status chip shows **Choose apps…**.
  - When a copy or variant is ambiguous (for example "make a pricing page" in a repo with `web/` and `docs/`), Aiden also asks which app it belongs in.
- Each candidate is classified as one of:
  - **`web`**: a runnable web app. A framework from the list above with a dev script, and no `electron` dependency.
  - **`react-nonweb`**: uses React but can't run as a web page by itself. Electron apps (`electron` in dependencies) and anything that names itself that way in `.aiden/canvas.json` fall here.
  - **`none`**.
- Design mode runs **only `web` apps** live. A `react-nonweb` project is designed through React mocks (§6.8).

**6.2.2 Node toolchain.** Lift `resolveExecutable` and the npm resolution out of `devices/device-toolchain.ts` into a shared `main/services/node-toolchain.ts`: PATH, then `$SHELL -ilc "command -v …"` (with a cache), then Homebrew, rejecting the Electron binary and `ELECTRON_RUN_AS_NODE`. The device toolchain is re-pointed at it. Commands run in `agentShellCommandEnvironment()` with the resolved bin directory prepended, plus `BROWSER=none`, `FORCE_COLOR=0` and `PORT=<free port>` when the framework reads `PORT`.

**6.2.3 `DesignAppServers`** (`app-server-main.ts`, one per process)
- Keyed by **workspaceId + appRoot** (the app root is relative to the workspace, `.` for the root). A monorepo may run several roots at once, and every `app` frame names its `appRoot` (§6.3.1).
- **Starts** only on:
  - the person turning design mode on in a chat of this workspace (toggle, ⇧⌘L, `/design`, or Enter on the `design_mode` card). This starts the single detected `web` app, or the apps saved in `.aiden/canvas.json`. When the choice is still open, nothing starts and Aiden asks (§6.2.1);
  - `design_app start`;
  - the Start chip or a frame's "Start app" overlay.

  Restoring design-mode chats at launch never starts a process.
- **Attaching a server Aiden didn't start**:
  - an app entry's `url` in `.aiden/canvas.json` is used as is, after a loopback check;
  - otherwise the status chip's **Connect running server…** lists listening loopback ports whose process working directory is inside the app root (`lsof -a -d cwd`, or `/proc/<pid>/cwd` on Linux);
  - the framework's default port is offered only as a suggestion, never registered without that cwd match.

  Attached servers are never stopped by Aiden.
- `start(chatId, workspaceId, {root?, script?})` starts through `backgroundJobs.start` with the description "Run the app for design mode".
  - The job is owned by the starting chat. If that chat is deleted, the job stops, and the status shows Stopped with Start.
  - Design-mode servers don't count toward the per-chat 10-job limit. They reserve their own slot.
- **URL discovery** combines:
  - the dev server's printed URL, from `browserLocalServers()` on the job's output tail (fast);
  - `job.ports` from lsof polling (confirmation).

  When both are available they must agree on the port. The origin is canonicalised to `http://localhost:<port>`.
- **States:** `stopped | installing | starting | running {origin} | crashed {exitCode, tail}`. Changes broadcast as `designApp:status {workspaceId, …}`.
- **Install:** `start` runs the lockfile's install command first (`npm ci` only if a `package-lock.json` exists, otherwise `npm install`; `pnpm install --frozen-lockfile`; and so on) when `node_modules` is missing. This also runs as a background job, so its logs show and it can be stopped.
- **Stops when:**
  - no window has shown this workspace's canvas for 60 s. Presence comes from mounted canvases reporting through `designCanvas:view` (mount, unmount and window close). Switching to another workspace, or leaving design mode, unmounts the canvas. The grace period means a quick switch back doesn't restart it;
  - the workspace is removed or loses folder access;
  - quit;
  - the owning chat is deleted (via `backgroundJobs`).
- The server URL is also passed to `browserService` so the browser panel lists it.

**6.2.4 Tool `design_app`.** Offered with the canvas tools under the same gates (`designCanvasToolsAllowed`, `followThroughAvailable`, plus the `stillAvailable` re-check of design mode and folder access).
- Actions: `status | start | stop | restart | logs {lines} | choose {root, script}`.
- It takes a **script name from package.json and an app root inside the workspace**, never a free-form command.
- **No approval card**, per decision 4. This is recorded explicitly in `workspace-tool-approval.ts` as a reviewed exception ("design-mode dev-server control"), not by omission.
- Installing a *new* dependency or running other commands still goes through `run_command` and its normal approvals.

**6.2.5 UI.** An **app status chip** in the canvas top bar:
- Running: "Vite · :5173".
- Other states: Starting…, Installing…, Crashed, Start.
- Its menu has Start/Stop/Restart, Show logs (the terminal drawer streams the job log read-only) and Choose app… (when several roots exist). *(Amended by S45 and S46: the menu also has Retry, Disconnect, Connect and Connect running server…, and Show logs opens a read-only logs drawer in the canvas, never the terminal drawer.)*

### 6.3 Live app frames

**6.3.1 Frame kind `app`** (schema):
```
{ kind: "app", appRoot: ".", route: "/pricing", viewport: {width: 1280, height: 800},
  scale: 0.5, colorScheme?: "light"|"dark", label?: string, variantOf?: frameId }
```
- `w`/`h` on the canvas are always `viewport × scale`. The URL is computed at render time as the server origin plus the route; the document never stores ports.
- With no server running, the frame shows its last snapshot with a "Start app" overlay.

**6.3.2 Rendering** (`renderer/design/nodes/app-node.tsx`)
- `<iframe sandbox="allow-scripts allow-same-origin allow-forms allow-modals" referrerPolicy="no-referrer">`, laid out at viewport size and CSS-scaled.
- `allow-same-origin` is needed for localStorage, cookies and HMR. The localhost origin is cross-origin to Aiden's `file:` renderer in packaged builds. In `npm run dev` the renderer is on `localhost:<vite>`, which is same-site, so the bridge never trusts site and only uses `postMessage` with `event.source` checks.
- `allow-popups` and `allow-top-navigation` are left out on purpose.
- The main-window CSP adds `http://localhost:* http://127.0.0.1:*` to `frame-src` only.
- App frames count toward the 6-live limit. Others show snapshots (`capturePage`, keyed by route plus file-change generation).
- Interaction follows v1: Move (V) drags frames. Double-click or ↩ enters a frame, and it then takes all pointer, wheel and keyboard input. Esc or a pane click leaves.

**6.3.3 Bridge injection** (`main/services/design-canvas/app-bridge-main.ts`)
- On the main window's `did-frame-finish-load` and `frame-created` → `dom-ready`, for each subframe whose origin is a **registered app origin** (a running `DesignAppServers` origin), it calls `webFrameMain.executeJavaScript(APP_BRIDGE_SOURCE)`. This runs again after every full reload.
- The bridge gets an `__aidenBridge` once-guard and the `aiden-app:` message prefix. It reuses the v1 core (hover-at, pick-at, locate, highlight, anchors, edit-*) and adds:
  - **`inspect-at`**: computed style for the inspector (§6.4.1).
  - **`measure-at`**: box distances to the nearest siblings and parent.
  - **`source`**: React fiber walk giving component name, owner chain and `file:line`. It uses `_debugSource` (React ≤18) or a parse of the `_debugStack` frame (React 19). When neither is available it falls back to `data-aiden-src` stamps.
  - **`route`**: history `pushState`/`popstate` patch and `location` reports, so a frame knows when it navigated inside the app.
  - **`error`**:
    - `window.onerror` and `unhandledrejection`;
    - the Vite error overlay (`vite-error-overlay` element);
    - the Next.js error dialog (`nextjs-portal`);
    - failed module loads.

    Each report carries the message, the first stack frame mapped to a source file, and the kind.
  - **`hmr`**: Vite `vite:afterUpdate` and Next `__NEXT_HMR_CB` / webpack `module.hot` status → "updated".
  - **`blocked`**: counts requests the network filter cancelled (main tells the bridge, which can't see them).
- The tweak query parameters are **not** used for app frames, because they would break routing.
- **Tweaks are for `file` frames only.**
- App frames get a Dark switch: `colorScheme` makes the bridge set `color-scheme`, `data-theme="dark"` and `class="dark"` on `<html>`, which covers Tailwind's class mode and shadcn-style themes. The switch is removed again when it is turned off.

**6.3.4 Network filter** (`main/services/design-canvas/app-network-main.ts`)
- One default-session `webRequest.onBeforeRequest` dispatcher, the only owner of that event, with room for future subscribers.
- For a request whose `details.frame` is a subframe of the main window inside an app frame (the frame or an ancestor has a registered app origin):
  - allow `http:`/`ws:` to `localhost`, `127.0.0.1` and `[::1]`, plus `data:`, `blob:` and the `aiden-design:` bridge;
  - cancel everything else and report it to that frame's status.
- A null `details.frame` (service workers, preconnect) from an app origin is cancelled unless it is loopback.
- Main-frame requests are never touched.
- The navigation guard (`frame-navigation.ts`) pins app frames to loopback origins. External links inside the app are refused, and a frame-level toast offers "Open in browser", which goes to the Aiden browser panel.

**6.3.5 Localhost-only notice.** When a frame has had requests blocked, its title shows a quiet "N blocked" label. Its popover lists the hosts and says: "Design mode only lets apps reach localhost for now."

**6.3.6 Routes**
- `discoverRoutes(root, framework)`, pure, in `app-server-core.ts`, reads:
  - Next.js `app/**/page.*` (route groups dropped) and `pages/**`;
  - TanStack `src/routes/**`, using the `routeTree.gen.ts` path list when present;
  - React Router v7 `app/routes.ts` (simple literal configs only), otherwise Remix `app/routes/**`;
  - Astro `src/pages/**`.
- Dynamic segments are listed with their parameter names, in one syntax for every framework (S79): `[name]`, `[...name]` and `[[...name]]`. A pattern is a route only once every bracket is filled. Discovery reads files only, never runs code and follows no links (S78); S80 has the conventions table and the `/`-plus-canvas.json fallback for every other framework.
- **`.aiden/canvas.json`** (in the repo; Aiden can write it) overrides discovery:
  ```
  { "apps": [ { "root": "web", "script": "dev",
                "routes": ["/", "/pricing", "/blog/hello-world"],
                "params": { "/blog/[slug]": ["hello-world"] } },
              { "root": "design-app", "script": "dev", "mock": true },
              { "root": "docs", "url": "http://localhost:4321" } ] }
  ```
- `routes` replaces discovery; `params` fills single-parameter patterns only; bad entries are dropped silently (S81).
- Canvas UI: **Add ▸ Page from app…** lists the routes with a filter, and dynamic routes take a value (S87).

**6.3.7 Placement while Aiden works**
- `written-pages.ts` becomes route-aware. When Aiden writes or edits a file that maps to a route (a route file under the discovered conventions), that route lands on the chat's page as an `app` frame once per route and is focused.
- Edits to non-route files (components, CSS) place nothing; HMR updates the frames already on the canvas.
- On entry to an empty chat page, the routes the chat wrote are placed, up to 12. If there are none and the chat page is empty, the app's `/` is placed.
- As built (S83): only `write_file` and `edit_file` count; the deepest app root owns a path; a dynamic route lands only with a canvas.json value; one `{snapshot, config}` read per turn and at most 12 per turn; entry takes the newest 12 across written routes and `design/` pages, and the `/` fallback needs a `single` target. A route the person took off is kept in `removedAppRoutes` and never placed automatically again; the person's undo goes in `undoneRoutes` and isn't a removal.

**6.3.8 Responsive viewports**
- Dragging a frame edge changes `viewport` and the page reflows. A live readout shows `1180 × 800`, with ticks at the breakpoints found in the app's CSS (the bridge reads `@media (min-width…)` rules from same-origin stylesheets).
- ⌥-drag changes the frame box only, which clips without reflowing.
- Device menu: iPhone 390×844, iPad 768×1024, Laptop 1280×800, Desktop 1440×900, plus Custom.
- **Add view at width** duplicates the frame with `variantOf`.
- As built (S89–S93): edges change the viewport and keep the scale, and corners keep D15, each as one undo step. ⌥-drag clipping is deferred (S90). The ticks come from same-origin width conditions in px, em or rem, are display-only and never snapped to (S91). The device menu replaces the size text and is the keyboard path for resizing (S92). Add view at width lives in the frame's More menu (S93).

**6.3.9 Page actions** (app frames)
- **Duplicate page as variant (⌘D)**: for file-based routers (Next, TanStack, Astro, Remix flat routes) it copies the route file to `<name>-v2` deterministically, as a main-side file op with undo, and places the new route beside the original with `variantOf`. For config routers, Aiden does it.
- **Delete page**: moves the route file to the system Trash, with undo restoring it. It is refused for routes not owned by a single file.
- **Hide from canvas**: canvas-only, as in v1.
- As built (S94–S99, S101): ⌘D duplicates the page only with exactly one live app frame selected, and canvas keys are ignored while an overlay is open (S94). The owner file and the `-vN` name follow S95, with a refusal table. Delete page is **Move page file to Trash…**, confirmed first, with Undo writing the file back and redo not trashing again (S96), through an in-memory ledger (S97). Hide from canvas is **Remove from canvas** (S98). Both file actions need a writable workspace and are desktop-only, with no Aiden tool (S99). A TanStack copy's route literal is rewritten or refused (S101).

**6.3.10 Export and snapshots**
- Snapshots: unchanged `capturePage` of the main window.
- Export (`frame-render.ts`): app frames render in the hidden window on a dedicated `aiden-design-live` partition, whose own `webRequest` applies the same loopback filter. The bridge is injected for tweaks and dark mode. Settle waits for `load` plus 500 ms idle, with a 15 s cap for cold compiles.

### 6.4 See and point

**6.4.1 Inspector (Inspect tool, X)**
- *As amended for 4a (S118, S119, S120, S122, S146, S148): a canvas tool exclusive with Comment and drawing, on live frames only, picking from the canvas without entering; colours as hex from rgb, srgb, oklch and oklab; sources resolved by main; token names wait for Phase 5.*
- A new tool in the toolbar, separate from Comment. **Comment stays on C, unchanged.**
- It reuses the Comment tool's pick machinery (hover outline, `pick-at`), but its result is a popover anchored to the element.
- It shows:
  - a selector breadcrumb, the React component name and `file:line`;
  - size;
  - font family, size, weight, line height and tracking;
  - padding, display, gap and align;
  - radius;
  - colour and background in hex.
- A value matching a token (§6.6.2) shows the token name. *As amended for 5a (S214, S221, S256, S262): app frames only, behind the flag; a value on no scale gets a soft Off scale label naming the nearest token; a sources line names where each class's tokens came from.*
- Works on `app` and `file` frames.
- Actions:
  - **Ask Aiden**: adds an element chip to the composer (§6.4.3).
  - **Comment**: opens the Comment tool's box on the same element.
  - **Copy reference**.
- ⇧-click with Inspect adds a chip directly.

**6.4.2 Measure.** With Inspect active, hold ⌥ to show distances from the selected element to the hovered one, or to the parent edges. ⌥S keeps a measurement as a canvas mark that `canvas_read` lists. *As amended for 4a (S121): inside one frame only; ⌥S kept measurements move to 4c.* *As amended for 4c (S195–S199, S205–S207, S211): a kept measurement is a field of its app or file frame (20 per frame, 100 per page), found again by selector and tag only, drawn in canvas units and shown stale when an end can't be found; its label opens a popover to remove it, and `canvas_read` lists the page's measurements. ⌥S and Keep arrive with 4b's inspector changes.*

**6.4.3 Element chips**
- *As amended for 4a (S123, S124, S144, S145): at most 8 per chat in memory, sent as "Design elements.txt" plus pictures, back on a failed send, cleared when design mode is confirmed off or the workspace changes.*
- An Inspect click with ⇧ (or Ask Aiden) adds a chip above the composer: component name, route, viewport, selector, `file:line` and a crop picture.
- On send they become an `<attached-design-elements>` block, modelled on `<attached-design-comments>` with the same data-not-instructions guard.
- Chips clear after send. Unlike comments they are not stored on the canvas.

**6.4.4 Change feedback**
- *As amended for 4b (S150–S155, S170, S176, S184): main watches each running app's files (one recursive watch on macOS, a capped per-folder walk on Linux), skipping hidden, `node_modules` and build folders; a burst reports once with Aiden's own file name when Aiden wrote it. A frame counts when its page changed in the save's window (`hmr`, a reload's `ready`, or `settled` after `expect-update`); a frame showing an error never counts. The dot clears after a second at least half in view with the window focused.*
- After a save that reaches app frames (HMR "updated" from their bridges, or a reload), a toast reads "`Header.tsx` saved · 3 frames updated". The file name comes from the watcher's own-write record when Aiden wrote it, otherwise "Updated 3 frames".
- Updated frames get a dot on their title until they are next in view and focused. Clicking the toast fits them.

**6.4.5 Error frames**
- *As amended for 4b (S156–S161, S169, S177–S180, S183, S185, S188): one error per frame (server over load over page; the first page error kept with "+N more"), shown as a card over the frame's last picture with Fix with Aiden, Copy, and Show page, Reload or Retry; page sources mapped through the module's inline map and resolved by main; failed loads (network codes and HTTP ≥ 400) come from main; a crashed server's card shows its last 20 cleaned, redacted log lines, and the status chip menu adds Fix with Aiden; error chips are their own kind and carry no picture.*
- A bridge `error`, a crashed server or a failed load turns the frame into an error state: the message, the mapped `file:line`, and **Fix with Aiden** (queues the error with its stack as an element chip with text "Fix this error") plus Copy.
- A crashed server shows the last 20 log lines in the chip menu, with the same button.

**6.4.6 Navigation**
- ⌘F: find a frame by title or route. *As amended for 4c (S191, S192, S202–S204): `designCanvas.find`, rebindable, lists every page's frames but lines and hidden ones, the page on screen first, 50 at most, as a combobox; Enter shows the page and selects the frame.*
- A minimap toggle (xyflow `MiniMap`, off by default). *As amended for 4b (S164, S182): app frames with an error are tinted with the solid danger colour.*
- **Tidy up** (⇧T, S138, S193, S208): the person's version of `canvas_arrange` on the selection, or on the page; lines, locked and hidden frames stay, and it is in Properties.
- **Copy as image** (⇧⌘C, or ⌥⇧⌘C; Ctrl+Shift+C and Ctrl+Alt+Shift+C off a Mac; S139, S194, S209): the selection's on-screen part or the view to the clipboard, with the canvas's chrome hidden and kept measurements left in; main writes the clipboard, no file.

### 6.5 Agent surface

- New tool: `design_app` (§6.2.4).
- New tool: `design_system` (§6.9).
- Changed tools:
  - `canvas_place_frame kind app {route, viewport|device, scale?, page?, duplicate?, variantOf?}`;
  - `canvas_update_frame` takes `route`, `viewport` and `colorScheme`;
  - `canvas_page use`;
  - `canvas_read` lists app frames with route, viewport, live state, errors and blocked count. As built (S85): `device`, `variantOf` (by id) and `label` on place; `route`, the viewport, `device` and `label` on update, keeping scale; `blocked` is a count only, and errors move to Phase 4. *As amended for 4b (S162, S181): `error {origin, message, source?, more?}` from main's bounded store, fed by the canvas and cleared by run, route and removal, with server errors from the app's status and an `aboutErrors` data note.*
  - `design_app {action: "routes", root?}` lists an app's routes (S82).
  - `canvas_read {snapshot: true}` is unchanged.
  - *As amended for 5b (S235, S242):* `canvas_place_frame kind styles {title, appRoot}` (both required; `appRoot` a detected app root) places one Styles frame per app root per page and answers `already` for a second; `canvas_duplicate` of a lone one is refused, and `canvas_update_frame {page}` onto a page that has one is refused whole. `canvas_read` lists a Styles frame with the base summary fields and `appRoot` only, nothing about the file. With the flag off, Styles frames are stripped before any tool describes or finds a frame, and the kind enum and schema are unchanged.
- New tool: `design_inspect {frameId, selector | point, limit?, picture?}`, which returns the inspector values and source (and optionally a fresh 1× PNG screenshot of the frame's settled viewport), so Aiden can check its own work. It replaces v1's page-inspect paths for app frames; `file` frames keep the v1 behaviour. *As amended for 4a (S126, S147): `limit` 1–5, a fresh load in an export-registered hidden window, one at a time per workspace, 10 per turn, 30 s, page-reported output fenced as data with only resolved sources, offered only where `design_app` is.* *As amended for 5a (S230, S265): each element adds `tokens` and `offScale`, and the answer adds `tokenSources` and `tokenScales`, when the page reports its variables and DESIGN.md reads cleanly; token text stays fenced as data.* *As amended for 6a (S408) and F4: works on both app frames and component cards (component card pictures verify `#aiden-card-root` mount readiness); optional `picture: true` (with a selector/point or on its own) captures a 1× PNG in the same hidden window (bounded to 1024×1280 and 512 KiB, gated on `seesImages`, reporting exact scale/coverage hints without extrapolating clipped pixels, and always appending a page-data warning line for the screenshot).*
- App text edits (4b, S163, S171–S173, S186, S187, S189): Inspect's **Edit text** on a live app frame enters it and edits the element in place; Enter or a click away commits, Esc cancels, and the page's own nodes and words go back. The change becomes a text-edit chip (`changes` for plain text, otherwise `after`), and Aiden edits the source.
- **Where Aiden's work lands (S84, rewritten in 3b):**
  - Every placement (the tool, written routes and entry) goes on the page the turn resolves, in S18's order: the page shown this turn, then the message's page, then the chat's kept view, then its claimed page (`chatPages[chatId]`), then the first page.
  - A tool call that names a page uses that page.
  - The person's Add ▸ Page from app… uses the page on screen, sent with the call and checked by main.
  - A canvas opened with no saved view shows the chat's claimed page.
- Rewritten **prompt section and `aiden-design` skill**:
  - Design in the real app: routes and components, using the app's styling system.
  - Start the app with `design_app` when it isn't running.
  - Prefer `.aiden/canvas.json` for route lists and dynamic params.
  - Use the chat's own page.
  - Variants as route copies grouped together.
  - Show at most 3 directions, then Adopt.
  - Keep `data-aiden-comment` handling for comments: in JSX, add `data-aiden-comment` props. (Moved to Phase 4 with source mapping, S86; the live skill's No web app section keeps the v1 HTML method.)
  - Follow the app's `DESIGN.md` as the source of truth, and keep it and the code in step (§6.9).
- Text editing inside a page (P4h) works on app frames only through Aiden, because the source is JSX. "Plain" edits become a queued element chip with the before and after text, and Aiden makes the edit.

### 6.6 Explore and consistency

**6.6.1 Directions and Adopt**
- **Explore 3 directions** on an app frame (a frame menu item, or Aiden on request): a group with the original and up to 3 variant routes (`/pricing-v1`…), all live.
- **Adopt v2** on a variant:
  - deterministic for file routers: replace the original route file's contents with the variant's;
  - delete the variant files (to the Trash);
  - collapse the group to the original frame.

  It is one undoable step. For config routers, Aiden adopts.

*As amended for 5c (S244–S252, S330–S377):* Explore 3 directions is a More item on any live app frame that adds a `directions` chip for the set's original and sends nothing; Aiden writes `-v2`…`-v4` and its routes join the original's variant set. A direction is a same-page set member whose path is the original's `-v<n>` (2–9). Adopt v<n>… (More, and a header button) asks main for the file plan (`designCanvas:appAdoptPlan`), shows it in an `alertdialog` with Cancel focused, then `designCanvas:appAdopt` rewrites the original route file in place through one race-safe handle, moves every direction file of the set to the Trash and takes every direction frame off, as one canvas step. Undo and redo go through 3c's page-file ledger, check every file first and act only when all are as Adopt left them. Rollback never deletes. Refusals offer Ask Aiden to adopt (an `adopt` chip); Aiden has no Adopt tool. One `design_direction_adopted {}` per committed Adopt.

**6.6.2 Tokens and drift**
- The token set comes from, in order:
  1. the app's **`DESIGN.md`** tokens (§6.9), which are normative;
  2. otherwise every `--*` custom property the bridge finds on `:root`/`html` (this covers Tailwind v4 `@theme` and shadcn-style variables);
  3. otherwise a scale derived from frequency: the most-used font sizes, radii, spacing and colours across the frame.
- With a `DESIGN.md`, the check also reports **code drift**: a DESIGN.md token whose matching CSS variable in the running app has a different value (for example `colors.primary` `#1A1C1E` against `--color-primary: #1B1C1E`). Each drift offers **Update code** or **Update DESIGN.md**, and either one goes to Aiden.
- The inspector flags off-scale values: radius, gap, padding, font size and line height not in the token set, and colours with ΔE above 2 from every token colour.
- **Consistency check** (frame or page menu) scans visible elements in the live frames and lists drifts grouped by property and value, with element chips. **Fix all with Aiden** sends them as one block.
- *As amended for 5a (S215–S226, S253–S264): sources apply per token class; CSS variables are classed by value, then name; the frequency scale covers 80 %; colours by CIEDE2000 > 2, drift exact by 0.4.0's export names; the check reads at most 12 live frames' visible elements, takes its ticket at the gesture and keeps results in memory; results show in the side panel's Checks tab; drifts and groups go to Aiden as `drift` and `consistency` chips.*

**6.6.3 Styles frame.** A new native frame kind `styles {appRoot}`, drawn by Aiden's renderer. It is a live view of the app's `DESIGN.md`:
- **Tokens:** colours (with `light`/`dark` groups side by side), typography levels set in their own fonts, rounded, spacing and motion. Motion shows as small previews that respect Reduce Motion.
- **Component tokens.**
- **The Overview and Do's and Don'ts prose.**
- **Lint findings** from §6.9, such as "button-primary contrast 3.9:1".

It updates when the file changes. Without a `DESIGN.md` it shows the app's CSS-variable snapshot with a **Draft DESIGN.md** button. Clicking a swatch or a type level adds a chip ("Change `colors.primary`").

*As amended for 5b (S235–S242, S315, S316, S319, S322–S324):* `styles {title, appRoot}`, 960 × 720 with a 480 × 360 per-axis minimum, never live, one per app root per page on every place, copy, move and parse path, placed by Add ▸ Styles frame, `canvas_place_frame` or after a written draft. Its sections are Colors, Typography, Rounded, Spacing, Components, Guidance (Overview and Do's and Don'ts as plain text) and Findings; there is **no motion section**, because 0.4.0 has no motion group (S38). Fonts never load: a strict family check refuses unsafe names ("Can't show this font family"), and a local canvas width probe says "Not installed here". Main watches the file's folders while a frame is mounted on a shown canvas (S238) and the frame re-reads on each change; a failed watch shows "Changes to DESIGN.md show when you reopen this canvas.". The no-file state reads the first live app frame's root variables and adds a `draft` chip for Draft DESIGN.md; items are entered like an app frame and add `token` chips. Findings are shown as the linter reported them.

### 6.7 Component cards (Phase 6; own spec first)

- A canvas-file convention under `.aiden/`:
  - `*.canvas.tsx` beside components, where each named no-argument export is one card;
  - `.aiden/canvas/setup.tsx` wraps every card with CSS, fonts, providers and mocks.
- Rendering needs an Aiden-owned board route. The likely shape is a second Vite dev server started with a config that extends the app's own and adds an Aiden plugin serving `/__aiden/board?files=…`, sliced into frames.
- Next-only apps need shims for `next/*` modules so their components render under Vite.
- This is the largest unknown, so it gets its own spike and spec before any build. Phase 6 is not blocked by, and does not block, Phases 1–5.

### 6.8 Workspaces without a runnable web app

Design mode runs only `web` apps live. Everything else is designed through **React mocks**: Aiden builds mock screens in a small Vite + React app (the *mock app*) and iterates on them on the canvas like any live app. When there is no `web` app and the person asks Aiden to design something, **Aiden asks first** through the question card. There are two cases.

**React projects that aren't web apps** (`react-nonweb`, for example an Electron app like Aiden itself). The question: "This is an Electron app, so it can't run on the canvas. Make React mocks of its screens in design-app/ to iterate on?"
- The mock app reuses the project's own UI where it can:
  - a Vite alias to the project's React source (for example `@app` → `../src/renderer`);
  - the project's global CSS and design variables;
  - its fonts.
- Desktop-only APIs are stubbed in `design-app/src/stubs/`. That covers the preload bridge (for example `window.electron` / `window.api`) and node or electron imports, which are aliased to stub modules, with mock data, so real components render in a browser.
- Each design iteration is a route in the mock app (`/settings`, `/settings-v2`, …). It's either composed from the project's real components or hand-built in React when a component can't render outside the app.
- Aiden says which parts are real components and which are mocked.
- Moving a chosen direction back into the real app is an ordinary coding task. Aiden ports the change into the project's source, outside the canvas.

**No React or web app at all.** The question: "This folder has no web app. Add a small React app in design-app/ to design in?" On yes, the mock app is a plain starter with no aliases or stubs.

In both cases, on yes, Aiden:
- scaffolds the mock app at `design-app/`, its own package with a `package.json`, from the template bundled in `resources/design-app-template/`. It never uses `design/`, which may hold v1 files. If `design-app/` exists and isn't a mock app, it uses `design-app-2/`;
- includes a starter `DESIGN.md` and its generated `theme.css` (§6.9);
- writes `.aiden/canvas.json` with `apps: [{root: "design-app", script: "dev", mock: true}]`;
- starts it. The install runs the person's package manager against the npm registry; that is the tooling's network, not an app frame's;
- places `/`.

On no, Aiden works with notes, shapes and flows only.

If Node can't be resolved, or the install fails, the status chip shows the reason. Aiden says how to fix it (install Node from nodejs.org or Homebrew, or check the network for the install) and offers Retry.

The old `design/*.html` mockup flow is retired from the skill. Existing HTML files still frame as `file` frames.

### 6.9 DESIGN.md: the design system source

Design mode adopts Google Labs' open [DESIGN.md format](https://github.com/google-labs-code/design.md/blob/main/docs/spec.md) (Apache-2.0; spec version `alpha`; CLI and library `@google/design.md` 0.4.0) as the one place an app's design system lives. It is a Markdown file with YAML design tokens:
- **Token groups:** `colors`, `typography`, `rounded`, `spacing`, `motion` and `components`. Groups such as `light`/`dark` and `sm`–`xl` are allowed.
- **References:** `{path}` references between tokens, and `@file#fragment` references to other files.
- **Prose sections, in a fixed order:** Overview, Colors, Typography, Layout, Elevation & Depth, Shapes, Motion, Voice & Content Strategy, Components, Do's and Don'ts.

Aiden follows the tokens as normative values and the prose as guidance.

**Where it lives**
- `DESIGN.md` in the app root, or in the nearest folder above it up to the workspace root.
- A monorepo may have one per app, or one shared at the workspace root.
- `.aiden/canvas.json` can point an app at a specific file (`apps[].designMd`).
- References inside it resolve from its own folder, as the spec requires.

**Reading and checking** (`main/services/design-canvas/design-md/`)
- Bundle `@google/design.md` **pinned exactly** at `0.4.0` (an alpha format, so it is upgraded only deliberately). Import only the `@google/design.md/linter` entry point and call its `lint(content)` in main: never the CLI, no `npx` and no network. The library reads its own bundled `spec-config.yaml` beside its code at load time, so the packaged-build smoke check runs `lint()` once from inside the asar (§11).
- The parsed design system and the findings are cached per file version and re-linted when the watcher sees the file change. *As built (S35, S238): reads stay on demand and cached by content hash; 5b's watcher only tells a shown Styles frame to read again.*
- Findings go to the Styles frame, `canvas_read` (a one-line summary) and the `design_system` tool.
- Phase DM changes how this works: see S34–S38 and S44 in §12.

**Agent surface**
- New tool `design_system {action: "read" | "lint" | "export", appRoot?, format?}`:
  - `read` returns the parsed tokens, the section list and any omitted sections;
  - `lint` returns the findings;
  - `export` returns the library's `css-tailwind`, `json-tailwind` or `dtcg` output for Aiden to apply to the app's styling.
- The design-mode prompt's volatile line names the active `DESIGN.md` and its lint counts.
- The `aiden-design` skill:
  - treats DESIGN.md as the source of truth;
  - uses its tokens (never one-off values) when writing UI;
  - uses its Voice & Content Strategy for copy;
  - when a design change adds or alters a token, updates `DESIGN.md` in the same turn, keeping section order and YAML validity, and runs `lint`;
  - keeps the app's CSS variables in step with it, using `export` as the starting point.

**When there isn't one.** When Aiden starts designing in an app without a `DESIGN.md`, it asks once through the question card: "No DESIGN.md yet. Draft one from the app's current styles?"
- On yes, Aiden drafts it from the bridge's token collection (§6.6.2), the app's Tailwind theme or CSS, and its fonts. It fills only the sections it has evidence for, lists the rest under `omitted`, lints it, and puts a Styles frame on the chat's page.
- The person can also choose **Draft DESIGN.md** on the Styles frame.
- *As amended for 5b (S239–S241):* the draft's second source is the running app's root CSS variables, read by main through a token-only hidden-window probe (not the bridge), with one 10 s deadline and nothing kept. Draft DESIGN.md adds a `draft` chip and doesn't touch S40's offer log. At a turn's normal end, the first written draft places one Styles frame on the turn's page, in attended desktop workspace turns only.

**Mock apps (§6.8).**
- The scaffold ships a starter `DESIGN.md` and a `theme.css` generated from it (`css-tailwind` export), so mocks follow the system from the first screen.
- For a `react-nonweb` project, Aiden drafts the mock app's `DESIGN.md` from the project's own CSS variables and fonts. The mock's styling stays faithful to the real app, and the same file can later be adopted at the project root.

**Component cards (Phase 6).** The DESIGN.md Components section can point at canvas files with external references (`@src/components/Button.canvas.tsx`). The Styles frame links each referenced component to its cards.

### 6.10 Analytics

Registry additions, each with a docs row and a test. No paths, routes, URLs or names. Each event lands in the PR of the phase that introduces its feature, not in Phase 7.
- `design_app_started {framework, manager, outcome: running|crashed|failed}`
- `design_app_frame_added {source: person|aiden, device_bucket}` (3b, S88: `phone` ≤ 480, `tablet` 481–1023, `laptop` 1024–1439, `desktop` ≥ 1440, from four call sites, each after commit; 3c, S100, adds Add view at width and Duplicate page as variant as call sites 5 and 6)
- `design_point_used {action: inspect|ask|comment}` (4a, S127: from main through `designCanvas:pointUsed`; inspect once per activation that inspected something, ask per chip added, comment per comment saved from the inspector; nothing from `design_inspect`)
- `design_drift_checked {count_bucket}` (5a, S227: from main through `designCanvas:driftChecked`, once per check a person finished; the count of drifts and off-scale groups, bucketed)
- `design_direction_adopted {}`
- `design_md_drafted {source: app|mock}` and `design_md_linted {errors_bucket, warnings_bucket}`

### 6.11 Docs and onboarding

Each phase's PR updates the docs its own change makes stale (AGENTS.md). Phase 7 is left with the onboarding art and the final pass over the user guide.

- Update the README feature line, `PRODUCT.md`, `docs/keyboard.md` (X Inspect, ⌥ and ⌥S measure, ⌘F, ⇧T, ⇧⌘C and ⌘D on app frames) and `docs/plans/README.md`.
- Add a new `docs/design-mode.md` user guide covering `.aiden/canvas.json` and the localhost-only rule.
- The onboarding Design Mode tile and `DesignModeArt` are redrawn to show live route frames with an inspector popover.

## 7. Testing

- DESIGN.md: draft generation from token snapshots, lint wiring over fixture files (valid, broken ref, low contrast, duplicate section), lookup from app root to workspace root, `canvas.json` override, and code-drift matching of DESIGN.md tokens to CSS variables.
- Pure cores, with fixtures:
  - `detectWebApp`, `discoverRoutes` (Next, TanStack, Remix, React Router, Astro fixtures), lockfile detection;
  - URL-from-output parsing, state transitions;
  - v3 schema parse with `chatPages` invariants;
  - the view store, page reassignment, the token and drift scoring, Adopt file plans.
- Main services:
  - `DesignAppServers` against a fake `backgroundJobs`;
  - the network dispatcher with fabricated request details (allow and cancel table);
  - the navigation guard;
  - injection, with a fake `webFrameMain`;
  - `design_app` tool behaviour and gates;
  - canvas-tools per-chat page semantics, including two chats on one canvas.
- Bridge: run the real script in happy-dom (as v1 does) for inspect, measure, the source walk on a fake fiber, error capture and the once-guard.
- E2E (Cua Space, plus the host for darwin paths):
  - A fixture Vite + React app in `tests/fixtures/design-live-app/` is started by `design_app` through the fake model. It has no dependencies of its own: the E2E setup symlinks its `node_modules` to the repo root's, which already carries `vite`, `@vitejs/plugin-react` and React 19. Detection then sees `node_modules` and skips the install, so E2E never touches the network. The install path is covered by unit tests against a fake `backgroundJobs`.
  - Two routes appear live (3a). An edit to a component updates both frames and shows the toast (4).
  - The Inspect popover shows the right values.
  - A frame fetching `https://example.com` gets cancelled and shows "1 blocked".
  - A thrown error shows Fix with Aiden (4).
  - Two chats on one workspace keep separate pages, with no page jumps.
- Existing design specs move to the v3 file key.

### Phase 5b amendments (2026-11-29)

From the 5b plan (`docs/superpowers/plans/2026-11-29-design-mode-v2-p5b-styles-frame.md`), which planned the Phase 5 plan's outline S235–S243 in full, plus three decisions made while building it (S322–S324). They win over §6.5, §6.6.3, §6.9, S35 and S37 where they disagree. What was built differently is in the 5b plan's As built. 5a's S213–S234 and S253–S268 aren't recorded here yet.

- **S235 (5b; §6.6.3, §6.5).** `styles {title, appRoot}`, `appRoot` checked like an app frame's, document version 3 with no migration; 960 × 720, a 480 × 360 per-axis minimum (`designMinBox`), never live. One per app root per page on every path: placing answers `already` inside `store.update`; ⌘D and `copyFrames` skip Styles sources; `canvas_duplicate` refuses a lone one; `moveFramesToPage` keeps back one whose target page has one and `canvas_update_frame {page}` then refuses the whole move; `duplicatePage` copies it; the parser keeps the first per `(pageId, appRoot)`. Placed by Add ▸ Styles frame (`designCanvas:placeStyles`, through `liveChat`, `isAppRoot` and the picker's apps, one undo step) and `canvas_place_frame kind styles` (`title` and `appRoot` required; the frame's own position and size are taken, clamped per axis). `canvas_read` lists the base summary fields plus `appRoot`, nothing about the file. Flag off: the frame stays in the document and saves keep it, but the canvas, Layers, fit, selection and Copy as image skip it, and every tool lookup, count, connector end, `canvas_page` count and `canvas_arrange` set leaves it out; the flag-off tool schema is unchanged. Named "Styles" with lucide's `Palette`.
- **S236 (5b; §6.6.3, S38).** Header: the app's label, the path and lint counts. Sections in order: Colors (light and dark paired by name, others in file order, alpha over a `.design-alpha-checker` built from two surface tokens, borderless `shadow-control` swatches), Typography, Rounded, Spacing, Components, Guidance, Findings; an empty section is one line. Drawing clamps: size 6–96 px, radius 0–48, spacing 0–480, line height 0–192, letter spacing ±48; `rem`/`em` at 16 px. No motion section. A family is used only through `safeStylesFontFamily` (≤ 8 families, ≤ 200 characters, `[A-Za-z0-9 _.-]`, else the whole value is refused: "Can't show this font family"). Fonts never load; "Not installed here" comes from a canvas width probe against monospace and serif, not `document.fonts.check`; generic families count as installed and a throwing measurer counts as installed. Status words are shared (`design-md-status.ts`); an unknown status says "This DESIGN.md can't be shown right now.". Below 25 % zoom: section names and counts.
- **S237 (5b; §6.6.3, §6.9, S266).** The lint worker reports `components` from 0.4.0's `state.components` (≤ 40 × 20, names and values ≤ 200), an unresolved reference as `kind: "unresolved"` with its `{ref}` text; `prose.ts` keeps the Overview and Do's and Don'ts bodies as `p` and `li` blocks (≤ 60, ≤ 4 KiB each) from the same pinned read, with a linear link scanner. The reader caps again; `design_system read` is unchanged; `designCanvas:designSystem` adds both, and its `missing` reply adds the draft `target`. Drawn as text nodes only.
- **S238 (5b; S35, §6.9).** `DesignMdWatcher` in `design-md/watcher.ts`: per `(workspaceId, appRoot)`, non-recursive watches filtered by name on the located file's folder, a linked file's target folder, the lookup path (≤ 8) whenever no `canvas.json` override is in force, an override's folder or its nearest existing ancestor, `.aiden/` for `canvas.json`, and the workspace root for `.aiden`. Every folder passes 4b's `confinedFolder` and is pinned (Linux: `/proc/self/fd/N` from `linuxPinFolder`; macOS: `O_NOFOLLOW_ANY` without `O_NOFOLLOW`, `stillAt` before and after the watch starts). 150 ms debounce; each matched event re-locates. Driven by `designCanvas:stylesWatch (chatId, {seq, appRoots})` from the mounted frames on the shown page, `seq` per chat, ≤ 8 app roots per chat, 64 folders in all. Cleared by an empty list, window reset (`createSenderResets`, one callback per key per sender), design mode off by either path (`createDesignModeExit` for Aiden's), delete, move, `forgetWorkspace`, the flag reading off and quit. A failure closes that app root's watch for every chat, logs one code, and after the watch has opened broadcasts `designCanvas:designSystemChanged {workspaceId, appRoot, watchFailed: true}`; the frame says "Changes to DESIGN.md show when you reopen this canvas.". No retry, no polling, no analytics. *As amended in 6b (S428, `m-r2-1`, `m-r2-2`):* `DesignMdWatcher` also opens best-effort watches on up to 8 referenced `*.canvas.*` parent folders per app root (supplied via `refTargets` using `DesignMdReader.readComponentRefs` pinned to the located `DESIGN.md`) within the remaining 64-folder budget; ref-folder watch failures never fail `DESIGN.md`'s watch, and primary `DESIGN.md` watches evict existing ref-folder watches before hitting the 64-folder cap.
- **S239 (5b; §6.6.3, §6.9, S40).** With no `DESIGN.md`, the frame shows the root variables of the first live app frame of that app root on the shown page (top, then left), through 5a's token read, titled with the frame's document title, or the start-the-app line. Draft DESIGN.md adds a `draft` chip, leaves the frame and focuses the composer; it doesn't send and writes nothing to S40's offer log.
- **S240 (5b; §6.9, S37).** `design_system draft` for a running app also runs `readAppTokensForDraft`: one 10 s deadline over the inspect slot, the load and the script; the origin re-check and `clearSettled` after the slot; `/`, else the first concrete route; a tokens-only script from 5a's page cores. `liveTokenSnapshot` and `mergeDraftSnapshots` merge colours (live wins, ≤ 16), fonts (≤ 4, ≤ 120 characters), radii and spacing (≤ 8 each) in px. Wired only with the flag on in attended desktop workspace chats. Any failure drafts from files alone; nothing is kept.
- **S241 (5b; §6.9, S37, S43).** At a turn's normal end, the first drafted target that is now a file places one Styles frame for its app root on the turn's page (Aiden's, focused, titled with `designAppLabel`), unless the page has one; each placement is caught alone, so `design_md_drafted` and the offers still settle. Wired only when `designStylesPlaceable` holds (flag on, workspace chat, not a Bot or the assistant, not windowless, canvas-holdable, `canvas_place_frame` not excluded), with the written-page guards re-checked before the save.
- **S242 (5b; §6.6.3, §6.5).** A Styles frame is entered like an app frame (double-click or Enter; Esc or a click away leaves), with roving arrow keys per section and Tab between sections. `token` chips (`{appRoot, token, value, designMdPath}`, "Change <token>", one per app root and token) and `draft` chips (`{appRoot, target}`, "Draft DESIGN.md", or "Draft DESIGN.md for <appRoot>" outside `.`, one per app root) count toward the 8, carry no picture, ride under 5a's data guard line, and give "Please change these design tokens." or "Please draft a DESIGN.md." when the block holds only one kind. Three live-skill lines teach Aiden the `styles` kind and both entries.
- **S243 (5b; §6.10, S5).** No analytics, network, background work or file writes of 5b's own; no Remote, native or CLI change. Two invokes (`designCanvas:placeStyles`, `designCanvas:stylesWatch`), one broadcast (`designCanvas:designSystemChanged`), and the widened `designCanvas:designSystem`.
- **S322 (5b, build; S238).** The chat service clears a chat's Styles watches beside each `designGrants.revokeChat`: design mode off, a move, an attach, and both delete paths, rather than in `releaseChatContext` or `invalidateChatWorkspaceContext`. `createDesignChatCleanup`'s `forgetChat` clears them first, on every scope and before any await, so a canvas write that fails later still leaves no watch.
- **S323 (5b, build; S238).** The watcher's `locate` dependency takes the workspace path and the app root (`designMdWatchLocation` by default), and the confinement is injectable. New app roots in one list open one after another, so which root the 64-folder cap falls on is deterministic.
- **S324 (5b, build; S238).** The workspace root is always watched for `.aiden`, so creating or removing it re-locates, and every matched event re-locates. A root whose watch failed is forgotten and tried again only on the next watch list.
- **S315 (5b, code review 1; S238).** The DESIGN.md watch keeps a folder only while the folder at its path is still the pinned one (same `dev` and `ino`); on Linux an event naming the held folder itself also forces a re-pin. A folder deleted and made again, or swapped by a rename (a branch switch), is pinned again on the next re-locate. Every folder isn't re-pinned on every re-locate, because on macOS each new watch restarts libuv's shared FSEvents stream.
- **S316 (5b, final E2E; S239).** No frame event says a lazily loaded stylesheet has landed, so the missing state's read of a live page's root variables is tried again at 1 s and 3 s after a page load (`ready`, `hmr` or `scheme`) when it finds none or fails. A read that finds variables, a newer event or the frame leaving ends it. These are reads of the iframe only, at most three per load, with no network.
- **S319 (5b, code review 1; S242).** An entered Styles frame keeps its keys: keys without ⌘, Ctrl or ⌥ stop at the frame (no nudge, delete or letter shortcut), ⌘ shortcuts still reach the canvas, and Esc leaves. Draft DESIGN.md is a button only while the frame is entered.

### Phase 5c amendments (2026-11-29)

From the 5c plan (`docs/superpowers/plans/2026-11-29-design-mode-v2-p5c-directions-adopt.md`), which planned the Phase 5 plan's outline S244–S252 in full, its plan review rounds (S330–S356) and the decisions made while building it (S357–S369). They win over §6.5, §6.6.1, S86, S93–S101 and S268 where they disagree. What was built differently is in the 5c plan's As built.

- **S244 (5c; §6.6.1).** Explore 3 directions is a More item on every live app frame. It adds a `directions` chip `{appRoot, frameId, route, title}` for the set's original ("Explore directions: /pricing"), puts focus in the composer and sends nothing; there is no brief or count popover, since the person's message says what should differ. Aiden writes `<route>-v2`…`-v4`.
- **S245 (5c; §6.6.1, S93, S95).** A direction is a frame with `variantOf` in the original's set on the same canvas page, whose page path is `variantBase(original)-v<n>` with `n` 2–9 read from the path, where the original's own path isn't a `-vN`. Views of the original (other widths) stay views. Directions on other canvas pages count for removal.
- **S246 (5c; §6.6.1).** Adopt v<n>… in a direction's More, and an Adopt header button (named "Adopt v<n> into <original route>", folding into More when compact). The plan comes first; the `alertdialog` lists the original's file, every direction file to the Trash and the frames that leave, with Cancel focused. Refusals show their reason and, where Aiden could still do it, Ask Aiden to adopt.
- **S247 (5c; §6.6.1, S96).** `designCanvas:appAdopt (chatId, {frameId, workspaceId, expect})`: 3c's gates, the plan, `expect` compared, the bytes read; then one `store.update` (`byPerson`) whose `beforeWrite` takes every file lock in sorted order, re-reads with `singleLink`, rewrites the original in place and moves the direction files to the Trash; a rollback that never deletes and names `unrestored`; then the step broadcast, the ledger record, the event and focus.
- **S248 (5c; S97, §6.6.1).** The ledger's `adopt` record keeps the original's before and after bytes and each direction's bytes. Undo runs when its frames come back, redo on the save's `redoneRoutes`; each checks every file first and then acts. A hand removal drops the record. Failures broadcast a page-file outcome.
- **S249 (5c; S95, S101).** Refusals in order of the data they need: gates; the walk and de-duplication (`not-direction`, `config-router`, `dynamic`, `layout`, `no-file`, `several-files`, `truncated`); `convention`; `special-files` for the direction's folder; the reads (`not-regular`, `too-large`); `relative-imports` and `route-literal` (the TanStack literal accepted from either id); the size totals. Each has one plain sentence.
- **S250 (5c; §6.6.1, §6.5).** Ask Aiden to adopt adds an `adopt` chip with main's reason, one per set original (another direction's replaces it). Aiden adopts with its normal file tools. There is no Adopt tool.
- **S251 (5c; §6.5, S86).** The live skill says to make at most three directions that differ in a way that matters, named `-v2`…`-v4` and placed with `variantOf`, then tell the person to press Adopt; for a config router, or when asked, to adopt itself. It also teaches the `directions` and `adopt` chip entries. The live prompt section says "Keep at most three directions; the person adopts one with Adopt." This replaces S86's "ask which to keep".
- **S252 (5c; §6.10).** `design_direction_adopted {}`, sent from main once per committed Adopt. Refusals, rollbacks, undo, redo, Ask Aiden to adopt and Aiden's own adoption send nothing.
- **S330 (5c; S268).** The redo signal is `redoneRoutes` on `designCanvas:save`, mirroring `undoneRoutes`.
- **S331 (5c; §6.6.1).** `designCanvas:appAdoptPlan (chatId, {frameId})`: main decides the plan from its stored canvas and its own walk; the renderer's `expect` is only compared.
- **S332 (5c; S85, 3b).** Directions Aiden writes join their set: `canvas_place_frame`'s reuse branch with `variantOf` joins the reused frame, and written routes join when the original is on the turn's page, unlocked and shows the same path. The person's own frames never move.
- **S333 (5c; S268).** `rewriteConfinedFile` opens with `O_NOFOLLOW_ANY` on macOS and through the held folder and `/proc/self/fd` on Linux, requires `nlink === 1`, writes then truncates so the file is never empty, and never unlinks. Other platforms answer `unavailable`.
- **S334 (5c; S97, S268).** Ledger records may hold several files. Records that share a file with a newer one are dropped. `lockAll` takes locks de-duplicated in sorted order. An adopt record keeps at most 4 MiB.
- **S335 (5c; §6.6.1, S96).** `adoptCanvasChange` takes direction frames off on every page with their comments and connectors, refits groups or dissolves them (a dissolved group's id joins the deleted ids for cleanup and is reported in `groups`).
- **S336 (5c; S168).** Renderer tickets carry the mount, chat, workspace and frame. Late answers are dropped. One Adopt runs per set. Mount-bound listeners are layout effects.
- **S337 (5c; S5, S99).** 3c's gates apply. No network, background work, Remote, native, CLI or shortcut change.
- **S338 (5c; S96).** Emptied folders stay. Undo may make a direction's last folder again.
- **S339 (5c; S96, S97).** Toasts follow S353's Undo rule. The renderer selects the original. Page-file outcomes gain `adopt-undo` and `adopt-redo` with `n`, `left` and `unrestored`.
- **S340 (5c; S96, S268).** Rollback goes by lock ownership: `rollbackWhileLocked` inside the locks, and a new `lockAll` only after `store.update` threw. A touched original is restored through its own handle.
- **S341 (5c; S95, S268).** `readRegularFileBytes` takes `singleLink`, so every Adopt read refuses hard links.
- **S342 (5c; S96, S338).** `checkAbsent` is three-valued (absent, exists, io), and a missing last folder counts as absent.
- **S343 (5c; §6.6.1, S168).** The dialog's states are checking, ready, adopting and refused. Cancel is shown in every state. Opening knows its opener, and focus returns to it.
- **S344 (5c; S11, S149).** `parseAdoptRequest` throws on malformed input. `expect.trashed` is compared in order.
- **S345 (5c; S168).** Adopt dims its own set of frames, unioned with the Trash's. The node context carries `directionInfo`.
- **S346 (5c; S168, §6.6.1).** Late replies are checked by kind: dialog replies need the `frameId`, Adopt's answer doesn't. Every `changed` carries a fresh plan or becomes the new refusal.
- **S347 (5c; S95).** Refusals are ordered by the data they need. `adoptOwners` takes `adoptedPath` and `caseInsensitive`.
- **S348 (5c; §6.6.1).** The Adopt popover has a virtual anchor and opens only for its opener. A disabled reason is a muted menu line, or the header button's tooltip.
- **S349 (5c; S268, S338).** `checkAbsent` folds case and confines the parent. `rewriteConfinedFile` errors map like `ownerBytes`. There is a tests-only write hook.
- **S350 (5c; S168).** Each Adopt gesture takes one ticket, with a scope epoch that changes on mount, unmount and every chat or workspace switch. Replies are dialog-current, scope-current or dead. Pending toasts are drained on a switch, and `busy` and `dimming` are scoped to the ticket.
- **S351 (5c; §6.6.1).** `AppMoreMenu` resets a stale `adopt` layer. `confirmAdopt(onConfirmed)` marks only a committed success. The header anchor and focus fall back to More.
- **S352 (5c; S247).** Re-planning happens after `store.update` settles, outside its serialize chain and the locks.
- **S353 (5c; S96, S339; owner decision).** The toast's Undo shows only for a dialog-current success. When pressed, it goes through `undoIfTop(entry)` by history-entry identity, never `doc.revision`. Every other success toasts without Undo.
- **S354 (5c; §6.6.1).** The Adopt opener is kept in a ref set at the gesture. Ask Aiden keeps the composer's focus through the shared `focusMovedAway` guard, exported from `ui.tsx`.
- **S355 (5c; S247, S331).** One `planAdopt` helper with `expectedWorkspaceId` answers `moved` before any read. Its reads run under `lockAll`, outside the store.
- **S356 (5c; S168).** A dialog is cleared when its frame goes. `openAdopt` while busy only focuses the open dialog. The layout-effect order and the wording are fixed.
- **S357 (5c, build; S353).** An edit with no undo step of its own moves the remembered history entry to its new object, so `undoIfTop` still recognises Adopt's step.
- **S360 (5c, build; S349).** A tests-only `pageRewrite {race, handleWrite}` dependency passes `rewriteConfinedFile`'s hooks to Adopt and the ledger, so the real function always runs.
- **S361 (5c, build; S346).** When `beforeWrite` can't re-read a direction, as well as when its digest differs, the handler re-plans. The answer is the new refusal or `changed` with a plan.
- **S362 (5c, build; S344).** Each `expect` string is capped at 4096 characters.
- **S363 (5c, build E2E; S343, S354).** `focusCanvas({unlessMoved})` treats focus still inside a closing popover's content as lost, so focus returns to the canvas after a confirmed Adopt even when the next frame comes before the popover's close animation ends. A closed trigger the person focused still counts as moved.
- **S365 (5c, build; S248).** A gate refusal, or a `lockAll` throw, on an adopt record's undo or redo drops the record and broadcasts an `io` failure.
- **S366 (5c, build; S340).** If an undo's restore of the original fails after it touched the file, Adopt writes `after` back through the same handle; failing that, it names the file in `unrestored`.
- **S367 (5c, build; S244).** Explore's composer focus moves in More's `onCloseAutoFocus`, because the open modal menu hides the composer. The chip and its ticket are still taken in `onSelect`.
- **S368 (5c, build; S339, S353).** A success's toast has three forms: with Undo (dialog-current, once its step is the history's top within the wait); with "Press ⌘Z to undo." (the wait timed out, the step isn't on top, or the reply is only scope-current); and, after its scope ended, "… The other directions are in the Trash." with no hint. Esc during the confirm's flush sends nothing.
- **S369 (5c, build; S336).** `AdoptState` carries an optional `focus` counter, so a busy set's `openAdopt` can ask the open dialog to take focus. The node context's Adopt fields are optional.
- **S370 (5c, code review 1; S332; owner decision).** `joinAppVariant` never moves a frame the person placed: it answers `person`, and `canvas_place_frame`'s reuse with `variantOf` leaves that frame where it is, with a note that it stays where the person put it. Only frames Aiden placed join a set.
- **S371 (5c, code review 1; S353, 4b's S152).** A page action's own write doesn't toast as a save. `confirmAdopt` opens a "page action wrote this app" window in `app-frame-feedback.ts` at the click (up to 60 s, then reply time plus the save window), and clears it on an error. `useAppSaveFeedback` skips its toast for saves of that app inside the window, but still counts frames and marks their dots, so 4b's "Updated" toast never covers Adopt's Undo.
- **S372 (5c, code review 1; S343, S348, S356).**
  - The Adopt dialog has a visible title ("Adopt v2 into /pricing?") that names it through `aria-labelledby`, and one `aria-live="polite"` text region that stays mounted through checking, ready, changed and refused.
  - A locked Adopt is `aria-disabled`, not `disabled`, in the header and in More, so the keyboard reaches it; choosing it does nothing but say "Unlock the frames first".
  - `openAdopt` answers whether it opened or focused a dialog. While a set's Adopt is still finishing with its dialog closed, it toasts "Adopt is still finishing for this page." and focus stays on More or the header button.
  - Explore moves focus to the composer only when one is mounted.
  - Reopening an open frame's dialog only focuses it.
- **S373 (5c, code review 1; S249, S339).**
  - Plan and Adopt refusals carry `route` (the page path whose files refused) or `file` (the file a read refused) when main knows it, and the sentences name it, such as "src/routes/pricing-v2.tsx is a link or not a regular file, so Adopt can't change it.".
  - A failed adopt undo that put nothing back adds that the direction files are still in the Trash.
  - Every form of a success toast reads "Moved <k> files to the Trash.".
- **S374 (5c, code review 1; E2E).** The directions E2E syncs on positive events, never on fixed sleeps:
  - **C** waits out the frame's updated dot, then clicks the toast's own Undo;
  - **D** proves a removed frame keeps its file through a later Trash and ⌘Z reconcile;
  - **A** checks every request after the chip carries the person's prompt.
- **Also from code review 1 (no decision number):**
  - On macOS, `rewriteConfinedFile`'s pre-write check also compares the path's `lstat` with the descriptor, so a file renamed away between open and write is refused untouched.
  - Accepted as residual risk:
    - an Adopt or ledger undo cut short by a normal quit, to be tracked when `lazy-main.ts`'s shutdown drain reaches this stack;
    - the ledger keeping up to 16 adopt records of 4 MiB per workspace, with no budget across workspaces.
- **S375 (5c, code review 2; S371, 3c's S96).** The page-action window covers every reply and every file page action:
  - Once the invoke is sent, any reply ends the window a save window (5 s) after it, so an error reply's rollback saves don't toast over the error. Only a confirm that sent nothing (its flush failed, or it was cancelled first) clears it at once.
  - Move page file to Trash and Duplicate page as variant (⌘D) open the same window from the click, through the shared `quietPageActionWrites`. The route tree they regenerate then doesn't toast over the Trash's Undo or the copy's toast.
- **S376 (5c, code review 2; S372).** Pressing the locked header Adopt toasts the same "A frame or group this would change is locked. Unlock the frames first." as the More item, because the press closes its tooltip. Both use one toast id per frame, so presses never stack identical toasts.
- **S377 (5c, code review 2; S248, S373).** An adopt undo that stops at a direction file sends `inTrash` on its `designCanvas:pageFile` failure: that file and the ones after it, still in the Trash. The toast names them ("… are still in the Trash.") after the files it put back.
- **Also from code review 2 (no decision number):**
  - On macOS, `rewriteConfinedFile`'s check also requires the file's folder at its own real path. A folder renamed away and linked back in its place is then refused untouched, as Linux's held folder already does. An `lstat` or `realpath` error other than a missing path is `io`, not `link`.
  - The Adopt dialog's title uses the shared dialog title tokens (`text-heading2 font-semibold`).

## 8. Phases

Each row is one PR that leaves main shippable. A plan is written before each PR's build, and each PR runs the review loop: two Opus reviewers, a fix pass, then CI watched to green on the exact head. Analytics events and doc updates ship with the PR whose feature they describe (§6.10, §6.11).

| PR | Phase | Contents | Depends on | Size |
|---|---|---|---|---|
| 1a | Workspace canvas: document | §6.1: v3 schema (with `chatPages` parsed and the optional `chatId` on artifact frames and comments), workspace-keyed store, old per-chat files deleted, view state out of the document (renderer view store, main `DesignCanvasViews`, `designCanvas:view`), every `activePageId` reader moved to the chat's view, focus by IPC with a `pageId` instead of document writes, `designCanvas:updated {workspaceId, chatId, revision}`, artifact frames loaded through their owning chat, comments tray and Aiden's comment tools filtered by chat, workspace remove deletes the canvas file, chat delete drops the chat's comments, another chat's changes never this chat's undo steps, attaching a No workspace chat merges its canvas, chat delete no longer deletes the shared file, design E2E moved to the v3 file key | — | L |
| 1b | Workspace canvas: chat pages | §6.1: `chatPages` written (page claim on entry, renamed with the chat), `canvas_page use`, delete reassignment and `force`, lifecycle (chat delete prunes its `chatPages` entry and artifact frames; managed-worktree delete or rollback deletes the file), the two-chats E2E | 1a | M |
| 2a | App server: detection | §6.2.1–6.2.2: `node-toolchain.ts` lifted out of `device-toolchain.ts`, `detectWebApp` and lockfile detection (pure) | 1b | M |
| 2b | App server: process | §6.2.3–6.2.4: `DesignAppServers` on `backgroundJobs` with a design job owner (S7), install with a completion stamp (S8), loopback binding (S14), URL discovery, start consent and permission gate (S2), `design_app` tool and its reviewed approval exception, presence and the 60 s stop rule (moved from 2c, S6), `design_app_started` event | 2a | L |
| 2c | App server: UI | §6.2.3, §6.2.5: status chip and menu, read-only logs drawer, Connect running server (with S15's consent for repo-supplied URLs), the browser-panel listing | 2b | M |
| 3a | Live frames | §6.3.1–6.3.5, §6.3.10: `app` kind, iframe (no `allow-modals`, S10) and CSP, a minimal `canvas_place_frame kind app` (S6), bridge injection and v2 bridge with untrusted-output handling (S11) and Vite-client HMR (S12), default-session request dispatcher with the fail-closed null-frame rule (S3), subframe redirect handling (S1), permission dispatcher shared with Gemini Live (S9), cookie handling for `file://` builds (S4), navigation guard, blocked notice, export on the default session (S13), the fixture app and live-frame E2E, the React 19 source-mapping check (§11) | 2c | XL |
| 3b | Routes and skill | §6.3.6–6.3.7, §6.5: `discoverRoutes`, `.aiden/canvas.json`, Add ▸ Page from app, route-aware placement, the rest of the tool changes, skill and prompt rewrite for live apps (the v1 mockup path stays until 3d), `design_app_frame_added` event | 3a, DM | L |
| 3c | Viewports and actions | §6.3.8–6.3.9: edge-drag reflow and breakpoint ticks, device menu, Add view at width, ⌘D variant, delete page to Trash | 3a | M |
| 3d | Mock apps | §6.8: `resources/design-app-template/` with its starter `DESIGN.md` and `theme.css` (moved from DM, S6), the two ask-first flows, stubs and aliases for `react-nonweb`, Node-missing and install-failed states, and the v1 mockup path removed (`design-system.ts`, `design-system-offers.ts`, the skill text; moved from 3b, S6) | 3b, DM | L |
| DM | DESIGN.md | §6.9: pinned `@google/design.md/linter`, lookup and `apps[].designMd`, cached lint, `design_system` tool (outputs fenced as data, S11), prompt line, Draft DESIGN.md flow, `design_md_*` events | 2a (lands before 3b) | L |
| 4a | Inspect and point | §6.4.1–6.4.3, §6.5: Inspect (X), measure with ⌥, element chips, element comments on live app frames, `design_inspect`, `design_point_used` event (S117) | 3d | L |
| 4b | Feedback | §6.4.4–6.4.5: change toasts, error frames with Fix with Aiden, log lines, `canvas_read` errors | 4a | M |
| 4c | Board tools | §6.4.6, §6.4.2's ⌥S: ⌘F, Tidy up, Copy as image, kept measurements (the minimap already ships). *Built 2026-11-29; ⌥S/Keep and the bridges' ends followed in review round 1, after 4b's code merged in (S190).* | 4a, then 4b's code (S190) | M |
| 5a | Tokens and drift | §6.6.2, §6.4.1's token names, §6.5's `design_inspect` fields: token sources, Off scale, code drift, consistency check and its Checks tab, drift and consistency chips, `design_drift_checked` (S213). *Built 2026-11-29.* | 3b, DM, 4 | L |
| 5b | Styles frame | §6.6.3: the `styles` kind, prose, the watcher, the second draft source (S235–S243) | 5a | M |
| 5c | Directions and Adopt | §6.6.1: Explore directions, Adopt, `design_direction_adopted` (S244–S252). *Built 2026-11-29 (S330–S377).* | 3c, 4b's chip union | M |
| 7 | Launch | §6.11: turn the live-app flag on by default (S6), onboarding tile and `DesignModeArt` redraw, final pass over `docs/design-mode.md` and `docs/keyboard.md` | 5 | M |
| 6 | Component cards | §6.7: spike, own spec, build | independent, last | XL |

1a and 1b are the foundation and land first, unflagged. Everything from 2b to 5 ships behind `AIDEN_EXPERIMENTAL_DESIGN_LIVE` (default off) until Phase 7 turns it on, so main never shows a half-built live canvas and onboarding changes once, with the launch (S6). The 2 PRs and 3a are sequential. DM can run beside 2b–3a and must land before 3b. After 3a, 3b, 3c and 4 can run in parallel, as long as no more than three or four agents are working at once.

## 9. Risks and open questions

- **React 19 source mapping:** `_debugSource` is gone. Parsing `_debugStack` works in dev builds but is version-sensitive. The fallback is component name only, with Aiden grepping for it.
- **Injection timing:** the bridge arrives after first paint, so errors thrown during boot are read from the framework overlays rather than `onerror`.
- **Dev-mode same-site:** in `npm run dev`, `localhost:<app>` and the renderer's `localhost:<vite>` are same-site, which can put them in one process. The bridge stays postMessage-only, and the filter never touches the main frame.
- **Shared cookie jar:** apps share the default session's cookies by origin with any localhost page the renderer loads. This is acceptable for loopback dev servers and documented.
- **Ports in use:** a dev server already running outside Aiden is never attached by itself. The person connects it from Connect running server…, or approves an `apps[].url` entry. Aiden reads ownership from the process and socket tables, never by contacting the port, and never stops it. *(Amended by S48.)*
- **Many live frames:** there is no change to the 6-live cap in v2. Scale work (offscreen pool) is deferred to Phase 6.

## 10. Builder's choices

These are left to the builder:
- exact file layout inside `design-canvas/app-server/`;
- debounce timings;
- the popover layout within the design guide;
- device preset list details;
- toast copy beyond the strings given;
- whether the monorepo search goes deeper than one level.

## 11. Resolved before build (2026-11-23)

These were checked against the code and the registry before Phase 1 started.

1. **`@google/design.md` is usable.** Version 0.4.0 is the latest release (0.1.0–0.4.0, last published 2026-07-27), Apache-2.0, ESM like Aiden. The `/linter` entry point exports `lint(content: string)`, which returns findings, the resolved tokens, the section list and a Tailwind config. It also exports the DTCG, CSS-variable and Tailwind v4 emitters and `fixSectionOrder`. The linter has no `fetch`, HTTP or `child_process`. Its one file read is its own bundled `spec-config.yaml`. The linter bundle is about 680 KB. Its dependencies mostly overlap Aiden's (`unified` 11, `remark-parse` 11, `yaml`, `zod`); the new ones are `remark-mdx`, `remark-frontmatter` and `citty`. Decision: exact pin, `/linter` only, plus a packaged-build `lint()` check (DM PR).
2. **No conflict with v1's design-system module.** `main/services/design-canvas/design-system.ts` and `design-system-offers.ts` (the `tokens.css` and `specimen.html` offers) are used only by `design-canvas/main.ts` and their own tests. Decision: delete both, their tests and their registry entries in 3b. New code lives under `design-canvas/design-md/`. Changed by S6 (removal moves to 3d) and S37 (the scanner stays, in `design-md/style-scan.ts`).
3. **E2E fixture without network.** Decision: the fixture app symlinks its `node_modules` to the repo root's (§7).
4. **Default-session `webRequest`.** Nothing registers on the default session today. The existing listeners are on named partitions: the browser panel and Bot sessions (`browser/service.ts`) and the design offline partition (`offline-session.ts`). Decision: 3a adds a single `default-session-web-request.ts` dispatcher that owns `onBeforeRequest` on the default session, with a test that a second registration throws. The `aiden-design-live` export partition follows the `offline-session.ts` pattern.
5. **React 19 source mapping** is checked first in 3a, against the fixture app: does the `_debugStack` walk plus Vite's source maps give `file:line`? If not, ship component name plus owner chain and have Aiden search for it. `data-aiden-src` stamps come only from a Vite plugin in mock apps. The Inspect UI is the same either way.
6. **v1 canvases are cleared.** Covered by the no-migrations rule. 1a's PR adds a release-notes line and updates `PRODUCT.md`: canvases are now shared per workspace, and boards from earlier versions are cleared. Files under `design/` are untouched and can be placed again as `file` frames.
7. **3a security review.** One of 3a's two reviewers is briefed only on the §3 anti-goals. The network filter test is a table of requests, each marked allowed or cancelled:
   - allowed: `localhost`, `127.0.0.1`, `[::1]`, `data:`, `blob:`, `aiden-design:`;
   - cancelled: `https://example.com`, `http://192.168.1.10`, `http://localhost.evil.com`, a request with no frame from an app origin;
   - never touched: any main-window request.

   The E2E checks the "1 blocked" label.

## 12. Spec review amendments (2026-11-23)

An adversarial review checked this spec against the code and Electron 43's typings. Each finding below was verified. Where an amendment and an earlier section disagree, the amendment wins. Each names the PR that owns it; §8's table already reflects them.

- **S1. Subframe redirects (3a; blocker).** The main window's `will-redirect` handler (`main/index.ts` ~1945) calls `preventDefault()` and `openExternalUrl` for every redirect, subframes included. A live app's ordinary `/` → `/login` redirect would break the frame and open a browser tab. A `302` to an external URL would put page data on the internet through `shell.openExternal`. 3a limits that handler to `isMainFrame`. Subframe redirects go to the frame guard: loopback → loopback is allowed, anything else is cancelled and counted as blocked. Test rows: loopback → external redirect on a navigation and on a `fetch`. **As built (2026-11-27):** the main window's CSP `frame-src` refuses a redirect (or `mailto:`) out of an app frame before `will-redirect` or `will-frame-navigate` runs, so the load fails with `ERR_BLOCKED_BY_CSP`. Main answers that failure (`did-fail-provisional-load`) for an admitted app frame as it answers a refused redirect: the blocked count goes up, an http or https target gets the "*host* is outside the app" toast with Open in browser (opened only when the person presses it), `mailto:` and other schemes get no toast (D1), and the frame goes back to the last in-app path its page reported. The frame's own `data:` or `blob:` page is refused the same way, with no toast. Putting a frame back is bounded per mount, by a monotonic clock and never by the page's messages. A frame nobody has entered is put back once. An entered frame is put back up to three times, and gets them back after 10 s in it with no way out, a fresh enter, or Reload. The restore after one to a path always goes to the route. Past the bound, the frame is left and shows "This page leads outside the app." with Reload. `[::1]` is refused like `data:` and `blob:`, since `frame-src` names only `localhost` and `127.0.0.1`. Nothing leaves Aiden.
- **S2. Dev-server start consent (2b; blocker).** The script name is fixed, but its text is not: Aiden (or a prompt injection) can edit `"dev"` or the Vite config, then restart. Install runs dependency lifecycle scripts. So:
  - **Consent:** before the first start for each workspace + app root, the person sees one consent card naming the resolved command and the script's text. Aiden stores a hash of the text and asks again whenever it changes. After that, starts, stops and restarts need no per-call approval (decision 4).
  - **Script:** `design_app` may only use the script the person confirmed. `choose` changes it only through the same card.
  - **Permission:** every start, the person's toggle included, is refused when the workspace permission is `none` (workspace permissions are `full | ask | none`, `main/services/types.ts`). *(Round 2.)*
  - **Round 3:** the fingerprint also covers the `pre<script>` and `post<script>` text and the app root's `.npmrc`, `.yarnrc.yml` and `bunfig.toml`. The consent card says plainly that it approves the launch command and that the dev server then runs the app's own code: the consent does not cover what that code does.
  - **What the consent covers** *(round 2)*: the fingerprint is a hash of the script text plus the app root's framework config files (`vite.config.*`, `next.config.*`, `astro.config.*`, `react-router.config.*`, `remix.config.*`) and its lockfile, in the style of the MCP stdio launch fingerprints (`mcp-stdio-approvals.ts`). Any change asks again.
  - **Recorded exception:** `workspace-tool-approval.ts` records it as "per-call approval skipped after workspace consent".
- **S3. Null-frame requests fail closed (3a; blocker).** Electron's `OnBeforeRequestListenerDetails` has no initiator, and `frame` is null after a frame navigates or is destroyed (keepalive fetch from a removed iframe, beacon on pagehide, service-worker fetch). On the default session, every non-loopback request with a null `frame` is cancelled. The only exceptions are on an audited allowlist of Aiden's own frameless traffic, with tests. Test rows: service-worker fetch, pagehide beacon, keepalive fetch after removing the iframe, WebSocket.
- **S4. Cookies in packaged builds (3a).** Packaged builds load the renderer from `file://` (`window-paths.ts`), so a localhost iframe is cross-site, and `SameSite=Lax/Strict` cookies (the default) are rejected. Session-login apps can't sign in, but only in packaged builds: `npm run dev` hides it. 3a adds a cookie-login fixture tested in a `file://` build, and tries rewriting a registered app origin's `Set-Cookie` to `SameSite=None; Secure` in `onHeadersReceived`, which the dispatcher then also owns. If that fails, it's documented as a known limit in `docs/design-mode.md`.
- **S5. What the network guarantee covers.** The filter covers renderer-side HTTP and WebSocket requests from app frames. It does not cover WebRTC TURN over TCP (no `webRequest` event; see `main/index.ts` ~1664) or the dev server's own server-side requests (SSR, proxies, rewrites). Both are known gaps; the §5.1 B proxy is the route to a full guarantee. §3's anti-goal is reworded to match.
- **S6. Sequencing (all).** Changes to the PR order:
  - presence and the 60 s stop move into 2b, so a tool-started server is never left running unseen;
  - 3a gets a minimal `canvas_place_frame kind app`, so its E2E can place frames;
  - the mock template's starter `DESIGN.md` moves to 3d, after DM;
  - the v1 mockup path is removed in 3d, not 3b, so non-web workspaces can always design;
  - DM lands before 3b, whose skill text uses `design_system`;
  - the toast and Fix with Aiden E2E steps belong to 4;
  - 2b–5 ship behind `AIDEN_EXPERIMENTAL_DESIGN_LIVE` until Phase 7 turns it on and updates onboarding.
- **S7. A design job owner (2b).** *(Round 2: this replaces §5.2's "Stop chip for free" and §6.2.3's "owned by the starting chat; stops with it". `BackgroundJobs`' `list`, `get`, `read`, `stop` and `settle` methods and its per-chat limit are keyed by `chatId` today, so the `design` owner needs a non-chat key (the workspace id and app root). Design jobs are excluded from Remote's `chat:jobs`, `background_job`, the goal check `jobsRunning` and settle.)* `backgroundJobs` posts a job-ended notice that wakes the owning chat (`follow-through-main.ts` ~161–186), lists the job in that chat's `background_job` tool, and stops the job when the chat is deleted. For the dev server, that would start unasked turns, let the agent stop it behind `DesignAppServers`' back, and kill it for every chat when one chat is deleted. Jobs therefore get an owner kind `design`: no `onEnded` wake (`DesignAppServers` shows the end in its status), hidden from `background_job`, and a lifetime tied to workspace presence and quit, not to a chat.
- **S8. Install completion stamp (2b).** "Does `node_modules` exist?" can't tell a stopped or killed install from a finished one. After an install exits 0, `DesignAppServers` records a stamp (app root + lockfile hash) under userData. A missing or stale stamp means reinstall. The status chip offers Retry after a failed install.
- **S9. Permission dispatcher (3a).** The default session has no permission handler, so Electron grants by default. Gemini Live sets and then clears (`null`) its own handlers (`display-media-contract.ts`). 3a adds one default-session permission dispatcher that Gemini Live registers through. It denies every request and check from a frame under a registered app origin. Tested with Live bound and unbound.
- **S10. No `allow-modals` (3a).** App frames use `sandbox="allow-scripts allow-same-origin allow-forms"`. Without this, `alert`/`confirm`/`prompt` loops could lock the Aiden window. The bridge reports suppressed dialogs in the frame status.
- **S11. Bridge output is untrusted (3a, 4, DM).** The bridge runs in the page's main world, which can pre-empt or spoof it. Every bridge message is validated for shape and length. A `file:line` is accepted only if it resolves inside the app root. Error, source and inspect text reaches Aiden fenced as data (as `fenceAsData` does), and `design_inspect` results are labelled page-reported. The once-guard must not trust a page-set `__aidenBridge`: it checks a per-injection nonce.
- **S12. HMR signal (3a, 4).** `vite:afterUpdate` reaches only module code, webpack's `module.hot` is per module, and Next 16 defaults to Turbopack. The bridge gets a Vite hot context by importing `/@vite/client` (respecting `base`) and calling `createHotContext`. Other frameworks count "the watcher saw a save, then the frame's DOM changed and settled" as updated.
- **S13. Export (3a).** Export renders app frames in a hidden window on the default session, under the same dispatchers, so cookies and storage match the canvas. (The offline proxy pattern would block loopback.) Remove "for tweaks" from §6.3.10: tweaks are for `file` frames only (§6.3.3), so anti-goal 5's "tweaks keep working" applies to `file` frames.
- **S14. Bind to loopback (2b).** Next.js and create-react-app bind `0.0.0.0` by default. When Aiden starts a server, it passes the framework's host flag or env (`--hostname 127.0.0.1`, `HOST=127.0.0.1`, Vite `--host 127.0.0.1`), so design mode never exposes the app to the local network.
- **S15. Two allowlist openings closed (2c, 3a).** `aiden-design:` is removed from app frames' allowlist and added to the cancelled test rows; the bridge arrives through `executeJavaScript`, not that scheme. A repo-supplied `apps[].url` in `.aiden/canvas.json` needs the S2 consent before it is registered as an app origin.

### Phase 1b amendments (2026-11-24)

Phase 1b (chat pages, plan `docs/superpowers/plans/2026-11-23-design-mode-v2-p1b-chat-pages.md`) built §6.1 "A chat's page" with three changes. They win over §6.1 and §6.5 where those disagree.

- **S16. Entry takes the free page on screen (1b).** Entry doesn't always add a page named after the chat. It keeps a live claim; else it takes the page holding most of the chat's earlier pages; else it takes the page on screen as it is (no rename, no `namedFor`) when no other live chat claims it, it isn't another live chat's named page, and it is empty or no other chat's kept view is on it. Only otherwise does it add a page named after the chat. So the first chat on a fresh canvas keeps Page 1.
- **S17. A moved chat's empty named page goes (1b).** Moving an empty chat drops its claim, its `namedFor` marks and its artifact frames, and deletes the page made for it when that page holds no frames or comments, no other chat uses it, and it isn't the only page. §6.1's "just drops its entry" is replaced. The same applies when a chat attaches from a shared legacy No workspace canvas that stays behind.
- **S18. The view comes before the claim when placing (1b).** A placement with no page lands on the page Aiden showed this turn, then the message's page, then the chat's kept view page, then its claim, then the first page; the renderer shows the view page, then the claim. So Aiden works on the page the person is looking at, not always on the claimed page as §6.5 "Where Aiden's work lands" says. §6.5 is to be revisited in 3b, when app frames and the rewritten prompt land.

### Phase 2a amendments (2026-11-24)

Phase 2a (app detection, plan `docs/superpowers/plans/2026-11-24-design-mode-v2-p2a-app-detection.md`) built §6.2.1's detection and §6.2.2's toolchain lookup. These win over §6.2 and §6.8 where they disagree. Nothing calls the new modules until 2b.

- **S19. Launch environment in 2b.** The dev-server command environment (`agentShellCommandEnvironment()`, `BROWSER`, `FORCE_COLOR`, `PORT`, S14's host flags) lands in 2b with the process, through `nodeCommandEnvironment(env, binDirs)` and `runScriptCommand(info, script, extraArgs)`. 2b always sets `COREPACK_ENABLE_DOWNLOAD_PROMPT=0`. There's no corepack fallback for a missing manager. Only npm gets `--` before extra arguments: pnpm 12 and Yarn 4 pass a bare `--` through to the script (checked 2026-11-24).
- **S20. Package manager rules.**
  - The `packageManager` field decides only with no lockfile or its own; otherwise it's a conflict.
  - A conflict is settled only by a single manager's install marker in `node_modules`; otherwise 2b refuses with a message saying how to fix it. A gitignored leftover lockfile is a conflict too; that's accepted, since the message names the file to delete.
  - `pnpm-workspace.yaml` means pnpm.
  - Deno is unsupported.
  - An enclosing repo's signal counts when the workspace has none of its own and no `.git`, and only when that repo's `workspaces` or `pnpm-workspace.yaml` lists the workspace; otherwise it's npm with a plain install. The walk stops at `.git`, home, a caller's `stopAt` and five levels.
- **S21. Kinds and scripts.**
  - Desktop shells (Electron, Tauri) are never `web`.
  - The dev script prefers the framework's dev command and skips builds, production runs, Storybook and workspace runners, including root scripts that hand off to one member (`-w`, `--workspace`, `--prefix`, `--dir` with a package manager; `yarn workspace`, `pnpm -C`, `concurrently`, `npm-run-all`, `run-p`). A root that declares workspaces is `web` only when its script runs the framework's own dev command.
  - New reasons: `workspace-runner` and `unknown-framework`. 3d never scaffolds for either.
  - `no-dev-script` is only for a framework app with no Storybook and either no dev/start/serve script or only production runs (`start: "next start"`).
  - React Native or Expo is `react-nonweb`.
  - "React Router v7 framework mode" means `@react-router/dev`.
- **S22. Frameworks.** The allowlist gains Angular, Nuxt, `@tanstack/start` and Remix 3 (`remix` at major 3 or later; dev command `node --watch`, default port 44100, from the `remix@3.3.0` starter). They run as live frames; source mapping and component cards stay React-only.
- **S23. `detectWebApp` lives in `app-detect.ts`.** §6.2.1 put it in `app-server-core.ts`. It reads the disk with bounded, no-follow reads; `app-server-core.ts` stays pure.
- **S24. Device PATH fix.** The device helpers (`deviceNodeEnvironment`, `androidSdkEnv`, `createNpmRunner`, the generated agent-device launcher, and host commands run before Node is resolved) no longer put an empty entry on PATH. Node and package-manager lookup moved to `main/services/node-toolchain.ts`, shared by devices and design mode; the device exports are unchanged.

### Phase 2b amendments (2026-11-24)

Phase 2b (the dev server process, plan `docs/superpowers/plans/2026-11-24-design-mode-v2-p2b-dev-server.md`) built §6.2's server half behind `AIDEN_EXPERIMENTAL_DESIGN_LIVE`. These win over §6.2, §11 and S1–S24 where they disagree.

- **S25. Design jobs (2b).** Background jobs gain a design owner with its own cap of 8 running jobs and its own read, stop and socket methods. A design job's log rotates at 25 MB and keeps 50 MB; reads take byte offsets. `scanPorts` and finished-job eviction never notify a chat. The shared job types and Remote are unchanged. Stopping a design job also signals descendants that left its process group (`setsid`), found by parent pid before any signal.
- **S26. Consent detail (2b).** The fingerprint covers:
  - both roots' install lifecycle scripts;
  - the raw `packageManager` and `devEngines` values;
  - rc and workspace files from the app root to the lockfile folder, and the `yarnPath` target;
  - the lockfile and framework configs (the spec's five, plus Nuxt, Angular and Gatsby).

  The other rules:
  - unreadable or linked files, and scripts over 4 000 characters, refuse;
  - the record keeps `installShown`;
  - detection, toolchain and fingerprint run again before every spawn, and the command is rebuilt from that result;
  - display escapes cover control, format, line and paragraph separators, Hangul fillers and variation selectors;
  - `start`, `restart` and `choose` need a live desktop window owner; a Remote or windowless owner gets `desktop-only` or `consent-unavailable`.
- **S27. Install rule (2b; narrows S8).** An install runs for a missing `node_modules`, an unfinished or stale Aiden install, or on request. It doesn't run over an install the person made, and never when the lockfile is outside the workspace (`install-outside-workspace`).
- **S28. Launch environment (2b; extends S19 and S22).**
  - Flags are added only when the script runs the framework CLI, never as a second host or port flag; Vite-based CLIs get `--strictPort`, and classic `remix dev` gets env only.
  - The scrub removes `NODE_ENV`, `ELECTRON_*`, `AIDEN_*`, `npm_*`, `npm_config_*`, `INIT_CWD` and the provider keys pi-ai knows (`findEnvKeys` over `getProviders()`).
  - Framework telemetry is off unless the person set it.
  - Remix 3's default starter ignores `HOST` and `PORT` and is refused as `exposed` (S22 note).
- **S29. Origin and exposure (2b; amends §6.2.3 line 186).**
  - The origin is `http://127.0.0.1:<port>`.
  - Readiness needs an IPv4 loopback port the job's process tree holds; output resets the quiet timer at the next poll, with a 10-minute cap.
  - Every socket of the tree must be loopback, checked by one shared poller (one `ps` and one `lsof` per tick for all jobs) every 500 ms while starting and every 2 s while running, with a reader that fails closed and a 4 096-fd cap per process; three failed reads stop the server.
  - `appForOrigin` matches held addresses only, and `isAppOrigin` keeps every served origin restricted for the session.
- **S30. Presence and workspace changes (2b; refines S6).**
  - Presence is a visible canvas (pane shown and document visible); 60 s after none is visible, the server stops.
  - Each attempt holds a workspace admission. A folder-path change or `none` stops a running server.
  - `no-access` only when access is really gone, otherwise `interrupted`.
  - The existing gate covers workspace changes, so there's no separate pause.
- **S31. Tool and choice (2b).**
  - No automatic restart.
  - At most 4 starts, restarts or chooses per turn; the tool waits for the card, then up to 90 s for the attempt, and an aborted turn stops the wait, not the server.
  - `design_app` skips the per-call approval card (`REVIEWED_CARDLESS_TOOLS`); hooks and Settings → Approvals rules still block or ask, and it is never judged.
  - `choose` accepts only `web` candidates, and saves `script` into `.aiden/canvas.json` through the confined writer, which refuses any link on the path and an unknown `version`, and writes new files with `version: 1`.
  - Configured roots come from DM's `configuredRoots`.
  - A moved chat starts nothing.
- **S32. Phase split (2b, 2c).** 2b owns the `design_app` tool, the `designApp:*` IPC (all through `rendererDocumentOwner`), the `designApp:status` broadcast, the `launch | attach` consent union and the attach problems. 2c adds only UI and attaching.

### Phase DM amendments (2026-11-24)

Phase DM (DESIGN.md, plan `docs/superpowers/plans/2026-11-24-design-mode-v2-dm-design-md.md`) built §6.9's reading, checking, agent surface and draft offer, behind the live flag. These win over §6.9 and §11 where they disagree. 2b's S25–S32 sit between the Phase 2a block and this one.

- **S33. Flag.** DM ships behind `AIDEN_EXPERIMENTAL_DESIGN_LIVE` with 2b–5 (S6), and creates `designLiveEnabled` with 2b's definition. With the flag on, the DESIGN.md offer replaces v1's tokens offer; with it off, nothing changes and no lint worker starts.
- **S34. No volatile prompt line.** §6.9's "volatile line" became the `design-canvas-status` note on 2026-11-18. The DESIGN.md path and counts are one sentence of that note, so a turn with the same counts adds nothing. The prompt section gains one static bullet when the flag is on; flipping the flag changes it once per chat.
- **S35. No watcher in DM.** Reads are on demand (turn start, tool calls, the IPC) and cached by content hash, so an edit is seen on the next read. Phase 5 adds a watcher for the live Styles frame. *Built in 5b as `DesignMdWatcher` (S238, S322–S324).*
- **S36. `design_system` actions.** `read | lint | export | draft`. `lint` takes optional `content` to check a draft before it's written. `draft` returns text and never writes. The tool never writes files.
- **S37. Draft sources and the scanner.** In DM a draft comes from the app's own style files, through v1's scanner, which DM moves into `design-md/style-scan.ts`. 3d deletes only the tokens offer and its skill text, not the scanner (this replaces §11 item 2's "delete both" and S6's scanner part). Phase 5 adds the bridge's token collection as a second source. Placing a Styles frame after a draft moves to Phase 5. *Built in 5b: the second source is a main-side token-only probe of the running app (S240), and the Styles frame after a draft is S241.*
- **S38. What 0.4.0 checks.** No `motion` group; Motion and Voice & Content Strategy aren't known sections; `@file#fragment` isn't resolved; duplicate sections and unresolved token-group references aren't reported. DM adds `aiden/duplicate-section` and `aiden/unresolved-ref` warnings. 3b's skill text and Phase 5's Styles frame must not promise more than this.
- **S39. `.aiden/canvas.json` in DM.** DM owns `canvas-config.ts`.
  - **Version.** A file with no `version`, or `version: 1`, is understood. Any other `version` is `unsupported-version`: DM reads nothing from it, and a writer must refuse to change it. New files are written with `version: 1` (2b's writer does the writing).
  - **Paths** are workspace-relative; a root of exactly `.` is allowed and any other `.` segment is refused. `apps[].designMd` must end in `.md`.
  - **Described roots** come from one shared helper, `describedRoots(config, detected)`, used by DM's R2 and 2b's D4: the entries with a `script` whose `root` is also a `web` candidate in detection, in file order; if there are none, detection decides.
  - `designMd` applies to any entry whose `root` matches. Unknown fields stay in the file for 2b's writer.
- **S40. "Asks once"** means once per workspace and app root, logged only when the turn that carried the offer ended normally, as v1's tokens offer does. The log is an HMAC of the folder path and app root with the per-install key; the mechanics move to `offer-log.ts`. The offer is made only when `ask_user_question` is offered in that turn and the chat can write.
- **S41. The IPC.** A read-only `designCanvas:designSystem` lands in DM. `scripts/design-md-packaged-acceptance.mjs` calls it in the release workflow, and Phase 5 reads it. It sends no analytics.
- **S42. Packaging.** The package's CLI (`dist/index.js`), its top-level `dist/spec.md` and `dist/spec-config.yaml`, `dist/linter/spec.md`, its nested `node_modules/` and the hoisted packages only it reaches (its CLI and MDX/frontmatter parsers; the linter is one bundled file) are left out of the asar. The lint worker is a separate built file, and both package checks look for it.
- **S43. Events.** `design_md_linted` fires once per new content of a file per run, never for a `content` lint or an IPC read. `design_md_drafted {source: "app"}` fires when a turn ran `draft` and the target file exists at the turn's normal end where it didn't when the draft ran.
- **S44. The linter runs in a worker.** The worker posts `ready` once the linter is imported; loading has a 10 s limit (then `linter-unavailable`), and the lint itself a 2 s deadline from `ready` (then `timed-out`, cached by content hash). A 64 KiB file cap. The worker's environment drops `DEBUG`, `LOG_STREAM` and `LOG_TOKENS`.

### Phase 2c amendments (2026-11-24)

Phase 2c (app status, logs and attaching, plan `docs/superpowers/plans/2026-11-24-design-mode-v2-p2c-app-status.md`) builds §6.2.5's chip and lets design mode connect to a dev server the person already runs, behind `AIDEN_EXPERIMENTAL_DESIGN_LIVE`.

- **S45. Status chip (2c; details §6.2.5).** One chip per workspace in the canvas's top-right `actions` slot, before the Canvas view tools. It is hidden without the flag or when live apps are `unavailable`; with no web app it is a Connect chip offering only Connect running server…. It summarises several apps as "<N> apps", has no spinner or pulse, and announces only a crash and a disconnect that carries a problem (the person's own Disconnect isn't announced). A status read that races a broadcast keeps each app's higher revision. Its menu has Start, Stop, Restart, Retry, Show logs, Disconnect, Connect, Connect again, Choose apps… and Connect running server…. The actions are optimistic: the invoke's own result settles them, a refusal rolls back with the problem shown inline, and only a newer revision for that app replaces them.
- **S46. Logs drawer (2c; replaces §6.2.5's terminal drawer).** Logs open in a read-only drawer inside the canvas, never the PTY terminal:
  - the text is plain, with escape sequences removed (also across reads), lines capped at 4 KiB, and hidden characters shown as escapes;
  - CAN and SUB cancel an OSC or DCS; a line break ends one unfinished, and a sequence still unfinished after 4 KiB shows as escaped text, so none hides later output;
  - it starts at the last 256 KiB of the run, polls by run and byte cursor while the canvas is shown, and keeps 256 KiB; a read that finds it more than 256 KiB behind (after a pause, or a long new run) drops what it shows, says output was skipped, and jumps to the last 256 KiB;
  - main ends each read on a UTF-8 character boundary while the job runs;
  - attached servers have no logs.
- **S47. Retry (2c; S8).** `designApp:retry` clears the toolchain cache, and main decides what runs: a failed choice is replayed as that choice; an install failure or a missing-module crash reinstalls; anything else restarts. Not offered for `exposed` or attached apps.
- **S48. Connect lists from the process table (2c; amends §6.2.3 and §9).**
  - §9's "Ports in use" sentence ("a dev server already running outside Aiden is attached when its port answers on the detected origin") is replaced by: "A dev server already running outside Aiden is never attached by itself. The person connects it from Connect running server…, or approves an `apps[].url` entry. Aiden reads ownership from the process and socket tables, never by contacting the port, and never stops it." (A-m5)
  - The scan runs only on the person's action.
  - It lists listening sockets of the person's own processes (by uid, read first) whose canonical folder is inside the workspace's `realpath`, each under the deepest app root holding it, or under its own folder when no root holds it.
  - It excludes every Aiden job tree, every Aiden descendant outside a terminal-drawer shell, ports below 1024, 9222, 9229, 24678 and Aiden's renderer port.
  - A partial read lists what was read and says some servers may be missing; every pick is re-checked fail-closed.
  - It makes no HTTP probe and offers no default-port suggestion.
- **S49. Attached servers (2c; amends S29's "one `lsof` per tick").**
  - **The check** finds the port's holder first, then its folder, inside `realpath(appRoot)` inside `realpath(workspace)`.
  - **The origin** comes from sockets: exactly `127.0.0.1` (or `::ffff:127.0.0.1`), else `::1`; never `localhost` and never another loopback address. Aiden serves exactly the origins the subtree holds.
  - **Ownership and loopback.** Every process in the holder's subtree must be the person's, and every socket loopback. The shared poller re-checks every 2 s, in the same `ps` as jobs but with its own socket read, so one side's failed look never fails the other.
  - **Re-binding.** A holder that exits may be replaced within 6 s by a same-uid process under the same parent holding the same address and port, whose folder (read strictly) is inside the app root and whose subtree carries no background job's marker; a new holder that fails either detaches at once, and anything else detaches after 6 s. While the holder is gone, its origin maps to no app.
  - **Detaching.** An attachment detaches when the holder is gone or stops holding the port (`attach-unreachable`), after three failed looks of its own (`attach-unreachable`), when it binds beyond loopback or another user's process joins (`attach-not-loopback`), on workspace changes, and 60 s after no canvas is visible. Stop means disconnect. Aiden never signals an attached process.
  - **No launch.** While attached, start and retry answer the attachment, and restart and choose refuse with `already-running`.
  - **Access.** Read-only and `none` workspaces can't attach.
- **S50. Attach consent (2c; S15).**
  - A Connect pick is itself the consent; main re-checks that the picked pid still holds the port.
  - An `apps[].url` needs the attach card, under its own key. Allow registers only if the re-check finds the same pid, process name and folder the card showed. The record is keyed by the canonical origin, the config text and the workspace's real folder, and the card asks again when any changes.
  - `design_app` can attach only url roots and has no connect action.
- **S51. `apps[].url` (2c; §6.3.6's example).**
  - Accepted: `http:`, a host of `localhost`, `127.0.0.1` or `[::1]`, an explicit port from 1024 to 65535, no credentials, query or fragment, and a path that is empty or `/`.
  - Anything else is `urlRefused` and shown as `attach-url-invalid`.
  - A url or refused-url root never launches, even with a `script`, and choose on it is refused with `not-web` before any card.
- **S52. IPv6 loopback apps (2c → 3a; amends §6.3.2).** An attached app may have the origin `http://[::1]:<port>`, since Vite on macOS often binds `localhost` to `::1` only. 3a adds `http://[::1]:*` to the main window's `frame-src` and treats `[::1]` like `127.0.0.1` in its filter. §6.3.4 already allows it.
- **S53. Browser listing (2c; §6.2.3).** A main-side feed from `onStatus` into `BrowserService`: running design apps, started and attached, are listed first in Local servers with a "design mode" label. There's no new IPC and no `BrowserServer` type change. 3a's `isAppOrigin` restriction applies to canvas frames only and must not block opening that URL in the browser panel.
- **S54. 2b contract widenings (2c).** D13's table:
  - the attach card fields and the two new problems;
  - `DesignAppConsent.request` for attach;
  - three channels and the handler `Pick`;
  - stop on attached, and start, restart, choose and retry on a live attachment;
  - logs while attached;
  - attached origins;
  - `designSockets` roots and their separate socket read;
  - `ProcessRow.uid` and the partial discovery option;
  - `readDesignLog`'s UTF-8 boundary;
  - `CanvasConfigApp.url`;
  - the records' `attaches`;
  - the new `attach-not-loopback` and `attach-unreachable` text.

  No 2b field is renamed or retyped.
- **S55. Aiden's own processes (2c).** Connect never lists, and an attach or re-bind never accepts, a process in any background job's tree, a holder whose subtree has a process carrying a background job's marker (`AIDEN_BACKGROUND_JOB=`, so a job's `setsid` escapee too), a descendant of Aiden outside a terminal-drawer shell, or a port Aiden uses for debugging. An environment that can't be read fails closed; on macOS that includes Apple's platform binaries, whose environment `ps -E` doesn't print. Servers the person runs in Aiden's terminal drawer are theirs and are listed.
- **S56. An attached root never launches (2c).** While a root is attached, nothing spawns for it: the toggle starts nothing, start and retry answer the attachment, and restart and choose refuse with `already-running`. The person disconnects first.

### Phase 3a amendments (2026-11-24)

Phase 3a (live app frames) is built from [`2026-11-24-design-mode-v2-p3a-live-frames.md`](../plans/2026-11-24-design-mode-v2-p3a-live-frames.md) behind `AIDEN_EXPERIMENTAL_DESIGN_LIVE`. Its pre-build probe outcomes are in that plan's As built section.

- **S57. Frameless requests use the initiator (3a; amends S3).** Electron 43.8.4's `webRequest` details carry `initiatorOrigin`. A `frame: null` request whose initiator is an app origin, another loopback origin or opaque gets the app rule. One with no initiator and a network scheme to a non-loopback host is cancelled unless it is on the audited frameless allowlist, which starts empty; each such cancel is logged (host only, rate-limited). The renderer's own initiator (as Task 5 recorded it) is untouched, and so are non-network schemes from it or with no initiator. An app, other loopback or opaque initiator gets the app rule for every scheme, so an app's worker can't reach Aiden's own schemes, files or another site's blobs (review fix, 2026-11-27).
- **S58. App frames are tracked by frame tree node (3a; amends §6.3.4).** An admitted main-window subframe stays an app frame for its element's life, even after it navigates to another loopback origin. Its descendants are app context too, as is any main-window subframe on a non-renderer loopback origin and any whose chain doesn't reach the main frame.
- **S59. Aiden's own loopback ports (3a).** App frames can't reach the debugging ports, the renderer dev server or any port an Aiden service or Aiden-spawned daemon listens on (S72 lists them).
- **S60. Permissions are decided by requesting URL (3a; amends S9).** Electron gives permission handlers no frame. The design layer denies every non-main-frame request in the main window that isn't from Aiden's own origin or schemes, every request from an app origin, every request in an app export window, and display and device requests from app context. Gemini Live registers through the dispatcher's owner slot; its handlers are unchanged. The main window answers `select-bluetooth-device` with no device, and the session's HID, serial and USB choosers cancel for app context.
- **S61. Blocked counts and dialogs come from main (3a; amends §6.3.3's `blocked`).** Main counts cancelled requests, blocked redirects and refused navigations per app frame and sends them to the canvas. Sandboxed-dialog counts are read by main from Chromium's console notice; the page can print the same text, so they are display-only. The bridge has no `blocked` message.
- **S62. The app frame box (3a; amends §6.3.1).** `w = round(viewport.width × scale)`; `h = round(viewport.height × scale)` plus the title row; `scale` has 4 decimals. In 3a a corner resize keeps the aspect ratio and changes `scale`.
- **S63. HMR in 3a is Vite's only (3a; S12).** The Vite client is imported only from the frame's own origin. Other frameworks' "save, then the DOM settled" signal lands in Phase 4 with the toasts.
- **S64. React source mapping outcome (3a; §11 item 5).** Task 2's result, on Vite 8.3.5 and React 19: `file:line` holds, through `_debugStack` and Vite's inline source maps (the fiber has no `_debugSource`). No component-only fallback is needed.
- **S65. Export draws app frames alone (3a; S13).** The hidden window is on the default session under both dispatchers; frames inside the app draw empty; the address comes from main.
- **S66. Frame-blocking headers (3a).** For an app origin's responses inside app frames, `X-Frame-Options` and CSP `frame-ancestors` are removed; nothing else of the app's own headers is weakened.
- **S67. Loopback refusal for every non-app frame, in both flag states (3a).** `frame-src` lists the loopback sources statically, so the frame guard refuses a main-window subframe to a loopback origin that isn't the renderer's unless it is an admitted app frame (flag on), and refuses a `frame: null` navigation toward loopback, `https:` or an unknown scheme. Nothing a page could do before 3a can be done now, flag off or on.
- **S68. Element comments, text editing, Inspect and measure on app frames move to Phase 4 (3a; amends §6.3.3).** 3a's bridge carries the v1 pick core; `inspect-at`, `measure-at` and `edit-*` are re-added to the v2 bridge in Phase 4, which wires the Comment tool's element anchors, Inspect and text editing to it. In 3a, C + click on an app frame places a frame-level pin.
- **S69. Admission of app frames (3a; amends §6.3.2 and §6.3.4).** A main-window frame becomes an app frame only when the renderer placed it as an `app` node and main recorded its name token and expected origin, it is a fresh direct child of the main frame, its first navigation goes to exactly that origin, the initiator is the main frame, and the flag is on. Generative-UI frames, v1 file frames and unknown frames keep v1's guard and pin and are refused loopback targets.
- **S70. The registry never forgets a live frame (3a).** Membership lasts for the element's life with no reset. At the cap, only frames gone from the main window's frame tree are pruned; if it is still full, the new frame isn't admitted and shows its snapshot with "Too many live frames".
- **S71. Transports outside `webRequest` (3a; next to S5).** WebTransport (HTTP/3 over QUIC, from pages, dedicated workers and service workers) isn't seen by `webRequest`, and Electron 43.8.4 can't turn it off: neither `--disable-blink-features=WebTransport`, `--disable-features=WebTransport`, `--disable-quic` nor a CSP `connect-src` stops it. It joins TURN over TCP and the dev server's server-side requests as a documented gap; the guarantee is what §3 states, requests that go through `webRequest`, and the full route is §5.1 B's proxy in a later phase. App-context documents and workers still get an added loopback-only `connect-src` and `X-DNS-Prefetch-Control: off` as defence in depth, and reporting headers are stripped. DNS prefetching is already off app-wide. Task 2's probe (Linux Space, Electron 43.8.4, a UDP observer per source):

  | Mode | Page | Dedicated worker | Service worker | `webRequest` saw it | CSP violation |
  |---|---|---|---|---|---|
  | no switch | datagrams | datagrams | datagrams | no | — |
  | `--disable-blink-features=WebTransport` | datagrams | datagrams | datagrams | no | — |
  | `--disable-features=WebTransport` | datagrams | datagrams | datagrams | no | — |
  | `--disable-quic` (+ the Blink switch) | datagrams | datagrams | datagrams | no | — |
  | CSP `connect-src` (confirmed active: `fetch` to example.com blocked) | datagrams | datagrams | datagrams | no | none raised |
  | CSP + `--disable-quic` | datagrams | datagrams | datagrams | no | none raised |

  Preconnect and DNS prefetch outcomes are recorded in As built.
- **S72. Aiden's own ports, complete (3a; extends S59).** The set covers every Aiden loopback listener in `main/` (including the device hub proxy and local device host), the device hub and agent daemons Aiden spawns or reuses, electron-updater's Squirrel.Mac proxy (from the native feed URL), the renderer dev server, and the debugging ports read from the real switches. `check:aiden-rules` fails when a new loopback `listen` isn't registered or allowlisted with a reason.
- **S73. App export hardening (3a; extends S13 and S65).** App frames export as PNG or PDF only. The app must be running before the Save dialog opens; the handler answers `app-not-running` or `live-off`. The export window's document is CSP-sandboxed (no downloads, modals, printing or popups), downloads from it are cancelled, and it renders at zoom 1. PNGs are 1×: Task 2 showed `capturePage` gives the same pixels under device emulation. The export waits for 500 ms with no new request, at most 15 s, and gives up after 30 s.
- **S74. `[::1]` framing outcome (3a; S52).** Task 2's result: Chromium rejects `http://[::1]:*` as an invalid `frame-src` source and ignores it, so `frame-src` lists only `http://localhost:*` and `http://127.0.0.1:*`, and app frames refuse `[::1]` origins with "This app runs on IPv6 localhost, which the canvas can't show yet. Restart it on 127.0.0.1."
- **S75. Focus and keys (3a; amends §6.3.2).** App iframes are `inert` until entered, so a page can't take focus from Aiden. Esc inside an entered frame reaches the canvas through the bridge's `escape` message; a click on the canvas also leaves. While presenting, app frames stay inert unless entered, and Open full window isn't offered for them. **Decided (2026-11-27):** Task 2's probe 8 showed `inert` alone doesn't hold: a page's repeated `focus()` still pulled focus out of the composer into an `inert` iframe (1 of 20 typed characters landed). So `inert` stays on every app iframe that isn't entered, and while any app frame is mounted one document-level guard listens in capture phase for `focusout` and the window's `blur`. When focus moves into an app iframe that isn't entered, it goes back to the element that lost it, if that element is still connected and focusable; when nothing of Aiden's had focus (the body), the iframe is blurred. The check runs synchronously and once more in a microtask, with no polling and no timers. Entering a frame exempts that iframe until it is left; presenting keeps the guard. The guard is held while any app frame shows a page and is removed with the last one and on dispose (`renderer/design/app-frame-focus-guard.ts`). The guard restores Aiden's DOM focus, but with the page in another process Chromium keeps the app frame focused, and keys routed as a keyboard's are go to the page. In the Space every same-task variant lost all 20 keys, and a `setTimeout(0)` restore still lost 1 to 4 of 20. Probe 8 had used `sendInputEvent`, which reaches only the main frame's widget, so it couldn't see this. **Decided (2026-11-27, K1):** while `AIDEN_EXPERIMENTAL_DESIGN_LIVE` is on, main turns on Blink's `BlockingFocusWithoutUserActivation` at startup (added to `--enable-blink-features`), and every app iframe's `allow` list sets `focus-without-user-activation 'none'`, so a page's own `focus()` does nothing until the person activates the frame. With both, 0 of 20 keys leaked; the `allow` token alone does nothing. The guard stays as defence in depth. Entering holds only for the page on screen when the person entered: when it goes (the app stops, restarts or moves), the frame is left and the next page mounts inert. Stepping a presentation or clicking off the slide leaves an entered frame. K1's E2E is the canary for a Chromium that drops the feature.
- **S76. App service workers don't outlive design mode (3a).** Main keeps a device-local list of origins only: every loopback origin (other than the renderer's own) that an app frame loaded a page from, including the other local servers an admitted frame or its subframes navigate to (G5). Their service workers are cleared when design mode ends for the workspace and at every start, flag on or off. An origin that frames of several workspaces reached is cleared only when the last of them ends (or at the next start): a worker is per origin, so an earlier clear would pull it from under a page that is still live. Ownership is asked inside the serialized clear, as each origin's turn comes and again once its clear is done, so a workspace that reaches the origin while an earlier workspace's end is still clearing keeps it too. No page is let onto an origin mid-clear: `designCanvas:appFrameMount` answers only once no clear of the app's origin is queued or running. A page that reaches an origin while its clear runs anyway (a G5 navigation is decided at once, or an admission after the mount answered) may lose the worker to it, so its app frame is reloaded once that clear is done and the page registers the worker again. **Bounded limitation:** from the moment such a clear takes a worker until that reload, the page runs without it, and a reload also follows when the page arrived just after its own clear finished but before the rest of that clear's origins did. Default-port pages are listed as `http://localhost` (no `:80`). An origin leaves the list only once its clear succeeded, and one whose clear failed stays for the next try. 64 is a soft bound: past it, the oldest origins no live workspace owns are evicted, through the same serialized clear as every other (so the ownership check, the mount wait and the reload apply). An owned origin is never evicted, so with every listed origin owned the list grows past 64 until a workspace ends.
- **S77. App frame states follow the app's phase (3a; amends §6.3.2).** Stopped, waiting for consent, installing or starting, crashed (with Retry), running before load (the snapshot stays), attached-lost, too many live frames, live apps off and not in this workspace each have a fixed overlay using 2c's chip labels.

### Phase 3b amendments (2026-11-27)

Phase 3b (routes and skill) is built from [`2026-11-27-design-mode-v2-p3b-routes-skill.md`](../plans/2026-11-27-design-mode-v2-p3b-routes-skill.md) behind `AIDEN_EXPERIMENTAL_DESIGN_LIVE`. Its deviations are in that plan's As built section.

- **S78. Route discovery reads files only (3b; §6.3.6).** A pure core (`app-routes-core.ts`) and a disk walker (`app-routes.ts`) that follows no links: the app root and its convention folders are `lstat`ed and confined to the workspace's realpath, linked entries are skipped, the two parsed files (`src/routeTree.gen.ts`, `app/routes.ts`) are read with `O_NOFOLLOW` and parsed by an O(n) tokenizer and a recursive-descent reader (16 levels). It skips `node_modules` and hidden folders and stops at depth 10, 2 000 entries, 500 routes and 256 KiB per parsed file, returning `truncated: true`. Every read is confined (PR #966 review): the parsed files go through one no-follow handle that must be the file at its own real path afterwards, and so do folder listings on Linux. On macOS, a folder is listed by path, since Node can't list through a handle there. The residual is a process that swaps a folder for a link and back within one listing: it can only add folder names shown as routes, with no file read, write or run.
- **S79. One pattern syntax (3b; §6.3.6).** Next's brackets for every framework and for `params` keys: `[name]`, `[...name]`, `[[...name]]`. TanStack and Remix `$x` become `[x]`, a bare `$` becomes `[...splat]`, optional segments are listed once as the pattern. `isConcreteRoute` (no bracket left) gates every placement.
- **S80. The conventions (3b; §6.3.6).** Next `app/**/page.*` and `pages/**` (also under `src/`); TanStack `routeTree.gen.ts`, else `src/routes/**`; React Router a literal `app/routes.ts`, else flat `app/routes/**` (other code gives `/` only); Remix flat `app/routes/**`; Astro `src/pages/**`; every other framework `/` plus canvas.json. `routeFromFile` answers one path (written files); `routesFromFiles` sees the tree and drops layouts (discovery).
- **S81. canvas.json `routes` and `params` (3b; §6.3.6).** `routes` (≤ 200) replaces discovery in its own order; `params` (≤ 50 keys, ≤ 20 values) fills single-parameter patterns only, with segment rules (no empty, `.`, `..`, hidden or control characters, ≤ 200 characters); bad entries are dropped silently. Only the disk walk is cached (5 s per root); canvas.json is read fresh on every call.
- **S82. `design_app {action: "routes", root?}` (3b; §6.5).** A read-only seventh action that works while the app is stopped and shows no card. It answers `{status: "routes", root, framework?, source, truncated, routes}`, up to 200 entries, as JSON values only.
- **S83. Route-aware placement (3b; §6.3.7).** File tools only; the deepest root owns a path; a dynamic route only with a canvas.json value; one `{snapshot, config}` read per turn; at most 12 per turn; `removedAppRoutes` (keys `"<appRoot>\u0000<route>"`, newest 200) with `undoneRoutes` on save; one written-files timeline shared with `design/` pages; entry takes the newest 12 of both kinds and places the single app's `/` only on an empty page.
- **S84. Where Aiden's work lands (3b; §6.5).** S18's order for every placement 3b adds; the person's Add uses the page on screen, checked by main.
- **S85. The remaining tool changes (3b; §6.5).** `device` (phone 390 × 844, tablet 768 × 1024, laptop 1280 × 800, desktop 1440 × 900), `variantOf` by id (beside the variant set, in the original's group or a new one) and `label` (its own field, shown in the header); `canvas_update_frame` takes `route`, the viewport, `device` and `label` and keeps scale; `canvas_read` reports `blocked` from live mounts as a count only. Errors in `canvas_read` move to Phase 4. One analytics dependency, `onAppFrameAdded`, on the canvas tools.
- **S86. The live prompt and skill (3b; §6.5).** The live prompt section follows the turn's tools (`design_app` offered) and is static per turn; `LIVE_APP_PROMPT_MARKER` lets a stored live section be replaced. The skill keeps one name: `aidenDesignSkill(live)` returns the live text only with the flag on, and its live sections open with "When design_app is among your tools". `data-aiden-comment` in JSX moves to Phase 4. "Ask which to keep" stands in for Adopt until Phase 5.
- **S87. Add ▸ Page from app… (3b; §6.3.6).** Enabled for any known app (candidate, started or connected); the canvas flushes its pending save first, sends the page on screen and its view size, and main checks both. `placed` and `already` both focus the frame; `full` answers a full page. The placement is the person's own undo step.
- **S88. `design_app_frame_added` (3b; §6.10).** `{source: person|aiden, device_bucket}` with S85's buckets, reported from four call sites (the canvas tools, a written route, entry, and the person's Add), each after its write committed, never for a reused, refused or retracted frame. It carries no route, root, framework or count.
- **S89. Edge resizing (3c; §6.3.8).** Side edges change `viewport` and keep the scale; corners keep D15 (scale, keep the viewport). Each side is its own `NodeResizeControl` with bounds derived from the viewport range at the frame's scale. The resize mode clears synchronously after xyflow's final `{resizing: false}` change, and for a press without a drag by window capture listeners attached at mount (ahead of d3-drag's) with a generation-guarded timer. A drag is one undo step.
- **S90. ⌥-drag clipping (3c; §6.3.8).** Deferred: a clipped box conflicts with S62's recomputed frame box.
- **S91. Breakpoint ticks (3c; §6.3.8).** The bridge walks same-origin stylesheets within caps (64 sheets, 4,000 rules, 8 levels), into `@media`, `@supports`, `@layer`, `@scope`, nested style rules and `@import`s, skipping `@container`, for width conditions in `@media` text, including chained ranges, in px, or em and rem × 16; it keeps 200–4000, deduplicated and capped, before posting. Main and the canvas validate them and use them for display only. Ticks follow the zoom on width drags, a polite live region announces the size when the drag ends, and nothing snaps.
- **S92. The device menu (3c; §6.3.8).** Replaces the header's size text. Presets plus Custom… (200–4000, whole numbers) by the shared keep-scale rule, with a group refit. It is the keyboard path for resizing, and is off for a locked frame.
- **S93. Add view at width (3c; §6.3.8).** In the frame's More menu, after the pending save flushes; gated by the live flag and a design-mode chat that can frame, without route discovery; the new frame joins the variant set's root.
- **S94. ⌘D (3c; §6.3.9).** With the flag on and exactly one app frame selected, ⌘D is Duplicate page as variant; otherwise it is v1's duplicate. Canvas keys are ignored while a menu, popover or modal layer is open. The shortcut sheet row needs the `designLive` capability.
- **S95. The owner file and the copy's name (3c; §6.3.9).** The route walk finds the one file that serves the page (React Router flat files only, layouts excluded) and refuses with a reason otherwise (`config-router`, `dynamic`, `layout`, `no-file`, `several-files`, `special-files`, `relative-imports`, `route-literal`, `too-many`, `too-large`, `not-regular`, `truncated`, `read-only`). Page paths drop the query, hash and trailing slash. The copy takes the first free `-v2`…`-v9` through `wx`, moving on at `EEXIST`, from ordered candidate paths whose route must equal the wanted one. The relative-import check fails closed. Bytes are copied raw and written confined to the workspace.
- **S96. Move page file to Trash (3c; §6.3.9).** An `alertdialog` confirms first. One store update removes every app frame of that app root and page path, workspace-wide, and trashes the file in `beforeWrite` inside the file lock; if the canvas write then fails, the kept bytes are written back with `wx`. Undo (the toast's, shown only once the canvas has the Trash step, or ⌘Z) writes the file back with `wx`; redo removes the frames again but doesn't trash again. The Trash keeps its copy.
- **S97. The page-file ledger (3c; §6.3.9).** In memory, per workspace, the newest 16, one record per file. It reads each committed save of the chat with that save's `undoneRoutes`, on a per-workspace queue, acts inside the file lock after `canAct` (design mode, the same real path, a writable permission) and the confined target, and moves to explicit failure states it broadcasts on `designCanvas:pageFile`. Quitting clears it together with the undo history.
- **S98. Remove from canvas (3c; §6.3.9).** "Hide from canvas" is named Remove from canvas (⌫), canvas-only.
- **S99. Gates (3c; §6.3.9).** The flag, a design-mode chat that can frame, and a writable workspace from a new `workspaceAccess` dependency. Desktop only, for the person; Aiden gets no new tool.
- **S100. Analytics (3c; §6.10).** `design_app_frame_added` gains call sites 5 (Add view at width) and 6 (Duplicate page as variant), each after commit with `source: person`. Nothing else in 3c sends.
- **S101. TanStack route literals (3c; §6.3.9).** A TanStack copy rewrites the one string argument of its single `createFileRoute(` or `createLazyFileRoute(` call (not one preceded by `.`) by its offsets; imports and other strings don't count. Anything else refuses with `route-literal`.

### Phase 3d amendments (2026-11-27)

- **S102. The scaffold card (3d; §6.8).** The ask is one main-owned `scaffold` card, also the launch consent; raised by `design_app scaffold` or the chip's Add design app…; declines as 2b's; desktop window owner only. As built, `designApp:scaffold (chatId, {pageId})` resolves the service's problems and throws only on a guard refusal (not attended, not in design mode, page not on the canvas, bad arguments); the tool doesn't pass the turn's signal to the service, so stopping a reply ends only its wait.
- **S103. The offer (3d; §6.8).** The offer table: `react-nonweb` mocks, the starter for no React or web app (and non-React desktop apps); refusals for runner, unknown framework, no dev script, invalid package.json, truncated, any web or configured root, unsupported config, read-only.
- **S104. The folder and the marker (3d; §6.8).** `design-app`, then `design-app-2`…`-9`; the `"aiden": {"designApp": 1}` marker decides reuse only; never `design/`; refused when the root's workspace patterns cover the folder. After code review round 1, the second check runs under the workspace admission after the card is answered: a fresh detection and offer must match the card's kind, folder and source, or nothing is written (a refusal answers `scaffold-refused`, any other change `scaffold-failed` step `changed`). A refusal carries the `folder` it names.
- **S105. The template (3d; §6.8).** The template: four exact pins equal to Aiden's lockfile, a committed registry lockfile, `.npmrc` (as built it also sets `loglevel=http`, so a failed install's tail names the fetch error), a self-contained `vite.config.js` with inline PostCSS, no Tailwind, always npm, upgraded only with a release, `extraResources`.
- **S106. The network (3d; §6.8, §6.2.3).** Network only through `npm ci` after the Allow; the person's npm registry settings; sha512 integrity; no install scripts, audit, fund or update check; reinstalls under 2b's consent.
- **S107. Writes (3d; §6.8).** Confined, create-only, bounded writes, verified before the fingerprint is approved; the canvas.json entry is `{root, script}` with no `mock` field. As built, with 3c's rule that Aiden never deletes a file on rollback (PR #968 round 4), a failed write removes nothing: what was written stays and is named, and `package.json` (the marker) is written last, so a partial folder is never a design app. After code review round 1, the approval is bound to the card: main works out the launch fingerprint from the bytes it wrote (`writtenMockLaunchFingerprint`, the same files `readLaunchSurface` hashes) and passes it as `shown` against the disk read, under the admission, so a script, lockfile, rc or config file changed or added after the write approves nothing (`step: "verify"`), and the next start asks with the launch card. A file a failed write emptied is named in `kept`. After round 2, a read that throws during that check (the folder deleted or swapped mid-read) also answers `verify` rather than rejecting, and who may scaffold (available, desktop owner, permission) is checked before a call joins one in flight.
- **S108. Detection and routes (3d; §6.3.6, §6.8).** Detection sees `design-app*` folders; `mock` from the marker; mock routes use TanStack's flat-file rules, so 3b's placement and 3c's ⌘D and Trash work; concrete routes only. As built, mock route discovery lists concrete routes only, and the template's `routePath` mirrors main's rule for pathless and group tokens, spaces and `%`.
- **S109. aiden.mock.json (3d; §6.8).** `aiden.mock.json` (aliases, stubs, globals) as validated data; alias targets refuse `.git`, `.aiden`, hidden folders and protected credential paths; `server.fs.allow` is the mock, its `node_modules` and the alias folders, with an explicit credential `fs.deny`; main's first pass: UI root, shell stubs, `exposeInMainWorld` globals; one React. As built after code review round 1, main leaves out of `globals` every name the template refuses (`window`, `document`, `globalThis`, `self`, `location`, `history`, `navigator`, `__proto__`, `constructor`, `prototype`, `eval`), so a preload that exposes one can't stop the design app starting. After the PR #1012 review, the template's `aiden-serve-guard` plugin enforces the allow list and the credential rule on real paths. Every requested or loaded file is `realpath`ed and must stay in a served folder. Neither the real path nor the asked-for path may be protected by Aiden's `isProtectedCredentialPath`; the template carries that rule's data as a generated copy, which its tests hold equal to the real rule. Vite's own lists compare only the asked-for path, so a link inside an alias could otherwise have served any file.
- **S110. theme.css and DESIGN.md (3d; §6.9).** `theme.css` is the `css-vars` export (amends `css-tailwind`); a clean-linting starter; react-nonweb drafts from the project's style files at scaffold, lint and export in memory before anything is written, else the starter; DESIGN.md's roots are invalidated after a scaffold.
- **S111. data-aiden-src (3d; §11 item 5, S11).** `data-aiden-src` from a JSX dev-runtime shim (probe first); `ws:`-prefixed workspace-relative `path:line` from a realpath'd root; `_debugStack` paths stay app-relative; Phase 4 resolves each by its base. As built, `walkReactSource` reports `base: "workspace"` for a `ws:` stamp, the bridge parser keeps it, and an empty, absolute or climbing `ws:` value gives no path.
- **S112. Toolchain and install failures (3d; §6.8, §6.2.5).** Toolchain before the card; install failures keep the files, with fixed network or auth hints from npm's codes; the chip's Add design app…, refusal row and problem. As built, the chip's menu line and the problem toast add the hint for a design app (`mock`) only.
- **S113. The home page (3d; §6.8).** `/` placed once on the resolved page after the start, whatever else is on it, an existing `/` focused; a pending placement survives one Retry in the run; iterations are `src/routes/` files; the tool waits for the card, then like `start`. After code review round 1, a new design app's `/` lands even where an earlier app in the same folder had its `/` taken off the canvas (`evenIfRemoved`), and that route leaves `removedAppRoutes`.
- **S114. The tokens offer and design/ HTML (3d; §5.4, §8).** The tokens offer is deleted in both flag states; flag on, no prompt or skill teaches `design/` HTML and written pages don't auto-place; flag off keeps v1's HTML method until Phase 7 deletes it. As built, v1's `design-system-offers.json` and its key are deleted once at startup by `cleanUpRetiredDesignSystemOffers`.
- **S115. Analytics (3d; §6.10).** `design_app_scaffolded {kind, outcome}`; `design_md_drafted` source `mock`; `design_app_frame_added` call site 7.
- **S116. Gates (3d; §6.2.4, §6.8).** The gates; `design_app` stays cardless because scaffold has its own card; desktop only; no Remote contract change.

### Phase 4a amendments (2026-11-29)

- **S117 (4a; §8).** Phase 4 ships as 4a (Inspect and point), 4b (feedback) and 4c (board tools), in that order, with 4c allowed beside 4b; the minimap already ships.
- **S118 (4a; §6.4.1).** Inspect is a canvas tool on X, exclusive with Comment and drawing, picking from the canvas without entering; live frames only, with a not-live state; flag-gated for both kinds.
- **S119 (4a; §6.4.1).** The core reports raw bounded strings; one parser makes numbers, keywords and hex (rgb, srgb, oklch, oklab, transparent); no token names until Phase 5.
- **S120 (4a; §6.4.1, S11, S111).** Sources are resolved by main inside the app root, or the workspace for `ws:` stamps, with no links, regular files ≤ 4 MiB and lines checked; only resolved paths are shown or sent; app `picked` drops `sourcePath`.
- **S121 (4a; §6.4.2).** Measure with ⌥ inside one frame; inside gives edges and apart gives axis gaps; the popover's To parent row is the keyboard and screen-reader path.
- **S122 (4a; §6.4.1).** The popover: a labelled dialog, the actions, Copy reference's format, step buttons and arrows, Enter starts on a selected frame, ⇧-click adds a chip, stale replies dropped, 2 s timeout.
- **S123 (4a; §6.4.3).** Chips: in memory per chat, 8 at most, deduplicated, cleared after send and on leaving design mode, back on a failed send, skipped by Steer; sent as "Design elements.txt" plus pictures through the comments' fitter; not browser grabs.
- **S124 (4a; §6.4.3).** The `<attached-design-elements>` block, its guard line, fields and caps; no html.
- **S125 (4a; S68, S86).** Element comments on live app frames through the probe; re-anchored on `ready` and `hmr`; no auto-resolve; `data-aiden-comment` in JSX in the live skill.
- **S126 (4a; §6.5, amended by 6a S408 & F4).** `design_inspect`: app frames and component cards; `selector` or `point` (at most one; required unless `picture: true`), `limit` 1–5, optional `picture: true`; a fresh load in an export-registered hidden window, one at a time per workspace, 10 per turn, 30 s; fenced page-reported output with resolved sources; optional 1× PNG viewport screenshot bounded to 1024×1280 and 512 KiB, vision-model gated (`seesImages`), with mount-readiness checks on component cards, honest scale/coverage notes on downscaled or clipped bitmaps, and a screenshot page-data warning line.
- **S127 (4a; §6.10).** `design_point_used {action}` from main through `designCanvas:pointUsed`; inspect once per activation, ask per chip added, comment per comment saved from the inspector; nothing from Aiden's tool.
- **S128 (4a; §6.4).** One probe registry for app and file frames, with requests correlated by id and page key, and `ready`/`hmr`/`scroll` passed on as frame events.
- **S142 (4a; S11, S111).** Page rects in document CSS px; app frames post `scroll`; app `picked` and `anchors` drop `sourcePath`; `isSourceStamp` refuses colons.
- **S143 (4a; S11, S109).** One `isAppSourcePath`; the resolver refuses hidden, `node_modules`, credential and non-source paths and walks every segment from the workspace's realpath.
- **S144 (4a; §6.4.3, P4e).** Design attachments belong to the send; a failed send restores only the draft's own attachments.
- **S145 (4a; §6.4.3).** Chips clear when design mode is confirmed off (the field absent, a broadcast, or a deferred broadcast) or the chat's workspace changes, never on a canvas unmount; hidden and unsent while not confirmed on.
- **S146 (4a; §6.4.1).** Inspect keeps the selection, owns Enter, focuses its summary, steps with arrows anywhere in the popover, and uses `aria-disabled` at the ends.
- **S147 (4a; §6.5).** `design_inspect` checks the running origin and clears settled workers, aborts cleanly, queues per workspace across chats, and is offered only with `design_app`.
- **S148 (4a; §6.4.1).** A 1 s cap on the source fetch that aborts the request; a timeout never closes the popover; `focusCanvas({onlyIfLost})` refocuses only when focus fell away.
- **S149 (4a; S11).** Page strings are single-line with control and format characters removed; routes come from the canvas document.
- **S166 (4a; §6.4.1, S11, S111).** A workspace-relative source is followed only from an app frame whose `appRoot` is a marked design-app folder; any other frame stays inside its own `appRoot`.
- **S167 (4a; S11, S120, S143).** Source files are opened once with no-follow, their real path checked through the handle against the workspace's real path, and their lines counted from that handle.
- **S168 (4a; §6.4.3, S145).** A chip add (⇧-click or Ask Aiden) takes its ticket at the gesture; one that a chip clear or a workspace move overtook, even while the page was still answering, is dropped with no chip, analytics, toast or announcement.

### Phase 4b amendments (2026-11-29)

- **S129–S136 (4b; §6.4.4–§6.4.6, §6.5).** Built as the Phase 4 outline planned them, as amended by S150–S165 and S169–S189 below: saves (S129) by S150, S151 and S175; updated frames (S130) by S153–S155 and S176; error frames (S131) by S156–S159, S169 and S178; Fix with Aiden (S132) by S161 and S180; log lines (S133) by S160, S185 and S188; `canvas_read` errors (S134) by S162 and S181; app text edits (S135) by S163, S171–S173, S186, S187 and S189; the minimap (S136) by S164 and S182.
- **S150 (4b; §6.4.4, S129).** Saves are watched per running app: one recursive watch on macOS and Windows, a bounded per-folder walk on Linux (2 000 folders, depth 12); hidden, `node_modules`, build output and scratch files excluded; 300 ms quiet, 2 s cap; can't watch → no toast, one log.
- **S151 (4b; §6.4.4, S109, S129).** The watch follows the app's `running` phase, confined to the workspace with no links; mock apps add their `aiden.mock.json` aliases (≤ 20, S109's rule); own writes from `write_file`/`edit_file` count for 3 s.
- **S152 (4b; §6.4.4, S129).** `designCanvas:appSaved {workspaceId, appRoot, elapsedMs, own?: {name, count}}`; no paths.
- **S153 (4b; §6.4.4, S12, S63, S130).** Updated = `hmr`, a new `ready` or `settled {changed}` within a window from the burst's first event (≤ 2.5 s back) to 5 s after; `expect-update` to live frames of that root on the page shown; 400 ms quiet. A save's own `settled` reply counts until the request's 5.5 s timeout and is timed at the window's end, since the bridge answers a page that never went quiet at its own 5 s (code review round 1).
- **S154 (4b; §6.4.4, S130).** The toast shows 600 ms after the first counted frame, is replaced by id per workspace, announced once by sonner, and Show fits the counted frames.
- **S155 (4b; §6.4.4, S130).** Dots clear after 1 s at least half in view with the window focused and the canvas visible; hidden "Updated" text; not stored.
- **S156 (4b; §6.4.5, S131).** One error per frame: page (first kept, +N more), load, server, in that order of precedence; page errors clear 500 ms after a clean `ready`/`hmr`; no captures while erroring.
- **S157 (4b; §6.4.5, §11 item 5, S64, S131).** Error sources mapped in the page through the module's inline map (1 s), a line only when mapped, resolved by main.
- **S158 (4b; §6.4.5, S131).** The error card: over the last picture with the page live underneath; Fix with Aiden, Copy, Show page, Retry; soft danger fill; one announcement per error.
- **S159 (4b; §6.4.5, S61, S131).** Failed loads come from main for the registered frame itself: network codes and HTTP ≥ 400, with fixed sentences.
- **S160 (4b; §6.4.5, S46, S133).** Last 20 log lines through S46's cleaner, ≤ 4 KiB each and 16 KiB in all; shown in the crashed card; the status chip menu gets Fix with Aiden, not the lines.
- **S161 (4b; §6.4.3, §6.4.5, S132).** Chips are a union on `kind` (`element`, `error`, `text-edit`), 8 per chat in all, with per-kind duplicates (text edits replace), caps, block entries, sentences and visuals; both new kinds count as `ask`.
- **S162 (4b; §6.5, S85, S134).** `canvas_read` lists `error {origin, message, source?, more?}` from a bounded main store fed by `designCanvas:appFrameError`, resolved again, cleared by run, route and removal; server errors from the snapshot; `aboutErrors` note instead of a fence.
- **S163 (4b; §6.5, S68, S135).** App text edits start from Inspect's Edit text, enter the frame, commit on Enter or blur, cancel on Esc; the page's original nodes go back; plain → changes, otherwise → after; no formatting; a shared text-edit core.
- **S164 (4b; §6.4.6, S136).** The minimap tints error frames through `nodeClassName` and the soft danger fill.
- **S165 (4b; §6.10, S141).** No network, no new background job beyond the watcher, no analytics event, no shortcut, no Remote or native change; one invoke and one notification channel.
- **S169 (4b; §6.4.5, S156, S159).** A document that answered ≥ 400 isn't bridged, so its own load can't clear the load card; a load's picture waits for both `load` and `ready`.
- **S170 (4b; §6.4.4, S12, S153, S156).** Overlay, bridge-owned and edit-restore mutations don't count; `settled` never starts the error clear; a frame with an error in the save's window never counts as updated.
- **S171 (4b; §6.5, S75, S163).** Edit text closes Inspect with an `edit` reason (no clear, no refocus), posts `edit-begin` only after the frame is entered, and leaves through `canvas.leave`.
- **S172 (4b; §6.5, S68, S163).** App-frame edits target the inspected element itself, never `normalize()` the page, and restore the whole subtree's node objects and text before `edit-end`.
- **S173 (4b; §6.5, S11, S163).** App `edit-start`/`edit-end` echo `edit-begin`'s `requestId`, travel as frame events with the page key, and are accepted only by the one session the person started.
- **S174 (4b; S109, S151).** `aiden.mock.json` is read with no-follow and a 64 KiB bound; aliases pass the template's shape rule, `aliasTargetRefused` and a real-directory confinement check, at most 20.
- **S175 (4b; §6.4.4, S151).** Own writes come from Pi and ACP turns, match at flush, and event paths are normalized; Linux watches follow new subtrees under the caps and release gone folders.
- **S176 (4b; §6.4.4, S153).** A mount's first `ready` never counts; one signal or mutation counts for at most one save.
- **S177 (4b; §6.4.5, §11 item 5, S157).** `mapStack` skips Vite, React-refresh and foreign frames, caps its input, posts errors in throw order, runs at most 4 mappings and caches maps per module URL.
- **S178 (4b; §6.4.5, §7, S158).** The load card has Reload; E2E drives a fixture route that answers 500; network codes are unit-tested.
- **S179 (4b; §6.4.5, S75, S158).** A visible error card leaves an entered frame and blocks entering, like a stuck frame.
- **S180 (4b; §6.4.3, S132, S161).** The chip store reports room, replace, already or full; replacements win at the cap and drop old crops; duplicates need the same kind; server chips have no `look`; "replaced" sends no event.
- **S181 (4b; §6.4.4, §6.5, S151, S156, S162).** A run is the span an app stays `running`; tool deps carry exit code and signal; cleanup and quit close the watcher and errors; feedback survives remounts and reports only changes.
- **S182 (4b; §6.4.4, §6.4.6, S155, S164).** The updated dot and the minimap tint use the solid status colours; surfaces stay for cards and chips.
- **S183 (4b; §6.4.5, S158).** Server crashes are announced only by the status chip.
- **S184 (4b; §6.4.4, S155).** Frame probes accept app commands; `AppFrame` owns the dot-clear timer.
- **S185 (4b; §6.4.5, S46, S160).** Log lines: a zero-byte probe, a partial line dropped only when there's a newline, UTF-8 byte clips on code points, and credential redaction before they're shown or sent.
- **S186 (4b; §6.4.4, S170, S172).** Text-edit work is drained from the observer with `takeRecords()` before the core returns, and records while editing are dropped.
- **S187 (4b; §6.5, S173).** Leaving a frame mid-edit keeps the session `finishing` for 1 s, so the resulting `edit-end` still becomes a chip.
- **S188 (4b; §6.4.5, S46, S160, S185).** Log lines use the logs IPC as it is (one read, a second only past 64 KiB) and redact multi-line blocks, then each line, before clipping.
- **S189 (4b; §6.5, S163).** Edit text shows only on app frames; only the app bridge's inspect core reports `editable`.

### Phase 4c amendments (2026-11-29)

From the Phase 4 plan (S137–S141) as amended by the 4c plan, and the 4c plan's own decisions (S190–S212), with S300–S303 from the PR review. What was built differently is in the 4c plan's As built.

- **S137 (4c; §6.4.6).** ⌘F on the canvas is the rebindable `designCanvas.find`, in the chat scope, overlapping every command but `chat.find`; as amended by S191–S192.
- **S138 (4c; §6.4.6).** Tidy up is ⇧T on every platform; as amended by S193.
- **S139 (4c; §6.4.6).** Copy as image is ⇧⌘C, with Ctrl+Shift+C and Ctrl+Alt+Shift+C off macOS; as amended by S194.
- **S140 (4c; §6.4.2).** ⌥S keeps a measurement that `canvas_read` lists and that goes stale when an end can't be found; as amended by S195–S199.
- **S141 (4c; §6.10).** No new analytics in 4b or 4c (S201).
- **S190 (4c; §8).** 4c is one PR, after 4b, behind the live flag.
- **S191 (4c; §6.4.6).** `designCanvas.find` wins by its place before `chat.find` and a `focusArea`, not by a skip; the find field keeps ⌘F; `designLive` claims no shortcut when off; it is an introduced default.
- **S192 (4c; §6.4.6).** Find lists every page's frames but lines and hidden ones, the page on screen first, 50 at most, as a combobox; Enter shows the page and frame through the person's own focus path.
- **S193 (4c; §6.4.6).** Tidy up uses `canvas_arrange`'s layout per parent set, leaves lines and locked frames, records no step when nothing moves, and is in Properties.
- **S194 (4c; §6.4.6).** Both copy chords work everywhere; the selection's on-screen union or the view, with the canvas's chrome hidden; main writes the clipboard, ≤ 8 192 px, no file, no permission.
- **S195 (4c; §6.4.2, schema).** Kept measurements are a field of app and file frames, 20 per frame and 100 per page, in version 3 with no migration; page duplicates keep them, ⌘D and variants don't.
- **S196 (4c; §6.4.2, S11).** A measurement's ends, relation, gaps and state; the inspect core names the target and the parent; ends are found by selector and tag only, and a stale one keeps its last numbers.
- **S197 (4c; §6.4.2).** ⌥S and Keep keep; already and full answers; labels open a popover to remove; each is one undo step; the Properties Arrange section.
- **S198 (4c; §6.4.2).** Drawn in canvas units with 4a's tokens, stale in neutral ones; hidden below 25 %, presenting, entered, measuring and on an error card.
- **S199 (4c; §6.5).** `canvas_read`'s page-level `measures` with `aboutMeasures`, flag on only, and one live-skill line.
- **S200 (4c; §6.4.6, docs).** Find a frame in the sheet and Settings; three read-only canvas key rows.
- **S201 (4c; §6.10, S5).** No analytics, network, background work, Remote, native or CLI change; one invoke.
- **S202 (4c; §6.4.6).** A focus-area command without a handler falls through to the next match; portalled canvas popovers join the region.
- **S203 (4c; §6.4.6).** Find's showing crosses pages with `own` and selects after the fit.
- **S204 (4c; §6.4.6).** ⌘F refocuses an open find field; canvas popovers close when the canvas hides or presents.
- **S205 (4c; §6.4.2, S11).** Measurement ends are found by selector and tag only, never `byId`; ids ≤ 64; one HMR retry.
- **S206 (4c; §6.4.2).** Kept measurements follow frame scroll events and the flow's zoom.
- **S207 (4c; §6.4.2).** Both bridges forward the ends; Keep advertises no shortcut.
- **S208 (4c; §6.4.6).** Tidy up skips hidden frames and keeps locked groups' boxes.
- **S209 (4c; §6.4.6).** What Copy as image hides; a counted capture attribute; the size after shrinking. Kept measurements aren't chrome, so they stay in the picture; their popover is hidden (review round 1).
- **S210 (4c; §6.4.6).** One polite live region on the canvas.
- **S211 (4c; §6.4.2).** `copyFrames` drops measurements.
- **S212 (4c).** Item names in a pure module.
- **S300 (4c PR review; §6.4.6, amends S204).** Find's query lives with the Find button, not in the popover's content, so opening again shows the last search, selected.
- **S301 (4c PR review; §6.4.2, amends S197).** A kept measurement's identity is its two ends and relation, an end being its selector and tag (case-insensitive), as finding it again needs (S205). An element whose tag changed under the same selector is another end, so keeping it is `kept`, not `already`.
- **S302 (4c PR review; §6.4.2, amends S196).** The locator subscribes to frame events in a layout effect: a page's first `ready` can land after the commit that mounts its frame and before passive effects, and the probe keeps no events.
- **S303 (4c PR review; §6.4.2, amends S198).** A measurement with no distance to draw (a child that fills its parent, siblings that touch or overlap) has no lines but keeps its label, the button that opens its popover: at the middle of where the ends meet (their overlap), reading `0 px` or `overlap`, and not drawn while that place is off the frame's page.

### Phase 5a amendments (2026-11-29)

From the Phase 5 plan (S213–S234), its plan review (S253–S268), its code review (S269–S279) and its PR review (S280–S286). What was built differently is in that plan's As built. 5b's S235–S243 and 5c's S244–S252 stay proposed in the plan's outlines.

- **S213 (5; §8).** Phase 5 is three PRs: 5a (tokens and drift), then 5b (Styles frame); 5c (directions and Adopt) may run beside them.
- **S214 (5a; §6.4.1, §6.6).** Behind the live flag; token names on app frames only; desktop only.
- **S215 (5a; §6.6.2).** Five judged token classes (colour, font size, line height, spacing, radius); font family and weight are named when they match and never judged. The DESIGN.md → CSS variables → frequency order applies per class, not per set.
- **S216 (5a; §6.6.2, §6.9).** DESIGN.md tokens are read by path into classes; `rem` and `em` by the root font size.
- **S217 (5a; §6.6.2, S37, S11).** `tokens-read`: the root rules' and computed custom properties, request-only, capped, parsed again at the bridge.
- **S218 (5a; §6.6.2).** CSS variables are classed by value, then by name words; Tailwind v4's `--spacing` is a base unit.
- **S219 (5a; §6.6.2).** The frequency scale covers 80 % of uses, with per-class caps, and never takes a value used once, unless the class has fewer than 5 uses in all.
- **S220 (5a; §6.6.2).** Lengths within 0.5 px, colours by CIEDE2000 > 2; always-on values (`0`, `normal`, radii of 999 px or more, colours with zero alpha) are never judged; drift is exact.
- **S221 (5a; §6.4.1, S119).** Token names and a soft Off scale label in the inspector, with the nearest token in its description.
- **S222 (5a; §6.6.2).** Code drift matches DESIGN.md tokens to CSS variables by `@google/design.md` 0.4.0's export names, with `light`/`dark` groups following the frame's scheme.
- **S223 (5a; §6.6.2, S11).** `scan`: visible elements only, 1 500 elements and 80 ms, 300 groups, 3 examples each; the scope comes from the document, never from the page.
- **S224 (5a; §6.6.2).** The check runs from a live frame's More menu or the page menu, takes its ticket at the gesture, reads up to 12 live frames, merges their groups, and keeps results in memory only.
- **S225 (5a; §6.6.2).** The side panel's Checks tab: code drift, off-scale values by property, the frames not checked and why.
- **S226 (5a; §6.6.2, S161).** Update code and Update DESIGN.md add a `drift` chip; Fix all with Aiden adds one `consistency` chip; their block entries fence token text as data.
- **S227 (5a; §6.10).** `design_drift_checked {count_bucket}` once per check a person finished.
- **S228 (5a; S41).** `designCanvas:designSystem` adds `hash` and `tokens`, by adding fields only.
- **S229 (5a; §6.9).** The worker reports typography levels as parts, letter spacing included.
- **S230 (5a; §6.5, S126).** `design_inspect` reports token names and off-scale values.
- **S231 (5a; §6.5).** Three live-skill lines on tokens, drift and the check.
- **S232 (5a; §6.5).** Aiden gets no drift tool; it reads tokens with `design_system read` and checks with `design_inspect`.
- **S233 (5a; S35).** No watcher in 5a.
- **S234 (5a; S5, §6.10).** No network, background work, Remote, native or CLI change; one new invoke.
- **S253–S268 (5a plan review).** The canvas forwards the new replies and the probe gets their command type; typography drift names and compare; `design_system read` stays unchanged; the inspect core reports `ownText`; one token colour parser; always-on values never counted; scan groups by property family; variable name precedence and the base unit; CIEDE2000 tested in Lab; status tokens, the Checks option and stored tabs; a row's Add to chat merges one group; a scheme change re-reads tokens; `design_inspect`'s budget and wiring; no component tokens in 5a; a clean `/tokens` fixture; 5c's in-place write, rollback and explicit redo (for 5c's plan).
- **S269 (5a review; S11).** DESIGN.md token paths, kinds and values are made one clean line (whitespace squashed, control and format characters dropped, capped) before the inspector, drift or `design_inspect` use them.
- **S270 (5a review).** The page scan skips only the tags on its own list; an element named like an object property (`<constructor>`) is scanned.
- **S271 (5a review; S224).** Each checked frame is judged against its own page's variables and scheme. A frame that read no variables borrows a same-scheme frame's of the same app, then any frame's of it; frequency scales come from frames of the same scheme; drift counts variables that aren't set on every frame with variables. A frame that didn't answer is listed as no answer.
- **S272 (5a review).** Check results belong to the chat's workspace: a workspace change clears them and the token caches. Leaving a page while its check runs drops that check, and the next page's Checks tab is free at once.
- **S273 (5a review).** **Check again** repeats the last check on that page: the same frames, or the whole page.
- **S274 (5a review; §6.6.3).** **Show** leaves focus where it was, and its outline waits for the frame's page (until the 3 s end) when the frame wasn't on screen.
- **S275 (5a review; S264).** Token sets are cached per frame, app, page load and scheme, and page scans per page load and scheme; a hot update drops both schemes' scans.
- **S276 (5a review).** A consistency chip names a frame with only drift by its own route.
- **S277 (5a review; As built 33).** The side panel's tabs always show their whole labels. The panel stays 352 px wide and its header row is the switcher's alone: the panel's own close button goes, since the canvas's **Hide side panel** button just above it and `I` do the same. When the tabs still don't fit (a larger UI font), the switcher scrolls sideways under edge fades, with no bar, and keeps the checked tab in view.
- **S278 (5a review).** A Checks row stacks its token or value, then its details in words ("used 3×", "Nearest: spacing.md (16px)"), then its actions, so nothing is cut at the panel's width. The Off scale label and colour swatches have no decorative ring.
- **S279 (5a review round 2; S277).** With no close button in the panel, a plain `I` pressed on any of its controls that isn't a text field or a control with typeahead (a closed Select, a list or a menu trigger, where `i` picks a choice; round 3) closes it (not with a modifier, while composing, or under a menu) and puts focus back on the canvas. Escape stays the panel controls' own (cancelling a rename or a held reorder). Show posts its outline at once and again when the frame's page says it's ready within the 3 s, since a post to a page still loading reaches no bridge. The switcher's strip pads 4 px inside its clip so focus rings show whole, and watches the tabs' own size so a live font-size change fades its end.
- **S280 (5a PR review; S222, S226).** A drift is one token, variable and pair of values. When the variable holds another value on another checked page, that is another drift row, with only its own frames, and its own chip; split rows' buttons name what sets them apart (S284). The chip's description names both values; its label is S283's.
- **S281 (5a PR review; S224, S271).** An off-scale group is one value as judged: app root, property, value, the scale's source and the nearest token. A value judged against another frame's set with another nearest token is another row, with only those frames' count and examples, and another group in the consistency chip; split rows' buttons name what sets them apart (S284).
- **S282 (5a PR review; S222).** A DESIGN.md token counts as not used as a CSS variable only when none of the checked pages with variables defines any of its names: the count is the intersection of each page's unused tokens, not the smallest page count.
- **S283 (5a PR review follow-up; S280).** A drift chip's label is the direction and token, and when another chip in the row has the same label (split drifts of one token), it adds what sets it apart (S284), such as "Update code: colors.primary · app #222222". The Remove button, its "Removed" announcement and the "Added" announcement use that same label. Split off-scale groups never make chips of their own: they're groups inside the chat's one consistency chip.
- **S284 (5a PR review; S280, S281, S283).** When split rows or drift chips share a name, each adds exactly the fields of its key that differ among them, and no others: for a drift, the variable, the app's value ("app #222222"), the DESIGN.md value ("DESIGN.md #000000") and the app root ("in docs"); for an off-scale group, the nearest token with its value ("nearest spacing.md 12px"), the scale ("CSS variable scale") and the app root. Rows use them in brackets after the name and chips after " · ", so every action and Remove button has its own name. Rows and chips no other shares keep their plain names.
- **S285 (5a PR review; S284).** Fields are compared in full, never as cut for display. A name shows at most 64 characters of a field: a value that differs early is cut at the end; one that differs later keeps its first 12 characters, then an ellipsis and the part from 8 characters before the difference ("DESIGN.md "Inter Displ…emFont, Arial"). Names that still match are numbered (S286).
- **S286 (5a PR review; S123, S283–S285).** The suffixes are for reading; uniqueness is checked on the rendered strings. Values can contain the very separators a name is joined with (", ", " · ", brackets), so after the suffixes every Checks action name, and every chip label in the composer row of any kind, goes through one pass: each set of identical strings becomes "… (1 of n)" to "… (n of n)" in list order, whatever made them alike, and a numbered name that would match another name or a fixed button ("Check again", "Fix all with Aiden") is numbered again. This also numbers element chips with one name (S123's tooltip still tells them apart); removing one gives the other its plain name back.

### Phase 7 amendments (2026-11-30)

From the Phase 7 launch plan ([`2026-11-30-design-mode-v2-p7-launch.md`](../plans/2026-11-30-design-mode-v2-p7-launch.md)), S380–S387.

- **S380 (7; §8, §10).** `designLiveEnabled()` defaults to `true` whenever `designModeEnabled()` is `true`; `DESIGN_LIVE_KILL_SWITCH = "AIDEN_DESIGN_LIVE"` (`0`, `false`, `off`, `no`, case-insensitive, trimmed) turns live apps and `DESIGN.md` off while keeping notes, shapes, flows, images, and manual `file` frames. `AIDEN_EXPERIMENTAL_DESIGN_LIVE` is retired and ignored; `AIDEN_DESIGN_MODE=0` still disables design mode (and `designLive`) completely.
- **S381 (7; §5.4, §6.5, S114).** Delete the retired v1 HTML mockup skill (`HTML_METHOD`, `COMMENTS_ARRIVE`, `GENERATIVE_UI_HOST_LIBS`, `AIDEN_DESIGN_SKILL_LIVE`, `aidenDesignSkill`) and v1 prompt (`DESIGN_MODE_PROMPT_SECTION`, `flagOnSection`, `DESIGN_MD_BULLET_PREFIX`, `"v1"` mode). `AIDEN_DESIGN_SKILL` is the single v2 skill in both flag states; `designModePromptSection(designMd, mode)` keeps `"live"` and `"limited"` (default `"limited"`); `withDesignModeSection(messages, text, now)` takes the exact live or limited section directly. Live/limited prompt strings remain byte-identical to Phase 5c.
- **S382 (7; §5.4, S114).** Delete v1 `design/*.html` auto-placement (`createDesignPageScanner`, `placeWrittenPage`, `isAutoPlacedPagePath`, `WrittenPageInspector.removed`, `pagesWrittenInChat`'s v1 HTML default — simplified to route-predicate only — and write-only `removedPagePaths`/`shownPagePaths`/`withRemovedPagePaths`/`undone` HTML save plumbing) in both flag states. Manually placed static `file` frames (`Add ▸ File…`), `isDesignHtmlPath`, edit-time `writtenPageInspector` checks, tweaks, and plain word edits remain supported; `parseDesignCanvas` stays tolerant of legacy v3 `removedPagePaths` and drops the key on save.
- **S383 (7; §6.12).** Redraw the onboarding Design Mode tile and code-drawn `DesignModeArt` (`mint` tint, theme tokens only, `oa-anim-*` classes only, zero decorative coloured outlines) to show live route frames (`/pricing`, `/pricing-v2`), a running app status chip (`Vite · :5173`), and an unobstructed floating inspector popover (`PlanCard`, `Ask Aiden`). Thread `capabilities.designLive` through `OnboardingFlow` → `visibleOnboardingFeatures` so `AIDEN_DESIGN_LIVE=0` and unsupported hosts (`platform === "other"`) show non-live copy without promising dev servers.
- **S384 (7; §6.10).** No new analytics events; remove `Experimental (AIDEN_EXPERIMENTAL_DESIGN_LIVE).` labels from `docs/analytics.md`.
- **S385 (7; §8, §9).** Switch all 12 live E2E specs and `scripts/design-md-packaged-acceptance.mjs` to default env, replace `AIDEN_E2E_DESIGN_LIVE_ALL` with `AIDEN_E2E_DESIGN_LIVE_OFF_ALL` and `LIVE_ON` with `LIVE_OFF`, delete the retired v1 auto-placement test in `design-canvas.spec.ts`, add a kill-switch positive control in `design-mode.spec.ts`, and verify full default-on regression, kill-switch pass, darwin host specs, and packaged acceptance.
- **S386 (7; §8).** Update `docs/design-mode.md`, `README.md`, `PRODUCT.md`, `docs/keyboard.md`, `docs/linux.md`, `docs/README.md`, `docs/plans/README.md`, `.memory/design-mode.md`, and stale flag-off production comments.
- **S387 (7; §10).** Measure isolated, interleaved N ≥ 5 startup timing (`session-started` → `electron-ready` / `renderer-ready` / `startup-reconciled`) default vs `AIDEN_DESIGN_LIVE=0` after 1 discarded warm-up launch, confirming zero `vite`/`node` descendants on launch and median `renderer-ready` delta within +50 ms or +10%.

### Phase 6a amendments (2026-12-01, built on `t3/design-mode-v2-p6`)

- **S390 (6a; §8, S380).** Component cards ship under `designLiveEnabled()` (default on unless `AIDEN_DESIGN_LIVE=0` or `AIDEN_DESIGN_MODE=0`), desktop-only (`darwin || linux` for the board server). Under `AIDEN_DESIGN_LIVE=0`, stored `component` frames stay intact in v3 documents displaying `"Live apps are off"`, and all board/component IPCs and tools answer `unavailable`.
- **S391 (6a; §6.7).** `*.canvas.{tsx,jsx}` files inside a Vite-family React app root define one component card per uppercase-initial named zero-argument export (`^[A-Z][A-Za-z0-9_$]{0,63}$`), with optional static `export const meta = { width?, height?, title? }` (clamped `120–4000 × 80–4000`, default `400 × 240`). Optional `.aiden/canvas/setup.{tsx,ts,jsx,js}` resolves in `<appRoot>` then `<workspaceRoot>` (regular file ≤ 512 KiB, no symlinks; default/`CanvasSetup`/`Setup` wrapping `{ children, colorScheme }`).
- **S392 (6a; §3, §6.7, S78).** Confined no-follow disk walk + `O_NOFOLLOW` single-handle reads (caps: depth 10, 2,000 entries, 100 files, 256 KiB/file, 40 exports/file, 500 total cards, 5 s cache invalidated on saves). Non-React apps refuse with `not-react`.
- **S393 (6a; §6.7, S25–S30, S57–S76).** Separate loopback-only `DesignBoardServers` (one Vite server per `(workspaceId, appRoot)` on `127.0.0.1:<port>`, supervised via `backgroundJobs.startDesign`, shared exposure poller, 60 s presence grace, never in Browser panel Local servers, composes `isAppOrigin` and network-side `appForOrigin`).
- **S394 (6a; S2, S26, S102).** Dedicated `kind: "board"` consent card keyed by `${workspaceId}\0${appRoot}\0board`, fingerprinting `package.json`, `vite.config.*`, `postcss.config.*`, `tailwind.config.*`, `tsconfig`/`jsconfig`, lockfile, RC/workspace files, and `aiden.mock.json`. Editing `*.canvas.*` or `.aiden/canvas/setup.*` does not re-prompt.
- **S395 (6a; §6.7, S403).** Self-contained `build/main/design-board-runner.mjs` (bundled without `packages: "external"`, zero non-`node:` bare imports, zero `extraResources`), unpacked via `asarUnpack` and verified in both `scripts/verify-macos-package.mjs` and `scripts/verify-linux-package.mjs`.
- **S396 (6a; §6.7, S62, S89, S118–S286).** Document v3 `kind: "component"` frame (`appRoot`, `componentFile`, `exportName`, `viewport`, `scale`, `colorScheme`, `label`, `guide`, `measures`), sharing the 6-live iframe cap (`"Not live"` overlay beyond 6 in 6a), full live parity (Inspect, Measure, Comments, Edit text, Tokens & Drift, Check consistency, Save watch, Error cards + Fix with Aiden, Dark mode, Side Panel Properties & Code tab, PNG/PDF Download, edge resize + Compact/Card/Wide/Mobile presets, canvas-only ⌘D).
- **S397 / S400 (deferred to 6b / 6c per S403).** `DESIGN.md` `@*.canvas.tsx` refs & Styles links move to 6b; sequential per-card offscreen snapshots move to 6c.
- **S398 (6a; §6.7).** `Add ▸ Component cards…` (focusable `aria-disabled` with `"No Vite React app in this workspace"` when unavailable), borderless `ComponentCardPicker` (`rankMatches`/`MatchText`, plain-text untrusted names, **Add all N cards** vs single export, `unreadable` rows, empty-state **Ask Aiden to create cards** adding a `components` chip without sending).
- **S399 (6a; §6.5, §6.7).** Extends `design_app` (`components`, `board_start|stop|restart|logs` sharing the 4-starts/turn cap), `canvas_place_frame kind: "component"`, `canvas_update_frame`, `canvas_read`, `design_inspect`, auto-placement on `*.canvas.{tsx,jsx}` write (12/turn cap, honoring `removedComponentCards`), `AIDEN_DESIGN_SKILL` (including props-required error-boundary & router-in-`setup.tsx` notes), and `LIVE_DESIGN_MODE_PROMPT_SECTION`.
- **S401 (6a; §6.10, §6.11).** Zero new analytics events; live-only onboarding copy (`"and component cards"` only when `designLive === true`, `DesignModeArt` unchanged); desktop-only (zero Remote/iOS/Android/CLI edits).
- **S402 (superseded by S404).** Original single-pass Phase 6 probe plan was split into the 6a/6b/6c phased probes recorded under **S403–S404**.
- **S403–S404 (6a; §8).** Split Phase 6 into 6a (Vite-family React), 6b (Next.js bundled runtime + `DESIGN.md` refs), and 6c (sequential `renderAppFrame` offscreen snapshots); pre-build probes P1a, P1-hostile R1/R2, P1b (Vite 5/6/7), P1c (hoisted monorepo), P2 (React 19 `_debugStack`), and P4 (`.aiden/canvas/setup.tsx` HMR & 403s) passed prior to build.
- **S405 (6a).** Dedicated O(n), regex-free JSX-safe top-level-`export` scanner in `component-discovery-core.ts` surfacing unparseable files explicitly as `problem: "unreadable"`.
- **S406 (6a).** Post-merge `sanitizeBoardConfig` + late `aiden-board-enforce` (`enforce: "post"`, `config: { order: "post" }` mutating in place, deleting `https`/`proxy`/`preview`), `configResolved` + post-`listen()` `assertListeningLoopback` failing closed (`board-config-refused`), `aiden-board-serve-guard` (`order: "pre"` + post-hook `stack[0]` re-hoist + `load` hook), per-workspace cache at `<userData>/design-board-cache/<sha256(workspaceId)>/<sha256(appRoot)>` deleted on `forgetWorkspace`, built-in Vite automatic dev JSX fallback when router plugins are stripped without `@vitejs/plugin-react`, and `optimizeDeps.entries`.
- **S407 (6a).** Eligibility requires `usesReact` + (`mock: true` or Vite-family framework + `vite.config.*`), workspace-confined upward resolution for `vite` + `react` (accepting symlinked `node_modules` inside workspace, refusing hoisted-above-workspace with `not-installed`), Vite majors 5–8 (`board-vite-unsupported`), and React ≥ 18 (`board-react-unsupported`).
- **S408 (6a).** Distinct `boardForOrigin` (`server: "board"`) + `runningBoardOrigin` enforcing kind-strict admission in `appFrameMount` (with validated `cardPath`), `app-export`, and `app-inspect`; stopped board origins stay restricted for the session.
- **S409 (6a).** Exact `servedFileGuard` mirror (`served = [workspaceReal]`, `unruled = [cacheReal, ...nodeModulesDirs, ...nodeModulesReals, viteClientReal]`, `.aiden/canvas/` prefix exemption checked against `isProtectedCredentialPath` on remainder, `node_modules` symlink realpath credential check, `load(id)` refusal); workspace-root `setup.*` fallback refused with `board-setup-duplicate-react` when `realpath(react)` diverges between `appReal` and `workspaceReal`.
- **S410 (6a).** Complete `removedComponentCards` undo/redo lifecycle (`shownComponentCards`, `withRemovedComponentCards`, `undoneCards` save option + step-key pruning, `store.ts` merge, `evenIfRemoved: true` on explicit person placement).
- **S411 (6a).** Board never auto-starts on design-mode entry; board consent & sticky ports persist in `app-records.ts` (cleared on `forgetWorkspace`).
- **S412 (6a).** Node-only `resolveDesignNode` (no package manager required) checking resolved `node -v` against selected `vite/package.json`'s `engines.node` before raising the consent card (`node-too-old` / `node-missing`).
- **S413 (6a; §6.7).** Per-card `/__aiden/card?file=…&export=…` iframes (intentional departure from §6.7's single sliced board iframe); calm `"Board · :PORT"` / `"Board · Starting…"` / `"Board · Approval"` / `"Board · Not running"` / `"Board · Crashed"` closed chip fallback & **"Component cards"** menu section; zero `design_app_started`/`design_app_frame_added` on board/component paths; data-fenced untrusted discovery strings; confined `.aiden/canvas/` save-watch exemption (excluding `.aiden/canvas/.env`).

### Phase 6b amendments (2026-12-01)

Built locally on `t3/design-mode-v2-p6b` (branched from Phase 6a `d29a2969f`) from [`2026-12-01-design-mode-v2-p6b-next-runtime-design-md.md`](../plans/2026-12-01-design-mode-v2-p6b-next-runtime-design-md.md). Desktop only; zero new analytics; zero Remote/mobile/CLI changes.

- **S420 (6b; §6.7).** `resolveBoardAppSupport` extends component cards to Next.js React ≥ 18 apps (`framework === "next"` → `"bundled-vite"`), while Vite-family apps with `vite.config.*` and 3d mocks remain `"app-vite"`. CRA, Gatsby, classic Remix, vinxi TanStack Start, `remix-3`, and non-React frameworks remain refused.
- **S421 (6b; §6.7).** Packaged `resources/design-board-runner/` (`"name": "aiden-design-board-runner"`, exact `vite: "8.3.5"` and `@vitejs/plugin-react: "6.0.3"`, NO `react`/`react-dom`, committed `package-lock.json` via `npm run design-board-runner:lock`, `.npmrc` with `ignore-scripts=true`, zero-network `shims/next/*.mjs`), copied via `build.extraResources` with explicit `filter: ["**/*", ".npmrc"]` and verified in both macOS and Linux package verifiers. Reuses Phase 6a's single esbuild-bundled `build/main/design-board-runner.mjs` (OQ1).
- **S422 (6b; §6.7).** Zero-network Next.js shims (`next/link`, `next/image` string & object shapes, `next/navigation` using `React.useMemo`, `next/router`, `next/head`, `next/dynamic`, `next/script`, virtual `next/font/google` via linear O(n) static import rewriter, `next/font/local`). Unshimmed `next`/`next/*` imports resolve to a virtual error module `\0aiden-next-unsupported:<spec>` (never crawling `node_modules/next`). Bare `react`/`react-dom` imports from `shimsReal` delegate to `appReal/package.json` alongside `resolve.dedupe: ["react", "react-dom"]` so shims always share the app's single React instance.
- **S423 (6b; §6.7).** In `bundled-vite` mode, `aiden-board-enforce` forces `envDir: false` (zero `statSync`/`readFileSync` on `.env*`), `envPrefix: "__AIDEN_DISABLED_ENV_PREFIX__"`, and `define: { "process.env": JSON.stringify({ NODE_ENV: "development" }) }`, asserted in `assertResolvedBoardConfig`; `aiden-board-serve-guard` and `BOARD_FS_DENY` continue returning HTTP 403 for `/.env`. Confined JSONC `tsconfig.json` / `jsconfig.json` `paths` (`tsconfig-paths-core.ts`: two-pass O(n) `stripJsonc`, relative `extends` depth cap 5 + cycle check + 512 KiB cap + no symlinks, lexical + realpath + nearest-ancestor confinement inside `workspaceReal`, credential-refused paths dropped, `targets[0]` emitted as `RegExp` aliases).
- **S424 (6b; §6.7).** Consented `<userData>/design-board-runtime/<lockHash>/` installer (`board-runtime-install.ts`): waiter-isolated shared `inFlightInstalls` keyed by `runtimeDir` with reference-counted internal `AbortController`, detached process-group `npm ci --ignore-scripts --no-audit --no-fund` (`process.kill(-pid)` on abort/timeout/dispose), `0700` temp dir, atomic `rename`, post-rename S8 stamp `.aiden-runtime-complete.json` (`{ version: 1, lockHash, viteVersion, reactPluginVersion, source: "npm" | "e2e" }`), and detached best-effort no-follow post-stamp pruning of superseded `<otherLockHash>` dirs (consulting live `getInUseHashes()` at prune time) and stale `.tmp-*`/`.tmp-stale-*`/`.tmp-prune-*` dirs (> 1 h & dead PID), refusing symlinked root or targets (OQ2, M3–M5, `m-r2-3`, `n-r2-2`, `n-r2-4`, `n-r2-5`).
- **S425 (6b; §6.7).** Unpackaged-only E2E hook `AIDEN_E2E_DESIGN_BOARD_NODE_MODULES` installs into isolated `<lockHash>-e2e/` with `source: "e2e"`. Packaged builds (`isPackaged === true`) unconditionally ignore the env var and require `source === "npm"`, non-symlink `node_modules`, realpaths confined inside `runtimeDir`, and exact pin version match.
- **S426 (6b; §6.7).** `kind: "board"` consent card widens to carry `runtime: "app-vite" | "bundled-vite"`, `installCommand?`, `packages?`, and `reason: "first" | "changed" | "install"`. Whenever `runtime === "bundled-vite" && needsInstall`, `DesignBoardServers` always prompts (ignoring stored `installShown`) and runs installation inside `gate.admit` after `approveBoardShown` + `dirsUnchanged` only when that attempt's approved card showed `installCommand`. Status chip shows `"Board · Installing…"` with Stop, `ComponentNodeView` shows `"Installing…"` without a Start button, and `app-tool.ts` returns `"installing"` status cleanly.
- **S427 (6b; §6.9, S397).** Pure linear O(n) `design-md/component-refs.ts` extracts `@<path>` + optional `#<ExportName>` from `DESIGN.md` YAML `components:` (any consistent indentation) and prose `## Components`, resolving DESIGN.md-relative with `appRoot`-relative two-candidate fallback (preserving confined `..` inside `appRoot`, post-resolution dedupe, cap 40). `DesignMdReader.read` resolves live confined 3-state status (`"ok" | "missing" | "unreadable"`) opt-in (`options.componentRefs`) with separate parsed-ref LRU cache and surfaces refs even on lint-failure states.
- **S428 (6b; §6.9, S238, S242, S319).** `StylesNode` `ComponentsSection` renders matched and unmatched component card links: muted `"File not found"` (`missing`), `"Can't read file"` (`unreadable`), or **Show cards** / **Focus cards** (interactive only when entered, sharing `Section`'s single roving Tab stop, non-⌘ keys trapped). Clicking focuses `.react-flow__node` before leaving the frame so focus never drops to `<body>`, keeps the ref button `aria-disabled` (preserving its Tab stop if re-entered while in flight, announcing `"Already adding those cards."` on repeat clicks), and invokes a unified deduped `placeComponents` (`evenIfRemoved: true`) + `boardStart` + `pendingFocus` flow. Live status refreshes via `DesignMdWatcher` ref-folder watches (up to 8 per root, evictable by primary `DESIGN.md` watches) and `useDesignSystemRead` refresh on Styles frame enter and action settle.
- **S429 (6b; §6.7).** Agent discovery (`discoverWorkspaceComponentsWith`), `AIDEN_DESIGN_SKILL`, and `LIVE_DESIGN_MODE_PROMPT_SECTION` cover Vite-family + Next.js React component cards (zero-network shims, `.env` non-read, no server-only `next/*`) and `DESIGN.md` `## Components` prose `@*.canvas.tsx` links while keeping prompt cache prefix stability intact.
- **S430 (6b; §6.7, §6.9).** Offline Electron E2E Scenarios C (Styles **Show cards** / **Focus cards** + live `"File not found" → "Show cards"` flip) and D (offline Next.js fixture with zero `node_modules/next` and zero `vite`, `bundled-vite` consent card, S8 stamp, all shims + `tsconfig` `paths` + `process.env` `"unset"` + `/.env` 403 + zero external network connections) in `tests/e2e/design-live-components.spec.ts`, mapped in `scripts/ci-e2e-spec-map.json`.

### Phase 6c amendments (2026-12-01 — offscreen snapshots for off-live-set component cards)

- **S440 (6c; §6.6).** Offscreen component card renderer (`renderComponentSnapshot` in `main/services/design-canvas/app-frames/app-export.ts`, pure core in `app-export-core.ts`): opens a fresh hardened hidden `BrowserWindow` (`appExportWindowOptions`, `guardAppExportContents`, `withAppExportRegistration`, default session), acquires `designFrameZoomGate.enter(1, signal)` per capture so 2× file-frame exports never starve, loads the card URL, calls post-`loadURL` CDP `Emulation.setEmulatedMedia` with Aiden's effective `appScheme` (failing closed if CDP fails), runs `APP_EXPORT_DARK_SCRIPT` only for per-card `colorScheme === "dark"`, calls post-`loadURL` `window.setContentSize(width, height)` (bypassing Linux/X11's `1279×1023` creation clamp up to `4000×4000`), settles network (`250 ms` quiet / `8 s` cap), verifies non-blank (element or non-empty text) / non-error-boundary `#aiden-card-root` (`COMPONENT_SNAPSHOT_READY_SCRIPT`), captures the exact viewport rectangle via `capturePage({ x: 0, y: 0, width, height }, { stayHidden: true })`, downscales high-DPI captures (`quality: "good"`) without upscaling, pre-scales captures above `2_073_600` pixels (~2 MP) before the first PNG encode and enforces the `512 KiB` encoded PNG cap (`encodeBoundedSnapshotPng`), and enforces a `15 s` hard timeout (`AppExportTimeout` → `"timeout"`) with immediate `window.destroy()` on abort.
- **S441 (6c; §6.6).** Main-process `ComponentSnapshotQueue` (`main/services/design-canvas/components/component-snapshot-queue.ts`): global concurrency `1`, FIFO order, max `24` queued (evicting the same sender's oldest queued entry first, else the global oldest, as `"superseded"`), `(workspaceId, senderId, frameId)` supersedence so two windows on one workspace never abort each other, zero retained PNGs in main, pre-run `verifyRunning` + `beforeRender` hooks, and `cancelFrames(workspaceId, senderId, frameIds?)`, `cancelBoard`, `cancelWorkspace`, `cancelSender`, `syncBoardStatus`, and `dispose`.
- **S442 (6c; §6.6).** Board & lifecycle cancellation wiring: `DesignBoardServers` status broadcasts feed `componentSnapshots.syncBoardStatus`, workspace removal and app quit call `cancelWorkspace` / `dispose`, and `whenSenderResets(event, "componentSnapshots", ...)` (captured with a per-sender reset generation before the handler's first `await`) cancels a reloading/destroyed window's captures automatically without enqueueing orphaned work.
- **S443 (6c; §6.6).** Capture IPC (`designCanvas:captureComponentSnapshot`, `designCanvas:cancelComponentSnapshots`): gated behind `designLiveEnabled()`, authorized identically to live mount via `liveChat(chatId)` (`canFrame`), validates `frameId` and real component frame fields, derives URL from main's `runningBoardOrigin`, reads authoritative `appScheme` (`appearancePreview.effective(...)` + `nativeTheme.shouldUseDarkColors` via `main/platform.ts`), calls `clearSettled(origin)` strictly after `verifyRunning` passes, and returns the shared `ComponentSnapshotResult` union from `renderer/shared/design-canvas/component-frame.ts` (`{ dataUrl, origin, viewport, appScheme, frameDark, width, height, bytes }` or typed errors `too-large | canceled | superseded | timeout | app-not-running | live-off | unavailable | failed`). Zero new analytics events.
- **S444 (6c; §6.6).** Appearance parity: both live iframes and offscreen captures honor Aiden's effective appearance (`light` | `dark`) via `prefers-color-scheme` and `data-appearance-scheme` (`subscribeAppliedAppearanceScheme`), while per-card `frame.colorScheme === "dark"` layers `APP_EXPORT_DARK_SCRIPT` on top.
- **S445 (6c; §6.6).** `FrameSnapshotCache` (`renderer/design/frame-snapshots.ts`): widens `version` to `FrameSnapshotKey = number | string`, tags entries with `source: "screen" | "offscreen"`, exports composite `componentSnapshotKey({ boardRunKey, saveGen, viewport, appScheme, dark })` and `componentSnapshotStableKey` / `stableKeyFromComponentSnapshotKey`, adds non-touching `peek(frameId, version)` and `peekLatest(frameId)` plus `useComponentFrameSnapshot` so target selection never mutates LRU order and zero full data URLs sit in per-card React state outside the `24 MiB` total LRU byte budget (`DESIGN_SNAPSHOT_MAX_TOTAL_BYTES`) and 60-entry count cap. `useRetiringFrame` guards `version === ""` against capturing when a board is stopped.
- **S446 (6c; §6.6).** Renderer snapshot scheduler (`renderer/design/component-snapshots.ts`): module-level singleton `boardSaveGenerations` store (subscribed permanently to `designCanvas:appSaved` so saves during canvas unmount still bump `saveGen`), `selectOffLiveComponentTargets` (zoom ≥ `DESIGN_LIVE_MIN_ZOOM = 0.25`, screen-visible area sort, max 24, upgrades `"screen"` entries to `"offscreen"`, skips keys already captured in `capturedKeyRef` so LRU eviction under budget pressure never loops recaptures), `150 ms` pan/zoom debounce, `850 ms` trailing save settle + 1 bounded `1000 ms` identical-bytes recheck (detected via compact 96-bit fingerprint, zero data URLs held outside cache) routed through the same serialized `runBatch`/`inFlightRef`/local-cancel pipeline, `flushCanvas()` gate, rendered-metadata match validation, separate bounded retry counters for foreign `canceled`/`superseded` (max 2, `500 ms`) vs cold-compile `timeout` (max 1, `1500 ms`) continuing the batch on per-card transient failures, and immediate sender-scoped cancellation when a card enters `live`, changes key, zooms out, or unmounts.
- **S447 (6c; §6.6).** `ComponentNodeView` (`renderer/design/nodes/component-node.tsx`): reads straight from `FrameSnapshotCache` via `useComponentFrameSnapshot` (zero per-card `lastGood` state), displays crisp `img[data-component-snapshot="true"]` (`alt=""` + `sr-only` `"Snapshot. Select to load live."`, 0 tabbable elements) sized to `viewport × scale` from top-left matching the live iframe geometry, takes one warm screen snapshot per iframe load (not per saveGen bump), hides **Not live** and live-only chrome (**Show error**, `[data-updated-dot]`, `BlockedLabel`), keeps the cached same-stable-key snapshot flicker-free during save-settle refresh (falling back to **Not live** if skipped or LRU-evicted), clears stale snapshots to `FrameSkeleton` immediately on board stop/restart, and transitions smoothly to the live iframe on click.
- **S448 (6c; §6.6, §6.9).** Offline Electron E2E Scenario A extension in `tests/e2e/design-live-components.spec.ts` verifying 6 live + 2 offscreen snapshots, 3-color `@media` breakpoints including `1600×900` Linux/X11 post-load `setContentSize`, Dark appearance parity on both live and off-live cards, `Button.tsx` save refresh, Light/Dark/Berry screenshots, click-to-promote, and zero external network connections. Desktop-only; zero Remote/iOS/Android/CLI/analytics changes.
