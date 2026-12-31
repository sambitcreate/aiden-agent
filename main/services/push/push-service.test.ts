import assert from "node:assert/strict";
import { randomBytes } from "node:crypto";
import test from "node:test";
import type { HostRunSummary } from "../host-run-registry.js";
import type { PushSendOutcome } from "./push-client.js";
import { eventForBotRoutineDelivery } from "./push-events.js";
import type { RelaySendRequest } from "./push-relay-contract.js";
import { openPushPreview } from "./push-seal.js";
import { createPushService, type RegisteredPushDevice } from "./push-service.js";

function makeDevice(
  deviceId: string,
  platform: "ios" | "android",
  key: Buffer,
  overrides: Partial<RegisteredPushDevice> = {},
): RegisteredPushDevice {
  return {
    deviceId,
    capabilities: [
      "push:alerts",
      "chat:read",
      "runs:observe",
      "bot:read",
      "bot:issues",
      "schedule:read",
    ],
    push: {
      platform,
      token: platform === "ios" ? "a".repeat(64) : "fcm-token-1234567890",
      ...(platform === "ios" ? { apnsEnvironment: "production" } : {}),
      previewKey: key.toString("base64"),
      preferences: {
        needsAnswer: true,
        responseReady: true,
        runFailed: true,
        botNeedsMe: true,
        scheduledTasks: true,
        showMessageText: true,
      },
      updatedAt: "2026-12-01T00:00:00.000Z",
    },
    ...overrides,
  };
}

test("seals per device with its own key and pairing tag, and respects grants and preferences", async () => {
  const keyA = randomBytes(32);
  const keyB = randomBytes(32);
  const keyC = randomBytes(32);
  const sent: RelaySendRequest[] = [];
  const devices: RegisteredPushDevice[] = [
    makeDevice("dev-a", "ios", keyA),
    makeDevice("dev-b", "android", keyB, {
      push: {
        ...makeDevice("dev-b", "android", keyB).push,
        preferences: {
          needsAnswer: true,
          responseReady: true,
          runFailed: true,
          botNeedsMe: true,
          scheduledTasks: true,
          showMessageText: false,
        },
      },
    }),
    makeDevice("dev-c", "ios", keyC, { capabilities: ["push:alerts"] }),
  ];

  const service = createPushService({
    registry: {
      listPushDevices: () => devices,
      clearDevicePush: async () => undefined,
    },
    sender: {
      send: async (req) => {
        sent.push(req);
        return "sent";
      },
    },
  });

  const event = eventForBotRoutineDelivery({
    id: "run-1",
    botId: "bot-cos",
    botName: "Chief of Staff",
    routineName: "Morning Roundup",
    body: "2 urgent emails waiting.",
    instanceId: "mac-1",
  })!;
  await service.notify(event);
  // Dedupe: sending the same event again is ignored.
  await service.notify(event);

  assert.equal(sent.length, 2, "dev-c lacks bot:read and chat:read so it is skipped");
  const iosReq = sent.find((r) => r.platform === "ios")!;
  const androidReq = sent.find((r) => r.platform === "android")!;
  assert.ok(iosReq.kind === "scheduled_run" && androidReq.kind === "scheduled_run");
  assert.notEqual(iosReq.sealed, androidReq.sealed);
  assert.equal(
    openPushPreview(keyA, "scheduled_run", iosReq.sealed)?.body,
    "2 urgent emails waiting.",
  );
  assert.equal(openPushPreview(keyB, "scheduled_run", iosReq.sealed), null);
  assert.equal(
    openPushPreview(keyB, "scheduled_run", androidReq.sealed)?.body,
    "Scheduled task finished",
  );
});

test("forgets a token the relay reports as gone", async () => {
  const key = randomBytes(32);
  const devices = [makeDevice("dev-gone", "ios", key)];
  const cleared: string[] = [];
  const service = createPushService({
    registry: {
      listPushDevices: () => devices.filter((d) => !cleared.includes(d.deviceId)),
      clearDevicePush: async (deviceId) => {
        cleared.push(deviceId);
      },
    },
    sender: {
      send: async (): Promise<PushSendOutcome> => "gone",
    },
  });
  await service.notify(
    eventForBotRoutineDelivery({
      id: "r-1",
      botId: "bot-1",
      botName: "Scout",
      routineName: "Check",
      body: "Update",
      instanceId: "mac-1",
    })!,
  );
  assert.deepEqual(cleared, ["dev-gone"]);
});

