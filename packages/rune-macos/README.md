# Aiden Rune prototype

Aiden Rune 0.2.0 is an experimental native UI port of Aiden Desktop for macOS, with its own internally managed Aiden server. It runs chats and tools through the existing Node/Pi engine without Electron. Rune draws the UI with Rust and a GPU renderer. You can also connect to an existing Aiden host. The standalone app uses a separate profile and does not migrate your Electron installation.

Rune and Rune Kit share upstream base [`781e2b6d87cd5f32d6f4365956fad4baaf24ee50`](https://github.com/anomalyco/rune/tree/781e2b6d87cd5f32d6f4365956fad4baaf24ee50). Rune uses a tracked source projection with a reviewed focus-request patch; Rune Kit and the four sibling dependencies retain that exact Git pin. The [delivery record](../../docs/plans/rune-port/rune-focus-delivery.md) describes deterministic reconstruction, verification and the unchanged dependency graph. Keep `Cargo.lock` with this package. This is a prototype, not a production signed or notarized release.

## Build and package

The packaged prototype targets Apple silicon macOS. Building needs Rust, Cargo, Python 3.11 or newer, Xcode command-line tools, and the root/CLI dependencies installed from their own lockfiles (`npm ci --ignore-scripts` and `npm --prefix packages/cli ci --ignore-scripts`). It bundles pinned Node 22.23.4; using the installed app needs no system Node or npm. macOS supplies `/usr/bin/openssl` for local TLS identity creation and system command-line tools are used by workspace tools.

Build from the repository root:

```sh
packages/rune-macos/scripts/build-app.sh
```

The script verifies/downloads pinned Node at build time, bundles the complete Aiden server and runtime dependency closure, runs `cargo build --locked --release`, and creates `packages/rune-macos/dist/Aiden Rune.app`, reuses `resources/app-icon.icns`, and signs the bundle ad hoc for local use. It verifies the plist and code signature before publishing the bundle. The app has the bundle identifier `com.aiden.rune.prototype` and version `0.2.0`, build `6`. This command does not install or launch it.

`target/` and `dist/` are ignored package output. Release builds disable debug symbols and incremental compilation to limit disk use. The script sets those profile overrides explicitly, including for dependency builds. The result is a single architecture build, not a universal app. Cargo may need network access to retrieve the locked dependencies on the first build.

To inspect the result:

```sh
plutil -lint 'packages/rune-macos/dist/Aiden Rune.app/Contents/Info.plist'
codesign --verify --strict --verbose=2 'packages/rune-macos/dist/Aiden Rune.app'
```

To install explicitly:

```sh
packages/rune-macos/scripts/build-app.sh --install
open "$HOME/Applications/Aiden Rune.app"
```

`--install` copies only this prototype to `~/Applications/Aiden Rune.app`. It preserves an existing Rune bundle beside it as `Aiden Rune.app.backup-<timestamp>-<pid>` and prints that path. It refuses a symlink at the destination. To roll back, quit Rune, move the current Rune bundle aside, and move the printed backup back to `Aiden Rune.app`. Neither operation touches `Aiden Agent.app` or its data.

## Bundled notices

Packaging requires Python 3.11 or newer and generates `Contents/Resources/ThirdPartyNotices` before signing. This folder includes Aiden's license, Rune's MIT notice, the embedded Inter font's OFL notice, Rust toolchain notices, and license texts for the locked host-target normal/build dependency graph. Build-only dependencies form a safe superset of the linked code; dev-only packages are excluded. `inventory.json` records versions, license expressions, authors, source archive URLs and exact upstream commits. Modified Rune source is explicitly identified with its base, reviewed patch, standalone manifest transformation and verified source inventory; the patch and provenance are included alongside its MIT and Inter/Plex font notices. Symphonia's MPL-covered source is available at the recorded unmodified source archives and repository commit.

The generator reads Cargo metadata with `--locked --offline` after dependencies have been fetched. Published crates that omit notices use reviewed files under `scripts/notices/` with pinned source URLs and SHA-256 checksums. Alternative-license choices and the few upstream declarations that refer to standard MIT terms are explicit in the inventory. It never invents copyright statements. Unknown licenses or unavailable terms fail packaging. Generated notices stay under ignored `dist/` or inside the generated app; the reviewed upstream inputs are tracked.

The standalone bundle also includes Node 22.23.4's full license and a separate `ThirdPartyNotices/host/inventory.json` for bundled npm inputs, copied runtime dependencies, Pi, and generated UI assets including KaTeX fonts. `scripts/fetch-node.py` downloads only the pinned macOS arm64 archive during packaging and checks the archive, executable, and license hashes. The app never downloads Node. Packaging preserves Node's own signature and V8 entitlements. Optional local voice binaries are excluded from this prototype.

To regenerate notices without compiling or launching the app:

```sh
python3 packages/rune-macos/scripts/generate-notices.py
```

## Run Aiden on this Mac

1. Open Aiden Rune. The native app starts its bundled engine internally and authenticates over private loopback HTTPS. No separate CLI, LAN advertisement or phone-pairing window is involved.
2. On first run, complete the original Profile, Provider and Tour flow. Provider validation starts only when you explicitly connect or sign in; browser sign-in opens only when you press **Open sign-in page**. Skipping provider setup records Deferred, not Completed.
3. In the normal chat shell, choose an existing workspace or **Open folder…** in the workspace picker. Cancelling the native dialog leaves the draft and selection intact. A chosen folder becomes active only after the host acknowledges its exact identity and the authoritative catalog contains it. Tools default to **Ask**.
4. Choose a configured model in the bottom composer, type a message and send. Questions and approvals remain in the conversation. **Stop** in the composer stops the current reply.
5. **Settings** opens provider and advanced connection controls. Those controls are separate from the normal project/chat journey. Desktop's hidden per-chat **No workspace** behavior is not yet ported; this prototype requires an acknowledged folder workspace for sending and does not substitute scratch semantics.

**Stop Aiden** in connection settings stops this app's internal engine. Quitting Rune also stops it, including while it is still starting. The app does not install a background service. The next normal launch starts automatically, validates the remembered local workspace against the current inventory and loads its most recent saved chat. A missing selection falls back to an available workspace; history restoration never silently resends a message.

Local server state lives under `~/Library/Application Support/Aiden Rune/host/agent`, with separate portable config/memory under `host/config`. It does not copy Electron's userData or `~/.aiden/agent`, and it does not inherit provider API-key environment variables. Provider credentials use the server's encrypted credential file and owner-private wrapping key, not macOS Keychain. The per-launch native/server credential stays in private pipes and memory and is revoked when the server closes; stale launch credentials are revoked before restart.

This local mode does not expose device/LAN pairing, browser/CDP, terminal UI, attachments, voice or Bot-computer controls. Those require later native/platform work. A deliberate SIGKILL or abrupt Node crash can outlive the normal shutdown path for separately running connector processes; the app refuses to kill stale recorded PIDs when ownership cannot be proved. Graceful stop and the verified live-host forced fallback are covered by tests.

The [local host implementation plan](../../docs/plans/rune-local-host-v02-plan.md) records architecture, evidence and remaining acceptance.

## Pair an Aiden host

Keep the existing Aiden Agent host running. See the [host remote access guide](../../docs/aiden-on-the-go-remote-access.md) for network and workspace permissions.

1. In Aiden Agent, open **Settings → Connections → Control this device**.
2. Choose **On the same Wi-Fi → Connect a device → Enable and show code**. An already enabled connection can open **Connect a device** directly. For an existing Tailscale setup, use its private HTTPS endpoint instead.
3. Copy the desktop address and the 20-character setup code from the host's pairing window. Keep that window open during pairing.
4. In Rune, enter the full address, including `/api/aiden/v1`, and the setup code. Choose **Connect**. A LAN address normally resembles `https://computer.local:PORT/api/aiden/v1`; use the exact address displayed by the host.

The advanced payload input accepts the canonical `aiden-pairing-v1` JSON encoded in the host's QR. It is an alternative to the address and setup code. Rune does not include a camera scanner or nearby computer discovery. Do not substitute a bearer credential or a saved connection record for a pairing payload.

The setup code authenticates the sealed bootstrap response locally and is never sent to the host. Subsequent requests validate the HTTPS certificate chain, hostname, and pinned host public key. The client refuses redirects. A hostname or certificate identity failure requires checking the host and pairing again. Do not disable TLS verification to get past it. System Settings may ask for Local Network access for a LAN connection.

Rune stores its device credential in macOS Keychain under service `com.aiden.rune.remote`, separate from Aiden Agent. Non-secret connection metadata lives at `~/Library/Application Support/Aiden Rune/connection.json`. Pending mutation identities live under `pending/` as digest-indexed request IDs, timestamps and the non-secret issuing device identity; prompts and credentials are never written there. Uncertain sends retain their identity for an explicit retry, including after relaunch; nothing is resent automatically. A retry older than 23 hours requires reviewing the host conversation and deliberately starting a new chat. Pairing grants a new host device credential. Revoke that device on the host when retiring this prototype; removing an app bundle alone does not revoke it. Do not copy real pairing payloads, setup codes, credentials, or transcripts into test fixtures or logs.

## Verify the client

Run the package's Rust tests without opening a window:

```sh
cargo test --manifest-path packages/rune-macos/Cargo.toml --locked
```

The transport tests use scoped local TLS fixtures; normal connections always require HTTPS. Fixture tests and visual scenes do not establish that a real host, provider, or tool works.

Run the compiled client's full transport path against a temporary HTTPS server with Node 22.13 or newer and OpenSSL:

```sh
node packages/rune-macos/scripts/verify-transport.mjs
# Or use an already built development binary:
node packages/rune-macos/scripts/verify-transport.mjs \
  --binary packages/rune-macos/target/debug/aiden-rune
```

The script creates its own short-lived CA, localhost certificate, pairing payload, and fixture credential in a private temporary directory. It validates fixture chat and event data with the host's protocol parsers. It exercises actual TLS pairing, workspace/model/chat reads, chat creation, turn admission, incremental SSE frames, one-time approval during an open stream, cancellation, and final history. Separate runs reject a wrong public-key pin, a wrong hostname, and redirects during pairing and authenticated requests. The script checks that failed trust sends no HTTP request and that no redirect target receives a request. It also checks the client's output for the fixture secret and credential. It removes its own temporary directory and never contacts a live Aiden host.

The `--verify-fixture <pairing-json-file>` client command is solely for this test path. It bypasses the saved profile and Keychain and opens no window. After the first reply completes, the fixture starts a second turn and holds its SSE connection open. The client cancels that active stream after its first text delta and verifies the resulting `cancelled` terminal event. Live provider interruption needs separate acceptance.

The script also runs `--verify-controller <pairing-json-file>`. This exercises the real coordinator's queued UI actions, wake notifications, worker results and state adoption, including approval-policy hydration and active Stop. Approval and Stop responses arrive after their terminal SSE events to verify that late acknowledgements preserve settled state. The coordinator uses a separate temporary request ledger and never accesses the saved profile or Keychain. Add `--controller-only` to the script command to run only that scenario.

The headless smoke script renders eight fixture scenes, `choice`, `local`, `local-auth`, `connect`, `chat`, `streaming`, `approval`, and `error`, in both themes (16 renders). It checks each PNG's dimensions and that each JSON artifact contains an accessibility tree. It requires Python 3 and a GPU backend available to Rune. These checks exercise rendering and artifact generation; inspect the images and tree for layout, text, focus, and control semantics.

```sh
packages/rune-macos/scripts/smoke-headless.sh
# Use an existing development binary without rebuilding the release package:
packages/rune-macos/scripts/smoke-headless.sh \
  --binary packages/rune-macos/target/debug/aiden-rune
```

Artifacts go to `packages/rune-macos/dist/smoke/`. Snapshot and tree modes use fixture data and must not read the saved pairing, access Keychain, or contact a host. To render an individual scene at another size:

```sh
'packages/rune-macos/dist/Aiden Rune.app/Contents/MacOS/aiden-rune' \
  --scene chat --theme dark --size 1000x700 --scale 1 --at 1 \
  --snap packages/rune-macos/dist/chat-dark.png \
  --tree packages/rune-macos/dist/chat-dark.json
```

The pinned [Rune tooling documentation](https://github.com/anomalyco/rune/blob/781e2b6d87cd5f32d6f4365956fad4baaf24ee50/crates/rune/README.md#agent-tooling-headless-no-window-same-renderer-fixed-virtual-clock) also documents `--script` for timestamped keyboard, pointer, scroll, and resize input. Use fixture scenes with scripts for repeatable interaction checks. Rune's default accessibility feature exposes native macOS NSAccessibility and includes an `accessibility` object in tree output.

For Mac-specific acceptance, open the app through a CUA-controlled macOS app session and inspect the rendered window and native accessibility controls. Check keyboard traversal, readable labels, resize behavior, light and dark appearance, reduced motion, and connection recovery. Use a fixture scene for checks that do not need a host. A live pairing/send/stream/approval check needs an explicitly selected existing host and a disposable chat. Keep that evidence separate from Rust tests, headless renders, and signature verification. Browser Playwright tests do not drive this native Rune window.

## Native chat feature boundary

Supported in local and paired-host chat: saved history, workspace/chat lists, saved text history, configured model selection, new text chats, incremental replies, tool status, supported one-time approvals, Stop and explicit Refresh. Generic reopened-run approvals require host control grants; structured approvals remain outside this native prototype. Structured questions support option, multi-select, custom, skipped and dismissed answers through existing host routes and actual device grants. Reopened-run responses also require run-control grants. Uncertain responses remain Unknown across Refresh and relaunch; Refresh reads host state and never repeats a response automatically. Paired users can use the full host interface; local users can Deny/Stop and continue with a new message. Browser, terminal, attachments/images, Bot management and voice are outside this native prototype; an external Aiden Agent host can handle them, while the bundled headless host has no desktop interface for them. The preview never widens host grants. Long replies are bounded to 2 MiB of live text, after which local mode offers Stop/Refresh and paired mode directs you to the host.

The offline `ui-parity` example also has `questions`, `questions-expired` and `questions-unknown` scenes for questionnaire presentation and local drafts. These synthetic fixtures emit presentation intents only. The production controller separately hydrates validated host prompts, checks durable unresolved presence before admission and sends typed answers through the original authority binding. Saved replies carry authoritative answer recaps; Refresh replaces those cards without duplicating them. Recaps currently follow the saved assistant message rather than splitting its prose around tool activity. Run the focused behavioral tests with `cargo test --manifest-path packages/rune-macos/Cargo.toml --locked ui::question::tests`. See [the questionnaire slice](../../docs/plans/rune-port/ui-questionnaire-slice.md) for its callback boundary, capture commands and remaining validation. Offline scenes make no network requests and do not validate the installed app. Build 3 below predates live question wiring.

Read-only settled-recap fixtures are available as `recap-answered`, `recap-dismissed`, `recap-expired` and `recap-long`. They display supplied authoritative snapshots, with no controller mapping or local settlement. Run their pure tests with `cargo test --manifest-path packages/rune-macos/Cargo.toml --locked ui::question_recap::tests`. See [the recap slice](../../docs/plans/rune-port/ui-question-recap-slice.md) for input, anchoring and replay limits.

Command-Return sends; Return inserts a newline. Command-N starts a new chat and Command-R refreshes. Appearance follows the system until changed in the app. Snapshot mode also supports `--reduced-motion`.

## Verify the bundled server

```sh
node packages/rune-macos/scripts/smoke-host.mjs
node --test packages/cli/tests/embedded-host.test.mjs
```

The packaged smoke uses the app's exact Node and server, copies them to an isolated location, validates TLS and authentication, rejects external startup connections, checks loopback listeners and stops through parent EOF. The embedded suite additionally drives a real agent turn against a disposable local provider, then checks persisted history and per-launch credential revocation after restart. These are deterministic fixtures, not acceptance with your real provider account. See [`EMBEDDED_HOST.md`](../cli/EMBEDDED_HOST.md) for the internal private protocol.

Full desktop replacement work follows the [outcome-parity migration plan](../../docs/plans/rune-outcome-parity-plan.md), with separate host, UI and platform worktrees. Its parity targets are future acceptance gates, not claims about this prototype.

## Uncertain send recovery

A lost acknowledgement does not prove a message failed. Rune retains a content-free receipt before sending. Retrying under the same device authority reuses its exact request key. A local server restart issues a new device authority; an unresolved matching send is then blocked before any new request. Refresh and review saved history, then deliberately start a new chat if more work is needed. Rune never silently resends the uncertain message. Receipt completion checks both the issuing device and the exact attempt key under a permanent local recovery lock. Finishing a transaction explicitly unlocks it, so an unrelated process being spawned cannot retain the lock through a briefly inherited descriptor.

Older prototype receipts had device-specific filenames without recoverable ownership metadata. An exact same-authority retry migrates that record while preserving its key. Unmatched old records block fresh sends because their authority cannot be inferred safely. For manual recovery: stop and quit every Rune instance; review the saved conversations on every affected host; back up `~/Library/Application Support/Aiden Rune/pending`; only after deciding not to retry those old operations, explicitly archive the identified legacy files named exactly 64 hexadecimal characters plus `.json` outside `pending`. Keep `v2-*.json` guards and `.recovery-lock` intact. Archiving waives automatic replay protection for those old records, so do not resend them blindly. No automatic cleanup performs this decision.

## Platform migration checks

The [platform Round 0 catalog](../../docs/plans/rune-port/platform-contracts.md) records Electron dependencies, policy seams, the fork-inheritance recovery-lock correction and remaining browser/terminal/native gates. `npm run test:rune` runs Rust, current-checkout platform policy checks and the UI evidence/scoring harness. Run `npm run test:rune:ui` for the 13 Python harness tests (Python 3 required). Run `npm run test:rune:platform` for just those four policy cases. `npm run rune:compare:platform` explicitly compares the three local frozen Git snapshots; fetch their documented objects before running it in a shallow checkout. Ordinary tests do not fetch anything.

For static import discovery, install the independent CLI lockfile (`npm --prefix packages/cli ci --ignore-scripts`) then run `node packages/rune-macos/scripts/platform-inventory.mjs`. This inventory is not behavioral coverage. Neither command establishes browser-engine, PTY-renderer or full desktop parity.

The reviewed [daily-chat layout checkpoint](../../docs/plans/rune-port/ui-chat-integration.md) aligns chat column/sidebar geometry, composer/Send sizing and text roles with the frozen Aiden references. Long drafts retain a seven-line scrolling editor with a reachable Send control. The checkpoint records source tests, artifact validation and remaining visual/native acceptance gaps separately.

The required **Native Rune Mac tests** CI job runs `npm run test:rune` for desktop or CLI changes on macOS 26 with Rust 1.99.1 and Node 22.23.4. This checks source behavior and the evidence harness; packaging, installed-app acceptance and visual parity remain separate gates. The initial wiring has passed local policy checks; hosted execution is pending.

Build 3 uses frozen Aiden source `f7dc35c01b4c1e3d88a878d4f099cebaa6aca4cc` plus the reviewed Rune host adapters and inventory/TLS corrections. [Reconciliation evidence](../../docs/plans/rune-port/main-reconciliation.md) records the passing local suites and earlier intermittent startup TLS failures whose cause remains unproven. This preview retains the existing text-chat scope; questionnaire controls under development are not exposed in build 3.

The [build 3 delivery record](../../docs/plans/rune-port/reconciled-build3.md) contains the locally installed artifact, archive and acceptance receipts. The app is ad hoc signed for the local prototype.

## Question validation commands

`npm run test:rune` first verifies every tracked SDK projection file against its pinned provenance, then runs native behavior, platform policy, UI harness and Python build-tool tests. `npm run rune:verify:sdk` performs that read-only projection check alone, without Git or network access.

After building the CLI and native debug binary, run the disposable composed question check with Node 22.23.4:

```sh
npm run rune:verify:questions -- --binary "$PWD/packages/rune-macos/target/debug/aiden-rune"
```

This uses a synthetic provider and isolated profile. It verifies the native keyboard answer, private daemon response, one model continuation, saved recap and owned shutdown. It is a manual composition gate and is separate from hosted CI. See the [fixture guide](../../docs/plans/rune-port/host-native-question-fixture.md).

## Previous local delivery: build 4

On November 7, version 0.2.0 build 4 was installed from clean source `9f33dd1d`, with native question responses, durable Unknown recovery and saved host answer recaps. Exact packaged transport, composed question, offline host and 16-render checks pass. Native Start/Running/Stop/Stopped was observed, and the app was left at Host Choice with the server stopped. That app is now backed up before build 5 installation. See the [build 4 delivery record](../../docs/plans/rune-port/question-build4.md) for the archive, hashes, independent artifact review and remaining acceptance limits.

## Previous local delivery: build 5

Build 5 includes a modular first-run Profile, Provider and Tour presentation in `src/ui_onboarding.rs`. Its state is supplied by the controller, with an opaque owner/revision binding, secure existing auth controls and explicit reload after uncertain writes. Workspace selection remains the existing local-host settings workflow. Only authoritative model availability enables using a provider; cancellation and transient skipping do not create completion. Composed native/server setup and installed GUI checks passed; real-account acceptance remains separate. See the [onboarding state matrix and reference evidence](../../docs/plans/rune-port/ui-onboarding.md). The opt-in reference and native capture tools under `tests/ui-parity/` use synthetic data and are separate from ordinary CI.

[Setup and active-history work](../../docs/plans/rune-port/setup-history-round.md) has passed bounded source reviews and exact build 5 packaged acceptance. Run feeds opt into the existing transcript checkpoint contract; a reopened reply restores its prefix before new tokens, and gap/terminal reads keep newer live output until authoritative saved history is accepted. Send is blocked while run discovery or an interrupted feed leaves activity unknown; Refresh retries reads without resending a message. A failed or stale terminal read retains the visible reply and blocks Send; Refresh retries only the history read without clearing that output. Continuous discovery of externally started runs and complete activity rendering remain follow-ups. Build 5 was installed locally at that checkpoint; it is now backed up before build 6.

Source builds now guide profile, provider and a bounded native feature tour. A host acknowledgment advances each saved step; explicit provider skip persists Deferred rather than Completed. Authentication stays bound to its original flow through uncertain receipts and cancellation cleanup. Workspace choice follows setup. First-time discovery for keyless providers without cached models remains a gap; Reload only reads local state.

With Node 22.23.4, `npm run rune:verify:setup -- --binary /absolute/path/to/aiden-rune` runs a disposable native-owned-server journey: profile, cancelled unsubmitted sign-in, existing usable provider, completion, exact folder chat and two Stop/relaunch cycles. It uses a synthetic loopback provider and isolated HOME; see [the fixture guide](../../docs/plans/rune-port/host-native-setup-fixture.md). It is a manual composition gate, separate from hosted CI and real-account acceptance.

At the build 5 checkpoint, the intermittent TLS failure remained unresolved. The dated [build 5 record](../../docs/plans/rune-port/setup-build5.md) retains that evidence.

## Current local delivery: build 6

[Build 6](../../docs/plans/rune-port/desktop-build6.md) delivers the [desktop critical journey round](../../docs/plans/rune-port/desktop-journey-round.md): automatic managed startup, original onboarding, then the normal workspace/chat shell. Folder selection belongs in that shell; the server package remains internal and no CLI setup is required. Exact folder paths, path search and non-first project/saved-chat restoration pass the real native journey. Exact packaged transport/question/host/render checks and installed-file equality pass. The installed startup and workspace/model picker were observed; no live-account completion or installed Quit/reopen is claimed. The reproduced TLS listener-ownership defect is fixed, with legacy-process and historical-attribution limits recorded in the delivery guide. Numerical UI/full backend parity and signed distribution remain separate gates.


### Source follow-up: local desktop identity

Reviewed UI commit `935efcdf12979f63a5aac5ab78315729647aeb1d` changes only the managed-local Desktop sidebar to **Aiden on this Mac**. Paired host names and the unnamed fallback remain unchanged. A production Runtime case reproduced the visible label mismatch before the fix; fourteen focused Desktop tests pass, including an independent fresh GPT-6.1 Sol high run. The correction is integrated in source, not in the immutable installed build 6. No running session was stopped or replaced.
