# Bot execution and Bot peers

Phase contracts for `main/services/bot-runtime/bot-execution.ts` (390 lines) and `main/services/bot-peers/service.ts` (332 lines).

## Bot startup scan and SQLite preflight (`harness-host.ts`, `sqlite-preflight-client.ts`)

- **Bounded off-thread scan:** `interruptedBots()` runs read-only `PRAGMA quick_check(20)` checks for unopened Bot databases through a module-global 4-slot worker pool (`BOT_SQLITE_PREFLIGHT_CONCURRENCY = 4`) with a 5 s per-Bot deadline (`BOT_SQLITE_PREFLIGHT_TIMEOUT_MS = 5000`). Each per-Bot fan-out check is guarded so one rejection, timeout, or worker crash is reported through `onReport` and never aborts the scan for other Bots.
- **Quarantine only on a definite verdict:** Only `kind: "corrupt"` moves `session.sqlite` aside (`moveCorruptAside`), and only after re-validating the captured file identity (dev/ino/size/mtimeNs): if the database changed after the verdict was produced (for example a concurrent open recovered it), the stale verdict is discarded and the current file is re-checked. Timeout, worker crash, missing worker bundle, and other non-verdict errors log a warning and fall back to the in-process open, preserving recovery-on-open behavior; a Bot is never permanently unopenable because preflight could not produce a verdict.
- **Deadline preemption and shutdown:** A finished check waits at most `BOT_SQLITE_PREFLIGHT_TERMINATE_GRACE_MS = 250` ms for `worker.terminate()`, then removes listeners, detaches and unrefs the worker, and resolves regardless, releasing its semaphore slot even when the worker is stuck in an uninterruptible synchronous SQLite call. `shutdown()` aborts the shared preflight `AbortController`, so admitted scans and queued checks stop promptly instead of holding the pool or delaying teardown.
- **Storage cap:** Opened Bot databases set `PRAGMA trusted_schema = OFF` and `PRAGMA max_page_count = 262144` (~1 GiB); an existing database already at or above the cap resolves to its current page count plus headroom (at least 256 pages or 1/16 of the cap) so growth writes do not fail with a misleading "database or disk is full".
- **The scan closes only what it opened (Rust: `harness_host.rs`, `sqlite_preflight.rs`, `session_compaction.rs`):** a Bot with nothing to recover is closed again after the scan, unless something else asked for its session meanwhile. The window shows before the scan ends, so the chat a person opens right after a launch keeps its session; the idle timer closes it later.

## Bot execution (`main/services/bot-runtime/bot-execution.ts`)

Owner: `main/services/bot-runtime/bot-execution.ts` (`createBotExecutionRegistry`, `withBotExecutionAdmission`, `createBotBackgroundExecutionModels`, `reconcileBotExecutionResponses`). Behavioral oracle: `main/services/bot-runtime/bot-execution.test.ts`.

### Durable documents

- `BotExecutionDoc` (`aiden.execution-binding`, task-scoped): binds `claimId`, `requestId`, `sourceInputs`, `dispatchGeneration`, `dispatchIds` (max 256), `operations` (`{ key, requestFingerprint }`, max 256), `costConsent`, `costDecision`, and `blocked` (`spending_unknown` | `unavailable`).
- `BotCostReceiptScopeDoc` (conversation-scoped): holds a UUIDv4 `nonce` (`responseScopeId`) initialized before any provider receipt reconciliation or publication.

### Wrapped task phases (`GenerationTask`, `ToolTask`, `CompactionTask`)

Every phase handler (and `abort`) runs inside `invoke`:

| Step                                  | Guard / invariant                                                                                                                                                                                                                                                                                                                             | Failure behavior                                                                                                                                               |
| ------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| 1. Bind & verify sources              | Reads `BotExecutionDoc` (or `LiveDoc.run.inputs` for `GenerationTask`). `resolveSources` loads 1–64 placed submissions, verifies all share one `claimId`, checks exact `peerOrigin` provenance when `selected.peer` is set (and rejects ambient peer metadata otherwise), and idempotently records `submissionId`. Commits `BotExecutionDoc`. | Throws immediately (no model resolution or dispatch).                                                                                                          |
| 2. Offline response reconciliation    | Initializes/validates `BotCostReceiptScopeDoc.nonce` (`responseScopeId`). Calls `reconcileBotExecutionResponses`: reconciles response costs, then verifies each `aiden.execution.response.<sha256>` memo (`version: 2`) via `port.verifyResponse(facts)` before calling `port.recordKnownResponse`. Does not require live credentials.        | Calls `block(error)`.                                                                                                                                          |
| 3. Resolve runtime & typed fallback   | Runs `port.resolve(botId, claim, runtime.signal)` inside `claimScope`. Fallback (`selectFallback`) is permitted **only** on `BotRoutineModelUnavailableError` when `phase` is `"prepare"` or `"select"`, `claim.fallback` exists, `!claim.startedAt`, and `claim.actual === "primary"`.                                                       | On `abort`, rethrows so the outer `abort` handler settles locally with `getModel: () => undefined` and calls `port.dismissed`. Otherwise calls `block(error)`. |
| 4. Checkpoint & model lock            | If `checkpoint.model` is present, its `provider`, `modelId`, and `thinkingLevel` must match the resolved claim. `executionModels` enforces `exact(model)` on every call so prepared work cannot retarget.                                                                                                                                     | Releases runtime and throws.                                                                                                                                   |
| 5. Execute inside `BotExecutionScope` | Revalidates runtime, prepares optional `registrySnapshot` (skipped on `abort`), checks image-input capability during `GenerationTask:prepare` (blocks with `BotExecutionImageError` unless `inspect_image` companion is offered), runs original handler, and calls `port.dismissed` on `abort` or `settledTerminal`.                          | Releases helper runtimes and main runtime in `finally`.                                                                                                        |

`block(error)` commits `BotExecutionDoc.blocked` (`spending_unknown` when `error instanceof SpendingDispatchError && error.code === "uncertain"`, else `unavailable`), notifies `options.onBlocked`, and waits for `runtime.signal` to abort before throwing.

### Provider receipt verification and deferred terminal guard (`#L129-260`)

- **Request identity & replay (`saved`):** Records `{ key: operationKey, requestFingerprint }` in `BotExecutionDoc.operations` (refusing mismatched request bodies or >256 rows). Checks `runtime.memo(memoKey)`; if present, both `matching(receipt)` and `port.verifyResponse(facts)` must succeed (SQLite memos are untrusted hints). For fresh (non-`previousDispatch`) calls with no exact memo, scans prior generations' verified accountable memos (excluding `deferred`/`pending`) in descending `generation` order and replays the first verified accountable response without re-dispatching.
- **Seal before memo (`remember`):** On a fresh observation (`observed = true`), computes `responseFacts` and calls `execution.sealResponse(facts, amount)` (omitting `amount` for `pending`/`deferred` or unverified cost) before `runtime.memo(memoKey, envelope)` and re-verifying `matching(saved) && verified(memoKey, saved)`.
- **No synthetic zero charge on unverified deferred error/abort (`#L181-191`):** When `previousDispatch` is set (`fetchDeferred`), `stored.stopReason` is `"error"` or `"aborted"`, and `!botExecutionAccountableResponse(stored)`, `remember` checks whether `BotExecutionDoc.costDecision` holds a verified person cost approval (`decision.dispatchId === dispatchId`, matching `BotCostReceiptScopeDoc.nonce`, `toGeneration === fromGeneration + 1`, `dispatchGeneration >= fromGeneration`, and `verifyCostApproval(...)`) or `execution.isDispatchSettled(dispatchId)` is true. If so, it triggers `settledDeferredTerminal()` (which disables retry and compaction on `scoped.settings` and calls `port.dismissed` after the phase ends) and returns `stored` **without calling `execution.afterDispatch`**: the outcome stays an error/abort, no synthetic zero charge is written, and the deferred job is not polled again.
- **Deferred polling (`fetchDeferred` / `cancelDeferred`):** Authenticates the originating `dispatchId` via the in-memory `deferred` map or a verified persisted memo (`originatingDispatch`), calls `reserve()` (protected response slot without opening a second `beforeDispatch` budget reservation), and seals/verifies the poll result.
- **Child task provenance (`scoped.commit`):** Automatically stamps `BotExecutionDoc.sourceInputs` onto newly created `GenerationTask` children from `LiveDoc.run.inputs`, and propagates `claimId`, `requestId`, and `sourceInputs` onto `ToolTask` and `CompactionTask` children.
- **Background execution (`createBotBackgroundExecutionModels`):** Separate model proxy for detached reviews; fixes the admitted model, runs `revalidate → beforeDispatch → revalidate → started → afterDispatch` per sequential `dispatchId`, and rejects `fetchDeferred`/`cancelDeferred`.

