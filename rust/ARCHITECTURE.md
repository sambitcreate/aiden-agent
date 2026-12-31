# Aiden Rust/Rune architecture

The Rust port of the Aiden desktop app and server: a Rust backend and a Rune (GPU-native Rust UI)
front end with the same UX as the Electron app. The master plan is
[docs/plans/rust-rune-port-plan.md](../docs/plans/rust-rune-port-plan.md); the per-area specs
live in [docs/plans/rust-rune-port/](../docs/plans/rust-rune-port/). This file records the
shape of the workspace as built; where it and the plan differ, the plan's decision log says why.

## Tiers

```text
rust/
  Cargo.toml              every member and workspace dependency (scaffold-owned)
  rust-toolchain.toml     1.99.1 + clippy + rustfmt
  clippy.toml             disallowed methods and types
  .config/nextest.toml    profiles: default, ci, e2e, golden, manual
  crates/                 Tier 3: headless libraries and the Rune UI foundation
  features/               Tier 2: Rune feature crates, no cross-feature dependencies
  apps/                   Tier 4: aiden-desktop, aiden-server, aiden-sink
  xtask/                  aiden-xtask: parity ledger, test runner, arch-check, ci
  parity/                 tests.json, tests.schema.json, entries/<shard>.json, fixtures/
  tools/ts-fixtures/      Node .mjs generators of byte goldens (read-only over the TS app)
```

`cargo xtask arch-check` enforces the rules below (`xtask/src/arch.rs`):

1. **Headless crates** (`crates/`, no Rune dependency) carry `#![forbid(unsafe_code)]` and never
   depend on a Rune crate or a feature crate. A `crates/` crate that depends on Rune must be a
   declared foundation crate.
2. **Rune foundation crates** follow one acyclic order: `aiden-icons` < `aiden-ui` <
   {`aiden-markdown`, `aiden-shell`}; `aiden-kernel` depends on no other foundation crate;
   `aiden-rune-test` (dev) may depend on `aiden-ui`.
3. **Feature crates** (`features/*`) depend on crates only, never on another feature. Helpers,
   steps and builders that name no Rune callback take `&dyn XHost` / `&mut dyn XHost`, so they
   compile once, in the feature crate. Only functions that build `El` callbacks or read a `Cx<H>`
   are generic (`pub fn view<H: XHost + 'static>(host: &H, cx: &Cx<H>) -> El`), and a callback
   is one line that hands the host to a step (`|host: &mut H, tx: &mut Tx| save(host, tx)`).
   Text-field accessors and steps the app gives Rune by name stay generic.
   New code follows this; `settings`, `transcript` and `composer` are converted, and the other
   features still have generic helpers to convert when they are next changed.
4. **Apps** depend on anything. Only apps start runtimes, read the process environment and touch
   the real clock (through `aiden-core::Clock`).
5. **One Rune git rev** across the workspace (checked against `Cargo.lock`). No
   `std::env::set_var`/`remove_var` anywhere.
6. **Dev-only crates** (`aiden-testkit`, `aiden-agent-testkit`, `aiden-fake-provider`,
   `aiden-rune-test`, `aiden-e2e`) appear only in `[dev-dependencies]`.
7. `#[allow(clippy::disallowed_methods)]` appears only in the allowlisted files: `aiden-core`'s
   `clock.rs` and `env.rs`, and `aiden-net-trust`'s `lib.rs` (a verbatim timing log).

## Host-trait pattern

A feature never reaches into another feature or into an app. It declares what it needs as an
object-safe host trait (`trait ComposerHost { fn send(&self, ...); ... }`) and its machine is
`fn step(&mut State, Event, &dyn ComposerHost) -> Effects`. `aiden-desktop` implements every
host over the kernel and composes features through slots and page registries (the composer
showing the approval card, Settings hosting the Providers page). Harness tests mount a fake
state type that implements the host through a `fn` item. No headless public API mentions a
Rune type (`Tx`, `Cx`, `El`); host methods that need `&mut Tx` live in the feature crate.

