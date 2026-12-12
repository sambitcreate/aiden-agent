// Pure event mapping from Aiden host sources (runs, Bot hand-offs, Bot issues,
// Bot routines, and scheduled tasks) to encrypted push events and iOS Live
// Activity updates.

import type { HostRunPendingPrompt, HostRunSummary } from "../host-run-registry.js";
import type { PushAlertKind } from "./push-relay-contract.js";
import type { PushPreview } from "./push-seal.js";

export interface AidenRemotePushPreferences {
  needsAnswer: boolean;
  responseReady: boolean;
  runFailed: boolean;
  botNeedsMe: boolean;
  scheduledTasks: boolean;
  showMessageText: boolean;
}

export interface PushEvent {
  kind: Exclude<PushAlertKind, "test">;
  dedupeKey: string;
  thread: string;
  chatId?: string;
  runId?: string;
  /** Preview shown when the device opted into `showMessageText: true`. */
  preview: PushPreview;
  /** Preview sealed when the device opted into `showMessageText: false` (fixed copy). */
  redactedPreview: PushPreview;
  requiredGrants: readonly string[];
  preference: Exclude<keyof AidenRemotePushPreferences, "showMessageText">;
  timeSensitive: boolean;
  category?: string;
}

const FIXED_BODY: Record<Exclude<PushAlertKind, "test">, string> = {
  approval: "Needs your approval",
  question: "Has a question for you",
  completed: "Response complete",
  failed: "Response failed",
  bot_needs_you: "A Bot needs you",
  bot_handoff: "A Bot needs you",
  scheduled_run: "Scheduled task finished",
};

function clip(text: string, maxChars: number): string {
  const clean = text.replace(/\s+/gu, " ").trim();
  const chars = [...clean];
  return chars.length > maxChars
    ? `${chars
        .slice(0, maxChars - 1)
        .join("")
        .trimEnd()}…`
    : clean;
}

function chatDeepLink(chatId: string, instanceId: string): string {
  return `aiden-otg://chat/${encodeURIComponent(chatId)}?instance=${encodeURIComponent(instanceId)}`;
}

function botDeepLink(botId: string, instanceId: string): string {
  return `aiden-otg://bot/${encodeURIComponent(botId)}/chat?instance=${encodeURIComponent(instanceId)}`;
}

function approvalPromptText(prompt: HostRunPendingPrompt | undefined): {
  summary: string;
  canAllow: boolean;
} {
  const payload = prompt?.payload;
  const rawSummary =
    typeof payload?.summary === "string"
      ? payload.summary
      : typeof payload?.title === "string"
        ? payload.title
        : typeof payload?.toolName === "string"
          ? `Allow ${payload.toolName}?`
          : FIXED_BODY.approval;
  const canAllow = payload?.canAllow !== false;
  return { summary: clip(rawSummary, 240) || FIXED_BODY.approval, canAllow };
}

function questionPromptInfo(prompt: HostRunPendingPrompt | undefined): {
  text: string;
  singleQuestion: boolean;
} {
  const payload = prompt?.payload;
  const questions = Array.isArray(payload?.questions) ? payload.questions : [];
  const first = questions[0] as { question?: unknown; header?: unknown } | undefined;
  const raw =
    typeof first?.question === "string"
      ? first.question
      : typeof first?.header === "string"
        ? first.header
        : FIXED_BODY.question;
  return {
    text: clip(raw, 240) || FIXED_BODY.question,
    singleQuestion: questions.length === 1,
  };
}

