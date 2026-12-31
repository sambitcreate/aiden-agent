# Rust/Rune port spec: Server, Remote API and peers

> Revised 2026-12-05 by the plan review. Where this spec and the master plan disagree, the master plan wins; see its section 13 (Review dispositions).
> "API doc" in this spec means [`docs/aiden-remote-api-v1.md`](../../aiden-remote-api-v1.md) (§3 errors, §5 endpoint inventory, §6 SSE, §7 idempotency, §9 transport identity). v0.1 also wires `GET /workspaces`, `GET /workspaces/{workspaceId}`, `GET /models`, `GET /usage` and `POST /approvals/{approvalId}/respond`, because shipped iOS clients call them with a hard failure path (master plan D17, 8.1(6)). `aiden-remote-server` is built by the `w3-server` package.
> v0.2 (met 2026-12-06) adds, on both `aiden-server` and the opt-in desktop host: `GET /chats/{id}/attachments/{id}/content` (images, CSP sandbox, sha256 ETag/304), `POST`/`DELETE` chat attachments, `PATCH`/`DELETE /chats/{id}` (`If-Match`), `POST /chats/{id}/read`, `/triage` (`chat-triage-v1`), `/move`, `/fork` and `/fork-summary/{retry|skip|cancel}` (`chat-fork-v1`; summaries off, no summarizer), `POST /streams/{id}/inputs` (`chat-run-input-v1`), the stream question and `POST /questions/{id}/respond` (`chat-question-prompts-v1`), and `GET /chats/{id}/skills` (`chat-skills-v1`). `/server.features` is per device in TS order (`inbox-signals-v1` desktop-only). Remote delete drops the chat's read marker and triage; a remote turn wakes a snoozed chat. Bonjour publishes `_aiden-agent._tcp` after the listener binds, only in `lan`/`both` mode: `/usr/bin/dns-sd` on macOS, in-process `mdns-sd` on Linux (host names end in `.local.`).

Area owner: planner-remote. Part of [the Rust/Rune port plan](../rust-rune-port-plan.md).
Status: spec, 2026-12-05. Remote API contract revision at time of writing: **73**
(`protocol/aiden-remote/v1/fixtures/contract.json` `contractRevision`).

This area is the network edge of Aiden: the authenticated HTTPS/SSE host that Aiden On The Go
(iOS, Android) and paired desktops talk to, the pairing and trust machinery behind it, the
headless `aiden serve` server, the loopback MCP server for outside apps, and the client side
that lets one desktop drive chats on another computer ("peers"). Its "UX" has two halves:

1. **Wire UX.** The shipped iOS and Android apps, and older desktops, are the users of the
   server. A Rust host must be byte-compatible where they are strict (exact key allowlists,
   omitted-vs-null, timestamps, status codes, error codes, SSE framing, ETag/gzip negotiation,
   TLS pin). This is the larger and riskier half.
2. **Desktop UX.** Settings → Connections (Remote Access, Paired computers, Apps using Aiden),
   the pairing dialog and pairing-request sheet, and the sidebar host chips/status rows for
   chats that live on another computer.

Size of the TS being ported (counted 2026-12-05): 60,149 production lines and 63,252 test lines
in `main/services/{aiden-remote-*,peer-*,host-run*,aiden-mcp*}.ts`, plus ~11.8k lines in
`packages/cli/src`, ~5.6k lines of renderer surfaces, a 793 KB OpenAPI document (186 paths,
222 operations, 299 schemas) and 1.1 MB of contract fixtures.

---

## 1. Inventory

### 1.1 Transport, listeners and identity

| Capability | Source | Notes |
| --- | --- | --- |
| LAN HTTPS listener, dual-stack `::` with `0.0.0.0` fallback on `EAFNOSUPPORT`/`EADDRNOTAVAIL` | `main/services/aiden-remote-service.ts:784-829` | TLS from the installation identity; refuses connections while mode is `tailscale` |
| Tailscale loopback HTTP listener on `127.0.0.1:<lanPort+1>` (`65535 → 49221`) | `aiden-remote-service.ts:313-315, 831-870` | `acceptStrippedBasePath: true` because `tailscale serve --set-path=/api/aiden/v1` strips the prefix |
| Port pairs: production 49220, development 50220, 64 even candidates; IPv4 loopback probe before commit; committed port never moves while devices are paired (`remote_port_in_use`) | `aiden-remote-ports.ts:3-60`, `aiden-remote-service.ts:760-900` | CLI defaults to 49320 (`packages/cli/src/remote.ts:195`) |
| Server limits: 64 connections, 30 s request timeout, 30 s TCP keepalive, daily TLS refresh, Tailscale pin cache 60 s | `aiden-remote-service.ts:70-81` | |
| TLS identity: P-256 CA (`CN=Aiden Agent Local CA`, 3650 d, `basicConstraints=critical,CA:TRUE,pathlen:0`, `keyUsage=critical,keyCertSign,cRLSign`) and leaf (`CN=Aiden Agent Local`, 90 d, SAN = `localhost` + LAN names + `.local` forms, `CA:FALSE`, `digitalSignature`, `serverAuth`), renewed 7 d before expiry keeping the leaf key and therefore the SPKI pin | `aiden-remote-tls-identity.ts:15-19, 62-77, 250-330` | Generated with `/usr/bin/openssl` (`openssl` on PATH for the CLI); keys are SEC1 `EC PRIVATE KEY` PEMs in `<userData>/aiden-remote-identity/` (desktop) or `<agentDir>/remote-tls/` (CLI) |
| SPKI pin `sha256/<base64(sha256(SPKI DER))>`; TLS endpoint probe and failure classification | `aiden-remote-tls-identity.ts:80-140` | Copy strings are user-visible in Settings |
| Bonjour `_aiden-agent._tcp`, service name `<display name> [<sha256(instanceId)[0..6]>]` truncated to 63 UTF-8 bytes; TXT `v=1`, `instance=<id>`, optional `hostname=` | `aiden-remote-service.ts:122-136, 388-548` | macOS spawns `/usr/bin/dns-sd -R`; Linux uses `bonjour-service` |
| LAN hostname derivation | `aiden-remote-lan-hostname.ts` | |
| Tailscale controller: inspect Serve status, plan connect, ownership record, takeover review (two bounded health checks), reconcile unknown outcome, Funnel conflict refusal, `--operator` permission hint | `aiden-remote-tailscale.ts` (1015), `aiden-remote-tailscale-route.ts` | CLI subprocess |
| Peer route advertisement (`peer-routes-v1`) | `peer-routes.ts`, `peer-lan-addresses.ts`, API doc "Connection reliability, revision 31" | ≤2 routes, ≤8 RFC1918 hints, 30 s cache |

### 1.2 Devices, credentials and state

| Capability | Source |
| --- | --- |
| State document v1 in `aiden-remote-v1.json` (≤512 KiB): `instanceId`, `displayName` (≤80, default "Aiden Agent"), `enabled`, `connectionMode` `lan\|tailscale\|both`, `lanPort`, `lanPortCommitted`, `devices[]`, `approvedRoots[]`, Tailscale ownership/pending outcome, `mcpServer` | `aiden-remote-state.ts:30-150`, `aiden-remote-startup-restore.ts:11-14` |
| Device record: `id,name,type,clientVersion,lookupDigest (sha256 b64url),credentialSalt,credentialDigest (scrypt N=32768 r=8 p=1, 32 B),capabilities,accepts*Capabilities,createdAt,lastSeenAt,revokedAt?`; ≤32 live, ≤128 retained, `lastSeenAt` written at most every 5 min | `aiden-remote-state.ts:30-36, 98-114, 633-676` |
| Device types `iphone ipad android mac linux` plus `agent` (MCP outside app, ceiling `server:read chat:read [chat:write]`, ≤16) | `aiden-remote-state.ts:43-62` |
| Revocation fence: synchronous `acquireDeviceAuthorization(deviceId, mutation)`; mutations drain before revoke completes; SSE/simulator sockets closed by `revokeDevice` | `aiden-remote-state.ts:686-700`, `aiden-remote-router.ts:3083-3142`, `aiden-remote-revocation.ts` |
| Approved roots (random id, canonical path, dev/inode identity, policy revision, Bots-only flag) | `aiden-remote-state.ts:115-125`, `aiden-remote-approved-roots.ts` |
| Opaque location/selection handles: digests only, bound to instance/device/root/policy/identity/expiry/depth; 10,000 ceiling, 5,000 per device, `handle_capacity` | `aiden-remote-opaque-handles.ts`, API doc §5 "Workspaces and approved-root browser" |
| Idempotency + durable operation store `aiden-remote-operations-v1.json` (scope digest, request digest, state, safe result; in-flight restored as `idempotency_in_flight`) | `aiden-remote-operation-contract.ts` (1029), `aiden-remote-operation-store.ts`, `aiden-remote-durable-operation.ts`, `aiden-remote-operation-state.ts` |
| Stream journal: archive `aiden-remote-streams-v1.json` + live `aiden-remote-streams-v1-live.json`; archive written first | `aiden-remote-stream-journal.ts:1-58` |
| MCP provenance `aiden-mcp-chat-provenance.json` (≤512 KiB) | `aiden-remote-service-main.ts:236-237`, `aiden-mcp-provenance.ts` |

### 1.3 Pairing

| Capability | Source |
| --- | --- |
| Pairing window 5 min; QR `PairingPayload` (`kind: aiden-pairing-v1`, bootstrap {protocolVersion, instanceId, endpoint, serverSpkiSha256, 256-bit secret, expiresAt}, trust `private-ca`/`system`) | `aiden-remote-pairing.ts:21-23, 250-300` |
| Manual bootstrap: 100-bit Crockford Base32 setup code (5 groups of 4), HKDF-SHA256 → AES-256-GCM sealed `aiden-manual-pairing-v1` envelope; test vector | `aiden-remote-pairing.ts:121-180`, `protocol/aiden-remote/v1/fixtures/manual-pairing-vector.json` |
| `/pairing/exchange`: single-use secret, synchronous consumption, 10 failures/min/source, 1,024 sources, legitimate secret admitted outside the failure budget; `sourceIdentity` = socket address (LAN) or last `X-Forwarded-For`/`Tailscale-User-Login` (Tailscale loopback) | API doc §5 "Bootstrap/device", `aiden-remote-router.ts:1882-1945` |
| Pairing requests (revision 20): X25519 + HKDF + AES-GCM grant envelope, match code, host commitment, `pairreq_` ids, "Accept connection requests" gate, host approval sheet | `aiden-remote-sealed-envelope.ts` (372), `aiden-remote-pairing-requests.ts` (785), `aiden-remote-pairing-request-host.ts`, `renderer/components/remote-pairing-request-sheet.tsx` |

