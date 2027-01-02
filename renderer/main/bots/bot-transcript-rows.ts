import { botMessageRowLabel, botMessageStatusLine } from "../../shared/bot-messages";
// What a Bot chat shows, row by row, from the durable projection.
//
// A reply's turn starts at the person's message (or a routine, or their answer
// to a question or a hand-off card) and ends at the next one. Everything the Bot writes is a
// bubble, including the narration it writes alongside tool calls (spec
// decision 9); tool steps themselves never become rows. With Summary or
// Detailed chat activity, a turn that used tools also gets one recap of its
// steps just above its answer; Detailed shows it, live, while the turn runs.
// A reply the person stopped ends with a "stopped" line that is derived here
// and never stored.

import {
  botRetryableFailedTurn,
  type BotQueuedMessage,
  type BotTranscriptEntry,
} from "../../shared/bot-live";
import { botHandoffResultLine, type BotHandoffOutcome } from "../../shared/bot-handoffs";
import type { BotChatActivityLevel } from "../../shared/bots";
import type { ConnectCardEntry } from "../../shared/bot-connections";
import type {
  BotRoutineProposalEntryData,
  BotRoutineProposalStatus,
} from "../../shared/bot-routine-proposals";
import type { McpBotAppCall } from "../../shared/mcp-apps";
import { botRecapIssues, botSettleSteps, type BotRecapStep } from "./bot-activity-steps";
import { walkBotTurns, type BotTurn } from "./bot-turns";

export interface BotTranscriptRowOptions {
  running: boolean;
  level: BotChatActivityLevel;
  /** Messages waiting for the running turn (a follow-up is faded; a steer reads as sent). */
  queued?: readonly BotQueuedMessage[];
}

export type BotTranscriptRow =
  | { kind: "bot_message"; id: string; label: string; botName: string; text: string }
  | { kind: "bot_message_status"; id: string; label: string; text?: string }
  | { kind: "user"; id: string; text: string }
  /** The person's answer to a hand-off card, on their side: "You did this: …" with their note below. */
  | {
      kind: "handoff_result";
      id: string;
      outcome: BotHandoffOutcome;
      signedIn: boolean;
      text: string;
      note?: string;
    }
  | { kind: "routine"; id: string; label: string; text: string }
  | {
      kind: "peer";
      id: string;
      exchangeId: string;
      direction: "sent" | "received";
      peerName: string;
      messageKind: "request" | "question" | "status" | "fyi" | "result";
    }
  | { kind: "assistant"; id: string; text: string; streaming?: boolean }
  /** One turn's steps; `live` while the turn runs (Detailed only). */
  | { kind: "recap"; id: string; steps: BotRecapStep[]; durationMs: number; live: boolean }
  /** The MCP Apps a turn's finished calls may have shown, under its steps, whatever the activity level. */
  | { kind: "mcp_apps"; id: string; calls: McpBotAppCall[] }
  /** "You stopped this reply." */
  | { kind: "stopped"; id: string }
  /** A follow-up waiting for the running turn; shown faded with Remove. */
  | { kind: "queued"; id: string; submissionId: string; text: string }
  | { kind: "file"; id: string; path: string; operation: "written" | "edited" }
  | { kind: "image"; id: string; name: string; mimeType: string; size: number; data: string }
  | { kind: "notice"; id: string; notice: "interrupted" | "session_reset" }
  | { kind: "connect"; id: string; card: ConnectCardEntry }
  /** `retryText` is set only on the newest failed turn, when Retry applies. */
  | { kind: "failed"; id: string; retryText: string | null; errorMessage?: string }
  /** A quiet "Memory updated" caption. */
  | { kind: "memory_update"; id: string }
  | {
      kind: "routine_proposal";
      id: string;
      proposal: BotRoutineProposalEntryData;
      status: BotRoutineProposalStatus;
      routineId?: string;
      supersededBy?: string;
    }
  /** "Settings updated · Undo", or a held change the person applied. */
  | {
      kind: "settings_change";
      id: string;
      change: import("../../shared/bot-settings-changes").BotSettingsChangeEntryData;
      status: "pending" | import("../../shared/bot-settings-changes").BotSettingsChangeStatus;
    }
  | {
      kind: "skill_proposal";
      id: string;
      proposal: import("../../shared/bot-skill-proposals").BotSkillProposalEntryData;
      status: import("../../shared/bot-skill-proposals").BotSkillProposalStatus;
    }
  | {
      kind: "lesson_proposal" | "lesson_learned";
      id: string;
      lesson: import("../../shared/bot-lessons").BotLessonCardData;
      status: "pending" | "active" | "dismissed" | "retired";
    }
  | { kind: "memory_tidy"; id: string; changeId?: string }
  /** "Wake-up at 3:10 PM · Cancel": a wake-up the Bot set for itself. */
  | { kind: "wake_up"; id: string; wakeUpId: string; fireAt: number }
  /** A "Needs you" issue the host raised; settles to one quiet line. */
  /** Routines that fired while the person had paused the Bot, each with Run now. */
  | {
      kind: "routines_skipped";
      id: string;
      since: number;
      routines: { routineId: string; name: string; count: number }[];
    }
  | {
      kind: "routine_report";
      id: string;
      routineId: string;
      routineName: string;
      runId: string;
      text: string;
      truncated?: boolean;
      unverifiedTools?: string[];
      at?: number;
    }
  | {
      kind: "app_proposal";
      id: string;
      chatId: string;
      proposal: import("../../shared/app-proposals").AppProposalRef;
    };