export function eventsForRunChange(
  summary: HostRunSummary,
  previous: HostRunSummary | undefined,
  lookup: {
    instanceId: string;
    chatTitle(chatId: string): string;
    prompt(id: string): HostRunPendingPrompt | undefined;
  },
): PushEvent[] {
  const events: PushEvent[] = [];
  const title = clip(lookup.chatTitle(summary.chatId) || "Aiden", 100) || "Aiden";
  const deepLink = chatDeepLink(summary.chatId, lookup.instanceId);

  const prevApprovals = new Set(previous?.pendingApprovalIds ?? []);
  for (const approvalId of summary.pendingApprovalIds) {
    if (prevApprovals.has(approvalId)) continue;
    const { summary: bodyText, canAllow } = approvalPromptText(lookup.prompt(approvalId));
    const category = canAllow ? "aiden.run.approval" : "aiden.run.approval.deny";
    const userInfo: Record<string, string> = {
      chatID: summary.chatId,
      approvalID: approvalId,
      canAllow: String(canAllow),
      ...(summary.origin !== "remote" ? { runID: summary.runId } : {}),
    };
    events.push({
      kind: "approval",
      dedupeKey: `approval:${approvalId}`,
      thread: summary.chatId,
      chatId: summary.chatId,
      runId: summary.runId,
      preview: { title, body: bodyText, deepLink, category, userInfo },
      redactedPreview: { title, body: FIXED_BODY.approval, deepLink, category, userInfo },
      requiredGrants: ["chat:read"],
      preference: "needsAnswer",
      timeSensitive: true,
      category,
    });
  }

  const prevQuestions = new Set(previous?.pendingQuestionIds ?? []);
  for (const questionId of summary.pendingQuestionIds) {
    if (prevQuestions.has(questionId)) continue;
    const { text: bodyText, singleQuestion } = questionPromptInfo(lookup.prompt(questionId));
    const category = singleQuestion ? "aiden.run.question.reply" : "aiden.run.question";
    const userInfo: Record<string, string> = {
      chatID: summary.chatId,
      questionID: questionId,
      ...(summary.origin !== "remote" ? { runID: summary.runId } : {}),
    };
    events.push({
      kind: "question",
      dedupeKey: `question:${questionId}`,
      thread: summary.chatId,
      chatId: summary.chatId,
      runId: summary.runId,
      preview: { title, body: bodyText, deepLink, category, userInfo },
      redactedPreview: { title, body: FIXED_BODY.question, deepLink, category, userInfo },
      requiredGrants: ["chat:read"],
      preference: "needsAnswer",
      timeSensitive: true,
      category,
    });
  }

  if (summary.state !== previous?.state) {
    if (summary.state === "done") {
      events.push({
        kind: "completed",
        dedupeKey: `terminal:${summary.runId}`,
        thread: summary.chatId,
        chatId: summary.chatId,
        runId: summary.runId,
        preview: { title, body: FIXED_BODY.completed, deepLink },
        redactedPreview: { title, body: FIXED_BODY.completed, deepLink },
        requiredGrants: ["chat:read"],
        preference: "responseReady",
        timeSensitive: false,
      });
    } else if (summary.state === "failed") {
      events.push({
        kind: "failed",
        dedupeKey: `terminal:${summary.runId}`,
        thread: summary.chatId,
        chatId: summary.chatId,
        runId: summary.runId,
        preview: { title, body: FIXED_BODY.failed, deepLink },
        redactedPreview: { title, body: FIXED_BODY.failed, deepLink },
        requiredGrants: ["chat:read"],
        preference: "runFailed",
        timeSensitive: false,
      });
    }
  }

  return events;
}

export function eventForBotHandoff(input: {
  botId: string;
  botName: string;
  waitId: string;
  instanceId: string;
}): PushEvent {
  const title = clip(input.botName || "Aiden", 100) || "Aiden";
  const deepLink = botDeepLink(input.botId, input.instanceId);
  // Fixed copy even inside the sealed preview per spec.
  const preview: PushPreview = {
    title,
    body: FIXED_BODY.bot_handoff,
    deepLink,
    userInfo: { botID: input.botId, waitID: input.waitId },
  };
  return {
    kind: "bot_handoff",
    dedupeKey: `handoff:${input.waitId}`,
    thread: `bot:${input.botId}`,
    preview,
    redactedPreview: preview,
    requiredGrants: ["bot:read", "chat:read", "bot:handoffs"],
    preference: "botNeedsMe",
    timeSensitive: true,
  };
}

export function eventForBotIssue(input: {
  id: string;
  botId: string;
  botName: string;
  body: string;
  asking: boolean;
  reminder?: boolean;
  requiredCapability?: string;
  instanceId: string;
}): PushEvent | null {
  if (!input.asking) return null;
  const title = clip(input.botName || "Aiden", 100) || "Aiden";
  const deepLink = botDeepLink(input.botId, input.instanceId);
  const bodyText = clip(input.body, 240) || FIXED_BODY.bot_needs_you;
  const userInfo = { botID: input.botId, issueID: input.id };
  const requiredGrants =
    input.requiredCapability && !["bot:read", "chat:read"].includes(input.requiredCapability)
      ? ["bot:read", "chat:read", input.requiredCapability]
      : ["bot:read", "chat:read"];
  return {
    kind: "bot_needs_you",
    dedupeKey: input.reminder ? `issue-reminder:${input.id}` : `issue:${input.id}`,
    thread: `bot:${input.botId}`,
    preview: { title, body: bodyText, deepLink, userInfo },
    redactedPreview: { title, body: FIXED_BODY.bot_needs_you, deepLink, userInfo },
    requiredGrants,
    preference: "botNeedsMe",
    timeSensitive: true,
  };
}

