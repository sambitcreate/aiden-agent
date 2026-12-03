# Design Mode

Design Mode turns any desktop workspace (or private-folder) chat into a split chat + infinite design canvas, with Aiden placing, inspecting, and iterating on live HTML pages, visuals, images, shapes, flows, and notes directly alongside the conversation.

Design Mode is **on by default** on desktop (macOS and Linux). Set `AIDEN_DESIGN_MODE=0` (or `false` / `off` / `no`) to disable it completely (hides the toggle, shortcut, `/design`, canvas IPC, `aiden-design:` scheme, canvas tools, `aiden-design` skill, and onboarding tile). Bots, the Assistant, phones, and `aiden serve` do not run Design Mode.

---

## Entering and leaving

- **User-initiated:** Top-bar **Design** toggle, `⇧⌘L` (`Ctrl+Shift+L` on Linux, keybinding `design.toggle`), or `/design` (`/design off` to exit).
- **Aiden-initiated:** When **Settings → Appearance → Inline visuals** is `automatic`, Aiden can call `design_mode({ action: "enter", reason })`, which shows a consent card (**Enter design mode** / **Not now**). Unanswered cards time out after 2 minutes (`unavailable`); **Not now** suppresses further prompts for the rest of that chat (in memory) until you enter manually. `action: "exit"` needs no consent.
- **Persistence:** `ChatMeta.designMode` is persisted by main (`chats:setDesignMode`, broadcast via `chats:metadata-updated`), so it survives reloads and restarts. Forks do not inherit it.

## Layout and controls

- **Scoped sidebar:** Narrows to the active workspace's chats with an **‹ All workspaces** back link (clearing scope does not exit Design Mode). **Expand canvas** (`⇧⌘\`, `design.expand`) collapses the sidebar and is remembered across entries.
- **Chat column:** Default 420 px (draggable 360–560 px, stored in `aiden-agent.design.chat-width`). Hides the composer context meter to keep the column clean.
- **Canvas region:** Takes remaining width (min 320 px), temporarily closing the side panel and Quick View and restoring them on exit. Below 680 px total content width, chat and canvas stack behind a **Chat | Canvas** segmented control (with a **Widen window** banner when the display work area is ≥ 1280 px).
- **Navigation & tools:** Built on the shared `StudioCanvas` (`renderer/canvas/`). Wheel/trackpad or Space-drag / Hand (`H`) pans; pinch or `⌘`/`Ctrl`+wheel zooms (10–400%); `Shift+1` fits all, `Shift+2` fits selection, `M` toggles minimap.
  - Tools: `V` Select, `H` Hand, `C` Comment (with freehand marks), `N` Note, `T` Text, `F` Artboard frame, `R` Rectangle, `O` Oval, `L` Line, `⇧L` Arrow, `P` Pencil, `⇧P` Pen. Notes and text support basic Markdown formatting (`⌘B`, `⌘I`, `⌘U`).
  - Side panel includes Properties, Layers, Code, and **Tweaks** (DialKit-style controls, folders, versions, Shuffle, Send to Aiden, Make default, and floating panel on entered pages).
  - **Undo/redo (`⌘Z` / `⇧⌘Z`):** Every canvas change from a single Aiden reply groups into one undo step (`aidenTurn` on `designCanvas:updated`), without undoing workspace source file edits.
  - **Escape order:** Close popover → exit entered frame → return to Select tool (never exits Design Mode).

## Source of truth and frames

Designs live as ordinary files in the workspace (typically `design/<slug>.html`, `design/tokens.css`, `design/assets/*`) that you can edit, commit, and diff outside Aiden. The canvas document (`<userData>/design-canvases/<chatId>.json`, version 2, atomic compare-and-swap by revision, deleted when its chat is deleted) stores only layout, pages (up to 50), frames (up to 1,000 total, 400 per page), and comments (up to 500).

- **Frame kinds:** `file` (live workspace HTML in `aiden-design:` iframe), `artifact` (`render_artifact` visual via `aiden-genui:`), `image` (workspace PNG/JPG/WebP/GIF/SVG), `note`, `group`, `text`, `shape`, `stroke`, `connector`, and `frame` (artboard).
- **Live iframe pool:** At most 6 frames are live at once (entered, selected, or largest on screen); others render their last `capturePage` snapshot (and all frames show snapshots below 25% zoom or when the canvas is stacked behind the Chat tab). Frames ignore pointer input until double-clicked or entered with `Enter` (`Escape` exits). File watches debounce at 150 ms and reload frames in place.
- **Auto-placement:** HTML files Aiden writes/edits in design mode land on the canvas automatically (skipping hidden folders, `node_modules`, and paths you explicitly removed from the canvas, tracked in `removedPagePaths` up to 200). Existing inline HTML visuals can be placed via **Send to canvas** in their caption menu.
- **Generated images:** `generate_image` accepts `savePath` (with workspace symlink/hidden-folder containment and Unicode safety checks) and `placeOnCanvas: true` while design mode is on.

