# `aiden serve` daemon state machines: transition worksheets

Lane D of the explicit state-machine migration. These worksheets record how the `aiden serve` owners behave at this baseline so an extraction can be checked against them. IDs are `cli-native:Cnn` from the state-machine inventory. A ranking there is architectural priority, not a confirmed defect. A defect is named here only when a test reproduces it.

Baseline: `bc663001f`. Oracles live in `packages/cli/tests/daemon-turns.test.mjs` (C09, C10, C11) and `packages/cli/tests/serve-lifetime.test.mjs` (C03, C04, real processes), plus the existing `tests/parity.test.mjs` lifecycle cases and `tests/runtime.test.mjs`.

Local baseline before any extraction: every CLI suite passes. A fresh worktree first fails one `tests/extensions.test.mjs` case that evaluates `src/` directly, because `build/native/aiden-lease-flock` does not exist until the native helpers are built. That is checkout state, not a product failure.

## C09: daemon turn admission and handoff

Owner: `DaemonTurnOwner` in `packages/cli/src/daemon-turn-lifecycle.ts`, over the shared `ChatTurnAdmission`, whose axes (authority, preparation) it reuses. It is the single writer of per-chat custody. `isChatBusy`, capacity, idle waits and shutdown all read that one map.

Custody is `lease` (with preparation `pending` or `settled`), `settling` (revoked, admitted work still running), `generation`, or idle. Intake is `open` or `closed`.

| Event | Prior custody | Guard | Next | Effect | Linearization point | Visible result |
|---|---|---|---|---|---|---|
| `beginChatTurn` | idle | intake open, chat not deleting, fewer than 3 chats in `lease` or `generation`, admission accepts | `lease`, `pending` | lease with 60 s expiry | `admission.tryBegin` | lease |
| `beginChatTurn` | anything else, or a guard fails | | unchanged | none | | `null` |
| `settleAsyncWork` | `lease`, `pending` | same lease | `lease`, `settled` | wakes idle waiters | | |
| `settleAsyncWork` | `settling` | same lease | idle | wakes idle waiters | | |
| lease release or expiry, `cancelChat` | `lease`, `settled` | same lease | idle | frees the slot | `lease.release` | |
| lease release or expiry, `cancelChat` | `lease`, `pending` | same lease | `settling`: no capacity, chat still busy, shutdown waits | | `lease.release` | later `start` refuses |
| `start` | `lease`, `settled` | intake open, owner live, same chat, turn and owner | `generation` | session-file lease, then `handoff` registers custody, activity and run journal, then releases the lease | `admission.handoff`, one synchronous step | `true` |
| `start` | anything else | | unchanged | session-file lease released if taken | | `false`, no event |
| generation released | `generation` | same run | idle | run's `settled` resolves | `turns.release` | |
| `stop` | any | | intake closed | revokes every lease, cancels with `application_shutdown`, waits for every held chat | `closeIntake`, before the first await | `beginChatTurn` and `start` refuse |

A lease or run whose chat has moved on to a newer entry changes nothing. Stale events are dropped by entry identity.

Capacity stays as it was: a `settling` chat takes no slot, because it can start nothing. Its bytes stay charged in `ChatTurnAdmission`.

