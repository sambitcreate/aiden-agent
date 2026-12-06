# aiden-desktop

The Aiden desktop app on Rune (v0.1). The library holds the app; `src/main.rs` is a thin binary.

- `App::new(paths, env)` and `view::view` build the app. `aiden-e2e`'s `AppHarness` hosts them in-process on a plain Rune runtime, and the binary opens the window.
- The window opens at the size saved in `main-window-state.json` (else 1280x800, with a minimum of 390x456) and restores maximized. On macOS it uses an inset, title-less bar with the traffic lights at (14, 20). On macOS the app keeps running when its last window closes, and reopening it shows the window again.
- `--version` prints the crate version. `--profile-dir <dir>` puts userData, the portable root and home under `<dir>`, which tests and offscreen renders use.
- Rune's headless flags render without a window, for example `--scene <name> --snap <png> --tree <json> --theme light|dark --settle --frames N`.
  - The scenes are in `src/scenes.rs`: first-launch, chat-history, streaming, approval-pending, workspace-picker, settings-appearance and onboarding.
- In debug builds, `src/write_guard.rs` asserts that every profile path the app writes is one `WriteAllowlist::desktop()` grants.

## Module layout

The library is split along the wave-2 ownership seams:

| Path | What it holds |
| --- | --- |
| `src/app.rs` | `App`, `Services`, `App::new`/`start`/`sync`/`poll`, navigation, and `UiEvent` dispatch |
| `src/turns/mod.rs` | `TurnsState` (live replies, busy mode, turn errors) and the turn methods: `ChatTurnAdmission` / `generation::start` send path, start, stop, busy, decide, compaction, generation events, finish |
| `src/turns/queue.rs` | per-chat message queue, queued image follow-ups, Steer admission + async start-race retry, compaction hold, queued editor, and `ImageAttachRegistry` |
| `src/turns/generation.rs` | the generation bridge: `aiden-providers::runtime` + `generation_runtime`, prompt assembly with memory, approval policy, `rust-runs/` `EffectStore` + session journals, and the event channel |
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

`UiEvent` is split by owner: `Turns(turns::Event)`, `Providers(providers::Event)` and
`App(AppEvent)`, routed by `App::apply_event` to `turns::apply_event` and `providers::apply_event`.

## Tests

| Suite | Where | What |
| --- | --- | --- |
| parity | `tests/parity/` | 1:1 ports of the TS unit and view tests, each with `//! port-of:` and `/// ts:` |
| e2e | `tests/e2e/` | 1:1 ports of `tests/e2e/*.spec.ts` on `aiden-e2e`, plus rust-only acceptance flows in `desktop_flows.rs` |
| golden | `tests/golden/` | full-screen snapshot goldens (Rust-blessed trees; pixel parity pending, see below) |

`tests/e2e/accessibility.rs` keeps accessibility-tree goldens in `rust/parity/reference/desktop/a11y/`. A missing golden fails the test; `AIDEN_BLESS_GOLDENS=1` writes or rewrites them, as it does for the scene goldens.

Run the suites with these commands:

```sh
cargo xtask test --profile ci -p aiden-desktop -p aiden-e2e
cargo xtask test --profile e2e -p aiden-desktop
cargo xtask test --profile golden -p aiden-desktop   # macOS
apps/aiden-desktop/scripts/smoke.sh                  # builds, then renders every scene offscreen
```

The ledger rows are in `rust/parity/entries/desktop.json`. Partial entries list their excluded cases, each with a milestone and a reason.

## Known v0.1 gaps

- **Pixel parity.** No desktop scene has a React `reference.png` yet: the full-window stories in `rust/tools/reference-shots/stories/desktop/` and story capture in `reference-shots` are owed. Until then the scene goldens only compare the Rust render with its own blessed tree. `tests/golden/main.rs` lists every scene in `PIXEL_REFERENCE_PENDING`, so an unlisted scene without a reference fails. The chat column width (640 at 1280x800) is asserted against the Electron measurement in `e2e_draft_with_a_ready_provider_shows_the_headline_on_the_chat_column`.

- **Provider failures.** The runtime attaches `providerFailure` to the terminal outcome, and the saved reply keeps it, so a failed turn reloads as the TS failure card. The turn error shows the fixed TS copy, never the provider's response body.
- **Visible UX differences from the Electron app.** Each is hidden on purpose, never stubbed (plan 8.2):
  - Sidebar: no Scheduled row (v0.3), no Profile button and no Device connections button (Remote in the desktop app is v0.2). Holding Command (Ctrl off macOS) reveals `⌘1–9` shortcut badges after 500 ms.
  - Composer: no Mic button, and no Live button in place of Send on an empty draft (voice and Live are v0.3 and v0.5). Send is shown disabled instead.
  - Chat top bar: Open in editor (`core::external_editors` + the `Choose editor` menu), the title menu (`title_reveal` on auto-titles), and the workspace chip (plus `"New agent"` / `"Workspace <name>"` on `Route::Home`) are present. Only the v0.2 workspace tool strip (`Terminal`, `Files`, `Browser`, `Device`, and `⋯ More`) is hidden in v0.1.
  - Workspace picker: no "Clone repository…" row (git mutations, v0.3).
  - Transcript: when a chat has content, `view.rs` passes both `chat_shell_with_top_bar`'s header and the composer dock into `aiden_feature_transcript::view_with_chrome` (`TranscriptChrome { toolbar: Some(top_bar), footer: Some(...) }`), so the conversation scrollport runs under both overlays with measured heights and the jump button centred on the chat column (`chrome_insets`). Both Space and Enter trigger `'Load image'` (`.press_on_return()`).
  - Live tool steps: `turns/mod.rs` and `hosts/transcript.rs::live_timeline` consume `GenerationEventBody::Timeline` + `LiveReplyStream` (including `ToolcallStart`/`ToolcallDelta` partial snapshots), so running turns render live Reasoning and tool-step rows; `"Responding…"` shows only while text deltas arrive within `TEXT_STREAMING_IDLE_MS` (2000 ms), else `"Thinking"`, and `tool_activity` derives from `latest_active_agent_step` of the live timeline.