## Bot peers (`main/services/bot-peers/service.ts`)

Owner: `main/services/bot-peers/service.ts` (`createBotPeerService`) and `renderer/shared/bot-peers.ts` (wire types and parsers). Behavioral oracle: `main/services/bot-peers/service.test.ts`.

### Serialization and state persistence

All state writes run through one keyed serial queue (`serial = createKeyedSerial()`, key `"state"`). Each mutation loads JSON (`<= 2 MiB`), validates every invariant (`validateState`), checks prospective serialized capacity (`publicationBytes`) before reserving external link slots, and writes via `options.persistence.write(previousBytes, nextBytes, assertCurrent, isCurrent)` with a fresh `state.revision`.

### Exchange, delivery, and stop states

- **Exchange states (`BotPeerExchangeState`):** `waiting`, `queued`, `running`, `interrupted`, `stopping`, `completed`, `failed`, `cancelled`, `expired`, `uncertain`.
- **Delivery / return states (`Delivery.state`):** `reserved → waiting → queued → delivered` (projected as `not_applicable` for `status`/`fyi` returns).
- **Stop receipt states (`BotPeerStopState`, `renderer/shared/bot-peers.ts#L60`):** five states — `requested`, `uncertain`, `stopped`, `not_running`, `blocked` — with optional `reason` (`mixed_inputs`, `host_unavailable`, `stale_source`). `pendingStop(exchange)` is true while `lastStop.state` is `requested` or `uncertain`.

| Stop path                                               | Prior condition                              | `lastStop.state`                 | Exchange transition                                                                                         |
| ------------------------------------------------------- | -------------------------------------------- | -------------------------------- | ----------------------------------------------------------------------------------------------------------- |
| `stop()` on terminal, `fyi`, or `status`                | Valid revision and new `mutationId`          | `not_running`                    | Unchanged; receipt stored for idempotent replay.                                                            |
| `stop()` on active `request`/`question`                 | Valid revision, no pending stop              | `requested`                      | Cascades `state = "stopping"` across up to 3 hops of unresulted descendants, then invokes `stopProgress()`. |
| `stopProgress()` sees `mixed_inputs`                    | Target shares a live run with other inputs   | `blocked` (`mixed_inputs`)       | `state = "uncertain"`, `blockedReason` set.                                                                 |
| `stopProgress()` sees `uncertain` or active descendants | Stop unconfirmed or child return undelivered | `uncertain` (`host_unavailable`) | `state = "uncertain"`, `blockedReason` set.                                                                 |
| `stopProgress()` sees retired recipient                 | `!recipientPublication`                      | `not_running`                    | `markResult(..., { outcome: "failed" })`.                                                                   |
| `stopProgress()` confirms stop or unadmitted delivery   | `stopped \|\| !row.delivery.submissionId`    | `stopped`                        | `markResult` with `expired` (if past `expiresAt`) or `cancelled`.                                           |
| `stopProgress()` sees nothing running                   | Not stopped, delivery existed                | `not_running`                    | Runs `completeBranch()`; if still unresulted, marks `failed`.                                               |

`stopProgress()` returns early without mutating while `deliveryInFlight.has(id)` so an in-flight admission settles first.