### 1.4 Router and route families

`aiden-remote-router.ts` (6,569 lines) is one request handler plus a WebSocket upgrade handler.
Route labels and templates: `aiden-remote-router.ts:673-935` (`AIDEN_REMOTE_ROUTE_TEMPLATES`).
Cross-cutting behavior every Rust route must keep:

- `Origin` header present → `403 invalid_request` "Browser-origin requests are not accepted by Aiden Remote." (`:3113-3119`).
- Base path `/api/aiden/v1`; URL ≤2,048; JSON request ≤1 MiB (files 6 MiB, attachments 12 MiB envelope, avatars 6 MiB, webhooks 16 KiB / 256 KiB) (`:204-206, 1200-1340`).
- A phone lists a message's PDF by its name as an attachment of kind `text` (`aiden_remote_host::chats::project_attachments`). Main sends kind `document` (`aiden-remote-chats.ts:593-606`), which both phone apps refuse together with the whole chat. Its content is not served.
- `Authorization: Bearer` + `Aiden-Protocol-Version: 1` on everything except `/health`, pairing, pairing requests and the two webhook families.
- Response headers `aiden-protocol-version: 1`, `cache-control: no-store`, `cross-origin-resource-policy: same-site`, `referrer-policy: no-referrer`, `x-content-type-options: nosniff` (`:1013-1021`).
- JSON responses serialized and size-checked before headers (>1 MiB → `413 payload_too_large`); successful GETs get weak ETag `W/"<b64url sha256(body)>"`, `304` on `If-None-Match`, gzip when `Accept-Encoding` allows and body ≥1,024 B (`:1031-1113`).
- Error envelope `{error:{code,message,requestId,retryable,details?}}`, `Retry-After` from `details.retryAfterSeconds` (API doc §3).
- Strict JSON: duplicate keys rejected, unknown mutation fields rejected, strict query parsing (`requireNoQuery`, `strictQueryParams`) (`:1272-1340, 1653-1830`).
- Diagnostics: closed route category, status class, latency, error code only (`aiden-remote-service-main.ts:266-300`).

Route families (OpenAPI owns shapes; each op carries `x-aiden-capability(ies)`):

| Family | Routes (abridged) | Main service |
| --- | --- | --- |
| Bootstrap/device | `/health[?detail=host]`, `/pairing/{manual-bootstrap,exchange,requests*}`, `/server`, `PATCH /device/identity`, `POST /device/capabilities` | router + `aiden-remote-pairing*.ts` |
| Workspaces | `/workspaces[/{id}]` CRUD, `/workspaces/{id}/artifacts*`, `/workspace-browser/{roots,children,selections}` | `aiden-remote-workspaces.ts`, `aiden-remote-workspace-browser.ts`, `aiden-remote-workspace-git-cache.ts`, `aiden-remote-workspace-artifacts.ts`, `aiden-remote-workspace-owners.ts` |
| Chats | `/chat-summaries`, `/chats` CRUD, `/messages`, `/move`, `/worktree`, `/fork`, `/fork-summary/*`, `/read`, `/triage`, `/context`, `/skills`, `/jobs`, `/spending`, `/visuals/*`, `/recordings/*` | `aiden-remote-chats.ts` (3,264) |
| Turns, streams, approvals, questions | `POST /chats/{id}/turns`, attachments, `/streams/{id}[/events,/cancel,/inputs,/approval,/question]`, `/approvals/{id}/respond`, `/questions/{id}/respond`, `/approvals/mode`, `/approvals/rules*` | `aiden-remote-streams.ts` (2,126), `aiden-remote-sse.ts`, `aiden-remote-approval-*.ts`, `aiden-remote-attachments*.ts` |
| Progress | `/chats/{id}/{tasks,agents,progress/events}`, agent interrupt/steer/retry/detach/discard/questions, workflow resume | `aiden-remote-chat-progress*.ts` (1,210) |
| Host feed, runs (desktop controllers, rev 19; phones rev 24) | `/host/events`, `/runs/{id}/{events,cancel,approvals,questions,inputs}`, `/chats/{id}/current-run/events` | `aiden-remote-host-feed*.ts`, `aiden-remote-host-runs.ts`, `host-run-registry.ts`, `host-runs*.ts` |
| Files and Git | `/workspaces/{id}/files*`, `/workspaces/{id}/git*` | `aiden-remote-files.ts`, `aiden-remote-file-helpers.ts`, `aiden-remote-git.ts`, `aiden-remote-new-worktree.ts` |
| Schedules | `/scheduled-tasks*`, notifications, scripts | `aiden-remote-schedules.ts` |
| Bots | `/bots*` (≈60 routes: session, events, entries, attachments, images, handoffs, issues, plans, access requests, allowed, settings changes, suggestions, watches, routine models, peers, open work, routines, memory, messaging, presets, capabilities, conversations, avatar, files, spending) | `aiden-remote-bots.ts`, `aiden-remote-bot-*.ts` (bot-session 3,450) |
| Settings mirrors | `/models`, `/providers`, `/memory-settings`, `/usage`, `/app-controls`, `/keep-awake` | `aiden-remote-models.ts`, `aiden-remote-providers.ts`, `aiden-remote-memory-settings.ts`, `aiden-remote-app-controls.ts` |
| Speech, TTS, Live voice | `/speech*`, `/read-aloud*`, `/live*` | `aiden-remote-speech*.ts`, `aiden-remote-tts.ts`, `aiden-remote-live-voice*.ts` |
| Simulators (WebSocket upgrade) | `/simulators*`, hub upgrade | `aiden-remote-simulators.ts`, `aiden-remote-router.ts:6512-6569` |
| Webhooks (no bearer) | `POST /hooks/bot-routines/{token}`, `POST /hooks/tasks/{token}` | router `:3143-3300` |

### 1.5 Streams and SSE

