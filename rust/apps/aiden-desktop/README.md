# aiden-desktop

The Aiden desktop app on Rune (v0.1). The library holds the app; `src/main.rs` is a thin binary.

- `App::new(paths, env)` and `view::view` build the app. `aiden-e2e`'s `AppHarness` hosts them in-process on a plain Rune runtime, and the binary opens the window.
- The window opens at the size saved in `main-window-state.json` (else 1280x800, with a minimum of 390x456) and restores maximized. On macOS it uses an inset, title-less bar with the traffic lights at (14, 20). On macOS the app keeps running when its last window closes, and reopening it shows the window again.
- `--version` prints the crate version. `--profile-dir <dir>` puts userData, the portable root and home under `<dir>`, which tests and offscreen renders use.
- Rune's headless flags render without a window, for example `--scene <name> --snap <png> --tree <json> --theme light|dark --settle --frames N`.
  - The scenes are in `src/scenes.rs`: first-launch, chat-history, streaming, approval-pending, workspace-picker, settings-appearance and onboarding.
- In debug builds, `src/write_guard.rs` asserts that every profile path the app writes is one `WriteAllowlist::desktop()` grants.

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
- **Ported cores not yet wired.** `core::native_ipc`, `core::shortcut_registration`, `core::shortcut_transaction` and `core::transcript_images` pass their parity tests, but the app does not call them yet. Their ledger rows are partial.
- **Shortcuts while typing.** Electron's native menu fires New Chat (Cmd+N) and Settings (Cmd+,) even from a text field. Rust has no native menu yet, so these shortcuts do nothing while the composer has focus.

- **Provider failures.** The runtime attaches `providerFailure` to the terminal outcome, and the saved reply keeps it, so a failed turn reloads as the TS failure card. The turn error shows the fixed TS copy, never the provider's response body.
- **Visible UX differences from the Electron app.** Each is hidden on purpose, never stubbed (plan 8.2):
  - Sidebar: no Scheduled row (v0.3), no Profile button and no Device connections button (Remote in the desktop app is v0.2).
  - Composer: no Mic button, and no Live button in place of Send on an empty draft (voice and Live are v0.3 and v0.5). Send is shown disabled instead.
  - Chat top bar: no right-side actions (Open in editor, the more menu, the environment panel toggle). Only the title menu and the workspace chip are present.
  - Workspace picker: no "Clone repository…" row (git mutations, v0.3).
  - Transcript: the conversation scrollport has the 14px edge fade, but it ends at the top bar and the composer instead of running under them.
  - Live tool steps: the desktop does not consume `chat:timeline` events yet, so a running turn shows its text and approval card without the tool-step rows. Once the turn ends, the saved reply's timeline renders them. The `approval-pending` scene therefore shows no Run command row.
- **Portable root README.** On first run, `aiden-config` writes the portable root's `README.md`, as the TS app does. `WriteAllowlist` classifies that file as an unknown profile file, and `e2e_first_run_writes_stay_inside_the_desktop_allowlist` names it as its only exception.
- **Window state.** The saved size and maximized state are restored but never written back: Rune at the pinned revision reports no window position. Linux keeps the desktop's own frame for both title-bar preferences.
- **Chats and routes.** Each chat runs its own reply, and an approval stays with its chat. `/design` and studio paths (none ship in v0.1) redirect home.
- **Usage limits.** Provider usage-limit waits (`usage-limits.json`) are not gated. Spending limits are gated.
- **Not in v0.1:**
  - transcript image loading
  - keyed providers: Settings → Providers cannot store an API key. Saving one fails with an error instead of reporting success and dropping the key.
  - model catalog refresh
  - the `web_fetch` and `web_search` tools
  - models.dev catalogs
  - analytics (Noop)
  - deleting chats
  - Remote
  - the Agent Slider
  - side questions
  - Steer (a busy chat queues the message for both Queue and Steer, and the queue sends after the reply finishes)
  - compaction
