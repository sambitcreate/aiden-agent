# Aiden server (`aiden`)

A headless Aiden server for macOS and Linux, and a one-task command for scripts. Run `aiden serve` on a box you reach over SSH (a home server, a spare Mac, a cloud VM) and use it from the Aiden On The Go apps on iPhone, iPad and Android, or from a paired Mac. The server runs chats, Bots, scheduled tasks and Telegram; your devices are the interface.

For a script or a benchmark, [`aiden run`](#run-one-task) does one task in the current folder and exits, with no server.

There is no interactive terminal app. `aiden` has only `serve`, `run` and short admin commands for setting the server up. Pi's terminal UI, `aiden -p` print mode, `--mode json|rpc`, `--list-models`, slash commands, themes and the first-run tour are gone. Bare `aiden` prints the command list. The old flags (`-p`, `--mode`, `--tui-mode`, `--theme`, `--list-models`, any word starting with `-`), the removed `chat`, `theme`, `reset` and `selfcheck` commands and a bare prompt (`aiden "fix the test"`) exit with an error that points to `aiden serve` and `aiden help`. Any other unknown word exits with `aiden: unknown command "…"`, suggesting the command it most likely meant (`aiden bot` → `aiden bots`).

Built on [pi](https://github.com/earendil-works/pi) (`@earendil-works/pi-coding-agent`, MIT, pinned `1.6.0`, the same line the Aiden desktop app uses). The server uses Pi's SDK for its chat sessions and bundles the desktop's own `main/services` cores for Bots, scheduling, Remote, MCP, memory and web search.

## Requirements

- macOS or Linux (x64 or arm64).
- Node.js 22.22 or newer. Keep Node on the newest release of its line: the server's network calls run on the installed Node, and the October 21, 2026 Node.js security release (22.23.4, 24.22.1, 26.12.1) fixed a Brotli decoder flaw and HTTPS hostname-check bypasses that any older Node still has.
- `openssl` on the `PATH`: the first `aiden serve` uses it to create the server's TLS identity for paired devices.
- `git`, and for Tailscale pairing the Tailscale CLI on the host.

## Install from a clone

The server is not published to npm or attached to desktop releases; build it from a clone of this repository.

```bash
git clone https://github.com/sambitcreate/aiden-agent.git
cd aiden-agent
npm ci --ignore-scripts   # root install; the bundle compiles shared code from main/ and renderer/
npm run cli:install       # installs packages/cli's own lockfile
npm run cli:build         # bundles packages/cli/dist/app/
cd packages/cli && npm link
aiden --version           # 0.1.0
```

The root install is required: without it the build fails with `Could not resolve "@earendil-works/pi-ai"` and similar errors. In a clone you also use for desktop development, run the usual `npm ci` (with install scripts) instead: `--ignore-scripts` reinstalls the root `node_modules` without the desktop's postinstall patches and Electron download.

`npm link` puts `aiden` on your `PATH` and points it at this checkout, so `git pull` plus `npm run cli:build` (from the repository root) updates it. Remove the link with `npm uninstall -g aiden-cli`. If npm's global folder is not writable (Node from the nodejs.org installer uses `/usr/local`), both `npm link` and the uninstall need `sudo`, or install Node with Homebrew. Without the link, run `./packages/cli/dist/app/cli.js` instead of `aiden`.

`aiden --version` prints the server package version (`0.1.0`), which is separate from the desktop app's version.

### Verifying the keyed Linux x64 server bundle (`server-bundle.yml`)

When deploying the manual `Build keyed server bundle` workflow artifact (`aiden-server-keyed-linux-x64-<sha>-<run_id>-<run_attempt>`, built on `refs/heads/main` with `AIDEN_POSTHOG_PROJECT_KEY`), verify `SHA256SUMS` and both files' SLSA v1 provenance against the approved 40-character `main` commit with `gh` 2.68+ before unpacking or installing the tarball:

```bash
approved_commit=REPLACE_WITH_APPROVED_40_CHARACTER_COMMIT
bundle_dir=/absolute/path/to/extracted/aiden-server-keyed-linux-x64
(cd "$bundle_dir" && sha256sum --check SHA256SUMS)
for subject in "$bundle_dir"/SHA256SUMS "$bundle_dir"/aiden-cli-*.tgz; do
  gh attestation verify "$subject" \
    --hostname github.com \
    --repo sambitcreate/aiden-agent \
    --cert-identity https://github.com/sambitcreate/aiden-agent/.github/workflows/server-bundle.yml@refs/heads/main \
    --cert-oidc-issuer https://token.actions.githubusercontent.com \
    --source-ref refs/heads/main \
    --source-digest "$approved_commit" \
    --signer-digest "$approved_commit" \
    --deny-self-hosted-runners \
    --predicate-type https://slsa.dev/provenance/v1 \
    --format json
done
```

## First-time setup

Every setup step is a short command you run once over SSH.

1. **Sign in to a model provider.** `aiden auth login <provider>` prints a browser URL or device code to open on any device, or asks for an API key and validates it. `aiden auth list` shows what is configured; standard provider environment variables also work. `aiden auth login openai` supports Sign in with ChatGPT; Anthropic supports its browser and copy-code flows.
2. **Add a workspace.** `aiden workspace add /absolute/project`, then `aiden workspace access <id> full|ask|none`. Ask mode needs one approval per tool call from a paired device; unattended Telegram and scheduled runs need Full access. The server's Bots run in the Ask approval mode (there is no approval model on a server), so a Bot routine skips a step that needs your OK and says so instead of waiting.
3. **Optionally, connectors and providers.** `aiden mcp presets` and `aiden mcp preset <id>` add MCP connectors from the desktop's catalog, `aiden mcp login <id>` signs in, and `aiden provider import <models.json>` adds custom OpenAI-compatible, Ollama or LM Studio providers.

## Running the server

```bash
aiden serve
```

`aiden serve` starts the server in the foreground: the scheduler, configured Telegram polling, Bots and Remote, the authenticated HTTPS/SSE API that phones and Macs use (port 49320 by default). Remote is on by default; `aiden serve --no-remote` runs without it (`--remote` is still accepted). Either way, the server finishes any chat deletion a crash interrupted, and that chat takes no turns until it has.

When `aiden serve` runs in the foreground in an interactive terminal, it prints a pairing QR code, the server's address and a setup code at startup, so you can scan it from the phone app right away. It pairs over the local network by default (over Tailscale when the server is set to Tailscale only, `remote mode tailscale`); `--pair tailscale` pairs over Tailscale instead, and `--no-pair` skips the code. No code is printed under `--daemon` or when output is not a terminal (a log, a pipe, a service manager), because the code is a single-use secret.

| Command | What it does |
| --- | --- |
| `aiden serve` | Run in the foreground; Ctrl-C, SIGTERM or a closed terminal (SIGHUP) stops it after active work settles |
| `aiden serve --daemon` | Run in the background, logging to `<agentDir>/serve.log` |
| `aiden serve status` | Report the running server's PID and control socket |
| `aiden serve stop` | Stop the running server; one still running 15 seconds later is force-killed |
| `aiden remote pair lan\|tailscale` | Open a new ~5-minute pairing window and print its QR code, address and setup code |
| `aiden remote pair-status`, `remote pair-cancel <session-id>` | Inspect or cancel the pairing window. `pair-status` reports `awaiting_scan`, `paired` (with the new `deviceId`) once a device pairs, `failed`, `expired`, or `none` when no window is open |
| `aiden remote devices`, `remote revoke <id>` | List or revoke paired devices. Revoking a device closes its open Bot session streams before the command returns. A revoked device stays in the list, marked with its `revokedAt` time, but no longer counts in `serve status`'s `pairedDeviceCount` |
| `aiden remote roots`, `remote approve-root <path>` | Folders that paired devices may open |

**Stopping.** Once shutdown starts, the server takes no new connections, requests or chat turns, cancels running ones and drains. Control commands it already accepted finish and get their reply first. A stop during startup ends startup at the next step. `aiden serve stop` force-kills a server still running 15 seconds after SIGTERM, after checking the PID is still that server: a `--daemon` server together with its process group (its Remote advertiser), a foreground `aiden serve` on its own so the rest of its shell job (`aiden serve | tee`) survives. Either way, its stdio MCP servers (each in a process group of its own, recorded in the lease directory) are killed too, but only groups that still contain a process the server started. A foreground server logs a stray unhandled rejection instead of exiting. Aiden commands exit 0 quietly when their reader closes early (`aiden schedule list | head -1`).

`remote` and `bots` commands talk to the running server over its control socket and fail if it is not running. `schedule` and `workspace` commands also work without the server, through a one-shot lease. `telegram status` works anytime; `telegram connect|configure|disable|disconnect` take the server's lease, so stop `aiden serve` before changing Telegram configuration.

**Pairing over the local network.** The pairing code carries the endpoint `https://<hostname>.local:<port>/api/aiden/v1`, and the phone apps connect only to that exact endpoint. LAN pairing therefore works only when `<hostname>.local` resolves on the phone's network, which needs an mDNS responder on the server: on Linux, `sudo apt install avahi-daemon avahi-utils` and `sudo systemctl enable --now avahi-daemon` (macOS has one built in). The server also uses `avahi-publish-service` to advertise itself so phones can find it. If that tool is missing, the server warns at startup but keeps running, and pairing still works when another responder answers for the name. If the tool exits (usually because avahi-daemon is not running, as when a service starts before it at boot), the server warns once that the name may not resolve and tries again every 30 seconds, so discovery comes up once avahi-daemon does. In either case, pair over Tailscale when the name can't be made to resolve.

**Pairing over Tailscale.** `aiden serve --pair tailscale` and `aiden remote pair tailscale` set Tailscale up on first use: they check that Tailscale is installed, signed in and has HTTPS certificates, add Tailscale next to LAN (`remote mode both`), connect the server's own Tailscale Serve route at `/api/aiden/v1`, and wait (for up to 45 seconds) until the server's Tailscale address answers before opening the pairing window. That first request makes Tailscale fetch the HTTPS certificate for a new name, which both the pairing step and the phone's first connection need, so neither stalls on it; if the address doesn't answer in time, the window still opens with a pointer to `aiden remote check`. Stopping the server ends the wait at once. They never replace a Serve route they don't own. When the server can't finish the setup, the error names the next step: install Tailscale, run `sudo tailscale up`, turn on HTTPS certificates for the tailnet, run `sudo tailscale set --operator=$USER`, turn off a Funnel on port 443, review and take over a stale route left by another Aiden install (`aiden remote mode both`, then `aiden remote tailscale-review`, then `aiden remote tailscale-takeover <token>`), check an unfinished or unconfirmed route change (`aiden remote tailscale-reconcile`), or wait while another Aiden install changes the route; anything else points to `aiden remote check` and LAN pairing. If the route can't be connected, the server switches back to LAN-only mode.

**The pairing code in the terminal.** The QR code is drawn black on white with fixed colors, so it scans the same in light and dark terminal themes, and with low error correction to keep it small: a Tailscale code, with the four-module margin the QR standard asks for, is about 75 characters wide and fits an 80-column window. A local-network code carries the server's own certificate authority and needs about 115 columns. When the window is narrower than the code, the QR code is left out (a wrapped code cannot be scanned) and the output says how wide the window must be. Below it, the address ("Private address" for Tailscale, "Nearby address" for the local network) and the setup code each sit alone on their own line, so a triple-click copies each value directly into the phone app. On iPhone and iPad, choose **Add Computer** and use **Address** and **Code**. On Android, use the **Setup code** tab.

**Checking reachability.** `aiden remote check` lists every step between a phone and this server, with ✓, ✗, ! or – and the fix for each one that fails. It covers whether Tailscale is installed and signed in, whether HTTPS certificates are on, whether this Linux user may change Serve settings (`sudo tailscale set --operator=$USER`; a warning when Tailscale's settings can't be read to tell), whether a public Funnel is on port 443, and whether an exit node without local network access could cut off phones on the same Wi-Fi. It then shows the running server's local network address, whether Aiden's Tailscale route is connected (and, when it isn't, the specific fix for an unfinished route change, a route another Aiden install or another program holds, or a Funnel), and whether its Tailscale address really answers. On a cloud server (one that answers at the cloud metadata address 169.254.169.254) it warns that phones can't reach it over a local network. If Tailscale itself doesn't answer within 10 seconds, the check (and the install question) says so instead of waiting on it. It exits non-zero when a step the server uses fails; a server on the local network only is not failed for a missing Tailscale.

Each lease holds an OS lock on a permanent `*.lease.lock` guard. Process death releases the lock; owner JSON is diagnostic and stale metadata is cleaned only under the guard. Never delete or replace guard files. Stop old `aiden` processes and daemons before upgrading a shared agent directory, because old binaries do not use this guard. Each server needs its own owned private agent directory (`0700` on macOS/Linux). Server start, status, stop, stale-lease recovery and control connections reject symlinked, shared/permissive or foreign-owned existing roots before reading or removing their contents. Repair the dedicated directory deliberately before retrying; do not use home itself as the agent directory. Newly created roots are private, and normal macOS ancestor aliases remain supported. Socket chmod is additional protection; no Windows ACL equivalence is claimed.

## Run one task

```bash
aiden run --provider <id> --model <id> --thinking high < task.md
```

`aiden run` reads a task from standard input, does it in the current folder, prints the answer and exits. It runs the same turn as a chat on `aiden serve`: same tools, instructions, hooks, MCP servers and compaction. Only the tools that draw a visual for a person are left out. It needs no running server and works beside one.

- **It has Full access.** It edits files and runs commands without asking, and a command can reach anything your user can. Run it in a container or a throwaway checkout when the task isn't yours. The access is for that run only and is never added to your workspaces.
- **It leaves your profile alone.** Providers, credentials, MCP servers, web search and settings are read from the profile, and a refreshed sign-in is saved there. The chat, its journal and its usage go to a temporary folder that is deleted at the end, so `usage.json` doesn't count the run.
- **Your hooks still guard it.** Hooks you approved run as they do on the server. Nobody can answer, so an ask is a refusal, and if approved hooks can't be loaded the run fails before the model is asked.
- **Memory is off.** Nothing is recalled or saved, and the memory store is never opened.
- **No usage or crash data is sent**, even by a build that could.

| Option                        | Effect                                                                                                                                                                                                                                       |
| ----------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `--provider`, `--model`       | Required. See `aiden provider list`.                                                                                                                                                                                                         |
| `--thinking <level>`          | A level the model supports. Another level is an error that lists the supported ones. Without it, your profile's default level applies, so pass it when the result has to be comparable.                                                      |
| `--json`                      | Print JSON lines instead of the answer.                                                                                                                                                                                                      |
| `--command-timeout <seconds>` | How long one shell command may run, from 1 to 21600 (default 120). The model is told the limit, and a quiet command may use all of it.                                                                                                       |
| `--state-dir <folder>`        | Keep the run's files in this new or empty folder. The session journal in `daemon-chats/journals/` is written as the run goes, so a killed run still leaves one. The agent can reach the folder, so keep it out of the task's own if you can. |

Only the finished answer goes to standard output; errors and hook messages go to standard error. With `--json`, the lines are the session header, each whole message (`message_end`), tool starts and compactions. The last line is always the result:

```json
{
  "type": "aiden_result",
  "status": "completed",
  "exitCode": 0,
  "text": "…",
  "usage": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "cost": 0 }
}
```

`status` is `completed`, `failed` (with an `error`) or `cancelled`. `usage` adds up the session's own replies, not an advisor's or a compaction's. Options that can't be used are reported as plain text on standard error, with no result line.

| Exit code       | Meaning                                                                                                                                                      |
| --------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| 0               | The model finished with an answer                                                                                                                            |
| 1               | Anything else: bad options, a provider error, no answer, an answer cut off at the output limit, a refusing hook, a time limit, or a reader that closed early |
| 129 / 130 / 143 | Stopped by SIGHUP, SIGINT or SIGTERM                                                                                                                         |

A signal stops the model and the running command, and cleans up before exiting. A second signal, or 10 seconds, kills the command and exits at once. A server the task started in the background with its output redirected always outlives it.

To keep a key out of `models.json` and out of the agent's shell, set `"apiKey": "$AIDEN_RUN_API_KEY"` and pass that variable: commands never see `AIDEN_*` variables that name a key.

## Running the server as a service

```bash
aiden service install
```

`aiden service install` keeps the server running after you close the SSH session and starts it again after a reboot. It looks at this machine first, shows whether Tailscale is ready (or the one step it still needs), and asks who should be able to reach the server:

1. **Local network only:** phones on the same Wi-Fi or LAN. Pairing needs `<hostname>.local` to resolve, as described under Pairing over the local network.
2. **Tailscale only:** your devices from anywhere on your tailnet. The install sets Tailscale up the same way `aiden remote pair tailscale` does, and the local network listener stops answering.
3. **Both.**

The suggested answer is Tailscale only on a cloud server (where phones can't reach a local network), Both when Tailscale is ready, and Local network only otherwise. On Linux, a Tailscale whose settings this user can't read counts as not ready, since Aiden can't tell whether the operator grant is in place. Pass `--network local|tailscale|both` to skip the question; without a terminal the install uses the suggested answer when Tailscale is ready, and `local` otherwise. A reinstall without `--network` keeps a server that already uses Tailscale on its current network instead of asking. If Tailscale can't be set up, the install says what to do next and keeps the server on the network it had, and it shows no pairing code: a local-network code is no use to a phone you meant to connect over Tailscale. It names `aiden remote network tailscale` (or `both`) and `aiden remote pair tailscale` for once the step is fixed, and `aiden remote pair lan` for a phone on the same network. On Linux, when Tailscale refuses Serve changes because this user is not its operator, an install in a terminal offers to run `sudo tailscale set --operator=$USER` for you (sudo asks for your password) and then tries Tailscale again. When an earlier Tailscale route change never finished, it says to run `aiden remote tailscale-reconcile` and shows no pairing code. Once the server is running, the install shows a pairing code in the terminal; `--no-pair` skips it, and Ctrl-C (or a dropped SSH session or a kill) closes the code and stops waiting without stopping the server.

- **Linux** gets a systemd user unit, `~/.config/systemd/user/aiden.service`, that runs `aiden serve --no-pair`. It turns on lingering (`loginctl enable-linger`) so the server starts at boot without a login; when that needs root, it tells you to run `sudo loginctl enable-linger $USER` once. Run the install as the server's user over SSH (not through `su` or `sudo`), because systemd user services need that user's session. Logs: `journalctl --user -u aiden`.
- **macOS** gets a LaunchAgent, `~/Library/LaunchAgents/com.sambitcreate.aiden-agent.serve.plist`, that runs while you are logged in. On a Mac without a screen, turn on automatic login. Logs go to `<agentDir>/serve.log`.

The service runs the built `dist/app/cli.js` of this checkout with the current Node, `PATH` and agent directory, so run `aiden service install` again after moving the checkout or changing Node. A server already started with `aiden serve` or `--daemon` is stopped first, so the service can take it over. If the install fails, a service that was already installed is put back, a first install whose server never starts is removed, and a server it stopped is named with the command to start it again. When the chosen network can't be set up, the install says which network really reaches the server (Tailscale counts only while its route is connected), or that none does yet.

The login service is shared by this OS user, even when different `AIDEN_CODING_AGENT_DIR` profiles are used. Uninstall identifies the installed service's profile and removes only that profile's owned route, regardless of the profile used to invoke the command. If the service manager or its effective profile cannot be identified, the command leaves the service and route in place. On Linux, service definitions that use environment files or unset environment variables need to be simplified before Aiden can safely identify the profile. Install and uninstall operations for this user's service are serialized.

| Command | What it does |
| --- | --- |
| `aiden service install [--network local\|tailscale\|both] [--no-pair]` | Install (or reinstall) and start the service |
| `aiden service status` | Whether the service is installed and running, and where its logs are |
| `aiden service uninstall` | Stop the service and remove it, then take down Aiden's Tailscale Serve route (through Tailscale directly once the server has stopped; a route that is no longer Aiden's, or one with an unfinished change, is left alone with the command to remove it by hand). If the service can't be stopped, the route is left in place so the still-running server stays reachable |
| `aiden remote network local\|tailscale\|both` | Change who can reach a running server; Tailscale is set up for you |

`aiden serve stop` stops the server without removing the service; it starts again at the next boot or login.

## What paired devices get

Phones and Macs paired with the server see its workspaces, chats, Bots, scheduled tasks and files. Chats run on the server through Pi's SDK with a headless tool set: workspace tools under the workspace's access tier, memory, todo, MCP, web search, advisor, and inline visuals (see below). The advisor runs only when the request names both the reviewer's provider and model, because the server cannot show the desktop's model chooser. Image display (`display_image`) and `ask_user_question` are not available on the server. Server sessions don't load codemode and declare MCP tools directly.

- **Inline visuals.** In a workspace chat, `render_artifact` checks the HTML exactly as the desktop does, saves an offline export page in `<agentDir>/artifacts`, and then draws the visual once as a still picture (PNG at twice the pixel density, 720 px wide or 1024 px for `layout: "wide"`) that paired phones and desktops show in the reply, as they show a Mac's visual snapshot. The server draws with an installed Chrome or Chromium found only at fixed paths: `/Applications/Google Chrome.app` or `/Applications/Chromium.app` on macOS, and `/usr/bin/google-chrome-stable`, `/usr/bin/google-chrome`, `/usr/bin/chromium` or `/usr/bin/chromium-browser` on Linux. It never searches `PATH`, reads no variable to find one, and downloads nothing; the Docker image ships no browser. The browser is looked for only when a visual is drawn, runs headless with its sandbox on, a new temporary profile (deleted afterwards), every network request refused and a 15-second limit, and draws one visual at a time. The visual's sandboxed frame stays in the page's own process (Chrome's `IsolateSandboxedIframes` is off): with it on, Chrome 158 crashes when the page is set, and the extra process slowed drawing on small machines. A server running as root does not draw visuals, since Chrome would need its sandbox off there. Without a browser, or when drawing fails, the person sees no visual and Aiden is told so and asked to give the facts as text. `render_ui` visuals reach the phone as their text rendering, with each chart's, heatmap's and sparkline's data written out and each table row as one plain line of labelled values (`Customer: Acme · Revenue: $1.2M`), since the server has no component renderer; a Mac paired to the server shows the same text. Every tool result says exactly which of these the person sees. A visual is never interactive on the server: phones are not offered the visual viewer.
- **Forks.** Paired phones fork server chats with the Remote `chat-fork-v1` feature; the fork's journal is seeded from the copied visible messages, so tool results before the cut are not carried. The server does not offer Fork with summary (`chat-fork-summary-v1`).
- **Paired desktops.** A Mac or Linux desktop paired to the server lists its chats in the sidebar and the Inbox. The server serves the host feed (`GET /host/events`), live-run observation and run control (Stop and approvals), shared read markers (`POST /chats/{id}/read`), and the Inbox's Pin, Done and Snooze (`POST /chats/{id}/triage`), with the same `inbox-signals-v1` row times, last assistant message ID and Inbox bucket as the desktop. Mark read acknowledges the reply displayed on the paired device. Read markers and triage are kept in `chat-read-markers.json` and `chat-triage.json` in the server's data directory, and snoozes end on a timer that runs with `aiden serve`. A desktop paired before this server version doesn't need to pair again: it picks up the host grants on its next connection after Aiden starts (relaunch Aiden if it was already connected). Approvals from a paired device apply once; the server keeps no "always allow" approvals and refuses one. A paired device that negotiates `approval:cards` (contract revision 61) gets the same typed approval card the desktop sends and can allow only what that card offers, and with `approval:plain-words` (revision 69) the card also carries a command's one-line description and Aiden's tags for it; the approval mode and rules routes, Bot settings changes, suggestions and Templates are desktop-only. The server's runs don't take questions or mid-run input, so a paired desktop shows Stop and approvals on them but no Steer. With durable Bot sessions on, the server's Bot rows carry Needs you (an approval waiting), Failed, the last reply time and the last message, as a Mac's do, so a paired desktop shows them in its Bots list and Inbox, and phones that ask for `bot:needs-you` show "Waiting for you". Devices that ask for `bot:last-active` or `bot:memory-text` (Remote revision 71) also get each Bot's last activity time and how its last turn ended on the Bots list, and the text of each memory save in its session. Without durable sessions the rows carry none of them, and its Bots appear in a desktop's Inbox only while they are open. The server names itself as `host: {platform, kind: "server"}` on `GET /server`; it keeps no spending ledger, no keep-awake switch and no workspace pages, so `GET /spending/bots`, `/server/keep-awake` and the workspace artifact routes answer 404.
- **Joining a running chat.** Revision 58 clients can request a bounded snapshot of the server’s public reply, reasoning and activity when they attach or reconnect. Saved messages are available through the usual chat history.
- **Phones and other runs.** A paired phone can watch, stop and answer approvals on a run another device started (`phone-run-control-v1`), shares read markers and unread state with paired desktops, and marks chats Done or snoozes them from its Inbox (`chat-triage-v1`, under the `chat:write` it was paired with). It doesn't read the host feed, and it offers no Steer on a run it didn't start.
- **Project transfer.** The server does not advertise the desktop's `workspace-clone-v1` project transfer (Add this project to another machine); its Remote API keeps the existing workspace creation modes.
- **Connector-watch management.** The optional `bot:watches` surface belongs to the Electron desktop on Mac and Linux. This server does not wire or advertise it; ordinary Composio MCP tools keep their existing CLI behavior.
- **Missing workspace folders.** If a chat's workspace folder (or its managed worktree checkout) was moved, renamed or deleted on the server, a turn from a paired device is refused before the message is kept, with the same `409 workspace_unavailable` refusal the Mac sends and no path in the message. The same send runs once the folder is back. A scheduled run in that workspace records a clear missing-folder error instead of a raw file-system error. A phone that knows Remote revision 64 also offers **Continue in a new chat**: it copies the chat's history into a new chat in another of the server's workspaces (the server has no No workspace), and the original chat stays as it is.
- **Scheduled-run notifications.** Run completions show up through `aiden schedule runs <id>`, `aiden schedule notifications` and, for tasks with `notify`, local notifications on paired phones via the Remote `scheduled-tasks/notifications` feed.

## Outside apps (MCP server)

`aiden serve` hosts the same loopback MCP server as the desktop, so Claude Code, Codex or any MCP client on the same computer can list the server's workspaces and chats, read them, and, with Supervised access, start and follow turns. Tools, access levels, limits and the threat model are in [`docs/aiden-mcp-server.md`](../../docs/aiden-mcp-server.md).

```bash
aiden apps connect "Claude Code" --access supervised   # turns the server on, shows the token once
aiden apps list                                         # server status and connected apps
aiden apps revoke <app-id>                              # disconnects one app at once
aiden apps off                                          # closes the listener; `aiden apps on` reopens it
```

- **Off by default.** The listener opens only after the first `aiden apps connect` or an explicit `aiden apps on`, and the choice is saved in `remote.json`.
- **Address.** `http://127.0.0.1:<port>/mcp`, on loopback only. The server tries port 49500 and the next seven, 100 above the desktop's 49400, so a desktop and a server on one computer never collide. If all eight are busy the first time it starts, the system picks a free loopback port instead. The first port that binds is saved, so the URL stays the same across restarts; if another program later holds it, `aiden apps list` reports `port_in_use` instead of moving.
- **Connecting.** `connect <name>` defaults to Read access. On a terminal it prints the token once, with `claude mcp add` and `codex mcp add` commands that read it from the app's own variable, such as `AIDEN_MCP_TOKEN_CLAUDE_CODE_K3J9QX` (the same name the desktop's Settings sheet prints), instead of writing it into their config, so two apps in one shell profile keep separate tokens; piped, it prints JSON and warns on stderr that the output holds the token.
- **Requires Remote.** Apps share the Remote runtime's chats and device records, so `aiden serve --no-remote` has no MCP server and `aiden apps` says to restart without the flag. The listener never joins Remote's LAN or Tailscale listener.
- **Admin over the control socket.** `aiden apps` needs a running server and talks to it over the private control socket, like `aiden remote`. Admin commands send no analytics. The server itself counts a connect (`mcp_app_connected`, access level only) and a chat an app starts (`mcp_chat_started`), and those chats send no other usage events.
- **Containers.** Loopback inside a container is the container's own, so an app on the host can't reach `/mcp` in the Docker image. Run `aiden serve` on the host for outside apps.

## Workspace tools and generation limits

Workspace chats hosted by `aiden serve` use the desktop's file and search tools: `read_file`, `list_dir`, `glob`, `grep`, `write_file` and `edit_file`, plus `run_command`. File-tool paths stay inside the workspace. CLI read and search tools apply the existing credential-path policy to supplied paths and canonical targets, refusing `.env` files and protected credential/private-key file paths. Public keys, credential-named source files and `.env.example` stay readable. Ask, Full and None workspace access still control tool admission, and file tools cannot change hook or agent configuration. Telegram and scheduled workspace chat turns still require Full access. Read-only scheduled inference receives only `read_file`, `list_dir`, `glob` and `grep`; Full scheduled inference also receives the file mutation and shell tools.

`run_command` starts a bounded shell in the workspace with Aiden's filtered environment. It is not a filesystem sandbox: an approved shell command retains the server user's OS access, including paths outside the workspace. Use workspace and Bot permissions with that distinction in mind.

Daemon chat and scheduled inference runs stop after five minutes of awake time without a model message update or tool execution event; time the computer spends asleep or suspended does not count against those five minutes. Late timers under CPU load still consume awake time. Streaming text, thinking, tool arguments and tool start, update or completion events refresh this inactivity deadline. An independent absolute six-hour wall-clock limit still stops a run that keeps producing events. A tool approval expires after five minutes; activity never extends that approval's own expiry. Existing scheduled turn, tool-call and response-size budgets also remain in force.

## Bots

`aiden serve` hosts Bots with managed homes, exact Custom grants, MCP, skills, web search, companion vision and uploaded photos. Bot subagents perform read-only investigations within the admitted file scopes. A supervised batch gives each child a share of the remaining tokens and returns available results if the combined ceiling is reached. Bot helpers share 60 minutes per Bot reply from the first launch; after that, further subagent calls in the reply start nothing. A new message to the Bot starts a new reply with a fresh 60 minutes, including a follow-up sent while a reply is still running (its subagent calls get their own 60 minutes). A resumed, interrupted Bot task also counts as a new reply. A subagent that is stopped or runs out of time hands back what it streamed, filtered for credentials and marked incomplete and unverified; a failed one hands back only its warning. Each subagent's conversation (task, messages and tool steps, filtered for credentials, up to 2 MB) is saved under `<agentDir>/bot-subagent-history/` and removed with the Bot chat's subagent history; phones do not receive it yet. Bot fires are saved before schedule advancement and reconciled by Pi request ID after a restart; failed Bot runs record a failure kind.

The desktop-only `request_access` tool is not offered by the CLI host. Its Bots use their saved Custom file grants; temporary Allow once cards and Always-for-folder requests require the desktop host. See [Bot access requests](../../docs/bot-access-requests.md).

CLI Bots also omit `propose_plan` and `plan_step`. The CLI supplies no plan coverage port and does not advertise `bot:plans`; ordinary tool approvals remain required. Plan cards and checklists belong to desktop-hosted Bots and their supported phones; see [plan approval](../../docs/bot-rules.md#approve-a-plan-once).

- `aiden bots list|get|catalog|notice|acknowledge|create|update|access` use the shared notice, revision and capability contracts. `acknowledge` takes the decision as inline JSON (`'{"version":"…","decision":"continue_full","confirmedForeground":true}'`, with the version `bots notice` prints); `create`, `update`, `access <id> <file>`, `chat <id> <file>`, `chat-access` and `send <id> <file>` read a JSON file. The running server reads that file; a relative path is resolved against the directory you ran `aiden` in before it is sent. Without its argument a command prints its usage, and a missing or malformed file is named with its full path.
- A Bot refuses to act until the access notice is accepted: with no decision at all, or with `customize_first` while the Bot (or chat) still has Full Access. Its refusal says so; run `aiden bots notice`, then `aiden bots acknowledge`, or give the Bot Custom access.
- `aiden bots pause <id>` and `bots unpause <id>` pause a Bot as a whole: running turns stop and new ones, including manual routine runs, are refused until it is unpaused.
- **Durable Bot sessions** are an explicit profile switch: run `aiden bots enable-durable`, then restart the server. The switch privately backs up legacy Bot chats and journals, leaves their originals intact, and starts fresh durable conversations. A paired device's change to a Bot chat that was already admitted finishes first and is in the backup; one arriving during the switch is refused. If such a change takes longer than 30 seconds, the switch stops, changes nothing, and asks you to run it again. Send/Resume/Dismiss, memory edits, routines, presets and approvals reuse the desktop cores; `bots session|send|resume|dismiss|stop|delete|approvals|approve` drive them. For a send, use a UUID or another request ID of up to 200 letters, digits, dots, underscores or hyphens. Until the switch is enabled, paired desktops and phones list and read the server's Bots and send to them through the older workspace chat routes (`POST /chats/{id}/turns` on the Bot's chat). Those turns run under the server owner's Bot access notice decision, so they work once you have run `aiden bots acknowledge`; paired devices cannot acknowledge the notice themselves. See [durable Bot ownership, migration, recovery and feature boundaries](../../docs/cli-durable-bots.md).
- **Bot messaging (phase A).** After the durable switch, a Bot can use `message_bot` to ask another Bot in the same CLI profile. The shared courier waits for an idle recipient and delivers its answer as a new Bot message. Existing deliveries check Bot identity without rebuilding every Bot's availability; each actual submission still checks fresh access, pause, model and spending state. Preparation keeps the attended tool inventory because another input can win admission after an idle snapshot. The CLI declares `message_bot` with a fixed description whenever messaging is on and the Bot may send, as the desktop does, without reading the other Bots, so every turn of a Bot declares the same tools; the current peers come from its `action: "list"`, built from Bot identities and switches without checking unrelated Bots' model availability. A turn that may not send keeps the declaration and has the call refused, because every actual call applies its own ingress checks; posting still performs the full availability checks. Paired clients that negotiate `bot:messaging` can read and change the global and per-Bot switches. All default on. The private ledger lives in `bots/bot-messages.json`; the CLI has no desktop delivery funnel. Shared request limits, expiry, approvals, deletion fencing and replay rules apply. Access requests, plan approval and the allow list (phases B-D) are desktop-hosted.
- Not on the server yet: hand-offs, `sign_in`, Bot rules, the desktop's rules page (Settings → Approvals; its `approval-rules.json` is never read by the server) and Bot computers (desktop-only), and the desktop's routine retries, auto-pause, pre-fire checks, "Needs you" cards, quiet hours, follow-ups, event routines and learning (lessons, skill proposals, tidying). Home-folder skills of a server-hosted Bot load only when approved, which the server cannot do yet.

## Scheduled tasks

`aiden schedule save <file>` validates and saves a schedule; `schedule list`, `preview <cron> [timezone]`, `status`, `runs`, `notifications [since-ms]`, `run`, `pause`, `resume` and `remove <id>` inspect and control it. `schedule status` reports the next run, overdue task IDs and pending Bot fires. Schedules keep their own read-only/Full tool selection and exact MCP connection bindings. Script saves require a registered Full workspace and bind the current canonical file/root selection and environment; same-file edits take effect on future runs, while atomic replacements and legacy unbound tasks stay refused or paused until saved again. See [scheduled scripts](../../docs/scheduled-scripts.md).

Server chats have no schedule tool, so the model can't create or change schedules. Manage them with the `aiden schedule` commands or from a paired app.

## Hooks

Hooks run your own shell commands at points in an agent's work, in the Claude Code format; see [docs/hooks.md](../../docs/hooks.md). The server runs them on macOS and Linux, from its own store in `<agent dir>/hooks/` plus each registered workspace's `.aiden/hooks.json`. It does not share the desktop's store.

- `aiden hooks list` shows every hook with its scope, status, command and digest, and lists `envAllow` names only. `hooks approve <id> <digest>` approves a workspace hook, which never runs until approved and needs approving again after its file, or a script file in the workspace that its command runs, changes. The digest is the one `hooks list` printed, so the approval covers exactly what you read. `hooks disable|enable <id>`, `hooks pause|resume` and `hooks test <id> <digest>` (a fixture run that leaves health and the run log alone, refused when the hook no longer matches the digest or while hooks are paused or off) do the rest. `approve`, `enable`, `resume` and `test` must be run by a person at a terminal: they refuse unless stdin and stdout are both a TTY. That check stops a casual agent shell command, but it is not a security boundary: a process running as your user can still reach the server's socket or write `hooks-trust.json` directly. The commands go through the running server, or open the store directly when none runs.
- There is no command to add a hook. Add it to the workspace's `.aiden/hooks.json` by hand, then approve it, or use the desktop's Settings → Hooks for the desktop's own store.
- Workspace chats, from phones, Telegram and scheduled tasks, run PreToolUse, PostToolUse, UserPromptSubmit, SessionStart, Stop (at most 8 continuations), PreCompact and SessionEnd (when a chat is deleted). Hooks run after Aiden's own access rules, so they can only tighten them. On a Telegram or scheduled turn a hook that asks for approval blocks the tool, and `updatedInput` is never applied. Hooks match the desktop tool names (`Bash`, `Write`, `Edit`, `Read` and their Aiden spellings).
- A message a UserPromptSubmit hook refuses (a block or `continue: false`) ends that turn with a `chat:error`, stays in the transcript with a stored blocked mark (phones and paired Macs show the message without the mark for now), and never reaches the model later, including in forks. `continue: false` from PreToolUse or PostToolUse ends the turn after that tool. PreToolUse `additionalContext` joins the tool's result ahead of PostToolUse context. `systemMessage` text and hook notices go to clients as `chat:status` events with `phase: "hook_messages"`, never to the model; Bot hook messages go to stderr.
- Bots run their global and Bot hooks (PreToolUse, PostToolUse, Stop, SessionStart, PreCompact) in the Bot's folder. Routines fire RoutineRun and RoutineFailed, Bot subagents fire SubagentStop, and a new managed worktree fires WorktreeSetup in the new checkout, using the source workspace's hooks.
- File tools cannot write `.aiden/hooks.json`, `.claude/settings.json`, Codex hook files or the hooks store, even with Full access. `AIDEN_HOOKS=0` turns every hook off.

## MCP connectors

The built-in Composio consumer connection exposes one `composio` tool and one service allowance. Manage its enabled apps/tools in Composio; each call validates the current operation schema while Aiden's action approvals and Bot rules still apply. Old partial Custom grants and individual hidden-operation exclusions require the person's single Composio allowance before broader service access. Credential or endpoint changes still invalidate old calls. See [Composio access](../../docs/composio.md).

The desktop's per-workspace skill and connector switches (Workspace settings) are not read by the server yet. Workspace chats, scheduled runs and subagents load no skills; only server-hosted Bots use skills, from their grants (see Bots). The server has no skill registry for paired devices: it does not advertise `chat-skills-v1` or grant `skills:invoke`, so phones and paired Macs show no skill menu for its chats. Workspace chats get every enabled connector in `aiden-mcp.json`, and a scheduled task gets the connections it was saved with.

`aiden-mcp.json` and the `aiden mcp` commands are the server's only MCP configuration. Pi's native `mcp.json` (`mcpServers` object) and its plaintext `mcp-auth.json` are never read and native servers are not started; native entries are not migrated, so add them again with `aiden mcp add`. An older Aiden array configuration in `mcp.json` still migrates to `aiden-mcp.json`, with an exact private backup in `mcp.pre-pi-1.json`. The source inode is retained under a private `.mcp-migration-*/mcp.json` recovery directory so concurrent writers cannot lose their data. A native object configuration is never migrated or overwritten, and conflicting legacy/new Aiden inventories stop with a reconciliation error.

`aiden mcp presets`, `mcp preset <id>`, `mcp add <file>`, `mcp login <id>`, `mcp logout <id>`, `mcp list` and `mcp remove <id>` configure connectors. `mcp presets` lists the desktop's connector catalog (`renderer/shared/connector-catalog.ts`) except connectors served by a Mac app (iMCP), which are set up in the desktop app on a Mac; a connector marked unavailable there (hosted Figma) is refused by `mcp preset`, as is `imcp`. The CLI also refuses raw iMCP preset imports and skips previously saved iMCP presets during discovery. The `figma-desktop` preset connects to the Figma desktop app's local server without a sign-in. The server runs the desktop's MCP client, transports and OAuth provider (`main/services`, on `@earendil-works/pi-mcp`). Tool schemas are paginated, bounded and rechecked before execution. A tool-list change also stops a pending HTTP tool call during credential lookup or before an OAuth retry and invalidates an inventory read still in flight; failed servers do not silently gain tools.

`mcp login` prints the sign-in URL to stderr; sign-ins are stored in the encrypted `credentials/insights.json`. An OAuth server without a stored sign-in is never contacted (no MCP request, discovery or registration) until `mcp login`; background connections refresh stored tokens but never register or open a browser. A token within 30 seconds of its stored expiry (half its life, for lifetimes under a minute) is refreshed before it is sent; a sign-in saved before expiries were recorded is refreshed after the server's 401. One refresh of a server's sign-in runs at a time across `aiden` processes, under a per-server lease in `credentials/`: `aiden serve` and an `aiden mcp` command that need a refresh together make one token request, and the one that waited uses the tokens the other saved. A refresh that fails for a passing reason (network, timeout, 5xx) keeps the sign-in and sends the current token; `invalid_grant`, `invalid_client` and `unauthorized_client` need `mcp login` again. Refreshes contact only the server's own token endpoint.

- **Client identity:** dynamic registration as "Aiden Agent", registered afresh on every `mcp login`; or, for custom servers, a pre-registered client with `oauthClientId` and optional `oauthClientSecret` in the server JSON. `mcp add` moves the secret into the encrypted credential store and keeps only an opaque marker in `aiden-mcp.json`; `mcp list` never prints it, and a plaintext secret written into `aiden-mcp.json` by hand is refused until the server is added again. Client ID Metadata Documents follow the desktop (off until Aiden hosts the document).
- **Redirect URI:** a dynamically registered client listens on a random free loopback port (`http://127.0.0.1:<port>/callback`), because each sign-in registers its own redirect URI. The listener answers on both `127.0.0.1` and `::1`, and a server that rejects the redirect URI (HTTP 400 or `invalid_redirect_uri`, never 403) is asked once more with `http://localhost:<port>/callback`. A pre-registered client (or a metadata document) uses the desktop's fixed `http://127.0.0.1:41390/callback`; register exactly that URI with the provider. On a remote box, open the sign-in URL in a browser that can reach that loopback port (for example through an SSH port forward). MCP sign-ins saved by earlier CLI builds (before the shared provider) are not migrated: run `aiden mcp login <id>` again.

## Command reference

`aiden help` (or bare `aiden`) prints the full list; `serve` comes first.

| Command | Purpose |
| --- | --- |
| `serve [--no-remote] [--daemon] [--pair lan\|tailscale] [--no-pair]`, `serve stop\|status`, `serve --help` | Run, background, inspect or stop the server |
| `run --provider <id> --model <id> [--thinking <level>] [--json] [--command-timeout <seconds>] [--state-dir <folder>]`                                            | [Do one task from standard input](#run-one-task), then exit                                                                        |
| `service install [--network local\|tailscale\|both] [--no-pair]\|uninstall\|status` | Run the server at login and boot (systemd or launchd) |
| `remote status\|devices\|pair lan\|tailscale\|pair-status\|pair-cancel <id>\|revoke <id>\|roots\|approve-root <path>` | Pairing and paired-device administration (server must be running) |
| `remote network local\|tailscale\|both` | Who can reach the server; Tailscale is set up for you (server must be running) |
| `remote check` | Check each step a phone needs to reach the server, with fixes |
| `remote remove-root <id>\|mode lan\|tailscale\|both\|tailscale-connect\|tailscale-disconnect\|tailscale-review\|tailscale-takeover <token>\|tailscale-reconcile` | Advanced: remove an approved folder, set the listeners directly, and manage Aiden's Tailscale Serve route (server must be running) |
| `apps list\|connect <name> [--access read\|supervised]\|revoke <id>\|on\|off` | Outside apps (Claude Code, Codex) on the local `/mcp` endpoint (server must be running) |
| `auth list\|login\|logout` | Provider credentials (OAuth or API key) |
| `workspace list\|add\|remove\|access\|scratch` | Workspace registry and tool access tiers |
| `mcp list\|presets\|add\|preset\|login\|logout\|remove` | MCP connectors and their OAuth sign-ins |
| `provider list\|import <models.json>` | Custom OpenAI-compatible, Ollama or LM Studio providers |
| `catalog refresh\|models-dev fetch\|models-dev status` | Inference catalog refresh; models.dev is an explicit display-only fetch |
| `web-search show\|import <settings.json>` | Web Search provider routing; keys from environment variables |
| `schedule list\|status\|save <file>\|preview <cron> [timezone]\|runs\|notifications [since-ms]\|run\|pause\|resume\|remove <id>` | Scheduled tasks; extra arguments are refused |
| `bots …`, `bots enable-durable` | Bot administration (server must be running) |
| `hooks list\|approve <id> <digest>\|disable <id>\|enable <id>\|pause\|resume\|test <id> <digest>` | Hooks: list, approve, switch off or test (macOS and Linux) |
| `telegram status\|connect\|configure <file>\|disable\|disconnect` | Telegram bridge |
| `speech status\|download\|select\|delete <id>\|transcribe <pcm16-file> <model-id>` | On-device transcription models used by Remote dictation |
| `search <query>`, `import <file>`, `export <session.jsonl> [output]` | Find, import and export conversations |
| `files list\|read`, `git status\|review\|branches\|worktrees`, `worktree list\|create\|remove` | Workspace files, Git and managed worktrees |
| `app help [query]\|status\|get <topic>\|set <control> <value> <revision> [operation-id]` | Product help; shows Memory, Web Search and Skills settings and changes Memory and Web Search (Skills are read-only on the server) |
| `telemetry status\|on\|off` | Anonymous usage and crash data; see Privacy |
| `help`, `--version` | Command list and version |

Notes:

- `import` copies a desktop journal or `.aiden-chat.json` export into a new local session under `sessions/`, which `search` finds and `export` can write out again. Paired apps list the server's own chats, not these sessions. Never point the desktop and the server at the same writable journal.
- `git`, `files` and `worktree` use the shared workspace and Git services; managed removal uses the bundled native helper.
- `speech download`, `select`, `delete` and `transcribe` are explicit actions. Optional `sherpa-onnx-node` runs in a worker. Setup and ordinary status reads never download weights.
- `app set` takes the revision returned by `app get`; retry an uncertain request with the same operation ID. Agent tool calls on the server cannot change app preferences. `appControlPolicy` in `aiden.json` (`disabled`, `ask` or `safe`) limits app controls further.

## Credentials

`auth.json` is encrypted with an owner-private local wrapping key; legacy plaintext entries migrate atomically on first access. Keep the whole agent directory private: this protects against accidental disclosure of the credential file, but does not provide OS-keychain protection against someone who can read the wrapping key. MCP OAuth sign-ins and the Telegram token live in their own encrypted `credentials/insights.json`, apart from provider credentials. `aiden serve` deletes the keys and `aa-insights.json` / `openrouter-insights.json` caches that the removed `aiden insights` command stored.

## Where state lives

| Path | Contents |
| --- | --- |
| `~/.aiden/agent/` | Server state: `settings.json`, `auth.json`, `aiden.json` (device-local feature settings), `aiden-mcp.json`, `web-search.json`, `remote.json` (Remote identity, paired devices, connected apps and the MCP server setting), `aiden-mcp-chat-provenance.json` (which app started a chat, local only), `chat-read-markers.json` and `chat-triage.json` (Inbox read state and Pin, Done and Snooze), `schedules.json`, `hooks/` (hooks, approvals and run log), `sessions/`, `bots/`, `bot-service/`, `artifacts/`, `credentials/`, `serve.log` and the private control socket |
| `~/.aiden/` | Shared Aiden home (the desktop's portable `config.json`, `skills/`, `scripts/`; `memory/` is the shared desktop and server memory store, `ws-<folder-hash>` scopes) |
| `AIDEN_CODING_AGENT_DIR` | Environment override for the agent directory (mirrors Pi's `PI_CODING_AGENT_DIR`; use it for tests and for running more than one server). The server's control socket, `serve.sock`, lives in it, and Unix socket paths are limited to 103 bytes on macOS and 107 on Linux, so `aiden serve` refuses a directory too deep for its socket before starting anything, naming the limit |

New Memory databases support bounded incremental space reclamation on open and close. Existing databases keep their format. See [SQLite storage maintenance](../../docs/storage.md#sqlite-maintenance).

## Privacy and network

- **No telemetry.** The server ships without Pi telemetry, enforced three ways: the entry forces `PI_TELEMETRY=0` (which gates both the pi.dev `report-install` ping and Pi's attribution headers, and overrides settings), the settings default is off, and the build patches the ping's call sites and endpoint out of the bundle, asserted by `tests/bundle.test.mjs`. The shared desktop runtime and durable Bots, which don't read that switch, set their own request identity with no attribution (`main/services/pi-client-identity.ts`). The entry also turns off pi.dev's version feed (`PI_SKIP_VERSION_CHECK=1`, overridable), because this package versions independently.
- **Aiden usage data.** A server built from a clone or the Docker image has no project key and sends nothing. Only the `aiden serve` process of a distribution build (`npm run cli:dist`) can send the anonymous usage and crash data in [`docs/analytics.md`](../../docs/analytics.md); admin commands and `aiden run` send nothing, apart from the one final event of `aiden telemetry off`. It sends only after its one-time notice, shown at `aiden service install` or the first `aiden serve` on a terminal; a server that never showed the notice stays silent. `aiden telemetry status|on|off` is the switch (`off` also stops a running server; a server picks up `on` at its next start). `DO_NOT_TRACK=1` and `AIDEN_ANALYTICS=0` turn it off for that process, and a service does not inherit them from your shell, so use `aiden telemetry off` there. With `CI` set nothing is ever sent. State lives in `<agentDir>/aiden-analytics.json`, not Pi's `settings.json`.
- **Manual-only catalogs.** models.dev data is fetched only by the explicit `aiden catalog models-dev fetch` command, never on startup or in the background, and the fetched data is display-only. The server fetches no benchmark scores. Speech models download only with `aiden speech download`.
- **Prompt-cache diagnostics.** With `AIDEN_PROMPT_CACHE_DEBUG=1`, `aiden serve` writes one stderr line for each request that read less from the provider's prompt cache than expected. The line names the section that changed (`tools`, `system:<section>`, `messages`, `model` or `retention`), `ttl` when the cache outlived its documented lifetime, or `unknown` when nothing hashed changed and the cache should still have been alive. It gives short salted hashes and token counts, never prompt or message content. Cache-warming reads that Pi records in the session restart the lifetime, as in Pi's own miss scan.
- **Cache warming.** Off by default. With `"cacheWarmingEnabled": true` in `aiden.json` (the server's counterpart of the desktop's Settings → Context & Limits → Prompt cache switch), a chat turn someone is waiting on keeps its prompt cache warm while a long reply streams: Pi re-sends the request for one output token shortly before the cache would expire, which is billed. Once a reply from a paired phone or Mac settles, the server keeps that chat's cache warm while it sits idle, with the desktop's limits: at most three one-token refreshes, only within 30 minutes of the reply, and only while a refresh is expected to cost less than a cache miss. Idle warming stops when the chat gets a new message or turn, is deleted, or its model changes, when the device whose turn it was is revoked, or when the server stops. Bot, Telegram and scheduled runs never warm, and a `cacheWarming` value in Pi's `settings.json` is ignored. A session reads the switch when its turn starts.
- **Hour-long prompt cache.** With `"longPromptCacheRetention": true` in `aiden.json` (the desktop's Keep chat caches for an hour switch), an attended chat turn on a model whose provider supports it asks for the hour-long cache, which is billed at a higher write price. Such a turn is never warmed, mid-reply or idle. Bot, Telegram and scheduled runs keep the default lifetime. This differs from the desktop on purpose: there a turn a paired device starts keeps the default lifetime, but every attended turn on the server comes from a paired device, so the server's switch covers them.
- **Compaction on the cached prompt.** When a chat's context passes the compaction threshold, or you compact it by hand, the server asks for the summary as a continuation of the chat's last request, so the provider reads the chat's cached prompt instead of reprocessing it. That request asks for the default cache lifetime. A compaction after a context overflow, while any approved memory fact exists or was ever shown to the chat, in a Bot chat, or whose continuation would not fit the context window, sends Pi's own isolated summary request instead. Either way the stored summary is checked for removed memory facts and dropped if it restates one.
- **Prompt-cache breakpoints and Codex transport.** On Anthropic, a turn that adds always-on memory caches the system prompt before the memory as its own block, so a memory change leaves the rest of the prompt cached; on Amazon Bedrock Claude models the declared tools get their own cache point. Codex requests go over a WebSocket that sends the full request, the same content as HTTP streaming, unless Pi's `settings.json` sets `"transport": "sse"` or a proxy (`HTTPS_PROXY`, `ALL_PROXY`) applies to the Codex host, which keeps them on HTTP. A helper agent's worker process always uses HTTP streaming.
- **Remote.** Paired devices authenticate to the server's own TLS identity. Tailscale is used only after you choose it for pairing.
- **MCP server.** Off until you connect an app. It listens on loopback only and makes no outbound requests of its own.

## Linux container

Build from the repository root (requires Docker):

```bash
docker build -f packages/cli/Dockerfile -t aiden-cli:local .
docker volume create aiden-state
docker run --rm -it -v aiden-state:/home/node/.aiden \
  -v "$PWD:/workspace" aiden-cli:local
```

The default command is `serve`; append another command (for example `auth login <provider>` or `help`) to run it instead. The image runs as the unprivileged `node` user. Mounted workspace permissions must permit that user to read and write according to the selected access tier. Use a dedicated volume per server. Configure and pair Remote before publishing its port (49320 by default); mounting the Docker socket is unnecessary. Tailscale routing and LAN mDNS discovery depend on host networking and are best configured on the host. Inside a container the server advertises the container's own hostname, which phones usually can't resolve, so LAN pairing from Docker is untested; running `aiden serve` directly on the host is the tested path.

The build prefers architecture-verified prebuilt helpers from `prebuilt/native/<target>` (darwin-universal, linux-x64, linux-arm64; regenerate with `node scripts/build-native-helpers.mjs`, optionally `--docker linux/amd64 linux/arm64` for cross-targets) or a directory named by `AIDEN_NATIVE_PREBUILT_DIR`, so installing on a supported platform needs no C toolchain; it compiles from `native/` only when no matching prebuilt exists. macOS builds use Xcode Command Line Tools; Linux source builds use a C17 compiler and OpenSSL development headers. Windows native helper support is outside this implementation. No model catalogs, credentials, speech weights or private history are fetched into the image.

## How the rebrand works

Pi reads its identity (`APP_NAME`, config dir, env var names) from the `package.json` nearest its running code. The build bundles Pi's code into `dist/app/cli.js` and writes a generated `dist/app/package.json` with `piConfig: { name: "aiden", configDir: ".aiden" }`. That is the whole rebrand mechanism, and `tests/bundle.test.mjs` pins it. The bundle script is a port of Pi's own `build-coding-agent-bundle.mjs` (same externals and lazy-loader emission); runtime externals resolve from this package's `node_modules`. `dependencies` lists only what the bundle still loads from `node_modules` at run time (photon-node, quickjs-wasi's wasm file, minimatch for the glob worker, and the optional sherpa-onnx-node). The pi packages and every other library esbuild inlines are `devDependencies`, so a production install (`npm ci --omit=dev`, as the Docker image does, or installing the `npm pack` tarball) pulls in only those.

`scripts/patch-branding.mjs` (run inside every build) rewrites Pi's installed dist so server chats use a system prompt that says "running inside Aiden". The shipped bundle is asserted Pi-free by `tests/bundle.test.mjs`.

## Development

```
packages/cli/
  src/cli.ts            # entry: static --version/help answers, then the command runtime
  src/commands.ts       # admin command dispatch
  src/serve.ts          # the server: scheduler, Telegram, Bots, Remote, control socket
  scripts/build.mjs     # esbuild bundle + asset vendoring + app-root package.json
  tests/                # bundle structure, runtime, parity suites
  dist/app/             # build output, a self-contained app root (gitignored)
```

From this directory, after the root install: `npm install && npm run type-check && npm run build`. `npm test` builds nothing; run `npm run build` first, because the tests exercise the built bundle. From the repository root, `npm run test:cli` installs, type-checks, builds and tests in one step.

History: the CLI started as a rebranded Pi terminal app and became a headless server on 2026-10-30 (git history retains the earlier plans). `aiden run` was added in December 2026.

The optional Open work management API is currently wired by the Electron desktop host, not `aiden serve`. The CLI does not advertise `bot:open-work`; paired clients keep that management surface unavailable for this host. The shared runtime’s request-scoped Stop and evidence helpers remain portable. See [Open work](../../docs/bot-open-work.md).

Routine-model management (`bot:routine-models`, including its protected execution grants and unconfirmed-cost Resume controls) and Bot peers (`bot:peers`) also require the Electron host. `aiden serve` retains its current routine model defaults and does not install pair authority, the peer delivery actor, or `message_peer`. See [CLI durable Bots](../../docs/cli-durable-bots.md) and [routine models](../../docs/bot-routine-models.md).

Bot routines on `aiden serve` need durable Bots (`aiden bots enable-durable`); without them a routine run fails with that instruction. Each run adds the routine's saved `routine_notes` and matching `waits.json` entries to its prompt, and a `[SILENT]` reply is recorded as `result: "silent"`. A per-run spending limit applies to each run. A routine that fires while its Bot is running a turn waits for that turn. A fire that already ran, or one while the Bot is paused or waits for Resume, is skipped. Nobody watches a routine run or a turn another Bot started, so a connection call that isn't in the routine's `approvedReadActions`, and any step that would ask first, is refused at once. Removing a routine or a Bot clears its waits and notes. The server doesn't offer Bots the `routines`, `await_event`, `routine_no_update`, `routine_notes` or `wake_up` tools yet.
