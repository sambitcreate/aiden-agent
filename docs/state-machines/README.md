# Explicit State Machines

This directory holds live state-machine transition contracts for Aiden's main-process, CLI daemon, remote, and Bot subsystems (last refreshed 2026-11-24 for `0.70.0`).

## Live State-Machine References

| Document                                                       | Scope                                 | Key Owners Covered                                                                                                                                                                                                                |
| -------------------------------------------------------------- | ------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| [`chat-turn-admission.md`](chat-turn-admission.md)             | Desktop turn admission                | `main/services/chat-turn-admission-lifecycle.ts`                                                                                                                                                                                  |
| [`generation-run.md`](generation-run.md)                       | Generation settlement                 | `main/services/generation-settlement.ts`, `main/services/llm-client.ts`                                                                                                                                                           |
| [`remote-durable-operations.md`](remote-durable-operations.md) | Durable remote, outbox & deletions    | `aiden-remote-durable-operation.ts`, Telegram `BOT_REPLY_ROW_TRANSITIONS`, `native/subagent-file-mutator/main.c` (`TransactionPhase`), `managedWorktreeRemovalPhaseAllowed`, `ChatDeletionSettlement`                             |
| [`physical-teardown.md`](physical-teardown.md)                 | Process-group & app shutdown teardown | `main/shared/process-group.ts`, `subagents/subagent-shell.ts`, `CuaDriverHost`, `AidenStdioTransport`, `bot-computers/host.ts`, `acp/`, `subagents/child-agent-runtime.ts`, `main/application-lifecycle-core.ts`, `main/index.ts` |
| [`serve-daemon.md`](serve-daemon.md)                           | Headless server (`aiden serve`)       | `packages/cli/src/{daemon-turn-lifecycle,serve-ownership,daemon-approvals,serve-lifecycle}.ts`                                                                                                                                    |
| [`bot-execution-and-peers.md`](bot-execution-and-peers.md)     | Bot runtime & peer delegation         | `main/services/bot-runtime/bot-execution.ts` (receipt verification & fail-closed unknown cost) and `main/services/bot-peers/service.ts` (keyed serial queue, 5 stop receipt states, per-pair `AbortController` leases)            |
| [`proactive-aiden.md`](proactive-aiden.md)                     | Proactive chats, goals & triggers     | `chat-orchestration/`, `goal/{goal-core,goal-loop}.ts`, `keep-awake/keep-awake-core.ts`, `scheduled-task-link-trigger.ts`, `follow-through/`, `bot-routine-events/`, `schedule-service-core.ts`                                   |

## Cross-Cutting Contract Fixtures & Shared Engines

- **Subagent state progression:** Unified in `renderer/shared/subagent-runs.ts` (`subagentRunStateProgresses` with `{ allowStopped }`, `subagentRunSnapshotProgresses`, `sameSubagentRunSnapshotIdentity`, `isSubagentRunStateTerminal`).
- **Cross-platform remote failure-ambiguity contract:** Two-tier policy (`beforeEffectRefusal` vs `cachedRejectionLedger`, preserving pending keys on `409 idempotency_in_flight`) implemented in `ios/AidenOnTheGo/Networking/AidenRemoteFailureClassification.swift` and `android/.../protocol/AidenRemoteFailureClassification.kt`, backed by `protocol/aiden-remote/v1/fixtures/mutation-failure-ambiguity.json`.
- **Shared iOS durable pending-mutation engine:** `ios/AidenOnTheGo/Features/Bots/AidenDurablePendingMutation.swift` (with Android unit-test and classifier parity).
- **Design Mode canvas sync:** `renderer/design/use-design-canvas.ts` (`createCanvasSync` close-with-unsent-edits, late revision announcements, backoff cancellation).
