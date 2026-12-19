# One-shot `aiden run` plan

Status: proposed, no code yet
Date: 2026-12-18
Baseline: `c4eed4f55`

## Why

Aiden can't enter the Hugging Face Harness Leaderboard because `packages/cli` has no command that runs one task and exits. The board installs a pinned Linux release, pipes a task file to a command in the task's folder, then reads the result from disk. Pi, Oppi and OpenCode all have such a command.

```bash
aiden run --provider hlb --model org/model --thinking high < task.md
```

Two things make the result worth submitting:

- It runs the same turn that `aiden serve` runs, so the score describes Aiden and not a lookalike.
- It leaves nothing behind in the person's Aiden profile.

This reverses a written rule. `AGENTS.md` says the CLI is "serve-only: no interactive TUI, print mode, or RPC mode". The same PR changes it to allow `aiden run` and keeps the ban on a TUI, RPC mode and Pi's own print mode.

## What the command does

| Part        | Behavior                                                                                                                               |
| ----------- | -------------------------------------------------------------------------------------------------------------------------------------- |
| Task        | Read from stdin. An empty task, or a terminal on stdin, is an error.                                                                   |
| Model       | `--provider` and `--model` are required. An unknown pair fails before any request.                                                     |
| Thinking    | `--thinking` is optional. A level the model doesn't support is an error listing the supported ones. Pi would silently pick a near one. |
| Access      | Full access to the current folder, for this run only. Nothing is added to the real `workspaces.json`.                                  |
| Memory      | Off: the memory store is never opened, so nothing is recalled or written.                                                              |
| Telemetry   | None. The analytics client never loads, even in a keyed build with consent given.                                                      |
| Output      | The final answer on stdout, everything else on stderr. `--json` prints JSON lines instead.                                             |
| Exit code   | 0 for a complete answer, 1 for any failure, 143 / 130 / 129 for SIGTERM / SIGINT / SIGHUP.                                             |
| State       | In a private temporary folder, deleted at exit. `--state-dir <dir>` keeps it, including the live session journal.                      |
| Shell limit | `--command-timeout <seconds>` changes `run_command`'s 120-second limit for this run.                                                   |

These count as failures: a provider error, no final answer, a reply cut off at the output token limit, a hook that refuses the prompt, and the inactivity limit.

`--json` prints Pi's session header, then each completed session event, then one line of Aiden's own:

```json
{
  "type": "aiden_result",
  "status": "completed",
  "exitCode": 0,
  "text": "…",
  "usage": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "cost": 0 }
}
```

Streaming deltas are left out: `message_end` already carries the full message. `status` is `completed`, `failed` or `cancelled`; a failure adds `error`.

## What I found

**The current turn can be reused.** `createDaemonChats` (`packages/cli/src/daemon-chats.ts:225`) already runs a chat turn without a server, socket or paired device. The uncommitted Harness Bench drives it this way. I also ran one turn against a fake local provider, using the bench worktree's 2026-12-14 build (not this baseline):

- A stop during `sleep 60` ended the turn in 82 ms and killed the child process.
- The turn wrote to `auth.json`, `models-store.json`, `prompt-section-key`, `usage.json` and `daemon-chats/`.
- A variable named `AIDEN_RUN_API_KEY` was hidden from the model's shell. `BENCH_KEY` was not.

**Five things would go wrong with a thin wrapper:**

1. **A cut-off reply looks like success.** A reply that ends with `length` is sent as `chat:done` (confirmed in the probe; same check at `daemon-chats.ts:1376`). `run` has to read the stop reason itself.
2. **It would grant Full access permanently.** The turn reads its permission from `workspaces.json`, so using the real profile would leave the folder at Full access for phones and schedules too.
3. **It would share files with a running server.** `daemon-chats/` has one owner by design.
4. **A hook that asks for approval would wait five minutes.** Nobody can answer, and only Bot and scheduled turns refuse at once (`daemon-chats.ts:1008`).
5. **A closed stdout exits 0.** `exitQuietlyOnClosedStdout` calls `process.exit(0)` on EPIPE. That suits `aiden schedule list | head`, but here it would report success mid-turn and skip cleanup.

**The shell limit probably costs score.** `run_command` stops every command at 120 seconds (`main/services/coding-tools.ts:59`), and the model can't change that and isn't told. Long builds and training jobs are common in Terminal-Bench. On the same board Oppi allows 300 seconds and Freehand lets the model ask for up to a day. A silent command over five minutes would also trip the turn's inactivity limit.

**The board's contract fits** (read from the Space's public code at `f770b746`):

