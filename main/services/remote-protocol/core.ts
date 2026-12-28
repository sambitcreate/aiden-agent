import type { ChatRunInputMode } from "../../../renderer/shared/chat-run-input.js";
import { isRecord, hasExactKeys } from "../../shared/guards.js";
import {
  AIDEN_REMOTE_FORBIDDEN_WIRE_KEYS,
  normalizePrivateWireKey,
} from "../../shared/private-wire-keys.js";
import { isValidJsonString, scanStrictJson } from "../../shared/strict-json.js";
import type { AidenRemoteChatSummaryProjection } from "../aiden-remote-chats.js";
import { isInboxBucket } from "../../../renderer/shared/inbox-state.js";
import {
  parseAskUserQuestions,
  ASK_USER_MAX_CUSTOM_ANSWER_LENGTH,
  ASK_USER_MAX_LABEL_LENGTH,
  ASK_USER_MAX_OPTIONS,
  ASK_USER_MAX_QUESTIONS,
} from "../../../renderer/shared/ask-user-question.js";
import type {
  AskUserQuestionV1,
  AskUserQuestionAnswerV1,
} from "../../../renderer/shared/ask-user-question.js";
import { withoutBotHandoffControls } from "../../../renderer/shared/bot-handoffs.js";

export const AIDEN_REMOTE_PROTOCOL_VERSION = 1 as const;

/**
 * Contract revision of the v1 wire contract. Additive revisions keep protocol
 * version 1; the revision is published on `/health` and in the shared fixture.
 *
 * Contract revision 29: completed `ask_user_question` tool steps on a version 3
 * generation timeline may carry a display-only `questionnaire` recap of the
 * questions and what the owner chose; older clients ignore it.
 *
 * Contract revision 30: Bot chat activity on phones (`bot-activity-v1`, `bot:activity`).
 *
 * Contract revision 31: connection reliability. Desktop-only `peer-routes-v1`
 * route advertisements with route-specific trust, and the `android` pairing
 * device type.
 *
 * Contract revision 32: conversation app controls. Assistant messages may carry
 * inert `appPanels` (`chat-ui-panels-v1`, retired in revision 52); owner-enabled hosts also advertise
 * `chat-ui-panels-enabled-v1`, `GET`/`POST /chats/{chatId}/controls/{panelId}`
 * behind the `app-controls:read`/`app-controls:respond` progress capabilities,
 * the `app_controls_changed` progress event and the `builtin` skill source.
 *
 * Contract revision 33: Bot message attachments (`bot-attachments-v1`). Phones stage
 * images and text files with `POST /bots/{botId}/attachments` and send them
 * with `attachmentIds` on `POST /bots/{botId}/messages`.
 *
 * Contract revision 34: `speech-request-gzip-v1` advertises support for one bounded gzip
 * member on `POST /speech/transcriptions`; identity JSON remains supported.
 *
 * Contract revision 35 (provisional; re-claim the next revision after `main`'s
 * at merge): the phone visual viewer (`chat-visual-viewer-v1`).
 * `GET /chats/{chatId}/visuals/{visualId}/document` returns one self-contained
 * HTML document for a visual the chat projects, which phones open full screen.
 *
 * Contract revision 36 (provisional; re-claim the next revision after `main`'s
 * at merge): Chat Summary rows may carry `lastRunFailed: true` when the newest
 * assistant output is a failed turn, so an unread row can say Failed.
 *
 * Contract revision 37: Bot hand-offs and pause on phones (`bot:handoffs`). A device that negotiates
 * `bot:handoffs` receives the session `handoff` field and frame, the `paused`
 * session state, Bot `paused` flags and the `bot_paused` error code, and may
 * answer hand-offs, open them on the Mac and pause or unpause a Bot. Devices
 * without it see a paused Bot as unavailable, a pending hand-off as an
 * assistant notice, and `operation_stale` for writes to a paused Bot.
 *
 * Contract revision 38: completed `web_fetch` tool steps on a version 3 generation timeline may carry
 * a display-only `extraction` recap of the values an extract call read, each
 * with the page line it came from; older clients ignore it.
 */
export const AIDEN_REMOTE_BOT_HANDOFFS_CONTRACT_REVISION = 37 as const;

/**
 * Contract revision 39: rich scheduled-task approval cards (`schedule:cards`).
 * A device holding `schedule:cards` and `schedule:read` receives an optional,
 * bounded `schedule` object on scheduled-task approvals, both the stream approval
 * snapshot and the phone run `approval_required` event. It is display-only:
 * it never changes `canAllow`, never appears in `details`, and devices
 * without it keep the summary-only card.
 */
export const AIDEN_REMOTE_SCHEDULE_CARDS_CONTRACT_REVISION = 39 as const;

/*
 * Contract revision 40: a device that also negotiates `bot:handoff-notes` is
 * told when a hand-off card takes no note (one a password-or-code rule opened):
 * the card carries `takesNote: false`, so the device hides its note box instead
 * of learning from a `400` that the note was refused. Revision 37 shipped in
 * v0.61.0, whose closed hand-off decoder rejects the key, so only holders get it.
 *
 * Contract revision 41: `GET /chats/{chatId}/context` (`chat-context-pressure-v1`,
 * announced to paired desktops only) returns the next-request context projection
 * the host's own composer meter shows, reduced to an allowlist of counts. It
 * carries no breakdown, prompt cache, tool or server names, paths or text.
 */

/**
 * Contract revision 42 (provisional; re-claim the next revision after `main`'s
 * at merge by changing only `AIDEN_REMOTE_BOT_ISSUES_CONTRACT_REVISION`): Bot
 * issues on phones (`bot:issues`). A device that negotiates it receives the
 * session `issues` list, the `issues` frame, a Bot summary `issueCount`, and may
 * answer a card through `POST /bots/{botId}/issues/{issueId}/act`. Devices
 * without it see the earlier shapes: no `issues`, no `issueCount`, and no
 * issue routes. Bot issue rows also join the routine notification feed as
 * `kind: "issue"` items, only for holders.
 */
export const AIDEN_REMOTE_BOT_ISSUES_CONTRACT_REVISION = 42 as const;

/*
 * Contract revision 43: a step a Bot hands back that is on its own browser or
 * computer never carries `open` for any device (the page is the Bot's, not the
 * person's), and a device that also negotiates `bot:handoff-on-mac` is told so
 * with `onMac: true`, so it offers "Finish on your Mac" (the open-on-Mac route)
 * instead. Earlier hand-off decoders are closed, so only holders get the key.
 *
 * Contract revision 44: an assistant message's image attachment may carry
 * `toolCallId`, the timeline tool step that produced it (`display_image`,
 * `share_image` or `generate_image`), so a phone draws the image at that step
 * as the desktop does instead of after the reply. Older clients ignore the key;
 * an image without it trails the reply.
 */

/**
 * Contract revision 45 (provisional; re-claim the next revision after `main`'s
 * at merge by changing only `AIDEN_REMOTE_BOT_IMAGES_CONTRACT_REVISION`):
 * images a Bot shares (`share_image`) reach phones. A device that negotiates
 * `bot:images` receives `shared_image` session entries (name, type and size,
 * never the bytes) and reads the bytes from
 * `GET /bots/{botId}/session/images/{entryId}`. Every other device gets an
 * assistant line naming the image and pointing to the Mac instead.
 */
export const AIDEN_REMOTE_BOT_IMAGES_CONTRACT_REVISION = 45 as const;

/**
 * Contract revision 46 (provisional; re-claim the next revision after `main`'s
 * at merge by changing only `AIDEN_REMOTE_BROWSER_RECORDINGS_CONTRACT_REVISION`):
 * a completed `browser_recording_stop` step on a version 3 generation timeline
 * may carry a display-only `recording` recap (id, type, length, size), and a
 * device that may read the chat reads the video from
 * `GET /chats/{chatId}/recordings/{recordingId}`. Older clients ignore it.
 */
export const AIDEN_REMOTE_BROWSER_RECORDINGS_CONTRACT_REVISION = 46 as const;

/**
 * Contract revision 47 (provisional; re-claim the next revision after `main`'s
 * at merge by changing only `AIDEN_REMOTE_SPENDING_LIMITS_CONTRACT_REVISION`):
 * spending limits on phones (`spending-limits-v1`). `GET /chats/{chatId}/spending`
 * and `GET /bots/{botId}/spending` return the chat's or Bot's limit and what it
 * has spent (`spending: null` without a limit); `POST …/spending/allow-more`
 * with `If-Match` adds the limit once more. A turn or Bot message over its
 * limit is refused with `operation_stale` and the limit's own message, so
 * older phones show that line and need nothing new.
 */
export const AIDEN_REMOTE_SPENDING_LIMITS_CONTRACT_REVISION = 47 as const;

/*
 * Contract revision 48: paired desktops can clone a repository into a selected
 * approved folder with optional bounded environment files. `workspace-clone-v1`
 * is never advertised to phones.
 */

/**
 * Contract revision 49 (provisional; re-claim the next revision after `main`'s
 * at merge by changing only `AIDEN_REMOTE_BACKGROUND_JOBS_CONTRACT_REVISION`):
 * a chat's background jobs on phones (`chat:jobs`, an opt-in capability
 * rather than a feature token, because phones already hear the most feature
 * tokens shipped clients accept). `GET /chats/{chatId}/jobs` lists what the
 * agent left running for the chat (dev servers, watchers, long test runs)
 * with the TCP ports each serves on the Mac; `POST
 * /chats/{chatId}/jobs/{jobId}/stop` with `{}` stops one and returns the
 * list. Older phones see nothing new.
 */
export const AIDEN_REMOTE_BACKGROUND_JOBS_CONTRACT_REVISION = 49 as const;

/**
 * Contract revision 53 (provisional; re-claim the next revision after `main`'s
 * at merge by changing only `AIDEN_REMOTE_RAW_UPLOADS_CONTRACT_REVISION`):
 * picture uploads as raw bytes (`attachments:raw`, an opt-in capability like
 * `chat:jobs`, since phones already hear the most feature tokens shipped
 * clients accept). `POST /chats/{chatId}/attachments` and
 * `POST /bots/{botId}/attachments` also take an `image/png` or `image/jpeg`
 * body with an exact `Content-Length` and the file name in
 * `Aiden-Attachment-Name`, and return the same single-use reference as the
 * JSON upload, which stays for older clients. No base64, so uploads are about
 * a quarter smaller and clients can show byte progress.
 */
export const AIDEN_REMOTE_RAW_UPLOADS_CONTRACT_REVISION = 50 as const;

/*
 * Contract revision 51: chats without a workspace on phones. A workspace may
 * carry `noWorkspace: true`: a hidden folder Aiden made for one such chat.
 * Phones list those chats under one Chats group and start new ones in its home
 * (the `default` record, else the oldest). `POST /chats` with `noWorkspace: true`
 * aimed at a hidden workspace that already holds another chat saves the chat in
 * a fresh one; without the flag, and for moves, the named workspace is kept.
 * Older phones see each hidden workspace as a workspace named "No workspace", as
 * before.
 *
 * Contract revision 52: Inbox signals (`inbox-signals-v1`). Chat Summary rows
 * may carry `attentionSince` and `runStartedAt` (a live run's prompt and start
 * times), `lastAssistantAt`, and the chat's triage (`triageRevision`, `pinnedAt`,
 * `doneAt`, `snoozedUntil`), all RFC 3339 and present only when known. A host
 * feed `run.state` may carry `attentionSummary` (at most 200 characters) for
 * devices holding `runs:observe` while the run waits, and host feed Bot rows
 * may carry `needsYou: true`, `failed: true` and `lastReplyAt`. Every field is
 * optional; older clients ignore them.
 */

/**
 * Contract revision 53 (provisional; re-claim the next revision after `main`'s
 * at merge by changing only `AIDEN_REMOTE_NEW_WORKTREE_CONTRACT_REVISION`):
 * New worktree on phones (`chat:new-worktree`, an opt-in capability rather
 * than a feature token, because phones already hear the most feature tokens
 * shipped clients accept). `POST /chats/{chatId}/worktree` with `If-Match`,
 * `Idempotency-Key` and `{ "text" }` (the message about to be sent, which
 * names the branch) makes a managed worktree from the chat's workspace and
 * moves the still-empty chat into it, so the first message runs there. Older
 * phones see nothing new.
 */
export const AIDEN_REMOTE_NEW_WORKTREE_CONTRACT_REVISION = 53 as const;

/** Revision 54: Bot messaging switches and message notifications, negotiated with bot:messaging. */
export const AIDEN_REMOTE_BOT_MESSAGING_CONTRACT_REVISION = 54 as const;

export const AIDEN_REMOTE_BOT_ACCESS_REQUESTS_CONTRACT_REVISION = 55 as const;

export const AIDEN_REMOTE_BOT_PLANS_CONTRACT_REVISION = 56 as const;

export const AIDEN_REMOTE_BOT_ALLOWED_CONTRACT_REVISION = 57 as const;

/** Revision59: negotiated connector-watch management; no feature-token expansion. */
export const AIDEN_REMOTE_BOT_WATCHES_CONTRACT_REVISION = 59 as const;

export const AIDEN_REMOTE_BOT_OPEN_WORK_CONTRACT_REVISION = 59 as const;

export const AIDEN_REMOTE_BOT_ROUTINE_MODELS_CONTRACT_REVISION = 59 as const;

export const AIDEN_REMOTE_BOT_PEERS_CONTRACT_REVISION = 59 as const;

/**
 * Contract revision 60 (provisional; re-claim the next revision after
 * `main`'s at merge by changing only this constant): a user message may carry
 * `inputSource: "voice"` when Aiden Live sent it for the person on the Mac.
 * Display-only, no capability; clients show "By voice" and older ones ignore it.
 */
export const AIDEN_REMOTE_VOICE_INPUT_CONTRACT_REVISION = 60 as const;

/**
 * Contract revision 61 (provisional; re-claim the next revision after
 * `main`'s at merge by changing only this constant): Phase 6 of the Bot UX
 * simplification. Four opt-ins, each negotiated on its own and advertised only
 * where wired: `approval:cards` (the typed approval card), `approvals:settings`
 * (the global approval mode and the rules page), `bot:settings-changes` and
 * `bot:suggestions` (held and applied settings changes, skill and lesson
 * suggestions and their receipts) and `bot:templates` (versioned Templates and
 * one-field create).
 */
export const AIDEN_REMOTE_BOT_UX_CONTRACT_REVISION = 61 as const;

/**
 * Contract revision 62 (provisional; re-claim the next revision after
 * `main`'s at merge by changing only this constant): a cancelled tool step may
 * carry `stoppedByUser: true` when Aiden cancelled it because the person
 * pressed Stop. Display-only, no capability: clients read such a step as
 * "stopped", not as an issue, and older ones ignore the key and keep showing
 * it as cancelled. A step cancelled for any other reason never carries it.
 */
export const AIDEN_REMOTE_STOPPED_BY_USER_CONTRACT_REVISION = 62 as const;

/**
 * Contract revision 63 (re-claimed at merge on 2026-11-17; written as 62): a
 * stopped background job may carry `endReason: "chat-settled"` when the agent asked for it to stop once the chat went quiet and it did.
 * Display-only, no capability; clients show "Stopped after the chat went
 * quiet", and older ones, which read the reason as text, show "Stopped".
 */
