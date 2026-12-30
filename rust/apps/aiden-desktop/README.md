# aiden-desktop

The Aiden desktop app on Rune (v0.1–v0.7 ledger parity, v0.8 gap closure, and the v1.0 implementation wave landed; rollout/cutover pending: plan section 10, [docs/electron-cutover.md](../../docs/electron-cutover.md)). Supported hosts: macOS and Linux only (Windows is unsupported for v1.0). The library holds the app; `src/main.rs` is a thin binary.

- `App::new(paths, env)` and `view::view` build the app. `aiden-e2e`'s `AppHarness` hosts them in-process on a plain Rune runtime, and the binary opens the window.
- The window opens at the size saved in `main-window-state.json` (else 1280x800, with a minimum of 390x456) and restores maximized. On macOS it uses an inset, title-less bar with the traffic lights at (14, 20). On macOS the app keeps running when its last window closes, and reopening it shows the window again.
- `--version` prints the crate version. `--profile-dir <dir>` puts userData, the portable root and home under `<dir>`, which tests and offscreen renders use.
- Rune's headless flags render without a window, for example `--scene <name> --snap <png> --tree <json> --theme light|dark --settle --frames N`.
  - The 8 scenes are in `src/scenes.rs`: `first-launch`, `chat-history`, `streaming`, `approval-pending`, `workspace-picker`, `settings-appearance`, `onboarding`, and `inline-visuals` (the first 7 have React golden tests in `tests/golden/main.rs`).
- In debug builds, `src/write_guard.rs` asserts that every profile path the app writes is one `WriteAllowlist::desktop()` grants.

## Module layout

The library is split along the wave-2 ownership seams:

| Path | What it holds |
| --- | --- |
| `src/app.rs` | `App`, `Services`, `App::new`/`start`/`sync`/`poll`, navigation, and `UiEvent` dispatch |
| `src/turns/mod.rs` | `TurnsState` (live replies, busy mode, turn errors) and the turn methods: `ChatTurnAdmission` / `generation::start` send path, start, stop, busy, decide, compaction, generation events, finish |
| `src/turns/queue.rs` | per-chat message queue, queued image follow-ups, Steer admission + async start-race retry, compaction hold, queued editor, and `ImageAttachRegistry` |
| `src/turns/generation.rs` | the generation bridge: `aiden-providers::runtime` + `generation_runtime`, prompt assembly with memory, approval policy, the shared `pi-runtime-effects-v1.sqlite` `EffectStore`, `rust-runs/` session journals, and the event channel |
| `src/turns/limits.rs` | `spending.json`, `usage-limits.json`, `usage.json` per-response usage recorder, and turn admission limits |
| `src/turns/tools.rs` | the tool catalog construction over a chat's workspace folder (coding tools + `web_search`/`web_fetch` defaults) |
| `src/providers/mod.rs` | `ProvidersState` (provider list, model selection, request bookkeeping) and provider list/selection/API-key/catalog-refresh handling |
| `src/providers/services.rs` | `ProviderKeyStore` (OS Keychain / Secret Service; `MemoryKeyring` in tests), manual `models.dev` cache + `ProviderCatalogService`, and launch-time `pi.dev` overlay refresher |
| `src/providers/analytics.rs` | `settings.json` `analytics` usage-data consent store (`ConsentHandle`, Noop transport) |
| `src/providers/onboarding.rs` | the providers as onboarding evidence |
| `src/workspaces.rs` | workspace creation, hidden `<userData>/chat-folders/<slug>` lifecycle for `No workspace` chats, delete cleanup, and legacy folderless `default` migration |
| `src/hosts/mod.rs` | `kit`, `AppEnv`, `AppFeedback`, `AppOverlays`, `ShellUiAccess`, `active_workspace` |
| `src/hosts/{shell,settings,transcript,composer,approvals,providers,models,onboarding}.rs` | one host group each (`SidebarHost`/`ChatTopBarHost`, `SettingsHost`, the transcript hosts, `ComposerHost`, `ApprovalsHost`, `ProvidersHost`, `ModelsHost`, `OnboardingHost`) |
| `src/menu.rs`, `src/window_state.rs` | the native menu and `main-window-state.json` writes |
| `src/core/` | the pure cores ported 1:1 from the Electron main process |
| `src/turns/{extensions,btw,skills,fork,goals,interrupted,recovery}.rs` | per-turn extensions (`ask_user_question`, todo, advisor, `display_image`, `AGENTS.md` refresher), `/btw`, the Skills host, fork / Edit in fork / Duplicate chat, keep-going goals, interrupted-reply Resume, chat-transition recovery |
| `src/hosts/{mcp_controls,web_search}.rs`, `src/limits_settings.rs` | Settings → Skills & Connectors → Connectors (`McpManager`, field secrets as `mcp-fields:<id>` key-store items), Web Search / Web Pages, Context & Limits |
| `src/remote_access.rs`, `src/remote_api.rs` | desktop-hosted Remote: `RemoteAccessService` (starts only when `aiden-remote-v1.json` says `enabled: true`), and the phone's `RemoteApi` over the desktop's own generation service, with the window's own read markers and Inbox triage (`src/remote_api/window_inbox.rs`) |
| `src/terminal.rs`, `src/environment_ui.rs`, `src/quick_view.rs`, `src/workspace_intake.rs`, `src/workspace_folder.rs` | terminal drawer, Environment surface (Quick View, Files, branch picker), workspace intake (inspect, create folder, explicit clone), missing-folder notice |
| `src/dock_badge.rs`, `src/read_marks.rs` | Inbox state and triage writes (`chat-triage.json`), Dock badge (packaged builds only) and Dock icon, read markers (`chat-read-markers.json`) |
| `src/quick_chat/` | Quick Chat: its own Rune window (`window.rs`), floating chat state and view, the global shortcut and the bridge to the main window's chat store and turn runner |
| `src/hosts/slash_commands.rs`, `src/composer/session_dialogs.rs`, `src/composer/drafts.rs` | what each composer slash command does and when it can run, the `/session` and `/logout` dialogs, unsent text saved in `rust-composer-drafts.json` |
| `src/chat_copy_export.rs`, `src/chat_application.rs` | copy, Export…, Duplicate, the `/fork` picker and Fork with summary dialog; `ChatApplicationService` over the desktop stores (delete, rename, promote) |
| `src/hosts/approval_rules.rs`, `src/hosts/web_search_existing_auth.rs` | Settings → Approvals & Automation → Approvals rules page over `approval-rules.json`, with what each Bot is always allowed and its own rules; Web Search existing-provider-auth binding |
| `src/turns/{titles,fork_summary}.rs` | chat titles (`ChatTitleService`) and fork summaries (`ForkSummaryService`, also used by the desktop-hosted Remote) |
| `src/command_palette.rs`, `src/app_controls.rs`, `src/credential_snapshot.rs`, `src/diagnostics.rs`, `src/ui_state.rs`, `src/launch/electron_data.rs` | `⌘K` palette, app-control tools, `PortableCredentialSnapshot` listener (skills/MCP/provider saves run through `mutate_and_sync`), local diagnostics journal, `rust-ui-state.json`, what the first start takes over from Electron's Local Storage |
| `src/scheduled.rs`, `src/schedule_runtime.rs`, `src/scheduled_handlers.rs` | scheduled tasks runtime, cron/script/connected-app triggers, and v0.5 inbound webhooks |
| `src/peers.rs`, `src/peer_sidebar.rs`, `src/peer_storage.rs`, `src/remote_chat.rs`, `src/subagent*.rs`, `src/child_chats.rs`, `src/browser*.rs`, `src/html_guests.rs`, `src/computer_use.rs`, `src/artifacts_ui.rs` | v0.4 Peers (`paired-hosts.json` Safe Storage), subagents/ACP/workflows, child chats, CEF browser sidecar & HTML visual guest pages, Computer Use, workspace artifacts |
| `src/dictation*.rs`, `src/tts.rs`, `src/tts/{audio,remote_speech,voice_recorder}.rs` | local/cloud voice dictation (`aiden-voice::local_speech::live`), Text to Speech / Read Aloud (`aiden-tts`), Remote speech routes, and the half-hour on-device recording limit |
| `src/live.rs`, `src/live/` | Aiden Live (`aiden-live` + `aiden-feature-live`): `AssistantLiveController`, native `rune::Recorder` mic & `DisplayMediaStream` screen share, window app-control over the Rune tree, composer Live button, floating ribbon, Settings → Voice & Speech → Aiden Live, and Remote `live:voice` relay |
| `src/devices.rs`, `src/devices_3d.rs`, `src/devices_h264.rs` | Simulators & Devices (`aiden-devices` + `aiden-feature-devices`): simctl/adb/hub, SSH hosts, peer devices, software 3D `PhoneViewer`/`DuoViewer` (`ViewerRuntime`), and macOS VideoToolbox H.264 decoding (MJPEG fallback off macOS) |
| `src/bot_computers.rs` | Bot computers (`aiden-bot-computers`): Linux VMs on Apple silicon Macs per `host-platform-capabilities.ts`, manual-only provisioning/start, RFB/VNC live screen frames, SSH guest driver, bounded `vm_stat`/disk resource probes |
| `src/bots/` (`runtime`, `execution_port`, `authority`, `tools`, `handlers`, `routine_events`, `peers`, `remote`, `remote_lists`, `live`, `chat_sync`, `panel`, `pending_changes`, `connect_cards`, `sidebar`, `starter`, `ui`, `bubbles`, `bubble_feed` and others) | desktop Bots subsystem (`aiden-bots`, `aiden-bot-runtime`, `aiden-bot-routine-events`, `aiden-bot-handlers`, `aiden-feature-bots`, `aiden-feature-bots-pages`, `aiden-feature-bot-bubbles`, and Remote Bots routes): durable sessions (Pi Durable's own SQLite format, shared with Electron), streaming replies, shared `BotMutationGate` & `LegacyChatWorkHost`, capability anchor, isolated Bot browser credential boundary, routine events/Composio watches, Bot Inbox/panel/cards, panel changes kept in `bot-pending-changes.json` until the host answers, a paired computer's Bot chat page, and per-display Bot Bubbles overlay windows |

`UiEvent` is split by owner: `Turns(turns::Event)`, `Providers(providers::Event)` and
`App(AppEvent)`, routed by `App::apply_event` to `turns::apply_event` and `providers::apply_event`.

## Tests

| Suite | Where | What |
| --- | --- | --- |
| parity | `tests/parity/` | 1:1 ports of the TS unit and view tests, each with `//! port-of:` and `/// ts:` |
| e2e | `tests/e2e/` | 1:1 ports of `tests/e2e/*.spec.ts` on `aiden-e2e`, plus rust-only acceptance flows in `desktop_flows.rs`; the v0.2 wave D suites are listed in tests.md 3.7.1 |
| golden | `tests/golden/` | full-screen scene goldens against the React references in `rust/parity/reference/desktop/` (tree and pixels; see Known gaps) |

`tests/e2e/accessibility.rs` keeps accessibility-tree goldens in `rust/parity/reference/desktop/a11y/`. A missing golden fails the test; `AIDEN_BLESS_GOLDENS=1` writes or rewrites them, as it does for the scene goldens.

Run the suites with these commands:

```sh
cargo xtask test --profile ci -p aiden-desktop -p aiden-e2e
cargo xtask test --profile e2e -p aiden-desktop
cargo xtask test --profile golden -p aiden-desktop   # macOS
apps/aiden-desktop/scripts/smoke.sh                  # builds, then renders every scene offscreen
```

The ledger rows are in `rust/parity/entries/desktop.json`. Partial entries list their excluded cases, each with a milestone and a reason.

## Behaviour notes

- **Providers, keys & catalogs.** API keys persist through `ProviderKeyStore` (macOS Keychain /
  Linux Secret Service with item creation; tests inject `MemoryKeyring`). `Update model catalogs`
  is the manual `models.dev` refresh; `PiCatalogRefresher` runs the pinned `pi.dev` overlay at
  launch. The packaged `models.dev` list is read once, off the window thread, for model details, PDF input and the context a chat uses of a model; ambient env keys cover `openai`/`anthropic`/`google`.
  `agentSlider` persists in portable `config.json`.
- **Turns.** Starts follow TS `ChatTurnAdmission` → first-message commit →
  `startGenerationAndMaybeTitle`, with the shared `EffectStore`, `rust-runs/` session journals and workspace
  memory facts in the prompt. Busy chats support Queue (pause/resume, queued editor, reorder,
  queued image follow-ups) and Steer (`ChatRunInputAdmission`, async start-race retry, busy-pill
  hold-drag). Messages queued for a paired computer's chat stay in the same per-chat queue
  (`src/remote_chat/queue.rs`), so they survive showing another chat. A reply that cannot be saved
  ends as a failed run for the window, goals, schedules and paired devices (`src/turns/settle.rs`).
  Images and HTML visuals an interrupted turn staged become a reply at the next launch
  (`src/startup_artifacts.rs`). `"Responding…"` shows only while text deltas arrive within 2000 ms, else `"Thinking"`.
- **Limits.** `spending.json` and `usage-limits.json` load and persist; spending limits refuse at
  admission, a held provider usage limit waits in `PiRuntime` with Retry now; per-response
  `UsageRequestRecord`s go to `usage.json`. Fresh profiles default `web_search`/`web_fetch` on
  (Exa anonymous).
- **Chats.** Each chat runs its own reply and keeps its approvals. Delete refuses chats with a
  live run, active compaction or pending effects, then cleans the run journals. `No workspace`
  chats get private `<userData>/chat-folders/<slug>` folders and one `"Chats"` group; legacy
  folderless `default` workspaces migrate at startup.
- **Peers, subagents, browser, Computer Use & artifacts (v0.4).** `peer_storage.rs` persists
  `paired-hosts.json` and `peer-pending-requests.json` (`0600`, atomic writes) encrypted through
  Electron-compatible Safe Storage (importing and removing legacy plaintext dev files on first
  load). Subagents run through `aiden-subagents` (v2 run store, foreground supervisor, background
  coordinator, QuickJS workflow sandbox, ACP harnesses, panel and helper chat). The browser sidecar
  (`Aiden Browser Engine.app`) starts only on explicit use, with Keychain-backed cookie encryption
  on lasting profiles (mock key in tests).
- **Bots, Bot computers, Speech/Read Aloud, Live voice, Simulators & Webhooks (v0.5).**
  - **Bots:** `src/bots/` mounts the real durable Bot harness (sessions in Pi Durable's own
    SQLite format, streaming partials via `generate_streaming`, OpenRouter attribution
    stripping), shared `BotMutationGate` and `LegacyChatWorkHost`, Keychain/Secret Service
    capability anchor (isolated from e2e via `EnvSnapshot`), isolated per-Bot browser workspaces
    behind `AidenBrowserBotService::with_live_browser` (`hold_and_watch` across navigations, masked
    snapshots, ordinary-agent refusal), routine event watches & Composio probe,
    Remote Bots routes, Onboarding first-Bot flow, and per-display Bot Bubbles
    overlay windows (`rune::open_window`, display-scoped access enforcement, headless-safe in tests).
  - **Bots on paired devices:** pairing grants a phone or Mac `bot:read` and `bot:write` where this
    computer has Bots (`HostBots` in `aiden-remote-server`); elsewhere saved Bot grants are dropped on load.
    The Bots list follows paired computers as they connect, go away or send news (`sidebar::refresh_remote`).
  - **Bot computers:** `src/bot_computers.rs` follows `main/services/host-platform-capabilities.ts`
    (Linux VMs, on Apple silicon Macs only), enforces manual-only download/start rules, renders RFB/VNC
    live screen frames, and drives guests over SSH.
  - **Speech, Read Aloud & Live voice:** `src/tts.rs` and `src/dictation.rs` wire `aiden-tts`,
    `aiden-voice::local_speech::live`, Remote speech routes, and the half-hour on-device recording
    limit; `src/live.rs` wires `AssistantLiveController` with native `rune::Recorder` mic capture,
    `DisplayMediaStream` screen share, and Rune-tree window app-control (silent `LiveSeams` fakes in
    tests).
  - **Simulators & Devices:** `src/devices.rs` runs `DeviceService` (simctl/adb/hub, SSH hosts,
    peer devices, Android logcat & frontmost-app filter), `src/devices_3d.rs` software-rasterizes
    the 3D `PhoneViewer`/`DuoViewer` scenes through `ViewerRuntime`, and `src/devices_h264.rs`
    decodes H.264 via macOS VideoToolbox (MJPEG fallback off macOS).
  - **Webhooks:** `src/scheduled_handlers.rs` adds scheduled-task inbound webhooks and trigger-book
    routing.

## Known gaps

The master plan's Status and sections 8.3–8.9 list the deviations, and [docs/electron-cutover.md](../../docs/electron-cutover.md) tracks the v1.0 cutover gates; desktop-specific notes:

- **Goldens.** All 7 tested scenes have React references, captured at v0.75.0 (`inline-visuals` has no React story yet), and are green on macOS. Where a picture still differs from React's by edge smoothing or text placement, it must equal a picture a person looked at, in `tests/golden/accepted/<scene>/`, whose `accepted.json` names every difference. `AIDEN_UPDATE_GOLDENS=1` writes such pictures with empty reasons, and an empty reason fails the test. The Linux pictures are not captured at v0.75.0, so `rust-goldens-linux` stays report-only.
- **Platform & capability gating (plan §8.2, `host-platform-capabilities.ts`).** v0.3–v0.7 surfaces (Scheduled, Browser, Voice/Mic, Read Aloud, Live, Devices, Bots, Bot computers, Design mode / Studios, Images Studio behind `AIDEN_EXPERIMENTAL_CREATE_IMAGES`) are mounted subject to `hostPlatformCapabilities` (macOS and Linux only; Windows is unsupported for v1.0). `SettingsSection::ImageGeneration` is implemented in `aiden-feature-settings`, but `settings_capabilities_for` (`src/hosts/settings.rs`) currently omits it from `ported`, so the Settings page stays hidden regardless of `AIDEN_EXPERIMENTAL_CREATE_IMAGES`.
- **Profile singleton lock.** `aiden-desktop` enforces both Chromium's `ProcessSingleton` (`SingletonLock`/`SingletonCookie`/`SingletonSocket`, `src/singleton/mod.rs`) and `aiden-rust.lock` (`ProfileLease`) so a second launch activates the running Electron or Rust instance (forwarding `aiden://` links) without concurrent writes; real packaged macOS/Linux interop verification remains tracked under Gate 3 in [docs/electron-cutover.md](../../docs/electron-cutover.md).
- **Provider failures.** The runtime attaches `providerFailure` to the terminal outcome and the
  saved reply keeps it, so a failed turn reloads as the TS failure card with the fixed TS copy.
- **Portable root README.** On first run, `aiden-config` writes the portable root's `README.md`
  as TS does; `WriteAllowlist` treats it as unknown, and
  `e2e_first_run_writes_stay_inside_the_desktop_allowlist` names it as its only exception.
- **Window state.** Size and maximized state round-trip through `main-window-state.json`; stored
  x/y and `fullScreen` are kept but not read (no Rune window-position or full-screen query at the
  pinned revision).
- **Approvals.** A legacy `{permission: 'full'}` workspace uses `legacyAccessOf 'full'`; other
  workspaces with no explicit approval mode keep the legacy Ask card (stricter than TS). Auto mode
  runs the classifier judge and the rules page applies before it (`approval-rules.json` and
  `tool-approval-rules.json` are both in `WriteAllowlist::desktop()`). Narrowing a Full workspace to
  Ask does not cancel its in-flight turns.
- **Analytics & crash capture.** Non-distribution builds use `NoopTransport` and embed no PostHog
  key; the `PostHogTransport` in `aiden-analytics` activates only with the `distribution` feature
  against the fixed US host and event registry. Local crash capture records Rust panics only as
  `0600` local JSON `.dmp` files under `userData/Crashpad` (plan §8.9).
- **Quick Chat** opens on the primary display (the pinned Rune has no pointer-position API).
- **Shortcuts.** Recording a new shortcut does not pause global shortcuts.
