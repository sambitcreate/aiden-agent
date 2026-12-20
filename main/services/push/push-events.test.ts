import assert from "node:assert/strict";
import test from "node:test";
import type { HostRunPendingPrompt, HostRunSummary } from "../host-run-registry.js";
import { BOT_ROUTINE_FAILED_PREVIEW } from "../scheduled-bot-routines.js";
import {
  eventForBotHandoff,
  eventForBotIssue,
  eventForBotRoutineDelivery,
  eventsForRunChange,
  liveActivityPushFor,
} from "./push-events.js";

function summary(overrides: Partial<HostRunSummary> = {}): HostRunSummary {
  return {
    runId: "run-1",
    chatId: "chat-1",
    origin: "renderer",
    state: "working",
    startedAt: "2026-12-01T12:00:00.000Z",
    updatedAt: "2026-12-01T12:00:10.000Z",
    lastSequence: 1,
    pendingApprovalIds: [],
    pendingQuestionIds: [],
    ...overrides,
  };
}

test("sends one push per prompt and per terminal state, with runID only on non-remote origins", () => {
  const prompts = new Map<string, HostRunPendingPrompt>([
    [
      "ap-1",
      {
        type: "approval_required",
        payload: { summary: "Allow Gmail: Send email?", canAllow: true },
      },
    ],
    [
      "ap-2",
      {
        type: "approval_required",
        payload: { summary: "Blocked command", canAllow: false },
      },
    ],
    [
      "ap-3",
      {
        type: "approval_required",
        payload: { summary: "Missing canAllow with omitted details", detailsOmitted: true },
      },
    ],
    [
      "ap-4",
      {
        type: "approval_required",
        payload: {
          summary: "Host-only file diff",
          canAllow: true,
          details: { kind: "file-diff" },
        },
      },
    ],
  ]);
  const lookup = {
    instanceId: "mac-1",
    chatTitle: () => "Inbox triage",
    prompt: (id: string) => prompts.get(id),
  };

  const s1 = summary({ state: "needs_approval", pendingApprovalIds: ["ap-1"] });
  const e1 = eventsForRunChange(s1, undefined, lookup);
  assert.equal(e1.length, 1);
  assert.equal(e1[0]?.kind, "approval");
  assert.equal(e1[0]?.preview.body, "Allow Gmail: Send email?");
  assert.equal(e1[0]?.redactedPreview.title, "Aiden");
  assert.equal(e1[0]?.redactedPreview.body, "Needs your approval");
  assert.equal(e1[0]?.preview.deepLink, "aiden-otg://chat?instance=mac-1&chat=chat-1");
  assert.equal(e1[0]?.preview.userInfo?.runID, "run-1");
  assert.equal(e1[0]?.category, "aiden.run.approval");
  assert.deepEqual(e1[0]?.requiredGrants, ["chat:read", "runs:observe"]);

  // Replaying the exact same summary produces no new events.
  assert.deepEqual(eventsForRunChange(s1, s1, lookup), []);

  // A second approval id on a remote-origin run emits without runID and with deny-only category.
  const s2 = summary({
    origin: "remote",
    state: "needs_approval",
    pendingApprovalIds: ["ap-1", "ap-2"],
  });
  const e2 = eventsForRunChange(s2, s1, lookup);
  assert.equal(e2.length, 1);
  assert.equal(e2[0]?.category, "aiden.run.approval.deny");
  assert.equal(e2[0]?.preview.userInfo?.runID, undefined);
  assert.deepEqual(e2[0]?.requiredGrants, ["chat:read"]);

  // Fail closed on missing canAllow and host-only details (phoneMayAllow).
  const sClosed = summary({
    state: "needs_approval",
    pendingApprovalIds: ["ap-1", "ap-2", "ap-3", "ap-4"],
  });
  const eClosed = eventsForRunChange(sClosed, s2, lookup);
  assert.equal(eClosed.length, 2);
  assert.equal(eClosed[0]?.category, "aiden.run.approval.deny");
  assert.equal(eClosed[0]?.preview.userInfo?.canAllow, "false");
  assert.equal(eClosed[1]?.category, "aiden.run.approval.deny");
  assert.equal(eClosed[1]?.preview.userInfo?.canAllow, "false");

  // Moving to done produces one completed event; repeating done produces none.
  const s3 = summary({ state: "done" });
  const e3 = eventsForRunChange(s3, s2, lookup);
  assert.equal(e3.length, 1);
  assert.equal(e3[0]?.kind, "completed");
  assert.equal(e3[0]?.redactedPreview.title, "Aiden");
  assert.deepEqual(eventsForRunChange(s3, s3, lookup), []);

  // Cancelled sends nothing.
  assert.deepEqual(eventsForRunChange(summary({ state: "cancelled" }), s1, lookup), []);
});

