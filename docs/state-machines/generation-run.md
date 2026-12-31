# Generation run worksheet

Inventory: `backend:M005`, `backend:M177`, and the terminal boundary of rank 8. Owner: `main/services/llm-client.ts`, with settlement in `main/services/generation-settlement.ts`. `llm-client.ts` is not split into one enum: Pi journal faults, cut-off continuation and visible-versus-durable reconciliation stay child owners (`backend:M173` to `M176`).

## Axes

| Axis            | Values                                     | Where it lives                                                                                                                                          |
| --------------- | ------------------------------------------ | ------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Phase           | initializing, running, settled             | Which map holds the entry. `active.set` happens before `initializing.delete`, with no await between. Settled means neither map holds it.                |
| Stop            | not requested, requested with first origin | `cancelRequested` and `cancellationOrigin` on the entry. A later origin never replaces the first.                                                       |
| Renderer        | attached, detached                         | `rendererDetached`. Detaching does not cancel work.                                                                                                     |
| Terminal report | failed, empty, finished                    | `decideGenerationTerminal`, from the runtime outcome and whether anything visible exists.                                                               |
| Save outcome    | saved, not saved                           | `persisted.error`. A finished reply that did not save reports `chat:error` (with `cancelled` and `cancellationOrigin` when stopped), never `chat:done`. |

## Ending a run

| Path                                            | Who ends it                                       | Terminal event                                                                           |
| ----------------------------------------------- | ------------------------------------------------- | ---------------------------------------------------------------------------------------- |
| Registration throws inside `handoff`            | `start`, after the lease is released              | `start` rejects                                                                          |
| Preparation throws, Stop requested              | Catch around `prepareGeneration`                  | `chat:done` with `cancelled` (and `emptyOutput` when opted in), `start` resolves `false` |
| Preparation throws, no Stop                     | The same catch                                    | `start` rejects                                                                          |
| Agent setup throws                              | Catch around setup, with or without Stop as above | As above                                                                                 |
| Stop arrives just after promotion               | `finishCancelledPromotedRun`                      | `chat:done` with `cancelled` (and `emptyOutput` when opted in), `start` resolves `false` |
| Post-promotion setup throws, Stop requested     | Catch around post-promotion setup                 | Same as promoted Stop (`finishCancelledPromotedRun`)                                     |
| Anything else thrown before the completion task | `runAdmittedGeneration` through `escape.settle`   | `start` rejects                                                                          |
| Runtime returns or throws                       | The completion task's `finally`                   | `chat:done` or `chat:error`                                                              |

`settleGeneration` is the only exit. It runs once per entry, so paths may overlap safely. It runs every step even if one throws, and rethrows the first failure afterwards. It removes only its own entry from the map, so a replacement under the same stream ID stays. The order is: skill reservation, Bot authority, approved artifacts, map entry, owner listener, approvals, questionnaires, settled broadcast. The broadcast is last so `chats:settled` never reaches a client while the chat still looks busy.

`escape.settle` always describes the current step. It settles the initializing entry, then the promoted run once `active` holds it, and does nothing once the completion task exists. From there the task's `finally` owns the run: a throw in the steps before `settleGeneration` cannot skip it, and `designRun.onSettled` still runs. Physical teardown of a promoted run happens once, even when the escape path follows a teardown that failed.

## Owed turn

An ordinary chat run (no Bot, Assistant mode, interaction surface or other owner) opens an entry in the owed-turn registry (`main/services/chat-owed-turns.ts`) just before it is published as active. Input admission holds that entry while it saves a message. An input saved after Pi closed its queue is registered there, and only then is its receipt `follow-up`; if registration fails the receipt is committed-but-not-admitted. Each settlement path calls `settleRun`, which ends ownership through `settleGeneration` and then, in a `finally`, settles the entry with the committed queue items Pi never drained and whether the run recorded a Stop, so a throwing cleanup step never skips it. Once every hold is released, the registry starts one ordinary chat turn for the owed input, or nothing if the run recorded a Stop, the chat is being deleted, or Aiden is quitting. A Stop that reaches the stream after it recorded its outcome is kept on the entry, and the owed turn is stopped as soon as it registers. While holds are open, `chatHasGenerationOwnership` treats the chat as busy.

The owed turn's owner is headless (`id: 0`), like a phone's. Its `send` keeps the turn's approval and question cards in `main/services/chat-owed-turn-prompts.ts`. The desktop reads them through `remote:getPendingApproval` and `remote:getPendingQuestion` after a phone turn's card, and answers through the same host IPC; phones answer through `runs:control`. Settlement is one-shot in the coordinators, so the first answer wins, and an unanswered card is denied or closed after five minutes.

## Commit points