export function eventForBotRoutineDelivery(input: {
  id: string;
  botId: string;
  botName: string;
  routineName: string;
  body: string;
  quiet?: boolean;
  instanceId: string;
}): PushEvent | null {
  if (input.quiet) return null;
  const title = clip(input.botName || "Aiden", 100) || "Aiden";
  const deepLink = botDeepLink(input.botId, input.instanceId);
  const bodyText =
    clip(input.body, 240) || clip(input.routineName, 120) || FIXED_BODY.scheduled_run;
  const userInfo = { botID: input.botId };
  return {
    kind: "scheduled_run",
    dedupeKey: `bot-routine:${input.id}`,
    thread: `bot:${input.botId}`,
    preview: { title, body: bodyText, deepLink, userInfo },
    redactedPreview: {
      title,
      body: FIXED_BODY.scheduled_run,
      deepLink,
      userInfo,
    },
    requiredGrants: ["bot:read", "chat:read"],
    preference: "scheduledTasks",
    timeSensitive: false,
  };
}

export function eventForScheduledRun(input: {
  runId: string;
  taskName: string;
  notify: boolean;
  chatId?: string;
  instanceId: string;
}): PushEvent | null {
  if (!input.notify) return null;
  const title = "Aiden";
  const bodyText = clip(input.taskName, 120) || FIXED_BODY.scheduled_run;
  const deepLink = input.chatId
    ? chatDeepLink(input.chatId, input.instanceId)
    : `aiden-otg://schedules?instance=${encodeURIComponent(input.instanceId)}`;
  return {
    kind: "scheduled_run",
    dedupeKey: `schedule:${input.runId}`,
    thread: input.chatId ?? "schedules",
    ...(input.chatId ? { chatId: input.chatId } : {}),
    preview: { title, body: bodyText, deepLink },
    redactedPreview: { title, body: FIXED_BODY.scheduled_run, deepLink },
    requiredGrants: ["schedule:read"],
    preference: "scheduledTasks",
    timeSensitive: false,
  };
}

export type LiveActivityPushUpdate = {
  event: "update" | "end";
  priority: 5 | 10;
  contentState: Record<string, unknown>;
  staleDate?: number;
  dismissalDate?: number;
  alertKind?: "completed" | "failed";
};

function epochSeconds(iso: string, fallbackMs: number): number {
  const parsed = Date.parse(iso);
  return Math.floor((Number.isFinite(parsed) ? parsed : fallbackMs) / 1000);
}

export function liveActivityPushFor(
  summary: HostRunSummary,
  previous: HostRunSummary | undefined,
  nowMs: number,
): LiveActivityPushUpdate | null {
  const nowSec = Math.floor(nowMs / 1000);
  const startedAt = epochSeconds(summary.startedAt, nowMs);
  const updatedAt = epochSeconds(summary.updatedAt, nowMs);
  const prevState = previous?.state;

  // Terminal states end the Live Activity.
  if (summary.state === "done" || summary.state === "failed" || summary.state === "cancelled") {
    if (prevState === summary.state) return null;
    const dismissalDate = summary.state === "done" ? nowSec + 300 : nowSec + 30;
    const alertKind =
      summary.state === "done" ? "completed" : summary.state === "failed" ? "failed" : undefined;
    return {
      event: "end",
      priority: 10,
      contentState: {
        v: 1,
        status: summary.state,
        started_at: startedAt,
        updated_at: updatedAt,
        final: true,
      },
      dismissalDate,
      ...(alertKind ? { alertKind } : {}),
    };
  }

  // Wait states push immediately at priority 10.
  if (summary.state === "needs_approval") {
    const approvalId = summary.pendingApprovalIds[0];
    const prevApprovalId = previous?.pendingApprovalIds[0];
    if (prevState === "needs_approval" && approvalId === prevApprovalId) return null;
    return {
      event: "update",
      priority: 10,
      staleDate: nowSec + 900,
      contentState: {
        v: 1,
        status: "needs_approval",
        ...(approvalId ? { approval_id: approvalId } : {}),
        ...(summary.origin !== "remote" ? { run_id: summary.runId } : {}),
        started_at: startedAt,
        updated_at: updatedAt,
      },
    };
  }

  if (summary.state === "needs_input") {
    const questionId = summary.pendingQuestionIds[0];
    const prevQuestionId = previous?.pendingQuestionIds[0];
    if (prevState === "needs_input" && questionId === prevQuestionId) return null;
    return {
      event: "update",
      priority: 10,
      staleDate: nowSec + 900,
      contentState: {
        v: 1,
        status: "needs_input",
        ...(questionId ? { question_id: questionId } : {}),
        ...(summary.origin !== "remote" ? { run_id: summary.runId } : {}),
        started_at: startedAt,
        updated_at: updatedAt,
      },
    };
  }

  // Only push `working` when returning from a wait state (not on internal progress ticks).
  if (
    summary.state === "working" &&
    (prevState === "needs_approval" || prevState === "needs_input")
  ) {
    return {
      event: "update",
      priority: 10,
      staleDate: nowSec + 900,
      contentState: {
        v: 1,
        status: "working",
        started_at: startedAt,
        updated_at: updatedAt,
      },
    };
  }

  return null;
}
