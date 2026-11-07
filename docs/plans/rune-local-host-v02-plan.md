# Aiden Rune v0.2 — managed local server

Status: Implemented and locally validated (2026-11-06); real-provider account and signed-distribution acceptance remain open.

The user explicitly selected **bundle and manage a local Aiden server**, independent of Electron. This supersedes v0.1's paired-client-only product boundary. The existing paired-host mode remains available. It does not authorize silently migrating the Electron profile or exposing a new LAN listener.

## Architecture and ownership

- Rune remains the native Rust/GPU UI. Reuse the existing Node/Pi Aiden server and shared services; do not reimplement the agent engine in Rust.
- Bundle pinned, verified Node 22.23.4 at `Contents/Helpers/node`, plus the complete hermetic server at `Contents/Resources/host/app/embedded-host.js`. Keep the generated `app/package.json` nearest the bundle for Pi identity and sibling worker/helper resolution.
- The native parent starts a foreground child only after **Start Aiden**. No system Node, npm, terminal prompt, launch agent or background OS service is required. Starting the app or rendering test scenes never starts a server or provider login.
- The child profile is `~/Library/Application Support/Aiden Rune/host/agent`; portable config/memory is isolated under sibling `host/config`. Clear inherited provider variables, `NODE_OPTIONS` and `NODE_PATH`. Do not reuse Electron userData or `~/.aiden/agent`.
- Private stdin/stdout pipes carry bounded versioned JSON. Readiness returns the authenticated loopback endpoint, private CA, SPKI and per-launch credential; these never enter argv or logs. Native code adopts it through the same verified HTTPS client as paired mode.
- The embedded listener binds only `127.0.0.1`, never LAN/Bonjour/Tailscale. The per-launch credential is revoked on shutdown and stale launch devices are revoked before the next listener starts. Public pairing and network-mode changes are unavailable in this mode.
- Keep chat, streaming, admission, approvals, Stop and history on the existing Remote protocol. The private control channel only adds local lifecycle, provider auth and workspace setup. No protocol revision changes.

## Native setup and daily use

1. Choose **Run on this Mac**, then **Start Aiden**.
2. Select a project folder and explicitly **Add workspace**. Folder selection alone grants nothing; workspace tools default to Ask.
3. Choose a provider and its supported API-key or browser sign-in method. Reuse the existing provider-auth coordinator, including validation before durable commit, prompt identity, cancellation, and explicit provider catalog refresh. Secrets travel over the private pipe and are cleared when the prompt settles.
4. Open conversations, choose a model, and use the existing native chat interface. Host settings remain reachable from chat.
5. Stop the owned server from settings or quit Rune. Conversations, provider configuration and workspaces survive; a fresh launch asks the person to start the server again.

Provider credentials use the CLI's encrypted credential file and owner-private wrapping key; this is distinct from the remote-client bearer token stored in macOS Keychain. Neither the setup screen nor startup automatically imports credentials, fetches model metadata or launches an inference request.

## Shutdown and recovery gates

- Register startup ownership under a lock across spawn, before waiting for readiness. Quit cancels and stops even a child that has not yet produced readiness.
- Stop sends the private shutdown command and waits for the owned child to settle. A bounded forced fallback invokes the embedded ownership-checking MCP cleanup helper before terminating the parent's process group; it never trusts a stale PID alone. Reap the child.
- Last-owner cleanup handles an unadopted launch result. Connection generations fence old results. Auth callbacks and request acknowledgements are bound to the current flow and prompt, so cancellation or a newer prompt cannot expose or clear the wrong input.
- A dropped stream or crashed child never silently resubmits a turn. Durable content-free request identities track issuing authority; a rotated local device cannot turn an unresolved send into a new request. Completion matches both authority and attempt under a permanent local recovery lock. Legacy receipts migrate only under their matching authority; unknown legacy ownership requires explicit manual recovery.

## Delivery and verification

Use three GPT-6.1 Sol high implementation lanes for embedded host, native setup and packaging, with root integration and independent lifecycle/transport review.