test("pushes live activity update and end, and skips duplicate completion alert for the live activity device", async () => {
  const key = randomBytes(32);
  const sent: RelaySendRequest[] = [];
  const service = createPushService({
    registry: {
      listPushDevices: () => [makeDevice("dev-ios", "ios", key)],
      clearDevicePush: async () => undefined,
    },
    sender: {
      send: async (req) => {
        sent.push(req);
        return "sent";
      },
    },
    now: () => 1_795_327_700_000,
  });

  service.registerLiveActivity("dev-ios", "run-42", "b".repeat(64));
  const lookup = {
    instanceId: "mac-1",
    chatTitle: () => "Build fix",
    prompt: () => undefined,
  };
  const base: HostRunSummary = {
    runId: "run-42",
    chatId: "chat-9",
    origin: "renderer",
    state: "working",
    startedAt: "2026-12-01T12:00:00.000Z",
    updatedAt: "2026-12-01T12:00:05.000Z",
    lastSequence: 1,
    pendingApprovalIds: [],
    pendingQuestionIds: [],
  };
  await service.noteRunChange(base, false, lookup);
  await service.noteRunChange(
    { ...base, lastSequence: 2, state: "needs_approval", pendingApprovalIds: ["ap-1"] },
    false,
    lookup,
  );
  assert.ok(sent.some((r) => r.kind === "live_activity" && r.event === "update"));
  assert.ok(sent.some((r) => r.kind === "approval"));

  sent.length = 0;
  await service.noteRunChange(
    { ...base, lastSequence: 3, state: "done", pendingApprovalIds: [] },
    false,
    lookup,
  );
  assert.equal(
    sent.length,
    1,
    "only live_activity end is sent; duplicate completed alert is skipped",
  );
  assert.equal(sent[0]?.kind, "live_activity");
  if (sent[0]?.kind === "live_activity") {
    assert.equal(sent[0].event, "end");
    assert.equal(sent[0].alertKind, "completed");
  }
});

test("noteRunChange enforces chatAllowed isolation and requires runs:observe for Live Activity pushes", async () => {
  const key = randomBytes(32);
  const sent: RelaySendRequest[] = [];
  const service = createPushService({
    registry: {
      listPushDevices: () => [
        makeDevice("dev-no-observe", "ios", key, { capabilities: ["push:alerts", "chat:read"] }),
        makeDevice("dev-full", "ios", key),
      ],
      clearDevicePush: async () => undefined,
    },
    sender: {
      send: async (req) => {
        sent.push(req);
        return "sent";
      },
    },
    now: () => 1_795_327_700_000,
  });

  const hiddenBase: HostRunSummary = {
    runId: "run-hidden",
    chatId: "chat-hidden-workspace",
    origin: "renderer",
    state: "done",
    startedAt: "2026-12-01T12:00:00.000Z",
    updatedAt: "2026-12-01T12:00:05.000Z",
    lastSequence: 1,
    pendingApprovalIds: [],
    pendingQuestionIds: [],
  };
  await service.noteRunChange(hiddenBase, false, {
    instanceId: "mac-1",
    chatAllowed: () => false,
    chatTitle: () => "Private secret",
    prompt: () => undefined,
  });
  assert.equal(sent.length, 0, "hidden workspace or Bot chat must not fan out push alerts");

  service.registerLiveActivity("dev-no-observe", "run-obs", "c".repeat(64));
  service.registerLiveActivity("dev-full", "run-obs", "d".repeat(64));
  await service.noteRunChange({ ...hiddenBase, runId: "run-obs", chatId: "chat-visible" }, false, {
    instanceId: "mac-1",
    chatAllowed: () => true,
    chatTitle: () => "Visible chat",
    prompt: () => undefined,
  });
  const liveSends = sent.filter((r) => r.kind === "live_activity");
  assert.equal(liveSends.length, 1, "only device with runs:observe receives Live Activity push");
});

