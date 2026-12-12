import { parseChatInputSource } from "../../renderer/shared/chat-input-source.js";
import { sanitizeSubagentSnapshotText } from "../../renderer/shared/subagent-safe-text.js";
import { normalizeSubagentModelText } from "./subagents/model-text.js";
import { hasExactKeys, isRecord } from "../shared/guards.js";
import { BOT_STARTER_INSTRUCTIONS } from "../../renderer/shared/bot-presets.js";
import {
  parseAidenRemoteLiveVoiceEvent,
  parseAidenRemoteLiveVoiceStartResponse,
  parseAidenRemoteLiveVoiceStatus,
  type AidenRemoteLiveVoiceEvent,
  type AidenRemoteLiveVoiceStartResponse,
  type AidenRemoteLiveVoiceStatus,
} from "./aiden-remote-live-voice-protocol.js";
import {
  AIDEN_REMOTE_BOT_SETTINGS_CHANGE_ENTRY_TYPES,
  AIDEN_REMOTE_BOT_SUGGESTION_ENTRY_TYPES,
  parseAidenRemoteApprovalCard,
  parseAidenRemoteBotUxEntry,
  type AidenRemoteBotUxEntry,
} from "./aiden-remote-bot-ux.js";
import {
  approvalCardAllows,
  type ApprovalCard,
} from "../../renderer/shared/approval-card-model.js";
import type { ToolApprovalScope } from "../../renderer/shared/tool-approval-scope.js";
import {
  botPendingAccessRequestOf,
  parseBotAccessChoice,
  type BotAccessChoice,
} from "../../renderer/shared/bot-access-requests.js";
import { parseAppControlPanels } from "../../renderer/shared/app-controls.js";
import { parseBotPeerId } from "../../renderer/shared/bot-peers.js";
import {
  parseAidenRemoteApprovalSchedule,
  type AidenRemoteApprovalSchedule,
} from "./aiden-remote-approval-schedule.js";
import {
  parseGenerationTimeline,
  type GenerationTimeline,
} from "../../renderer/shared/generation-timeline.js";
import {
  GENERATION_THINKING_LEVELS,
  isGenerationThinkingLevel,
  type GenerationThinkingLevel,
} from "../../renderer/shared/generation-thinking.js";
import {
  isSafeSubagentIdentifier,
  isSubagentWatchdogStatus,
  isSubagentWorkflowIsolation,
  isSubagentWorkflowLaneStatus,
  MAX_SUBAGENT_WORKFLOW_ID_CHARS,
  MAX_SUBAGENT_WORKFLOW_LABEL_CHARS,
  MAX_SUBAGENT_WORKFLOW_LANES,
  MAX_SUBAGENT_WORKFLOW_STAGES_PER_LANE,
  parseSubagentRunUsageSummaryV2,
  type SubagentRunUsageSummaryV2,
  type SubagentWatchdogStatus,
  type SubagentWorkflowIsolation,
  type SubagentWorkflowLaneStatus,
} from "../../renderer/shared/subagent-runs.js";
import {
  AGENT_SLIDER_LABEL_MAX,
  AGENT_SLIDER_MAX_STOPS,
  AGENT_SLIDER_MIN_STOPS,
  agentSliderLabelProblem,
} from "../../renderer/shared/agent-slider.js";
import type {
  ChatRunInputMode,
  ChatRunInputRejectionReason,
} from "../../renderer/shared/chat-run-input.js";
import {
  ASK_USER_MAX_CUSTOM_ANSWER_LENGTH,
  ASK_USER_MAX_LABEL_LENGTH,
  ASK_USER_MAX_OPTIONS,
  ASK_USER_MAX_QUESTIONS,
  parseAskUserQuestions,
  type AskUserQuestionAnswerV1,
  type AskUserQuestionV1,
} from "../../renderer/shared/ask-user-question.js";
import { CHAT_ROW_STATES } from "../../renderer/shared/chat-row-state.js";
import { isInboxBucket } from "../../renderer/shared/inbox-state.js";
import { DEVICE_ID_PATTERN } from "../../renderer/shared/devices.js";
import { parseBotRoutineSchedule } from "../../renderer/shared/bot-routine-schedule.js";
import { BOT_MEMORY_LIMITS } from "../../renderer/shared/bot-memory.js";
import {
  BOT_ISSUE_ID_PATTERN,
  BOT_ISSUE_LIMITS,
  botIssueActionOf,
  botIssueKindOf,
  type BotIssueAction,
} from "../../renderer/shared/bot-issues.js";
import {
  BOT_HANDOFF_ACTION_MAX_CHARS,
  BOT_HANDOFF_NOTE_MAX_CHARS,
  BOT_HANDOFF_URL_MAX_CHARS,
  BOT_HANDOFF_WHY_MAX_CHARS,
  isBotHandoffOpenUrl,
  withoutBotHandoffControls,
} from "../../renderer/shared/bot-handoffs.js";
import {
  BOT_CHAT_ACTIVITY_LEVELS,
  BOT_CHAT_ACTIVITY_WORDINGS,
  type BotChatActivityLevel,
  type BotChatActivityWording,
} from "../../renderer/shared/bots.js";
import {
  MAX_FORK_SUMMARY_INSTRUCTIONS_CHARS,
  MAX_FORK_SUMMARY_TEXT_CHARS,
} from "../../renderer/shared/chat-copy-contract.js";
import type {
  AidenRemoteChatForkLineageProjection,
  AidenRemoteChatForkSummaryProjection,
  AidenRemoteChatForkResult,
  AidenRemoteChatProjection,
  AidenRemoteChatSummaryPage,
  AidenRemoteChatSummaryProjection,
} from "./aiden-remote-chats.js";
import { isValidJsonString, scanStrictJson } from "../shared/strict-json.js";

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
export const AIDEN_REMOTE_WEB_EXTRACT_CONTRACT_REVISION = 38 as const;
/**
 * Contract revision 39: rich scheduled-task approval cards (`schedule:cards`).
 * A device holding `schedule:cards` and `schedule:read` receives an optional,
 * bounded `schedule` object on scheduled-task approvals, both the stream approval
 * snapshot and the phone run `approval_required` event. It is display-only:
 * it never changes `canAllow`, never appears in `details`, and devices
 * without it keep the summary-only card.
 */
export const AIDEN_REMOTE_SCHEDULE_CARDS_CONTRACT_REVISION = 39 as const;
/**
 * Contract revision 40 (provisional; re-claim the next revision after `main`'s
 * at merge by changing only `AIDEN_REMOTE_BOT_HANDOFF_NOTE_CONTRACT_REVISION`):
 * a device that also negotiates `bot:handoff-notes` is told when a hand-off
 * card takes no note (one a password-or-code rule opened): the card carries
 * `takesNote: false`, so the device hides its note box instead of learning
 * from a `400` that the note was refused. Revision 37 shipped in v0.61.0,
 * whose closed hand-off decoder rejects the key, so only holders get it.
 */
export const AIDEN_REMOTE_BOT_HANDOFF_NOTE_CONTRACT_REVISION = 40 as const;
/**
 * Contract revision 41 (provisional; re-claim the next revision after `main`'s
 * at merge by changing only `AIDEN_REMOTE_CHAT_CONTEXT_PRESSURE_CONTRACT_REVISION`):
 * `GET /chats/{chatId}/context` (`chat-context-pressure-v1`, announced to
 * paired desktops only) returns the next-request context projection the
 * host's own composer meter shows, reduced to an allowlist of counts. It
 * carries no breakdown, prompt cache, tool or server names, paths or text.
 */
export const AIDEN_REMOTE_CHAT_CONTEXT_PRESSURE_CONTRACT_REVISION = 41 as const;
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
/**
 * Contract revision 43 (provisional; re-claim the next revision after
 * `main`'s at merge by changing only
 * `AIDEN_REMOTE_BOT_HANDOFF_ON_MAC_CONTRACT_REVISION`): a step a Bot hands
 * back that is on its own browser or computer never carries `open` for any
 * device (the page is the Bot's, not the person's), and a device that also
 * negotiates `bot:handoff-on-mac` is told so with `onMac: true`, so it offers
 * "Finish on your Mac" (the open-on-Mac route) instead. Earlier hand-off
 * decoders are closed, so only holders get the key.
 */
export const AIDEN_REMOTE_BOT_HANDOFF_ON_MAC_CONTRACT_REVISION = 43 as const;
/**
 * Contract revision 44 (provisional; re-claim the next revision after
 * `main`'s at merge by changing only
 * `AIDEN_REMOTE_IMAGE_PLACEMENT_CONTRACT_REVISION`): an assistant message's
 * image attachment may carry `toolCallId`, the timeline tool step that
 * produced it (`display_image`, `share_image` or `generate_image`), so a phone
 * draws the image at that step as the desktop does instead of after the
 * reply. Older clients ignore the key; an image without it trails the reply.
 */
export const AIDEN_REMOTE_IMAGE_PLACEMENT_CONTRACT_REVISION = 44 as const;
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
/**
 * Contract revision 48 (provisional; re-claim the next revision after `main`'s
 * at merge by changing only `AIDEN_REMOTE_WORKSPACE_CLONE_CONTRACT_REVISION`):
 * paired desktops can clone a repository into a selected approved folder with
 * optional bounded environment files. `workspace-clone-v1` is never
 * advertised to phones.
 */
export const AIDEN_REMOTE_WORKSPACE_CLONE_CONTRACT_REVISION = 48 as const;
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

/** Revision 50: the header that carries a raw picture upload's file name. */
export const AIDEN_REMOTE_ATTACHMENT_NAME_HEADER = "Aiden-Attachment-Name" as const;
/** Revision 50: the longest percent-encoded name the upload routes take. */
export const AIDEN_REMOTE_MAX_ENCODED_ATTACHMENT_NAME = 2_048 as const;
/** Revision 50: the picture types the upload routes take as raw bytes. */
export const AIDEN_REMOTE_RAW_UPLOAD_MIME_TYPES: ReadonlySet<string> = new Set([
  "image/png",
  "image/jpeg",
]);

/**
 * Revision 50: a file name as `Aiden-Attachment-Name` carries it, the UTF-8
 * bytes percent-encoded with only RFC 3986 unreserved characters left as they
 * are, so every client spells a name the same way.
 */
export function encodeAidenRemoteAttachmentName(name: string): string {
  return encodeURIComponent(name).replace(
    /[!'()*]/gu,
    (character) => `%${character.charCodeAt(0).toString(16).toUpperCase()}`,
  );
}
/**
 * Contract revision 51 (provisional; re-claim the next revision after `main`'s
 * at merge by changing only `AIDEN_REMOTE_NO_WORKSPACE_CONTRACT_REVISION`):
 * chats without a workspace on phones. A workspace may carry `noWorkspace:
 * true`: a hidden folder Aiden made for one such chat. Phones list those chats
 * under one Chats group and start new ones in its home (the `default` record,
 * else the oldest). `POST /chats` with `noWorkspace: true` aimed at a hidden
 * workspace that already holds another chat saves the chat in a fresh one;
 * without the flag, and for moves, the named workspace is kept. Older phones
 * see each hidden workspace as a workspace named "No workspace", as before.
 */
export const AIDEN_REMOTE_NO_WORKSPACE_CONTRACT_REVISION = 51 as const;

/**
 * Contract revision 53 (provisional; re-claim the next revision after `main`'s
 * at merge by changing only `AIDEN_REMOTE_INBOX_SIGNALS_CONTRACT_REVISION`):
 * Inbox signals (`inbox-signals-v1`). Chat Summary rows may carry
 * `attentionSince` and `runStartedAt` (a live run's prompt and start times),
 * `lastAssistantAt`, and the chat's triage (`triageRevision`, `pinnedAt`,
 * `doneAt`, `snoozedUntil`), all RFC 3339 and present only when known. A host
 * feed `run.state` may carry `attentionSummary` (at most 200 characters) for
 * devices holding `runs:observe` while the run waits, and host feed Bot rows
 * may carry `needsYou: true`, `failed: true` and `lastReplyAt`. Every field is
 * optional; older clients ignore them.
 */
export const AIDEN_REMOTE_INBOX_SIGNALS_CONTRACT_REVISION = 52 as const;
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
/**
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
export const AIDEN_REMOTE_APPROVAL_PLAIN_WORDS_CONTRACT_REVISION = 69 as const;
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
 * Contract revision 75: mobile push notifications and Live Activity push
 * updates (`push:alerts`, phone-only opt-in capability). Adds device push
 * registration (`PUT`/`DELETE /device/push`), test send (`POST /device/push/test`),
 * and Live Activity push token routes (`PUT`/`DELETE /device/push/live-activities/{runId}`).
 */
export const AIDEN_REMOTE_PUSH_CONTRACT_REVISION = 75 as const;
export const AIDEN_REMOTE_CONTRACT_REVISION = AIDEN_REMOTE_PUSH_CONTRACT_REVISION;
export const AIDEN_REMOTE_BASE_PATH = "/api/aiden/v1" as const;
export const AIDEN_REMOTE_MAX_SSE_FRAME_BYTES = 1_048_576;
export const AIDEN_REMOTE_MAX_JSON_RESPONSE_BYTES = 1_048_576;
export const AIDEN_REMOTE_MAX_CHAT_MESSAGES = 10_000;
export const AIDEN_REMOTE_CHAT_SUMMARY_DEFAULT_LIMIT = 100;
export const AIDEN_REMOTE_CHAT_SUMMARY_MAX_LIMIT = 200;
export const AIDEN_REMOTE_CHAT_SUMMARY_MAX_CURSOR_LENGTH = 512;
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
/** The longest `attentionSummary` a host feed `run.state` carries. */
export const AIDEN_REMOTE_ATTENTION_SUMMARY_MAX = 200;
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

const AIDEN_REMOTE_MAX_IDENTIFIER_LENGTH = 128;
const AIDEN_REMOTE_MAX_ENDPOINT_UTF8_BYTES = 2_048;
const AIDEN_REMOTE_MAX_ENDPOINT_PORT = 65_535;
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

export type AidenRemoteMobileSimulatorCapability =
  (typeof AIDEN_REMOTE_MOBILE_SIMULATOR_CAPABILITIES)[number];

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

export type AidenRemoteBotHandoffCapability =
  (typeof AIDEN_REMOTE_BOT_HANDOFF_CAPABILITIES)[number];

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

export type AidenRemoteBotIssueCapability = (typeof AIDEN_REMOTE_BOT_ISSUE_CAPABILITIES)[number];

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

export const AIDEN_REMOTE_AGENT_STEER_MAX_CHARS = 8_000 as const;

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

export const AIDEN_REMOTE_AGENT_QUESTION_REPLY_MAX_CHARS = 8_000 as const;
export const AIDEN_REMOTE_AGENT_QUESTION_SUMMARY_MAX_CHARS = 500 as const;
export const AIDEN_REMOTE_AGENT_QUESTION_MIN_OPTIONS = 2 as const;
export const AIDEN_REMOTE_AGENT_QUESTION_MAX_OPTIONS = 5 as const;
export const AIDEN_REMOTE_AGENT_QUESTION_OPTION_MAX_CHARS = 120 as const;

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
 * Revision 75: phone-only opt-in for encrypted mobile push alerts and iOS Live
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
  ...AIDEN_REMOTE_PUSH_ALERTS_CAPABILITIES,
] as const;

export type AidenRemoteNegotiableCapability = (typeof AIDEN_REMOTE_NEGOTIABLE_CAPABILITIES)[number];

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
export const AIDEN_REMOTE_CHAT_MESSAGES_WINDOW_DEFAULT_LIMIT = 50;
export const AIDEN_REMOTE_CHAT_MESSAGES_WINDOW_MAX_LIMIT = 200;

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

/** Host feed replay retention; a gap beyond either bound produces a fresh snapshot. */
export const AIDEN_REMOTE_HOST_FEED_MAX_EVENTS = 1_000;
export const AIDEN_REMOTE_HOST_FEED_MAX_BYTES = 8 * 1_048_576;
/**
 * Item budget of one host-feed `snapshot` frame. A larger host projection is
 * split into `partial` frames so every frame stays well inside the 1 MiB SSE
 * frame limit.
 */
export const AIDEN_REMOTE_HOST_FEED_SNAPSHOT_CHUNK_BYTES = 256 * 1_024;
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

/** Event types on `GET /host/events`. */
export const AIDEN_REMOTE_HOST_FEED_EVENT_TYPES = [
  "snapshot",
  "chat.upsert",
  "chat.remove",
  "workspace.upsert",
  "workspace.remove",
  "bot.upsert",
  "bot.remove",
  "run.state",
] as const;
export type AidenRemoteHostFeedEventType = (typeof AIDEN_REMOTE_HOST_FEED_EVENT_TYPES)[number];

/**
 * Event types on the run streams. Content events share the vocabulary of
 * `/streams/{streamId}/events`; `run.started`, `run.ended` and the two
 * resolution events exist only on run streams.
 */
export const AIDEN_REMOTE_RUN_EVENT_TYPES = [
  "snapshot",
  "run.started",
  "status",
  "text_delta",
  "reasoning_delta",
  "tool_started",
  "tool_finished",
  "timeline",
  "approval_required",
  "approval_resolved",
  "question_required",
  "question_resolved",
  "done",
  "error",
  "cancelled",
  "run.ended",
] as const;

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

export interface AidenRemoteStreamEvent {
  protocolVersion: typeof AIDEN_REMOTE_PROTOCOL_VERSION;
  streamId: string;
  sequence: number;
  timestamp: string;
  type: AidenRemoteEventType;
  terminal: boolean;
  payload: Record<string, unknown>;
}

/**
 * Public chat task-progress contract (version 1). This is a bounded,
 * renderer-safe projection of the Mac-owned durable todo view; it is never a
 * transcript, private journal, or child-history channel.
 */
export const AIDEN_REMOTE_CHAT_TASK_PROGRESS_VERSION = 1 as const;
export const AIDEN_REMOTE_CHAT_AGENT_ROSTER_VERSION = 1 as const;
export const AIDEN_REMOTE_CHAT_PROGRESS_EPOCH_MAX_LENGTH = 64;
export const AIDEN_REMOTE_CHAT_MAX_TASKS = 256;
export const AIDEN_REMOTE_CHAT_MAX_AGENTS = 64;
export const AIDEN_REMOTE_CHAT_TASK_MAX_SUBJECT_CHARACTERS = 512;
export const AIDEN_REMOTE_CHAT_TASK_MAX_ACTIVE_FORM_CHARACTERS = 512;
export const AIDEN_REMOTE_CHAT_AGENT_MAX_DEPTH = 8;
export const AIDEN_REMOTE_CHAT_AGENT_MAX_LABEL_CHARACTERS = 120;
export const AIDEN_REMOTE_CHAT_AGENT_MAX_TASK_PREVIEW_CHARACTERS = 240;
export const AIDEN_REMOTE_CHAT_AGENT_MAX_ACTIVITY_CHARACTERS = 160;
export const AIDEN_REMOTE_CHAT_AGENT_MAX_MODEL_ID_CHARACTERS = 160;
export const AIDEN_REMOTE_CHAT_AGENT_MAX_ERROR_CHARACTERS = 240;
export const AIDEN_REMOTE_CHAT_AGENT_MAX_WARNINGS = 5;
export const AIDEN_REMOTE_CHAT_AGENT_MAX_WARNING_CHARACTERS = 240;
export const AIDEN_REMOTE_CHAT_AGENT_MAX_MILESTONES = 12;
export const AIDEN_REMOTE_CHAT_AGENT_MAX_NOTICES = 3;
export const AIDEN_REMOTE_CHAT_AGENT_MAX_WORKTREE_BRANCH_CHARACTERS = 120;
export const AIDEN_REMOTE_CHAT_AGENT_MAX_WORKTREE_CHANGED_FILES = 50;
export const AIDEN_REMOTE_CHAT_AGENT_MAX_WORKTREE_FILE_PATH_CHARACTERS = 240;
export const AIDEN_REMOTE_CHAT_AGENT_MAX_WORKTREE_STAT_LINE_CHARACTERS = 160;
export const AIDEN_REMOTE_CHAT_MAX_PREVIOUS_TURNS = 16;

export const AIDEN_REMOTE_CHAT_TASK_STATUSES = [
  "pending",
  "in_progress",
  "completed",
  "deleted",
] as const;
export type AidenRemoteChatTaskStatus = (typeof AIDEN_REMOTE_CHAT_TASK_STATUSES)[number];

export const AIDEN_REMOTE_CHAT_TASK_UNAVAILABLE_REASONS = [
  "storage_not_enabled",
  "invalid_snapshot",
  "unsupported",
] as const;
export type AidenRemoteChatTaskUnavailableReason =
  (typeof AIDEN_REMOTE_CHAT_TASK_UNAVAILABLE_REASONS)[number];

export interface AidenRemoteChatTask {
  id: number;
  subject: string;
  status: AidenRemoteChatTaskStatus;
  activeForm?: string;
  blockedBy?: number[];
}

interface AidenRemoteChatTaskProgressBase {
  version: typeof AIDEN_REMOTE_CHAT_TASK_PROGRESS_VERSION;
  chatId: string;
  /**
   * Opaque projection-authority epoch. It changes when the Mac rebuilds its
   * progress projection (for example after restart); clients reset revision
   * comparisons whenever it changes.
   */
  epoch: string;
  revision: number;
  updatedAt: string;
}

export type AidenRemoteChatTaskProgress = AidenRemoteChatTaskProgressBase &
  (
    | {
        availability: "ready";
        tasks: AidenRemoteChatTask[];
      }
    | {
        availability: "unavailable";
        unavailableReason: AidenRemoteChatTaskUnavailableReason;
        tasks: [];
      }
  );

export const AIDEN_REMOTE_CHAT_AGENT_STATES = [
  "queued",
  "starting",
  "running",
  "needs_attention",
  "completed",
  "failed",
  "timed_out",
  "interrupted",
  "stopped",
  "unknown",
] as const;
export type AidenRemoteChatAgentState = (typeof AIDEN_REMOTE_CHAT_AGENT_STATES)[number];

export const AIDEN_REMOTE_CHAT_AGENT_TERMINAL_STATES = new Set<AidenRemoteChatAgentState>([
  "completed",
  "failed",
  "timed_out",
  "interrupted",
  "stopped",
  "unknown",
]);

export const AIDEN_REMOTE_CHAT_AGENT_ROLES = [
  "scout",
  "planner",
  "reviewer",
  "implementer",
] as const;
export type AidenRemoteChatAgentRole = (typeof AIDEN_REMOTE_CHAT_AGENT_ROLES)[number];

export const AIDEN_REMOTE_CHAT_AGENT_MILESTONES = [
  "reading",
  "listing",
  "matching",
  "searching",
  "inspecting",
  "composing",
  "verifying",
  "workflow_started",
  "stage_completed",
  "lane_blocked",
  "stage_skipped",
  "stage_reused",
] as const;
export type AidenRemoteChatAgentMilestone = (typeof AIDEN_REMOTE_CHAT_AGENT_MILESTONES)[number];

export const AIDEN_REMOTE_CHAT_AGENT_ACCEPTANCE_STATUSES = [
  "pending",
  "pending_review",
  "accepted",
  "rejected",
] as const;
export type AidenRemoteChatAgentAcceptanceStatus =
  (typeof AIDEN_REMOTE_CHAT_AGENT_ACCEPTANCE_STATUSES)[number];

export const AIDEN_REMOTE_CHAT_AGENT_NOTICES = [
  "task_truncated",
  "report_truncated",
  "display_filtered",
] as const;
export type AidenRemoteChatAgentNotice = (typeof AIDEN_REMOTE_CHAT_AGENT_NOTICES)[number];

export const AIDEN_REMOTE_CHAT_AGENT_ROSTER_UNAVAILABLE_REASONS = [
  "unsupported",
  "invalid_snapshot",
] as const;
export type AidenRemoteChatAgentRosterUnavailableReason =
  (typeof AIDEN_REMOTE_CHAT_AGENT_ROSTER_UNAVAILABLE_REASONS)[number];

export const AIDEN_REMOTE_CHAT_AGENT_WORKTREE_DISPOSITIONS = [
  "active",
  "cleaned",
  "retained_dirty",
  "retained_commits",
  "discarded",
] as const;
export type AidenRemoteChatAgentWorktreeDisposition =
  (typeof AIDEN_REMOTE_CHAT_AGENT_WORKTREE_DISPOSITIONS)[number];

/**
 * Contract revision 71 (`agents:worktrees`): sanitized, host-path-free summary
 * of a delegated agent's isolated Git worktree.
 */
export interface AidenRemoteChatAgentWorktree {
  branch: string;
  disposition: AidenRemoteChatAgentWorktreeDisposition;
  changedFileCount: number;
  aheadCommitCount: number;
  changedFiles: string[];
  truncated: boolean;
  statLine?: string;
}

export const AIDEN_REMOTE_CHAT_AGENT_EXECUTIONS = ["foreground", "background"] as const;
export type AidenRemoteChatAgentExecution = (typeof AIDEN_REMOTE_CHAT_AGENT_EXECUTIONS)[number];

export const AIDEN_REMOTE_CHAT_AGENT_QUESTION_KINDS = [
  "need_decision",
  "interview_request",
] as const;

export type AidenRemoteChatAgentQuestionKind =
  (typeof AIDEN_REMOTE_CHAT_AGENT_QUESTION_KINDS)[number];

/**
 * Contract revision 74 (`agents:questions-v1`): pending blocking question from
 * a delegated agent via `contact_supervisor`. `questionId` is a
 * projection-minted opaque public identifier; private escalation/run/workspace
 * identifiers never cross this boundary.
 */
export interface AidenRemoteChatAgentQuestion {
  questionId: string;
  kind: AidenRemoteChatAgentQuestionKind;
  summary: string;
  options?: string[];
  askedAt: string;
  expiresAt: string;
}

/**
 * One delegated-agent record in the public roster. `agentId` is a
 * projection-minted public identifier; private run/session/group/generation/
 * child/workspace identifiers never cross this boundary.
 */
/**
 * Contract revision 79 (`agents:workflows-v1`): closed display-only workflow lane
 * and stage progress summary. Raw stage handoffs, prompts, `outputSchema`, paths,
 * and `skipReason` free-text never enter this contract.
 */
export interface AidenRemoteChatAgentWorkflow {
  workflowId: string;
  workflowLabel?: string;
  laneId: string;
  laneLabel?: string;
  laneIndex: number;
  stageKey: string;
  stageIndex: number;
  stageCount: number;
  laneStatus: SubagentWorkflowLaneStatus;
  blockedByStageKey?: string;
  isolation?: SubagentWorkflowIsolation;
}

export interface AidenRemoteChatAgent {
  agentId: string;
  parentAgentId?: string;
  depth: number;
  revision: number;
  role: AidenRemoteChatAgentRole;
  label: string;
  taskPreview: string;
  state: AidenRemoteChatAgentState;
  activity?: string;
  startedAt: string;
  updatedAt: string;
  finishedAt?: string;
  modelId: string;
  turns: number;
  tools: number;
  tokens: number;
  milestones?: AidenRemoteChatAgentMilestone[];
  notices?: AidenRemoteChatAgentNotice[];
  error?: string;
  warnings?: string[];
  /** Contract revision 71, only for devices holding `agents:worktrees` with `agents:read`. */
  worktree?: AidenRemoteChatAgentWorktree;
  /** Contract revision 72, only for devices holding `agents:background-v1` with `agents:read`. */
  execution?: AidenRemoteChatAgentExecution;
  /** Contract revision 74, only for devices holding `agents:questions-v1` with `agents:read`. */
  pendingQuestion?: AidenRemoteChatAgentQuestion;
  /** Contract revision 75, only for devices holding `agents:acceptance-v1` with `agents:read`. */
  acceptanceStatus?: AidenRemoteChatAgentAcceptanceStatus;
  /** Contract revision 76, only for devices holding `agents:custom-v1` with `agents:read`. */
  agentName?: string;
  /** Contract revision 77, only for devices holding `agents:usage-v1` with `agents:read`. */
  modelLabel?: string;
  /** Contract revision 77, only for devices holding `agents:usage-v1` with `agents:read`. */
  effort?: GenerationThinkingLevel;
  /** Contract revision 77, only for devices holding `agents:usage-v1` with `agents:read`. */
  usage?: SubagentRunUsageSummaryV2;
  /** Contract revision 78, only for devices holding `agents:watchdog-v1` with `agents:read`. */
  watchdogStatus?: SubagentWatchdogStatus;
  /** Contract revision 79, only for devices holding `agents:workflows-v1` with `agents:read`. */
  workflow?: AidenRemoteChatAgentWorkflow;
  /** Contract revision 80, only for devices holding `agents:workflow-resume-v1` with `agents:workflows-v1` and `agents:read`. */
  canResumeWorkflow?: boolean;
}

/**
 * One historical public turn that can be selected when reloading an agent
 * roster. It carries no transcript or private generation identity.
 */
export interface AidenRemoteChatPreviousTurn {
  turnId: string;
  startedAt: string;
}

interface AidenRemoteChatAgentRosterBase {
  version: typeof AIDEN_REMOTE_CHAT_AGENT_ROSTER_VERSION;
  chatId: string;
  turnId?: string;
  previousTurns?: AidenRemoteChatPreviousTurn[];
  epoch: string;
  revision: number;
  updatedAt: string;
}

export type AidenRemoteChatAgentRoster = AidenRemoteChatAgentRosterBase &
  (
    | {
        availability: "ready";
        agents: AidenRemoteChatAgent[];
      }
    | {
        availability: "unavailable";
        unavailableReason: AidenRemoteChatAgentRosterUnavailableReason;
        agents: [];
      }
  );

/**
 * Additive post-pairing capability negotiation. `accepts` may only name
 * members of `AIDEN_REMOTE_NEGOTIABLE_CAPABILITIES`; the response returns the
 * device's complete updated grant list.
 */
export interface AidenRemoteDeviceCapabilitiesUpdateRequest {
  accepts: AidenRemoteNegotiableCapability[];
}

export interface AidenRemoteDeviceCapabilitiesUpdateResponse {
  capabilities: AidenRemoteCapability[];
}

export const AIDEN_REMOTE_BOT_HEALTH_STATES = ["ready", "degraded", "unavailable"] as const;

/**
 * Durable Bot session state (contract revision 25, `bot-durable-session-v1`).
 * `interrupted` is a turn that stopped part-way and waits for Resume or Dismiss.
 * `paused` (contract revision 37) is a Bot the person paused; only devices
 * holding `bot:handoffs` receive it, others see `unavailable`.
 */
export const AIDEN_REMOTE_BOT_SESSION_STATES = [
  "idle",
  "running",
  "interrupted",
  "needs_model",
  "unavailable",
  "paused",
] as const;

export type AidenRemoteBotSessionStateKind = (typeof AIDEN_REMOTE_BOT_SESSION_STATES)[number];

export const AIDEN_REMOTE_BOT_SESSION_BLOCKED_REASONS = ["access_changed", "bot_missing"] as const;

export type AidenRemoteBotSessionBlockedReason =
  (typeof AIDEN_REMOTE_BOT_SESSION_BLOCKED_REASONS)[number];

export const AIDEN_REMOTE_BOT_AVATAR_COLOR_VALUES = [
  "lilac",
  "sky",
  "mint",
  "sun",
  "periwinkle",
  "coral",
  "peach",
  "aqua",
  "rose",
  "lime",
  "plum",
  "graphite",
] as const;

export type AidenRemoteBotHealth = (typeof AIDEN_REMOTE_BOT_HEALTH_STATES)[number];

/**
 * Colour plus shape (contract revision 25). Clients may still send the retired
 * `eyes`/`detail` axes; the host accepts and ignores them and never emits them.
 */
export interface AidenRemoteBotAvatarRecipe {
  version: 1;
  shape: "wisp" | "orb" | "drop" | "hex" | "cloud" | "peak" | "squircle" | "capsule";
  color: (typeof AIDEN_REMOTE_BOT_AVATAR_COLOR_VALUES)[number];
}

/** Legacy string avatar ids were retired in contract revision 25. */
export type AidenRemoteBotSemanticAvatar = AidenRemoteBotAvatarRecipe;

export interface AidenRemoteBotAvatarAsset {
  assetRevision: string;
  mimeType: "image/png";
  width: 512;
  height: 512;
  byteSize: number;
}

export interface AidenRemoteBotAvatarView {
  semantic: AidenRemoteBotSemanticAvatar;
  asset?: AidenRemoteBotAvatarAsset;
}

export interface AidenRemoteBotSummaryBase {
  id: string;
  name: string;
  purpose: string;
  avatar: AidenRemoteBotAvatarView;
  createdAt: string;
  updatedAt: string;
  revision: string;
}

export type AidenRemoteBotSummary = AidenRemoteBotSummaryBase & {
  health: AidenRemoteBotHealth;
  /** Present when the host advertises `bot-durable-session-v1`. */
  sessionState?: AidenRemoteBotSessionStateKind;
  /**
   * Contract revision 37, only for `bot:handoffs` devices: whether the person
   * paused the Bot. A summary carries it only as `true`; a detail always
   * carries it for those devices.
   */
  paused?: boolean;
  /**
   * Contract revision 42, only for `bot:issues` devices: how many open issues
   * the Bot's card list holds. Sent only while it is above zero.
   */
  issueCount?: number;
  /**
   * Contract revision 68, only on `GET /bots` for `bot:needs-you` devices: an
   * approval, a question, a hand-off or an open issue waits on the person.
   * Sent only as `true`.
   */
  needsYou?: true;
  /**
   * Contract revision 71, only on `GET /bots` for `bot:last-active` devices:
   * when the Bot last did something (a message, a turn, a routine run).
   */
  lastActiveAt?: string;
  /**
   * Contract revision 71, only on `GET /bots` for `bot:last-active` devices:
   * how the Bot's last turn ended when it did not finish cleanly.
   */
  lastTurnEnd?: AidenRemoteBotLastTurnEnd;
};

export const AIDEN_REMOTE_BOT_LAST_TURN_ENDS = ["failed", "stopped"] as const;
export type AidenRemoteBotLastTurnEnd = (typeof AIDEN_REMOTE_BOT_LAST_TURN_ENDS)[number];

export interface AidenRemoteBotCustomSelection {
  fileScopeIds: string[];
  shellEnabled: boolean;
  connectionIds: string[];
  skillIds: string[];
  otherCapabilityIds: string[];
  providerId: string;
  modelId: string;
}

export interface AidenRemoteBotAccessViewBase {
  botId: string;
  revision: string;
  policyEpoch: string;
  summary: string;
}

export type AidenRemoteBotAccessView = AidenRemoteBotAccessViewBase &
  (
    | { accessMode: "full"; custom?: never }
    | { accessMode: "custom"; custom: AidenRemoteBotCustomSelection }
  );

export type AidenRemoteBotDetail = AidenRemoteBotSummary & {
  instructions: string;
  access: AidenRemoteBotAccessView;
  modelSelection?: { providerId: string; modelId: string };
  visionModelSelection?: { providerId: string; modelId: string };
  /** Contract revision 30, only for devices holding `bot:activity`. */
  chatActivity?: AidenRemoteBotChatActivity;
  botMessaging?: { receive: boolean; send: boolean };
};

/**
 * Retired in contract revision 27: the host never emits `openingGreeting`,
 * and accepts and ignores it in `POST /bots` and `PATCH /bots/{botId}` bodies
 * because older phones send it with every Advanced save.
 */
export const AIDEN_REMOTE_IGNORED_BOT_IDENTITY_FIELDS = ["openingGreeting"] as const;

export interface AidenRemoteBotList {
  messaging?: { enabled: boolean };
  bots: AidenRemoteBotSummary[];
  maxBots: number;
}

export interface AidenRemoteBotCreateRequest {
  name: string;
  /** Optional on the wire (revision 61); absent reads as "". */
  purpose: string;
  /** Optional on the wire (revision 61); absent reads as `BOT_STARTER_INSTRUCTIONS`. */
  instructions: string;
  avatar: AidenRemoteBotSemanticAvatar;
  /** Omitted means Full access (contract revision 25 dropped the notice wall). */
  access?: AidenRemoteBotAccessUpdateRequest;
}

export interface AidenRemoteBotIdentityPatchRequest {
  name?: string;
  purpose?: string;
  instructions?: string;
  avatar?: AidenRemoteBotSemanticAvatar;
  /** Contract revision 30, only on hosts announcing `bot-activity-v1`. Absent keeps the saved choice. */
  chatActivity?: AidenRemoteBotChatActivity;
  botMessaging?: { receive?: boolean; send?: boolean };
}

export interface AidenRemoteBotConversationItemBase {
  chatId: string;
  botId: string;
  title: string;
  createdAt: string;
  updatedAt: string;
  revision: string;
  preview?: string;
}

export type AidenRemoteBotConversationItem = AidenRemoteBotConversationItemBase &
  (
    | {
        activityState: "waiting_for_approval";
        canRespondToApproval: boolean;
      }
    | {
        activityState: "idle" | "queued" | "running" | "reconciling";
        canRespondToApproval: false;
      }
  );

export interface AidenRemoteBotConversationPage {
  conversations: AidenRemoteBotConversationItem[];
  nextCursor?: string;
}

export interface AidenRemoteBotConversationQuery {
  cursor?: string;
  query?: string;
  botId?: string;
  limit?: number;
}

export type AidenRemoteBotChatCreateRequest =
  | { providerId?: never; modelId?: never }
  | { providerId: string; modelId: string };

export interface AidenRemoteBotCapabilityOption {
  id: string;
  label: string;
  available: boolean;
  description?: string;
}

export interface AidenRemoteBotFileScopeOption extends AidenRemoteBotCapabilityOption {
  kind: "full_mac" | "bot_home" | "approved_location";
}

export interface AidenRemoteBotModelOption {
  id: string;
  label: string;
  available: boolean;
  supportsImages: boolean;
}

export interface AidenRemoteBotProviderOption {
  id: string;
  label: string;
  available: boolean;
  models: AidenRemoteBotModelOption[];
}

export interface AidenRemoteBotCapabilityCatalog {
  revision: string;
  providers: AidenRemoteBotProviderOption[];
  fileScopes: AidenRemoteBotFileScopeOption[];
  shellAvailable: boolean;
  connections: AidenRemoteBotCapabilityOption[];
  skills: AidenRemoteBotCapabilityOption[];
  /** Legacy omission means enabled; false temporarily suppresses saved grants. */
  skillsEnabled?: boolean;
  otherCapabilities: AidenRemoteBotCapabilityOption[];
}

export type AidenRemoteBotAccessUpdateRequest =
  | {
      accessMode: "full";
      catalogRevision: string;
      confirmedForeground: true;
      providerId?: string;
      modelId?: string;
      visionModel?: { providerId: string; modelId: string } | null;
    }
  | {
      accessMode: "custom";
      catalogRevision: string;
      custom: AidenRemoteBotCustomSelection;
      visionModel?: { providerId: string; modelId: string } | null;
    };

export interface AidenRemoteBotAvatarUploadRequest {
  mimeType: "image/png" | "image/jpeg";
  data: string;
}

export interface AidenRemoteBotCreateFixture {
  request: AidenRemoteBotCreateRequest;
  response: AidenRemoteBotDetail;
}

export interface AidenRemoteBotIdentityFixture {
  request: AidenRemoteBotIdentityPatchRequest;
  response: AidenRemoteBotDetail;
}

export interface AidenRemoteBotChatCreateFixture {
  request: AidenRemoteBotChatCreateRequest;
  response: AidenRemoteChatProjection;
}

export interface AidenRemoteBotPolicyUpdateFixture {
  request: AidenRemoteBotAccessUpdateRequest;
  response: AidenRemoteBotAccessView;
}

export interface AidenRemoteBotAvatarUploadFixture {
  request: AidenRemoteBotAvatarUploadRequest;
  response: AidenRemoteBotAvatarAsset;
}

// --- Contract revision 25: durable Bot sessions, routines, connections, presets.

export const AIDEN_REMOTE_BOT_SESSION_MAX_ENTRIES = 200;
export const AIDEN_REMOTE_BOT_SESSION_MAX_TEXT_CHARS = 100_000;
export const AIDEN_REMOTE_BOT_MESSAGE_MAX_CHARS = 32_000;
export const AIDEN_REMOTE_BOT_ROUTINES_MAX = 64;
export const AIDEN_REMOTE_BOT_PRESETS_MAX = 8;
export const AIDEN_REMOTE_BOT_SESSION_EVENT_TYPES = [
  "snapshot",
  "partial",
  "entry",
  "state",
  "question",
  "approval",
  "activity",
  "queued",
  "handoff",
  "access_request",
  "plan",
  "issues",
  "closed",
] as const;

export type AidenRemoteConnectCardStatus = "pending" | "connected" | "dismissed";

export type AidenRemoteBotSessionEntry =
  | {
      type: "message";
      id: string;
      role: "user" | "assistant";
      text: string;
      createdAt?: string;
      /** Routine name shown above a routine's turn. */
      label?: string;
      /** An assistant answer that was cut off. */
      interrupted?: true;
      /**
       * Contract revision 30, only for devices holding `bot:activity`: the
       * submission this person's own message was sent as (the send receipt's
       * and the queued list's `submissionId`), so a phone settles its
       * optimistic bubble exactly. Never on a routine's input or a question
       * answer, and omitted when the Mac no longer knows it.
       */
      submissionId?: string;
    }
  | {
      type: "connect_card";
      id: string;
      pluginId: string;
      name: string;
      iconId: string;
      reason: string;
      status: AidenRemoteConnectCardStatus;
    }
  | { type: "notice"; id: string; notice: "session_reset" }
  /**
   * A reply that failed. Clients show "I couldn't finish that reply."; on the
   * newest entry, Retry posts `retryText` as a new message with a new key.
   * `retryText` is omitted when there is nothing to resend.
   */
  | { type: "failed_turn"; id: string; createdAt?: string; retryText?: string }
  /** Revision 59, only for `bot:peers`: quiet exchange navigation, never message authority. */
  | {
      type: "peer";
      id: string;
      exchangeId: string;
      direction: "sent" | "received";
      peerBotId: string;
      peerName: string;
      messageKind: "request" | "question" | "status" | "fyi" | "result";
      createdAt?: string;
      final?: true;
    }
  /**
   * Contract revision 27, only for devices holding `bot:cards`: the Bot saved
   * something to its memory. Clients show a quiet "Memory updated" line.
   */
  /**
   * `text` (contract revision 71, only for `bot:memory-text` devices): what
   * the Bot wrote to its memory in that save, at most
   * `AIDEN_REMOTE_BOT_MEMORY_TEXT_MAX_CHARS` characters.
   */
  | { type: "memory_update"; id: string; createdAt?: string; text?: string }
  /**
   * Contract revision 27, only for devices holding `bot:cards`: a routine the
   * Bot suggested. A pending card is answered through
   * `POST /bots/{botId}/routine-proposals/{proposalId}/respond`.
   */
  | {
      type: "routine_proposal";
      id: string;
      proposalId: string;
      name: string;
      prompt: string;
      label: string;
      status: AidenRemoteBotRoutineProposalStatus;
      routineId?: string;
      createdAt?: string;
    }
  /**
   * Contract revision 45, only for devices holding `bot:images`: an image the
   * Bot shared. The bytes are read from
   * `GET /bots/{botId}/session/images/{id}`, never sent in the session.
   */
  | {
      type: "shared_image";
      id: string;
      name: string;
      mimeType: AidenRemoteBotSharedImageMimeType;
      /** Bytes, at most `AIDEN_REMOTE_BOT_SHARED_IMAGE_MAX_BYTES`. */
      size: number;
    }
  /**
   * Contract revision 61: `settings_change` only for `bot:settings-changes`
   * devices; `skill_proposal`, `lesson` and `memory_tidy` only for
   * `bot:suggestions` devices (`aiden-remote-bot-ux.ts`).
   */
  | AidenRemoteBotUxEntry;

/** Revision 45: the image types a Bot can share (`share_image` accepts PNG and JPEG). */
export const AIDEN_REMOTE_BOT_SHARED_IMAGE_MIME_TYPES = ["image/png", "image/jpeg"] as const;
export type AidenRemoteBotSharedImageMimeType =
  (typeof AIDEN_REMOTE_BOT_SHARED_IMAGE_MIME_TYPES)[number];
/** Revision 45: the largest image a session image read returns (the desktop's inline image limit). */
export const AIDEN_REMOTE_BOT_SHARED_IMAGE_MAX_BYTES = 8 * 1024 * 1024;
/** Revision 45: the longest image name on the wire. */
export const AIDEN_REMOTE_BOT_SHARED_IMAGE_NAME_MAX_CHARS = 255;

export const AIDEN_REMOTE_BOT_ROUTINE_PROPOSAL_STATUSES = [
  "pending",
  "accepted",
  "dismissed",
] as const;
export type AidenRemoteBotRoutineProposalStatus =
  (typeof AIDEN_REMOTE_BOT_ROUTINE_PROPOSAL_STATUSES)[number];
/** Session entry types that only `bot:cards` devices receive. */
export const AIDEN_REMOTE_BOT_CARD_ENTRY_TYPES = ["memory_update", "routine_proposal"] as const;

// --- Contract revision 27: Bot memory and proactivity.

// The host store enforces the same bounds on write and read (`BOT_MEMORY_LIMITS`),
// so every memory view a host can load is representable here and on phones.
export const AIDEN_REMOTE_BOT_MEMORY_ENTRY_MAX_CHARS = BOT_MEMORY_LIMITS.entryChars;
export const AIDEN_REMOTE_BOT_MEMORY_STORE_MAX_ENTRIES = BOT_MEMORY_LIMITS.maxEntries;
/** Revision 71: the most text one `memory_update` entry carries (one memory entry's bound). */
export const AIDEN_REMOTE_BOT_MEMORY_TEXT_MAX_CHARS = BOT_MEMORY_LIMITS.entryChars;
export const AIDEN_REMOTE_BOT_ROUTINE_NOTIFICATIONS_MAX = 100;
export const AIDEN_REMOTE_BOT_ROUTINE_NOTIFICATION_PREVIEW_MAX_CHARS = 160;

export interface AidenRemoteBotMemoryEntry {
  /** Content-addressed: first 16 hex of sha256(target + "\0" + text). */
  id: string;
  text: string;
}

export interface AidenRemoteBotMemoryStore {
  entries: AidenRemoteBotMemoryEntry[];
  usedChars: number;
  limitChars: number;
  overBudget: boolean;
}

/** `GET /bots/{botId}/memory`: what the Bot remembers (`bot:read` + `chat:read`). */
export interface AidenRemoteBotMemory {
  botId: string;
  revision: string;
  /** False when a memory file could not be read; only `clear` is offered. */
  readable: boolean;
  /** The Bot's own notes (MEMORY.md). */
  memory: AidenRemoteBotMemoryStore;
  /** What it knows about the person (USER.md). */
  user: AidenRemoteBotMemoryStore;
  /** Newest write, or null when nothing was ever saved. */
  updatedAt: string | null;
}

export type AidenRemoteBotMemoryTarget = "memory" | "user";

export type AidenRemoteBotMemoryEdit =
  | { kind: "replace"; target: AidenRemoteBotMemoryTarget; entryId: string; text: string }
  | { kind: "remove"; target: AidenRemoteBotMemoryTarget; entryId: string }
  | { kind: "clear" };

/** `POST /bots/{botId}/memory/edits` body (`Idempotency-Key` required). */
export interface AidenRemoteBotMemoryEditRequest {
  edit: AidenRemoteBotMemoryEdit;
}

export interface AidenRemoteBotMemoryEditResponse {
  ok: true;
  view: AidenRemoteBotMemory;
}

/** Error codes of `POST /bots/{botId}/memory/edits`. */
export const AIDEN_REMOTE_BOT_MEMORY_EDIT_ERRORS = [
  { status: 404, code: "memory_entry_not_found" },
  { status: 422, code: "memory_over_budget" },
  { status: 422, code: "memory_blocked" },
] as const;

/** `POST /bots/{botId}/routine-proposals/{proposalId}/respond` body. */
export interface AidenRemoteBotRoutineProposalRespondRequest {
  decision: "accept" | "dismiss";
}

/** The settled answer; the same on every repeat, from any device. */
export interface AidenRemoteBotRoutineProposalRespondResult {
  status: Exclude<AidenRemoteBotRoutineProposalStatus, "pending">;
  routineId?: string;
}

export interface AidenRemoteBotRoutineSuggestion {
  id: "daily-check-in";
  name: string;
  prompt: string;
  schedule: AidenRemoteBotRoutineSchedule;
  /** Host-formatted friendly schedule. */
  label: string;
}

/** `GET /bots/{botId}/routine-suggestions`: empty once the Bot has any routine. */
export interface AidenRemoteBotRoutineSuggestionList {
  suggestions: AidenRemoteBotRoutineSuggestion[];
}

export const AIDEN_REMOTE_BOT_ROUTINE_NOTIFICATION_KINDS = [
  "routine",
  "issue",
  "peer",
  "message",
] as const;
export type AidenRemoteBotNotificationKind =
  (typeof AIDEN_REMOTE_BOT_ROUTINE_NOTIFICATION_KINDS)[number];

/**
 * One item the phone feed may announce once. Routine results are the
 * revision-27 shape (`kind` absent means `"routine"`); contract revision 42
 * adds `kind: "issue"` for a "Needs you" card a `bot:issues` device receives,
 * whose `routineName` is the card's title and which carries no `routineId` or
 * `status`.
 */
export interface AidenRemoteBotRoutineNotification {
  /** The routine run id; clients post `aiden.bot-routine.<id>` once. */
  id: string;
  /** Revision 42 adds issue; revision 54 adds message; absent means routine. */
  kind?: AidenRemoteBotNotificationKind;
  botId: string;
  botName: string;
  /** Routine results only. */
  routineId?: string;
  /** The item's title: the routine's name, or an issue's title. */
  routineName: string;
  /** Routine results only: how the run ended. */
  status?: "succeeded" | "failed";
  finishedAt: string;
  /** First 160 characters of the reply (redacted), or a fixed failure line. */
  preview: string;
}

/** `GET /bots/routine-notifications?since=`: newest first, at most 100. */
export interface AidenRemoteBotRoutineNotificationList {
  notifications: AidenRemoteBotRoutineNotification[];
  /** Host time; pass it as the next `since`. */
  now: string;
}

// --- Contract revision 30: Bot chat activity.

export const AIDEN_REMOTE_BOT_ACTIVITY_APP_MAX_CHARS = 40;
export const AIDEN_REMOTE_BOT_QUEUED_MAX = 20;
export const AIDEN_REMOTE_BOT_WHEN_BUSY_MODES = ["steer", "queue"] as const;
export type AidenRemoteBotWhenBusy = (typeof AIDEN_REMOTE_BOT_WHEN_BUSY_MODES)[number];
const AIDEN_REMOTE_BOT_ACTIVITY_PHASE = /^[a-z][a-z_]{0,31}$/u;
const AIDEN_REMOTE_BOT_SUBMISSION_ID = /^[A-Za-z0-9._:-]{1,64}$/u;

/** What a Bot in a running turn is doing (spec §5). Exactly these keys cross the wire (§11). */
export interface AidenRemoteBotSessionActivity {
  /** A §5 phase id. Clients render an id they do not know as `working`. */
  phase: string;
  /** The connection's label for `app`, at most 40 code points. */
  app?: string;
  /** When the turn started: the Mac's clock, milliseconds since 1970. */
  startedAt: number;
}

/** A message waiting for the running turn: `steer` joins it, `queue` runs after it. */
export interface AidenRemoteBotQueuedMessage {
  submissionId: string;
  mode: AidenRemoteBotWhenBusy;
  text: string;
}

/** A Bot's Chat activity choice (spec §7). */
export interface AidenRemoteBotChatActivity {
  level: BotChatActivityLevel;
  wording: BotChatActivityWording;
}

/** State of a Bot's one durable conversation. */
export interface AidenRemoteBotSessionStateView {
  state: AidenRemoteBotSessionStateKind;
  /** True exactly when `state` is `interrupted`. */
  interrupted: boolean;
  /** Only while interrupted: why Resume is refused. */
  blocked?: AidenRemoteBotSessionBlockedReason;
}

/** One option of an A–E quick-reply question. */
export interface AidenRemoteBotQuestionOption {
  label: string;
  description: string;
}

/** One question of a Bot's quick-reply card (the legacy `ask_user_question` shape). */
export interface AidenRemoteBotQuestionItem {
  question: string;
  header: string;
  multiSelect: boolean;
  options: AidenRemoteBotQuestionOption[];
}

/** A question the Bot is waiting on. Answered by `waitId`, once. */
export interface AidenRemoteBotQuestion {
  waitId: string;
  toolCallId: string;
  questions: AidenRemoteBotQuestionItem[];
}

/**
 * A tool call the Bot is waiting to have approved. Answered once, by `waitId`,
 * through `POST /approvals/{waitId}/respond` (`approval:respond` plus
 * `bot:read` and `bot:write`). `canAllow` false: a phone may only deny it
 * (Computer Use is allowed on the Mac).
 */
export type AidenRemoteBotAllowedEntry =
  | { id: string; kind: "rule"; what: string; addedAt: string; uses: number; lastUsedAt?: string }
  | { id: string; kind: "folder"; what: string; addedAt: string };
export interface AidenRemoteBotAllowedList {
  botId: string;
  entries: AidenRemoteBotAllowedEntry[];
  nextCursor?: string;
}
export const AIDEN_REMOTE_BOT_ALLOWED_PAGE_SIZE = 50;

export interface AidenRemoteBotApproval {
  waitId: string;
  toolCallId: string;
  toolName: string;
  summary: string;
  canAllow: boolean;
  /** Only bot:allowed holders, on an offered card. Never the private class key. */
  alwaysCount?: number;
  /** Contract revision 61, only for `approval:cards` holders: the typed card. Its Always button only for `bot:allowed` holders. */
  card?: ApprovalCard;
}

/**
 * `POST /bots/{botId}/questions/{waitId}/answer`: the same body as a workspace
 * chat's question response. The `Idempotency-Key` header is the request UUID.
 */
export type AidenRemoteBotQuestionAnswerRequest = AidenRemoteQuestionRespondRequest;

/** The same receipt on every repeat of one request UUID. */
export interface AidenRemoteBotQuestionAnswerReceipt {
  waitId: string;
}

export const AIDEN_REMOTE_BOT_HANDOFF_KINDS = ["action", "sign_in"] as const;
export type AidenRemoteBotHandoffKind = (typeof AIDEN_REMOTE_BOT_HANDOFF_KINDS)[number];
export const AIDEN_REMOTE_BOT_HANDOFF_OUTCOMES = ["done", "skipped"] as const;
export type AidenRemoteBotHandoffOutcome = (typeof AIDEN_REMOTE_BOT_HANDOFF_OUTCOMES)[number];

/**
 * Contract revision 37, only for `bot:handoffs` devices: a step the Bot hands
 * back to the person ("Your turn: …"), answered once by `waitId` with Done or
 * Skip. A `sign_in` hand-off is finished on the Mac (the Bot's own browser);
 * a phone may only skip it or ask the Mac to open it.
 */
export interface AidenRemoteBotHandoff {
  waitId: string;
  kind: AidenRemoteBotHandoffKind;
  /** The card's title after "Your turn: ". */
  action: string;
  why?: string;
  /** An https page that helps. */
  open?: { url: string };
  /**
   * Contract revision 40: present, as `false`, only on a card whose answer
   * may carry no note (a password-or-code rule opened it). Absent means a
   * note is welcome.
   */
  takesNote?: false;
  /**
   * Contract revision 43: present, as `true`, only on an action card whose
   * step is on the Bot's own browser or computer, for a device holding
   * `bot:handoff-on-mac`. Such a card never carries `open`; the device offers
   * Finish on your Mac (`open-on-mac`) beside Done and Skip.
   */
  onMac?: true;
}

/** `POST /bots/{botId}/handoffs/{waitId}/answer`. A non-blank `note` is at most 4,000 characters. */
export interface AidenRemoteBotHandoffAnswerRequest {
  outcome: AidenRemoteBotHandoffOutcome;
  note?: string;
}

/** The same receipt on every repeat of one request UUID. */
export interface AidenRemoteBotHandoffAnswerReceipt {
  waitId: string;
}

/**
 * `POST /bots/{botId}/handoffs/{waitId}/open-on-mac`: whether the Mac brought
 * the card forward (the Bot's chat, and for a sign-in the Bot's own browser
 * when it has one). It posts no notification.
 */
export interface AidenRemoteBotHandoffOpenOnMacReceipt {
  waitId: string;
  opened: boolean;
}

/** Revision 55, only for devices holding bot:access-requests. */
export interface AidenRemoteBotAccessRequest {
  waitId: string;
  target: "folder" | "whole_mac";
  label: string;
  place?: string;
  why: string;
  choices: BotAccessChoice[];
  /** Revision 57, only holders of both bot:allowed and bot:access-requests. */
  approvalCount?: number;
}
export interface AidenRemoteBotAccessAnswerRequest {
  choice: BotAccessChoice;
}
export interface AidenRemoteBotAccessAnswerReceipt {
  answered: true;
  savedForFuture?: true;
}

// --- Contract revision 42: Bot issues on phones (`bot:issues`).

/** Host issue kinds; access_needed requires the revision-55 opt-in. */
export const AIDEN_REMOTE_BOT_ISSUE_KINDS = [
  "preflight_failed",
  "routine_failed",
  "routine_paused",
  "run_stalled",
  "access_needed",
] as const;

export type AidenRemoteBotIssueKind = (typeof AIDEN_REMOTE_BOT_ISSUE_KINDS)[number];

/**
 * One action a phone may take on a card. `open_settings` is desktop-only (its
 * sections are the Bot's Advanced page and Providers settings), so it never
 * crosses the wire: a card that offered only that shows "Open on your Mac".
 */
export type AidenRemoteBotIssueAction = Exclude<BotIssueAction, { kind: "open_settings" }>;

/** How many issues one session projects (the store keeps up to 8 open and 50 settled). */
export const AIDEN_REMOTE_BOT_ISSUE_MAX =
  BOT_ISSUE_LIMITS.openPerBot + BOT_ISSUE_LIMITS.retainedResolved;

/**
 * Contract revision 42, only for `bot:issues` devices: one host-owned "Needs
 * you" card. The Bot's model never raises one, and `open_settings` is not sent
 * as an action. `title` is at most 80 characters and `body` at most 280 (the
 * same bounds the desktop card uses).
 */
export interface AidenRemoteBotIssue {
  id: string;
  kind: AidenRemoteBotIssueKind;
  title: string;
  body: string;
  routineId?: string;
  /** Offered actions in card order, at most two; the last one is primary. */
  actions: AidenRemoteBotIssueAction[];
  createdAt: string;
  /** Settled issues carry `true` and offer no action a phone may take. */
  resolved: boolean;
}

/** `POST /bots/{botId}/issues/{issueId}/act`. */
export interface AidenRemoteBotIssueActRequest {
  action: AidenRemoteBotIssueAction;
}

/**
 * `{ result: "done" }` when the host carried the action out (and settled the
 * card, unless the action only opens a surface), `{ result: "not_open" }` when
 * the issue is gone or already settled.
 */
export interface AidenRemoteBotIssueActReceipt {
  result: "done" | "not_open";
}

/** Revision 56. Display-only plan; private authorization and runtime identities stay on the host. */
export interface AidenRemoteBotPlan {
  planId: string;
  status: "pending" | "active" | "finished" | "stopped" | "expired";
  title: string;
  why: string;
  steps: { text: string; status: "pending" | "done" | "skipped" }[];
  items: { line: string; details: string[]; used?: number; max?: number }[];
  expiresAt?: string;
  from?: string;
}
export interface AidenRemoteBotPlanRespondRequest {
  decision: "approve" | "not_now" | "stop";
}
export interface AidenRemoteBotPlanRespondReceipt {
  planId: string;
  status: Exclude<AidenRemoteBotPlan["status"], "pending">;
}

/** `GET /bots/{botId}/session`: the newest entries plus the in-flight partial. */
export interface AidenRemoteBotSession extends AidenRemoteBotSessionStateView {
  botId: string;
  /** Changes whenever the Bot's session is reopened on the host. */
  epoch: string;
  /** Last event sequence folded into this snapshot, within `epoch`. */
  seq: number;
  /** In-flight assistant text of the running (or paused) turn. */
  partial?: string;
  entries: AidenRemoteBotSessionEntry[];
  hasOlder: boolean;
  /** The question the Bot is waiting on, or null. */
  question: AidenRemoteBotQuestion | null;
  /** The oldest tool approval the Bot is waiting on, or null. */
  approval: AidenRemoteBotApproval | null;
  /** Revision 30, only for `bot:activity` devices: what the running turn is doing, or null. */
  activity?: AidenRemoteBotSessionActivity | null;
  /** Revision 30, only for `bot:activity` devices: the person's messages waiting for the turn. */
  queued?: AidenRemoteBotQueuedMessage[];
  /** Revision 37, only for `bot:handoffs` devices: the hand-off the Bot is waiting on, or null. */
  handoff?: AidenRemoteBotHandoff | null;
  accessRequest?: AidenRemoteBotAccessRequest | null;
  /** Present only for bot:plans holders; null clears the current card. */
  plan?: AidenRemoteBotPlan | null;
  /** Revision 42, only for `bot:issues` devices: the Bot's issue cards, oldest first. */
  issues?: AidenRemoteBotIssue[];
}

/**
 * Revision 67, `GET /bots/{botId}/session/entries?before=&limit=`: the entries
 * just older than `before`, oldest first, as the device's session shows them.
 * `epoch` is the session the page belongs to; a page from another epoch does
 * not join the transcript the device holds.
 */
export interface AidenRemoteBotSessionEntriesPage {
  botId: string;
  epoch: string;
  entries: AidenRemoteBotSessionEntry[];
  hasOlder: boolean;
}

export const AIDEN_REMOTE_BOT_SESSION_PAGE_DEFAULT_LIMIT = 50;

export const AIDEN_REMOTE_BOT_QUEUED_WITHDRAW_OUTCOMES = ["withdrawn", "started", "gone"] as const;
/**
 * Revision 67, `POST /bots/{botId}/queued/{submissionId}/withdraw`: what
 * became of the queued message. `started` means its turn already began, so it
 * stays in the chat; `gone` means the host no longer has it to take back.
 */
export interface AidenRemoteBotQueuedWithdrawReceipt {
  submissionId: string;
  outcome: (typeof AIDEN_REMOTE_BOT_QUEUED_WITHDRAW_OUTCOMES)[number];
}

export type AidenRemoteBotSessionEventPayload =
  | { type: "snapshot"; payload: { session: AidenRemoteBotSession } }
  | { type: "partial"; payload: { text: string } }
  | { type: "entry"; payload: { entry: AidenRemoteBotSessionEntry } }
  | { type: "state"; payload: AidenRemoteBotSessionStateView }
  | { type: "question"; payload: { question: AidenRemoteBotQuestion | null } }
  | { type: "approval"; payload: { approval: AidenRemoteBotApproval | null } }
  | { type: "activity"; payload: { activity: AidenRemoteBotSessionActivity | null } }
  | { type: "queued"; payload: { queued: AidenRemoteBotQueuedMessage[] } }
  | { type: "plan"; payload: { plan: AidenRemoteBotPlan | null } }
  | { type: "access_request"; payload: { accessRequest: AidenRemoteBotAccessRequest | null } }
  | { type: "handoff"; payload: { handoff: AidenRemoteBotHandoff | null } }
  | { type: "issues"; payload: { issues: AidenRemoteBotIssue[] } }
  | { type: "closed"; payload: Record<string, never> };

/** One frame of `GET /bots/{botId}/session/events`. */
export type AidenRemoteBotSessionEvent = {
  protocolVersion: typeof AIDEN_REMOTE_PROTOCOL_VERSION;
  botId: string;
  epoch: string;
  seq: number;
} & AidenRemoteBotSessionEventPayload;

export interface AidenRemoteBotMessageRequest {
  text: string;
  /** Revision 30, only on hosts announcing `bot-activity-v1`. Absent queues, as before. */
  whenBusy?: AidenRemoteBotWhenBusy;
  /** Revision 33, only on hosts announcing `bot-attachments-v1`: staged uploads, sent once. */
  attachmentIds?: string[];
}

export interface AidenRemoteBotMessageReceipt extends AidenRemoteBotSessionStateView {
  submissionId: string;
  deduped: boolean;
}

export type AidenRemoteBotRoutineSchedule =
  | { kind: "once"; date: string; time: string }
  | { kind: "daily"; time: string }
  | { kind: "weekdays"; time: string }
  | { kind: "weekly"; days: number[]; time: string }
  | { kind: "monthly"; day: number; time: string };

export const AIDEN_REMOTE_BOT_ROUTINE_RESULTS = [
  "success",
  "error",
  "silent",
  "blocked",
  "skipped",
] as const;

export interface AidenRemoteBotRoutine {
  id: string;
  botId: string;
  name: string;
  /** "What should it do?" */
  message: string;
  /** Null only for a stored routine whose schedule became unreadable. */
  schedule: AidenRemoteBotRoutineSchedule | null;
  timezone: string;
  /** Host-formatted friendly schedule, e.g. "Weekdays at 8:00 AM". */
  label: string;
  enabled: boolean;
  nextRunAt?: string;
  lastRunAt?: string;
  lastResult?: (typeof AIDEN_REMOTE_BOT_ROUTINE_RESULTS)[number];
  lastError?: string;
  updatedAt: string;
  /** `If-Match` token for PATCH and DELETE. */
  revision: string;
}

export interface AidenRemoteBotRoutineList {
  routines: AidenRemoteBotRoutine[];
}

export interface AidenRemoteBotRoutineCreateRequest {
  name: string;
  schedule: AidenRemoteBotRoutineSchedule;
  message: string;
  timezone?: string;
}

export interface AidenRemoteBotRoutineUpdateRequest {
  name?: string;
  schedule?: AidenRemoteBotRoutineSchedule;
  message?: string;
  timezone?: string;
  enabled?: boolean;
}

export interface AidenRemoteBotConnectionRequest {
  pluginId: string;
}

export interface AidenRemoteBotConnectionRequestReceipt {
  pluginId: string;
  name: string;
  status: "sent";
}

export interface AidenRemoteBotConnectionChip {
  pluginId: string;
  name: string;
  iconId: string;
}

export interface AidenRemoteBotPreset {
  id: string;
  name: string;
  subtitle: string;
  avatar: AidenRemoteBotAvatarRecipe;
  suggestedConnections: AidenRemoteBotConnectionChip[];
  suggestedRoutine?: { name: string; label: string };
}

export interface AidenRemoteBotPresetList {
  presets: AidenRemoteBotPreset[];
}

export interface AidenRemoteBotPresetCreateRequest {
  presetId: string;
}

export interface AidenRemoteBotPresetCreateResult {
  /** True only for the request that made the Bot. */
  created: boolean;
  bot: AidenRemoteBotSummary;
}

/** Revision 16: one child stop and the refreshed current-turn roster it returns. */
export interface AidenRemoteChatAgentInterruptFixture {
  agentId: string;
  response: AidenRemoteChatAgentRoster;
}

export interface AidenRemoteDeviceCapabilitiesUpdateFixture {
  request: AidenRemoteDeviceCapabilitiesUpdateRequest;
  response: AidenRemoteDeviceCapabilitiesUpdateResponse;
}

export interface AidenRemoteLegacyNonNegotiatingFixture {
  pairingExchange: {
    protocolVersion: typeof AIDEN_REMOTE_PROTOCOL_VERSION;
    instanceId: string;
    deviceId: string;
    credential: string;
    capabilities: (typeof AIDEN_REMOTE_LEGACY_CAPABILITIES)[number][];
    displayName?: string;
    endpoint: string;
    serverSpkiSha256: string;
  };
  server: {
    protocolVersion: typeof AIDEN_REMOTE_PROTOCOL_VERSION;
    instanceId: string;
    name: string;
    appVersion: string;
    capabilities: (typeof AIDEN_REMOTE_LEGACY_CAPABILITIES)[number][];
    connectionMode: "lan" | "tailscale" | "both";
    minimumClientVersion?: string;
    serverTime: string;
  };
}

export interface AidenRemoteContractFixture {
  contractRevision: number;
  protocolVersion: typeof AIDEN_REMOTE_PROTOCOL_VERSION;
  generated: false;
  notice: string;
  capabilities: AidenRemoteCapability[];
  health: { ok: true; protocolVersion: typeof AIDEN_REMOTE_PROTOCOL_VERSION };
  pairingBootstrap: {
    protocolVersion: typeof AIDEN_REMOTE_PROTOCOL_VERSION;
    instanceId: string;
    endpoint: string;
    serverSpkiSha256: string;
    secret: string;
    expiresAt: string;
  };
  pairingExchange: {
    protocolVersion: typeof AIDEN_REMOTE_PROTOCOL_VERSION;
    instanceId: string;
    deviceId: string;
    credential: string;
    capabilities: AidenRemoteCapability[];
    displayName: string;
    endpoint: string;
    serverSpkiSha256: string;
  };
  server: {
    protocolVersion: typeof AIDEN_REMOTE_PROTOCOL_VERSION;
    instanceId: string;
    name: string;
    appVersion: string;
    capabilities: AidenRemoteCapability[];
    serverCapabilities: AidenRemoteCapability[];
    connectionMode: "lan" | "tailscale" | "both";
    minimumClientVersion?: string;
    features: string[];
    serverTime: string;
    /** Revision 71: what kind of computer answers. */
    host?: AidenRemoteServerHost;
  };
  chatSummaries: AidenRemoteChatSummaryPage;
  workspaces: unknown;
  browser: unknown;
  chat: AidenRemoteChatProjection;
  turnStart: unknown;
  streamStatus: unknown;
  streamApproval: unknown;
  streamInput: {
    request: AidenRemoteStreamInputRequest;
    response: AidenRemoteStreamInputResult;
  };
  question: {
    pending: AidenRemotePendingQuestion;
    respondRequest: AidenRemoteQuestionRespondRequest;
    respondResponse: AidenRemoteQuestionRespondResponse;
  };
  chatSkills: AidenRemoteSkillCatalog;
  events: AidenRemoteStreamEvent[];
  fileIndex: unknown;
  fileDocument: unknown;
  git: unknown;
  scheduledTask: unknown;
  scheduleSettings: unknown;
  scheduleRunAccepted: unknown;
  scheduleRun: unknown;
  scheduleRunNotification: unknown;
  speechStatus: unknown;
  speechTranscription: unknown;
  botSummary: AidenRemoteBotSummary;
  botMessagingDetail?: AidenRemoteBotDetail;
  botMessagingPatch?: AidenRemoteBotIdentityPatchRequest;
  botMessagingSettings?: { enabled: boolean };
  botMessageNotification?: AidenRemoteBotRoutineNotification;
  botList: AidenRemoteBotList;
  botDetail: AidenRemoteBotDetail;
  botAvatar: AidenRemoteBotAvatarView;
  botCreate: AidenRemoteBotCreateFixture;
  botIdentity: AidenRemoteBotIdentityFixture;
  botConversation: AidenRemoteBotConversationItem;
  botConversations: AidenRemoteBotConversationPage;
  botConversationQuery: AidenRemoteBotConversationQuery;
  botChatCreate: AidenRemoteBotChatCreateFixture;
  botCapabilityCatalog: AidenRemoteBotCapabilityCatalog;
  botPolicy: AidenRemoteBotAccessView;
  botPolicyUpdate: AidenRemoteBotPolicyUpdateFixture;
  botAvatarUpload: AidenRemoteBotAvatarUploadFixture;
  botAvatarMetadata: AidenRemoteBotAvatarAsset;
  botSession: AidenRemoteBotSession;
  botSessionNeedsModel: AidenRemoteBotSession;
  botSessionEvents: AidenRemoteBotSessionEvent[];
  botSessionSend: { request: AidenRemoteBotMessageRequest; response: AidenRemoteBotMessageReceipt };
  botSessionResume: { request: Record<string, never>; response: AidenRemoteBotSessionStateView };
  botSessionDismiss: { request: Record<string, never>; response: AidenRemoteBotSessionStateView };
  botSessionQuestionAnswer: {
    request: AidenRemoteBotQuestionAnswerRequest;
    response: AidenRemoteBotQuestionAnswerReceipt;
  };
  botRoutines: AidenRemoteBotRoutineList;
  botRoutineCreate: {
    request: AidenRemoteBotRoutineCreateRequest;
    response: AidenRemoteBotRoutine;
  };
  botRoutineUpdate: {
    request: AidenRemoteBotRoutineUpdateRequest;
    response: AidenRemoteBotRoutine;
  };
  botConnectionRequest: {
    request: AidenRemoteBotConnectionRequest;
    response: AidenRemoteBotConnectionRequestReceipt;
  };
  botPresets: AidenRemoteBotPresetList;
  botPresetCreate: {
    request: AidenRemoteBotPresetCreateRequest;
    response: AidenRemoteBotPresetCreateResult;
  };
  /** Revision 27: `GET /bots/{botId}/memory`. */
  botMemory: AidenRemoteBotMemory;
  /** Revision 27: one memory edit and the route's error codes. */
  botMemoryEdit: {
    request: AidenRemoteBotMemoryEditRequest;
    response: AidenRemoteBotMemoryEditResponse;
    errors: Array<{ status: number; code: string }>;
  };
  /** Revision 27: answering a routine proposal. */
  botRoutineProposalRespond: {
    request: AidenRemoteBotRoutineProposalRespondRequest;
    response: AidenRemoteBotRoutineProposalRespondResult;
  };
  botRoutineSuggestions: AidenRemoteBotRoutineSuggestionList;
  botRoutineNotifications: AidenRemoteBotRoutineNotificationList;
  /** Revision 27: a session as a `bot:cards` device sees it. */
  botSessionCards: AidenRemoteBotSession;
  /** Revision 30: activity sessions, frames, Chat activity and the phase table every client draws. */
  botActivity?: AidenRemoteBotActivityFixture;
  /** Revision 33 (`bot-attachments-v1`): a message carrying staged uploads. */
  botAttachments?: AidenRemoteBotAttachmentsFixture;
  /** Revision 37 (`bot:handoffs`): hand-offs and pause, for holders and as legacy devices see them. */
  botHandoffs?: AidenRemoteBotHandoffsFixture;
  botAccessRequests?: AidenRemoteBotAccessRequestsFixture;
  botPlans?: AidenRemoteBotPlansFixture;
  botAllowed?: AidenRemoteBotAllowedFixture;
  /** Revision 42 (`bot:issues`): issue cards, their frames, the act route and the phone notification. */
  botIssues?: AidenRemoteBotIssuesFixture;
  /** Revision 39 (`schedule:cards`): scheduled-task approval cards and the cards every reader rejects. */
  scheduleCards?: AidenRemoteScheduleCardsFixture;
  /** Revision 45 (`bot:images`): a shared image as holders and other devices see it, and its byte route. */
  botImages?: AidenRemoteBotImagesFixture;
  browserRecordings?: AidenRemoteBrowserRecordingsFixture;
  /** Revision 47 (`spending-limits-v1`): spending status, Allow more and the refusals. */
  spending?: AidenRemoteSpendingFixture;
  /** Revision 49 (`chat:jobs`): a chat's jobs, a stop, and an unknown job. */
  backgroundJobs?: AidenRemoteBackgroundJobsFixture;
  /** Revision 50 (`attachments:raw`): one picture sent as its own bytes, and the refusal without the grant. */
  rawUploads?: AidenRemoteRawUploadsFixture;
  /** Revision 53 (`chat:new-worktree`): an empty chat moved into a new worktree, and a chat with messages refused. */
  chatNewWorktree?: AidenRemoteChatNewWorktreeFixture;
  /** Revision 60: a user message Aiden Live sent ("By voice"), and values clients must ignore. */
  voiceInput?: AidenRemoteVoiceInputFixture;
  /** Revision 62: which cancelled steps read as stopped by the person, and which stay issues. */
  stoppedSteps?: AidenRemoteStoppedStepsFixture;
  /** Revision 63: a job stopped after its chat went quiet, beside one the person stopped. */
  backgroundJobsChatSettled?: AidenRemoteBackgroundJobsChatSettledFixture;
  /** Revision 64 (`chat:continue-in-new-chat`): a missing-folder refusal with and without details, and the continue fork. */
  continueInNewChat?: AidenRemoteContinueInNewChatFixture;
  /** Revision 65 (`stream:snapshot-reasons`): reader-local gap snapshot replay, legacy reason-less projection, and provider reset. */
  streamRecovery?: AidenRemoteStreamRecoveryFixture;
  /** Revision 70 (`chat:agent-slider`): a `/models` slider, the turn a stop sends, and the chat it leaves. */
  agentSlider?: AidenRemoteAgentSliderFixture;
  /** Revision 71: Bot recency and memory text, keep-awake, spend by Bot and workspace artifacts. */
  phoneDirection?: AidenRemotePhoneDirectionFixture;
  /** Revision 72 (`live:voice`): Live status both ways, a started call, and the events a call sends. */
  liveVoice?: AidenRemoteLiveVoiceFixture;
  /** Revision 73 (`agents:worktrees`): an agent roster carrying sanitized worktree metadata. */
  agentWorktrees?: AidenRemoteAgentWorktreesFixture;
  /** Revision 73 (`agents:background-v1`): a roster with background execution and a completion notice projection. */
  agentBackground?: AidenRemoteAgentBackgroundFixture;
  /** Revision 73 (`agents:control-v1`): steer & discard-worktree request bodies and resulting roster. */
  agentControl?: AidenRemoteAgentControlFixture;
  /** Revision 73 (`agents:questions-v1`): pending question roster entry and answer request body. */
  agentQuestions?: AidenRemoteAgentQuestionsFixture;
  /** Revision 73 (`agents:acceptance-v1`): verifying milestone and closed-enum acceptance status. */
  agentAcceptance?: AidenRemoteAgentAcceptanceFixture;
  /** Revision 73 (`agents:custom-v1`): sanitized custom agent display slug. */
  agentCustom?: AidenRemoteAgentCustomFixture;
  /** Revision 73 (`agents:usage-v1`): sanitized model label, effort, and numeric usage summary. */
  agentUsage?: AidenRemoteAgentUsageFixture;
  /** Revision 73 (`agents:watchdog-v1`): closed opt-in watchdog status enum. */
  agentWatchdog?: AidenRemoteAgentWatchdogFixture;
  /** Revision 73 (`agents:workflows-v1`): closed workflow lane/stage summary and milestones. */
  agentWorkflows?: AidenRemoteAgentWorkflowsFixture;
  /** Revision 73 (`agents:workflow-resume-v1`): stage_reused milestone and canResumeWorkflow flag. */
  agentWorkflowResume?: AidenRemoteAgentWorkflowResumeFixture;
  /** Revision 74 (`inbox:events`, `runs:prompt-snapshot`): phone invalidation hints and direct prompt snapshots. */
  seamlessSync?: AidenRemoteSeamlessSyncFixture;
  taskProgress: AidenRemoteChatTaskProgress;
  agentRoster: AidenRemoteChatAgentRoster;
  agentInterrupt: AidenRemoteChatAgentInterruptFixture;
  deviceCapabilitiesUpdate: AidenRemoteDeviceCapabilitiesUpdateFixture;
  chatProgressEvents: AidenRemoteStreamEvent[];
  legacyNonNegotiating: AidenRemoteLegacyNonNegotiatingFixture;
  error: AidenRemoteErrorEnvelope;
  /** Revision 19: `GET /health?detail=host`. */
  hostHealth?: AidenRemoteHostHealth;
  /** Revision 19: a `GET /host/events` sequence opening with its snapshot. */
  hostFeedEvents?: AidenRemoteHostFeedFixtureEvent[];
  /** Revision 19: one complete run stream, ending with `run.ended`. */
  runEvents?: AidenRemoteHostFeedFixtureEvent[];
  /**
   * Revision 19: one `GET /chats/{chatId}/messages` page. Since revision 23
   * it also carries the chat metadata (`chat-messages-window-metadata-v1`).
   */
  messagesWindow?: {
    chatId: string;
    revision: string;
    messages: unknown[];
    hasOlder: boolean;
    workspaceId?: string;
    botId?: string;
    title?: string;
    providerId?: string;
    modelId?: string;
    createdAt?: string;
    updatedAt?: string;
    titlePending?: true;
  };
  /** Revision 19: a run-control loser's `409 approval_resolved`. */
  runControlError?: AidenRemoteErrorEnvelope;
  /** Revision 20, `pairing-requests-v1`: desktop connection request shapes and match-code vectors. */
  pairingRequests?: AidenRemotePairingRequestsFixture;
  /**
   * Revision 24, `phone-run-control-v1`: a foreign run as a phone holding the
   * phone-scoped run subset sees it (phone approval projection, no details).
   */
  phoneRunEvents?: AidenRemoteHostFeedFixtureEvent[];
  /** Revision 21, `chat-fork-v1` and `chat-fork-summary-v1`: fork requests, responses and a summary cancel. */
  chatFork?: AidenRemoteChatForkFixture;
  /** Revision 26, `mobile-simulators-v1`: listing shapes, input vectors and an MJPEG sample for phones. */
  mobileSimulators?: AidenRemoteMobileSimulatorsFixture;
}

/** One shared input vector: a viewer command, the last screen config, and the packet it sends. */
export interface AidenRemoteMobileSimulatorInputVector {
  command: Record<string, unknown>;
  screen?: { width: number; height: number; orientation: string };
  tag: number;
  payload: Record<string, unknown>;
}

export interface AidenRemoteMobileSimulatorsFixture {
  feature: typeof AIDEN_REMOTE_MOBILE_SIMULATORS_FEATURE;
  capability: AidenRemoteMobileSimulatorCapability;
  listing: Record<string, unknown>;
  sharingOff: Record<string, unknown>;
  openResponse: { device: Record<string, unknown> };
  shutdownResponse: { ok: true };
  hubRoutes: { mjpeg: string; config: string; input: string };
  inputMessages: AidenRemoteMobileSimulatorInputVector[];
  screenConfigs: Array<{
    tag: number;
    payload: Record<string, unknown>;
    screen: Record<string, unknown> | null;
  }>;
  mjpeg: {
    contentType: string;
    streamBase64: string;
    framesBase64: string[];
    unlengthedStreamBase64: string;
    unlengthedFramesBase64: string[];
  };
  refusal: AidenRemoteErrorEnvelope;
}

export interface AidenRemoteChatForkFixtureExchange {
  request: { messageId: string; position: "after" | "before"; summary?: { focus?: string } };
  response: AidenRemoteChatForkResult;
}

export interface AidenRemoteChatForkFixture {
  features: string[];
  /** A fork after a reply that asks for a summary. */
  fork: AidenRemoteChatForkFixtureExchange;
  /** A fork before a prompt, whose response returns the prompt to edit. */
  editFork: AidenRemoteChatForkFixtureExchange;
  /** Settled summaries a Chat read can carry. */
  summaryStates: AidenRemoteChatForkSummaryProjection[];
  summaryCancel: { cancelled: boolean };
}

/** One status poll answer; only `approved` carries the sealed grant envelope. */
export interface AidenRemotePairingRequestStatusFixture {
  requestId: string;
  state: "pending" | "approved" | "denied" | "expired" | "cancelled";
  expiresAt: string;
  envelope?: {
    kind: "aiden-pairing-request-v1";
    protocolVersion: 1;
    requestId: string;
    expiresAt: string;
    hostPublicKey: string;
    salt: string;
    nonce: string;
    ciphertext: string;
    tag: string;
  };
}

/** Contract fixture section for `/pairing/requests*` (feature `pairing-requests-v1`). */
export interface AidenRemotePairingRequestsFixture {
  feature: typeof AIDEN_REMOTE_PAIRING_REQUESTS_FEATURE;
  create: {
    request: {
      deviceName: string;
      deviceType: "mac" | "linux";
      publicKey: string;
      clientVersion?: string;
    };
    response: { requestId: string; pollSecret: string; expiresAt: string; hostCommitment: string };
  };
  reveal: { request: { requesterNonce: string }; response: { hostNonce: string } };
  status: AidenRemotePairingRequestStatusFixture[];
  error: AidenRemoteErrorEnvelope;
  matchCodeVectors: {
    requesterPublicKey: string;
    serverSpkiSha256: string;
    requestId: string;
    requesterNonce: string;
    hostNonce: string;
    hostCommitment: string;
    matchCode: string;
  }[];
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
}

/** Envelope shared by the host feed and run streams in fixtures. */
export interface AidenRemoteHostFeedFixtureEvent {
  protocolVersion: typeof AIDEN_REMOTE_PROTOCOL_VERSION;
  streamId: string;
  sequence: number;
  timestamp: string;
  type: string;
  terminal: boolean;
  payload: Record<string, unknown>;
}

export const AIDEN_REMOTE_FORBIDDEN_WIRE_KEYS = new Set([
  "authorization",
  "credentialDigest",
  "providerFingerprint",
  "mcpServerBindings",
  "folderPath",
  "repositoryPath",
  "worktreePath",
  "worktreeGitDir",
  "ownershipToken",
  "worktreeDevice",
  "worktreeInode",
  "createdFromHead",
  "canonicalPath",
  "absolutePath",
  "scriptPath",
  "managedHomePath",
  "managedWorkspacePath",
  "workspacePath",
  "botHomePath",
  "systemPrompt",
  "skillContent",
  "skillContents",
  "skillPath",
  "skillPaths",
  "providerCredential",
  "mcpCredential",
  "connectionCredential",
  "authorizationHeader",
  "providerHeaders",
  "mcpHeaders",
  "connectionHeaders",
  "providerApiKey",
  "mcpApiKey",
  "connectionApiKey",
  "credentialMaterial",
  "assetFilename",
  "avatarAssetFilename",
  "temporaryAssetURL",
  "temporaryURL",
  "environment",
  "stdout",
  "stderr",
  "modelResponseAliases",
  "modelScope",
  "watchdogGuidance",
  "watchdogFindings",
  "watchdogDigest",
  "watchdogPrompt",
  "watchdogReason",
  "skipReason",
  "stageHandoff",
  "handoffText",
  "workflowHandoff",
  "replaySummary",
  "replayStructuredOutputJson",
  "definitionDigest",
  "worktreeHeadSha",
  "activeClaim",
  "sanitizedPayloadJson",
  "reusableAuthority",
]);

const AIDEN_REMOTE_PRIVATE_BOT_WIRE_KEYS = new Set([
  "credential",
  "credentials",
  "secret",
  "secrets",
  "apikey",
  "token",
  "accesstoken",
  "refreshtoken",
  "header",
  "headers",
  "endpoint",
  "path",
  "prompt",
  "instructions",
  "openinggreeting",
  "argument",
  "arguments",
  "args",
  "toolargument",
  "toolarguments",
  "toolargs",
  "result",
  "results",
  "toolresult",
  "toolresults",
  "reasoning",
  "reasoningcontent",
]);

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

const AIDEN_REMOTE_PRIVATE_BOT_FIXTURE_ROOTS = new Set([
  "chat",
  "botSummary",
  "botList",
  "botDetail",
  "botAvatar",
  "botCreate",
  "botIdentity",
  "botConversation",
  "botConversations",
  "botConversationQuery",
  "botChatCreate",
  "botCapabilityCatalog",
  "botPolicy",
  "botPolicyUpdate",
  "botSession",
  "botSessionNeedsModel",
  "botSessionEvents",
  "botSessionSend",
  "botPresets",
  "botPresetCreate",
  "botMemory",
  "botMemoryEdit",
  "botRoutineProposalRespond",
  "botRoutineNotifications",
  "botAvatarUpload",
  "botAvatarMetadata",
  "taskProgress",
  "agentRoster",
  "deviceCapabilitiesUpdate",
  "chatProgressEvents",
  "botHandoffs",
  "botAccessRequests",
  "botPlans",
  "botAllowed",
  "botIssues",
]);

function normalizedPrivateWireKey(key: string): string {
  return key.replace(/[-_.\s]/gu, "").toLocaleLowerCase("en-US");
}

function isPrivateBotWireKey(key: string): boolean {
  const normalized = normalizedPrivateWireKey(key);
  return (
    AIDEN_REMOTE_PRIVATE_BOT_WIRE_KEYS.has(normalized) ||
    [...AIDEN_REMOTE_FORBIDDEN_WIRE_KEYS].some(
      (forbidden) => normalizedPrivateWireKey(forbidden) === normalized,
    )
  );
}

function isPrivateChildProjectionKey(key: string): boolean {
  const normalized = normalizedPrivateWireKey(key);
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

function isAllowedBotIdentityField(root: string, path: readonly string[]): boolean {
  const key = path[path.length - 1];
  if (root === "botIssues") {
    // Contract revision 42: the act route's receipt is `{ result: "done" |
    // "not_open" }`; that word is a receipt, not a tool result.
    if (key === "result" && path.length === 1) return true;
    const joined = path.join(".");
    return key === "result" && (joined === "act.response.result" || joined === "notOpen.result");
  }
  // `openingGreeting` was retired in revision 27 and is never on the wire.
  if (key !== "instructions") return false;
  if (root === "botDetail") {
    return path.length === 1;
  }
  if (root === "botHandoffs") {
    return path.length === 2 && path[0] === "pausedDetail";
  }
  if (root === "botCreate" || root === "botIdentity") {
    return path.length === 2 && (path[0] === "request" || path[0] === "response");
  }
  return false;
}

/**
 * A waiting question's `header` is the card's short user-facing label, not an
 * HTTP header. Only that path inside a Bot session may carry the name.
 */
function isAllowedBotQuestionHeader(root: string, path: readonly string[]): boolean {
  const SESSION_ROOTS = new Set(["botSession", "botSessionNeedsModel", "botSessionEvents"]);
  return SESSION_ROOTS.has(root) && path.slice(-4).join(".") === "question.questions.[].header";
}

function walkJsonEntries(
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

function assertNoPrivateBotWireFields(value: unknown): void {
  if (!isRecord(value)) return;
  for (const [root, child] of Object.entries(value)) {
    if (!AIDEN_REMOTE_PRIVATE_BOT_FIXTURE_ROOTS.has(root)) continue;
    walkJsonEntries(child, (key, childPath) => {
      if (
        isPrivateBotWireKey(key) &&
        !isAllowedBotIdentityField(root, childPath) &&
        !isAllowedBotQuestionHeader(root, childPath)
      ) {
        throw new Error(`Forbidden private Bot wire key ${key} at ${root}.${childPath.join(".")}.`);
      }
    });
  }
}

function assertNoPrivateChildProjectionFields(value: unknown, label: string): void {
  walkJsonEntries(value, (key, childPath) => {
    if (isPrivateChildProjectionKey(key)) {
      throw new Error(`${label} contains private child field ${childPath.join(".")}.`);
    }
  });
}

const AIDEN_REMOTE_PRIVATE_CHAT_SUMMARY_KEYS = new Set([
  "messages",
  "attachments",
  "htmlartifacts",
  "outcome",
  "timeline",
  "reasoning",
  "botid",
  "providerid",
  "modelid",
  "preview",
]);

function assertNoPrivateSummaryProjectionFields(value: unknown, label: string): void {
  walkJsonEntries(value, (key, childPath) => {
    if (
      AIDEN_REMOTE_PRIVATE_CHAT_SUMMARY_KEYS.has(normalizedPrivateWireKey(key)) ||
      isPrivateBotWireKey(key) ||
      isPrivateChildProjectionKey(key)
    ) {
      throw new Error(`${label} contains private field ${childPath.join(".")}.`);
    }
  });
}

function assertAidenRemoteJsonValue(
  value: unknown,
  location: string,
  allowedWireKeys?: ReadonlySet<string>,
): void {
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
        if (AIDEN_REMOTE_FORBIDDEN_WIRE_KEYS.has(ownKey) && !allowedWireKeys?.has(ownKey)) {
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

function requiredString(record: Record<string, unknown>, key: string, allowEmpty = false): string {
  const value = record[key];
  if (typeof value !== "string" || (!allowEmpty && value.length === 0)) {
    throw new Error(
      `Aiden Remote fixture field ${key} must be a ${allowEmpty ? "" : "non-empty "}string.`,
    );
  }
  return value;
}

function requiredInteger(record: Record<string, unknown>, key: string): number {
  const value = record[key];
  if (!Number.isSafeInteger(value)) {
    throw new Error(`Aiden Remote fixture field ${key} must be a safe integer.`);
  }
  return value as number;
}

function parseCapabilityList(value: unknown, label: string): AidenRemoteCapability[] {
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

function characterLength(value: string): number {
  let length = 0;
  for (const _character of value) length += 1;
  return length;
}

export function assertNoForbiddenWireKeys(
  value: unknown,
  location = "fixture",
  allowedWireKeys?: ReadonlySet<string>,
): void {
  assertAidenRemoteJsonValue(value, location, allowedWireKeys);
}

export const AIDEN_REMOTE_SNAPSHOT_REASONS = ["gap", "reset"] as const;

const EVENT_PAYLOAD_KEYS: Record<AidenRemoteEventType, readonly string[]> = {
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

const TERMINAL_EVENT_TYPES = new Set<AidenRemoteEventType>(["done", "error", "cancelled"]);

function assertExactKeys(
  record: Record<string, unknown>,
  allowed: readonly string[],
  label: string,
): void {
  if (!hasExactKeys(record, [], allowed)) {
    const key = Object.keys(record).find((candidate) => !allowed.includes(candidate))!;
    throw new Error(`${label} contains unsupported field ${key}.`);
  }
}

function assertBoundedString(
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

function parseStrictRfc3339(value: string, label: string): number {
  return parseStrictRfc3339Parts(value, label).milliseconds;
}

function compareStrictRfc3339(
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

const AIDEN_REMOTE_BOT_MAX_COUNT = 256;
const AIDEN_REMOTE_BOT_MAX_CONVERSATIONS = 50;
const AIDEN_REMOTE_BOT_MAX_CATALOG_MODELS = 512;
const AIDEN_REMOTE_BOT_MAX_AVATAR_BYTES = 4 * 1_048_576;
const AIDEN_REMOTE_BOT_MAX_AVATAR_BASE64_CHARACTERS = 5_592_408;
const AIDEN_REMOTE_BOT_ID = /^[A-Za-z0-9._:-]+$/u;
const AIDEN_REMOTE_BOT_AVATAR_SHAPES = [
  "wisp",
  "orb",
  "drop",
  "hex",
  "cloud",
  "peak",
  "squircle",
  "capsule",
] as const;
const AIDEN_REMOTE_BOT_AVATAR_COLORS = AIDEN_REMOTE_BOT_AVATAR_COLOR_VALUES;

function hasOwn(record: Record<string, unknown>, key: string): boolean {
  return Object.prototype.hasOwnProperty.call(record, key);
}

function boundedText(value: unknown, label: string, maximum: number, allowEmpty = false): string {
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

function optionalBoundedText(
  record: Record<string, unknown>,
  key: string,
  label: string,
  maximum: number,
  allowEmpty = false,
): string | undefined {
  if (!hasOwn(record, key)) return undefined;
  return boundedText(record[key], label, maximum, allowEmpty);
}

function boundedBotId(value: unknown, label: string): string {
  const id = boundedText(value, label, 160);
  if (!AIDEN_REMOTE_BOT_ID.test(id)) {
    throw new Error(`${label} must use the canonical Bot identifier grammar.`);
  }
  return id;
}

function boundedRevision(value: unknown, label: string): string {
  return boundedText(value, label, 128);
}

function boundedOpaqueSelectionId(value: unknown, label: string): string {
  const id = boundedText(value, label, 128);
  if (!AIDEN_REMOTE_BOT_ID.test(id)) {
    throw new Error(`${label} must be a path-safe opaque identifier.`);
  }
  return id;
}

function enumMember<const Values extends readonly string[]>(
  value: unknown,
  values: Values,
  label: string,
): Values[number] {
  if (typeof value !== "string" || !(values as readonly string[]).includes(value)) {
    throw new Error(`${label} is invalid.`);
  }
  return value as Values[number];
}

function requiredBooleanValue(value: unknown, label: string): boolean {
  if (typeof value !== "boolean") throw new Error(`${label} must be boolean.`);
  return value;
}

function boundedIntegerValue(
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

function dateTimeValue(value: unknown, label: string): string {
  const timestamp = boundedText(value, label, 80);
  parseStrictRfc3339(timestamp, label);
  return timestamp;
}

function parseBotSemanticAvatar(
  value: unknown,
  exactRequest: boolean,
): AidenRemoteBotSemanticAvatar {
  if (!isRecord(value)) throw new Error("Bot semantic avatar is invalid.");
  if (exactRequest) {
    // `eyes` and `detail` are retired (contract revision 25): accepted from
    // older senders and ignored.
    assertExactKeys(value, ["version", "shape", "color", "eyes", "detail"], "Bot semantic avatar");
  }
  for (const retired of ["eyes", "detail"] as const) {
    if (hasOwn(value, retired)) boundedText(value[retired], `Bot avatar ${retired}`, 32);
  }
  if (value.version !== 1) throw new Error("Bot semantic avatar version must be 1.");
  return {
    version: 1,
    shape: enumMember(value.shape, AIDEN_REMOTE_BOT_AVATAR_SHAPES, "Bot avatar shape"),
    color: enumMember(value.color, AIDEN_REMOTE_BOT_AVATAR_COLORS, "Bot avatar color"),
  };
}

function parseBotAvatarAsset(value: unknown): AidenRemoteBotAvatarAsset {
  if (!isRecord(value)) throw new Error("Bot avatar asset metadata must be an object.");
  if (value.width !== 512 || value.height !== 512) {
    throw new Error("Canonical Bot avatars must be 512 × 512 pixels.");
  }
  return {
    assetRevision: (() => {
      const revision = boundedRevision(value.assetRevision, "Bot avatar asset revision");
      if (!AIDEN_REMOTE_BOT_ID.test(revision)) {
        throw new Error("Bot avatar asset revision has invalid characters.");
      }
      return revision;
    })(),
    mimeType: enumMember(value.mimeType, ["image/png"] as const, "Bot avatar MIME type"),
    width: 512,
    height: 512,
    byteSize: boundedIntegerValue(
      value.byteSize,
      "Bot avatar byte size",
      1,
      AIDEN_REMOTE_BOT_MAX_AVATAR_BYTES,
    ),
  };
}

function parseBotAvatarView(value: unknown): AidenRemoteBotAvatarView {
  if (!isRecord(value)) throw new Error("Bot avatar view must be an object.");
  return {
    semantic: parseBotSemanticAvatar(value.semantic, false),
    ...(value.asset === undefined ? {} : { asset: parseBotAvatarAsset(value.asset) }),
  };
}

export function parseAidenRemoteBotSummary(value: unknown): AidenRemoteBotSummary {
  const summary = parseBotSummaryFields(value);
  const record = value as Record<string, unknown>;
  const issueCount = hasOwn(record, "issueCount")
    ? boundedIntegerValue(record.issueCount, "Bot issueCount", 0, BOT_ISSUE_LIMITS.openPerBot)
    : undefined;
  if (hasOwn(record, "needsYou") && record.needsYou !== true) {
    throw new Error("Bot summary needsYou must be true when present.");
  }
  const withIssues = {
    ...summary,
    ...(issueCount === undefined ? {} : { issueCount }),
    ...(record.needsYou === true ? { needsYou: true as const } : {}),
    ...(hasOwn(record, "lastActiveAt")
      ? { lastActiveAt: dateTimeValue(record.lastActiveAt, "Bot summary lastActiveAt") }
      : {}),
    ...(hasOwn(record, "lastTurnEnd")
      ? {
          lastTurnEnd: enumMember(
            record.lastTurnEnd,
            AIDEN_REMOTE_BOT_LAST_TURN_ENDS,
            "Bot summary lastTurnEnd",
          ),
        }
      : {}),
  };
  if (!hasOwn(record, "paused")) {
    assertBotPausedAgreesWithState(summary.sessionState, false, "Bot summary");
    return withIssues;
  }
  if (record.paused !== true) throw new Error("Bot summary paused must be true when present.");
  assertBotPausedAgreesWithState(summary.sessionState, true, "Bot summary");
  return { ...withIssues, paused: true };
}

/** Revision 37: a `paused` flag and a `paused` session state always travel together. */
function assertBotPausedAgreesWithState(
  sessionState: AidenRemoteBotSessionStateKind | undefined,
  paused: boolean,
  label: string,
): void {
  if (sessionState === undefined) return;
  if ((sessionState === "paused") !== paused) {
    throw new Error(`${label} paused must agree with its sessionState.`);
  }
}

function parseBotSummaryFields(value: unknown): AidenRemoteBotSummary {
  if (!isRecord(value)) throw new Error("Bot summary must be an object.");
  const health = enumMember(value.health, AIDEN_REMOTE_BOT_HEALTH_STATES, "Bot health");
  const createdAt = dateTimeValue(value.createdAt, "Bot createdAt");
  const updatedAt = dateTimeValue(value.updatedAt, "Bot updatedAt");
  if (compareStrictRfc3339(updatedAt, "Bot updatedAt", createdAt, "Bot createdAt") < 0) {
    throw new Error("Bot updatedAt must not precede createdAt.");
  }
  if (hasOwn(value, "archivedAt")) throw new Error("Bot summaries no longer carry archivedAt.");
  const base: AidenRemoteBotSummaryBase = {
    id: boundedBotId(value.id, "Bot id"),
    name: boundedText(value.name, "Bot name", 80),
    purpose: boundedText(value.purpose, "Bot purpose", 280, true),
    avatar: parseBotAvatarView(value.avatar),
    createdAt,
    updatedAt,
    revision: boundedRevision(value.revision, "Bot revision"),
  };
  return {
    ...base,
    health,
    ...(hasOwn(value, "sessionState")
      ? {
          sessionState: enumMember(
            value.sessionState,
            AIDEN_REMOTE_BOT_SESSION_STATES,
            "Bot sessionState",
          ),
        }
      : {}),
  };
}

/** The longest `preview` a host feed Bot row carries (revision 66). */
export const AIDEN_REMOTE_HOST_FEED_BOT_PREVIEW_MAX = 140;

/**
 * A host feed Bot row: a Bot summary without `issueCount` (a phone shape),
 * plus revision 52's `needsYou`, `failed` and `lastReplyAt` and revision 66's
 * `preview`, one trimmed plain line, and `summarized`.
 */
export function parseAidenRemoteHostFeedBot(
  value: unknown,
  label = "Host feed Bot",
): Record<string, unknown> {
  if (!isRecord(value)) throw new Error(`${label} must be an object.`);
  if (hasOwn(value, "issueCount")) throw new Error(`${label} carries no issueCount.`);
  const { needsYou, failed, lastReplyAt, preview, summarized, ...summary } = value;
  parseAidenRemoteBotSummary(summary);
  assertExactKeys(
    summary,
    [
      "id",
      "name",
      "purpose",
      "avatar",
      "health",
      "createdAt",
      "updatedAt",
      "revision",
      "sessionState",
      "paused",
    ],
    label,
  );
  if (needsYou !== undefined && needsYou !== true)
    throw new Error(`${label} needsYou must be true when present.`);
  if (failed !== undefined && failed !== true)
    throw new Error(`${label} failed must be true when present.`);
  if (summarized !== undefined && summarized !== true)
    throw new Error(`${label} summarized must be true when present.`);
  if (lastReplyAt !== undefined) dateTimeValue(lastReplyAt, `${label} lastReplyAt`);
  if (preview !== undefined) {
    const text = boundedText(preview, `${label} preview`, AIDEN_REMOTE_HOST_FEED_BOT_PREVIEW_MAX);
    if (
      text.trim() !== text ||
      /[\p{Cc}\p{Cf}\u2028\u2029]/u.test(text.replace(/[\u200C\u200D]/gu, ""))
    ) {
      throw new Error(`${label} preview must be one trimmed plain line.`);
    }
  }
  return value;
}

export function parseAidenRemoteBotList(value: unknown): AidenRemoteBotList {
  if (!isRecord(value) || !Array.isArray(value.bots)) {
    throw new Error("Bot list must contain a bots array.");
  }
  if (value.bots.length > AIDEN_REMOTE_BOT_MAX_COUNT) {
    throw new Error("Bot list exceeds 256 entries.");
  }
  if (value.maxBots !== AIDEN_REMOTE_BOT_MAX_COUNT) {
    throw new Error("Bot list maxBots must be 256.");
  }
  const bots = value.bots.map(parseAidenRemoteBotSummary);
  const botIds = new Set(bots.map((bot) => bot.id));
  if (botIds.size !== bots.length) throw new Error("Bot list ids must be unique.");
  assertExactKeys(value, ["bots", "maxBots", "messaging"], "Bot list");
  return {
    bots,
    maxBots: AIDEN_REMOTE_BOT_MAX_COUNT,
    ...(hasOwn(value, "messaging")
      ? { messaging: parseAidenRemoteBotMessagingSettings(value.messaging) }
      : {}),
  };
}

export function parseAidenRemoteBotCreateRequest(value: unknown): AidenRemoteBotCreateRequest {
  if (!isRecord(value)) throw new Error("Bot create request must be an object.");
  assertExactKeys(
    value,
    [
      "name",
      "purpose",
      ...AIDEN_REMOTE_IGNORED_BOT_IDENTITY_FIELDS,
      "instructions",
      "avatar",
      "access",
    ],
    "Bot create request",
  );
  ignoreRetiredBotGreeting(value, "Bot create");
  return {
    name: boundedText(value.name, "Bot create name", 80),
    // Revision 61 one-field create: `{name, avatar}` is a whole request. No
    // purpose is an empty one; no instructions are the starter text, with
    // which the Bot asks what to help with.
    purpose: hasOwn(value, "purpose")
      ? boundedText(value.purpose, "Bot create purpose", 280, true)
      : "",
    instructions: hasOwn(value, "instructions")
      ? boundedText(value.instructions, "Bot create instructions", 32_000)
      : BOT_STARTER_INSTRUCTIONS,
    avatar: parseBotSemanticAvatar(value.avatar, true),
    ...(hasOwn(value, "access")
      ? { access: parseAidenRemoteBotAccessUpdateRequest(value.access) }
      : {}),
  };
}

/**
 * An older phone's `openingGreeting` must still be a bounded string (so a
 * malformed body keeps failing), but it is dropped: the greeting is retired.
 */
function ignoreRetiredBotGreeting(value: Record<string, unknown>, label: string): void {
  if (hasOwn(value, "openingGreeting"))
    boundedText(value.openingGreeting, `${label} openingGreeting`, 2_000, true);
}

/** A Chat activity choice: exact keys, known values. */
export function parseAidenRemoteBotChatActivity(value: unknown): AidenRemoteBotChatActivity {
  if (!isRecord(value)) throw new Error("Bot chat activity must be an object.");
  assertExactKeys(value, ["level", "wording"], "Bot chat activity");
  return {
    level: enumMember(value.level, BOT_CHAT_ACTIVITY_LEVELS, "Bot chat activity level"),
    wording: enumMember(value.wording, BOT_CHAT_ACTIVITY_WORDINGS, "Bot chat activity wording"),
  };
}

export function parseAidenRemoteBotMessagingSettings(value: unknown): { enabled: boolean } {
  if (!isRecord(value)) throw new Error("Bot messaging settings must be an object.");
  assertExactKeys(value, ["enabled"], "Bot messaging settings");
  return { enabled: requiredBooleanValue(value.enabled, "Bot messaging enabled") };
}

function parseAidenRemoteBotMessaging(
  value: unknown,
  patch = false,
): { receive?: boolean; send?: boolean } {
  if (!isRecord(value)) throw new Error("Bot messaging must be an object.");
  assertExactKeys(value, ["receive", "send"], "Bot messaging");
  if (patch && Object.keys(value).length === 0)
    throw new Error("Bot messaging patch must change a switch.");
  return {
    ...(!patch || hasOwn(value, "receive")
      ? { receive: requiredBooleanValue(value.receive, "Bot messaging receive") }
      : {}),
    ...(!patch || hasOwn(value, "send")
      ? { send: requiredBooleanValue(value.send, "Bot messaging send") }
      : {}),
  };
}

export function parseAidenRemoteBotIdentityPatchRequest(
  value: unknown,
  options: { allowChatActivity?: boolean; allowBotMessaging?: boolean } = {},
): AidenRemoteBotIdentityPatchRequest {
  if (!isRecord(value)) throw new Error("Bot identity patch must be an object.");
  const allowed = [
    "name",
    "purpose",
    ...AIDEN_REMOTE_IGNORED_BOT_IDENTITY_FIELDS,
    "instructions",
    "avatar",
    // Revision 30: older hosts reject the key, so phones send it only where it is announced.
    ...(options.allowChatActivity === true ? ["chatActivity"] : []),
    ...(options.allowBotMessaging === true ? ["botMessaging"] : []),
  ];
  assertExactKeys(value, allowed, "Bot identity patch");
  if (Object.keys(value).length === 0) {
    throw new Error("Bot identity patch must change at least one field.");
  }
  // A patch carrying only the retired greeting is a valid no-op.
  ignoreRetiredBotGreeting(value, "Bot identity");
  return {
    ...(hasOwn(value, "name") ? { name: boundedText(value.name, "Bot identity name", 80) } : {}),
    ...(hasOwn(value, "purpose")
      ? { purpose: boundedText(value.purpose, "Bot identity purpose", 280, true) }
      : {}),
    ...(hasOwn(value, "instructions")
      ? { instructions: boundedText(value.instructions, "Bot identity instructions", 32_000) }
      : {}),
    ...(hasOwn(value, "avatar") ? { avatar: parseBotSemanticAvatar(value.avatar, true) } : {}),
    ...(hasOwn(value, "chatActivity")
      ? { chatActivity: parseAidenRemoteBotChatActivity(value.chatActivity) }
      : {}),
    ...(hasOwn(value, "botMessaging")
      ? { botMessaging: parseAidenRemoteBotMessaging(value.botMessaging, true) }
      : {}),
  };
}

function parseBotConversationItem(value: unknown): AidenRemoteBotConversationItem {
  if (!isRecord(value)) throw new Error("Bot conversation item must be an object.");
  const activityState = enumMember(
    value.activityState,
    ["idle", "queued", "running", "waiting_for_approval", "reconciling"] as const,
    "Bot conversation activity state",
  );
  const createdAt = dateTimeValue(value.createdAt, "Bot conversation createdAt");
  const updatedAt = dateTimeValue(value.updatedAt, "Bot conversation updatedAt");
  if (
    compareStrictRfc3339(
      updatedAt,
      "Bot conversation updatedAt",
      createdAt,
      "Bot conversation createdAt",
    ) < 0
  ) {
    throw new Error("Bot conversation updatedAt must not precede createdAt.");
  }
  const canRespondToApproval = requiredBooleanValue(
    value.canRespondToApproval,
    "Bot conversation canRespondToApproval",
  );
  if (canRespondToApproval && activityState !== "waiting_for_approval") {
    throw new Error("Bot conversation approval responses require waiting_for_approval state.");
  }
  const base: AidenRemoteBotConversationItemBase = {
    chatId: boundedText(value.chatId, "Bot conversation chatId", 128),
    botId: boundedBotId(value.botId, "Bot conversation botId"),
    title: boundedText(value.title, "Bot conversation title", 1_024, true),
    createdAt,
    updatedAt,
    revision: boundedRevision(value.revision, "Bot conversation revision"),
    ...(hasOwn(value, "preview")
      ? { preview: boundedText(value.preview, "Bot conversation preview", 500, true) }
      : {}),
  };
  return activityState === "waiting_for_approval"
    ? { ...base, activityState, canRespondToApproval }
    : { ...base, activityState, canRespondToApproval: false };
}

export function parseAidenRemoteBotConversationPage(
  value: unknown,
): AidenRemoteBotConversationPage {
  if (!isRecord(value) || !Array.isArray(value.conversations)) {
    throw new Error("Bot conversation page must contain conversations.");
  }
  if (value.conversations.length > AIDEN_REMOTE_BOT_MAX_CONVERSATIONS) {
    throw new Error("Bot conversation page exceeds 50 entries.");
  }
  const conversations = value.conversations.map(parseBotConversationItem);
  if (new Set(conversations.map((item) => item.chatId)).size !== conversations.length) {
    throw new Error("Bot conversation page chat ids must be unique.");
  }
  return {
    conversations,
    ...(hasOwn(value, "nextCursor")
      ? { nextCursor: boundedText(value.nextCursor, "Bot conversation cursor", 128) }
      : {}),
  };
}

export function parseAidenRemoteBotConversationQuery(
  value: unknown,
): AidenRemoteBotConversationQuery {
  if (!isRecord(value)) throw new Error("Bot conversation query fixture must be an object.");
  assertExactKeys(value, ["cursor", "query", "botId", "limit"], "Bot conversation query");
  return {
    ...(hasOwn(value, "cursor")
      ? { cursor: boundedText(value.cursor, "Bot conversation query cursor", 128) }
      : {}),
    ...(hasOwn(value, "query")
      ? { query: boundedText(value.query, "Bot conversation search query", 200, true) }
      : {}),
    ...(hasOwn(value, "botId")
      ? { botId: boundedBotId(value.botId, "Bot conversation query botId") }
      : {}),
    ...(hasOwn(value, "limit")
      ? { limit: boundedIntegerValue(value.limit, "Bot conversation query limit", 1, 50) }
      : {}),
  };
}

export function parseAidenRemoteBotChatCreateRequest(
  value: unknown,
): AidenRemoteBotChatCreateRequest {
  if (!isRecord(value)) throw new Error("Bot chat create request must be an object.");
  assertExactKeys(value, ["providerId", "modelId"], "Bot chat create request");
  const hasProviderId = hasOwn(value, "providerId");
  const hasModelId = hasOwn(value, "modelId");
  if (hasProviderId !== hasModelId) {
    throw new Error("Bot chat create providerId and modelId must be supplied together.");
  }
  return hasProviderId
    ? {
        providerId: boundedText(value.providerId, "Bot chat providerId", 256),
        modelId: boundedText(value.modelId, "Bot chat modelId", 512),
      }
    : {};
}

function parseChatHtmlArtifactsProjection(
  value: unknown,
  label: string,
): NonNullable<AidenRemoteChatProjection["messages"][number]["htmlArtifacts"]> {
  if (!Array.isArray(value) || value.length > 40) {
    throw new Error(`${label} htmlArtifacts must contain at most 40 items.`);
  }
  const ids = new Set<string>();
  return value.map((entry, index) => {
    if (!isRecord(entry)) throw new Error(`${label} html artifact ${index} must be an object.`);
    const id = boundedText(entry.id, `${label} html artifact ${index} id`, 256);
    if (!/^[A-Za-z0-9._:-]{1,256}$/u.test(id) || ids.has(id)) {
      throw new Error(`${label} html artifact ${index} id is invalid.`);
    }
    ids.add(id);
    const title = boundedText(entry.title, `${label} html artifact ${index} title`, 120);
    if (title.trim() !== title) {
      throw new Error(`${label} html artifact ${index} title is invalid.`);
    }
    return { id, title };
  });
}

const CHAT_VISUAL_KEYS = new Set([
  "id",
  "kind",
  "title",
  "toolCallId",
  "fallbackText",
  "snapshotAttachmentId",
  "layout",
]);

/**
 * Additive in contract revision 28. Lenient per entry, like every client:
 * one malformed visual is dropped rather than failing the whole chat.
 */
function parseChatVisualsProjection(
  value: unknown,
  label: string,
  attachments: readonly { id: string }[] | undefined,
): NonNullable<AidenRemoteChatProjection["messages"][number]["visuals"]> {
  if (!Array.isArray(value) || value.length > 40) {
    throw new Error(`${label} visuals must contain at most 40 items.`);
  }
  const attachmentIds = new Set((attachments ?? []).map((attachment) => attachment.id));
  const ids = new Set<string>();
  const visuals: NonNullable<AidenRemoteChatProjection["messages"][number]["visuals"]> = [];
  for (const entry of value) {
    if (!isRecord(entry) || Object.keys(entry).some((key) => !CHAT_VISUAL_KEYS.has(key))) continue;
    const { id, kind, title, toolCallId, fallbackText, snapshotAttachmentId, layout } = entry;
    if (typeof id !== "string" || !/^[A-Za-z0-9._:-]{1,256}$/u.test(id) || ids.has(id)) continue;
    if (kind !== "ui" && kind !== "html") continue;
    if (
      typeof title !== "string" ||
      !title ||
      title.trim() !== title ||
      characterLength(title) > 120
    )
      continue;
    if (
      toolCallId !== undefined &&
      (typeof toolCallId !== "string" || !/^call-[1-9]\d*$/u.test(toolCallId))
    )
      continue;
    if (
      fallbackText !== undefined &&
      (typeof fallbackText !== "string" || !fallbackText || characterLength(fallbackText) > 4_000)
    )
      continue;
    if (
      snapshotAttachmentId !== undefined &&
      (typeof snapshotAttachmentId !== "string" || !attachmentIds.has(snapshotAttachmentId))
    )
      continue;
    if (layout !== undefined && layout !== "wide") continue;
    ids.add(id);
    visuals.push({
      id,
      kind,
      title,
      ...(toolCallId !== undefined ? { toolCallId } : {}),
      ...(fallbackText !== undefined ? { fallbackText } : {}),
      ...(snapshotAttachmentId !== undefined ? { snapshotAttachmentId } : {}),
      ...(layout !== undefined ? { layout } : {}),
    });
  }
  return visuals;
}

function parseChatMessageAttachments(
  value: unknown,
  label: string,
): NonNullable<AidenRemoteChatProjection["messages"][number]["attachments"]> {
  if (!Array.isArray(value) || value.length > 20) {
    throw new Error(`${label} attachments must contain at most 20 items.`);
  }
  return value.map((entry, index) => {
    if (!isRecord(entry)) throw new Error(`${label} attachment ${index} must be an object.`);
    const id = boundedText(entry.id, `${label} attachment ${index} id`, 256);
    if (!/^[A-Za-z0-9._:-]{1,256}$/u.test(id)) {
      throw new Error(`${label} attachment ${index} id is invalid.`);
    }
    const name = boundedText(entry.name, `${label} attachment ${index} name`, 255);
    const hasUnsafeNameCharacter =
      /[/\\]/u.test(name) ||
      Array.from(name).some((character) => {
        const codePoint = character.codePointAt(0);
        return codePoint !== undefined && (codePoint <= 0x1f || codePoint === 0x7f);
      });
    if (hasUnsafeNameCharacter) {
      throw new Error(`${label} attachment ${index} name is unsafe.`);
    }
    return {
      id,
      name,
      mimeType: boundedText(entry.mimeType, `${label} attachment ${index} mimeType`, 120),
      kind: enumMember(entry.kind, ["image", "text"] as const, `${label} attachment ${index} kind`),
      size: boundedIntegerValue(
        entry.size,
        `${label} attachment ${index} size`,
        0,
        Number.MAX_SAFE_INTEGER,
      ),
    };
  });
}

function parseChatMessageOutcome(
  value: unknown,
  label: string,
): NonNullable<AidenRemoteChatProjection["messages"][number]["outcome"]> {
  if (!isRecord(value)) throw new Error(`${label} outcome must be an object.`);
  return {
    status: enumMember(value.status, ["failed", "cancelled"] as const, `${label} outcome status`),
    ...(hasOwn(value, "category")
      ? {
          category: enumMember(
            value.category,
            [
              "network",
              "timeout",
              "service_unavailable",
              "rate_limit",
              "authentication",
              "quota",
              "invalid_request",
              "context_window",
              "output_limit",
              "interrupted",
              "context_management",
              "unknown",
            ] as const,
            `${label} outcome category`,
          ),
        }
      : {}),
    ...(hasOwn(value, "attempts")
      ? {
          attempts: boundedIntegerValue(value.attempts, `${label} outcome attempts`, 0, 16),
        }
      : {}),
    ...(hasOwn(value, "retryExhausted")
      ? {
          retryExhausted: requiredBooleanValue(
            value.retryExhausted,
            `${label} outcome retryExhausted`,
          ),
        }
      : {}),
  };
}

const REMOTE_SAFE_ID = /^[A-Za-z0-9._:-]{1,128}$/u;

function parseChatForkLineageProjection(
  value: unknown,
  label: string,
  allowSummary: boolean,
): AidenRemoteChatForkLineageProjection {
  if (!isRecord(value)) throw new Error(`${label} forkedFrom must be an object.`);
  assertExactKeys(
    value,
    allowSummary
      ? ["chatId", "messageId", "position", "at", "summary"]
      : ["chatId", "messageId", "position", "at"],
    `${label} forkedFrom`,
  );
  const chatId = boundedText(value.chatId, `${label} forkedFrom chatId`, 128);
  const messageId = boundedText(value.messageId, `${label} forkedFrom messageId`, 128);
  if (!REMOTE_SAFE_ID.test(chatId) || !REMOTE_SAFE_ID.test(messageId)) {
    throw new Error(`${label} forkedFrom identifiers are invalid.`);
  }
  const summary = hasOwn(value, "summary")
    ? parseChatForkSummaryProjection(value.summary, `${label} forkedFrom summary`)
    : undefined;
  return {
    chatId,
    messageId,
    position: enumMember(
      value.position,
      ["after", "before"] as const,
      `${label} forkedFrom position`,
    ),
    at: dateTimeValue(value.at, `${label} forkedFrom at`),
    ...(summary ? { summary } : {}),
  };
}

function parseChatForkSummaryProjection(
  value: unknown,
  label: string,
): AidenRemoteChatForkSummaryProjection {
  if (!isRecord(value)) throw new Error(`${label} must be an object.`);
  assertExactKeys(value, ["state", "afterMessageId", "focus", "text", "error"], label);
  const afterMessageId = boundedText(value.afterMessageId, `${label} afterMessageId`, 160);
  if (!/^[A-Za-z0-9_-]+$/u.test(afterMessageId))
    throw new Error(`${label} afterMessageId is invalid.`);
  const state = enumMember(value.state, ["pending", "ready", "failed"] as const, `${label} state`);
  if (state === "ready" && !hasOwn(value, "text"))
    throw new Error(`${label} must carry text when ready.`);
  if (state !== "failed" && hasOwn(value, "error"))
    throw new Error(`${label} error belongs to a failed summary.`);
  return {
    state,
    afterMessageId,
    ...(hasOwn(value, "focus")
      ? { focus: boundedText(value.focus, `${label} focus`, MAX_FORK_SUMMARY_INSTRUCTIONS_CHARS) }
      : {}),
    ...(hasOwn(value, "text")
      ? { text: boundedText(value.text, `${label} text`, MAX_FORK_SUMMARY_TEXT_CHARS) }
      : {}),
    ...(hasOwn(value, "error")
      ? { error: boundedText(value.error, `${label} error`, MAX_FORK_SUMMARY_INSTRUCTIONS_CHARS) }
      : {}),
  };
}

/** `POST /chats/{chatId}/fork` response (`chat-fork-v1`). */
export function parseAidenRemoteChatForkResult(
  value: unknown,
  label = "Chat fork response",
): AidenRemoteChatForkResult {
  if (!isRecord(value)) throw new Error(`${label} must be an object.`);
  assertExactKeys(value, ["chat", "prefill"], label);
  const chat = parseAidenRemoteChatProjection(value.chat, `${label} chat`);
  if (!chat.forkedFrom) throw new Error(`${label} chat must carry forkedFrom.`);
  if (!hasOwn(value, "prefill")) return { chat };
  if (chat.forkedFrom.position !== "before") {
    throw new Error(`${label} prefill belongs to a fork before a prompt.`);
  }
  const prefill = value.prefill;
  if (!isRecord(prefill)) throw new Error(`${label} prefill must be an object.`);
  assertExactKeys(prefill, ["text", "attachments"], `${label} prefill`);
  // A prefill is resent as one turn, which holds at most ten attachments.
  if (
    hasOwn(prefill, "attachments") &&
    (!Array.isArray(prefill.attachments) || prefill.attachments.length > 10)
  ) {
    throw new Error(`${label} prefill attachments must contain at most 10 items.`);
  }
  return {
    chat,
    prefill: {
      text: boundedText(prefill.text, `${label} prefill text`, 200_000, true),
      ...(hasOwn(prefill, "attachments")
        ? {
            attachments: parseChatMessageAttachments(prefill.attachments, `${label} prefill`).map(
              (attachment, index) => {
                const entry = (prefill.attachments as Record<string, unknown>[])[index]!;
                // A restaged attachment is sent back by ID with the fork's next turn.
                if (!/^att_[A-Za-z0-9_-]{43}$/u.test(attachment.id)) {
                  throw new Error(
                    `${label} prefill attachment ${index} id must be an uploaded attachment ID.`,
                  );
                }
                return {
                  ...attachment,
                  expiresAt: dateTimeValue(
                    entry.expiresAt,
                    `${label} prefill attachment ${index} expiresAt`,
                  ),
                };
              },
            ),
          }
        : {}),
    },
  };
}

export function parseAidenRemoteChatProjection(
  value: unknown,
  label = "Chat response",
): AidenRemoteChatProjection {
  if (!isRecord(value)) throw new Error(`${label} must be an object.`);
  let serialized: string | undefined;
  try {
    serialized = JSON.stringify(value);
  } catch {
    throw new Error(`${label} must be JSON serializable.`);
  }
  if (
    serialized === undefined ||
    Buffer.byteLength(serialized, "utf8") > AIDEN_REMOTE_MAX_JSON_RESPONSE_BYTES
  ) {
    throw new Error(`${label} exceeds the 1 MiB JSON response ceiling.`);
  }
  assertNoPrivateChildProjectionFields(value, label);
  if (!Array.isArray(value.messages) || value.messages.length > AIDEN_REMOTE_MAX_CHAT_MESSAGES) {
    throw new Error(
      `${label} messages must contain at most ${AIDEN_REMOTE_MAX_CHAT_MESSAGES} items.`,
    );
  }
  const messages: AidenRemoteChatProjection["messages"] = value.messages.map((entry, index) => {
    if (!isRecord(entry)) throw new Error(`${label} message ${index} must be an object.`);
    const text = boundedText(entry.text, `${label} message ${index} text`, 200_000, true);
    if (hasOwn(entry, "reasoning") && (entry.role !== "assistant" || hasOwn(value, "botId"))) {
      throw new Error(`${label} message ${index} reasoning is regular-assistant-only.`);
    }
    const reasoning = hasOwn(entry, "reasoning")
      ? boundedText(entry.reasoning, `${label} message ${index} reasoning`, 100_000)
      : undefined;
    if (reasoning !== undefined && reasoning.length > 100_000) {
      throw new Error(`${label} message ${index} reasoning exceeds the UTF-16 limit.`);
    }
    const message: AidenRemoteChatProjection["messages"][number] = {
      id: boundedText(entry.id, `${label} message ${index} id`, 128),
      role: enumMember(
        entry.role,
        ["user", "assistant"] as const,
        `${label} message ${index} role`,
      ),
      text,
      ...(reasoning === undefined ? {} : { reasoning }),
      createdAt: dateTimeValue(entry.createdAt, `${label} message ${index} createdAt`),
      ...(hasOwn(entry, "attachments")
        ? {
            attachments: parseChatMessageAttachments(
              entry.attachments,
              `${label} message ${index}`,
            ),
          }
        : {}),
      ...(hasOwn(entry, "appPanels") ? { appPanels: parseAppControlPanels(entry.appPanels) } : {}),
      ...(hasOwn(entry, "htmlArtifacts")
        ? {
            htmlArtifacts: parseChatHtmlArtifactsProjection(
              entry.htmlArtifacts,
              `${label} message ${index}`,
            ),
          }
        : {}),
      ...(hasOwn(entry, "visuals")
        ? {
            visuals: parseChatVisualsProjection(
              entry.visuals,
              `${label} message ${index}`,
              Array.isArray(entry.attachments)
                ? (entry.attachments.filter(isRecord) as { id: string }[])
                : undefined,
            ),
          }
        : {}),
      ...(hasOwn(entry, "outcome")
        ? {
            outcome: parseChatMessageOutcome(entry.outcome, `${label} message ${index}`),
          }
        : {}),
      // Revision 60: display-only, user messages only; an unknown value is ignored.
      ...(entry.role === "user" && parseChatInputSource(entry.inputSource)
        ? { inputSource: "voice" as const }
        : {}),
    };
    if (hasOwn(entry, "timeline")) {
      // Generation timeline offsets are persisted as JavaScript UTF-16 code
      // units, while the public text ceiling remains Unicode-scalar based.
      const timeline = parseGenerationTimeline(
        entry.timeline,
        text.length,
        message.reasoning?.length,
      );
      if (!timeline) throw new Error(`${label} message ${index} timeline is invalid.`);
      message.timeline = timeline;
    }
    return message;
  });
  const createdAt = dateTimeValue(value.createdAt, `${label} createdAt`);
  const updatedAt = dateTimeValue(value.updatedAt, `${label} updatedAt`);
  if (compareStrictRfc3339(updatedAt, `${label} updatedAt`, createdAt, `${label} createdAt`) < 0) {
    throw new Error(`${label} updatedAt must not precede createdAt.`);
  }
  const hasProviderId = hasOwn(value, "providerId");
  const hasModelId = hasOwn(value, "modelId");
  if (hasProviderId !== hasModelId) {
    throw new Error(`${label} providerId and modelId must be supplied together.`);
  }
  // Revision 70: the chat's own level rides only with its model, and never on a Bot chat.
  const hasThinkingLevel = hasOwn(value, "thinkingLevel");
  if (hasThinkingLevel && (!hasModelId || hasOwn(value, "botId"))) {
    throw new Error(`${label} thinkingLevel needs a model and is regular-chat-only.`);
  }
  return {
    id: boundedText(value.id, `${label} id`, 128),
    workspaceId: boundedText(value.workspaceId, `${label} workspaceId`, 128),
    ...(hasOwn(value, "botId") ? { botId: boundedBotId(value.botId, `${label} botId`) } : {}),
    title: boundedText(value.title, `${label} title`, 1_024, true),
    messages,
    createdAt,
    updatedAt,
    revision: boundedRevision(value.revision, `${label} revision`),
    ...(hasProviderId
      ? { providerId: boundedText(value.providerId, `${label} providerId`, 256) }
      : {}),
    ...(hasModelId ? { modelId: boundedText(value.modelId, `${label} modelId`, 512) } : {}),
    ...(hasThinkingLevel
      ? {
          thinkingLevel: enumMember(
            value.thinkingLevel,
            GENERATION_THINKING_LEVELS,
            `${label} thinkingLevel`,
          ),
        }
      : {}),
    ...(hasOwn(value, "titlePending")
      ? value.titlePending === true
        ? { titlePending: true as const }
        : (() => {
            throw new Error(`${label} titlePending may only be true.`);
          })()
      : {}),
    // Additive in contract revision 21.
    ...(hasOwn(value, "forkedFrom")
      ? { forkedFrom: parseChatForkLineageProjection(value.forkedFrom, label, true) }
      : {}),
  };
}

export function parseAidenRemoteChatSummaryProjection(
  value: unknown,
  label = "Aiden Remote Chat summary",
): AidenRemoteChatSummaryProjection {
  if (!isRecord(value)) throw new Error(`${label} must be an object.`);
  assertNoForbiddenWireKeys(value, label);
  assertNoPrivateSummaryProjectionFields(value, label);
  const id = boundedText(value.id, `${label} id`, 128);
  const workspaceId = boundedText(value.workspaceId, `${label} workspaceId`, 128);
  if (!/^[A-Za-z0-9._:-]{1,128}$/u.test(id) || !/^[A-Za-z0-9._:-]{1,128}$/u.test(workspaceId)) {
    throw new Error(`${label} identifiers are invalid.`);
  }
  if (typeof value.titlePending !== "boolean") {
    throw new Error(`${label} titlePending must be a boolean.`);
  }
  const createdAt = dateTimeValue(value.createdAt, `${label} createdAt`);
  const updatedAt = dateTimeValue(value.updatedAt, `${label} updatedAt`);
  if (compareStrictRfc3339(updatedAt, `${label} updatedAt`, createdAt, `${label} createdAt`) < 0) {
    throw new Error(`${label} updatedAt must not precede createdAt.`);
  }
  const revision = boundedRevision(value.revision, `${label} revision`);
  if (!/^rev_[A-Za-z0-9_-]{43}$/u.test(revision)) {
    throw new Error(`${label} revision is invalid.`);
  }
  return {
    id,
    workspaceId,
    title: boundedText(value.title, `${label} title`, 1_024, true),
    titlePending: value.titlePending,
    createdAt,
    updatedAt,
    revision,
    activity: enumMember(value.activity, ["idle", "active"] as const, `${label} activity`),
    // Additive in contract revision 18; absent from older servers.
    ...(hasOwn(value, "rowState")
      ? {
          rowState: enumMember(value.rowState, CHAT_ROW_STATES, `${label} rowState`),
        }
      : {}),
    ...(hasOwn(value, "unread")
      ? typeof value.unread === "boolean"
        ? { unread: value.unread }
        : (() => {
            throw new Error(`${label} unread must be a boolean.`);
          })()
      : {}),
    // Additive in contract revision 36; present only when true.
    ...(hasOwn(value, "lastRunFailed")
      ? value.lastRunFailed === true
        ? { lastRunFailed: true as const }
        : (() => {
            throw new Error(`${label} lastRunFailed must be true when present.`);
          })()
      : {}),
    // Additive in contract revision 21; rows never carry the summary.
    ...(hasOwn(value, "forkedFrom")
      ? { forkedFrom: parseChatForkLineageProjection(value.forkedFrom, label, false) }
      : {}),
    ...(typeof value.lastAssistantMessageId === "string" &&
    REMOTE_SAFE_ID.test(value.lastAssistantMessageId)
      ? { lastAssistantMessageId: value.lastAssistantMessageId }
      : {}),
    ...parseInboxSignalFields(value, label),
  };
}

const INBOX_SIGNAL_TIME_FIELDS = [
  "attentionSince",
  "runStartedAt",
  "lastAssistantAt",
  "pinnedAt",
  "doneAt",
  "snoozedUntil",
] as const;

/**
 * Contract revision 52 (`inbox-signals-v1`): each RFC 3339 time a summary
 * row carries for the Inbox, the triage revision those triage times belong
 * to, and the host's `inboxBucket` with its `inboxSortAt`. Every field is
 * additive; the triage times need the revision. The desktop places peer rows
 * itself, so a bucket it can't use (one it doesn't know, one without a sort
 * time, or a sort time without a bucket) is dropped with its pair instead of
 * failing the page.
 */
function parseInboxSignalFields(
  value: Record<string, unknown>,
  label: string,
): Partial<
  Pick<
    AidenRemoteChatSummaryProjection,
    (typeof INBOX_SIGNAL_TIME_FIELDS)[number] | "triageRevision" | "inboxBucket" | "inboxSortAt"
  >
> {
  const fields: Partial<Record<(typeof INBOX_SIGNAL_TIME_FIELDS)[number], string>> &
    Pick<AidenRemoteChatSummaryProjection, "triageRevision" | "inboxBucket" | "inboxSortAt"> = {};
  const placement = inboxPlacementFields(value, label);
  if (placement) {
    fields.inboxBucket = placement.inboxBucket;
    fields.inboxSortAt = placement.inboxSortAt;
  }
  for (const field of INBOX_SIGNAL_TIME_FIELDS) {
    if (hasOwn(value, field)) fields[field] = dateTimeValue(value[field], `${label} ${field}`);
  }
  if (hasOwn(value, "triageRevision")) {
    fields.triageRevision = boundedIntegerValue(
      value.triageRevision,
      `${label} triageRevision`,
      1,
      Number.MAX_SAFE_INTEGER,
    );
  } else if (
    fields.pinnedAt !== undefined ||
    fields.doneAt !== undefined ||
    fields.snoozedUntil !== undefined
  ) {
    throw new Error(`${label} triage times need a triageRevision.`);
  }
  return fields;
}

/** The host's bucket and sort time, or nothing when either is missing or unusable. */
function inboxPlacementFields(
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

export function parseAidenRemoteChatSummaryPage(
  value: unknown,
  label = "Aiden Remote Chat summary page",
): AidenRemoteChatSummaryPage {
  if (!isRecord(value)) throw new Error(`${label} must be an object.`);
  assertNoForbiddenWireKeys(value, label);
  assertNoPrivateSummaryProjectionFields(value, label);
  if (
    !Array.isArray(value.summaries) ||
    value.summaries.length > AIDEN_REMOTE_CHAT_SUMMARY_MAX_LIMIT
  ) {
    throw new Error(`${label} summaries are invalid.`);
  }
  const summaries = value.summaries.map((entry, index) =>
    parseAidenRemoteChatSummaryProjection(entry, `${label} summary ${index}`),
  );
  const ids = new Set(summaries.map((summary) => summary.id));
  if (ids.size !== summaries.length) throw new Error(`${label} contains duplicate chat ids.`);
  const nextCursor = hasOwn(value, "nextCursor")
    ? boundedText(
        value.nextCursor,
        `${label} nextCursor`,
        AIDEN_REMOTE_CHAT_SUMMARY_MAX_CURSOR_LENGTH,
      )
    : undefined;
  if (
    nextCursor !== undefined &&
    !/^cur_[A-Za-z0-9_-]{1,384}\.[A-Za-z0-9_-]{43}$/u.test(nextCursor)
  ) {
    throw new Error(`${label} nextCursor is invalid.`);
  }
  return { summaries, ...(nextCursor ? { nextCursor } : {}) };
}

function parseBotCapabilityOption(value: unknown, label: string): AidenRemoteBotCapabilityOption {
  if (!isRecord(value)) throw new Error(`${label} must be an object.`);
  return {
    id: boundedOpaqueSelectionId(value.id, `${label} id`),
    label: boundedText(value.label, `${label} label`, 120),
    available: requiredBooleanValue(value.available, `${label} available`),
    ...(hasOwn(value, "description")
      ? { description: boundedText(value.description, `${label} description`, 280, true) }
      : {}),
  };
}

function parseBotFileScopeOption(value: unknown): AidenRemoteBotFileScopeOption {
  if (!isRecord(value)) throw new Error("Bot file scope must be an object.");
  return {
    ...parseBotCapabilityOption(value, "Bot file scope"),
    kind: enumMember(
      value.kind,
      ["full_mac", "bot_home", "approved_location"] as const,
      "Bot file scope kind",
    ),
  };
}

function parseBotProviderOption(value: unknown): AidenRemoteBotProviderOption {
  if (!isRecord(value) || !Array.isArray(value.models)) {
    throw new Error("Bot provider option must contain models.");
  }
  if (value.models.length > 256) throw new Error("Bot provider model list exceeds 256 entries.");
  const models = value.models.map((model, index): AidenRemoteBotModelOption => {
    if (!isRecord(model)) throw new Error(`Bot provider model ${index} must be an object.`);
    return {
      id: boundedText(model.id, `Bot provider model ${index} id`, 512),
      label: boundedText(model.label, `Bot provider model ${index} label`, 160),
      available: requiredBooleanValue(model.available, `Bot provider model ${index} available`),
      supportsImages: requiredBooleanValue(
        model.supportsImages,
        `Bot provider model ${index} supportsImages`,
      ),
    };
  });
  if (new Set(models.map((model) => model.id)).size !== models.length) {
    throw new Error("Bot provider model ids must be unique per provider.");
  }
  return {
    id: boundedText(value.id, "Bot provider id", 256),
    label: boundedText(value.label, "Bot provider label", 120),
    available: requiredBooleanValue(value.available, "Bot provider available"),
    models,
  };
}

function assertUniqueOptionIds(options: readonly { id: string }[], label: string): void {
  if (new Set(options.map((option) => option.id)).size !== options.length) {
    throw new Error(`${label} ids must be unique.`);
  }
}

export function parseAidenRemoteBotCapabilityCatalog(
  value: unknown,
): AidenRemoteBotCapabilityCatalog {
  if (!isRecord(value)) throw new Error("Bot capability catalog must be an object.");
  const boundedArray = (candidate: unknown, label: string, maximum: number): unknown[] => {
    if (!Array.isArray(candidate) || candidate.length > maximum) {
      throw new Error(`${label} must contain at most ${maximum} entries.`);
    }
    return candidate;
  };
  const providers = boundedArray(value.providers, "Bot catalog providers", 64).map(
    parseBotProviderOption,
  );
  if (
    providers.reduce((total, provider) => total + provider.models.length, 0) >
    AIDEN_REMOTE_BOT_MAX_CATALOG_MODELS
  ) {
    throw new Error("Bot catalog exceeds 512 total provider models.");
  }
  const fileScopes = boundedArray(value.fileScopes, "Bot catalog file scopes", 64).map(
    parseBotFileScopeOption,
  );
  const connections = boundedArray(value.connections, "Bot catalog connections", 128).map(
    (option) => parseBotCapabilityOption(option, "Bot connection"),
  );
  const skills = boundedArray(value.skills, "Bot catalog skills", 256).map((option) =>
    parseBotCapabilityOption(option, "Bot skill"),
  );
  const otherCapabilities = boundedArray(
    value.otherCapabilities,
    "Bot catalog other capabilities",
    128,
  ).map((option) => parseBotCapabilityOption(option, "Bot other capability"));
  assertUniqueOptionIds(providers, "Bot provider");
  assertUniqueOptionIds(fileScopes, "Bot file scope");
  assertUniqueOptionIds(connections, "Bot connection");
  assertUniqueOptionIds(skills, "Bot skill");
  assertUniqueOptionIds(otherCapabilities, "Bot other capability");
  return {
    revision: boundedRevision(value.revision, "Bot capability catalog revision"),
    providers,
    fileScopes,
    shellAvailable: requiredBooleanValue(value.shellAvailable, "Bot catalog shellAvailable"),
    connections,
    skills,
    ...(value.skillsEnabled === undefined
      ? {}
      : {
          skillsEnabled: requiredBooleanValue(value.skillsEnabled, "Bot catalog skillsEnabled"),
        }),
    otherCapabilities,
  };
}

function parseBoundedUniqueIds(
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

function parseBotCustomSelection(
  value: unknown,
  exactRequest: boolean,
): AidenRemoteBotCustomSelection {
  if (!isRecord(value)) throw new Error("Bot custom selection must be an object.");
  if (exactRequest) {
    assertExactKeys(
      value,
      [
        "providerId",
        "modelId",
        "fileScopeIds",
        "shellEnabled",
        "connectionIds",
        "skillIds",
        "otherCapabilityIds",
      ],
      "Bot custom selection",
    );
  }
  return {
    fileScopeIds: parseBoundedUniqueIds(value.fileScopeIds, "Bot custom file scopes", 64),
    shellEnabled: requiredBooleanValue(value.shellEnabled, "Bot custom shellEnabled"),
    connectionIds: parseBoundedUniqueIds(value.connectionIds, "Bot custom connections", 128),
    skillIds: parseBoundedUniqueIds(value.skillIds, "Bot custom skills", 256),
    otherCapabilityIds: parseBoundedUniqueIds(
      value.otherCapabilityIds,
      "Bot custom other capabilities",
      128,
    ),
    providerId: boundedText(value.providerId, "Bot custom providerId", 256),
    modelId: boundedText(value.modelId, "Bot custom modelId", 512),
  };
}

function validateBotSelectionAgainstCatalog(
  selection: AidenRemoteBotCustomSelection,
  catalog: AidenRemoteBotCapabilityCatalog,
  label: string,
  requireAvailability: boolean,
): void {
  const requireCatalogOption = (
    ids: readonly string[],
    options: readonly { id: string; available: boolean }[],
    optionLabel: string,
  ) => {
    for (const id of ids) {
      const option = options.find((candidate) => candidate.id === id);
      if (!option) throw new Error(`${label} contains an unknown ${optionLabel}.`);
      if (requireAvailability && !option.available) {
        throw new Error(`${label} contains an unavailable ${optionLabel}.`);
      }
    }
  };
  requireCatalogOption(selection.fileScopeIds, catalog.fileScopes, "file scope");
  requireCatalogOption(selection.connectionIds, catalog.connections, "connection");
  requireCatalogOption(
    selection.skillIds,
    catalog.skills.map((option) => ({
      ...option,
      available: option.available || catalog.skillsEnabled === false,
    })),
    "skill",
  );
  requireCatalogOption(selection.otherCapabilityIds, catalog.otherCapabilities, "capability");
  if (requireAvailability && selection.shellEnabled && !catalog.shellAvailable) {
    throw new Error(`${label} enables unavailable shell access.`);
  }
  const provider = catalog.providers.find((candidate) => candidate.id === selection.providerId);
  if (!provider) throw new Error(`${label} contains an unknown provider.`);
  if (requireAvailability && !provider.available) {
    throw new Error(`${label} contains an unavailable provider.`);
  }
  const model = provider.models.find((candidate) => candidate.id === selection.modelId);
  if (!model) throw new Error(`${label} contains an unknown provider model.`);
  if (requireAvailability && !model.available) {
    throw new Error(`${label} contains an unavailable provider model.`);
  }
}

function botSelectionsEqual(
  left: AidenRemoteBotCustomSelection,
  right: AidenRemoteBotCustomSelection,
): boolean {
  const arraysEqual = (first: readonly string[], second: readonly string[]) =>
    first.length === second.length && first.every((entry) => second.includes(entry));
  return (
    left.providerId === right.providerId &&
    left.modelId === right.modelId &&
    left.shellEnabled === right.shellEnabled &&
    arraysEqual(left.fileScopeIds, right.fileScopeIds) &&
    arraysEqual(left.connectionIds, right.connectionIds) &&
    arraysEqual(left.skillIds, right.skillIds) &&
    arraysEqual(left.otherCapabilityIds, right.otherCapabilityIds)
  );
}

function botAccessViewsEqual(
  left: AidenRemoteBotAccessView,
  right: AidenRemoteBotAccessView,
): boolean {
  return (
    left.botId === right.botId &&
    left.revision === right.revision &&
    left.policyEpoch === right.policyEpoch &&
    left.summary === right.summary &&
    left.accessMode === right.accessMode &&
    (left.accessMode === "full"
      ? right.accessMode === "full"
      : right.accessMode === "custom" && botSelectionsEqual(left.custom, right.custom))
  );
}

function assertAvailableBotChatModel(
  providerId: string | undefined,
  modelId: string | undefined,
  catalog: AidenRemoteBotCapabilityCatalog,
  label: string,
): void {
  if (providerId === undefined && modelId === undefined) return;
  if (providerId === undefined || modelId === undefined) {
    throw new Error(`${label} providerId and modelId must be supplied together.`);
  }
  const provider = catalog.providers.find((candidate) => candidate.id === providerId);
  if (!provider || !provider.available) {
    throw new Error(`${label} contains an unknown or unavailable provider.`);
  }
  const model = provider.models.find((candidate) => candidate.id === modelId);
  if (!model || !model.available) {
    throw new Error(`${label} contains an unknown or unavailable provider model.`);
  }
}

function assertBotAccessRequestMatchesView(
  request: AidenRemoteBotAccessUpdateRequest,
  response: AidenRemoteBotAccessView,
  label: string,
): void {
  if (request.accessMode !== response.accessMode) {
    throw new Error(`${label} request and response access modes do not agree.`);
  }
  if (
    request.accessMode === "custom" &&
    (response.accessMode !== "custom" || !botSelectionsEqual(request.custom, response.custom))
  ) {
    throw new Error(`${label} request and response Custom selections do not agree.`);
  }
}

function botSummaryFieldsEqual(left: AidenRemoteBotSummary, right: AidenRemoteBotSummary): boolean {
  return (
    left.id === right.id &&
    left.name === right.name &&
    left.purpose === right.purpose &&
    JSON.stringify(left.avatar) === JSON.stringify(right.avatar) &&
    left.health === right.health &&
    left.createdAt === right.createdAt &&
    left.updatedAt === right.updatedAt &&
    left.revision === right.revision
  );
}

export function parseAidenRemoteBotAccessView(value: unknown): AidenRemoteBotAccessView {
  if (!isRecord(value)) throw new Error("Bot access view must be an object.");
  const accessMode = enumMember(value.accessMode, ["full", "custom"] as const, "Bot access mode");
  const custom =
    value.custom === undefined ? undefined : parseBotCustomSelection(value.custom, false);
  if ((accessMode === "custom") !== (custom !== undefined)) {
    throw new Error("Bot Custom access and custom selection must agree.");
  }
  const base: AidenRemoteBotAccessViewBase = {
    botId: boundedBotId(value.botId, "Bot access botId"),
    revision: boundedRevision(value.revision, "Bot access revision"),
    policyEpoch: boundedRevision(value.policyEpoch, "Bot access policyEpoch"),
    summary: boundedText(value.summary, "Bot access summary", 280),
  };
  return accessMode === "custom"
    ? { ...base, accessMode, custom: custom! }
    : { ...base, accessMode };
}

function parseRemoteNullableModelSelection(
  value: unknown,
): { providerId: string; modelId: string } | null {
  if (value === null) return null;
  if (!isRecord(value)) throw new Error("Bot companion vision model must be an object or null.");
  assertExactKeys(value, ["providerId", "modelId"], "Bot companion vision model");
  return {
    providerId: boundedOpaqueSelectionId(value.providerId, "Bot companion providerId"),
    modelId: boundedText(value.modelId, "Bot companion modelId", 512),
  };
}

export function parseAidenRemoteBotDetail(value: unknown): AidenRemoteBotDetail {
  if (!isRecord(value)) throw new Error("Bot detail must be an object.");
  const summary = parseBotSummaryFields(value);
  const paused = hasOwn(value, "paused")
    ? requiredBooleanValue(value.paused, "Bot detail paused")
    : undefined;
  assertBotPausedAgreesWithState(summary.sessionState, paused === true, "Bot detail");
  const access = parseAidenRemoteBotAccessView(value.access);
  if (access.botId !== summary.id) throw new Error("Bot detail access belongs to another Bot.");
  return {
    ...summary,
    ...(hasOwn(value, "botMessaging")
      ? {
          botMessaging: parseAidenRemoteBotMessaging(value.botMessaging) as {
            receive: boolean;
            send: boolean;
          },
        }
      : {}),
    ...(paused === undefined ? {} : { paused }),
    instructions: boundedText(value.instructions, "Bot instructions", 32_000),
    access,
    ...(hasOwn(value, "modelSelection")
      ? {
          modelSelection: (() => {
            const selection = value.modelSelection;
            if (!isRecord(selection)) throw new Error("Bot model selection must be an object.");
            assertExactKeys(selection, ["providerId", "modelId"], "Bot model selection");
            return {
              providerId: boundedText(selection.providerId, "Bot model providerId", 256),
              modelId: boundedText(selection.modelId, "Bot model modelId", 512),
            };
          })(),
        }
      : {}),
    ...(hasOwn(value, "visionModelSelection")
      ? {
          visionModelSelection: (() => {
            const selection = value.visionModelSelection;
            if (!isRecord(selection))
              throw new Error("Bot vision model selection must be an object.");
            assertExactKeys(selection, ["providerId", "modelId"], "Bot vision model selection");
            return {
              providerId: boundedText(selection.providerId, "Bot vision providerId", 256),
              modelId: boundedText(selection.modelId, "Bot vision modelId", 512),
            };
          })(),
        }
      : {}),
    ...(hasOwn(value, "chatActivity")
      ? { chatActivity: parseAidenRemoteBotChatActivity(value.chatActivity) }
      : {}),
  };
}

export function parseAidenRemoteBotAccessUpdateRequest(
  value: unknown,
): AidenRemoteBotAccessUpdateRequest {
  if (!isRecord(value)) throw new Error("Bot access update request must be an object.");
  if (value.accessMode === "full") {
    const hasProviderId = hasOwn(value, "providerId");
    const hasModelId = hasOwn(value, "modelId");
    assertExactKeys(
      value,
      [
        "accessMode",
        "catalogRevision",
        "confirmedForeground",
        "providerId",
        "modelId",
        "visionModel",
      ],
      "Full Bot access update",
    );
    if (value.confirmedForeground !== true || hasProviderId !== hasModelId) {
      throw new Error("Full Bot access update requires foreground confirmation.");
    }
    return {
      accessMode: "full",
      catalogRevision: boundedRevision(value.catalogRevision, "Full Bot access catalogRevision"),
      confirmedForeground: true,
      ...(hasProviderId
        ? {
            providerId: boundedOpaqueSelectionId(value.providerId, "Full Bot providerId"),
            modelId: boundedText(value.modelId, "Full Bot modelId", 512),
          }
        : {}),
      ...(hasOwn(value, "visionModel")
        ? { visionModel: parseRemoteNullableModelSelection(value.visionModel) }
        : {}),
    };
  }
  if (value.accessMode === "custom") {
    assertExactKeys(
      value,
      ["accessMode", "catalogRevision", "custom", "visionModel"],
      "Custom Bot access update",
    );
    return {
      accessMode: "custom",
      catalogRevision: boundedRevision(value.catalogRevision, "Custom Bot access catalogRevision"),
      custom: parseBotCustomSelection(value.custom, true),
      ...(hasOwn(value, "visionModel")
        ? { visionModel: parseRemoteNullableModelSelection(value.visionModel) }
        : {}),
    };
  }
  throw new Error("Bot access update mode is invalid.");
}

export function parseAidenRemoteBotAvatarUploadRequest(
  value: unknown,
): AidenRemoteBotAvatarUploadRequest {
  if (!isRecord(value)) throw new Error("Bot avatar upload request must be an object.");
  assertExactKeys(value, ["mimeType", "data"], "Bot avatar upload request");
  const mimeType = enumMember(
    value.mimeType,
    ["image/png", "image/jpeg"] as const,
    "Bot avatar upload MIME type",
  );
  const data = boundedText(
    value.data,
    "Bot avatar upload data",
    AIDEN_REMOTE_BOT_MAX_AVATAR_BASE64_CHARACTERS,
  );
  if (data.length < 4 || data.length % 4 !== 0 || !/^[A-Za-z0-9+/]+={0,2}$/u.test(data)) {
    throw new Error("Bot avatar upload data must be canonical base64.");
  }
  const decoded = Buffer.from(data, "base64");
  if (decoded.length > AIDEN_REMOTE_BOT_MAX_AVATAR_BYTES || decoded.toString("base64") !== data) {
    throw new Error("Bot avatar upload data exceeds the decoded limit or is noncanonical.");
  }
  return { mimeType, data };
}

const AIDEN_REMOTE_PROGRESS_IDENTIFIER = /^[A-Za-z0-9._:-]+$/u;

function progressIdentifier(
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

function nonNegativeIntegerField(
  record: Record<string, unknown>,
  key: string,
  label: string,
): number {
  const value = requiredInteger(record, key);
  if (value < 0) throw new Error(`${label} ${key} must be a non-negative integer.`);
  return value;
}

function progressTimestamp(record: Record<string, unknown>, key: string, label: string): string {
  const value = requiredString(record, key);
  parseStrictRfc3339(value, `${label} ${key}`);
  return value;
}

function uniqueBoundedStrings<Kind extends string>(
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

function parseAidenRemoteChatTask(value: unknown, label: string): AidenRemoteChatTask {
  if (!isRecord(value)) throw new Error(`${label} task must be an object.`);
  assertExactKeys(value, ["id", "subject", "status", "activeForm", "blockedBy"], `${label} task`);
  const id = requiredInteger(value, "id");
  if (id < 1) throw new Error(`${label} task id must be a positive integer.`);
  const subject = boundedText(
    value.subject,
    `${label} task subject`,
    AIDEN_REMOTE_CHAT_TASK_MAX_SUBJECT_CHARACTERS,
  );
  const status = enumMember(value.status, AIDEN_REMOTE_CHAT_TASK_STATUSES, `${label} task status`);
  const activeForm = optionalBoundedText(
    value,
    "activeForm",
    `${label} task activeForm`,
    AIDEN_REMOTE_CHAT_TASK_MAX_ACTIVE_FORM_CHARACTERS,
  );
  let blockedBy: number[] | undefined;
  if (hasOwn(value, "blockedBy")) {
    const entries = value.blockedBy;
    if (
      !Array.isArray(entries) ||
      entries.length > AIDEN_REMOTE_CHAT_MAX_TASKS ||
      new Set(entries).size !== entries.length ||
      entries.some((entry) => !Number.isSafeInteger(entry) || (entry as number) < 1)
    ) {
      throw new Error(`${label} task blockedBy must be unique positive integers.`);
    }
    blockedBy = entries as number[];
  }
  return {
    id,
    subject,
    status,
    ...(activeForm === undefined ? {} : { activeForm }),
    ...(blockedBy === undefined ? {} : { blockedBy }),
  };
}

/**
 * Strict parser for the public chat task-progress projection. Unavailable
 * projections carry a closed reason and an empty task list; every field is
 * bounded and private child/transcript fields are rejected before decoding.
 */
export function parseAidenRemoteChatTaskProgress(
  value: unknown,
  label = "Chat task progress",
): AidenRemoteChatTaskProgress {
  if (!isRecord(value)) throw new Error(`${label} must be an object.`);
  assertNoPrivateChildProjectionFields(value, label);
  assertExactKeys(
    value,
    [
      "version",
      "chatId",
      "availability",
      "unavailableReason",
      "epoch",
      "revision",
      "updatedAt",
      "tasks",
    ],
    label,
  );
  if (value.version !== AIDEN_REMOTE_CHAT_TASK_PROGRESS_VERSION) {
    throw new Error(`${label} has an unsupported version.`);
  }
  const chatId = assertBoundedString(value, "chatId", AIDEN_REMOTE_MAX_IDENTIFIER_LENGTH);
  const availability = enumMember(
    value.availability,
    ["ready", "unavailable"] as const,
    `${label} availability`,
  );
  const epoch = progressIdentifier(
    value,
    "epoch",
    label,
    AIDEN_REMOTE_CHAT_PROGRESS_EPOCH_MAX_LENGTH,
  );
  const revision = requiredInteger(value, "revision");
  if (revision < 1) throw new Error(`${label} revision must be a positive integer.`);
  const updatedAt = progressTimestamp(value, "updatedAt", label);
  if (!Array.isArray(value.tasks) || value.tasks.length > AIDEN_REMOTE_CHAT_MAX_TASKS) {
    throw new Error(`${label} tasks must be a bounded array.`);
  }
  const tasks = value.tasks.map((task) => parseAidenRemoteChatTask(task, label));
  const taskIds = new Set(tasks.map((task) => task.id));
  if (taskIds.size !== tasks.length) {
    throw new Error(`${label} task ids must be unique.`);
  }
  if (tasks.filter((task) => task.status === "in_progress").length > 1) {
    throw new Error(`${label} may contain at most one in_progress task.`);
  }
  for (const task of tasks) {
    for (const dependency of task.blockedBy ?? []) {
      if (dependency === task.id || !taskIds.has(dependency)) {
        throw new Error(`${label} task blockedBy must reference a distinct listed task.`);
      }
    }
  }
  const visiting = new Set<number>();
  const visited = new Set<number>();
  const dependenciesByTask = new Map(tasks.map((task) => [task.id, task.blockedBy ?? []] as const));
  const visit = (id: number): void => {
    if (visiting.has(id)) {
      throw new Error(`${label} task blockedBy relationships must be acyclic.`);
    }
    if (visited.has(id)) return;
    visiting.add(id);
    for (const dependency of dependenciesByTask.get(id) ?? []) visit(dependency);
    visiting.delete(id);
    visited.add(id);
  };
  for (const task of tasks) visit(task.id);
  const base = {
    version: AIDEN_REMOTE_CHAT_TASK_PROGRESS_VERSION,
    chatId,
    epoch,
    revision,
    updatedAt,
  };
  if (availability === "ready") {
    if (hasOwn(value, "unavailableReason")) {
      throw new Error(`${label} unavailableReason is only valid when unavailable.`);
    }
    return { ...base, availability, tasks };
  }
  const unavailableReason = enumMember(
    value.unavailableReason,
    AIDEN_REMOTE_CHAT_TASK_UNAVAILABLE_REASONS,
    `${label} unavailableReason`,
  );
  if (tasks.length !== 0) {
    throw new Error(`${label} tasks must be empty when unavailable.`);
  }
  return { ...base, availability, unavailableReason, tasks: [] };
}

function parseAidenRemoteChatAgentWorktreePath(value: unknown, label: string): string {
  const path = boundedText(
    value,
    `${label} changedFile`,
    AIDEN_REMOTE_CHAT_AGENT_MAX_WORKTREE_FILE_PATH_CHARACTERS,
  );
  if (
    path.startsWith("/") ||
    path.startsWith("~") ||
    path.includes("\\") ||
    /^[A-Za-z]:/u.test(path) ||
    path.split("/").some((segment) => segment === "" || segment === "." || segment === "..")
  ) {
    throw new Error(`${label} changedFiles entries must be safe relative paths.`);
  }
  return path;
}

export function parseAidenRemoteChatAgentWorktree(
  value: unknown,
  label = "Chat agent worktree",
): AidenRemoteChatAgentWorktree {
  if (!isRecord(value)) throw new Error(`${label} must be an object.`);
  assertExactKeys(
    value,
    [
      "branch",
      "disposition",
      "changedFileCount",
      "aheadCommitCount",
      "changedFiles",
      "truncated",
      "statLine",
    ],
    label,
  );
  const branch = boundedText(
    value.branch,
    `${label} branch`,
    AIDEN_REMOTE_CHAT_AGENT_MAX_WORKTREE_BRANCH_CHARACTERS,
  );
  if (
    branch.startsWith("-") ||
    branch.includes("..") ||
    branch.includes("@{") ||
    /\s/u.test(branch)
  ) {
    throw new Error(`${label} branch is invalid.`);
  }
  const disposition = enumMember(
    value.disposition,
    AIDEN_REMOTE_CHAT_AGENT_WORKTREE_DISPOSITIONS,
    `${label} disposition`,
  );
  const changedFileCount = nonNegativeIntegerField(value, "changedFileCount", label);
  const aheadCommitCount = nonNegativeIntegerField(value, "aheadCommitCount", label);
  if (
    !Array.isArray(value.changedFiles) ||
    value.changedFiles.length > AIDEN_REMOTE_CHAT_AGENT_MAX_WORKTREE_CHANGED_FILES
  ) {
    throw new Error(`${label} changedFiles must be a bounded array.`);
  }
  const changedFiles = value.changedFiles.map((entry) =>
    parseAidenRemoteChatAgentWorktreePath(entry, label),
  );
  if (new Set(changedFiles).size !== changedFiles.length) {
    throw new Error(`${label} changedFiles entries must be unique.`);
  }
  if (typeof value.truncated !== "boolean") {
    throw new Error(`${label} truncated must be a boolean.`);
  }
  const truncated = value.truncated;
  if (changedFiles.length > changedFileCount) {
    throw new Error(`${label} changedFiles must not exceed changedFileCount.`);
  }
  if (changedFileCount > changedFiles.length && !truncated) {
    throw new Error(`${label} truncated must be true when changedFileCount exceeds changedFiles.`);
  }
  const statLine = optionalBoundedText(
    value,
    "statLine",
    `${label} statLine`,
    AIDEN_REMOTE_CHAT_AGENT_MAX_WORKTREE_STAT_LINE_CHARACTERS,
  );
  return {
    branch,
    disposition,
    changedFileCount,
    aheadCommitCount,
    changedFiles,
    truncated,
    ...(statLine === undefined ? {} : { statLine }),
  };
}

export function parseAidenRemoteChatAgentQuestion(
  value: unknown,
  label = "Agent pending question",
): AidenRemoteChatAgentQuestion {
  if (!isRecord(value)) throw new Error(`${label} must be an object.`);
  assertExactKeys(
    value,
    ["questionId", "kind", "summary", "options", "askedAt", "expiresAt"],
    label,
  );
  const questionId = progressIdentifier(value, "questionId", label);
  const kind = enumMember(value.kind, AIDEN_REMOTE_CHAT_AGENT_QUESTION_KINDS, `${label} kind`);
  const summary = boundedText(
    value.summary,
    `${label} summary`,
    AIDEN_REMOTE_AGENT_QUESTION_SUMMARY_MAX_CHARS,
  );
  if (sanitizeSubagentSnapshotText(summary).trim().length === 0) {
    throw new Error(`${label} summary must contain visible text.`);
  }
  let options: string[] | undefined;
  if (hasOwn(value, "options")) {
    const rawOptions = value.options;
    if (
      !Array.isArray(rawOptions) ||
      rawOptions.length < AIDEN_REMOTE_AGENT_QUESTION_MIN_OPTIONS ||
      rawOptions.length > AIDEN_REMOTE_AGENT_QUESTION_MAX_OPTIONS
    ) {
      throw new Error(
        `${label} options must contain ${AIDEN_REMOTE_AGENT_QUESTION_MIN_OPTIONS}..${AIDEN_REMOTE_AGENT_QUESTION_MAX_OPTIONS} items.`,
      );
    }
    const seen = new Set<string>();
    options = rawOptions.map((entry, index) => {
      const text = boundedText(
        entry,
        `${label} options[${index}]`,
        AIDEN_REMOTE_AGENT_QUESTION_OPTION_MAX_CHARS,
      );
      if (sanitizeSubagentSnapshotText(text).trim().length === 0) {
        throw new Error(`${label} options[${index}] must contain visible text.`);
      }
      if (seen.has(text)) {
        throw new Error(`${label} options must be unique.`);
      }
      seen.add(text);
      return text;
    });
  }
  const askedAt = progressTimestamp(value, "askedAt", label);
  const expiresAt = progressTimestamp(value, "expiresAt", label);
  if (Date.parse(expiresAt) < Date.parse(askedAt)) {
    throw new Error(`${label} expiresAt must not precede askedAt.`);
  }
  return {
    questionId,
    kind,
    summary,
    ...(options ? { options } : {}),
    askedAt,
    expiresAt,
  };
}

function parseAidenRemoteChatAgent(value: unknown, label: string): AidenRemoteChatAgent {
  if (!isRecord(value)) throw new Error(`${label} agent must be an object.`);
  assertExactKeys(
    value,
    [
      "agentId",
      "parentAgentId",
      "depth",
      "revision",
      "role",
      "label",
      "taskPreview",
      "state",
      "activity",
      "startedAt",
      "updatedAt",
      "finishedAt",
      "modelId",
      "turns",
      "tools",
      "tokens",
      "milestones",
      "notices",
      "error",
      "warnings",
      "worktree",
      "execution",
      "pendingQuestion",
      "acceptanceStatus",
      "agentName",
      "modelLabel",
      "effort",
      "usage",
      "watchdogStatus",
      "workflow",
      "canResumeWorkflow",
    ],
    `${label} agent`,
  );
  const agentId = progressIdentifier(value, "agentId", label);
  const parentAgentId = hasOwn(value, "parentAgentId")
    ? progressIdentifier(value, "parentAgentId", label)
    : undefined;
  const depth = requiredInteger(value, "depth");
  if (depth < 1 || depth > AIDEN_REMOTE_CHAT_AGENT_MAX_DEPTH) {
    throw new Error(`${label} agent depth must be 1–${AIDEN_REMOTE_CHAT_AGENT_MAX_DEPTH}.`);
  }
  if (depth >= 2 !== (parentAgentId !== undefined)) {
    throw new Error(`${label} agent parentAgentId is required exactly when depth is at least 2.`);
  }
  if (parentAgentId !== undefined && parentAgentId === agentId) {
    throw new Error(`${label} agent must not be its own parent.`);
  }
  const revision = requiredInteger(value, "revision");
  if (revision < 1) throw new Error(`${label} agent revision must be a positive integer.`);
  const role = enumMember(value.role, AIDEN_REMOTE_CHAT_AGENT_ROLES, `${label} agent role`);
  const agentLabel = boundedText(
    value.label,
    `${label} agent label`,
    AIDEN_REMOTE_CHAT_AGENT_MAX_LABEL_CHARACTERS,
  );
  const taskPreview = boundedText(
    value.taskPreview,
    `${label} agent taskPreview`,
    AIDEN_REMOTE_CHAT_AGENT_MAX_TASK_PREVIEW_CHARACTERS,
  );
  const state = enumMember(value.state, AIDEN_REMOTE_CHAT_AGENT_STATES, `${label} agent state`);
  const activity = optionalBoundedText(
    value,
    "activity",
    `${label} agent activity`,
    AIDEN_REMOTE_CHAT_AGENT_MAX_ACTIVITY_CHARACTERS,
  );
  const startedAt = progressTimestamp(value, "startedAt", label);
  const updatedAt = progressTimestamp(value, "updatedAt", label);
  if (compareStrictRfc3339(updatedAt, `${label} updatedAt`, startedAt, `${label} startedAt`) < 0) {
    throw new Error(`${label} agent updatedAt must not precede startedAt.`);
  }
  let finishedAt: string | undefined;
  if (hasOwn(value, "finishedAt")) {
    finishedAt = progressTimestamp(value, "finishedAt", label);
    if (
      compareStrictRfc3339(finishedAt, `${label} finishedAt`, startedAt, `${label} startedAt`) < 0
    ) {
      throw new Error(`${label} agent finishedAt must not precede startedAt.`);
    }
  }
  const modelId = boundedText(
    value.modelId,
    `${label} agent modelId`,
    AIDEN_REMOTE_CHAT_AGENT_MAX_MODEL_ID_CHARACTERS,
  );
  const turns = nonNegativeIntegerField(value, "turns", `${label} agent`);
  const tools = nonNegativeIntegerField(value, "tools", `${label} agent`);
  const tokens = nonNegativeIntegerField(value, "tokens", `${label} agent`);
  const milestones = uniqueBoundedStrings(
    value,
    "milestones",
    AIDEN_REMOTE_CHAT_AGENT_MILESTONES,
    AIDEN_REMOTE_CHAT_AGENT_MAX_MILESTONES,
    `${label} agent`,
  );
  const notices = uniqueBoundedStrings(
    value,
    "notices",
    AIDEN_REMOTE_CHAT_AGENT_NOTICES,
    AIDEN_REMOTE_CHAT_AGENT_MAX_NOTICES,
    `${label} agent`,
  );
  const error = optionalBoundedText(
    value,
    "error",
    `${label} agent error`,
    AIDEN_REMOTE_CHAT_AGENT_MAX_ERROR_CHARACTERS,
  );
  let warnings: string[] | undefined;
  if (hasOwn(value, "warnings")) {
    const entries = value.warnings;
    if (!Array.isArray(entries) || entries.length > AIDEN_REMOTE_CHAT_AGENT_MAX_WARNINGS) {
      throw new Error(`${label} agent warnings must be a bounded array.`);
    }
    warnings = entries.map((warning) =>
      boundedText(
        warning,
        `${label} agent warning`,
        AIDEN_REMOTE_CHAT_AGENT_MAX_WARNING_CHARACTERS,
      ),
    );
  }
  const terminal = AIDEN_REMOTE_CHAT_AGENT_TERMINAL_STATES.has(state);
  if (terminal !== (finishedAt !== undefined)) {
    throw new Error(`${label} agent finishedAt is required exactly for terminal states.`);
  }
  if (!terminal && (error !== undefined || (warnings !== undefined && warnings.length > 0))) {
    throw new Error(`${label} agent terminal fields are invalid on an active state.`);
  }
  if (!terminal && notices?.includes("report_truncated")) {
    throw new Error(`${label} agent report notices are terminal facts.`);
  }
  const worktree = hasOwn(value, "worktree")
    ? parseAidenRemoteChatAgentWorktree(value.worktree, `${label} agent worktree`)
    : undefined;
  const execution = hasOwn(value, "execution")
    ? enumMember(value.execution, AIDEN_REMOTE_CHAT_AGENT_EXECUTIONS, `${label} agent execution`)
    : undefined;
  const pendingQuestion = hasOwn(value, "pendingQuestion")
    ? parseAidenRemoteChatAgentQuestion(value.pendingQuestion, `${label} agent pendingQuestion`)
    : undefined;
  if (terminal && pendingQuestion !== undefined) {
    throw new Error(`${label} agent pendingQuestion is invalid on a terminal state.`);
  }
  const acceptanceStatus = hasOwn(value, "acceptanceStatus")
    ? enumMember(
        value.acceptanceStatus,
        AIDEN_REMOTE_CHAT_AGENT_ACCEPTANCE_STATUSES,
        `${label} agent acceptanceStatus`,
      )
    : undefined;
  let agentName: string | undefined;
  if (hasOwn(value, "agentName")) {
    if (
      typeof value.agentName !== "string" ||
      !/^[a-z0-9][a-z0-9_-]{0,63}$/u.test(value.agentName)
    ) {
      throw new Error(`${label} agent agentName must be a safe slug (1-64 chars).`);
    }
    agentName = value.agentName;
  }
  let modelLabel: string | undefined;
  if (hasOwn(value, "modelLabel")) {
    if (
      typeof value.modelLabel !== "string" ||
      value.modelLabel.length === 0 ||
      value.modelLabel.length > 120 ||
      /[\r\n]/u.test(value.modelLabel) ||
      sanitizeSubagentSnapshotText(value.modelLabel) !== value.modelLabel
    ) {
      throw new Error(`${label} agent modelLabel must be a safe single-line string (1-120 chars).`);
    }
    modelLabel = value.modelLabel;
  }
  let effort: GenerationThinkingLevel | undefined;
  if (hasOwn(value, "effort")) {
    if (!isGenerationThinkingLevel(value.effort)) {
      throw new Error(`${label} agent effort must be a valid thinking level.`);
    }
    effort = value.effort;
  }
  let usage: SubagentRunUsageSummaryV2 | undefined;
  if (hasOwn(value, "usage")) {
    const parsedUsage = parseSubagentRunUsageSummaryV2(value.usage);
    if (!parsedUsage) {
      throw new Error(`${label} agent usage must be a valid numeric usage summary.`);
    }
    usage = parsedUsage;
  }
  let watchdogStatus: SubagentWatchdogStatus | undefined;
  if (hasOwn(value, "watchdogStatus")) {
    if (!isSubagentWatchdogStatus(value.watchdogStatus)) {
      throw new Error(`${label} agent watchdogStatus must be a valid watchdog status.`);
    }
    watchdogStatus = value.watchdogStatus;
  }
  let workflow: AidenRemoteChatAgentWorkflow | undefined;
  if (hasOwn(value, "workflow")) {
    workflow = parseAidenRemoteChatAgentWorkflow(value.workflow, `${label} agent workflow`);
  }
  let canResumeWorkflow: boolean | undefined;
  if (hasOwn(value, "canResumeWorkflow")) {
    if (typeof value.canResumeWorkflow !== "boolean") {
      throw new Error(`${label} agent canResumeWorkflow must be a boolean.`);
    }
    canResumeWorkflow = value.canResumeWorkflow;
  }
  return {
    agentId,
    ...(parentAgentId === undefined ? {} : { parentAgentId }),
    depth,
    revision,
    role,
    label: agentLabel,
    taskPreview,
    state,
    ...(activity === undefined ? {} : { activity }),
    startedAt,
    updatedAt,
    ...(finishedAt === undefined ? {} : { finishedAt }),
    modelId,
    turns,
    tools,
    tokens,
    ...(milestones === undefined ? {} : { milestones }),
    ...(notices === undefined ? {} : { notices }),
    ...(error === undefined ? {} : { error }),
    ...(warnings === undefined ? {} : { warnings }),
    ...(worktree === undefined ? {} : { worktree }),
    ...(execution === undefined ? {} : { execution }),
    ...(pendingQuestion === undefined ? {} : { pendingQuestion }),
    ...(acceptanceStatus === undefined ? {} : { acceptanceStatus }),
    ...(agentName === undefined ? {} : { agentName }),
    ...(modelLabel === undefined ? {} : { modelLabel }),
    ...(effort === undefined ? {} : { effort }),
    ...(usage === undefined ? {} : { usage }),
    ...(watchdogStatus === undefined ? {} : { watchdogStatus }),
    ...(workflow === undefined ? {} : { workflow }),
    ...(canResumeWorkflow === undefined ? {} : { canResumeWorkflow }),
  };
}

function parseAidenRemoteChatAgentWorkflow(
  value: unknown,
  label: string,
): AidenRemoteChatAgentWorkflow {
  if (!isRecord(value)) {
    throw new Error(`${label} must be an object.`);
  }
  assertExactKeys(
    value,
    [
      "workflowId",
      "workflowLabel",
      "laneId",
      "laneLabel",
      "laneIndex",
      "stageKey",
      "stageIndex",
      "stageCount",
      "laneStatus",
      "blockedByStageKey",
      "isolation",
    ],
    label,
  );
  const workflowId = boundedText(
    value.workflowId,
    `${label} workflowId`,
    MAX_SUBAGENT_WORKFLOW_ID_CHARS,
  );
  if (!isSafeSubagentIdentifier(workflowId)) {
    throw new Error(`${label} workflowId must be a safe identifier.`);
  }
  const laneId = boundedText(value.laneId, `${label} laneId`, MAX_SUBAGENT_WORKFLOW_ID_CHARS);
  if (!isSafeSubagentIdentifier(laneId)) {
    throw new Error(`${label} laneId must be a safe identifier.`);
  }
  const stageKey = boundedText(value.stageKey, `${label} stageKey`, MAX_SUBAGENT_WORKFLOW_ID_CHARS);
  if (!isSafeSubagentIdentifier(stageKey)) {
    throw new Error(`${label} stageKey must be a safe identifier.`);
  }
  const laneIndex = nonNegativeIntegerField(value, "laneIndex", label);
  if (laneIndex >= MAX_SUBAGENT_WORKFLOW_LANES) {
    throw new Error(`${label} laneIndex out of range.`);
  }
  const stageCount = nonNegativeIntegerField(value, "stageCount", label);
  if (stageCount < 1 || stageCount > MAX_SUBAGENT_WORKFLOW_STAGES_PER_LANE) {
    throw new Error(`${label} stageCount out of range.`);
  }
  const stageIndex = nonNegativeIntegerField(value, "stageIndex", label);
  if (stageIndex >= stageCount) {
    throw new Error(`${label} stageIndex must be less than stageCount.`);
  }
  if (!isSubagentWorkflowLaneStatus(value.laneStatus)) {
    throw new Error(`${label} laneStatus must be a valid workflow lane status.`);
  }
  const workflowLabel = optionalBoundedText(
    value,
    "workflowLabel",
    `${label} workflowLabel`,
    MAX_SUBAGENT_WORKFLOW_LABEL_CHARS,
  );
  const laneLabel = optionalBoundedText(
    value,
    "laneLabel",
    `${label} laneLabel`,
    MAX_SUBAGENT_WORKFLOW_LABEL_CHARS,
  );
  const blockedByStageKey = optionalBoundedText(
    value,
    "blockedByStageKey",
    `${label} blockedByStageKey`,
    MAX_SUBAGENT_WORKFLOW_ID_CHARS,
  );
  if (blockedByStageKey !== undefined && !isSafeSubagentIdentifier(blockedByStageKey)) {
    throw new Error(`${label} blockedByStageKey must be a safe identifier.`);
  }
  let isolation: SubagentWorkflowIsolation | undefined;
  if (hasOwn(value, "isolation")) {
    if (!isSubagentWorkflowIsolation(value.isolation)) {
      throw new Error(`${label} isolation must be "shared" or "lane-worktree".`);
    }
    isolation = value.isolation;
  }
  return {
    workflowId,
    ...(workflowLabel === undefined ? {} : { workflowLabel }),
    laneId,
    ...(laneLabel === undefined ? {} : { laneLabel }),
    laneIndex,
    stageKey,
    stageIndex,
    stageCount,
    laneStatus: value.laneStatus,
    ...(blockedByStageKey === undefined ? {} : { blockedByStageKey }),
    ...(isolation === undefined ? {} : { isolation }),
  };
}

function parseAidenRemoteChatPreviousTurns(
  value: Record<string, unknown>,
  label: string,
  currentTurnId: string | undefined,
): AidenRemoteChatPreviousTurn[] | undefined {
  if (!hasOwn(value, "previousTurns")) return undefined;
  if (
    !Array.isArray(value.previousTurns) ||
    value.previousTurns.length > AIDEN_REMOTE_CHAT_MAX_PREVIOUS_TURNS
  ) {
    throw new Error(
      `${label} previousTurns must be a bounded array of at most ${AIDEN_REMOTE_CHAT_MAX_PREVIOUS_TURNS} entries.`,
    );
  }
  const previousTurns = value.previousTurns.map((entry, index) => {
    const entryLabel = `${label} previousTurns[${index}]`;
    if (!isRecord(entry)) throw new Error(`${entryLabel} must be an object.`);
    assertExactKeys(entry, ["turnId", "startedAt"], entryLabel);
    return {
      turnId: progressIdentifier(entry, "turnId", entryLabel),
      startedAt: progressTimestamp(entry, "startedAt", entryLabel),
    };
  });
  if (new Set(previousTurns.map((turn) => turn.turnId)).size !== previousTurns.length) {
    throw new Error(`${label} previousTurns turnIds must be unique.`);
  }
  if (currentTurnId !== undefined && previousTurns.some((turn) => turn.turnId === currentTurnId)) {
    throw new Error(`${label} previousTurns must exclude the current turn.`);
  }
  for (let index = 1; index < previousTurns.length; index += 1) {
    const prior = previousTurns[index - 1]!;
    const current = previousTurns[index]!;
    if (
      compareStrictRfc3339(
        prior.startedAt,
        `${label} previousTurns[${index - 1}] startedAt`,
        current.startedAt,
        `${label} previousTurns[${index}] startedAt`,
      ) < 0
    ) {
      throw new Error(`${label} previousTurns must be ordered newest-first.`);
    }
  }
  return previousTurns;
}

/**
 * Strict parser for the public delegated-agent roster. The roster is a
 * bounded projection of renderer-safe child-run state; private run/session/
 * group/generation/child/workspace identifiers and content fields never
 * cross this boundary.
 */
export function parseAidenRemoteChatAgentRoster(
  value: unknown,
  label = "Chat agent roster",
): AidenRemoteChatAgentRoster {
  if (!isRecord(value)) throw new Error(`${label} must be an object.`);
  assertNoPrivateChildProjectionFields(value, label);
  assertExactKeys(
    value,
    [
      "version",
      "chatId",
      "turnId",
      "previousTurns",
      "availability",
      "unavailableReason",
      "epoch",
      "revision",
      "updatedAt",
      "agents",
    ],
    label,
  );
  if (value.version !== AIDEN_REMOTE_CHAT_AGENT_ROSTER_VERSION) {
    throw new Error(`${label} has an unsupported version.`);
  }
  const chatId = assertBoundedString(value, "chatId", AIDEN_REMOTE_MAX_IDENTIFIER_LENGTH);
  const availability = enumMember(
    value.availability,
    ["ready", "unavailable"] as const,
    `${label} availability`,
  );
  const turnId = hasOwn(value, "turnId") ? progressIdentifier(value, "turnId", label) : undefined;
  const previousTurns = parseAidenRemoteChatPreviousTurns(value, label, turnId);
  const epoch = progressIdentifier(
    value,
    "epoch",
    label,
    AIDEN_REMOTE_CHAT_PROGRESS_EPOCH_MAX_LENGTH,
  );
  const revision = requiredInteger(value, "revision");
  if (revision < 1) throw new Error(`${label} revision must be a positive integer.`);
  const updatedAt = progressTimestamp(value, "updatedAt", label);
  if (!Array.isArray(value.agents) || value.agents.length > AIDEN_REMOTE_CHAT_MAX_AGENTS) {
    throw new Error(`${label} agents must be a bounded array.`);
  }
  const agents = value.agents.map((agent) => parseAidenRemoteChatAgent(agent, label));
  const agentIds = new Set(agents.map((agent) => agent.agentId));
  if (agentIds.size !== agents.length) {
    throw new Error(`${label} agent ids must be unique.`);
  }
  for (const agent of agents) {
    if (agent.parentAgentId !== undefined && !agentIds.has(agent.parentAgentId)) {
      throw new Error(`${label} agent parent must appear in the same roster.`);
    }
  }
  const base = {
    version: AIDEN_REMOTE_CHAT_AGENT_ROSTER_VERSION,
    chatId,
    ...(turnId === undefined ? {} : { turnId }),
    ...(previousTurns === undefined ? {} : { previousTurns }),
    epoch,
    revision,
    updatedAt,
  };
  if (availability === "ready") {
    if (hasOwn(value, "unavailableReason")) {
      throw new Error(`${label} unavailableReason is only valid when unavailable.`);
    }
    if (agents.length > 0 && turnId === undefined) {
      throw new Error(`${label} turnId is required while agents are listed.`);
    }
    return { ...base, availability, agents };
  }
  const unavailableReason = enumMember(
    value.unavailableReason,
    AIDEN_REMOTE_CHAT_AGENT_ROSTER_UNAVAILABLE_REASONS,
    `${label} unavailableReason`,
  );
  if (agents.length !== 0) {
    throw new Error(`${label} agents must be empty when unavailable.`);
  }
  return { ...base, availability, unavailableReason, agents: [] };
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

/**
 * A provider or model id `GET /chats/{chatId}/context` can name. Request URLs
 * carry no percent-encoding, so only characters a query takes literally are
 * allowed (and no `'`, which the WHATWG URL parser escapes in an https
 * query): ids such as `custom:local`, `org/model:free` and `model@2024` fit.
 */
export const AIDEN_REMOTE_CONTEXT_MODEL_ID = /^[A-Za-z0-9._~:@/!$()*,;-]{1,256}$/u;

/** Every count and percentage is a non-negative finite number; `computedAt` is epoch milliseconds. */
export interface AidenRemoteContextPressure {
  contextTokens: number;
  contextWindow: number;
  inputBudgetTokens: number;
  reservedTokens: number;
  percentOfWindow: number;
  percentOfUsableInput: number;
  shouldCompact: boolean;
  messageTokens: number;
  staticTokens: number;
  source: "provider-anchored" | "estimated";
  computedAt: number;
}

/** `GET /chats/{chatId}/context`. `pressure` is null when the host cannot project the chat now. */
export interface AidenRemoteChatContextPressure {
  chatId: string;
  pressure: AidenRemoteContextPressure | null;
}

/** The JSON safe-integer bound: an epoch-ms `computedAt` and every count fit, an overflowed figure does not. */
const AIDEN_REMOTE_CONTEXT_PRESSURE_MAX_VALUE = Number.MAX_SAFE_INTEGER;

function contextPressureNumber(value: unknown, label: string): number {
  if (
    typeof value !== "number" ||
    !Number.isFinite(value) ||
    value < 0 ||
    value > AIDEN_REMOTE_CONTEXT_PRESSURE_MAX_VALUE
  ) {
    throw new Error(`${label} must be a bounded non-negative number.`);
  }
  return value;
}

export function parseAidenRemoteContextPressure(
  value: unknown,
  label = "Context pressure",
): AidenRemoteContextPressure {
  if (!isRecord(value)) throw new Error(`${label} must be an object.`);
  assertExactKeys(value, AIDEN_REMOTE_CONTEXT_PRESSURE_FIELDS, label);
  if (typeof value.shouldCompact !== "boolean")
    throw new Error(`${label} shouldCompact must be a boolean.`);
  if (value.source !== "provider-anchored" && value.source !== "estimated") {
    throw new Error(`${label} source is not supported.`);
  }
  const contextWindow = contextPressureNumber(value.contextWindow, `${label} contextWindow`);
  if (contextWindow < 1) throw new Error(`${label} contextWindow must be positive.`);
  return {
    contextTokens: contextPressureNumber(value.contextTokens, `${label} contextTokens`),
    contextWindow,
    inputBudgetTokens: contextPressureNumber(value.inputBudgetTokens, `${label} inputBudgetTokens`),
    reservedTokens: contextPressureNumber(value.reservedTokens, `${label} reservedTokens`),
    percentOfWindow: contextPressureNumber(value.percentOfWindow, `${label} percentOfWindow`),
    percentOfUsableInput: contextPressureNumber(
      value.percentOfUsableInput,
      `${label} percentOfUsableInput`,
    ),
    shouldCompact: value.shouldCompact,
    messageTokens: contextPressureNumber(value.messageTokens, `${label} messageTokens`),
    staticTokens: contextPressureNumber(value.staticTokens, `${label} staticTokens`),
    source: value.source,
    computedAt: contextPressureNumber(value.computedAt, `${label} computedAt`),
  };
}

/**
 * Reduce the host's own projection to the wire allowlist. Anything else the
 * projection carries (`breakdown`, `promptCache`, anchor detail) is dropped,
 * and a projection the allowlist cannot describe is refused.
 */
export function projectAidenRemoteContextPressure(pressure: object): AidenRemoteContextPressure {
  const source = pressure as Readonly<Record<string, unknown>>;
  const picked: Record<string, unknown> = {};
  for (const field of AIDEN_REMOTE_CONTEXT_PRESSURE_FIELDS) picked[field] = source[field];
  return parseAidenRemoteContextPressure(picked);
}

export function parseAidenRemoteChatContextPressure(
  value: unknown,
  label = "Chat context pressure",
): AidenRemoteChatContextPressure {
  if (!isRecord(value)) throw new Error(`${label} must be an object.`);
  assertExactKeys(value, ["chatId", "pressure"], label);
  if (typeof value.chatId !== "string" || !/^[A-Za-z0-9._:-]{1,128}$/u.test(value.chatId)) {
    throw new Error(`${label} chatId must be a public identifier.`);
  }
  if (!hasOwn(value, "pressure")) throw new Error(`${label} must carry pressure.`);
  return {
    chatId: value.chatId,
    pressure:
      value.pressure === null
        ? null
        : parseAidenRemoteContextPressure(value.pressure, `${label} pressure`),
  };
}

export interface AidenRemoteStreamInputRequest {
  mode: AidenRemoteRunInputMode;
  text: string;
}

export type AidenRemoteStreamInputRejectionReason = ChatRunInputRejectionReason;

/**
 * Admission receipt for `POST /streams/{streamId}/inputs`. `committed` means
 * the user message is durable in the chat transcript; a rejected-but-committed
 * input remains conversation history and must not be resent.
 */
export interface AidenRemoteStreamInputResult {
  streamId: string;
  chatId: string;
  turnId: string;
  mode: AidenRemoteRunInputMode;
  status: "admitted" | "rejected";
  queue?: "steer" | "follow-up";
  reason?: AidenRemoteStreamInputRejectionReason;
  committed: boolean;
  messageId?: string;
}

export function parseAidenRemoteStreamInputRequest(value: unknown): AidenRemoteStreamInputRequest {
  if (!isRecord(value)) {
    throw new Error("Stream input request must be an object.");
  }
  assertExactKeys(value, ["mode", "text"], "Stream input request");
  const mode = enumMember(value.mode, AIDEN_REMOTE_RUN_INPUT_MODES, "Stream input mode");
  const text = boundedText(value.text, "Stream input text", AIDEN_REMOTE_RUN_INPUT_MAX_TEXT);
  return { mode, text };
}

export function parseAidenRemoteStreamInputResult(value: unknown): AidenRemoteStreamInputResult {
  if (!isRecord(value)) {
    throw new Error("Stream input result must be an object.");
  }
  assertExactKeys(
    value,
    ["streamId", "chatId", "turnId", "mode", "status", "queue", "reason", "committed", "messageId"],
    "Stream input result",
  );
  const streamId = boundedText(value.streamId, "Stream input result streamId", 128);
  const chatId = boundedText(value.chatId, "Stream input result chatId", 128);
  const turnId = boundedText(value.turnId, "Stream input result turnId", 128);
  const mode = enumMember(value.mode, AIDEN_REMOTE_RUN_INPUT_MODES, "Stream input result mode");
  const status = enumMember(
    value.status,
    ["admitted", "rejected"] as const,
    "Stream input result status",
  );
  const queue = hasOwn(value, "queue")
    ? enumMember(value.queue, ["steer", "follow-up"] as const, "Stream input result queue")
    : undefined;
  const reason = hasOwn(value, "reason")
    ? enumMember(
        value.reason,
        ["run_not_active", "cancelled", "capacity", "invalid"] as const,
        "Stream input result reason",
      )
    : undefined;
  if (typeof value.committed !== "boolean") {
    throw new Error("Stream input result committed must be boolean.");
  }
  const messageId = hasOwn(value, "messageId")
    ? boundedText(value.messageId, "Stream input result messageId", 128)
    : undefined;
  if (
    status === "admitted" &&
    (queue === undefined ||
      reason !== undefined ||
      value.committed !== true ||
      messageId === undefined)
  ) {
    throw new Error("Admitted stream input results must carry queue, committed, and messageId.");
  }
  if (status === "rejected" && (reason === undefined || queue !== undefined)) {
    throw new Error("Rejected stream input results must carry reason and no queue.");
  }
  if (value.committed === true && messageId === undefined) {
    throw new Error("Committed stream input results must carry messageId.");
  }
  return {
    streamId,
    chatId,
    turnId,
    mode,
    status,
    ...(queue === undefined ? {} : { queue }),
    ...(reason === undefined ? {} : { reason }),
    committed: value.committed,
    ...(messageId === undefined ? {} : { messageId }),
  };
}

export interface AidenRemotePendingQuestion {
  promptId: string;
  streamId: string;
  chatId: string;
  toolCallId: string;
  questions: AskUserQuestionV1[];
  expiresAt: string;
}

export interface AidenRemotePendingQuestionResponse {
  question: AidenRemotePendingQuestion | null;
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

export function parseAidenRemotePendingQuestionResponse(
  value: unknown,
): AidenRemotePendingQuestionResponse {
  if (!isRecord(value)) {
    throw new Error("Pending question response must be an object.");
  }
  assertExactKeys(value, ["question"], "Pending question response");
  return {
    question: value.question === null ? null : parseAidenRemotePendingQuestion(value.question),
  };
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

export function parseAidenRemoteDeviceCapabilitiesUpdateRequest(
  value: unknown,
): AidenRemoteDeviceCapabilitiesUpdateRequest {
  if (!isRecord(value)) {
    throw new Error("Device capabilities update request must be an object.");
  }
  assertExactKeys(value, ["accepts"], "Device capabilities update request");
  const entries = value.accepts;
  if (
    !Array.isArray(entries) ||
    entries.length < 1 ||
    entries.length > AIDEN_REMOTE_NEGOTIABLE_CAPABILITIES.length ||
    new Set(entries).size !== entries.length ||
    entries.some(
      (entry) =>
        typeof entry !== "string" ||
        !(AIDEN_REMOTE_NEGOTIABLE_CAPABILITIES as readonly string[]).includes(entry),
    )
  ) {
    throw new Error("Device capabilities update accepts must list known negotiable capabilities.");
  }
  return { accepts: entries as AidenRemoteNegotiableCapability[] };
}

function parseLegacyNonNegotiatingFixture(
  value: unknown,
  canonical: {
    instanceId: string;
  },
): AidenRemoteLegacyNonNegotiatingFixture {
  if (!isRecord(value) || !isRecord(value.pairingExchange) || !isRecord(value.server)) {
    throw new Error("Legacy non-negotiating fixture is invalid.");
  }
  assertExactKeys(value, ["pairingExchange", "server"], "Legacy non-negotiating fixture");
  const pairing = value.pairingExchange;
  assertExactKeys(
    pairing,
    [
      "protocolVersion",
      "instanceId",
      "deviceId",
      "credential",
      "capabilities",
      "displayName",
      "endpoint",
      "serverSpkiSha256",
    ],
    "Legacy pairing exchange",
  );
  const server = value.server;
  assertExactKeys(
    server,
    [
      "protocolVersion",
      "instanceId",
      "name",
      "appVersion",
      "capabilities",
      "connectionMode",
      "minimumClientVersion",
      "serverTime",
    ],
    "Legacy server projection",
  );
  if (pairing.protocolVersion !== 1 || server.protocolVersion !== 1) {
    throw new Error("Legacy fixture protocolVersion must be 1.");
  }
  if (pairing.instanceId !== canonical.instanceId || server.instanceId !== canonical.instanceId) {
    throw new Error("Legacy fixture instance does not match the canonical fixture.");
  }
  const legacyEndpoint = boundedText(pairing.endpoint, "Legacy pairing endpoint", 2_048);
  assertAidenRemoteEndpoint(legacyEndpoint);
  const legacyFingerprint = boundedText(pairing.serverSpkiSha256, "Legacy pairing fingerprint", 80);
  if (!/^sha256\/[A-Za-z0-9+/]{43}=$/u.test(legacyFingerprint)) {
    throw new Error("Legacy pairing fingerprint must be a SHA-256 SPKI digest.");
  }
  const pairingCapabilities = parseCapabilityList(pairing.capabilities, "legacy pairing");
  const serverCapabilities = parseCapabilityList(server.capabilities, "legacy server device-grant");
  const isLegacy = (capability: AidenRemoteCapability) =>
    (AIDEN_REMOTE_LEGACY_CAPABILITIES as readonly string[]).includes(capability);
  if (
    pairingCapabilities.some((capability) => !isLegacy(capability)) ||
    serverCapabilities.some((capability) => !isLegacy(capability)) ||
    pairingCapabilities.length !== serverCapabilities.length ||
    pairingCapabilities.some((capability, index) => capability !== serverCapabilities[index])
  ) {
    throw new Error("Legacy non-negotiating fixture must contain only matching legacy grants.");
  }
  return {
    pairingExchange: {
      protocolVersion: 1,
      instanceId: boundedText(pairing.instanceId, "Legacy pairing instanceId", 128),
      deviceId: boundedText(pairing.deviceId, "Legacy pairing deviceId", 128),
      credential: (() => {
        const credential = boundedText(pairing.credential, "Legacy pairing credential", 43);
        assertBase64Url32(credential, "Legacy pairing credential");
        return credential;
      })(),
      capabilities: pairingCapabilities as (typeof AIDEN_REMOTE_LEGACY_CAPABILITIES)[number][],
      ...(hasOwn(pairing, "displayName")
        ? { displayName: boundedText(pairing.displayName, "Legacy pairing displayName", 80) }
        : {}),
      endpoint: legacyEndpoint,
      serverSpkiSha256: legacyFingerprint,
    },
    server: {
      protocolVersion: 1,
      instanceId: boundedText(server.instanceId, "Legacy server instanceId", 128),
      name: boundedText(server.name, "Legacy server name", 80),
      appVersion: boundedText(server.appVersion, "Legacy server appVersion", 40),
      capabilities: serverCapabilities as (typeof AIDEN_REMOTE_LEGACY_CAPABILITIES)[number][],
      connectionMode: enumMember(
        server.connectionMode,
        ["lan", "tailscale", "both"] as const,
        "Legacy server connectionMode",
      ),
      ...(hasOwn(server, "minimumClientVersion")
        ? {
            minimumClientVersion: boundedText(
              server.minimumClientVersion,
              "Legacy server minimumClientVersion",
              40,
            ),
          }
        : {}),
      serverTime: dateTimeValue(server.serverTime, "Legacy serverTime"),
    },
  };
}

function validateEventPayload(
  type: AidenRemoteEventType,
  payload: Record<string, unknown>,
  streamId: string,
): void {
  if (type === "task_update") {
    const progress = parseAidenRemoteChatTaskProgress(payload, "task_update payload");
    if (progress.chatId !== streamId) {
      throw new Error("task_update payload chatId must match the event streamId.");
    }
    return;
  }
  if (type === "agents_update") {
    const roster = parseAidenRemoteChatAgentRoster(payload, "agents_update payload");
    if (roster.chatId !== streamId) {
      throw new Error("agents_update payload chatId must match the event streamId.");
    }
    return;
  }
  const keys = EVENT_PAYLOAD_KEYS[type];
  const allowedKeys = type === "snapshot" ? [...keys, "reason"] : keys;
  assertExactKeys(payload, allowedKeys, `${type} payload`);
  for (const key of keys) {
    if (!(key in payload)) throw new Error(`${type} payload is missing required field ${key}.`);
  }
  if (type === "app_controls_changed") {
    if (!Number.isSafeInteger(payload.revision) || (payload.revision as number) < 0)
      throw new Error("Invalid app control revision.");
  } else if (type === "snapshot") {
    assertBoundedString(payload, "chatId", 128);
    assertBoundedString(payload, "turnId", 128);
    if (!Number.isSafeInteger(payload.nextSequence) || (payload.nextSequence as number) < 1)
      throw new Error("snapshot nextSequence must be positive.");
    if (
      "reason" in payload &&
      (typeof payload.reason !== "string" ||
        !(AIDEN_REMOTE_SNAPSHOT_REASONS as readonly string[]).includes(payload.reason))
    ) {
      throw new Error("snapshot reason is invalid.");
    }
  } else if (type === "status") {
    const state = requiredString(payload, "state");
    if (!["queued", "running", "waiting_for_approval", "reconciling"].includes(state))
      throw new Error("status state is invalid.");
  } else if (type === "text_delta" || type === "reasoning_delta") {
    assertBoundedString(payload, "text", 200_000);
  } else if (type === "tool_started") {
    assertBoundedString(payload, "toolId", 128);
    assertBoundedString(payload, "name", 120);
  } else if (type === "tool_finished") {
    assertBoundedString(payload, "toolId", 128);
    if (!["succeeded", "failed", "cancelled"].includes(requiredString(payload, "status")))
      throw new Error("tool status is invalid.");
  } else if (type === "timeline") {
    if (!parseGenerationTimeline(payload.timeline)) {
      throw new Error("timeline payload must contain a renderer-safe generation timeline.");
    }
  } else if (type === "approval_required") {
    assertBoundedString(payload, "approvalId", 128);
    assertBoundedString(payload, "summary", 2_000);
    parseStrictRfc3339(requiredString(payload, "expiresAt"), "Approval expiry");
  } else if (type === "question_required") {
    assertBoundedString(payload, "promptId", 128);
    if (!parseAskUserQuestions(payload.questions)) {
      throw new Error("question_required payload must contain valid questions.");
    }
    parseStrictRfc3339(requiredString(payload, "expiresAt"), "Question expiry");
  } else if (type === "done") {
    assertBoundedString(payload, "messageId", 128);
  } else if (type === "error") {
    const code = assertBoundedString(payload, "code", 80);
    if (!(AIDEN_REMOTE_ERROR_CODES as readonly string[]).includes(code))
      throw new Error("stream error code is invalid.");
    assertBoundedString(payload, "message", 2_000);
  } else if (type === "cancelled") {
    if (!["device", "server"].includes(requiredString(payload, "source")))
      throw new Error("cancellation source is invalid.");
  }
}

function assertBase64Url32(value: string, label: string): void {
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

function isCanonicalAidenIPv6(value: string): boolean {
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

function isCanonicalAidenDnsHost(value: string): boolean {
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

function isCanonicalAidenPort(value: string): boolean {
  if (!/^[1-9][0-9]{0,4}$/u.test(value)) return false;
  const port = Number(value);
  return Number.isInteger(port) && port >= 1 && port <= AIDEN_REMOTE_MAX_ENDPOINT_PORT;
}

function isCanonicalAidenAuthority(value: string): boolean {
  // Keep the raw grammar ASCII-only. This rejects C0/DEL, all Unicode
  // whitespace and normalization-sensitive host spellings before either URL
  // implementation can decode or normalize them.
  for (const character of value) {
    const codePoint = character.codePointAt(0)!;
    if (codePoint > 0x7f || codePoint <= 0x20 || codePoint === 0x7f) return false;
  }

  let host: string;
  let rawPort: string | undefined;
  if (value.startsWith("[")) {
    const closingBracket = value.indexOf("]");
    if (
      closingBracket <= 1 ||
      value.indexOf("[", 1) >= 0 ||
      value.indexOf("]", closingBracket + 1) >= 0
    )
      return false;
    host = value.slice(1, closingBracket);
    const suffix = value.slice(closingBracket + 1);
    if (suffix) {
      if (!suffix.startsWith(":")) return false;
      rawPort = suffix.slice(1);
    }
    if (!isCanonicalAidenIPv6(host)) return false;
  } else {
    if (value.includes("[") || value.includes("]")) return false;
    const firstColon = value.indexOf(":");
    if (firstColon >= 0) {
      if (firstColon !== value.lastIndexOf(":")) return false;
      host = value.slice(0, firstColon);
      rawPort = value.slice(firstColon + 1);
    } else {
      host = value;
    }
    if (!isCanonicalAidenDnsHost(host)) return false;
  }

  return rawPort === undefined || isCanonicalAidenPort(rawPort);
}

function hasCanonicalRawEndpointSyntax(value: string): boolean {
  // WHATWG URL parsing removes raw and percent-encoded dot segments and
  // normalizes empty trailing query/fragment markers. Match the complete wire
  // syntax first so only one exact HTTPS endpoint spelling reaches URL parsing.
  const match = /^https:\/\/([^/?#]+)\/api\/aiden\/v1$/u.exec(value);
  if (!match) return false;

  const authority = match[1]!;
  return isCanonicalAidenAuthority(authority);
}

export function assertAidenRemoteEndpoint(value: string): void {
  if (Buffer.byteLength(value, "utf8") > AIDEN_REMOTE_MAX_ENDPOINT_UTF8_BYTES) {
    throw new Error(
      `Pairing endpoint exceeds ${AIDEN_REMOTE_MAX_ENDPOINT_UTF8_BYTES} UTF-8 bytes.`,
    );
  }
  if (!hasCanonicalRawEndpointSyntax(value)) {
    throw new Error("Pairing endpoint must be the canonical HTTPS Aiden v1 URL.");
  }
  let endpoint: URL;
  try {
    endpoint = new URL(value);
  } catch {
    throw new Error("Pairing endpoint must be the canonical HTTPS Aiden v1 URL.");
  }
  if (
    endpoint.protocol !== "https:" ||
    endpoint.username ||
    endpoint.password ||
    endpoint.search ||
    endpoint.hash ||
    endpoint.pathname !== AIDEN_REMOTE_BASE_PATH
  )
    throw new Error("Pairing endpoint must be the canonical HTTPS Aiden v1 URL.");
}

export function parseAidenRemoteStreamEvent(value: unknown): AidenRemoteStreamEvent | null {
  if (!isRecord(value)) throw new Error("Aiden Remote event must be an object.");
  if ("payload" in value && !isRecord(value.payload)) {
    throw new Error("Aiden Remote event payload must be an object.");
  }
  if (value.protocolVersion !== AIDEN_REMOTE_PROTOCOL_VERSION) {
    throw new Error("Aiden Remote event has an unsupported protocolVersion.");
  }
  const streamId = assertBoundedString(value, "streamId", 128);
  const sequence = requiredInteger(value, "sequence");
  if (sequence < 1) throw new Error("Aiden Remote event sequence must be positive.");
  const timestamp = requiredString(value, "timestamp");
  parseStrictRfc3339(timestamp, "Aiden Remote event timestamp");
  const type = assertBoundedString(value, "type", 80);
  if (typeof value.terminal !== "boolean")
    throw new Error("Aiden Remote event terminal must be boolean.");
  if (!isRecord(value.payload)) throw new Error("Aiden Remote event payload must be an object.");
  if (Object.keys(value.payload).length > 32)
    throw new Error("Aiden Remote event payload has too many properties.");
  if (!(AIDEN_REMOTE_EVENT_TYPES as readonly string[]).includes(type)) {
    if (value.terminal) throw new Error(`Unknown terminal Aiden Remote event type ${type}.`);
    assertNoForbiddenWireKeys(value, "event");
    return null;
  }
  const knownType = type as AidenRemoteEventType;
  if (value.terminal !== TERMINAL_EVENT_TYPES.has(knownType)) {
    throw new Error(`Aiden Remote event ${type} has an invalid terminal classification.`);
  }
  validateEventPayload(knownType, value.payload, streamId);
  assertNoForbiddenWireKeys(value, "event");
  return {
    protocolVersion: AIDEN_REMOTE_PROTOCOL_VERSION,
    streamId,
    sequence,
    timestamp,
    type: knownType,
    terminal: value.terminal,
    payload: value.payload,
  };
}

export function assertOrderedAidenRemoteEvents(events: readonly AidenRemoteStreamEvent[]): void {
  const lastByStream = new Map<string, number>();
  const terminalStreams = new Set<string>();
  for (const event of events) {
    if (terminalStreams.has(event.streamId)) {
      throw new Error(
        `Aiden Remote stream ${event.streamId} contains an event after terminal state.`,
      );
    }
    const previous = lastByStream.get(event.streamId) ?? 0;
    if (event.type === "snapshot" && event.payload.nextSequence !== event.sequence + 1) {
      throw new Error(
        `Aiden Remote stream ${event.streamId} snapshot nextSequence must equal sequence + 1.`,
      );
    }
    // A reader-local retention gap snapshot (or a legacy reason-less snapshot)
    // sits at earliest - 1 with nextSequence = earliest, jumping ahead of the
    // lagging cursor; provider resets and every other event must stay contiguous.
    const canJumpToRecoveryBoundary =
      event.type === "snapshot" &&
      event.payload.reason !== "reset" &&
      event.sequence >= previous + 1;
    if (!canJumpToRecoveryBoundary && event.sequence !== previous + 1) {
      throw new Error(
        `Aiden Remote stream ${event.streamId} expected sequence ${previous + 1}, received ${event.sequence}.`,
      );
    }
    lastByStream.set(event.streamId, event.sequence);
    if (event.terminal) {
      terminalStreams.add(event.streamId);
    }
  }
}

// --- Contract revision 25 parsers -------------------------------------------

function parseBotSessionStateView(
  value: Record<string, unknown>,
  label: string,
): AidenRemoteBotSessionStateView {
  const state = enumMember(value.state, AIDEN_REMOTE_BOT_SESSION_STATES, `${label} state`);
  const interrupted = requiredBooleanValue(value.interrupted, `${label} interrupted`);
  if (interrupted !== (state === "interrupted")) {
    throw new Error(`${label} interrupted must agree with its state.`);
  }
  if (hasOwn(value, "blocked") && !interrupted) {
    throw new Error(`${label} blocked is only valid while interrupted.`);
  }
  return {
    state,
    interrupted,
    ...(hasOwn(value, "blocked")
      ? {
          blocked: enumMember(
            value.blocked,
            AIDEN_REMOTE_BOT_SESSION_BLOCKED_REASONS,
            `${label} blocked`,
          ),
        }
      : {}),
  };
}

export function parseAidenRemoteBotSessionStateView(
  value: unknown,
): AidenRemoteBotSessionStateView {
  if (!isRecord(value)) throw new Error("Bot session state must be an object.");
  assertExactKeys(value, ["state", "interrupted", "blocked"], "Bot session state");
  return parseBotSessionStateView(value, "Bot session");
}

const BOT_SESSION_ENTRY_ID = /^[A-Za-z0-9._:-]{1,128}$/u;

export function parseAidenRemoteBotSessionEntry(value: unknown): AidenRemoteBotSessionEntry {
  if (!isRecord(value)) throw new Error("Bot session entry must be an object.");
  if (
    (AIDEN_REMOTE_BOT_SETTINGS_CHANGE_ENTRY_TYPES as readonly unknown[]).includes(value.type) ||
    (AIDEN_REMOTE_BOT_SUGGESTION_ENTRY_TYPES as readonly unknown[]).includes(value.type)
  ) {
    return parseAidenRemoteBotUxEntry(value);
  }
  const id = boundedText(value.id, "Bot session entry id", 128);
  if (!BOT_SESSION_ENTRY_ID.test(id)) throw new Error("Bot session entry id is invalid.");
  switch (value.type) {
    case "message": {
      assertExactKeys(
        value,
        ["type", "id", "role", "text", "createdAt", "label", "interrupted", "submissionId"],
        "Bot session message",
      );
      const role = enumMember(
        value.role,
        ["user", "assistant"] as const,
        "Bot session message role",
      );
      if (hasOwn(value, "interrupted") && (value.interrupted !== true || role !== "assistant")) {
        throw new Error("Only an assistant message can be marked interrupted.");
      }
      // A routine's input (it has a label) is never the person's message.
      if (hasOwn(value, "submissionId") && (role !== "user" || hasOwn(value, "label"))) {
        throw new Error("Only the person's message can carry a submissionId.");
      }
      const submissionId = hasOwn(value, "submissionId")
        ? boundedText(value.submissionId, "Bot session message submissionId", 64)
        : undefined;
      if (submissionId !== undefined && !AIDEN_REMOTE_BOT_SUBMISSION_ID.test(submissionId)) {
        throw new Error("Bot session message submissionId is invalid.");
      }
      return {
        type: "message",
        id,
        role,
        text: boundedText(
          value.text,
          "Bot session message text",
          AIDEN_REMOTE_BOT_SESSION_MAX_TEXT_CHARS,
          true,
        ),
        ...(hasOwn(value, "createdAt")
          ? { createdAt: dateTimeValue(value.createdAt, "Bot session message createdAt") }
          : {}),
        ...(hasOwn(value, "label")
          ? { label: boundedText(value.label, "Bot session message label", 120) }
          : {}),
        ...(hasOwn(value, "interrupted") ? { interrupted: true as const } : {}),
        ...(submissionId !== undefined ? { submissionId } : {}),
      };
    }
    case "connect_card":
      assertExactKeys(
        value,
        ["type", "id", "pluginId", "name", "iconId", "reason", "status"],
        "Bot connect card",
      );
      return {
        type: "connect_card",
        id,
        pluginId: boundedPluginId(value.pluginId, "Bot connect card pluginId"),
        name: boundedText(value.name, "Bot connect card name", 120),
        iconId: boundedPluginId(value.iconId, "Bot connect card iconId"),
        reason: boundedText(value.reason, "Bot connect card reason", 280),
        status: enumMember(
          value.status,
          ["pending", "connected", "dismissed"] as const,
          "Bot connect card status",
        ),
      };
    case "notice":
      assertExactKeys(value, ["type", "id", "notice"], "Bot session notice");
      return {
        type: "notice",
        id,
        notice: enumMember(value.notice, ["session_reset"] as const, "Bot session notice"),
      };
    case "failed_turn":
      assertExactKeys(value, ["type", "id", "createdAt", "retryText"], "Bot failed turn");
      return {
        type: "failed_turn",
        id,
        ...(hasOwn(value, "createdAt")
          ? { createdAt: dateTimeValue(value.createdAt, "Bot failed turn createdAt") }
          : {}),
        ...(hasOwn(value, "retryText")
          ? {
              retryText: boundedText(
                value.retryText,
                "Bot failed turn retryText",
                AIDEN_REMOTE_BOT_SESSION_MAX_TEXT_CHARS,
              ),
            }
          : {}),
      };
    case "peer": {
      assertExactKeys(
        value,
        [
          "type",
          "id",
          "exchangeId",
          "direction",
          "peerBotId",
          "peerName",
          "messageKind",
          "createdAt",
          "final",
        ],
        "Bot peer entry",
      );
      const messageKind = enumMember(
        value.messageKind,
        ["request", "question", "status", "fyi", "result"] as const,
        "Peer message kind",
      );
      if (hasOwn(value, "final") && (value.final !== true || messageKind !== "result"))
        throw new Error("Only a final peer result may carry the final flag.");
      return {
        type: "peer",
        id,
        exchangeId: parseBotPeerId(value.exchangeId),
        direction: enumMember(value.direction, ["sent", "received"] as const, "Peer direction"),
        peerBotId: parseBotPeerId(value.peerBotId),
        peerName: boundedText(value.peerName, "Peer name", 160),
        messageKind,
        ...(hasOwn(value, "createdAt")
          ? { createdAt: dateTimeValue(value.createdAt, "Peer entry createdAt") }
          : {}),
        ...(value.final === true ? { final: true as const } : {}),
      };
    }
    case "memory_update":
      assertExactKeys(value, ["type", "id", "createdAt", "text"], "Bot memory update");
      return {
        type: "memory_update",
        id,
        ...(hasOwn(value, "createdAt")
          ? { createdAt: dateTimeValue(value.createdAt, "Bot memory update createdAt") }
          : {}),
        ...(hasOwn(value, "text")
          ? {
              text: boundedText(
                value.text,
                "Bot memory update text",
                AIDEN_REMOTE_BOT_MEMORY_TEXT_MAX_CHARS,
              ),
            }
          : {}),
      };
    case "routine_proposal": {
      assertExactKeys(
        value,
        ["type", "id", "proposalId", "name", "prompt", "label", "status", "routineId", "createdAt"],
        "Bot routine proposal",
      );
      const status = enumMember(
        value.status,
        AIDEN_REMOTE_BOT_ROUTINE_PROPOSAL_STATUSES,
        "Bot routine proposal status",
      );
      if (hasOwn(value, "routineId") && status !== "accepted") {
        throw new Error("Only an accepted routine proposal names its routine.");
      }
      return {
        type: "routine_proposal",
        id,
        proposalId: parseAidenRemoteBotRoutineProposalId(value.proposalId),
        name: boundedText(value.name, "Bot routine proposal name", 120),
        prompt: boundedText(
          value.prompt,
          "Bot routine proposal prompt",
          AIDEN_REMOTE_BOT_SESSION_MAX_TEXT_CHARS,
        ),
        label: boundedText(value.label, "Bot routine proposal label", 120),
        status,
        ...(hasOwn(value, "routineId")
          ? { routineId: boundedText(value.routineId, "Bot routine proposal routineId", 160) }
          : {}),
        ...(hasOwn(value, "createdAt")
          ? { createdAt: dateTimeValue(value.createdAt, "Bot routine proposal createdAt") }
          : {}),
      };
    }
    case "shared_image": {
      assertExactKeys(value, ["type", "id", "name", "mimeType", "size"], "Bot shared image");
      const size = value.size;
      if (
        typeof size !== "number" ||
        !Number.isSafeInteger(size) ||
        size < 1 ||
        size > AIDEN_REMOTE_BOT_SHARED_IMAGE_MAX_BYTES
      ) {
        throw new Error("Bot shared image size is invalid.");
      }
      return {
        type: "shared_image",
        id,
        name: boundedText(
          value.name,
          "Bot shared image name",
          AIDEN_REMOTE_BOT_SHARED_IMAGE_NAME_MAX_CHARS,
        ),
        mimeType: enumMember(
          value.mimeType,
          AIDEN_REMOTE_BOT_SHARED_IMAGE_MIME_TYPES,
          "Bot shared image mimeType",
        ),
        size,
      };
    }
    default:
      throw new Error("Bot session entry type is invalid.");
  }
}

const BOT_ROUTINE_PROPOSAL_ID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/u;
const BOT_MEMORY_ID = /^[0-9a-f]{16}$/u;

/** A proposal id: a lowercase UUID minted by the host. */
export function parseAidenRemoteBotRoutineProposalId(value: unknown): string {
  if (typeof value !== "string" || !BOT_ROUTINE_PROPOSAL_ID.test(value)) {
    throw new Error("Bot routine proposal id is invalid.");
  }
  return value;
}

function parseBotMemoryTarget(value: unknown, label: string): AidenRemoteBotMemoryTarget {
  return enumMember(value, ["memory", "user"] as const, label);
}

function parseBotMemoryEntryId(value: unknown, label: string): string {
  if (typeof value !== "string" || !BOT_MEMORY_ID.test(value))
    throw new Error(`${label} is invalid.`);
  return value;
}

function parseBotMemoryStore(value: unknown, label: string): AidenRemoteBotMemoryStore {
  if (!isRecord(value)) throw new Error(`${label} must be an object.`);
  assertExactKeys(value, ["entries", "usedChars", "limitChars", "overBudget"], label);
  if (
    !Array.isArray(value.entries) ||
    value.entries.length > AIDEN_REMOTE_BOT_MEMORY_STORE_MAX_ENTRIES
  ) {
    throw new Error(
      `${label} entries must contain at most ${AIDEN_REMOTE_BOT_MEMORY_STORE_MAX_ENTRIES} items.`,
    );
  }
  const entries = value.entries.map((entry) => {
    if (!isRecord(entry)) throw new Error(`${label} entry must be an object.`);
    assertExactKeys(entry, ["id", "text"], `${label} entry`);
    return {
      id: parseBotMemoryEntryId(entry.id, `${label} entry id`),
      text: boundedText(entry.text, `${label} entry text`, AIDEN_REMOTE_BOT_MEMORY_ENTRY_MAX_CHARS),
    };
  });
  if (new Set(entries.map((entry) => entry.id)).size !== entries.length) {
    throw new Error(`${label} entry ids must be unique.`);
  }
  return {
    entries,
    usedChars: boundedIntegerValue(value.usedChars, `${label} usedChars`, 0, 1_000_000),
    limitChars: boundedIntegerValue(value.limitChars, `${label} limitChars`, 1, 1_000_000),
    overBudget: requiredBooleanValue(value.overBudget, `${label} overBudget`),
  };
}

export function parseAidenRemoteBotMemory(value: unknown): AidenRemoteBotMemory {
  if (!isRecord(value)) throw new Error("Bot memory must be an object.");
  assertExactKeys(
    value,
    ["botId", "revision", "readable", "memory", "user", "updatedAt"],
    "Bot memory",
  );
  if (!hasOwn(value, "updatedAt")) throw new Error("Bot memory updatedAt is required.");
  const revision = boundedText(value.revision, "Bot memory revision", 64);
  if (!/^[0-9a-f]{16}$/u.test(revision)) throw new Error("Bot memory revision is invalid.");
  return {
    botId: boundedBotId(value.botId, "Bot memory botId"),
    revision,
    readable: requiredBooleanValue(value.readable, "Bot memory readable"),
    memory: parseBotMemoryStore(value.memory, "Bot memory notes"),
    user: parseBotMemoryStore(value.user, "Bot memory about the person"),
    updatedAt:
      value.updatedAt === null ? null : dateTimeValue(value.updatedAt, "Bot memory updatedAt"),
  };
}

export function parseAidenRemoteBotMemoryEditRequest(
  value: unknown,
): AidenRemoteBotMemoryEditRequest {
  if (!isRecord(value)) throw new Error("Bot memory edit request must be an object.");
  assertExactKeys(value, ["edit"], "Bot memory edit request");
  const edit = value.edit;
  if (!isRecord(edit)) throw new Error("Bot memory edit must be an object.");
  switch (edit.kind) {
    case "replace":
      assertExactKeys(edit, ["kind", "target", "entryId", "text"], "Bot memory replace");
      return {
        edit: {
          kind: "replace",
          target: parseBotMemoryTarget(edit.target, "Bot memory replace target"),
          entryId: parseBotMemoryEntryId(edit.entryId, "Bot memory replace entryId"),
          text: boundedText(
            edit.text,
            "Bot memory replace text",
            AIDEN_REMOTE_BOT_MEMORY_ENTRY_MAX_CHARS,
          ),
        },
      };
    case "remove":
      assertExactKeys(edit, ["kind", "target", "entryId"], "Bot memory remove");
      return {
        edit: {
          kind: "remove",
          target: parseBotMemoryTarget(edit.target, "Bot memory remove target"),
          entryId: parseBotMemoryEntryId(edit.entryId, "Bot memory remove entryId"),
        },
      };
    case "clear":
      assertExactKeys(edit, ["kind"], "Bot memory clear");
      return { edit: { kind: "clear" } };
    default:
      throw new Error("Bot memory edit kind is invalid.");
  }
}

export function parseAidenRemoteBotMemoryEditResponse(
  value: unknown,
): AidenRemoteBotMemoryEditResponse {
  if (!isRecord(value)) throw new Error("Bot memory edit response must be an object.");
  assertExactKeys(value, ["ok", "view"], "Bot memory edit response");
  if (value.ok !== true) throw new Error("Bot memory edit response must be ok.");
  return { ok: true, view: parseAidenRemoteBotMemory(value.view) };
}

export function parseAidenRemoteBotRoutineProposalRespondRequest(
  value: unknown,
): AidenRemoteBotRoutineProposalRespondRequest {
  if (!isRecord(value)) throw new Error("Bot routine proposal response must be an object.");
  assertExactKeys(value, ["decision"], "Bot routine proposal response");
  return {
    decision: enumMember(
      value.decision,
      ["accept", "dismiss"] as const,
      "Bot routine proposal decision",
    ),
  };
}

export function parseAidenRemoteBotRoutineProposalRespondResult(
  value: unknown,
): AidenRemoteBotRoutineProposalRespondResult {
  if (!isRecord(value)) throw new Error("Bot routine proposal result must be an object.");
  assertExactKeys(value, ["status", "routineId"], "Bot routine proposal result");
  const status = enumMember(
    value.status,
    ["accepted", "dismissed"] as const,
    "Bot routine proposal result status",
  );
  if (hasOwn(value, "routineId") !== (status === "accepted")) {
    throw new Error("An accepted routine proposal, and only one, names its routine.");
  }
  return {
    status,
    ...(hasOwn(value, "routineId")
      ? { routineId: boundedText(value.routineId, "Bot routine proposal routineId", 160) }
      : {}),
  };
}

export function parseAidenRemoteBotRoutineSuggestionList(
  value: unknown,
): AidenRemoteBotRoutineSuggestionList {
  if (!isRecord(value)) throw new Error("Bot routine suggestions must be an object.");
  assertExactKeys(value, ["suggestions"], "Bot routine suggestions");
  if (!Array.isArray(value.suggestions) || value.suggestions.length > 8) {
    throw new Error("Bot routine suggestions must contain at most 8 items.");
  }
  return {
    suggestions: value.suggestions.map((suggestion) => {
      if (!isRecord(suggestion)) throw new Error("Bot routine suggestion must be an object.");
      assertExactKeys(
        suggestion,
        ["id", "name", "prompt", "schedule", "label"],
        "Bot routine suggestion",
      );
      return {
        id: enumMember(suggestion.id, ["daily-check-in"] as const, "Bot routine suggestion id"),
        name: boundedText(suggestion.name, "Bot routine suggestion name", 120),
        prompt: boundedText(suggestion.prompt, "Bot routine suggestion prompt", 32_000),
        schedule: parseAidenRemoteBotRoutineSchedule(suggestion.schedule),
        label: boundedText(suggestion.label, "Bot routine suggestion label", 120),
      };
    }),
  };
}

export function parseAidenRemoteBotRoutineNotificationList(
  value: unknown,
): AidenRemoteBotRoutineNotificationList {
  if (!isRecord(value)) throw new Error("Bot routine notifications must be an object.");
  assertExactKeys(value, ["notifications", "now"], "Bot routine notifications");
  if (
    !Array.isArray(value.notifications) ||
    value.notifications.length > AIDEN_REMOTE_BOT_ROUTINE_NOTIFICATIONS_MAX
  ) {
    throw new Error(
      `Bot routine notifications must contain at most ${AIDEN_REMOTE_BOT_ROUTINE_NOTIFICATIONS_MAX} items.`,
    );
  }
  const notifications = value.notifications.map((notification) => {
    if (!isRecord(notification)) throw new Error("Bot routine notification must be an object.");
    assertExactKeys(
      notification,
      [
        "id",
        "kind",
        "botId",
        "botName",
        "routineId",
        "routineName",
        "status",
        "finishedAt",
        "preview",
      ],
      "Bot routine notification",
    );
    const kind = hasOwn(notification, "kind")
      ? enumMember(
          notification.kind,
          AIDEN_REMOTE_BOT_ROUTINE_NOTIFICATION_KINDS,
          "Bot notification kind",
        )
      : "routine";
    // A routine result says which routine ran and how it ended; an issue card
    // carries neither, and its `routineName` is the card's own title.
    if (kind === "issue" || kind === "peer" || kind === "message") {
      if (hasOwn(notification, "routineId") || hasOwn(notification, "status")) {
        throw new Error(
          "Bot issue, peer and message notifications must not carry routineId or status.",
        );
      }
    } else if (!hasOwn(notification, "routineId") || !hasOwn(notification, "status")) {
      throw new Error("Bot routine notification must carry routineId and status.");
    }
    return {
      id: boundedText(notification.id, "Bot routine notification id", 160),
      ...(hasOwn(notification, "kind") ? { kind } : {}),
      botId: boundedBotId(notification.botId, "Bot routine notification botId"),
      botName: boundedText(notification.botName, "Bot routine notification botName", 80),
      ...(hasOwn(notification, "routineId")
        ? {
            routineId: boundedText(
              notification.routineId,
              "Bot routine notification routineId",
              160,
            ),
          }
        : {}),
      routineName: boundedText(
        notification.routineName,
        "Bot routine notification routineName",
        120,
      ),
      ...(hasOwn(notification, "status")
        ? {
            status: enumMember(
              notification.status,
              ["succeeded", "failed"] as const,
              "Bot routine notification status",
            ),
          }
        : {}),
      finishedAt: dateTimeValue(notification.finishedAt, "Bot routine notification finishedAt"),
      preview: boundedText(
        notification.preview,
        "Bot routine notification preview",
        AIDEN_REMOTE_BOT_ROUTINE_NOTIFICATION_PREVIEW_MAX_CHARS,
      ),
    };
  });
  if (new Set(notifications.map((notification) => notification.id)).size !== notifications.length) {
    throw new Error("Bot routine notification ids must be unique.");
  }
  return { notifications, now: dateTimeValue(value.now, "Bot routine notifications now") };
}

function boundedPluginId(value: unknown, label: string): string {
  const id = boundedText(value, label, 80);
  if (!/^[a-z0-9][a-z0-9._-]*$/u.test(id)) throw new Error(`${label} is invalid.`);
  return id;
}

function boundedEpoch(value: unknown, label: string): string {
  const epoch = boundedText(value, label, 64);
  if (!/^[A-Za-z0-9_-]+$/u.test(epoch)) throw new Error(`${label} is invalid.`);
  return epoch;
}

/** The §11 allow-list: phase, app and startedAt, and nothing from the step. */
export function parseAidenRemoteBotSessionActivity(value: unknown): AidenRemoteBotSessionActivity {
  if (!isRecord(value)) throw new Error("Bot session activity must be an object.");
  assertExactKeys(value, ["phase", "app", "startedAt"], "Bot session activity");
  const phase = boundedText(value.phase, "Bot session activity phase", 32);
  if (!AIDEN_REMOTE_BOT_ACTIVITY_PHASE.test(phase))
    throw new Error("Bot session activity phase is invalid.");
  return {
    phase,
    ...(hasOwn(value, "app")
      ? {
          app: boundedText(
            value.app,
            "Bot session activity app",
            AIDEN_REMOTE_BOT_ACTIVITY_APP_MAX_CHARS,
          ),
        }
      : {}),
    startedAt: boundedIntegerValue(
      value.startedAt,
      "Bot session activity startedAt",
      0,
      Number.MAX_SAFE_INTEGER,
    ),
  };
}

export function parseAidenRemoteBotQueuedMessage(value: unknown): AidenRemoteBotQueuedMessage {
  if (!isRecord(value)) throw new Error("Bot queued message must be an object.");
  assertExactKeys(value, ["submissionId", "mode", "text"], "Bot queued message");
  const submissionId = boundedText(value.submissionId, "Bot queued message submissionId", 64);
  if (!AIDEN_REMOTE_BOT_SUBMISSION_ID.test(submissionId))
    throw new Error("Bot queued message submissionId is invalid.");
  return {
    submissionId,
    mode: enumMember(value.mode, AIDEN_REMOTE_BOT_WHEN_BUSY_MODES, "Bot queued message mode"),
    text: boundedText(value.text, "Bot queued message text", AIDEN_REMOTE_BOT_MESSAGE_MAX_CHARS),
  };
}

export function parseAidenRemoteBotQueuedList(value: unknown): AidenRemoteBotQueuedMessage[] {
  if (!Array.isArray(value)) throw new Error("Bot queued messages must be an array.");
  if (value.length > AIDEN_REMOTE_BOT_QUEUED_MAX) {
    throw new Error(
      `Bot queued messages must contain at most ${AIDEN_REMOTE_BOT_QUEUED_MAX} items.`,
    );
  }
  const queued = value.map(parseAidenRemoteBotQueuedMessage);
  if (new Set(queued.map((message) => message.submissionId)).size !== queued.length) {
    throw new Error("Bot queued message ids must be unique.");
  }
  return queued;
}

export function parseAidenRemoteBotSession(value: unknown): AidenRemoteBotSession {
  if (!isRecord(value)) throw new Error("Bot session must be an object.");
  assertExactKeys(
    value,
    [
      "botId",
      "epoch",
      "seq",
      "state",
      "interrupted",
      "blocked",
      "partial",
      "entries",
      "hasOlder",
      "question",
      "approval",
      "activity",
      "queued",
      "handoff",
      "issues",
      "accessRequest",
      "plan",
    ],
    "Bot session",
  );
  if (!hasOwn(value, "question")) throw new Error("Bot session question is required.");
  if (!hasOwn(value, "approval")) throw new Error("Bot session approval is required.");
  if (
    !Array.isArray(value.entries) ||
    value.entries.length > AIDEN_REMOTE_BOT_SESSION_MAX_ENTRIES
  ) {
    throw new Error(
      `Bot session entries must contain at most ${AIDEN_REMOTE_BOT_SESSION_MAX_ENTRIES} items.`,
    );
  }
  const entries = value.entries.map(parseAidenRemoteBotSessionEntry);
  if (new Set(entries.map((entry) => entry.id)).size !== entries.length) {
    throw new Error("Bot session entry ids must be unique.");
  }
  return {
    botId: boundedBotId(value.botId, "Bot session botId"),
    epoch: boundedEpoch(value.epoch, "Bot session epoch"),
    seq: boundedIntegerValue(value.seq, "Bot session seq", 0, Number.MAX_SAFE_INTEGER),
    ...parseBotSessionStateView(value, "Bot session"),
    ...(hasOwn(value, "partial")
      ? {
          partial: boundedText(
            value.partial,
            "Bot session partial",
            AIDEN_REMOTE_BOT_SESSION_MAX_TEXT_CHARS,
            true,
          ),
        }
      : {}),
    entries,
    hasOlder: requiredBooleanValue(value.hasOlder, "Bot session hasOlder"),
    question: value.question === null ? null : parseAidenRemoteBotQuestion(value.question),
    approval: value.approval === null ? null : parseAidenRemoteBotApproval(value.approval),
    ...(hasOwn(value, "activity")
      ? {
          activity:
            value.activity === null ? null : parseAidenRemoteBotSessionActivity(value.activity),
        }
      : {}),
    ...(hasOwn(value, "queued") ? { queued: parseAidenRemoteBotQueuedList(value.queued) } : {}),
    ...(hasOwn(value, "handoff")
      ? { handoff: value.handoff === null ? null : parseAidenRemoteBotHandoff(value.handoff) }
      : {}),
    ...(hasOwn(value, "issues") ? { issues: parseAidenRemoteBotIssueList(value.issues) } : {}),
    ...(hasOwn(value, "plan")
      ? { plan: value.plan === null ? null : parseAidenRemoteBotPlan(value.plan) }
      : {}),
    ...(hasOwn(value, "accessRequest")
      ? {
          accessRequest:
            value.accessRequest === null
              ? null
              : parseAidenRemoteBotAccessRequest(value.accessRequest),
        }
      : {}),
  };
}

export function parseAidenRemoteBotSessionEntriesPage(
  value: unknown,
): AidenRemoteBotSessionEntriesPage {
  if (!isRecord(value)) throw new Error("Bot session page must be an object.");
  assertExactKeys(value, ["botId", "epoch", "entries", "hasOlder"], "Bot session page");
  if (
    !Array.isArray(value.entries) ||
    value.entries.length > AIDEN_REMOTE_BOT_SESSION_MAX_ENTRIES
  ) {
    throw new Error(
      `Bot session page entries must contain at most ${AIDEN_REMOTE_BOT_SESSION_MAX_ENTRIES} items.`,
    );
  }
  const entries = value.entries.map(parseAidenRemoteBotSessionEntry);
  if (new Set(entries.map((entry) => entry.id)).size !== entries.length) {
    throw new Error("Bot session page entry ids must be unique.");
  }
  return {
    botId: boundedBotId(value.botId, "Bot session page botId"),
    epoch: boundedEpoch(value.epoch, "Bot session page epoch"),
    entries,
    hasOlder: requiredBooleanValue(value.hasOlder, "Bot session page hasOlder"),
  };
}

/** The `before` cursor of a session page: an entry id the device already holds. */
export function parseAidenRemoteBotSessionEntryId(value: unknown): string {
  const id = boundedText(value, "Bot session entry id", 128);
  if (!BOT_SESSION_ENTRY_ID.test(id)) throw new Error("Bot session entry id is invalid.");
  return id;
}

/** A queued message's `submissionId`, as the session's `queued` list names it. */
export function parseAidenRemoteBotSubmissionId(value: unknown): string {
  const id = boundedText(value, "Bot submissionId", 64);
  if (!AIDEN_REMOTE_BOT_SUBMISSION_ID.test(id)) throw new Error("Bot submissionId is invalid.");
  return id;
}

export function parseAidenRemoteBotQueuedWithdrawReceipt(
  value: unknown,
): AidenRemoteBotQueuedWithdrawReceipt {
  if (!isRecord(value)) throw new Error("Bot queued withdraw receipt must be an object.");
  assertExactKeys(value, ["submissionId", "outcome"], "Bot queued withdraw receipt");
  return {
    submissionId: parseAidenRemoteBotSubmissionId(value.submissionId),
    outcome: enumMember(
      value.outcome,
      AIDEN_REMOTE_BOT_QUEUED_WITHDRAW_OUTCOMES,
      "Bot queued withdraw outcome",
    ),
  };
}

export function parseAidenRemoteBotSessionEvent(value: unknown): AidenRemoteBotSessionEvent {
  if (!isRecord(value)) throw new Error("Bot session event must be an object.");
  assertExactKeys(
    value,
    ["protocolVersion", "botId", "epoch", "seq", "type", "payload"],
    "Bot session event",
  );
  if (value.protocolVersion !== AIDEN_REMOTE_PROTOCOL_VERSION) {
    throw new Error("Bot session event protocolVersion must be 1.");
  }
  const base = {
    protocolVersion: AIDEN_REMOTE_PROTOCOL_VERSION,
    botId: boundedBotId(value.botId, "Bot session event botId"),
    epoch: boundedEpoch(value.epoch, "Bot session event epoch"),
    seq: boundedIntegerValue(value.seq, "Bot session event seq", 0, Number.MAX_SAFE_INTEGER),
  };
  const payload = value.payload;
  if (!isRecord(payload)) throw new Error("Bot session event payload must be an object.");
  const type = enumMember(
    value.type,
    AIDEN_REMOTE_BOT_SESSION_EVENT_TYPES,
    "Bot session event type",
  );
  switch (type) {
    case "snapshot": {
      assertExactKeys(payload, ["session"], "Bot session snapshot event");
      const session = parseAidenRemoteBotSession(payload.session);
      if (
        session.botId !== base.botId ||
        session.epoch !== base.epoch ||
        session.seq !== base.seq
      ) {
        throw new Error("Bot session snapshot event must match its session.");
      }
      return { ...base, type, payload: { session } };
    }
    case "partial":
      assertExactKeys(payload, ["text"], "Bot session partial event");
      return {
        ...base,
        type,
        payload: {
          text: boundedText(
            payload.text,
            "Bot session partial",
            AIDEN_REMOTE_BOT_SESSION_MAX_TEXT_CHARS,
            true,
          ),
        },
      };
    case "entry":
      assertExactKeys(payload, ["entry"], "Bot session entry event");
      return { ...base, type, payload: { entry: parseAidenRemoteBotSessionEntry(payload.entry) } };
    case "state":
      return { ...base, type, payload: parseAidenRemoteBotSessionStateView(payload) };
    case "question":
      assertExactKeys(payload, ["question"], "Bot session question event");
      return {
        ...base,
        type,
        payload: {
          question:
            payload.question === null ? null : parseAidenRemoteBotQuestion(payload.question),
        },
      };
    case "approval":
      assertExactKeys(payload, ["approval"], "Bot session approval event");
      return {
        ...base,
        type,
        payload: {
          approval:
            payload.approval === null ? null : parseAidenRemoteBotApproval(payload.approval),
        },
      };
    case "activity":
      assertExactKeys(payload, ["activity"], "Bot session activity event");
      if (!hasOwn(payload, "activity"))
        throw new Error("Bot session activity event activity is required.");
      return {
        ...base,
        type,
        payload: {
          activity:
            payload.activity === null ? null : parseAidenRemoteBotSessionActivity(payload.activity),
        },
      };
    case "queued":
      assertExactKeys(payload, ["queued"], "Bot session queued event");
      return { ...base, type, payload: { queued: parseAidenRemoteBotQueuedList(payload.queued) } };
    case "plan":
      assertExactKeys(payload, ["plan"], "Bot plan event");
      if (!hasOwn(payload, "plan")) throw new Error("Bot plan event plan is required.");
      return {
        ...base,
        type: "plan",
        payload: { plan: payload.plan === null ? null : parseAidenRemoteBotPlan(payload.plan) },
      };
    case "access_request":
      assertExactKeys(payload, ["accessRequest"], "Bot access request event");
      if (!hasOwn(payload, "accessRequest"))
        throw new Error("Bot access request event accessRequest is required.");
      return {
        ...base,
        type: "access_request",
        payload: {
          accessRequest:
            payload.accessRequest === null
              ? null
              : parseAidenRemoteBotAccessRequest(payload.accessRequest),
        },
      };
    case "handoff":
      assertExactKeys(payload, ["handoff"], "Bot session handoff event");
      if (!hasOwn(payload, "handoff"))
        throw new Error("Bot session handoff event handoff is required.");
      return {
        ...base,
        type,
        payload: {
          handoff: payload.handoff === null ? null : parseAidenRemoteBotHandoff(payload.handoff),
        },
      };
    case "issues":
      assertExactKeys(payload, ["issues"], "Bot session issues event");
      return { ...base, type, payload: { issues: parseAidenRemoteBotIssueList(payload.issues) } };
    case "closed":
      assertExactKeys(payload, [], "Bot session closed event");
      return { ...base, type, payload: {} };
  }
}

const BOT_ATTACHMENT_ID = /^att_[A-Za-z0-9_-]{43}$/u;
export const AIDEN_REMOTE_BOT_MESSAGE_MAX_ATTACHMENTS = 10;

export function parseAidenRemoteBotMessageRequest(
  value: unknown,
  options: { allowWhenBusy?: boolean; allowAttachments?: boolean } = {},
): AidenRemoteBotMessageRequest {
  if (!isRecord(value)) throw new Error("Bot message request must be an object.");
  assertExactKeys(
    value,
    [
      "text",
      ...(options.allowWhenBusy === true ? ["whenBusy"] : []),
      ...(options.allowAttachments === true ? ["attachmentIds"] : []),
    ],
    "Bot message request",
  );
  const attachmentIds = hasOwn(value, "attachmentIds")
    ? parseBotAttachmentIds(value.attachmentIds)
    : undefined;
  // With attachments the words are optional, as in a workspace chat.
  const text = boundedText(
    value.text,
    "Bot message text",
    AIDEN_REMOTE_BOT_MESSAGE_MAX_CHARS,
    attachmentIds !== undefined,
  );
  if (attachmentIds === undefined && text.trim().length === 0)
    throw new Error("Bot message text must not be blank.");
  return {
    text,
    ...(hasOwn(value, "whenBusy")
      ? {
          whenBusy: enumMember(
            value.whenBusy,
            AIDEN_REMOTE_BOT_WHEN_BUSY_MODES,
            "Bot message whenBusy",
          ),
        }
      : {}),
    ...(attachmentIds ? { attachmentIds } : {}),
  };
}

function parseBotAttachmentIds(value: unknown): string[] {
  if (
    !Array.isArray(value) ||
    value.length === 0 ||
    value.length > AIDEN_REMOTE_BOT_MESSAGE_MAX_ATTACHMENTS
  ) {
    throw new Error(
      `Bot message attachmentIds must list 1–${AIDEN_REMOTE_BOT_MESSAGE_MAX_ATTACHMENTS} references.`,
    );
  }
  const seen = new Set<string>();
  for (const id of value) {
    if (typeof id !== "string" || !BOT_ATTACHMENT_ID.test(id) || seen.has(id)) {
      throw new Error("Bot message attachmentIds are invalid.");
    }
    seen.add(id);
  }
  return [...seen];
}

const BOT_QUESTION_WAIT_ID = /^[A-Za-z0-9-]{1,64}$/u;

function parseBotQuestionWaitId(value: unknown, label: string): string {
  const waitId = boundedText(value, label, 64);
  if (!BOT_QUESTION_WAIT_ID.test(waitId)) throw new Error(`${label} is invalid.`);
  return waitId;
}

/** A Bot's waiting question. `null` in a session means nothing is waiting. */
export function parseAidenRemoteBotQuestion(value: unknown): AidenRemoteBotQuestion {
  if (!isRecord(value)) throw new Error("Bot question must be an object.");
  assertExactKeys(value, ["waitId", "toolCallId", "questions"], "Bot question");
  const questions = parseAskUserQuestions(value.questions);
  if (!questions) throw new Error("Bot question questions are invalid.");
  return {
    waitId: parseBotQuestionWaitId(value.waitId, "Bot question waitId"),
    toolCallId: boundedText(value.toolCallId, "Bot question toolCallId", 128),
    questions,
  };
}

/** A tool approval a Bot is waiting on. `null` in a session means nothing is waiting. */
function parseBotApprovalCount(value: unknown): number {
  if (!Number.isInteger(value) || (value as number) < 3 || (value as number) > 20)
    throw new Error("Bot approval count must be an integer from 3 to 20.");
  return value as number;
}
export function parseAidenRemoteBotAllowedEntryId(value: unknown): string {
  const id = boundedText(value, "Bot allowed entry id", 80);
  if (!/^[A-Za-z0-9_-]{1,80}$/u.test(id)) throw new Error("Bot allowed entry id is invalid.");
  return id;
}
export function parseAidenRemoteBotAllowedCursor(value: unknown): string {
  if (typeof value !== "string" || !/^cur_[A-Za-z0-9_-]{43}$/u.test(value))
    throw new Error("Bot allowed cursor is invalid.");
  return value;
}
export function parseAidenRemoteBotAllowedList(value: unknown): AidenRemoteBotAllowedList {
  if (!isRecord(value)) throw new Error("Bot allowed list must be an object.");
  assertExactKeys(value, ["botId", "entries", "nextCursor"], "Bot allowed list");
  if (!Array.isArray(value.entries) || value.entries.length > AIDEN_REMOTE_BOT_ALLOWED_PAGE_SIZE)
    throw new Error("Bot allowed page is too large.");
  const entries = value.entries.map((entry): AidenRemoteBotAllowedEntry => {
    if (!isRecord(entry)) throw new Error("Bot allowed entry must be an object.");
    assertExactKeys(
      entry,
      ["id", "kind", "what", "addedAt", "uses", "lastUsedAt"],
      "Bot allowed entry",
    );
    const base = {
      id: parseAidenRemoteBotAllowedEntryId(entry.id),
      what: planDisplayText(entry.what, 200),
      addedAt: dateTimeValue(entry.addedAt, "Bot allowed date"),
    };
    if (entry.kind === "folder") {
      if (hasOwn(entry, "uses") || hasOwn(entry, "lastUsedAt"))
        throw new Error("A folder has no use count.");
      return { ...base, kind: "folder" };
    }
    if (entry.kind !== "rule" || !Number.isSafeInteger(entry.uses) || (entry.uses as number) < 0)
      throw new Error("Bot allowed usage is invalid.");
    if (hasOwn(entry, "lastUsedAt") && entry.uses === 0)
      throw new Error("An unused rule has no last used date.");
    return {
      ...base,
      kind: "rule",
      uses: entry.uses as number,
      ...(hasOwn(entry, "lastUsedAt")
        ? { lastUsedAt: dateTimeValue(entry.lastUsedAt, "Bot last used date") }
        : {}),
    };
  });
  if (new Set(entries.map((e) => e.id)).size !== entries.length)
    throw new Error("Bot allowed entries must be unique.");
  return {
    botId: boundedBotId(value.botId, "Bot allowed botId"),
    entries,
    ...(hasOwn(value, "nextCursor")
      ? { nextCursor: parseAidenRemoteBotAllowedCursor(value.nextCursor) }
      : {}),
  };
}

export function parseAidenRemoteBotApproval(value: unknown): AidenRemoteBotApproval {
  if (!isRecord(value)) throw new Error("Bot approval must be an object.");
  assertExactKeys(
    value,
    ["waitId", "toolCallId", "toolName", "summary", "canAllow", "alwaysCount", "card"],
    "Bot approval",
  );
  if (hasOwn(value, "alwaysCount") && value.canAllow !== true)
    throw new Error("This Bot approval cannot offer Always.");
  return {
    waitId: parseBotQuestionWaitId(value.waitId, "Bot approval waitId"),
    toolCallId: boundedText(value.toolCallId, "Bot approval toolCallId", 128),
    toolName: boundedText(value.toolName, "Bot approval toolName", 120),
    summary: boundedText(value.summary, "Bot approval summary", 2_000),
    canAllow: requiredBooleanValue(value.canAllow, "Bot approval canAllow"),
    ...(hasOwn(value, "alwaysCount")
      ? { alwaysCount: parseBotApprovalCount(value.alwaysCount) }
      : {}),
    ...(hasOwn(value, "card") ? { card: parseAidenRemoteApprovalCard(value.card) } : {}),
  };
}

/** Structural only; answers are checked against the waiting question when it settles. */
export function parseAidenRemoteBotQuestionAnswerRequest(
  value: unknown,
): AidenRemoteBotQuestionAnswerRequest {
  return parseAidenRemoteQuestionRespondRequest(value);
}

export function parseAidenRemoteBotQuestionAnswerReceipt(
  value: unknown,
): AidenRemoteBotQuestionAnswerReceipt {
  if (!isRecord(value)) throw new Error("Bot question answer receipt must be an object.");
  assertExactKeys(value, ["waitId"], "Bot question answer receipt");
  return { waitId: parseBotQuestionWaitId(value.waitId, "Bot question answer receipt waitId") };
}

/** A wait id in a hand-off route or payload (the same grammar as a question's). */
export function parseAidenRemoteBotPlanId(value: unknown): string {
  const id = boundedText(value, "Bot plan id", 64);
  if (!/^[A-Za-z0-9-]{1,64}$/u.test(id)) throw new Error("Bot plan id is invalid.");
  return id;
}
function planDisplayText(value: unknown, maximum: number): string {
  const text = boundedText(value, "Bot plan text", maximum);
  if (!text.trim() || withoutBotHandoffControls(text) !== text)
    throw new Error("Bot plan text is invalid.");
  return text;
}
export function parseAidenRemoteBotPlan(value: unknown): AidenRemoteBotPlan {
  if (!isRecord(value)) throw new Error("Bot plan must be an object.");
  assertExactKeys(
    value,
    ["planId", "status", "title", "why", "steps", "items", "expiresAt", "from"],
    "Bot plan",
  );
  const status = value.status;
  if (
    status !== "pending" &&
    status !== "active" &&
    status !== "finished" &&
    status !== "stopped" &&
    status !== "expired"
  )
    throw new Error("Bot plan status is invalid.");
  if (
    !Array.isArray(value.steps) ||
    value.steps.length < 1 ||
    value.steps.length > 10 ||
    !Array.isArray(value.items) ||
    value.items.length < 1 ||
    value.items.length > 8
  )
    throw new Error("Bot plan lists are invalid.");
  const steps = value.steps.map((step): AidenRemoteBotPlan["steps"][number] => {
    if (!isRecord(step)) throw new Error("Bot plan step is invalid.");
    assertExactKeys(step, ["text", "status"], "Bot plan step");
    if (step.status !== "pending" && step.status !== "done" && step.status !== "skipped")
      throw new Error("Bot plan step status is invalid.");
    return { text: planDisplayText(step.text, 200), status: step.status };
  });
  const items = value.items.map((item): AidenRemoteBotPlan["items"][number] => {
    if (!isRecord(item)) throw new Error("Bot plan item is invalid.");
    assertExactKeys(item, ["line", "details", "used", "max"], "Bot plan item");
    if (!Array.isArray(item.details) || item.details.length > 6)
      throw new Error("Bot plan details are invalid.");
    const counted = hasOwn(item, "used") || hasOwn(item, "max");
    if (
      counted &&
      (!Number.isInteger(item.used) ||
        !Number.isInteger(item.max) ||
        (item.used as number) < 0 ||
        (item.max as number) < 1 ||
        (item.max as number) > 25 ||
        (item.used as number) > (item.max as number))
    )
      throw new Error("Bot plan counts are invalid.");
    return {
      line: planDisplayText(item.line, 120),
      details: item.details.map((detail) => planDisplayText(detail, 160)),
      ...(counted ? { used: item.used as number, max: item.max as number } : {}),
    };
  });
  return {
    planId: parseAidenRemoteBotPlanId(value.planId),
    status,
    title: planDisplayText(value.title, 80),
    why: planDisplayText(value.why, 300),
    steps,
    items,
    ...(hasOwn(value, "expiresAt")
      ? { expiresAt: dateTimeValue(value.expiresAt, "Bot plan expiry") }
      : {}),
    ...(hasOwn(value, "from") ? { from: planDisplayText(value.from, 120) } : {}),
  };
}
export function parseAidenRemoteBotPlanRespondRequest(
  value: unknown,
): AidenRemoteBotPlanRespondRequest {
  if (!isRecord(value)) throw new Error("Bot plan response must be an object.");
  assertExactKeys(value, ["decision"], "Bot plan response");
  if (value.decision !== "approve" && value.decision !== "not_now" && value.decision !== "stop")
    throw new Error("Bot plan decision is invalid.");
  return { decision: value.decision };
}
export function parseAidenRemoteBotPlanRespondReceipt(
  value: unknown,
): AidenRemoteBotPlanRespondReceipt {
  if (!isRecord(value)) throw new Error("Bot plan receipt must be an object.");
  assertExactKeys(value, ["planId", "status"], "Bot plan receipt");
  if (
    value.status !== "active" &&
    value.status !== "finished" &&
    value.status !== "stopped" &&
    value.status !== "expired"
  )
    throw new Error("Bot plan receipt status is invalid.");
  return { planId: parseAidenRemoteBotPlanId(value.planId), status: value.status };
}

export function parseAidenRemoteBotAccessRequest(value: unknown): AidenRemoteBotAccessRequest {
  if (!isRecord(value)) throw new Error("Bot access request must be an object.");
  assertExactKeys(
    value,
    ["waitId", "target", "label", "place", "why", "choices", "approvalCount"],
    "Bot access request",
  );
  if (hasOwn(value, "approvalCount")) {
    parseBotApprovalCount(value.approvalCount);
    if (
      value.target !== "folder" ||
      !Array.isArray(value.choices) ||
      !value.choices.includes("always")
    )
      throw new Error("This folder cannot offer an approval count.");
  }
  // The shared parser enforces target-specific fields and the exact offered choice order.
  for (const [key, max] of [
    ["label", 120],
    ["why", 400],
    ["place", 512],
  ] as const) {
    if (key === "place" && !hasOwn(value, key)) continue;
    const text = boundedText(value[key], `Bot access ${key}`, max);
    if (!text.trim() || withoutBotHandoffControls(text) !== text)
      throw new Error(`Bot access ${key} is invalid.`);
  }
  const card = botPendingAccessRequestOf({ ...value, botId: "remote", toolCallId: "remote" });
  if (
    !card ||
    (value.place !== undefined &&
      !(
        typeof value.place === "string" &&
        (value.place.startsWith("~/") || value.place.startsWith("/"))
      ))
  )
    throw new Error("Bot access request is invalid.");
  return {
    waitId: card.waitId,
    target: card.target,
    label: card.label,
    why: card.why,
    choices: [...card.choices],
    ...(card.place === undefined ? {} : { place: card.place }),
    ...(hasOwn(value, "approvalCount")
      ? { approvalCount: parseBotApprovalCount(value.approvalCount) }
      : {}),
  };
}
export function parseAidenRemoteBotAccessAnswerRequest(
  value: unknown,
): AidenRemoteBotAccessAnswerRequest {
  if (!isRecord(value)) throw new Error("Bot access answer must be an object.");
  assertExactKeys(value, ["choice"], "Bot access answer");
  const choice = parseBotAccessChoice(value.choice);
  if (!choice) throw new Error("Bot access choice is invalid.");
  return { choice };
}
export function parseAidenRemoteBotAccessAnswerReceipt(
  value: unknown,
): AidenRemoteBotAccessAnswerReceipt {
  if (!isRecord(value)) throw new Error("Bot access receipt must be an object.");
  assertExactKeys(value, ["answered", "savedForFuture"], "Bot access receipt");
  if (value.answered !== true) throw new Error("Bot access receipt must be answered.");
  if (hasOwn(value, "savedForFuture") && value.savedForFuture !== true)
    throw new Error("Bot access receipt savedForFuture must be true when present.");
  return { answered: true, ...(value.savedForFuture === true ? { savedForFuture: true } : {}) };
}

export function parseAidenRemoteBotHandoffWaitId(
  value: unknown,
  label = "Bot hand-off waitId",
): string {
  return parseBotQuestionWaitId(value, label);
}

/** Revision 37: the hand-off a Bot waits on. `null` in a session means nothing is waiting. */
export function parseAidenRemoteBotHandoff(value: unknown): AidenRemoteBotHandoff {
  if (!isRecord(value)) throw new Error("Bot hand-off must be an object.");
  assertExactKeys(
    value,
    ["waitId", "kind", "action", "why", "open", "takesNote", "onMac"],
    "Bot hand-off",
  );
  if (hasOwn(value, "takesNote") && value.takesNote !== false)
    throw new Error("Bot hand-off takesNote must be false when present.");
  if (hasOwn(value, "onMac") && value.onMac !== true)
    throw new Error("Bot hand-off onMac must be true when present.");
  if (hasOwn(value, "onMac") && (value.kind !== "action" || hasOwn(value, "open"))) {
    throw new Error("Bot hand-off onMac is only for an action card without open.");
  }
  let open: { url: string } | undefined;
  if (hasOwn(value, "open")) {
    if (!isRecord(value.open)) throw new Error("Bot hand-off open must be an object.");
    assertExactKeys(value.open, ["url"], "Bot hand-off open");
    const url = boundedText(value.open.url, "Bot hand-off open url", BOT_HANDOFF_URL_MAX_CHARS);
    if (!isBotHandoffOpenUrl(url)) throw new Error("Bot hand-off open url must be an https URL.");
    open = { url };
  }
  const action = boundedText(value.action, "Bot hand-off action", BOT_HANDOFF_ACTION_MAX_CHARS);
  if (action.trim().length === 0) throw new Error("Bot hand-off action must not be blank.");
  return {
    waitId: parseBotQuestionWaitId(value.waitId, "Bot hand-off waitId"),
    kind: enumMember(value.kind, AIDEN_REMOTE_BOT_HANDOFF_KINDS, "Bot hand-off kind"),
    action,
    ...(hasOwn(value, "why")
      ? { why: boundedText(value.why, "Bot hand-off why", BOT_HANDOFF_WHY_MAX_CHARS) }
      : {}),
    ...(open ? { open } : {}),
    ...(hasOwn(value, "takesNote") ? { takesNote: false as const } : {}),
    ...(hasOwn(value, "onMac") ? { onMac: true as const } : {}),
  };
}

/** `{ outcome, note? }` with known outcomes; a note is non-blank and at most 4,000 characters. */
export function parseAidenRemoteBotHandoffAnswerRequest(
  value: unknown,
): AidenRemoteBotHandoffAnswerRequest {
  if (!isRecord(value)) throw new Error("Bot hand-off answer must be an object.");
  assertExactKeys(value, ["outcome", "note"], "Bot hand-off answer");
  const outcome = enumMember(
    value.outcome,
    AIDEN_REMOTE_BOT_HANDOFF_OUTCOMES,
    "Bot hand-off answer outcome",
  );
  if (!hasOwn(value, "note")) return { outcome };
  const note = boundedText(value.note, "Bot hand-off answer note", BOT_HANDOFF_NOTE_MAX_CHARS);
  if (note.trim().length === 0) throw new Error("Bot hand-off answer note must not be blank.");
  return { outcome, note };
}

export function parseAidenRemoteBotHandoffAnswerReceipt(
  value: unknown,
): AidenRemoteBotHandoffAnswerReceipt {
  if (!isRecord(value)) throw new Error("Bot hand-off answer receipt must be an object.");
  assertExactKeys(value, ["waitId"], "Bot hand-off answer receipt");
  return { waitId: parseBotQuestionWaitId(value.waitId, "Bot hand-off answer receipt waitId") };
}

export function parseAidenRemoteBotHandoffOpenOnMacReceipt(
  value: unknown,
): AidenRemoteBotHandoffOpenOnMacReceipt {
  if (!isRecord(value)) throw new Error("Bot hand-off open-on-Mac receipt must be an object.");
  assertExactKeys(value, ["waitId", "opened"], "Bot hand-off open-on-Mac receipt");
  return {
    waitId: parseBotQuestionWaitId(value.waitId, "Bot hand-off open-on-Mac receipt waitId"),
    opened: requiredBooleanValue(value.opened, "Bot hand-off open-on-Mac receipt opened"),
  };
}

// --- Contract revision 42: Bot issues on phones (`bot:issues`).

/**
 * One card action a phone may send, read through the shared Bot issue parser.
 * `open_settings` is the desktop's own surface and never crosses the wire.
 */
export function parseAidenRemoteBotIssueAction(value: unknown): AidenRemoteBotIssueAction {
  const action = botIssueActionOf(value, true);
  if (action === null || action.kind === "open_settings")
    throw new Error("Bot issue action is invalid.");
  return action;
}

export function parseAidenRemoteBotIssue(value: unknown): AidenRemoteBotIssue {
  if (!isRecord(value)) throw new Error("Bot issue must be an object.");
  assertExactKeys(
    value,
    ["id", "kind", "title", "body", "routineId", "actions", "createdAt", "resolved"],
    "Bot issue",
  );
  const id = boundedText(value.id, "Bot issue id", 160);
  if (!BOT_ISSUE_ID_PATTERN.test(id)) throw new Error("Bot issue id is invalid.");
  const kind = botIssueKindOf(value.kind, true);
  if (kind === null) throw new Error("Bot issue kind is invalid.");
  if (!Array.isArray(value.actions) || value.actions.length > 2) {
    throw new Error("Bot issue actions must list at most 2 entries.");
  }
  const actions = value.actions.map(parseAidenRemoteBotIssueAction);
  if (kind !== "access_needed" && actions.some((action) => action.kind === "dismiss_access"))
    throw new Error("Only access issues can offer Not now.");
  const resolved = requiredBooleanValue(value.resolved, "Bot issue resolved");
  // A settled card offers nothing a phone may take: every action acted.
  if (resolved && actions.length > 0) throw new Error("Bot issue resolved must not offer actions.");
  let routineId: string | undefined;
  if (hasOwn(value, "routineId")) {
    routineId = boundedText(value.routineId, "Bot issue routineId", 160);
    if (!BOT_ISSUE_ID_PATTERN.test(routineId)) throw new Error("Bot issue routineId is invalid.");
  }
  return {
    id,
    kind,
    title: boundedText(value.title, "Bot issue title", BOT_ISSUE_LIMITS.titleChars),
    body: boundedText(value.body, "Bot issue body", BOT_ISSUE_LIMITS.bodyChars, true),
    ...(routineId === undefined ? {} : { routineId }),
    actions,
    createdAt: dateTimeValue(value.createdAt, "Bot issue createdAt"),
    resolved,
  };
}

/** At most `AIDEN_REMOTE_BOT_ISSUE_MAX` cards, each with its own id. */
export function parseAidenRemoteBotIssueList(value: unknown): AidenRemoteBotIssue[] {
  if (!Array.isArray(value)) throw new Error("Bot issues must be an array.");
  if (value.length > AIDEN_REMOTE_BOT_ISSUE_MAX) {
    throw new Error(`Bot issues must contain at most ${AIDEN_REMOTE_BOT_ISSUE_MAX} items.`);
  }
  const issues = value.map(parseAidenRemoteBotIssue);
  if (new Set(issues.map((issue) => issue.id)).size !== issues.length) {
    throw new Error("Bot issue ids must be unique.");
  }
  return issues;
}

export function parseAidenRemoteBotIssueActRequest(value: unknown): AidenRemoteBotIssueActRequest {
  if (!isRecord(value)) throw new Error("Bot issue act request must be an object.");
  assertExactKeys(value, ["action"], "Bot issue act request");
  return { action: parseAidenRemoteBotIssueAction(value.action) };
}

export function parseAidenRemoteBotIssueActReceipt(value: unknown): AidenRemoteBotIssueActReceipt {
  if (!isRecord(value)) throw new Error("Bot issue act receipt must be an object.");
  assertExactKeys(value, ["result"], "Bot issue act receipt");
  return {
    result: enumMember(value.result, ["done", "not_open"] as const, "Bot issue act result"),
  };
}

export function parseAidenRemoteBotMessageReceipt(value: unknown): AidenRemoteBotMessageReceipt {
  if (!isRecord(value)) throw new Error("Bot message receipt must be an object.");
  assertExactKeys(
    value,
    ["submissionId", "deduped", "state", "interrupted", "blocked"],
    "Bot message receipt",
  );
  return {
    submissionId: boundedText(value.submissionId, "Bot message submissionId", 64),
    deduped: requiredBooleanValue(value.deduped, "Bot message deduped"),
    ...parseBotSessionStateView(value, "Bot message receipt"),
  };
}

export function parseAidenRemoteEmptyRequest(value: unknown, label: string): Record<string, never> {
  if (!isRecord(value)) throw new Error(`${label} must be an object.`);
  assertExactKeys(value, [], label);
  return {};
}

export function parseAidenRemoteBotRoutineSchedule(value: unknown): AidenRemoteBotRoutineSchedule {
  return parseBotRoutineSchedule(value);
}

function routineTimezone(value: unknown, label: string): string {
  const zone = boundedText(value, label, 120);
  if (zone.trim() !== zone) throw new Error(`${label} is invalid.`);
  return zone;
}

export function parseAidenRemoteBotRoutine(value: unknown): AidenRemoteBotRoutine {
  if (!isRecord(value)) throw new Error("Bot routine must be an object.");
  assertExactKeys(
    value,
    [
      "id",
      "botId",
      "name",
      "message",
      "schedule",
      "timezone",
      "label",
      "enabled",
      "nextRunAt",
      "lastRunAt",
      "lastResult",
      "lastError",
      "updatedAt",
      "revision",
    ],
    "Bot routine",
  );
  if (!hasOwn(value, "schedule")) throw new Error("Bot routine schedule is required.");
  const id = boundedText(value.id, "Bot routine id", 160);
  if (!/^[A-Za-z0-9._:-]+$/u.test(id)) throw new Error("Bot routine id is invalid.");
  return {
    id,
    botId: boundedBotId(value.botId, "Bot routine botId"),
    name: boundedText(value.name, "Bot routine name", 120),
    message: boundedText(value.message, "Bot routine message", 32_768, true),
    schedule: value.schedule === null ? null : parseBotRoutineSchedule(value.schedule),
    timezone: routineTimezone(value.timezone, "Bot routine timezone"),
    label: boundedText(value.label, "Bot routine label", 200),
    enabled: requiredBooleanValue(value.enabled, "Bot routine enabled"),
    ...(hasOwn(value, "nextRunAt")
      ? { nextRunAt: dateTimeValue(value.nextRunAt, "Bot routine nextRunAt") }
      : {}),
    ...(hasOwn(value, "lastRunAt")
      ? { lastRunAt: dateTimeValue(value.lastRunAt, "Bot routine lastRunAt") }
      : {}),
    ...(hasOwn(value, "lastResult")
      ? {
          lastResult: enumMember(
            value.lastResult,
            AIDEN_REMOTE_BOT_ROUTINE_RESULTS,
            "Bot routine lastResult",
          ),
        }
      : {}),
    ...(hasOwn(value, "lastError")
      ? { lastError: boundedText(value.lastError, "Bot routine lastError", 500) }
      : {}),
    updatedAt: dateTimeValue(value.updatedAt, "Bot routine updatedAt"),
    revision: boundedRevision(value.revision, "Bot routine revision"),
  };
}

export function parseAidenRemoteBotRoutineList(value: unknown): AidenRemoteBotRoutineList {
  if (!isRecord(value)) throw new Error("Bot routine list must be an object.");
  assertExactKeys(value, ["routines"], "Bot routine list");
  if (!Array.isArray(value.routines) || value.routines.length > AIDEN_REMOTE_BOT_ROUTINES_MAX) {
    throw new Error(
      `Bot routine list must contain at most ${AIDEN_REMOTE_BOT_ROUTINES_MAX} routines.`,
    );
  }
  const routines = value.routines.map(parseAidenRemoteBotRoutine);
  if (new Set(routines.map((routine) => routine.id)).size !== routines.length) {
    throw new Error("Bot routine ids must be unique.");
  }
  return { routines };
}

export function parseAidenRemoteBotRoutineCreateRequest(
  value: unknown,
): AidenRemoteBotRoutineCreateRequest {
  if (!isRecord(value)) throw new Error("Bot routine create request must be an object.");
  assertExactKeys(value, ["name", "schedule", "message", "timezone"], "Bot routine create request");
  const message = boundedText(value.message, "Bot routine message", 32_768);
  const name = boundedText(value.name, "Bot routine name", 120);
  if (!name.trim() || !message.trim())
    throw new Error("Bot routine name and message must not be blank.");
  return {
    name,
    schedule: parseBotRoutineSchedule(value.schedule),
    message,
    ...(hasOwn(value, "timezone")
      ? { timezone: routineTimezone(value.timezone, "Bot routine timezone") }
      : {}),
  };
}

export function parseAidenRemoteBotRoutineUpdateRequest(
  value: unknown,
): AidenRemoteBotRoutineUpdateRequest {
  if (!isRecord(value)) throw new Error("Bot routine update request must be an object.");
  assertExactKeys(
    value,
    ["name", "schedule", "message", "timezone", "enabled"],
    "Bot routine update request",
  );
  if (Object.keys(value).length === 0)
    throw new Error("Bot routine update must change at least one field.");
  const name = hasOwn(value, "name") ? boundedText(value.name, "Bot routine name", 120) : undefined;
  const message = hasOwn(value, "message")
    ? boundedText(value.message, "Bot routine message", 32_768)
    : undefined;
  if ((name !== undefined && !name.trim()) || (message !== undefined && !message.trim())) {
    throw new Error("Bot routine name and message must not be blank.");
  }
  return {
    ...(name !== undefined ? { name } : {}),
    ...(hasOwn(value, "schedule") ? { schedule: parseBotRoutineSchedule(value.schedule) } : {}),
    ...(message !== undefined ? { message } : {}),
    ...(hasOwn(value, "timezone")
      ? { timezone: routineTimezone(value.timezone, "Bot routine timezone") }
      : {}),
    ...(hasOwn(value, "enabled")
      ? { enabled: requiredBooleanValue(value.enabled, "Bot routine enabled") }
      : {}),
  };
}

export function parseAidenRemoteBotConnectionRequest(
  value: unknown,
): AidenRemoteBotConnectionRequest {
  if (!isRecord(value)) throw new Error("Bot connection request must be an object.");
  assertExactKeys(value, ["pluginId"], "Bot connection request");
  return { pluginId: boundedPluginId(value.pluginId, "Bot connection pluginId") };
}

export function parseAidenRemoteBotConnectionRequestReceipt(
  value: unknown,
): AidenRemoteBotConnectionRequestReceipt {
  if (!isRecord(value)) throw new Error("Bot connection receipt must be an object.");
  assertExactKeys(value, ["pluginId", "name", "status"], "Bot connection receipt");
  if (value.status !== "sent") throw new Error("Bot connection receipt status must be sent.");
  return {
    pluginId: boundedPluginId(value.pluginId, "Bot connection receipt pluginId"),
    name: boundedText(value.name, "Bot connection receipt name", 120),
    status: "sent",
  };
}

function parseBotConnectionChip(value: unknown): AidenRemoteBotConnectionChip {
  if (!isRecord(value)) throw new Error("Bot connection chip must be an object.");
  assertExactKeys(value, ["pluginId", "name", "iconId"], "Bot connection chip");
  return {
    pluginId: boundedPluginId(value.pluginId, "Bot connection chip pluginId"),
    name: boundedText(value.name, "Bot connection chip name", 120),
    iconId: boundedPluginId(value.iconId, "Bot connection chip iconId"),
  };
}

export function parseAidenRemoteBotPresetList(value: unknown): AidenRemoteBotPresetList {
  if (!isRecord(value)) throw new Error("Bot preset list must be an object.");
  assertExactKeys(value, ["presets"], "Bot preset list");
  if (!Array.isArray(value.presets) || value.presets.length > AIDEN_REMOTE_BOT_PRESETS_MAX) {
    throw new Error(
      `Bot preset list must contain at most ${AIDEN_REMOTE_BOT_PRESETS_MAX} presets.`,
    );
  }
  const presets = value.presets.map((preset): AidenRemoteBotPreset => {
    if (!isRecord(preset)) throw new Error("Bot preset must be an object.");
    assertExactKeys(
      preset,
      ["id", "name", "subtitle", "avatar", "suggestedConnections", "suggestedRoutine"],
      "Bot preset",
    );
    const avatar = parseBotSemanticAvatar(preset.avatar, true);
    if (!Array.isArray(preset.suggestedConnections) || preset.suggestedConnections.length > 8) {
      throw new Error("Bot preset suggestedConnections must contain at most 8 items.");
    }
    let suggestedRoutine: AidenRemoteBotPreset["suggestedRoutine"];
    if (hasOwn(preset, "suggestedRoutine")) {
      const routine = preset.suggestedRoutine;
      if (!isRecord(routine)) throw new Error("Bot preset routine must be an object.");
      assertExactKeys(routine, ["name", "label"], "Bot preset routine");
      suggestedRoutine = {
        name: boundedText(routine.name, "Bot preset routine name", 120),
        label: boundedText(routine.label, "Bot preset routine label", 200),
      };
    }
    return {
      id: boundedPluginId(preset.id, "Bot preset id"),
      name: boundedText(preset.name, "Bot preset name", 80),
      subtitle: boundedText(preset.subtitle, "Bot preset subtitle", 280),
      avatar,
      suggestedConnections: preset.suggestedConnections.map(parseBotConnectionChip),
      ...(suggestedRoutine ? { suggestedRoutine } : {}),
    };
  });
  if (new Set(presets.map((preset) => preset.id)).size !== presets.length) {
    throw new Error("Bot preset ids must be unique.");
  }
  return { presets };
}

export function parseAidenRemoteBotPresetCreateRequest(
  value: unknown,
): AidenRemoteBotPresetCreateRequest {
  if (!isRecord(value)) throw new Error("Bot preset create request must be an object.");
  assertExactKeys(value, ["presetId"], "Bot preset create request");
  return { presetId: boundedPluginId(value.presetId, "Bot preset id") };
}

export function parseAidenRemoteBotPresetCreateResult(
  value: unknown,
): AidenRemoteBotPresetCreateResult {
  if (!isRecord(value)) throw new Error("Bot preset create result must be an object.");
  assertExactKeys(value, ["created", "bot"], "Bot preset create result");
  return {
    created: requiredBooleanValue(value.created, "Bot preset create result created"),
    bot: parseAidenRemoteBotSummary(value.bot),
  };
}

function requestResponseRecord(
  value: unknown,
  label: string,
): { request: unknown; response: unknown } {
  if (!isRecord(value)) throw new Error(`${label} fixture must be an object.`);
  assertExactKeys(value, ["request", "response"], `${label} fixture`);
  return { request: value.request, response: value.response };
}

export interface AidenRemoteBotActivityFixture {
  /** §5 in order: every phase id with its word and mark. */
  phases: Array<{ id: string; word: string; mark: string }>;
  /** Phases that keep their word under Always "Thinking". */
  thinkingKeeps: string[];
  /** "Using {app}" with a sample label. */
  app: { app: string; word: string };
  /** Elapsed labels, including a phone whose clock is behind the Mac's. */
  elapsed: Array<{ startedAt: number; now: number; label: string | null }>;
  session: AidenRemoteBotSession;
  events: AidenRemoteBotSessionEvent[];
  /** A queued message placed in the turn: its bubble carries the same `submissionId`. */
  entryEvent: AidenRemoteBotSessionEvent;
  detail: AidenRemoteBotDetail;
  identityPatch: { request: AidenRemoteBotIdentityPatchRequest; response: AidenRemoteBotDetail };
  send: { request: AidenRemoteBotMessageRequest; response: AidenRemoteBotMessageReceipt };
}

/** Canonical revision 56 plan examples shared by host and native decoders. */
export interface AidenRemoteBotAllowedFixture {
  capability: "bot:allowed";
  list: AidenRemoteBotAllowedList;
  paginated: {
    firstPage: AidenRemoteBotAllowedList;
    nextPage: AidenRemoteBotAllowedList;
    afterRemove: AidenRemoteBotAllowedList;
    afterRemoveNextPage: AidenRemoteBotAllowedList;
  };
  remove: { request: Record<string, never>; response: AidenRemoteBotAllowedList };
  denied: AidenRemoteErrorEnvelope;
  approval: AidenRemoteBotApproval;
  legacyApproval: AidenRemoteBotApproval;
  accessRequest: AidenRemoteBotAccessRequest;
  legacyAccessRequest: AidenRemoteBotAccessRequest;
}

export interface AidenRemoteBotPlansFixture {
  capability: "bot:plans";
  pending: AidenRemoteBotPlan;
  active: AidenRemoteBotPlan;
  readOnlyFolderPlan: AidenRemoteBotPlan;
  session: AidenRemoteBotSession;
  events: AidenRemoteBotSessionEvent[];
  respond: {
    request: AidenRemoteBotPlanRespondRequest;
    response: AidenRemoteBotPlanRespondReceipt;
  };
  expired: AidenRemoteErrorEnvelope;
  legacy: { session: AidenRemoteBotSession; events: AidenRemoteBotSessionEvent[] };
}

export interface AidenRemoteBotAccessRequestsFixture {
  capability: "bot:access-requests";
  folder: AidenRemoteBotAccessRequest;
  wholeMac: AidenRemoteBotAccessRequest;
  session: AidenRemoteBotSession;
  events: AidenRemoteBotSessionEvent[];
  answer: {
    request: AidenRemoteBotAccessAnswerRequest;
    response: AidenRemoteBotAccessAnswerReceipt;
  };
  expired: AidenRemoteErrorEnvelope;
  issue: AidenRemoteBotIssue;
  legacy: {
    session: AidenRemoteBotSession;
    events: AidenRemoteBotSessionEvent[];
    settledSession: AidenRemoteBotSession;
  };
}

export interface AidenRemoteBotHandoffsFixture {
  capability: AidenRemoteBotHandoffCapability;
  /** Revision 40: a card a password-or-code rule opened, which takes no note. */
  noNoteHandoff: AidenRemoteBotHandoff;
  /** Revision 43: a step on the Bot's own screen, as a `bot:handoff-on-mac` holder sees it. */
  onMacHandoff: AidenRemoteBotHandoff;
  /** A running session waiting on a hand-off, as a holder sees it. */
  session: AidenRemoteBotSession;
  /** The hand-off opening, settling and the person's answer as their message. */
  events: AidenRemoteBotSessionEvent[];
  answer: {
    request: AidenRemoteBotHandoffAnswerRequest;
    response: AidenRemoteBotHandoffAnswerReceipt;
  };
  openOnMac: { request: Record<string, never>; response: AidenRemoteBotHandoffOpenOnMacReceipt };
  /** `POST /bots/{botId}/pause`. */
  pause: { request: Record<string, never>; response: AidenRemoteBotSessionStateView };
  /** `DELETE /bots/{botId}/pause` (no body). */
  unpause: { response: AidenRemoteBotSessionStateView };
  pausedSession: AidenRemoteBotSession;
  pausedSummary: AidenRemoteBotSummary;
  pausedDetail: AidenRemoteBotDetail;
  /** A write to a paused Bot from a holder. */
  pausedError: AidenRemoteErrorEnvelope;
  /** The same moments for a device without `bot:handoffs`. */
  legacy: {
    session: AidenRemoteBotSession;
    events: AidenRemoteBotSessionEvent[];
    pausedSession: AidenRemoteBotSession;
    pausedSummary: AidenRemoteBotSummary;
    pausedError: AidenRemoteErrorEnvelope;
  };
}

export interface AidenRemoteScheduleCardsFixture {
  capability: (typeof AIDEN_REMOTE_SCHEDULE_CARD_CAPABILITIES)[number];
  /** `GET /streams/{id}/approval` as a `schedule:cards` holder sees it. */
  streamApproval: { approval: Record<string, unknown> & { schedule: AidenRemoteApprovalSchedule } };
  /** A phone run stream whose scheduled-task approval carries the card. */
  phoneRunEvents: unknown[];
  /** Named cards covering the layouts every client draws. */
  cards: Array<{ label: string; schedule: AidenRemoteApprovalSchedule }>;
  /** Cards every reader drops, falling back to the summary card. */
  rejected: Array<{ label: string; schedule: unknown }>;
}

/** Revision 45: one image a Bot shared, as each kind of device reads it. */
export interface AidenRemoteBotImagesFixture {
  capability: (typeof AIDEN_REMOTE_BOT_IMAGE_CAPABILITIES)[number];
  /** What a `bot:images` device is sent. */
  entry: Extract<AidenRemoteBotSessionEntry, { type: "shared_image" }>;
  /** What every other device is sent for the same entry: an assistant line pointing to the Mac. */
  legacyEntry: Extract<AidenRemoteBotSessionEntry, { type: "message" }>;
  /** The path, under the base path, the device reads the bytes from. */
  imagePath: string;
}

/** Revision 46: a recording stop step as the timeline carries it, and where its video is read. */
export interface AidenRemoteBrowserRecordingsFixture {
  /** A completed `browser_recording_stop` tool step with its `recording` recap. */
  step: Record<string, unknown>;
  /** The path, under the base path, the device reads the video from. */
  recordingPath: string;
}

function parseBrowserRecordingsFixture(value: unknown): AidenRemoteBrowserRecordingsFixture {
  if (!isRecord(value)) throw new Error("Browser recordings fixture must be an object.");
  assertExactKeys(value, ["step", "recordingPath"], "Browser recordings fixture");
  if (!isRecord(value.step)) throw new Error("Browser recordings fixture step must be an object.");
  const timeline = parseGenerationTimeline({
    version: 3,
    generationId: "fixture",
    status: "completed",
    startedAt: 0,
    finishedAt: 0,
    steps: [value.step],
  });
  const step = timeline?.steps[0];
  if (!step || step.kind !== "tool" || !step.recording) {
    throw new Error(
      "Browser recordings fixture step must be a completed recording stop with its recap.",
    );
  }
  if (
    typeof value.recordingPath !== "string" ||
    !/^\/chats\/[A-Za-z0-9._:-]{1,128}\/recordings\/[A-Za-z0-9._:-]{1,128}$/u.test(
      value.recordingPath,
    ) ||
    !value.recordingPath.endsWith(`/${step.recording.id}`)
  ) {
    throw new Error("Browser recordings fixture recordingPath must name the recording.");
  }
  return { step: value.step, recordingPath: value.recordingPath };
}

function parseBotImagesFixture(value: unknown): AidenRemoteBotImagesFixture {
  if (!isRecord(value)) throw new Error("Bot images fixture must be an object.");
  assertExactKeys(value, ["capability", "entry", "legacyEntry", "imagePath"], "Bot images fixture");
  const capability = enumMember(
    value.capability,
    AIDEN_REMOTE_BOT_IMAGE_CAPABILITIES,
    "Bot images fixture capability",
  );
  const entry = parseAidenRemoteBotSessionEntry(value.entry);
  if (entry.type !== "shared_image")
    throw new Error("Bot images fixture entry must be a shared image.");
  const legacyEntry = parseAidenRemoteBotSessionEntry(value.legacyEntry);
  if (
    legacyEntry.type !== "message" ||
    legacyEntry.role !== "assistant" ||
    legacyEntry.id !== entry.id
  ) {
    throw new Error(
      "Bot images fixture legacyEntry must be the same entry as an assistant message.",
    );
  }
  if (
    typeof value.imagePath !== "string" ||
    !/^\/bots\/[A-Za-z0-9._:-]{1,160}\/session\/images\/[A-Za-z0-9._:-]{1,128}$/u.test(
      value.imagePath,
    ) ||
    !value.imagePath.endsWith(`/${entry.id}`)
  ) {
    throw new Error("Bot images fixture imagePath must name the entry.");
  }
  return { capability, entry, legacyEntry, imagePath: value.imagePath };
}

function parseScheduleCardsFixture(value: unknown): AidenRemoteScheduleCardsFixture {
  if (!isRecord(value)) throw new Error("Schedule cards fixture must be an object.");
  assertExactKeys(
    value,
    ["capability", "streamApproval", "phoneRunEvents", "cards", "rejected"],
    "Schedule cards fixture",
  );
  const capability = enumMember(
    value.capability,
    AIDEN_REMOTE_SCHEDULE_CARD_CAPABILITIES,
    "Schedule cards fixture capability",
  );
  if (!isRecord(value.streamApproval) || !isRecord(value.streamApproval.approval)) {
    throw new Error("Schedule cards streamApproval must carry an approval.");
  }
  const approval = value.streamApproval.approval;
  parseAidenRemotePhoneStreamApproval(approval);
  const schedule = parseAidenRemoteApprovalSchedule(approval.schedule);
  parseRunEventSequence(value.phoneRunEvents, "Schedule cards phone run events", "phone");
  const runApprovals = (value.phoneRunEvents as Array<Record<string, any>>).filter(
    (event) => event.type === "approval_required",
  );
  if (
    !runApprovals.some((event) => isRecord(event.payload) && event.payload.schedule !== undefined)
  ) {
    throw new Error("Schedule cards phone run events must carry a schedule card.");
  }
  const labelled = (entry: unknown, label: string): { label: string; schedule: unknown } => {
    if (!isRecord(entry)) throw new Error(`${label} must be an object.`);
    assertExactKeys(entry, ["label", "schedule"], label);
    return { label: assertBoundedString(entry, "label", 80), schedule: entry.schedule };
  };
  if (!Array.isArray(value.cards) || value.cards.length === 0)
    throw new Error("Schedule cards fixture needs cards.");
  const cards = value.cards.map((entry, index) => {
    const card = labelled(entry, `Schedule card ${index}`);
    return { label: card.label, schedule: parseAidenRemoteApprovalSchedule(card.schedule) };
  });
  if (!Array.isArray(value.rejected) || value.rejected.length === 0)
    throw new Error("Schedule cards fixture needs rejected cards.");
  const rejected = value.rejected.map((entry, index) => {
    const card = labelled(entry, `Rejected schedule card ${index}`);
    let accepted = false;
    try {
      parseAidenRemoteApprovalSchedule(card.schedule);
      accepted = true;
    } catch {
      // Expected: every reader drops these.
    }
    if (accepted) throw new Error(`Rejected schedule card ${card.label} must fail validation.`);
    return card;
  });
  return {
    capability,
    streamApproval: { approval: { ...approval, schedule } },
    phoneRunEvents: value.phoneRunEvents as unknown[],
    cards,
    rejected,
  };
}

function parseBotAllowedFixture(value: unknown): AidenRemoteBotAllowedFixture {
  if (!isRecord(value)) throw new Error("Bot allowed fixture must be an object.");
  assertExactKeys(
    value,
    [
      "capability",
      "list",
      "paginated",
      "remove",
      "denied",
      "approval",
      "legacyApproval",
      "accessRequest",
      "legacyAccessRequest",
    ],
    "Bot allowed fixture",
  );
  if (value.capability !== "bot:allowed" || !isRecord(value.paginated) || !isRecord(value.remove))
    throw new Error("Invalid Bot allowed fixture.");
  assertExactKeys(
    value.paginated,
    ["firstPage", "nextPage", "afterRemove", "afterRemoveNextPage"],
    "Bot allowed pages",
  );
  assertExactKeys(value.remove, ["request", "response"], "Bot allowed remove fixture");
  const fixture: AidenRemoteBotAllowedFixture = {
    capability: value.capability,
    list: parseAidenRemoteBotAllowedList(value.list),
    paginated: {
      firstPage: parseAidenRemoteBotAllowedList(value.paginated.firstPage),
      nextPage: parseAidenRemoteBotAllowedList(value.paginated.nextPage),
      afterRemove: parseAidenRemoteBotAllowedList(value.paginated.afterRemove),
      afterRemoveNextPage: parseAidenRemoteBotAllowedList(value.paginated.afterRemoveNextPage),
    },
    remove: {
      request: parseAidenRemoteEmptyRequest(value.remove.request, "Bot allowed remove"),
      response: parseAidenRemoteBotAllowedList(value.remove.response),
    },
    denied: parseErrorEnvelopeFixture(value.denied, "Bot allowed refusal"),
    approval: parseAidenRemoteBotApproval(value.approval),
    legacyApproval: parseAidenRemoteBotApproval(value.legacyApproval),
    accessRequest: parseAidenRemoteBotAccessRequest(value.accessRequest),
    legacyAccessRequest: parseAidenRemoteBotAccessRequest(value.legacyAccessRequest),
  };
  if (
    fixture.denied.error.code !== "capability_denied" ||
    fixture.approval.alwaysCount === undefined ||
    fixture.accessRequest.approvalCount === undefined ||
    fixture.legacyApproval.alwaysCount !== undefined ||
    fixture.legacyAccessRequest.approvalCount !== undefined
  )
    throw new Error("Bot allowed fixture capability fields are invalid.");
  return fixture;
}

function parseBotPlansFixture(value: unknown): AidenRemoteBotPlansFixture {
  if (!isRecord(value)) throw new Error("Bot plan fixtures must be an object.");
  assertExactKeys(
    value,
    [
      "capability",
      "pending",
      "active",
      "readOnlyFolderPlan",
      "session",
      "events",
      "respond",
      "expired",
      "legacy",
    ],
    "Bot plan fixtures",
  );
  if (value.capability !== "bot:plans" || !isRecord(value.respond) || !isRecord(value.legacy))
    throw new Error("Invalid Bot plan fixtures.");
  assertExactKeys(value.respond, ["request", "response"], "Bot plan response fixture");
  assertExactKeys(value.legacy, ["session", "events"], "Bot plan legacy fixture");
  const events = (items: unknown) => {
    if (!Array.isArray(items)) throw new Error("Bot plan events must be an array.");
    return items.map(parseAidenRemoteBotSessionEvent);
  };
  const fixture: AidenRemoteBotPlansFixture = {
    capability: value.capability,
    pending: parseAidenRemoteBotPlan(value.pending),
    active: parseAidenRemoteBotPlan(value.active),
    readOnlyFolderPlan: parseAidenRemoteBotPlan(value.readOnlyFolderPlan),
    session: parseAidenRemoteBotSession(value.session),
    events: events(value.events),
    respond: {
      request: parseAidenRemoteBotPlanRespondRequest(value.respond.request),
      response: parseAidenRemoteBotPlanRespondReceipt(value.respond.response),
    },
    expired: parseErrorEnvelopeFixture(value.expired, "Bot plan expired"),
    legacy: {
      session: parseAidenRemoteBotSession(value.legacy.session),
      events: events(value.legacy.events),
    },
  };
  if (
    fixture.readOnlyFolderPlan.status !== "pending" ||
    fixture.pending.status !== "pending" ||
    fixture.active.status !== "active" ||
    JSON.stringify(fixture.session.plan) !== JSON.stringify(fixture.pending) ||
    fixture.expired.error.code !== "plan_expired"
  )
    throw new Error("Bot plan fixture status is invalid.");
  if (
    fixture.legacy.session.plan !== undefined ||
    fixture.legacy.events.some(
      (e) => e.type === "plan" || (e.type === "snapshot" && e.payload.session.plan !== undefined),
    )
  )
    throw new Error("Legacy Bot plans must not carry holder fields or frames.");
  return fixture;
}

function parseBotAccessRequestsFixture(value: unknown): AidenRemoteBotAccessRequestsFixture {
  if (!isRecord(value)) throw new Error("Bot access fixtures must be an object.");
  assertExactKeys(
    value,
    [
      "capability",
      "folder",
      "wholeMac",
      "session",
      "events",
      "answer",
      "expired",
      "issue",
      "legacy",
    ],
    "Bot access fixtures",
  );
  if (
    value.capability !== "bot:access-requests" ||
    !isRecord(value.answer) ||
    !isRecord(value.legacy)
  )
    throw new Error("Invalid Bot access fixtures.");
  assertExactKeys(value.answer, ["request", "response"], "Bot access answer fixture");
  assertExactKeys(
    value.legacy,
    ["session", "events", "settledSession"],
    "Bot access legacy fixture",
  );
  const events = (items: unknown) => {
    if (!Array.isArray(items)) throw new Error("Bot access fixture events must be an array.");
    return items.map(parseAidenRemoteBotSessionEvent);
  };
  const fixture: AidenRemoteBotAccessRequestsFixture = {
    capability: value.capability,
    folder: parseAidenRemoteBotAccessRequest(value.folder),
    wholeMac: parseAidenRemoteBotAccessRequest(value.wholeMac),
    session: parseAidenRemoteBotSession(value.session),
    events: events(value.events),
    answer: {
      request: parseAidenRemoteBotAccessAnswerRequest(value.answer.request),
      response: parseAidenRemoteBotAccessAnswerReceipt(value.answer.response),
    },
    expired: parseErrorEnvelopeFixture(value.expired, "Bot access expired"),
    issue: parseAidenRemoteBotIssue(value.issue),
    legacy: {
      session: parseAidenRemoteBotSession(value.legacy.session),
      events: events(value.legacy.events),
      settledSession: parseAidenRemoteBotSession(value.legacy.settledSession),
    },
  };
  if (
    fixture.folder.target !== "folder" ||
    fixture.wholeMac.target !== "whole_mac" ||
    JSON.stringify(fixture.session.accessRequest) !== JSON.stringify(fixture.folder)
  )
    throw new Error("Bot access fixture targets must match the waiting session.");
  if (
    fixture.expired.error.code !== "access_request_expired" ||
    fixture.issue.kind !== "access_needed"
  )
    throw new Error("Bot access fixture requires its capability vocabulary.");
  for (const session of [
    fixture.legacy.session,
    fixture.legacy.settledSession,
    ...fixture.legacy.events.flatMap((event) =>
      event.type === "snapshot" ? [event.payload.session] : [],
    ),
  ]) {
    if (
      session.accessRequest !== undefined ||
      session.issues?.some(
        (issue) =>
          issue.kind === "access_needed" ||
          issue.actions.some((action) => action.kind === "allow_folder"),
      )
    )
      throw new Error("Legacy Bot access fixtures must not carry holder fields.");
  }
  if (fixture.legacy.events.some((event) => event.type === "access_request"))
    throw new Error("Legacy Bot access fixtures must not carry access_request frames.");
  return fixture;
}

function parseBotHandoffsFixture(value: unknown): AidenRemoteBotHandoffsFixture {
  if (!isRecord(value)) throw new Error("Bot hand-offs fixture must be an object.");
  assertExactKeys(
    value,
    [
      "capability",
      "noNoteHandoff",
      "onMacHandoff",
      "session",
      "events",
      "answer",
      "openOnMac",
      "pause",
      "unpause",
      "pausedSession",
      "pausedSummary",
      "pausedDetail",
      "pausedError",
      "legacy",
    ],
    "Bot hand-offs fixture",
  );
  const capability = enumMember(
    value.capability,
    AIDEN_REMOTE_BOT_HANDOFF_CAPABILITIES,
    "Bot hand-offs fixture capability",
  );
  const noNoteHandoff = parseAidenRemoteBotHandoff(value.noNoteHandoff);
  if (noNoteHandoff.takesNote !== false)
    throw new Error("Bot hand-offs fixture noNoteHandoff must take no note.");
  const onMacHandoff = parseAidenRemoteBotHandoff(value.onMacHandoff);
  if (onMacHandoff.onMac !== true)
    throw new Error("Bot hand-offs fixture onMacHandoff must be on the Mac.");
  if (!Array.isArray(value.events))
    throw new Error("Bot hand-offs fixture events must be an array.");
  const answer = requestResponseRecord(value.answer, "Bot hand-off answer");
  const openOnMac = requestResponseRecord(value.openOnMac, "Bot hand-off open-on-Mac");
  const pause = requestResponseRecord(value.pause, "Bot pause");
  if (!isRecord(value.unpause)) throw new Error("Bot unpause fixture must be an object.");
  assertExactKeys(value.unpause, ["response"], "Bot unpause fixture");
  const session = parseAidenRemoteBotSession(value.session);
  if (!session.handoff) throw new Error("Bot hand-offs fixture session must wait on a hand-off.");
  const pausedSession = parseAidenRemoteBotSession(value.pausedSession);
  if (pausedSession.state !== "paused" || pausedSession.handoff === undefined) {
    throw new Error("Bot hand-offs fixture pausedSession must be paused, as a holder sees it.");
  }
  const pausedSummary = parseAidenRemoteBotSummary(value.pausedSummary);
  const pausedDetail = parseAidenRemoteBotDetail(value.pausedDetail);
  if (pausedSummary.paused !== true || pausedDetail.paused !== true) {
    throw new Error("Bot hand-offs fixture paused summary and detail must be paused.");
  }
  const pausedError = parseErrorEnvelopeFixture(
    value.pausedError,
    "Bot hand-offs fixture pausedError",
  );
  if (pausedError.error.code !== "bot_paused")
    throw new Error("A holder's paused refusal must be bot_paused.");
  if (!isRecord(value.legacy)) throw new Error("Bot hand-offs legacy fixture must be an object.");
  const legacyRecord = value.legacy;
  assertExactKeys(
    legacyRecord,
    ["session", "events", "pausedSession", "pausedSummary", "pausedError"],
    "Bot hand-offs legacy fixture",
  );
  if (!Array.isArray(legacyRecord.events))
    throw new Error("Bot hand-offs legacy events must be an array.");
  const legacy = {
    session: parseAidenRemoteBotSession(legacyRecord.session),
    events: legacyRecord.events.map(parseAidenRemoteBotSessionEvent),
    pausedSession: parseAidenRemoteBotSession(legacyRecord.pausedSession),
    pausedSummary: parseAidenRemoteBotSummary(legacyRecord.pausedSummary),
    pausedError: parseErrorEnvelopeFixture(
      legacyRecord.pausedError,
      "Bot hand-offs legacy pausedError",
    ),
  };
  // A device without `bot:handoffs` never sees a revision-37 word.
  for (const legacySession of [legacy.session, legacy.pausedSession]) {
    if (legacySession.handoff !== undefined || legacySession.state === "paused") {
      throw new Error("A legacy Bot session must not carry hand-off or paused fields.");
    }
  }
  for (const event of legacy.events) {
    const session = event.type === "snapshot" ? event.payload.session : undefined;
    if (
      event.type === "handoff" ||
      (event.type === "state" && event.payload.state === "paused") ||
      (session && (session.handoff !== undefined || session.state === "paused"))
    ) {
      throw new Error("Legacy Bot session frames must not carry hand-off or paused frames.");
    }
  }
  if (legacy.pausedSummary.paused !== undefined || legacy.pausedSummary.sessionState === "paused") {
    throw new Error("A legacy Bot summary must not carry paused fields.");
  }
  if (legacy.pausedError.error.code !== "operation_stale") {
    throw new Error("A legacy device's paused refusal must be operation_stale.");
  }
  return {
    capability,
    noNoteHandoff,
    onMacHandoff,
    session,
    events: value.events.map(parseAidenRemoteBotSessionEvent),
    answer: {
      request: parseAidenRemoteBotHandoffAnswerRequest(answer.request),
      response: parseAidenRemoteBotHandoffAnswerReceipt(answer.response),
    },
    openOnMac: {
      request: parseAidenRemoteEmptyRequest(openOnMac.request, "Bot hand-off open-on-Mac request"),
      response: parseAidenRemoteBotHandoffOpenOnMacReceipt(openOnMac.response),
    },
    pause: {
      request: parseAidenRemoteEmptyRequest(pause.request, "Bot pause request"),
      response: parseAidenRemoteBotSessionStateView(pause.response),
    },
    unpause: { response: parseAidenRemoteBotSessionStateView(value.unpause.response) },
    pausedSession,
    pausedSummary,
    pausedDetail,
    pausedError,
    legacy,
  };
}

export interface AidenRemoteBotAttachmentsFixture {
  send: { request: AidenRemoteBotMessageRequest; response: AidenRemoteBotMessageReceipt };
  attachmentsOnly: AidenRemoteBotMessageRequest;
}

/**
 * Revision 42: what a `bot:issues` device receives for a Bot that needs the
 * person, and the act route it answers a card with.
 */
export interface AidenRemoteBotIssuesFixture {
  capability: AidenRemoteBotIssueCapability;
  /** A session carrying one open card and one the person already settled. */
  session: AidenRemoteBotSession;
  /** The cards opening, settling, and a card that only opens settings on the Mac. */
  events: AidenRemoteBotSessionEvent[];
  act: { request: AidenRemoteBotIssueActRequest; response: AidenRemoteBotIssueActReceipt };
  /** The act route's other success: nothing was open under that id. */
  notOpen: AidenRemoteBotIssueActReceipt;
  /** A summary carrying `issueCount`. */
  summary: AidenRemoteBotSummary;
  /** A phone-feed item for the same Bot's card. */
  notification: AidenRemoteBotRoutineNotificationList;
}

function parseBotIssuesFixture(value: unknown): AidenRemoteBotIssuesFixture {
  if (!isRecord(value)) throw new Error("Bot issues fixture must be an object.");
  assertExactKeys(
    value,
    ["capability", "session", "events", "act", "notOpen", "summary", "notification"],
    "Bot issues fixture",
  );
  const capability = enumMember(
    value.capability,
    AIDEN_REMOTE_BOT_ISSUE_CAPABILITIES,
    "Bot issues fixture capability",
  );
  const session = parseAidenRemoteBotSession(value.session);
  if (!session.issues || session.issues.length === 0) {
    throw new Error("Bot issues fixture session must carry its cards.");
  }
  const open = session.issues.filter((issue) => !issue.resolved);
  const settled = session.issues.filter((issue) => issue.resolved);
  if (open.length === 0 || settled.length === 0) {
    throw new Error("Bot issues fixture session must carry an open and a settled card.");
  }
  // A card that only the Mac can answer keeps its title and body but no action.
  if (!open.some((issue) => issue.actions.length === 0)) {
    throw new Error("Bot issues fixture session must carry a card with no phone action.");
  }
  if (!Array.isArray(value.events)) throw new Error("Bot issues fixture events must be an array.");
  const events = value.events.map(parseAidenRemoteBotSessionEvent);
  if (!events.some((event) => event.type === "issues")) {
    throw new Error("Bot issues fixture events must carry an issues frame.");
  }
  const act = requestResponseRecord(value.act, "Bot issue act");
  const summary = parseAidenRemoteBotSummary(value.summary);
  if (summary.issueCount === undefined || summary.issueCount < 1) {
    throw new Error("Bot issues fixture summary must carry a positive issueCount.");
  }
  const notification = parseAidenRemoteBotRoutineNotificationList(value.notification);
  if (!notification.notifications.some((item) => item.kind === "issue")) {
    throw new Error("Bot issues fixture notification must carry an issue item.");
  }
  return {
    capability,
    session,
    events,
    act: {
      request: parseAidenRemoteBotIssueActRequest(act.request),
      response: parseAidenRemoteBotIssueActReceipt(act.response),
    },
    notOpen: parseAidenRemoteBotIssueActReceipt(value.notOpen),
    summary,
    notification,
  };
}

function parseBotAttachmentsFixture(value: unknown): AidenRemoteBotAttachmentsFixture {
  if (!isRecord(value)) throw new Error("Bot attachments fixture must be an object.");
  assertExactKeys(
    value,
    ["note", "imageUpload", "textUpload", "send", "attachmentsOnly", "rejectedSends"],
    "Bot attachments fixture",
  );
  const send = requestResponseRecord(value.send, "Bot attachments send");
  const options = { allowWhenBusy: true, allowAttachments: true };
  return {
    send: {
      request: parseAidenRemoteBotMessageRequest(send.request, options),
      response: parseAidenRemoteBotMessageReceipt(send.response),
    },
    attachmentsOnly: parseAidenRemoteBotMessageRequest(value.attachmentsOnly, options),
  };
}

function parseBotActivityFixture(value: unknown): AidenRemoteBotActivityFixture {
  if (!isRecord(value)) throw new Error("Bot activity fixture must be an object.");
  assertExactKeys(
    value,
    [
      "phases",
      "thinkingKeeps",
      "app",
      "elapsed",
      "session",
      "events",
      "entryEvent",
      "detail",
      "identityPatch",
      "send",
    ],
    "Bot activity fixture",
  );
  if (!Array.isArray(value.events))
    throw new Error("Bot activity fixture events must be an array.");
  const identity = requestResponseRecord(value.identityPatch, "Bot activity identity patch");
  const send = requestResponseRecord(value.send, "Bot activity send");
  return {
    phases: value.phases as AidenRemoteBotActivityFixture["phases"],
    thinkingKeeps: value.thinkingKeeps as string[],
    app: value.app as AidenRemoteBotActivityFixture["app"],
    elapsed: value.elapsed as AidenRemoteBotActivityFixture["elapsed"],
    session: parseAidenRemoteBotSession(value.session),
    events: value.events.map(parseAidenRemoteBotSessionEvent),
    entryEvent: parseAidenRemoteBotSessionEvent(value.entryEvent),
    detail: parseAidenRemoteBotDetail(value.detail),
    identityPatch: {
      request: parseAidenRemoteBotIdentityPatchRequest(identity.request, {
        allowChatActivity: true,
      }),
      response: parseAidenRemoteBotDetail(identity.response),
    },
    send: {
      request: parseAidenRemoteBotMessageRequest(send.request, { allowWhenBusy: true }),
      response: parseAidenRemoteBotMessageReceipt(send.response),
    },
  };
}

export function parseAidenRemoteContractFixture(value: unknown): AidenRemoteContractFixture {
  if (!isRecord(value)) throw new Error("Aiden Remote contract fixture must be an object.");
  assertNoPrivateBotWireFields(value);
  if (value.protocolVersion !== AIDEN_REMOTE_PROTOCOL_VERSION) {
    throw new Error("Aiden Remote contract fixture protocolVersion must be 1.");
  }
  const contractRevision = requiredInteger(value, "contractRevision");
  if (contractRevision < 12) {
    throw new Error("The canonical progress fixture requires contractRevision 12 or newer.");
  }
  if (value.generated !== false) throw new Error("The canonical fixture must be synthetic.");
  const fixtureNotice = boundedText(value.notice, "Fixture notice", 280);
  const capabilities = parseCapabilityList(value.capabilities, "fixture");
  if (!isRecord(value.health) || value.health.ok !== true || value.health.protocolVersion !== 1) {
    throw new Error("Fixture health response is invalid.");
  }
  assertExactKeys(value.health, ["ok", "protocolVersion"], "Fixture health response");
  if (!isRecord(value.pairingBootstrap)) {
    throw new Error("Fixture pairing bootstrap is invalid.");
  }
  const pairingBootstrap = value.pairingBootstrap;
  assertExactKeys(
    pairingBootstrap,
    ["protocolVersion", "instanceId", "endpoint", "serverSpkiSha256", "secret", "expiresAt"],
    "Fixture pairing bootstrap",
  );
  if (pairingBootstrap.protocolVersion !== AIDEN_REMOTE_PROTOCOL_VERSION) {
    throw new Error("Fixture pairing bootstrap protocolVersion must be 1.");
  }
  const instanceId = assertBoundedString(
    pairingBootstrap,
    "instanceId",
    AIDEN_REMOTE_MAX_IDENTIFIER_LENGTH,
  );
  const endpoint = requiredString(pairingBootstrap, "endpoint");
  const fingerprint = requiredString(pairingBootstrap, "serverSpkiSha256");
  const secret = requiredString(pairingBootstrap, "secret");
  assertAidenRemoteEndpoint(endpoint);
  if (!/^sha256\/[A-Za-z0-9+/]{43}=$/.test(fingerprint)) {
    throw new Error("Pairing bootstrap fingerprint must be a SHA-256 SPKI digest.");
  }
  assertBase64Url32(secret, "Pairing bootstrap secret");
  const expiresAt = requiredString(pairingBootstrap, "expiresAt");
  const expiryTime = parseStrictRfc3339(expiresAt, "Pairing bootstrap expiry");
  if (!isRecord(value.server) || typeof value.server.serverTime !== "string") {
    throw new Error("Fixture serverTime must be a strict RFC 3339 date-time.");
  }
  const server = value.server;
  assertExactKeys(
    server,
    [
      "protocolVersion",
      "instanceId",
      "name",
      "deviceName",
      "appVersion",
      "capabilities",
      "serverCapabilities",
      "connectionMode",
      "minimumClientVersion",
      "features",
      "serverTime",
      "host",
    ],
    "Fixture server projection",
  );
  if (
    contractRevision >= AIDEN_REMOTE_PHONE_DIRECTION_CONTRACT_REVISION &&
    !hasOwn(server, "host")
  ) {
    throw new Error(
      `Fixture server must name its host from contract revision ${AIDEN_REMOTE_PHONE_DIRECTION_CONTRACT_REVISION}.`,
    );
  }
  const serverHost = hasOwn(server, "host") ? parseAidenRemoteServerHost(server.host) : undefined;
  if (server.protocolVersion !== AIDEN_REMOTE_PROTOCOL_VERSION) {
    throw new Error("Fixture server protocolVersion must be 1.");
  }
  if (
    assertBoundedString(server, "instanceId", AIDEN_REMOTE_MAX_IDENTIFIER_LENGTH) !== instanceId
  ) {
    throw new Error("Fixture server instance does not match bootstrap.");
  }
  assertBoundedString(server, "name", 80);
  if (server.deviceName !== undefined) {
    assertBoundedString(server, "deviceName", 80);
  }
  assertBoundedString(server, "appVersion", 40);
  if (server.minimumClientVersion !== undefined) {
    assertBoundedString(server, "minimumClientVersion", 40);
  }
  const deviceCapabilities = parseCapabilityList(server.capabilities, "server device-grant");
  const serverCapabilities = parseCapabilityList(server.serverCapabilities, "server-supported");
  if (
    !Array.isArray(server.features) ||
    server.features.length > AIDEN_REMOTE_MAX_SERVER_FEATURES
  ) {
    throw new Error("Fixture server features must be a bounded array.");
  }
  const serverFeatures = server.features.map((feature) => {
    if (
      typeof feature !== "string" ||
      feature.length > AIDEN_REMOTE_MAX_SERVER_FEATURE_LENGTH ||
      !/^[a-z0-9][a-z0-9-]{0,63}$/u.test(feature)
    ) {
      throw new Error("Fixture server feature is invalid.");
    }
    return feature;
  });
  if (new Set(serverFeatures).size !== serverFeatures.length) {
    throw new Error("Fixture server features must be unique.");
  }
  if (!serverFeatures.includes(AIDEN_REMOTE_CHAT_SUMMARY_FEATURE)) {
    throw new Error("Fixture server must advertise chat summaries.");
  }
  if (!serverFeatures.includes(AIDEN_REMOTE_CHAT_RUN_INPUT_FEATURE)) {
    throw new Error("Fixture server must advertise chat run input.");
  }
  if (!serverFeatures.includes(AIDEN_REMOTE_CHAT_QUESTION_PROMPTS_FEATURE)) {
    throw new Error("Fixture server must advertise chat question prompts.");
  }
  if (!serverFeatures.includes(AIDEN_REMOTE_CHAT_SKILLS_FEATURE)) {
    throw new Error("Fixture server must advertise chat skills.");
  }
  if (!serverFeatures.includes(AIDEN_REMOTE_CHAT_AGENT_INTERRUPT_FEATURE)) {
    throw new Error("Fixture server must advertise chat agent interrupt.");
  }
  if (!serverFeatures.includes(AIDEN_REMOTE_CHAT_READ_STATE_FEATURE)) {
    throw new Error("Fixture server must advertise chat read state.");
  }
  if (
    contractRevision >= 34 &&
    !serverFeatures.includes(AIDEN_REMOTE_SPEECH_REQUEST_GZIP_FEATURE)
  ) {
    throw new Error("Fixture server must advertise gzip speech requests.");
  }
  for (const feature of AIDEN_REMOTE_PROGRESS_FEATURES) {
    if (!serverFeatures.includes(feature)) {
      throw new Error(`Fixture server must advertise ${feature}.`);
    }
  }
  if (!deviceCapabilities.every((capability) => serverCapabilities.includes(capability))) {
    throw new Error(
      "Fixture device capabilities must be a subset of server-supported capabilities.",
    );
  }
  if (!(["lan", "tailscale", "both"] as const).includes(server.connectionMode as never)) {
    throw new Error("Fixture server connectionMode is invalid.");
  }
  const serverTime = parseStrictRfc3339(requiredString(server, "serverTime"), "Fixture serverTime");
  if (expiryTime <= serverTime) throw new Error("Pairing bootstrap must not be expired.");
  if (expiryTime - serverTime > 5 * 60_000)
    throw new Error("Pairing bootstrap TTL must not exceed five minutes.");
  if (!isRecord(value.pairingExchange)) throw new Error("Fixture pairing exchange is invalid.");
  const pairingExchange = value.pairingExchange;
  assertExactKeys(
    pairingExchange,
    [
      "protocolVersion",
      "instanceId",
      "deviceId",
      "credential",
      "capabilities",
      "displayName",
      "endpoint",
      "serverSpkiSha256",
    ],
    "Fixture pairing exchange",
  );
  if (pairingExchange.protocolVersion !== 1)
    throw new Error("Pairing exchange protocolVersion must be 1.");
  if (
    assertBoundedString(pairingExchange, "instanceId", AIDEN_REMOTE_MAX_IDENTIFIER_LENGTH) !==
    instanceId
  )
    throw new Error("Pairing exchange instance does not match bootstrap.");
  assertBoundedString(pairingExchange, "deviceId", AIDEN_REMOTE_MAX_IDENTIFIER_LENGTH);
  assertBase64Url32(requiredString(pairingExchange, "credential"), "Pairing device credential");
  const exchangeCapabilities = parseCapabilityList(pairingExchange.capabilities, "pairing");
  if (
    exchangeCapabilities.length !== deviceCapabilities.length ||
    exchangeCapabilities.some((capability, index) => capability !== deviceCapabilities[index])
  ) {
    throw new Error("Pairing exchange and server device capabilities must match.");
  }
  assertBoundedString(pairingExchange, "displayName", 80);
  if (
    requiredString(pairingExchange, "endpoint") !== endpoint ||
    requiredString(pairingExchange, "serverSpkiSha256") !== fingerprint
  )
    throw new Error("Pairing exchange identity does not match bootstrap.");

  const chat = parseAidenRemoteChatProjection(value.chat, "Fixture Chat response");
  const chatSummaries = parseAidenRemoteChatSummaryPage(
    value.chatSummaries,
    "Fixture Chat summary page",
  );
  const botSummary = parseAidenRemoteBotSummary(value.botSummary);
  const botList = parseAidenRemoteBotList(value.botList);
  const botDetail = parseAidenRemoteBotDetail(value.botDetail);
  const botAvatar = parseBotAvatarView(value.botAvatar);
  const botCreateRecord = isRecord(value.botCreate) ? value.botCreate : null;
  if (!botCreateRecord) throw new Error("Bot create fixture must be an object.");
  assertExactKeys(botCreateRecord, ["request", "response"], "Bot create fixture");
  const botCreate: AidenRemoteBotCreateFixture = {
    request: parseAidenRemoteBotCreateRequest(botCreateRecord.request),
    response: parseAidenRemoteBotDetail(botCreateRecord.response),
  };
  const botIdentityRecord = isRecord(value.botIdentity) ? value.botIdentity : null;
  if (!botIdentityRecord) throw new Error("Bot identity fixture must be an object.");
  assertExactKeys(botIdentityRecord, ["request", "response"], "Bot identity fixture");
  const botIdentity: AidenRemoteBotIdentityFixture = {
    request: parseAidenRemoteBotIdentityPatchRequest(botIdentityRecord.request),
    response: parseAidenRemoteBotDetail(botIdentityRecord.response),
  };
  const botConversation = parseBotConversationItem(value.botConversation);
  const botConversations = parseAidenRemoteBotConversationPage(value.botConversations);
  const botConversationQuery = parseAidenRemoteBotConversationQuery(value.botConversationQuery);
  const botChatCreateRecord = isRecord(value.botChatCreate) ? value.botChatCreate : null;
  if (!botChatCreateRecord) throw new Error("Bot chat create fixture must be an object.");
  assertExactKeys(botChatCreateRecord, ["request", "response"], "Bot chat create fixture");
  const botChatCreate: AidenRemoteBotChatCreateFixture = {
    request: parseAidenRemoteBotChatCreateRequest(botChatCreateRecord.request),
    response: parseAidenRemoteChatProjection(
      botChatCreateRecord.response,
      "Bot chat create response",
    ),
  };
  const botCapabilityCatalog = parseAidenRemoteBotCapabilityCatalog(value.botCapabilityCatalog);
  const botPolicy = parseAidenRemoteBotAccessView(value.botPolicy);
  const botPolicyUpdateRecord = isRecord(value.botPolicyUpdate) ? value.botPolicyUpdate : null;
  if (!botPolicyUpdateRecord) throw new Error("Bot policy update fixture must be an object.");
  assertExactKeys(botPolicyUpdateRecord, ["request", "response"], "Bot policy update fixture");
  const botPolicyUpdate: AidenRemoteBotPolicyUpdateFixture = {
    request: parseAidenRemoteBotAccessUpdateRequest(botPolicyUpdateRecord.request),
    response: parseAidenRemoteBotAccessView(botPolicyUpdateRecord.response),
  };

  const botSession = parseAidenRemoteBotSession(value.botSession);
  const botSessionNeedsModel = parseAidenRemoteBotSession(value.botSessionNeedsModel);
  if (botSessionNeedsModel.state !== "needs_model") {
    throw new Error("Bot needs-model session fixture must report needs_model.");
  }
  if (!Array.isArray(value.botSessionEvents))
    throw new Error("Bot session events fixture must be an array.");
  const botSessionEvents = value.botSessionEvents.map(parseAidenRemoteBotSessionEvent);
  const sendRecord = requestResponseRecord(value.botSessionSend, "Bot session send");
  const botSessionSend = {
    request: parseAidenRemoteBotMessageRequest(sendRecord.request),
    response: parseAidenRemoteBotMessageReceipt(sendRecord.response),
  };
  const resumeRecord = requestResponseRecord(value.botSessionResume, "Bot session resume");
  const botSessionResume = {
    request: parseAidenRemoteEmptyRequest(resumeRecord.request, "Bot resume request"),
    response: parseAidenRemoteBotSessionStateView(resumeRecord.response),
  };
  const dismissRecord = requestResponseRecord(value.botSessionDismiss, "Bot session dismiss");
  const botSessionDismiss = {
    request: parseAidenRemoteEmptyRequest(dismissRecord.request, "Bot dismiss request"),
    response: parseAidenRemoteBotSessionStateView(dismissRecord.response),
  };
  const questionAnswerRecord = requestResponseRecord(
    value.botSessionQuestionAnswer,
    "Bot question answer",
  );
  const botSessionQuestionAnswer = {
    request: parseAidenRemoteBotQuestionAnswerRequest(questionAnswerRecord.request),
    response: parseAidenRemoteBotQuestionAnswerReceipt(questionAnswerRecord.response),
  };
  const botRoutines = parseAidenRemoteBotRoutineList(value.botRoutines);
  const routineCreateRecord = requestResponseRecord(value.botRoutineCreate, "Bot routine create");
  const botRoutineCreate = {
    request: parseAidenRemoteBotRoutineCreateRequest(routineCreateRecord.request),
    response: parseAidenRemoteBotRoutine(routineCreateRecord.response),
  };
  const routineUpdateRecord = requestResponseRecord(value.botRoutineUpdate, "Bot routine update");
  const botRoutineUpdate = {
    request: parseAidenRemoteBotRoutineUpdateRequest(routineUpdateRecord.request),
    response: parseAidenRemoteBotRoutine(routineUpdateRecord.response),
  };
  const connectionRecord = requestResponseRecord(
    value.botConnectionRequest,
    "Bot connection request",
  );
  const botConnectionRequest = {
    request: parseAidenRemoteBotConnectionRequest(connectionRecord.request),
    response: parseAidenRemoteBotConnectionRequestReceipt(connectionRecord.response),
  };
  const botPresets = parseAidenRemoteBotPresetList(value.botPresets);
  const presetCreateRecord = requestResponseRecord(value.botPresetCreate, "Bot preset create");
  const botPresetCreate = {
    request: parseAidenRemoteBotPresetCreateRequest(presetCreateRecord.request),
    response: parseAidenRemoteBotPresetCreateResult(presetCreateRecord.response),
  };
  if (
    botConnectionRequest.request.pluginId !== botConnectionRequest.response.pluginId ||
    !botPresets.presets.some((preset) => preset.id === botPresetCreate.request.presetId) ||
    !botRoutines.routines.some((routine) => routine.id === botRoutineCreate.response.id) ||
    (botRoutineUpdate.request.enabled !== undefined &&
      botRoutineUpdate.response.enabled !== botRoutineUpdate.request.enabled)
  ) {
    throw new Error("Canonical Bot rev-26 fixtures do not agree.");
  }
  const botMemory = parseAidenRemoteBotMemory(value.botMemory);
  if (!isRecord(value.botMemoryEdit)) throw new Error("Bot memory edit fixture must be an object.");
  assertExactKeys(
    value.botMemoryEdit,
    ["request", "response", "errors"],
    "Bot memory edit fixture",
  );
  if (!Array.isArray(value.botMemoryEdit.errors))
    throw new Error("Bot memory edit fixture errors must be an array.");
  const botMemoryEdit = {
    request: parseAidenRemoteBotMemoryEditRequest(value.botMemoryEdit.request),
    response: parseAidenRemoteBotMemoryEditResponse(value.botMemoryEdit.response),
    errors: value.botMemoryEdit.errors.map((error) => {
      if (!isRecord(error)) throw new Error("Bot memory edit fixture error must be an object.");
      assertExactKeys(error, ["status", "code"], "Bot memory edit fixture error");
      const known = AIDEN_REMOTE_BOT_MEMORY_EDIT_ERRORS.find(
        (candidate) => candidate.code === error.code && candidate.status === error.status,
      );
      if (!known) throw new Error("Bot memory edit fixture error is not a documented error.");
      return { status: known.status as number, code: known.code as string };
    }),
  };
  const proposalRespondRecord = requestResponseRecord(
    value.botRoutineProposalRespond,
    "Bot routine proposal respond",
  );
  const botRoutineProposalRespond = {
    request: parseAidenRemoteBotRoutineProposalRespondRequest(proposalRespondRecord.request),
    response: parseAidenRemoteBotRoutineProposalRespondResult(proposalRespondRecord.response),
  };
  const botRoutineSuggestions = parseAidenRemoteBotRoutineSuggestionList(
    value.botRoutineSuggestions,
  );
  const botRoutineNotifications = parseAidenRemoteBotRoutineNotificationList(
    value.botRoutineNotifications,
  );
  const botSessionCards = parseAidenRemoteBotSession(value.botSessionCards);
  if (
    botMemoryEdit.request.edit.kind === "replace" &&
    !botMemoryEdit.response.view[botMemoryEdit.request.edit.target].entries.some(
      (entry) =>
        botMemoryEdit.request.edit.kind === "replace" &&
        entry.text === botMemoryEdit.request.edit.text,
    )
  ) {
    throw new Error("Bot memory edit response does not apply the requested edit.");
  }
  if (
    (botRoutineProposalRespond.request.decision === "accept") !==
    (botRoutineProposalRespond.response.status === "accepted")
  ) {
    throw new Error("Bot routine proposal response does not apply the requested decision.");
  }
  const botAvatarUploadRecord = isRecord(value.botAvatarUpload) ? value.botAvatarUpload : null;
  if (!botAvatarUploadRecord) throw new Error("Bot avatar upload fixture must be an object.");
  assertExactKeys(botAvatarUploadRecord, ["request", "response"], "Bot avatar upload fixture");
  const botAvatarUpload: AidenRemoteBotAvatarUploadFixture = {
    request: parseAidenRemoteBotAvatarUploadRequest(botAvatarUploadRecord.request),
    response: parseBotAvatarAsset(botAvatarUploadRecord.response),
  };
  const botAvatarMetadata = parseBotAvatarAsset(value.botAvatarMetadata);
  const taskProgress = parseAidenRemoteChatTaskProgress(
    value.taskProgress,
    "Fixture chat task progress",
  );
  const agentRoster = parseAidenRemoteChatAgentRoster(
    value.agentRoster,
    "Fixture chat agent roster",
  );
  if (!isRecord(value.agentInterrupt)) {
    throw new Error("Agent interrupt fixture must be an object.");
  }
  assertExactKeys(value.agentInterrupt, ["agentId", "response"], "Agent interrupt fixture");
  const agentInterruptResponse = parseAidenRemoteChatAgentRoster(
    value.agentInterrupt.response,
    "Fixture chat agent interrupt roster",
  );
  const interruptedAgentId = value.agentInterrupt.agentId;
  const interruptedBefore = agentRoster.agents.find(
    (agent) => agent.agentId === interruptedAgentId,
  );
  const interruptedAfter = agentInterruptResponse.agents.find(
    (agent) => agent.agentId === interruptedAgentId,
  );
  if (
    !interruptedBefore ||
    !interruptedAfter ||
    agentInterruptResponse.chatId !== agentRoster.chatId ||
    agentInterruptResponse.turnId !== agentRoster.turnId ||
    agentInterruptResponse.epoch !== agentRoster.epoch ||
    agentInterruptResponse.revision <= agentRoster.revision ||
    interruptedAfter.revision <= interruptedBefore.revision ||
    interruptedAfter.state !== "stopped"
  ) {
    throw new Error("Agent interrupt fixture must stop an agent from the fixture roster.");
  }
  const agentInterrupt: AidenRemoteChatAgentInterruptFixture = {
    agentId: interruptedAgentId as string,
    response: agentInterruptResponse,
  };
  const deviceCapabilitiesUpdateRecord = isRecord(value.deviceCapabilitiesUpdate)
    ? value.deviceCapabilitiesUpdate
    : null;
  if (!deviceCapabilitiesUpdateRecord) {
    throw new Error("Device capabilities update fixture must be an object.");
  }
  assertExactKeys(
    deviceCapabilitiesUpdateRecord,
    ["request", "response"],
    "Device capabilities update fixture",
  );
  const deviceCapabilitiesUpdate: AidenRemoteDeviceCapabilitiesUpdateFixture = {
    request: parseAidenRemoteDeviceCapabilitiesUpdateRequest(
      deviceCapabilitiesUpdateRecord.request,
    ),
    response: (() => {
      const response = deviceCapabilitiesUpdateRecord.response;
      if (!isRecord(response)) {
        throw new Error("Device capabilities update response must be an object.");
      }
      assertExactKeys(response, ["capabilities"], "Device capabilities update response");
      return {
        capabilities: parseCapabilityList(response.capabilities, "device capabilities update"),
      };
    })(),
  };
  if (!Array.isArray(value.chatProgressEvents)) {
    throw new Error("Fixture chat progress events must be an array.");
  }
  const chatProgressEvents = value.chatProgressEvents
    .map(parseAidenRemoteStreamEvent)
    .filter((event): event is AidenRemoteStreamEvent => event !== null);
  assertOrderedAidenRemoteEvents(chatProgressEvents);
  const legacyNonNegotiating = parseLegacyNonNegotiatingFixture(value.legacyNonNegotiating, {
    instanceId,
  });

  const canonicalBotId = botSummary.id;
  const canonicalDetails = [botDetail, botCreate.response, botIdentity.response];
  if (
    canonicalDetails.some((detail) => detail.id !== canonicalBotId) ||
    !botList.bots.some((summary) => summary.id === canonicalBotId)
  ) {
    throw new Error("Canonical Bot fixture identities do not agree.");
  }
  const summaryProjections: AidenRemoteBotSummary[] = [botSummary, ...botList.bots, botDetail];
  for (let leftIndex = 0; leftIndex < summaryProjections.length; leftIndex += 1) {
    const left = summaryProjections[leftIndex]!;
    for (let rightIndex = leftIndex + 1; rightIndex < summaryProjections.length; rightIndex += 1) {
      const right = summaryProjections[rightIndex]!;
      if (
        left.id === right.id &&
        left.revision === right.revision &&
        !botSummaryFieldsEqual(left, right)
      ) {
        throw new Error("Same-revision Bot summary, list, and detail projections do not agree.");
      }
    }
  }
  if (
    botCreate.response.name !== botCreate.request.name ||
    botCreate.response.purpose !== botCreate.request.purpose ||
    botCreate.response.instructions !== botCreate.request.instructions ||
    JSON.stringify(botCreate.response.avatar.semantic) !== JSON.stringify(botCreate.request.avatar)
  ) {
    throw new Error("Bot create response does not apply the exact requested identity.");
  }
  if (
    (botIdentity.request.name !== undefined &&
      botIdentity.response.name !== botIdentity.request.name) ||
    (botIdentity.request.purpose !== undefined &&
      botIdentity.response.purpose !== botIdentity.request.purpose) ||
    (botIdentity.request.instructions !== undefined &&
      botIdentity.response.instructions !== botIdentity.request.instructions) ||
    (botIdentity.request.avatar !== undefined &&
      JSON.stringify(botIdentity.response.avatar.semantic) !==
        JSON.stringify(botIdentity.request.avatar))
  ) {
    throw new Error("Bot identity response does not apply the exact requested patch.");
  }
  if (
    botConversation.botId !== canonicalBotId ||
    botConversations.conversations.some(
      (conversation) => !botList.bots.some((bot) => bot.id === conversation.botId),
    ) ||
    (botConversationQuery.botId !== undefined &&
      !botList.bots.some((bot) => bot.id === botConversationQuery.botId)) ||
    botChatCreate.response.botId !== canonicalBotId
  ) {
    throw new Error("Canonical Bot conversation identities do not agree.");
  }
  const matchingConversation = botConversations.conversations.find(
    (conversation) =>
      conversation.chatId === botConversation.chatId &&
      conversation.revision === botConversation.revision,
  );
  if (
    !matchingConversation ||
    JSON.stringify(matchingConversation) !== JSON.stringify(botConversation)
  ) {
    throw new Error("Same-revision Bot conversation and page projections do not agree.");
  }
  if (
    chat.botId !== canonicalBotId ||
    (botChatCreate.request.providerId !== undefined &&
      botChatCreate.response.providerId !== botChatCreate.request.providerId) ||
    (botChatCreate.request.modelId !== undefined &&
      botChatCreate.response.modelId !== botChatCreate.request.modelId)
  ) {
    throw new Error("Canonical Chat response selections or Bot identity do not agree.");
  }
  if (
    botPolicy.botId !== canonicalBotId ||
    botPolicyUpdate.response.botId !== canonicalBotId ||
    botDetail.access.botId !== canonicalBotId ||
    (botPolicy.revision === botDetail.access.revision &&
      !botAccessViewsEqual(botPolicy, botDetail.access))
  ) {
    throw new Error("Canonical Bot policy identities do not agree.");
  }
  if (JSON.stringify(botAvatar) !== JSON.stringify(botDetail.avatar)) {
    throw new Error("Canonical Bot avatar and detail projections do not agree.");
  }
  assertAvailableBotChatModel(
    botChatCreate.request.providerId,
    botChatCreate.request.modelId,
    botCapabilityCatalog,
    "Bot chat create request",
  );
  assertAvailableBotChatModel(
    botChatCreate.response.providerId,
    botChatCreate.response.modelId,
    botCapabilityCatalog,
    "Bot chat create response",
  );
  assertAvailableBotChatModel(
    chat.providerId,
    chat.modelId,
    botCapabilityCatalog,
    "Canonical Bot Chat",
  );
  if (botCreate.request.access?.accessMode === "full") {
    assertAvailableBotChatModel(
      botCreate.request.access.providerId,
      botCreate.request.access.modelId,
      botCapabilityCatalog,
      "Bot create Full Access model",
    );
  }
  if (botPolicyUpdate.request.accessMode === "full") {
    assertAvailableBotChatModel(
      botPolicyUpdate.request.providerId,
      botPolicyUpdate.request.modelId,
      botCapabilityCatalog,
      "Bot policy Full Access model",
    );
  }
  for (const [label, detail] of [
    ["Bot detail", botDetail],
    ["Bot create response", botCreate.response],
    ["Bot identity response", botIdentity.response],
  ] as const) {
    assertAvailableBotChatModel(
      detail.modelSelection?.providerId,
      detail.modelSelection?.modelId,
      botCapabilityCatalog,
      label,
    );
  }
  const responseSelections: Array<readonly [string, AidenRemoteBotCustomSelection | undefined]> = [
    ["Bot detail", botDetail.access.custom],
    ["Bot create response", botCreate.response.access.custom],
    ["Bot identity response", botIdentity.response.access.custom],
    ["Bot policy", botPolicy.custom],
    ["Bot policy update response", botPolicyUpdate.response.custom],
  ];
  for (const [label, selection] of responseSelections) {
    if (selection) {
      validateBotSelectionAgainstCatalog(selection, botCapabilityCatalog, label, false);
    }
  }
  const requestSelections: Array<readonly [string, AidenRemoteBotCustomSelection | undefined]> = [
    [
      "Bot create request",
      botCreate.request.access?.accessMode === "custom"
        ? botCreate.request.access.custom
        : undefined,
    ],
    [
      "Bot policy update request",
      botPolicyUpdate.request.accessMode === "custom" ? botPolicyUpdate.request.custom : undefined,
    ],
  ];
  for (const [label, selection] of requestSelections) {
    if (selection) {
      validateBotSelectionAgainstCatalog(selection, botCapabilityCatalog, label, true);
    }
  }
  for (const [label, revision] of [
    ["Bot create request", botCreate.request.access?.catalogRevision],
    ["Bot policy update request", botPolicyUpdate.request.catalogRevision],
  ] as const) {
    if (revision !== undefined && revision !== botCapabilityCatalog.revision) {
      throw new Error(`${label} does not target the canonical catalog revision.`);
    }
  }
  if (botCreate.request.access) {
    assertBotAccessRequestMatchesView(
      botCreate.request.access,
      botCreate.response.access,
      "Bot create",
    );
  } else if (botCreate.response.access.accessMode !== "full") {
    throw new Error("A Bot created without access must default to Full access.");
  }
  assertBotAccessRequestMatchesView(
    botPolicyUpdate.request,
    botPolicyUpdate.response,
    "Bot policy update",
  );
  if (
    JSON.stringify(botAvatarUpload.response) !== JSON.stringify(botAvatarMetadata) ||
    (botAvatar.asset !== undefined &&
      JSON.stringify(botAvatar.asset) !== JSON.stringify(botAvatarMetadata))
  ) {
    throw new Error("Canonical Bot avatar metadata fixtures do not agree.");
  }
  if (taskProgress.chatId !== chat.id || agentRoster.chatId !== chat.id) {
    throw new Error("Canonical chat progress fixtures must target the canonical Chat.");
  }
  if (taskProgress.epoch !== agentRoster.epoch) {
    throw new Error("Canonical chat progress fixtures must share one projection epoch.");
  }
  if (
    isRecord(value.turnStart) &&
    typeof value.turnStart.turnId === "string" &&
    agentRoster.turnId !== undefined &&
    agentRoster.turnId !== value.turnStart.turnId
  ) {
    throw new Error("Canonical agent roster must target the canonical turn.");
  }
  const streamInputRecord = isRecord(value.streamInput) ? value.streamInput : null;
  if (!streamInputRecord) throw new Error("Stream input fixture must be an object.");
  assertExactKeys(streamInputRecord, ["request", "response"], "Stream input fixture");
  const streamInput = {
    request: parseAidenRemoteStreamInputRequest(streamInputRecord.request),
    response: parseAidenRemoteStreamInputResult(streamInputRecord.response),
  };
  if (
    streamInput.response.chatId !== chat.id ||
    streamInput.response.mode !== streamInput.request.mode
  ) {
    throw new Error("Canonical stream input fixture must target the canonical Chat.");
  }
  if (
    isRecord(value.turnStart) &&
    typeof value.turnStart.streamId === "string" &&
    streamInput.response.streamId !== value.turnStart.streamId
  ) {
    throw new Error("Canonical stream input fixture must target the canonical stream.");
  }
  if (
    isRecord(value.turnStart) &&
    typeof value.turnStart.turnId === "string" &&
    streamInput.response.turnId !== value.turnStart.turnId
  ) {
    throw new Error("Canonical stream input fixture must target the canonical turn.");
  }
  const questionRecord = isRecord(value.question) ? value.question : null;
  if (!questionRecord) throw new Error("Question fixture must be an object.");
  assertExactKeys(
    questionRecord,
    ["pending", "respondRequest", "respondResponse"],
    "Question fixture",
  );
  const question = {
    pending: parseAidenRemotePendingQuestion(questionRecord.pending),
    respondRequest: parseAidenRemoteQuestionRespondRequest(questionRecord.respondRequest),
    respondResponse: parseAidenRemoteQuestionRespondResponse(questionRecord.respondResponse),
  };
  if (question.pending.chatId !== chat.id) {
    throw new Error("Canonical question fixture must target the canonical Chat.");
  }
  if (
    isRecord(value.turnStart) &&
    typeof value.turnStart.streamId === "string" &&
    question.pending.streamId !== value.turnStart.streamId
  ) {
    throw new Error("Canonical question fixture must target the canonical stream.");
  }
  if (question.respondResponse.promptId !== question.pending.promptId) {
    throw new Error("Canonical question fixture must answer the pending prompt.");
  }
  const chatSkills = parseAidenRemoteSkillCatalog(value.chatSkills, "Fixture skill catalog");
  if (chatSkills.skills.length === 0) {
    throw new Error("Canonical skill catalog fixture must list at least one skill.");
  }
  if (
    JSON.stringify(deviceCapabilitiesUpdate.response.capabilities) !==
      JSON.stringify(deviceCapabilities) ||
    !deviceCapabilitiesUpdate.request.accepts.every((capability) =>
      deviceCapabilities.includes(capability),
    )
  ) {
    throw new Error("Device capabilities update fixture must return the canonical device grants.");
  }
  const progressEventTypes = new Set<AidenRemoteEventType>([
    "task_update",
    "agents_update",
    "app_controls_changed",
  ]);
  for (const event of chatProgressEvents) {
    if (event.terminal || !progressEventTypes.has(event.type) || event.streamId !== chat.id) {
      throw new Error(
        "Chat progress events must be nonterminal updates on the canonical Chat channel.",
      );
    }
    if (
      (event.type === "task_update" &&
        JSON.stringify(parseAidenRemoteChatTaskProgress(event.payload, "Chat progress event")) !==
          JSON.stringify(taskProgress)) ||
      (event.type === "agents_update" &&
        JSON.stringify(parseAidenRemoteChatAgentRoster(event.payload, "Chat progress event")) !==
          JSON.stringify(agentRoster))
    ) {
      throw new Error("Chat progress events must carry the canonical projections.");
    }
  }
  if (
    !chatProgressEvents.some((event) => event.type === "task_update") ||
    !chatProgressEvents.some((event) => event.type === "agents_update")
  ) {
    throw new Error("Canonical chat progress events must include task and agent projections.");
  }
  if (!Array.isArray(value.events)) throw new Error("Fixture events must be an array.");
  const events = value.events
    .map(parseAidenRemoteStreamEvent)
    .filter((event): event is AidenRemoteStreamEvent => event !== null);
  assertOrderedAidenRemoteEvents(events);
  if (
    events.some(
      (event) =>
        event.type === "task_update" ||
        event.type === "agents_update" ||
        event.type === "app_controls_changed",
    )
  ) {
    throw new Error("Ordinary turn streams must not carry chat progress projections.");
  }
  const error = parseErrorEnvelopeFixture(value.error, "Fixture error envelope");
  const revision19 =
    contractRevision >= 19 ? parseRevision19Fixture(value, { instanceId, contractRevision }) : {};
  if (value.pairingRequests !== undefined) {
    if (contractRevision < 20)
      throw new Error("Pairing request fixtures require contract revision 20.");
    parsePairingRequestsFixture(value.pairingRequests);
  }
  if (value.phoneRunEvents !== undefined) {
    if (contractRevision < 24) throw new Error("Phone run fixtures require contract revision 24.");
    parseRunEventSequence(value.phoneRunEvents, "Fixture phone run events", "phone");
  }
  if (value.chatFork !== undefined) {
    if (contractRevision < 21) throw new Error("Chat fork fixtures require contract revision 21.");
    parseChatForkFixture(value.chatFork);
  }
  if (value.mobileSimulators !== undefined) {
    if (contractRevision < 26)
      throw new Error("Mobile simulator fixtures require contract revision 26.");
    parseMobileSimulatorsFixture(value.mobileSimulators);
  }
  if (chat.messages.some((message) => message.visuals?.length) && contractRevision < 28) {
    throw new Error("Chat visuals fixtures require contract revision 28.");
  }
  let botAttachments: AidenRemoteBotAttachmentsFixture | undefined;
  if (value.botAttachments !== undefined) {
    if (contractRevision < 33)
      throw new Error("Bot attachment fixtures require contract revision 33.");
    botAttachments = parseBotAttachmentsFixture(value.botAttachments);
  }
  let botActivity: AidenRemoteBotActivityFixture | undefined;
  if (value.botActivity !== undefined) {
    if (contractRevision < 30)
      throw new Error("Bot activity fixtures require contract revision 30.");
    botActivity = parseBotActivityFixture(value.botActivity);
  }
  let botHandoffs: AidenRemoteBotHandoffsFixture | undefined;
  if (value.botHandoffs !== undefined) {
    if (contractRevision < AIDEN_REMOTE_BOT_HANDOFFS_CONTRACT_REVISION) {
      throw new Error(
        `Bot hand-off fixtures require contract revision ${AIDEN_REMOTE_BOT_HANDOFFS_CONTRACT_REVISION}.`,
      );
    }
    botHandoffs = parseBotHandoffsFixture(value.botHandoffs);
  }
  let botIssues: AidenRemoteBotIssuesFixture | undefined;
  if (value.botIssues !== undefined) {
    if (contractRevision < AIDEN_REMOTE_BOT_ISSUES_CONTRACT_REVISION) {
      throw new Error(
        `Bot issue fixtures require contract revision ${AIDEN_REMOTE_BOT_ISSUES_CONTRACT_REVISION}.`,
      );
    }
    botIssues = parseBotIssuesFixture(value.botIssues);
  }
  let scheduleCards: AidenRemoteScheduleCardsFixture | undefined;
  if (value.scheduleCards !== undefined) {
    if (contractRevision < AIDEN_REMOTE_SCHEDULE_CARDS_CONTRACT_REVISION) {
      throw new Error(
        `Schedule card fixtures require contract revision ${AIDEN_REMOTE_SCHEDULE_CARDS_CONTRACT_REVISION}.`,
      );
    }
    scheduleCards = parseScheduleCardsFixture(value.scheduleCards);
  }
  let botImages: AidenRemoteBotImagesFixture | undefined;
  if (value.botImages !== undefined) {
    if (contractRevision < AIDEN_REMOTE_BOT_IMAGES_CONTRACT_REVISION) {
      throw new Error(
        `Bot image fixtures require contract revision ${AIDEN_REMOTE_BOT_IMAGES_CONTRACT_REVISION}.`,
      );
    }
    botImages = parseBotImagesFixture(value.botImages);
  }
  let browserRecordings: AidenRemoteBrowserRecordingsFixture | undefined;
  if (value.browserRecordings !== undefined) {
    if (contractRevision < AIDEN_REMOTE_BROWSER_RECORDINGS_CONTRACT_REVISION) {
      throw new Error(
        `Browser recording fixtures require contract revision ${AIDEN_REMOTE_BROWSER_RECORDINGS_CONTRACT_REVISION}.`,
      );
    }
    browserRecordings = parseBrowserRecordingsFixture(value.browserRecordings);
  }
  let spending: AidenRemoteSpendingFixture | undefined;
  if (value.spending !== undefined) {
    if (contractRevision < AIDEN_REMOTE_SPENDING_LIMITS_CONTRACT_REVISION) {
      throw new Error(
        `Spending fixtures require contract revision ${AIDEN_REMOTE_SPENDING_LIMITS_CONTRACT_REVISION}.`,
      );
    }
    spending = parseSpendingFixture(value.spending);
  }
  let backgroundJobs: AidenRemoteBackgroundJobsFixture | undefined;
  if (value.backgroundJobs !== undefined) {
    if (contractRevision < AIDEN_REMOTE_BACKGROUND_JOBS_CONTRACT_REVISION) {
      throw new Error(
        `Background job fixtures require contract revision ${AIDEN_REMOTE_BACKGROUND_JOBS_CONTRACT_REVISION}.`,
      );
    }
    backgroundJobs = parseBackgroundJobsFixture(value.backgroundJobs);
  }
  let rawUploads: AidenRemoteRawUploadsFixture | undefined;
  if (value.rawUploads !== undefined) {
    if (contractRevision < AIDEN_REMOTE_RAW_UPLOADS_CONTRACT_REVISION) {
      throw new Error(
        `Raw upload fixtures require contract revision ${AIDEN_REMOTE_RAW_UPLOADS_CONTRACT_REVISION}.`,
      );
    }
    rawUploads = parseRawUploadsFixture(value.rawUploads);
  }
  let chatNewWorktree: AidenRemoteChatNewWorktreeFixture | undefined;
  if (value.chatNewWorktree !== undefined) {
    if (contractRevision < AIDEN_REMOTE_NEW_WORKTREE_CONTRACT_REVISION) {
      throw new Error(
        `New worktree fixtures require contract revision ${AIDEN_REMOTE_NEW_WORKTREE_CONTRACT_REVISION}.`,
      );
    }
    chatNewWorktree = parseChatNewWorktreeFixture(value.chatNewWorktree);
  }
  let continueInNewChat: AidenRemoteContinueInNewChatFixture | undefined;
  if (value.continueInNewChat !== undefined) {
    if (contractRevision < AIDEN_REMOTE_CONTINUE_IN_NEW_CHAT_CONTRACT_REVISION) {
      throw new Error(
        `Continue in a new chat fixtures require contract revision ${AIDEN_REMOTE_CONTINUE_IN_NEW_CHAT_CONTRACT_REVISION}.`,
      );
    }
    continueInNewChat = parseContinueInNewChatFixture(value.continueInNewChat);
  }
  let streamRecovery: AidenRemoteStreamRecoveryFixture | undefined;
  if (value.streamRecovery !== undefined) {
    if (contractRevision < AIDEN_REMOTE_STREAM_SNAPSHOT_REASONS_CONTRACT_REVISION) {
      throw new Error(
        `Stream recovery fixtures require contract revision ${AIDEN_REMOTE_STREAM_SNAPSHOT_REASONS_CONTRACT_REVISION}.`,
      );
    }
    streamRecovery = parseStreamRecoveryFixture(value.streamRecovery);
  }
  let agentSlider: AidenRemoteAgentSliderFixture | undefined;
  if (value.agentSlider !== undefined) {
    if (contractRevision < AIDEN_REMOTE_AGENT_SLIDER_CONTRACT_REVISION) {
      throw new Error(
        `Agent Slider fixtures require contract revision ${AIDEN_REMOTE_AGENT_SLIDER_CONTRACT_REVISION}.`,
      );
    }
    agentSlider = parseAgentSliderFixture(value.agentSlider);
  }
  let phoneDirection: AidenRemotePhoneDirectionFixture | undefined;
  if (value.phoneDirection !== undefined) {
    if (contractRevision < AIDEN_REMOTE_PHONE_DIRECTION_CONTRACT_REVISION) {
      throw new Error(
        `Phone direction fixtures require contract revision ${AIDEN_REMOTE_PHONE_DIRECTION_CONTRACT_REVISION}.`,
      );
    }
    phoneDirection = parseAidenRemotePhoneDirectionFixture(value.phoneDirection);
  }
  let liveVoice: AidenRemoteLiveVoiceFixture | undefined;
  if (value.liveVoice !== undefined) {
    if (contractRevision < AIDEN_REMOTE_LIVE_VOICE_CONTRACT_REVISION) {
      throw new Error(
        `Live voice fixtures require contract revision ${AIDEN_REMOTE_LIVE_VOICE_CONTRACT_REVISION}.`,
      );
    }
    liveVoice = parseLiveVoiceFixture(value.liveVoice);
  }
  let agentWorktrees: AidenRemoteAgentWorktreesFixture | undefined;
  if (value.agentWorktrees !== undefined) {
    if (contractRevision < AIDEN_REMOTE_AGENT_WORKTREES_CONTRACT_REVISION) {
      throw new Error(
        `Agent worktree fixtures require contract revision ${AIDEN_REMOTE_AGENT_WORKTREES_CONTRACT_REVISION}.`,
      );
    }
    agentWorktrees = parseAgentWorktreesFixture(value.agentWorktrees);
  }
  let agentBackground: AidenRemoteAgentBackgroundFixture | undefined;
  if (value.agentBackground !== undefined) {
    if (contractRevision < AIDEN_REMOTE_AGENT_BACKGROUND_CONTRACT_REVISION) {
      throw new Error(
        `Agent background fixtures require contract revision ${AIDEN_REMOTE_AGENT_BACKGROUND_CONTRACT_REVISION}.`,
      );
    }
    agentBackground = parseAgentBackgroundFixture(value.agentBackground);
  }
  let agentControl: AidenRemoteAgentControlFixture | undefined;
  if (value.agentControl !== undefined) {
    if (contractRevision < AIDEN_REMOTE_AGENT_CONTROL_CONTRACT_REVISION) {
      throw new Error(
        `Agent control fixtures require contract revision ${AIDEN_REMOTE_AGENT_CONTROL_CONTRACT_REVISION}.`,
      );
    }
    agentControl = parseAgentControlFixture(value.agentControl);
  }
  let agentQuestions: AidenRemoteAgentQuestionsFixture | undefined;
  if (value.agentQuestions !== undefined) {
    if (contractRevision < AIDEN_REMOTE_AGENT_QUESTIONS_CONTRACT_REVISION) {
      throw new Error(
        `Agent questions fixtures require contract revision ${AIDEN_REMOTE_AGENT_QUESTIONS_CONTRACT_REVISION}.`,
      );
    }
    agentQuestions = parseAgentQuestionsFixture(value.agentQuestions);
  }
  let agentAcceptance: AidenRemoteAgentAcceptanceFixture | undefined;
  if (value.agentAcceptance !== undefined) {
    if (contractRevision < AIDEN_REMOTE_AGENT_ACCEPTANCE_CONTRACT_REVISION) {
      throw new Error(
        `Agent acceptance fixtures require contract revision ${AIDEN_REMOTE_AGENT_ACCEPTANCE_CONTRACT_REVISION}.`,
      );
    }
    agentAcceptance = parseAgentAcceptanceFixture(value.agentAcceptance);
  }
  let agentCustom: AidenRemoteAgentCustomFixture | undefined;
  if (value.agentCustom !== undefined) {
    if (contractRevision < AIDEN_REMOTE_AGENT_CUSTOM_CONTRACT_REVISION) {
      throw new Error(
        `Agent custom fixtures require contract revision ${AIDEN_REMOTE_AGENT_CUSTOM_CONTRACT_REVISION}.`,
      );
    }
    agentCustom = parseAgentCustomFixture(value.agentCustom);
  }
  let agentUsage: AidenRemoteAgentUsageFixture | undefined;
  if (value.agentUsage !== undefined) {
    if (contractRevision < AIDEN_REMOTE_AGENT_USAGE_CONTRACT_REVISION) {
      throw new Error(
        `Agent usage fixtures require contract revision ${AIDEN_REMOTE_AGENT_USAGE_CONTRACT_REVISION}.`,
      );
    }
    agentUsage = parseAgentUsageFixture(value.agentUsage);
  }
  let agentWatchdog: AidenRemoteAgentWatchdogFixture | undefined;
  if (value.agentWatchdog !== undefined) {
    if (contractRevision < AIDEN_REMOTE_AGENT_WATCHDOG_CONTRACT_REVISION) {
      throw new Error(
        `Agent watchdog fixtures require contract revision ${AIDEN_REMOTE_AGENT_WATCHDOG_CONTRACT_REVISION}.`,
      );
    }
    agentWatchdog = parseAgentWatchdogFixture(value.agentWatchdog);
  }
  let agentWorkflows: AidenRemoteAgentWorkflowsFixture | undefined;
  if (value.agentWorkflows !== undefined) {
    if (contractRevision < AIDEN_REMOTE_AGENT_WORKFLOWS_CONTRACT_REVISION) {
      throw new Error(
        `Agent workflows fixtures require contract revision ${AIDEN_REMOTE_AGENT_WORKFLOWS_CONTRACT_REVISION}.`,
      );
    }
    agentWorkflows = parseAgentWorkflowsFixture(value.agentWorkflows);
  }
  let agentWorkflowResume: AidenRemoteAgentWorkflowResumeFixture | undefined;
  if (value.agentWorkflowResume !== undefined) {
    if (contractRevision < AIDEN_REMOTE_AGENT_WORKFLOW_RESUME_CONTRACT_REVISION) {
      throw new Error(
        `Agent workflow resume fixtures require contract revision ${AIDEN_REMOTE_AGENT_WORKFLOW_RESUME_CONTRACT_REVISION}.`,
      );
    }
    agentWorkflowResume = parseAgentWorkflowResumeFixture(value.agentWorkflowResume);
  }
  let seamlessSync: AidenRemoteSeamlessSyncFixture | undefined;
  if (value.seamlessSync !== undefined) {
    if (contractRevision < AIDEN_REMOTE_SEAMLESS_SYNC_CONTRACT_REVISION) {
      throw new Error(
        `Seamless sync fixtures require contract revision ${AIDEN_REMOTE_SEAMLESS_SYNC_CONTRACT_REVISION}.`,
      );
    }
    seamlessSync = parseAidenRemoteSeamlessSyncFixture(value.seamlessSync);
  }
  let voiceInput: AidenRemoteVoiceInputFixture | undefined;
  if (value.voiceInput !== undefined) {
    if (contractRevision < AIDEN_REMOTE_VOICE_INPUT_CONTRACT_REVISION) {
      throw new Error(
        `Voice input fixtures require contract revision ${AIDEN_REMOTE_VOICE_INPUT_CONTRACT_REVISION}.`,
      );
    }
    voiceInput = parseVoiceInputFixture(value.voiceInput);
  }
  let stoppedSteps: AidenRemoteStoppedStepsFixture | undefined;
  if (value.stoppedSteps !== undefined) {
    if (contractRevision < AIDEN_REMOTE_STOPPED_BY_USER_CONTRACT_REVISION) {
      throw new Error(
        `Stopped step fixtures require contract revision ${AIDEN_REMOTE_STOPPED_BY_USER_CONTRACT_REVISION}.`,
      );
    }
    stoppedSteps = parseStoppedStepsFixture(value.stoppedSteps);
  }
  let backgroundJobsChatSettled: AidenRemoteBackgroundJobsChatSettledFixture | undefined;
  if (value.backgroundJobsChatSettled !== undefined) {
    if (contractRevision < AIDEN_REMOTE_BACKGROUND_JOBS_CHAT_SETTLED_CONTRACT_REVISION) {
      throw new Error(
        `Chat-settled background job fixtures require contract revision ${AIDEN_REMOTE_BACKGROUND_JOBS_CHAT_SETTLED_CONTRACT_REVISION}.`,
      );
    }
    backgroundJobsChatSettled = parseBackgroundJobsChatSettledFixture(
      value.backgroundJobsChatSettled,
    );
  }
  let botAllowed: AidenRemoteBotAllowedFixture | undefined;
  if (value.botAllowed !== undefined) {
    if (contractRevision < AIDEN_REMOTE_BOT_ALLOWED_CONTRACT_REVISION)
      throw new Error("Bot allowed fixtures require revision 57.");
    botAllowed = parseBotAllowedFixture(value.botAllowed);
  }
  let botPlans: AidenRemoteBotPlansFixture | undefined;
  if (value.botPlans !== undefined) {
    if (contractRevision < AIDEN_REMOTE_BOT_PLANS_CONTRACT_REVISION)
      throw new Error("Bot plan fixtures require revision 56.");
    botPlans = parseBotPlansFixture(value.botPlans);
  }
  let botAccessRequests: AidenRemoteBotAccessRequestsFixture | undefined;
  if (value.botAccessRequests !== undefined) {
    if (contractRevision < AIDEN_REMOTE_BOT_ACCESS_REQUESTS_CONTRACT_REVISION)
      throw new Error("Bot access fixtures require revision 55.");
    botAccessRequests = parseBotAccessRequestsFixture(value.botAccessRequests);
  }
  if (value.peerRouteAdvertisement !== undefined) {
    if (contractRevision < 31 || !isRecord(value.peerRouteAdvertisement))
      throw new Error("Peer routes require contract revision 31.");
    const advertisement = value.peerRouteAdvertisement;
    if (
      advertisement.feature !== "peer-routes-v1" ||
      !Array.isArray(advertisement.routes) ||
      advertisement.routes.length > 2
    )
      throw new Error("Invalid peer route advertisement.");
    for (const route of advertisement.routes) {
      if (!isRecord(route)) throw new Error("Invalid peer route.");
      const endpoint = requiredString(route, "endpoint");
      assertAidenRemoteEndpoint(endpoint);
      if (
        !new URL(endpoint).hostname.endsWith(".ts.net") ||
        !/^sha256\/[A-Za-z0-9+/]{43}=$/u.test(requiredString(route, "serverSpkiSha256"))
      )
        throw new Error("Invalid synthetic peer route trust.");
    }
  }
  assertNoForbiddenWireKeys(value);
  return {
    ...value,
    contractRevision,
    ...(value.botMessagingDetail === undefined
      ? {}
      : { botMessagingDetail: parseAidenRemoteBotDetail(value.botMessagingDetail) }),
    ...(value.botMessagingPatch === undefined
      ? {}
      : {
          botMessagingPatch: parseAidenRemoteBotIdentityPatchRequest(value.botMessagingPatch, {
            allowBotMessaging: true,
          }),
        }),
    ...(value.botMessagingSettings === undefined
      ? {}
      : { botMessagingSettings: parseAidenRemoteBotMessagingSettings(value.botMessagingSettings) }),
    ...(value.botMessageNotification === undefined
      ? {}
      : {
          botMessageNotification: parseAidenRemoteBotRoutineNotificationList({
            notifications: [value.botMessageNotification],
            now: botRoutineNotifications.now,
          }).notifications[0]!,
        }),
    protocolVersion: AIDEN_REMOTE_PROTOCOL_VERSION,
    generated: false,
    notice: fixtureNotice,
    capabilities,
    health: { ok: true, protocolVersion: AIDEN_REMOTE_PROTOCOL_VERSION },
    pairingBootstrap: pairingBootstrap as unknown as AidenRemoteContractFixture["pairingBootstrap"],
    pairingExchange: {
      ...(pairingExchange as unknown as AidenRemoteContractFixture["pairingExchange"]),
      capabilities: exchangeCapabilities,
    },
    server: {
      ...(server as unknown as AidenRemoteContractFixture["server"]),
      capabilities: deviceCapabilities,
      serverCapabilities,
      features: serverFeatures,
      ...(serverHost ? { host: serverHost } : {}),
    },
    chatSummaries,
    workspaces: value.workspaces,
    browser: value.browser,
    chat,
    turnStart: value.turnStart,
    streamStatus: value.streamStatus,
    streamApproval: value.streamApproval,
    streamInput,
    question,
    chatSkills,
    fileIndex: value.fileIndex,
    fileDocument: value.fileDocument,
    git: value.git,
    scheduledTask: value.scheduledTask,
    scheduleSettings: value.scheduleSettings,
    scheduleRunAccepted: value.scheduleRunAccepted,
    scheduleRun: value.scheduleRun,
    scheduleRunNotification: value.scheduleRunNotification,
    speechStatus: value.speechStatus,
    speechTranscription: value.speechTranscription,
    botSummary,
    botList,
    botDetail,
    botAvatar,
    botCreate,
    botIdentity,
    botConversation,
    botConversations,
    botConversationQuery,
    botChatCreate,
    botCapabilityCatalog,
    botPolicy,
    botPolicyUpdate,
    botSession,
    botSessionNeedsModel,
    botSessionEvents,
    botSessionSend,
    botSessionResume,
    botSessionDismiss,
    botSessionQuestionAnswer,
    botRoutines,
    botRoutineCreate,
    botRoutineUpdate,
    botConnectionRequest,
    botPresets,
    botPresetCreate,
    botMemory,
    botMemoryEdit,
    botRoutineProposalRespond,
    botRoutineSuggestions,
    botRoutineNotifications,
    botSessionCards,
    botAvatarUpload,
    botAvatarMetadata,
    taskProgress,
    agentRoster,
    agentInterrupt,
    deviceCapabilitiesUpdate,
    chatProgressEvents,
    legacyNonNegotiating,
    events,
    error,
    ...revision19,
    ...(botActivity ? { botActivity } : {}),
    ...(botAttachments ? { botAttachments } : {}),
    ...(botHandoffs ? { botHandoffs } : {}),
    ...(botAccessRequests ? { botAccessRequests } : {}),
    ...(botPlans ? { botPlans } : {}),
    ...(botAllowed ? { botAllowed } : {}),
    ...(botIssues ? { botIssues } : {}),
    ...(scheduleCards ? { scheduleCards } : {}),
    ...(botImages ? { botImages } : {}),
    ...(browserRecordings ? { browserRecordings } : {}),
    ...(spending ? { spending } : {}),
    ...(backgroundJobs ? { backgroundJobs } : {}),
    ...(rawUploads ? { rawUploads } : {}),
    ...(chatNewWorktree ? { chatNewWorktree } : {}),
    ...(voiceInput ? { voiceInput } : {}),
    ...(stoppedSteps ? { stoppedSteps } : {}),
    ...(backgroundJobsChatSettled ? { backgroundJobsChatSettled } : {}),
    ...(continueInNewChat ? { continueInNewChat } : {}),
    ...(streamRecovery ? { streamRecovery } : {}),
    ...(agentSlider ? { agentSlider } : {}),
    ...(phoneDirection ? { phoneDirection } : {}),
    ...(liveVoice ? { liveVoice } : {}),
    ...(agentWorktrees ? { agentWorktrees } : {}),
    ...(agentBackground ? { agentBackground } : {}),
    ...(agentControl ? { agentControl } : {}),
    ...(agentQuestions ? { agentQuestions } : {}),
    ...(agentAcceptance ? { agentAcceptance } : {}),
    ...(agentCustom ? { agentCustom } : {}),
    ...(agentUsage ? { agentUsage } : {}),
    ...(agentWatchdog ? { agentWatchdog } : {}),
    ...(agentWorkflows ? { agentWorkflows } : {}),
    ...(agentWorkflowResume ? { agentWorkflowResume } : {}),
    ...(seamlessSync ? { seamlessSync } : {}),
  };
}

export interface AidenRemoteLiveVoiceFixture {
  capability: (typeof AIDEN_REMOTE_LIVE_VOICE_CAPABILITIES)[number];
  status: AidenRemoteLiveVoiceStatus;
  statusUnavailable: AidenRemoteLiveVoiceStatus;
  start: AidenRemoteLiveVoiceStartResponse;
  events: AidenRemoteLiveVoiceEvent[];
}

function parseLiveVoiceFixture(value: unknown): AidenRemoteLiveVoiceFixture {
  const section = requiredFixtureRecord(value, "Live voice fixture", [
    "capability",
    "status",
    "statusUnavailable",
    "start",
    "events",
  ]);
  if (section.capability !== AIDEN_REMOTE_LIVE_VOICE_CAPABILITIES[0])
    throw new Error("Live voice fixture must name live:voice.");
  const status = parseAidenRemoteLiveVoiceStatus(section.status);
  const statusUnavailable = parseAidenRemoteLiveVoiceStatus(section.statusUnavailable);
  if (!status.available || statusUnavailable.available)
    throw new Error("Live voice fixture needs one available and one unavailable status.");
  if (!Array.isArray(section.events) || section.events.length === 0)
    throw new Error("Live voice fixture events must be a list.");
  const events = section.events.map((event) => parseAidenRemoteLiveVoiceEvent(event));
  if (events[0]?.type !== "ready" || events[events.length - 1]?.type !== "ended")
    throw new Error("Live voice fixture events run from ready to ended.");
  return {
    capability: AIDEN_REMOTE_LIVE_VOICE_CAPABILITIES[0],
    status,
    statusUnavailable,
    start: parseAidenRemoteLiveVoiceStartResponse(section.start),
    events,
  };
}

export type AidenRemoteAgentSliderAvailability =
  | "ready"
  | "unassigned"
  | "provider-missing"
  | "not-signed-in"
  | "model-missing"
  | "hidden"
  | "computer-only";

const AIDEN_REMOTE_AGENT_SLIDER_AVAILABILITIES = [
  "ready",
  "unassigned",
  "provider-missing",
  "not-signed-in",
  "model-missing",
  "hidden",
  "computer-only",
] as const satisfies readonly AidenRemoteAgentSliderAvailability[];

const AIDEN_REMOTE_AGENT_SLIDER_STOP_ID = /^[A-Za-z0-9_-]{1,64}$/u;

export interface AidenRemoteAgentSliderStop {
  id: string;
  label: string;
  providerId?: string;
  modelId?: string;
  providerLabel?: string;
  modelLabel?: string;
  thinkingLevel?: GenerationThinkingLevel;
  availability: AidenRemoteAgentSliderAvailability;
}

export interface AidenRemoteAgentSlider {
  stops: AidenRemoteAgentSliderStop[];
  homeStopId: string;
}

/**
 * Revision 70: the `agentSlider` of `GET /models`, as a host sends it. Strict:
 * 3 to 7 stops with unique ids, a home naming one of them, and provider and
 * model ids together and a level only on a `ready` stop. Labels name what a
 * stop is set to in words: never on an `unassigned` or `computer-only` stop,
 * no provider label when the provider is missing, and a model label only on
 * a ready, not-signed-in or hidden stop. Phones decode more tolerantly: an
 * unknown availability or level only makes that stop unavailable.
 */
export function parseAidenRemoteAgentSlider(
  value: unknown,
  label = "Agent Slider",
): AidenRemoteAgentSlider {
  const record = requiredFixtureRecord(value, label, ["stops", "homeStopId"]);
  if (
    !Array.isArray(record.stops) ||
    record.stops.length < AGENT_SLIDER_MIN_STOPS ||
    record.stops.length > AGENT_SLIDER_MAX_STOPS
  ) {
    throw new Error(
      `${label} must hold ${AGENT_SLIDER_MIN_STOPS} to ${AGENT_SLIDER_MAX_STOPS} stops.`,
    );
  }
  const ids = new Set<string>();
  const stops = record.stops.map((entry, index): AidenRemoteAgentSliderStop => {
    const stopLabel = `${label} stop ${index}`;
    const stop = requiredFixtureRecord(
      entry,
      stopLabel,
      ["id", "label", "availability"],
      ["providerId", "modelId", "providerLabel", "modelLabel", "thinkingLevel"],
    );
    if (
      typeof stop.id !== "string" ||
      !AIDEN_REMOTE_AGENT_SLIDER_STOP_ID.test(stop.id) ||
      ids.has(stop.id)
    ) {
      throw new Error(`${stopLabel} id is invalid or repeated.`);
    }
    ids.add(stop.id);
    if (
      typeof stop.label !== "string" ||
      stop.label.trim() !== stop.label ||
      agentSliderLabelProblem(stop.label)
    ) {
      throw new Error(
        `${stopLabel} label must be 1 to ${AGENT_SLIDER_LABEL_MAX} characters without controls.`,
      );
    }
    const hasProviderId = hasOwn(stop, "providerId");
    const hasModelId = hasOwn(stop, "modelId");
    if (hasProviderId !== hasModelId) {
      throw new Error(`${stopLabel} providerId and modelId must be supplied together.`);
    }
    const availability = enumMember(
      stop.availability,
      AIDEN_REMOTE_AGENT_SLIDER_AVAILABILITIES,
      `${stopLabel} availability`,
    );
    if (hasModelId !== (availability === "ready")) {
      throw new Error(`${stopLabel} names its provider and model exactly when it is ready.`);
    }
    if (hasOwn(stop, "thinkingLevel") && availability !== "ready") {
      throw new Error(`${stopLabel} thinkingLevel goes only with a ready stop.`);
    }
    const unnamed = availability === "unassigned" || availability === "computer-only";
    if (hasOwn(stop, "providerLabel") && (unnamed || availability === "provider-missing")) {
      throw new Error(`${stopLabel} providerLabel names only a configured provider.`);
    }
    if (
      hasOwn(stop, "modelLabel") &&
      !["ready", "not-signed-in", "hidden"].includes(availability)
    ) {
      throw new Error(`${stopLabel} modelLabel names only a ready, not-signed-in or hidden model.`);
    }
    return {
      id: stop.id,
      label: stop.label,
      ...(hasProviderId
        ? {
            providerId: boundedText(stop.providerId, `${stopLabel} providerId`, 256),
            modelId: boundedText(stop.modelId, `${stopLabel} modelId`, 512),
          }
        : {}),
      ...(hasOwn(stop, "providerLabel")
        ? { providerLabel: boundedText(stop.providerLabel, `${stopLabel} providerLabel`, 256) }
        : {}),
      ...(hasOwn(stop, "modelLabel")
        ? { modelLabel: boundedText(stop.modelLabel, `${stopLabel} modelLabel`, 256) }
        : {}),
      ...(hasOwn(stop, "thinkingLevel")
        ? {
            thinkingLevel: enumMember(
              stop.thinkingLevel,
              GENERATION_THINKING_LEVELS,
              `${stopLabel} thinkingLevel`,
            ),
          }
        : {}),
      availability,
    };
  });
  if (typeof record.homeStopId !== "string" || !ids.has(record.homeStopId)) {
    throw new Error(`${label} homeStopId must name one of its stops.`);
  }
  return { stops, homeStopId: record.homeStopId };
}

export interface AidenRemoteAgentSliderFixture {
  capability: (typeof AIDEN_REMOTE_AGENT_SLIDER_CAPABILITIES)[number];
  /** A `GET /models` body carrying the slider. */
  models: {
    providers: unknown[];
    defaults: Record<string, string>;
    agentSlider: AidenRemoteAgentSlider;
  };
  /**
   * The `POST /chats/{chatId}/turns` body a ready stop sends: exactly its
   * provider, model and level, with `saveSelection` so the host keeps it.
   */
  turnRequest: {
    text: string;
    providerId: string;
    modelId: string;
    thinkingLevel?: GenerationThinkingLevel;
    saveSelection: true;
  };
  /** The chat afterwards: the stop's selection saved as the chat's own. */
  chat: AidenRemoteChatProjection;
}

function parseAgentSliderFixture(value: unknown): AidenRemoteAgentSliderFixture {
  const section = requiredFixtureRecord(value, "Agent Slider fixture", [
    "capability",
    "models",
    "turnRequest",
    "chat",
  ]);
  if (section.capability !== AIDEN_REMOTE_AGENT_SLIDER_CAPABILITIES[0]) {
    throw new Error("Agent Slider fixture must name chat:agent-slider.");
  }
  const models = requiredFixtureRecord(section.models, "Agent Slider models", [
    "providers",
    "defaults",
    "agentSlider",
  ]);
  if (!Array.isArray(models.providers) || !isRecord(models.defaults)) {
    throw new Error("Agent Slider models must carry providers and defaults.");
  }
  const agentSlider = parseAidenRemoteAgentSlider(
    models.agentSlider,
    "Agent Slider models agentSlider",
  );
  const turn = requiredFixtureRecord(
    section.turnRequest,
    "Agent Slider turnRequest",
    ["text", "providerId", "modelId", "saveSelection"],
    ["thinkingLevel"],
  );
  if (turn.saveSelection !== true)
    throw new Error("Agent Slider turnRequest saves its stop with saveSelection true.");
  const chat = parseAidenRemoteChatProjection(section.chat, "Agent Slider chat");
  const sent = agentSlider.stops.find(
    (stop) =>
      stop.availability === "ready" &&
      stop.providerId === turn.providerId &&
      stop.modelId === turn.modelId &&
      stop.thinkingLevel === turn.thinkingLevel,
  );
  if (!sent)
    throw new Error("Agent Slider turnRequest must send exactly a ready stop's selection.");
  if (
    chat.providerId !== sent.providerId ||
    chat.modelId !== sent.modelId ||
    chat.thinkingLevel !== sent.thinkingLevel
  ) {
    throw new Error("Agent Slider chat must carry the sent stop's selection.");
  }
  return {
    capability: AIDEN_REMOTE_AGENT_SLIDER_CAPABILITIES[0],
    models: models as AidenRemoteAgentSliderFixture["models"],
    turnRequest: turn as AidenRemoteAgentSliderFixture["turnRequest"],
    chat,
  };
}

export interface AidenRemoteAgentWorktreesFixture {
  capability: (typeof AIDEN_REMOTE_AGENT_WORKTREES_CAPABILITIES)[number];
  agentRoster: AidenRemoteChatAgentRoster;
}

function parseAgentWorktreesFixture(value: unknown): AidenRemoteAgentWorktreesFixture {
  const section = requiredFixtureRecord(value, "Agent worktrees fixture", [
    "capability",
    "agentRoster",
  ]);
  if (section.capability !== AIDEN_REMOTE_AGENT_WORKTREES_CAPABILITIES[0]) {
    throw new Error("Agent worktrees fixture must name agents:worktrees.");
  }
  const agentRoster = parseAidenRemoteChatAgentRoster(
    section.agentRoster,
    "Agent worktrees fixture roster",
  );
  if (
    agentRoster.availability !== "ready" ||
    !agentRoster.agents.some((agent) => agent.worktree !== undefined)
  ) {
    throw new Error("Agent worktrees fixture must include at least one agent worktree summary.");
  }
  return {
    capability: AIDEN_REMOTE_AGENT_WORKTREES_CAPABILITIES[0],
    agentRoster,
  };
}

export interface AidenRemoteAgentBackgroundFixture {
  capability: (typeof AIDEN_REMOTE_AGENT_BACKGROUND_CAPABILITIES)[number];
  agentRoster: AidenRemoteChatAgentRoster;
}

function parseAgentBackgroundFixture(value: unknown): AidenRemoteAgentBackgroundFixture {
  const section = requiredFixtureRecord(value, "Agent background fixture", [
    "capability",
    "agentRoster",
  ]);
  if (section.capability !== AIDEN_REMOTE_AGENT_BACKGROUND_CAPABILITIES[0]) {
    throw new Error("Agent background fixture must name agents:background-v1.");
  }
  const agentRoster = parseAidenRemoteChatAgentRoster(
    section.agentRoster,
    "Agent background fixture roster",
  );
  if (
    agentRoster.availability !== "ready" ||
    !agentRoster.agents.some((agent) => agent.execution === "background")
  ) {
    throw new Error("Agent background fixture must include at least one background agent.");
  }
  return {
    capability: AIDEN_REMOTE_AGENT_BACKGROUND_CAPABILITIES[0],
    agentRoster,
  };
}

export interface AidenRemoteAgentSteerRequest {
  instruction: string;
}

export interface AidenRemoteAgentDiscardWorktreeRequest {
  confirmed: true;
}

export function parseAidenRemoteAgentSteerRequest(
  value: unknown,
  label = "Agent steer request",
): AidenRemoteAgentSteerRequest {
  if (!isRecord(value)) throw new Error(`${label} must be an object.`);
  for (const key of Object.keys(value)) {
    if (AIDEN_REMOTE_FORBIDDEN_WIRE_KEYS.has(key)) {
      throw new Error(`${label} contains a forbidden wire field.`);
    }
  }
  assertExactKeys(value, ["instruction"], label);
  const instruction = value.instruction;
  if (
    typeof instruction !== "string" ||
    instruction.length > AIDEN_REMOTE_AGENT_STEER_MAX_CHARS ||
    instruction.includes("\0")
  ) {
    throw new Error(
      `${label} instruction must be 1..${AIDEN_REMOTE_AGENT_STEER_MAX_CHARS} non-empty characters.`,
    );
  }
  const normalized = normalizeSubagentModelText(instruction);
  if (
    normalized.trim().length === 0 ||
    sanitizeSubagentSnapshotText(normalized).trim().length === 0 ||
    normalized.length > AIDEN_REMOTE_AGENT_STEER_MAX_CHARS
  ) {
    throw new Error(
      `${label} instruction must be 1..${AIDEN_REMOTE_AGENT_STEER_MAX_CHARS} non-empty characters.`,
    );
  }
  return { instruction: normalized };
}

export function parseAidenRemoteAgentDiscardWorktreeRequest(
  value: unknown,
  label = "Agent discard worktree request",
): AidenRemoteAgentDiscardWorktreeRequest {
  if (!isRecord(value)) throw new Error(`${label} must be an object.`);
  for (const key of Object.keys(value)) {
    if (AIDEN_REMOTE_FORBIDDEN_WIRE_KEYS.has(key)) {
      throw new Error(`${label} contains a forbidden wire field.`);
    }
  }
  assertExactKeys(value, ["confirmed"], label);
  if (value.confirmed !== true) {
    throw new Error(`${label} requires confirmed: true.`);
  }
  return { confirmed: true };
}

export interface AidenRemoteAgentControlFixture {
  capability: (typeof AIDEN_REMOTE_AGENT_CONTROL_CAPABILITIES)[number];
  steerRequest: AidenRemoteAgentSteerRequest;
  discardWorktreeRequest: AidenRemoteAgentDiscardWorktreeRequest;
  agentRoster: AidenRemoteChatAgentRoster;
}

function parseAgentControlFixture(value: unknown): AidenRemoteAgentControlFixture {
  const section = requiredFixtureRecord(value, "Agent control fixture", [
    "capability",
    "steerRequest",
    "discardWorktreeRequest",
    "agentRoster",
  ]);
  if (section.capability !== AIDEN_REMOTE_AGENT_CONTROL_CAPABILITIES[0]) {
    throw new Error("Agent control fixture must name agents:control-v1.");
  }
  const steerRequest = parseAidenRemoteAgentSteerRequest(
    section.steerRequest,
    "Agent control fixture steerRequest",
  );
  const discardWorktreeRequest = parseAidenRemoteAgentDiscardWorktreeRequest(
    section.discardWorktreeRequest,
    "Agent control fixture discardWorktreeRequest",
  );
  const agentRoster = parseAidenRemoteChatAgentRoster(
    section.agentRoster,
    "Agent control fixture roster",
  );
  if (agentRoster.availability !== "ready" || agentRoster.agents.length === 0) {
    throw new Error("Agent control fixture roster must be ready with at least one agent.");
  }
  return {
    capability: AIDEN_REMOTE_AGENT_CONTROL_CAPABILITIES[0],
    steerRequest,
    discardWorktreeRequest,
    agentRoster,
  };
}

export interface AidenRemoteAgentQuestionAnswerRequest {
  reply: string;
}

export function parseAidenRemoteAgentQuestionAnswerRequest(
  value: unknown,
  label = "Agent question answer request",
): AidenRemoteAgentQuestionAnswerRequest {
  if (!isRecord(value)) throw new Error(`${label} must be an object.`);
  for (const key of Object.keys(value)) {
    if (AIDEN_REMOTE_FORBIDDEN_WIRE_KEYS.has(key)) {
      throw new Error(`${label} contains a forbidden wire field.`);
    }
  }
  assertExactKeys(value, ["reply"], label);
  const reply = value.reply;
  if (
    typeof reply !== "string" ||
    reply.length > AIDEN_REMOTE_AGENT_QUESTION_REPLY_MAX_CHARS ||
    reply.includes("\0")
  ) {
    throw new Error(
      `${label} reply must be 1..${AIDEN_REMOTE_AGENT_QUESTION_REPLY_MAX_CHARS} non-empty characters.`,
    );
  }
  const normalized = normalizeSubagentModelText(reply);
  if (
    normalized.trim().length === 0 ||
    sanitizeSubagentSnapshotText(normalized).trim().length === 0 ||
    normalized.length > AIDEN_REMOTE_AGENT_QUESTION_REPLY_MAX_CHARS
  ) {
    throw new Error(
      `${label} reply must be 1..${AIDEN_REMOTE_AGENT_QUESTION_REPLY_MAX_CHARS} non-empty characters.`,
    );
  }
  return { reply: normalized };
}

export interface AidenRemoteAgentQuestionsFixture {
  capability: (typeof AIDEN_REMOTE_AGENT_QUESTIONS_CAPABILITIES)[number];
  answerRequest: AidenRemoteAgentQuestionAnswerRequest;
  agentRoster: AidenRemoteChatAgentRoster;
}

function parseAgentQuestionsFixture(value: unknown): AidenRemoteAgentQuestionsFixture {
  const section = requiredFixtureRecord(value, "Agent questions fixture", [
    "capability",
    "answerRequest",
    "agentRoster",
  ]);
  if (section.capability !== AIDEN_REMOTE_AGENT_QUESTIONS_CAPABILITIES[0]) {
    throw new Error("Agent questions fixture must name agents:questions-v1.");
  }
  const answerRequest = parseAidenRemoteAgentQuestionAnswerRequest(
    section.answerRequest,
    "Agent questions fixture answerRequest",
  );
  const agentRoster = parseAidenRemoteChatAgentRoster(
    section.agentRoster,
    "Agent questions fixture roster",
  );
  if (
    agentRoster.availability !== "ready" ||
    !agentRoster.agents.some((agent) => agent.pendingQuestion !== undefined)
  ) {
    throw new Error(
      "Agent questions fixture roster must be ready with at least one agent carrying pendingQuestion.",
    );
  }
  return {
    capability: AIDEN_REMOTE_AGENT_QUESTIONS_CAPABILITIES[0],
    answerRequest,
    agentRoster,
  };
}

export interface AidenRemoteAgentAcceptanceFixture {
  capability: (typeof AIDEN_REMOTE_AGENT_ACCEPTANCE_CAPABILITIES)[number];
  agentRoster: AidenRemoteChatAgentRoster;
}

function parseAgentAcceptanceFixture(value: unknown): AidenRemoteAgentAcceptanceFixture {
  const section = requiredFixtureRecord(value, "Agent acceptance fixture", [
    "capability",
    "agentRoster",
  ]);
  if (section.capability !== AIDEN_REMOTE_AGENT_ACCEPTANCE_CAPABILITIES[0]) {
    throw new Error("Agent acceptance fixture must name agents:acceptance-v1.");
  }
  const agentRoster = parseAidenRemoteChatAgentRoster(
    section.agentRoster,
    "Agent acceptance fixture roster",
  );
  if (
    agentRoster.availability !== "ready" ||
    !agentRoster.agents.some(
      (agent) =>
        agent.acceptanceStatus !== undefined && agent.milestones?.includes("verifying") === true,
    )
  ) {
    throw new Error(
      "Agent acceptance fixture roster must be ready with at least one agent carrying acceptanceStatus and verifying milestone.",
    );
  }
  return {
    capability: AIDEN_REMOTE_AGENT_ACCEPTANCE_CAPABILITIES[0],
    agentRoster,
  };
}

export interface AidenRemoteAgentCustomFixture {
  capability: (typeof AIDEN_REMOTE_AGENT_CUSTOM_CAPABILITIES)[number];
  agentRoster: AidenRemoteChatAgentRoster;
}

function parseAgentCustomFixture(value: unknown): AidenRemoteAgentCustomFixture {
  const section = requiredFixtureRecord(value, "Agent custom fixture", [
    "capability",
    "agentRoster",
  ]);
  if (section.capability !== AIDEN_REMOTE_AGENT_CUSTOM_CAPABILITIES[0]) {
    throw new Error("Agent custom fixture must name agents:custom-v1.");
  }
  const agentRoster = parseAidenRemoteChatAgentRoster(
    section.agentRoster,
    "Agent custom fixture roster",
  );
  if (
    agentRoster.availability !== "ready" ||
    !agentRoster.agents.some((agent) => typeof agent.agentName === "string")
  ) {
    throw new Error(
      "Agent custom fixture roster must be ready with at least one agent carrying agentName.",
    );
  }
  return {
    capability: AIDEN_REMOTE_AGENT_CUSTOM_CAPABILITIES[0],
    agentRoster,
  };
}

export interface AidenRemoteAgentUsageFixture {
  capability: (typeof AIDEN_REMOTE_AGENT_USAGE_CAPABILITIES)[number];
  agentRoster: AidenRemoteChatAgentRoster;
}

function parseAgentUsageFixture(value: unknown): AidenRemoteAgentUsageFixture {
  const section = requiredFixtureRecord(value, "Agent usage fixture", [
    "capability",
    "agentRoster",
  ]);
  if (section.capability !== AIDEN_REMOTE_AGENT_USAGE_CAPABILITIES[0]) {
    throw new Error("Agent usage fixture must name agents:usage-v1.");
  }
  const agentRoster = parseAidenRemoteChatAgentRoster(
    section.agentRoster,
    "Agent usage fixture roster",
  );
  if (
    agentRoster.availability !== "ready" ||
    !agentRoster.agents.some(
      (agent) => agent.usage !== undefined && typeof agent.modelLabel === "string",
    )
  ) {
    throw new Error(
      "Agent usage fixture roster must be ready with at least one agent carrying modelLabel and usage.",
    );
  }
  return {
    capability: AIDEN_REMOTE_AGENT_USAGE_CAPABILITIES[0],
    agentRoster,
  };
}

export interface AidenRemoteAgentWatchdogFixture {
  capability: (typeof AIDEN_REMOTE_AGENT_WATCHDOG_CAPABILITIES)[number];
  agentRoster: AidenRemoteChatAgentRoster;
}

function parseAgentWatchdogFixture(value: unknown): AidenRemoteAgentWatchdogFixture {
  const section = requiredFixtureRecord(value, "Agent watchdog fixture", [
    "capability",
    "agentRoster",
  ]);
  if (section.capability !== AIDEN_REMOTE_AGENT_WATCHDOG_CAPABILITIES[0]) {
    throw new Error("Agent watchdog fixture must name agents:watchdog-v1.");
  }
  const agentRoster = parseAidenRemoteChatAgentRoster(
    section.agentRoster,
    "Agent watchdog fixture roster",
  );
  if (
    agentRoster.availability !== "ready" ||
    !agentRoster.agents.some((agent) => agent.watchdogStatus !== undefined)
  ) {
    throw new Error(
      "Agent watchdog fixture roster must be ready with at least one agent carrying watchdogStatus.",
    );
  }
  return {
    capability: AIDEN_REMOTE_AGENT_WATCHDOG_CAPABILITIES[0],
    agentRoster,
  };
}

export interface AidenRemoteAgentWorkflowsFixture {
  capability: (typeof AIDEN_REMOTE_AGENT_WORKFLOWS_CAPABILITIES)[number];
  agentRoster: AidenRemoteChatAgentRoster;
}

function parseAgentWorkflowsFixture(value: unknown): AidenRemoteAgentWorkflowsFixture {
  const section = requiredFixtureRecord(value, "Agent workflows fixture", [
    "capability",
    "agentRoster",
  ]);
  if (section.capability !== AIDEN_REMOTE_AGENT_WORKFLOWS_CAPABILITIES[0]) {
    throw new Error("Agent workflows fixture must name agents:workflows-v1.");
  }
  const agentRoster = parseAidenRemoteChatAgentRoster(
    section.agentRoster,
    "Agent workflows fixture roster",
  );
  if (
    agentRoster.availability !== "ready" ||
    !agentRoster.agents.some(
      (agent) =>
        agent.workflow !== undefined &&
        agent.milestones?.some(
          (milestone) =>
            milestone === "workflow_started" ||
            milestone === "stage_completed" ||
            milestone === "lane_blocked" ||
            milestone === "stage_skipped",
        ) === true,
    )
  ) {
    throw new Error(
      "Agent workflows fixture roster must be ready with at least one agent carrying workflow metadata and a workflow milestone.",
    );
  }
  return {
    capability: AIDEN_REMOTE_AGENT_WORKFLOWS_CAPABILITIES[0],
    agentRoster,
  };
}

export interface AidenRemoteAgentWorkflowResumeFixture {
  capability: (typeof AIDEN_REMOTE_AGENT_WORKFLOW_RESUME_CAPABILITIES)[number];
  agentRoster: AidenRemoteChatAgentRoster;
}

function parseAgentWorkflowResumeFixture(value: unknown): AidenRemoteAgentWorkflowResumeFixture {
  const section = requiredFixtureRecord(value, "Agent workflow resume fixture", [
    "capability",
    "agentRoster",
  ]);
  if (section.capability !== AIDEN_REMOTE_AGENT_WORKFLOW_RESUME_CAPABILITIES[0]) {
    throw new Error("Agent workflow resume fixture must name agents:workflow-resume-v1.");
  }
  const agentRoster = parseAidenRemoteChatAgentRoster(
    section.agentRoster,
    "Agent workflow resume fixture roster",
  );
  if (
    agentRoster.availability !== "ready" ||
    !agentRoster.agents.some(
      (agent) =>
        agent.workflow !== undefined &&
        agent.canResumeWorkflow === true &&
        agent.milestones?.includes("stage_reused") === true,
    )
  ) {
    throw new Error(
      'Agent workflow resume fixture roster must be ready with at least one agent carrying workflow metadata, canResumeWorkflow: true, and the "stage_reused" milestone.',
    );
  }
  return {
    capability: AIDEN_REMOTE_AGENT_WORKFLOW_RESUME_CAPABILITIES[0],
    agentRoster,
  };
}

export interface AidenRemoteStreamRecoveryFixture {
  capability: (typeof AIDEN_REMOTE_STREAM_SNAPSHOT_REASON_CAPABILITIES)[number];
  gapEvents: AidenRemoteStreamEvent[];
  legacyGapSnapshot: AidenRemoteStreamEvent;
  resetEvents: AidenRemoteStreamEvent[];
}

function parseStreamRecoveryFixture(value: unknown): AidenRemoteStreamRecoveryFixture {
  const section = requiredFixtureRecord(value, "Stream recovery fixture", [
    "capability",
    "gapEvents",
    "legacyGapSnapshot",
    "resetEvents",
  ]);
  if (section.capability !== AIDEN_REMOTE_STREAM_SNAPSHOT_REASON_CAPABILITIES[0]) {
    throw new Error("Stream recovery fixture must name stream:snapshot-reasons.");
  }
  const parseSequence = (rawList: unknown, label: string): AidenRemoteStreamEvent[] => {
    if (!Array.isArray(rawList) || rawList.length < 2) {
      throw new Error(`${label} must be a non-empty event sequence.`);
    }
    const parsed = rawList.map((entry) => {
      const event = parseAidenRemoteStreamEvent(entry);
      if (!event) throw new Error(`${label} must contain known stream events.`);
      return event;
    });
    assertOrderedAidenRemoteEvents(parsed);
    return parsed;
  };
  const gapEvents = parseSequence(section.gapEvents, "Stream recovery gapEvents");
  if (
    gapEvents[0]?.type !== "snapshot" ||
    gapEvents[0].payload.reason !== "gap" ||
    gapEvents[0].sequence <= 1 ||
    !gapEvents[gapEvents.length - 1]?.terminal
  ) {
    throw new Error(
      "Stream recovery gapEvents must start with a lagging gap snapshot and end terminally.",
    );
  }
  const legacyGapSnapshot = parseAidenRemoteStreamEvent(section.legacyGapSnapshot);
  if (
    !legacyGapSnapshot ||
    legacyGapSnapshot.type !== "snapshot" ||
    "reason" in legacyGapSnapshot.payload ||
    legacyGapSnapshot.streamId !== gapEvents[0].streamId ||
    legacyGapSnapshot.sequence !== gapEvents[0].sequence ||
    legacyGapSnapshot.payload.nextSequence !== gapEvents[0].payload.nextSequence
  ) {
    throw new Error("Stream recovery legacyGapSnapshot must omit reason for the same boundary.");
  }
  const resetEvents = parseSequence(section.resetEvents, "Stream recovery resetEvents");
  const resetSnapshot = resetEvents.find((event) => event.type === "snapshot");
  if (
    !resetSnapshot ||
    resetSnapshot.payload.reason !== "reset" ||
    resetEvents[0]?.sequence !== 1 ||
    !resetEvents[resetEvents.length - 1]?.terminal
  ) {
    throw new Error(
      "Stream recovery resetEvents must contain a contiguous provider reset snapshot and end terminally.",
    );
  }
  return {
    capability: AIDEN_REMOTE_STREAM_SNAPSHOT_REASON_CAPABILITIES[0],
    gapEvents,
    legacyGapSnapshot,
    resetEvents,
  };
}

/**
 * Revision 62 fixture: a timeline the person stopped, with a step cancelled
 * earlier for another reason. Every client must read `stoppedStepIds` as
 * "stopped" and `issueStepIds` as issues.
 */
export interface AidenRemoteStoppedStepsFixture {
  timeline: GenerationTimeline;
  stoppedStepIds: string[];
  issueStepIds: string[];
}

function parseStoppedStepsFixture(value: unknown): AidenRemoteStoppedStepsFixture {
  if (!isRecord(value)) throw new Error("Stopped step fixture must be an object.");
  assertExactKeys(value, ["timeline", "stoppedStepIds", "issueStepIds"], "Stopped step fixture");
  const timeline = parseGenerationTimeline(value.timeline);
  if (!timeline) throw new Error("Stopped step fixture timeline must be a valid timeline.");
  const ids = (field: "stoppedStepIds" | "issueStepIds") => {
    const list = value[field];
    if (!Array.isArray(list) || !list.every((id) => typeof id === "string")) {
      throw new Error(`Stopped step fixture ${field} must be strings.`);
    }
    return list as string[];
  };
  const stoppedStepIds = ids("stoppedStepIds");
  const issueStepIds = ids("issueStepIds");
  const named = new Set(timeline.claimCheck?.stepIds ?? []);
  const stopped: string[] = [];
  const issues: string[] = [];
  for (const step of timeline.steps) {
    if (step.kind !== "tool") continue;
    if (step.status === "cancelled" && step.stoppedByUser === true && !named.has(step.id))
      stopped.push(step.id);
    else if (step.status === "failed" || step.status === "blocked" || step.status === "cancelled")
      issues.push(step.id);
  }
  const same = (left: string[], right: string[]) =>
    left.length === right.length && left.every((id, index) => id === right[index]);
  if (!same(stopped, stoppedStepIds) || !same(issues, issueStepIds)) {
    throw new Error("Stopped step fixture marks different steps than the parser.");
  }
  return { timeline, stoppedStepIds, issueStepIds };
}

/** Revision 60 fixture: the chat as sent, and which of its messages read as "By voice". */
export interface AidenRemoteVoiceInputFixture {
  chat: AidenRemoteChatProjection;
  voiceMessageIds: string[];
}

function parseVoiceInputFixture(value: unknown): AidenRemoteVoiceInputFixture {
  if (!isRecord(value)) throw new Error("Voice input fixture must be an object.");
  assertExactKeys(value, ["chat", "voiceMessageIds"], "Voice input fixture");
  const chat = parseAidenRemoteChatProjection(value.chat, "Voice input chat");
  if (
    !Array.isArray(value.voiceMessageIds) ||
    !value.voiceMessageIds.every((id) => typeof id === "string")
  ) {
    throw new Error("Voice input fixture voiceMessageIds must be strings.");
  }
  const expected = value.voiceMessageIds as string[];
  const marked = chat.messages
    .filter((message) => message.inputSource === "voice")
    .map((message) => message.id);
  if (marked.length !== expected.length || marked.some((id, index) => id !== expected[index])) {
    throw new Error("Voice input fixture marks different messages than the parser.");
  }
  return { chat, voiceMessageIds: expected };
}

export interface AidenRemoteContinueInNewChatFixture {
  capability: (typeof AIDEN_REMOTE_CHAT_CONTINUE_CAPABILITIES)[number];
  /** The refusal a device holding the capability hears. */
  refused: AidenRemoteErrorEnvelope;
  /** The same refusal to a device without it: the plain sentence, no details. */
  plainRefusal: AidenRemoteErrorEnvelope;
  request: { continueIn: { workspaceId: string } };
  response: AidenRemoteChatForkResult;
}

/** An absolute POSIX or Windows path, or a home-relative one. */
const PATH_LIKE = /(?:^|[\s“"'(:])(?:\/[^\s/]+\/|~\/|[A-Za-z]:\\)/u;

function parseContinueInNewChatFixture(value: unknown): AidenRemoteContinueInNewChatFixture {
  const section = requiredFixtureRecord(value, "Continue in a new chat fixture", [
    "capability",
    "refused",
    "plainRefusal",
    "request",
    "response",
  ]);
  if (section.capability !== AIDEN_REMOTE_CHAT_CONTINUE_CAPABILITIES[0]) {
    throw new Error("Continue in a new chat fixture must name chat:continue-in-new-chat.");
  }
  const refused = parseErrorEnvelopeFixture(section.refused, "Continue in a new chat refused");
  const plainRefusal = parseErrorEnvelopeFixture(
    section.plainRefusal,
    "Continue in a new chat plainRefusal",
  );
  for (const [label, envelope] of [
    ["refused", refused],
    ["plainRefusal", plainRefusal],
  ] as const) {
    if (envelope.error.code !== "workspace_unavailable")
      throw new Error(`Continue in a new chat ${label} must be workspace_unavailable.`);
    if (PATH_LIKE.test(envelope.error.message))
      throw new Error(`Continue in a new chat ${label} must not name a path.`);
  }
  if (!refused.error.details?.reason || refused.error.details.canContinueInNewChat === undefined) {
    throw new Error("Continue in a new chat refused must carry reason and canContinueInNewChat.");
  }
  if (plainRefusal.error.details !== undefined)
    throw new Error("Continue in a new chat plainRefusal must carry no details.");
  if (plainRefusal.error.message !== refused.error.message) {
    throw new Error(
      "Continue in a new chat refusals must say the same sentence with and without details.",
    );
  }
  const request = requiredFixtureRecord(section.request, "Continue in a new chat request", [
    "continueIn",
  ]);
  const continueIn = requiredFixtureRecord(
    request.continueIn,
    "Continue in a new chat request continueIn",
    ["workspaceId"],
  );
  const workspaceId = boundedText(
    continueIn.workspaceId,
    "Continue in a new chat request workspaceId",
    128,
  );
  if (!REMOTE_SAFE_ID.test(workspaceId))
    throw new Error("Continue in a new chat request workspaceId is invalid.");
  const response = parseAidenRemoteChatForkResult(
    section.response,
    "Continue in a new chat response",
  );
  if (response.prefill) throw new Error("Continue in a new chat response carries no prefill.");
  if (response.chat.workspaceId !== workspaceId)
    throw new Error("Continue in a new chat response must be in the chosen workspace.");
  const lineage = response.chat.forkedFrom;
  if (!lineage || lineage.position !== "after" || lineage.summary) {
    throw new Error(
      "Continue in a new chat response must fork after the newest reply, without a summary.",
    );
  }
  if (lineage.chatId === response.chat.id)
    throw new Error("Continue in a new chat response must be a new chat.");
  return {
    capability: AIDEN_REMOTE_CHAT_CONTINUE_CAPABILITIES[0],
    refused,
    plainRefusal,
    request: { continueIn: { workspaceId } },
    response,
  };
}

const ERROR_DETAIL_DECISIONS = ["allow", "deny", "expired", "cancelled"] as const;
const ERROR_DETAIL_OUTCOMES = ["answered", "expired", "cancelled"] as const;

export interface AidenRemoteSpending {
  period: "chat" | "month";
  state: "under" | "nearing" | "reached";
  limitUsd: number;
  allowedUsd: number;
  spentUsd: number;
  allowMoreUsd: number;
  periodStart?: string;
  periodEnd?: string;
  revision: string;
}

export interface AidenRemoteSpendingStatus {
  /** Null: no limit applies. */
  spending: AidenRemoteSpending | null;
}

const AIDEN_REMOTE_SPENDING_PERIODS = ["chat", "month"] as const;
const AIDEN_REMOTE_SPENDING_STATES = ["under", "nearing", "reached"] as const;

function spendingAmount(record: Record<string, unknown>, key: string, positive: boolean): number {
  const value = record[key];
  if (
    typeof value !== "number" ||
    !Number.isFinite(value) ||
    value < 0 ||
    (positive && value === 0) ||
    value > 1e9
  ) {
    throw new Error(
      `Spending ${key} must be a ${positive ? "positive" : "non-negative"} dollar amount.`,
    );
  }
  return value;
}

/** Revision 47: `GET`/`POST …/spending` bodies. */
export function parseAidenRemoteSpendingStatus(value: unknown): AidenRemoteSpendingStatus {
  if (!isRecord(value)) throw new Error("Spending status must be an object.");
  assertExactKeys(value, ["spending"], "Spending status");
  if (value.spending === null) return { spending: null };
  if (!isRecord(value.spending)) throw new Error("Spending must be an object or null.");
  const spending = value.spending;
  assertExactKeys(
    spending,
    [
      "period",
      "state",
      "limitUsd",
      "allowedUsd",
      "spentUsd",
      "allowMoreUsd",
      "periodStart",
      "periodEnd",
      "revision",
    ],
    "Spending",
  );
  const period = enumMember(spending.period, AIDEN_REMOTE_SPENDING_PERIODS, "Spending period");
  const limitUsd = spendingAmount(spending, "limitUsd", true);
  const allowedUsd = spendingAmount(spending, "allowedUsd", true);
  if (allowedUsd < limitUsd) throw new Error("Spending allowedUsd cannot be below the limit.");
  const times: { periodStart?: string; periodEnd?: string } = {};
  for (const key of ["periodStart", "periodEnd"] as const) {
    if (spending[key] === undefined) continue;
    const text = requiredString(spending, key);
    if (!Number.isFinite(Date.parse(text))) throw new Error(`Spending ${key} must be a time.`);
    times[key] = text;
  }
  if ((period === "month") !== (times.periodStart !== undefined && times.periodEnd !== undefined)) {
    throw new Error("Only a month carries its start and end.");
  }
  const revision = requiredString(spending, "revision");
  if (characterLength(revision) > 128) throw new Error("Spending revision is too long.");
  return {
    spending: {
      period,
      state: enumMember(spending.state, AIDEN_REMOTE_SPENDING_STATES, "Spending state"),
      limitUsd,
      allowedUsd,
      spentUsd: spendingAmount(spending, "spentUsd", false),
      allowMoreUsd: spendingAmount(spending, "allowMoreUsd", true),
      ...times,
      revision,
    },
  };
}

export interface AidenRemoteSpendingFixture {
  chat: AidenRemoteSpendingStatus;
  chatReached: AidenRemoteSpendingStatus;
  chatAllowMore: { request: Record<string, never>; response: AidenRemoteSpendingStatus };
  bot: AidenRemoteSpendingStatus;
  none: AidenRemoteSpendingStatus;
  /** A turn or Bot message over its limit. */
  refusal: AidenRemoteErrorEnvelope;
  /** Allow more with a revision that is no longer current. */
  conflict: AidenRemoteErrorEnvelope;
}

function parseSpendingFixture(value: unknown): AidenRemoteSpendingFixture {
  if (!isRecord(value)) throw new Error("Spending fixture must be an object.");
  assertExactKeys(
    value,
    ["chat", "chatReached", "chatAllowMore", "bot", "none", "refusal", "conflict"],
    "Spending fixture",
  );
  const allowMore = requestResponseRecord(value.chatAllowMore, "Spending Allow more");
  if (!isRecord(allowMore.request) || Object.keys(allowMore.request).length > 0) {
    throw new Error("Allow more takes an empty object.");
  }
  const fixture: AidenRemoteSpendingFixture = {
    chat: parseAidenRemoteSpendingStatus(value.chat),
    chatReached: parseAidenRemoteSpendingStatus(value.chatReached),
    chatAllowMore: { request: {}, response: parseAidenRemoteSpendingStatus(allowMore.response) },
    bot: parseAidenRemoteSpendingStatus(value.bot),
    none: parseAidenRemoteSpendingStatus(value.none),
    refusal: parseErrorEnvelopeFixture(value.refusal, "Spending refusal"),
    conflict: parseErrorEnvelopeFixture(value.conflict, "Spending conflict"),
  };
  if (fixture.chatReached.spending?.state !== "reached")
    throw new Error("chatReached must be reached.");
  if (fixture.bot.spending?.period !== "month") throw new Error("The Bot fixture must be a month.");
  if (fixture.none.spending !== null) throw new Error("The none fixture has no limit.");
  // An older phone shows the refusal as it shows a paused Bot's: no new error code.
  if (fixture.refusal.error.code !== "operation_stale")
    throw new Error("A spending refusal must be operation_stale.");
  if (
    fixture.conflict.error.code !== "revision_conflict" ||
    !fixture.conflict.error.details?.currentRevision
  ) {
    throw new Error("A spending conflict must be revision_conflict with currentRevision.");
  }
  return fixture;
}

/** Revision 49: one of a chat's background jobs as a phone sees it. */
export interface AidenRemoteBackgroundJob {
  /** `job_` and 8 hex digits. */
  id: string;
  /** The agent's short label, else the command. */
  label: string;
  state: "running" | "exited" | "failed" | "stopped";
  startedAt: string;
  endedAt?: string;
  /** How a job that ended by itself exited; absent when it is unknown. */
  exitCode?: number;
  /** Why a stopped job was stopped; `chat-settled` from revision 62. */
  endReason?:
    | "agent"
    | "person"
    | "output-limit"
    | "chat-deleted"
    | "access-changed"
    | "app-quit"
    | "chat-settled";
  /** A `run_command` call left it running; it has no exit code. */
  fromCommand?: true;
  /** TCP ports it listens on, on the Mac, while it runs. */
  ports: number[];
}

export interface AidenRemoteBackgroundJobs {
  /** Newest first: what runs, then what ended recently. */
  jobs: AidenRemoteBackgroundJob[];
}

export const AIDEN_REMOTE_BACKGROUND_JOB_STATES = [
  "running",
  "exited",
  "failed",
  "stopped",
] as const;
export const AIDEN_REMOTE_BACKGROUND_JOB_END_REASONS = [
  "agent",
  "person",
  "output-limit",
  "chat-deleted",
  "access-changed",
  "app-quit",
  "chat-settled",
] as const;
export const AIDEN_REMOTE_MAX_BACKGROUND_JOBS = 40;
export const AIDEN_REMOTE_MAX_BACKGROUND_JOB_LABEL = 200;
export const AIDEN_REMOTE_MAX_BACKGROUND_JOB_PORTS = 5;
const AIDEN_REMOTE_BACKGROUND_JOB_ID = /^job_[0-9a-f]{8}$/u;

function backgroundJobTime(record: Record<string, unknown>, key: string): string {
  const text = requiredString(record, key);
  if (!Number.isFinite(Date.parse(text))) throw new Error(`Background job ${key} must be a time.`);
  return text;
}

/** Revision 49: `GET /chats/{chatId}/jobs` and the stop response. */
export function parseAidenRemoteBackgroundJobs(value: unknown): AidenRemoteBackgroundJobs {
  if (!isRecord(value)) throw new Error("Background jobs must be an object.");
  assertExactKeys(value, ["jobs"], "Background jobs");
  if (!Array.isArray(value.jobs) || value.jobs.length > AIDEN_REMOTE_MAX_BACKGROUND_JOBS) {
    throw new Error("Background jobs must be a short list.");
  }
  const ids = new Set<string>();
  const jobs = value.jobs.map((item): AidenRemoteBackgroundJob => {
    if (!isRecord(item)) throw new Error("A background job must be an object.");
    assertExactKeys(
      item,
      [
        "id",
        "label",
        "state",
        "startedAt",
        "endedAt",
        "exitCode",
        "endReason",
        "fromCommand",
        "ports",
      ],
      "Background job",
    );
    const id = requiredString(item, "id");
    if (!AIDEN_REMOTE_BACKGROUND_JOB_ID.test(id) || ids.has(id))
      throw new Error("A background job id is invalid or repeated.");
    ids.add(id);
    const label = requiredString(item, "label");
    if (characterLength(label) > AIDEN_REMOTE_MAX_BACKGROUND_JOB_LABEL)
      throw new Error("A background job label is too long.");
    const state = enumMember(
      item.state,
      AIDEN_REMOTE_BACKGROUND_JOB_STATES,
      "Background job state",
    );
    const running = state === "running";
    if (running !== (item.endedAt === undefined))
      throw new Error("Only an ended background job has endedAt.");
    if (
      item.exitCode !== undefined &&
      (state === "running" || state === "stopped" || !Number.isSafeInteger(item.exitCode))
    ) {
      throw new Error("Only a job that exited by itself carries its exit code.");
    }
    if ((item.endReason !== undefined) !== (state === "stopped"))
      throw new Error("Only a stopped background job has an end reason.");
    if (item.fromCommand !== undefined && item.fromCommand !== true)
      throw new Error("fromCommand is true when present.");
    if (item.fromCommand === true && state === "failed")
      throw new Error("A job a command left running has no exit code to fail on.");
    if (
      !Array.isArray(item.ports) ||
      item.ports.length > AIDEN_REMOTE_MAX_BACKGROUND_JOB_PORTS ||
      item.ports.some(
        (port) => !Number.isSafeInteger(port) || (port as number) < 1 || (port as number) > 65_535,
      ) ||
      (!running && item.ports.length > 0)
    ) {
      throw new Error("Background job ports must be a few TCP ports, only while it runs.");
    }
    return {
      id,
      label,
      state,
      startedAt: backgroundJobTime(item, "startedAt"),
      ...(item.endedAt !== undefined ? { endedAt: backgroundJobTime(item, "endedAt") } : {}),
      ...(item.exitCode !== undefined ? { exitCode: item.exitCode as number } : {}),
      ...(item.endReason !== undefined
        ? {
            endReason: enumMember(
              item.endReason,
              AIDEN_REMOTE_BACKGROUND_JOB_END_REASONS,
              "Background job end reason",
            ),
          }
        : {}),
      ...(item.fromCommand === true ? { fromCommand: true as const } : {}),
      ports: [...(item.ports as number[])],
    };
  });
  return { jobs };
}

export interface AidenRemoteBackgroundJobsFixture {
  list: AidenRemoteBackgroundJobs;
  stop: { jobId: string; request: Record<string, never>; response: AidenRemoteBackgroundJobs };
  /** Stop or read of a job the chat does not have. */
  notFound: AidenRemoteErrorEnvelope;
}

/** Revision 62: a chat's job list with a job stopped after the chat went quiet. */
export interface AidenRemoteBackgroundJobsChatSettledFixture {
  list: AidenRemoteBackgroundJobs;
}

function parseBackgroundJobsChatSettledFixture(
  value: unknown,
): AidenRemoteBackgroundJobsChatSettledFixture {
  if (!isRecord(value)) throw new Error("Chat-settled background jobs fixture must be an object.");
  assertExactKeys(value, ["list"], "Chat-settled background jobs fixture");
  const list = parseAidenRemoteBackgroundJobs(value.list);
  if (!list.jobs.some((job) => job.endReason === "chat-settled")) {
    throw new Error(
      "Chat-settled background jobs fixture must include a job stopped after the chat went quiet.",
    );
  }
  return { list };
}

function parseBackgroundJobsFixture(value: unknown): AidenRemoteBackgroundJobsFixture {
  if (!isRecord(value)) throw new Error("Background jobs fixture must be an object.");
  assertExactKeys(value, ["list", "stop", "notFound"], "Background jobs fixture");
  if (!isRecord(value.stop)) throw new Error("Background job stop fixture must be an object.");
  assertExactKeys(value.stop, ["jobId", "request", "response"], "Background job stop fixture");
  const jobId = requiredString(value.stop, "jobId");
  if (!isRecord(value.stop.request) || Object.keys(value.stop.request).length > 0)
    throw new Error("Stop takes an empty object.");
  const fixture: AidenRemoteBackgroundJobsFixture = {
    list: parseAidenRemoteBackgroundJobs(value.list),
    stop: { jobId, request: {}, response: parseAidenRemoteBackgroundJobs(value.stop.response) },
    notFound: parseErrorEnvelopeFixture(value.notFound, "Background job not found"),
  };
  if (!fixture.list.jobs.some((job) => job.id === jobId && job.state === "running")) {
    throw new Error("The stop fixture stops a running job from the list.");
  }
  if (fixture.stop.response.jobs.find((job) => job.id === jobId)?.state !== "stopped") {
    throw new Error("After a stop the job is stopped.");
  }
  if (fixture.notFound.error.code !== "not_found") throw new Error("An unknown job is not_found.");
  return fixture;
}

export interface AidenRemoteRawUploadsFixture {
  capability: "attachments:raw";
  request: {
    method: "POST";
    path: string;
    contentType: string;
    contentLength: number;
    nameHeader: typeof AIDEN_REMOTE_ATTACHMENT_NAME_HEADER;
    name: string;
    encodedName: string;
    bodyBase64: string;
  };
  /** The staged reference, the same as for the JSON envelope. */
  response: {
    id: string;
    name: string;
    mimeType: string;
    kind: "image";
    size: number;
    expiresAt: string;
  };
  /** Raw bytes from a device without the grant. */
  withoutGrant: AidenRemoteErrorEnvelope;
}

function parseRawUploadsFixture(value: unknown): AidenRemoteRawUploadsFixture {
  if (!isRecord(value)) throw new Error("Raw uploads fixture must be an object.");
  assertExactKeys(
    value,
    ["capability", "request", "response", "withoutGrant"],
    "Raw uploads fixture",
  );
  if (value.capability !== "attachments:raw") throw new Error("Raw uploads need attachments:raw.");
  const request = value.request;
  if (!isRecord(request)) throw new Error("Raw upload request must be an object.");
  assertExactKeys(
    request,
    [
      "method",
      "path",
      "contentType",
      "contentLength",
      "nameHeader",
      "name",
      "encodedName",
      "bodyBase64",
    ],
    "Raw upload request",
  );
  const contentType = requiredString(request, "contentType");
  const name = requiredString(request, "name");
  const encodedName = requiredString(request, "encodedName");
  const bodyBase64 = requiredString(request, "bodyBase64");
  const path = requiredString(request, "path");
  const body = Buffer.from(bodyBase64, "base64");
  if (
    request.method !== "POST" ||
    !/^\/(?:chats|bots)\/[A-Za-z0-9._:-]+\/attachments$/u.test(path)
  ) {
    throw new Error("A raw upload posts to a chat or Bot upload route.");
  }
  if (!AIDEN_REMOTE_RAW_UPLOAD_MIME_TYPES.has(contentType))
    throw new Error("A raw upload is a PNG or JPEG.");
  if (request.contentLength !== body.length || body.toString("base64") !== bodyBase64) {
    throw new Error("A raw upload declares its exact length.");
  }
  if (request.nameHeader !== AIDEN_REMOTE_ATTACHMENT_NAME_HEADER)
    throw new Error("A raw upload names its header.");
  if (
    encodeAidenRemoteAttachmentName(name) !== encodedName ||
    decodeURIComponent(encodedName) !== name
  ) {
    throw new Error("The encoded name is the name, percent-encoded.");
  }
  const response = value.response;
  if (!isRecord(response)) throw new Error("Raw upload response must be an object.");
  assertExactKeys(
    response,
    ["id", "name", "mimeType", "kind", "size", "expiresAt"],
    "Raw upload response",
  );
  const id = requiredString(response, "id");
  if (!/^att_[A-Za-z0-9_-]{43}$/u.test(id)) throw new Error("A staged upload has an att_ id.");
  if (
    response.name !== name ||
    response.mimeType !== contentType ||
    response.kind !== "image" ||
    response.size !== body.length
  ) {
    throw new Error("The staged reference describes the picture sent.");
  }
  const expiresAt = requiredString(response, "expiresAt");
  if (!Number.isFinite(Date.parse(expiresAt))) throw new Error("A staged upload expires.");
  const withoutGrant = parseErrorEnvelopeFixture(
    value.withoutGrant,
    "Raw upload without the grant",
  );
  if (withoutGrant.error.code !== "capability_denied")
    throw new Error("Raw bytes without the grant are capability_denied.");
  return {
    capability: "attachments:raw",
    request: {
      method: "POST",
      path,
      contentType,
      contentLength: body.length,
      nameHeader: AIDEN_REMOTE_ATTACHMENT_NAME_HEADER,
      name,
      encodedName,
      bodyBase64,
    },
    response: { id, name, mimeType: contentType, kind: "image", size: body.length, expiresAt },
    withoutGrant,
  };
}

/** Longest message text `POST /chats/{chatId}/worktree` takes; only its first words name the branch. */
export const AIDEN_REMOTE_MAX_NEW_WORKTREE_TEXT = 4_000;

/** Revision 53: the body of `POST /chats/{chatId}/worktree`. */
export interface AidenRemoteChatNewWorktreeRequest {
  /** The first message, about to be sent; the branch is named from it (`aiden/<words>`). */
  text: string;
}

export function parseAidenRemoteChatNewWorktreeRequest(
  value: unknown,
): AidenRemoteChatNewWorktreeRequest {
  if (!isRecord(value)) throw new Error("A new worktree request must be an object.");
  assertExactKeys(value, ["text"], "New worktree request");
  const text = requiredString(value, "text");
  if (!text.trim() || characterLength(text) > AIDEN_REMOTE_MAX_NEW_WORKTREE_TEXT) {
    throw new Error("A new worktree request needs the message text.");
  }
  return { text };
}

/** Revision 53: the response of `POST /chats/{chatId}/worktree`. */
export interface AidenRemoteChatNewWorktreeResponse {
  /** The chat, now in the worktree's workspace and still without messages. */
  chat: AidenRemoteChatProjection;
  /** The worktree's branch, for example `aiden/fix-the-login-bug`. */
  branch: string;
}

export function parseAidenRemoteChatNewWorktreeResponse(
  value: unknown,
): AidenRemoteChatNewWorktreeResponse {
  if (!isRecord(value)) throw new Error("A new worktree response must be an object.");
  assertExactKeys(value, ["chat", "branch"], "New worktree response");
  const chat = parseAidenRemoteChatProjection(value.chat, "New worktree chat");
  if (chat.messages.length > 0)
    throw new Error("A chat moved into a new worktree has no messages yet.");
  const branch = requiredString(value, "branch");
  if (characterLength(branch) > 200) throw new Error("A worktree branch name is too long.");
  return { chat, branch };
}

export interface AidenRemoteChatNewWorktreeFixture {
  request: AidenRemoteChatNewWorktreeRequest;
  response: AidenRemoteChatNewWorktreeResponse;
  /** The chat already has messages, so it stays where it is. */
  notEmpty: AidenRemoteErrorEnvelope;
  /** Git could not make the worktree (for example the base could not be fetched). */
  failed: AidenRemoteErrorEnvelope;
}

function parseChatNewWorktreeFixture(value: unknown): AidenRemoteChatNewWorktreeFixture {
  if (!isRecord(value)) throw new Error("New worktree fixture must be an object.");
  assertExactKeys(value, ["request", "response", "notEmpty", "failed"], "New worktree fixture");
  const fixture: AidenRemoteChatNewWorktreeFixture = {
    request: parseAidenRemoteChatNewWorktreeRequest(value.request),
    response: parseAidenRemoteChatNewWorktreeResponse(value.response),
    notEmpty: parseErrorEnvelopeFixture(value.notEmpty, "New worktree for a chat with messages"),
    failed: parseErrorEnvelopeFixture(value.failed, "New worktree that Git could not make"),
  };
  if (fixture.notEmpty.error.code !== "operation_stale")
    throw new Error("A chat with messages is operation_stale.");
  if (fixture.failed.error.code !== "git_capability_denied")
    throw new Error("A worktree Git could not make is git_capability_denied.");
  return fixture;
}

function parseErrorEnvelopeFixture(value: unknown, label: string): AidenRemoteErrorEnvelope {
  if (!isRecord(value) || !isRecord(value.error)) throw new Error(`${label} is invalid.`);
  assertExactKeys(value, ["error"], label);
  const errorBody = value.error;
  assertExactKeys(
    errorBody,
    ["code", "message", "requestId", "retryable", "details"],
    `${label} error`,
  );
  const code = requiredString(errorBody, "code");
  if (!(AIDEN_REMOTE_ERROR_CODES as readonly string[]).includes(code)) {
    throw new Error(`Unknown Aiden Remote error code ${code}.`);
  }
  if (characterLength(requiredString(errorBody, "message")) > 2_000)
    throw new Error("Error message is too long.");
  if (characterLength(requiredString(errorBody, "requestId")) > 128)
    throw new Error("Error requestId is too long.");
  if (typeof errorBody.retryable !== "boolean") throw new Error("Error retryable must be boolean.");
  if (errorBody.details !== undefined) {
    if (!isRecord(errorBody.details)) throw new Error("Error details must be an object.");
    const details = errorBody.details;
    assertExactKeys(
      details,
      [
        "currentRevision",
        "retryAfterSeconds",
        "chatId",
        "minimumClientVersion",
        "limit",
        "field",
        "decision",
        "outcome",
        "resolvedAt",
        "reason",
        "canContinueInNewChat",
      ],
      "Error details",
    );
    const stringDetailMaxima = {
      currentRevision: 128,
      chatId: 128,
      minimumClientVersion: 40,
      field: 120,
    } as const;
    for (const [key, maximum] of Object.entries(stringDetailMaxima)) {
      const detail = details[key];
      if (
        detail !== undefined &&
        (typeof detail !== "string" || detail.length === 0 || characterLength(detail) > maximum)
      )
        throw new Error(`Error detail ${key} is invalid.`);
    }
    const boundedNumericDetails = {
      retryAfterSeconds: 86_400,
      limit: 1_000_000,
    } as const;
    for (const [key, maximum] of Object.entries(boundedNumericDetails)) {
      const detail = details[key];
      if (
        detail !== undefined &&
        (!Number.isSafeInteger(detail) || (detail as number) < 0 || (detail as number) > maximum)
      )
        throw new Error(`Error detail ${key} is invalid.`);
    }
    if (
      details.decision !== undefined &&
      !(ERROR_DETAIL_DECISIONS as readonly unknown[]).includes(details.decision)
    ) {
      throw new Error("Error detail decision is invalid.");
    }
    if (
      details.outcome !== undefined &&
      !(ERROR_DETAIL_OUTCOMES as readonly unknown[]).includes(details.outcome)
    ) {
      throw new Error("Error detail outcome is invalid.");
    }
    if (details.resolvedAt !== undefined) {
      if (typeof details.resolvedAt !== "string")
        throw new Error("Error detail resolvedAt is invalid.");
      parseStrictRfc3339(details.resolvedAt, "Error detail resolvedAt");
    }
    if (
      details.reason !== undefined &&
      !(AIDEN_REMOTE_WORKSPACE_UNAVAILABLE_REASONS as readonly unknown[]).includes(details.reason)
    ) {
      throw new Error("Error detail reason is invalid.");
    }
    if (
      details.canContinueInNewChat !== undefined &&
      typeof details.canContinueInNewChat !== "boolean"
    ) {
      throw new Error("Error detail canContinueInNewChat is invalid.");
    }
    if (
      (details.reason !== undefined || details.canContinueInNewChat !== undefined) &&
      code !== "workspace_unavailable"
    ) {
      throw new Error(
        "Error details reason and canContinueInNewChat belong to workspace_unavailable.",
      );
    }
  }
  return value as unknown as AidenRemoteErrorEnvelope;
}

/** Credential-free `host/owner/name`; never a URL, userinfo, port or local path. */
const REPOSITORY_CANONICAL_KEY = /^[a-z0-9.-]+(?:\/[A-Za-z0-9._~+-]+)+$/u;

function parseHostEnvelope(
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

function parseHostFeedWorkspaceRepository(workspace: unknown, label: string): void {
  if (!isRecord(workspace) || workspace.repository === undefined) return;
  const repository = workspace.repository;
  if (!isRecord(repository)) throw new Error(`${label} repository must be an object.`);
  assertExactKeys(repository, ["canonicalKey", "relativePath"], `${label} repository`);
  const canonicalKey = boundedText(
    repository.canonicalKey,
    `${label} repository canonicalKey`,
    512,
  );
  if (!REPOSITORY_CANONICAL_KEY.test(canonicalKey)) {
    throw new Error(
      `${label} repository canonicalKey is not a credential-free host/owner/name key.`,
    );
  }
  const relativePath = boundedText(
    repository.relativePath,
    `${label} repository relativePath`,
    1_024,
    true,
  );
  if (relativePath.startsWith("/") || relativePath.split("/").some((part) => part === "..")) {
    throw new Error(`${label} repository relativePath must stay inside the repository.`);
  }
}

const PAIRING_REQUEST_FIXTURE_ID = /^pairreq_[A-Za-z0-9_-]{32}$/u;
const PAIRING_REQUEST_FIXTURE_STATES = [
  "pending",
  "approved",
  "denied",
  "expired",
  "cancelled",
] as const;

/** Unpadded base64url carrying exactly `bytes` bytes. */
function fixtureBase64Url(value: unknown, label: string, bytes: number): string {
  const length = Math.ceil((bytes * 4) / 3);
  if (typeof value !== "string" || value.length !== length || !/^[A-Za-z0-9_-]+$/u.test(value)) {
    throw new Error(`${label} must be ${bytes} bytes of unpadded base64url.`);
  }
  return value;
}

function requiredFixtureRecord(
  value: unknown,
  label: string,
  required: readonly string[],
  optional: readonly string[] = [],
): Record<string, unknown> {
  if (!isRecord(value)) throw new Error(`${label} is invalid.`);
  assertExactKeys(value, [...required, ...optional], label);
  for (const key of required) {
    if (!(key in value)) throw new Error(`${label} is missing ${key}.`);
  }
  return value;
}

function fixturePairingRequestId(value: unknown, label: string): string {
  if (typeof value !== "string" || !PAIRING_REQUEST_FIXTURE_ID.test(value)) {
    throw new Error(`${label} requestId is invalid.`);
  }
  return value;
}

function fixtureTimestamp(value: unknown, label: string): string {
  if (typeof value !== "string" || Number.isNaN(Date.parse(value)) || !value.endsWith("Z")) {
    throw new Error(`${label} expiresAt must be an RFC 3339 UTC timestamp.`);
  }
  return value;
}

function parseChatForkFixtureExchange(
  value: unknown,
  label: string,
): AidenRemoteChatForkFixtureExchange {
  const exchange = requiredFixtureRecord(value, label, ["request", "response"]);
  const request = requiredFixtureRecord(
    exchange.request,
    `${label} request`,
    ["messageId", "position"],
    ["summary"],
  );
  const messageId = boundedText(request.messageId, `${label} request messageId`, 128);
  if (!REMOTE_SAFE_ID.test(messageId)) throw new Error(`${label} request messageId is invalid.`);
  const position = enumMember(
    request.position,
    ["after", "before"] as const,
    `${label} request position`,
  );
  let summary: { focus?: string } | undefined;
  if (request.summary !== undefined) {
    const body = requiredFixtureRecord(request.summary, `${label} request summary`, [], ["focus"]);
    summary =
      body.focus === undefined
        ? {}
        : {
            focus: boundedText(
              body.focus,
              `${label} request summary focus`,
              MAX_FORK_SUMMARY_INSTRUCTIONS_CHARS,
            ),
          };
  }
  const response = parseAidenRemoteChatForkResult(exchange.response, `${label} response`);
  const lineage = response.chat.forkedFrom!;
  if (lineage.messageId !== messageId || lineage.position !== position) {
    throw new Error(`${label} response must record the requested fork point.`);
  }
  if (Boolean(summary) !== Boolean(lineage.summary)) {
    throw new Error(`${label} response must carry a summary exactly when one was requested.`);
  }
  return { request: { messageId, position, ...(summary ? { summary } : {}) }, response };
}

function parseChatForkFixture(value: unknown): AidenRemoteChatForkFixture {
  const section = requiredFixtureRecord(value, "Chat fork fixture", [
    "features",
    "fork",
    "editFork",
    "summaryStates",
    "summaryCancel",
  ]);
  const features = section.features;
  if (
    !Array.isArray(features) ||
    features.length !== 2 ||
    !features.includes(AIDEN_REMOTE_CHAT_FORK_FEATURE) ||
    !features.includes(AIDEN_REMOTE_CHAT_FORK_SUMMARY_FEATURE)
  ) {
    throw new Error("Chat fork fixture must name chat-fork-v1 and chat-fork-summary-v1.");
  }
  const fork = parseChatForkFixtureExchange(section.fork, "Chat fork fixture fork");
  if (fork.response.chat.forkedFrom?.summary?.state !== "pending") {
    throw new Error("Chat fork fixture fork must start with a pending summary.");
  }
  const editFork = parseChatForkFixtureExchange(section.editFork, "Chat fork fixture editFork");
  if (!editFork.response.prefill)
    throw new Error("Chat fork fixture editFork must return the prompt to edit.");
  if (!Array.isArray(section.summaryStates))
    throw new Error("Chat fork fixture summaryStates must be an array.");
  const summaryStates = section.summaryStates.map((summary, index) =>
    parseChatForkSummaryProjection(summary, `Chat fork fixture summaryStates[${index}]`),
  );
  const states = summaryStates.map(({ state }) => state);
  if (!states.includes("ready") || !states.includes("failed")) {
    throw new Error("Chat fork fixture summaryStates must include ready and failed summaries.");
  }
  const cancel = requiredFixtureRecord(section.summaryCancel, "Chat fork fixture summaryCancel", [
    "cancelled",
  ]);
  if (typeof cancel.cancelled !== "boolean")
    throw new Error("Chat fork fixture summaryCancel cancelled must be boolean.");
  return {
    features: [...features],
    fork,
    editFork,
    summaryStates,
    summaryCancel: { cancelled: cancel.cancelled },
  };
}

const MOBILE_SIMULATOR_HUB_ROUTE_PREFIX = "/simulators/hub/vendor/serve-sim/helper/";
/**
 * Tags a phone may send through the input socket: touch, button, orientation,
 * hardware keyboard. The simulator relay enforces this on every phone frame.
 */
export const MOBILE_SIMULATOR_INPUT_TAGS: ReadonlySet<number> = new Set([0x03, 0x04, 0x07, 0x0d]);

function parseMobileSimulatorListing(value: unknown, label: string): Record<string, unknown> {
  const listing = requiredFixtureRecord(
    value,
    label,
    ["sharing", "status", "devices"],
    ["detail", "chatDeviceIds", "toolVersions"],
  );
  if (typeof listing.sharing !== "boolean") throw new Error(`${label} sharing must be boolean.`);
  assertBoundedString(listing, "status", 32);
  if (listing.detail !== undefined) assertBoundedString(listing, "detail", 2_000);
  if (!Array.isArray(listing.devices)) throw new Error(`${label} devices must be an array.`);
  const ids = listing.devices.map((entry, index) => {
    const device = requiredFixtureRecord(entry, `${label} device ${index}`, [
      "id",
      "name",
      "platform",
      "version",
      "booted",
      "kind",
    ]);
    const id = requiredString(device, "id");
    if (!DEVICE_ID_PATTERN.test(id)) throw new Error(`${label} device ${index} id is invalid.`);
    assertBoundedString(device, "name", 256);
    if (device.platform !== "ios" && device.platform !== "android") {
      throw new Error(`${label} device ${index} platform must be ios or android.`);
    }
    assertBoundedString(device, "version", 64);
    assertBoundedString(device, "kind", 32);
    if (typeof device.booted !== "boolean")
      throw new Error(`${label} device ${index} booted must be boolean.`);
    return id;
  });
  if (!listing.sharing && ids.length > 0)
    throw new Error(`${label} lists no devices while sharing is off.`);
  if (listing.chatDeviceIds !== undefined) {
    if (
      !Array.isArray(listing.chatDeviceIds) ||
      listing.chatDeviceIds.some((id) => typeof id !== "string" || !ids.includes(id))
    ) {
      throw new Error(`${label} chatDeviceIds must name listed devices.`);
    }
  }
  if (listing.toolVersions !== undefined) {
    const versions = requiredFixtureRecord(listing.toolVersions, `${label} toolVersions`, [
      "hub",
      "agent",
    ]);
    assertBoundedString(versions, "hub", 64);
    assertBoundedString(versions, "agent", 64);
  }
  return listing;
}

function decodedFixtureBytes(value: unknown, label: string): Buffer {
  if (typeof value !== "string" || !/^[A-Za-z0-9+/]+={0,2}$/u.test(value)) {
    throw new Error(`${label} must be base64.`);
  }
  return Buffer.from(value, "base64");
}

function parseMobileSimulatorsFixture(value: unknown): AidenRemoteMobileSimulatorsFixture {
  const section = requiredFixtureRecord(value, "Mobile simulators fixture", [
    "feature",
    "capability",
    "listing",
    "sharingOff",
    "openResponse",
    "shutdownResponse",
    "hubRoutes",
    "inputMessages",
    "screenConfigs",
    "mjpeg",
    "refusal",
  ]);
  if (section.feature !== AIDEN_REMOTE_MOBILE_SIMULATORS_FEATURE) {
    throw new Error("Mobile simulators fixture must name mobile-simulators-v1.");
  }
  if (section.capability !== AIDEN_REMOTE_MOBILE_SIMULATOR_CAPABILITIES[0]) {
    throw new Error("Mobile simulators fixture must name simulators:mobile.");
  }
  const listing = parseMobileSimulatorListing(section.listing, "Mobile simulators listing");
  const sharingOff = parseMobileSimulatorListing(
    section.sharingOff,
    "Mobile simulators sharingOff",
  );
  if (sharingOff.sharing !== false)
    throw new Error("Mobile simulators sharingOff must report sharing off.");
  const open = requiredFixtureRecord(section.openResponse, "Mobile simulators openResponse", [
    "device",
  ]);
  parseMobileSimulatorListing(
    { sharing: true, status: "ready", devices: [open.device] },
    "Mobile simulators openResponse",
  );
  const shutdown = requiredFixtureRecord(
    section.shutdownResponse,
    "Mobile simulators shutdownResponse",
    ["ok"],
  );
  if (shutdown.ok !== true) throw new Error("Mobile simulators shutdownResponse must be ok.");
  const routes = requiredFixtureRecord(section.hubRoutes, "Mobile simulators hubRoutes", [
    "mjpeg",
    "config",
    "input",
  ]);
  for (const [name, route] of Object.entries(routes)) {
    if (
      typeof route !== "string" ||
      !route.startsWith(MOBILE_SIMULATOR_HUB_ROUTE_PREFIX) ||
      !route.includes("{deviceId}")
    ) {
      throw new Error(`Mobile simulators hubRoutes.${name} is invalid.`);
    }
  }
  if (!Array.isArray(section.inputMessages) || section.inputMessages.length === 0) {
    throw new Error("Mobile simulators inputMessages must be a non-empty array.");
  }
  section.inputMessages.forEach((entry, index) => {
    const vector = requiredFixtureRecord(
      entry,
      `Mobile simulators input ${index}`,
      ["command", "tag", "payload"],
      ["screen"],
    );
    if (!isRecord(vector.command) || typeof vector.command.kind !== "string") {
      throw new Error(`Mobile simulators input ${index} command is invalid.`);
    }
    if (typeof vector.tag !== "number" || !MOBILE_SIMULATOR_INPUT_TAGS.has(vector.tag)) {
      throw new Error(`Mobile simulators input ${index} uses a tag phones never send.`);
    }
    if (!isRecord(vector.payload))
      throw new Error(`Mobile simulators input ${index} payload is invalid.`);
  });
  if (!Array.isArray(section.screenConfigs))
    throw new Error("Mobile simulators screenConfigs must be an array.");
  section.screenConfigs.forEach((entry, index) => {
    const config = requiredFixtureRecord(entry, `Mobile simulators screen config ${index}`, [
      "tag",
      "payload",
      "screen",
    ]);
    if (typeof config.tag !== "number" || !isRecord(config.payload)) {
      throw new Error(`Mobile simulators screen config ${index} is invalid.`);
    }
    if (config.screen !== null && !isRecord(config.screen)) {
      throw new Error(`Mobile simulators screen config ${index} screen is invalid.`);
    }
  });
  const mjpeg = requiredFixtureRecord(section.mjpeg, "Mobile simulators mjpeg", [
    "contentType",
    "streamBase64",
    "framesBase64",
    "unlengthedStreamBase64",
    "unlengthedFramesBase64",
  ]);
  if (!/^multipart\/x-mixed-replace;\s*boundary=frame$/u.test(String(mjpeg.contentType))) {
    throw new Error("Mobile simulators mjpeg contentType is invalid.");
  }
  for (const [streamKey, framesKey] of [
    ["streamBase64", "framesBase64"],
    ["unlengthedStreamBase64", "unlengthedFramesBase64"],
  ] as const) {
    const stream = decodedFixtureBytes(mjpeg[streamKey], `Mobile simulators mjpeg ${streamKey}`);
    const frames = mjpeg[framesKey];
    if (!Array.isArray(frames) || frames.length === 0)
      throw new Error(`Mobile simulators mjpeg ${framesKey} is empty.`);
    for (const frame of frames) {
      const bytes = decodedFixtureBytes(frame, `Mobile simulators mjpeg ${framesKey}`);
      if (
        bytes[0] !== 0xff ||
        bytes[1] !== 0xd8 ||
        bytes[bytes.length - 2] !== 0xff ||
        bytes[bytes.length - 1] !== 0xd9
      ) {
        throw new Error(`Mobile simulators mjpeg ${framesKey} must hold complete JPEGs.`);
      }
      if (!stream.includes(bytes))
        throw new Error(`Mobile simulators mjpeg ${streamKey} must carry each frame.`);
    }
  }
  const refusal = parseErrorEnvelopeFixture(section.refusal, "Mobile simulators refusal");
  if (refusal.error.code !== "capability_denied") {
    throw new Error("Mobile simulators refusal must be capability_denied.");
  }
  return {
    ...(section as unknown as AidenRemoteMobileSimulatorsFixture),
    listing,
    sharingOff,
    refusal,
  };
}

/**
 * Validates the `pairing-requests-v1` section: unauthenticated request,
 * reveal and poll shapes, the sealed grant envelope and the match-code
 * vectors. The cryptographic vectors themselves are checked by the
 * sealed-envelope tests; this keeps the shapes fail-closed for every client.
 */
function parsePairingRequestsFixture(value: unknown): AidenRemotePairingRequestsFixture {
  const section = requiredFixtureRecord(value, "Pairing requests fixture", [
    "feature",
    "create",
    "reveal",
    "status",
    "error",
    "matchCodeVectors",
  ]);
  if (section.feature !== AIDEN_REMOTE_PAIRING_REQUESTS_FEATURE) {
    throw new Error("Pairing requests fixture names another feature.");
  }

  const create = requiredFixtureRecord(section.create, "Pairing request create", [
    "request",
    "response",
  ]);
  const createRequest = requiredFixtureRecord(
    create.request,
    "Pairing request create body",
    ["deviceName", "deviceType", "publicKey"],
    ["clientVersion"],
  );
  boundedText(createRequest.deviceName, "Pairing request deviceName", 80);
  if (createRequest.deviceType !== "mac" && createRequest.deviceType !== "linux") {
    throw new Error("Pairing requests come only from mac or linux devices.");
  }
  fixtureBase64Url(createRequest.publicKey, "Pairing request publicKey", 32);
  if (createRequest.clientVersion !== undefined)
    boundedText(createRequest.clientVersion, "Pairing request clientVersion", 40);
  const created = requiredFixtureRecord(create.response, "Pairing request create response", [
    "requestId",
    "pollSecret",
    "expiresAt",
    "hostCommitment",
  ]);
  const requestId = fixturePairingRequestId(created.requestId, "Pairing request create response");
  fixtureBase64Url(created.pollSecret, "Pairing request pollSecret", 32);
  const expiresAt = fixtureTimestamp(created.expiresAt, "Pairing request create response");
  fixtureBase64Url(created.hostCommitment, "Pairing request hostCommitment", 32);

  const reveal = requiredFixtureRecord(section.reveal, "Pairing request reveal", [
    "request",
    "response",
  ]);
  fixtureBase64Url(
    requiredFixtureRecord(reveal.request, "Pairing request reveal body", ["requesterNonce"])
      .requesterNonce,
    "Pairing request requesterNonce",
    32,
  );
  fixtureBase64Url(
    requiredFixtureRecord(reveal.response, "Pairing request reveal response", ["hostNonce"])
      .hostNonce,
    "Pairing request hostNonce",
    32,
  );

  if (!Array.isArray(section.status) || section.status.length === 0) {
    throw new Error("Pairing request status fixtures must be a non-empty array.");
  }
  section.status.forEach((entry, index) => {
    const label = `Pairing request status ${index}`;
    const status = requiredFixtureRecord(
      entry,
      label,
      ["requestId", "state", "expiresAt"],
      ["envelope"],
    );
    if (fixturePairingRequestId(status.requestId, label) !== requestId)
      throw new Error(`${label} names another request.`);
    if (fixtureTimestamp(status.expiresAt, label) !== expiresAt)
      throw new Error(`${label} changes the expiry.`);
    if (!(PAIRING_REQUEST_FIXTURE_STATES as readonly unknown[]).includes(status.state)) {
      throw new Error(`${label} state is invalid.`);
    }
    if ((status.state === "approved") !== (status.envelope !== undefined)) {
      throw new Error("Only an approved pairing request carries an envelope, and it always does.");
    }
    if (status.envelope === undefined) return;
    const envelope = requiredFixtureRecord(status.envelope, `${label} envelope`, [
      "kind",
      "protocolVersion",
      "requestId",
      "expiresAt",
      "hostPublicKey",
      "salt",
      "nonce",
      "ciphertext",
      "tag",
    ]);
    if (envelope.kind !== "aiden-pairing-request-v1" || envelope.protocolVersion !== 1) {
      throw new Error(`${label} envelope kind is invalid.`);
    }
    if (envelope.requestId !== requestId || envelope.expiresAt !== expiresAt) {
      throw new Error(`${label} envelope must be bound to its request and expiry.`);
    }
    fixtureBase64Url(envelope.hostPublicKey, `${label} envelope hostPublicKey`, 32);
    fixtureBase64Url(envelope.salt, `${label} envelope salt`, 16);
    fixtureBase64Url(envelope.nonce, `${label} envelope nonce`, 12);
    fixtureBase64Url(envelope.tag, `${label} envelope tag`, 16);
    if (
      typeof envelope.ciphertext !== "string" ||
      envelope.ciphertext.length === 0 ||
      envelope.ciphertext.length > 10_923 ||
      !/^[A-Za-z0-9_-]+$/u.test(envelope.ciphertext)
    ) {
      throw new Error(`${label} envelope ciphertext must be bounded unpadded base64url.`);
    }
  });

  const error = parseErrorEnvelopeFixture(section.error, "Pairing request error");

  if (!Array.isArray(section.matchCodeVectors) || section.matchCodeVectors.length === 0) {
    throw new Error("Pairing request match-code vectors must be a non-empty array.");
  }
  section.matchCodeVectors.forEach((entry, index) => {
    const label = `Pairing request match-code vector ${index}`;
    const vector = requiredFixtureRecord(entry, label, [
      "requesterPublicKey",
      "serverSpkiSha256",
      "requestId",
      "requesterNonce",
      "hostNonce",
      "hostCommitment",
      "matchCode",
    ]);
    fixtureBase64Url(vector.requesterPublicKey, `${label} requesterPublicKey`, 32);
    if (
      typeof vector.serverSpkiSha256 !== "string" ||
      !/^sha256\/[A-Za-z0-9+/]{43}=$/u.test(vector.serverSpkiSha256)
    ) {
      throw new Error(`${label} serverSpkiSha256 is invalid.`);
    }
    fixturePairingRequestId(vector.requestId, label);
    fixtureBase64Url(vector.requesterNonce, `${label} requesterNonce`, 32);
    fixtureBase64Url(vector.hostNonce, `${label} hostNonce`, 32);
    fixtureBase64Url(vector.hostCommitment, `${label} hostCommitment`, 32);
    if (typeof vector.matchCode !== "string" || !/^[0-9]{6}$/u.test(vector.matchCode)) {
      throw new Error(`${label} matchCode must be six digits.`);
    }
  });

  return { ...(section as unknown as AidenRemotePairingRequestsFixture), error };
}

/**
 * One complete run stream: contiguous sequences, with `run.ended` repeating
 * the last event's sequence. The `phone` projection (contract revision 24) is
 * what a phone holding the phone-scoped run subset receives: approvals carry a
 * summary, `canAllow` and offered scopes but never tool details.
 */
/**
 * Revision 61: a typed card on a phone's approval must agree with the summary
 * fields: `canAllow` is exactly whether the card has an allow button, and every
 * offered scope is one the card's buttons offer.
 */
function parsePhoneApprovalCard(payload: Record<string, unknown>, label: string): void {
  if (!hasOwn(payload, "card")) return;
  const card = parseAidenRemoteApprovalCard(payload.card);
  if (payload.canAllow !== approvalCardAllows(card))
    throw new Error(`${label} canAllow must match its card.`);
  if (
    Array.isArray(payload.scopes) &&
    payload.scopes.some((scope) => !approvalCardAllows(card, scope as ToolApprovalScope))
  ) {
    throw new Error(`${label} scopes must be ones its card offers.`);
  }
}

function parsePhoneApprovalCommon(payload: Record<string, unknown>, label: string): void {
  // Revision 39: a display-only card for `schedule:cards` holders; it never changes canAllow.
  if (payload.schedule !== undefined) parseAidenRemoteApprovalSchedule(payload.schedule);
  assertBoundedString(payload, "approvalId", AIDEN_REMOTE_MAX_IDENTIFIER_LENGTH);
  assertBoundedString(payload, "summary", 2_000);
  assertBoundedString(payload, "toolCallId", 128, true);
  assertBoundedString(payload, "toolName", 120);
  if (typeof payload.canAllow !== "boolean") throw new Error(`${label} canAllow must be boolean.`);
  if (payload.scopes !== undefined) {
    if (!payload.canAllow)
      throw new Error(`A deny-only ${label.toLocaleLowerCase("en-US")} offers no scopes.`);
    if (
      !Array.isArray(payload.scopes) ||
      payload.scopes.some((scope) => !["once", "chat", "always"].includes(scope as string))
    ) {
      throw new Error(`${label} scopes are invalid.`);
    }
  }
  parsePhoneApprovalCard(payload, label);
}

/** A phone's `approval_required` run payload (and a gap snapshot's approvals). */
export function parseAidenRemotePhoneRunApproval(value: unknown): Record<string, unknown> {
  if (!isRecord(value)) throw new Error("Phone run approval must be an object.");
  assertExactKeys(
    value,
    ["approvalId", "summary", "toolCallId", "toolName", "canAllow", "scopes", "schedule", "card"],
    "Phone run approval",
  );
  parsePhoneApprovalCommon(value, "Phone run approval");
  return value;
}

/** A phone's own stream approval (`GET /streams/{id}/approval`). */
export function parseAidenRemotePhoneStreamApproval(value: unknown): Record<string, unknown> {
  if (!isRecord(value)) throw new Error("Stream approval must be an object.");
  assertExactKeys(
    value,
    [
      "approvalId",
      "streamId",
      "chatId",
      "summary",
      "toolCallId",
      "toolName",
      "expiresAt",
      "canAllow",
      "scopes",
      "schedule",
      "card",
    ],
    "Stream approval",
  );
  parsePhoneApprovalCommon(value, "Stream approval");
  return value;
}

function parseRunEventSequence(value: unknown, label: string, projection: "host" | "phone"): void {
  if (!Array.isArray(value) || value.length === 0) {
    throw new Error(`${label} must be a non-empty array.`);
  }
  let runStream: string | undefined;
  let runSequence = 0;
  let runEnded = false;
  value.forEach((entry, index) => {
    const event = parseHostEnvelope(entry, `Run event ${index}`, AIDEN_REMOTE_RUN_EVENT_TYPES);
    if (runEnded) throw new Error("A run stream carries nothing after run.ended.");
    runStream ??= event.streamId;
    if (event.streamId !== runStream) throw new Error("A run stream fixture names one run.");
    // run.ended repeats the last event's sequence so a resumed cursor stays valid.
    const expected = event.type === "run.ended" ? runSequence : runSequence + 1;
    if (event.sequence !== expected)
      throw new Error(`Run event ${index} must use sequence ${expected}.`);
    runSequence = event.sequence;
    if (event.type === "run.started") {
      assertExactKeys(event.payload, ["runId", "chatId", "origin"], "Run started");
      if (event.payload.runId !== runStream) throw new Error("run.started names another run.");
    } else if (event.type === "run.ended") {
      assertExactKeys(event.payload, ["runId", "chatId", "state"], "Run ended");
      if (!event.terminal || event.payload.runId !== runStream)
        throw new Error("run.ended must be terminal for its run.");
      if (!["done", "failed", "cancelled"].includes(event.payload.state as string)) {
        throw new Error("run.ended must carry a terminal run state.");
      }
      runEnded = true;
    } else if (event.type === "approval_resolved") {
      assertExactKeys(event.payload, ["approvalId", "decision"], "Approval resolved");
      boundedText(
        event.payload.approvalId,
        "Approval resolved approvalId",
        AIDEN_REMOTE_MAX_IDENTIFIER_LENGTH,
      );
    } else if (event.type === "question_resolved") {
      assertExactKeys(event.payload, ["promptId", "outcome"], "Question resolved");
      boundedText(
        event.payload.promptId,
        "Question resolved promptId",
        AIDEN_REMOTE_MAX_IDENTIFIER_LENGTH,
      );
    } else if (projection === "phone" && event.type === "approval_required") {
      parseAidenRemotePhoneRunApproval(event.payload);
    } else if (
      projection === "phone" &&
      event.type === "snapshot" &&
      Array.isArray(event.payload.approvals)
    ) {
      // A gap snapshot repeats each waiting approval as the phone would have read it.
      event.payload.approvals.forEach((approval) => parseAidenRemotePhoneRunApproval(approval));
    } else if (projection === "phone" && event.type === "question_required") {
      const payload = event.payload;
      assertExactKeys(
        payload,
        ["promptId", "questions", "toolCallId", "expiresAt"],
        "Phone run question",
      );
      assertBoundedString(payload, "promptId", AIDEN_REMOTE_MAX_IDENTIFIER_LENGTH);
      assertBoundedString(payload, "toolCallId", 128);
      if (!parseAskUserQuestions(payload.questions))
        throw new Error("Phone run question questions are invalid.");
      if (payload.expiresAt !== undefined)
        parseStrictRfc3339(requiredString(payload, "expiresAt"), "Question expiry");
    } else if (event.type !== "snapshot") {
      // Content events reuse the `/streams` envelope and validation unchanged.
      parseAidenRemoteStreamEvent(entry);
    }
  });
  if (!runEnded) throw new Error("A run stream fixture ends with run.ended.");
}
const AIDEN_REMOTE_MESSAGES_WINDOW_METADATA_KEYS = [
  "workspaceId",
  "botId",
  "title",
  "providerId",
  "modelId",
  "thinkingLevel",
  "createdAt",
  "updatedAt",
  "titlePending",
] as const;

function parseRevision19Fixture(
  value: Record<string, unknown>,
  context: { instanceId: string; contractRevision: number },
): Required<
  Pick<
    AidenRemoteContractFixture,
    "hostHealth" | "hostFeedEvents" | "runEvents" | "messagesWindow" | "runControlError"
  >
> {
  const health = value.hostHealth;
  if (
    !isRecord(health) ||
    health.ok !== true ||
    health.protocolVersion !== AIDEN_REMOTE_PROTOCOL_VERSION
  ) {
    throw new Error("Fixture host health response is invalid.");
  }
  assertExactKeys(
    health,
    [
      "ok",
      "protocolVersion",
      "instanceId",
      "displayName",
      "platform",
      "contractRevision",
      "pairingRequests",
    ],
    "Fixture host health response",
  );
  if (health.instanceId !== context.instanceId)
    throw new Error("Fixture host health names another instance.");
  boundedText(health.displayName, "Fixture host health displayName", 80);
  if (
    health.platform !== undefined &&
    !(AIDEN_REMOTE_HOST_PLATFORMS as readonly unknown[]).includes(health.platform)
  ) {
    throw new Error("Fixture host health platform is invalid.");
  }
  if (health.contractRevision !== context.contractRevision) {
    throw new Error("Fixture host health contractRevision must match the fixture.");
  }
  if (typeof health.pairingRequests !== "boolean")
    throw new Error("Fixture host health pairingRequests must be boolean.");

  if (!Array.isArray(value.hostFeedEvents) || value.hostFeedEvents.length === 0) {
    throw new Error("Fixture host feed events must be a non-empty array.");
  }
  let feedSequence = -1;
  value.hostFeedEvents.forEach((entry, index) => {
    const event = parseHostEnvelope(
      entry,
      `Host feed event ${index}`,
      AIDEN_REMOTE_HOST_FEED_EVENT_TYPES,
    );
    if (event.streamId !== "host" || event.terminal)
      throw new Error("Host feed events use stream host and never end.");
    if (index === 0 ? event.type !== "snapshot" : event.sequence !== feedSequence + 1) {
      throw new Error(
        "Host feed fixture must open with a snapshot and then advance one sequence at a time.",
      );
    }
    feedSequence = event.sequence;
    if (event.type === "snapshot") {
      assertExactKeys(
        event.payload,
        ["epoch", "sequence", "summaries", "workspaces", "bots"],
        "Host feed snapshot",
      );
      boundedText(event.payload.epoch, "Host feed epoch", 64);
      if (event.payload.sequence !== event.sequence)
        throw new Error("Host feed snapshot sequence must match its envelope.");
      if (
        !Array.isArray(event.payload.summaries) ||
        !Array.isArray(event.payload.workspaces) ||
        !Array.isArray(event.payload.bots)
      ) {
        throw new Error("Host feed snapshot lists must be arrays.");
      }
      event.payload.workspaces.forEach((workspace) =>
        parseHostFeedWorkspaceRepository(workspace, "Host feed workspace"),
      );
      event.payload.bots.forEach((bot) => parseAidenRemoteHostFeedBot(bot));
    } else if (event.type === "workspace.upsert") {
      parseHostFeedWorkspaceRepository(event.payload, "Host feed workspace");
    } else if (event.type === "bot.upsert") {
      parseAidenRemoteHostFeedBot(event.payload);
    } else if (event.type === "run.state") {
      assertExactKeys(
        event.payload,
        [
          "chatId",
          "runId",
          "state",
          "unread",
          ...(hasOwn(event.payload, "attentionSummary") ? ["attentionSummary"] : []),
        ],
        "Host feed run state",
      );
      if (hasOwn(event.payload, "attentionSummary")) {
        // Revision 52: only a waiting run's, for `runs:observe` devices.
        if (event.payload.state !== "needs_approval" && event.payload.state !== "needs_input") {
          throw new Error("Host feed run attentionSummary belongs to a waiting run.");
        }
        const summary = boundedText(
          event.payload.attentionSummary,
          "Host feed run attentionSummary",
          AIDEN_REMOTE_ATTENTION_SUMMARY_MAX,
        );
        if (summary.trim() !== summary)
          throw new Error("Host feed run attentionSummary must be trimmed.");
      }
      boundedText(event.payload.chatId, "Host feed run chatId", AIDEN_REMOTE_MAX_IDENTIFIER_LENGTH);
      boundedText(event.payload.runId, "Host feed runId", AIDEN_REMOTE_MAX_IDENTIFIER_LENGTH);
      if (!(AIDEN_REMOTE_RUN_STATES as readonly unknown[]).includes(event.payload.state)) {
        throw new Error("Host feed run state is invalid.");
      }
      if (typeof event.payload.unread !== "boolean")
        throw new Error("Host feed run unread must be boolean.");
    } else if (event.type.endsWith(".remove")) {
      assertExactKeys(event.payload, ["id"], "Host feed removal");
      boundedText(event.payload.id, "Host feed removal id", AIDEN_REMOTE_MAX_IDENTIFIER_LENGTH);
    }
  });

  parseRunEventSequence(value.runEvents, "Fixture run events", "host");

  const window = value.messagesWindow;
  if (!isRecord(window)) throw new Error("Fixture messages window is invalid.");
  const withMetadata = context.contractRevision >= 23;
  assertExactKeys(
    window,
    [
      "chatId",
      "revision",
      "messages",
      "hasOlder",
      ...(withMetadata ? AIDEN_REMOTE_MESSAGES_WINDOW_METADATA_KEYS : []),
    ],
    "Fixture messages window",
  );
  boundedText(window.chatId, "Messages window chatId", AIDEN_REMOTE_MAX_IDENTIFIER_LENGTH);
  boundedRevision(window.revision, "Messages window revision");
  if (
    !Array.isArray(window.messages) ||
    window.messages.length > AIDEN_REMOTE_CHAT_MESSAGES_WINDOW_MAX_LIMIT
  ) {
    throw new Error("Messages window messages must be a bounded array.");
  }
  if (typeof window.hasOlder !== "boolean")
    throw new Error("Messages window hasOlder must be boolean.");
  if (withMetadata) {
    // Revision 23: the window's metadata is the chat projection's, so it is
    // held to the same rules (paired provider/model, ordered timestamps,
    // Bot transcripts without reasoning).
    const { chatId, hasOlder: _hasOlder, ...projection } = window;
    parseAidenRemoteChatProjection({ ...projection, id: chatId }, "Fixture messages window");
  }

  const runControlError = parseErrorEnvelopeFixture(
    value.runControlError,
    "Fixture run control error",
  );
  return {
    hostHealth: health as unknown as AidenRemoteHostHealth,
    hostFeedEvents: value.hostFeedEvents as AidenRemoteContractFixture["hostFeedEvents"] & object,
    runEvents: value.runEvents as AidenRemoteContractFixture["runEvents"] & object,
    messagesWindow: window as unknown as AidenRemoteContractFixture["messagesWindow"] & object,
    runControlError,
  };
}

export interface AidenSseFrame {
  id: string;
  data: unknown;
}

/**
 * JSON.parse keeps only the last occurrence of a duplicate object key. Scan
 * the raw JSON first so that no duplicate can hide an SSE envelope field.
 * Keys are decoded while scanning, which also catches escaped-equivalent
 * spellings such as "a" and "\\u0061" at every nesting level.
 */
export function parseAidenRemoteJson(
  serialized: string,
  label = "JSON data",
  allowedWireKeys?: ReadonlySet<string>,
): unknown {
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
  assertNoForbiddenWireKeys(parsed, label, allowedWireKeys);
  return parsed;
}

export function parseAidenSseFrames(input: string): AidenSseFrame[] {
  return input
    .split(/\r?\n\r?\n/)
    .filter(Boolean)
    .map((frame) => {
      if (Buffer.byteLength(frame, "utf8") > AIDEN_REMOTE_MAX_SSE_FRAME_BYTES) {
        throw new Error("Aiden SSE frame exceeds the byte limit.");
      }
      let id: string | undefined;
      const data: string[] = [];
      for (const line of frame.split(/\r?\n/)) {
        if (line.startsWith("id:")) id = line.slice(3).trim();
        if (line.startsWith("data:")) data.push(line.slice(5).trimStart());
      }
      if (!id || data.length === 0) throw new Error("Malformed Aiden SSE frame.");
      return { id, data: parseAidenRemoteJson(data.join("\n"), "SSE JSON data") };
    });
}

export function reconcileAidenSseFrames(
  frames: readonly AidenSseFrame[],
  lastEventId: number,
  expectedStreamId: string,
): { events: AidenRemoteStreamEvent[]; reconcileRequired: boolean } {
  if (expectedStreamId.length === 0 || expectedStreamId.length > 128) {
    throw new Error("Aiden SSE expected streamId must be a bounded non-empty string.");
  }
  const events: AidenRemoteStreamEvent[] = [];
  let expected = lastEventId + 1;
  let terminalSeen = false;
  for (const frame of frames) {
    const event = parseAidenRemoteStreamEvent(frame.data);
    const streamId =
      event?.streamId ??
      (isRecord(frame.data) && typeof frame.data.streamId === "string"
        ? frame.data.streamId
        : undefined);
    if (streamId !== expectedStreamId) return { events, reconcileRequired: true };
    const sequence = event?.sequence ?? (isRecord(frame.data) ? frame.data.sequence : undefined);
    if (!Number.isSafeInteger(sequence) || frame.id !== String(sequence))
      return { events, reconcileRequired: true };
    if ((sequence as number) <= lastEventId) continue;
    if (sequence !== expected) return { events, reconcileRequired: true };
    if (terminalSeen) return { events, reconcileRequired: true };
    if (event) {
      events.push(event);
      terminalSeen = event.terminal;
    }
    expected += 1;
  }
  return { events, reconcileRequired: false };
}

export type {
  BotConnectorWatchList,
  BotConnectorWatchView,
  BotConnectorWatchSourceList,
  BotConnectorWatchTestResult,
} from "../../renderer/shared/bot-connector-watches.js";

export type {
  BotOpenWorkSnapshot,
  BotOpenWorkItem,
  BotOpenWorkMutation,
  BotOpenWorkResult,
  BotOpenWorkEvidence,
} from "../../renderer/shared/bot-open-work.js";
export {
  parseBotOpenWorkSnapshot,
  parseBotOpenWorkResult,
  parseBotOpenWorkMutation,
  parseBotOpenWorkEvidence,
} from "../../renderer/shared/bot-open-work.js";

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

/** Revision 71: one Bot's recency, read from the host's live Bot summary. */
export interface AidenRemoteBotRecency {
  /** Epoch milliseconds of the Bot's newest activity. */
  lastActiveAt?: number;
  lastTurnEnd?: AidenRemoteBotLastTurnEnd;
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

/** Revision 71: one Bot's spend this spending period, from the spending ledger. */
export interface AidenRemoteBotSpendRow {
  botId: string;
  spentUsd: number;
  periodStart: string;
  periodEnd: string;
  /** The Bot's monthly limit, or `null` when none applies. */
  limitUsd: number | null;
}

/** Revision 71: `GET /spending/bots?period=current`. Bots with no spend are left out. */
export interface AidenRemoteBotSpendingList {
  /** The current spending period's start; absent only on an empty list from a host that can't say. */
  periodStart?: string;
  bots: AidenRemoteBotSpendRow[];
}

export const AIDEN_REMOTE_BOT_SPENDING_MAX_ROWS = 500;
const MAX_SPEND_USD = 1_000_000_000;

function spendAmount(value: unknown, label: string): number {
  if (typeof value !== "number" || !Number.isFinite(value) || value < 0 || value > MAX_SPEND_USD) {
    throw new Error(`${label} must be a non-negative amount.`);
  }
  return value;
}

export function parseAidenRemoteBotSpendingList(value: unknown): AidenRemoteBotSpendingList {
  if (!isRecord(value)) throw new Error("Bot spending list must be an object.");
  assertExactKeys(value, ["periodStart", "bots"], "Bot spending list");
  if (!Array.isArray(value.bots) || value.bots.length > AIDEN_REMOTE_BOT_SPENDING_MAX_ROWS) {
    throw new Error(`Bot spending list holds at most ${AIDEN_REMOTE_BOT_SPENDING_MAX_ROWS} Bots.`);
  }
  const seen = new Set<string>();
  const bots = value.bots.map((row): AidenRemoteBotSpendRow => {
    if (!isRecord(row)) throw new Error("Bot spending row must be an object.");
    assertExactKeys(
      row,
      ["botId", "spentUsd", "periodStart", "periodEnd", "limitUsd"],
      "Bot spending row",
    );
    const botId = boundedBotId(row.botId, "Bot spending botId");
    if (seen.has(botId)) throw new Error("Bot spending list names a Bot twice.");
    seen.add(botId);
    const spentUsd = spendAmount(row.spentUsd, "Bot spending spentUsd");
    if (spentUsd === 0) throw new Error("Bot spending list leaves out Bots with no spend.");
    const periodStart = dateTimeValue(row.periodStart, "Bot spending periodStart");
    const periodEnd = dateTimeValue(row.periodEnd, "Bot spending periodEnd");
    if (Date.parse(periodEnd) <= Date.parse(periodStart))
      throw new Error("Bot spending period must end after it starts.");
    if (!hasOwn(row, "limitUsd")) throw new Error("Bot spending limitUsd is required.");
    const limitUsd =
      row.limitUsd === null ? null : spendAmount(row.limitUsd, "Bot spending limitUsd");
    return { botId, spentUsd, periodStart, periodEnd, limitUsd };
  });
  return {
    ...(hasOwn(value, "periodStart")
      ? { periodStart: dateTimeValue(value.periodStart, "Bot spending list periodStart") }
      : {}),
    bots,
  };
}

/** Revision 71: the kinds of saved workspace artifact a phone can list. Clients tolerate new kinds. */
export const AIDEN_REMOTE_WORKSPACE_ARTIFACT_KINDS = ["page"] as const;
export type AidenRemoteWorkspaceArtifactKind =
  (typeof AIDEN_REMOTE_WORKSPACE_ARTIFACT_KINDS)[number];
/** Revision 71: the most artifacts one list carries; a workspace holds far fewer. */
export const AIDEN_REMOTE_WORKSPACE_ARTIFACT_LIST_MAX = 100;
export const AIDEN_REMOTE_WORKSPACE_ARTIFACT_TITLE_MAX_CHARS = 120;
const AIDEN_REMOTE_WORKSPACE_ARTIFACT_ID = /^[A-Za-z0-9_-]{1,64}$/u;

/** Revision 71: one saved page in a workspace. Never a path. */
export interface AidenRemoteWorkspaceArtifactSummary {
  id: string;
  title: string;
  kind: AidenRemoteWorkspaceArtifactKind;
  updatedAt: string;
}

/** Revision 71: `GET /workspaces/{id}/artifacts`, newest first. */
export interface AidenRemoteWorkspaceArtifactList {
  artifacts: AidenRemoteWorkspaceArtifactSummary[];
  /** Present when the workspace holds more than the list carries. */
  truncated?: true;
}

export function parseAidenRemoteWorkspaceArtifactList(
  value: unknown,
): AidenRemoteWorkspaceArtifactList {
  if (!isRecord(value)) throw new Error("Workspace artifact list must be an object.");
  assertExactKeys(value, ["artifacts", "truncated"], "Workspace artifact list");
  if (
    !Array.isArray(value.artifacts) ||
    value.artifacts.length > AIDEN_REMOTE_WORKSPACE_ARTIFACT_LIST_MAX
  ) {
    throw new Error(
      `Workspace artifact list holds at most ${AIDEN_REMOTE_WORKSPACE_ARTIFACT_LIST_MAX} artifacts.`,
    );
  }
  if (hasOwn(value, "truncated") && value.truncated !== true)
    throw new Error("Workspace artifact list truncated is sent only as true.");
  const seen = new Set<string>();
  const artifacts = value.artifacts.map((entry): AidenRemoteWorkspaceArtifactSummary => {
    if (!isRecord(entry)) throw new Error("Workspace artifact must be an object.");
    assertExactKeys(entry, ["id", "title", "kind", "updatedAt"], "Workspace artifact");
    const id = boundedText(entry.id, "Workspace artifact id", 64);
    if (!AIDEN_REMOTE_WORKSPACE_ARTIFACT_ID.test(id))
      throw new Error("Workspace artifact id is invalid.");
    if (seen.has(id)) throw new Error("Workspace artifact list names an artifact twice.");
    seen.add(id);
    return {
      id,
      title: boundedText(
        entry.title,
        "Workspace artifact title",
        AIDEN_REMOTE_WORKSPACE_ARTIFACT_TITLE_MAX_CHARS,
      ),
      kind: enumMember(
        entry.kind,
        AIDEN_REMOTE_WORKSPACE_ARTIFACT_KINDS,
        "Workspace artifact kind",
      ),
      updatedAt: dateTimeValue(entry.updatedAt, "Workspace artifact updatedAt"),
    };
  });
  return { artifacts, ...(value.truncated === true ? { truncated: true as const } : {}) };
}

export function isAidenRemoteWorkspaceArtifactId(value: unknown): value is string {
  return typeof value === "string" && AIDEN_REMOTE_WORKSPACE_ARTIFACT_ID.test(value);
}

/** Revision 71: the shapes the phone direction batch adds, as a host sends them. */
export interface AidenRemotePhoneDirectionFixture {
  capabilities: ["bot:last-active", "bot:memory-text"];
  /** A `GET /bots` summary for a `bot:last-active` device. */
  botSummary: AidenRemoteBotSummary;
  /** A `memory_update` entry for a `bot:cards` + `bot:memory-text` device. */
  memoryUpdate: Extract<AidenRemoteBotSessionEntry, { type: "memory_update" }>;
  keepAwake: AidenRemoteKeepAwakeStatus;
  keepAwakeUpdate: AidenRemoteKeepAwakeUpdate;
  /** `GET /server/keep-awake` on a computer that can't keep itself awake. */
  keepAwakeUnsupported: AidenRemoteKeepAwakeStatus;
  botSpending: AidenRemoteBotSpendingList;
  workspaceArtifacts: AidenRemoteWorkspaceArtifactList;
}

export function parseAidenRemotePhoneDirectionFixture(
  value: unknown,
): AidenRemotePhoneDirectionFixture {
  if (!isRecord(value)) throw new Error("Phone direction fixture must be an object.");
  assertExactKeys(
    value,
    [
      "capabilities",
      "botSummary",
      "memoryUpdate",
      "keepAwake",
      "keepAwakeUpdate",
      "keepAwakeUnsupported",
      "botSpending",
      "workspaceArtifacts",
    ],
    "Phone direction fixture",
  );
  const expected = [
    ...AIDEN_REMOTE_BOT_LAST_ACTIVE_CAPABILITIES,
    ...AIDEN_REMOTE_BOT_MEMORY_TEXT_CAPABILITIES,
  ];
  if (!Array.isArray(value.capabilities) || value.capabilities.join(",") !== expected.join(",")) {
    throw new Error("Phone direction fixture must name bot:last-active and bot:memory-text.");
  }
  const botSummary = parseAidenRemoteBotSummary(value.botSummary);
  if (botSummary.lastActiveAt === undefined)
    throw new Error("Phone direction Bot summary must carry lastActiveAt.");
  const memoryUpdate = parseAidenRemoteBotSessionEntry(value.memoryUpdate);
  if (memoryUpdate.type !== "memory_update" || memoryUpdate.text === undefined) {
    throw new Error("Phone direction memoryUpdate must be a memory_update entry with text.");
  }
  const keepAwake = parseAidenRemoteKeepAwakeStatus(value.keepAwake);
  if (!keepAwake.supported) throw new Error("Phone direction keepAwake must be a supported host.");
  const keepAwakeUnsupported = parseAidenRemoteKeepAwakeStatus(value.keepAwakeUnsupported);
  if (keepAwakeUnsupported.supported)
    throw new Error("Phone direction keepAwakeUnsupported must be an unsupported host.");
  if (!isRecord(value.keepAwakeUpdate))
    throw new Error("Phone direction keepAwakeUpdate must be an object.");
  assertExactKeys(
    value.keepAwakeUpdate,
    ["enabled", "confirmedForeground"],
    "Phone direction keepAwakeUpdate",
  );
  if (value.keepAwakeUpdate.confirmedForeground !== true) {
    throw new Error("Phone direction keepAwakeUpdate must confirm the foreground switch.");
  }
  const keepAwakeUpdate: AidenRemoteKeepAwakeUpdate = {
    enabled: requiredBooleanValue(
      value.keepAwakeUpdate.enabled,
      "Phone direction keepAwakeUpdate enabled",
    ),
    confirmedForeground: true,
  };
  const botSpending = parseAidenRemoteBotSpendingList(value.botSpending);
  if (botSpending.bots.length === 0 || botSpending.periodStart === undefined) {
    throw new Error("Phone direction botSpending must carry a period and at least one Bot.");
  }
  if (botSpending.bots.some((row) => row.periodStart !== botSpending.periodStart)) {
    throw new Error("Phone direction botSpending rows share the list's period.");
  }
  const workspaceArtifacts = parseAidenRemoteWorkspaceArtifactList(value.workspaceArtifacts);
  if (workspaceArtifacts.artifacts.length === 0)
    throw new Error("Phone direction workspaceArtifacts must list a page.");
  const times = workspaceArtifacts.artifacts.map((artifact) => Date.parse(artifact.updatedAt));
  if (times.some((time, index) => index > 0 && time > times[index - 1]!)) {
    throw new Error("Phone direction workspaceArtifacts are newest first.");
  }
  return {
    capabilities: ["bot:last-active", "bot:memory-text"],
    botSummary,
    memoryUpdate,
    keepAwake,
    keepAwakeUpdate,
    keepAwakeUnsupported,
    botSpending,
    workspaceArtifacts,
  };
}

// ---------------------------------------------------------------------------
// Contract revision 73: seamless desktop ↔ mobile sync.
// ---------------------------------------------------------------------------

/** Revision 73: invalidation hint domains emitted on `GET /inbox/events`. */
export const AIDEN_REMOTE_INBOX_HINT_DOMAINS = [
  "chats",
  "bots",
  "workspaces",
  "runs",
  "models",
  "schedules",
  "keep_awake",
  "routine_feed",
] as const;

export type AidenRemoteInboxHintDomain = (typeof AIDEN_REMOTE_INBOX_HINT_DOMAINS)[number];

/** Revision 73: one event frame on `GET /inbox/events`. */
export type AidenRemoteInboxHintEvent =
  | {
      protocolVersion: typeof AIDEN_REMOTE_PROTOCOL_VERSION;
      type: "ready";
    }
  | {
      protocolVersion: typeof AIDEN_REMOTE_PROTOCOL_VERSION;
      type: "hint";
      domains: AidenRemoteInboxHintDomain[];
    };

export function parseAidenRemoteInboxHintEvent(value: unknown): AidenRemoteInboxHintEvent {
  if (!isRecord(value)) throw new Error("Inbox hint event must be an object.");
  if (value.protocolVersion !== AIDEN_REMOTE_PROTOCOL_VERSION) {
    throw new Error("Inbox hint event protocolVersion is invalid.");
  }
  if (value.type === "ready") {
    assertExactKeys(value, ["protocolVersion", "type"], "Inbox hint ready event");
    return {
      protocolVersion: AIDEN_REMOTE_PROTOCOL_VERSION,
      type: "ready",
    };
  }
  if (value.type === "hint") {
    assertExactKeys(value, ["protocolVersion", "type", "domains"], "Inbox hint event");
    if (
      !Array.isArray(value.domains) ||
      value.domains.length < 1 ||
      value.domains.length > AIDEN_REMOTE_INBOX_HINT_DOMAINS.length
    ) {
      throw new Error("Inbox hint event domains must be a non-empty bounded list.");
    }
    const seen = new Set<AidenRemoteInboxHintDomain>();
    const domains: AidenRemoteInboxHintDomain[] = [];
    for (const entry of value.domains) {
      const domain = enumMember(entry, AIDEN_REMOTE_INBOX_HINT_DOMAINS, "Inbox hint domain");
      if (seen.has(domain)) throw new Error(`Inbox hint domain "${domain}" is duplicated.`);
      seen.add(domain);
      domains.push(domain);
    }
    return {
      protocolVersion: AIDEN_REMOTE_PROTOCOL_VERSION,
      type: "hint",
      domains,
    };
  }
  throw new Error("Inbox hint event type is invalid.");
}

/** Revision 73: `GET /chats/{chatId}/runs/current/prompt` response. */
export interface AidenRemoteCurrentRunPromptProjection {
  protocolVersion: typeof AIDEN_REMOTE_PROTOCOL_VERSION;
  chatId: string;
  runId: string | null;
  state: AidenRemoteRunState | null;
  approvals: Record<string, unknown>[];
  questions: Record<string, unknown>[];
}

export function parseAidenRemoteCurrentRunPromptProjection(
  value: unknown,
): AidenRemoteCurrentRunPromptProjection {
  if (!isRecord(value)) throw new Error("Current run prompt snapshot must be an object.");
  assertExactKeys(
    value,
    ["protocolVersion", "chatId", "runId", "state", "approvals", "questions"],
    "Current run prompt snapshot",
  );
  if (value.protocolVersion !== AIDEN_REMOTE_PROTOCOL_VERSION) {
    throw new Error("Current run prompt snapshot protocolVersion is invalid.");
  }
  const chatId = boundedText(
    value.chatId,
    "Current run prompt chatId",
    AIDEN_REMOTE_MAX_IDENTIFIER_LENGTH,
  );
  const runId =
    value.runId === null
      ? null
      : boundedText(value.runId, "Current run prompt runId", AIDEN_REMOTE_MAX_IDENTIFIER_LENGTH);
  const state =
    value.state === null
      ? null
      : enumMember(value.state, AIDEN_REMOTE_RUN_STATES, "Current run prompt state");
  if ((runId === null) !== (state === null)) {
    throw new Error("Current run prompt runId and state must both be null or both be present.");
  }
  if (!Array.isArray(value.approvals) || !value.approvals.every((item) => isRecord(item))) {
    throw new Error("Current run prompt approvals must be a list of objects.");
  }
  if (!Array.isArray(value.questions) || !value.questions.every((item) => isRecord(item))) {
    throw new Error("Current run prompt questions must be a list of objects.");
  }
  if (runId === null && (value.approvals.length > 0 || value.questions.length > 0)) {
    throw new Error("Current run prompt without an active run must carry no prompts.");
  }
  assertNoForbiddenWireKeys(value, "Current run prompt snapshot");
  return {
    protocolVersion: AIDEN_REMOTE_PROTOCOL_VERSION,
    chatId,
    runId,
    state,
    approvals: value.approvals as Record<string, unknown>[],
    questions: value.questions as Record<string, unknown>[],
  };
}

export interface AidenRemoteSeamlessSyncFixture {
  capabilities: [
    (typeof AIDEN_REMOTE_INBOX_EVENTS_CAPABILITIES)[number],
    (typeof AIDEN_REMOTE_RUN_PROMPT_SNAPSHOT_CAPABILITIES)[number],
  ];
  inboxEvents: AidenRemoteInboxHintEvent[];
  currentRunPrompt: {
    waiting: AidenRemoteCurrentRunPromptProjection;
    idle: AidenRemoteCurrentRunPromptProjection;
  };
}

export function parseAidenRemoteSeamlessSyncFixture(
  value: unknown,
): AidenRemoteSeamlessSyncFixture {
  const section = requiredFixtureRecord(value, "Seamless sync fixture", [
    "capabilities",
    "inboxEvents",
    "currentRunPrompt",
  ]);
  const expectedCapabilities = [
    ...AIDEN_REMOTE_INBOX_EVENTS_CAPABILITIES,
    ...AIDEN_REMOTE_RUN_PROMPT_SNAPSHOT_CAPABILITIES,
  ];
  if (
    !Array.isArray(section.capabilities) ||
    section.capabilities.join(",") !== expectedCapabilities.join(",")
  ) {
    throw new Error("Seamless sync fixture must name inbox:events and runs:prompt-snapshot.");
  }
  if (!Array.isArray(section.inboxEvents) || section.inboxEvents.length < 2) {
    throw new Error("Seamless sync fixture inboxEvents must include ready and hint events.");
  }
  const inboxEvents = section.inboxEvents.map((event) => parseAidenRemoteInboxHintEvent(event));
  if (inboxEvents[0]?.type !== "ready") {
    throw new Error("Seamless sync fixture inboxEvents must start with a ready event.");
  }
  if (!inboxEvents.some((event) => event.type === "hint")) {
    throw new Error("Seamless sync fixture inboxEvents must include a hint event.");
  }
  const promptSection = requiredFixtureRecord(
    section.currentRunPrompt,
    "Seamless sync currentRunPrompt fixture",
    ["waiting", "idle"],
  );
  const waiting = parseAidenRemoteCurrentRunPromptProjection(promptSection.waiting);
  if (
    waiting.runId === null ||
    waiting.state === null ||
    (waiting.approvals.length === 0 && waiting.questions.length === 0)
  ) {
    throw new Error(
      "Seamless sync waiting prompt fixture must carry an active run and pending prompt.",
    );
  }
  const idle = parseAidenRemoteCurrentRunPromptProjection(promptSection.idle);
  if (
    idle.runId !== null ||
    idle.state !== null ||
    idle.approvals.length > 0 ||
    idle.questions.length > 0
  ) {
    throw new Error(
      "Seamless sync idle prompt fixture must carry null runId/state and empty prompt lists.",
    );
  }
  return {
    capabilities: [
      AIDEN_REMOTE_INBOX_EVENTS_CAPABILITIES[0],
      AIDEN_REMOTE_RUN_PROMPT_SNAPSHOT_CAPABILITIES[0],
    ],
    inboxEvents,
    currentRunPrompt: { waiting, idle },
  };
}

export interface AidenRemotePushPreferences {
  needsAnswer: boolean;
  responseReady: boolean;
  runFailed: boolean;
  botNeedsMe: boolean;
  scheduledTasks: boolean;
  showMessageText: boolean;
}

export interface AidenRemotePushRegistration {
  platform: "ios" | "android";
  token: string;
  environment?: "production" | "development";
  previewKey: string;
  preferences: AidenRemotePushPreferences;
}

export interface AidenRemoteLiveActivityToken {
  token: string;
}

const PUSH_IOS_HEX_TOKEN = /^[0-9a-fA-F]{32,512}$/u;
const PUSH_PREVIEW_KEY_BASE64 = /^[A-Za-z0-9+/]{43}=$/u;
const PUSH_PREFERENCE_KEYS = [
  "needsAnswer",
  "responseReady",
  "runFailed",
  "botNeedsMe",
  "scheduledTasks",
  "showMessageText",
] as const;

export function parseAidenRemotePushRegistration(value: unknown): AidenRemotePushRegistration {
  const record = isRecord(value) ? value : null;
  if (!record) throw new Error("Push registration must be a JSON object.");
  const platform = record.platform;
  if (platform !== "ios" && platform !== "android") {
    throw new Error("Push registration platform must be ios or android.");
  }
  const required =
    platform === "ios"
      ? (["platform", "token", "environment", "previewKey", "preferences"] as const)
      : (["platform", "token", "previewKey", "preferences"] as const);
  if (!hasExactKeys(record, required)) {
    throw new Error("Push registration has missing or unexpected fields.");
  }
  const token = record.token;
  if (typeof token !== "string" || token.length === 0 || token.length > 4096) {
    throw new Error("Push token must be a non-empty string up to 4096 characters.");
  }
  if (platform === "ios" && !PUSH_IOS_HEX_TOKEN.test(token)) {
    throw new Error("iOS push token must be a hexadecimal string.");
  }
  let environment: "production" | "development" | undefined;
  if (platform === "ios") {
    if (record.environment !== "production" && record.environment !== "development") {
      throw new Error("iOS push registration requires environment production or development.");
    }
    environment = record.environment;
  }
  const previewKey = record.previewKey;
  if (typeof previewKey !== "string" || !PUSH_PREVIEW_KEY_BASE64.test(previewKey)) {
    throw new Error("Push previewKey must be base64 encoding of 32 bytes.");
  }
  if (Buffer.from(previewKey, "base64").byteLength !== 32) {
    throw new Error("Push previewKey must decode to exactly 32 bytes.");
  }
  const prefsRecord = isRecord(record.preferences) ? record.preferences : null;
  if (!prefsRecord || !hasExactKeys(prefsRecord, PUSH_PREFERENCE_KEYS)) {
    throw new Error("Push preferences must contain the exact boolean flags.");
  }
  for (const key of PUSH_PREFERENCE_KEYS) {
    if (typeof prefsRecord[key] !== "boolean") {
      throw new Error(`Push preference ${key} must be a boolean.`);
    }
  }
  return {
    platform,
    token,
    ...(environment !== undefined ? { environment } : {}),
    previewKey,
    preferences: {
      needsAnswer: prefsRecord.needsAnswer as boolean,
      responseReady: prefsRecord.responseReady as boolean,
      runFailed: prefsRecord.runFailed as boolean,
      botNeedsMe: prefsRecord.botNeedsMe as boolean,
      scheduledTasks: prefsRecord.scheduledTasks as boolean,
      showMessageText: prefsRecord.showMessageText as boolean,
    },
  };
}

export function parseAidenRemoteLiveActivityToken(value: unknown): AidenRemoteLiveActivityToken {
  const record = isRecord(value) ? value : null;
  if (!record || !hasExactKeys(record, ["token"])) {
    throw new Error("Live Activity token payload must contain only token.");
  }
  if (typeof record.token !== "string" || !PUSH_IOS_HEX_TOKEN.test(record.token)) {
    throw new Error("Live Activity token must be a hexadecimal string.");
  }
  return { token: record.token };
}