`cargo xtask new-feature <id>` scaffolds a feature crate in this shape and adds it to the
workspace manifest.

## Programs and listeners

Shipped code starts every program, and makes every listener, socket pair and pipe, under
`aiden_core::spawn_lock`; its module text says what hangs otherwise. A call the window waits for goes
through `run_bounded_command` or `bounded_output`, which have a time limit. `xtask hygiene` refuses
other starts and listeners.

## Kernel state

New window state does not add a field to `struct App` (`xtask hygiene` holds its field count to a
down-only ceiling). A desktop module declares an `aiden_kernel::Feature<App>` and lists it in
`apps/aiden-desktop/src/kernel_features/mod.rs`; `register` gives the kernel its parts:

- **Slots** (`kernel.slots`): a `static NAME: Slot<T>`. Reading one in a region records the read,
  and writing it rebuilds that region. `Slot::new_untracked_mut()` is for steady-state caches and
  poll bookkeeping: writing one rebuilds nothing, so a view must not depend on it.
- **Overlays** (`kernel.overlays`): an `OverlayRegistration` on a layer. `Kernel::open_with` and
  `close_with` change an overlay and its slot together. An overlay that hears its own Escape
  registers with `ignore_escape()`; the rest close through `KernelHost::escape_overlay`.
- **Stages** (`kernel.lifecycle`): a `fn(&mut App, &mut Tx) -> bool` in `Phase::Ingest`, `Derive`,
  `React` or `Persist`, with optional `after` edges. `poll` runs them once per pass.

`KernelBuilder::build` resolves overlays and stages and returns a `KernelError` for a conflict, an
unknown name or a cycle; it never panics. The kernel lives inside `App`, so code that needs both
goes through `KernelHost`, which copies the handler out before calling it.

## Runtime model

- The Rune UI thread owns all view state. `AppSpec::setup` starts one multi-thread tokio
  runtime on a named background thread for the agent and providers; nothing tokio crosses into
  feature crates.
- UI to agent: `AgentCommand` over a tokio mpsc. Agent to UI: `GenerationEvent` over std mpsc
  plus `rune::Waker`. Cancellation is a `CancellationToken` per run.
- Outbound HTTP has one stack: `ureq` agents from `aiden-net-trust` on worker threads. `hyper`
  and `tokio-rustls` serve only the Remote server (`aiden-server`).
- Every feature is an explicit machine (`enum State`, `enum Event`, `step`); no hidden state in
  view closures. Time and ids come from `aiden-core` seams (`Clock`, `IdSource`, `EnvSnapshot`).

### Quitting

`Drop for App` runs main's quit steps in order (`kernel_features/teardown.rs`), then
`apps/aiden-desktop/src/quit/mod.rs` takes the services apart, last of all: it ends the background
runtime, unties the parts that hold each other, closes the SQLite stores and stops the worker
threads. Rules that keep a closed app from leaving anything open:

- A service that is given a part built after it, which reaches back to it, holds that part in a
  `quit::LateSlot` or a `Weak`, never in a `OnceLock`, and the slot is cleared in `quit::release`.
- A finished turn keeps nothing alive: a tool that needs its own turn's harness holds a
  `WeakRuntimeHarness`, and a helper's tools and listener reach its session through a slot that its
  run empties when it ends.
- A Bot's tool registry owns the extension installed in it, so the extension and the execution
  service hold the registry and the conversation weakly.
- Dropping an unsubscribe closure does not unsubscribe; whoever keeps one calls it.
- A listener that uses the service it listens to holds it weakly, and a process-wide table holds
  parts of an app weakly: neither may be the last thing that keeps a closed app's services.
- A card waiting for an answer and the window that shows it hold each other, so closing the app
  invalidates its window owner.