Commands:

```sh
npm ci --ignore-scripts
npm --prefix packages/cli ci --ignore-scripts
npm run test:rune
npm --prefix packages/cli run build
node --test packages/cli/tests/embedded-host.test.mjs
packages/rune-macos/scripts/build-app.sh --install
node packages/rune-macos/scripts/smoke-host.mjs
npm run rune:verify
```

`build-app.sh` downloads Node only at build time from its pinned official URL and verifies archive, executable, license and vendor signature. It closes all surviving host dependency imports inside the bundle, includes native helper assets and notices, and excludes unsupported optional voice binaries. The local app remains ad-hoc signed; Developer ID signing/notarization and clean-machine distribution are separate gates.

Evidence so far:

- Rust native/controller/transport/supervisor: 56 tests pass, including no automatic server start, explicit auth prompts, masked secrets, stale auth acknowledgement ownership, startup cancellation and unrelated-process survival.
- Embedded host: six behavioral cases pass, including real Node/Pi inference against a disposable local OpenAI-compatible endpoint, SSE completion, persisted history after restart, credential revocation, parent EOF and owner-checked separate MCP cleanup.
- Shared Remote service: 77 passed, one existing skip; explicit loopback binding, no plaintext companion listener, no discovery/Tailscale probe or public pairing.
- Existing CLI startup: 10 passed, three platform skips. Existing bundle contract: eight passed. Existing forced-stop behavioral fixtures: two passed. CLI typecheck passed.
- Relocated host smoke: pinned Node plus copied server outside the checkout runs with no ancestor node_modules, no external startup connections, no inherited provider credentials, valid TLS/hostname/SPKI, unauthenticated rejection, loopback-only listeners and clean EOF shutdown.
- Full CLI suite: 187 passed, zero failures, three platform skips. Source-only extension fixtures now resolve the built native helper through the same explicit CLI entry as packaged code.
- Exact installed native app: choice screen, explicit local start with loopback-only listener, masked provider-key prompt and Cancel, native folder picker and Cancel, Stop/reap, restart, quit/reap and clean relaunch without auto-start passed. No actual provider credential was submitted.
- Installed artifact checks: six HTTPS scenarios, eight fixture scenes in both themes (16 renders), relocated host smoke and strict app/Node signature verification. Final hashes and logs are retained locally under `packages/rune-macos/evidence/` and `dist/verification.json`.
- Fresh independent review also found cross-device uncertain-send replay after local restart; stable authority-owned receipts, serialized completion and legacy fail-closed recovery now cover it. Eight focused recovery tests include an HTTP admission counter and contended/stale completion.
- Independent GPT-6.1 Sol high reviews found and resolved stale auth ownership, cross-host context leakage, oversized auth busy state and misleading local recovery guidance.

## Boundaries and next milestones

This is a standalone local text-agent prototype, not full Electron desktop parity. Browser/CDP, terminal UI, attachments, voice, Bot-computer UI and phone/LAN pairing are not exposed in v0.2. Native question answering and saved answer recaps are implemented in the build 4 source with locally validated private-daemon composition. Structured approvals beyond the displayed Allow/Deny subset remain incomplete; local recovery offers Deny/Stop rather than a nonexistent Electron interface. The host reuses existing services, but UI feature presence must be verified individually before advertising it. iOS/Android wire contracts remain unchanged; the local listener policy is constructor-only and cannot be selected over Remote.

Next: attended real-provider OAuth/API-key acceptance, long-running tool and connector recovery, native accessibility/IME, explicitly configured device sharing, then the three-lane [outcome-parity migration](rune-outcome-parity-plan.md). Compare performance using the full native-plus-Node process tree; no memory or battery improvement is claimed here.

Known crash boundary: separately running connector process groups can survive an abrupt SIGKILL/Node crash after live parent/lease ownership disappears. The helper refuses stale-PID cleanup; graceful shutdown and live-owner forced cleanup are verified, not arbitrary post-crash process reclamation.