/**
 * Each reply's calls with the window an app for it was taken in: from the
 * reply to the next reply that made the same call id (providers may reuse
 * one), keyed by the reply's entry id.
 */
function botCallWindows(entries: readonly BotTranscriptEntry[]): Map<string, McpBotAppCall[]> {
  const made: { entryId: string; call: McpBotAppCall }[] = [];
  const last = new Map<string, McpBotAppCall>();
  for (const entry of entries) {
    if (entry.type !== "assistant") continue;
    for (const { id, name } of entry.toolCalls) {
      const previous = last.get(id);
      if (previous && entry.at !== undefined) previous.until = entry.at;
      // Only an MCP tool (named `<server>__<tool>`) can show an app.
      if (!name.includes("__")) {
        last.delete(id);
        continue;
      }
      const call: McpBotAppCall = { id, ...(entry.at === undefined ? {} : { since: entry.at }) };
      last.set(id, call);
      made.push({ entryId: entry.id, call });
    }
  }
  const byEntry = new Map<string, McpBotAppCall[]>();
  for (const { entryId, call } of made)
    byEntry.set(entryId, [...(byEntry.get(entryId) ?? []), call]);
  return byEntry;
}

export function botTranscriptRows(
  entries: readonly BotTranscriptEntry[],
  partial: string | null,
  { running, level, queued }: BotTranscriptRowOptions,
): BotTranscriptRow[] {
  const rows: BotTranscriptRow[] = [];
  const retryable = running ? null : botRetryableFailedTurn(entries);
  /** Index of each turn's answer bubble in `rows`, once it has one. */
  const answerRows = new Map<BotTurn, number>();
  const windows = botCallWindows(entries);
  /** Each turn's calls, with the window its app was taken in. */
  const turnCalls = new Map<BotTurn, McpBotAppCall[]>();

  walkBotTurns(entries, running, {
    end(turn, live) {
      const steps = turn.steps.filter((step) => step.kind !== "waiting");
      const settled = live ? steps : botSettleSteps(steps, turn.stopped || turn.interrupted);
      // With tool activity off, a finished turn still keeps its one line when
      // a step failed or was blocked: that is something the person may need to act on.
      const issues = botRecapIssues(settled);
      const needsSaying = !live && (issues.failed > 0 || issues.blocked > 0);
      if (
        steps.length > 0 &&
        (level === "detailed" || (level === "summary" && !live) || needsSaying)
      ) {
        const recap: BotTranscriptRow = {
          kind: "recap",
          id: `${turn.start.id}:recap`,
          steps: settled,
          durationMs: Math.max(0, (turn.lastAt ?? 0) - (turn.startAt ?? turn.lastAt ?? 0)),
          live,
        };
        const answerRow = answerRows.get(turn);
        if (live || answerRow === undefined) rows.push(recap);
        else {
          rows.splice(answerRow, 0, recap);
          answerRows.set(turn, answerRow + 1);
        }
      }
      // An app shows below the turn's steps (or where they would be), live or not.
      const finished = new Set(steps.filter((step) => step.status === "ok").map((step) => step.id));
      const calls = (turnCalls.get(turn) ?? []).filter((call) => finished.has(call.id));
      if (calls.length > 0) {
        const apps: BotTranscriptRow = { kind: "mcp_apps", id: `${turn.start.id}:apps`, calls };
        const answerRow = answerRows.get(turn);
        if (live || answerRow === undefined) rows.push(apps);
        else rows.splice(answerRow, 0, apps);
      }
      if (turn.stopped && !live) rows.push({ kind: "stopped", id: `${turn.start.id}:stopped` });
    },
    entry(entry, turn) {
      if (entry.type === "assistant" && turn) {
        const calls = windows.get(entry.id);
        if (calls) turnCalls.set(turn, [...(turnCalls.get(turn) ?? []), ...calls]);
      }
      switch (entry.type) {
        case "user":
        case "question_answer":
          // Every message starts a turn: a steer is placed after the round's tool results, so it never splits a step from its result.
          rows.push({ kind: "user", id: entry.id, text: entry.text });
          break;
        case "handoff_result":
          rows.push({
            kind: "handoff_result",
            id: entry.id,
            outcome: entry.outcome,
            signedIn: entry.kind === "sign_in" && entry.outcome === "done",
            text: botHandoffResultLine(entry),
            ...(entry.note ? { note: entry.note } : {}),
          });
          break;
        case "bot_message":
          rows.push({
            kind: "bot_message",
            id: entry.id,
            label: botMessageRowLabel(entry.kind, entry.botName),
            botName: entry.botName,
            text: entry.text,
          });
          break;
        case "bot_message_status":
          rows.push({
            kind: "bot_message_status",
            id: entry.id,
            label: botMessageStatusLine(entry.data),
            ...(entry.data.outcome === "replied_while_paused" && entry.data.text
              ? { text: entry.data.text }
              : {}),
          });
          break;
        case "routine":
          rows.push({ kind: "routine", id: entry.id, label: entry.label, text: entry.text });
          break;
        case "peer":
          rows.push({
            kind: "peer",
            id: entry.id,
            exchangeId: entry.exchangeId,
            direction: entry.direction,
            peerName: entry.peerName,
            messageKind: entry.messageKind,
          });
          break;
        case "assistant":
          if (entry.text.trim()) {
            if (entry.toolCalls.length === 0 && turn) answerRows.set(turn, rows.length);
            rows.push({ kind: "assistant", id: entry.id, text: entry.text });
          }
          break;
        case "file":
          rows.push({ kind: "file", id: entry.id, path: entry.path, operation: entry.operation });
          break;
        case "shared_image":
          rows.push({
            kind: "image",
            id: entry.id,
            name: entry.name,
            mimeType: entry.mimeType,
            size: entry.size,
            data: entry.data,
          });
          break;
        case "notice":
          rows.push({ kind: "notice", id: entry.id, notice: entry.notice });
          break;
        case "connect_card":
          rows.push({ kind: "connect", id: entry.id, card: entry.card });
          break;
        case "failed_turn":
          rows.push({
            kind: "failed",
            id: entry.id,
            retryText: retryable?.id === entry.id ? entry.retryText : null,
            ...(entry.errorMessage ? { errorMessage: entry.errorMessage } : {}),
          });
          break;
        case "memory_update":
          // Back-to-back saves read as one update.
          if (rows[rows.length - 1]?.kind !== "memory_update")
            rows.push({ kind: "memory_update", id: entry.id });
          break;
        case "routine_proposal":
          rows.push({
            kind: "routine_proposal",
            id: entry.id,
            proposal: entry.proposal,
            status: entry.status,
            ...(entry.routineId ? { routineId: entry.routineId } : {}),
            ...(entry.supersededBy ? { supersededBy: entry.supersededBy } : {}),
          });
          break;
        case "lesson_proposal":
        case "lesson_learned":
          rows.push({ kind: entry.type, id: entry.id, lesson: entry.lesson, status: entry.status });
          break;
        case "memory_tidy":
          rows.push({
            kind: "memory_tidy",
            id: entry.id,
            ...(entry.changeId ? { changeId: entry.changeId } : {}),
          });
          break;
        case "wake_up":
          rows.push({
            kind: "wake_up",
            id: entry.id,
            wakeUpId: entry.wakeUpId,
            fireAt: entry.fireAt,
          });
          break;
        case "skill_proposal":
          rows.push({
            kind: "skill_proposal",
            id: entry.id,
            proposal: entry.proposal,
            status: entry.status,
          });
          break;
        // A held change waits in the Needs-you slot; once applied it reads as a receipt.
        case "settings_change":
          if (
            entry.change.mode === "applied" ||
            entry.status === "applied" ||
            entry.status === "edited"
          ) {
            rows.push({
              kind: "settings_change",
              id: entry.id,
              change: entry.change,
              status: entry.status,
            });
          }
          break;
        case "routines_skipped":
          rows.push({
            kind: "routines_skipped",
            id: entry.id,
            since: entry.since,
            routines: entry.routines,
          });
          break;
        case "routine_report":
          rows.push({
            kind: "routine_report",
            id: entry.id,
            routineId: entry.routineId,
            routineName: entry.routineName,
            runId: entry.runId,
            text: entry.text,
            ...(entry.truncated ? { truncated: true } : {}),
            ...(entry.unverifiedTools?.length ? { unverifiedTools: entry.unverifiedTools } : {}),
            ...(entry.at === undefined ? {} : { at: entry.at }),
          });
          break;
        case "app_proposal":
          rows.push({
            kind: "app_proposal",
            id: entry.id,
            chatId: entry.chatId,
            proposal: entry.proposal,
          });
          break;
        // An open "Needs you" issue waits in the Needs-you slot above the
        // composer, like the phones show it; a settled one leaves no trace.
        case "issue":
          break;
        case "tool_result":
          break;
      }
    },
  });
  if (partial !== null && partial.trim()) {
    rows.push({
      kind: "assistant",
      id: "partial",
      text: partial,
      ...(running ? { streaming: true } : {}),
    });
  }
  for (const message of queued ?? []) {
    const text = message.text.trim()
      ? message.text
      : message.imageCount === 1
        ? "Photo"
        : message.imageCount > 1
          ? `${message.imageCount} photos`
          : "";
    if (!text) continue;
    // A steer joins the running turn: it reads as sent right away.
    if (message.mode === "steer")
      rows.push({ kind: "user", id: `queued:${message.submissionId}`, text });
    else
      rows.push({
        kind: "queued",
        id: `queued:${message.submissionId}`,
        submissionId: message.submissionId,
        text,
      });
  }
  return rows;
}