test("stale 410 from an old token does not clear a newer registration or revoke its Live Activity", async () => {
  const key = randomBytes(32);
  let storedToken = "a".repeat(64);
  const clearCalls: Array<{ deviceId: string; expectedToken?: string }> = [];
  let releaseOldSend: (() => void) | undefined;
  const sentTokens: string[] = [];

  const service = createPushService({
    registry: {
      listPushDevices: () => [
        {
          ...makeDevice("dev-rotate", "ios", key),
          push: { ...makeDevice("dev-rotate", "ios", key).push, token: storedToken },
        },
      ],
      clearDevicePush: async (deviceId, expectedToken) => {
        clearCalls.push({ deviceId, expectedToken });
        if (expectedToken !== undefined && expectedToken !== storedToken) return false;
        storedToken = "";
        return true;
      },
    },
    sender: {
      send: async (req) => {
        sentTokens.push(req.token);
        if (req.token === "a".repeat(64)) {
          await new Promise<void>((resolve) => {
            releaseOldSend = resolve;
          });
          return "gone";
        }
        return "sent";
      },
    },
    now: () => 1_795_327_700_000,
  });

  service.registerLiveActivity("dev-rotate", "run-keep", "f".repeat(64));
  const pendingSend = service.notify(
    eventForBotRoutineDelivery({
      id: "r-stale-410",
      botId: "bot-1",
      botName: "Scout",
      routineName: "Check",
      body: "Update",
      instanceId: "mac-1",
    })!,
  );
  // Wait for send to be in flight, then simulate phone re-registering a new token.
  await new Promise((resolve) => setImmediate(resolve));
  storedToken = "b".repeat(64);
  releaseOldSend?.();
  await pendingSend;

  assert.equal(clearCalls.length, 1);
  assert.equal(clearCalls[0]?.expectedToken, "a".repeat(64));
  assert.equal(storedToken, "b".repeat(64), "newer token must survive stale 410");

  // Live Activity token must also remain intact because the registration was not cleared.
  await service.noteRunChange(
    {
      runId: "run-keep",
      chatId: "chat-1",
      origin: "renderer",
      state: "done",
      startedAt: "2026-12-01T12:00:00.000Z",
      updatedAt: "2026-12-01T12:00:05.000Z",
      lastSequence: 2,
      pendingApprovalIds: [],
      pendingQuestionIds: [],
    },
    false,
    { instanceId: "mac-1", chatTitle: () => "Chat", prompt: () => undefined },
  );
  assert.ok(sentTokens.includes("f".repeat(64)), "Live Activity token must survive stale 410");
});

test("noteRunChange serializes per run and rejects out-of-order stale lastSequence summaries", async () => {
  const key = randomBytes(32);
  const sent: RelaySendRequest[] = [];
  const service = createPushService({
    registry: {
      listPushDevices: () => [makeDevice("dev-seq", "ios", key)],
      clearDevicePush: async () => undefined,
    },
    sender: {
      send: async (req) => {
        sent.push(req);
        return "sent";
      },
    },
    now: () => 1_795_327_700_000,
  });

  let releaseFirstCheck: (() => void) | undefined;
  let checkCount = 0;
  const base: HostRunSummary = {
    runId: "run-seq",
    chatId: "chat-1",
    origin: "renderer",
    state: "working",
    startedAt: "2026-12-01T12:00:00.000Z",
    updatedAt: "2026-12-01T12:00:05.000Z",
    lastSequence: 1,
    pendingApprovalIds: [],
    pendingQuestionIds: [],
  };
  const lookup = {
    instanceId: "mac-1",
    chatAllowed: async () => {
      checkCount += 1;
      if (checkCount === 1) {
        await new Promise<void>((resolve) => {
          releaseFirstCheck = resolve;
        });
      }
      return true;
    },
    chatTitle: () => "Seq chat",
    prompt: () => undefined,
  };

  // Emit seq 3 (terminal done) before releasing, then concurrently emit older seq 2 (needs_approval).
  const pTerminal = service.noteRunChange(
    { ...base, lastSequence: 3, state: "done" },
    false,
    lookup,
  );
  const pStale = service.noteRunChange(
    { ...base, lastSequence: 2, state: "needs_approval", pendingApprovalIds: ["ap-old"] },
    false,
    lookup,
  );
  await new Promise((resolve) => setImmediate(resolve));
  releaseFirstCheck?.();
  await Promise.all([pTerminal, pStale]);

  assert.deepEqual(
    sent.map((r) => r.kind),
    ["completed"],
    "stale lower-sequence summary must not emit approval or overwrite terminal state",
  );
});