- It gives a `<task_file>` for stdin, writes config files before the run, and runs `after_run` copy commands even after a timeout.
- `key_env` can be any non-`HF_` name, so use `AIDEN_RUN_API_KEY`, which stays hidden from the model's shell.
- It accepts ATIF, or a few native formats. Its `prime-agent` converter reads the same Pi entries Aiden's journal has, but labels the result "prime-agent". So Aiden needs its own ATIF writer before submitting.

## Approaches

| Approach                                                   | For                                                                      | Against                                                                                                                               |
| ---------------------------------------------------------- | ------------------------------------------------------------------------ | ------------------------------------------------------------------------------------------------------------------------------------- |
| **A. Reuse the serve turn with separate state (proposed)** | Same tools, prompt, compaction, hooks and stop handling as a served chat | Needs a small split in `createDaemonChats` between the profile it reads and the state it writes                                       |
| B. A new session builder, like `runScheduledInference`     | Self-contained                                                           | A second copy of the turn that drifts. The scheduled one already lacks compaction handling, hooks and todo, and caps runs at 24 turns |
| C. Start `aiden serve` and drive it over MCP or the socket | No change to the turn                                                    | No thinking level, approvals can't be answered, needs a port, and adds a second process to clean up                                   |

Pi's own `runPrintMode` isn't a fit either: it would run Pi's tools and prompt, and the board already lists Pi.

## Design

```
aiden run ──> run-command.ts   flags, stdin, signals, output, exit code
                  │
                  └──> one-shot.ts   makes the state folder, runs one turn, returns a typed result
                            │
                            └──> createDaemonChats(profileDir, { stateDir })   the existing turn
```

**Profile and state.** `createDaemonChats(agentDir, { stateDir = agentDir } = {})`. `aiden serve` passes nothing and behaves as it does now.

| Read from the profile                                                                  | Written to the state folder                                                                                     |
| -------------------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------- |
| Providers, credentials, Pi settings, `aiden.json`, MCP, web search, global `AGENTS.md` | Chats, journals, workspace access, usage, advisor attempts, artifacts, background subagents, prompt section key |

Credentials stay in the profile because an OAuth refresh must be saved where the next command will find it. Creating the model runtime can therefore still touch `auth.json` and `models-store.json`, as `aiden provider list` does.

The state folder's `workspaces.json` holds one entry: the canonical current folder, `access: "full"`, `memoryEnabled: false`. Memory gets the state folder, sees it is off and never opens a store.

**New options on `llmClient.start`:**

- `unattended: true` makes the turn unattended without labelling it `scheduled`. Hook asks are refused at once and Full access is checked.
- `onSessionEvent(event)` passes Pi's session events through. `run` uses it for `--json`, the stop reason and token totals.
- `commandTimeoutMs` goes to `cliWorkspaceCodingTools`. When it is set, the tool description states the limit, and the inactivity limit pauses while `run_command` runs, because the command has its own deadline.

**Hooks.** The person's approved hooks still run, because a deny hook is their safety rule. The hook store is copied into the state folder first, so a running server's copy has no second writer. The real store stays protected from the agent's file tools.

**Stopping.**

1. Signal handlers are installed before anything else, with `process.on`. With `once`, `proper-lockfile`'s exit hook re-raises the signal before cleanup.
2. The first signal stops the turn. The running command's process group gets SIGTERM, then SIGKILL a second later.
3. `run` waits for the turn to settle, closes MCP servers, removes the temporary state, prints the `--json` result line and exits with the signal's code.
4. If that takes over 10 seconds, or a second signal arrives, it exits at once.
5. A closed stdout follows the same path and exits 1.

A server the model started in the background with its output redirected keeps running after a normal exit, as it does today. Graders may check for one.

## Tasks

Each task starts with a failing test and ends in a commit. New tests go in `packages/cli/tests/run.test.mjs`, which must be added to `scripts.test` in `packages/cli/package.json` or `test:ci-policy` fails. They run the built `dist/app/cli.js` as a real process against a local fake provider, reusing the reply helpers from `daemon-turns.test.mjs` (moved to `tests/fixtures/fake-provider.mjs`).

### 1. Split profile from state

Files: `src/daemon-chats.ts`, `src/extensions/advisor.ts`, `tests/daemon-turns.test.mjs`

- [ ] Test: with a separate `stateDir`, a full turn changes nothing under the profile except `auth.json`, `models-store.json` and their lock files.
- [ ] Add `stateDir` and move each write listed above to it. `createAdvisorInlineExtension` gets the state folder for attempts and usage.
- [ ] The existing daemon suites pass unchanged.

### 2. Turn options

Files: `src/daemon-chats.ts`, `src/workspace-coding-tools.ts`, `main/services/coding-tools.ts`