export const AIDEN_REMOTE_BACKGROUND_JOBS_CHAT_SETTLED_CONTRACT_REVISION = 63 as const;

/**
 * Contract revision 64 (re-claimed at merge on 2026-11-17; written as 63):
 * Continue in a new chat (`chat:continue-in-new-chat`, an opt-in capability
 * rather than a feature token, because phones already hear the most feature
 * tokens shipped clients accept). A device holding it hears `details.reason` and
 * `details.canContinueInNewChat` on a turn's `409 workspace_unavailable` for a
 * missing folder, never a path, and may send
 * `POST /chats/{chatId}/fork` with `{ "continueIn": { "workspaceId" } }` to
 * fork the conversation into another workspace or No workspace. The original
 * chat stays as it is. Older phones see the plain message, as before.
 */
export const AIDEN_REMOTE_CONTINUE_IN_NEW_CHAT_CONTRACT_REVISION = 64 as const;

/**
 * Contract revision 65 (provisional; re-claim the next revision after
 * `main`'s at merge by changing only this constant): reader-local lagging
 * cursor recovery on `/streams/{streamId}/events` and explicit snapshot reasons
 * (`stream:snapshot-reasons`, an opt-in capability rather than a feature token,
 * because phones already hear the most feature tokens shipped clients accept).
 * For `after < earliest - 1`, the server sends a connection-local nonterminal
 * `snapshot` at `sequence = earliest - 1` with `nextSequence: earliest`, then
 * replays every retained journal event from `earliest` onward (including the
 * terminal event on finished streams), leaving the journal and other readers
 * untouched. Devices holding `stream:snapshot-reasons` receive `reason: "gap"`
 * on retention-gap and budget-replacement snapshots and `reason: "reset"` on
 * provider resets; other devices keep the three-key `{ chatId, turnId, nextSequence }`
 * payload so closed decoders on revision <= 64 stay valid.
 */
export const AIDEN_REMOTE_STREAM_SNAPSHOT_REASONS_CONTRACT_REVISION = 65 as const;

/**
 * Contract revision 66 (claimed at merge on 2026-11-25): host feed Bot rows may
 * carry `preview`, the one plain line the host's own Bots list shows under the
 * Bot's name (at most 140 characters), and a host now sends `lastReplyAt` for
 * every Bot rather than only Bots whose chat is open there, marking each row
 * whose summary it read `summarized: true`. Display-only, no
 * capability or feature token; older desktops ignore the key, and phones don't
 * read the host feed.
 */
export const AIDEN_REMOTE_BOT_FEED_PREVIEW_CONTRACT_REVISION = 66 as const;

/**
 * Contract revision 67 (claimed at merge on 2026-11-25): two Bot session routes.
 * `GET /bots/{botId}/session/entries?before=&limit=` pages the transcript
 * back from an entry the device already has, so a chat can show more than the
 * snapshot's window. `POST /bots/{botId}/queued/{submissionId}/withdraw`
 * takes back one of the person's queued messages before its turn starts.
 * Neither has a feature token, since the server feature list is full: a host
 * older than this revision answers both with 404, and the client says so.
 */
export const AIDEN_REMOTE_BOT_SESSION_PAGES_CONTRACT_REVISION = 67 as const;

/**
 * Contract revision 68 (claimed at merge on 2026-11-25):
 * the `bot:needs-you` opt-in. A device holding it reads `needsYou: true` on a
 * `GET /bots` summary while an approval, a question, a hand-off or an open
 * issue waits on the person, the same signal the host feed's Bot rows carry
 * (revision 52). Devices without it keep the summary shape they know, since
 * Android's Bot decoder refuses unknown keys.
 */
export const AIDEN_REMOTE_BOT_NEEDS_YOU_CONTRACT_REVISION = 68 as const;

/*
 * Contract revision 69 (claimed at merge on 2026-11-25, after `bot:needs-you`
 * took 68):
 * plain-words command approvals (`approval:plain-words`, an opt-in that
 * needs `approval:cards`).
 * A holder's shell card (`kind: "mac"`, `mac: "shell"`, a `command` body) may
 * carry `explanation`, the model's one-line description of the command, and
 * `tags`, Aiden's own reading of the command text (`{label, tone: "calm" |
 * "risk"}`, risky first). Display-only: the body stays the exact command,
 * buttons and `canAllow` are unchanged, and closed revision-69 decoders never
 * see the two keys.
 */

/**
 * Contract revision 70 (claimed when written as 66, then 68 and 69; re-claimed
 * as 70 at merge because `main`'s `approval:plain-words` took 69; recheck
 * against `main` at merge by changing only this constant): the Agent Slider on
 * phones. `GET /models` carries an optional `agentSlider` (its stops, the home
 * stop and each stop's availability on this host); chat projections carry the
 * chat's own `thinkingLevel`; and a device holding the opt-in
 * `chat:agent-slider` has each turn's thinking level saved as the chat's own,
 * with its provider and model, in the same write as the turn's message. Both
 * new fields are additive, so closed decoders on revision <= 69 that ignore
 * unknown keys stay valid.
 */
export const AIDEN_REMOTE_AGENT_SLIDER_CONTRACT_REVISION = 70 as const;

/**
 * Contract revision 71: the phone direction batch. `GET /server` carries `host`
 * (`platform`, `kind`); `/usage` accepts `range=month` (the host-local calendar
 * month); `GET /spending/bots` lists this spending period's spend for each Bot
 * from the spending ledger; `GET|PATCH /server/keep-awake` reads and sets
 * keep-awake with the scheduled settings posture;
 * `GET /workspaces/{id}/artifacts` lists a workspace's pages and
 * `.../artifacts/{artifactId}/document` renders one read-only snapshot; and two
 * Bot display opt-ins: `bot:last-active` (`lastActiveAt` and `lastTurnEnd` on
 * `GET /bots` summaries) and `bot:memory-text` (the saved text on
 * `memory_update` entries). Devices without the opt-ins keep the Bot shapes
 * they know; the new routes answer 404 on older hosts.
 */
export const AIDEN_REMOTE_PHONE_DIRECTION_CONTRACT_REVISION = 71 as const;

/**
 * Revision 72: Live voice on a paired phone. A phone holding the negotiable
 * `live:voice` opt-in may read `GET /live`, start a call with
 * `POST /live/sessions`, post microphone audio and camera stills to it, read
 * its `ready`, `audio`, `caption`, `interrupted`, `turn_complete` and `ended`
 * events, and end it with `DELETE /live/sessions/{sessionId}`. The computer
 * holds the Live session with its own Google credential; the phone never sees
 * the key or names a model. Hosts advertise the opt-in in `serverCapabilities`
 * only while Live is wired; the server-feature budget is full, so no feature
 * token is added.
 */
export const AIDEN_REMOTE_LIVE_VOICE_CONTRACT_REVISION = 72 as const;

/**
 * Contract revision 73 (`agents:worktrees`, an opt-in display capability that
 * pairs with `agents:read`): delegated agent entries in `GET /chats/{chatId}/agents`,
 * `POST /chats/{chatId}/agents/{agentId}/interrupt`, and `agents_update` SSE
 * events may carry an optional `worktree` summary (`branch`, `disposition`,
 * `changedFileCount`, `aheadCommitCount`, bounded relative-only `changedFiles`,
 * `truncated`, and optional `statLine`). Host paths and worktree internals
 * never cross the wire, and closed revision-<=72 decoders never receive `worktree`.
 */
export const AIDEN_REMOTE_AGENT_WORKTREES_CONTRACT_REVISION = 73 as const;

/**
 * Contract revision 73 (`agents:background-v1`, an opt-in display capability that
 * pairs with `agents:read`): delegated agent entries in `GET /chats/{chatId}/agents`,
 * `POST /chats/{chatId}/agents/{agentId}/interrupt`, and `agents_update` SSE
 * events include live background subagents and may carry an optional `execution`
 * field (`"foreground" | "background"`), remote `interrupt` stops live background
 * runs even after the parent turn ends, and `source: "subagent"` completion notices
 * project as sanitized single-line display text. Closed revision-<=72 decoders
 * never receive `execution`.
 */
export const AIDEN_REMOTE_AGENT_BACKGROUND_CONTRACT_REVISION = 73 as const;

/**
 * Contract revision 73 (`agents:control-v1`, an opt-in capability that pairs
 * with `agents:read` and `chat:write`): paired devices can steer active
 * delegated agents, retry terminal agents, detach eligible active foreground
 * agents into the background, and discard retained dirty/committed worktrees
 * with explicit `confirmed: true` confirmation through
 * `POST /chats/{chatId}/agents/{agentId}/{steer,retry,detach,discard-worktree}`.
 * All targets are addressed solely by projection-minted public `agentId`.
 */
export const AIDEN_REMOTE_AGENT_CONTROL_CONTRACT_REVISION = 73 as const;

/**
 * Contract revision 73 (`agents:questions-v1`, an opt-in capability that pairs
 * with `agents:read` and `chat:write`): delegated agent entries in
 * `GET /chats/{chatId}/agents`, control/answer responses, and `agents_update`
 * SSE events may carry an optional `pendingQuestion` payload when a helper is
 * blocked on `contact_supervisor`, and paired devices can reply via
 * `POST /chats/{chatId}/agents/{agentId}/questions/{questionId}/answer`.
 * Both `agentId` and `questionId` are projection-minted opaque public IDs.
 * Closed revision-<=72 decoders never receive `pendingQuestion`.
 */
export const AIDEN_REMOTE_AGENT_QUESTIONS_CONTRACT_REVISION = 73 as const;

/**
 * Contract revision 73 (`agents:acceptance-v1`, an opt-in display capability that
 * pairs with `agents:read`): delegated agent entries in `GET /chats/{chatId}/agents`,
 * control/answer responses, and `agents_update` SSE events may carry the `"verifying"`
 * milestone and an optional closed-enum `acceptanceStatus`
 * (`"pending" | "pending_review" | "accepted" | "rejected"`). Acceptance commands,
 * diffs, reviewer transcripts, and structured outputs never cross this boundary.
 * Closed revision-<=72 decoders never receive `acceptanceStatus` or `"verifying"`.
 */
export const AIDEN_REMOTE_AGENT_ACCEPTANCE_CONTRACT_REVISION = 73 as const;

/**
 * Contract revision 73 (`agents:custom-v1`, an opt-in display capability that
 * pairs with `agents:read`): delegated agent entries in `GET /chats/{chatId}/agents`,
 * control/answer responses, and `agents_update` SSE events may carry an optional
 * sanitized `agentName` display slug (`/^[a-z0-9][a-z0-9_-]{0,63}$/`) when launched
 * from an approved Aiden-native custom Markdown agent. Host paths, frontmatter,
 * digests, and prompt bodies never cross this boundary.
 * Closed revision-<=72 decoders never receive `agentName`.
 */
export const AIDEN_REMOTE_AGENT_CUSTOM_CONTRACT_REVISION = 73 as const;

/**
 * Contract revision 73 (`agents:usage-v1`, an opt-in display capability that
 * pairs with `agents:read`): delegated agent entries in `GET /chats/{chatId}/agents`,
 * control/answer responses, and `agents_update` SSE events may carry optional
 * sanitized `modelLabel` (<= 120 chars), `effort` (`GenerationThinkingLevel`),
 * and strictly numeric `usage` (`SubagentRunUsageSummaryV2`). Local alias maps
 * (`modelResponseAliases`) and `modelScope` policies never cross this boundary.
 * Closed revision-<=72 decoders never receive `modelLabel`, `effort`, or `usage`.
 */
export const AIDEN_REMOTE_AGENT_USAGE_CONTRACT_REVISION = 73 as const;

/**
 * Contract revision 73 (`agents:watchdog-v1`, an opt-in display capability that
 * pairs with `agents:read`): delegated agent entries in `GET /chats/{chatId}/agents`,
 * control/answer responses, and `agents_update` SSE events may carry optional
 * closed `watchdogStatus` (`"passed" | "concern" | "blocked" | "unavailable"`).
 * `WATCHDOG.md` text, digests, finding details, file paths, and guidance never cross
 * this boundary. Closed revision-<=72 decoders never receive `watchdogStatus`.
 */
export const AIDEN_REMOTE_AGENT_WATCHDOG_CONTRACT_REVISION = 73 as const;

/**
 * Contract revision 73 (`agents:workflows-v1`, an opt-in display capability that
 * pairs with `agents:read`): delegated agent entries in `GET /chats/{chatId}/agents`,
 * control/answer responses, and `agents_update` SSE events may carry optional
 * closed `workflow` metadata (`workflowId`, `laneId`, `laneIndex`, `stageKey`,
 * `stageIndex`, `stageCount`, `laneStatus`, optional `workflowLabel`, `laneLabel`,
 * `blockedByStageKey`, `isolation`) and the 4 closed workflow milestones
 * (`"workflow_started" | "stage_completed" | "lane_blocked" | "stage_skipped"`).
 * Raw stage handoffs, prompts, `outputSchema`, paths, and `skipReason` free-text
 * never cross this boundary. Closed revision-<=72 decoders never receive `workflow`
 * or the 4 workflow milestones.
 */
export const AIDEN_REMOTE_AGENT_WORKFLOWS_CONTRACT_REVISION = 73 as const;

/**
 * Contract revision 73 (`agents:workflow-resume-v1`, an opt-in capability that
 * pairs with `agents:read` and `agents:workflows-v1`, plus `chat:write` for
 * `POST /chats/{chatId}/workflows/{workflowId}/resume`): delegated agent roster
 * entries and `agents_update` events may carry the closed `"stage_reused"`
 * milestone and optional `canResumeWorkflow` boolean. Raw replay summaries,
 * structured output JSON, definition digests, worktree HEAD SHAs, active claims,
 * and serialized launch descriptors never cross this boundary. Closed
 * revision-<=72 decoders never receive `"stage_reused"` or `canResumeWorkflow`.
 */
export const AIDEN_REMOTE_AGENT_WORKFLOW_RESUME_CONTRACT_REVISION = 73 as const;

/**
 * Contract revision 74 (re-claimed after main moved to 73;
 * constant and the fixture literals): seamless desktop ↔ mobile sync. Adds two
 * phone-only opt-in capabilities (never in `/server.features`, which is at its
 * 32-token ceiling, and never in `AIDEN_REMOTE_HOST_CAPABILITIES`):
 * - `inbox:events`: lightweight phone invalidation hint stream
 *   (`GET /inbox/events`) emitting `ready` and capability-filtered `hint`
 *   events.
 * - `runs:prompt-snapshot`: direct pending approval/question snapshot
 *   (`GET /chats/{chatId}/runs/current/prompt`) without opening an SSE run
 *   stream.
 * Bot session event streams (`GET /bots/{botId}/session/events`) also accept
 * an optional `Last-Event-ID: <epoch>:<seq>` header for ring-journal resume.
 */
