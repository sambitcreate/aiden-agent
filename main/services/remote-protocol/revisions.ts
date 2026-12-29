import { BOT_MEMORY_LIMITS } from "../../../renderer/shared/bot-memory.js";
import { BOT_ISSUE_LIMITS } from "../../../renderer/shared/bot-issues.js";
import {
  type AidenRemoteHostCapability,
  type AidenRemoteHostPlatform,
  type AidenRemoteChatAgentState,
} from "./types.js";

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

export const AIDEN_REMOTE_MAX_IDENTIFIER_LENGTH = 128;

export const AIDEN_REMOTE_MAX_ENDPOINT_UTF8_BYTES = 2_048;

export const AIDEN_REMOTE_MAX_ENDPOINT_PORT = 65_535;

export const AIDEN_REMOTE_MAX_JSON_NESTING_DEPTH = 128;

export const AIDEN_REMOTE_MAX_JSON_OBJECT_KEYS = 16_384;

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

export const AIDEN_REMOTE_RUN_INPUT_MODES = ["steer", "queue"] as const;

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

/** Which folder a turn's `workspace_unavailable` found missing. */
export const AIDEN_REMOTE_WORKSPACE_UNAVAILABLE_REASONS = [
  "folder_missing",
  "worktree_missing",
] as const;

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

export const AIDEN_REMOTE_CHAT_TASK_UNAVAILABLE_REASONS = [
  "storage_not_enabled",
  "invalid_snapshot",
  "unsupported",
] as const;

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

export const AIDEN_REMOTE_CHAT_AGENT_ACCEPTANCE_STATUSES = [
  "pending",
  "pending_review",
  "accepted",
  "rejected",
] as const;

export const AIDEN_REMOTE_CHAT_AGENT_NOTICES = [
  "task_truncated",
  "report_truncated",
  "display_filtered",
] as const;

export const AIDEN_REMOTE_CHAT_AGENT_ROSTER_UNAVAILABLE_REASONS = [
  "unsupported",
  "invalid_snapshot",
] as const;

export const AIDEN_REMOTE_CHAT_AGENT_WORKTREE_DISPOSITIONS = [
  "active",
  "cleaned",
  "retained_dirty",
  "retained_commits",
  "discarded",
] as const;

export const AIDEN_REMOTE_CHAT_AGENT_EXECUTIONS = ["foreground", "background"] as const;

export const AIDEN_REMOTE_CHAT_AGENT_QUESTION_KINDS = [
  "need_decision",
  "interview_request",
] as const;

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

export const AIDEN_REMOTE_BOT_SESSION_BLOCKED_REASONS = ["access_changed", "bot_missing"] as const;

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

export const AIDEN_REMOTE_BOT_LAST_TURN_ENDS = ["failed", "stopped"] as const;

/**
 * Retired in contract revision 27: the host never emits `openingGreeting`,
 * and accepts and ignores it in `POST /bots` and `PATCH /bots/{botId}` bodies
 * because older phones send it with every Advanced save.
 */
export const AIDEN_REMOTE_IGNORED_BOT_IDENTITY_FIELDS = ["openingGreeting"] as const;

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

/** Revision 45: the image types a Bot can share (`share_image` accepts PNG and JPEG). */
export const AIDEN_REMOTE_BOT_SHARED_IMAGE_MIME_TYPES = ["image/png", "image/jpeg"] as const;

/** Revision 45: the largest image a session image read returns (the desktop's inline image limit). */
export const AIDEN_REMOTE_BOT_SHARED_IMAGE_MAX_BYTES = 8 * 1024 * 1024;

/** Revision 45: the longest image name on the wire. */
export const AIDEN_REMOTE_BOT_SHARED_IMAGE_NAME_MAX_CHARS = 255;

export const AIDEN_REMOTE_BOT_ROUTINE_PROPOSAL_STATUSES = [
  "pending",
  "accepted",
  "dismissed",
] as const;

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

/** Error codes of `POST /bots/{botId}/memory/edits`. */
export const AIDEN_REMOTE_BOT_MEMORY_EDIT_ERRORS = [
  { status: 404, code: "memory_entry_not_found" },
  { status: 422, code: "memory_over_budget" },
  { status: 422, code: "memory_blocked" },
] as const;

export const AIDEN_REMOTE_BOT_ROUTINE_NOTIFICATION_KINDS = [
  "routine",
  "issue",
  "peer",
  "message",
] as const;

// --- Contract revision 30: Bot chat activity.

export const AIDEN_REMOTE_BOT_ACTIVITY_APP_MAX_CHARS = 40;

export const AIDEN_REMOTE_BOT_QUEUED_MAX = 20;

export const AIDEN_REMOTE_BOT_WHEN_BUSY_MODES = ["steer", "queue"] as const;

export const AIDEN_REMOTE_BOT_ACTIVITY_PHASE = /^[a-z][a-z_]{0,31}$/u;

export const AIDEN_REMOTE_BOT_SUBMISSION_ID = /^[A-Za-z0-9._:-]{1,64}$/u;