- `quit::release` also runs after a crash in tests, where no service was shut down first, so it may
  not rely on the quit steps before it or on an entered tokio runtime.
- A socket's handlers hold the socket weakly, and closing it drops its stream: `shutdown()` alone
  keeps the descriptor.
- What a helper reports is queued for the run store when it is published, not when the window
  handles the event, because a closing app handles no more events.
- Every wait in the quit has main's budget (`main/shutdown-budgets.ts`). Work that can hang in a file
  or a lock runs on its own thread, which is left behind when the budget is spent. The last subagent
  flush and the store's close share one 3 s budget. The hard ceiling adds up every step, the release
  (8 s) and 5 s of slack, so a new wait belongs in a step's budget or in `quit::RELEASE_BUDGET`.
- A kept `tokio::runtime::Handle` keeps that runtime's kqueue and socket descriptors open after the
  runtime itself is dropped.

macOS cannot start a process once a descriptor number passes `OPEN_MAX` (10,240), whatever
`ulimit -n` says, so a leak shows up as "Bad file descriptor" in an unrelated place. The `open_files`
end-to-end tests count descriptors and threads over many launches.

macOS starts a Finder app with a soft limit of 256 open files. `aiden_core::raise_open_file_limit()`
is the first line of `main` in `aiden-desktop` and `aiden-server` (`serve` and `run`): it raises the
soft limit to 65,536 or the hard limit, whichever is lower. Programs Aiden starts inherit it, as the
children of Electron and the CLI inherit the limit Node raises. It gives room; it does not hide a leak.

### One rustls provider: ring

`rustls`, `tokio-rustls` and `rcgen` are declared with `default-features = false` plus their
`ring` feature, and `ureq` with `rustls` only, so `aws-lc-rs` is never linked
(`cargo tree -i aws-lc-rs` finds nothing). `aiden-net-trust` builds every client config with
`ClientConfig::builder_with_provider(ring::default_provider().into())`, so no code path depends
on a process-default provider. rustls 0.23.48 deprecated the ring constructor (it has no
post-quantum key exchange); the deprecation is accepted at that one call site with a reason,
until the workspace may link aws-lc-rs.

### Network and privacy

AGENTS.md's rules apply unchanged: models.dev, image catalogs, harness runtimes, Bot computers
and restore images are manual-only with fixed endpoints; the pi.dev model overlay is the one
launch-time refresh; analytics go only through the event registry to the fixed PostHog host and
never carry chats, prompts, files, paths, credentials or free text. Tests use loopback servers
only.

## Crates

Owner is the build package (master plan section 9) that writes the crate in v0.1. Every member
exists from the scaffold on with its final dependency list; until its owner lands, a stub's
`lib.rs` holds only its module doc.

