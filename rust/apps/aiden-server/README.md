# aiden-server

The headless Aiden Remote server (v0.2). It serves the phone's core loop over the same profile,
TLS identity and paired devices as Aiden Agent, with no window. Routes come from the generated
table in `aiden-remote-proto`; the library is `crates/aiden-remote-server`.

## Commands

All commands accept `--profile-dir <dir>` (Electron's `--user-data-dir`). Without it the profile
resolves as Aiden Agent does: the packaged profile (`Aiden Agent` / `~/.aiden`) in a release build,
`Aiden Agent Dev` (`~/.aiden-dev`) in a debug build, honouring `AIDEN_RUNTIME_PROFILE`,
`AIDEN_CONFIG_DIR`, and `AIDEN_DEV_GLOBAL_SHORTCUTS` (`rust/crates/aiden-profile/src/runtime.rs`).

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
  first: there is no control socket into a running server yet (v0.6; TS `aiden remote revoke`
  reaches the running daemon).

Phone turns send the TS workspace prompt (`assembleWorkspacePromptWithMemory`): the chat's folder,
the ask approval mode, its coding tools and skills, with the workspace's always-on memory facts
last (shared `<aidenConfigDir>/memory/memory-v1.sqlite`, gated by `memoryEnabled`). The Git branch
is not read yet, so the prompt omits it. Turns also get the v0.2 tools: `web_search`/`web_fetch`
(`<agentDir>/web-search.json`), `background_job` (a command's leftovers become jobs; running jobs
are recovered at startup), lazy MCP servers from the portable config (never started at launch or
listing), and the extensions (`ask_user_question` over the
stream, todo, btw, advisor, `render_ui` and `render_artifact`, `display_image`, the `AGENTS.md` refresher).
A visual reaches the phone as a picture (`chat-visuals-v1`), which needs Chrome or Chromium on the
server's computer; without one the model
is told to answer in text. A turn thinks as hard as the phone asked, else
as `modelThinkingLevels` and `defaultThinkingLevel` of `<agentDir>/settings.json` say, and sends each of
its steps while it runs (`chat:timeline`). Every advisor request is journalled in
`<agentDir>/advisor/advisor-attempts.json` before it goes out and counted in `usage.json` after it.
Each run is owned by the paired device through
`createRemoteChatGenerationOwner` (a hashed `remote:` document id, never the device id).

Logs carry only the route category, status class, latency and error code. `serve.log` keeps 10 MiB;
what was in it before is in `serve.log.1`. Every key the server reads (stored providers, web search,
images, voice and the environment) and every secret in a `models.json` header is masked in command output, provider errors and logs, also one
without a known shape.

## Commands on the agent folder

These read and write `<agentDir>` in the formats of main's `packages/cli`:

- `provider import <models.json>` adds to the configured providers, checks the result before it is
  saved and prints only the ids. `remote devices` prints the public fields of each phone.
- `worktree create|remove` uses the registry the desktop app uses (`managed-worktrees.json`) and
  never removes changes that are not committed. `create` first checks that the disk has room, and
  makes its folders open to you only.
- `auth login <id> oauth` signs in to a provider account: `anthropic`, `github-copilot`, `kimi-coding`,
  `meta`, `openai` (ChatGPT), `openrouter`, `radius` or `xai`. It prints the address and the code, and
  asks its questions, on stderr. The account is saved only when the sign-in is complete.
  A turn refreshes it when it is about to expire. Stopping the turn does not lose the new token, and
  an account that can't be read is an error, never a reason to use a key from the environment.
  After a sign-in, with an account or a key, the provider's model list is fetched as below; when that
  fails you are signed in all the same and `warning` says so.
- `catalog refresh` fetches the model lists of the providers that are set up from pi.dev, at most once in
  four hours, and saves them in `models-store.json`, which `packages/cli` uses too. No key is sent.
  `serve` and every other command only read that file; a change counts from the next request, without a
  restart. A list that can't be fetched is named in `errors` and stays as it was.
- Google Vertex AI is not offered, because this app can't talk to it yet. What `models.json` and `auth.json`
  hold for it stays, and a chat, Bot or routine that uses it says why it doesn't run.
- `mcp preset <id>` and `mcp add` save the server and print `{"saved":"<id>"}`. At startup an old
  `mcp.json` moves into `aiden-mcp.json` only when every server in it is valid and none differs;
  else both files stay, no MCP server is used, and `serve` asks you to reconcile the two files. It
  looks again at the next chat, Bot turn or scheduled run, so no restart is needed.
- `mcp login <id>` signs in one server entry, as the desktop app does: with the scope and the resource
  that the server names, and the scopes it had before. The sign-in counts only for that entry's address,
  authorization server and client id; after another of them changes, sign in again. Turns, Bots and
  scheduled runs use it and renew it. They read the entry and the sign-in again before each call, so one
  that `aiden mcp` removes, switches off, changes or signs out takes no more calls, also in a turn that
  has begun.
- `speech status|download <id>|select <id>|delete <id>|transcribe <pcm16-file> <model-id>` runs speech
  recognition on this computer. A model is downloaded only when you ask for it here or on a paired phone,
  from the fixed address and checked against the size and SHA-256 built into the app. Models are in
  `voice-models/` and the choice is in `speech.json`; a stopped download goes on where it was. The file
  holds at most 60 s of 16 kHz mono PCM16. Stop `serve` first. While it runs, a paired phone does the
  same through `/speech`. The engine runs in a process of its own and is looked for in `resources/`
  next to `aiden-server`: `sherpa-onnx-<platform>-<arch>/` and `speech/silero_vad.onnx`
  (`SHERPA_ONNX_LIBRARY` names another library). Without it, `status` answers `"ready": false` and
  `transcribe` fails; the reason is written to stderr, also by `serve`.
- `search <words>` lists the sessions, imported ones too, whose title and first message have every
  word. `export <session.jsonl> [file]` writes the current branch as `.aiden-chat.json`, from a Pi
  journal or from a chat journal of this server or the desktop app.
  `import <file>` reads such a file, a Pi journal, or a chat journal of the desktop app, at most
  64 MiB, and writes a new Pi journal under `sessions/import-<id>/`. Neither changes its source.

## Run one task

`aiden-server run --provider <id> --model <id> < task.md` works as
[`aiden run`](../../../packages/cli/README.md#run-one-task) does, with these differences:

- With `--json` a retried provider failure also prints `auto_retry_start` and `auto_retry_end`.
- The version in the `--json` session header is that of the Rust journal, 4.
- `models.json` may have comments and trailing commas. A model without limits gets 128,000 tokens of context
  and 16,384 of output. An `apiKey` or a header can name a variable (`$NAME` or `${NAME}`), but not a command:
  `!command` as a key is refused, never sent. `modelOverrides` count in full.
- `SYSTEM.md` in the agent folder takes the place of the short system prompt and `APPEND_SYSTEM.md` is added to
  it, for chats, tasks and Bots. A `~` at the start of `AIDEN_CODING_AGENT_DIR` is the home folder.
- `compaction_end` carries the summary, the token counts and what the summary cost, but no
  `firstKeptEntryId`.

## What a workspace chat is offered

This holds for the chats of `aiden serve` and for `aiden run`, not for Bots, which have only their own tools.

- With Full access the model gets `read_file`, `edit_file`, `write_file` and `run_command`, and a short
  prompt. With Ask it also gets `list_dir`, `glob` and `grep`, and must describe each command for the
  approval card. A scheduled run keeps the search tools at either permission.
- The tools of the chat's connectors are declared from the start. `todo`, `advisor`, `render_artifact`,
  `render_ui`, `web_search` and the memory tools wait behind `load_tools`, which never asks. A loaded tool
  stays declared for the chat, also after a compaction. Always-on memory facts come last in the prompt, so
  that a changed fact leaves the cached start of it alone.
- The output of a long command is cut in the middle. With Full access the whole of it, up to 2 MiB and with
  credentials masked, is in `aiden-cmd-output-serve-<id>.log` in the temporary folder while the turn runs,
  and the model is told where. Only this user can read the file. A turn keeps the newest eight; they go when
  it ends, and the next start removes what a killed server left.

## The Electron lease caveat

Aiden Agent and `aiden-server` must never write the same profile at once:

- `serve` and `pair` refuse to start while Electron's `SingletonLock` names a live process, or
  while `aiden-desktop` or another `aiden-server` holds `aiden-rust.lock`.
- While serving, the server checks `SingletonLock` every second. When Aiden Agent opens the
  profile, the server stops admitting requests, drains and exits.
- Electron does not take `aiden-rust.lock`. Starting Aiden Agent first is always safe; starting it
  while `aiden-server` runs makes the server step aside within about a second.

The server writes only what `WriteAllowlist::server()` allows (master plan 4.7): the chat store
(including `chat-read-markers.json`, `chat-triage.json` and the image-sweep marker), the Remote
state, operations and stream journals, the TLS identity, usage and spending, tool approval rules,
the tool-effect journal and verification evidence it shares with Aiden Agent
(`pi-runtime-effects-v1.sqlite`, `pi-verification-*`, `workflow-evidence.json`), `rust-runs/` (run
journals, Pi compaction sessions), and the v0.2 shared files (`logs/`, `tool-output-spills*`,
`background-jobs/running.json`, `prompt-section-key`, the memory database). Debug builds assert this on exit.

### Chats of the npm server

Both servers keep a chat's session in `daemon-chats/journals/<sha256 of the chat id>.jsonl`, the npm
server in Pi's format (version 3). The first message here writes it again in the format of this server
(`src/daemon_turns/npm_session.rs`) and keeps the old file beside it as `.npm-backup`. How to go back is
in [`docs/electron-cutover.md`](../../../docs/electron-cutover.md#user-backup--rollback-procedure).

While a workspace is being changed or removed, no chat is made in it, moved into or out of it, or forked
there. A chat with a running reply can't move.

### Bots

Without durable Bots, a Bot answers in ordinary chats, and works there with what the person gave it: its
folders, command line, connections, skills, web search, helpers and the model for pictures. Each turn keeps
the access it started with, so a call after that access changed is refused. The code is in
`src/serve_startup/bot/old_chats.rs`.

With durable Bots on (`aiden bots enable-durable`), each Bot lives in `bots/<encoded id>/`, in the
files Aiden Agent and the npm CLI use: the conversation in `session.sqlite`, memory in `MEMORY.md`
(the Bot's notes) and `USER.md` (what it knows about the person). Only one of these apps can have the
profile open at a time.

Earlier versions of this server kept the conversation in `bot-service/sessions/<id>.json` and one
`memory.md` in the Bot's folder. The server brings each over once, when it first opens that Bot, and
removes the old files only when the Bot is deleted. An unanswered message keeps waiting, a turn that
was cut off waits for Resume, and a message sent again under the same request id is not answered twice.
`session.sqlite.serve-import` beside the conversation says it was brought over; it stays true when a
damaged `session.sqlite` is moved aside, so no old message runs again. If the old conversation itself
is damaged, the Bot starts without it, `serve.log` says so, and the import is tried again the next time
the Bot is opened. Old notes are added after what `MEMORY.md` holds, which is never rewritten.

A message whose turn failed may be sent again under the same request id and then takes the failed one's
place. Stopping the server answers no question for the person: the turn waits for Resume and asks
again. At a start, the folder of a Bot that no longer exists is removed only if it holds nothing but
its conversation; anything else in `bots/` stays and is named in `serve.log`.

A Bot's files are now in its managed home under `bot-service/homes/`, as with the npm CLI. What it made in
`bots/<id>/workspace` before is copied there when the server first opens the Bot, and each copy is compared
with the original before the Bot gets it. The old folder is not changed. A file whose name is taken in the
new home stays only in the old folder, and `serve.log` says so.

`aiden bots delete` removes the Bot, its conversation, memory and home, and what earlier versions kept of
it: the old conversation, `bots/<id>/workspace` and `memory.md`. Any other file in `bots/<id>` stays. If
something can't be removed, the command says so and the next start goes on with the deletion.

What a Bot may use is saved in the npm CLI's capability store: `bot-service/`, with
`authority/bot-anchor.json` and `authority/bot-bootstrap.json`. A store that can't be read, or whose
anchor doesn't match, turns every Bot off. It is never replaced by an empty one. No Bot runs before the
full-access notice is answered: `aiden bots notice` prints its version, and `aiden bots acknowledge` takes
exactly `{"version":"<that version>","decision":"continue_full","confirmedForeground":true}`.
`"customize_first"` allows only Bots whose access was chosen.

Earlier versions of this server kept grants in `authority/bot-grants.json`, the notice in
`authority/bot-notice.json` and extra limits in `bot-meta.json`. These aren't brought over. The notice has
to be answered again, and a Bot that had limits there refuses to work until its access is saved again. An
access file for `aiden bots create`, `access` or `chat-access` with a key or value this version does not
know is refused, so a limit in it is never dropped. That also holds for keys beside `access`, which the
npm CLI ignores. If one of the two old limit files can't be read or isn't a JSON object, no Bot works
until it is repaired or removed.

Each turn and each tool call asks for the Bot's access anew. A changed grant, connection, sign-in,
provider or approved folder ends the work that stood on the old one.

A paired phone opens a Bot's conversation as with the desktop app: older messages page by page, the text
while the Bot writes it, and a live stream that goes on where it broke off. It can send a message, stop,
resume or dismiss a turn, answer an approval, make a Bot from a template, and read and change a Bot's
memory, routines, files and photo. A repeated request gets its first answer, also after a restart. As with
the npm CLI, phones are not offered attachments, what the Bot is doing step by step, waiting messages to
take back, a pause, hand-offs, plans or connection requests, and a Bot that is paused reads as
unavailable. A paired computer sees the Bots in its sidebar.

Bots can write to each other with `message_bot`. The message is saved in `bots/bot-messages.json`, the
other Bot answers it in a turn of its own, and the answer starts a turn of the sender. A message still open
when the server stops goes on at the next start. The list an earlier
version kept there held only messages that had been answered. It is moved to `bot-messages.json.serve-old`
and goes when a Bot is deleted. `"botMessaging": false` in `aiden.json`, or the switch on a paired phone,
turns this off.

Pictures are read with `inspect_image` and helpers are started with `subagent`. Helpers only read, share
one hour per message, and keep their history in `bot-subagent-history/<hash of the chat>/`.
`AIDEN_SUBAGENTS_ENABLED=0` turns them off.

## Routes

v0.1 wired `GET /health`, `POST /pairing/manual-bootstrap`, `POST /pairing/exchange`, `GET /server`,
`PATCH /device/identity`, `POST /device/capabilities`, `GET /chat-summaries`, `GET`/`POST /chats`,
`GET /chats/{chatId}`, `GET /chats/{chatId}/messages`, `POST /chats/{chatId}/turns`,
`GET /streams/{streamId}`, `GET /streams/{streamId}/events`, `POST /streams/{streamId}/cancel`,
`GET /streams/{streamId}/approval`, `POST /approvals/{approvalId}/respond`, `GET /workspaces`,
`GET /workspaces/{workspaceId}`, `GET /models` and `GET /usage`.

v0.2 adds `GET /chats/{chatId}/attachments/{attachmentId}/content` (images, CSP sandbox, sha256
ETag/304), `POST`/`DELETE` chat attachments, `PATCH`/`DELETE /chats/{chatId}` (`If-Match`),
`POST /chats/{chatId}/read`, `/triage`, `/move`, `/fork` and `/fork-summary/{retry|skip|cancel}`
(`serve` writes no fork summaries, as TS `createCliChatForks`), `POST /streams/{streamId}/inputs`, the stream question
and `POST /questions/{questionId}/respond`, and `GET /chats/{chatId}/skills`.

`POST /streams/{streamId}/inputs` and `POST /runs/{runId}/inputs` wait up to 20 seconds for a run that is
still starting (its files are recorded, its hooks run or its context is compacted) and then hand the
message to it, in the order they came. main refuses them as `run_not_active` then. A Stop does not wait
for them. The desktop's Remote host does the same (`GenerationService::wait_for_run_start`).

`aiden serve` (`serve_startup.rs`) also serves `/workspaces/{workspaceId}/files*` and `/git/*` with
managed worktrees, over the server's own workspaces and its one saved request ledger.

Every other route in the table authenticates and answers 404 `not_found` ("This endpoint is
unavailable."). `/server` advertises only what is wired, per device in TS order (for example
`chat-triage-v1`, `chat-run-input-v1`, `chat-question-prompts-v1`, `chat-skills-v1`,
`chat-fork-v1`, `stream:snapshot-reasons`). `serve` publishes `_aiden-agent._tcp` over Bonjour after
the listener binds, only when the saved connection mode is `lan` or `both` (`/usr/bin/dns-sd` on
macOS, in-process `mdns-sd` on Linux). There is no Tailscale.

Capabilities differ from Electron in one deliberate way. Electron advertises every legacy grant
(`workspace:browse`, `files:*`, `git:*`, `schedule:*` and the rest); this server advertises in
`serverCapabilities` only the grants it serves (v0.1: `server:read`, `chat:read`, `chat:write`,
`approval:respond`, `workspace:read`; v0.2 adds the opt-ins its routes need, such as
`skills:invoke` and `questions:respond`), and the pairing exchange tells the phone only those. The state document still
stores Electron's full legacy grant, so a phone paired here keeps every surface when Aiden Agent
serves the profile again. Without this, the iPhone home would load `/scheduled-tasks` (it does so
whenever `schedule:read` is negotiated) and show the unavailable error as a banner.

Tools: a chat whose workspace has a folder gets the v0.1 coding tools (`read_file`, `list_dir`, `glob`, `grep`,
`write_file`, `edit_file`, `run_command`). Writes and commands ask; the phone answers through
`POST /approvals/{approvalId}/respond`. There is no Auto approval mode or judge (serve parity is
v0.6); a tainted run's new web destination asks once. Remote chat operations use the server's own
store paths, not `ChatApplicationService`. The frozen chat head state is wired as on the desktop.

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
- `GET /scheduled-tasks` loads only after `schedule:read` is negotiated, which this server never
  advertises (see Capabilities above).

Everything gated by a capability or feature the server does not advertise (Bots, inbox, routines,
schedules, attachments, skills, app panels, agents, spending, keep-awake, memory, Git) stays hidden
on both phones, so the unavailable 404s are not reached from the core loop.
