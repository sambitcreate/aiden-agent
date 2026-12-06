# aiden-server

The headless Aiden Remote server (v0.1). It serves the phone's core loop over the same profile,
TLS identity and paired devices as Aiden Agent, with no window. Routes come from the generated
table in `aiden-remote-proto`; the library is `crates/aiden-remote-server`.

## Commands

All commands accept `--profile-dir <dir>` (Electron's `--user-data-dir`). Without it the profile
resolves as Aiden Agent does: the packaged profile in a release build, `Aiden Agent Dev` in a
debug build, `AIDEN_PORTABLE` and `AIDEN_E2E_USER_DATA` included.

```sh
cargo run -p aiden-server -- serve [--profile-dir <dir>] [--port <even port>]
cargo run -p aiden-server -- pair  [--profile-dir <dir>] [--port <even port>]
cargo run -p aiden-server -- status [--profile-dir <dir>]
cargo run -p aiden-server -- revoke <device-id> [--profile-dir <dir>]
```

- `serve` takes the profile lease (`aiden-rust.lock`), loads the TLS identity from
  `<userData>/aiden-remote-identity` (the same SPKI pin phones already trust) and listens on the
  committed LAN port, else 49220 (production) or 50220 (development) and their candidates. A
  committed port is used as saved, including a legacy odd port or 65535. On a fresh profile, a
  candidate that another process holds on IPv4 loopback is skipped, and the first port that binds
  is committed. If the commit fails, the listener stops before the error is reported. While
  serving, the identity is reloaded daily and a leaf inside its 7-day renewal window is reissued
  with the same key and served without a restart. SIGINT or SIGTERM drains open requests and
  streams for up to 30 s and exits.
- `pair` opens a five-minute pairing window: it prints a terminal QR code and the manual setup
  code, and exits once a phone pairs, the window expires or you press Ctrl-C. It needs the lease
  too, so stop `serve` first.
- `status` prints who holds the profile, the saved port and the paired-device count. It never
  prints tokens, keys or pins.
- `revoke` runs the Remote revocation transaction (`revokeAidenRemoteRuntimeDevice`) for one
  paired device and prints `{"revoked":true|false}`: the device's `revokedAt` is saved first, its
  streams are cancelled and removed, and its pending approvals are denied. Every authenticated
  route and the event stream then answer 403 `credential_revoked` ("This device was revoked in
  Aiden Settings."), and an open event stream closes. It needs the lease too, so stop `serve`
  first: v0.1 has no control socket into a running server (TS `aiden remote revoke` reaches the
  running daemon).

Phone turns send the TS workspace prompt (`assembleWorkspacePromptWithMemory`): the chat's folder,
the ask approval mode and its coding tools, with the workspace's always-on memory facts last, read
only from `<aidenConfigDir>/memory/memory-v1.sqlite` and gated by `memoryEnabled`. The Git branch is
not read yet, so the prompt omits it. Each run is owned by the paired device through
`createRemoteChatGenerationOwner` (a hashed `remote:` document id, never the device id).

Logs carry only the route category, status class, latency and error code.

## The Electron lease caveat

Aiden Agent and `aiden-server` must never write the same profile at once:

- `serve` and `pair` refuse to start while Electron's `SingletonLock` names a live process, or
  while `aiden-desktop` or another `aiden-server` holds `aiden-rust.lock`.
- While serving, the server checks `SingletonLock` every second. When Aiden Agent opens the
  profile, the server stops admitting requests, drains and exits.
- Electron does not take `aiden-rust.lock`. Starting Aiden Agent first is always safe; starting it
  while `aiden-server` runs makes the server step aside within about a second.

The server writes only what `WriteAllowlist::server()` allows: the chat store, the Remote state
document (`aiden-remote-v1.json`), the TLS identity, the usage ledger and the run journals and
effect store under `rust-runs/`. Debug builds assert this on exit.

## v0.1 routes

Wired: `GET /health`, `POST /pairing/manual-bootstrap`, `POST /pairing/exchange`, `GET /server`,
`PATCH /device/identity`, `POST /device/capabilities`, `GET /chat-summaries`, `GET`/`POST /chats`,
`GET /chats/{chatId}`, `GET /chats/{chatId}/messages`, `POST /chats/{chatId}/turns`,
`GET /streams/{streamId}`, `GET /streams/{streamId}/events`, `POST /streams/{streamId}/cancel`,
`GET /streams/{streamId}/approval`, `POST /approvals/{approvalId}/respond`, `GET /workspaces`,
`GET /workspaces/{workspaceId}`, `GET /models` and `GET /usage`.

Every other route in the table authenticates and answers 404 `not_found` ("This endpoint is
unavailable."). That includes
`GET /chats/{chatId}/attachments/{attachmentId}/content`. Chat projections still list image
attachments, as TS does, but the phone cannot load their bytes from this server until the
attachment route lands (v0.2). `/server` advertises only what is wired: the chat-summaries, messages-window and
visuals features, and `stream:snapshot-reasons` as the one opt-in capability. There is no Bonjour
and no Tailscale; phones reach the server on the LAN endpoint saved at pairing.

Capabilities differ from Electron in one deliberate way. Electron advertises every legacy grant
(`workspace:browse`, `files:*`, `git:*`, `schedule:*` and the rest); v0.1 advertises only
`server:read`, `chat:read`, `chat:write`, `approval:respond` and `workspace:read` in
`serverCapabilities`, and the pairing exchange tells the phone only those. The state document still
stores Electron's full legacy grant, so a phone paired here keeps every surface when Aiden Agent
serves the profile again. Without this, the iPhone home would load `/scheduled-tasks` (it does so
whenever `schedule:read` is negotiated) and show the unavailable error as a banner.

Tools: a chat whose workspace has a folder gets the v0.1 coding tools (`read_file`, `list_dir`, `glob`, `grep`,
`write_file`, `edit_file`, `run_command`). Writes and commands ask; the phone answers through
`POST /approvals/{approvalId}/respond`.

## Phone core-loop audit (read-only)

Audited against `ios/AidenOnTheGo` and `android/app` at `bdb4b26c6`.

Hard failures (the phone shows an error or drops the connection when the route fails):

| Route | iOS call site | Android call site |
| --- | --- | --- |
| `POST /pairing/manual-bootstrap`, `POST /pairing/exchange` | `AidenRemoteCoordinator` pair | `AidenRemoteCoordinator` pair |
| `GET /server` | `AidenHostConnection` connect and after negotiation | `AidenRemoteCoordinator` connect |
| `POST /device/capabilities` | `AidenHostConnection` negotiation (`try`, then re-reads `/server`; a different `instanceId` fails pairing) | coordinator negotiation |
| `GET /workspaces` | `AidenRemoteCoordinator` connect (`try`), `AidenHostConnection.refreshWorkspacesForPoll` | workspace home |
| `GET /chat-summaries` | `AidenHomeModel` home load (falls back to `/chats` only when the feature is not advertised) | `AidenRemoteClient` summaries page |
| `GET /chats/{id}`, `GET /chats/{id}/messages` | `AidenChatViewModel` open chat | `AidenChatViewModel` |
| `POST /chats` | `AidenNewWorkChatFlow`, `ContentView` | new chat |
| `POST /chats/{id}/turns`, `GET /streams/{id}/events` | chat send and stream | `startTurn`, SSE parser |
| `POST /streams/{id}/cancel` | chat stop | `cancelStream` |
| `GET /streams/{id}/approval`, `POST /approvals/{id}/respond` | `AidenAlertActionResponder`, `AidenPendingPromptLoader` | approval sheet |

Soft failures (shown as a banner or skipped):

- `GET /models` and `GET /usage` load in parallel with the chat list; a failure sets the home
  error text but the list still renders.
- `PATCH /device/identity` is `try?` on iOS.
- `GET /streams/{id}` (Live Activities) is `try?` after the first read.
- `GET /scheduled-tasks` loads only after `schedule:read` is negotiated, which v0.1 never
  advertises (see Capabilities above).

Everything gated by a capability or feature the server does not advertise (Bots, inbox, routines,
schedules, attachments, skills, app panels, agents, spending, keep-awake, memory, Git) stays hidden
on both phones, so the unavailable 404s are not reached from the core loop.