| Crate | Path | Kind | Owner |
| --- | --- | --- | --- |
| `aiden-core` | crates/aiden-core | headless | scaffold |
| `aiden-shared` | crates/aiden-shared | headless | scaffold |
| `aiden-json` | crates/aiden-json | headless | scaffold |
| `aiden-protocol` | crates/aiden-protocol | headless | scaffold |
| `aiden-net-trust` | crates/aiden-net-trust | headless | scaffold |
| `aiden-testkit` | crates/aiden-testkit | dev | scaffold |
| `aiden-fs` | crates/aiden-fs | headless | w1-storage |
| `aiden-profile` | crates/aiden-profile | headless | w1-storage |
| `aiden-config` | crates/aiden-config | headless | w1-storage |
| `aiden-chats` | crates/aiden-chats | headless | w1-storage |
| `aiden-memory` | crates/aiden-memory | headless | w1-storage |
| `aiden-secrets` | crates/aiden-secrets | headless | w1-provider-protocol |
| `aiden-pi-ai` | crates/aiden-pi-ai | headless | w1-provider-protocol |
| `aiden-provider-prefs` | crates/aiden-provider-prefs | headless | w1-provider-protocol |
| `aiden-fake-provider` | crates/aiden-fake-provider | dev | w1-provider-protocol |
| `aiden-theme` | crates/aiden-theme | headless | w1-design |
| `aiden-icons` | crates/aiden-icons | Rune | w1-design |
| `aiden-ui` | crates/aiden-ui | Rune | w1-design |
| `aiden-rune-test` | crates/aiden-rune-test | dev | w1-design |
| `aiden-keymap` | crates/aiden-keymap | headless | w1-shell-core |
| `aiden-shell-core` | crates/aiden-shell-core | headless | w1-shell-core |
| `aiden-kernel` | crates/aiden-kernel | Rune | w1-shell-core |
| `aiden-transcript-core` | crates/aiden-transcript-core | headless | w1-transcript-core |
| `aiden-composer-core` | crates/aiden-composer-core | headless | w1-transcript-core |
| `aiden-pdf` | crates/aiden-pdf | headless | V75-PDF-ATTACH |
| `aiden-slash` | crates/aiden-slash | headless | w1-transcript-core |
| `aiden-app-proposals` | crates/aiden-app-proposals | headless | P1-APP-PROPOSALS-B18 |
| `aiden-approvals` | crates/aiden-approvals | headless | w1-approvals-tools |
| `aiden-tools` | crates/aiden-tools | headless | w1-approvals-tools |
| `aiden-web` | crates/aiden-web | headless | w1-approvals-tools |
| `aiden-git` | crates/aiden-git | headless | w1-integrations |
| `aiden-analytics` | crates/aiden-analytics | headless | w1-integrations |
| `aiden-updater` | crates/aiden-updater | headless | w1-integrations |
| `aiden-remote-proto` | crates/aiden-remote-proto | headless | w1-remote-foundation |
| `aiden-remote-crypto` | crates/aiden-remote-crypto | headless | w1-remote-foundation |
| `aiden-remote-tls` | crates/aiden-remote-tls | headless | w1-remote-foundation |
| `aiden-generation-core` | crates/aiden-generation-core | headless | w1-generation-core |
| `aiden-providers` | crates/aiden-providers | headless | w2-providers |
| `aiden-limits` | crates/aiden-limits | headless | w2-providers |
| `aiden-agent-core` | crates/aiden-agent-core | headless | w2-agent (pass A) |
| `aiden-agent-runtime` | crates/aiden-agent-runtime | headless | w2-agent (pass A) |
| `aiden-compaction` | crates/aiden-compaction | headless | w2-agent (pass A) |
| `aiden-chat-orchestration` | crates/aiden-chat-orchestration | headless | w2-agent (pass B) |
| `aiden-agent-testkit` | crates/aiden-agent-testkit | dev | w2-agent (pass A) |
| `aiden-shell` | crates/aiden-shell | Rune | w2-shell-view |
| `aiden-markdown` | crates/aiden-markdown | Rune | w2-transcript-view |
| `aiden-remote-host` | crates/aiden-remote-host | headless | w2-remote-host |
| `aiden-remote-server` | crates/aiden-remote-server | headless | w3-server |
| `aiden-feature-transcript` | features/transcript | Rune | w2-transcript-view |
| `aiden-feature-composer` | features/composer | Rune | w2-composer-view |
| `aiden-feature-approvals` | features/approvals | Rune | w2-composer-view |
| `aiden-settings-core` | crates/aiden-settings-core | headless | w2-settings |
| `aiden-settings-service` | crates/aiden-settings-service | headless | w2-settings |
| `aiden-feature-settings` | features/settings | Rune | w2-settings |
| `aiden-feature-onboarding` | features/onboarding | Rune | w2-settings |
| `aiden-feature-models` | features/models | Rune | w2-models-ui |
| `aiden-feature-providers` | features/providers | Rune | w2-models-ui |
| `aiden-image-generation` | crates/aiden-image-generation | headless | V7-1 |
| `aiden-create-images` | crates/aiden-create-images | headless | V7-1 |
| `aiden-feature-images` | features/images | Rune | V7-2 |
| `aiden-e2e` | crates/aiden-e2e | dev | w3-desktop |
| `aiden-desktop` | apps/aiden-desktop | app | w3-desktop |
| `aiden-server` | apps/aiden-server | app | w3-server |
| `aiden-sink` | apps/aiden-sink | app | w1-design |
| `aiden-xtask` | xtask | tool | scaffold |