### Passive publication fence (`BotPeerPublication.assertCurrent`)

`publication(expected, valid)` builds a host-only `BotPeerPublication` (`{ botId, incarnation, assertCurrent }`) used by `rowPublication`, `rootPublication`, and `finalPublication`. `assertCurrent()`:

1. Reloads state and verifies `valid(state)` (record exists, not retired, incarnation matches),
2. Checks live `owner(botId).incarnation === frozen.incarnation`,
3. Reloads state a second time and re-verifies `valid(state)` to close any retirement race during the owner check.

Every runtime row, receipt read, link activation, evidence read, and final publication rechecks `assertCurrent()`. `PublicationProof` records (`state.publications`, max 512) preserve passive final-delivery authority across `prune()` until `settleFinalPublication` records `settledAt` (re-openable via `retainFinalPublication`).

### Execution leases (`AbortController`)

`executionLease(binding)` verifies `bindingCurrent(binding)` and creates an `AbortController` indexed in `leases` (`${pairId}:${exchangeId}`) with WeakMaps recording every ancestor `pairId`, `pairGeneration`, `botId`, `rootId`, and `branchId` (up to 4 hops).

- `revalidate()` checks `controller.signal.throwIfAborted()` both before and after `bindingCurrent(binding)`.
- Leases abort synchronously on pair revocation (`revokeLeases`, and `abortStaleLeases` on failed revoke or reconcile), Bot pause/removal (`abortBotLeases`, `forgetBot`), and initiating task/branch stop (`stopSource`).

### Single-flight reconciliation (`reconcile`)

`reconcile()` deduplicates concurrent callers via a shared `pumping` promise and loops up to 4 rounds until `state.revision` stops changing: aborts stale leases, cleans up links, publishes sender/recipient rows, closes stale unresulted exchanges (`closeStale`), advances `stopProgress` or `deliver` + `completeBranch`, delivers terminal returns (`deliver(..., true)`), and runs `finalize(rootId)` once every activating exchange in a root has a terminal result, delivered return, and no pending stop.

## Bot session stop paths (`main/services/bot-runtime/bot-session-service.ts`)

`stop` and `stopWithOutcome` serialize per Bot. `stopWithOutcome` returns the published `state` plus one `BotStopOutcome`; `stop` returns only `state`. `preserveQueued: true` requires `expectedSubmissionId` (enforced by a discriminated options type and a runtime `TypeError`), so a stall stop can only target the exact single-input turn it was fenced to.

| Exit (`BotStopOutcome` / throw) | Condition                                                                                                                                   | State and side effects                                                                                                                        |
| ------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------- |
| `not_running`                   | The state entering the queue is not `running`, or the live run disappeared, or `stopLinkedBotWork` ended `not_running` / `already_finished` | Returns the current state; no `onStopped` or publish. A deliberate Stop or pause that won the queue lands here.                               |
| `submission_mismatch`           | `expectedSubmissionId` differs from the running state or from the live run's single input                                                   | Returns the current state; no side effects.                                                                                                   |
| `mixed_inputs`                  | `preserveQueued` sees a live run whose `inputs.length !== 1` (for example a steered person message joined the routine turn)                 | Returns the running state unchanged; no stop, no `onStopped`. The watchdog marks that run declined and stops retrying it while current.       |
| `access_changed` throw          | A non-preserve stop targets a run that shares inputs with a peer source                                                                     | Throws `BotSessionError("access_changed")`; the peer exchange Stop must preserve the other work.                                              |
| `uncertain` / `not_running`     | `stopLinkedBotWork` returns `mixed_inputs`, `uncertain`, `not_running` or `already_finished` under `preserveQueued`                         | Returns the current state without `onStopped`. The stall mark is cleared because this call did not commit the stop.                           |
| `stopped`                       | `stopLinkedBotWork` returned `stopped`, or a plain stop's `conversation.abort` returned                                                     | Calls `onStopped` and publishes the resulting state. The state may already be a preserved queued follow-up running under a new submission id. |