test("bot handoff keeps fixed copy, issues enforce bot:issues, failed routines use fixed preview, and bot deep links preserve colons", () => {
  const handoff = eventForBotHandoff({
    botId: "bot:cos",
    botName: "Chief of Staff",
    waitId: "w-1",
    instanceId: "mac-1",
  });
  assert.equal(handoff.kind, "bot_handoff");
  assert.equal(handoff.preview.body, "A Bot needs you");
  assert.equal(handoff.preview.deepLink, "aiden-otg://bot/bot:cos/chat?instance=mac-1");
  assert.equal(handoff.redactedPreview.title, "Aiden");
  assert.equal(handoff.redactedPreview.body, "A Bot needs you");
  assert.deepEqual(handoff.requiredGrants, ["bot:read", "chat:read", "bot:handoffs"]);

  assert.equal(
    eventForBotIssue({
      id: "iss-1",
      botId: "bot:cos",
      botName: "Chief of Staff",
      body: "Heads up only",
      asking: false,
      instanceId: "mac-1",
    }),
    null,
  );
  const asking = eventForBotIssue({
    id: "iss-1",
    botId: "bot:cos",
    botName: "Chief of Staff",
    body: "Please reconnect Gmail sk-secret1234567890abcdef1234567890",
    asking: true,
    instanceId: "mac-1",
  });
  assert.equal(asking?.dedupeKey, "issue:iss-1");
  assert.deepEqual(asking?.requiredGrants, ["bot:read", "chat:read", "bot:issues"]);
  assert.equal(asking?.preview.body.includes("sk-secret"), false);
  assert.equal(asking?.redactedPreview.title, "Aiden");
  const reminder = eventForBotIssue({
    id: "iss-1",
    botId: "bot:cos",
    botName: "Chief of Staff",
    body: "Reminder: Please reconnect Gmail",
    asking: true,
    reminder: true,
    instanceId: "mac-1",
  });
  assert.equal(reminder?.dedupeKey, "issue-reminder:iss-1");

  const routine = eventForBotRoutineDelivery({
    id: "req-1",
    botId: "bot:cos",
    botName: "Chief of Staff",
    routineName: "Morning Roundup",
    body: "3 urgent emails from leadership.",
    instanceId: "mac-1",
  });
  assert.equal(routine?.kind, "scheduled_run");
  assert.equal(routine?.preview.body, "3 urgent emails from leadership.");
  assert.equal(routine?.redactedPreview.title, "Aiden");
  assert.equal(routine?.redactedPreview.body, "Scheduled task finished");
  assert.equal(routine?.preview.deepLink, "aiden-otg://bot/bot:cos/chat?instance=mac-1");

  const failedRoutine = eventForBotRoutineDelivery({
    id: "req-2",
    botId: "bot:cos",
    botName: "Chief of Staff",
    routineName: "Morning Roundup",
    body: "Internal provider stack trace with secret details",
    status: "failed",
    instanceId: "mac-1",
  });
  assert.equal(failedRoutine?.preview.body, BOT_ROUTINE_FAILED_PREVIEW);
});

test("liveActivityPushFor pushes wait transitions and terminal ends, but never progress inside working", () => {
  const working1 = summary({ state: "working", lastSequence: 1 });
  const working2 = summary({ state: "working", lastSequence: 2 });
  assert.equal(liveActivityPushFor(working2, working1, 1_795_327_600_000), null);

  const waiting = summary({ state: "needs_approval", pendingApprovalIds: ["ap-1"] });
  const waitPush = liveActivityPushFor(waiting, working2, 1_795_327_600_000);
  assert.equal(waitPush?.event, "update");
  assert.equal(waitPush?.priority, 10);
  assert.equal(waitPush?.contentState.status, "needs_approval");
  assert.deepEqual(Object.keys(waitPush?.contentState ?? {}).sort(), [
    "started_at",
    "status",
    "updated_at",
    "v",
  ]);
  assert.equal("approval_id" in (waitPush?.contentState ?? {}), false);
  assert.equal("run_id" in (waitPush?.contentState ?? {}), false);

  const asking = summary({ state: "needs_input", pendingQuestionIds: ["q-1"] });
  const askPush = liveActivityPushFor(asking, working2, 1_795_327_605_000);
  assert.equal(askPush?.event, "update");
  assert.equal(askPush?.contentState.status, "needs_input");
  assert.equal("question_id" in (askPush?.contentState ?? {}), false);
  assert.equal("run_id" in (askPush?.contentState ?? {}), false);

  const resumed = liveActivityPushFor(working2, waiting, 1_795_327_610_000);
  assert.equal(resumed?.event, "update");
  assert.equal(resumed?.contentState.status, "working");

  const done = liveActivityPushFor(summary({ state: "done" }), working2, 1_795_327_700_000);
  assert.equal(done?.event, "end");
  assert.equal(done?.alertKind, "completed");
  assert.equal(done?.dismissalDate, 1_795_327_700 + 300);
});