## Security and `aiden-design:` sandboxing

Workspace files are served into canvas frames via `aiden-design://<grant>/<relative-path>`:

- **Grants & containment:** Random per-chat, per-session grant token revoked if the workspace is removed or re-rooted. Paths resolve with `realpath` containment (refusing symlinks outside the root, `..`, absolute paths, dotfiles/dot-folders like `.git`/`.env`, and files > 8 MiB). Only web assets (HTML, CSS, JS, JSON, SVG, raster images, woff/woff2 fonts, text) are served.
- **CSP & sandbox:** Frames run in `<iframe sandbox="allow-scripts">` (no `allow-same-origin`, forms, popups, or top navigation) with `connect-src 'none'`, `frame-src 'none'`, `form-action 'none'`, `base-uri 'none'`. Vendored offline libraries (`chart.js`, `plotly.js`, `katex.js`, `katex.css`, and `aiden-ui.css`) are served under `/__aiden/lib/<name>`, and main injects `/__aiden/bridge.js`. `will-frame-navigate` (`main/services/design-canvas/frame-navigation.ts`) pins each frame to its own grant host.
- **No network:** Designs must bundle local fonts/images in the workspace.
- **Offline export & `canvas_inspect` window (`main/services/design-canvas/offline-session.ts`):** Runs in a dedicated in-memory session (`aiden-design-offline`) serving only `aiden-design:` and `aiden-genui:`, routing all other traffic to a dead proxy (port 0) with WebRTC `disable_non_proxied_udp`, `disableDialogs`, and app-wide `--blink-settings=dnsPrefetchingEnabled=false` to block `<link rel="dns-prefetch">` leaks. A zoom gate (`zoom-gate.ts`) isolates 2× PNG exports from 1× PDF/inspect renders so Chromium's per-host zoom cannot distort layout checks.
- **Visible canvas WebRTC note:** The main window and visual-snapshot window set `disable_non_proxied_udp` (blocking UDP STUN/TURN); closing TURN-over-TCP inside visible canvas frames would require a separate BrowserWindow session.

## Comments and bridge

- Main injects `__aiden/bridge.js`, communicating via `postMessage` (`aiden-design:*`) checked against a per-frame nonce and `event.source === iframe.contentWindow`.
- Clicking with **Comment (`C`)** picks elements via `data-aiden-src` stamps and `data-aiden-comment` IDs (with fuzzy re-anchoring states: `anchored`, `stale`, `lost`), optionally with normalized freehand pen marks.
- Queued comments collect in a tray above the composer and send with an `<attached-design-comments>` data-fenced block plus `capturePage` crops (in memory only). Comments save as `sent` before message dispatch so Aiden can reply and resolve them via `canvas_comment`.

## Aiden's canvas tools and skill

Registered only for attended desktop turns in Design Mode (capped at 60 canvas tool calls per turn; `canvas_page` and `canvas_duplicate` load on demand in codemode chats):

- `canvas_read` (cursor-paginated frames, viewport, comments, selection, optional downscaled screenshot)
- `canvas_place_frame`, `canvas_update_frame`, `canvas_remove_frame`, `canvas_focus`, `canvas_arrange`
- `canvas_inspect` (offline render check: uncaught errors, console errors, blocked/missing files, horizontal overflow, height, tweak validation, optional screenshot)
- `canvas_comment` (reply/resolve sent comments)
- `canvas_build` (atomic multi-item flow/diagram creation, up to 100 items)
- `canvas_duplicate` (single copy or up to 6 variants), `canvas_page` (manage pages)
- **Co-editing safety:** Tracks frame boxes Aiden last saw in the turn; if you move or resize a frame mid-turn, Aiden preserves your position/size and receives `changedSinceRead` / `keptPersonsBox`.
- **Automatic post-write checks:** After Aiden writes a `design/` page, an offline text-only check runs and journals findings before Aiden's next request (data-fenced, bounded).
- **Built-in `aiden-design` skill & Design system discovery:** On first use in a workspace without `design/tokens.css`, Aiden scans up to 12 bounded style/token files (colors and fonts only, HMAC-deduped in `design-system-offers.json`) and offers to generate `design/tokens.css` and `design/specimen.html` once you confirm.
- **Analytics:** `design_mode_entered`, `design_mode_exited`, `design_mode_declined`, `design_comments_sent` (see [analytics.md](analytics.md)).