export const AIDEN_REMOTE_SEAMLESS_SYNC_CONTRACT_REVISION = 74 as const;
/**
 * Contract revision 75: host-owned 1-click App Proposals on paired mobile clients
 * (`GET`/`POST /chats/{chatId}/proposals/{proposalId}` and optional `appProposals` refs
 * on assistant messages). Negotiated via phone-only opt-in `app-proposals:read` so rev 32–74
 * clients holding `app-controls:read` still receive each proposal's plain-text `fallback`
 * instead of silently dropping structured proposal cards.
 */
export const AIDEN_REMOTE_APP_PROPOSALS_CONTRACT_REVISION = 75 as const;

/**
 * Contract revision 76: mobile push notifications and Live Activity push
 * updates (`push:alerts`, phone-only opt-in capability). Adds device push
 * registration (`PUT`/`DELETE /device/push`), test send (`POST /device/push/test`),
 * and Live Activity push token routes (`PUT`/`DELETE /device/push/live-activities/{runId}`).
 */
export const AIDEN_REMOTE_PUSH_CONTRACT_REVISION = 76 as const;

/**
 * Contract revision 77: direct workspace file read by relative path
 * (`GET /workspaces/{workspaceId}/files/by-path?path={relativePath}`) under
 * `files:read`. Returns an `AidenRemoteFileDocument` with a live opaque `file_`
 * handle ready for editing, eliminating multi-page directory walks when opening
 * linked files from mobile chat. No `/server.features` token is added because
 * the 32-token server feature list is full; older hosts answer HTTP 404
 * (`not_found`) and clients fall back to the legacy directory walk, while
 * missing, excluded, non-regular, binary, or oversized paths answer HTTP 409
 * (`workspace_unavailable`).
 */
export const AIDEN_REMOTE_WORKSPACE_FILE_BY_PATH_CONTRACT_REVISION = 77 as const;

/**
 * The current wire contract revision and single source of truth for this
 * build. Per-revision constants are exported only while production code,
 * fixtures, or clients read them; revisions whose named constants were removed
 * as unread remain final wire revisions documented in the comment blocks above
 * and in `docs/aiden-remote-api-v1.md`: 38 (web page extract recap), 40
 * (hand-off notes), 41 (composer context pressure), 43 (hand-off on Mac), 44
 * (image placement), 48 (workspace clone), 51 (no-workspace chats), 52 (inbox
 * signals), and 69 (plain-words command approvals).
 */
export const AIDEN_REMOTE_CONTRACT_REVISION = AIDEN_REMOTE_WORKSPACE_FILE_BY_PATH_CONTRACT_REVISION;

export const AIDEN_REMOTE_BASE_PATH = "/api/aiden/v1" as const;

export const AIDEN_REMOTE_MAX_SSE_FRAME_BYTES = 1_048_576;

export const AIDEN_REMOTE_MAX_JSON_RESPONSE_BYTES = 1_048_576;

export const AIDEN_REMOTE_CHAT_SUMMARY_FEATURE = "chat-summaries-v1" as const;

export const AIDEN_REMOTE_SPEECH_REQUEST_GZIP_FEATURE = "speech-request-gzip-v1" as const;

/**
 * Server feature token for shared read markers (`POST /chats/{chatId}/read`).
 * Advertised only while the host wires a durable read-marker store; without it
 * every summary reports `unread: false` and clients must not send read reports.
 */
export const AIDEN_REMOTE_CHAT_READ_STATE_FEATURE = "chat-read-state-v1" as const;

/**
 * Server feature token for Inbox triage (`POST /chats/{chatId}/triage`):
 * Pin, Done and Snooze kept by the host for every paired surface. Announced
 * to desktops and (since revision 52) phones, which took the slot of the
 * retired `chat-ui-panels-v1`.
 */
export const AIDEN_REMOTE_CHAT_TRIAGE_FEATURE = "chat-triage-v1" as const;

/**
 * Server feature token for Inbox signals (contract revision 52): the summary
 * times and triage fields, `run.state` `attentionSummary` and the host feed
 * Bot rows' `needsYou`, `failed` and `lastReplyAt`. Announced to desktops only, which use it
 * to trust a host's reported triage over their own pending writes; phones read
 * the optional fields without it.
 */
export const AIDEN_REMOTE_INBOX_SIGNALS_FEATURE = "inbox-signals-v1" as const;

export const AIDEN_REMOTE_MAX_SERVER_FEATURES = 32;

export const AIDEN_REMOTE_MAX_SERVER_FEATURE_LENGTH = 64;

/**
 * Shipped `<= 0.73.0` desktop controllers parse `/server.serverCapabilities`
 * with a 64-entry ceiling (`peerStrings` default). Keep desktop advertisements
 * within this budget so older desktop builds can still connect to newer hosts.
 */
export const AIDEN_REMOTE_MAX_DESKTOP_SERVER_CAPABILITIES = 64;

/**
 * Bots rework feature tokens (contract revision 25). `bot-delete-v1` marks
 * `DELETE /bots/{botId}` as a permanent erase; the others gate the durable
 * Bot session, routines, connection requests and starter presets.
 */
export const AIDEN_REMOTE_BOT_DELETE_FEATURE = "bot-delete-v1" as const;

export const AIDEN_REMOTE_BOT_DURABLE_SESSION_FEATURE = "bot-durable-session-v1" as const;

export const AIDEN_REMOTE_BOT_ROUTINES_FEATURE = "bot-routines-v1" as const;

export const AIDEN_REMOTE_BOT_CONNECTION_REQUESTS_FEATURE = "bot-connection-requests-v1" as const;

export const AIDEN_REMOTE_BOT_PRESETS_FEATURE = "bot-presets-v1" as const;

/**
 * Bot memory, soul and proactivity (contract revision 27). `bot-memory-v1`
 * gates `GET /bots/{botId}/memory` and `POST /bots/{botId}/memory/edits`;
 * `bot-proactive-v1` gates routine proposal answers, routine suggestions and
 * the Bot routine notification feed. The session cards themselves are gated
 * per device by the negotiated `bot:cards` capability.
 */
export const AIDEN_REMOTE_BOT_MEMORY_FEATURE = "bot-memory-v1" as const;

export const AIDEN_REMOTE_BOT_PROACTIVE_FEATURE = "bot-proactive-v1" as const;

/**
 * Bot chat activity (contract revision 30). Announced only while the host
 * projects the session `activity` and `queued` frames, accepts `whenBusy` on
 * `POST /bots/{botId}/messages`, and serves `chatActivity` on Bot detail and
 * `PATCH /bots/{botId}`. A device opts into the frames and the detail field
 * with the negotiable `bot:activity`.
 */
export const AIDEN_REMOTE_BOT_ACTIVITY_FEATURE = "bot-activity-v1" as const;

/**
 * Bot message attachments (contract revision 33). Announced only while the
 * host stages uploads for Bots: `POST`/`DELETE /bots/{botId}/attachments` take
 * the chat attachment upload body, and `POST /bots/{botId}/messages` accepts
 * `attachmentIds` (the text may then be empty).
 */
export const AIDEN_REMOTE_BOT_ATTACHMENTS_FEATURE = "bot-attachments-v1" as const;

/**
 * Spending limits on phones (contract revision 47). Announced to phones only
 * while the host wires its spending ledger: `GET /chats/{chatId}/spending`,
 * `GET /bots/{botId}/spending` and their `POST …/spending/allow-more`.
 */
export const AIDEN_REMOTE_SPENDING_LIMITS_FEATURE = "spending-limits-v1" as const;

export const AIDEN_REMOTE_MAX_IDENTIFIER_LENGTH = 128;

export const AIDEN_REMOTE_MAX_ENDPOINT_UTF8_BYTES = 2_048;

const AIDEN_REMOTE_MAX_JSON_NESTING_DEPTH = 128;

const AIDEN_REMOTE_MAX_JSON_OBJECT_KEYS = 16_384;

export const AIDEN_REMOTE_LEGACY_CAPABILITIES = [
  "server:read",
  "chat:read",
  "chat:write",
  "approval:respond",
  "workspace:read",
  "workspace:browse",
  "workspace:manage",
  "files:read",
  "files:write",
  "git:read",
  "git:write",
  "schedule:read",
  "schedule:write",
] as const;

export const AIDEN_REMOTE_BOT_CAPABILITIES = ["bot:read", "bot:write"] as const;

export const AIDEN_REMOTE_PROGRESS_CAPABILITIES = [
  "tasks:read",
  "agents:read",
  "questions:respond",
  "skills:invoke",
  "app-controls:read",
  "app-controls:respond",
] as const;

export type AidenRemoteProgressCapability = (typeof AIDEN_REMOTE_PROGRESS_CAPABILITIES)[number];

/**
 * Desktop-only opt-in: watching and controlling the serving Mac's iOS
 * Simulators. Only `mac` and `linux` device records may hold it, and the
 * serving owner's "Share with paired Macs" consent must also be on.
 */
export const AIDEN_REMOTE_SIMULATOR_CAPABILITIES = ["simulators:control"] as const;

/**
 * Phone-only opt-in (contract revision 25): watching and touching the serving
 * Mac's shared iOS Simulators from Aiden On The Go. Only `iphone`, `ipad` and
 * (since contract revision 31) `android` device records may hold it, it is negotiated post-pairing while the server
 * advertises `mobile-simulators-v1`, and the serving owner's "Share with Aiden
 * On The Go" consent must also be on. It reaches a narrower route set than
 * `simulators:control`: list, open, shut down, the MJPEG stream and the input
 * socket. Settings, device actions and every other hub route stay desktop-only.
 */
export const AIDEN_REMOTE_MOBILE_SIMULATOR_CAPABILITIES = ["simulators:mobile"] as const;

/**
 * Desktop-only host-wide authority for multi-host control (contract revision
 * 19). `host:events` reads the host feed, `runs:observe` streams any run in a
 * visible chat whatever started it, and `runs:control` stops runs, answers
 * their approvals and questions, and steers them. Only `mac` and `linux`
 * device records may hold these grants; phones keep device-scoped access.
 */
export const AIDEN_REMOTE_HOST_CAPABILITIES = [
  "host:events",
  "runs:observe",
  "runs:control",
] as const;

export type AidenRemoteHostCapability = (typeof AIDEN_REMOTE_HOST_CAPABILITIES)[number];

/**
 * Phone-scoped subset of the host run authority (contract revision 24). A
 * phone (`iphone`/`ipad`) may negotiate these through
 * `POST /device/capabilities` only while the server advertises
 * `phone-run-control-v1`. Unlike a desktop, a phone's run grants never widen
 * chat visibility: every run route still applies the phone's own per-chat
 * checks (`chat:read`/`chat:write`, `bot:read`/`bot:write` for Bot chats,
 * `approval:respond`, `questions:respond`), and the phone receives the
 * observer projection (no approval details, tool arguments or results).
 * `host:events` stays desktop-only.
 */
export const AIDEN_REMOTE_PHONE_RUN_CAPABILITIES = [
  "runs:observe",
  "runs:control",
] as const satisfies readonly AidenRemoteHostCapability[];

/**
 * Contract revision 27: a device that negotiates `bot:cards` can render the
 * `memory_update` and `routine_proposal` Bot session entries. Devices without
 * it never receive them. It grants no authority; any device type may hold it.
 */
export const AIDEN_REMOTE_BOT_CARD_CAPABILITIES = ["bot:cards"] as const;

/**
 * Contract revision 30: a device holding `bot:activity` receives the session
 * `activity` and `queued` frames and Bot detail `chatActivity`. Like
 * `bot:cards` it grants no authority; any device type may hold it.
 */
export const AIDEN_REMOTE_BOT_ACTIVITY_CAPABILITIES = ["bot:activity"] as const;

/** Revision 54: switch fields and message notifications; grants no write authority. */
export const AIDEN_REMOTE_BOT_MESSAGING_CAPABILITIES = ["bot:messaging"] as const;

/**
 * Contract revision 37: a device holding `bot:handoffs` receives the session
 * `handoff` field and frames, the `paused` session state and Bot `paused`
 * flags, and the `bot_paused` error code; it may call the hand-off answer,
 * open-on-Mac and pause routes. It is an opt-in like `bot:cards`: the routes
 * still need `bot:read` and `bot:write`. Revision 40: `bot:handoff-notes`,
 * offered beside it, adds `takesNote: false` to a card that takes no note; it
 * changes nothing without `bot:handoffs`. Revision 43: `bot:handoff-on-mac`,
 * offered the same way, adds `onMac: true` to a step on the Bot's own screen.
 */
export const AIDEN_REMOTE_BOT_HANDOFF_CAPABILITIES = [
  "bot:handoffs",
  "bot:handoff-notes",
  "bot:handoff-on-mac",
] as const;

/**
 * Contract revision 45: a device holding `bot:images` receives `shared_image`
 * session entries and may read their bytes from the session image route
 * (which still needs `bot:read` and `chat:read`). It grants no other authority.
 */
export const AIDEN_REMOTE_BOT_IMAGE_CAPABILITIES = ["bot:images"] as const;

/**
 * Contract revision 42: a device holding `bot:issues` receives the session
 * `issues` list and `issues` frame, the Bot summary `issueCount`, issue
 * notifications and the issue act route. Like `bot:cards` it grants no
 * authority: the route still needs `bot:read` and `bot:write`. It is an opt-in
 * any device type may hold.
 */
export const AIDEN_REMOTE_BOT_ISSUE_CAPABILITIES = ["bot:issues"] as const;

export const AIDEN_REMOTE_BOT_WATCH_CAPABILITIES = ["bot:watches"] as const;

export const AIDEN_REMOTE_BOT_OPEN_WORK_CAPABILITIES = ["bot:open-work"] as const;

export const AIDEN_REMOTE_BOT_ROUTINE_MODEL_CAPABILITIES = ["bot:routine-models"] as const;

export const AIDEN_REMOTE_BOT_PEER_CAPABILITIES = ["bot:peers"] as const;

/**
 * Contract revision 68: a device holding `bot:needs-you` reads `needsYou: true`
 * on `GET /bots` summaries for a Bot waiting on the person. It grants no
 * authority; any device type may hold it.
 */
export const AIDEN_REMOTE_BOT_NEEDS_YOU_CAPABILITIES = ["bot:needs-you"] as const;

/**
 * Contract revision 71: a device holding `bot:last-active` reads `lastActiveAt`
 * (when the Bot last did something) and `lastTurnEnd` (`failed` or `stopped`
 * when its last turn did not finish cleanly) on `GET /bots` summaries.
 */
export const AIDEN_REMOTE_BOT_LAST_ACTIVE_CAPABILITIES = ["bot:last-active"] as const;

/**
 * Contract revision 71: a device holding `bot:memory-text` reads the text a
 * Bot saved on `memory_update` session entries, bounded per entry.
 */
export const AIDEN_REMOTE_BOT_MEMORY_TEXT_CAPABILITIES = ["bot:memory-text"] as const;

/** Opt-ins that change what a device is sent, never what it may do. */
export const AIDEN_REMOTE_BOT_ACCESS_REQUEST_CAPABILITIES = ["bot:access-requests"] as const;

export const AIDEN_REMOTE_BOT_PLAN_CAPABILITIES = ["bot:plans"] as const;

export const AIDEN_REMOTE_BOT_ALLOWED_CAPABILITIES = ["bot:allowed"] as const;