test("noteRunChange skips chatAllowed/chatTitle with 0 push devices while keeping lastRunSummaries accurate for mid-run pairing", async () => {
  const key = randomBytes(32);
  const devices: RegisteredPushDevice[] = [];
  const sent: RelaySendRequest[] = [];
  let chatAllowedCalls = 0;
  let chatTitleCalls = 0;
  let listDevicesCalls = 0;

  const service = createPushService({
    registry: {
      listPushDevices: () => {
        listDevicesCalls += 1;
        return [...devices];
      },
      clearDevicePush: async () => undefined,
    },
    sender: {
      send: async (req) => {
        sent.push(req);
        return "sent";
      },
    },
    now: () => 1_795_327_700_000,
  });

  const lookup = {
    instanceId: "mac-1",
    chatAllowed: () => {
      chatAllowedCalls += 1;
      return true;
    },
    chatTitle: () => {
      chatTitleCalls += 1;
      return "Deploy pipeline";
    },
    prompt: () => undefined,
  };
  const base: HostRunSummary = {
    runId: "run-mid-pair",
    chatId: "chat-deploy",
    origin: "renderer",
    state: "working",
    startedAt: "2026-12-01T12:00:00.000Z",
    updatedAt: "2026-12-01T12:00:05.000Z",
    lastSequence: 1,
    pendingApprovalIds: [],
    pendingQuestionIds: [],
  };

  // Phase 1: 0 push devices paired across working -> needs_approval -> working ticks.
  await service.noteRunChange(base, false, lookup);
  await service.noteRunChange(
    { ...base, lastSequence: 2, state: "needs_approval", pendingApprovalIds: ["ap-1"] },
    false,
    lookup,
  );
  await service.noteRunChange(
    { ...base, lastSequence: 3, state: "working", pendingApprovalIds: [] },
    false,
    lookup,
  );

  assert.equal(chatAllowedCalls, 0, "0 push devices must never invoke chatAllowed");
  assert.equal(chatTitleCalls, 0, "0 push devices must never invoke chatTitle");
  assert.equal(
    listDevicesCalls,
    1,
    "non-push working ticks must not even query listPushDevices; only needs_approval checks",
  );
  assert.equal(sent.length, 0);

  // Phase 2: phone pairs mid-run before another approval and terminal completion.
  devices.push(makeDevice("dev-mid", "ios", key));
  // Repeated working progress tick still skips chatAllowed/chatTitle.
  await service.noteRunChange({ ...base, lastSequence: 4, state: "working" }, false, lookup);
  assert.equal(chatAllowedCalls, 0, "working->working progress tick must not query chatAllowed");

  // Re-emitting a stale seq 2 after mid-run pairing must still be rejected via lastRunSummaries.
  await service.noteRunChange(
    { ...base, lastSequence: 2, state: "needs_approval", pendingApprovalIds: ["ap-1"] },
    false,
    lookup,
  );
  assert.equal(chatAllowedCalls, 0, "stale sequence must be dropped even after pairing");
  assert.equal(sent.length, 0);

  // Terminal done after mid-run pairing fires accurately with the chat title.
  await service.noteRunChange({ ...base, lastSequence: 5, state: "done" }, false, lookup);
  assert.equal(chatAllowedCalls, 1);
  assert.equal(chatTitleCalls, 1);
  assert.deepEqual(
    sent.map((r) => r.kind),
    ["completed"],
  );
  const completedReq = sent[0];
  assert.ok(completedReq && completedReq.kind === "completed");
  assert.equal(openPushPreview(key, "completed", completedReq.sealed)?.title, "Deploy pipeline");
});