export const AIDEN_REMOTE_BOT_ALLOWED_PAGE_SIZE = 50;

export const AIDEN_REMOTE_BOT_HANDOFF_KINDS = ["action", "sign_in"] as const;

export const AIDEN_REMOTE_BOT_HANDOFF_OUTCOMES = ["done", "skipped"] as const;

// --- Contract revision 42: Bot issues on phones (`bot:issues`).

/** Host issue kinds; access_needed requires the revision-55 opt-in. */
export const AIDEN_REMOTE_BOT_ISSUE_KINDS = [
  "preflight_failed",
  "routine_failed",
  "routine_paused",
  "run_stalled",
  "access_needed",
] as const;

/** How many issues one session projects (the store keeps up to 8 open and 50 settled). */
export const AIDEN_REMOTE_BOT_ISSUE_MAX =
  BOT_ISSUE_LIMITS.openPerBot + BOT_ISSUE_LIMITS.retainedResolved;

export const AIDEN_REMOTE_BOT_SESSION_PAGE_DEFAULT_LIMIT = 50;

export const AIDEN_REMOTE_BOT_QUEUED_WITHDRAW_OUTCOMES = ["withdrawn", "started", "gone"] as const;

export const AIDEN_REMOTE_BOT_ROUTINE_RESULTS = [
  "success",
  "error",
  "silent",
  "blocked",
  "skipped",
] as const;

export const AIDEN_REMOTE_PRIVATE_CHILD_PROJECTION_BASES = [
  "children",
  "subagents",
  "subagent",
  "child",
] as const;

export const AIDEN_REMOTE_PRIVATE_CHILD_PROJECTION_PARTS = [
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

export const AIDEN_REMOTE_PRIVATE_BOT_FIXTURE_ROOTS = new Set([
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

export const AIDEN_REMOTE_PRIVATE_CHAT_SUMMARY_KEYS = new Set([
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

export const AIDEN_REMOTE_SNAPSHOT_REASONS = ["gap", "reset"] as const;

/** The longest `preview` a host feed Bot row carries (revision 66). */
export const AIDEN_REMOTE_HOST_FEED_BOT_PREVIEW_MAX = 140;

/**
 * Public invocable-skill contract (version 1). Entries are the same bounded,
 * renderer-safe `SkillCatalogEntry` projection the desktop slash palette
 * consumes: an opaque invocation lease plus safe display metadata — never skill
 * paths, instructions, fingerprints, or registry internals. A lease is
 * workspace- and registry-revision-bound and may only be redeemed on the turn
 * route by a device holding `skills:invoke`.
 */
export const AIDEN_REMOTE_SKILL_SOURCES = ["builtin", "configured", "workspace", "global"] as const;

export const AIDEN_REMOTE_SKILL_MAX_ENTRIES = 500;

export const AIDEN_REMOTE_SKILL_INVOCATION_ID_MAX_LENGTH = 64;

export const AIDEN_REMOTE_SKILL_NAME_MAX_LENGTH = 80;

export const AIDEN_REMOTE_SKILL_DESCRIPTION_MAX_LENGTH = 240;

export const AIDEN_REMOTE_SKILL_UNAVAILABLE_REASON_MAX_LENGTH = 160;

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

export const AIDEN_REMOTE_BOT_MESSAGE_MAX_ATTACHMENTS = 10;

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

/** Longest message text `POST /chats/{chatId}/worktree` takes; only its first words name the branch. */
export const AIDEN_REMOTE_MAX_NEW_WORKTREE_TEXT = 4_000;

/**
 * Tags a phone may send through the input socket: touch, button, orientation,
 * hardware keyboard. The simulator relay enforces this on every phone frame.
 */
export const MOBILE_SIMULATOR_INPUT_TAGS: ReadonlySet<number> = new Set([0x03, 0x04, 0x07, 0x0d]);

// ---------------------------------------------------------------------------
// Contract revision 71: the phone direction batch.
// ---------------------------------------------------------------------------

/** Revision 71: the operating system `GET /server`'s `host` names. */
export const AIDEN_REMOTE_SERVER_HOST_PLATFORMS = ["darwin", "linux", "other"] as const;

/** Revision 71: `desktop` is the Aiden app; `server` is the headless `aiden serve`. */
export const AIDEN_REMOTE_SERVER_HOST_KINDS = ["desktop", "server"] as const;

export const AIDEN_REMOTE_BOT_SPENDING_MAX_ROWS = 500;

/** Revision 71: the kinds of saved workspace artifact a phone can list. Clients tolerate new kinds. */
export const AIDEN_REMOTE_WORKSPACE_ARTIFACT_KINDS = ["page"] as const;

/** Revision 71: the most artifacts one list carries; a workspace holds far fewer. */
export const AIDEN_REMOTE_WORKSPACE_ARTIFACT_LIST_MAX = 100;

export const AIDEN_REMOTE_WORKSPACE_ARTIFACT_TITLE_MAX_CHARS = 120;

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
