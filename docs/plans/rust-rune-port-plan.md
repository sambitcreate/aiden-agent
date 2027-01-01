# Rust/Rune port of Aiden: master plan

Written 2026-12-05 against main `bdb4b26c6` (`v0.72.0`, Pi `1.6.0`, Remote API revision 73).

**Status:** **v0.7 remaining parity row done** (wave V7, 2026-12-19, macOS): the whole ledger is closed
(`1,923` ported, `102` not-applicable, `0` pending/partial/later) and `GATE_MILESTONE` in
`rust/xtask/src/main.rs`, the CI `rust-parity` job and `scripts/check-ci-policy.test.mjs` are gated on
`--milestone v0.7` at `0 errors, 0 warnings`. Wave V9 (2026-12-20) then closed the five v0.7
desktop-parity gaps (Codex sign-in, Apple Foundation Models, automatic compaction preferences, cloud
transcription usage, local crash capture); the gate and ledger remain at v0.7. Known v0.7/v0.8
deviations are in section 8.9 (earlier: 8.4–8.8).

- Ledger (2026-12-19; 2,025 entries in 36 shards): `1,923` ported, `0` partial, `0` pending, `102`
  not-applicable; TS cases ported: `22,864/23,831` (the remaining cases live in `not-applicable` entries;
  `8` of the n/a entries were already classified at v0.5 — 6 Electron/WebAudio-only Live & MediaRecorder
  rows plus 2 Node `.mjs` Live spike/acceptance scripts).
- v0.7 (wave V7, 2026-12-19):
  - **Images Studio / Create Images:** `aiden-image-generation` (catalog/credential view/fal, Replicate
    and OpenRouter adapters/settings/runtime, loopback-only OpenRouter test redirect),
    `aiden-create-images` (workflow schema/store, scheduler, consent, run ledger, coordinator/executor,
    gallery, image port/export local-time hardlink writes, handlers), `aiden-feature-images` (home,
    All Images library, node canvas, consent sheet, run panel, viewer), desktop wiring (`src/images/**`,
    Settings → Image Generation page, transcript placeholder, close/quit guards reusing the existing
    StudioAssetStore), profile allowlist (`create-images/**`, `image-generation-settings.json`), and the
    `create-images` E2E (13 cases + 2 close-question tests) with FakeOpenRouter/loopback/Pictures isolation.
  - **Remaining parity rows:** workspace/follow-through/agent prompt cache, providers/usage/spending,
    settings/shell/onboarding/profile share, transcript/attachments/transcription, storage durable jobs and
    workflow evidence, Ghostty terminal core, subagents, design/pill/scroll, live annotation delivery,
    unassigned core/UI, and the 96 old-row deferred cases + 3 later-ported rows; 13 packages deduplicated to
    41 policy script rows per tests.md §4.3 (14 ported / 65 n/a) with `vendor-cua-driver` provenance coverage.
- v0.6 (wave I, 2026-12-17 to 2026-12-18):
  - **Design core, canvas and Studio:** `aiden-design-core`, `aiden-design-canvas`, `aiden-studio`, and
    `aiden-feature-design-mode` (canvas shell, panels, nodes, inspect, app chrome, layout and page-host
    surface); the desktop runtime and mount (`apps/aiden-desktop/src/design/**`: runtime, IPC, tools,
    window, page host, generated DESIGN.md turn), a real in-frame page host over `aiden-browser`'s
    `BrowserEngine` and Rune `NativeSurface` for App, File and Component frames (loads/HMR/errors,
    inspect/measure/pick, loopback/WebSocket containment), the split/stacked design layout with working
    divider and sidebar workspace scope, canvas drawing tools and note formatting bar, PNG/PDF/paper and
    original-file downloads with Present, side-panel item properties/layers/code, live app and component
    board servers/status chips/logs, consent owners and workspace permissions, DESIGN.md watch and
    styles/consistency panels, component cards/snapshots, Studio assets and their profile allowlist.
  - **`aiden serve` parity:** `aiden-server` parities `packages/cli` serve (serve loop, control/admin,
    pairing and status paths, startup/commands) with its v0.6 ledger rows accepted.
  - **E2E:** 17 Design/Studio Playwright specs (84 cases) ported through `AppHarness` to
    `apps/aiden-desktop/tests/e2e/design_*.rs` and `studio_foundation.rs`, all `ported` at `v0.6` with no
    exclusions, plus real-engine `design_page_host.rs` tests and the existing design/desktop regression
    suites. `ts_titles` recognizes Playwright `live`/`mock` `test.extend` aliases (54 newly visible TS
    cases).