test("noteRunChange skips chatAllowed when paired devices are ineligible and handles rapid transitions and failing relay cleanly", async () => {
  const key = randomBytes(32);
  let failListDevices = false;
  const logged: string[] = [];
  let chatAllowedCalls = 0;
  let sendAttempts = 0;
  let currentDevices: RegisteredPushDevice[] = [
    makeDevice("dev-muted", "ios", key, {
      push: {
        ...makeDevice("dev-muted", "ios", key).push,
        preferences: {
          needsAnswer: false,
          responseReady: false,
          runFailed: false,
          botNeedsMe: false,
          scheduledTasks: false,
          showMessageText: false,
        },
      },
    }),
  ];

  const service = createPushService({
    registry: {
      listPushDevices: async () => {
        if (failListDevices) throw new Error("registry read failed");
        return currentDevices;
      },
      clearDevicePush: async () => undefined,
    },
    sender: {
      send: async () => {
        sendAttempts += 1;
        return sendAttempts % 2 === 0 ? "dropped" : Promise.reject(new Error("relay down"));
      },
    },
    now: () => 1_795_327_700_000,
    onLog: (phase) => logged.push(phase),
  });

  const base: HostRunSummary = {
    runId: "run-muted",
    chatId: "chat-1",
    origin: "renderer",
    state: "done",
    startedAt: "2026-12-01T12:00:00.000Z",
    updatedAt: "2026-12-01T12:00:05.000Z",
    lastSequence: 1,
    pendingApprovalIds: [],
    pendingQuestionIds: [],
  };

  // Muted device with no Live Activity: chatAllowed must not be called.
  await service.noteRunChange(base, false, {
    instanceId: "mac-1",
    chatAllowed: () => {
      chatAllowedCalls += 1;
      return true;
    },
    chatTitle: () => "Muted",
    prompt: () => undefined,
  });
  assert.equal(chatAllowedCalls, 0);
  assert.equal(sendAttempts, 0);

  // Registry failure logs push_list_devices_failed and does not throw or call chatAllowed.
  failListDevices = true;
  await service.noteRunChange({ ...base, runId: "run-reg-fail", lastSequence: 1 }, false, {
    instanceId: "mac-1",
    chatAllowed: () => {
      chatAllowedCalls += 1;
      return true;
    },
    chatTitle: () => "RegFail",
    prompt: () => undefined,
  });
  assert.equal(chatAllowedCalls, 0);
  assert.deepEqual(logged, ["push_list_devices_failed"]);

  // Rapid transitions across 200 runs with a failing/dropping push relay never reject.
  failListDevices = false;
  currentDevices = [makeDevice("dev-active", "ios", key)];
  const rapidRuns: Promise<void>[] = [];
  for (let i = 0; i < 200; i += 1) {
    const runId = `run-rapid-${i}`;
    const chatId = `chat-rapid-${i}`;
    const runBase: HostRunSummary = { ...base, runId, chatId, state: "working", lastSequence: 1 };
    const lookup = {
      instanceId: "mac-1",
      chatAllowed: () => true,
      chatTitle: () => `Rapid ${i}`,
      prompt: () => undefined,
    };
    rapidRuns.push(
      service.noteRunChange(runBase, false, lookup),
      service.noteRunChange(
        { ...runBase, lastSequence: 2, state: "needs_approval", pendingApprovalIds: [`ap-${i}`] },
        false,
        lookup,
      ),
      service.noteRunChange({ ...runBase, lastSequence: 3, state: "done" }, false, lookup),
      service.noteRunChange({ ...runBase, lastSequence: 4, state: "done" }, true, lookup),
    );
  }
  await Promise.all(rapidRuns);
  assert.equal(sendAttempts, 400, "each of 200 runs attempted 1 approval + 1 terminal push");
});