- **Ownership:** registration inside `chatTurnAdmission.handoff`.
- **Durable reply:** `persistAssistant` (`subagentSupervisor.flush({ skipTranscripts: true })` and `chatStore.appendMessage`) returning without `error`, then `finalizePiTurnPersistence` (which writes any updated `aiden.on-demand-declared.v1` inside the turn envelope and calls `turnLease.commit`).
- **Visible terminal:** `chat:done` or `chat:error` carrying a constant-size `ChatTurnSettlement` delta (`message`, `meta`, `summaryRevision`, `previousSummaryRevision`, `messageCount`), always emitted after the durable commit attempt.
- **Post-terminal durability ack:** turn-scoped `piRuntimeEffectStore.acknowledgeChatEffectsDurable(chatId, streamId)` starts right after terminal IPC emission and is awaited before `settleRun` releases ownership, so a following or owed turn neither installs a false recovery boundary nor has its own effects pre-acknowledged.
- **Deferred post-turn side effects:** staged image cleanup (`displayImageArtifactStore.remove`), staged HTML commit (`generativeUiArtifactStore.commit`), design-canvas artifact placement (`placeCanvasArtifacts`), and the bounded 250 ms helper-transcript save wait (`subagentSupervisor.flushTranscriptsOnly`) run after terminal emission in the per-chat FIFO `PostTurnSettlementQueue` (`main/services/post-turn-settlement-queue.ts`; Rust `aiden-chat-orchestration::post_turn_settlement`, up to 5 retries with exponential backoff and a 5 s default `drainChat` bound). Chat deletion (`cancelChat`/`remove`), workspace transfers (`moveEmptyToWorkspace`/`attachToWorkspace`), and staged-artifact recovery reads (`readChatForRenderer`) drain the chat's queue via `drainPostTurnSettlement`; app shutdown flushes it best-effort in a separate `TEARDOWN_ORDER.BACKGROUND_WORK` step (`SHUTDOWN_BUDGET_MS.postTurnSettlement`) without folding its outcome into `llmClient.shutdown()`'s `parentSettled` check.
- **Physical release:** `settleGeneration`. Stop alone releases nothing.

A terminal event is not proof of a durable save. `chat:error` says so when the save failed.

## Early-stop prompt take-back

`chat:cancel` with origin `"user_stop"` accepts an optional `{ takeBackOnEmpty: true }` flag (validated by `parseChatCancelOptions` in `main/services/chat-cancel.ts`). Main omits persisting the empty cancelled assistant turn and includes `cancelled: true`, `cancellationOrigin: "user_stop"`, and `emptyOutput: true` on `chat:done` only when `shouldSkipEmptyCancelledReply` (`main/services/generation-settlement.ts`) holds across initialization, promoted setup, and runtime completion:

- No visible output began (`hasVisibleAssistantOutput`: trimmed assistant text, non-thinking timeline steps, subagents, provider failure, attachments, HTML artifacts, native visuals, and app panels are all absent; thinking-only timeline steps and streamed reasoning do not count as visible output).
- The caller opted in with `takeBackOnEmpty: true` on `"user_stop"`, the owner is an active non-remote, non-headless renderer document (`owner.kind !== "remote"`, `owner.id !== 0`, `!owner.isDestroyed()`), and the renderer has not detached (`!rendererDetached`).
- No mid-flight run input was committed during the run (`!midFlightInputCommitted`), and neither `undeliveredGuidance` nor owed committed inputs are pending.

Every other cancellation (Quick Chat, detached Stop, run controls, Bot pause, goal rounds, scheduled tasks, remote Stop, non-empty composer, committed mid-flight steer, or a renderer that detached before settlement) leaves `takeBackOnEmpty` unset or ineligible and still persists the cancelled assistant turn.

In the Rust app, `CancelOrigin::UserStopTakeBack` is the opt-in and is recorded as an ordinary `user_stop`. Only the Stop that ended the run can opt in, and only for a renderer owner (`aiden-chat-orchestration/src/service/stop.rs`). `EmptyCancelledReply::is_skipped` (`aiden-generation-core::settlement`) is the predicate, `GenerationEnd.empty_output` is `emptyOutput`, and `RendererChatMutations::take_back_user_message` rolls the prompt back. The service answers a start before it reads the Stop behind it, so a failed start is never the Stop's doing: it saves its failed terminal message and shows its error. A run that offers its prompt back does not re-journal that prompt when its visible turn rolls back, because the window removes it from the chat only afterwards. If the window keeps it, the next prompt's sync journals it.

## Stop and the person's own turns in the Rust app

Every surface stops and starts a run through `GenerationService`, so what a Stop or a message of the person means for the chat's background work is decided there and not in a view (`aiden-chat-orchestration/src/service/person_turns.rs`, `PersonTurnHook`; the desktop's side is `apps/aiden-desktop/src/turns/person_turns.rs`).

- **Stop**, from the window or a phone: the chat's background helpers no longer wake it, and the chats it started stop, except those the person took over.
- **A turn or a steer the person wrote**, from the window or a phone: both may wake the chat again, a started chat becomes the person's, and a snooze ends. A scheduled run, a goal's round, a lead chat's message and an unattended follow-up are not the person.
- The run's cancel signal also ends the person's hooks (`aiden-hooks` `HookSignal`) and the wait for a turn's MCP servers. Discovery runs beside the service's command loop, so a slow server holds up no other chat's Stop or approval. The same holds for a scheduled run in `aiden serve`.
- The state of a helper batch belongs to the run (`turns/helper_batches.rs`, keyed by stream id), never to the chat: a stopped reply's batch cannot hold or change the next one's. A stopped reply frees its chat at once while its helpers still stop; a quit waits for them (`GenerationService::has_unsettled_runs`), because a helper saves its last words and its end as it stops.

## Stale events

- A late path from an old run cannot delete a replacement in the same map slot, whether or not the old entry had settled.
- `persistGenerationInitializationTerminal` writes only while its entry is still current.
- `cancel` and `detachRenderer` check the owner's document ID against the entry.

## Not covered

A throw between setup finishing and promotion settles the initializing entry but does not reset the candidate agent. No such throw is known: that stretch only defines closures, apart from `observePendingUserGuidance`.