/** Revision 61: held `update_bot` cards, applied-change receipts and their answer route. */
export const AIDEN_REMOTE_BOT_SETTINGS_CHANGE_CAPABILITIES = ["bot:settings-changes"] as const;

/** Revision 61: skill and lesson suggestion cards, learning receipts and their answer routes. */
export const AIDEN_REMOTE_BOT_SUGGESTION_CAPABILITIES = ["bot:suggestions"] as const;

/** Revision 61: template versions, samples and Open on the preset list, and one-field create. */
export const AIDEN_REMOTE_BOT_TEMPLATE_CAPABILITIES = ["bot:templates"] as const;

export const AIDEN_REMOTE_BOT_OPT_IN_CAPABILITIES = [
  ...AIDEN_REMOTE_BOT_CARD_CAPABILITIES,
  ...AIDEN_REMOTE_BOT_ACTIVITY_CAPABILITIES,
  ...AIDEN_REMOTE_BOT_MESSAGING_CAPABILITIES,
  ...AIDEN_REMOTE_BOT_HANDOFF_CAPABILITIES,
  ...AIDEN_REMOTE_BOT_ACCESS_REQUEST_CAPABILITIES,
  ...AIDEN_REMOTE_BOT_PLAN_CAPABILITIES,
  ...AIDEN_REMOTE_BOT_ALLOWED_CAPABILITIES,
  ...AIDEN_REMOTE_BOT_IMAGE_CAPABILITIES,
  ...AIDEN_REMOTE_BOT_ISSUE_CAPABILITIES,
  ...AIDEN_REMOTE_BOT_WATCH_CAPABILITIES,
  ...AIDEN_REMOTE_BOT_OPEN_WORK_CAPABILITIES,
  ...AIDEN_REMOTE_BOT_ROUTINE_MODEL_CAPABILITIES,
  ...AIDEN_REMOTE_BOT_PEER_CAPABILITIES,
  ...AIDEN_REMOTE_BOT_NEEDS_YOU_CAPABILITIES,
  ...AIDEN_REMOTE_BOT_LAST_ACTIVE_CAPABILITIES,
  ...AIDEN_REMOTE_BOT_MEMORY_TEXT_CAPABILITIES,
  ...AIDEN_REMOTE_BOT_SETTINGS_CHANGE_CAPABILITIES,
  ...AIDEN_REMOTE_BOT_SUGGESTION_CAPABILITIES,
  ...AIDEN_REMOTE_BOT_TEMPLATE_CAPABILITIES,
] as const;

/**
 * Contract revision 61: a device holding `approval:cards` receives the typed
 * `card` on every pending approval it is sent (stream approvals, phone run
 * approvals and Bot approvals) and may allow a specialized card the card shows
 * in full. It widens no grant: answers still need `approval:respond` (and the
 * Bot grants for a Bot card).
 */
export const AIDEN_REMOTE_APPROVAL_CARD_CAPABILITIES = ["approval:cards"] as const;

/**
 * Contract revision 61: a device holding `approvals:settings` may read and set
 * the Mac's approval mode and read and change the rules page. Person-only
 * routes: no Bot or agent path reaches them.
 */
export const AIDEN_REMOTE_APPROVAL_SETTINGS_CAPABILITIES = ["approvals:settings"] as const;

/**
 * Contract revision 39: a device holding `schedule:cards` (with
 * `schedule:read`) receives the `schedule` object on scheduled-task approvals.
 * It grants no authority and never changes `canAllow`; any device type may
 * hold it.
 */
export const AIDEN_REMOTE_SCHEDULE_CARD_CAPABILITIES = ["schedule:cards"] as const;

/**
 * Contract revision 49: a device holding `chat:jobs` may list a chat's
 * background jobs (`GET /chats/{chatId}/jobs`, which also needs `chat:read`)
 * and stop one (`POST /chats/{chatId}/jobs/{jobId}/stop`, which also needs
 * `chat:write`). It is offered only while the host runs background jobs
 * (macOS and Linux), and widens nothing a chat grant does not already allow.
 */
export const AIDEN_REMOTE_CHAT_JOB_CAPABILITIES = ["chat:jobs"] as const;

/**
 * Contract revision 50: a device holding `attachments:raw` may upload a
 * picture as its raw bytes to the chat and Bot attachment routes. Those
 * uploads still need the route's own grant (`chat:write`, or `bot:write` with
 * `bot:attachments`), so it widens nothing those grants allow.
 */
export const AIDEN_REMOTE_RAW_UPLOAD_CAPABILITIES = ["attachments:raw"] as const;

/**
 * Contract revision 53: a device holding `chat:new-worktree` may put an empty
 * chat in a new managed worktree (`POST /chats/{chatId}/worktree`, which also
 * needs `chat:write` and `git:write`). It is offered only while the host can
 * create worktrees, and widens nothing those grants do not already allow.
 */
export const AIDEN_REMOTE_CHAT_NEW_WORKTREE_CAPABILITIES = ["chat:new-worktree"] as const;

/**
 * Contract revision 64: a device holding `chat:continue-in-new-chat` hears why
 * a turn was refused for a missing folder (`details.reason`) and may continue
 * that chat in another workspace through the fork route, which still needs
 * `chat:write`. It is offered only while the host can continue chats, and
 * widens nothing that grant does not already allow.
 */
export const AIDEN_REMOTE_CHAT_CONTINUE_CAPABILITIES = ["chat:continue-in-new-chat"] as const;

/**
 * Contract revision 65: a device holding `stream:snapshot-reasons` receives
 * `reason: "gap" | "reset"` on `/streams/{streamId}/events` `snapshot` payloads,
 * distinguishing reader-local retention gaps (and aggregate-budget replacements)
 * from provider resets. Offered while stream events are served; grants no extra
 * authority, and devices without it keep the three-key snapshot payload.
 */
export const AIDEN_REMOTE_STREAM_SNAPSHOT_REASON_CAPABILITIES = [
  "stream:snapshot-reasons",
] as const;

/**
 * Contract revision 69: a device holding `approval:plain-words` (with
 * `approval:cards`) receives `explanation` and `tags` on shell approval cards.
 * Display-only, no authority of its own.
 */
export const AIDEN_REMOTE_APPROVAL_PLAIN_WORDS_CAPABILITIES = ["approval:plain-words"] as const;

/**
 * Contract revision 70: a device holding `chat:agent-slider` has each turn's
 * thinking level saved as the chat's own, with the provider and model every
 * turn already saves, in the same write as the turn's message (so a refused
 * send changes nothing). The chat then stays on the stop the person chose, as
 * on the desktop. A turn that names no level clears the chat's own level.
 * Offered while the host saves a chat's own level; it needs `chat:write` like any
 * turn and widens nothing that grant allows.
 */
export const AIDEN_REMOTE_AGENT_SLIDER_CAPABILITIES = ["chat:agent-slider"] as const;

/**
 * Revision 72: Live voice calls held by the computer. It opens the `/live`
 * routes to a phone (never a paired desktop), and only while the host has Live
 * wired; it widens no other grant, and a call starts only when the person taps.
 */
export const AIDEN_REMOTE_LIVE_VOICE_CAPABILITIES = ["live:voice"] as const;

/**
 * Contract revision 73: a device holding `agents:worktrees` (with
 * `agents:read`) receives sanitized, host-path-free `worktree` metadata on
 * delegated agent entries in agent roster responses and `agents_update`
 * events. Display-only, grants no authority of its own.
 */
export const AIDEN_REMOTE_AGENT_WORKTREES_CAPABILITIES = ["agents:worktrees"] as const;

/**
 * Contract revision 73: a device holding `agents:background-v1` (with
 * `agents:read`) receives live background subagents and optional `execution`
 * (`"foreground" | "background"`) on delegated agent roster entries and
 * `agents_update` events. Display-only, grants no authority of its own.
 */
export const AIDEN_REMOTE_AGENT_BACKGROUND_CAPABILITIES = ["agents:background-v1"] as const;

/**
 * Contract revision 73: a device holding `agents:control-v1` (with
 * `agents:read` and `chat:write`) may invoke live delegated agent control
 * actions (`steer`, `retry`, `detach`, `discard-worktree`). Opt-in only;
 * pairing never issues it.
 */
export const AIDEN_REMOTE_AGENT_CONTROL_CAPABILITIES = ["agents:control-v1"] as const;

/**
 * Contract revision 73: a device holding `agents:questions-v1` (with
 * `agents:read` and `chat:write`) receives `pendingQuestion` on blocked
 * delegated agents and may answer via
 * `POST /chats/{chatId}/agents/{agentId}/questions/{questionId}/answer`.
 * Opt-in only; pairing never issues it.
 */
export const AIDEN_REMOTE_AGENT_QUESTIONS_CAPABILITIES = ["agents:questions-v1"] as const;

/**
 * Contract revision 73: a device holding `agents:acceptance-v1` (with
 * `agents:read`) receives the `"verifying"` milestone and optional closed-enum
 * `acceptanceStatus` on delegated agent roster entries and `agents_update`
 * events. Display-only; grants no authority of its own.
 */
export const AIDEN_REMOTE_AGENT_ACCEPTANCE_CAPABILITIES = ["agents:acceptance-v1"] as const;

/**
 * Contract revision 73: a device holding `agents:custom-v1` (with `agents:read`)
 * receives an optional bounded `agentName` slug on delegated agent roster entries
 * and `agents_update` events. Display-only; grants no authority of its own.
 */
export const AIDEN_REMOTE_AGENT_CUSTOM_CAPABILITIES = ["agents:custom-v1"] as const;

/**
 * Contract revision 73: a device holding `agents:usage-v1` (with `agents:read`)
 * receives optional sanitized `modelLabel`, `effort`, and numeric `usage`
 * summaries on delegated agent roster entries and `agents_update` events.
 * Display-only; grants no authority of its own.
 */
export const AIDEN_REMOTE_AGENT_USAGE_CAPABILITIES = ["agents:usage-v1"] as const;

/**
 * Contract revision 73: a device holding `agents:watchdog-v1` (with `agents:read`)
 * receives optional closed `watchdogStatus` on delegated agent roster entries
 * and `agents_update` events. Display-only; never exposes `WATCHDOG.md` text,
 * digests, finding details, or paths.
 */
export const AIDEN_REMOTE_AGENT_WATCHDOG_CAPABILITIES = ["agents:watchdog-v1"] as const;

/**
 * Contract revision 73: a device holding `agents:workflows-v1` (with `agents:read`)
 * receives optional closed `workflow` metadata and the 4 workflow milestones
 * (`workflow_started`, `stage_completed`, `lane_blocked`, `stage_skipped`) on
 * delegated agent roster entries and `agents_update` events. Display-only; never
 * exposes handoff text, prompts, `outputSchema`, paths, or `skipReason`.
 */
export const AIDEN_REMOTE_AGENT_WORKFLOWS_CAPABILITIES = ["agents:workflows-v1"] as const;

/**
 * Contract revision 73: a device holding `agents:workflow-resume-v1` (with
 * `agents:read` and `agents:workflows-v1`) receives the `"stage_reused"`
 * milestone and optional `canResumeWorkflow` boolean, and (with `chat:write`)
 * may call `POST /chats/{chatId}/workflows/{workflowId}/resume`. Never issued
 * at pairing; never exposes replay summaries, structured JSON, digests, worktree
 * SHAs, or active claims.
 */
export const AIDEN_REMOTE_AGENT_WORKFLOW_RESUME_CAPABILITIES = [
  "agents:workflow-resume-v1",
] as const;

/**
 * Revision 74: phone-only lightweight invalidation hint stream
 * (`GET /inbox/events`). Offered only to phones (never paired desktops) while
 * wired; emitted domain hints are strictly filtered by the device's own grants
 * and widen no authority.
 */
export const AIDEN_REMOTE_INBOX_EVENTS_CAPABILITIES = ["inbox:events"] as const;

/**
 * Revision 74: phone-only direct pending approval/question snapshot
 * (`GET /chats/{chatId}/runs/current/prompt`). Offered only to phones (never
 * paired desktops) while host runs and chats are wired; the route still needs
 * `runs:observe`, `chat:read`, and per-chat access.
 */
export const AIDEN_REMOTE_RUN_PROMPT_SNAPSHOT_CAPABILITIES = ["runs:prompt-snapshot"] as const;

/**
 * Revision 75: phone-only opt-in for host-owned 1-click App Proposals (`app-proposals:read`).
 * Separate from `app-controls:read` so rev 32–74 clients holding `app-controls:read` continue
 * receiving plain-text `fallback` lines instead of silently dropping `appProposals`.
 */
export const AIDEN_REMOTE_APP_PROPOSALS_CAPABILITIES = ["app-proposals:read"] as const;

/**
 * Revision 76: phone-only opt-in for encrypted mobile push alerts and iOS Live
 * Activity push updates (`PUT`/`DELETE /device/push`, `POST /device/push/test`,
 * `PUT`/`DELETE /device/push/live-activities/{runId}`). Never granted to desktops.
 */
export const AIDEN_REMOTE_PUSH_ALERTS_CAPABILITIES = ["push:alerts"] as const;

/**
 * Every opt-in a paired device may persist. Each changes what a device is
 * shown; `chat:jobs` also opens its two routes, which still need the chat
 * grant (`chat:read`, `chat:write`); `attachments:raw` opens a second body
 * type on the upload routes, which still need their own grants; and
 * `chat:new-worktree` opens its route, which still needs the device's chat
 * and Git write grants; and `chat:continue-in-new-chat` opens a second body
 * on the fork route, which still needs `chat:write`. None widens anything
 * those grants allow.
 */
export const AIDEN_REMOTE_OPT_IN_CAPABILITIES = [
  ...AIDEN_REMOTE_BOT_OPT_IN_CAPABILITIES,
  ...AIDEN_REMOTE_SCHEDULE_CARD_CAPABILITIES,
  ...AIDEN_REMOTE_CHAT_JOB_CAPABILITIES,
  ...AIDEN_REMOTE_RAW_UPLOAD_CAPABILITIES,
  ...AIDEN_REMOTE_CHAT_NEW_WORKTREE_CAPABILITIES,
  ...AIDEN_REMOTE_APPROVAL_CARD_CAPABILITIES,
  ...AIDEN_REMOTE_APPROVAL_SETTINGS_CAPABILITIES,
  ...AIDEN_REMOTE_CHAT_CONTINUE_CAPABILITIES,
  ...AIDEN_REMOTE_STREAM_SNAPSHOT_REASON_CAPABILITIES,
  ...AIDEN_REMOTE_APPROVAL_PLAIN_WORDS_CAPABILITIES,
  ...AIDEN_REMOTE_AGENT_SLIDER_CAPABILITIES,
  ...AIDEN_REMOTE_LIVE_VOICE_CAPABILITIES,
  ...AIDEN_REMOTE_AGENT_WORKTREES_CAPABILITIES,
  ...AIDEN_REMOTE_AGENT_BACKGROUND_CAPABILITIES,
  ...AIDEN_REMOTE_AGENT_CONTROL_CAPABILITIES,
  ...AIDEN_REMOTE_AGENT_QUESTIONS_CAPABILITIES,
  ...AIDEN_REMOTE_AGENT_ACCEPTANCE_CAPABILITIES,
  ...AIDEN_REMOTE_AGENT_CUSTOM_CAPABILITIES,
  ...AIDEN_REMOTE_AGENT_USAGE_CAPABILITIES,
  ...AIDEN_REMOTE_AGENT_WATCHDOG_CAPABILITIES,
  ...AIDEN_REMOTE_AGENT_WORKFLOWS_CAPABILITIES,
  ...AIDEN_REMOTE_AGENT_WORKFLOW_RESUME_CAPABILITIES,
  ...AIDEN_REMOTE_INBOX_EVENTS_CAPABILITIES,
  ...AIDEN_REMOTE_RUN_PROMPT_SNAPSHOT_CAPABILITIES,
  ...AIDEN_REMOTE_APP_PROPOSALS_CAPABILITIES,
  ...AIDEN_REMOTE_PUSH_ALERTS_CAPABILITIES,
] as const;

