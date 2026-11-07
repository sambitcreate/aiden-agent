# Host outcome catalog, Round 0

Status: bounded discovery and portable comparison spike, 2026-11-06. No full-port or current-main acceptance. The accepted reference remains `bc663001f5efe88e94d26be8d2e7828ed92cfec4`. Lane seed is `b8c3a0da1d5a71724908d766acbebfb2b156fc85`; pinned main for inspection is `f7dc35c01b4c1e3d88a878d4f099cebaa6aca4cc`. Root owns reconciliation. No wire, production-service or dependency-pin change occurs in this round.

## Reproducible discovery

[host-discovery.json](host-discovery.json) enumerates every tracked TypeScript source module under `main/`, `packages/cli/src/`, and `renderer/preload-channels.ts` at the three exact refs. Each module has a stable ID, blob ID, immutable GitHub source link, exported named declarations, Electron imports, discovered IPC registrations, tool definitions/registration calls, Remote route templates, and both reference/main and seed/main classifications. Append `#L<line>` to the source URL for a registration's location. Stable discovery IDs identify candidate records; they do not replace the behavior records below.

Regenerate from the repository root after installing the CLI lockfile dependencies:

```sh
node packages/cli/scripts/rune-outcome-inventory.mjs docs/plans/rune-port/host-discovery.json
```

The script uses TypeScript's parser on Git blobs, without executing services or contacting the network. This is source discovery, never a behavior-test oracle. Its scope deliberately excludes tests and fixture directories. An unchanged blob establishes no behavioral equivalence of its caller or adapter.

| Exact snapshot | Source modules | IPC registration candidates | Tool object definitions | Tool registration calls | Remote route templates | Unresolved candidate expressions |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Reference bc663001 | 1,356 | 608 | 94 | 9 | 120 | 158 |
| Seed b8c3a0da | 1,359 | 608 | 94 | 9 | 120 | 158 |
| Main f7dc35c0 | 1,471 | 628 | 101 | 9 | 144 | 181 |

These are registration/definition sites, not unique tools, endpoints or outcome counts. The pass includes injected `deps.handle` registrations as well as `ipcMain.handle`, `handleOnce` and IPC listeners. It records constant/computed channel names and forwarded tool objects as unresolved. It does not resolve aliases or execute loop-generated registrations. Pi's installed tools, provider-supplied/MCP/skill/device inventories, computed factories and generic registration wrappers still require runtime enumeration under each capability profile. Declaration/type-only/support modules remain in the catalog so they cannot disappear from accounting. The preload list is an allowlist, not proof of a working handler. A module's default `uninventoried` status means its complete outcome record is still missing.

The union has 1,474 modules. Reference to main has 182 changed and 115 added modules, with 1,174 entries unchanged. Three seed-only embedded modules are absent in both reference and main, and are explicitly classified as absent for that comparison. Seed to main has 183 changed, 115 added and three seed-only embedded-host modules absent on main. Their absence is a prototype addition, not an approved feature removal. There are no removed reference modules in this scoped scan. Counts include non-test helper modules; their presence is not a shipped capability claim. These counts exclude native/UI/docs/binaries and are narrower than root's whole-repository drift.

## Families and required outcomes

All discovered entries map to one of these source families. The classifier is a navigation aid, not a semantic ownership decision. Supporting services can affect several families. Every family remains incomplete until its per-operation preconditions, effects, failures and execution evidence exist.

