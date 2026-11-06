# Aiden Rune for Mac — v0.1 implementation plan

Status: Implemented locally, 2026-11-06; live-host acceptance pending. Authorized scope: a usable native Mac client paired with an existing Aiden host. This is an experimental companion app, not a replacement release of Aiden Agent.

## Decision and architecture

Keep the agent engine, provider credentials, workspace authority, persistence and execution on the existing Aiden host. Build a Rust/Rune desktop client against the existing authenticated Aiden Remote protocol. Do not change that protocol, fork backend business logic, or give the client direct access to the host's profile. Package a distinct `Aiden Rune.app`, version 0.1.0, bundle ID `com.aiden.rune.prototype`.

Pin Rune and rune-kit to `781e2b6d87cd5f32d6f4365956fad4baaf24ee50`; commit Cargo.lock. Use Rust native views, not a React/webview shell. The implementation lives in `packages/rune-macos` and leaves the shipping Electron app intact.

The initial pairing stores only connection metadata in the client's private support directory and the device bearer token in macOS Keychain. Pairing follows the existing payload or setup-code protocol, including authenticated bootstrap and pinned host trust. Normal network traffic validates hostname, certificate trust and the paired SPKI. Redirects cannot carry credentials to another endpoint. Network and Keychain work runs off the UI thread.

## v0.1 product boundary

Required usable journey:

1. Launch the packaged Mac app into clear connection setup.
2. Pair using the host's connection payload or endpoint and setup code.
3. Restore the saved connection after relaunch without pasting credentials.
4. List workspaces and their chats, open saved history, and choose a configured provider/model.
5. Create a chat, submit a text prompt, and read incremental assistant text and tool status.
6. Resolve tool approvals through Allow once/Deny and stop a running response.
7. Refresh/reconnect after a connection failure without silently submitting a message twice.
8. Disconnect/forget local credentials and return to setup.

Display clear pending, empty, disconnected and failed states. Keep drafts when submission fails. Never automatically retry a mutation with a new identity. The host remains authoritative for acceptance, completion and permissions; the client must not pretend a local click completed a host action.

Excluded from v0.1: embedded browser, arbitrary HTML artifacts, terminal, workspace file editing, Bot management/VMs, images/attachments, live voice/screen capture, host provider configuration, updater and notarized public distribution. These remain in Aiden Agent. Unsupported content must have an honest text fallback rather than an inoperative control. Existing host-initiated questions or approval types that cannot be handled must be identified and direct the person to the host.

## Implementation tracks and ownership

### 1. Protocol and secure connection

- Inspect the current native clients and Remote route contracts before implementing DTOs.
- Implement bounded JSON reads and SSE parsing, structured errors, timeouts and cancellation.
- Support payload pairing and manual setup-code pairing using the existing cryptographic protocol.
- Validate endpoint scheme, origin, trust material and instance identity; reject redirects.
- Store bearer tokens in Keychain and metadata atomically with owner-only permissions.
- Add behavioral tests for pairing envelope/authentication, parsing, trust validation, event framing and endpoint construction.

### 2. Native interface

- Follow GUI.md, graphical-ui, Aiden design tokens and the ChatGPT interaction/specimen references.
- Build a quiet sidebar for workspace/chat navigation, readable transcript and integrated composer.
- Use Rune's native Markdown rendering with selection and streaming states.
- Use filled text fields, neutral keyboard focus rings and semantic fills; no decorative selection borders.
- Support system/light/dark appearance, keyboard operation and accessible labels.
- Keep asynchronous updates fenced to the selected connection/chat so late results cannot overwrite newer navigation.
- Add deterministic connect/chat/streaming/approval/error scenes, with no network or Keychain access in fixture mode.

### 3. Application coordination

- A worker owns the HTTP client. UI callbacks enqueue explicit commands; workers return data events.
- Treat connection identity and navigation generation as part of every result's ownership.
- Keep one active stream subscription per presented chat; closing or switching invalidates its UI authority.
- Use caller-generated request IDs for chat creation, send, stop and approval.
- A send timeout is an uncertain result, not proof of failure. Preserve the operation identity; require explicit recovery or history reconciliation before another send.
- Parse stream lifecycle, deltas, tool activities, approvals, terminal results and errors. Reload saved history on settled runs.
- Inspect current-run replay for reopened active chats; expose its actual supported state.

### 4. Mac delivery

- Build with Cargo lockfile and bounded build artifacts (`debug=0`, no incremental cache).
- Package the binary and existing Aiden app icon into a distinct .app with version metadata.
- Ad-hoc sign for local use; explicitly distinguish this from Developer ID signing/notarization.
- Provide repeatable build, test, headless smoke and installation commands.
- Install only to the distinct `~/Applications/Aiden Rune.app`; preserve any existing prototype bundle before replacement.

## Verification and acceptance gates

### Automated