- **Portable root README.** On first run, `aiden-config` writes the portable root's `README.md`, as the TS app does. `WriteAllowlist` classifies that file as an unknown profile file, and `e2e_first_run_writes_stay_inside_the_desktop_allowlist` names it as its only exception.
- **Window state & menus.** The saved size and maximized state are restored and written back to `main-window-state.json` on resize/maximize (debounced) and close, keeping any stored normal-size bounds when maximized, any stored x/y position (Rune at the pinned revision reports no window position), and any stored `fullScreen` flag (no `Tx` full-screen query at the pinned revision). Linux keeps the desktop's own frame for both title-bar preferences; the application popup menu model (`menu::open_popup`) and `on_popup_menu` (`rune_kit::Menu::from_popup_menu`) plus `window_controls`' `app:window:*` handler are wired, while the Linux in-window trigger waits on the v0.2 Aiden-drawn Linux frame (`D23`). Drafts' worktree git mode waits on v0.3 managed worktrees. `Command+/` opens the `"Keyboard shortcuts"` modal over `aiden_keymap::built_in_keys::v0_1_built_in_keys()`.
- **Chats and routes.** Each chat runs its own reply, and an approval stays with its chat. `SidebarHost::delete_chat` (`chat.delete` / row Delete) refuses chats with a live run, active compaction, or pending effects, deletes via `aiden_chats::ChatStore::remove`, and cleans `turns::{delete_chat_runtime, reconcile_runtime_chats}` (`EffectStore` + `CompactionSessionStore` journals); `aiden-shell::dialogs::commit_delete` clears `opener_present = false` and returns focus via `focus_return` when the deleted chat's row opened the dialog. `/design` and studio paths (none ship in v0.1) redirect home.
- **Providers, keys & catalogs.** API keys persist through `ProviderKeyStore` (macOS Keychain / Linux Secret Service with item creation; tests inject `MemoryKeyring`), `Update model catalogs` performs the manual `models.dev` refresh, `PiCatalogRefresher` runs the pinned `pi.dev` overlay refresher at launch, `agentSlider` persists in portable `config.json` with `agentSlider.previous/next` registered, and usage-data consent persists in `settings.json` (the M2 `"What's sent"` sheet is omitted in v0.1). Rust ships no bundled `models.dev` snapshot, and ambient env keys cover `openai`/`anthropic`/`google`.
- **Queue & Steer.** Busy chats support both Queue (with pause/resume, queued-row editor, reordering, and queued image follow-ups) and Steer (through `ChatRunInputAdmission` with async start-race retry and busy-pill hold-drag / chevron menu). Turn starts follow TS `ChatTurnAdmission` -> first-message commit -> `startGenerationAndMaybeTitle` handoff, with `rust-runs/` `EffectStore` + session journals and workspace memory facts in prompts.
- **No workspace chats & Appearance.** `No workspace` chats each allocate a private folder under `<userData>/chat-folders/<slug>`, share one `"Chats"` sidebar group, recreate missing folders on send, clean up on delete, and migrate legacy folderless `default` workspaces on startup. Appearance wires theme tiles, sidebar workspace path formatting, chat width (`chat_max_width` across empty state, composer dock, and populated transcript), composer context usage meter, and v0.1 chat-detail selects.
- **Usage limits & approvals.** Both `spending.json` and `usage-limits.json` are loaded, persisted, and enforced at turn admission (`LimitsPort`; usage-limit exhaustion refuses upfront rather than waiting), and per-response `UsageRequestRecord` entries write into `usage.json` in TS format. Fresh profiles default `web_search`/`web_fetch` on (Exa anonymous; legacy Exa-key route not ported). A legacy `{permission: 'full'}` workspace (`Never` + `Shell`/`Files` grants) uses `legacyAccessOf 'full'`; other workspaces with no explicit approval mode keep the legacy Ask card with exact-action scopes (`turns/tools.rs`, stricter than TS; Auto judge and `'Allow in this workspace'` Mac grants are not in this build).
- **Not in v0.1:**
  - analytics transport (Noop — consent only, no network telemetry)
  - Remote UI in desktop (`aiden-server` serves the phone core loop)
  - side questions, Skills, Bots, Voice/Live, Command+K palette, Inbox, Find in chat, worktrees UI