| Family and union module count | Source entrypoints | Required observable outcomes and current gap |
| --- | --- | --- |
| IPC, 114 | `main/handlers/**`, `main/native-ipc-core.ts`, `renderer/preload-channels.ts` | Register/invoke each channel with authorized and destroyed document owners. Return parsed DTOs/errors; reject malformed payloads with zero effects. Constant/loop registrations need runtime coverage. |
| Chat, 113 | `chat-application-service.ts`, `chat-first-message-commit.ts`, `chat-turn-admission.ts`, `llm-client.ts`, `generation-timeline.ts`, `tool-approval.ts`, `questionnaire*.ts`, `host-run-registry.ts` | Draft/create/append, queue/steer/edit/retry/fork/compact/search/export, ordered text/thinking/tools, live recovery, every approval/question outcome, Stop and durable history. Only the bounded portable journey below runs in this round. |
| Providers, 105 | `provider-auth-flow-core.ts`, `provider-credentials.ts`, `model-runtime-core.ts`, `provider-registry.ts`, manual catalog/insight services | API-key validation before commit, OAuth prompt/cancel, refresh/sign-out/rotation, model/effort/custom selection, offline reads, dedicated encrypted key namespaces and explicit foreground fetch. Auth fixture tests ownership; real sign-in and catalog paths remain open. |
| Workspace, 79 | `workspace-application-service.ts`, `workspace-worktree-application-service.ts`, `first-message-worktree.ts`, `git.ts`, attachment/file/storage services | Folder/scratch/add/remove, access tiers, concurrent mutations, first-send worktree, rollback/reconciliation, bounded files/downloads, Git/diff, traversal/symlink protection. Default ask and no pre-consent write tested portably. Other variants open. |
| Connections, 61 | `mcp.ts`, `mcp-stdio-transport.ts`, OAuth boundary, skill registry, memory cores | Explicit connect/sign-out, bounded tool inventory, pool invalidation, scoped permissions, resource/prompt/skill selection, memory CRUD/import/export, no unsolicited startup fetch. Dynamic tools and native settings adapters open. |
| Bots, 328 | `bot-runtime/**`, `bot-plans/**`, `bot-routine-events/**`, `bot-application-service*`, Telegram | Notice/grants/revocation, plan/access approval, allowed list, durable runs/inbox/messages, routines/watches/open work/peers, spending, deletion/recovery, unattended authority. Many f7dc additions absent at seed. No parity credit. |
| Remote, 88 | `aiden-remote-router.ts`, `aiden-remote-{chats,streams,state,operation-contract}.ts`, `peer-*` | Pair/revoke/capability negotiation, authenticated projections, idempotency, replay/gaps, concurrent clients, host feed, errors, remote policy. Seed 53 versus main 59 must reconcile. Portable retry/revocation subset tested. |
| Platform, 60 | browser, terminal, devices, computer-use, simulators; `host-platform-capabilities.ts` | Correct supported/unsupported capabilities and explicit permission ownership; session/process/PTY lifecycle, downloads, browser origins/popups/recordings. Platform lane owns adapters and feasibility evidence. No acceptance here. |
| Media, 51 | voice/speech/dictation/TTS/image services | Explicit downloads, key separation, stream/audio persistence, cancellation, manual image catalog fetch and native permissions. Embedded speech omission is explicit; no media parity. |
| Schedules, 12 | schedule store/service/execution, notification and consent services | Preview/CRUD, timezone/fire identity, disabled/unattended policy, durable reconciliation, approval expiry, process ownership. Current main changed consent/lifetime behavior; no parity here. |
| CLI, 69 | `packages/cli/src/**` | Serve-only admin contract, shared-service imports, private storage/flock, daemon drain/ownership, bundle identity, isolated embedded parent channel and profile. This family's module count includes the three seed-only embedded entries. |
| Support, 394 | remaining `main/**`, data/config/durable filesystem, diagnostics/analytics, subagents and utilities | Startup/network policy, durable writes/recovery, migrations/backup, privacy/opt-out, locks/native helper ownership, subagent admission/termination/authority and shell notifications. Generic names need manual per-operation triage; no support file is considered verified merely because it is inventoried. |

## Source-main reconciliation blockers

Sources below are relative repository paths at the immutable main ref above. The JSON has full links for source modules.

