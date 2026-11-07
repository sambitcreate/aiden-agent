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

Owner: the shared `ToolApprovalCoordinator` (`main/services/tool-approval.ts`, Lane B's), which holds one-shot settlement, owner scoping and abort. `packages/cli/src/daemon-approvals.ts` adapts it and adds only the 300 s expiry, the `approval_` id and the journal decision. The `tool_call` handler in `daemon-chats.ts` keeps the grant recheck. `full` runs with no prompt, `none` blocks, `ask` prompts. Bot tools follow the capability grant instead.

| Event | Prior | Guard | Next | Effect | Visible result |
|---|---|---|---|---|---|
| tool call, `ask` | | arguments at most 1,700 bytes, run not stopping | pending | registered, expiry armed, attention raised | `chat:approval` |
| publish throws | pending | | unavailable | attention withdrawn | tool blocked |
| owner answer | pending | same owner | allowed or denied | journal records the decision, attention withdrawn | `approve` returns `true` |
| host answer | pending | `runs:control` at the caller | allowed or denied | same | `approveAsHost` returns `true` |
| any answer | not pending, or another owner | | unchanged | none | `false` |
| expiry | pending | | expired | journal records `expired` | tool blocked |
| turn abort | pending | | cancelled | journal records `cancelled` | tool blocked |
| grant recheck | allowed | authority current, arguments unchanged, access not `none` | dispatched | tool runs | `chat:tool` result |
| grant recheck | allowed | any check fails | blocked | none | model hears the refusal |

The adapter reports each raised prompt once, from the outcome the coordinator settled it with, so it does not depend on the coordinator having seen the publish finish. That covers a publish that settles its own prompt, a publish that then throws, and a `raised` that throws.

Linearization: the grant is checked again after the wait, so a late `allow` cannot outrun a revocation. The generation's own 300 s timer starts first, so in practice it ends a waiting prompt as `cancelled` before that prompt's expiry can fire.

## C03: serve admission and resource lifetime

Owners: `ServeLifetime` in `packages/cli/src/serve-lifetime.ts` for the control socket's phase and accepted commands, driven by `serve` and `serveOwned` in `packages/cli/src/serve.ts`.

| Phase | Entered by | Control socket | Chat admission | Leaves when |
|---|---|---|---|---|
| lease held | `acquireLease` | absent | none yet | a throw releases the lease |
| `starting` | Remote, socket, scheduler, Telegram | answers once bound | open | ready, failure or a signal, into draining |
| `serving` | `markServing`, before `onReady` | answers | open | signal |
| `draining`: ingress closed | `beginDrain` | refuses new connections and commands | `chats.stop()` closes it synchronously | |
| `draining`: services | `Promise.allSettled` of chats, Bots, Telegram, Remote, scheduler | accepted commands keep running | closed | all settled |
| `draining`: commands | `settleCommands` | clients destroyed only afterwards | closed | every accepted command answered and its reply flushed, or its client gone |
| released | socket removed, MCP recording stopped, lease released | absent | closed | process exit |

Order matters in two places: `chats.stop()` runs first so no other stopping ingress can begin a turn, and every accepted command settles before the lease is released. A hung command therefore holds shutdown: `aiden serve stop` escalates to KILL at its deadline, and a second signal ends a foreground server.

A signal in `starting` drains the socket at once and skips every later startup step, without reporting ready. A step already running finishes first, so one that never settles is ended by `aiden serve stop` at its deadline.

**Defect fixed:** a signal during startup was not seen until all of startup had finished. The socket kept taking commands, the scheduler and Telegram still started, and `onReady` still fired.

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

## C15: schedule consent publication

Owner: `approvedMutation` in `createCliScheduler` (`schedules.ts`) over `assertScheduleApproval` (`schedule-tool-approval.ts`). Two booleans became one `phase`.

| Event | Prior | Next | Effect |
|---|---|---|---|
| command with consent | none | `first_write` | snapshot, expiry and receipt verified at entry |
| durable write verified | `first_write` | `follow_on` | receipt consumed just before the write publishes, task checked once; later writes check only expiry and the environment |
| verification fails | `first_write` or `follow_on` | `closed` | abort, so the shared lifecycle rolls back |
| command ends | any | `closed` | this context is finished, and its receipt is spent |

A receipt is spent in memory as the command starts, removed at the first write, and removed when the command ends if no write happened. It works once even if the command fails, and neither another scheduler nor a restart after a crash can replay it. A crash between that removal and the write loses the consent, so the person reviews again. Revocation holds up to the first write. A `save` must also read back the input that was reviewed, because the file is read after consent.

**Defects fixed:** a `save` trusted whatever the file held by then, and a new-task consent could be replayed until it expired, since only the retired producer ever removed the receipt.

No producer of consent remains in `src` since the model-facing tool was retired; only this guard is live. It had no tests, so `tests/schedule-consent.test.mjs` covers valid, reused, expired, cancelled, mismatched, and environment or task changed after review, and revocation between the entry check and the write.

## Triage of the remaining `cli-native` entries

"Retained" means already explicit or fenced, with the listed coverage, and no conversion here would add a guarantee. None of these was reproduced as a defect.

| Entry | On the serve path | Disposition |
|---|---|---|
| C05 service install | No, admin command | Deferred: #733 and the subagent upgrade branch both change `service.ts`. Covered by `tests/service.test.mjs`. |
| C06 pairing presentation | Startup only | Retained: presentation, and #733 changes `serve-command.ts`. |
| C07 Tailscale health wait | Startup only | Retained: single settlement and a byte bound, covered by `tests/reachability.test.mjs`. |
| C08 Linux Bonjour | Yes, Linux | Retained: generation and child identity already fence late callbacks. Not exercised against real avahi here. |
| C12 Bot pause | Yes | Deferred to P6: the shared pause store and durable runtime own it. It reuses `stopChatWork`, which now waits on C09 settlement. |
| C13 durable Bot migration | Admin command | Retained: `preparing` and `enabled` are already an explicit durable marker. |
| C16 scheduled execution | Yes | Deferred to P6: the shared scheduler owns timing and revisions; drain already awaits `stopAndSettle`. |
| C17 inference metering | Yes | Retained: an algorithmic streaming counter, deferred after P6 by the plan. |
| C18, C19 child inference and worker RPC | Yes, through Bot subagents | Blocked: the subagent upgrade branch rewrites `subagent-process.ts` and `subagent-worker.ts`. Revisit after it lands. |
| C20 MCP connection incarnation | Yes | Retained: entry identity fences every await, covered by the MCP pool cases in `tests/parity.test.mjs`. |
| C21 terminal provider auth | No | Skipped: interactive terminal only. |
| C22 speech worker | Yes, through Remote | Retained: worker and client identity already fence late exits, and Remote stop awaits `speech.stop()`. |
| C23 avatar decoder | Yes, through Remote Bots | Retained: bounded slots with `finally` cleanup, deferred after P6 by the plan. |
| C24 lease and JSON publication | Yes | Retained: idempotent release and a failed publication that releases its guard. C03, C14 and C15 rely on it unchanged. |
| C25, C30, C31 credentials | Reads only | Retained: per-file queue plus lease; migrations are explicit transactions outside the daemon's turn path. |
| C26 todo restore | Yes, inside sessions | Retained: `restoreEpoch` fences late restores, covered by the todo cases in `tests/parity.test.mjs`. |
| C27 advisor availability | Yes, inside sessions | Retained: the shared advisor runtime owns attempts, deferred after P6 by the plan. |
| C28 Bot inventory invalidation | Yes | Deferred to P6 with the shared Bot authority owners. |
| C29 MCP config migration | Store construction | Retained: an explicit publish-then-retire transaction. |
| C32 usage accounting | Yes | Deferred to P6: receipt and aggregate already publish together. |

## Q01: attended ordinary-chat questionnaires

Owner: the original `AskUserQuestionCoordinator` and `createAskUserQuestionExtension`, adapted by `packages/cli/src/daemon-questions.ts`. The adapter adds generation ownership and daemon attention/run bookkeeping. It does not copy the schema, response parser, tool result or recap builder. `daemon-chats.ts` registers the original tool through an InlineExtension and forwards its recap details to the existing timeline projector.

Eligibility requires ordinary chat usage, a current attended Remote owner, no Bot/Assistant/unattended surface, and no negotiated tool exclusion. Remote chat admission checks the device is active, opted into progress capabilities and holds `questions:respond`. Folder and owned scratch chats share this path; the question interaction grants no filesystem access and does not change C11 approval scopes or workspace grants.

| Event | Guard | Outcome | Observable state |
| --- | --- | --- | --- |
| Tool requests questions | Registered live generation/owner and un-aborted signal | Shared coordinator allocates one prompt | Existing `chat:questionnaire`, Remote `question_required`, Needs input attention |
| Owner answers | Exact owner document, live prompt and shared grammar | One answered/cancelled result | Attention resolves; one provider continuation and shared transcript recap |
| Host-run answer | Existing authenticated `runs:control`, question and chat policy | Shared host response settles once | Owner-stream prompt retires without a second settlement |
| Deadline passes | Original shared timeout resolver | Timed-out tool result | Agent can continue; expired recap; no late owner answer accepted as a new decision |
| Authorized Stop, owner/device revocation, shutdown | Actual generation owner or existing run-control authority | Pending prompt cancels once | Aborted run has no dismissal recap or synthetic provider continuation |
| SSE disconnect/reconnect | Transport only | No ownership transition | Same prompt/owner replays or is read from its pending snapshot |
| Old binding/response after replacement | Binding/generation no longer current | Rejected | New prompt remains intact |
| Same-key response retry | Existing Remote durable operation | Joined/replayed receipt, or unknown after outcome-write loss | No repeated coordinator decision or model continuation |

Remote waits use the desktop resolver with `unattended: owner.kind === "remote"`: an agent-requested deadline is normalized to the existing minimum, and Remote waits never exceed five minutes. No production timeout override exists. Question cancellation and expiry are not permission decisions. A callback that fails or settles re-entrantly cannot strand daemon attention. Cleanup removes only its own generation binding.

Oracles: the registered `packages/cli/tests/daemon-questions.test.mjs` component cases and owned-HOME real Pi/HTTPS fixture, plus the built embedded-process question case in `tests/embedded-host.test.mjs`. They assert literal answer/result/recap values, raw Unicode/recommendation-label identity, owner/host grants, scratch/folder admission, disconnect distinction, Stop/revocation/shutdown, expiry and D011 unknown with one effect after same-process and disk-restored retries. Existing inbox/daemon-turn tests preserve foreign observed runs and ordinary approval behavior. Rune native controller/UI completion and release acceptance are separate root gates.

### Active generation budget while a question waits

`createDaemonGenerationBudget` keeps the 300,000 ms generation budget. No-question runs, excluded surfaces and ordinary tool/approval waits keep their existing budget behavior. Only an actually registered, live eligible question receives an owned wait token. Its unchanged shared Remote deadline continues to run while the generation budget is suspended. Settlement returns that token once and resumes only the remaining active budget; failed or re-entrant publication cannot strand the suspension. Multiple tokens cannot underflow or resume each other, and an old generation's release cannot affect a replacement. Abort disposes the budget immediately and permanently, before cancellation cleanup can release a token. An overdue budget cannot be revived by publishing a question.

For example, a run that spends 10 seconds before publishing a default five-minute question lets that question expire at 310 seconds of wall time, then has 290 seconds of active budget remaining. A 30-second question published after 280 seconds gets its full shared deadline and leaves 20 seconds active. Total wall time can exceed five minutes by bounded question waits; the active-processing limit and each question's deadline are unchanged. There is no CLI/provider timeout override. Production elapsed accounting is monotonic; deterministic test clocks verify exact remaining budgets.

The real-daemon virtual-clock case reproduced the old watchdog conflict with one provider request instead of the expected expiry continuation, without a real five-minute sleep or source-text oracle. Component cases cover default/requested deadlines, no-question/post-boundary behavior, token ownership, terminal abort and failed/re-entrant publication.
