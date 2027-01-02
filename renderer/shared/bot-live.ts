import type { BotPlanView } from "./bot-plans.js";
import type { BotPendingAccessRequest } from "./bot-access-requests.js";
import type { BotMessageStatusEntryData } from "./bot-messages.js";
// The renderer's view of a Bot's one durable conversation (plan Task 1.4).
//
// Main projects the Pi Durable transcript into these entries and streams them
// over `bots:live:event`; `bots:live:subscribe` returns a full snapshot. Every
// event carries `(epoch, seq)`: `epoch` changes whenever the Bot's session is
// reopened, and `seq` increases by one per event within an epoch. A client
// that sees a different epoch or a gap re-subscribes for a fresh snapshot.

import type { BotSessionState } from "../../main/services/bot-runtime/bot-session-service.js";
import type { BotActivityPhase, BotToolPhase } from "./bot-activity.js";
import type { ConnectCardEntry } from "./bot-connections.js";
import type { AskUserQuestionV1 } from "./ask-user-question.js";
import type { BotMemorySource, BotMemoryTarget } from "./bot-memory.js";
import type { BotIssue, BotIssueResolution } from "./bot-issues.js";
import type {
  BotRoutineProposalEntryData,
  BotRoutineProposalStatus,
} from "./bot-routine-proposals.js";
import {
  botHandoffResultLine,
  type BotHandoffKind,
  type BotHandoffOutcome,
  type BotPendingHandoff,
} from "./bot-handoffs.js";

export type { BotSessionState };

/** The exact reply a routine gives when it has nothing new; kept, never shown. */
export const BOT_SILENT_REPLY = "[SILENT]";