| Change | Owning sources and evidence to invalidate |
| --- | --- |
| Remote 53 to 59 | `main/services/aiden-remote-protocol.ts`, `aiden-remote-router.ts`, `main/handlers/bot-{plans,access-requests,allowed,connector-watches,open-work,routine-models,peers}.ts`. New `bot:messaging`, `bot:access`, `bot:plans`, `bot:allowed`, watches/open-work/routine-model/peer negotiation. Invalidate inventory/fixtures/capability matrices and every changed endpoint/DTO consumer before advancing baseline. |
| Daemon ownership and settlement | Added `packages/cli/src/daemon-turn-lifecycle.ts`, `daemon-approvals.ts`, `serve-lifetime.ts`, `serve-ownership.ts`; changed `daemon-chats.ts`, `remote-chats.ts`, `serve.ts`. Main uses shared approval coordination and durable unfinished-chat-deletion recovery. Invalidate turn, abort, stale-owner, cleanup and restart expectations. Do not copy the seed daemon over these changes. |
| Bot authority, grants and durable planning | `bot-runtime/bot-{execution,access-requests,allow-list,plan-tools,tool-assembly,session-service}.ts`, `bot-plans/**`, `bot-approval-tallies.ts`. Revalidate live/unattended admission, receipt settlement, publication, revocation and retained-chat projections. |
| Routines/connectors and spending | `bot-routine-events/**`, `bot-routine-models.ts`, `spending-dispatch-ledger.ts`, `spending-service.ts`, CLI `bot-spending.ts`, schedule policy. Revalidate connector provenance, polling/startup policy, dispatch deduplication and usage budgets. |
| Other changed shared behavior | Auth analytics, credential rotation, provider/runtime model metadata, worktree deletion, transcript checkpoints, peer authority, MCP inventory and diagnostics all have changed blobs in the machine catalog. Review each changed operation, not just newly named features. `host-platform-capabilities.ts` itself is unchanged across the reference/main comparison. |

Root must merge one common reconciled checkpoint. This lane has neither changed the accepted baseline nor selected a new protocol revision.

## First independent oracle and executable comparison

The registered `tests/embedded-host.test.mjs` suite invokes `tests/fixtures/rune-host-journey.mjs`. Build once, then run serially from the repository root:

```sh
npm ci --no-audit --no-fund
npm --prefix packages/cli ci --no-audit --no-fund
npm --prefix packages/cli run build
node --test --test-name-pattern='Rune Round 0' packages/cli/tests/embedded-host.test.mjs
node --test packages/cli/tests/embedded-host.test.mjs
```

All storage, credentials, provider replies and project files are synthetic. A local OpenAI-compatible HTTP fixture supplies a tool request, two reply chunks, and a second reply that stays open until Stop. The production Pi agent performs the actual tool call. The two comparison targets are direct production `createDaemonChats` calls and the built embedded-host process over private-CA HTTPS. Neither target is Electron. This proves a bounded portable adapter comparison only. The auth stage separately invokes the production CLI auth coordinator with a controlled provider backend, not the embedded `auth.start` command or real OAuth service.

The independent expectations below are literal scenario requirements. Each target must satisfy them before their normalized observations are compared. Mapping `Chat.content` to Remote `Message.text` is an explicit DTO projection. IDs, dates, paths and extra DTO metadata are excluded from the small comparison record, not claimed equivalent. Other events, writes, permissions and side effects require separate records. The HTTPS replay assertions check sequence numbers, approval-before-text ordering, text contents and final done event. The direct adapter checks its delta contents and done/error terminal channel. Chunk boundaries may coalesce in Remote, so text is concatenated within the documented text event type.