- Cargo format, check and focused behavioral unit/integration tests.
- Real transport fixture tests, including malformed/truncated SSE, HTTP errors, rejected trust, streaming completion, and same-key request behavior.
- Coordinator tests for stale responses, disconnect, duplicate-send prevention and error recovery where the implementation introduces those invariants.
- Headless rendering of the five principal states in light and dark, including tree inspection and screenshot review.
- Packaged bundle layout, version, executable, codesign and launch checks.

### Native acceptance

- Launch the exact bundled macOS binary and inspect setup and chat presentation.
- Exercise editing, focus, keyboard actions, resizing and appearance. Record what was actually inspected; do not infer VoiceOver or IME acceptance from screenshots.
- Use an isolated deterministic Remote fixture for repeatable send/stream/approval/stop/reopen acceptance.
- Attempt real-host pairing and a minimal attended chat only through supported setup, without copying host credentials or changing provider settings. If host setup needs the person's action, deliver a functioning setup flow and distinguish fixture acceptance from live-provider acceptance.

### Performance

Record prototype build and runtime observations where measured. No claimed memory, battery or startup improvement over Electron without an equivalent workload and the full process tree. The existing Electron host remains running for this v0.1 architecture.

## Documentation and follow-up

Update package README, root README, PRODUCT.md, the Remote guide and this plan index with the experimental client boundary and commands. Existing iOS/Android behavior is unchanged; inspect their consumers as protocol references and do not change the shared revision unless the server contract changes. Keep project memory current with implementation and verification facts. Record troubleshooting as it occurs under `.papercuts/` (`/.papercuts` is read-only on this host).

After v0.1 acceptance, decide whether to expand native visuals, prototype a secure browser surface, and extract a desktop-capable Node host. Those are separate milestones, not implied by shipping this paired client.

## Path from this prototype to an Electron replacement

Rune is a plausible native presentation layer for Aiden. It is not a drop-in Electron runtime: its own text/layout/GPU stack does not execute Aiden's React DOM tree, CSS, preload bridge or Electron APIs. Reuse the existing host contracts and business logic; migrate native surfaces deliberately. This prototype tests that boundary with real Rust UI and HTTPS transport.

The evidence is pinned rather than tied to a moving branch:

- [Rune overview and prerelease policy](https://github.com/anomalyco/rune/blob/781e2b6d87cd5f32d6f4365956fad4baaf24ee50/README.md): native GPU rendering, headless tooling, revision pins and upstream issue-based contribution model.
- [Rune API/tooling](https://github.com/anomalyco/rune/blob/781e2b6d87cd5f32d6f4365956fad4baaf24ee50/crates/rune/README.md) and [Rune Kit](https://github.com/anomalyco/rune/blob/781e2b6d87cd5f32d6f4365956fad4baaf24ee50/crates/rune-kit/README.md): native views, text input, Markdown, accessibility, window lifecycle and headless scripted input. API presence is not proof of Aiden-level accessibility or IME acceptance.
- [Aiden Remote guide](../aiden-remote-api-v1.md) and [protocol fixtures](../../protocol/aiden-remote/v1/fixtures/contract.json): the existing authenticated seam shared by native clients and this prototype.
- [CLI Electron stub](../../packages/cli/src/vendor/electron-stub.ts): shared headless code exists, but unsupported Electron paths deliberately fail. A CLI build is not evidence of desktop feature parity.
- [Host capability policy](../../main/services/host-platform-capabilities.ts): computer use, Apple models, dictation, sharing, Dock integration and Bot computers have explicit platform boundaries that a replacement must preserve.

| Milestone | Work | Exit evidence |
| --- | --- | --- |
| v0.1: paired native client | This plan: secure setup, native text conversation, model choice, approvals, Stop, local Mac bundle. | Behavioral tests, TLS/coordinator fixture, both-theme layouts and exact installed-app launch. Real-provider acceptance remains separately recorded. |
| v0.2: daily-use client | Attachments with bounded upload/download, complete activity/error projections, search, structured approvals/questions, reconnect replay, accessibility/IME and long-history performance. Keep unsupported routes explicit. | Real-host scenarios across disconnect, app quit/reopen, competing clients and every supported approval type; VoiceOver and CJK composition; measured long-session latency/memory. |
| Secure browser and terminal spike | Choose a maintained embedded web surface or separately supervised browser; retain origin isolation, permission enforcement, downloads and navigation policy. Choose a native terminal implementation and prove PTY lifecycle, selection and accessibility. | Tests for untrusted web content, credentials and navigation; tool/browser parity against existing Aiden behavior; crash/restart containment; keyboard/selection acceptance. These are go/no-go gates before promising parity. |
| Desktop-capable host extraction | Reuse shared Node services through explicit platform adapters. Inventory each Electron import and classify app lifecycle, storage, dialogs, clipboard, capture, notifications, browser and credentials. Provide typed adapters and a supervised local daemon; retain one owner for the profile and database. | Existing service suites plus platform adapter tests; restart/reconciliation tests; no accidental Electron stub execution; authenticated local transport, process cleanup and credential migration verified. |
| Native surface parity | Migrate settings/onboarding, provider sign-in, files/artifacts, Bots, devices, computer use and voice in separate vertical slices. Use the host capability policy to advertise only functioning features. | Per-feature desktop parity matrix with actual acceptance on supported Mac hardware; no dead controls or silent loss of existing data/settings. |
| Replacement distribution | Developer ID signing/notarization, dependency notices, updater/rollback, crash handling, profile backup/migration, installation/uninstallation and release CI. | Clean-Mac install/upgrade/rollback, signed exact-artifact tests and failure recovery. Retain the current Electron release until these gates pass. |

Do not estimate a full rewrite from the size of this prototype. Browser integration, platform adapters and native interaction quality need measured spikes first. Maintain the pinned Rune revision until a replacement revision passes the same tests; isolate upstream workarounds so updates can remove them. The local prototype's native bundle size is not a system memory comparison because the existing host still runs.

## Execution evidence

- 2026-11-06: source feasibility reviewed at Aiden `bc663001` and Rune `781e2b6d`; user selected a native client with the existing host. Implementation split among GPT-6.1 Sol high agents for transport, UI and delivery, with root integration.
- Rust validation: 30 behavioral tests pass, including real pinned TLS, setup-code bootstrap, bounded/truncated SSE, durable request identity, stale connection/navigation fencing, keyboard and native control interaction, action wake, and late terminal acknowledgements.
- HTTPS integration: six scenarios pass against an ephemeral, protocol-parser-validated fixture: wrong pin, wrong hostname, pairing redirect, authenticated redirect, direct transport journey and full coordinator journey. The coordinator journey drives the production dispatch/wake/poll path through create/send, incremental text, approval policy hydration, Allow, active Stop and durable history; reordered acknowledgements cannot replace settled state. No real profile or Keychain is used by these fixtures.
- Visual acceptance: the five principal scenes render in both themes; additional 680×560 setup/chat layouts were inspected. The exact installed app exposes native accessibility controls and editable setup fields. Native testing identified and fixed a dormant-event-loop action delay; the regression was confirmed failing without the wake and passing with it.
- Distribution: separate arm64 macOS 0.1.0 bundle, ad-hoc local signature, existing Aiden icon, dependency/font notices and repeatable installation with backup. Developer ID signing, notarization and clean-Mac distribution are not claimed.
- Outstanding acceptance: a person must select/enable a host and pair using its current code. No real provider turn, live tool approval, Keychain save/relaunch with a real credential, VoiceOver traversal, CJK composition or signed-distribution acceptance was performed. The app is delivered at setup ready to pair. Existing iOS/Android consumers were inspected as protocol references; their code and shared protocol revision were unchanged, so mobile suites and Electron-wide suites were not rerun for this isolated package.
- Performance: no comparative memory, CPU, battery or startup claim. The paired architecture still uses the existing host.

- Final installed artifact: `~/Applications/Aiden Rune.app`, version 0.1.0, arm64, strict signature verification passed. Native invalid-endpoint validation now appears immediately after Connect; relaunch returns to clean setup. Local zip and `dist/verification.json` retain the binary/archive hashes and verification summary. The bundle includes 335 locked normal/build dependency entries plus Rune, Inter and Rust notices.

- Final fixture-isolation gate: Rune's canonical argument parser determines headless mode, including script/trace/listing-only launches. A behavioral AppSpec test confirms these modes have neither profile-restoring setup nor host-action polling hooks; ordinary native launch retains both.

For host extraction, start at [`main/platform.ts`](../../main/platform.ts), [`main/index.ts`](../../main/index.ts), [`packages/cli/src/serve.ts`](../../packages/cli/src/serve.ts) and the [CLI bundler](../../packages/cli/scripts/build.mjs). Keep Node/Pi services initially and add explicit adapters; do not treat the CLI's separate profile as a desktop profile migration. The [browser service](../../main/services/browser/service.ts) owns Electron web contents, sessions, automation and popup behavior. Rune's [native surface module](https://github.com/anomalyco/rune/blob/781e2b6d87cd5f32d6f4365956fad4baaf24ee50/crates/rune/src/native_surface/mod.rs) supplies GPU frame composition, not a web engine. A WKWebView or separately sandboxed Chromium/CEF spike must prove session isolation, permission prompts, downloads and automation before that architecture is selected.

## Subsequent scope decision — 2026-11-06

The user selected a bundled, managed local Aiden server. Current work and acceptance now live in [Rune local host v0.2](rune-local-host-v02-plan.md). The v0.1 paired-client evidence above is historical; the latest package adds local host mode.