/** Vocabulary a paired device may add after pairing through `POST /device/capabilities`. */
export const AIDEN_REMOTE_NEGOTIABLE_CAPABILITIES = [
  ...AIDEN_REMOTE_PROGRESS_CAPABILITIES,
  ...AIDEN_REMOTE_SIMULATOR_CAPABILITIES,
  ...AIDEN_REMOTE_HOST_CAPABILITIES,
  ...AIDEN_REMOTE_MOBILE_SIMULATOR_CAPABILITIES,
  ...AIDEN_REMOTE_BOT_CARD_CAPABILITIES,
  ...AIDEN_REMOTE_BOT_ACTIVITY_CAPABILITIES,
  ...AIDEN_REMOTE_BOT_MESSAGING_CAPABILITIES,
  ...AIDEN_REMOTE_BOT_HANDOFF_CAPABILITIES,
  ...AIDEN_REMOTE_BOT_ACCESS_REQUEST_CAPABILITIES,
  ...AIDEN_REMOTE_BOT_PLAN_CAPABILITIES,
  ...AIDEN_REMOTE_BOT_ALLOWED_CAPABILITIES,
  ...AIDEN_REMOTE_BOT_IMAGE_CAPABILITIES,
  ...AIDEN_REMOTE_BOT_ISSUE_CAPABILITIES,
  ...AIDEN_REMOTE_BOT_WATCH_CAPABILITIES,
  ...AIDEN_REMOTE_BOT_OPEN_WORK_CAPABILITIES,
  ...AIDEN_REMOTE_BOT_ROUTINE_MODEL_CAPABILITIES,
  ...AIDEN_REMOTE_BOT_PEER_CAPABILITIES,
  ...AIDEN_REMOTE_BOT_NEEDS_YOU_CAPABILITIES,
  ...AIDEN_REMOTE_BOT_LAST_ACTIVE_CAPABILITIES,
  ...AIDEN_REMOTE_BOT_MEMORY_TEXT_CAPABILITIES,
  ...AIDEN_REMOTE_SCHEDULE_CARD_CAPABILITIES,
  ...AIDEN_REMOTE_CHAT_JOB_CAPABILITIES,
  ...AIDEN_REMOTE_RAW_UPLOAD_CAPABILITIES,
  ...AIDEN_REMOTE_CHAT_NEW_WORKTREE_CAPABILITIES,
  ...AIDEN_REMOTE_BOT_SETTINGS_CHANGE_CAPABILITIES,
  ...AIDEN_REMOTE_BOT_SUGGESTION_CAPABILITIES,
  ...AIDEN_REMOTE_BOT_TEMPLATE_CAPABILITIES,
  ...AIDEN_REMOTE_APPROVAL_CARD_CAPABILITIES,
  ...AIDEN_REMOTE_APPROVAL_SETTINGS_CAPABILITIES,
  ...AIDEN_REMOTE_CHAT_CONTINUE_CAPABILITIES,
  ...AIDEN_REMOTE_STREAM_SNAPSHOT_REASON_CAPABILITIES,
  ...AIDEN_REMOTE_APPROVAL_PLAIN_WORDS_CAPABILITIES,
  ...AIDEN_REMOTE_AGENT_SLIDER_CAPABILITIES,
  ...AIDEN_REMOTE_LIVE_VOICE_CAPABILITIES,
  ...AIDEN_REMOTE_AGENT_WORKTREES_CAPABILITIES,
  ...AIDEN_REMOTE_AGENT_BACKGROUND_CAPABILITIES,
  ...AIDEN_REMOTE_AGENT_CONTROL_CAPABILITIES,
  ...AIDEN_REMOTE_AGENT_QUESTIONS_CAPABILITIES,
  ...AIDEN_REMOTE_AGENT_ACCEPTANCE_CAPABILITIES,
  ...AIDEN_REMOTE_AGENT_CUSTOM_CAPABILITIES,
  ...AIDEN_REMOTE_AGENT_USAGE_CAPABILITIES,
  ...AIDEN_REMOTE_AGENT_WATCHDOG_CAPABILITIES,
  ...AIDEN_REMOTE_AGENT_WORKFLOWS_CAPABILITIES,
  ...AIDEN_REMOTE_AGENT_WORKFLOW_RESUME_CAPABILITIES,
  ...AIDEN_REMOTE_INBOX_EVENTS_CAPABILITIES,
  ...AIDEN_REMOTE_RUN_PROMPT_SNAPSHOT_CAPABILITIES,
  ...AIDEN_REMOTE_APP_PROPOSALS_CAPABILITIES,
  ...AIDEN_REMOTE_PUSH_ALERTS_CAPABILITIES,
] as const;

export type AidenRemoteNegotiableCapability = (typeof AIDEN_REMOTE_NEGOTIABLE_CAPABILITIES)[number];

/**
 * Canonical phone/tablet negotiable vocabulary: the desktop negotiable list
 * without desktop-only grants and `agents:workflow-resume-v1`, which shipped
 * phones do not request yet. Mirrored in `contract.json` as
 * `phoneNegotiableCapabilities`; iOS and Android membership tests pin against
 * the shared fixture.
 */
export const AIDEN_REMOTE_PHONE_NEGOTIABLE_CAPABILITIES =
  AIDEN_REMOTE_NEGOTIABLE_CAPABILITIES.filter(
    (capability) =>
      capability !== "simulators:control" &&
      capability !== "host:events" &&
      capability !== "agents:workflow-resume-v1",
  );

/**
 * Every capability a paired device may hold (`bot:read`/`bot:write` are base
 * grants assigned at pairing, not post-pairing opt-ins).
 */
export const AIDEN_REMOTE_CAPABILITIES = [
  ...AIDEN_REMOTE_LEGACY_CAPABILITIES,
  ...AIDEN_REMOTE_BOT_CAPABILITIES,
  ...AIDEN_REMOTE_NEGOTIABLE_CAPABILITIES,
] as const;

export type AidenRemoteCapability = (typeof AIDEN_REMOTE_CAPABILITIES)[number];

export const AIDEN_REMOTE_CHAT_TASKS_FEATURE = "chat-tasks-v1" as const;

export const AIDEN_REMOTE_CHAT_AGENTS_FEATURE = "chat-agents-v1" as const;

export const AIDEN_REMOTE_PROGRESS_FEATURES = [
  AIDEN_REMOTE_CHAT_TASKS_FEATURE,
  AIDEN_REMOTE_CHAT_AGENTS_FEATURE,
] as const;

/**
 * Server feature token for the shared foreground admission endpoint
 * `POST /streams/{streamId}/inputs`. Advertised only while the host wires a
 * main-owned admission path; old servers omit it and clients must fall back
 * to the Stop-only busy composer.
 */
export const AIDEN_REMOTE_CHAT_RUN_INPUT_FEATURE = "chat-run-input-v1" as const;

/**
 * Server feature token for the pending-question surface
 * (`GET /streams/{streamId}/question`, `POST /questions/{promptId}/respond`,
 * and the `question_required` stream event). The host advertises it only while
 * a main-owned questionnaire path is wired, and it additionally requires the
 * device-declared `questions:respond` capability before the tool is offered on
 * that device's turns. Old servers omit it and clients must not render
 * question cards.
 */
export const AIDEN_REMOTE_CHAT_QUESTION_PROMPTS_FEATURE = "chat-question-prompts-v1" as const;

/**
 * Server feature token for the chat skill surface (`GET /chats/{chatId}/skills`
 * and the `skill` invocation field on `POST /chats/{chatId}/turns`). The host
 * advertises it only while a main-owned skill registry path is wired. Catalog
 * reads and invocation both additionally require the negotiated `skills:invoke`
 * grant; old servers omit the token and clients must not show the skill palette
 * or send a `skill` field.
 */
export const AIDEN_REMOTE_CHAT_SKILLS_FEATURE = "chat-skills-v1" as const;

/**
 * Server feature token for `POST /chats/{chatId}/agents/{agentId}/interrupt`,
 * the one delegated-agent control exposed to paired devices. The host
 * advertises it only while the main-owned subagent stop path is wired. The
 * route additionally requires `chat:write` plus the negotiated `agents:read`
 * grant (the device must already be able to see the agent it targets); old
 * servers omit the token and clients must keep the roster read-only.
 */
export const AIDEN_REMOTE_CHAT_AGENT_INTERRUPT_FEATURE = "chat-agent-interrupt-v1" as const;

/**
 * Server feature token for `GET /chats/{chatId}/messages?before=&limit=`, a
 * bounded (at most 1 MiB) window of a chat's newest messages with a truthful
 * `hasOlder` flag. `GET /chats/{chatId}` is unchanged for older clients.
 */
export const AIDEN_REMOTE_CHAT_MESSAGES_WINDOW_FEATURE = "chat-messages-window-v1" as const;

/**
 * Server feature token (contract revision 23): every messages window also
 * carries the chat's mutable metadata (`workspaceId`, `botId?`, `title`,
 * `providerId?`/`modelId?`, `createdAt`, `updatedAt`, `titlePending?`), so a
 * phone can refresh through windows alone and still learn renames and model
 * changes. Hosts without it serve message-only windows.
 */
export const AIDEN_REMOTE_CHAT_MESSAGES_WINDOW_METADATA_FEATURE =
  "chat-messages-window-metadata-v1" as const;

/** Server feature token for the `GET /host/events` host feed (`host:events`). */
export const AIDEN_REMOTE_HOST_EVENTS_FEATURE = "host-events-v1" as const;

/** Server feature token for the `/runs/{runId}/events` run streams (`runs:observe`). */
export const AIDEN_REMOTE_RUN_STREAMS_FEATURE = "run-streams-v1" as const;

/** Server feature token for the `/runs/{runId}/*` control routes (`runs:control`). */
export const AIDEN_REMOTE_RUN_CONTROL_FEATURE = "run-control-v1" as const;

/**
 * Server feature token for phone observation and control of runs started
 * elsewhere (desktop, scheduler), contract revision 24. Advertised
 * to phones only, and only while the host run registry is wired; it gates the
 * phone-scoped `runs:observe`/`runs:control` negotiation.
 */
export const AIDEN_REMOTE_PHONE_RUN_CONTROL_FEATURE = "phone-run-control-v1" as const;

/**
 * Server feature token for the phone simulator viewer (contract revision 26).
 * Advertised to `iphone`/`ipad` devices only, and only while this Mac has the
 * simulator feature; it gates negotiating `simulators:mobile`. It says nothing
 * about the owner's sharing consent, which `GET /simulators` reports.
 */
export const AIDEN_REMOTE_MOBILE_SIMULATORS_FEATURE = "mobile-simulators-v1" as const;

/**
 * Server feature token for unauthenticated desktop connection requests
 * (`/pairing/requests*`, contract revision 20). A requester without a
 * credential discovers support through `/health?detail=host` `pairingRequests`
 * instead.
 */
export const AIDEN_REMOTE_PAIRING_REQUESTS_FEATURE = "pairing-requests-v1" as const;

/**
 * Server feature token for `POST /chats/{chatId}/fork` and the `forkedFrom`
 * lineage on chats and list rows (contract revision 21).
 */
export const AIDEN_REMOTE_CHAT_FORK_FEATURE = "chat-fork-v1" as const;

/**
 * Server feature token for Fork with summary: the fork request's `summary`
 * and the `/chats/{chatId}/fork-summary/{retry,skip,cancel}` routes
 * (contract revision 21). Advertised only by a host that can summarize.
 */
export const AIDEN_REMOTE_CHAT_FORK_SUMMARY_FEATURE = "chat-fork-summary-v1" as const;

/**
 * Server feature token for inline visuals on chat messages (contract revision
 * 28): each message's `visuals` list, with a snapshot image attachment and
 * fallback text for clients that cannot draw the visual itself.
 */
export const AIDEN_REMOTE_CHAT_VISUALS_FEATURE = "chat-visuals-v1" as const;

/**
 * Server feature token for the phone visual viewer (contract revision 35):
 * `GET /chats/{chatId}/visuals/{visualId}/document` serves any visual a
 * message projects as one self-contained HTML document. Announced only when
 * the host ships its viewer bundle; visual entries gain no new key.
 */
export const AIDEN_REMOTE_CHAT_VISUAL_VIEWER_FEATURE = "chat-visual-viewer-v1" as const;

/**
 * Server feature token for browser recordings (contract revision 46):
 * `GET /chats/{chatId}/recordings/{recordingId}` serves a video the agent
 * recorded of a browser tab, for a chat whose timeline names it. Announced
 * only while the route is wired.
 */
export const AIDEN_REMOTE_CHAT_BROWSER_RECORDINGS_FEATURE = "chat-browser-recordings-v1" as const;

/**
 * Server feature token for `GET /chats/{chatId}/context` (contract revision
 * 41): the host's next-request context pressure for one workspace chat.
 * Announced to paired desktops only, while the host wires the projection.
 */
export const AIDEN_REMOTE_CHAT_CONTEXT_PRESSURE_FEATURE = "chat-context-pressure-v1" as const;

export const AIDEN_REMOTE_SSE_HEARTBEAT_MS = 15_000;

/** Host platforms published by the opt-in `GET /health?detail=host` descriptor. */
export const AIDEN_REMOTE_HOST_PLATFORMS = ["mac", "linux", "windows"] as const;

export type AidenRemoteHostPlatform = (typeof AIDEN_REMOTE_HOST_PLATFORMS)[number];

export function aidenRemoteHostPlatform(
  platform: NodeJS.Platform,
): AidenRemoteHostPlatform | undefined {
  if (platform === "darwin") return "mac";
  if (platform === "linux") return "linux";
  if (platform === "win32") return "windows";
  return undefined;
}

export const AIDEN_REMOTE_RUN_STATES = [
  "working",
  "needs_approval",
  "needs_input",
  "done",
  "failed",
  "cancelled",
] as const;

export type AidenRemoteRunState = (typeof AIDEN_REMOTE_RUN_STATES)[number];

export const AIDEN_REMOTE_RUN_INPUT_MODES = ["steer", "queue"] as const;

export type AidenRemoteRunInputMode = ChatRunInputMode;

export const AIDEN_REMOTE_RUN_INPUT_MAX_TEXT = 200_000;