const SILENT_REPLY_MAX_CHARS = 32;
const SILENT_REPLY_PHRASES = [
  "silent",
  "no update",
  "no updates",
  "routine no update",
  "no reply",
] as const;
const SILENT_REPLY_PHRASE_SET: ReadonlySet<string> = new Set(SILENT_REPLY_PHRASES);
const SILENT_REPLY_OPENER_RE = /^[([<{`]/u;
const SILENT_REPLY_BRACKETS_ONLY_RE = /^[()[\]{}<>\s]+$/u;
const SILENT_REPLY_JOINED_TOKEN_RE = /^[a-z]+(?:[_-][a-z]+)+$/iu;

function normalizeSilentPhrase(text: string): string {
  return text
    .toLowerCase()
    .replace(/[^a-z0-9]+/gu, " ")
    .trim();
}

/**
 * Matches exact `[SILENT]` plus short marker-shaped lookalikes (<= 32 chars),
 * such as `[silent]`, `[[SILENT]]`, `[NO_UPDATE]`, `(no update)`, `[[]]`, or
 * `<!-- routine_no_update -->`, while keeping genuine short prose visible.
 */
export function isSilentReply(text: string): boolean {
  const trimmed = text.trim();
  if (!trimmed) return false;
  if (trimmed === BOT_SILENT_REPLY) return true;
  if (trimmed.length > SILENT_REPLY_MAX_CHARS) return false;
  if (SILENT_REPLY_BRACKETS_ONLY_RE.test(trimmed)) return true;
  if (!SILENT_REPLY_OPENER_RE.test(trimmed) && !SILENT_REPLY_JOINED_TOKEN_RE.test(trimmed)) {
    return false;
  }
  return SILENT_REPLY_PHRASE_SET.has(normalizeSilentPhrase(trimmed));
}

/**
 * True while an in-flight streaming partial starts with a marker opener and
 * could still complete into a silent reply within 32 characters.
 */
export function mayBecomeSilentReply(text: string): boolean {
  const trimmed = text.trim();
  if (!trimmed || trimmed.length > SILENT_REPLY_MAX_CHARS) return false;
  if (!SILENT_REPLY_OPENER_RE.test(trimmed)) return false;
  if (isSilentReply(trimmed)) return true;
  const normalized = normalizeSilentPhrase(trimmed);
  if (!normalized) return true;
  return SILENT_REPLY_PHRASES.some((phrase) => phrase.startsWith(normalized));
}

/** A question the Bot is waiting on: the A–E quick-reply card. One per Bot at a time. */
export interface BotPendingQuestion {
  botId: string;
  /** The durable wait id; the answer is posted against it. */
  waitId: string;
  toolCallId: string;
  questions: AskUserQuestionV1[];
}

/**
 * `details` of an answered Bot `ask_user_question` tool result: what the person
 * chose, as shown in the transcript (`summarizeAskUserQuestionResponse`).
 */
export interface BotQuestionAnswerDetails {
  answerText: string;
}

/** The person-facing answer text of a question tool result, or undefined. */
export function botQuestionAnswerText(details: unknown): string | undefined {
  if (details === null || typeof details !== "object" || Array.isArray(details)) return undefined;
  const text = (details as { answerText?: unknown }).answerText;
  return typeof text === "string" && text.trim().length > 0 ? text : undefined;
}

export interface BotTranscriptToolCall {
  id: string;
  name: string;
  /** The phase this call puts its Bot in (`botToolPhase`). */
  kind: BotToolPhase;
  /** Past tense, for recaps: "Read 1 file", "Used Notion". */
  label: string;
  /** A short, safe object of the action, built and redacted in main. */
  detail?: string;
  /** The connection's display label, for connection tools. */
  app?: string;
}

/**
 * How a tool call ended. `blocked`: the Bot's access or the person refused it
 * before it ran. `stopped`: the person stopped the reply, or the app restarted,
 * while it ran; not a problem to report.
 */
export type BotToolResultStatus = "ok" | "failed" | "blocked" | "stopped";

export type BotTranscriptEntry =
  | {
      id: string;
      type: "peer";
      exchangeId: string;
      direction: "sent" | "received";
      peerBotId: string;
      peerName: string;
      messageKind: "request" | "question" | "status" | "fyi" | "result";
      final?: true;
      at?: number;
    }
  | {
      id: string;
      type: "bot_message";
      kind: "request" | "reply";
      botId: string;
      botName: string;
      text: string;
      at?: number;
    }
  | { id: string; type: "bot_message_status"; data: BotMessageStatusEntryData; at?: number }
  | {
      id: string;
      type: "user";
      text: string;
      imageCount: number;
      at?: number;
    }
  /** The input of a routine run, shown as a label instead of a bubble. */
  | {
      id: string;
      type: "routine";
      label: string;
      text: string;
      at?: number;
    }
  | {
      id: string;
      type: "assistant";
      text: string;
      toolCalls: BotTranscriptToolCall[];
      stopReason: "stop" | "length" | "toolUse" | "error" | "aborted" | "other";
      errorMessage?: string;
      at?: number;
    }
  | {
      id: string;
      type: "tool_result";
      toolCallId: string;
      toolName: string;
      isError: boolean;
      status: BotToolResultStatus;
      /** From the answer that made the call to its result. */
      durationMs?: number;
      at?: number;
    }
  | {
      id: string;
      type: "notice";
      notice: "interrupted" | "session_reset";
    }
  | {
      id: string;
      type: "connect_card";
      card: ConnectCardEntry;
    }
  /** The person's answer to an A–E question, shown where the question was. */
  | {
      id: string;
      type: "question_answer";
      text: string;
      at?: number;
    }
  /**
   * The person's answer to a hand-off card, shown on their side of the chat:
   * "You did this: …", "You skipped this: …" or "You signed in to …".
   * Id `handoff:<toolCallId>`; a later answer for a call id the provider
   * reused in another turn is `handoff:<toolCallId>:<entry id>`.
   */
  | {
      id: string;
      type: "handoff_result";
      kind: BotHandoffKind;
      outcome: BotHandoffOutcome;
      action: string;
      note?: string;
      origin?: string;
      at?: number;
    }
  /**
   * A file the Bot wrote or edited in its folder (host-confirmed by the tool
   * result, never inferred from text). Shown as a chip that opens Files.
   */
  | {
      id: string;
      type: "file";
      /** Path inside the Bot's folder, `/`-separated. */
      path: string;
      operation: "written" | "edited";
      at?: number;
    }
  /** An image the Bot shared (`share_image`), shown as an image chip. */
  | {
      id: string;
      type: "shared_image";
      name: string;
      mimeType: string;
      size: number;
      /** Base64 bytes. */
      data: string;
    }
  /**
   * A reply that failed after the retry policy gave up (spec §10). Shown as
   * "I couldn't finish that reply." with Retry, which sends `retryText` again
   * as a new message with a new request id. `retryText` is null when the turn
   * had no typed message to resend (a routine, the self-intro, photos only).
   */
  | {
      id: string;
      type: "failed_turn";
      retryText: string | null;
      /** The model's error, for the Mac only; never sent to phones. */
      errorMessage?: string;
      at?: number;
    }
  /** A quiet "Memory updated" line after the Bot saved something. */
  | {
      id: string;
      type: "memory_update";
      targets: BotMemoryTarget[];
      source: BotMemorySource;
      /** What an in-turn save wrote (its added and replaced entries), at most one entry's length. */
      text?: string;
      at?: number;
    }
  /** A routine the Bot suggested; the person approves or dismisses it. */
  | {
      id: string;
      type: "routine_proposal";
      proposal: BotRoutineProposalEntryData;
      status: BotRoutineProposalStatus;
      routineId?: string;
      /** The revised card that replaced this one (status dismissed). */
      supersededBy?: string;
      at?: number;
    }
  /** A lesson from a routine's runs, waiting for Keep; or a Learned line from a correction; or a tidy. */
  | {
      id: string;
      type: "lesson_proposal" | "lesson_learned";
      lesson: import("./bot-lessons.js").BotLessonCardData;
      status: "pending" | "active" | "dismissed" | "retired";
      at?: number;
    }
  | { id: string; type: "memory_tidy"; changeId?: string; at?: number }
  /** A wake-up the Bot set for itself (`wake_up`); the chip reads from the Bot's routines whether it is still waiting. */
  | { id: string; type: "wake_up"; wakeUpId: string; fireAt: number; at?: number }
  /**
   * A change the Bot made to its own settings (`update_bot`): a receipt with
   * Undo when the person started the run, else a held card with Apply / Edit /
   * Dismiss. `status` is `pending` until answered.
   */
  | {
      id: string;
      type: "settings_change";
      change: import("./bot-settings-changes.js").BotSettingsChangeEntryData;
      status: "pending" | import("./bot-settings-changes.js").BotSettingsChangeStatus;
      at?: number;
    }
  /** A skill the Bot proposed, or one found in its folder, waiting for Add. */
  | {
      id: string;
      type: "skill_proposal";
      proposal: import("./bot-skill-proposals.js").BotSkillProposalEntryData;
      status: import("./bot-skill-proposals.js").BotSkillProposalStatus;
      at?: number;
    }
  /**
   * A "Needs you" issue the host raised for this Bot (plan F2). `status` is
   * `open` until a status entry settles it. An open one waits in the chat's
   * Needs-you slot; a settled one is not shown at all.
   */
  | {
      id: string;
      type: "issue";
      issue: BotIssue;
      status: "open" | BotIssueResolution;
      at?: number;
    }
  /** Shown on unpause: the routines that fired while the Bot was paused, each with Run now. */
  | {
      id: string;
      type: "routines_skipped";
      /** When the pause began. */
      since: number;
      routines: { routineId: string; name: string; count: number }[];
      at?: number;
    }
  /** Bounded report posted to main chat when an isolated routine finishes with actionable output. */
  | {
      id: string;
      type: "routine_report";
      routineId: string;
      routineName: string;
      runId: string;
      text: string;
      truncated?: boolean;
      unverifiedTools?: string[];
      at?: number;
    }
  /** A host-owned App Proposal card staged by the Bot (e.g. `aiden_report_problem`), desktop-only. */
  | {
      id: string;
      type: "app_proposal";
      chatId: string;
      proposal: import("./app-proposals.js").AppProposalRef;
      at?: number;
    };

/** What a failed turn says, on every client. */
export const BOT_FAILED_TURN_TEXT = "I couldn't finish that reply.";

/** Id of the failed-turn entry that follows a failed assistant entry. */
export function botFailedTurnId(assistantEntryId: string): string {
  return `${assistantEntryId}:failed`;
}

/**
 * The failed turn that Retry applies to: the newest entry, when it is a failed
 * turn with a message to resend. Older failures are history, not actions.
 */
export function botRetryableFailedTurn(
  entries: readonly BotTranscriptEntry[],
): Extract<BotTranscriptEntry, { type: "failed_turn" }> | null {
  const last = entries[entries.length - 1];
  return last?.type === "failed_turn" && last.retryText !== null ? last : null;
}

/**
 * How the newest turn ended, read from the newest transcript entry: `failed` when it is a
 * failed turn (a provider or tool failure; the session itself is idle again), `stopped` when
 * the person stopped the reply (an aborted answer, or a tool the stop cut short), else null.
 */
export function botLastTurnEnd(
  entries: readonly BotTranscriptEntry[],
): "failed" | "stopped" | null {
  const last = entries[entries.length - 1];
  if (last?.type === "failed_turn") return "failed";
  if (last?.type === "assistant" && last.stopReason === "aborted") return "stopped";
  if (last?.type === "tool_result" && last.status === "stopped") return "stopped";
  return null;
}

/** The step behind the current phase, for the Mac's hover peek and Detailed steps. */
export interface BotLiveActivityStep {
  kind: BotToolPhase;
  /** Present tense, the phase word: "Reading", "Using Notion". */
  label: string;
  detail?: string;
}

/** What a Bot in a running turn is doing now (spec §5). Null when no turn runs. */
export interface BotLiveActivity {
  phase: BotActivityPhase;
  /** The connection's label, for `app`. */
  app?: string;
  /** When the turn started, for elapsed time. */
  startedAt: number;
  step?: BotLiveActivityStep;
}

/** A message waiting for the running turn: a follow-up (queued) or a steer (joins at the next step). */
export interface BotQueuedMessage {
  /** The durable submission id; Remove withdraws it. */
  submissionId: string;
  mode: "steer" | "followUp";
  text: string;
  imageCount: number;
}

/** A background routine currently executing in its isolated harness. */
export interface BotActiveRoutine {
  routineId: string;
  name: string;
  submissionId: string;
  startedAt: number;
}

export interface BotLiveSnapshot {
  botId: string;
  epoch: string;
  seq: number;
  entries: BotTranscriptEntry[];
  /** Text of the reply being written right now, or null. */
  partial: string | null;
  state: BotSessionState;
  /** The question the Bot is waiting on, or null. */
  question: BotPendingQuestion | null;
  /**
   * The hand-off card the Bot is waiting on, or null. Main always sets it;
   * read it as `snapshot.handoff ?? null`.
   */
  handoff?: BotPendingHandoff | null;
  /** Public access card only; absent snapshots read as no pending request. */
  accessRequest?: BotPendingAccessRequest | null;
  /** Public plan card/checklist only; main-only authorization stays on the host. */
  plan?: BotPlanView | null;
  /** What the Bot is doing in the running turn, or null. */
  activity: BotLiveActivity | null;
  /** Messages waiting for the running turn, oldest first. */
  queued: BotQueuedMessage[];
  /** Routines currently running in their own isolated harnesses. */
  activeRoutines?: BotActiveRoutine[];
}

export type BotLiveEventBody =
  | { type: "entry"; entry: BotTranscriptEntry }
  | { type: "partial"; text: string | null }
  | { type: "state"; state: BotSessionState }
  | { type: "question"; question: BotPendingQuestion | null }
  | { type: "handoff"; handoff: BotPendingHandoff | null }
  | { type: "access_request"; accessRequest: BotPendingAccessRequest | null }
  | { type: "plan"; plan: BotPlanView | null }
  | { type: "activity"; activity: BotLiveActivity | null }
  | { type: "queued"; queued: BotQueuedMessage[] }
  | { type: "active_routines"; activeRoutines: BotActiveRoutine[] }
  /** Replaces everything: after an overflow, a reopen, or a retroactive change. */
  | { type: "snapshot"; snapshot: BotLiveSnapshot };

export type BotLiveEvent = { botId: string; epoch: string; seq: number } & BotLiveEventBody;

/** What a Bots sidebar row shows, read from the same projection. */
export interface BotLiveSummary {
  botId: string;
  preview: string | null;
  updatedAt: number | null;
  state: BotSessionState;
  /** An approval, question, hand-off, access card or pending plan is waiting on the person ("Needs you"). */
  needsYou: boolean;
  /** When the newest reply with visible text arrived; the sidebar's unread dot compares it with last-viewed. */
  lastReplyAt: number | null;
  /**
   * When the newest person-facing replies arrived, newest first (at most
   * BOT_RECENT_REPLY_LIMIT), so a surface that doesn't subscribe to the feed
   * can still count what is unread.
   */
  recentReplyAt?: readonly number[];
  /** How the newest turn ended (`botLastTurnEnd`), when it failed or the person stopped it; the row's face shows error or settles quietly. */
  lastTurnEnd?: "failed" | "stopped";
}

/** How many reply times a summary carries: enough for a "99+" badge. */
export const BOT_RECENT_REPLY_LIMIT = 100;

/** Peer input and a turn that delegates are quiet until the host seals the root's final marker. */
function peerAttention(entries: readonly BotTranscriptEntry[]): {
  quiet: Set<string>;
  finals: Map<string, { text: string; at?: number }>;
} {
  const quiet = new Set<string>(),
    finals = new Map<string, { text: string; at?: number }>(),
    returns = new Map<string, { start: number; end: number }>();
  let start = 0,
    unattended = false,
    activeReturn: { start: number; end: number } | undefined;
  for (let index = 0; index < entries.length; index++) {
    const entry = entries[index]!;
    const input =
      entry.type === "user" ||
      entry.type === "routine" ||
      (entry.type === "peer" &&
        !entry.final &&
        entry.direction === "received" &&
        ["request", "question", "result"].includes(entry.messageKind));
    if (input) {
      if (activeReturn) activeReturn.end = index;
      activeReturn = undefined;
      start = index;
      unattended = entry.type === "peer";
      if (entry.type === "peer" && entry.messageKind === "result") {
        activeReturn = { start: index, end: entries.length };
        returns.set(entry.exchangeId, activeReturn);
      }
    }
    if (
      entry.type === "peer" &&
      entry.direction === "sent" &&
      (entry.messageKind === "request" || entry.messageKind === "question")
    ) {
      unattended = true;
      for (let previous = start; previous < index; previous++) {
        const candidate = entries[previous]!;
        if (candidate.type === "assistant") quiet.add(candidate.id);
      }
    }
    if (entry.type === "assistant" && unattended) quiet.add(entry.id);
    if (entry.type === "peer" && entry.final) {
      const range = returns.get(entry.exchangeId);
      let answer: Extract<BotTranscriptEntry, { type: "assistant" }> | undefined;
      if (range)
        for (let previous = range.start + 1; previous < Math.min(range.end, index); previous++) {
          const candidate = entries[previous]!;
          if (candidate.type === "assistant" && candidate.text.trim()) answer = candidate;
        }
      finals.set(entry.id, {
        text: answer?.text ?? "Delegated task update",
        ...(entry.at === undefined
          ? answer?.at === undefined
            ? {}
            : { at: answer.at }
          : { at: entry.at }),
      });
    }
  }
  return { quiet, finals };
}
/** The newest person-facing reply; peer intermediates do not create unread attention. */
export function botLastReplyAt(entries: readonly BotTranscriptEntry[]): number | null {
  return botRecentReplyTimes(entries, 1)[0] ?? null;
}
/** When the newest person-facing replies arrived, newest first, by the same rule as botLastReplyAt. */
export function botRecentReplyTimes(
  entries: readonly BotTranscriptEntry[],
  limit = BOT_RECENT_REPLY_LIMIT,
): number[] {
  const attention = peerAttention(entries);
  const times: number[] = [];
  for (let index = entries.length - 1; index >= 0 && times.length < limit; index--) {
    const entry = entries[index]!,
      at =
        attention.finals.get(entry.id)?.at ??
        ((entry.type === "routine_report" ||
          (entry.type === "assistant" && !attention.quiet.has(entry.id))) &&
        entry.text.trim()
          ? entry.at
          : undefined);
    if (at !== undefined) times.push(at);
  }
  return times;
}
function withOptionalAt(text: string, at?: number): { text: string; at?: number } {
  return at === undefined ? { text } : { text, at };
}
/** The last thing worth previewing; full quiet text remains available in the transcript. */
export function botTranscriptPreview(
  entries: readonly BotTranscriptEntry[],
): { text: string; at?: number } | null {
  const attention = peerAttention(entries);
  for (let index = entries.length - 1; index >= 0; index--) {
    const entry = entries[index]!,
      final = attention.finals.get(entry.id);
    if (final) return { ...final, text: oneLine(final.text) };
    if (entry.type === "assistant" && !attention.quiet.has(entry.id) && entry.text.trim())
      return withOptionalAt(oneLine(entry.text), entry.at);
    if (entry.type === "user" && (entry.text.trim() || entry.imageCount > 0)) {
      const text = entry.text.trim()
        ? oneLine(entry.text)
        : entry.imageCount === 1
          ? "Photo"
          : `${entry.imageCount} photos`;
      return withOptionalAt(text, entry.at);
    }
    if (entry.type === "question_answer") return withOptionalAt(oneLine(entry.text), entry.at);
    if (entry.type === "handoff_result")
      return withOptionalAt(oneLine(botHandoffResultLine(entry)), entry.at);
    if (entry.type === "routine_report" && entry.text.trim())
      return withOptionalAt(oneLine(`${entry.routineName}: ${entry.text}`), entry.at);
    if (entry.type === "routine") return withOptionalAt(entry.label, entry.at);
  }
  return null;
}

function oneLine(text: string): string {
  return text.replace(/\s+/gu, " ").trim();
}

/**
 * Apply one event to a snapshot. Returns null when the event cannot be applied
 * (another epoch, or a gap in `seq`): the caller re-subscribes.
 */
export function applyBotLiveEvent(
  snapshot: BotLiveSnapshot,
  event: BotLiveEvent,
): BotLiveSnapshot | null {
  if (event.botId !== snapshot.botId) return snapshot;
  if (event.type === "snapshot") return event.snapshot;
  if (event.epoch !== snapshot.epoch) return null;
  if (event.seq <= snapshot.seq) return snapshot;
  if (event.seq !== snapshot.seq + 1) return null;
  switch (event.type) {
    case "entry":
      return {
        ...snapshot,
        seq: event.seq,
        entries: [...snapshot.entries.filter((entry) => entry.id !== event.entry.id), event.entry],
      };
    case "partial":
      return { ...snapshot, seq: event.seq, partial: event.text };
    case "state":
      return { ...snapshot, seq: event.seq, state: event.state };
    case "question":
      return { ...snapshot, seq: event.seq, question: event.question };
    case "handoff":
      return { ...snapshot, seq: event.seq, handoff: event.handoff };
    case "access_request":
      return { ...snapshot, seq: event.seq, accessRequest: event.accessRequest };
    case "plan":
      return { ...snapshot, seq: event.seq, plan: event.plan };
    case "activity":
      return { ...snapshot, seq: event.seq, activity: event.activity };
    case "queued":
      return { ...snapshot, seq: event.seq, queued: event.queued };
    case "active_routines":
      return { ...snapshot, seq: event.seq, activeRoutines: event.activeRoutines };
  }
}