| ID | Preconditions and actions | Expected return/events, effects and durability | Tested subset and required missing variants |
| --- | --- | --- | --- |
| HOST-AUTH-001 | Controlled OAuth backend returns only after release. Start login, release it; start another, invalidate owner before release. | Exactly one credential commit. Wait for the coordinator to release its owner subscription, then assert no late done or credential commit before shutdown. | Production coordinator fixture only. API-key validation, user cancel, timeout, concurrent flows, refresh, parent-channel success and attended account login remain required. |
| HOST-WORKSPACE-001 | Fresh private profile and real empty temporary folder. Add folder via CLI production application or embedded parent command. | Workspace permission is ask; no inference request at startup. | Happy path/default permission. Duplicate folders, revoked/moved/deleted folder, scratch/worktree, persistence failures and concurrent mutations unverified. |
| HOST-CHAT-001 | Create chat in ask workspace, send "Approve fixture" using fixed model. Compete for direct chat admission. Retry the same HTTPS turn key to simulate a client that lost its acknowledgement. The fixture does not drop transport bytes. | Exactly one user message/stream and one admission. Direct competing admission denied; HTTPS retry returns the same body. Provider receives selected model and prompt. | Same-authority live retry tested. Retry after process restart, different payload/key, concurrent devices and durable-ledger faults open. |
| HOST-CONSENT-001 | Fixture requests bash write of approved.txt. Wait for the real approval, answer allow. | File absent before decision, then contains "approved once". Foreign direct owner cannot allow; duplicate direct decision rejected. Same HTTPS approval key returns the recorded decision. Two total inference requests for tool plus reply. | One basic tool approval only. Deny/expiry/Stop while waiting, structured details/scopes, changed tool input, authority revocation and unknown receipt must be tested separately. |
| HOST-STREAM-001 | Complete approved first turn; observe direct events and HTTPS replay. | Approval precedes text; text joins to "Accepted fixture reply"; HTTPS sequence is contiguous and ends in done. Transcript has exactly one user and one assistant message. | Thinking/activity, large/multi-block replies, gaps/backpressure, reconnect during stream, malformed events and persistence loss open. |
| HOST-STOP-001 | Start second turn, observe "Partial fixture reply", send Stop. | Foreign direct owner cannot Stop. Authorized Stop settles, preserves exactly the partial assistant reply and sends no done on direct path. Exactly three inference requests after Stop and again after restart. | Cancel after delta only. Cancel before admission/tool result/persist, first-origin fencing, repeated cancel, stale completion and crash during drain open. |
| HOST-RESTART-001 | Gracefully stop and start each target using the same disposable profile. Read chat. Try old embedded credential. | Exact four-message history survives. Restart sends zero new inference requests; old credential returns 403 credential_revoked. | Graceful rotation only in this journey. Existing embedded tests separately cover SIGKILL revocation. Unknown send receipts across rotation, archive review and corrupted journals remain open. |

All seven records remain `specified` for full-port accounting. Their tested subsets are supporting evidence at the lane head, not `verified` full contracts. The registered existing embedded suite also covers framing/redaction, parent EOF, private listener, crash credential rotation and emergency MCP ownership cleanup. It does not convert these records into Electron/native parity.

## Questions, structured consent, stale state and native clients