export const AIDEN_REMOTE_EVENT_TYPES = [
  "snapshot",
  "status",
  "text_delta",
  "reasoning_delta",
  "tool_started",
  "tool_finished",
  "timeline",
  "approval_required",
  "question_required",
  "task_update",
  "agents_update",
  "app_controls_changed",
  "done",
  "error",
  "cancelled",
  "heartbeat",
] as const;

export type AidenRemoteEventType = (typeof AIDEN_REMOTE_EVENT_TYPES)[number];

export const AIDEN_REMOTE_ERROR_CODES = [
  "invalid_request",
  "payload_too_large",
  "rate_limited",
  "authentication_required",
  "credential_revoked",
  "capability_denied",
  "pairing_closed",
  "pairing_expired",
  "pairing_already_used",
  "server_identity_changed",
  "not_found",
  "already_exists",
  "revision_conflict",
  "idempotency_conflict",
  "idempotency_capacity",
  "idempotency_in_flight",
  "bot_archived",
  "workspace_unavailable",
  "workspace_changing",
  "permission_confirmation_required",
  "handle_invalid",
  "handle_expired",
  "handle_wrong_device",
  "root_policy_changed",
  "filesystem_identity_changed",
  "path_outside_root",
  "handle_capacity",
  "turn_already_active",
  "stream_gone",
  "run_gone",
  "approval_already_resolved",
  "approval_resolved",
  "approval_expired",
  "question_already_resolved",
  "question_expired",
  "skill_unavailable",
  "operation_in_progress",
  "operation_stale",
  "git_capability_denied",
  "schedule_disabled",
  "schedule_run_in_progress",
  "server_interrupted",
  "internal_error",
  // Contract revision 27.
  "memory_entry_not_found",
  "memory_over_budget",
  "memory_blocked",
  "routine_proposal_not_found",
  // Contract revision 37. `bot_paused` reaches only `bot:handoffs` devices;
  // `handoff_expired` only answers `bot:handoffs` routes.
  "bot_paused",
  "handoff_expired",
  "access_request_expired",
  "push_not_enabled",
  "plan_expired",
] as const;

export type AidenRemoteErrorCode = (typeof AIDEN_REMOTE_ERROR_CODES)[number];

export interface AidenRemoteErrorEnvelope {
  error: {
    code: AidenRemoteErrorCode;
    message: string;
    requestId: string;
    retryable: boolean;
    details?: {
      currentRevision?: string;
      retryAfterSeconds?: number;
      chatId?: string;
      minimumClientVersion?: string;
      limit?: number;
      field?: string;
      /** The winning decision on `approval_resolved` (run control only). */
      decision?: AidenRemoteResolvedApprovalDecision;
      /** The winning outcome on a run-control `question_already_resolved`. */
      outcome?: AidenRemoteResolvedQuestionOutcome;
      /** When the winning resolution was committed, on either of the above. */
      resolvedAt?: string;
      /**
       * Revision 64, only to a device holding `chat:continue-in-new-chat`: which
       * folder is gone on a turn's `workspace_unavailable`. Never a path.
       */
      reason?: AidenRemoteWorkspaceUnavailableReason;
      /** Revision 64: whether `POST /chats/{chatId}/fork` with `continueIn` can continue this chat. */
      canContinueInNewChat?: boolean;
    };
  };
}

/** Which folder a turn's `workspace_unavailable` found missing. */
export const AIDEN_REMOTE_WORKSPACE_UNAVAILABLE_REASONS = [
  "folder_missing",
  "worktree_missing",
] as const;

export type AidenRemoteWorkspaceUnavailableReason =
  (typeof AIDEN_REMOTE_WORKSPACE_UNAVAILABLE_REASONS)[number];

export type AidenRemoteResolvedApprovalDecision = "allow" | "deny" | "expired" | "cancelled";

export type AidenRemoteResolvedQuestionOutcome = "answered" | "expired" | "cancelled";

export type AidenRemoteConnectCardStatus = "pending" | "connected" | "dismissed";

/** Optional host-freeze summary reported on reconnect after a noticeable main-process stall. */
export interface AidenRemoteEventLoopStall {
  detectedAt: string;
  durationMs: number;
  loadAverage?: number;
  cpuCount: number;
}

/** Parse and validate an optional `lastEventLoopStall` payload; returns `undefined` if malformed. */
export function parseAidenRemoteEventLoopStall(
  value: unknown,
): AidenRemoteEventLoopStall | undefined {
  if (!value || typeof value !== "object" || Array.isArray(value)) return undefined;
  const candidate = value as Record<string, unknown>;
  if (
    typeof candidate.detectedAt !== "string" ||
    candidate.detectedAt.length === 0 ||
    candidate.detectedAt.length > 64 ||
    !Number.isFinite(Date.parse(candidate.detectedAt))
  ) {
    return undefined;
  }
  if (
    typeof candidate.durationMs !== "number" ||
    !Number.isFinite(candidate.durationMs) ||
    candidate.durationMs <= 0
  ) {
    return undefined;
  }
  if (
    typeof candidate.cpuCount !== "number" ||
    !Number.isInteger(candidate.cpuCount) ||
    candidate.cpuCount <= 0
  ) {
    return undefined;
  }
  let loadAverage: number | undefined;
  if (candidate.loadAverage !== undefined) {
    if (
      typeof candidate.loadAverage !== "number" ||
      !Number.isFinite(candidate.loadAverage) ||
      candidate.loadAverage <= 0
    ) {
      return undefined;
    }
    loadAverage = candidate.loadAverage;
  }
  return {
    detectedAt: candidate.detectedAt,
    durationMs: Math.round(candidate.durationMs),
    ...(loadAverage === undefined ? {} : { loadAverage }),
    cpuCount: candidate.cpuCount,
  };
}

/** `GET /health?detail=host`: non-secret host identity for desktop controllers. */
export interface AidenRemoteHostHealth {
  ok: true;
  protocolVersion: typeof AIDEN_REMOTE_PROTOCOL_VERSION;
  instanceId: string;
  displayName: string;
  platform?: AidenRemoteHostPlatform;
  contractRevision: number;
  pairingRequests: boolean;
  lastEventLoopStall?: AidenRemoteEventLoopStall;
}

export { AIDEN_REMOTE_FORBIDDEN_WIRE_KEYS };

const AIDEN_REMOTE_PRIVATE_CHILD_PROJECTION_BASES = [
  "children",
  "subagents",
  "subagent",
  "child",
] as const;

const AIDEN_REMOTE_PRIVATE_CHILD_PROJECTION_PARTS = [
  // Keep these normalized words aligned with every property in
  // SubagentMessageReferenceV1, SubagentMessageReferenceItemV1, and
  // SubagentRunSnapshotV1/V2. Segmentation below also covers compounds such
  // as `childParentRunId` and `subagentProjectionNotices`.
  "lifecycles",
  "histories",
  "snapshots",
  "messages",
  "controls",
  "projections",
  "generations",
  "workspaces",
  "milestones",
  "transcripts",
  "transcript",
  "sessions",
  "session",
  "interrupted",
  "completed",
  "authority",
  "projection",
  "generation",
  "workspace",
  "terminal",
  "execution",
  "warnings",
  "finished",
  "updated",
  "started",
  "lifecycle",
  "history",
  "snapshot",
  "message",
  "counts",
  "states",
  "results",
  "reports",
  "subagents",
  "children",
  "milestone",
  "notices",
  "activities",
  "activity",
  "markdown",
  "context",
  "revision",
  "version",
  "latest",
  "timed",
  "failed",
  "parent",
  "retry",
  "models",
  "turns",
  "tools",
  "tokens",
  "items",
  "count",
  "state",
  "control",
  "result",
  "report",
  "subagent",
  "child",
  "notice",
  "warning",
  "preview",
  "model",
  "group",
  "label",
  "role",
  "depth",
  "text",
  "error",
  "total",
  "item",
  "turn",
  "tool",
  "token",
  "tasks",
  "runs",
  "task",
  "run",
  "chat",
  "at",
  "out",
  "of",
  "ids",
  "id",
] as const;

export function isPrivateChildProjectionKey(key: string): boolean {
  const normalized = normalizePrivateWireKey(key);
  // A subagent run is never a public mobile resource. Reject all of its
  // obvious flattened variants without turning generic "agent" substrings
  // into a privacy signal.
  if (normalized.startsWith("subagentrun")) return true;
  for (const base of AIDEN_REMOTE_PRIVATE_CHILD_PROJECTION_BASES) {
    if (normalized === base) return true;
    if (!normalized.startsWith(base)) continue;
    const remainder = normalized.slice(base.length);
    const reachable = new Set([0]);
    for (let offset = 0; offset < remainder.length; offset += 1) {
      if (!reachable.has(offset)) continue;
      for (const part of AIDEN_REMOTE_PRIVATE_CHILD_PROJECTION_PARTS) {
        if (remainder.startsWith(part, offset)) {
          reachable.add(offset + part.length);
        }
      }
    }
    if (reachable.has(remainder.length)) return true;
  }
  return false;
}

export function walkJsonEntries(
  value: unknown,
  visit: (key: string, path: readonly string[]) => void,
  path: readonly string[] = [],
): void {
  if (Array.isArray(value)) {
    for (const entry of value) walkJsonEntries(entry, visit, [...path, "[]"]);
    return;
  }
  if (!isRecord(value)) return;
  for (const [key, child] of Object.entries(value)) {
    const childPath = [...path, key];
    visit(key, childPath);
    walkJsonEntries(child, visit, childPath);
  }
}

export function assertNoPrivateChildProjectionFields(value: unknown, label: string): void {
  walkJsonEntries(value, (key, childPath) => {
    if (isPrivateChildProjectionKey(key)) {
      throw new Error(`${label} contains private child field ${childPath.join(".")}.`);
    }
  });
}

function assertAidenRemoteJsonValue(value: unknown, location: string): void {
  let objectKeyCount = 0;
  const activeObjects = new WeakSet<object>();

  function fail(message: string): never {
    throw new Error(`Invalid Aiden Remote JSON value at ${location}: ${message}`);
  }

  function visit(current: unknown, depth: number, currentLocation: string): void {
    if (depth > AIDEN_REMOTE_MAX_JSON_NESTING_DEPTH) {
      fail(`maximum nesting depth is ${AIDEN_REMOTE_MAX_JSON_NESTING_DEPTH}.`);
    }
    if (current === null) return;
    if (typeof current === "string") {
      if (!isValidJsonString(current)) fail("strings must not contain unpaired UTF-16 surrogates.");
      return;
    }
    if (typeof current === "boolean") return;
    if (typeof current === "number") {
      if (!Number.isFinite(current)) fail("numbers must be finite.");
      return;
    }
    if (typeof current !== "object") {
      fail("value must be a JSON-compatible primitive, array, or plain object.");
    }

    if (activeObjects.has(current)) fail("cycles are not supported.");
    activeObjects.add(current);

    try {
      if (Array.isArray(current)) {
        const ownKeys = Reflect.ownKeys(current);
        const arrayIndexes = new Set<number>();
        for (const ownKey of ownKeys) {
          if (ownKey === "length") {
            const descriptor = Object.getOwnPropertyDescriptor(current, ownKey);
            if (
              !descriptor ||
              descriptor.enumerable ||
              !Object.prototype.hasOwnProperty.call(descriptor, "value") ||
              descriptor.value !== current.length
            ) {
              fail("arrays must have the standard length property.");
            }
            continue;
          }
          if (typeof ownKey !== "string") fail("symbol array properties are not supported.");
          const descriptor = Object.getOwnPropertyDescriptor(current, ownKey);
          const index = Number(ownKey);
          if (
            !descriptor ||
            !descriptor.enumerable ||
            !Object.prototype.hasOwnProperty.call(descriptor, "value") ||
            !Number.isSafeInteger(index) ||
            index < 0 ||
            index >= current.length ||
            String(index) !== ownKey ||
            arrayIndexes.has(index)
          ) {
            fail("arrays must contain only dense numeric JSON elements.");
          }
          arrayIndexes.add(index);
        }
        if (arrayIndexes.size !== current.length) {
          fail("arrays must contain only dense numeric JSON elements.");
        }
        for (let index = 0; index < current.length; index += 1) {
          visit(current[index], depth + 1, `${currentLocation}[${index}]`);
        }
        return;
      }

      const prototype = Object.getPrototypeOf(current);
      if (prototype !== Object.prototype && prototype !== null) {
        fail("objects must use the plain JSON object prototype.");
      }
      const ownKeys = Reflect.ownKeys(current);
      const objectEntries: Array<[string, unknown]> = [];
      for (const ownKey of ownKeys) {
        if (typeof ownKey !== "string") fail("symbol object properties are not supported.");
        const descriptor = Object.getOwnPropertyDescriptor(current, ownKey);
        if (
          !descriptor ||
          !descriptor.enumerable ||
          !Object.prototype.hasOwnProperty.call(descriptor, "value")
        ) {
          fail(`object property ${ownKey} must be an enumerable data property.`);
        }
        if (!isValidJsonString(ownKey))
          fail("object keys must not contain unpaired UTF-16 surrogates.");
        if (AIDEN_REMOTE_FORBIDDEN_WIRE_KEYS.has(ownKey)) {
          throw new Error(`Forbidden Aiden Remote wire key ${ownKey} at ${currentLocation}.`);
        }
        objectKeyCount += 1;
        if (objectKeyCount > AIDEN_REMOTE_MAX_JSON_OBJECT_KEYS) {
          fail(`maximum object-key count is ${AIDEN_REMOTE_MAX_JSON_OBJECT_KEYS}.`);
        }
        objectEntries.push([ownKey, descriptor.value]);
      }
      for (const [key, child] of objectEntries) {
        visit(child, depth + 1, `${currentLocation}.${key}`);
      }
    } finally {
      activeObjects.delete(current);
    }
  }

  visit(value, 0, location);
}

export function requiredString(
  record: Record<string, unknown>,
  key: string,
  allowEmpty = false,
): string {
  const value = record[key];
  if (typeof value !== "string" || (!allowEmpty && value.length === 0)) {
    throw new Error(
      `Aiden Remote fixture field ${key} must be a ${allowEmpty ? "" : "non-empty "}string.`,
    );
  }
  return value;
}

export function requiredInteger(record: Record<string, unknown>, key: string): number {
  const value = record[key];
  if (!Number.isSafeInteger(value)) {
    throw new Error(`Aiden Remote fixture field ${key} must be a safe integer.`);
  }
  return value as number;
}

export function parseCapabilityList(value: unknown, label: string): AidenRemoteCapability[] {
  if (!Array.isArray(value) || value.length > AIDEN_REMOTE_CAPABILITIES.length) {
    throw new Error(`${label} capabilities must be an array.`);
  }
  const capabilities = value.map((entry) => {
    if (
      typeof entry !== "string" ||
      !(AIDEN_REMOTE_CAPABILITIES as readonly string[]).includes(entry)
    ) {
      throw new Error(`Unknown ${label} capability ${String(entry)}.`);
    }
    return entry as AidenRemoteCapability;
  });
  if (new Set(capabilities).size !== capabilities.length) {
    throw new Error(`${label} capabilities must be unique.`);
  }
  if (capabilities.includes("bot:write") && !capabilities.includes("bot:read")) {
    throw new Error(`${label} bot:write capability requires bot:read.`);
  }
  return capabilities;
}