In the Rust server `DaemonChats::stop` keeps this order, and the whole stop has deadlines: see [the Rust app](physical-teardown.md#the-rust-app).

Retained: `ChatTurnAdmission` and `ChatDeletionGate` are the shared owners. Lane A owns their internals.

## C10: daemon generation execution and persistence

Owner: `DaemonGenerationRun` in `daemon-turn-lifecycle.ts`, driven by `perform` in `daemon-chats.ts`.

| Stage | Entered by | Stop request | Failure | Terminal |
|---|---|---|---|---|
| preparing (chat, Bot authority, workspace, runtime, extensions) | `start` | seen at the next `assertAuthority` | `chat:error`, no answer saved | `failed` or `cancelled` |
| session bound | `createAgentSession` | session abort | same | same |
| prompting and tools | `session.prompt` | session abort, approval lapses | partial answer saved once when any text or message exists | same |
| final save | prompt ended with a final assistant message | not observed, the save completes | save failure: `chat:error`, then one retry as the partial answer | `completed` only once `appendMessage` returned |
| cleanup | always | | handler errors stay contained: Pi's `emit` catches them | `session_shutdown`, dispose, closers, usage |
| released | `perform` settled | | each cleanup step runs whatever an earlier one threw | custody cleared, activity settled, run journal settled, session-file lease released, `settled` resolved |

Independent axes: stop request (`requestStop`, with its first origin), terminal persistence (`none`, `final_saved`, `partial_saved`, `partial_lost`), client delivery, physical release. `chat:done` is sent after the durable save and before cleanup, so a chat stays busy briefly after `chat:done`. A timeout or lost owner is a stop with no origin.

## Defects fixed during extraction

Each has a reproduction in `packages/cli/tests/daemon-turns.test.mjs` that failed before its fix.

- **Shutdown did not wait for revoked work.** `stop()` listed only live leases and running generations. A cancelled or expired reservation whose append was still in flight was dropped from the list, so the process could exit under the write.
- **A stop during a Bot authority check did not stop the prompt.** The Bot branch of `assertAuthority` returned straight after its awaited revalidation. A stop landing there let `session.prompt` run: the session abort had already come and gone, and Pi contains the `before_agent_start` rejection, so a provider request went out. The tool path had the same gap.
- **A failed session-lease removal hung idle waiters.** An exception in `release` skipped resolving `settled`, so `waitForChatIdle` and shutdown never returned.
- **A throwing activity listener reported idle with the session lease held.** One `try` covered activity, run journal and lease removal, so a listener that threw skipped the other two while `settled` still resolved. The next turn on that chat then failed to take its lease. Each step now runs on its own.
- **A run that failed to register held the chat forever.** If `activity.begin` or the run journal threw inside `handoff`, custody stayed `generation` with a run that nothing would ever start or release, so the chat stayed busy and `stop()` hung. `start` now returns the chat and rethrows.
- **A failed final save was recorded as completed.** The projector had already closed as `completed`, so `finish("failed")` changed nothing, and both `chat:error` and the retried message carried a `completed` timeline. Both now say `failed`. The transient `chat:timeline` event sent as the projector closed still says `completed`, because the projector is a shared owner.

## C11: daemon tool approval

Owner: the shared `ToolApprovalCoordinator` (`main/services/tool-approval.ts`, Lane B's), which holds one-shot settlement, owner scoping and abort. `packages/cli/src/daemon-approvals.ts` adapts it and adds only the 300 s expiry, the `approval_` id and the journal decision. The `tool_call` handler in `daemon-chats.ts` keeps the grant recheck. For workspace tools `full` runs with no prompt, `none` blocks, `ask` prompts; Bot tools follow the capability grant instead. `remember_fact` and `forget_fact` are gated (`authorizeMemoryProposal`/`authorizeMemoryRemoval`) before the `tier === "full"` shortcut, so they always require explicit owner approval on an approvable attended turn whatever the access tier. A turn with no approval channel (scheduled/unattended, Bot, or an outside MCP app turn) omits the memory write tools (recall-only) and immediately refuses a stray write call. The Rust server keeps the same machine in `rust/apps/aiden-server/src/daemon_turns.rs` (`ask_person`) and `daemon_memory.rs`.

| Event | Prior | Guard | Next | Effect | Visible result |
|---|---|---|---|---|---|
| tool call, `ask` | | arguments at most 1,700 bytes, run not stopping | pending | registered, expiry armed, attention raised | `chat:approval` |
| hook `ask`, any access tier | | attended turn, same limits | pending | as above, with the hook's reason after the tool in the summary, so Remote's 2,000-character clip can't hide the end of the tool request | `chat:approval` |
| hook `ask`, any access tier | | unattended turn or Bot turn | | no prompt | tool blocked |
| memory write/removal, any tier | | approvable attended turn, valid proposal/removal, stored turn anchor | pending | exact fact/proposal, scope and `model_proposal` provenance (`turnId = options.turnId ?? streamId`, turn's own stored user message anchor) summarized; hook `ask` reason appended; inactivity watchdog held | `chat:approval`; allow writes, deny/expiry blocks |
| memory write/removal, any tier | | unattended, Bot, outside MCP app, or no stored turn user message | | write tools omitted (recall-only); a stray call is refused with no card | tool blocked |
| publish throws | pending | | unavailable | attention withdrawn | tool blocked |
| owner answer | pending | same owner | allowed or denied | journal records the decision, attention withdrawn | `approve` returns `true` |
| host answer | pending | `runs:control` at the caller | allowed or denied | same | `approveAsHost` returns `true` |
| any answer | not pending, or another owner | | unchanged | none | `false` |
| expiry | pending | | expired | journal records `expired`; inactivity deadline resumes after settlement | tool blocked |
| turn abort | pending | | cancelled | journal records `cancelled` | tool blocked |
| grant recheck | allowed | authority current, arguments unchanged, access not `none` | dispatched | tool runs | `chat:tool` result |
| grant recheck | allowed | any check fails | blocked | none | model hears the refusal |

The adapter reports each raised prompt once, from the outcome the coordinator settled it with, so it does not depend on the coordinator having seen the publish finish. That covers a publish that settles its own prompt, a publish that then throws, and a `raised` that throws.

Linearization: the grant is checked again after the wait, so a late `allow` cannot outrun a revocation. While a card is pending the generation's 5-minute awake-time inactivity deadline is held (the independent absolute six-hour wall-clock deadline stays armed); the approval's own 300 s expiry settles it as expired/cancelled, blocks the tool with its reason, and re-arms inactivity for the rest of the turn instead of cancelling the whole generation.

## C03: serve admission and resource lifetime

Owners: `ServeLifetime` in `packages/cli/src/serve-lifetime.ts` for the control socket's phase and accepted commands, driven by `serve` and `serveOwned` in `packages/cli/src/serve.ts`.

| Phase | Entered by | Control socket | Chat admission | Leaves when |
|---|---|---|---|---|
| lease held | `acquireLease` | absent | none yet | a throw releases the lease |
| `starting` | Remote, socket, scheduler | answers once bound | open | ready, failure or a signal, into draining |
| `serving` | `markServing`, before `onReady` | answers | open | signal |
| `draining`: ingress closed | `beginDrain` | refuses new connections and commands | `chats.stop()` closes it synchronously | |
| `draining`: services | `Promise.allSettled` of chats, Bots, Remote, scheduler | accepted commands keep running | closed | all settled |
| `draining`: commands | `settleCommands` | clients destroyed only afterwards | closed | every accepted command answered and its reply flushed, or its client gone |
| released | socket removed, MCP recording flushed and stopped, lease released | absent | closed | process exit |

Order matters in two places: `chats.stop()` runs first so no other stopping ingress can begin a turn, and every accepted command settles before the lease is released. A hung command therefore holds shutdown: `aiden serve stop` escalates to KILL at its deadline, and a second signal ends a foreground server.

A signal in `starting` drains the socket at once and skips every later startup step, without reporting ready. A step already running finishes first, so one that never settles is ended by `aiden serve stop` at its deadline.

**Defect fixed:** a signal during startup was not seen until all of startup had finished. The socket kept taking commands, the scheduler still started, and `onReady` still fired.

**Defect fixed:** an accepted command was not tracked, so shutdown destroyed its client and released the lease while it was still changing state. The client saw `Daemon closed without a response`, and the write could land with no owner. Reproduced in `tests/serve-lifetime.test.mjs`.

## C01 and C02: daemon ownership, startup, shutdown and stale recovery

Owner: `packages/cli/src/serve-lifecycle.ts`, over `acquireLease` (`state.ts`). Covered by the `tests/parity.test.mjs` lifecycle cases: stale `flock-v1` metadata, legacy live owners, recycled PIDs, lease replacement during stop, forced stop with and without a detached group, recorded MCP groups, and failed startup.

Start: start lease, recover stale lease, refuse when running, spawn, poll until the socket answers and `owner.pid` is the spawned PID, or TERM, wait 2 s, KILL the group.

Stop decisions are pure tables in `packages/cli/src/serve-ownership.ts`. Signals, polling and cleanup stay in `serve-lifecycle.ts`. Startup stays there too: it is one linear path under its start lease, so a machine would add nothing.

| When | Observed | Decision |
|---|---|---|
| Before signalling | `daemon` | TERM, then poll |
| | `gone` or `foreign` | clear artifacts under the guard, report `not running` |
| | `aiden` | refuse: a one-shot command holds the lock |
| | `unknown` | refuse: nothing can verify it |
| While polling | lease gone or owner changed | stopped |
| | PID gone, or `foreign` on the periodic check | clear artifacts, stopped |
| At the deadline | owner changed | stopped: a replacement is not the daemon asked to stop |
| | same owner, `daemon` | KILL (its group only when `detached` and it leads the group) plus recorded MCP groups, then wait for `pidAlive` to confirm exit |
| | same owner, `gone` or `foreign` | clear artifacts, stopped |
| | same owner, `aiden` or `unknown` | report that the stop is unconfirmed, keep the lock, and advise no signal |

Evidence of exit is `pidAlive`, never the signal.

**Defect fixed:** the periodic `foreign` check ran only every tenth poll, so a PID that stopped being ours just before the deadline fell through to `did not stop ... try kill -9 <pid>`, sending the person to kill an unrelated process. Reproduced in `tests/serve-lifetime.test.mjs` with a process that `exec`s into something else.

**Defect fixed (2026-11-24, Phase 4D):** `aiden serve stop` could not force-stop an orphaned MCP grandchild survivor whose wrapper (`npx`, `uvx`, or launcher script) had already exited and been reaped, because `daemonMcpGroups()` in `packages/cli/src/serve-lifecycle.ts` required a direct child (`ppid === pid`). `AidenStdioTransport` (`main/services/mcp-stdio-transport.ts`) now captures the leader's kernel start identifier (`proc:<starttime>` on Linux, UTC `lstart:<timestamp>` on macOS), observes pre-exit group members alongside the verified live leader, and when the leader exits only captures a surviving same-UID group member `{ pid, startId }` via `captureProcessGroupSurvivors()` if it (or its same-UID ancestor in `pgid`) is proven by pre-exit live-leader observation, by holding a peer endpoint of this transport's own still-open anonymous stdio pipe/socketpair (with post-check `startId` re-verification), or by live ancestry from the daemon — failing closed (`[]`) and immediately dropping the group record otherwise so a foreign same-UID leaderless group reusing the PGID after exit can never be captured. `recordServeMcpGroups()` publishes those incarnation records (`groupRecords`) bound to the daemon's lease token when present. `selectDaemonMcpGroups()` selects (1) any recorded group with a member descended from `daemonPid` (provided any live leader matches its recorded `leaderStartId`), and (2) any leaderless recorded group (`pid === group` absent) ONLY when a live non-zombie same-UID member matches—or descends from a group member matching—a recorded survivor `{ pid, startId }`. Same-UID membership alone is never accepted, so a stale PGID reused by an unrelated same-UID wrapper that exits fails closed alongside recycled leaders, `daemonPid`/`daemonPgid`, zombie-only groups, and foreign-UID groups. `AidenStdioTransport`'s survivor poll (`forgetWhenGone`) and `reapGroup()` use the same incarnation proof so a dead or reused PGID is dropped immediately rather than signalled or kept live. Verified by pure selection, pipe-endpoint parser, and real-process survivor-proof tests in `main/shared/process-group.test.ts`, `main/services/mcp-stdio-transport.test.ts`, and `packages/cli/tests/serve-lifetime.test.mjs`.

The Rust server keeps the same proof in `rust/crates/aiden-mcp/src/{transport,process_group}.rs` and records groups from `record_serve_mcp_groups` (`rust/apps/aiden-server/src/serve_lifetime.rs`). The transport publishes a group before it reads the leader's start identifier, and waits (at most 2 s) for each publication to be durably renamed at registration, leader identification, survivor capture and removal. Changes made while a write is pending share the next one. `McpGroupRecording::stop` flushes the last snapshot, reports a failed write and fences later ones; the server awaits it before it releases the lease, so a released `serve.lock` is never recreated. Tested in `rust/apps/aiden-server/tests/serve_lifecycle/lifetime.rs` and `rust/crates/aiden-mcp/tests/parity/{process_group,mcp_stdio_transport}.rs`.

## C04: local daemon command framing

Owners: `remoteDaemonCommand` (`daemon-control.ts`) and the socket handler in `serve.ts`. One request per connection, framed by a newline, 64 KiB request ceiling, 8 MiB response ceiling, UTF-8 decoded across chunks. The client settles once for result, error, closed without a frame, oversized reply and transport error. It is a stream parser, not a product mode. Retained as it was, with no state model: that would add nothing to a one-shot parser.

**Defect fixed:** both ends parsed their whole buffer, so a frame followed by more bytes in the same chunk failed as bad JSON, while the same bytes in two chunks succeeded. Each end now reads only its first frame, and its ceiling applies to that frame alone. The client closes on that frame, so a peer that keeps writing can neither grow its buffer nor keep it alive.

**Defect fixed:** when the chunk that crossed the 8 MiB ceiling also completed the frame, the client destroyed the socket and then parsed and returned the reply anyway, so the ceiling did not hold on the last chunk.

## C14: interrupted chat deletion

Owner: `recoverChatDeletions` in `daemon-chats.ts`, over the `daemon-chat-deletions.json` tombstones and `ChatDeletionGate`. The file format is unchanged.

| Event | Prior | Next | Effect |
|---|---|---|---|
| daemon constructed | tombstone on disk | chat closed | `ChatDeletionGate` held, so `beginChatTurn` refuses |
| recovery | closed | closed | bot history, journal, then chat record removed, each repeatable |
| tombstone removed | closed | gone | gate released |
| any step fails | closed | closed | tombstone kept, retried on the next start |
| record unreadable | unknown | every chat closed | no server starts, Remote or not |

Recovery runs in `serve` for every server. A failure there is logged and closes only those chats. `createCliRemoteChats` runs it again and still fails startup, because Remote must not list a chat whose deletion is stuck.

**Defect fixed:** recovery lived only in `createCliRemoteChats`, so `aiden serve --no-remote` neither finished a committed deletion nor closed the chat to new turns.

## C15: schedule consent publication (removed)

Removed on 2026-11-18. The consent receipts (`approvedMutation` in `createCliScheduler` over `assertScheduleApproval` in `schedule-tool-approval.ts`) had no producer after the model-facing schedule tool was retired in #675, so the owner, its module and `tests/schedule-consent.test.mjs` were deleted. Admin `aiden schedule` mutations write directly through the shared schedule service, as they always did, and now reject extra arguments instead of reading a third one as an approval.

## Triage of the remaining `cli-native` entries

"Retained" means already explicit or fenced, with the listed coverage, and no conversion here would add a guarantee. None of these was reproduced as a defect.

| Entry | On the serve path | Disposition |
|---|---|---|
| C05 service install | No, admin command | Deferred: #733 and the subagent upgrade branch both change `service.ts`. Covered by `tests/service.test.mjs`. |
| C06 pairing presentation | Startup only | Retained: presentation, and #733 changes `serve-command.ts`. |
| C07 Tailscale health wait | Startup only | Retained: single settlement and a byte bound, covered by `tests/reachability.test.mjs`. |
| C08 Linux Bonjour | Yes, Linux | Retained: generation and child identity already fence late callbacks. Not exercised against real avahi here. |
| C12 Bot pause | Yes | Retained (2026-11-24 Phase 4E review): `packages/cli/src/bots.ts#L110-129` writes durable pause first (through `durable.runtime.pause` or `bot-pause-store`, which fails closed on unreadable files), then drains active chats via `stopChatWork` (C09 settlement). `assertNotPaused` checks the same store before turns. |
| C13 durable Bot migration | Admin command | Retained: `preparing` and `enabled` are already an explicit durable marker. |
| C16 scheduled execution | Yes | Retained (2026-11-24 Phase 4E review): `packages/cli/src/schedules.ts#L27-80` delegates timing, 12h late skip, 3-failure auto-pause, and `stopAndSettle()` drain to `createScheduleServiceCore`, tracks per-task `active` `AbortController`s with `finally` removal, and rechecks workspace full-access + provider fingerprint before launch and on every `tool_call`. `packages/cli/src/scheduled-inference.ts#L59-116` combines external + watchdog/budget signals (64 tools, 24 turns, 2 MiB reply, 5m awake-time inactivity / 6h absolute wall-clock deadline) and cleans up watchdog, listeners, session, MCP pool, and usage in `finally`. |
| C17 inference metering | Yes | Retained: an algorithmic streaming counter, deferred after P6 by the plan. |
| C18, C19 child inference and worker RPC | Yes, through Bot subagents | Blocked: the subagent upgrade branch rewrites `subagent-process.ts` and `subagent-worker.ts`. Revisit after it lands. |
| C20 MCP connection incarnation | Yes | Retained: entry identity fences every await, covered by the MCP pool cases in `tests/parity.test.mjs`. |
| C21 terminal provider auth | No | Skipped: interactive terminal only. |
| C22 speech worker | Yes, through Remote | Retained: worker and client identity already fence late exits, and Remote stop awaits `speech.stop()`. |
| C23 avatar decoder | Yes, through Remote Bots | Retained: bounded slots with `finally` cleanup, deferred after P6 by the plan. |
| C24 lease and JSON publication | Yes | Retained: idempotent release and a failed publication that releases its guard. C03 and C14 rely on it unchanged. |
| C25, C30, C31 credentials | Reads only | Retained: per-file queue plus lease; migrations are explicit transactions outside the daemon's turn path. |
| C26 todo restore | Yes, inside sessions | Retained: `restoreEpoch` fences late restores, covered by the todo cases in `tests/parity.test.mjs`. |
| C27 advisor availability | Yes, inside sessions | Retained: the shared advisor runtime owns attempts, deferred after P6 by the plan. |
| C28 Bot inventory invalidation | Yes | Retained (2026-11-24 Phase 4E review): `packages/cli/src/bots.ts#L156-200` invalidates the shared `BotRuntimeInventoryLeaseRegistry` (`M036`) on `auth.json`/`models.json`/`aiden-mcp.json`/`web-search.json` changes and on `remote.json` `approvedRoots` fingerprint changes or parse errors; `mcpScopeCache` and 3s catalog reuse fence on `inventoryLeases.revision()`, and tools wrap `protectAdmittedBotTool` after `revalidateBeforeEffect()` (`#L261-262`). |
| C29 MCP config migration | Store construction | Retained: an explicit publish-then-retire transaction. |
| C32 usage accounting | Yes | Retained (2026-11-24 Phase 4E review): `packages/cli/src/usage-ledger.ts` (48 lines) serializes per-`agentDir` via promise tail + `acquireLease("usage-writer")` and atomically writes aggregate usage + SHA-256 `${source}\0${attemptId}` dedupe hashes (bounded to `MAX_ADVISOR_ATTEMPTS * 8`) in one `atomicJson` publication. |
| N13 signed iMCP child supervision | macOS native launcher | Retained (2026-11-24 Phase 4D static review; signed macOS hardware acceptance separate): `native/imcp-launcher/main.swift` (64 lines) strictly validates both bundle (`co.dododo.iMCP`) and executable (`imcp-server`) via `SecStaticCodeCheckValidity` before launching with `LaunchCodeRequirement`; `SIGTERM` DispatchSource sends `kill(-child.processIdentifier, SIGKILL)` while running, and `terminationHandler` unconditionally kills the child's process group before exiting so pipe-holding descendants cannot survive. |
| O01 bounded-command occupied group guard | Runtime support script | Retained (2026-11-24 Phase 4D static review): `scripts/bounded-command-guard.mjs` (66 lines) uses a single-boolean `terminating` idempotency guard (`#L15, #L24`), ignores `SIGTERM`/`SIGINT` on the detached leader until `terminateGroup(graceMs)` sends group `SIGTERM` -> `SIGKILL` + `process.exit(70)`, escalates on parent `disconnect` (`terminateGroup(0)`), and runs `terminateGroup(graceMs)` on `release` so ignored-stdio descendants cannot outlive a successful command. |