## Foundation crates (scaffold)

- **aiden-core**: `Clock`/`SystemClock`/`FakeClock`, `IdSource`, `Platform`,
  `HostCapabilities`, `HostIntegrations`, `Utf16Index`, `EnvSnapshot` (a values struct; apps
  build it from the process environment, everything else receives it) and `Opener`. The desktop app
  has two: `LaunchEnv::env_snapshot` holds only the names it reads itself (`launch::env_names`), and
  `LaunchEnv::program_env` the person's whole environment without Aiden's own credentials, for
  commands, terminals, Git, hooks, checks, jobs and device tools.
- **aiden-json**: JavaScript JSON semantics. `Value`/`Object` keep JavaScript's own-key order
  (array-index keys ascending, then insertion order); `JsString` keeps lone surrogates;
  `parse` matches `JSON.parse` (with a nesting bound), `to_string`/`to_string_pretty`/
  `to_string_indent` match `JSON.stringify` byte for byte; `js_to_fixed`, `js_round` and
  `js_number_to_string` match `toFixed`, `Math.round` and `String(n)`; plus bounded JSON,
  guards (`has_exact_keys`) and serde bridges (`from_value`, `to_value`, `json!`). The golden
  test `tests/golden/main.rs` compares all of it with Node output.
- **aiden-protocol**: wire types shared by storage, agent, transcript and remote:
  `ChatMessage`, `Attachment`, `ChatMeta`, `GenerationTimeline` v3, `AgentStep` and the chat
  message contract limits. Unknown keys are kept (`#[serde(flatten)] extra`); fields owned by
  later milestones stay `Value` until their owner types them.
- **aiden-shared**: the shared pure layer (below).
- **aiden-net-trust**: a copy of opencode-rune `crates/net-trust` (MIT, see
  [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)): ureq agent configs over the union of
  webpki and native roots, ring provider.
- **aiden-testkit**: `TempRoot`, `FakeClock`, seeded ids, `Recorder`, `FakeHttp`, a loopback
  HTTP server, a git repo fixture and `assert_json_eq`.

## Shared layer

Master plan D21: a function in `renderer/shared/*` or `main/shared/*` that more than one build
package needs is ported once into `aiden-shared` (or, for wire types, `aiden-protocol`), so no
package depends on another to reach it.

`rust/tools/ts-fixtures/foundation/import-graph.mjs` scans each package's v0.1 test files
(master plan Appendix A) and the modules they import, two relative-import hops deep, and lists
the shared modules reached by more than one package. On the TS baseline (`bdb4b26c6`) it reaches
241 shared modules from 20 packages; 167 are reached by two or more. The hubs:

| Shared module | Packages |
| --- | --- |
| `renderer/shared/ipc-*-contracts.ts` (chat/schedule, provider, settings/usage, workspace/git) | 16 |
| `renderer/shared/generation-timeline.ts` | 15 |
| `renderer/shared/bots.ts` | 14 |
| `renderer/shared/generation-thinking.ts` | 13 |
| `renderer/shared/browser-element-grab.ts` | 12 |
| `renderer/shared/ask-user-question.ts`, `keybindings.ts`, `subagent-runs.ts` | 11 |
| `main/shared/guards.ts`, `renderer/shared/agent-slider.ts`, `chat-copy-contract.ts`, `chat-input-source.ts`, `chat-metadata-update.ts` | 10 |

