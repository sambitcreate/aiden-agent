# aiden-desktop

The Aiden desktop app on Rune (v0.4 peers and delegation: plan section 10). The library holds the app; `src/main.rs` is a thin binary.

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
| `src/turns/{extensions,btw,skills,fork,goals,interrupted,recovery}.rs` | per-turn extensions (`ask_user_question`, todo, advisor, `display_image`, `AGENTS.md` refresher), `/btw`, the Skills host, fork / Edit in fork / Duplicate chat, keep-going goals, interrupted-reply Resume, chat-transition recovery |
| `src/hosts/{mcp_controls,web_search}.rs`, `src/limits_settings.rs` | Settings → Connectors (`McpManager`, field secrets as `mcp-fields:<id>` key-store items), Web Search / Web Pages, Context & Limits |
| `src/remote_access.rs`, `src/remote_api.rs` | desktop-hosted Remote: `RemoteAccessService` (starts only when `aiden-remote-v1.json` says `enabled: true`), and the phone's `RemoteApi` over the desktop's own generation service |
| `src/terminal.rs`, `src/environment_ui.rs`, `src/quick_view.rs`, `src/workspace_intake.rs`, `src/workspace_folder.rs` | terminal drawer, Environment surface (Quick View, Files, branch picker), workspace intake (inspect, create folder, explicit clone), missing-folder notice |
| `src/dock_badge.rs`, `src/read_marks.rs` | Inbox state and triage writes (`chat-triage.json`), Dock badge (packaged builds only) and Dock icon, read markers (`chat-read-markers.json`) |
| `src/quick_chat/` | Quick Chat: its own Rune window (`window.rs`), floating chat state and view, the global shortcut and the bridge to the main window's chat store and turn runner |
| `src/chat_copy_export.rs`, `src/chat_application.rs` | copy, Export…, Duplicate, the `/fork` picker and Fork with summary dialog; `ChatApplicationService` over the desktop stores (delete, rename, promote) |
| `src/hosts/approval_rules.rs`, `src/hosts/web_search_existing_auth.rs` | Settings → Approvals rules page over `approval-rules.json`; Web Search existing-provider-auth binding |
| `src/turns/{titles,fork_summary}.rs` | chat titles (`ChatTitleService`) and fork summaries (`ForkSummaryService`, also used by the desktop-hosted Remote) |
| `src/command_palette.rs`, `src/app_controls.rs`, `src/credential_snapshot.rs`, `src/diagnostics.rs`, `src/ui_state.rs` | `⌘K` palette, app-control tools, `PortableCredentialSnapshot` listener (skills/MCP/provider saves run through `mutate_and_sync`), local diagnostics journal, `rust-ui-state.json` |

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
  launch. No bundled `models.dev` snapshot; ambient env keys cover `openai`/`anthropic`/`google`.
  `agentSlider` persists in portable `config.json`.
- **Turns.** Starts follow TS `ChatTurnAdmission` → first-message commit →
  `startGenerationAndMaybeTitle`, with `rust-runs/` `EffectStore` + session journals and workspace
  memory facts in the prompt. Busy chats support Queue (pause/resume, queued editor, reorder,
  queued image follow-ups) and Steer (`ChatRunInputAdmission`, async start-race retry, busy-pill
  hold-drag). `"Responding…"` shows only while text deltas arrive within 2000 ms, else `"Thinking"`.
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

## Known gaps

The master plan's Status and sections 8.3/8.4 list the deviations; desktop-specific notes:

- **Goldens.** Every scene has a React reference (`PIXEL_REFERENCE_PENDING` is empty). Trees pass
  for 5 of 7 scenes (`streaming` and `approval-pending`: the React story shows a detached run,
  the scene a live turn); pixels fail on transcript layout and the residual classes in plan 8.3.
- **Hidden on purpose, never stubbed (plan 8.2, `v01-hidden.mjs`):** Scheduled, the Profile
  button and the Device connections popover in the sidebar; Browser (v0.4) in the top bar; Read
  aloud (v0.5); Mic and Live in the composer (v0.3/v0.5); slash commands beyond
  `V0_1_ACTIVE_COMMANDS`.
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
  runs the classifier judge and the rules page applies before it. `approval-rules.json` is not yet
  in `WriteAllowlist::desktop()` (plan Status, "Resume here"). Narrowing a Full workspace to Ask does not cancel its
  in-flight turns.
- **Analytics.** Consent only, Noop transport (PostHog is v0.3), so approval-card events are not
  sent.
- **Quick Chat** opens on the primary display (the pinned Rune has no pointer-position API).
- **Shortcuts.** Recording a new shortcut does not pause global shortcuts (dev gate only in v0.2).