- v0.5 (wave H, 2026-12-15 to 2026-12-16):
  - **Webhooks:** scheduled-task inbound webhooks and trigger-book persistence/routing
    (`aiden-schedule`, `apps/aiden-desktop/src/scheduled_handlers.rs`, `scheduled_webhooks` e2e). The
    links are answered by Aiden On The Go's listener; the desktop has no listener of its own for them.
  - **Speech and Read Aloud:** `aiden-tts` (TTS service, audio store, voice provider resolution,
    Read Aloud chat footer and Settings voice preview), `aiden-voice::local_speech::live`
    (`LivePreviewSession`/`LivePreviewManager`, speech detection, streaming driver callbacks),
    Remote speech routes (`tts/remote_speech.rs`), and the half-hour on-device recording limit
    (`tts/voice_recorder.rs`).
  - **Live voice:** `aiden-live` + `aiden-feature-live` + `apps/aiden-desktop/src/live`
    (`AssistantLiveController`, native `rune::Recorder` mic capture and `DisplayMediaStream`
    screen share, composer Live button, floating ribbon, screen source picker, voice approvals,
    window app-control over the Rune element tree, Settings → Aiden Live, and Remote `live:voice`
    relay).
  - **Simulators and Devices:** `aiden-devices` + `aiden-feature-devices` +
    `apps/aiden-desktop/src/devices{,_3d,_h264}.rs` (consent, host lifecycle, simctl/adb/hub, peer
    devices, SSH hosts, Environment → Devices tab, Device tools drawer, Android logcat with
    frontmost-app filter, float session, software-rasterized 3D `PhoneViewer`/`DuoViewer` over
    `ViewerRuntime`, and macOS VideoToolbox H.264 decoding with MJPEG fallback off macOS).
  - **Bot computers and isolated Bot browsers:** `aiden-bot-computers` +
    `apps/aiden-desktop/src/bot_computers.rs` (VMs run by Lume on Apple silicon Macs, still the older macOS lane: see 8.7; per
    `main/services/host-platform-capabilities.ts`, manual-only restore/start rules, bounded process
    and `vm_stat`/disk probes, RFB/VNC live screen frames, SSH guest driver, Settings → Bot
    computers); isolated per-Bot browser workspaces (`AidenBrowserBotService::with_live_browser`)
    behind the credential boundary (`hold_and_watch` re-reading held secret fields across
    navigations, masked snapshots, refusal of ordinary agents on Bot browsers, cleanup on delete).
  - **Bots runtime, handlers, routine events, UI, bubbles & Remote Bots:** `aiden-bots`,
    `aiden-bot-runtime`, `aiden-bot-routine-events`, `aiden-bot-handlers`,
    `aiden-feature-bots`, `aiden-feature-bots-pages`, `aiden-feature-bot-bubbles`, and
    `aiden-remote-server` Bot routes/sessions (durable harness on Pi Durable's own SQLite
    format, shared with Electron, streaming partials via `generate_streaming`, OpenRouter
    attribution stripping, shared `BotMutationGate` and `LegacyChatWorkHost`, Keychain/Secret
    Service capability anchor isolated from e2e profiles, tool assembly with effect-time
    revalidation, routine event watches and Composio probe, Bot Inbox rows, panel tabs, per-display
    Bot Bubbles Rune overlay windows with display-scoped access enforcement, Settings, and
    Onboarding first-Bot flow; Telegram integration removed per `origin/main` #1124).
- v0.4 (wave G, 2026-12-10 to 2026-12-14):
  - **Peers:** `aiden-peer` transport/discovery/pairing/bootstrap, Paired computers in Settings →
    Remote Access, Electron-compatible encrypted `paired-hosts.json` and `peer-pending-requests.json`
    storage (`0600`, Safe Storage cipher, automatic plaintext dev-file import & removal), host chips
    and remote groups in the sidebar, remote chat view/new chat/fork/control, peer project clone
    with pinned-fd `.env` limits, host runs, raw image uploads, remote-audience prompt prefixes, and
    composer remote-chat cases.
  - **Subagents and child chats:** v2 run store and migration, foreground supervisor and background
    coordinator, single app-clock authority/approvals/escalation, nested delegation with parent model
    options, `action: "list"` helpers and custom-agent inventory, workflow scripts/lanes/resume
    (embedded QuickJS sandbox), watchdog and LSP prepass, ACP harnesses (`aiden-acp` installer,
    launcher, provider, permissions, Settings runtime section), Subagents panel, helper chat, top-bar
    chips, child chats (`child_chats`, follow-through chips), durable jobs, and keep-awake
    background-job input.
  - **Browser, HTML visuals, and artifacts:** opt-in CEF 156.4.0 sidecar (`Aiden Browser Engine.app`,
    built `--release`, Keychain-backed cookie encryption on lasting profiles), browser panel and
    shared tool tab strip, Picture in Picture window, link opener, Element Grab, annotations, HTML
    visual guest pages (Expand, theme bridge, snapshots), and workspace artifacts store/tool/panel.
  - **Computer Use and form fill:** `aiden-computer-use` access gate, safety/platform broker,
    approval cards, guided setup, form-fill planner/extract/batch/helper client, and accessibility
    permission handling.
  - **Codemode and MCP in the loop:** codemode execution, deferred tool discovery, `tool_search`,
    per-server exposure settings, context lifecycle/pressure tools, and bounded `<mcp_servers>` /
    `AGENTS.md` prompt-section refreshes.
- v0.3 (waves E and F, 2026-12-08 to 2026-12-09):
  - **Settings → Storage** (profile measure, cleanup review of idle chats and worktrees).
  - **Scheduled tasks:** store and service core (per-job ownership, catch-up, quarantine), cron,
    script watches and connected-app triggers (`scheduled-task-triggers.json`), Scheduled view
    and editor, notifications; desktop and desktop-hosted Remote. Webhooks are v0.5.
  - **Git and worktrees:** commit and push dialogs (worker thread, "Pushed" state with link or
    create PR), branch menu (Environment card and the composer branch chip), unborn repos,
    managed worktrees (create, worktree-on-send, first-message commit, delete with snapshot and
    restore), review/diff/compare, Git query sync.
  - **GitHub:** PR chips, link and create PR, follow PR (`/follow`), Composio.
  - **Automation:** hooks (all events, trust store), keep-going goals (`/goal`, the goal loop,
    proposals), `/until` checks, check-backs, keep-awake.
  - **Generative UI:** native visuals, charts, images, Markdown, HTML admission and export.
  - **Voice and dictation:** pill, composer mic and live preview, local speech worker
    (transcribe.cpp, sherpa-onnx with Silero VAD; models download only on explicit action),
    cloud transcription, history.
  - **Updater engines** (macOS bundle swap, Linux DEB/RPM through `pkexec`), the sidebar update
    banner; **PostHog** in distribution builds (registry events only, crash replay).
  - **Remote host parity** on the desktop: Tailscale, pairing requests, workspaces, files, Git,
    schedules, run progress, host feed, host-authority answers both ways.
  - **Apps using Aiden** (loopback MCP server with per-app tokens).
- v0.1 (2026-12-06): desktop shell, sidebar, chat top bar, transcript, composer
  (Queue/Steer, approvals, mentions, history, context meter), `No workspace` chats, Settings
  (Appearance, Approvals, Shortcuts, Providers with OS key stores and manual catalogs, usage-data
  consent), turn admission + `rust-runs/` journals, limits persistence, and `aiden-server`
  (`serve`, `pair`, `status`, `revoke`, phone core loop).
- v0.2 first pass (2026-12-06):
  - **Chat ops and stores:** fork, triage timers and snooze wake, image sweep, per-chat write
    lanes, chat-transition recovery, prompt-time Pi journal sync (`PiCompactionSessionStore`,
    v3→v4 migration) shared by desktop, server and Remote.
  - **MCP client** (`aiden-mcp`, `aiden-mcp-oauth`): stdio (own process group, `aiden-imcp-launcher`),
    Streamable HTTP behind `McpFetchPolicy`, OAuth (PKCE, DCR, loopback `127.0.0.1:41390`,
    refresh), lazy start through `McpManager`, durable credential-cleanup journal, provider-key
    sharing; Settings → Connectors.
  - **Skills** (`aiden-skills`): registry, composer `$` picker, Settings → Skills, Remote skill routes.
  - **Web:** 17 search adapters, Tavily key pools (`KeyPoolTracker`), Settings → Web Search / Key
    Pool / Web Pages, desktop web-fetch extract mode; background jobs (`background_job`,
    `background-jobs/running.json`, leftover adoption, recovery at `aiden serve` start).
  - **Extensions** (`aiden-extensions`): `ask_user_question`, todo, btw, advisor (usage into
    `usage.json`), `display_image` (saved in the reply), `AGENTS.md` refresher; desktop and server.
  - **Terminal drawer:** VT + PTY, cursor blink, links (workspace files only), find, OSC 133
    prompt marks, resize handle, capped `terminal-history/` replay.
  - **Desktop-hosted Remote:** opt-in LAN host with Bonjour (`dns-sd` on macOS, `mdns-sd` on
    Linux), Settings → Control this device, QR pairing, pairing requests, phone turns on the desktop
    `GenerationService`. `aiden-server` adds attachments content, chat
    rename/delete/read/triage/move/fork, stream inputs, questions and skills routes.
  - **Providers:** Google Gemini wire, Google model discovery, provider artwork, provider-config
    migration, portable credential snapshot.
  - **Shell:** Aiden-drawn Linux window controls (`linux-window-controls` 4/4), app controls,
    environment focus, onboarding "What's sent" sheet.
- v0.2 wave D (2026-12-07), all reachable in the real desktop app with an e2e through the app path:
  - **Inbox and Dock badge:** Appearance → Sidebar `Inbox (Beta)`, Needs you / Working shelf,
    triage writes to `chat-triage.json`, Snooze submenu, Undo toast, `⇧⌘[`/`⇧⌘]` stepping,
    `⌘1`–`⌘9`, Dock badge count from `chat-read-markers.json` and live attention
    (`HostRunRegistry` + `pending_attention`); the badge is written only by a packaged build.
  - **`⌘K` command palette and `⌘/` shortcuts dialog** (every command of the catalog, a Bots page, recent commands,
    match highlights, result-count live region), slash palette ranking, and the keybinding
    editor's recording state.
  - **Quick Chat** in its own Rune window (`quick_chat/window.rs`) on the global shortcut, sharing
    the chat store and turn runner; Appearance → Quick Chat settings.
  - **Approvals:** the approval rules page (`approval-rules.json`) and Auto mode with the
    classifier judge (temperature 0, one request, no retry), run taint, judge spend on the usage
    list; Settings → Approvals → Controls in chat; the shared command reading on approval cards.
  - **On-demand tools** and web fetch: deferred tool loading, `web_fetch` handler and settings,
    Web Search rollout policy, compaction command admission.
  - **Chat ops:** copy message / copy title / copy latest response, Export…, Duplicate chat,
    Fork… with the `/fork` turn picker and "Fork with summary…" (real summaries through
    `ForkSummaryService` on the desktop and desktop-hosted Remote), delete and clear through
    `ChatApplicationService`; a fork copies the source's Pi journal through the cut (desktop and
    Remote). **Find in chat** (`⌘F`) with highlights and step.
  - **Workspace settings** dialog (General / Skills / Connectors, `⇧⌘,`), **limits editing** in
    Context & Limits, **memory writes** (Settings → Memory) with the frozen chat head state on
    desktop and server, `imagePlacements` saved with the reply, interrupted-reply Resume card
    (`interrupted-waits.json`), sticky activity headers.
  - **Diagnostics:** `diagnostic-health` store, diagnostic support (status, export, delete,
    Crashpad dump pruning), `diagnostic-ref-salt`, the full diagnostics contract.
  - **Model picker and Agent Slider** (after wave D): provider artwork and initial tiles in the
    trigger, rows and detail card; the thinking level saved per model (`*ThinkingByModel`, the
    chat's own level cleared); the local-model reasoning switch, read per turn; Quick Chat's
    Expand in the input row; Settings → Agent Slider (`aiden-feature-models::slider_settings`,
    the pure edits in `aiden-composer-core::agent_slider_editor`) saving to `config.json`, and
    onboarding's provider step seeding the slider (`seedAgentSliderForModel`).
  - **Infra:** Linux pixel and rect goldens in the `rust/tools/linux` container with the pinned
    Liberation font, `cargo xtask aiden-rules`, `parity check --strict` on PRs, Rust CI jobs
    (`docs/ci.md`).
- Goldens: the macOS and Linux golden profiles are not green (most stories differ in pixels; see
  tests.md 3.6.2), so both golden CI jobs are report-only. Settings goldens pass tree and rects for
  all 8 stories (`R-S-sweep`); transcript `long-chat`/`long-markdown` still fail on tree.
- Known gaps: see sections 8.4 (v0.2), 8.5 (v0.3), 8.6 (v0.4), 8.7 (v0.5), 8.8 (v0.6) and 8.9 (v0.7/v0.8).

**Reference since 2026-12-30: `main` at the tag `v0.75.0` (`c99113fb02`)**, with Pi 1.10.0 and Remote API
revision 77. The tag is merged into this branch: outside `rust/` it carries v0.75.0's own files, and the
parity ledger, the fixtures and the checks read those. Cases of v0.75.0 that no Rust test holds are
excluded with the milestone `later` and the reason "New in v0.75.0". What they check was compared by reading on
2026-12-31; the differences are fixed or in `rust/KNOWN-GAPS.md`. Since 2026-12-31 `main` at `652f186cf9`, 19 changes
after the tag, is merged the same way and ported; Pi and the Remote API revision did not move.

**State on 2027-01-01; resume here first.** The port follows `main` at `652f186cf9`, which is v0.75.0 and 19 changes
more, macOS first. Every package for it is merged on `claude/aiden-rust-rune-handoff-6ad7ea`, and so is the work on the
gaps that were known then. The ledger has 2,126 entries: 1,967 ported, 151 not applicable, 6 pending (new in v0.75.0,
milestone `later`), 2 removed in `main`; 23,513 of 25,461 TypeScript cases are ported.

- [`HANDOFF.md`](../../HANDOFF.md): how to build, test and package with plain Cargo, what no person has tried, what is left.
- [`rust/KNOWN-GAPS.md`](../../rust/KNOWN-GAPS.md): what the app lacks, one line each. Delete a line when you fix it.
- [`electron-defects.md`](rust-rune-port/electron-defects.md): faults of Electron the port found; fixed in Rust only.
- [`rust/TRY-IT.md`](../../rust/TRY-IT.md): the trial copy for a Mac, with its own profile.

Next, in this order: a person tries the trial copy; the Developer ID signature, notarization and one real update; the
vendor apps and one real Set up of a Bot computer; `main`'s changes after `652f186cf9`; then the
[cutover plan](../electron-cutover.md). Linux is paused since 2026-12-30 with 47 known gaps, three of them severe;
unfinished work is on the local branches `claude/rust-port-lane-20` to `-22`. Run the app only as the trial copy or
with `--profile-dir` and a throwaway folder until a packaged build has been accepted.

**The v1.0 wave (2026-12-20, history).** `GATE_MILESTONE` in `rust/xtask/src/main.rs`, `.github/workflows/ci.yml`
(`rust-parity`), and `scripts/check-ci-policy.test.mjs` are gated on `v0.7` (`0 errors, 0 warnings`;
v0.1–v0.7 all met). The v0.7 row closed every remaining ledger entry (Images Studio/Create Images,
remaining desktop parity rows, policy scripts and deferred cases); wave V9 (2026-12-20) closed the
five v0.7 desktop-parity gaps (Codex sign-in, Apple Foundation Models, compaction preferences, cloud
transcription usage, local crash capture), with residuals in section 8.9.
**v1.0 implementation wave V10 landed (2026-12-20):** the five workstreams (W10-1 packaging/updates,
W10-2 runtime carry-overs, W10-3 Bot pages, W10-4 performance/flakes, W10-5 goldens/cutover/docs) are
implemented, reviewed by independent reviewers until ACCEPT, and verified on the baseline:
- **Windows decision:** Windows is **unsupported and out of scope for v1.0** (macOS and Linux only;
  see [docs/electron-cutover.md](../electron-cutover.md#1-explicit-v10-platform-decision-macos-and-linux-only-no-windows),
  `main/services/host-platform-capabilities.ts`, `aiden-profile/src/capabilities.rs`, and
  `aiden-profile/src/runtime_mode.rs`).
- **Signed packaging & updates:** `aiden-updater` has a production feed/download/SHA-512/AppImage/
  macOS bundle-swap engine and desktop packaged-runtime detection; `aiden-xtask package
  macos|linux|audit` builds/signs/notarizes or stages packages and bundles the native helpers;
  `rust/PACKAGING.md` documents offline verification and the remaining real signing/notarization,
  Linux package-tool, and CI release steps.
- **Runtime & v0.2 carry-overs:** app quit cancels stalled provider HTTP/SSE reads; Linux
  GlobalShortcuts portal bind runs off the UI thread (120 s timeout, 4096-byte response cap) with
  immediate Toggle cancellation; Linux dictation sounds/paste and `script(1)` resolution/contract
  tests are wired; fork-summary journals write explicit ids/nul `fromId`/details in TS field order;
  MCP has a 10 min/60 s idle sweep and transparent reconnect; the phone owed-turn approval
  fallthrough is closed with all four fallbacks wired; Find-in-chat uses the production O(1)
  transcript revision + single-pass refresh; model picker uses `modal_wheel_outside(true)` and
  focus return.
- **Bot pages (§8.7):** Bots replace the sidebar with `/bots` auto-open, resizable/persisted panel,
  bubble shrink caller/main-window tick, paired-Bot avatar/Markdown/find/attachments/tool-activity
  parity, watch rows (source/status/Test/Model/Load saved/Refresh), shared Composio/OAuth connection
  setup dialog, local-time spending months, resume/unlock/focus wake, onboarding Bots art, and Bot
  runtime guards/migration/on-demand loader notes are implemented; honest Rune/OS limitations are in
  §8.10.
- **Performance & flakes:** opt-in `--profile manual` targets cover memory/run-ledger/transcript
  budgets (`rust/PERFORMANCE.md`); the five known parallel e2e flakes were root-caused and fixed
  (`background_jobs`, server lease, `design_app_status`, `voice_dictation`, `inline_visuals`).
- **Golden refresh & cutover:** report-only golden baseline, exact reference-capture prerequisites
  (updating `v01-hidden.mjs`/`run.mjs`/`run.sh` past v0.4/v0.3 and coupled golden hosts), and the
  coupled CI-blocking change are documented in W10-5's report; actionable UI residuals
  (`UI-03-shell-03/04/09`, `UI-01-onboarding-08`) are fixed; [docs/electron-cutover.md](../electron-cutover.md)
  contains the staged cutover, data compatibility matrix, pre-cutover `ProcessSingleton` gate,
  rollback and go/no-go checklist.

Remaining v1.0 rollout/integration items (not worker-implementable offline; plan stays active):
- Orchestrator React golden-reference refresh on macOS + Linux container (after updating the
  hide-list/milestone and coupled golden hosts) and the coordinated CI blocking golden promotion
  (`ci.yml` + `scripts/ci-required.mjs` + `scripts/check-ci-policy.test.mjs` + `docs/ci.md`).
- Verify `aiden-desktop`'s Chromium `ProcessSingleton` interop (`apps/aiden-desktop/src/singleton/mod.rs`)
  on real packaged macOS/Linux builds before Phase 2 dual-publish; real packaged-build
  acceptance/signing/notarization/Linux packaging/pkexec and Linux-only test execution (Docker/CI
  container); existing upstream Rune/rune-kit and load-sensitive golden/flake residuals listed in
  §8.10 (`GATE_MILESTONE` stays `v0.7`; the ledger's current numbers are above).

This plan merges the ten area specs in [`rust-rune-port/`](rust-rune-port/) and settles their
conflicts. Where a spec and this plan disagree, this plan wins. The specs stay the detailed
contract for their area.

Revised 2026-12-05 after three plan reviews (feasibility, UX parity, parity and data safety).
Section 13 records every finding and how it was applied or why it was rejected.

| Area spec | Covers |
| --- | --- |
| [shell](rust-rune-port/shell.md) | Process lifecycle, windows, split view, sidebar, routes, keymap, menus |
| [design](rust-rune-port/design.md) | Tokens, appearance engine, `aiden-ui` primitives, icons, golden harness |
| [transcript](rust-rune-port/transcript.md) | Transcript, Markdown, composer, docked surfaces |
| [settings](rust-rune-port/settings.md) | Settings shell and pages, onboarding, profile |
| [agent](rust-rune-port/agent.md) | Agent loop, managed runs, approvals, tools, orchestration, slash |
| [providers](rust-rune-port/providers.md) | pi-ai protocols, credentials, catalogs, model picker, Settings → Providers |
| [storage](rust-rune-port/storage.md) | Profile, JSON byte compatibility, durable files, chats, config, secrets codec, memory |
| [remote](rust-rune-port/remote.md) | Remote API host, pairing, TLS, streams, peers, `aiden serve` |
| [integrations](rust-rune-port/integrations.md) | Git, analytics, web fetch and search, updater, later MCP/terminal/browser/Bots |
| [tests](rust-rune-port/tests.md) | Test inventory, harnesses, parity ledger, checker, CI proposal |

## 1. Goal

Port the Aiden desktop app and its server to Rust, with every UI element drawn by
[Rune](https://github.com/anomalyco/rune) and every backend service in Rust. The person using
Aiden must see the same UX: the same layout, copy, keyboard behaviour, motion, states and data.
Ports follow opencode-rune: progressive
disclosure layout, explicit state machines, object-safe feature hosts, offscreen `--snap`
renders. They do not follow its "no tests" rule. Every TS test file gets a 1:1 Rust port or a
recorded reason why it does not apply.

### 1.1 Ground rules for every builder

- Work only under `rust/` and `docs/`. Never edit `main/`, `renderer/`, `packages/`, `ios/`,
  `android/`, `scripts/`, `tests/` or `protocol/`. TS sources and fixtures are read-only inputs.
- Never open a window on the host display. UI is rendered offscreen to PNG (Rune `--snap`,
  `Gpu::test_headless` + `Offscreen`). React reference shots come only from headless Playwright
  Chromium.
- Do not commit, push or open PRs; the orchestrator commits.
- AGENTS.md network and privacy rules apply unchanged (section 6.4).
- Rust: stable toolchain, edition 2024, `#![forbid(unsafe_code)]` in every headless crate,
  clippy-clean with `-D warnings`, no `unwrap()` outside tests, no `expect()` on user data.
- Coordination: append one timestamped line to the shared status file when you start, finish,
  or claim a shared file. Read it before touching `rust/Cargo.toml` or `docs/plans/README.md`.
  No secrets or log dumps in it.

## 2. Architecture

### 2.1 Tiers (progressive disclosure)

```text
rust/
  Cargo.toml              workspace: every member and dependency is declared here (scaffold-owned)
  rust-toolchain.toml     channel 1.99.1 + clippy + rustfmt
  clippy.toml             disallowed methods and types (section 7.4)
  .config/nextest.toml    profiles: default, ci, e2e, golden, manual
  README.md, ARCHITECTURE.md
  crates/                 Tier 3: headless libraries and the Rune UI foundation
  features/               Tier 2: Rune feature crates, no cross-feature dependencies
  apps/                   Tier 4: aiden-desktop, aiden-server, aiden-sink
  xtask/                  aiden-xtask: parity, arch-check, goldens, ci
  parity/                 tests.json (index), entries/*.json (ledger shards), fixtures/, reference/
  tools/                  Node .mjs helpers: reference-shots (Playwright), ts-fixtures (read-only TS goldens)
```

There is no Luau plugin tier; Aiden has no plugin system to port.

Dependency rules, enforced by `cargo xtask arch-check`:

1. Headless crates (`crates/`, no `rune*` dependency) carry `#![forbid(unsafe_code)]` and never
   depend on a Rune crate or a feature crate. No headless public API mentions a Rune type
   (`Tx`, `Cx`, `El`): host traits whose methods need `&mut Tx` live in the feature crate.
2. Rune foundation crates depend on headless crates, Rune, and earlier foundation crates in this
   fixed acyclic order: `aiden-icons` < `aiden-ui` < {`aiden-markdown`, `aiden-shell`};
   `aiden-kernel` depends on no other foundation crate; `aiden-rune-test` (dev) may depend on
   `aiden-ui`. arch-check encodes this order.
3. Feature crates (`features/*`) depend on crates only, never on another feature. Pure state and
   `step` functions take `&dyn XHost` (object-safe). Views are generic at the Rune callback edge,
   because Rune stores `'static` handler closures that downcast to the root state
   (`on_press_tx<S: 'static>`, `Runtime::new(fn(&S, &mut Cx<S>) -> El)`):
   `pub fn view<H: XHost + 'static>(host: &H, cx: &Cx<H>) -> El` (opencode-rune
   `features/mentions/src/lib.rs` shape; re-verify `Cx` mutability at the pin). Harness tests mount
   a fake state type that implements the host trait through a `fn` item. Composition (the
   composer showing the approval card and model trigger, Settings hosting the Providers page)
   happens in `aiden-desktop` through slots and page registries.
4. Apps depend on anything. Only apps start runtimes, read the process environment, and touch
   the real clock (through `aiden-core::Clock`).
5. One Rune git rev across the workspace. No `std::env::set_var` anywhere.
6. Dev-only crates (`aiden-testkit`, `aiden-agent-testkit`, `aiden-fake-provider`,
   `aiden-rune-test`, `aiden-e2e`) appear only in `[dev-dependencies]`.

### 2.2 Crates

Owner = the build package (section 9) that writes the crate in v0.1.

| Crate | Path | Kind | Owner | Purpose |
| --- | --- | --- | --- | --- |
| `aiden-core` | crates/aiden-core | headless | scaffold | `Clock`/`FakeClock`, `IdSource`, `Platform`, `HostCapabilities`, `HostIntegrations`, `Utf16Index`, env injection (`EnvSnapshot` values struct; renamed so it never collides with the kernel's `AppEnv` host trait), `Opener` trait |
| `aiden-shared` | crates/aiden-shared | headless | scaffold | Pure TS modules imported across package boundaries (section 9.1 list): failed-turn predicate, skill-provenance parse, attachment limits, assistant-turn stats parse, generation thinking, Google provider id migration, model visibility, provider failure classification and legacy-Pi mapping, tool-approval scope and preview parse, Bot routine thinking labels, Linux title-bar preference |
| `aiden-json` | crates/aiden-json | headless | scaffold | Order-preserving tolerant parser (lone surrogates), byte-identical `JSON.stringify` (compact and 2-space), `js_to_fixed`, `js_round`, bounded JSON, guards |
| `aiden-protocol` | crates/aiden-protocol | headless | scaffold | Wire types shared by storage, agent, transcript and remote: `ChatMessage`, `Attachment`, `GenerationTimeline` v3, `AgentStep`, chat metadata; unknown keys kept |
| `aiden-net-trust` | crates/aiden-net-trust | headless | scaffold | Verbatim copy of opencode-rune `crates/net-trust` (MIT, attributed): ureq agent configs and trust roots |
| `aiden-testkit` | crates/aiden-testkit | dev | scaffold | `TempRoot`, `FakeClock`, seeded ids, `Recorder`, `FakeHttp`, loopback agent, git repo fixture, JSON compare |
| `aiden-fs` | crates/aiden-fs | headless | w1-storage | Durable writes, safe reads, private storage, `DataStore<T>`, serial queue |
| `aiden-profile` | crates/aiden-profile | headless | w1-storage | Runtime profile and paths, host platform capabilities, flock lease, Chromium ProcessSingleton probe |
| `aiden-config` | crates/aiden-config | headless | w1-storage | `settings.json`, local `config.json`, `~/.aiden/config.json`, model cache, README seed, reload watcher, profile name; documents kept as ordered maps |
| `aiden-chats` | crates/aiden-chats | headless | w1-storage | Chat store, image CAS, read markers, triage (read), summary revisions, in-read migrations |
| `aiden-memory` | crates/aiden-memory | headless | w1-storage | Read-only SQLite memory facts and policy |
| `aiden-secrets` | crates/aiden-secrets | headless | w1-provider-protocol | Electron `safeStorage` codec (v10/v11), Keychain/Secret Service key lookup, provider key map with bindings, Pi credential store, legacy migration (storage's `aiden-secure-storage` is merged here) |
| `aiden-pi-ai` | crates/aiden-pi-ai | headless | w1-provider-protocol | Port of the pi-ai 1.10.0 subset (main's pin; see `rust-rune-port/providers.md`): messages, `Model`, `ModelStream`, three protocols (anthropic-messages, openai-responses, openai-completions), auth, bundled catalog. Plays the role agent.md calls `aiden-ai` |
| `aiden-provider-prefs` | crates/aiden-provider-prefs | headless | w1-provider-protocol | Renderer-side model logic: picker data, model display, provider display names, model selection, catalog revalidation, model preferences, per-provider thinking levels |
| `aiden-fake-provider` | crates/aiden-fake-provider | dev | w1-provider-protocol | Loopback LM Studio/OpenAI-compatible fake with scenario API (port of `tests/e2e/fixtures.ts` mock) |
| `aiden-theme` | crates/aiden-theme | headless | w1-design | Appearance types, presets, normalize, strict parse (same error strings), 69-token resolver, sRGB mixes, statics, intent |
| `aiden-icons` | crates/aiden-icons | Rune | w1-design | 190 lucide glyphs generated offline from the installed `lucide-react` 0.542.0 `__iconNode` arrays (lucide-static is not a dependency), Aiden mark, provider logos |
| `aiden-ui` | crates/aiden-ui | Rune | w1-design | `Pal`, `Type`, `Motion`, shapes, focus, layers, presence, focus return, modality, v0.1 component catalog |
| `aiden-rune-test` | crates/aiden-rune-test | dev | w1-design | `Harness` (mount, query by role/name, click, press, type), `tree()`, `snap()`, `golden::{assert_tree, assert_rects, assert_pixels}` |
| `aiden-keymap` | crates/aiden-keymap | headless | w1-shell-core | 69 command ids, chords, overrides v1, conflicts, menu model, dispatch |
| `aiden-shell-core` | crates/aiden-shell-core | headless | w1-shell-core | Route, guarded history, window state, lifecycle close flow, startup gate, focus regions model, split state, sidebar model, drafts, title reveal, capabilities |
| `aiden-kernel` | crates/aiden-kernel | Rune | w1-shell-core | `Feature`, `StateSlots`/`Slot`, `CommandRegistry`, `OverlayDispatcher`, host traits `AppEnv`/`AppFeedback`/`AppOverlays` (shape from opencode-kernel) |
| `aiden-transcript-core` | crates/aiden-transcript-core | headless | w1-transcript-core | Rows, steps and activity copy, reveal parser and gate, follow reducer, fold, reasoning, work details, turn stats, claim check, rich links, image fetch policy |
| `aiden-composer-core` | crates/aiden-composer-core | headless | w1-transcript-core | Draft store, history, placeholder, submission gating, busy mode (queue and steer), type-to-focus, attachments, queue, slider, thinking, context pressure, questions, todo |
| `aiden-slash` | crates/aiden-slash | headless | w1-transcript-core | Slash catalog (copied 1:1), parse, rank, availability |
| `aiden-app-proposals` | crates/aiden-app-proposals | headless | P1-APP-PROPOSALS-B18 | Host-owned App Proposal cards (main #1129): 20 kinds, digest pinning, one-shot commit, secret scrubbing, `app-proposals.json` (0600, 2 MiB, 500 cards, 30 days), chat ownership. |
| `aiden-approvals` | crates/aiden-approvals | headless | w1-approvals-tools | 9-step gate, tool classes, modes, scopes, coordinator, rules evaluation, `tool-approval-rules.json` document codec (Bot receipts, Bot rules and quarantine evidence kept), `canonical_json`, SHA-256 effect hashes, card model, previews |
| `aiden-tools` | crates/aiden-tools | headless | w1-approvals-tools | `read_file`, `write_file`, `edit_file`, `list_dir`, `glob`, `grep`, `run_command`, `web_fetch`, `web_search`; descriptors, summaries, side-by-side policy, bounded shell |
| `aiden-web` | crates/aiden-web | headless | w1-approvals-tools | Public-only resolver, fetch transport, page text, web search core with the default Exa route |
| `aiden-git` | crates/aiden-git | headless | w1-integrations | Hardened git runner, porcelain v2 parsers, `info`, generation git context (read-only) |
| `aiden-analytics` | crates/aiden-analytics | headless | w1-integrations | Event registry, prop specs, consent, `NoopTransport`/`LogTransport`; `PostHogTransport` only behind the `distribution` feature |
| `aiden-updater` | crates/aiden-updater | headless | w1-integrations | Update snapshot types, copy, `unavailable` outcome |
| `aiden-remote-proto` | crates/aiden-remote-proto | headless | w1-remote-foundation | Remote DTOs (omit, never null), capability and feature tokens, error envelope, SSE envelope, generated route table, strict JSON reader, `iso_millis` |
| `aiden-remote-crypto` | crates/aiden-remote-crypto | headless | w1-remote-foundation | HKDF, AES-256-GCM, X25519, manual pairing envelope, setup code, SPKI digest, scrypt credential digests, constant-time compare |
| `aiden-remote-tls` | crates/aiden-remote-tls | headless | w1-remote-foundation | Load Electron's SEC1 CA/leaf identity, renew with the same key (same SPKI pin), rustls `ServerConfig` |
| `aiden-generation-core` | crates/aiden-generation-core | headless | w1-generation-core | Agent contracts shared by agent, remote and apps (`GenerationEvent`, `GenerationOwner`, `AgentCommand`, `UsagePort`, `SpendingPort`, `LimitsPort`, `MemoryFactsPort`) and the pure generation modules: timeline v3 projection, delta coalescer, settlement, generation messages, compaction shared types, prompt-cache breakpoints, thinking-level reconcile, managed run state, runtime events |
| `aiden-providers` | crates/aiden-providers | headless | w2-providers | Registry, custom endpoints, discovery, auth coordinator, runtime resolution, pi.dev overlay, manual models.dev refresh, failure classification (re-exported from `aiden-shared`) |
| `aiden-limits` | crates/aiden-limits | headless | w2-providers | Usage store, spending ledger reads and writes (per-response record, `allowMore`, dispatch receipts), spending and usage-limit enforcement on turn admission |
| `aiden-agent-core` | crates/aiden-agent-core | headless | w2-agent (pass A) | Pi agent loop (steering, follow-ups, batches, hooks, nested tool calls) |
| `aiden-agent-runtime` | crates/aiden-agent-runtime | headless | w2-agent (pass A) | Managed run gate, retries, cut-off and Stop continuations, effect store, terminal outcomes; `ModelRuntimePort`, `SessionPort` |
| `aiden-compaction` | crates/aiden-compaction | headless | w2-agent (pass A) | LLM compaction with frozen prompts, token estimation, budgets |
| `aiden-chat-orchestration` | crates/aiden-chat-orchestration | headless | w2-agent (pass B) | `GenerationService`: admission, owners, prompt assembly, context, run input, owed turns; file adapter for `tool-approval-rules.json` over `aiden-fs` |
| `aiden-agent-testkit` | crates/aiden-agent-testkit | dev | w2-agent (pass A) | `FauxModel`, fake tools, in-memory `SessionPort`, paused clock |
| `aiden-shell` | crates/aiden-shell | Rune | w2-shell-view | `SplitView`, leading cluster, window controls, sidebar views, rows, dialogs, Add workspace menu, roving rows, focus regions view side, resize divider, chat top bar (title menu, workspace chip, 52 px drag band) |
| `aiden-markdown` | crates/aiden-markdown | Rune | w2-transcript-view | `rune_kit::Markdown` styled from tokens, code frame, highlighter, math policy, images |
| `aiden-remote-host` | crates/aiden-remote-host | headless | w2-remote-host | State registry, pairing, operations (idempotency), stream service and journal, chat projections, port traits |
| `aiden-remote-server` | crates/aiden-remote-server | headless | w3-server | tokio + hyper 1 + tokio-rustls LAN listener, router, auth and revocation fence, ETag/gzip, SSE cursor pump |
| `aiden-feature-transcript` | features/transcript | Rune | w2-transcript-view | Message list, rows, bubbles, reasoning, activity, callouts, actions, follow wiring; `TranscriptSource`/`TranscriptActions` host traits |
| `aiden-feature-composer` | features/composer | Rune | w2-composer-view | Composer shell, editor, chips, status lines, footer controls, slash palette, queued messages, questions, docked notices, workspace picker; `ComposerHost` trait |
| `aiden-feature-approvals` | features/approvals | Rune | w2-composer-view | Approval card, answered line, ask frame, shortcuts |
| `aiden-settings-core` | crates/aiden-settings-core | headless | w2-settings | Settings map, pages, search, copy tables, typed `AppSettings` (with `#[serde(flatten)] extra`), patch parser |
| `aiden-settings-service` | crates/aiden-settings-service | headless | w2-settings | `SettingsService`, `OnboardingService`, `ProfileService`, effects |
| `aiden-feature-settings` | features/settings | Rune | w2-settings | Settings shell and ported pages (General, Appearance, Approvals, Shortcuts read-only, About with update row) |
| `aiden-feature-onboarding` | features/onboarding | Rune | w2-settings | Onboarding overlay, steps, guided chooser host |
| `aiden-feature-models` | features/models | Rune | w2-models-ui | Model trigger, popover list view, detail card, thinking control |
| `aiden-feature-providers` | features/providers | Rune | w2-models-ui | Settings → Providers, Connect AI chooser, API-key and Local dialogs, remove confirm |
| `aiden-e2e` | crates/aiden-e2e | dev | w3-desktop | In-process `AppHarness` over `aiden-desktop` |
| `aiden-desktop` | apps/aiden-desktop | app | w3-desktop | Library (`App::new(paths, env)`, `view`) plus binary; kernel wiring, host impls, tokio bridge, `--snap/--tree/--script/--settle` |
| `aiden-server` | apps/aiden-server | app | w3-server | Headless Remote API server over the profile: `serve`, `pair`, `status` |
| `aiden-sink` | apps/aiden-sink | app | w1-design | Component story binary for primitive goldens |
| `aiden-xtask` | xtask | tool | scaffold | `parity`, `arch-check`, `goldens`, `ci` |

Later crates added in v0.2–v0.6 (all now workspace members in `rust/Cargo.toml`; see `rust/README.md`
for the full crate map):
- v0.2–v0.3: `aiden-mcp`, `aiden-mcp-oauth`, `aiden-skills`, `aiden-extensions`, `aiden-terminal`,
  `aiden-worktrees`, `aiden-github`, `aiden-composio`, `aiden-hooks`, `aiden-goals`,
  `aiden-genui-core`, `aiden-storage-usage`, `aiden-schedule`, `aiden-keep-awake`,
  `aiden-mcp-server`, `aiden-voice`, `aiden-voice-native`, `aiden-feature-terminal`,
  `aiden-feature-voice`, `aiden-feature-scheduled`.
- v0.4: `aiden-peer`, `aiden-subagents`, `aiden-subagent-tools`, `aiden-acp`,
  `aiden-acp-fake-agent`, `aiden-browser`, `apps/aiden-browser-engine` (opt-in CEF sidecar),
  `aiden-computer-use`, `aiden-artifacts`, `aiden-feature-browser`, `aiden-feature-peers`,
  `aiden-feature-subagents`.
- v0.5: `aiden-tts`, `aiden-live`, `aiden-devices`, `aiden-bots`, `aiden-bot-computers`,
  `aiden-bot-runtime`, `aiden-bot-routine-events`, `aiden-bot-handlers`,
  `aiden-feature-live`, `aiden-feature-devices`, `aiden-feature-bots`, `aiden-feature-bots-pages`,
  `aiden-feature-bot-bubbles`.
- v0.6: `aiden-design-core`, `aiden-design-canvas`, `aiden-studio`, `aiden-feature-design-mode`
  (plus desktop `src/design/**` design runtime, page host and mount; see section 8.8).
- Remaining for v1.0 / later: Create Images release readiness, remaining `later` integration rows and
  packaging (signed macOS/Linux distribution, Windows decision).

### 2.3 Runtime model

- The Rune UI thread owns all view state. `AppSpec::setup` starts one multi-thread tokio runtime
  on a named background thread for the agent and providers; nothing tokio crosses into feature
  crates.
- UI to agent: `AgentCommand` over a tokio mpsc. Agent to UI: `GenerationEvent` over std mpsc
  plus `rune::Waker`. Cancellation is a `CancellationToken` per run.
- Outbound HTTP uses one stack: `ureq` agents from `aiden-net-trust` on worker threads. pi-ai
  streams bridge a ureq worker into a tokio mpsc. `hyper` and `rustls` are used only by the
  Remote server.
- One rustls crypto provider: `ring`. `rustls`, `tokio-rustls` and `rcgen` are declared with
  `default-features = false` plus their ring feature, so `aws-lc-rs` is never linked.
  `aiden-net-trust` builds clients with `ClientConfig::builder_with_provider(ring::default_provider()
  .into())` (the one adaptation of the copied crate besides its name), so no code path depends on a
  process-default provider.
- Every feature is an explicit machine: `enum State`, `enum Event`, `fn step(&mut State, Event)
  -> Effects`, using `rune_core::machine` where it fits. No hidden state in view closures.
- Time and ids come from `aiden-core` seams. Only `aiden-core`'s real clock and the apps may
  call `SystemTime::now`/`Instant::now` (clippy `disallowed-methods`, allowlisted by arch-check).

## 3. Decisions that settle spec conflicts

| # | Decision |
| --- | --- |
| D1 | `aiden-protocol` is the single wire-type crate (transcript open question 4). The scaffold writes it so wave 1 can share it. |
| D2 | `aiden-pi-ai` is agent.md's `aiden-ai`. |
| D3 | storage's `aiden-secure-storage` is merged into providers' `aiden-secrets`. OS key lookup uses `security-framework` and Secret Service with Chromium's schema, not `rune::credentials`. Service and account names derive from the resolved profile `appName` ("`<appName>` Safe Storage" / "`<appName>` Key": production "Aiden Agent …", development "Aiden Agent Dev …"). "Item not found" and "access denied" are different outcomes: not found creates exactly one item in Chromium's format (random 16-byte password, base64), verified against Electron in the package; denied fails closed as "secure storage unavailable" and never creates an item. If the creation format cannot be verified, API-key onboarding on a machine that never ran Aiden is a recorded v0.1 deviation (8.3). KWallet profiles: see D25. |
| D4 | Layers, presence, focus return and input modality live in `aiden-ui`; `layer-stack.test.tsx` is ported once, there. `aiden-shell-core` does not own layers. |
| D5 | Sidebar sizes: the `SplitView` primitive defaults to 260 px (220–340); the chat shell and Settings pass 272 px (236–340), as the React app does. |
| D6 | One outbound HTTP stack (ureq via `aiden-net-trust`); tokio only in agent/providers runtime and the Remote server. |
| D7 | `web_search` with the default Exa anonymous route ships in v0.1 so the declared tool list (and prompt bytes) match TS. Other search providers fall back to the TS "provider unavailable" behaviour. Full registry is v0.2. |
| D8 | Approval mode Auto keeps its UI and behaves as Ask until the judge lands (the existing TS rule "Auto without a usable judge is Ask"). |
| D9 | Busy send modes Queue and Steer both ship (agent-core ports steering). |
| D10 | Unported providers, settings pages, sidebar rows and commands are hidden through the existing capability filters (`HostCapabilities`, `HostIntegrations`, `SettingsCapabilities.ported`), never shown disabled or stubbed. |
| D11 | The Rust app never writes Pi journals in v0.1. Electron's `syncChatMessagesToPiSession` re-syncs visible messages when it reopens a chat. Rust run journals and compaction summaries persist in a Rust-owned `rust-runs/` folder in userData. **Amended 2026-12-22 (owner decision, shared profile with Electron):** the tool-effect journal is no longer Rust-owned. Both apps use main's `pi-runtime-effects-v1.sqlite` and the verification and workflow evidence files at the profile root; an earlier `rust-runs/pi-runtime-effects.json` is imported once, then removed. The Pi journals stay in `rust-runs/`, so the "this tool call was interrupted" note lands in the journal of the app that recovered it, and the other app does not repeat it. |
| D12 | Renderer `localStorage` preferences (sidebar width, drafts, model choice) live in a Rust-owned `rust-ui-state.json` in userData. The first start reads Electron's Local Storage once, read only, for unsent messages and the view choices listed in [the cutover guide](../electron-cutover.md). |
| D13 | The ledger is one index plus per-package shards (section 7.2) so packages never edit the same file. |
| D14 | Per-area TOML parity manifests proposed in agent.md and storage.md are replaced by the single ledger. |
| D15 | `aiden-server` is a new headless binary. It does not replace `packages/cli` in v0.1; `aiden serve` parity is v0.6. |
| D16 | The desktop app hides Remote Access, Paired computers and Apps using Aiden in v0.1. Phones reach a Rust host through `aiden-server`. Desktop hosting of Remote is v0.2. |
| D17 | `aiden-server` reports `contractRevision: 73` and advertises only the features it wires. Shipped clients gate some calls on capabilities rather than `features` (iOS pairing activation awaits `GET /workspaces` with `try`; iOS home calls `GET /models` and `GET /usage`; approvals are answered through `POST /approvals/{approvalId}/respond`), so every route the iOS or Android core loop calls with a hard failure path is wired in v0.1 (8.1(6)). Unwired routes return the router's existing "not available" error. |
| D18 | Usage is recorded per turn (`usage.json`) and spend is recorded per response in `spending.json` (TS document format, compact, 0600, dispatch receipts), so existing spending and usage limits are enforced at turn admission in v0.1 with the existing notice, including "Allow $X more". Editing limits is v0.2. |
| D19 | macOS durability: match Node (`fsync`, not `F_FULLFSYNC`) on the append path; keep `sync_all` for atomic renames of whole documents. Measured in the storage package. |
| D20 | Development builds share `Aiden Agent Dev`, production shares `Aiden Agent`, exactly as Electron. |
| D21 | Cross-package TS imports are cut before wave 1: the scaffold ports the shared pure modules into `aiden-shared` (9.1), and the six small test files whose module lands wholly there move to the `foundation` shard. Lookups a headless crate cannot make (open overlay layers, keyboard platform) become injected inputs. `agent-slider-view` moves to w1-provider-protocol (it needs `parseModel`) and `transcript-image-fetch` to w1-approvals-tools (it needs the fetch transport). A builder that still meets a cross-package import takes the value as an input or trait parameter and records it in the status file; it never duplicates logic. |
| D22 | Approvals: "Always allow" persists to `tool-approval-rules.json`. `aiden-approvals` owns the document codec (byte goldens; `botGrantOperations`, Bot rules and quarantine evidence kept unchanged); `aiden-chat-orchestration` owns the durable file adapter over `aiden-fs` with the TS `DataStore` options and a TS loader-acceptance check. |
| D23 | Linux uses the system title bar in v0.1, whatever `resolveWindowChrome` would pick; Aiden-drawn Linux controls follow Rune risk R3 in v0.2. The window-controls component is ported and behaviour-tested but not shown; its golden and `linux-window-controls.spec.ts` move to v0.2; the Appearance "Window" group is hidden. Recorded in 8.3. |
| D24 | Platform rendering: on Linux text uses Rune's `FontSmoothing::WindfoilChromium` whatever `fontSmoothing` says (Electron ignores `-webkit-font-smoothing` there); the On/Off mapping applies on macOS only. `SystemMaterial::Sidebar` is used only on macOS with `translucentSidebar`; Linux windows are opaque with Electron's `backgroundColor` (`#181b21` / `#f6f7f9`) and only the CSS-equivalent glass `backdrop_blur(12)` inside Rune content. |
| D25 | KWallet (Linux `kwallet*` safe-storage backends): `aiden-secrets` reads the Chromium KWallet entry over zbus (already in the tree through Rune's `dbus` feature) when its folder/key naming can be verified against Electron in the package; otherwise KWallet profiles show the existing "secure storage unavailable" copy and the cases go to `excludedCases` (v0.2) with this reason. |
| D26 | Workspaces in v0.1: the composer's "Choose a workspace" picker (existing workspaces, folderless option, "Open folder as workspace…" through Rune `FileDialog::open_folder`) ships in w2-composer-view; the sidebar "Add workspace" menu ("Open folder as workspace…", "New empty workspace") and "New chat in…" ship in w2-shell-view. Workspace writes go to local `config.json` through `aiden-config`. |
| D27 | Settings → Providers Advanced ships "Custom endpoints → Add custom endpoint" and "Update model catalogs" with a manual models.dev refresh (explicit click, fixed `https://models.dev/api.json`, AGENTS.md manual-only rule). The v0.1 scope hid the "Chat title generation" and Apple Foundation Models rows (D10); wave V9 (v0.8) wired both rows and the AFM connection (see 8.9). |
| D28 | The composer and `aiden-ui` `TextArea` turn spellcheck on (Chromium's textarea default). macOS uses Rune's system spellchecker; Linux enables Rune's `hunspell` feature if it needs nothing beyond the system libhunspell, otherwise Linux spellcheck is a recorded deviation. The scaffold checks this at the pin. |

## 4. Data compatibility

Both apps stay live on one profile, so the Rust app reads and writes the existing Aiden data in
place. Nothing is imported into a new database and nothing is deleted.

1. **Paths.** `aiden-profile` resolves the same userData folder, `~/.aiden` config folder and
   runtime profile names as Electron on macOS and Linux, including every env/flag rule
   (`runtime-profile-core`, `aiden-config-dir`). **v1.0 decision:** Windows is unsupported and out of
   scope for v1.0 (macOS and Linux only; see [docs/electron-cutover.md](../electron-cutover.md)).
2. **One app per profile.** The Rust apps take a `flock` lease on `<userData>/aiden-rust.lock`
   and `aiden-profile::singleton` implements Electron's Chromium ProcessSingleton probe/claim/ACK
   wire protocol (verified against Electron 43.8.4). Both `aiden-desktop`
   (`apps/aiden-desktop/src/singleton/mod.rs`) and `aiden-server` participate in `SingletonLock`,
   with fail-closed live-PID executable checks and path-independent shutdown wake; verifying
   `singleton_electron` against real packaged macOS and Linux builds remains a Phase 0 pre-cutover
   gate in [docs/electron-cutover.md](../electron-cutover.md).
   Specifically:
   - The Rust desktop app claims the ProcessSingleton itself (SingletonLock, SingletonSocket,
     SingletonCookie) and answers a later Electron launch's START message with ACK, so that
     launch activates the Rust app instead of opening the profile. w1-storage records the
     START/ACK framing empirically by running a windowless Electron main script from
     `node_modules/electron` (temp `--user-data-dir`, `app.dock.hide()`, no `BrowserWindow`)
     against a test listener; if the framing cannot be verified, the probe ships detection-only
     and this gap is listed in 8.3.
   - `aiden-server`, a long-running daemon, watches `<userData>/SingletonLock` while it runs. When
     the lock names a live process that is not itself, it stops admitting requests, drains,
     flushes and exits with a clear log line.
   Full exclusion needs a small Electron change (flock `aiden-rust.lock` at bootstrap and quit like
   a second instance if held). That change is outside this branch's write scope, needs owner
   approval, and must land before `aiden-server` is advertised to users (section 11).
3. **Byte-identical JSON.** All writes go through `aiden-json`: `JSON.stringify` key order and
   number formatting (`ryu-js`), 2-space pretty where TS uses it, lone surrogates tolerated on
   read and re-emitted as `\udXXX`, unknown keys preserved on rewrite. Golden tests compare
   against output produced by the real TS code through `rust/tools/ts-fixtures/`. Fixture corpora
   are split in two: known-field fixtures must match TS byte for byte; unknown-key fixtures
   (the one intentional difference, storage.md §3.4) assert that Rust keeps the keys and that the
   TS loader accepts the result without a privacy or provider rewrite (no `writeChat` triggered).
4. **UTF-16 offsets.** Every offset on disk or on the wire is UTF-16; `Utf16Index` maps to Rust
   byte offsets.
5. **Secrets.** Electron `safeStorage` v10 on macOS (AES-128-CBC, PBKDF2-SHA1, 1003 iterations,
   salt `saltysalt`, IV of 16 spaces) and v11 on Linux (same cipher, PBKDF2-SHA1 with 1 iteration
   over the Secret Service or KWallet password; storage.md §3.8). Both are tested against
   Chromium-produced vectors. Provider keys keep their bindings.
6. **Migrations.** Rust runs the in-read migrations the TS store runs on load. A profile that
   needs a migration Rust has not ported loads read-only for the affected document and logs it;
   Rust never writes a document it could not fully parse.
7. **Do no harm.** In v0.1 neither app creates, rewrites or deletes Remote state (except the
   server's own files below), MCP approvals, terminal history, schedules, Bot state, design
   canvases or Pi journals. Each app has an explicit write allowlist; both do-no-harm tests
   (desktop and server) diff a fixture profile before and after a session against it, and every
   changed file must be accepted by the named TS loader:

   | File (folder per storage.md §1) | Desktop | Server | TS acceptance check |
   | --- | --- | --- | --- |
   | `chats/index.json`, `chats/<id>.json`, transaction markers, image CAS | yes | yes | storage `chat-store` loader |
   | `chat-read-markers.json` | yes | yes (`POST /chats/{id}/read`) | storage loader |
   | `settings.json` | yes | no | settings loader (`settings_roundtrip`) |
   | local `config.json` (workspaces) | yes | no | storage `config-store` loader |
   | `~/.aiden/config.json` (providers, custom endpoints) | yes | no | storage `portable-config` loader |
   | `provider-keys.json`, `pi-provider-credentials.json` | yes | yes (OAuth refresh only) | provider-protocol loader |
   | `provider-model-cache.json`, `pi-provider-models.json`, `models-dev-display-cache.json` | yes | yes (overlay only) | providers loader |
   | `main-window-state.json` | yes | no | shell-core loader |
   | `usage.json`, `spending.json` | yes | yes | providers loader |
   | `tool-approval-rules.json` | yes | yes | approvals loader |
   | v0.2: `aiden-remote-v1.json`, `aiden-remote-operations-v1.json`, stream journal files, TLS identity/leaf (`aiden-remote-identity/`, `aiden-remote-tls/`) | yes (only when enabled) | yes | remote-host and remote-foundation loaders |
   | `pi-runtime-effects-v1.sqlite` (+ `-wal`, `-shm`, import staging `.pi-runtime-effects-v1.sqlite.migrating-<id>`; imports and removes `pi-runtime-effects.json`), `pi-verification-receipts.json`, `pi-verification-evidence{,-v2}.json`, `pi-verification-evidence-blobs/`, `workflow-evidence.json` (D11 amendment) | yes | yes | `pi-runtime-effect-store`, `pi-verification-store` and `workflow-evidence-store` loaders |
   | `aiden-rust.lock`, `rust-ui-state.json` (D12), `rust-runs/` (D11; incl. `pi-compaction-sessions/`, where a fork's copied journal lands) | yes (`rust-ui-state.json` desktop only) | yes | Rust-owned; Electron ignores them |
   | v0.2: `logs/<name>.log` + rotations `.log.<n>` (incl. `background-job-<id>.log`), `tool-output-spills-v2.json` + `tool-output-spills-blobs/` (and the older `tool-output-spills.json`), `background-jobs/running.json`, `prompt-section-key` (+ spares `.1`–`.7`), `~/.aiden/memory/memory-v1.sqlite` (+ `-wal`, `-shm`) | yes | yes | diagnostics, tool-output-store, follow-through, prompt-section-secret and memory-store loaders |
   | v0.2: `empty-workspace-chats-migration-v1.json` | yes | no | empty-chat-migration loader |
   | v0.2: `terminal-history/<sha256(workspaceId)>.log` (sanitized, capped to 5,000 lines / 200,000 chars) | yes | no | terminal-history loader |
   | v0.2: `pending-mcp-credential-cleanup.json` (owner-only 0600, two-space JSON; written before a connector save/removal publishes and reconciled at launch) | yes | no | `mcp-credential-cleanup` journal parser (`parsePendingMcpCredentialCleanup`) |
   | v0.2: `mcp-oauth.json` (encrypted MCP OAuth sessions, owner-only 0600, base64 ciphertext through `aiden-secrets`) | yes | no | `mcp-oauth-store` loader |
   | v0.2: `web-search-existing-auth-bindings.json` (Web Search existing-provider-auth binding, owner-only 0600, at most 128 KiB, identity fingerprints only and no secret) | yes | no | `web-search-auth-reuse` document normalizer |
   | v0.2: `logs/diagnostic-health.json` (+ `diagnostic-health.json.<uuid>.tmp` publish temporaries; 90-day counts only, owner-only 0600), `logs/diagnostic-ref-salt` (64-hex, 0600), `Crashpad/**/*.dmp` (chmod 0600, prune and delete only) | yes | no | `diagnostic-health` normalizer, `diagnostic-ref-salt` reader, `diagnostic-support` crash-dump candidates |
   | v0.3: `analytics-pending-crash.json` (+ `analytics-pending-crash.json.<pid>.tmp` publish temporary; sanitized pending crash, at most 64 KiB) and `analytics-run.marker` (clean-exit run marker) | yes | no | `analytics-crash` pending-crash reader |
   | v0.2: `chats/images/.sweep-needed` (image-sweep marker), `chat-triage.json` (triage writes) | yes | yes | storage `chat-store` and `chat-triage` loaders |
   | v0.2: `interrupted-waits.json` (compact JSON; at most 100 waits, 10 per chat, 7 days) | yes | no | `interrupted-reply` normalizer (`normalizeInterruptedWaits`) |
   | v0.2: `approval-rules.json` and its `.unreadable-<stamp>` set-aside (rules page rules, device-local) | yes | no | `approval-rules` store loader |
   | v0.3: `schedules.json` (`{version: 1, tasks}`, with its `.last-good`, `.v<N>` and `.invalid-…` copies) and `schedule-runs-v1.sqlite` (+ `-wal`, `-shm`; imports `schedule-runs.json` once and keeps it as `.migrated-v1-<time>`; damaged files kept as `.corrupt-…`) | yes | no | `schedule-store` versioned document and `schedule-run-ledger` loaders |
   | v0.3: `aiden-mcp-chat-provenance.json` (which app using Aiden started a chat); Apps using Aiden's server settings and app records live in `aiden-remote-v1.json` (row above) | yes | no | `parseAidenMcpProvenanceDocument` (`aiden-remote-service-main`, `MCP_PROVENANCE_FILE`) |
   | v0.3: `follow-through/**` (`state.json`: pull request follows, check-backs, goals), `chat-pull-requests/**`, `scheduled-task-check-state/**` (watch triggers), `hooks/**`, `dictation-history/**`, `voice-models/**` (explicit download only), `worktrees/**`, `worktree-snapshots/**`, `first-message-worktrees.json`, `generative-ui-artifacts-v2.json` + `generative-ui-artifacts-blobs/` (and the older `generative-ui-artifacts.json`), `generative-ui-artifact-heights.json`, `display-image-artifacts-v2.json` + `display-image-artifacts-blobs/` (and the older `display-image-artifacts.json`) | yes | no | `follow-through-main`, `chat-pull-request-service-main`, `scheduled-task-triggers-main`, hooks, `dictation-history`, `local-speech-models`, `storage-profile-inventory` layout, `generative-ui-artifact-store` and `display-image-artifact-store` loaders |
   | `mcp-apps/<sha256(chatId)>.json` (connector apps shown in a chat or a Bot's conversation, `0600` in a `0700` folder; at most 64 apps and 16 MiB each) | yes | no | `mcp-apps-store` loader (v0.74) |
   | v0.3: `dictation-captures/**` (the recording being transcribed and the cue sounds; Rust-only, Electron records in the renderer) | yes | no | Rust-owned; Electron ignores it |
   | v0.4: `paired-hosts.json` (`{version:1,ciphertext}`, ≤600 KB, `0600`) and `peer-pending-requests.json` (`{ciphertext}`, ≤8 MiB, `0600`), encrypted through Electron-compatible Safe Storage (plaintext dev files `peer-hosts.json`/`peer-intents.json` imported once and removed) | yes | no | `peer-host-registry` and `peer-intent-store` loaders |
   | v0.4: `subagent-runs-v2/**`, `subagent-transcripts/**`, `subagent-agents/**`, `workspace-artifacts/**`, `browser-profile/**` (Keychain-backed cookie key on lasting profiles; mock key in tests), `acp-runtimes/**` (explicit install only) | yes | no | `subagent-run-store-v2`, `subagent-transcript-store`, `workspace-artifacts`, browser and ACP loaders |
   | Workspace files changed by approved tools | per approval | per approval | n/a (user data, outside userData) |

   The table lives in `aiden-profile` as data (`WriteAllowlist::desktop()` / `::server()`) so both
   tests and runtime debug assertions use one source.
8. **Compatibility tests.** `rust/tools/ts-fixtures/<area>/` scripts import the real TS stores
   read-only to (a) generate synthetic fixture profiles and (b) load profiles the Rust stores
   wrote and assert TS accepts them without quarantine, rescue copies, external-change errors
   or migrations. No real profile data is ever copied.

## 5. UX parity method

1. **Tokens are generated, not retyped.** `rust/tools/ts-fixtures/design/tokens.mjs` reads
   `renderer/styles.css` and imports `renderer/shared/appearance.ts` (read-only) and writes
   `rust/parity/fixtures/design/tokens.json`: static tokens, the 69 resolved tokens for every
   preset × scheme × contrast {0, default, 100} × high-contrast, typography, radii, the 9
   elevation steps, motion durations and easings, z-order and layout constants. `aiden-theme`
   has a `build.rs`-free generated module (`src/generated.rs`, checked in, regenerated with
   `cargo xtask parity fixtures design`) and a test that the checked-in module matches the
   fixture. The resolver itself is ported and must reproduce the fixture exactly: the 69 resolved
   tokens equal `tokens.json` (generated from `resolveThemeTokens`) for every preset × scheme ×
   contrast {0, default, 100} × high-contrast combination. Separately, the `PRESETS` table equals
   `protocol/aiden-appearance-v1.json` slot for slot (10 presets × 2 schemes × 9 palette slots,
   byte-equal hex); that file holds palettes only, no resolved tokens. Sonner toast behaviour
   constants (4000 ms lifetime, 3 visible, width 356, gap 14, top-center offset 52) are read from
   `node_modules/sonner` into the same fixture.
2. **JS-exact arithmetic.** `js_to_fixed` and `js_round` reproduce `toFixed` and `Math.round`.
   Colour mixing is done in sRGB, never with `rune::Color::mix` (linear light).
3. **Reference shots.** `rust/tools/reference-shots/` serves the React `component-sink.html`
   and per-package `.jsx` reference stories (which import real components from `renderer/`
   read-only) through Vite on 127.0.0.1, renders them in headless Playwright Chromium, and
   writes `rust/parity/reference/<shard>/<story>/{png,rects.json,tree.json}`. Themes: Aiden
   light, Aiden dark, monochrome dark; UI font sizes 12, 14, 18. The files are checked in.
   Playwright's Chromium is installed by the developer on demand; the tool never downloads
   anything on its own. Mechanics (the component sink rewrites `data-reduce-motion` on mount and
   reads its appearance from `localStorage`, not the URL):
   - Appearance: `page.addInitScript` seeds `localStorage["aiden-agent.appearance-v1"]`
     (`APPEARANCE_STORAGE_KEY`) with `{mode, [scheme].preset, uiFontSize, reduceMotion: "on"}`
     before load; after mount the tool asserts `documentElement.dataset.reduceMotion === "true"`
     and the expected `data-theme`, and fails otherwise. Per-package stories call
     `applyAppearanceConfig` with the same config instead of stamping attributes.
   - Capture: an element screenshot of each story's `SinkCase`/section selector (the sink is one
     long page) or the story root.
   - Story runtime (`rust/tools/reference-shots/lib/`): a `window.aidenAPI` stub installed with
     `addInitScript` (`ipc.invoke` routed to per-story channel fixtures, `onNotification`,
     `nativeTheme`), plus `QueryClient` and memory-router providers, so container components
     (sidebar, composer, chat pane, Settings pages, onboarding, providers) render headlessly.
     Each story loads one fixture JSON, `rust/parity/fixtures/<shard>/stories/<story>.json`, which
     the Rust `Harness` feeds to the same host-trait fakes, so both sides render identical data.
   - Rects: React components carry no `data-golden` attributes and this port may not add them.
     Each story has a manifest (`stories/<shard>/<story>.golden.json`) mapping golden key → CSS
     selector (React) and Rune key; `rects.json` holds `getBoundingClientRect` per key.
   - Tree: `tree.json` comes from CDP `Accessibility.getFullAXTree` (Playwright 1.62 has no
     `page.accessibility`; `locator.ariaSnapshot()` is the fallback), normalised to
     `{role, name, states, children}`.
4. **Golden render contract.** Both sides render under the same fixed parameters, recorded in
   `rust/parity/reference/RENDER_CONTRACT.json` and asserted by both tools:
   - Device scale factor 2 (Playwright `deviceScaleFactor: 2`, Rune `Env` scale 2.0).
   - One opaque base per scheme, the Electron Linux window colours from
     `main/windows/main-window-options.ts`: `#f6f7f9` light, `#181b21` dark (also for monochrome
     dark). Playwright paints it under `body` through an injected style; Rune uses it as the
     offscreen clear colour. Translucent tokens (`--surface-background` α .94, `--glass-fill` α .68)
     therefore composite over the same base.
   - `translucentSidebar = false` in every golden (vibrancy cannot be reproduced headlessly);
     stories that must show the translucent sidebar mask it.
   - Reduced motion on, settled (`--settle`), fake clock frozen.
5. **Rune renders.** Each story is rendered offscreen by `aiden-rune-test` (in-process
   `Gpu::test_headless` + `Offscreen`) or by `aiden-sink --snap`. Full screens are rendered by
   `aiden-desktop --snap <png> --tree <json> --scene <name> --settle`.
6. **One comparator** in `aiden-rune-test::golden`: rects ±0.5 px (text widths ±1 px); pixels
   ΔE2000 ≤ 2 outside text and SSIM ≥ 0.985 overall; accessibility tree compared against the React
   `tree.json` by role, name, state and order through a checked-in ARIA → AccessKit role and state
   table (`aiden-rune-test/src/golden/aria_map.rs`), with documented gaps (for example
   `aria-current` maps to AccessKit `selected`; attributes with no Rune builder, tests.md R5, are
   masked per story). A Rust-owned tree snapshot is kept only as an extra regression check, never
   as the parity oracle. Squircle corners are masked until Rune `continuous_corners` is confirmed
   to match the CSS squircle.
7. **Platforms.** References are captured on macOS. In v0.1 pixel and rect goldens run on macOS
   only (Linux has no SF fonts, so every text-bearing box differs). Linux runs tree goldens plus
   `Harness` behaviour tests. Linux verification is `cargo xtask ci` inside an OrbStack/docker
   Linux container with `RUNE_ALLOW_NO_GPU=1`. Linux references from Linux Chromium with a pinned
   test font registered through `Runtime::add_font` are v0.2; they landed as the
   `rust/tools/linux` container (tests.md 3.6.2): Linux references and the Rune render share one
   image, the comparator is active on Linux, and the remaining Linux Chromium/Rune one-pixel
   line-metric drift is tracked there; the Linux and macOS golden jobs report diffs without
   gating until it is fixed.
8. **Behaviour tests** use `Harness` (mount, `by_role`, `click`, `press("mod+shift+k")`,
   `type_text`, `focused`) so focus order, keyboard paths and copy are asserted, not only
   pixels.
9. **Copy parity.** Strings are copied from the TS source and checked by Rust-only tests
   (`copy_parity`, `section_map_parity`) that compare against fixtures generated from TS.
10. **Accessibility gate.** Every v0.1 surface has a tree golden compared against its React
    reference tree; `tests/e2e/accessibility.spec.ts` is ported as a gate over those trees.

## 6. Cross-cutting contracts

### 6.1 Host traits

Feature crates talk to the app only through object-safe traits: `TranscriptSource`,
`TranscriptActions`, `ComposerHost`, `ApprovalsHost`, `ModelsHost`, `ProvidersHost`,
`SettingsHost`, `OnboardingHost`, and the foundation `SidebarHost`/`ChatTopBarHost` in
`aiden-shell`. These traits live in the Rune crate that uses them (they extend the kernel's host
traits, as opencode-rune does), because methods such as `open_link`, `copy_text` and `pick_files`
take `&mut Tx`. The headless core crates hold only plain data, state machines and effect enums
(for example `TranscriptEffect::OpenLink(href)`). Each crate ships an in-memory fake for its
tests. The desktop app implements them over the headless services.

### 6.2 Agent events

`GenerationEvent` (Delta, ReasoningDelta, Tool, Status, Approval, ApprovalWithdrawn, Timeline,
Done, Error) carries a `GenerationOwner { kind: Renderer | Remote | Headless, id }` and enough
detail for `aiden-remote-host::streams::project_event` to build wire SSE events. The type lives in
`aiden-generation-core` (wave 1), so the agent package produces it and the remote package consumes
it directly, with no mirrored type.

### 6.3 Remote ports

`aiden-remote-host` defines `ChatStorePort`, `TurnPort`, `ApprovalPort`, `ModelsPort`,
`WorkspacesPort` and `UsageReadPort`. The remote package implements `ChatStorePort` and
`WorkspacesPort` (read-only projection of local `config.json` workspaces) over `aiden-chats` and
`aiden-config`, and tests the rest with fakes. `aiden-server` wires `TurnPort` and `ApprovalPort`
to `aiden-chat-orchestration`, `ModelsPort` to `aiden-providers`, and `UsageReadPort` to
`aiden-limits`.

### 6.4 Network and privacy

- The only automatic network call is the pinned pi.dev model overlay at launch and hourly
  (4 h freshness), as in Electron.
- models.dev, image catalogs, harness runtimes, Bot computers and restore images stay
  manual-only. Of these, only models.dev exists in v0.1, fetched solely on an explicit "Update
  model catalogs" click (D27).
- Analytics: `NoopTransport` in every v0.1 build; `LogTransport` with an explicit debug flag
  passed by the app; PostHog only behind the `distribution` cargo feature with a build-time key,
  registry events only, never chats, prompts, files, paths, credentials or free text.
- Updater: `unavailable` outcome, zero update traffic in v0.1.
- `web_fetch` is public-only (per-hop public address check, 5 MiB, 20 s, 5 redirects).
- The Remote server binds only when `aiden-server serve` runs; the desktop app binds no port and
  publishes no Bonjour record in v0.1.

## 7. Test parity

### 7.1 Conventions

- Each crate has one integration test target `tests/parity/main.rs` that declares one module per
  ported TS file: `tests/parity/<ts_stem_snake>.rs`. Ported Playwright specs live in a separate
  target `tests/e2e/main.rs`, and golden tests in `tests/golden/main.rs`.
- Test selection is by binary, never by name: nextest profiles use `binary(e2e)` and
  `binary(golden)` filters (default and ci exclude both; e2e and golden select only theirs).
- Each ported module starts with `//! port-of: <ts path>`; each ported test has
  `/// ts: <exact TS title>` directly above its test attribute. Test function names are the
  snake_case slug of the title.
- Runner: `cargo xtask test --profile <p> -p <crate>...` is the one command builders and
  acceptance criteria use. It runs `cargo nextest run --profile <p>` when `cargo-nextest` is
  installed and otherwise falls back to `cargo test` with the same binary selection
  (`--test parity`, `--test e2e`, `--test golden`, plus lib unit tests for ci), parsing libtest's
  `test <path> ... ok|FAILED|ignored` lines into the same JUnit file for `parity verify`.
- Unit tests of private items may live in `#[cfg(test)]` modules with the same markers.
- Tests are deterministic: injected clock and ids, temp dirs, loopback servers only, no real
  network, no sleeps (tokio paused clock), no env reads.
- Byte goldens generated from TS live in `rust/parity/fixtures/<shard>/`, produced by
  `rust/tools/ts-fixtures/<shard>/*.mjs` (run with `node --import tsx`, read-only over `main/`
  and `renderer/`). No file under `rust/` is named `*.test.*`.

### 7.2 Ledger

- `rust/parity/tests.json`: `{ "version": 1, "tsBaseline": "c99113fb02", "schema":
  "tests.schema.json", "shards": ["foundation", "storage", ...] }`.
- `rust/parity/entries/<shard>.json`: an array of entries. One entry per tracked TS test file
  (all 2,025 at the baseline, discovered as tests.md §3.6 describes):
  `ts`, `area`, `spec`, `kind`, `milestone` (`v0.1`…`v0.7`, `later`, `n/a`), `status`
  (`pending`, `partial`, `ported`, `not-applicable`, `ts-ahead`, `ts-removed`), `rust[]`, `platforms`,
  `excludedCases[{title, reason, milestone, naCategory, coveredBy}]`, `naCategory`, `coveredBy`, `reason`,
  `portedAgainst{commit, sha256}`.
- Shards: `foundation` (scaffold), one shard per v0.1 package named by the package id without
  its wave prefix (`storage`, `provider-protocol`, `design`, `shell-core`, `transcript-core`,
  `approvals-tools`, `integrations`, `remote-foundation`, `generation-core`, `providers`, `agent`, `shell-view`,
  `transcript-view`, `composer-view`, `settings`, `models-ui`, `remote-host`, `desktop`,
  `server`), and `later-<area>` shards for everything else. A package edits only its own shard.
- v0.1 assignment is fixed by Appendix A. Any v0.1 entry may list `excludedCases`; the entry is
  still `ported`. Each excluded case carries a reason and either a later milestone, or
  `milestone: "n/a"` with `naCategory: "electron-source-grep"` when the case only greps Electron or
  TS source (tests.md §3.4: such cases are dropped with a reason, never ported as change
  detectors), or `naCategory: "js-runtime-only"` when the case observes JS runtime machinery with
  no Rust counterpart (property getters counting reads, a render throwing into a React error
  boundary); `build-tooling` when the case asserts the TS npm/CI test plan; `removed-feature`
  when the case guards that an entry point TS removed stays rejected and the Rust API never had
  a selector that could name it. `parity check --milestone v0.1` rejects an exclusion with neither. A case whose
  reason claims a Rust test covers it names that test in `coveredBy`, which the checker resolves.
- Not-applicable entries (Electron-only behaviour such as preload channels, Chromium console,
  `axe-gate.test.ts`, `electron-evaluate.test.ts`) carry `naCategory` and, where something
  replaces them, `coveredBy`.

### 7.3 Checker

`cargo xtask parity` subcommands: `seed`, `sync`, `check`, `check --strict`,
`check --milestone <m>` (cumulative: an earlier milestone's row may not defer a case to a
milestone at or before `<m>`), `verify --junit <path>`, `report`, `fixtures <shard>`. Rules are those
of tests.md §3.6, applied to the union of shards, plus: every entry lives in exactly one shard,
and no `ts` path appears twice. Rust discovery walks `rust/crates/**`, `rust/features/**`,
`rust/apps/**` and `rust/xtask/**` (tests.md §3.6 step 3 named only crates and apps). `cargo
xtask arch-check` enforces section 2.1. `cargo xtask ci` runs fmt check, clippy `-D warnings`,
arch-check, `parity check`, `xtask test --profile ci` and `--profile e2e`, and `parity verify`
over both JUnit reports (plus the `golden` profile on macOS), then enforces the
`GATE_MILESTONE` gate (`--milestone v0.7` since 2026-12-19) as its final step (no bypass flag; v0.1, v0.2, v0.3, v0.4, v0.5, v0.6 and v0.7 are all met). The `check` summary
line also prints TS cases ported out of all tracked TS cases, because an entry is `ported` once
its milestone's cases are, with later cases still excluded. The checker has its own tests on fixture trees in `rust/xtask/tests/`,
including a port-of file under `features/`.

### 7.4 Lints

Workspace lints (copied from opencode-rune, tightened):

```toml
[workspace.lints.rust]
unsafe_code = "deny"
unsafe_op_in_unsafe_fn = "deny"
unused_must_use = "deny"

[workspace.lints.clippy]
await_holding_lock = "deny"
await_holding_refcell_ref = "deny"
dbg_macro = "deny"
disallowed_methods = "deny"
disallowed_types = "deny"
unwrap_used = "deny"
expect_used = "warn"
todo = "deny"
unimplemented = "deny"
let_underscore_must_use = "deny"
undocumented_unsafe_blocks = "deny"
```

`rust/clippy.toml`: `allow-unwrap-in-tests = true`, `allow-expect-in-tests = true`, and
`disallowed-methods` for `std::env::var`, `std::env::var_os`, `std::env::vars`,
`std::env::set_var`, `std::env::remove_var`, `std::time::SystemTime::now`,
`std::time::Instant::now`, `std::thread::sleep`, `rune::Tx::open_url` (use the `Opener` seam), and
`ureq::Body::as_reader`/`into_reader` (read a buffered response with
`aiden_net_trust::read_bounded_body`). Allowed call sites carry
`#[allow(clippy::disallowed_methods, reason = "...")]` and are listed in arch-check's allowlists
(`aiden-core` clock/env, apps, and the files that stream a response to a consumer or to disk).

## 8. v0.1

### 8.1 Definition

v0.1 is a usable vertical slice on macOS (Apple silicon) and Linux (X11 and Wayland, system
title bar, D23), working on an existing Aiden profile:

1. **Launch and shell.** `aiden-desktop` launches single-instance with the profile lease and the
   ProcessSingleton claim (4.2), the same main window (first launch 1280×800, minimum 390×456,
   traffic lights at (14, 20), vibrancy on macOS, `main-window-state.json`), split view (272 px,
   236–340, 300 ms collapse, divider drag and keys, compact mode below 700 px with scrim and focus
   trap), back/forward, routes `/`, `/chat/:id`, `/settings`, not-found, the native macOS menu and
   the Linux menu popup from the menu model. The keymap has all 69 command ids and overrides.
   Dispatch is wired for `chat.new`, `chat.previous/next`, `chat.jump.1-9`, `sidebar.toggle`,
   `navigate.back/forward`, `settings.open`, `chat.stop`, `chat.rename`, `chat.delete`,
   `focus.sidebar/chat`, `shortcuts.show`, F6/⇧F6, `model.change` (⌘⇧M), `composer.attach` (⌘U),
   `agentSlider.previous/next` (⌘⌥[ / ⌘⌥]) and `workspace.openFolder` (⌘⇧O). Commands with no
   v0.1 surface are filtered out of the Shortcuts page and the menus through `requiresCapability`
   (D10), never listed as dead keys.
2. **Existing chats readable.** The sidebar lists the profile's existing chats: Workspaces and
   Recent views, groups with "Show n more", status pills (including the helix-twist "Working"
   mark), unread, ⌘1–⌘9 hints, rename and delete dialogs, multi-select, roving keys and typeahead,
   the "Add workspace" menu and "New chat in…" (D26). The footer shows Settings; the Profile
   button is hidden. Opening a chat shows the chat top bar (title menu with "Rename…" and "Copy
   title", the display-only workspace chip with branch and status lines, the 52 px drag band) and
   renders the full transcript identically: Markdown, code blocks with highlighting, images,
   reasoning, activity and tool steps, approval history, callouts, user-message fold.
3. **Real provider streaming.** Sending a prompt streams a reply through the three ported
   protocols: anthropic-messages (API key and existing Claude OAuth tokens with refresh),
   openai-responses, and openai-completions (OpenRouter, xAI, DeepSeek, Groq, Z.ai, Kimi, Vercel
   AI Gateway, OpenCode, custom endpoints, LM Studio, Ollama). Same follow-bottom, reveal and
   motion, retries (2/4/8/16/32 s), cut-off continuation (max 2), Stop, Queue and Steer, thinking
   levels; composer model trigger, popover list view (on the `aiden-ui` Command list primitive),
   thinking control. New chats choose a workspace in the composer's "Choose a workspace" picker
   (D26). The pi.dev overlay refresh at launch and hourly is the only automatic network call.
4. **Tool calls and approvals.** The agent runs `read_file`, `write_file`, `edit_file`,
   `list_dir`, `glob`, `grep`, `run_command`, `web_fetch` (public-only) and `web_search` (default
   Exa route) with the same 9-step gate and approval card, Ask / Never ask / Auto (= Ask until the
   judge exists), Always-allow scopes once, chat and workspace (persisted to
   `tool-approval-rules.json`, D22), ⌘↩ / ⌘⌫ and answered lines. Usage and spend are recorded per
   turn and response, and existing spending and usage limits are enforced with the existing
   notice (D18).
5. **Settings basics.** Settings shell with search. Pages:
   - General.
   - Appearance, exactly as `appearance-settings.tsx`: Theme mode cards, theme tiles (all 10
     presets), "Current theme", Chat width, Sidebar (Workspaces/Recent view), and the Chat group
     ("Work details", "When to collapse work details", "Show tool activity", "Send behavior while
     busy", "Show context usage in composer"). "Inline visuals" and the Linux "Window" group are
     hidden (D10, D23). There are no Settings controls for contrast, fonts, smoothing,
     translucency or Reduce Motion, because Electron has none; the appearance engine still honours
     every such field read from `settings.json` (design.md §5).
   - Approvals (mode cards).
   - Shortcuts (read-only, capability-filtered).
   - Providers: Your connections, the Connect AI chooser with all three methods, API-key and Local
     dialogs, remove confirm, and Advanced with "Add custom endpoint" and "Update model catalogs"
     (D27).
   - About: version, usage-data switch, and a "Software update" row with "Open releases" and zero
     update traffic.
   First-run onboarding covers the LM Studio and API-key paths. `settings.json` reads and writes
   use the full patch validator and keep unknown keys.
6. **Server.** `aiden-server serve` serves the Remote API (`contractRevision` 73; advertises only
   the features it wires) over LAN HTTPS with the profile's existing TLS identity (same SPKI pin)
   to already-paired phones and to phones paired through `aiden-server pair` (terminal QR and
   setup code). Wired routes: `/health`; pairing manual-bootstrap and exchange; `/server`; device
   identity and capabilities; `/chat-summaries`; `/chats` list, create and get; the messages
   window; `POST /chats/{id}/turns`; `/streams/{id}` status, SSE events, cancel, and
   `GET /streams/{id}/approval`; `POST /approvals/{approvalId}/respond`; `GET /workspaces` and
   `GET /workspaces/{workspaceId}` (read-only); `GET /models`; `GET /usage`. Responses are
   byte-compatible with `contract.json` for those routes (omitted never null, `toISOString`
   timestamps, weak ETag and gzip, the same error envelope). The route list is checked against the
   real iOS and Android client call order (pairing activation = `/server` + `/workspaces`
   concurrently; home = summaries + `/models` + `/usage`; approvals through `/approvals/{id}/respond`).
   The server refuses to start while Electron or `aiden-desktop` holds the profile, and exits
   cleanly if Electron takes the profile while it runs (4.2).
7. **Parity ledger.** `cargo xtask parity check --milestone v0.1` passes: all 289 v0.1 TS test
   files in Appendix A are `ported` (excluded cases listed with a later milestone, or `n/a` for
   Electron-source greps) or `not-applicable`, and `parity verify` shows every ported test ran and
   passed on macOS and Linux.
8. **Gates.** `cargo xtask ci` is green; the accessibility-tree gate passes on every v0.1 surface
   against the React reference trees; macOS pixel and rect goldens pass for every v0.1 story
   under the golden render contract (5.4); the do-no-harm diff tests pass against the write
   allowlists (4.7); Electron opens a profile the Rust app wrote without quarantine, rescue copy,
   external-change error or migration.

### 8.2 Not in v0.1 (hidden, never stubbed)

Inbox, command palette (the Command list primitive ships; the palette surface does not), Quick
Chat, Scheduled, Bots, Profile page and the sidebar Profile button, Design mode, Studios,
terminal, browser, artifacts, MCP, Computer Use, dictation, Live, voice, subagents, goals, hooks,
skills, chat fork/copy/export/clear and "Duplicate chat", triage writes, memory writes, Inline
visuals, the Appearance "Window" group, Providers "Chat title generation" and Apple Foundation
Models rows, Remote UI in the desktop app, peers, Bonjour and Tailscale in the server, Windows,
packaging and signing.

### 8.3 Documented deviations allowed in v0.1

Each must also appear in the relevant ledger `excludedCases` or spec:

- Renderer `localStorage` preferences that the first start does not take over from Electron start from defaults (D12).
- Pi journals are not written (D11).
- Providers whose API is not ported are hidden in the chooser (D10).
- Schedules due while only the Rust app runs do not run; Electron catches up on next launch.
- Formulas are typeset by rune-kit's `math` feature (RaTeX with KaTeX's fonts, off the window's
  thread, nothing fetched), not by KaTeX itself; the intended differences are in 8.4.
- Linux always uses the system title bar in v0.1 (D23); Aiden-drawn Linux controls landed in v0.2.
- The Providers Advanced summary ("Custom endpoints, chat titles, and model catalogs") keeps its
  verbatim copy while the chat titles row is hidden (D27).
- If unverified at build time: ProcessSingleton claim/ACK (detection-only fallback, 4.2), creating
  a new Keychain/Secret Service item on a machine that never ran Aiden (D3), KWallet (D25), and
  Linux spellcheck (D28). Each is resolved or listed by the owning package.
- Electron launched after `aiden-server` started still opens the profile until the owner-approved
  Electron lease check lands (4.2); the server then exits cleanly.
- The Remote chat and chat-summary projections (`aiden-remote-chats`,
  `aiden-remote-chat-summaries`) moved to v0.2 with the phone core loop. v0.1 ships the
  `ChatStorePort` and its `aiden-chats` adapter; both ledger entries carry the reason.
- Workspaces with no explicit approval mode keep the legacy Ask card (`turns/tools.rs`, stricter
  than TS; Auto judge / Mac grants are later); legacy Exa-key web search is omitted (Exa
  anonymous default is ported). Spending limits refuse at admission; a held provider usage limit
  waits in `PiRuntime` like `usage-limit-stream.ts`. `usage-limits.json` saves immediately (TS
  debounces 500 ms, same file).
- Usage-data consent persists in `settings.json` with a Noop transport (PostHog is v0.3). The
  bundled `models.dev` list (`resources/model-capabilities.json`) is read once, on its own thread.
- Visual pixel goldens: React 2x pixel references exist for design, shell-view, settings, transcript-view, composer-view, models-ui, and desktop scenes. Remaining non-design pixel diffs come from upstream Rune device-pixel snapping (`anomalyco/rune` `pixel_snap.rs`) vs Chromium CSS-pixel rounding, CoreText-vs-Parley glyph widths, and Skia SVG vs glyph-atlas icon AA (Skia stroke coverage about 4% heavier, same geometry).
  Also: Chromium resolves the monospace stack to Menlo; long-chat windowing needs a Rune overscan
  knob; upstream rune-kit Markdown zeroes the first heading's top margin and draws loose lists
  tight. Desktop transcript layout now matches React's scrollbar gutter and inline fork button
  (`C-goldens2`: `chat-history` SSIM 0.967 → 0.984); the remaining scene pixel diffs are the
  classes above.

### 8.4 v0.2 deviations

Each is recorded in its ledger `excludedCases` or the area spec; report detail is in
`.orch/reports/` (named in parentheses).

- **MCP:** HTTP transport opens no server-initiated GET SSE stream and sends no DELETE on close;
  the launcher sets no `LaunchCodeRequirement` on exec; short `.output()` spawns are not under
  `aiden_core::spawn_lock`; `aiden serve` has no MCP OAuth (`cliOAuthRuntime`, later) and no
  cleanup journal (TS matches); provider logout does not clear connector key sharing (no logout
  UI). Enabled connectors connect in the background at launch, as in main; main also does so when
  `config.json` changes outside the app, which the Rust app does not watch, so such a connector
  starts on the next turn. (`C-mcp3`, `R-C-mcp`, `R-C-mcp-oauth2`,
  `C-mcp-final`, `P1-MCP-CATALOG-OAUTH`)
- **Background jobs:** logs live at `logs/background-job-<id>.log`, not `background-jobs/<id>.log`
  (allowlist); nothing calls `on_ended`/`stop_settled` yet, so the end message and 20-minute quiet
  stop in the tool description do not happen. (`R-B-tools2`, `R-C-websearch`)
- **Extensions:** btw replies are not streamed; on a phone turn `advisor` gets no questionnaire.
  (`imagePlacements` is now saved with the reply: `D-memory`, `R-D-memory`.)
  (`R-C-extensions-desktop`, `R-C-remote-desktop-api`, `R-C-ext-finish`)
- **Config:** no portable-config watcher; external edits reconcile at the next app-made change.
  (`R-C-ext-finish`)
- **Chat sync:** a prompt-time Pi sync failure fails the turn as a host fault (TS writes an
  initialization-terminal message). (`C-sync`)
- **Remote:** `aiden serve` writes no fork summaries (TS `createCliChatForks` has no
  `startSummary`; the desktop and the desktop-hosted Remote summarize, `R-D-chatops`); a phone-created fork reaches
  the desktop sidebar on the next remote event; `SystemBonjour` misses an unexpected `dns-sd`
  exit and the manager does not refresh TLS; no host has a workspace mutation gate.
  (`R-C-remote-desktop-api`, `R-B-remote2`)
- **Terminal:** own VT, and shells in Aiden's own `aiden-pty` helper instead of libghostty-vt and
  `opencode-pty` (`script(1)` when the helper cannot run; neither is yet run on Linux); the unfocused cursor is solid (TS hollow). (`R-B-terminal`, `R-C-terminal2`)
- **Transcript:** desktop `hover_surface_slot` is `None`. (`R-C-views-wire`)
- **Formulas, intended differences** (`IMPL-V75-MATH`)**:** `$5 and $6` stays text, and TeX beside its
  `$$` over several lines is a display formula (Electron makes a formula of the first and breaks the
  rest of the reply at the second). A `$$` block that is still arriving shows its source until it is
  closed. A `$$…$$` line of its own is a centred display formula. A formula that can't be typeset shows
  its source without KaTeX's red. One picture holds about a million pixels, so a long derivation is
  drawn less sharply than a short one, and one over about 1,000 points high (some 16 lines of
  fractions) or 4,000 wide shows its source. Beside a letter or a digit only plain TeX is a formula:
  `H$_2$O` and `$\sim$5` are, `2$x$` and `$x$2` stay as typed. Still open: a `$…$` that goes over a
  line break is not typeset, and an inline formula wider than the reply does not scroll.
- **Settings:** About's usage sheet is a hand-built card (onboarding's is a `Dialog`). The shortcut
  editor has a recording state, but recording does not pause global shortcuts (they are behind the
  dev gate in v0.2). (`R-C-polish`, `R-B-views`,
  `R-G-palette`)
- **MCP, intended differences:** a helper never gets a connector tool marked for the connector's own
  app (`_meta.ui.visibility` without `model`); Electron hides those from chats only. A quit gives
  local servers 2 seconds to close, then kills what is left; Electron only sends SIGTERM.
  (`IMPL-P1-MCP-CATALOG-OAUTH`)
- **Connector apps and visuals:** in place in desktop chats and Bot conversations: apps are stored,
  drawn, approved and told to the model as in main (v0.74), each in a browser engine tab of its own
  with the same sandbox, page policy and allowed origins as main's frame, because Rune has no web
  document to put a frame in. `render_ui`, `render_artifact` and `preview_visual` follow **Inline
  visuals**, the per-chat limits, `/visualize` and design mode; visual heights are kept in
  `generative-ui-artifact-heights.json`. Intended differences: an app that asks to go back inline is
  told "inline" (Electron answers "fullscreen"), and `aiden serve` never offers a model the tools a
  connector keeps for its own app (Electron's server does). Commands (`/goal`,
  `/until`, `/visualize`) are read only from what a person sends in the composer: what an app, a
  visual or a suggested goal says is always words, and is quoted when it waits in the composer.
  (`IMPL-P1-VISUALS-MCP-APPS`)
- **Credential redaction, intended differences:** Rust hides all that Electron hides
  (`aiden-shared/src/credential/floor.rs`, checked against the output of Electron's functions) and more:
  spellings of a credential's name that Electron does not know (`credential_names.rs`), values in the forms
  that ordinary tools print and on several lines (`credential/extra.rs`), whole cookie and authorization
  headers, and more encodings of a registered secret. These rules read settings, flags and headers, not
  source code. Logs keep the kind of a provider's failure, not its words. The full list is in
  [`electron-defects.md`](rust-rune-port/electron-defects.md).
- **Helpers, intended differences:** the open approval card of a background helper stays, in the
  window and on paired phones, for as long as the helper waits (30 minutes at most), also when it
  outlives its chat's turn or is first shown after it; Electron cancels it with the turn. A
  connector's answer without `isError` is a success; Electron calls it "outcome unknown". The card
  of a helper's web search names the search provider. (`IMPL-A2-HELPER-PERMISSIONS`)
- **Analytics:** no Rust analytics transport yet (PostHog in distribution builds is v0.3,
  section 10), so approval-card events (`approval_shown`, `approval_answered`,
  `approval_mode_changed`) are not sent; consent is stored with a Noop transport. (`R-D-approvals`)
- **`aiden serve`:** no Auto approval mode or judge (the v0.1 minimal `AskPolicy`; it asks once
  for a tainted run's new destination), and remote chat ops do not go through
  `ChatApplicationService` (`aiden-remote-server` keeps its own store paths). Both wait for serve
  parity (v0.6). Phone turns on the desktop-hosted Remote run on desktop services and get Auto.
  `aiden-server` runs no keep-going goal loop: TS runs `GoalLoop` only in the desktop main
  process (`main/services/goal/goal-main.ts`), and `packages/cli` (`aiden serve`) has none; the
  Rust desktop runs it (`turns/goal_engine.rs`). (`R-D-approvals`, `S-chatcore`, `O-steward`)
- **Quick Chat:** opens on the primary display, not the one nearest the cursor: the pinned Rune
  has no global pointer-position API. On macOS Rune's `Display::work_area()` is the full display,
  menu bar and Dock included. (`R-G-quickchat2`)
- **Menus:** a submenu (Inbox Snooze) is a sibling anchored menu, so Rune makes the parent row
  menu inert while it is open: the parent has no `aria-expanded`, and hover does not open the
  submenu (click, Enter, Space and ArrowRight do). (`R-G-inbox3`)
- **Dock badge:** written only by a packaged build (TS `app.isPackaged && !isDevelopmentRuntime`):
  on macOS a release build running from `*.app/Contents/MacOS/`, elsewhere a release build; one
  shared packaged-runtime answer in `aiden-profile` serves launch and the badge. (`G-inbox3`,
  `S-fork`)
- **Diagnostics:** the journal and `AIDEN_DISABLE_PRODUCTION_DIAGNOSTICS=1` fatal-only mode are
  ported, but no Rune error boundary calls `report_ui_error` yet (only its e2e). (`R-V2-diagnostics`)
- **Google wire:** generated tool-call ids differ from pi's; an unterminated trailing `data:` line
  at EOF is dropped. (`R-C-gaps`)

### 8.5 v0.3 deviations

Known differences from Electron that v0.3 ships with, each recorded in its ledger reason or area
spec (wave E/F report named in brackets):

- **Updater:** the engines are ported (macOS bundle swap, Linux DEB/RPM through `pkexec`) and the
  sidebar banner is React's, but nothing reaches `AppUpdateService` until v1.0 signed packaging
  (section 10); the desktop has no Linux updater wiring, so `linux_package_eligible` stays a crate
  input. The banner's 10 s restart timeout is not ported, and Rune transitions run the same both
  ways, so the banner only approximates React's separate in and out keyframes. (`R-misc3`,
  `S-final3`)
- **Keep-awake:** the background-job input is ported and tested but not wired, because the Rust
  `BackgroundJobView` has no `origin` or `ports` (wiring it now would hold for dev servers, which
  TS never does). There are no power-source push events, so the due-soon input's 5-minute recheck
  can lag an unplug by up to 5 minutes; Linux idle time is best effort (`gdbus`, 0 without a
  session bus); Bot wake-ups are an empty input until v0.5. (`D-remote-d`, `O-steward`)
- **Managed worktree restore capacity:** a local 512 MiB reserve check on the destination and
  common volumes, not `aiden-worktrees::capacity`'s shared-pool policy (`aiden-git` cannot depend
  on `aiden-worktrees`). Refusals match; the pool arithmetic is approximate. The Delete
  confirmation keeps React's "Dirty worktrees are refused." although both services snapshot and
  delete dirty worktrees. (`D-gitmut3`)
- **Linux global shortcuts:** the portal helper (`native/global-shortcuts-portal`) is not built or
  packaged by the Rust build, so binding fails with "helper is unavailable" until packaging adds
  it, and `bind_sync` can block the UI thread for up to 5 s (TS is async). Linux voice paste,
  dictation sounds and the helper were not run on a Linux desktop. (`R-voice3`)
- **Voice:** the live dictation e2e runs only on Apple Silicon (React's live preview exists only
  for `livePreview` models, which the catalog offers only on Apple Silicon hosts), and the fake
  worker needs `python3`. Live dictation tails the recording WAV (`WavStreamTail`) because Rune has
  no sample tap. Model-state events have no UI consumer (`slow-model-load` is `later`); preload's
  `resolve_voice_now` still runs on the UI thread. (`R-voice3`)
- **Goldens:** the settings, composer and transcript pixel goldens are not green (tree and rects
  pass for settings), so the golden jobs stay report-only (tests.md 3.6.2). (`O-steward`,
  `R-voice3`)
- **Git reads on the UI thread:** the display reads (`info`, `branches`, the branch menu's
  `worktrees`) and `/follow`'s pull request target resolution run synchronously on the UI thread
  through the shared `GitService` (TS reads over async IPC); commit and push run on a worker
  (`GitJob`). There is no shared desktop `WorkspaceOperationRegistry`, so deleting a workspace does
  not drain an in-flight first-message commit (that commit is synchronous, so the race is not
  reachable today). (`R-git2`, `S-final3`, `R-final`)
- **Open in editor failure:** the Environment folder row's button toasts "Couldn't open this
  workspace in <editor>." with the error as its description, as the toolbar Open does; React
  toasts the error text and re-discovers editors. (`R-final`)
- **Generative UI:** HTML visuals have the loading frame and Export but no guest page, Expand,
  theme bridge or snapshot until the v0.4 browser; a paragraph holding a link draws as one wrapped
  text because Rune's Markdown links cannot take the button role (transcript.md 5.3). (`R-genui2`,
  `S-final3`)
- **Scheduled tasks:** webhooks are v0.5 (28 cases); `aiden serve` schedules wait for serve parity
  (v0.6). (`R-sched2`, `DS-trig`)
- **GitHub e2e:** Link PR and Create PR are e2e-tested only on the Unsupported path (a local
  remote has no `pull_request_repository`); the service calls are covered by `aiden-github`'s
  tests. (`S-final3`)

### 8.6 v0.4 deviations

Known differences from Electron that v0.4 ships with (wave G report named in brackets):

- **Link accessible names keep bidi isolates:** a Markdown link's accessible name is the text of
  its range, and the pinned rune-kit Markdown view builds every link with `Link::new(range, url)`
  and no `label`, so marks Rune writes into that text (U+2066–U+2069 directional isolates around a
  run that must keep its order, such as a hyphenated word) stay in the name. rune-kit has no label
  hook (only `link_help`, `link_style` and `link_ring`) and a built `El` exposes no way to rewrite
  its links, so Aiden's transcript cannot post-process the name without forking rune-kit. The marks
  are invisible format characters that assistive technology does not speak, so nobody hears a
  difference from React's DOM; the test harness compares names without them (`aiden_rune_test`
  `spoken_is`, U+2066–U+2069 only, never U+200E/U+200F). (`O-browser8`)
- **Floating browser:** the floating frame, its move/resize gestures and the responsive viewport
  handles are React's; the header buttons have no hover `title` tooltip (Rune has none).
  (`O-browser8`)
- **Picture in Picture:** "Open separate preview window" opens a real always-on-top 480×320
  Rune window (`rune::open_window`, `always_on_top`), fed through the ported `PipFeed` and
  `PipSchedulingLease`. The engine renders offscreen and keeps only each tab's newest painted
  frame, so the preview paints those frames (`object-fit: contain`) instead of a CDP JPEG
  screencast, and there is no screencast acknowledgement to hold; a hidden tab needs no host
  window, so `hostWhileActive` is a no-op as on Linux. (`O-browser9`)
- **Browser page occlusion:** an Electron `WebContentsView` paints above the DOM, so React hides
  it behind menus and dialogs (`visibleBrowserNativeOccluders`, `browserNativeViewObstructed`,
  the mutation and scroll filters, the presentation queue). The Rune page is a surface inside the
  panel tree, so app overlays draw above it by construction and those helpers have no caller. Only
  their observable behaviour is kept: the page keeps painting under an open menu, a stale
  `present` never covers the selected tab, and hiding the panel hides the page and ends the
  annotation picker and Element Grab without closing tabs. (`O-browser12`)
- **Person versus agent input:** Electron marks the agent's debugger input with a source bit
  (`_modifiers & 1<<23`) so a person's matching input can be told apart. CEF has no such marker,
  so Rust uses the call path instead: the panel's input on the UI thread is the person's, and the
  action's own dispatch is the agent's. The cancellation spec's matching-input case asserts the
  same outcome. (`O-browser12`)
- **Guest identity:** Electron sets `session.setUserAgent` and rewrites `User-Agent`/`sec-ch-ua*`
  on every request (`onBeforeSendHeaders`). CEF adds client hints after `OnBeforeResourceLoad`,
  so the engine sets the same identity through `Emulation.setUserAgentOverride` with
  `userAgentMetadata`, on the page and on every attached out-of-process frame. Chromium then sends
  those headers itself, and `navigator.userAgentData` agrees with them. The identity starts from
  CEF's reduced Chromium user agent, built from the engine's reported major version. Electron's
  raw user agent carries extra product tokens that `browserGuestUserAgent` drops. (`O-browser12`)
- **Service worker main script has no client hints:** Electron rewrites the headers of every
  session request, and the engine does the same for tab requests and for worker requests that
  belong to no tab (a request-context handler). A service worker registration's main-script fetch
  is the exception. Chromium's browser process makes it itself and hands it to no CEF request
  hook, so it carries Chromium's own User-Agent (identical to the guest User-Agent) but no
  `sec-ch-ua*` hints. Everything that worker then requests does carry them. The worker identity
  e2e (`browser_guest_identity_workers.rs`) skips the hint assertions for `/sw.js` only, says
  why in the test, and still checks its User-Agent. (`O-browser13`, `O-browser14`)
- **Incognito clears by retiring the session:** the lifecycle case "incognito cycles reuse the
  native session after clearing private site data" asserts that every cycle uses the same
  Electron `Session` object. CEF cannot clear an in-memory request context's DOM storage
  (localStorage, IndexedDB) while no browser is open in it. So `private_session_clear` drops that
  context, and the next private tab gets a fresh in-memory one. The identity assertion cannot
  hold, so the case is excluded (`later`). What the person sees is unchanged: each cycle starts
  with no cookie and no localStorage. (`O-browser13`, `O-browser14`)
- **No reloadable renderer owner:** the lifecycle case "renderer owner reload releases managed
  previews and scrubs echoed capability text" reloads the app's renderer document while the main
  process keeps running (`closeForWebContents`). The Rune app draws its UI in-process and has no
  owner document that can reload. Losing the owner means the app quits, and `BrowserService`
  shutdown then closes every tab and preview listener. The case is excluded (`later`). Its
  capability-scrubbing half is covered by the display-URL redaction
  (`browser_workspace_documents.rs`). (`O-browser13`, `O-browser14`)
- **ACP approvals stay on the desktop:** an ACP harness turn's approvals resolve through
  `DesktopAcpApprovals`, not the generation service's approve route, so a paired phone sees the
  turn's timeline but not its approval cards. (`O-subtools4`)
- **HTML visuals start the browser engine:** an HTML visual's guest page and its snapshot run in
  the CEF sidecar, so the first HTML visual on screen starts the engine; React draws it in the
  renderer with no extra process. Native visuals need no engine. (`O-browser7b`)
- **Google sign-in in out-of-process frames:** Electron rewrites sign-in headers session-wide; the
  engine auto-attaches every sign-in tab's child frames and enables Fetch on each frame's session.
  Tests pin `accounts.google.com` to loopback with `--host-resolver-rules`. (`O-browser11`)
- **Artifact page files:** Rune's file dialog has no `createDirectory` or overwrite-confirmation
  option, and import/export preflight errors show in the panel notice instead of a toast.
  (`O-agent2`)
- **Subagent panel scrolling:** Jump to latest follows Rune's at-bottom flag (React: wheel and
  pointer movement, a 48 px threshold in helper chat), and helper-chat steps are label/target rows
  rather than the transcript activity feed. (`O-subui8`)
- **No React reference shots for the subagent UI:** React has no TSX story for the subagent panel or
  helper chat, so those surfaces have e2e and parity coverage but no pixel golden yet. (`O-subui8`)
- **Helper inference runs in-process:** TS streams helper (child and Watchdog) model calls in an
  Electron utility process so a slow provider cannot stall Node's event loop. Rust's threaded
  runtime has no such loop, so the owner's choice is an in-process worker
  (`aiden_subagents::inference_in_process`) that speaks the ported worker protocol to the ported
  `InferenceProcessStreamOwner`; only the process boundary (and its OS lockdown) is gone. (`Gate-sub-e`)
- **Encrypted peer storage and one-process peer adapter:** `paired-hosts.json` and
  `peer-pending-requests.json` encrypt through the same Electron-compatible Safe Storage cipher as
  provider keys (`0600`, atomic writes, one-shot import and removal of legacy plaintext dev files).
  Sixteen renderer-side IPC/mirroring cases in `local-host-adapter` (7) and `observed-local-run`
  (9) stay excluded as `js-runtime-only` (audited in `Review-V4-final`); user-visible peer behavior
  is covered by the 5 ported peer e2e suites. (`Fix-peers`, `O-peers8`, `Review-V4-final`)
- **Quitting while a provider stream stalls:** quitting the desktop app while an HTTP/SSE provider
  stream is hung still waits on the blocking stream read (e2e closes open streams via
  `FakeProvider::close_open_streams`; app-level teardown cancellation remains open). (`Gate-final`)

### 8.7 v0.5 deviations

Known differences from Electron and remaining caveats from Reviews 4–10 (`.orch/reports/Review-Batch-{4..10}.md`):

- **Bot computers platform policy (`host-platform-capabilities.ts`):** Apple silicon Macs only
  (`botComputers: darwin && arch === "arm64"`, mirrored in
  `rust/crates/aiden-profile/src/capabilities.rs`). The owner's decision is Linux VMs only, and the
  Rust host can't run those yet, so Set up and Update base are off and download nothing
  (`turn_off_set_up` in `rust/apps/aiden-desktop/src/bot_computers.rs`). macOS computers an earlier
  version made keep working.
  Until the Linux lane is ported, the host refuses every action on a profile the Linux version has
  touched and keeps its records (`aiden-bot-computers/src/store.rs`). `src/linux/` holds the parts
  ported so far (Debian pins, computer names, saved state, cloud-init seed disk, base disk), not
  yet wired. Left: Lume 0.8.0's commands and output, provisioning over SSH, the VNC tunnel, the
  host's shared queue and assignments, the move from macOS, tools and screens. That needs `main`
  merged first, since the parity ledger still requires the macOS cases. `AGENTS.md` manual-only
  provisioning/start rules apply unchanged; Settings "Try again" caps waits at 2 s so the window
  cannot block indefinitely. (`Review-Batch-5`, `Review-Batch-7`, `IMPL-PARITY-P0-BOTS`)
- **Devices 3D viewer and H.264 stream decoding:** `PhoneViewer` and `DuoViewer` run over
  `apps/aiden-desktop/src/devices_3d.rs`'s CPU software perspective rasterizer implementing
  `aiden_devices::device_3d::ViewerRuntime` (longest side capped at 640 px, perspective-correct UVs,
  z-buffer; ~0.5 s/frame in debug builds, release unmeasured) rather than WebGL/Three.js. Live
  H.264 decoding uses macOS VideoToolbox (`apps/aiden-desktop/src/devices_h264.rs`); non-macOS hosts
  report `supports_codec = false` and fall back to the MJPEG stream for simulators (or an explicit
  unsupported-codec error for Android emulators). The viewer's error overlay currently shows the
  generic "stream stopped" line rather than the stream's own detail text. (`Review-Batch-5`)
- **Six Electron/WebAudio-only Live and MediaRecorder test rows (`not-applicable`):** marked
  `not-applicable` (`naCategory: "electron-only"`) per §7.2 (alongside two Node `.mjs` Live
  spike/acceptance scripts in `later-live.json`):
  1. `renderer/lib/live-pcm-capture.test.ts` — Chromium `AudioContext`/`AudioWorklet`/`MediaStream`
     capture and renderer-to-main IPC queue shim; Rune records natively with `rune::Recorder` in
     `apps/aiden-desktop/src/live/media.rs` and sends through `live/transcription.rs`.
  2. `renderer/lib/pcm-recorder.test.ts` — Chromium `AudioContext`/`AudioWorkletNode`/`MediaStream`
     capture shim replaced by native `rune::Recorder`; its one product rule (the half-hour on-device
     recording limit) is covered by `apps/aiden-desktop/src/tts/voice_recorder.rs` (`coveredBy`).
  3. `renderer/lib/media-recorder-stop.test.ts` — Browser `MediaRecorder` timeslice/`requestData`/
     flush stop shim; Rune stops `rune::Recorder` by cancelling and deleting the capture file.
  4. `main/services/gemini-live/app-control/debugger-port.test.ts` — Electron `webContents.debugger`
     CDP contract; Rune has no CDP surface and controls Live app state over the real Rune element
     tree in `apps/aiden-desktop/src/live/app_control.rs`.
  5. `main/services/gemini-live/display-capture-acceptance-core.test.ts` — Electron `BrowserWindow`
     and macOS system-picker acceptance harness; Rune captures the main display natively via
     `DisplayMediaStream` in `live/media.rs`.
  6. `main/services/gemini-live/display-media-contract.test.ts` — Electron
     `session.setDisplayMediaRequestHandler` / permission-handler contract; Rune has no Electron
     session seam (`display_media_contract.rs` keeps only the constant asserted by
     `sdk_contract.rs`). (`H2F-live-speech-cleanup`, `Review-Batch-5`)
- **Bot runtime and recovery caveats:** Bot conversations are read and written in Pi Durable's own
  format (`aiden-bot-runtime/src/pi_session/`), so either app can continue what the other left. A
  deferred (batch) answer Electron ordered is asked for again; a turn stopped inside an Electron
  `afterTools`/`onYield` task can only be stopped, not resumed. A killed run's partial becomes an aborted entry on reopen (TS
  keeps `snapshot.partial` until Resume); `before_request` does not yet trim old screenshots
  (`trimScreenshots`) or run on-demand `load_tools`; the `harness_host` SIGKILL/cross-process
  parity cases use in-process hosts (crash-recovery memo tests in `bot_tool_assembly` SIGKILL a
  real child process); the startup pending-delete skip in `harness_host` has no dedicated unit test
  yet. (`Review-Batch-4`, `Review-Batch-6`, `Review-Batch-7`, `Review-Batch-8`)
- **Bot browser, tools, and desktop UI caveats:** `AidenBrowserBotService` runs
  `before_effect` before dispatch rather than inside the tab queue, and `hold` on a missing tab
  cannot report an error; `bots-pages`' browser toolbar omits the address field (the full Bot
  browser panel lives in `features/browser`); `BotChatEffect::Send` passes photo
  count while the host reads `sending_attachments[request_id]`; onboarding omits TS's "Add a Google
  API key in Providers before updating Gemini access." guard; test-only hooks
  (`fail_next_create_error`, `set_composio_watch_inspector`) still sit on desktop host structs.
  (`Review-Batch-4`, `Review-Batch-5`, `Review-Batch-7`, `Review-Batch-8`)
- **Bot pages against Electron:**
  - The Bots list sits beside the main sidebar; Electron replaces the sidebar and opens the latest Bot.
  - The Bot panel has Electron's Activity, Library and Settings, and remembers its view, width and whether it
    is open. Memory, Open work, What I've learned and Approved Bot pairs open inside it under a Back button,
    where Electron has pages or a dialog for some of them.
  - The bubble's shrink animation has no caller.
  - A paired computer's Bot chat has no avatar or photo, Markdown bubbles, find bar, attach control, tool
    activity setting or "Update Aiden" photo notice. Its attachments use a store of their own.
  - Watch rows have no Test or Model button, source line or "Load saved version".
  - A connection request opens the Bot's chat; Electron opens connection setup.
  - Bot spending months are UTC, not local time (`turns/limits.rs`).
  - Paired computers are tried again at launch and when the network returns, not on wake or unlock.
  - The onboarding Bots tile draws a placeholder instead of the Electron art. (`Review-Batch-9`,
    `Review-Batch-10`)
- **Changes sent from the Bot panel:** watches, Open work, routine models and Bot messaging save each request
  to `bot-pending-changes.json` in the profile before sending it, so one left unanswered by a quit is
  offered again as the same change (`bots/pending_changes.rs`). Electron keeps these in renderer storage.
- **Speech, Live, and Remote caveats:** streaming local dictation re-decodes accumulated audio on
  each feed because the native host exposes a batch call; Live window hide/show is driven in e2e
  via `set_document_visible` rather than `App::on_visibility`; Remote SSE snapshot frames still
  fall back to unvalidated data if parsing fails. (`Review-Batch-4`, `Review-Batch-5`, `Review-Batch-7`)
- **Headless and Keychain test isolation:** `Review-Batch-8` fixed an e2e guard gap where
  `EnvSnapshot` bypassed the process-env Keychain guard; e2e profiles now keep Bot capability
  anchors off the login Keychain and run Bot Bubble overlay windows headlessly
  (`is_e2e_headless()`), so automated tests never touch the login Keychain or open host OS windows.
  About 512 test entries from runs before that fix are still in the development Mac's Keychain; removing
  them is the owner's decision.
  (`Review-Batch-8`, `H2L-bots-bubbles-overlay-window`)

### 8.8 v0.6 deviations

Known differences and remaining caveats from the v0.6 wave (fixer/review reports under `.orch/reports/`):

- **Design E2E harness substitutes:** the 17 ported Design/Studio E2E specs drive the in-process
  `AppHarness` and real bundled `BrowserEngine` pages; screenshots are not written, and accessibility in
  the live design specs is checked by the accessible-name audit (`audit_names`) rather than full axe-core
  (which needs Chromium). Each ledger row records its own substitutes. The full desktop E2E binary should
  run with a raised file-descriptor limit (or nextest) when executing all modules in one process.
- **Live frame gaps:** page logins inside app frames are lost when Aiden restarts; modifier keys held
  during a click/drag do not reach the page; component pages always use the light colour scheme; app/component
  snapshot renders for export return an error until connected to the page host. A crashed server's Retry
  button can be clipped at the fitted zoom (the e2e zooms in first), and an app frame re-mount does not
  clear a previously reported error.
- **Canvas/Tweaks/UI gaps:** the comment box has no Dictate button and Accent is a hex field without a
  colour picker; "Show all" at narrow canvas zooms below the live threshold shows a loading shape; a frame
  entered via the slash command does not mark canvas focus as the person's own action, and an entered
  frame's accessible name carries an ` (entered)` suffix React does not add; `Images` → "New from Starter"
  is still a placeholder toast, and live-image/component snapshot export still returns an error. The
  model hears of the canvas, is offered a missing `DESIGN.md`, and gets a report on each page it wrote
  (`design/turn_notes.rs`).
- **Design runtime/serve:** `aiden-server` serve parity rows are accepted from Wave I1; remaining later
  rows (Create Images release readiness, `chat-sidebar-scope` and other `later` integration entries) stay
  at `later` in the ledger.
- **Carry-over gaps:** known v0.5 deviations in section 8.7 (Bot pages, speech/Live/Remote caveats),
  v0.4–v0.5 deviations in sections 8.6–8.7, report-only goldens, and older v0.2 caveats still stand.

### 8.9 v0.7 deviations

Known differences and remaining caveats from the v0.7 wave (worker/reviewer reports under `.orch/reports/`):

- **Golden stories:** React reference drift remains report-only (onboarding 0/5, providers 0/11, shell
  2/12, settings 0/8 — the new Settings Reset group adds differences to three settings trees, transcript
  10/13, approvals 3, composer baseline not re-compared from before v0.7). A fresh reference capture is a
  v1.0 task.
- **Feature limitations:** Inbox number shortcuts and previous/next cover local chats only; attended
  Assistant tools are not wired into the desktop app; the machine picker does not restore focus on
  close; Aiden Live reads chat activity directly instead of the shared `ChatActivityRegistry`; the
  Live pill hover lift is not ported (Rune has no hover translate); Images native drag is untested
  (harness restriction) and clearing image keys through onboarding reset is untested. v0.6
  deviations in section 8.8 remain (minor comment/Tweaks/export gaps).
- **v0.8 gap closure (wave V9, 2026-12-20):** the five desktop-parity gaps recorded after v0.7 are
  closed, with these residual limits:
  - **ChatGPT / Codex sign-in:** desktop OAuth sign-in (browser PKCE callback + pasted-code fallback,
    device-code login), the `openai-codex` runtime route, Providers/setup cards, status/logout,
    window-focus refresh and Bot-helper isolated dispatch are wired. Residual: replies stream over
    SSE only (no WebSocket/zstd transport, grammar tools, `serviceTier` or `text.verbosity` beyond
    low); `UreqFetch` does not forward custom launch proxy environment variables; onboarding omits
    the "Advanced model visibility" disclosure when every Codex model is hidden; `aiden-server`
    keeps Codex stubs.
  - **Apple Foundation Models:** helper runner (spawn args/env, 0700/0600 exchange files, output
    limits, 5 s/15 s deadlines, cancellation, PID-validated stop, settle), shared connection over
    platform gates/cache, chat-title routing and the sidebar *Rename with Apple* action, Settings →
    Providers card/status/refresh, 5 s `model_preparing` re-check, and quit dispose/settle are wired.
    Residual: the runner pre-checks `helper_app.exists()` and reports `helper_unavailable` before
    spawning (TS lets `/usr/bin/open` fail with ENOENT); the real Swift helper is never exercised by
    tests (injected/fake runners); `for_launch` coverage proves negative gating; the *Rename with
    Apple* row's busy indicator/aria-label and bulk-delete exclusion still differ slightly from TS;
    `aiden-server` has no AFM connection. D27's v0.1 hiding of the chat-title and AFM rows is
    superseded.
  - **Automatic compaction:** ordinary turns read `compactionEngine` (LLM vs VCC, including the VCC
    budget clamp), `compactionModelOverrides` (`resolveCompactionModelBudget`) and the configured
    input reserve (`configuredCompactionReserveTokens` in generation context and harness preflight)
    per turn; manual/lifecycle, expired-cache, subagent child (positive VCC checkpoint test) and
    composer/remote context-pressure paths are wired. Residual: the Bot helper lane has no compaction
    coordinator (`compaction_engine: None`, pre-existing); `aiden-server` hosts keep LLM defaults
    (source-compatible) and `daemon_turns` still uses fixed settings; there is no separate
    `piUpgradeCompactionEnabled` rollout toggle in Rust.
  - **Voice transcription usage:** desktop cloud (OpenAI/Gemini) and local paths record
    `voice-transcription` completed/failed/token/local records in `usage.json` with provider
    id/label/model wiring; cancelled in-flight cloud requests record `Failed` once; cleanup,
    History Retry, local-voice and Gemini Live branches are covered. Residual: Gemini Live `WireEvent::Failed` during finalization
    with committed text settles `Completed` (pre-existing session semantics); blocking `ureq` cannot
    abort mid-socket (cancel records `Failed` immediately while the HTTP thread finishes on reply or
    budget); `live_ended` persistence runs on a detached thread; a narrow deadline/2xx race can record
    `Completed` while the caller sees a timeout.
  - **Local crash capture:** Settings → About → Diagnostics confirm prunes expired dumps, enables a
    session-only std-only panic-hook writer under `userData/Crashpad`, writes the
    `diagnostic-mode-enabled` journal event (`uploadEnabled:false`), closes on success with the TS
    copy, and keeps the dialog open on failure; dumps are bounded JSON `.dmp` files (0600, ≤16 MiB,
    newest 3/7 days) with existing export/delete/status bounds. Residual: captures Rust panics only
    (no native Crashpad/minidump support; `SIGKILL`, `SIGSEGV`, `abort`, stack overflow and process
    memory are not captured; JSON dumps may contain panic-payload/backtrace text, kept local/0600
    and never uploaded or logged by the writer); the UI has no "Export with dumps" button or native
    OS confirmation box (programmatic `include_crash_dumps` works, UI Export never silently includes
    dumps); no cross-call crash-maintenance mutex; post-write prune errors are dropped; the hook is
    written panic-free (Rust aborts if a panic hook itself panics, so the in-hook `catch_unwind` is
    only a best-effort guard for ordinary failures). The Rust diagnostics contract intentionally
    admits `uploadEnabled` into boolean fields (a Rust-only divergence from TS) so the event survives
    export validation.
- **Platform/policy caveats:** `secret-service-authority` and `global-shortcuts-portal` still spawn their
  Linux C helpers (their Rust Linux supervisors are tested; v1.0 packaging must ship them). The opt-in
  `stt-smoke` manual test compiles but has not run (needs >2 GB model downloads and macOS voices). The
  run-ledger perf tests allow 10 s instead of TS's 1 s for unoptimized concurrent test runs. Two
  pre-existing `aiden-profile` Electron singleton tests stay `#[ignore]`; the Linux portal-helper fix was
  not run on Linux.
- **Wiring notes:** `AppCapabilities::from_host` still ties `create_images` to `integrations.design_mode`
  (the desktop supplies the real `create_images_enabled` for navigation); the desktop `RedirectedFetch`
  relies on the e2e loopback seam while `OpenRouterRedirect::from_env` is debug/loopback-gated; the legacy
  `create-images` policy scripts' npm-script cases are classified `build-tooling` n/a.
- **Test-suite operational notes:** the full 800+ test desktop e2e binary should run through nextest or
  with a raised file-descriptor limit and reduced parallelism (known load flakes: `background_jobs.rs:1799`,
  `voice_dictation:808`, `inline_visuals` under load, `design_app_status` attach-card, `aiden-server`
  `lease::electron_opening_a_served_profile_drains_the_server` — the last passes alone and in the full
  29/29 server server suite). A real `aiden-desktop` process was accidentally launched for ten minutes on
  the `Aiden Agent Dev` profile during the wave; no window process remains and the incident is recorded in
  `.orch/reports/V7-4-opus-providers.md`.

### 8.10 v1.0 implementation-wave deviations (wave V10, 2026-12-20)

Wave V10 implemented the v1.0 workstreams; this section records the honest residuals and external
prerequisites (worker/reviewer reports live under `.orch/reports/`):

- **Signed packaging & updates (`rust/PACKAGING.md`):** offline `cargo xtask package macos|linux|audit`
  covers bundle/helper layout, Developer ID identity/notarization credential gates, post-staple ZIP/DMG
  ordering, `--norsrc --noextattr` ditto archives, ZIP symlink/duplicate/header validation, vendor
  pins, inside-out CEF helper signing, Docker-less Linux AppImage/DEB/RPM staging and fail-closed
  content audits. Real Developer ID signing/notarization, real `ditto`/CEF/`dpkg-deb`/`rpmbuild`/
  `appimagetool`/`pkexec` runs and release-feed publication remain CI/owner steps (tests use injected
  runners or loopback fixtures). Linux CEF sidecar bundling is not implemented in `packaging/linux.rs`;
  `aiden-desktop`'s updater reads the fixed GitHub feed only when packaged, production-profile, with
  `app-update.yml` and Linux AppImage/DEB/RPM eligibility (source/local default builds stay
  zero-network). Update/restart first runs protected shutdown and drops the profile lease before
  swapping/relaunching; `aiden-desktop` wires Chromium `ProcessSingleton` probe/activate/claim
  (`apps/aiden-desktop/src/singleton/mod.rs`), with real packaged macOS/Linux interop verification
  still tracked under Gate 3 in `docs/electron-cutover.md`.
- **Runtime carry-overs:** quit cancels stalled provider HTTP/SSE streams without blocking the
  runtime and preserves Resume/prompt state; interactive Stop still leaves a detached 30 s-connect-
  capped `ureq` worker until the host responds (pinned ureq limitation, documented). Linux
  GlobalShortcuts bind runs off-thread with a 120 s timeout, 4096-byte cap, immediate Toggle
  cancellation and spawn-failure cleanup; Linux-only portal/Wayland/X11/paste/`script(1)` desktop
  integration tests were not executed on this macOS host (no Docker/Linux target), and
  `linux_package.rs` remains a read-only audit with W10-1's offline tests. Fork-summary entries now
  persist explicit ids/`fromId:null`/`details`/`fromHook` in TS JSONL order and branch file lists are
  collected in a TS first pass (non-hook `branch_summary` only, excluding `Compaction`). MCP idle
  sweep uses a token-fenced slot; phone/desktop owed-turn approval/questions use the four TS fallbacks
  with owner-only/scoping/expiry checks (Remote wire scopes narrow to `Once`/`Chat`/`Always`, no
  `Workspace`). Find-in-chat now uses a production `App` revision + O(1) live digest/empty/fork
  fingerprints (remote revision over-bumps on idle sync; coarse digest fields documented). Model
  picker wires `modal_wheel_outside(true)`/focus return; pinned Rune still exposes only modal AccessKit
  layers (open trigger/`aria-controls` non-modal parity awaits upstream). Linux golden twin audit found
  110 stale `linux-*` variants across 6 shards awaiting container recapture.
- **Bot pages (`W10-3`):** all 10 §8.7 items landed (sidebar replacement/auto-open, resizable saved
  panel, overlay/main-window shrink guard, paired-Bot avatar/photo guards, Markdown/Find/attachments/
  persistent drafts with 10-photo/20-file/16 MiB cumulative caps, tool-activity level + status wording,
  watch rows/relative time/preview/Refresh/Model on Watches, shared Composio/OAuth PresetSetupDialog
  mounted on all Settings routes, local-zone spending months, per-history `aidenBotList`, onboarding
  art, `aiden.execution-binding` migration, on-demand loader transcript/notes, text-file send fix,
  Google-key guards). Honest limits: Rune lacks offscreen `capturePage(rect)` (bubble shrink animates a
  themed card without pixel snapshot); native OS suspend/unlock callbacks are unavailable, so peer
  wake is **PARTIAL** (sleep-gap wall-vs-monotonic detection + 15 s Linux net fingerprint + focus
  regain, documented); `harness_host` converts killed-run `pi.live` partials to aborted entries on
  reopen (matching Rust's durable model, parity-tested); paired-computer chat uses the shared draft/
  attachment store but Rune still lacks some Electron-only affordances noted in §8.7.
- **Performance & flakes (`rust/PERFORMANCE.md`):** opt-in `--profile manual` targets cover
  `aiden-memory` (TS 2 ms delete / 5 ms append ex-sync), `aiden-create-images` (TS 1 s ledger budgets)
  and a headless transcript harness (50/500/2,000-message cold/warm opens, 400-delta stream, constant
  element count, zero idle wakeups); `ci` excludes these manual targets while ledger-referenced perf
  files stay green. Flaky parallel e2e fixes root-caused lock/order/port/click-stability/cleanup
  issues (186/186 consecutive parallel runs). Under extreme multi-agent CPU load (load ~62) two
  real-CEF snapshot tests can still hit the production 6 s CEF snapshot timeout and pass serially;
  nextest serial grouping is the recommended CI follow-up (do not raise production timeouts).
- **Goldens, UI & Windows/cutover:** report-only golden triage and limited refresh flow are documented
  in `.orch/reports/W10-5-goldens-cutover-docs.md`; actionable residuals (`UI-03-shell-03/04/09`,
  `UI-01-onboarding-08`) are fixed without touching references/thresholds/ledger. Golden references
  were not recaptured in this wave. **Update 2026-12-21:** the hide list, defaults and golden hosts
  moved to v1.0 and every reference was recaptured on macOS and in the Linux container, but the golden
  profile is still not green on either platform, so `rust-goldens-linux`/`rust-macos` stay report-only;
  counts, remaining gaps and the promotion steps are in `tests.md` 3.6.2. Upstream `rune`/`rune-kit` limitations
  (caret offset, ordered-list inline code wrap, markdown table roles/overscan, video controls, address
  fade) remain tracked. Windows is unsupported/fail-closed; `Platform::Other` is never packaged.
  `docs/electron-cutover.md` carries the cutover matrix, ProcessSingleton pre-cutover blocker,
  rollback and go/no-go checklist; the plan stays active until capture/CI promotion and real packaged
  cutover acceptance land.

## 9. Build plan for v0.1

### 9.0 Preflight (orchestrator, before the scaffold)

1. **Git visibility.** `.git/info/exclude` (shared by every worktree) lists `/rust/`, a leftover of
   an earlier experiment, so `git add rust/` silently skips the whole port. Removing that line is
   a local git config change that needs the owner's approval. Until then, stage through the
   tracked `rust/.gitignore` (`target/`, `/tools/**/node_modules/`, the golden test's
   `rust-written/` output) rather than `git add -f rust/`, which would also force-add every build
   directory:
   `git ls-files -z -o --exclude-per-directory=.gitignore rust/ | git add -f --pathspec-from-file=- --pathspec-file-nul`
   plus `git add -u rust/` for tracked changes. Gate: after the owner's change,
   `git check-ignore rust/Cargo.toml` exits 1.
2. **Node dependencies.** The worktree's `node_modules` is stale against `package-lock.json`
   (`@earendil-works/*` at 1.5.2 while the lock pins 1.6.0). Run `npm ci` in the worktree before
   any ts-fixtures or reference-shots run. `rust/tools/ts-fixtures/lib/preflight.mjs` (scaffold)
   fails every fixture script when an installed package version differs from `package-lock.json`
   (at least `@earendil-works/*`, `lucide-react`, `sonner`, `playwright-core`). No `npm pack`
   scratch copies.
3. **Test runner.** `cargo-nextest` is not installed. Installing it (`cargo install cargo-nextest
   --locked --version <pinned>`) is a dev-tool download, so the orchestrator asks the owner once.
   Builders never depend on it: `cargo xtask test` falls back to `cargo test` (7.1).
4. **Rune pin and cache.** The local cargo git DB holds Rune `0d2cad2`, not the pin `15041b21`.
   The scaffold's first step is `cargo fetch` at the pin.
5. **Linux container.** Linux acceptance runs `cargo xtask ci` inside an OrbStack/docker Linux
   container (`orb` and `docker` are installed) with `RUNE_ALLOW_NO_GPU=1`; the scaffold documents
   the image and command in `rust/README.md`.

### 9.1 Scaffold (before wave 1)

One builder creates the workspace so every later package compiles against real crates:
root `Cargo.toml` with all members and workspace dependencies, toolchain, lints, nextest
profiles, stub crates for every member, the foundation crates (`aiden-core`, `aiden-json`,
`aiden-protocol`, `aiden-shared`, `aiden-net-trust`, `aiden-testkit`) with the nine `foundation`
TS test files, the `aiden-xtask` checker, arch-check and `xtask test` with tests, the ledger
schema and the seeded ledger, and `rust/README.md` plus `rust/ARCHITECTURE.md`.

- **Shared pure layer (D21).** The scaffold runs `rust/tools/ts-fixtures/foundation/import-graph.mjs`
  over every package's `tsSources` and ports into `aiden-shared` each `renderer/shared/*` or
  `main/shared/*` function imported by a package that does not own its module. The minimum list:
  `isFailedAssistantTurn` (chat-row-state), `parseSkillProvenanceV1` and `SkillInvocationError`
  (slash-commands), attachment-contract limits and `safeStoredAttachments`, assistant-turn-stats
  parse, generation-thinking, `migrateLegacyPiProviderId` (google-provider), model-visibility,
  provider failure (`parseProviderFailureV1`, `providerFailureFromLegacyPiMessage` and the
  classification and copy of `main/services/provider-failure.ts`), tool-approval-scope and
  tool-approval-preview parse, Bot routine thinking labels, the Linux title-bar preference
  (window-chrome), ask-user-question parse, and the constants named by `generation-timeline.ts`.
  The scan result is recorded in `rust/ARCHITECTURE.md` ("Shared layer"). Six test files whose
  module lands wholly in `aiden-shared` move to the `foundation` shard (Appendix A).
- **Dependencies and lockfile.** The scaffold writes each member's final dependency list into its
  stub `Cargo.toml` (from this plan, the work package and the area specs), then runs `cargo
  fetch` and `cargo build --workspace --all-targets` once to produce `Cargo.lock` and warm the
  build. `Cargo.lock` is owned by the orchestrator after the scaffold. Packages build with
  `--locked`, never add or remove a dependency themselves, and request changes through the status
  file; the orchestrator applies them between turns.
- **Target directories.** Headless packages share `rust/target/headless` (no Rune). Each Rune
  package (design, shell-view, transcript-view, composer-view, settings, models-ui, desktop)
  builds in `rust/target/<package-id>`, seeded from the scaffold's warmed `rust/target/warm` with
  `cp -cR` (APFS clones, no extra disk until files diverge). This avoids cargo build-lock
  serialisation without eight full Rune builds.

Full instructions are in the structured build output returned with this plan and summarised in
Appendix B.

### 9.2 Waves

| Wave | Package | Crates and paths | v0.1 TS files |
| --- | --- | --- | --- |
| 0 | scaffold | aiden-core, aiden-json, aiden-protocol, aiden-shared, aiden-net-trust, aiden-testkit, xtask, ledger | 9 |
| 1 | w1-storage | aiden-fs, aiden-profile, aiden-config, aiden-chats, aiden-memory | 19 |
| 1 | w1-provider-protocol | aiden-secrets, aiden-pi-ai, aiden-provider-prefs, aiden-fake-provider | 18 |
| 1 | w1-design | aiden-theme, aiden-icons, aiden-ui, aiden-rune-test, apps/aiden-sink, tools/reference-shots | 14 |
| 1 | w1-shell-core | aiden-keymap, aiden-shell-core, aiden-kernel | 23 |
| 1 | w1-transcript-core | aiden-transcript-core, aiden-composer-core, aiden-slash | 29 |
| 1 | w1-approvals-tools | aiden-approvals, aiden-tools, aiden-web | 21 |
| 1 | w1-integrations | aiden-git, aiden-analytics, aiden-updater | 10 |
| 1 | w1-remote-foundation | aiden-remote-proto, aiden-remote-crypto, aiden-remote-tls | 3 |
| 1 | w1-generation-core | aiden-generation-core | 9 |
| 2 | w2-providers | aiden-providers, aiden-limits | 18 |
| 2 | w2-agent | pass A: aiden-agent-core, aiden-agent-runtime, aiden-compaction, aiden-agent-testkit; pass B: aiden-chat-orchestration | 19 |
| 2 | w2-shell-view | aiden-shell | 15 |
| 2 | w2-transcript-view | aiden-markdown, aiden-feature-transcript | 16 |
| 2 | w2-composer-view | aiden-feature-composer, aiden-feature-approvals | 13 |
| 2 | w2-settings | aiden-settings-core, aiden-settings-service, aiden-feature-settings, aiden-feature-onboarding | 15 |
| 2 | w2-models-ui | aiden-feature-models, aiden-feature-providers | 4 |
| 2 | w2-remote-host | aiden-remote-host | 10 |
| 3 | w3-desktop | apps/aiden-desktop, aiden-e2e, e2e ports, accessibility gate | 21 |
| 3 | w3-server | aiden-remote-server, apps/aiden-server | 3 (plus Rust-only phone-flow and contract tests) |

Total: 289 v0.1 files. Package size is kept near 300 TS cases per builder: `w2-agent` runs as two
sequential builder passes inside wave 2 (pass A, about 250 cases; pass B, about 200 cases, which
may depend on pass A), and the Remote server library moved to wave 3 so `w2-remote-host` is about
345 cases and `w3-server` about 230 plus the app.

### 9.3 Acceptance and gates

Within a wave, packages own disjoint paths and depend only on the scaffold and earlier waves.
Each package's acceptance is scoped to its own crates: `cargo xtask test --profile ci -p <crate>`
passes, `cargo clippy -p <crate> --all-targets -- -D warnings` is clean, `cargo check --workspace
--all-targets --locked` still passes, `cargo xtask arch-check` passes, its ledger shard entries
are `ported` or `not-applicable` and `parity check` reports no error for its shard, and UI
packages have macOS golden tests passing against checked-in references. No package's acceptance
requires another package of the same wave to be finished.

Orchestrator gates: after each wave, `cargo xtask ci` on the whole workspace (macOS and the Linux
container). After wave 3, `cargo xtask parity check --milestone v0.1` and `cargo xtask parity
verify --junit` on both platforms; these are not package criteria.

## 10. Milestones

| Milestone | Scope |
| --- | --- |
| v0.1 | Section 8. |
| v0.2 daily driver (**done** 2026-12-07) | Chat delete/clear/fork/copy/export, triage writes, Inbox and Dock badge, command palette and ⌘/ dialog, Quick Chat, keybinding editor, approval rules page and Auto judge, `ask_user_question`, todo, btw, advisor, display image, on-demand tools, tool output store, skills, full web search registry and key pools, MCP client (stdio, HTTP, OAuth; direct and auto exposure), terminal drawer, memory writes and migrations (with the frozen chat head state that keeps a memory write from rewriting the prompt head), legacy migrations, diagnostics journal, desktop-hosted Remote (LAN + Bonjour, Remote Access settings, pairing dialog), limits editing, Linux pixel and rect goldens (Linux Chromium references, pinned test font), Aiden-drawn Linux title bar and `linux-window-controls` e2e, `aiden-remote-platform-contract` (Bonjour part), `check-aiden-rules` port, `parity check --strict` on PRs, CI wiring. |
| v0.3 capabilities (**done** 2026-12-09) | Settings → Storage, scheduled tasks, git mutations, managed worktrees, GitHub, hooks, goals, check-backs, generative UI, voice and dictation, Composio, updater engines, PostHog in distribution builds, full desktop Remote host parity (Tailscale, pairing requests, workspaces, files, git, schedules, progress, host feed), Apps using Aiden. |
| v0.4 peers and delegation (**done** 2026-12-14) | Peers (`aiden-peer`, Paired computers, host chips), subagents, child chats, codemode, MCP in the loop, browser (CEF sidecar on explicit use), artifacts, Computer Use, form fill, ACP harnesses. |
| v0.5 Bots and media (**done** 2026-12-17) | Bots and Bot computers (macOS lane, on Apple silicon Macs per `host-platform-capabilities.ts`; the Linux lane is still to port), isolated Bot browser workspaces/credentials, Remote Bots routes, speech, Read Aloud, Live voice, simulators (3D software viewer & macOS VideoToolbox H.264), webhooks, Bot Bubbles overlay windows, Settings & Onboarding wiring. |
| v0.6 design and serve (**done** 2026-12-18) | Design mode and Studios, `aiden serve` parity with `packages/cli` (control socket, admin commands, service install). |
| v0.7 remaining parity (**done** 2026-12-19) | Close the remaining `later` ledger rows and v0.6 deviations: Create Images / Images Studio (image generation providers/runtime, create-images workflows, renderer images UI, `create-images` e2e), workspace/follow-through/assistant/provider/settings/shell/transcript/storage/subagents/Ghostty terminal/unassigned core & UI tests, policy script rows classified per tests.md 4.3; full ledger (no `pending`/`partial` rows); `GATE_MILESTONE` v0.7. |
| v1.0 implementation wave (**landed** 2026-12-20; rollout/capture pending) | Signed packaging and updates for macOS and Linux, explicit Windows decision (**unsupported / out of scope for v1.0**), performance budgets and flake stabilization, React golden-reference refresh analysis + UI residuals, remaining §8.4–8.9 carry-overs, and staged Electron cutover/retirement plan ([docs/electron-cutover.md](../electron-cutover.md)); residuals and orchestrator/CI prerequisites are in section 8.10. |

The v0.7 row is done (2026-12-19, wave V7): every remaining `later` ledger entry is now `v0.7` ported or
not-applicable (1,923 ported, 102 not-applicable, 0 pending/partial/later; 22,864/23,831 TS cases in
ported entries), including Images Studio/Create Images end-to-end, all 96 deferred old-row cases, 3
later-ported rows and the 41 policy script dispositions; `GATE_MILESTONE` and `rust-parity` enforce
`--milestone v0.7` at `0 errors, 0 warnings`, and the deviations are in section 8.9.

The v1.0 implementation wave (2026-12-20, wave V10) landed signed packaging/updater engines and
wired them into the desktop, closed the §8.4–8.9 runtime/Bot carry-overs, added opt-in manual
performance budgets and root-cause parallel-e2e flake fixes, fixed actionable UI residuals, and
documented the Windows decision, golden refresh procedure, and Electron cutover plan. The ledger
stays at 2,025 entries (`GATE_MILESTONE` `v0.7`); real packaged signing/notarization/Linux acceptance,
closing the remaining golden diffs + CI blocking promotion, ProcessSingleton wiring, and section 8.10
residuals remain rollout gates before Electron is retired.

The v0.6 row is done (2026-12-18, wave I): design mode, Studios and `aiden serve` parity ship through the
desktop/server paths, the 17 Design/Studio Playwright E2E specs (84 cases) are ported 1:1 at `v0.6` with
no exclusions, `GATE_MILESTONE` and `rust-parity` enforce `--milestone v0.6` at `0 errors, 0 warnings`,
and the deviations are in section 8.8.

The v0.5 row is done (2026-12-17, wave H): every item ships in the desktop app with e2es through
the app path, `GATE_MILESTONE` and `rust-parity` enforce `--milestone v0.5` at `0 errors, 0 warnings`,
and the deviations are in section 8.7.

The v0.4 row is done (2026-12-14, wave G): every item ships in the desktop app with an e2e through
the app path, `parity check --strict --milestone v0.4` reports 0 errors and 0 warnings, and the
deviations are in section 8.6. Cases inside v0.4 rows that need a later row stay excluded to that
milestone with a plan quote (Bots, Bot computers, Remote Bots, speech/Read Aloud, Live voice,
simulators and webhooks v0.5; design mode and `aiden serve` v0.6).

The v0.3 row is done (2026-12-09, waves E and F): every item ships in the desktop app with an
e2e through the app path, `parity check --strict --milestone v0.3` reports 0 errors and 0
warnings, and the deviations are in section 8.5. Cases inside v0.3 rows that need a later row stay
excluded to that milestone with a plan quote (peers, browser and artifacts v0.4; Bots, webhooks and
Live voice v0.5; `aiden serve` v0.6).

The v0.2 row is done (2026-12-07): every item above ships, with its ledger rows at `v0.2` and
`ported` (wave D). Rows the plan places later stay `later` with a plan quote (for example
`chat-sidebar-scope` later (`partial`), `pi-tool-discovery` and `context-pressure-tools` v0.4, the
global shortcuts portal v0.3).

## 11. Risks

1. **Rune pin not fetched locally.** Specs verified Rune APIs at `0d2cad2`; the pin is
   `15041b21d7f9728c9c9284be4871d6c0924f11b9`. The scaffold fetches it first and every package
   re-verifies the APIs it uses; differences go to the status file.
2. **Two apps on one profile.** A gap in the ProcessSingleton interop can lose chat index rows.
   The lease, probe and claim/ACK are tested against the installed Electron before v0.1 ships, and
   `aiden-server` exits when Electron takes the profile (4.2). Full exclusion needs an
   owner-approved Electron change (flock `aiden-rust.lock` at bootstrap); it must land before
   `aiden-server` is advertised to users.
3. **Byte drift.** Number formatting, key order, escapes, UTF-16 lengths or null-vs-omitted
   differences break bindings, revisions, ETags and strict phone decoders. Mitigation: TS-generated
   byte goldens for every persisted and wire type; recorded server responses run through the iOS
   and Android contract decoders (v0.2 CI).
4. **Keychain prompt.** A differently signed binary triggers a Keychain access prompt; denial
   must degrade to "secure storage unavailable".
5. **Pixel parity limits.** Squircles, `backdrop-filter: saturate`, font hinting and syntax
   highlighting differ between Rune and Chromium. Tolerances and masks are explicit; anything
   outside them is a ledger exclusion, not a silent change.
6. **Highlighter.** `rune_kit`'s default `syntax` feature (rune-highlights, about 80 languages)
   covers 38 of Aiden's 39 highlight.js grammars; `ini` uses a `Highlighter` fallback. Aiden's CSS
   colours only six `--syntax-*` tokens, so the transcript-view package maps rune `Syntax` kinds to
   those six and must pass `syntax-highlight` and `code-block` tests plus goldens. syntect or
   tree-sitter is added only if those fail (C build and binary size).
7. **Scope.** 289 TS files and about 4,100 cases in v0.1. The waves keep packages independent
   and near 300 cases per builder (9.2); partial ports must list excluded cases so nothing is lost
   silently.
8. **Strict mobile decoders.** One `null` where a key must be omitted breaks shipped phones; all
   optional response fields use `skip_serializing_if`.
9. **Two runtime models.** tokio + hyper next to Rune's thread model; measured idle CPU and
   binary size are reported at v0.1.
10. **CI.** Rust CI lanes need edits under `.github/` and `scripts/ci-test-registry.json`, outside
    this branch's write scope. Until approved, `cargo xtask ci` (macOS plus the Linux container) is
    the local gate.
11. **Golden infrastructure.** Reference stories for container components depend on the
    `window.aidenAPI` stub and shared story fixtures (5.3). If a component cannot render from the
    stub, its story falls back to a lower-level component plus a full-screen `--snap` comparison
    in w3-desktop; the gap is recorded in the shard, never silently skipped.
12. **Owner approvals pending.** Removing `/rust/` from `.git/info/exclude`, installing
    `cargo-nextest`, and the Electron-side lease change (9.0, 4.2) need the owner. None blocks the
    build: `git add -f`, the `cargo test` fallback and the server's SingletonLock watch cover the
    gap.

## 12. Open questions (defaults chosen; the owner may override)

1. Rust CI wiring (tests.md Q2): default is to add it in v0.2 after owner approval.
2. Math rendering engine: settled, rune-kit's RaTeX (8.3, 8.4).
3. Should the Rust app add a `runtime: "rust"` analytics super property? Default no (registry
   change needs owner approval).
4. Software update row: default "Open releases" as in an unpackaged Electron build.
5. Windows: **decided — unsupported / out of scope for v1.0** (macOS and Linux only; see [docs/electron-cutover.md](../electron-cutover.md#1-explicit-v10-platform-decision-macos-and-linux-only-no-windows)).
6. Owner approvals listed in risk 12 (git exclude line, cargo-nextest install, Electron lease
   check). Defaults: `git add -f`, `cargo test` fallback, server SingletonLock watch.

## 13. Review dispositions

Three reviews (feasibility, UX parity, parity and data safety) returned 50 findings on
2026-12-05, some overlapping. All were verified against the repo before applying. None was
rejected outright; the rows marked "modified" applied a different fix than the one proposed, for
the reason given.

| # | Finding (short) | Disposition |
| --- | --- | --- |
| 1 | Server misses `/workspaces`, `/models` (iOS pairing fails) | Applied: D17, 8.1(6), w2-remote-host `WorkspacesPort`, w3-server phone-flow test replays the iOS order. |
| 2 | Wave-1 packages import each other's TS modules | Applied: D21, `aiden-shared` (9.1) with an import-graph scan, six tests to `foundation`, two tests moved between packages, injected inputs for layer and keyboard-platform lookups. |
| 3 | Host traits taking `rune::Tx` in headless crates | Applied: 2.1 rule 1, 6.1; traits live in feature crates, cores keep data, machines and effect enums. |
| 4 | `view(&State, &dyn Host)` does not fit Rune handlers | Applied: 2.1 rule 3 generic `view<H>`; `&dyn` only in pure state and step functions. |
| 5 | `cargo nextest` not installed | Modified: `cargo xtask test` falls back to `cargo test` with binary selection and libtest-line parsing (7.1); installing nextest is an owner-approved option (9.0), not a precondition. libtest JSON needs nightly, so it is not used. |
| 6 | Shared `Cargo.lock` and target dir race; pin not cached | Applied: 9.1 (final deps in stubs, one warm build, `--locked`, orchestrator owns the lock, per-Rune-package target dirs cloned with `cp -cR`), 9.0 step 4. |
| 7 | Stale `node_modules` (pi 1.5.2 vs 1.6.0) | Applied: 9.0 step 2 (`npm ci`, preflight version check, no scratch `npm pack`). |
| 8 | `lucide-static` not in the repo | Applied: icons come from `lucide-react` `__iconNode` arrays (2.2, w1-design, design.md §3.8). |
| 9 | No method for React `tree.json`, no role map | Applied: 5.3 (CDP `getFullAXTree`, `ariaSnapshot` fallback), 5.6 (ARIA → AccessKit table, masked R5 gaps). |
| 10 | Linux rects vs macOS-captured references; no Linux environment | Applied: 5.7 (rect and pixel goldens macOS-only in v0.1; Linux tree and behaviour tests in an OrbStack/docker container with `RUNE_ALLOW_NO_GPU=1`). |
| 11 | `w2-agent` and `w2-remote-host` too large | Modified: a fourth wave is not used (the build schema allows at most three). Instead nine pure generation tests move to the new wave-1 `w1-generation-core`, `w2-agent` runs as two sequential builder passes, and `aiden-remote-server` plus its router, service and chat-http tests move to `w3-server` (9.2). |
| 12 | Wave-3 packages each require the whole workspace green | Applied: 9.3; whole-workspace `xtask ci` and `parity check --milestone v0.1` are orchestrator gates. |
| 13 | Arch rule 2 forbids foundation → foundation deps | Applied: 2.1 rule 2 fixed acyclic order. |
| 14 | Two items named `AppEnv` | Applied: aiden-core's is `EnvSnapshot`. |
| 15 | Highlighter risk misstates Rune coverage | Applied: risk 6, w2-transcript-view, transcript.md risk 4 (rune-highlights plus `ini` fallback; syntect/tree-sitter only if goldens fail). |
| 16 | net-trust relies on a process-default rustls provider | Applied: 2.3, Appendix B (ring only, `builder_with_provider`). |
| 17 | Composer spellcheck parity gap | Applied: D28 (Linux `hunspell` conditional on its build needs). |
| 18 | KWallet keys unreadable | Applied: D25 (read over zbus if verifiable, else recorded deviation). |
| 19 | ProcessSingleton question can be settled locally | Applied: 4.2 (empirical START/ACK with a windowless Electron script; claim plus ACK; detection-only fallback recorded). |
| 20 | Wrong `tsSources` paths | Applied in the work packages (`main/shared/serial-queue.ts`, `layer-stack.ts`, `focus-return.ts`, real implementation files for `reduced-motion`, `appearance-intent`, `native-menu-command-contract`). |
| 21 | Chat top bar unowned | Applied: w2-shell-view owns it (2.2, 8.1(2)), `chat-top-bar-presence.test.tsx` added; "Duplicate chat" hidden (8.2). |
| 22 | Golden backdrop and scale undefined | Applied: 5.4 golden render contract. |
| 23 | Sink overwrites `data-reduce-motion`; appearance from `localStorage` | Applied: 5.3 mechanics and design.md §3.9. |
| 24 | No fake for the preload IPC bridge | Applied: 5.3 story runtime and shared story fixtures; per-story golden manifests replace `data-golden`. |
| 25 | Tree oracle self-recorded | Applied: 5.6, 5.10; tests.md `assert_tree` now compares to the React reference. |
| 26 | Linux rect goldens required and impossible | Applied with #10. |
| 27 | Appearance page controls invented | Applied: 8.1(5), w2-settings, settings.md §5 (real page groups; Chat group ships so Queue/Steer and the context meter are reachable). |
| 28 | Linux title-bar default undocumented | Applied: D23 (system title bar in v0.1; spec and golden to v0.2; Window group hidden). |
| 29 | Missing primitives (Command list, HoverCard, helix) | Applied: w1-design catalog, design.md §5. |
| 30 | Workspace picker unowned | Applied: D26 (picker in w2-composer-view, Add workspace menu and "New chat in…" in w2-shell-view, `workspace-picker.test.tsx` added). |
| 31 | Dispatch list misses v0.1 shortcuts | Applied: 8.1(1), shell.md §5, w3-desktop (capability filtering for the rest). |
| 32 | Toast behaviour unspecified | Applied: 5.1 (Sonner constants in `tokens.json`), w1-design `ToastStack`, design.md §2.10. |
| 33 | Settings FieldSet/Field values wrong in design.md | Applied: design.md §2.4 and §2.10 corrected; w1-design builds a `settings()` variant. |
| 34 | Providers Advanced cut inconsistent | Modified: D27 ships the manual models.dev refresh (allowed by AGENTS.md) and "Add custom endpoint", hides the chat-title row, and keeps the summary copy verbatim as a recorded deviation, instead of hiding the button. |
| 35 | Profile button disabled; Linux smoothing; Linux material | Applied: Profile hidden (8.1(2), 8.2), D24. |
| 36 | `aiden-appearance-v1.json` has no tokens | Applied: 5.1 restated criterion; w1-design acceptance. |
| 37 | `/rust/` in `.git/info/exclude` | Applied: 9.0 step 1. The exclude line itself is local git config; the plan reviser did not change it (owner approval). |
| 38 | Server misses `/usage`, `/approvals/{id}/respond` | Applied with #1; w3-server test answers through `/approvals/{id}/respond`. |
| 39 | Stale `node_modules` (duplicate of #7) | Applied with #7. |
| 40 | `tool-approval-rules.json` unowned | Applied: D22, 4.7. |
| 41 | Spending never recorded | Applied: D18 (writes chosen over a deviation), w2-providers, two test files added. |
| 42 | Do-no-harm contradicts the server's writes | Applied: 4.7 per-app write allowlist. |
| 43 | `aiden-server` daemon vs Electron | Applied: 4.2 SingletonLock watch, risk 2, open question 6. |
| 44 | Secrets plan vs onboarding, names, Linux iterations | Applied: D3, 4.5. |
| 45 | Source-grep tests cannot be ported | Applied: 7.2 exclusion rule replaces the fixed partial list; Appendix A marks `runtime-profile-bootstrap` not-applicable and defers `aiden-remote-platform-contract`. |
| 46 | Checker never scans `rust/features/` | Applied: 7.3, tests.md §3.6. |
| 47 | Test names vs nextest filters | Applied: 7.1 selection by binary; tests.md §3.7. |
| 48 | Wrong Remote API doc path | Applied: specRefs use `docs/aiden-remote-api-v1.md` with section anchors; remote.md note. |
| 49 | TLS renewal triggers incomplete | Applied: w1-remote-foundation ports leaf expiry, hostname coverage and CA expiry, plus a TS loader check. |
| 50 | Byte goldens vs unknown-key preservation | Applied: 4.3 split corpus; w1-storage acceptance. |

## Appendix A. v0.1 test files by package

Each file below is a v0.1 ledger entry in the package's shard (286 files). Any entry may list
`excludedCases` (7.2): deferred cases carry a later milestone and a reason; cases that only grep
Electron or TS source carry `milestone: "n/a"` and `naCategory: "electron-source-grep"`. Entries
that are wholly not-applicable stay listed here with status `not-applicable`:

- `main/runtime-profile-bootstrap.test.ts`: all 9 cases read Electron bootstrap sources (Vulkan
  flags, crashReporter, esbuild entry); `naCategory: "electron-only"`, `coveredBy` the
  runtime-profile-core port. storage.md §4 row 2 is corrected accordingly.

Moved out of v0.1: `main/services/aiden-remote-platform-contract.test.ts` (its one case greps
`aiden-remote-service-main.ts` for the Bonjour publisher and Bot gating; milestone v0.2 for
Bonjour, with the Bot part noted for v0.5) and `tests/e2e/linux-window-controls.spec.ts` (v0.2,
D23). Moved within v0.1 (D21): six shared-module tests to `scaffold`, `agent-slider-view` to
w1-provider-protocol, `transcript-image-fetch` to w1-approvals-tools, nine pure generation tests to
w1-generation-core, the Remote router, service and chat-http tests to w3-server. Added:
`spending-service` and `spending-dispatch-ledger` (D18), `chat-top-bar-presence` (chat top bar),
`workspace-picker` (D26; Bot and peer cases excluded to their milestones).

#### `scaffold`

- `main/shared/guards.test.ts`
- `main/services/bounded-json.test.ts`
- `renderer/shared/chat-message-contract.test.ts`
- `renderer/shared/chat-row-state.test.ts`
- `renderer/shared/window-chrome.test.ts`
- `renderer/shared/attachment-contract.test.ts`
- `renderer/shared/assistant-turn-stats.test.ts`
- `renderer/shared/tool-approval-preview.test.ts`
- `main/services/provider-failure.test.ts`

#### `w1-storage`

- `main/runtime-profile-core.test.ts`
- `main/runtime-profile-bootstrap.test.ts`
- `main/runtime-mode.test.ts`
- `main/services/aiden-config-dir.test.ts`
- `main/services/host-platform-capabilities.test.ts`
- `main/services/durable-fs.test.ts`
- `main/services/data-store.test.ts`
- `main/services/data-store.resilience.test.ts`
- `main/services/chat-store-core.test.ts`
- `main/services/chat-image-storage.test.ts`
- `main/services/chat-read-markers.test.ts`
- `main/services/chat-triage.test.ts`
- `main/services/portable-config-core.test.ts`
- `main/services/portable-config-core.roundtrip.test.ts`
- `main/services/portable-config-watch-core.test.ts`
- `main/services/config-store-core.test.ts`
- `main/services/profile.test.ts`
- `main/services/memory-policy.test.ts`
- `main/services/memory-store.test.ts`

#### `w1-provider-protocol`

- `main/services/secure-storage-core.test.ts`
- `main/services/secret-map-core.test.ts`
- `main/services/secrets.test.ts`
- `main/services/pi-credential-store-core.test.ts`
- `main/services/pi-credential-store.test.ts`
- `main/services/legacy-pi-credential-migration-core.test.ts`
- `renderer/lib/model-picker-data.test.ts`
- `renderer/lib/model-display.test.ts`
- `renderer/lib/pi-provider-display.test.ts`
- `renderer/lib/use-model-selection.test.ts`
- `renderer/lib/provider-catalog-revalidation.test.ts`
- `renderer/shared/model-preferences.test.ts`
- `renderer/lib/model-preferences.test.tsx`
- `renderer/shared/anthropic-thinking.test.ts`
- `renderer/shared/codex-thinking.test.ts`
- `renderer/shared/google-thinking.test.ts`
- `renderer/shared/provider-thinking.test.ts`
- `renderer/lib/agent-slider-view.test.ts`

#### `w1-design`

- `renderer/shared/appearance.test.ts`
- `renderer/lib/reduced-motion.test.ts`
- `renderer/lib/appearance-intent.test.ts`
- `renderer/lib/dialog-motion-contract.test.ts`
- `renderer/lib/button-appearance-contract.test.ts`
- `renderer/lib/text-entry-focus-contract.test.ts`
- `renderer/lib/scrollbar-gutter-contract.test.ts`
- `renderer/components/ui-primitives.test.tsx`
- `renderer/components/ui-info-hint.test.tsx`
- `renderer/lib/input-modality.test.ts`
- `renderer/lib/use-presence.test.tsx`
- `renderer/lib/layer-stack.test.tsx`
- `renderer/lib/focus-return.test.tsx`
- `renderer/components/aiden-activity-mark.test.tsx`

#### `w1-shell-core`

- `main/application-lifecycle-core.test.ts`
- `main/handlers/window-controls.test.ts`
- `main/windows/main-window-navigation.test.ts`
- `main/services/aiden-app-navigation.test.ts`
- `main/services/application-menu-core.test.ts`
- `main/services/main-window-state-core.test.ts`
- `main/services/native-menu-command-contract.test.ts`
- `main/services/renderer-readiness-core.test.ts`
- `main/services/startup-ipc-admission.test.ts`
- `renderer/main/studio-capability-route.test.tsx`
- `renderer/lib/chat-draft.test.ts`
- `renderer/lib/chat-draft-git-mode.test.ts`
- `renderer/lib/chat-title-reveal.test.ts`
- `renderer/lib/command-system-core.test.ts`
- `renderer/lib/sidebar-chat-shortcuts.test.ts`
- `renderer/lib/sidebar-organization.test.ts`
- `renderer/lib/sidebar-workspace-groups.test.ts`
- `renderer/lib/use-sidebar-view.test.tsx`
- `renderer/lib/chat-row-context.test.ts`
- `renderer/lib/guarded-history.test.ts`
- `renderer/lib/app-capabilities.test.ts`
- `renderer/shared/keybindings.test.ts`
- `renderer/shared/studio-routes.test.ts`

#### `w1-transcript-core`

- `renderer/lib/agent-steps.test.ts`
- `renderer/lib/agent-activity.test.ts`
- `renderer/lib/scroll-follow.test.ts`
- `renderer/lib/streaming-reveal.test.ts`
- `renderer/lib/user-message-fold.test.ts`
- `renderer/lib/reasoning-disclosure.test.ts`
- `renderer/lib/work-details.test.ts`
- `renderer/lib/rich-link.test.ts`
- `renderer/lib/generation-stream.test.ts`
- `renderer/shared/claim-check.test.ts`
- `renderer/lib/stored-attachments.test.tsx`
- `renderer/lib/composer-history.test.ts`
- `renderer/lib/composer-draft-store.test.ts`
- `renderer/lib/composer-placeholder.test.ts`
- `renderer/lib/composer-submission.test.ts`
- `renderer/lib/composer-type-focus.test.ts`
- `renderer/lib/composer-attach.test.ts`
- `renderer/lib/composer-attachment-operation.test.ts`
- `renderer/lib/dismiss-key.test.ts`
- `renderer/lib/approval-shortcuts.test.ts`
- `renderer/lib/chat-message-queue.test.ts`
- `renderer/lib/turn-thinking-level.test.ts`
- `renderer/lib/context-pressure-feed.test.ts`
- `renderer/shared/context-pressure.test.ts`
- `renderer/shared/ask-user-question.test.ts`
- `renderer/shared/todo.test.ts`
- `renderer/shared/agent-slider.test.ts`
- `renderer/shared/slash-commands.test.ts`
- `renderer/lib/slash-command-core.test.ts`

#### `w1-approvals-tools`

- `main/services/tool-approval.test.ts`
- `main/services/tool-approval-rules.test.ts`
- `main/services/approval-gate/gate.test.ts`
- `main/services/approval-gate/gate-modes.test.ts`
- `main/services/approval-gate/decision-table.test.ts`
- `main/services/approval-gate/approval-mode.test.ts`
- `main/services/approval-gate/tool-classes.test.ts`
- `main/services/approval-gate/run-approval.test.ts`
- `main/services/approval-gate/workspace-tool-approval.test.ts`
- `renderer/shared/approval-card-model.test.ts`
- `main/services/coding-tools.test.ts`
- `main/services/bounded-shell-command.test.ts`
- `main/services/side-by-side-tools.test.ts`
- `main/services/web-fetch.test.ts`
- `main/services/public-only-fetch.test.ts`
- `main/services/web-fetch-transport.test.ts`
- `main/services/web-page-text.test.ts`
- `main/services/web-search-core.test.ts`
- `main/services/web-search-exa-core.test.ts`
- `main/services/web-search-provider-registry-core.test.ts`
- `main/services/transcript-image-fetch.test.ts`

#### `w1-integrations`

- `main/services/generation-git-context.test.ts`
- `main/services/git-executable.test.ts`
- `main/services/git.test.ts`
- `main/services/analytics/analytics-core.test.ts`
- `main/services/analytics/analytics-consent.test.ts`
- `main/services/analytics/analytics-docs.test.ts`
- `main/services/analytics/analytics-service.test.ts`
- `main/handlers/analytics.test.ts`
- `scripts/analytics-build-config.test.mjs`
- `renderer/shared/app-update.test.ts`

#### `w1-remote-foundation`

- `main/services/aiden-remote-protocol.test.ts`
- `main/services/aiden-remote-sealed-envelope.test.ts`
- `main/services/aiden-remote-tls-identity.test.ts`

#### `w1-generation-core`

- `main/services/generation-timeline.test.ts`
- `main/services/generation-delta-coalescer.test.ts`
- `main/services/generation-settlement.test.ts`
- `main/services/generation-messages.test.ts`
- `renderer/shared/compaction.test.ts`
- `main/services/prompt-cache-breakpoints.test.ts`
- `main/services/chat-thinking-level-reconcile.test.ts`
- `main/services/pi-managed-run-state.test.ts`
- `main/services/pi-runtime-events.test.ts`

#### `w2-providers`

- `main/services/provider-registry.test.ts`
- `main/services/model-runtime-core.test.ts`
- `main/services/generation-runtime.test.ts`
- `main/services/models.test.ts`
- `main/services/onboarding-provider-validation.test.ts`
- `main/services/provider-registry-legacy-migration-core.test.ts`
- `main/services/pi-remote-catalog.test.ts`
- `main/services/pi-provider-contract.test.ts`
- `main/services/provider-list-core.test.ts`
- `main/services/provider-model-info-core.test.ts`
- `main/services/custom-model-options.test.ts`
- `main/services/usage-store-core.test.ts`
- `main/services/spending-core.test.ts`
- `main/services/usage-limit-core.test.ts`
- `renderer/shared/spending.test.ts`
- `renderer/shared/usage-limits.test.ts`
- `main/services/spending-service.test.ts`
- `main/services/spending-dispatch-ledger.test.ts`

#### `w2-agent`

- `main/services/pi-agent-runtime-harness.test.ts`
- `main/services/pi-agent-runtime-harness-finish-turn.test.ts`
- `main/services/pi-runtime-effect-store.test.ts`
- `main/services/pi-session-port.test.ts`
- `main/services/generation-context.test.ts`
- `main/services/generation-initialization-terminal.test.ts`
- `main/services/generation-emergency-outcome.test.ts`
- `main/services/chat-generation-start.test.ts`
- `main/services/chat-generation-owner.test.ts`
- `main/services/chat-turn-admission.test.ts`
- `main/services/chat-turn-admission-lifecycle.test.ts`
- `main/services/chat-run-input-admission.test.ts`
- `main/services/chat-owed-turns.test.ts`
- `main/services/chat-prompt-assembly.test.ts`
- `main/services/chat-prompt-sections.test.ts`
- `main/services/prompt-prefix-stability.test.ts`
- `main/services/pi-thinking-disclosure.integration.test.ts`
- `main/services/pi-compaction-core.test.ts`
- `main/handlers/chat.parse.test.ts`

#### `w2-shell-view`

- `renderer/components/sidebar/chat-list-selection.test.tsx`
- `renderer/components/sidebar/chat-row.test.tsx`
- `renderer/components/sidebar/sidebar-overflow-menu.test.ts`
- `renderer/components/chat-row-context.test.tsx`
- `renderer/components/chat-row-status.test.tsx`
- `renderer/components/chat-sidebar.test.tsx`
- `renderer/components/sidebar-organize-menu.test.tsx`
- `renderer/components/sidebar-primary-nav.test.tsx`
- `renderer/components/window-controls.test.tsx`
- `renderer/lib/command-system.test.tsx`
- `renderer/lib/focus-regions.test.tsx`
- `renderer/lib/roving-rows.test.tsx`
- `renderer/lib/focus-recovery.test.ts`
- `renderer/lib/use-resize-handle.test.tsx`
- `renderer/components/chat-top-bar-presence.test.tsx`

#### `w2-transcript-view`

- `renderer/lib/streaming-motion-contract.test.ts`
- `renderer/lib/sticky-section.test.ts`
- `renderer/lib/syntax-highlight.test.ts`
- `renderer/components/message-bubble.test.tsx`
- `renderer/components/message-list-settle.test.tsx`
- `renderer/components/scroll-area-follow.test.tsx`
- `renderer/components/activity-feed.test.tsx`
- `renderer/components/reasoning-block.test.tsx`
- `renderer/components/streaming-markdown-reveal.test.tsx`
- `renderer/components/code-block.test.tsx`
- `renderer/components/markdown-math.test.tsx`
- `renderer/components/transcript-image.test.tsx`
- `renderer/components/provider-failure-callout.test.tsx`
- `renderer/components/message-attachments-snapshots.test.tsx`
- `renderer/components/interface-polish.test.tsx`
- `renderer/components/ask-user-question-recap.test.tsx`

#### `w2-composer-view`

- `renderer/components/composer.test.tsx`
- `renderer/components/composer-attachments-mounted.test.tsx`
- `renderer/components/composer-restore-unsent.test.tsx`
- `renderer/components/composer-edit-last.test.tsx`
- `renderer/components/context-meter.test.tsx`
- `renderer/components/todo-panel.test.tsx`
- `renderer/components/chat-approval-card.test.tsx`
- `renderer/components/agent-approval-card.test.tsx`
- `renderer/components/ask-user-question-composer.test.ts`
- `renderer/components/ask-user-question-composer-keys.test.tsx`
- `renderer/components/ask-user-question-expiry-notice.test.tsx`
- `renderer/components/spending/spending-limit-notice.test.tsx`
- `renderer/components/workspace-picker.test.tsx`

#### `w2-settings`

- `renderer/components/settings/settings-page.test.tsx`
- `renderer/components/settings/settings-design.test.tsx`
- `renderer/components/settings/appearance-settings.test.tsx`
- `renderer/components/settings/approval-mode-settings.test.tsx`
- `renderer/components/settings/about-settings.test.tsx`
- `renderer/components/settings/shortcut-settings.test.tsx`
- `renderer/lib/settings-section.test.ts`
- `renderer/shared/onboarding.test.ts`
- `renderer/lib/onboarding-state.test.ts`
- `renderer/components/onboarding-flow.test.tsx`
- `renderer/components/usage-data.test.tsx`
- `main/handlers/settings-patch.test.ts`
- `main/services/onboarding-state-core.test.ts`
- `main/services/settings-application-effects-core.test.ts`
- `main/services/appearance-preview-core.test.ts`

#### `w2-models-ui`

- `renderer/components/thinking-control.test.tsx`
- `renderer/components/agent-model-popover.test.tsx`
- `renderer/components/settings/providers-settings.test.tsx`

#### `w2-remote-host`

- `main/services/aiden-remote-state.test.ts`
- `main/services/aiden-remote-revocation.test.ts`
- `main/services/aiden-remote-pairing.test.ts`
- `main/services/aiden-remote-ports.test.ts`
- `main/services/aiden-remote-lan-hostname.test.ts`
- `main/services/aiden-remote-operation-contract.test.ts`
- `main/services/aiden-remote-durable-operation.test.ts`
- `main/services/aiden-remote-streams.test.ts`

#### `w3-desktop`

- `main/desktop-cli-core.test.ts`
- `main/native-ipc-core.test.ts`
- `main/windows/main-window-options.test.ts`
- `main/services/shortcut-registration-core.test.ts`
- `main/services/shortcut-transaction-core.test.ts`
- `renderer/main/chat-transition.test.tsx`
- `main/handlers/transcript-images.test.ts`
- `tests/e2e/chat-shell-interactions.spec.ts`
- `tests/e2e/draft-agent-chats.spec.ts`
- `tests/e2e/chat-follow-bottom.spec.ts`
- `tests/e2e/cut-off-reply.spec.ts`
- `tests/e2e/model-call-retry.spec.ts`
- `tests/e2e/provider-failure-actions.spec.ts`
- `tests/e2e/providers-settings.spec.ts`
- `tests/e2e/no-workspace-chat.spec.ts`
- `tests/e2e/onboarding-lmstudio.spec.ts`
- `tests/e2e/settings-unification.spec.ts`
- `tests/e2e/usage-data.spec.ts`
- `tests/e2e/transcript-image-consent.spec.ts`
- `tests/e2e/chat-message-queue.spec.ts`
- `tests/e2e/accessibility.spec.ts`

#### `w3-server`

- `main/services/aiden-remote-router.test.ts`
- `main/services/aiden-remote-service.test.ts`
- `main/services/aiden-remote-chat-http.test.ts`

## Appendix B. Workspace pins

Rune pin block (copied from opencode-rune; verify the Linux backend features at the pin):

```toml
rune = { git = "https://github.com/anomalyco/rune", rev = "15041b21d7f9728c9c9284be4871d6c0924f11b9", default-features = false, features = ["accessibility", "dbus", "metal-backend", "svg"] }
rune-kit = { git = "https://github.com/anomalyco/rune", rev = "15041b21d7f9728c9c9284be4871d6c0924f11b9" }
rune-core = { git = "https://github.com/anomalyco/rune", rev = "15041b21d7f9728c9c9284be4871d6c0924f11b9" }

[patch.crates-io]
wgpu-hal = { git = "https://github.com/anomalyco/rune", rev = "15041b21d7f9728c9c9284be4871d6c0924f11b9" }
winit = { git = "https://github.com/anomalyco/rune", rev = "15041b21d7f9728c9c9284be4871d6c0924f11b9" }
sctk-adwaita = { git = "https://github.com/anomalyco/rune", rev = "15041b21d7f9728c9c9284be4871d6c0924f11b9" }
accesskit_windows = { git = "https://github.com/anomalyco/rune", rev = "15041b21d7f9728c9c9284be4871d6c0924f11b9" }
accesskit_macos = { git = "https://github.com/anomalyco/rune", rev = "15041b21d7f9728c9c9284be4871d6c0924f11b9" }
accesskit_atspi_common = { git = "https://github.com/anomalyco/rune", rev = "15041b21d7f9728c9c9284be4871d6c0924f11b9" }
parley_engine = { git = "https://github.com/anomalyco/rune", rev = "15041b21d7f9728c9c9284be4871d6c0924f11b9" }
naga = { git = "https://github.com/anomalyco/rune", rev = "15041b21d7f9728c9c9284be4871d6c0924f11b9" }
```

Toolchain: `channel = "1.99.1"`, components `clippy`, `rustfmt`. Workspace: `resolver = "3"`,
`edition = "2024"`, `[profile.dev.package."*"] debug = false, opt-level = 1`, opt-level 3 for
`rune`, `rune-text`, `rune-image`, `parley_engine`, `image`, `flate2`, `crc32fast`, `memchr`.
Third-party crate versions are recorded in `rust/Cargo.toml` and `Cargo.lock` by the scaffold
after checking crates.io; this plan records intent only (serde, serde_json with
`preserve_order`, indexmap, ryu-js, thiserror, uuid, sha2, sha1, hmac, pbkdf2, aes, cbc,
aes-gcm, hkdf, x25519-dalek, scrypt, subtle, zeroize, base64, rusqlite (bundled), rustix,
security-framework (macOS), secret-service or zbus (Linux), tokio, tokio-util, futures-util,
async-trait, ureq 3.4, url, hyper 1, hyper-util, http, http-body-util, tokio-rustls, rustls
0.23, rustls-pki-types, rcgen (rustls, tokio-rustls and rcgen with `default-features = false` and
their `ring` feature, section 2.3), p256, flate2, qrcode, regex, globset, ignore, similar, walkdir,
time, image, tempfile, jsonschema).