- [ ] Test: a hook that asks is refused at once on an `unattended` turn whose usage source is `chat`.
- [ ] Test: with a 1-second limit, `sleep 5` is stopped, the model is told, and the tool description states the limit.
- [ ] Test: a silent command longer than the inactivity limit doesn't end the turn while the command is within its own limit. Use the watchdog's injectable clock.
- [ ] Add `unattended`, `onSessionEvent` and `commandTimeoutMs`. Desktop and serve defaults stay the same.

### 3. The one-shot runner

Files: new `src/one-shot.ts`, `src/hooks.ts`

- [ ] Create the state folder (`0700`), write the workspace entry, copy the hook store, start hooks, create the chat, run the turn, then clean up in `finally`.
- [ ] Return `{ status, text, stopReason, error, usage }`. `length`, `error`, `aborted` and a missing answer are never `completed`.
- [ ] Check the provider, model and thinking level before creating the chat, using Pi's `getSupportedThinkingLevels`.
- [ ] Tests: success, provider error, cut-off reply, unknown model, unsupported level, and a refusing prompt hook.

### 4. The command

Files: new `src/run-command.ts`, `src/command-help.ts`, `src/commands.ts`, `src/cli-runtime.ts`, `src/exit-after-flush.ts`

- [ ] Parse flags strictly: an unknown, repeated or missing one prints the usage line and exits 1. `aiden run --help` exits 0.
- [ ] Add `run` to `CLI_COMMANDS`, the help text and `dispatchCommand`. The module loads on demand.
- [ ] Add a way for `run` to replace the exit-0 EPIPE listener.
- [ ] Tests: only the answer is on stdout; every `--json` line parses and the last is `aiden_result`; empty stdin fails; `| head -1` exits 1 and leaves no state folder or child process.

### 5. Signals

Files: `src/run-command.ts`, `tests/run.test.mjs`

- [ ] Test SIGTERM at three points: before the first request, mid-stream, and during `sleep 60`. Each exits 143 with no surviving child and no temporary folder.
- [ ] Test: `--state-dir` keeps a readable journal after SIGTERM and after SIGKILL.
- [ ] Test: SIGINT gives 130, and a second signal exits at once.

### 6. Isolation

Files: `tests/run.test.mjs`

- [ ] Memory: with a fact saved for the folder, the request doesn't contain it, no memory tool is offered, and the database bytes are unchanged.
- [ ] Telemetry: with consent on file, `tests/fixtures/trace-loads.mjs` shows no analytics client load and `aiden-analytics.json` is unchanged.
- [ ] A run completes while `aiden serve` is up on the same profile, and the server lists no new chat or workspace.
- [ ] Two runs at once in different folders both finish.

### 7. Docs and checks

- [ ] `AGENTS.md` (the CLI rule), `packages/cli/README.md` (a "Run one task" section, plus the opening paragraph), `docs/development.md`, `docs/hooks.md` (the surfaces table), `docs/analytics.md`, `docs/privacy.md`, `docs/linux.md`, and `.memory/remote-and-cli.md` for the profile/state split and the EPIPE trap.
- [ ] `npm run test:cli`, `npm run verify:static`, and the coding-tools suite.
- [ ] Run it once in the Docker image on Linux x64 as the non-root user.
- [ ] Delete this plan once it ships and move what's left to `follow-ups.md`.

One PR. Tasks 1 and 2 change shared code and deserve the closest review. Nothing here touches the Remote contract, the phones or onboarding.

## Choices to check

- **Memory is fully off, not just read-only.** You asked for no writes. Recall also opens and may migrate the shared database, and it would make runs depend on earlier ones.
- **The 120-second default stays.** The leaderboard manifest can pass a higher value, and that value will be visible in the submission.
- **Usage isn't added to the local ledger.** The totals are in the `--json` result.
- **MCP servers and web search follow the profile.** A fresh benchmark profile has no MCP servers, but web search is on by default. Its manifest must write `web-search.json` with it off: a task answer found online counts as a fail.

## Not in this plan

Still needed before submitting, in order:

1. An ATIF writer, as `--atif <file>`, built on the same session events.
2. A pinned Linux x64 release with a sha256. `npm pack` leaves out the three runtime dependencies and Node, so the archive has to include them. The native helpers need glibc 2.34, so file edits and locks would fail on older images such as Ubuntu 20.04 or Debian 11. Check the task images, and link the helpers statically if any are that old.
3. The manifest, logo and settings record, after Hugging Face announces its new submission process.
4. A local Harbor baseline against Pi.

The file tools also refuse paths outside the current folder. `run_command` can still reach them, so tasks aren't blocked, but the baseline should measure what that costs.