- Envelope `{protocolVersion:1, streamId, sequence, timestamp, type, terminal, payload}`; `id:` = decimal sequence; frames ≤1 MiB (API doc §6, `aiden-remote-protocol.ts:601-602`).
- Event vocabulary: `snapshot` (+`reason` for `stream:snapshot-reasons`), `status`, `text_delta`, `reasoning_delta`, `tool_started`, `tool_finished`, `timeline` (≤200 steps with the documented folding order), `approval_required`, `question_required`, `done`, `error`, `cancelled`, `heartbeat`, plus `task_update`/`agents_update` on progress channels.
- Wake-then-read cursor pump: source journal is the only queue, one bounded batch per pull, stop pulling while the socket is blocked, disconnect after 30 s drain timeout, heartbeat comment every 15 s (`aiden-remote-sse.ts:1-202`, `aiden-remote-protocol.ts:1302`).
- Stream service limits: 256 streams, 4,096 events/stream, 8 MiB/stream, terminal retention 24 h, persist coalescing 1 s (2 s from 256 KiB of running events, 4 s from 1 MiB) except prompt/structural events, approval and question lifetime 5 min (30 min for a chat audience) (`aiden-remote-streams.ts:65-91`).
- What a restart keeps (Rust): every Remote service of a host (chats, streams, Bots, workspaces, Git, schedules) runs its phone requests through one ledger, `aiden-remote-host/src/operations/shared.rs` (`ProfileOperations`: the desktop's `aiden-remote-operations-v1.json`, `aiden serve`'s `remote-operations.json`), so a retried request gets its first answer. A ledger that can't be read is never replaced: the phone API says so and refuses changes, and the desktop reads it again for each request and each time Remote Access is turned on, so a repaired file needs no relaunch. `StreamOptions::restore_from` reads the saved stream journal (`aiden-remote-streams-v1*.json`, or `remote-streams*.json` for `aiden serve`), drops the streams of unpaired devices from disk, and shows a stream that was running as interrupted; the host saves the journal once more when it stops. `aiden serve` ends its replies first (up to 8 s), so a phone hears `cancelled` and reads it again after the restart. A write that fails is reported in the log, and the next change is written again.
- Host feed: `<epoch>:<sequence>` ids, 1,000 events / 8 MiB replay window, snapshots chunked at 256 KiB with `partial: true` (`aiden-remote-protocol.ts:1294-1302`).
- Inbox hints (contract revision 74, `aiden-remote-inbox-hints.ts` → `aiden-remote-host/src/inbox_hints.rs`): phone-only `GET /inbox/events` frames name the domains a phone should read again and nothing else, coalesced for 150 ms per subscriber, dropped at 32 unread frames, keep-alive comment every 25 s. The desktop has no broadcast bus, so its stores and window events report through `remote_api::inbox_hints::RemoteChanges`; `aiden serve` reports from its chat index, workspace registry, Bot signals, run journal and schedule port.
- Bot session streams (revision 74) carry `<epoch>:<seq>` ids and replay after `Last-Event-ID`; an unknown epoch or a gap opens with a snapshot.
- App Proposal cards (revision 75, `aiden-remote-app-proposals-core.ts` → `aiden-remote-host/src/app_proposals.rs`, routes in `aiden-remote-server/src/app_cards.rs`): phone-only `app-proposals:read`; the desktop mounts the cards and its settings panels through `app_proposals/remote.rs`, and `aiden serve` serves neither.
- What a phone does beside sending messages (Rust desktop, `apps/aiden-desktop/src/remote_api/`): `agents.rs` gives the progress service the Subagents panel's own runs, controls, questions and workflow resume; `approvals.rs` runs the approval mode and rules on the window, so a phone and Settings → Approvals change the same page; `worktrees.rs` makes and removes managed worktrees with the window's worktree service (`worktree_delete/service.rs`), and a removal needs the revision the phone last saw; `phone_chats.rs` holds the folders of chats without a workspace (`aiden-remote-host/src/workspace_service.rs`), the Agent Slider's choice, chat skills and background jobs. A Bot chat's skills (`bots/phone_skills.rs`) are the ones that Bot may use now, admitted under this computer's answer to the Full Access notice as its turns are; main asks for an answer no phone can give. A Bot's inventory finds skills through the skill registry's own discovery (`bots/skill_files.rs`, `aiden_skills::discover_candidates`): one skill with another identity makes the Bot lose all of them. A device's push nudges the followed pull requests of that repository. `aiden serve` announces only what it serves (`progress_events_sse::served_progress`), and its host feed carries its Bots (`serve_startup/host_feed_bots.rs`).
- A device that pairs with `acceptsProgressCapabilities` gets every progress grant `/server` offers it, by code or by request (`PairingGrants` in `aiden-remote-server/src/devices.rs`), and one paired earlier may ask for them later. The Agent Slider that `/models` shows a phone comes from the portable `config.json`, not from `settings.json`.
- A managed worktree that a phone, the window or an agent's card asks for is made and removed on a worker thread (`ManagedWorktrees`): Git can take minutes, and the window only closes the terminals. A phone that is removed meanwhile stops its own request. A worktree with an unsaved file in the Files panel stays when a phone or Settings → Storage removes it, because nobody was asked about the edit there. A phone's fork gets the same preparation as the window's (`aiden-chats` staged artifacts, the workspace gate, a private folder of its own for a chat without a workspace).
- After a restart, a phone's Retry and Stop find a helper through the saved runs, as the Subagents panel does. A phone's skill turn counts once in analytics, like one from the composer.
- A question is taken off the stream before the turn hears its answer (`streams/service.rs` `resolve_question`), because the turn may ask the next one at once and a stream holds one at a time. An answer from this window or through `/runs/*` retires the stream's copy the same way.
- A task link (`/hooks/tasks/<token>`) is on the Aiden On The Go listener only, at its Tailscale address first (`DesktopRemoteHost::listener_base`). There is no listener of its own: while Aiden On The Go is off no link can be made.
- A window that shows a chat on another computer never waits for that computer (`remote_chat/background.rs`): each request runs on the desktop runtime and its answer is applied by the next poll, to the chat it was asked for. Each remote chat, and each computer's new chat, keeps its own draft; a refused message returns to the draft it came from. The clone dialog, mark read, rename, Inbox triage and its undo use the same worker (`peer_sidebar.rs`); a rename that meets a newer chat asks once more with the new revision.
- Push alerts (revision 76, `main/services/push/` → `aiden-remote-server/src/push/`): opt-in `push:alerts` per phone, off while `PUSH_RELAY_ORIGIN` is empty, with `AIDEN_PUSH=0`, or while Remote Access has no running listener (`HostPush::while_served`). `push/host.rs` turns finished runs, Bot messages and Bot waits into alerts; the desktop connects it in `remote_api/push.rs`, `aiden serve` in `serve_startup.rs` and the older server host in `remote_extensions.rs`. See [push.md](../../push.md).
- A file by its path (revision 77, `aiden-remote-files.ts` `readByPath` → `aiden-remote-host/src/files/by_path.rs`): `GET /workspaces/{id}/files/by-path?path=` gives the document and an id that `PUT` takes. A refusal is 409; 404 would send an updated phone into the folder walk for older hosts. A project reached through a link is served from the folder the link leads to (main refuses it). No server feature token.
- Freeze notices (#1227), the asking half only: after a lost connection `aiden-peer/src/manager/host_stall.rs` asks `GET /health?detail=host` for `lastEventLoopStall`; `hosts/freeze_notice.rs` decides what is told, `aiden-desktop/src/peers/freeze.rs` shows it once. No Rust host sends the field: none measures its own pauses.
- Progress channels: ≤8 per device, ≤64 total, oldest of the device's own closed on the ninth.

### 1.6 Capability negotiation and audiences

`/server` projection: exact grants, `serverCapabilities` only for negotiated devices, `features` list capped at **32** tokens per audience (desktops 32 for 0.59 compatibility), device-type gating (phones never get `host:events`; desktops never get phone-only tokens), `peerRoutes` only for `mac`/`linux` (`aiden-remote-router.ts:2026-2240, 2922-3000`; API doc §2, §5 `GET /server`). Negotiable vocabulary `AIDEN_REMOTE_NEGOTIABLE_CAPABILITIES` (`aiden-remote-protocol.ts:1103`). This logic is pure and is the single biggest determinant of which client UI a phone shows.

### 1.7 Headless server (`aiden serve`) and CLI admin

| Capability | Source |
| --- | --- |
| `serve [--no-remote] [--pair lan\|tailscale\|--no-pair] [--daemon] \| stop \| status` | `packages/cli/src/serve.ts`, `serve-command.ts`, `serve-lifecycle.ts`, `serve-lifetime.ts`, `serve-ownership.ts` |
| Lease, stale-lease recovery, private agent dir, daemon control socket (Unix, mode 0600, one JSON line ≤64 KiB per request, 64 clients, 30 s / 610 s timeouts, commands `schedule remote bots workspace serve hooks apps`) | `serve.ts:33-110`, `daemon-control.ts` |
| Ordered startup (hooks → scheduler → chats → workspace app → Telegram → Bots → Remote → socket) and drain-then-settle shutdown | `serve.ts:46-150` |
| Startup pairing QR in an interactive terminal only | `pairing-display.ts`, README "Running the server" |
| `remote …` admin (status, devices, pair, pair-status, pair-cancel, revoke, roots, network, check, Tailscale controls) and `apps …` (MCP) | `packages/cli/src/remote.ts`, `reachability.ts`, `mcp.ts`, `command-help.ts:3-40` |
| `service install\|uninstall\|status` (launchd/systemd) | `service.ts` |
| Server analytics (registry events only) | `server-analytics.ts` |
| Server visuals (phone visual documents) | `server-visuals.ts` |

The CLI reuses the desktop's `main/services` cores; the remaining commands (auth, provider, workspace, mcp, hooks, schedule, bots, telegram, speech, …) belong to their owning areas but route through the same daemon socket.

### 1.8 Aiden MCP server

Loopback-only `http://127.0.0.1:<port>/mcp`, stateless Streamable HTTP (one JSON-RPC exchange per POST, no SSE), ports 49400 (release) / 50400 (dev) then 7 more, saved port never moves (`port_in_use`), per-app bearer token (43-char base64url, hash stored), tools `aiden_server_info`, `aiden_workspace_list`, `aiden_chat_list`, `aiden_chat_read`, `aiden_chat_wait` (+ Supervised: `aiden_chat_start`, `aiden_chat_send`, `aiden_chat_stop`), "Started by <app>" provenance (`docs/aiden-mcp-server.md`, `main/services/aiden-mcp-server.ts:36-37`, `aiden-mcp-tools.ts`, `aiden-mcp-provenance.ts`, `main/handlers/aiden-mcp.ts`).

### 1.9 Peers (this desktop as a controller of other hosts)

| Capability | Source |
| --- | --- |
| Peer registry/storage: stored hosts (trust = endpoint + SPKI + optional private CA DER), routes, rename locally, enable/disable, forget, learned-route suppression/restore | `peer-host-registry.ts` (1,373), `peer-host-storage.ts`, `main/handlers/peer-hosts.ts` |
| Transport: HTTPS with hostname + SPKI pin + private CA anchor, JSON 30 s deadline, partitions 8 unary/host, 32 total, 17 streams/host, 64 total, SSE reader with 5-minute session cap, raw uploads | `peer-transport.ts` (686), `peer-sse.ts`, `peer-response.ts`, `peer-host-registry.ts:177-183` |
| Discovery: Bonjour browse (settle 3 s) + `tailscale status --json` (≤4 MiB, ≤64 candidates), probe concurrency 4, timeout 3 s | `peer-discovery.ts:19-34` |
| Pairing client: setup code, pairing link, pairing request (X25519) with match code; bootstrap transport | `peer-pairing.ts`, `peer-pairing-client.ts`, `peer-bootstrap-transport.ts`, `main/handlers/peer-pairing.ts` |
| Host manager: per-host connection machine, backoff `[3,4,8,16,30] s` ±20 % jitter, stable after 30 s, wake coalescing 500 ms, network fingerprint | `peer-host-manager.ts:51-222` |
| Host feed cache, run subscriptions, peer intents, operations, project source/file IO, project clone, peer Bot sessions | `peer-host-feed-cache.ts`, `peer-run-subscriptions.ts`, `peer-intent-store.ts`, `peer-operation.ts`, `peer-project-*.ts`, `peer-bot-session*.ts` |
| Renderer: sidebar host chips/markers/status rows, machine filter, remote chat view, remote new chat, remote Bot chat, project clone dialog | `renderer/components/sidebar-remote.tsx`, `renderer/lib/sidebar-remote-groups.ts`, `renderer/lib/hosts/*`, `renderer/main/remote-*.tsx`, `renderer/main/peer-project-clone-dialog.tsx` |

### 1.10 Desktop UI surfaces

| Surface | Source |
| --- | --- |
| Settings → Connections → Remote Access (Phone setup, This computer settings, Mobile devices, Connection, Workspace access, dialogs) | `renderer/components/settings/remote-access-settings.tsx` (1,031) |
| Pairing dialog "Pair Aiden On The Go" | same file `:889-975` |
| Pairing request approval sheet | `renderer/components/remote-pairing-request-sheet.tsx` |
| Accept connection requests field | `renderer/components/settings/remote-connection-requests-field.tsx` |
| Paired computers + Add device sheet | `renderer/components/settings/peer-hosts-settings.tsx`, `peer-add-device-sheet.tsx` |
| Apps using Aiden (MCP) | `renderer/components/settings/aiden-mcp-settings.tsx` |
| Sidebar remote pieces and connection popover | `renderer/components/sidebar-remote.tsx`, `remote-connection-popover` |
| IPC surface (51 `remote:*` handlers) | `main/handlers/aiden-remote.ts`, `peer-*.ts`, `bot-peers.ts` |

---

## 2. Exact UX contract

### 2.1 Wire contract (phones and paired desktops)

The Rust host is correct only if every response a shipped client can receive is identical in
meaning and accepted by its strict decoder. Normative rules, all code-grounded above:

1. **Allowlists, not structs-with-everything.** Emit exactly the DTO keys the OpenAPI schema
   allows for that device's grants. Optional keys are *omitted*, never `null`, unless the
   schema says nullable (e.g. `GET /streams/{id}/approval` returns `null`). Opt-in keys
   (`bot:*`, `agents:*`, `approval:cards`, …) appear only for holders.
2. **Timestamps** are JS `Date.prototype.toISOString()` output: `YYYY-MM-DDTHH:MM:SS.sssZ`,
   always 3 fractional digits.
3. **Limits are counted the TS way.** UTF-16 code units for reasoning (100,000) and Unicode
   scalars for text (200,000), titles (1,024), Bot fields (API doc §8).
4. **IDs** keep their formats (`pairreq_` + 32 base64url, `sk1_` skill leases, `<epoch>:<seq>`
   host feed ids, `req_` request ids).
5. **Error envelope and codes** exactly as API doc §3, including `Retry-After` and the
   loser `details` on run control.
6. **SSE**: `id:` line, `event:` line, single-line JSON `data:`, blank line; heartbeats are
   comment frames on progress/host channels and `heartbeat` events on turn streams as today.
7. **Feature list** never exceeds 32 tokens per audience; `capabilities ⊆ serverCapabilities`.
8. **TLS**: same SPKI pin across the port (reuse the existing leaf key), same chain shape
   (leaf + CA), EKU `serverAuth`, SANs as today. A phone paired to the Electron build must keep
   working against the Rust build with no re-pairing.
9. **Bonjour** record name, type and TXT keys unchanged.
10. **Contract revision** reported by `/health?detail=host` stays **73** only when the host
    implements everything a client gates on revision; until then see §6 open question 3.

### 2.2 Settings → Remote Access

Citations are to `renderer/components/settings/remote-access-settings.tsx` unless noted.
Components are the shared settings primitives (`FieldSet`, `Field`, `SettingsDisclosure`,
`RadioChoiceCard`, `Badge`, `Callout`, `AlertDialog`, `Dialog`, `CopyButton`, `InfoHint`), which
the settings/design areas port; this spec fixes their content, order and states.

- **Loading:** `BotPageSkeleton label="Checking Remote Access" groups={[2,2]}` (`:464`).
- **Error:** title "Remote Access is unavailable", body = error message or "Aiden couldn't read its remote settings." (`:470-472`).
- **Summary** (`renderer/lib/remote-connection-status.ts:53-64`): "Off" when disabled, "Needs attention" on error or not running, "Ready for a device" when no active device, else the device count summary. Device type labels: Mac, Linux, Android device, iPad, iPhone, Device (`:66-73`).
- **FieldSet "Phone setup"** (`:515-541`):
  - Field "1. Connect your phone", description "Use your Bots and workspaces from your phone or tablet while Aiden runs on this {computer}." ("workspaces" alone when Bots are off).
  - Radio group (aria-label "Where will you use Aiden?") with cards "Away from home" / "Uses Tailscale on your {computer} and phone." and "On the same Wi-Fi" / "No Tailscale needed. Use the same local network.", in that order.
  - Primary button "Connect a device", or "Add device" when a connection is saved, or "Preparing connection…" while busy.
  - Field "2. Scan to finish", "Aiden prepares the connection and shows a one-time code. Scan it in Aiden On The Go, or enter the setup code instead."
- **Disclosure "{This Mac|This computer} settings"** with summary "{displayName} · {summary}" (`:544-617`): enable switch (aria "Enable Aiden Remote Access", description "Connect Aiden On The Go while Aiden is running.", `InfoHint` "Remote Access security"), "Computer name" with "Shown on paired devices. Identity remains {last 6 of instanceId}." (input aria "Computer display name"), and the Accept connection requests field.
- **FieldSet "Mobile devices"** (`:619-707`): "Add a device" / "Scan a one-time code in Aiden On The Go. Pairing expires after five minutes."; device rows (below); collapsible "Previous connections" `<details>` with rotating chevron (`duration-(--motion-duration) ease-standard`, rotate 180°, no transition under reduced motion).
- **Device row** (`:174-200`): 16 px phone icon (secondary), name `small-strong` truncated, secondary line "{type} · Last seen {date}" / "Removed {date}" / "Finishing connection"; badges Active (green), Finishing (blue), Inactive, Previous; transparent small button "Remove access"; 1 px separator inset 16 px, hidden on last row; highlighted row uses `bg-list-selection`. Dates use `Intl.DateTimeFormat(undefined,{dateStyle:"medium",timeStyle:"short"})`.
- **Disclosure "Connection"** (`:708-838`): "Connection method" / "Choose local Wi-Fi, Tailscale, or both." select (aria "Remote Access connection mode") with "Local Network", "Tailscale", "Local Network + Tailscale"; "Technical details" / "Private API port {port}. Aiden keeps this port stable after a successful start."; "Tailscale Serve" / "Aiden inspects the existing Serve configuration first, never enables Funnel, and never resets unrelated routes." with the route preview or "Preparing the loopback route…" and the status badge/description table in `tailscaleRouteCopy` (`:92-150`) and error mapping in `friendlyTailscaleError` (`:152-171`), copied verbatim.
- **Disclosure "Workspace access"** (`:839-870`): summary "No folders approved" or count; "Approved folders" / "Paired devices can explore only these roots. Hidden and system folders remain excluded. Roots cannot overlap."; empty "No folders are approved for remote browsing."; remove buttons aria "Remove {label}".
- **Dialogs** (verbatim titles/descriptions/confirm labels): setup review "Connect your phone to this {computer}?" with "Enable and show code" (`:871-886`); move port "Move this Remote Access endpoint?" / "Use Another Port" (`:975`); takeover "Take over Aiden's mobile route?" / "Take Over" (`:990`); revoke "Remove this device's access?" / "“{name}” will immediately lose Remote Access. Pair it again to restore access." / "Remove access" (`:1001`); remove root "Remove this approved folder?" / "Remove" (`:1017`).
- **Toasts** (verbatim): "Aiden couldn't draw the pairing code.", "This pairing code was replaced by a newer pairing window.", "Pairing was cancelled because this device was revoked.", "The device connected, but Aiden couldn't close the pairing window.", "Remote Access couldn't be updated.", "This Aiden profile now owns the mobile route.", "Aiden couldn't close this pairing window." (`:261-457`).

### 2.3 Pairing dialog "Pair Aiden On The Go" (`:887-975`)

- Description by lifecycle state: finishing "The code was accepted. Keep Aiden On The Go open while it finishes connecting."; failed "This one-time code was consumed, but Aiden couldn't create the connection. Close and try again."; expired "This one-time code expired. Create a new code to continue."; otherwise "Scan the QR or enter the one-time setup code in Aiden On The Go. Do not share either one."
- QR: `QRCode.toDataURL(payload,{errorCorrectionLevel:"M", margin:2, width:512})` (`:255-258`) drawn at `size-64` (256 pt) with `rounded-card`; disabled QR at 30 % opacity; loading placeholder is a 256 pt `bg-well` card with a spinner; finishing overlay = 32 pt accent spinner + "Finishing connection" (`role=status`, `aria-live=polite`).
- Badge from `remotePairingPresentation` (`renderer/lib/remote-pairing-lifecycle.ts:52-69`): "Expires in M:SS" (blue), "Finishing connection" (blue), "Pairing failed", "Expired", "Pairing cancelled" (red).
- Address well: "Private Tailscale address" or "Nearby computer address", mono endpoint, copy "Copy computer address".
- Setup code well (aria "Manual pairing setup code"): "Enter this code instead", code in mono `heading2` semibold wide tracking, `select-all`; "Code unavailable" + 50 % opacity when disabled; copy "Copy setup code"; helper "Enter this private address and the setup code on your phone or tablet." or "Select this discovered {computer}, then enter the setup code on your phone or tablet."
- Footer status line: "Certificate check {last 8 chars of SPKI before '=' uppercased} · Expires in {n} seconds." with the number in a 3ch right-aligned tabular span, ticking every 1 s (`:267, 956`).
- Lifecycle states (`remote-pairing-lifecycle.ts:7-13`): `unrelated`, `awaiting_scan`, `finishing`, `connected`, `cancelled`, `failed`, `expired` → one explicit Rune state machine (§3.6).

### 2.4 Pairing request sheet, Paired computers, Apps using Aiden

- Pairing request sheet: "Match code" label, approve/deny for one request at a time (`renderer/components/remote-pairing-request-sheet.tsx`).
- Paired computers (`peer-hosts-settings.tsx`): FieldSet "Paired computers" (`:275`); "Add a computer" / "Find another computer running Aiden nearby or on your tailnet, or use a setup code." (`:277-278`); loading `role=status` "Loading paired computers"; error "Couldn't load paired computers. Your saved connections have not been removed." + "Try again" (`:293-294`); empty "No computers yet" (`:299`); row menu "Rename locally…", "Re-pair…", "Restore learned routes", "Forget…" (`:163-172`); rename dialog "Rename locally" / "Only this device uses this name. The other computer keeps its own." (`:210-211`); "Remove learned route?" (`:338-339`).
- Add device sheet (`peer-add-device-sheet.tsx`): discovered list (aria "Discovered computers") with "Paired" badge, "Search again", "Computer address", "Setup code", "Pairing link", "Match code".
- Apps using Aiden (`aiden-mcp-settings.tsx`): skeleton "Reading Apps using Aiden" (`:330`); "Couldn't read the MCP server's status." (`:335`); FieldSet "MCP server" with "Let apps use Aiden" status detail ("Listening on port N", "Off", "Port N is in use", "Couldn't start"), "Address" / "Apps on this {computer} connect here." + "Copy address", "Start again" / "Aiden tries the same port again." (`:348-369`); FieldSet "Apps", "Loading apps…", "Couldn't load your apps. Their access hasn't changed.", empty "No apps yet" (`:380-400`); add dialog "Add an app" / "Aiden makes a token for this app. You'll copy it into the app next." (`:137-138`); token sheet "Copy the token now. Aiden keeps only a fingerprint of it, so it won't be shown again." (`:214`); revoke "Its token stops working right away, and any runs it started stop. To connect it again, add it again and use the new token." (`:429`). Token env name from `renderer/shared/aiden-mcp-token-env.ts`.

### 2.5 Sidebar host pieces (`renderer/components/sidebar-remote.tsx`)

- Availability labels: Connected, Connecting…, Needs re-pairing, Offline (`:20-31`).
- `RemoteHostChip` (`:38-70`): `squircle-control`, min height 28 pt, max width 224 pt, padding 8×2 pt, gap 4 pt, `text-small`; fills: blocked `status-red-surface`, offline `status-warning-surface`, else `control/50` with secondary text; icon 14 pt (KeyRound / CloudOff / Globe) tinted red/warning when not online; title "Runs on {host} · {status}"; screen-reader prefix "Runs on "; suffix " · {status}" only when not online.
- `RemoteHostMarker` (`:73-95`): 20 pt box, 14 pt globe, tertiary; label "On {host}" / "On {host}, offline".
- `MachineBadges` (`:98-115`): only with ≥2 labels, 16 pt pills `rounded-pill bg-control px-1.5 text-mini font-medium text-tertiary`.
- `MachineFilterChip` (`:118-138`): 24 pt pill, clear button aria "Show all computers instead of {label} only", title "Showing {label} only".
- `RemoteHostStatusRow` (`:139-200`): `role=status`, min height 32 pt, `rounded-control`, red or warning surface, button "Connections" (aria "Open Connections to re-pair {host}") when blocked, else "Reconnect" (aria "Reconnect to {host}") with a 14 pt spinner while reconnecting (`motion-safe:animate-spin`).
- List group aria "Unavailable computers", padding 10×8 pt, gap 4 pt (`:211-227`).

All sizes resolve through `renderer/styles.css` tokens; the design-system area owns the token → Rune theme mapping, and these components must use it, never literals.

---

## 3. Rust/Rune design

### 3.1 Principles

- **Headless first, wire-tested.** Everything below the UI is `#![forbid(unsafe_code)]`, has no Rune dependency, and is tested against the shared contract fixtures that iOS (`ios/AidenOnTheGoTests/AidenRemoteContractFixture.swift`) and Android already consume.
- **The OpenAPI document is the route table.** A build script (or a checked-in generated module plus a test that regenerates and diffs it) reads `protocol/aiden-remote/v1/openapi.json` and emits `RouteLabel`, method, template and `x-aiden-capability`/`x-aiden-capabilities`/`x-aiden-any-capability`/`x-aiden-feature` per operation. The router may only dispatch generated routes.
- **Ports, not reach-through.** The remote host is an adapter over the application services other areas own (chat store, agent runtime, workspaces, approvals, schedules, Bots). It consumes them through narrow traits defined in the remote crates, mirroring `AidenRemoteRouterDependencies` (`aiden-remote-router.ts:250-672`), so tests use fakes exactly as the TS tests do.
- **Explicit state machines** (`rune_core::machine::{Attempt, Effects, Seq}`, verified in the Rune checkout `crates/rune-core/src/machine.rs`) for pairing window, pairing lifecycle UI, Tailscale route operation, peer host connection, MCP server status and stream lifecycle. Adopted from opencode-rune's AGENTS.md "Explicit state machines" rule.

### 3.2 Crates

All live under `rust/crates/` (headless) and `rust/features/` (Rune UI), named `aiden-*`.

| Crate | Kind | Purpose | Key dependencies |
| --- | --- | --- | --- |
| `aiden-remote-proto` | headless, no I/O | Wire DTOs (serde, `deny_unknown_fields` on requests, `skip_serializing_if` on optional response keys), `Capability` and `FeatureToken` enums with exact string forms, negotiable vocabulary, error codes and envelope, SSE envelope and event payloads, limits, generated route table, strict JSON reader (duplicate-key rejection), `iso_millis` timestamp formatter, UTF-16/scalar length helpers, context-private field checker (`x-aiden-context-private-response-fields`), client-side parsers used by peers | `serde`, `serde_json` (`preserve_order`), `time` |
| `aiden-remote-crypto` | headless, no I/O | HKDF-SHA256, AES-256-GCM seal/open, X25519 with low-order rejection, manual pairing envelope, Crockford Base32 setup code, pairing-request match code, host commitment, grant envelope, SPKI digest, credential lookup digest (SHA-256 b64url) and scrypt digest (N=32768, r=8, p=1, 32 B), constant-time compare | `hkdf`, `sha2`, `aes-gcm`, `x25519-dalek`, `scrypt`, `subtle`, `base64`, `getrandom` |
| `aiden-remote-tls` | headless, file I/O | Load existing SEC1 PEM CA/leaf keys and certs; create/renew with `rcgen` reproducing the openssl profile (§1.1); `rustls::ServerConfig` with chain; peer `ServerCertVerifier` = private-CA anchor + hostname + validity + EKU + SPKI pin, or system roots for Tailscale; endpoint probe and failure classification with the existing copy | `rustls` 0.23, `rustls-pki-types`, `rcgen`, `p256`, `x509-parser`, `rustls-native-certs` |
| `aiden-remote-host` | headless application layer | `StateRegistry` (document v1 load/validate/save, ≤512 KiB, device limits, revocation fence + drain), `PairingService` and `PairingWindow` machine, `PairingRequestService`, `HandleStore`, `OperationStore` (idempotency), `StreamService` + `StreamJournal` (two files), approvals/questions, chat projections (`project_chat`, `project_chat_summary`, messages window, fork lineage, triage, read markers), `ServerProjection` (grants/serverCapabilities/features audiences), progress projections, host feed, `HostRunRegistry`, workspaces/browser/files/git/schedules adapters, MCP provenance. Port traits listed in §3.3 | `aiden-remote-proto`, `aiden-remote-crypto`, area crates' public traits only |
| `aiden-remote-bots` | headless, later | Bot routes and Bot session projection (revisions 30–71 opt-ins) | `aiden-remote-host` |
| `aiden-remote-server` | headless, network | tokio + hyper 1 server: LAN HTTPS (tokio-rustls) dual-stack listener, Tailscale loopback HTTP listener, connection cap, timeouts, keepalive, port-pair selection, `Origin` refusal, base-path handling, body limits, gzip request (speech) and response, ETag/304, auth + revocation fence middleware, SSE cursor pump, WebSocket upgrade (simulator hub), webhooks, Bonjour publisher (`/usr/bin/dns-sd` child on macOS, `mdns-sd` on Linux), Tailscale controller (CLI), request diagnostics | `tokio`, `hyper`, `hyper-util`, `tokio-rustls`, `flate2`, `tokio-tungstenite`, `mdns-sd` |
| `aiden-mcp-host` | headless, network | Loopback `/mcp` Streamable HTTP JSON-RPC, port selection 49400/50400 + 7, agent-app tokens via `StateRegistry`, the eight tools, provenance | `aiden-remote-host`, `hyper` |
| `aiden-peer` | headless, network | Peer registry/storage, transport (hyper client + `aiden-remote-tls` verifier, request partitions, JSON deadline, SSE reader, raw uploads), discovery (Bonjour browse + `tailscale status --json`), pairing client (setup code, link, X25519 request), `PeerHostMachine` (backoff, stable, wake coalescing, network fingerprint), host feed cache, run subscriptions, intents, operations, project source/clone, peer Bot sessions | `aiden-remote-proto`, `aiden-remote-crypto`, `aiden-remote-tls`, `tokio`, `hyper` |
| `aiden-serve` | binary `aiden` | `serve` lifecycle (lease, stale recovery, ordered start, drain/settle), Unix control socket protocol, admin commands (`remote`, `apps`, `serve status`), terminal QR (`qrcode` crate, same payload), `service install` | all headless crates above + agent/storage areas |
| `aiden-feature-remote-access` | Rune UI | Settings → Remote Access, pairing dialog, pairing request sheet, Accept connection requests field | `rune`, `rune-kit`, `aiden-ui`, `aiden-kernel`, `aiden-remote-host` (via host trait) |
| `aiden-feature-peers` | Rune UI | Paired computers settings, Add device sheet, sidebar host chips/markers/badges/status rows, machine filter chip, remote chat data source adapter | as above + `aiden-peer` (via host trait) |
| `aiden-feature-mcp-apps` | Rune UI | Settings → Apps using Aiden | as above + `aiden-mcp-host` (via host trait) |

`aiden-ui`/`aiden-kernel` are the shared UI foundation and feature kernel the shell and design planners own (mirroring `opencode-ui`/`opencode-kernel`). If they choose other names, only the dependency names change.

### 3.3 Port traits (owned here, implemented by other areas)

```rust
// aiden-remote-host::ports — object-safe, Send + Sync, all async via a small boxed-future alias.
pub trait ChatStorePort {        // storage area
    fn summaries(&self, query: SummaryQuery) -> BoxFut<Result<Vec<ChatMeta>, PortError>>;
    fn read_window(&self, chat: &ChatId, before: Option<&MessageId>, limit: u16) -> BoxFut<Result<ChatWindow, PortError>>;
    fn create(&self, input: NewChat) -> BoxFut<Result<ChatMeta, PortError>>;
    fn patch(&self, chat: &ChatId, revision: Revision, patch: ChatPatch) -> BoxFut<Result<ChatMeta, PortError>>;
    fn delete(&self, chat: &ChatId, revision: Revision) -> BoxFut<Result<(), PortError>>;
}
pub trait TurnPort {             // agent-runtime area
    /// Atomic append + admit + start with a generation owner of kind `Remote { device_id }`.
    fn start_turn(&self, req: StartTurn) -> BoxFut<Result<StartedTurn, TurnRefusal>>;
    fn cancel(&self, turn: &TurnId, source: CancelSource) -> BoxFut<Result<(), PortError>>;
    fn input(&self, turn: &TurnId, mode: InputMode, text: String) -> BoxFut<InputReceipt>;
    fn subscribe(&self, turn: &TurnId) -> TurnEventReceiver; // internal events, projected by `streams::project`
}
pub trait ApprovalPort { /* pending(), respond(id, decision, scope), questions… */ }
pub trait WorkspacePort { /* list/get/create/patch/unregister, folder identity, git summary cache */ }
pub trait ModelsPort { /* configured provider/model projection, agent slider */ }
pub trait SchedulesPort, BotsPort, SpeechPort, FilesPort, GitPort, UsagePort, AnalyticsPort;
```

The agent-runtime area must give every run a `GenerationOwner { kind: Renderer | Remote | Headless, id }` and an event stream rich enough for `streams::project_event` (text/reasoning deltas, tool start/finish with safe names, timeline milestones, approval/question raised/resolved, terminal outcome with provider-failure category). This is the one cross-area contract to settle before v0.2.

### 3.4 Server runtime model

opencode-rune deliberately has no async runtime: `opencode-kit` uses blocking `ureq` agents on `rune_core::task::spawn` threads and wakes the UI with `rune::Waker` (verified: `rune::Waker` re-exported at `crates/rune/src/lib.rs:387`; `rune_core::task::spawn` at `crates/rune-core/src/task.rs:102`). That fits a client. A server holding up to 64 TLS connections, long-lived SSE pumps with drain timeouts and a WebSocket upgrade path is better served by tokio + hyper:

- `aiden-remote-server` owns one multi-thread tokio runtime on a named background thread, started only when Remote (or the MCP server) is enabled, and shut down on disable/quit. No tokio types cross into UI crates.
- The desktop host (`apps/aiden-desktop/src/remote_api.rs`) builds the same `RemoteApi` as `aiden serve` from its own services: `ChatService` over the shared `ChatStore`, the shared `aiden_remote_server::catalog` models/workspaces projections over the profile, `GET /usage` over the desktop `UsageStore`, and a `TurnRunner` that admits a phone turn through the desktop's `ChatTurnAdmission` and registers it with the started `GenerationService`. The desktop generation sink mirrors every event into the phone's stream, saves the settled reply and wakes the window; phone turns use the desktop's own prompt, tools, skills, approval policy, memory and limits. Both hosts share the phone-turn code instead of copying it: `aiden_remote_server::turn_start::start_remote_turn` (owner, admission lease, skill reservation, handoff, and TS's initialization-terminal assistant on a post-handoff failure via `aiden_chat_orchestration::generation::remote_start::persist_remote_start_failure`), `turn_extensions::RemoteTurnExtensions` (`ask_user_question` over the Remote stream, `questions:respond`, the remote audience's tool refusal; the desktop's `DesktopExtensions` delegates to it only while a phone's turn runs on the chat), `turn_input` (steer/follow-up through `GenerationService::admit_run_input`) and `chats::StoreForks` (`chat-fork-v1`). Revoking a device on the desktop runs `revoke_runtime_device` over the served streams and chats, so its runs stop and its pending approvals, questions and uploads go at once. The open window follows a phone's run live; its Stop cancels that run's generation with host authority (TS `runs:stopLocal` → `llmClient.cancel(runId, "user_stop")`, `DesktopRemoteRuntime::cancel_phone_stream`), so the phone sees `cancelled { source: "server" }` without the `reconciling` status its own Stop records, while approvals and questions stay with the phone until the terminal clears them.
- Files, Git and managed worktrees on `aiden serve` (Rust): `serve_startup/workspace_services.rs` builds the shared `AidenRemoteFileService` and `RemoteGitService` over the server's own workspaces, `serve_startup/worktrees.rs` is `remote-worktrees.ts`, and `serve_startup/workspaces.rs` runs the `workspace` command and the phones' changes through one `WorkspaceService`. Each file or Git request is an operation of its phone: removing the phone, changing the workspace's access, removing the workspace or stopping the server stops it, also a push that its remote holds. Two differences from Electron on both hosts: a commit, checkout, branch or push that a phone sends again after a restart gets its first answer (Electron: 410, because the reviewed snapshot was in memory), and `git/compare` takes the branch name that a person types on the phone (`main`, `origin/main`) beside a full ref.
- UI ↔ host communication: the feature host trait sends commands over a channel and receives snapshots (`RemoteSettingsSnapshot`, pairing status, device list) that wake the window with `rune::Waker`, the same pattern opencode-kit uses for its worker (`crates/opencode-kit/src/client/worker.rs:168`).
- The SSE pump mirrors `openCursorSse` exactly: the journal is the queue; `wake()` pulls one bounded batch; writes go through a bounded `hyper` body channel; while the channel is full the pump stops pulling; a 30 s drain timer drops the connection; heartbeats every 15 s.
- `aiden-peer` uses the hyper client on the same runtime (it needs a custom rustls verifier for SPKI pinning, which `ureq` 3.5's TLS config does not expose as cleanly). Its reconnect logic copies opencode-kit's stream-verification idea (`crates/opencode-kit/src/client/streams.rs`: on network change or wake, probe each stream once with a 1 s bound and replace silent ones) on top of Aiden's own backoff constants.

### 3.5 Router shape

```rust
pub struct Router { deps: Arc<RouterDeps>, audience: Audience /* Lan | TailscaleLoopback */ }
impl Router {
    pub async fn handle(&self, req: Request<Incoming>, peer: SourceIdentity) -> Response<Body>;
}
// Generated from openapi.json:
pub enum RouteLabel { Health, PairingManualBootstrap, /* … 116 labels, `Unknown` included … */ TaskTriggerWebhook }
pub struct RouteSpec { label: RouteLabel, method: Method, template: &'static str, grants: Grants, feature: Option<FeatureToken> }
pub static ROUTES: &[RouteSpec];
```

Dispatch: match template → check method → authenticate (bearer + protocol header) → required grants from `RouteSpec` → per-route `wired` predicate (the TS `*Wired`/`holds*` helpers become one `Support` struct computed from deps) → handler. Every handler returns `Result<Reply, RemoteError>` where `Reply` is `Json(Value)` (size-checked, ETag/gzip), `Sse(CursorSource)`, `Bytes{content_type, body}`, `Empty(u16)`, or `Upgrade`. `RemoteError` maps 1:1 to the error envelope.

### 3.6 State machines

```rust
// aiden-remote-host::pairing
pub enum PairingWindow {
    Closed,
    Open { attempt: Attempt, session: SessionId, secret_digest: [u8; 32], manual: ManualCode, transport: Transport, expires_at: Millis },
    Consumed { attempt: Attempt, device: DeviceId, expires_at: Millis }, // exchange won; finishing on device
    Failed { attempt: Attempt },
    Expired { attempt: Attempt },
}
pub enum PairingEvent { Open { … }, Exchange { secret_digest, now }, DeviceCommitted { device }, CommitFailed, Due { attempt, now }, Close, Revoked { device } }
pub enum PairingEffect { WakeAt(Millis), Persist, Notify(PairingStatus) }

// aiden-feature-remote-access::pairing_ui (mirrors renderer/lib/remote-pairing-lifecycle.ts)
pub enum PairingLifecycle { Unrelated, AwaitingScan { seconds_left: u32 }, Finishing { device: Option<DeviceView> }, Connected { device: DeviceView }, Cancelled { device: DeviceView }, Failed, Expired }

// aiden-peer::host
pub enum PeerHostState { Disabled, Connecting { attempt: Attempt }, Online { since: Millis, stable: bool }, Backoff { failures: u32, due: Millis }, Blocked { reason: BlockedReason } }

// aiden-remote-server::tailscale
pub enum RouteOperation { Idle, Inspecting { attempt: Attempt }, Connecting { attempt: Attempt, plan: ConnectPlan }, OutcomeUnknown { recorded: PendingOutcome }, Reviewing { review: TakeoverReview, expires_at: Millis } }

// aiden-mcp-host
pub enum McpServerStatus { Off, Starting { attempt: Attempt }, Listening { port: u16 }, PortInUse { port: u16 }, Failed }
```

### 3.7 Mapping to Rune primitives (verified against the local Rune checkout)

The local checkout is `~/.cargo/git/checkouts/rune-c9b805e9ed8a3730/0d2cad2` (HEAD `0d2cad27…`); the pinned rev `15041b21…` is not in the local git db yet (see §6 risk 2). APIs below exist in that checkout and must be re-verified at the pin.

| Need | Rune API |
| --- | --- |
| Layout of settings rows, wells, dialogs | `rune::el::{col, row, text, icon, el, spacer, rule, hairline}` (`crates/rune/src/lib.rs` re-exports), `rune-kit` `controls::{switch, radio, field, segmented, text_input}`, `overlays::{dialog, select, menu, popover, toast}` |
| QR image | Encode with `qrcode` (`EcLevel::M`, quiet zone 2 modules to match `margin: 2`), rasterize to RGBA8 at 512 px, `rune::ImageCache::rgba(w, h, bytes)` (`crates/rune-image/src/lib.rs:490`), draw at 256 pt with the card radius token. opencode-rune encodes QR the same way for its pairing dialog (`crates/opencode-plugin-runtime/src/qr.rs`), at level L with border 4, so copy the approach, not the parameters |
| Copy setup code / token without leaking to clipboard history | `rune::SecretCopy` / `ClipboardWrite` (`crates/rune/src/clipboard.rs`) |
| Live countdown and status announcements | `rune::el::LiveRegion`, `Tx::wake_at` from the pairing machine's `WakeAt` effect (1 s ticks) |
| Spinners, chevron rotation, reduced motion | `rune::Anim`/`Transition` with the design-system motion tokens; honor `rune::motion_gate` |
| Background work and UI wake | `rune_core::task::spawn`, `rune::Waker`, tracked state in kernel slots (`rune::Tracked`) |
| State machines | `rune_core::machine::{Attempt, Effects, Seq}` |
| Offscreen golden renders | Rune headless tooling (`crates/rune/src/tooling/headless_run.rs`, `tooling::is_headless`) as opencode-rune's `--snap` scenes do (`apps/desktop/src/stories/scenes.rs`) |

### 3.8 What to reuse from opencode-rune

- **Mirror, do not depend:** opencode-rune's crates are OpenCode-protocol-specific (`opencode-kit`'s client speaks OpenCode's server API). Reuse patterns, not crates:
  - `net-trust` (`crates/net-trust/src/lib.rs`): one place builds every TLS client config; Aiden's peer verifier goes in `aiden-remote-tls` with the same "single entry point" guardrail.
  - `opencode-kit/src/client/streams.rs`: tracked streams + verify-on-wake; port the `Track` machine shape.
  - `opencode-runtime/src/pairing.rs`, `opencode-kit/src/pairing.rs`: Add server form machine with `Submitting` carrying the attempt; mirror for the Add device sheet.
  - `opencode-servers` (`registry`, `health`, `home`): multi-server registry and health split from UI → `aiden-peer` registry + `PeerHostMachine`.
  - `opencode-plugin-runtime/src/qr.rs`: QR encoding to modules.
  - Feature layout (`features/<id>` + thin desktop adapter registering slots, overlays, commands) for the three UI crates.
- **Not adopted:** the "no automated tests" policy. Everything here is ported with tests (§4).

### 3.9 Network and privacy rules carried over

- Listeners bind only when Remote is enabled by the person; the MCP listener only when "Let apps use Aiden" is on; nothing starts from listing, startup or onboarding beyond restoring a previously enabled state, exactly as today.
- Speech model downloads stay manual-only with the fixed, hash-pinned URLs and 800 MiB ceiling.
- Diagnostics keep the closed category/status/latency/code shape; analytics go only through the analytics area's registry (no request bodies, ids, paths, prompts).
- Tailscale: never enable Funnel, never reset unrelated Serve handlers, record unknown outcomes before mutating.

---

## 4. Test mapping

Kinds: **U** unit (pure function or machine), **I** integration (real hyper server on an
ephemeral loopback port + tempdir state, real TLS where the TS test uses it), **C** contract
fixture conformance, **G** golden render (Rune headless PNG + accessibility tree assertions,
reference PNG from headless Playwright of the React surface), **E** end-to-end Rune interaction
script, **X** owned by another area or not applicable.

Files are ported 1:1 to `rust/crates/<crate>/tests/<same-stem>.rs` (integration) or a
`#[cfg(test)] mod` (unit), keeping each TS test name as the Rust test name (snake_case) so parity
can be diffed mechanically. Total in scope: **133 files, ~2,250 test cases**.

### 4.1 `main/services` (78 files)

| TS file | Cases | Rust target | Kind |
| --- | --- | --- | --- |
| `aiden-remote-protocol.test.ts` | 88 | `aiden-remote-proto` | C + U |
| `aiden-remote-platform-contract.test.ts` | 1 | `aiden-remote-proto` | C |
| `aiden-remote-sealed-envelope.test.ts` | 7 | `aiden-remote-crypto` | U (vectors) |
| `aiden-remote-pairing.test.ts` | 24 | `aiden-remote-host::pairing` | U + C (manual vector) |
| `aiden-remote-pairing-requests.test.ts` | 22 | `aiden-remote-host::pairing_requests` | U |
| `aiden-remote-pairing-request-host.test.ts` | 5 | `aiden-remote-host` | U |
| `aiden-remote-pairing-requests-router.test.ts` | 8 | `aiden-remote-server` | I |
| `aiden-remote-tls-identity.test.ts` | 6 | `aiden-remote-tls` | I (tempdir, real certs) |
| `aiden-remote-state.test.ts` | 43 | `aiden-remote-host::state` | U + I |
| `aiden-remote-revocation.test.ts` | 1 | `aiden-remote-host` | U |
| `aiden-remote-ports.test.ts` | 2 | `aiden-remote-server::ports` | U |
| `aiden-remote-lan-hostname.test.ts` | 4 | `aiden-remote-server` | U |
| `aiden-remote-service.test.ts` | 79 | `aiden-remote-server` | I |
| `aiden-remote-router.test.ts` | 145 | `aiden-remote-server` | I |
| `aiden-remote-operation-contract.test.ts` | 33 | `aiden-remote-host::operations` | U |
| `aiden-remote-durable-operation.test.ts` | 25 | `aiden-remote-host::operations` | I (tempdir) |
| `aiden-remote-streams.test.ts` | 85 | `aiden-remote-host::streams` | U + I |
| `aiden-remote-chats.test.ts` | 110 | `aiden-remote-host::chats` | U |
| `aiden-remote-chat-http.test.ts` | 3 | `aiden-remote-server` | I |
| `aiden-remote-chat-summaries.test.ts` | 18 | `aiden-remote-host::chats` | U |
| `aiden-remote-chat-progress.test.ts` | 42 | `aiden-remote-host::progress` | U |
| `aiden-remote-chat-progress-authorize.test.ts` | 11 | `aiden-remote-host::progress` | U |
| `aiden-remote-approval-schedule.test.ts` | 9 | `aiden-remote-host::approvals` | U |
| `aiden-remote-approval-plain-words.test.ts` | 3 | `aiden-remote-host::approvals` | U + C |
| `aiden-remote-models.test.ts` | 20 | `aiden-remote-host::models` | U |
| `aiden-remote-memory-settings.test.ts` | 4 | `aiden-remote-host` | U |
| `aiden-remote-workspaces.test.ts` | 14 | `aiden-remote-host::workspaces` | U |
| `aiden-remote-workspace-http.test.ts` | 2 | `aiden-remote-server` | I |
| `aiden-remote-workspace-browser.test.ts` | 6 | `aiden-remote-host::browser` | I (tempdir) |
| `aiden-remote-workspace-git-cache.test.ts` | 11 | `aiden-remote-host::git_cache` | U (fake clock/git) |
| `aiden-remote-approved-roots.test.ts` | 7 | `aiden-remote-host` | I (tempdir) |
| `aiden-remote-opaque-handles.test.ts` | 10 | `aiden-remote-host::handles` | U |
| `aiden-remote-files.test.ts` | 15 | `aiden-remote-host::files` | I (tempdir) |
| `aiden-remote-git.test.ts` | 3 | `aiden-remote-host::git` | I (real git) |
| `aiden-remote-new-worktree.test.ts` | 8 | `aiden-remote-host::git` | I |
| `aiden-remote-schedules.test.ts` | 12 | `aiden-remote-host::schedules` | U |
| `aiden-remote-host-feed.test.ts` | 21 | `aiden-remote-host::host_feed` | U |
| `aiden-remote-host-runs.test.ts` | 28 | `aiden-remote-host::host_runs` | U |
| `host-run-registry.test.ts` | 25 | `aiden-remote-host::host_runs` | U |
| `host-runs.test.ts` | 4 | `aiden-remote-host::host_runs` | U |
| `aiden-remote-tailscale.test.ts` | 41 | `aiden-remote-server::tailscale` | U (fake CLI runner) |
| `aiden-remote-tailscale-route.test.ts` | 9 | `aiden-remote-server::tailscale` | U |
| `aiden-remote-speech.test.ts` | 9 | `aiden-remote-host::speech` | U + I |
| `aiden-remote-live-voice.test.ts` | 17 | `aiden-remote-host::live_voice` | U |
| `aiden-remote-simulators.test.ts` | 15 | `aiden-remote-server::simulators` | I (WebSocket) |
| `aiden-remote-bots.test.ts` | 22 | `aiden-remote-bots` | U |
| `aiden-remote-bot-session.test.ts` | 143 | `aiden-remote-bots::session` | U |
| `aiden-remote-bot-files.test.ts` | 13 | `aiden-remote-bots` | I (tempdir) |
| `aiden-remote-bot-allowed/handoffs/open-work/peers/routine-models/ux/watches.test.ts` (7 files) | 46 | `aiden-remote-bots` | U + C |
| `aiden-mcp-server.test.ts` | 20 | `aiden-mcp-host` | I |
| `peer-transport.test.ts` | 9 | `aiden-peer::transport` | I (real TLS) |
| `peer-bootstrap-transport.test.ts` | 5 | `aiden-peer` | I |
| `peer-pairing-client.test.ts` | 6 | `aiden-peer::pairing` | I |
| `peer-host-pairing.test.ts` | 16 | `aiden-peer::pairing` | I (against `aiden-remote-server`) |
| `peer-host-registry.test.ts` | 29 | `aiden-peer::registry` | U + I |
| `peer-host-manager.test.ts` | 21 | `aiden-peer::host` | U (manual clock) |
| `peer-discovery.test.ts` | 12 | `aiden-peer::discovery` | U (fake browse/CLI) |
| `peer-host-feed-cache.test.ts` | 7 | `aiden-peer` | U |
| `peer-run-subscriptions.test.ts` | 10 | `aiden-peer` | U |
| `peer-intent-store.test.ts` | 4 | `aiden-peer` | U |
| `peer-operation.test.ts` | 17 | `aiden-peer` | U |
| `peer-lan-addresses.test.ts` | 3 | `aiden-peer` | U |
| `peer-project-source.test.ts`, `peer-project-file-io.test.ts` | 6 | `aiden-peer::projects` | I (tempdir) |
| `peer-bot-sessions.test.ts` | 8 | `aiden-peer` | U |
| `peer-remote-chat-{context,control,fork,view}.test.ts`, `peer-remote-new-chat.test.ts` (5 files) | 43 | `aiden-peer` | I (Rust host ↔ Rust peer) |
| `peer-multi-host-acceptance.test.ts` | 1 | `aiden-peer` | I (two hosts) |

### 4.2 `main/handlers` (7 files)

`aiden-remote.test.ts` (9), `aiden-mcp.test.ts`, `peer-host-live.test.ts` (8), `peer-intents.test.ts` (1), `peer-pairing.test.ts` (6), `peer-project-clone.test.ts` (4), `bot-peers.test.ts` (4) → the host-trait adapters in the three feature crates; **U** against fake services (the IPC layer disappears, its validation moves to the feature host trait).

### 4.3 `packages/cli/tests` (15 files)

| TS file | Cases | Rust target | Kind |
| --- | --- | --- | --- |
| `serve-startup.test.mjs` | 15 | `aiden-serve` | I (spawn binary in tempdir) |
| `serve-lifetime.test.mjs` | 21 | `aiden-serve::lifetime` | U + I |
| `service.test.mjs` | 31 | `aiden-serve::service` | U (unit files rendered, no install) |
| `reachability.test.mjs` | 21 | `aiden-serve::reachability` | U |
| `mcp-apps.test.mjs` | 7 | `aiden-serve` + `aiden-mcp-host` | I |
| `inbox-host.test.mjs` | 3 | `aiden-serve` | I |
| `workspace-folder-missing.test.mjs` | 5 | `aiden-serve` | I |
| `server-visuals.test.mjs` | 8 | `aiden-remote-host::visuals` | U |
| `analytics.test.mjs` | 47 | `aiden-serve::analytics` | U (registry events only) |
| `parity.test.mjs` | 121 | `aiden-serve` | I (desktop/serve parity of shared routes) |
| `daemon-turns.test.mjs` | 84 | `aiden-serve` with the agent-runtime area | I |
| `runtime.test.mjs` | 20 | agent-runtime area | X |
| `extensions.test.mjs` | 4 | agent-runtime area (pi extensions) | X |
| `background-subagents.test.mjs` | 19 | agent-runtime area | X |
| `bundle.test.mjs` | 11 | N/A (JS bundle shape); replaced by `cargo build -p aiden-serve` + binary smoke | X |

### 4.4 Renderer (28 files)

| TS file | Rust target | Kind |
| --- | --- | --- |
| `renderer/components/settings/remote-access-settings.test.tsx` (23) | `aiden-feature-remote-access` | G + E |
| `renderer/components/remote-pairing-request-sheet.test.tsx` (5) | `aiden-feature-remote-access` | G + E |
| `renderer/lib/remote-pairing-lifecycle.test.ts` (4), `remote-connection-status.test.ts` (2), `remote-settings-polling.test.ts` (2), `remote-approval.test.ts` (4) | `aiden-feature-remote-access` | U |
| `renderer/components/settings/aiden-mcp-settings.test.tsx` (11), `renderer/shared/aiden-mcp-token-env.test.ts` (2) | `aiden-feature-mcp-apps` | G + E, U |
| `renderer/components/sidebar-remote.test.tsx` (5), `remote-connection-popover.test.tsx` (3) | `aiden-feature-peers` | G |
| `renderer/lib/sidebar-remote-groups.test.ts` (13), `peer-connections.test.ts` (12), `remote-bot-seen.test.ts` (7), `bot-peers-api.test.ts` (2), `renderer/shared/peer-project-clone.test.ts` (1) | `aiden-feature-peers` | U |
| `renderer/lib/hosts/{remote-queue-fence,remote-turn-selection,remote-new-chat,peer-host-feed-state,remote-bot-session,remote-stream-translator,remote-chat-mapper}.test.ts` (7 files, 108) | `aiden-feature-peers::hosts` | U |
| `renderer/lib/hosts/use-peer-host-sidebar.test.tsx` (3) | `aiden-feature-peers` | U (machine) |
| `renderer/main/remote-chat-view.test.tsx` (30), `remote-bot-chat-view.test.tsx` (31), `remote-new-chat-view.test.tsx` (11), `remote-chat-images.test.tsx` (4), `peer-project-clone-dialog.test.tsx` (3), `bots/bot-peers.test.tsx` (10) | `aiden-feature-peers` with the transcript area | G + E |

### 4.5 Scripts and e2e (5 files)

| File | Rust target | Kind |
| --- | --- | --- |
| `scripts/docs-contract.test.mjs` (3) | `aiden-remote-proto` | C: generated route table ↔ OpenAPI ↔ API doc endpoint list |
| `scripts/aiden-remote-lan-transport-spike.test.mjs` (7) | `aiden-remote-server` | I (TLS chain/pin acceptance) |
| `tests/e2e/remote-access-lifecycle.spec.ts` (4) | `aiden-feature-remote-access` | E (Rune headless interaction script) |
| `tests/e2e/peer-project-clone.spec.ts` (1), `tests/e2e/bot-peers.spec.ts` (1) | `aiden-feature-peers` | E |

### 4.6 New tests the port needs (no TS twin)

- **Route-table parity:** every OpenAPI operation has exactly one `RouteSpec` with matching grants; every TS `AIDEN_REMOTE_ROUTE_TEMPLATES` entry maps to a `RouteLabel`.
- **Cross-implementation contract runs:** run the iOS `AidenRemoteContractFixture` decoders (on CI macOS) and the Android contract tests against responses recorded from the Rust host, so "a shipped client accepts it" is tested, not inferred.
- **Electron ↔ Rust state compatibility:** load every state file the TS tests write (`aiden-remote-v1.json`, operations, stream journal, TLS identity), round-trip it, and assert the TS loader still accepts the result (byte-for-byte where the TS writer is deterministic).

---

## 5. v0.1 cut

The v0.1 user journey (launch → sidebar of existing chats → open chat → send prompt → streamed
reply with tool calls and approvals → settings basics) does not touch the network edge. Shipping
a Remote host in v0.1 would add the largest wire-compatibility surface of the whole port for a
journey that does not need it. So the v0.1 cut for this area is **headless foundations plus
guarantees that the v0.1 app does no harm**, and no Remote UI.

### 5.1 In v0.1

1. **`aiden-remote-proto`**: DTOs for the chat, message, stream-event, approval, error, server and capability shapes (not Bots, files, git, schedules, speech, simulators yet); generated route table; strict JSON reader; `iso_millis`; length helpers. Tests: the `contract.json` sections for `health`, `server`, `chatSummaries`, `chat`, `turnStart`, `streamStatus`, `streamApproval`, `streamInput`, `events` and the error envelope, plus `aiden-remote-platform-contract.test.ts` and the docs/route-table parity test.
2. **`aiden-remote-crypto`**: complete, with `aiden-remote-sealed-envelope.test.ts` and the manual pairing vector.
3. **`aiden-remote-host::streams::project_event`**: the pure projection from the agent runtime's turn events to wire SSE events (including timeline folding to ≤200 steps), tested against `contract.json` `events`. This forces the agent-runtime area's event model to carry everything Remote needs while it is still cheap to change.
4. **`aiden-remote-host::state` read-only loader**: parses and validates `aiden-remote-v1.json` (and refuses to write). Used only to answer "is Remote enabled in this profile?" so the app can tell the person, not to serve.
5. **Do-no-harm rules for the v0.1 app**, enforced by a test that runs the app headless against a fixture profile and diffs the data directory: v0.1 never creates, rewrites or deletes `aiden-remote-v1.json`, `aiden-remote-operations-v1.json`, `aiden-remote-streams-v1*.json`, `aiden-remote-identity/`, `aiden-mcp-chat-provenance.json` or the peer-host store; binds no port; publishes no Bonjour record.
6. **Settings navigation:** Remote Access, Paired computers and Apps using Aiden are hidden in v0.1 through the host-capability mechanism (the same way `mcpServer` hides Apps using Aiden today, `main/services/host-platform-capabilities.ts:33, 81`), so every surface that is shown is identical and none is a stub.

v0.1 test files ported (fully or the in-scope sections): `aiden-remote-protocol.test.ts` (fixture and chat/stream/error sections), `aiden-remote-platform-contract.test.ts`, `aiden-remote-sealed-envelope.test.ts`, `scripts/docs-contract.test.mjs`, the stream-projection cases of `aiden-remote-streams.test.ts`, and the load/validate cases of `aiden-remote-state.test.ts`.

### 5.2 Later milestones

- **v0.2, phone core loop (wire-compatible host):** `aiden-remote-tls` (reuse the Electron identity, same pin), `aiden-remote-server` LAN listener + Bonjour, state registry read/write with revocation fence, pairing window + QR + manual setup code + exchange, `/health`, `/server` audiences and features, `/device/*`, `/chat-summaries`, `/chats` CRUD + messages window, turns, attachments, streams + SSE + journal, approvals and questions, stream inputs, `/models`, `/workspaces` read, idempotency/operation store, read markers. UI: Settings → Remote Access (Local Network only) and the pairing dialog, identical to §2.2–2.3. Validated with real iOS and Android builds against a Rust host.
- **v0.3, full desktop host parity:** Tailscale controller and all its UI states, pairing requests + sheet, workspace browser + handles + approved roots, workspace CRUD, files, Git, new worktree, schedules + schedule cards, progress (tasks/agents and the `agents:*` opt-ins), host feed + run streams + run control, triage/inbox signals, fork, context pressure, skills, approval cards/plain words/approval settings, `aiden-mcp-host` + Apps using Aiden.
- **v0.4, peers:** `aiden-peer` (registry, transport, discovery, pairing client, host machine, feed cache, run subscriptions, intents, operations, project clone) and `aiden-feature-peers` (Paired computers, Add device sheet, sidebar host chips/markers/status rows, machine filter, remote chat view, remote new chat).
- **v0.5, Bots and media over Remote:** `aiden-remote-bots` (all Bot routes and opt-ins), speech transcription and model setup, Read Aloud, Live voice, simulators (WebSocket hub), webhooks, spending, visual viewer documents, browser recordings, keep-awake, app controls.
- **v0.6, headless server:** `aiden-serve` binary (serve lifecycle, control socket, admin commands, terminal QR, reachability check, service install, server analytics), at parity with `packages/cli` once the agent-runtime area has a Rust runtime for it.

---

## 6. Risks and open questions

### Risks

1. **Strict mobile decoders.** iOS/Android reject unknown keys in allowlisted DTOs and private-looking field names. One `serde` default (`null` instead of omission, a stray `#[serde(flatten)]`) breaks shipped phones. Mitigation: fixture conformance (C), recorded-response runs through the real iOS/Android decoders, and no `Option` field without `skip_serializing_if`.
2. **Rune pin not available locally.** The workspace pin is rev `15041b21d7f9728c9c9284be4871d6c0924f11b9`; the local cargo git db and checkout hold only `0d2cad27…`. Rune APIs cited in §3.7 were verified against that checkout and must be re-checked once the pinned rev is fetched.
3. **Two runtime models.** opencode-rune has no tokio; this area adds tokio + hyper on background threads. Keep tokio out of UI crates, start the runtime lazily, and measure idle CPU and binary size.
4. **TLS identity continuity.** Electron's keys are SEC1 PEMs made by openssl; `rcgen` must load and keep them (via `p256`), renew the leaf with the same key, and keep EKU/SAN/basic-constraints shape, or every paired phone must re-pair.
5. **JS-isms in the contract.** `toISOString` millisecond timestamps, UTF-16 length limits, `JSON.stringify` number formatting, duplicate-key rejection (serde_json accepts duplicates by default), weak ETags over the exact serialized bytes, single-member gzip (`flate2::GzDecoder`, not `MultiGzDecoder`), Node's header/timeout semantics.
6. **Scrypt on every auth.** N=32768 costs ~32 MiB and tens of ms per verify; the TS registry caches through the fast SHA-256 lookup digest and fences concurrent derivations. Port the same caching or the router stalls under SSE reconnect storms.
7. **Two apps, one profile.** If the Rust app and the Electron app share a user-data directory and both run, they will fight over ports and state files. v0.1's read-only rule avoids corruption; v0.2 needs a profile lock shared with Electron or a separate profile.
8. **Area size.** ~60k production and ~63k test lines; Bots alone are ~15k. Without the generated route table and port traits, the router becomes a 6,500-line match in Rust too.
9. **Platform tools.** `/usr/bin/dns-sd`, `tailscale` CLI JSON, `scutil --get ComputerName`, and Linux mDNS behave differently from `bonjour-service`; conflict renaming and readiness detection need their own tests.
10. **Cross-area contract.** Remote needs the agent runtime's generation owner, turn events, approval scopes and host-run registry; storage's chat metadata index and read markers; workspaces' folder identity. If those areas settle shapes without this spec, v0.2 pays for a refactor.

### Open questions

1. Does the Rust desktop share Electron's user-data directory (and so its Remote state, TLS identity and paired devices), or start a fresh profile and import? Coexistence preserves phone pairings; a fresh profile forces re-pairing.
2. Is `aiden-serve` meant to replace `packages/cli` (which AGENTS.md defines as a TS, pi-pinned, serve-only package), or does the Rust port cover the desktop only and keep the TS server? This decides whether v0.6 exists.
3. What `contractRevision` should a partial Rust host report from `/health?detail=host`? Clients gate on `features` and `serverCapabilities`, but iOS tests read `contractRevision` too (`ios/AidenOnTheGoTests/AidenRemotePhase0Tests.swift` and others). Options: report 73 and rely on feature gating, or report the highest revision whose required surface is complete.
4. Should Remote Access be visible but off in v0.1 (honest, but a surface the person cannot use), or hidden through host capabilities as proposed?
5. Is tokio + hyper acceptable in the Rune app, or should the server follow opencode-rune's thread-per-connection blocking style (64 connections is within reach) to keep one runtime model?
6. Should `rcgen` replace the openssl CLI for new identities (no external tool needed on Linux servers) given the cert bytes would differ from Electron-made ones while keeping the same profile?