Most of those are type-only imports (IPC contracts, view-model interfaces) that each owner
types in its own crate or that `aiden-protocol` grows as packages land; the rule is about
*functions*. Rerun the scan with `node rust/tools/ts-fixtures/foundation/import-graph.mjs` (it
reads files only and imports no npm package, so it needs no `npm ci`).

### Ported (scaffold)

| Rust module | TS source |
| --- | --- |
| `aiden_json::guards` | `main/shared/guards.ts` |
| `aiden_json::bounded` | `main/services/bounded-json.ts` |
| `aiden_protocol::chat_message_contract` | `renderer/shared/chat-message-contract.ts` |
| `aiden_protocol::timeline` | the types and constants of `renderer/shared/generation-timeline.ts` |
| `aiden_shared::chat_row_state` | `renderer/shared/chat-row-state.ts` (`isFailedAssistantTurn`, read markers, unread) |
| `aiden_shared::window_chrome` | `renderer/shared/window-chrome.ts` (Linux title-bar preference) |
| `aiden_shared::attachment_contract` | `renderer/shared/attachment-contract.ts` (limits, slots, inline bytes, text body) |
| `aiden_shared::assistant_turn_stats` | `renderer/shared/assistant-turn-stats.ts` (parse, formatting, footer items) |
| `aiden_shared::tool_approval_preview` | `renderer/shared/tool-approval-preview.ts` |
| `aiden_shared::edit_hunks` | `normalizeEditHunks` of `main/services/coding-tool-edit.ts`, shared by the tool and its approval card |
| `aiden_shared::tool_approval_scope` | `renderer/shared/tool-approval-scope.ts` |
| `aiden_shared::provider_failure` | `renderer/shared/provider-failure.ts` and the classification and copy of `main/services/provider-failure.ts` (`parseProviderFailureV1`, `providerFailureFromLegacyPiMessage`, diagnostics) |
| `aiden_shared::generation_thinking` | `renderer/shared/generation-thinking.ts` |
| `aiden_shared::google_provider` | `migrateLegacyPiProviderId` and the Google id helpers of `renderer/shared/google-provider.ts` |
| `aiden_shared::skill_provenance` | `parseSkillProvenanceV1` and `SkillInvocationError` of `renderer/shared/slash-commands.ts` |
| `aiden_shared::built_in_skills` | `VISUAL_ROUTING_SKILL_LINE` of `main/services/visual-routing.ts` and the `load_tools` name, for the skill texts in aiden-artifacts, aiden-hooks and aiden-design-canvas |
| `aiden_shared::model_visibility` | `renderer/shared/model-visibility.ts` (normalize, hide/show, Hide all, reveal future models, remap); exceptions sort with `js::locale_compare` (ICU4X root collation, as Node's `localeCompare`) |
| `aiden_shared::bot_routine_thinking` | the thinking levels, labels and clamp of `renderer/shared/bot-routine-models.ts` |
| `aiden_shared::app_controls` | the card topics and panel parsing of `renderer/shared/app-controls.ts`; phones know fewer topics (`REMOTE_APP_CONTROL_TOPICS`), and a card of an unknown topic stays in the chat file. A reply keeps its own cards (`appPanels`) |
| `aiden_shared::app_destinations` | the places of `main/services/aiden-app-navigation.ts`, one list for `aiden_open`, Aiden Live and the window |
| `aiden_shared::js` | JavaScript helpers the ports share: UTF-16 length and slicing, `trim`, safe integers, truthiness, `locale_compare` |

### Deferred to their owners

These are on the D21 minimum list but carry enough behaviour that they are ported with their TS
test files by the owning package, which then moves them into `aiden-shared` if a second package
needs them. A builder that meets one before it lands takes the value as an input (D21) and
records it in the status file.

| Function | TS source | Owner |
| --- | --- | --- |
| `ask_user_question` parse and recap | `renderer/shared/ask-user-question.ts` | w1-transcript-core |
| `safeStoredAttachments` | `main/services/attachment-contract.ts` | w1-storage |
| Generation timeline parse and projection | `renderer/shared/generation-timeline.ts` | w1-generation-core (`aiden-generation-core`) |

## Tests and parity

- One integration target per crate, `tests/parity/main.rs`, with one module per ported TS file;
  each module starts `//! port-of: <ts path>` and each test has `/// ts: <exact TS title>`
  above its attribute. Playwright ports go in `tests/e2e/main.rs`, goldens in
  `tests/golden/main.rs`, opt-in suites in `tests/manual/main.rs`. Selection is by binary.
- The ledger (`parity/tests.json` plus `parity/entries/<shard>.json`) lists every TS test file
  of the baseline and the newer ones ported from v0.75.0: 2,059 entries (master plan Status). `cargo xtask parity
  check` validates it against the schema, the TS tree and the Rust `port-of`/`ts:` markers;
  `parity verify --junit` checks a run; `parity report` summarizes.
- Byte goldens generated from TS live in `parity/fixtures/<shard>/`, written by
  `tools/ts-fixtures/<shard>/*.mjs`. Each generator first runs `tools/ts-fixtures/lib/preflight.mjs`,
  which refuses to run when `node_modules` differs from `package-lock.json`.
- Story goldens (`aiden_rune_test::golden::assert_story`) compare against React captures from
  `tools/reference-shots/run.mjs --milestone <m>` (hide list: tests.md §3.6.1). The case rect is
  the captured element and every rect is relative to it; Rune text elements and rounded corners
  are masked automatically, and manifest `text` rects plus `masks` may hide at most 25% of the case
  (`MAX_MANIFEST_MASK_SHARE`). A story whose surface sits in a Radix portal outside `#root` sets
  `case.tree` (for example `"[role=dialog]"`) to scope the accessibility tree.

## Rune pin notes

- Rune is pinned at `4742921e0157d2570791a668f265fe8e48da3707` (`rune`, `rune-core`,
  `rune-headless`, and `rune-kit`, whose package is now `rune-kit-core`). Rune draws, shapes text, opens windows and
  serves accessibility with its own crates, so the workspace has no `[patch.crates-io]` block. Every
  rev stays equal; arch-check reads the lockfile.
- The workspace declares `rune` with `default-features = false` and names every feature Aiden relies
  on. At this pin a missing feature fails quietly (no blur, or an image that does not decode), so
  add one here before using what it gates. Members add features locally: `aiden-desktop` adds
  `native-file-dialog` (AppKit panels on macOS, the XDG desktop portal on Linux; used by
  `FileDialog::open_folder` for "Open folder as workspace…", D26), `hunspell`, `tooling`, and the
  per-platform `macos-media`, `gles` + `x11`, and `windows-media`; tests add `devtools`.
- Spellcheck (D28): macOS uses `NSSpellChecker` through Rune with no feature. Rune's `hunspell`
  feature is pure Rust (its own `rune-hunspell` crate, MIT) reading the installed system
  dictionaries on Linux; it needs no system libhunspell, so it is enabled and Linux spellcheck is
  not a deviation.
- `aiden-secrets` uses zbus 5.19 (Rune now carries its own D-Bus client, `rune-dbus`) for the
  Secret Service and KWallet (D25).
- `rune::Color` holds linear channels and `Color::mix` interpolates those, while the window (as
  Chromium does) blends translucent fills in sRGB. Mix with `aiden_ui::pal::css_mix` (CSS
  `color-mix(in srgb, …)`) or flatten with `aiden_ui::pal::opaque_over`, never with `Color::mix`:
  its result is much too light in dark themes. Only contrast ratios are computed on linear channels.
- Linux has no GPU in CI containers: run headless tests with `RUNE_ALLOW_NO_GPU=1` (README).