| ID | Required independent outcome | Source and present gap |
| --- | --- | --- |
| HOST-QUESTION-001 | Offer every question grammar only when a response owner exists. Preserve prompt/tool/chat/stream IDs. Answer/cancel once, enforce expiry, reject stale/foreign decisions, serialize multi-question/multi-select/text responses and persist recap. | The attended ordinary CLI daemon adapter now reuses the original coordinator/tool and existing owner/host-run Remote routes, with explicit negotiation, lifecycle and recap behavior. See [bounded daemon question contracts](host-daemon-questions.md) for actual Pi/HTTPS and embedded-process oracles. The bounded adapter is reviewed and accepted with canonical CLI and native consumer checks. Root has separately validated actual native Runtime/controller composition; see [integrated question evidence](native-question-integration.md). This does not establish full catalog parity. |
| HOST-STRUCTURED-001 | Render the exact requested authority and details, permit only offered once/session/workspace scopes, enforce host-only restrictions, and revoke grants without reviving a stale approval. | `tool-approval.ts`, `tool-approval-rules.ts`, shared approval-scope DTO and stream projections. Rune `remote.rs` basic response method carries decision/key but no scope; complete structured consent is unverified. No new capability may be exposed on the strength of basic allow alone. |
| HOST-ACK-001 | Lose HTTP response after host admits a turn. Retry original key under same authority and recover one durable result. After device/host/profile rotation, retain uncertain receipt and require explicit resolution; never silently generate a new key and duplicate work. | Shared `aiden-remote-operation-contract.ts`, Rune `idempotency.rs` and controller. Same-authority in-process retry exercised here; cross-process/rotation receipt behavior needs platform runner. |
| HOST-ACK-002 | Admit request on host A, navigate/switch to host B, then deliver A's acknowledgement. Do not clear B's pending operation, replace B's chat/stream, release another receipt or reissue A's turn. Match authority plus attempt key even if IDs or message text coincide. | Platform controller/transport ownership. Required for auth, send, approval, Stop and history reads. No native delayed-transport injection in this lane's spike. |
| HOST-STALE-001 | Deliver old done/error/delta after Stop, replacement turn, document invalidation, workspace revoke or deletion. Preserve new run authority and terminal state; no extra write or consent. | Main `host-run-registry.ts`, chat admission/owner services and new main daemon lifecycle. Direct foreign owner checks in the spike are insufficient. |
| HOST-NATIVE-001 | For every shared contract change, run the same fixtures in TS, Swift and Kotlin, including unavailable capability, unknown enum/field policy, cursor/gap recovery and stale decisions. | iOS `Networking/AidenRemoteClient.swift`, `AidenRemoteContract.swift`, `AidenRemoteClientTests.swift`, `AidenRemoteContractFixture.swift`; Android `networking/AidenRemoteClient.kt`, `protocol/AidenRemoteProtocol.kt`, client/coordinator/contract tests and question/approval UI tests. |

Source inspection confirms iOS/Android already negotiate question/approval capabilities and implement pending-question, response, cancellation and scoped approval paths. Their existence does not prove a Rune/embedded equivalent. Main adds revision-59 Bot contracts on both clients, so all changed Swift/Kotlin DTOs, fixture copies, capabilities and screen consumers must be reconciled together. This round edits no shared behavior or wire shape, so mobile suites are not presented as executed evidence. Native build/device acceptance remains separate work.

## Exit gaps and next checkpoint

The static module/registration inventory is exhaustive only within its stated scan rules. Outcome specification is incomplete, dynamic inventories are unresolved, and no Electron reference journey has run. Source-main reconciliation, native question/structured-approval interfaces, delayed acknowledgement/native receipt injection and complete per-operation records are required before the full Round 0 exit gate can pass. Platform owns startup/latency/history/memory measurement and budget proposals; this lane has no measurements to report.

Root receives the inventory and bounded runnable spike for integration review. It must not label this lane as full Round 0 acceptance or backend parity. Further implementation waits for the recorded common checkpoint and interface decisions.

The next bounded [response-contract slice](host-response-contracts.md) composes real coordinators, Remote streams and reopened durable stores, with six cases run on the original reference, accepted checkpoint87b623d3 and inspected main. It documents a real unrecorded-approval replay difference selected for reconciliation under root D011. This adds executed shared-service evidence; it does not implement the missing native/daemon response paths or close full Round 0.

## Subsequent question validation

The initial inventory's execution limits above remain historical. The bounded question adapter subsequently passed canonical CLI with 274 passing cases and three platform skips, 75 focused Android consumers and 238 iOS cases with five configuration skips, without a protocol change. Root's separate native assembly passes 150 Rust cases and the actual managed-daemon composition, including a saved authoritative recap. Broad outcome specifications, full backend-reference journeys, other native surfaces and physical-device/live-account acceptance remain incomplete.