export function characterLength(value: string): number {
  let length = 0;
  for (const _character of value) length += 1;
  return length;
}

export function assertNoForbiddenWireKeys(value: unknown, location = "fixture"): void {
  assertAidenRemoteJsonValue(value, location);
}

export const EVENT_PAYLOAD_KEYS: Record<AidenRemoteEventType, readonly string[]> = {
  snapshot: ["chatId", "turnId", "nextSequence"],
  status: ["state"],
  text_delta: ["text"],
  reasoning_delta: ["text"],
  tool_started: ["toolId", "name"],
  tool_finished: ["toolId", "status"],
  timeline: ["timeline"],
  approval_required: ["approvalId", "summary", "expiresAt"],
  question_required: ["promptId", "questions", "expiresAt"],
  task_update: [],
  agents_update: [],
  app_controls_changed: ["revision"],
  done: ["messageId"],
  error: ["code", "message"],
  cancelled: ["source"],
  heartbeat: [],
};

export const TERMINAL_EVENT_TYPES = new Set<AidenRemoteEventType>(["done", "error", "cancelled"]);

export function assertExactKeys(
  record: Record<string, unknown>,
  allowed: readonly string[],
  label: string,
): void {
  if (!hasExactKeys(record, [], allowed)) {
    const key = Object.keys(record).find((candidate) => !allowed.includes(candidate))!;
    throw new Error(`${label} contains unsupported field ${key}.`);
  }
}

export function assertBoundedString(
  record: Record<string, unknown>,
  key: string,
  maxLength: number,
  allowEmpty = false,
): string {
  const value = requiredString(record, key, allowEmpty);
  if (characterLength(value) > maxLength)
    throw new Error(`Aiden Remote field ${key} exceeds ${maxLength} characters.`);
  return value;
}

function parseStrictRfc3339Parts(
  value: string,
  label: string,
): { epochSecond: number; fractionDigits: string; milliseconds: number } {
  const match =
    /^(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2}):(\d{2})(\.\d+)?(Z|[+-]\d{2}:\d{2})$/u.exec(value);
  if (!match) throw new Error(`${label} must be a strict RFC 3339 date-time.`);

  const year = Number(match[1]);
  const month = Number(match[2]);
  const day = Number(match[3]);
  const hour = Number(match[4]);
  const minute = Number(match[5]);
  const second = Number(match[6]);
  const fraction = match[7] ?? "";
  const offset = match[8]!;
  const leapYear = year % 4 === 0 && (year % 100 !== 0 || year % 400 === 0);
  const daysInMonth = [31, leapYear ? 29 : 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31][month - 1];
  if (
    !Number.isInteger(daysInMonth) ||
    day < 1 ||
    day > daysInMonth ||
    hour > 23 ||
    minute > 59 ||
    second > 59
  ) {
    throw new Error(`${label} must be a valid strict RFC 3339 date-time.`);
  }

  const offsetHours = offset === "Z" ? 0 : Number(offset.slice(1, 3));
  const offsetMinutes = offset === "Z" ? 0 : Number(offset.slice(4, 6));
  if (offsetHours > 23 || offsetMinutes > 59) {
    throw new Error(`${label} must have a valid RFC 3339 UTC offset.`);
  }
  const fractionDigits = fraction.slice(1);
  const millisecondsWithinSecond = Number(fractionDigits.padEnd(3, "0").slice(0, 3) || "0");
  const date = new Date(Date.UTC(2000, month - 1, day, hour, minute, second, 0));
  date.setUTCFullYear(year);
  const signedOffsetMinutes =
    offset === "Z" ? 0 : (offset[0] === "+" ? 1 : -1) * (offsetHours * 60 + offsetMinutes);
  const wholeSecondMilliseconds = date.getTime() - signedOffsetMinutes * 60_000;
  return {
    epochSecond: wholeSecondMilliseconds / 1_000,
    fractionDigits,
    milliseconds: wholeSecondMilliseconds + millisecondsWithinSecond,
  };
}

export function parseStrictRfc3339(value: string, label: string): number {
  return parseStrictRfc3339Parts(value, label).milliseconds;
}

export function compareStrictRfc3339(
  left: string,
  leftLabel: string,
  right: string,
  rightLabel: string,
): number {
  const leftValue = parseStrictRfc3339Parts(left, leftLabel);
  const rightValue = parseStrictRfc3339Parts(right, rightLabel);
  if (leftValue.epochSecond !== rightValue.epochSecond) {
    return leftValue.epochSecond < rightValue.epochSecond ? -1 : 1;
  }
  const fractionLength = Math.max(
    leftValue.fractionDigits.length,
    rightValue.fractionDigits.length,
  );
  const leftFraction = leftValue.fractionDigits.padEnd(fractionLength, "0");
  const rightFraction = rightValue.fractionDigits.padEnd(fractionLength, "0");
  return leftFraction < rightFraction ? -1 : leftFraction > rightFraction ? 1 : 0;
}

export const AIDEN_REMOTE_BOT_ID = /^[A-Za-z0-9._:-]+$/u;

export function hasOwn(record: Record<string, unknown>, key: string): boolean {
  return Object.prototype.hasOwnProperty.call(record, key);
}

export function boundedText(
  value: unknown,
  label: string,
  maximum: number,
  allowEmpty = false,
): string {
  if (
    typeof value !== "string" ||
    (!allowEmpty && value.length === 0) ||
    !isValidJsonString(value) ||
    characterLength(value) > maximum
  ) {
    throw new Error(`${label} must be ${allowEmpty ? "at most" : "1–"} ${maximum} characters.`);
  }
  return value;
}

export function optionalBoundedText(
  record: Record<string, unknown>,
  key: string,
  label: string,
  maximum: number,
  allowEmpty = false,
): string | undefined {
  if (!hasOwn(record, key)) return undefined;
  return boundedText(record[key], label, maximum, allowEmpty);
}

export function boundedRevision(value: unknown, label: string): string {
  return boundedText(value, label, 128);
}

export function boundedOpaqueSelectionId(value: unknown, label: string): string {
  const id = boundedText(value, label, 128);
  if (!AIDEN_REMOTE_BOT_ID.test(id)) {
    throw new Error(`${label} must be a path-safe opaque identifier.`);
  }
  return id;
}

export function enumMember<const Values extends readonly string[]>(
  value: unknown,
  values: Values,
  label: string,
): Values[number] {
  if (typeof value !== "string" || !(values as readonly string[]).includes(value)) {
    throw new Error(`${label} is invalid.`);
  }
  return value as Values[number];
}

export function requiredBooleanValue(value: unknown, label: string): boolean {
  if (typeof value !== "boolean") throw new Error(`${label} must be boolean.`);
  return value;
}

export function boundedIntegerValue(
  value: unknown,
  label: string,
  minimum: number,
  maximum: number,
): number {
  if (!Number.isSafeInteger(value) || Number(value) < minimum || Number(value) > maximum) {
    throw new Error(`${label} must be an integer from ${minimum} through ${maximum}.`);
  }
  return Number(value);
}

export function dateTimeValue(value: unknown, label: string): string {
  const timestamp = boundedText(value, label, 80);
  parseStrictRfc3339(timestamp, label);
  return timestamp;
}

export const REMOTE_SAFE_ID = /^[A-Za-z0-9._:-]{1,128}$/u;

/** The host's bucket and sort time, or nothing when either is missing or unusable. */
export function inboxPlacementFields(
  value: Record<string, unknown>,
  label: string,
): Required<Pick<AidenRemoteChatSummaryProjection, "inboxBucket" | "inboxSortAt">> | undefined {
  if (!isInboxBucket(value.inboxBucket) || !hasOwn(value, "inboxSortAt")) return undefined;
  try {
    return {
      inboxBucket: value.inboxBucket,
      inboxSortAt: dateTimeValue(value.inboxSortAt, `${label} inboxSortAt`),
    };
  } catch {
    return undefined;
  }
}

export function assertUniqueOptionIds(options: readonly { id: string }[], label: string): void {
  if (new Set(options.map((option) => option.id)).size !== options.length) {
    throw new Error(`${label} ids must be unique.`);
  }
}

export function parseBoundedUniqueIds(
  value: unknown,
  label: string,
  maximum: number,
  itemMaximum = 128,
): string[] {
  if (!Array.isArray(value) || value.length > maximum) {
    throw new Error(`${label} must contain at most ${maximum} entries.`);
  }
  const ids = value.map((entry) => {
    const id = boundedText(entry, `${label} item`, itemMaximum);
    if (!AIDEN_REMOTE_BOT_ID.test(id)) {
      throw new Error(`${label} items must be path-safe opaque identifiers.`);
    }
    return id;
  });
  if (new Set(ids).size !== ids.length) throw new Error(`${label} must be unique.`);
  return ids;
}

const AIDEN_REMOTE_PROGRESS_IDENTIFIER = /^[A-Za-z0-9._:-]+$/u;

export function progressIdentifier(
  record: Record<string, unknown>,
  key: string,
  label: string,
  maximum = AIDEN_REMOTE_MAX_IDENTIFIER_LENGTH,
): string {
  const value = assertBoundedString(record, key, maximum);
  if (!AIDEN_REMOTE_PROGRESS_IDENTIFIER.test(value)) {
    throw new Error(`${label} ${key} must use the safe identifier grammar.`);
  }
  return value;
}

export function nonNegativeIntegerField(
  record: Record<string, unknown>,
  key: string,
  label: string,
): number {
  const value = requiredInteger(record, key);
  if (value < 0) throw new Error(`${label} ${key} must be a non-negative integer.`);
  return value;
}

export function progressTimestamp(
  record: Record<string, unknown>,
  key: string,
  label: string,
): string {
  const value = requiredString(record, key);
  parseStrictRfc3339(value, `${label} ${key}`);
  return value;
}

export function uniqueBoundedStrings<Kind extends string>(
  record: Record<string, unknown>,
  key: string,
  values: readonly Kind[],
  maximum: number,
  label: string,
): Kind[] | undefined {
  if (!hasOwn(record, key)) return undefined;
  const entries = record[key];
  if (
    !Array.isArray(entries) ||
    entries.length > maximum ||
    new Set(entries).size !== entries.length ||
    entries.some(
      (entry) => typeof entry !== "string" || !(values as readonly string[]).includes(entry),
    )
  ) {
    throw new Error(`${label} ${key} must be a bounded list of unique known values.`);
  }
  return entries as Kind[];
}

/**
 * Public invocable-skill contract (version 1). Entries are the same bounded,
 * renderer-safe `SkillCatalogEntry` projection the desktop slash palette
 * consumes: an opaque invocation lease plus safe display metadata — never skill
 * paths, instructions, fingerprints, or registry internals. A lease is
 * workspace- and registry-revision-bound and may only be redeemed on the turn
 * route by a device holding `skills:invoke`.
 */
export const AIDEN_REMOTE_SKILL_SOURCES = ["builtin", "configured", "workspace", "global"] as const;

export type AidenRemoteSkillSource = (typeof AIDEN_REMOTE_SKILL_SOURCES)[number];

export const AIDEN_REMOTE_SKILL_MAX_ENTRIES = 500;

export const AIDEN_REMOTE_SKILL_INVOCATION_ID_MAX_LENGTH = 64;

export const AIDEN_REMOTE_SKILL_NAME_MAX_LENGTH = 80;

export const AIDEN_REMOTE_SKILL_DESCRIPTION_MAX_LENGTH = 240;

export const AIDEN_REMOTE_SKILL_UNAVAILABLE_REASON_MAX_LENGTH = 160;

export interface AidenRemoteSkillCatalogEntry {
  invocationId: string;
  name: string;
  description: string;
  source: AidenRemoteSkillSource;
  available: boolean;
  unavailableReason?: string;
}

export interface AidenRemoteSkillCatalog {
  skills: AidenRemoteSkillCatalogEntry[];
}

export function parseAidenRemoteSkillCatalogEntry(
  value: unknown,
  label = "Skill catalog entry",
): AidenRemoteSkillCatalogEntry {
  if (!isRecord(value)) throw new Error(`${label} must be an object.`);
  assertExactKeys(
    value,
    ["invocationId", "name", "description", "source", "available", "unavailableReason"],
    label,
  );
  const invocationId = assertBoundedString(
    value,
    "invocationId",
    AIDEN_REMOTE_SKILL_INVOCATION_ID_MAX_LENGTH,
  );
  const name = assertBoundedString(value, "name", AIDEN_REMOTE_SKILL_NAME_MAX_LENGTH);
  // A skill with no description frontmatter legitimately projects "".
  const description = assertBoundedString(
    value,
    "description",
    AIDEN_REMOTE_SKILL_DESCRIPTION_MAX_LENGTH,
    true,
  );
  const source = enumMember(value.source, AIDEN_REMOTE_SKILL_SOURCES, `${label} source`);
  if (typeof value.available !== "boolean") {
    throw new Error(`${label} available must be a boolean.`);
  }
  const unavailableReason = hasOwn(value, "unavailableReason")
    ? assertBoundedString(
        value,
        "unavailableReason",
        AIDEN_REMOTE_SKILL_UNAVAILABLE_REASON_MAX_LENGTH,
      )
    : undefined;
  if (value.available && unavailableReason !== undefined) {
    throw new Error(`${label} unavailableReason is only valid when unavailable.`);
  }
  if (!value.available && unavailableReason === undefined) {
    throw new Error(`${label} unavailableReason is required when unavailable.`);
  }
  return {
    invocationId,
    name,
    description,
    source,
    available: value.available,
    ...(unavailableReason !== undefined ? { unavailableReason } : {}),
  };
}

export function parseAidenRemoteSkillCatalog(
  value: unknown,
  label = "Skill catalog",
): AidenRemoteSkillCatalog {
  if (!isRecord(value)) throw new Error(`${label} must be an object.`);
  assertExactKeys(value, ["skills"], label);
  if (!Array.isArray(value.skills) || value.skills.length > AIDEN_REMOTE_SKILL_MAX_ENTRIES) {
    throw new Error(`${label} skills must be a bounded array.`);
  }
  const skills = value.skills.map((entry) => parseAidenRemoteSkillCatalogEntry(entry, label));
  const invocationIds = new Set(skills.map((entry) => entry.invocationId));
  if (invocationIds.size !== skills.length) {
    throw new Error(`${label} invocationIds must be unique.`);
  }
  return { skills };
}

/**
 * Contract revision 41 (`chat-context-pressure-v1`): the only fields of the
 * host's next-request context projection that cross the wire. The host's
 * `breakdown`, `promptCache` and provider-anchor detail stay on the Mac.
 */
export const AIDEN_REMOTE_CONTEXT_PRESSURE_FIELDS = [
  "contextTokens",
  "contextWindow",
  "inputBudgetTokens",
  "reservedTokens",
  "percentOfWindow",
  "percentOfUsableInput",
  "shouldCompact",
  "messageTokens",
  "staticTokens",
  "source",
  "computedAt",
] as const;

/** The JSON safe-integer bound: an epoch-ms `computedAt` and every count fit, an overflowed figure does not. */
export const AIDEN_REMOTE_CONTEXT_PRESSURE_MAX_VALUE = Number.MAX_SAFE_INTEGER;