The two linked-stop intent IDs are `stall-stop:${taskId}` (watchdog preserving the queue) and `peer-source-stop:${taskId}` (peer source stop). Both pass `mayContinue` (`!shuttingDown && !paused && !deleted && !suspending`), rechecked before `stopLinkedBotWork` submits the idle `aiden.open-work-stop-boundary` write that admits preserved queued inputs. Because `mayContinue` fails once shutdown starts, a quit after `abortTask` and before that boundary can leave a preserved message waiting for explicit Resume after restart. The stall mark itself is keyed by `(botId, submissionId)` with a pending decision promise: `stopBotRunForStall` marks before the stop, settles the decision `true` only for `stopped` and `false` for every other outcome or throw (clearing the entry), and the routine executor awaits `consumeStall(botId, submissionId)` after `awaitReply`. Consuming awaits that decision because the interrupted routine can reach the executor before the serialized stop call returns (for example when a person's Stop won the queue), so only a committed watchdog stop records `stalled` instead of an ordinary Stop.

**Rust host.** `BotPeerWakeScheduler` (`aiden-bots` `peers/service/wake.rs`) runs its rounds on another thread, so a round can end before its timer is noted. A round is therefore marked as due before the timer is set; noting it afterwards would keep every later wake from running. Rounds run on a blocking thread, because they wait for the replies they stop.

**Dismiss of a reply to another Bot (Rust: `bot_session_service/peer_work.rs`).** Only that reply and its request end. Messages that waited behind it stay in the queue and are answered at once, oldest first; a new message comes after them. In the Electron app they wait until Resume or a new message.

### A running reply and changed access (Rust: `bots/reply_admission.rs`)

A reply is admitted once and checked before every effect. The Rust desktop admits it again only when all of this holds; otherwise the reply ends as in the Electron app:

- the check failed because the Bot's capabilities changed, not for another reason;
- the new admission differs from the old one only by added approved folders;
- no provider, key, connector, setting or skill change was noted since the reply began (`configuration_revision`), even when it was changed back.

A changed key or sign-in ends running replies at once (`inventory_changes.rs`, `aiden-mcp-oauth` `grant_fence.rs`). A renewed token and the hourly model list do not.

### Whose words an input is saved as (Rust: `bot_session_service/input_origin.rs`)

| Input                                   | Entry kind                        | What marks it                                                                                                                                                                                                                                                                         |
| --------------------------------------- | --------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| A peer Bot's delivery                   | `aiden.peer-input`                | `peerOrigin`, `peerRequestId` and `peer`, written only with the live proof `BotPeerService` issued                                                                                                                                                                                    |
| Text from a desktop chat (`aiden_bots`) | `aiden.person-input`              | `chatBridge: { chatId }` in the entry's data. Electron v0.74 shows the entry and ignores the key                                                                                                                                                                                      |
| **Fix with Aiden** on a failed routine  | `aiden.person-input`              | `routineRepair: { routineId }` in the entry's data, as the routine's name and error may be anybody's words. The key also names the only routine that the Bot's next change card may be about ([Bot routines](../bot-routines.md)). Electron v0.74 shows the entry and ignores the key |
| The person's own message                | `aiden.person-input` or `pi.user` | none of these                                                                                                                                                                                                                                                                         |

The Rust host refuses a `peer:` or `chat-bridge:` request id that comes without its proof. All three kinds of input count as outside content for `routines` create, enable and update, `await_event` open and `update_bot`, and memory review and recall never take them as the person's. Chats saved before these marks are recognised by the peer data, the request id or the fixed "[Bridged from desktop chat " and "Fix the failing routine (ID: " openings. Electron treats bridged text as the person's own words once its turn is over (`llm-client.ts:5187`), and a repair request from the start (`bot-routines.tsx:155-180`); the Rust app differs on purpose. The Rust app also differs in two places that follow from this. After any input somebody else wrote, the Auto approval judge is no longer asked in that conversation, and the person gets the card. A failed turn that answered such text offers no Retry, and text sent again that way is never taken as the person's request for Auto review or Open work.