export interface AidenRemotePendingQuestion {
  promptId: string;
  streamId: string;
  chatId: string;
  toolCallId: string;
  questions: AskUserQuestionV1[];
  expiresAt: string;
}

export type AidenRemoteQuestionAnswer = AskUserQuestionAnswerV1;

export interface AidenRemoteQuestionRespondRequest {
  cancelled: boolean;
  answers: AidenRemoteQuestionAnswer[];
}

export interface AidenRemoteQuestionRespondResponse {
  promptId: string;
  resolvedAt: string;
}

export function parseAidenRemotePendingQuestion(value: unknown): AidenRemotePendingQuestion {
  if (!isRecord(value)) {
    throw new Error("Pending question must be an object.");
  }
  assertExactKeys(
    value,
    ["promptId", "streamId", "chatId", "toolCallId", "questions", "expiresAt"],
    "Pending question",
  );
  const promptId = boundedText(value.promptId, "Pending question promptId", 128);
  const streamId = boundedText(value.streamId, "Pending question streamId", 128);
  const chatId = boundedText(value.chatId, "Pending question chatId", 128);
  const toolCallId = boundedText(value.toolCallId, "Pending question toolCallId", 128);
  const questions = parseAskUserQuestions(value.questions);
  if (!questions) throw new Error("Pending question questions are invalid.");
  const expiresAt = requiredString(value, "expiresAt");
  parseStrictRfc3339(expiresAt, "Pending question expiry");
  return { promptId, streamId, chatId, toolCallId, questions, expiresAt };
}

function parseQuestionAnswer(value: unknown): AidenRemoteQuestionAnswer {
  if (!isRecord(value)) {
    throw new Error("Question answer must be an object.");
  }
  if (!Number.isSafeInteger(value.questionIndex) || (value.questionIndex as number) < 0) {
    throw new Error("Question answer questionIndex must be a non-negative integer.");
  }
  const questionIndex = value.questionIndex as number;
  if (value.kind === "option" || value.kind === "custom") {
    assertExactKeys(value, ["questionIndex", "kind", "answer"], "Question answer");
    const answer = boundedText(
      value.answer,
      "Question answer text",
      value.kind === "custom" ? ASK_USER_MAX_CUSTOM_ANSWER_LENGTH : ASK_USER_MAX_LABEL_LENGTH,
    );
    return { questionIndex, kind: value.kind, answer };
  }
  if (value.kind === "multi") {
    assertExactKeys(value, ["questionIndex", "kind", "selected"], "Question answer");
    if (
      !Array.isArray(value.selected) ||
      value.selected.length < 1 ||
      value.selected.length > ASK_USER_MAX_OPTIONS ||
      new Set(value.selected).size !== value.selected.length
    ) {
      throw new Error("Question answer selected must list unique options.");
    }
    const selected = value.selected.map((entry) =>
      boundedText(entry, "Question answer selected option", ASK_USER_MAX_LABEL_LENGTH),
    );
    return { questionIndex, kind: "multi", selected };
  }
  throw new Error("Question answer kind is invalid.");
}

/**
 * Validate the structural request shape only. Answer semantics (question index
 * range, option membership, multi-select rules) are validated against the
 * stored prompt before the questionnaire is settled.
 */
export function parseAidenRemoteQuestionRespondRequest(
  value: unknown,
): AidenRemoteQuestionRespondRequest {
  if (!isRecord(value)) {
    throw new Error("Question respond request must be an object.");
  }
  assertExactKeys(value, ["cancelled", "answers"], "Question respond request");
  if (typeof value.cancelled !== "boolean") {
    throw new Error("Question respond request cancelled must be boolean.");
  }
  if (!Array.isArray(value.answers) || value.answers.length > ASK_USER_MAX_QUESTIONS) {
    throw new Error("Question respond request answers are invalid.");
  }
  return {
    cancelled: value.cancelled,
    answers: value.answers.map(parseQuestionAnswer),
  };
}

export function parseAidenRemoteQuestionRespondResponse(
  value: unknown,
): AidenRemoteQuestionRespondResponse {
  if (!isRecord(value)) {
    throw new Error("Question respond response must be an object.");
  }
  assertExactKeys(value, ["promptId", "resolvedAt"], "Question respond response");
  const promptId = boundedText(value.promptId, "Question respond promptId", 128);
  const resolvedAt = requiredString(value, "resolvedAt");
  parseStrictRfc3339(resolvedAt, "Question respond resolvedAt");
  return { promptId, resolvedAt };
}

export function assertBase64Url32(value: string, label: string): void {
  if (!/^[A-Za-z0-9_-]{43}$/.test(value) || Buffer.from(value, "base64url").length !== 32) {
    throw new Error(`${label} must encode exactly 32 random bytes as unpadded base64url.`);
  }
}

function isCanonicalAidenIPv4(value: string): boolean {
  const octets = value.split(".");
  return (
    octets.length === 4 &&
    octets.every((octet) => {
      if (!/^(?:0|[1-9][0-9]{0,2})$/u.test(octet)) return false;
      const number = Number(octet);
      return number >= 0 && number <= 255;
    })
  );
}

function parseAidenIPv6Side(value: string): number | null {
  if (!value) return 0;
  const groups = value.split(":");
  if (groups.some((group) => group.length === 0)) return null;
  let count = 0;
  for (const [index, group] of groups.entries()) {
    if (group.includes(".")) {
      if (index !== groups.length - 1 || !isCanonicalAidenIPv4(group)) return null;
      count += 2;
    } else {
      if (!/^[0-9A-Fa-f]{1,4}$/u.test(group)) return null;
      count += 1;
    }
  }
  return count;
}

export function isCanonicalAidenIPv6(value: string): boolean {
  if (!value || !/^[0-9A-Fa-f:.]+$/u.test(value)) return false;
  const sides = value.split("::");
  if (sides.length > 2) return false;
  if (sides.length === 2) {
    if (sides[0]!.includes(".")) return false;
    const left = parseAidenIPv6Side(sides[0]!);
    const right = parseAidenIPv6Side(sides[1]!);
    return left !== null && right !== null && left + right < 8;
  }
  return parseAidenIPv6Side(value) === 8;
}

export function isCanonicalAidenDnsHost(value: string): boolean {
  if (!value || value.length > 253) return false;
  const labels = value.split(".");
  if (labels.some((label) => label.length === 0 || label.length > 63)) return false;
  if (labels.every((label) => /^[0-9]+$/u.test(label))) {
    // Numeric-only authorities are ambiguous under WHATWG URL parsing. Keep
    // only canonical dotted-decimal IPv4 rather than letting `123` become
    // `0.0.0.123` on one platform and a DNS name on another.
    return isCanonicalAidenIPv4(value);
  }
  // A DNS authority must not end in a numeric-only label. This keeps
  // `aiden.123` distinct from canonical IPv4 while retaining numeric labels
  // in non-terminal positions.
  if (/^[0-9]+$/u.test(labels[labels.length - 1]!)) return false;
  return labels.every((label) => /^[A-Za-z0-9](?:[A-Za-z0-9-]{0,61}[A-Za-z0-9])?$/u.test(label));
}

export function boundedPluginId(value: unknown, label: string): string {
  const id = boundedText(value, label, 80);
  if (!/^[a-z0-9][a-z0-9._-]*$/u.test(id)) throw new Error(`${label} is invalid.`);
  return id;
}

export function boundedEpoch(value: unknown, label: string): string {
  const epoch = boundedText(value, label, 64);
  if (!/^[A-Za-z0-9_-]+$/u.test(epoch)) throw new Error(`${label} is invalid.`);
  return epoch;
}

export function planDisplayText(value: unknown, maximum: number): string {
  const text = boundedText(value, "Bot plan text", maximum);
  if (!text.trim() || withoutBotHandoffControls(text) !== text)
    throw new Error("Bot plan text is invalid.");
  return text;
}

export function parseAidenRemoteEmptyRequest(value: unknown, label: string): Record<string, never> {
  if (!isRecord(value)) throw new Error(`${label} must be an object.`);
  assertExactKeys(value, [], label);
  return {};
}

export function routineTimezone(value: unknown, label: string): string {
  const zone = boundedText(value, label, 120);
  if (zone.trim() !== zone) throw new Error(`${label} is invalid.`);
  return zone;
}

export function requestResponseRecord(
  value: unknown,
  label: string,
): { request: unknown; response: unknown } {
  if (!isRecord(value)) throw new Error(`${label} fixture must be an object.`);
  assertExactKeys(value, ["request", "response"], `${label} fixture`);
  return { request: value.request, response: value.response };
}

/** An absolute POSIX or Windows path, or a home-relative one. */
export const PATH_LIKE = /(?:^|[\s“"'(:])(?:\/[^\s/]+\/|~\/|[A-Za-z]:\\)/u;

export const ERROR_DETAIL_DECISIONS = ["allow", "deny", "expired", "cancelled"] as const;

export const ERROR_DETAIL_OUTCOMES = ["answered", "expired", "cancelled"] as const;

/** Credential-free `host/owner/name`; never a URL, userinfo, port or local path. */
export const REPOSITORY_CANONICAL_KEY = /^[a-z0-9.-]+(?:\/[A-Za-z0-9._~+-]+)+$/u;

export function parseHostEnvelope(
  value: unknown,
  label: string,
  types: readonly string[],
): {
  streamId: string;
  sequence: number;
  type: string;
  terminal: boolean;
  payload: Record<string, unknown>;
} {
  if (!isRecord(value)) throw new Error(`${label} must be an object.`);
  assertExactKeys(
    value,
    ["protocolVersion", "streamId", "sequence", "timestamp", "type", "terminal", "payload"],
    label,
  );
  if (value.protocolVersion !== AIDEN_REMOTE_PROTOCOL_VERSION)
    throw new Error(`${label} protocolVersion must be 1.`);
  const streamId = assertBoundedString(value, "streamId", 128);
  const sequence = requiredInteger(value, "sequence");
  if (sequence < 0) throw new Error(`${label} sequence must not be negative.`);
  parseStrictRfc3339(requiredString(value, "timestamp"), `${label} timestamp`);
  const type = requiredString(value, "type");
  if (!types.includes(type)) throw new Error(`${label} has unknown type ${type}.`);
  if (typeof value.terminal !== "boolean") throw new Error(`${label} terminal must be boolean.`);
  if (!isRecord(value.payload)) throw new Error(`${label} payload must be an object.`);
  return { streamId, sequence, type, terminal: value.terminal, payload: value.payload };
}

/**
 * JSON.parse keeps only the last occurrence of a duplicate object key. Scan
 * the raw JSON first so that no duplicate can hide an SSE envelope field.
 * Keys are decoded while scanning, which also catches escaped-equivalent
 * spellings such as "a" and "\\u0061" at every nesting level.
 */
export function parseAidenRemoteJson(serialized: string, label = "JSON data"): unknown {
  scanStrictJson(serialized, {
    maxDepth: AIDEN_REMOTE_MAX_JSON_NESTING_DEPTH,
    maxObjectKeys: AIDEN_REMOTE_MAX_JSON_OBJECT_KEYS,
    rejectLoneSurrogates: true,
    rejectNonFiniteNumbers: true,
    onInvalid: () => {
      throw new Error(`Malformed Aiden ${label}.`);
    },
  });
  let parsed: unknown;
  try {
    parsed = JSON.parse(serialized) as unknown;
  } catch {
    throw new Error(`Malformed Aiden Remote ${label}.`);
  }
  assertNoForbiddenWireKeys(parsed, label);
  return parsed;
}

// ---------------------------------------------------------------------------
// Contract revision 71: the phone direction batch.
// ---------------------------------------------------------------------------

/** Revision 71: the operating system `GET /server`'s `host` names. */
export const AIDEN_REMOTE_SERVER_HOST_PLATFORMS = ["darwin", "linux", "other"] as const;

export type AidenRemoteServerHostPlatform = (typeof AIDEN_REMOTE_SERVER_HOST_PLATFORMS)[number];

/** Revision 71: `desktop` is the Aiden app; `server` is the headless `aiden serve`. */
export const AIDEN_REMOTE_SERVER_HOST_KINDS = ["desktop", "server"] as const;

export type AidenRemoteServerHostKind = (typeof AIDEN_REMOTE_SERVER_HOST_KINDS)[number];

/** Revision 71: what kind of computer answers, on every `GET /server`. */
export interface AidenRemoteServerHost {
  platform: AidenRemoteServerHostPlatform;
  kind: AidenRemoteServerHostKind;
}

export function aidenRemoteServerHost(
  platform: NodeJS.Platform,
  kind: AidenRemoteServerHostKind,
): AidenRemoteServerHost {
  return { platform: platform === "darwin" || platform === "linux" ? platform : "other", kind };
}

export function parseAidenRemoteServerHost(value: unknown): AidenRemoteServerHost {
  if (!isRecord(value)) throw new Error("Server host must be an object.");
  assertExactKeys(value, ["platform", "kind"], "Server host");
  return {
    platform: enumMember(
      value.platform,
      AIDEN_REMOTE_SERVER_HOST_PLATFORMS,
      "Server host platform",
    ),
    kind: enumMember(value.kind, AIDEN_REMOTE_SERVER_HOST_KINDS, "Server host kind"),
  };
}

/** Revision 71: `GET /server/keep-awake`, and the answer to its `PATCH`. */
export interface AidenRemoteKeepAwakeStatus {
  /** Opaque; send it back as `If-Match` to change the setting. */
  revision: string;
  /** Whether this computer can keep itself awake at all. */
  supported: boolean;
  /** The person's setting; always `false` where it is unsupported. */
  enabled: boolean;
  /** Present on supported hosts that can tell: whether it is holding the computer awake now. */
  active?: boolean;
}

export function parseAidenRemoteKeepAwakeStatus(value: unknown): AidenRemoteKeepAwakeStatus {
  if (!isRecord(value)) throw new Error("Keep-awake status must be an object.");
  assertExactKeys(value, ["revision", "supported", "enabled", "active"], "Keep-awake status");
  const supported = requiredBooleanValue(value.supported, "Keep-awake supported");
  const enabled = requiredBooleanValue(value.enabled, "Keep-awake enabled");
  if (!supported && enabled) throw new Error("Keep-awake can't be on where it is unsupported.");
  if (!supported && hasOwn(value, "active"))
    throw new Error("Keep-awake active needs a supported host.");
  return {
    revision: boundedRevision(value.revision, "Keep-awake revision"),
    supported,
    enabled,
    ...(hasOwn(value, "active")
      ? { active: requiredBooleanValue(value.active, "Keep-awake active") }
      : {}),
  };
}

/** Revision 71: `PATCH /server/keep-awake` body. */
export interface AidenRemoteKeepAwakeUpdate {
  enabled: boolean;
  /** The person turned the switch on the phone in the foreground. */
  confirmedForeground: true;
}

const MAX_SPEND_USD = 1_000_000_000;

export function spendAmount(value: unknown, label: string): number {
  if (typeof value !== "number" || !Number.isFinite(value) || value < 0 || value > MAX_SPEND_USD) {
    throw new Error(`${label} must be a non-negative amount.`);
  }
  return value;
}
