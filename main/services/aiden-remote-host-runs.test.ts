import assert from "node:assert/strict";
import { EventEmitter } from "node:events";
import type { ServerResponse } from "node:http";
import test from "node:test";
import {
  AIDEN_REMOTE_RUN_EPOCH_HEADER,
  AidenRemoteHostRunService,
  type AidenRemoteHostRunControls,
  type AidenRemoteRunChatAccess,
} from "./aiden-remote-host-runs.js";
import { AidenRemoteServiceError } from "./aiden-remote-errors.js";
import type { AidenRemoteCapability } from "./aiden-remote-protocol.js";
import { HostRunRegistry, type HostRunRegistryOptions } from "./host-run-registry.js";

class RecordingResponse extends EventEmitter {
  status = 0;
  headers: Record<string, string> = {};
  body = "";
  destroyed = false;
  writableEnded = false;

  writeHead(status: number, headers: Record<string, string>): this {
    this.status = status;
    this.headers = headers;
    return this;
  }

  write(chunk: string): boolean {
    this.body += chunk;
    return true;
  }

  end(): this {
    this.writableEnded = true;
    queueMicrotask(() => this.emit("finish"));
    return this;
  }

  destroy(): this {
    if (this.destroyed) return this;
    this.destroyed = true;
    this.emit("close");
    return this;
  }

  frames(): Array<{
    id: string;
    event: string;
    data: { sequence: number; terminal: boolean; payload: Record<string, unknown> };
  }> {
    return this.body
      .split("\n\n")
      .filter((block) => block.startsWith("id: "))
      .map((block) => {
        const [idLine, eventLine, dataLine] = block.split("\n");
        return {
          id: idLine!.slice("id: ".length),
          event: eventLine!.slice("event: ".length),
          data: JSON.parse(dataLine!.slice("data: ".length)),
        };
      });
  }

  asServerResponse(): ServerResponse {
    return this as unknown as ServerResponse;
  }
}

const controller = (id: string) => ({
  id,
  capabilities: new Set<AidenRemoteCapability>(["runs:observe", "runs:control"]),
});
const observer = (id: string) => ({
  id,
  capabilities: new Set<AidenRemoteCapability>(["runs:observe"]),
});

/** A phone holding the phone-scoped run subset (contract revision 24). */
const phone = (id: string) => ({
  id,
  type: "iphone",
  capabilities: new Set<AidenRemoteCapability>(["runs:observe", "runs:control"]),
});

const KEY_A = "key-controller-a-0001";
const KEY_B = "key-controller-b-0001";

/** Approval details of a kind the journal's allowlist keeps (a scheduled task). */
function scheduleDetails() {
  return {
    kind: "scheduled-task",
    action: "create",
    taskId: null,
    expectedUpdatedAt: null,
    enabled: true,
    name: "Nightly tests",
    prompt: "Run npm test.",
    script: null,
    cron: "0 9 * * *",
    timezone: "UTC",
    nextRunAt: 2_000_000_000_000,
    notify: true,
    mode: "llm",
    permission: "full",
    workspaceId: null,
    workspaceName: null,
    mcpServerIds: [],
    mcpServerNames: [],
    providerId: "local-provider",
    providerName: "Local Provider",
    model: "local-model",
    modelName: "Local Model",
    legacyGlobalMcp: false,
    schedulerEnabled: true,
  };
}

function approval(approvalId: string, extra: Record<string, unknown> = {}) {
  return {
    approvalId,
    summary: "Run npm test",
    toolCallId: "call-a",
    toolName: "run_command",
    scopes: ["once", "chat"],
    details: scheduleDetails(),
    ...extra,
  };
}

function questionnaire(promptId: string, runId: string) {
  return {
    version: 1,
    promptId,
    streamId: runId,
    toolCallId: "call-q",
    questions: [
      {
        question: "Which branch should I target?",
        header: "Branch",
        options: [
          { label: "main", description: "The default branch." },
          { label: "release", description: "The release branch." },
        ],
      },
    ],
    expiresAt: "2026-10-02T12:00:00.000Z",
  };
}

/**
 * A real HostRunRegistry behind host-authority controls that behave like the
 * production ones: the first settlement wins and later ones report false.
 */
function harness(registryOptions: Partial<HostRunRegistryOptions> = {}) {
  const clock = { now: 10_000 };
  const registry = new HostRunRegistry({
    now: () => clock.now,
    epoch: "epoch-runs",
    ...registryOptions,
  });
  const effects = { cancels: 0, approvals: [] as string[], answers: 0, inputs: [] as string[] };
  const controls: AidenRemoteHostRunControls = {
    cancel(runId) {
      effects.cancels += 1;
      const summary = registry.summary(runId);
      if (!summary || summary.state === "done" || summary.state === "cancelled") return false;
      registry.publish(runId, "chat:done", { cancelled: true });
      return true;
    },
    approve({ approvalId, decision }) {
      if (!registry.pendingPrompt(approvalId)) return false;
      effects.approvals.push(`${approvalId}:${decision}`);
      registry.resolveAttention(approvalId, { kind: "approval", decision });
      return true;
    },
    answer({ promptId }) {
      if (!registry.pendingPrompt(promptId)) return "rejected";
      effects.answers += 1;
      registry.resolveAttention(promptId, { kind: "question", outcome: "answered" });
      return "answered";
    },
    async admitInput({ mode, text }) {
      effects.inputs.push(`${mode}:${text}`);
      return {
        admitted: true,
        queue: mode === "steer" ? "steer" : "follow-up",
        committed: true,
        messageId: "message-1",
      };
    },
  };
  const service = new AidenRemoteHostRunService({ registry, controls, now: () => clock.now });
  const accessed: string[] = [];
  const access: AidenRemoteRunChatAccess = async (chatId, action) => {
    accessed.push(chatId);
    return action();
  };
  registry.begin({ runId: "run-1", chatId: "chat-1", origin: "renderer" });
  return { clock, registry, service, effects, access, accessed };
}

function open(
  service: AidenRemoteHostRunService,
  device: ReturnType<typeof controller> | ReturnType<typeof phone>,
  runId: string,
  after = 0,
  checkpoint = false,
) {
  const response = new RecordingResponse();
  service.openRunEvents(device, runId, after, response.asServerResponse(), undefined, checkpoint);
  return response;
}

async function rejection(promise: Promise<unknown>): Promise<AidenRemoteServiceError> {
  try {
    await promise;
  } catch (error) {
    assert.ok(error instanceof AidenRemoteServiceError, String(error));
    return error;
  }
  assert.fail("expected the request to be rejected");
}

function thrown(action: () => unknown): AidenRemoteServiceError {
  try {
    action();
  } catch (error) {
    assert.ok(error instanceof AidenRemoteServiceError, String(error));
    return error;
  }
  assert.fail("expected the request to be rejected");
}

test("a run stream replays the journal, follows live events and ends with run.ended", async () => {
  const { registry, service } = harness();
  registry.publish("run-1", "chat:delta", { delta: "Hello" });
  const response = open(service, controller("device-a"), "run-1");
  assert.equal(response.status, 200);
  assert.equal(response.headers[AIDEN_REMOTE_RUN_EPOCH_HEADER], "epoch-runs");

  registry.publish("run-1", "chat:delta", { delta: " there" });
  registry.publish("run-1", "chat:done", {
    chat: { messages: [{ id: "assistant-1", role: "assistant" }] },
  });
  await new Promise((resolve) => setImmediate(resolve));

  const frames = response.frames();
  assert.deepEqual(frames[0]!.data.payload, {
    runId: "run-1",
    chatId: "chat-1",
    origin: "renderer",
  });
  assert.equal(frames[0]!.event, "run.started");
  const tail = frames.slice(-2);
  assert.deepEqual(
    tail.map((frame) => [frame.event, frame.data.terminal]),
    [
      ["done", true],
      ["run.ended", true],
    ],
  );
  // run.ended repeats the terminal event's sequence; it is not a duplicate.
  assert.equal(tail[1]!.id, tail[0]!.id);
  assert.deepEqual(tail[1]!.data.payload, { runId: "run-1", chatId: "chat-1", state: "done" });
  assert.deepEqual(
    frames.map((frame) => frame.data.sequence),
    [...frames.slice(0, -1).map((_, index) => index + 1), tail[0]!.data.sequence],
  );
  assert.equal(response.writableEnded, true);
});

test("Last-Event-ID resumes after the cursor, and a cursor ahead of the journal is refused", () => {
  const { registry, service } = harness();
  registry.publish("run-1", "chat:approval", approval("approval-1"));
  registry.publish("run-1", "chat:questionnaire", questionnaire("prompt-1", "run-1"));
  const head = registry.summary("run-1")!.lastSequence;

  const resumed = open(service, controller("device-a"), "run-1", head - 1);
  assert.deepEqual(
    resumed.frames().map((frame) => [Number(frame.id), frame.event]),
    [[head, "question_required"]],
  );

  const error = thrown(() => open(service, controller("device-a"), "run-1", head + 1));
  assert.equal(error.code, "invalid_request");
  assert.equal(error.status, 400);
});

test("a cursor behind retention gets a gap snapshot carrying every pending prompt", () => {
  // Folding is off so each delta is its own event and the approval falls out of retention.
  const { registry, service } = harness({ maxEventsPerRun: 3, deltaCoalesceMs: 0 });
  registry.publish("run-1", "chat:approval", approval("approval-1"));
  for (const delta of ["a", "b", "c", "d"]) registry.publish("run-1", "chat:delta", { delta });

  const response = open(service, controller("device-a"), "run-1", 0);
  const [snapshot, ...rest] = response.frames();
  assert.equal(snapshot!.event, "snapshot");
  const payload = snapshot!.data.payload as Record<string, unknown> & {
    approvals: Array<Record<string, unknown>>;
  };
  assert.equal(payload.reason, "gap");
  assert.equal(payload.epoch, "epoch-runs");
  assert.equal(payload.state, "needs_approval");
  assert.deepEqual(payload.pendingApprovalIds, ["approval-1"]);
  assert.equal(payload.approvals[0]!.approvalId, "approval-1");
  assert.deepEqual(payload.approvals[0]!.details, scheduleDetails());
  assert.equal(snapshot!.data.sequence, (payload.nextSequence as number) - 1);
  // After the snapshot the stream continues contiguously from the retained head.
  assert.deepEqual(
    rest.map((frame) => frame.data.sequence),
    rest.map((_, index) => (payload.nextSequence as number) + index),
  );
  assert.equal(rest[rest.length - 1]!.data.sequence, registry.summary("run-1")!.lastSequence);
});

test("an unknown run is run_gone on every run route", async () => {
  const { service, access } = harness();
  for (const error of [
    thrown(() => open(service, controller("device-a"), "run-missing")),
    thrown(() => service.chatIdForRun("run-missing")),
    thrown(() => service.currentRunId("chat-missing")),
    await rejection(service.cancel("device-a", "run-missing", KEY_A, access)),
    await rejection(
      service.submitInput("device-a", "run-missing", { mode: "queue", text: "hi" }, KEY_A, access),
    ),
    await rejection(
      service.respondApproval(
        "device-a",
        "run-missing",
        "approval-1",
        { decision: "deny" },
        KEY_A,
        access,
      ),
    ),
  ]) {
    assert.equal(error.code, "run_gone");
    assert.equal(error.status, 404);
  }
});

test("observers without runs:control see the approval summary but not its tool details", () => {
  const { registry, service } = harness();
  registry.publish("run-1", "chat:approval", approval("approval-1"));
  const observed = open(service, observer("device-observe"), "run-1");
  const controlled = open(service, controller("device-control"), "run-1");

  const observedPrompt = observed.frames().find((frame) => frame.event === "approval_required")!;
  const controlledPrompt = controlled
    .frames()
    .find((frame) => frame.event === "approval_required")!;
  assert.equal(observedPrompt.data.payload.summary, "Run npm test");
  assert.equal("details" in observedPrompt.data.payload, false);
  assert.deepEqual(controlledPrompt.data.payload.details, scheduleDetails());
});

test("a phone attached to a foreign run sees the phone projection: summary, canAllow and no tool details", async () => {
  const { registry, service } = harness();
  registry.publish("run-1", "chat:tool", {
    toolName: "run_command",
    phase: "call",
    args: { command: "secret" },
  });
  registry.publish("run-1", "chat:approval", approval("approval-1"));
  registry.publish(
    "run-1",
    "chat:approval",
    approval("approval-2", { details: { kind: "unrecognized", secret: "x" } }),
  );
  const response = open(service, phone("device-phone"), "run-1");

  const frames = response.frames();
  assert.deepEqual(frames[0]!.data.payload, {
    runId: "run-1",
    chatId: "chat-1",
    origin: "renderer",
  });
  const tool = frames.find((frame) => frame.event === "tool_started")!;
  assert.deepEqual(tool.data.payload, { toolId: "tool_1", name: "run_command" });
  const prompts = frames
    .filter((frame) => frame.event === "approval_required")
    .map((frame) => frame.data.payload);
  // A scheduled-task approval may be allowed from the phone with its scopes, but its details never travel.
  assert.deepEqual(prompts[0], {
    approvalId: "approval-1",
    summary: "Run npm test",
    toolCallId: "call-a",
    toolName: "run_command",
    canAllow: true,
    scopes: ["once", "chat"],
  });
  // Withheld details make the approval deny-only on a phone, without scopes.
  assert.deepEqual(prompts[1], {
    approvalId: "approval-2",
    summary: "Run npm test",
    toolCallId: "call-a",
    toolName: "run_command",
    canAllow: false,
  });
});

test("a phone that opted into schedule cards sees the card on run approvals and gap snapshots, nothing else changes", () => {
  const { registry, service } = harness({ maxEventsPerRun: 3, deltaCoalesceMs: 0 });
  registry.publish("run-1", "chat:approval", approval("approval-1"));
  const carded = {
    ...phone("device-cards"),
    capabilities: new Set<AidenRemoteCapability>([
      "runs:observe",
      "runs:control",
      "schedule:read",
      "schedule:cards",
    ]),
  };
  // The opt-in alone is not enough: the card carries the task's instructions.
  const unreadable = {
    ...phone("device-no-read"),
    capabilities: new Set<AidenRemoteCapability>([
      "runs:observe",
      "runs:control",
      "schedule:cards",
    ]),
  };
  const live = (device: typeof carded) =>
    open(service, device, "run-1")
      .frames()
      .find((frame) => frame.event === "approval_required")!.data.payload;

  const plain = live(phone("device-plain"));
  const withCard = live(carded);
  const { schedule, ...rest } = withCard as Record<string, unknown> & {
    schedule?: Record<string, unknown>;
  };
  assert.deepEqual(rest, plain, "the card is the only difference");
  assert.equal(withCard.canAllow, true);
  assert.equal("details" in withCard, false);
  assert.equal(schedule?.name, "Nightly tests");
  assert.equal(schedule?.prompt, "Run npm test.");
  assert.equal("schedule" in live(unreadable), false);
  // A desktop controller decides from the full details, so it never needs the card.
  const mac = live({ ...carded, id: "device-mac", type: "mac" });
  assert.equal("schedule" in mac, false);
  assert.deepEqual(mac.details, scheduleDetails());

  // Pushed out of retention, the approval comes back in the gap snapshot with the same card.
  for (const delta of ["a", "b", "c", "d"]) registry.publish("run-1", "chat:delta", { delta });
  const snapshot = open(service, carded, "run-1").frames()[0]!;
  assert.equal(snapshot.event, "snapshot");
  const [pending] = (snapshot.data.payload as { approvals: Array<Record<string, unknown>> })
    .approvals;
  assert.deepEqual(pending!.schedule, schedule);
  assert.equal(pending!.canAllow, true);
});

test("a phone may allow the Computer Use access card from a foreign run with its scopes", async () => {
  const { registry, service } = harness();
  registry.publish(
    "run-1",
    "chat:approval",
    approval("approval-1", {
      toolName: "computer_use",
      details: { kind: "computer-use-access" },
      scopes: ["chat", "always"],
    }),
  );
  const response = open(service, phone("device-phone"), "run-1");

  const prompt = response.frames().find((frame) => frame.event === "approval_required")!
    .data.payload;
  assert.equal(prompt.canAllow, true);
  assert.deepEqual(prompt.scopes, ["chat", "always"]);
  assert.equal("details" in prompt, false);
});

test("a phone may deny a host-only approval but allowing it is refused with no effect", async () => {
  const { registry, service, access, effects } = harness();
  registry.publish(
    "run-1",
    "chat:approval",
    approval("approval-1", { details: { kind: "unrecognized" } }),
  );

  const refused = await rejection(
    service.respondApproval(
      "device-phone",
      "run-1",
      "approval-1",
      { decision: "allow" },
      KEY_A,
      access,
      {
        phoneScoped: true,
      },
    ),
  );
  assert.equal(refused.code, "capability_denied");
  assert.equal(refused.status, 403);
  assert.deepEqual(effects.approvals, []);

  const denied = await service.respondApproval(
    "device-phone",
    "run-1",
    "approval-1",
    { decision: "deny" },
    KEY_B,
    access,
    { phoneScoped: true },
  );
  assert.equal(denied.decision, "deny");
  assert.deepEqual(effects.approvals, ["approval-1:deny"]);
});

test("a hook the agent proposed can be denied from a paired Mac but allowed only on the host", async () => {
  const { registry, service, access, effects } = harness();
  registry.publish(
    "run-1",
    "chat:approval",
    approval("approval-1", {
      toolName: "hooks",
      details: { kind: "hook-proposal" },
    }),
  );
  const controlled = open(service, controller("device-mac"), "run-1");
  const prompt = controlled.frames().find((frame) => frame.event === "approval_required")!
    .data.payload;
  // The journal's details allowlist does not know the kind, so a paired
  // controller sees the summary marked as withheld, never the hook itself.
  assert.equal(prompt.detailsOmitted, true);
  assert.equal("details" in prompt, false);

  const refused = await rejection(
    service.respondApproval(
      "device-mac",
      "run-1",
      "approval-1",
      { decision: "allow" },
      KEY_A,
      access,
    ),
  );
  assert.equal(refused.code, "capability_denied");
  assert.equal(refused.status, 403);
  assert.deepEqual(effects.approvals, []);

  const denied = await service.respondApproval(
    "device-mac",
    "run-1",
    "approval-1",
    { decision: "deny" },
    KEY_B,
    access,
  );
  assert.equal(denied.decision, "deny");
  assert.deepEqual(effects.approvals, ["approval-1:deny"]);
});

test("a phone losing an approval race to the Mac learns the Mac's decision and when it was made", async () => {
  const { registry, service, access } = harness();
  registry.publish("run-1", "chat:approval", approval("approval-1"));
  const stream = open(service, phone("device-phone"), "run-1");

  const mac = await service.respondApproval(
    "device-mac",
    "run-1",
    "approval-1",
    { decision: "allow" },
    KEY_A,
    access,
  );
  const lost = await rejection(
    service.respondApproval(
      "device-phone",
      "run-1",
      "approval-1",
      { decision: "deny" },
      KEY_B,
      access,
      {
        phoneScoped: true,
      },
    ),
  );
  assert.equal(lost.code, "approval_resolved");
  assert.deepEqual(lost.details, { decision: "allow", resolvedAt: mac.resolvedAt });
  await new Promise((resolve) => setImmediate(resolve));
  const resolved = stream.frames().find((frame) => frame.event === "approval_resolved");
  assert.equal(resolved?.data.payload.approvalId, "approval-1");
  assert.equal(resolved?.data.payload.decision, "allow");
});

test("two controllers racing one approval: one wins, the loser learns the winning decision", async () => {
  const { registry, service, effects, access } = harness();
  registry.publish("run-1", "chat:approval", approval("approval-1"));

  const [first, second] = await Promise.allSettled([
    service.respondApproval(
      "device-a",
      "run-1",
      "approval-1",
      { decision: "allow" },
      KEY_A,
      access,
    ),
    service.respondApproval("device-b", "run-1", "approval-1", { decision: "deny" }, KEY_B, access),
  ]);
  assert.equal(first.status, "fulfilled");
  assert.equal(second.status, "rejected");
  const winner = (
    first as PromiseFulfilledResult<Awaited<ReturnType<typeof service.respondApproval>>>
  ).value;
  assert.equal(winner.decision, "allow");
  assert.deepEqual(effects.approvals, ["approval-1:allow"]);

  const loser = (second as PromiseRejectedResult).reason as AidenRemoteServiceError;
  assert.equal(loser.code, "approval_resolved");
  assert.equal(loser.status, 409);
  assert.deepEqual(loser.details, { decision: "allow", resolvedAt: winner.resolvedAt });

  // Each replay returns its original result without a second effect.
  assert.deepEqual(
    await service.respondApproval(
      "device-a",
      "run-1",
      "approval-1",
      { decision: "allow" },
      KEY_A,
      access,
    ),
    winner,
  );
  const replayedLoss = await rejection(
    service.respondApproval("device-b", "run-1", "approval-1", { decision: "deny" }, KEY_B, access),
  );
  assert.equal(replayedLoss.code, "approval_resolved");
  assert.deepEqual(replayedLoss.details, loser.details);
  assert.deepEqual(effects.approvals, ["approval-1:allow"]);
});

test("a reused Idempotency-Key with a different body is refused, and malformed keys are rejected", async () => {
  const { registry, service, access, effects } = harness();
  registry.publish("run-1", "chat:approval", approval("approval-1"));
  await service.respondApproval(
    "device-a",
    "run-1",
    "approval-1",
    { decision: "deny" },
    KEY_A,
    access,
  );

  const conflict = await rejection(
    service.respondApproval(
      "device-a",
      "run-1",
      "approval-1",
      { decision: "allow" },
      KEY_A,
      access,
    ),
  );
  assert.equal(conflict.status, 409);
  assert.notEqual(conflict.code, "approval_resolved");

  for (const key of [
    "",
    "short-key",
    "spaces are not allowed!",
    "k".repeat(129),
    "naïve-key-0000000000",
  ]) {
    const invalid = await rejection(service.cancel("device-a", "run-1", key, access));
    assert.equal(invalid.code, "invalid_request", key);
  }
  assert.equal(effects.cancels, 0);
  assert.deepEqual(effects.approvals, ["approval-1:deny"]);
});

test("allowing an approval whose details were withheld must happen on the host", async () => {
  const { registry, service, access, effects } = harness({ maxEventBytesPerRun: 2_048 });
  registry.publish(
    "run-1",
    "chat:approval",
    approval("approval-1", { details: { blob: "x".repeat(4_096) } }),
  );
  assert.equal(registry.pendingPrompt("approval-1")!.payload.detailsOmitted, true);

  const refused = await rejection(
    service.respondApproval(
      "device-a",
      "run-1",
      "approval-1",
      { decision: "allow" },
      KEY_A,
      access,
    ),
  );
  assert.equal(refused.code, "capability_denied");
  assert.equal(refused.status, 403);
  assert.deepEqual(effects.approvals, []);

  const denied = await service.respondApproval(
    "device-a",
    "run-1",
    "approval-1",
    { decision: "deny" },
    KEY_B,
    access,
  );
  assert.equal(denied.decision, "deny");
});

test("a command whose summary was cut short can be denied remotely but allowed only on the host", async () => {
  const { registry, service, access, effects } = harness();
  // A generic command approval: the whole command is the summary, with no details.
  const command = `Run command: echo ${"x".repeat(2_100)}; rm -rf ~/work`;
  registry.publish(
    "run-1",
    "chat:approval",
    approval("approval-1", { summary: command, details: undefined }),
  );
  const journaled = registry.pendingPrompt("approval-1")!.payload;
  assert.equal(
    String(journaled.summary).includes("rm -rf"),
    false,
    "the end of the command did not fit",
  );
  assert.equal(journaled.detailsOmitted, true);

  const refused = await rejection(
    service.respondApproval(
      "device-a",
      "run-1",
      "approval-1",
      { decision: "allow" },
      KEY_A,
      access,
    ),
  );
  assert.equal(refused.code, "capability_denied");
  assert.deepEqual(effects.approvals, []);

  const denied = await service.respondApproval(
    "device-a",
    "run-1",
    "approval-1",
    { decision: "deny" },
    KEY_B,
    access,
  );
  assert.equal(denied.decision, "deny");
});

test("a prompt from another run is not_found and an unoffered scope is invalid", async () => {
  const { registry, service, access } = harness();
  registry.begin({ runId: "run-2", chatId: "chat-2", origin: "remote" });
  registry.publish("run-2", "chat:approval", approval("approval-2", { scopes: ["once"] }));

  const foreign = await rejection(
    service.respondApproval("device-a", "run-1", "approval-2", { decision: "deny" }, KEY_A, access),
  );
  assert.equal(foreign.code, "not_found");

  const scope = await rejection(
    service.respondApproval(
      "device-a",
      "run-2",
      "approval-2",
      { decision: "allow", scope: "workspace" },
      KEY_B,
      access,
    ),
  );
  assert.equal(scope.code, "invalid_request");
});

test("two controllers racing one question: the loser learns the outcome", async () => {
  const { registry, service, access, effects } = harness();
  registry.publish("run-1", "chat:questionnaire", questionnaire("prompt-1", "run-1"));
  const body = { cancelled: false, answers: [{ selected: ["main"] }] };

  const won = await service.respondQuestion("device-a", "run-1", "prompt-1", body, KEY_A, access);
  assert.equal(won.outcome, "answered");
  const lost = await rejection(
    service.respondQuestion("device-b", "run-1", "prompt-1", body, KEY_B, access),
  );
  assert.equal(lost.code, "question_already_resolved");
  assert.deepEqual(lost.details, { outcome: "answered", resolvedAt: won.resolvedAt });
  assert.equal(effects.answers, 1);
});

test("cancel stops a live run once and a finished run is operation_stale", async () => {
  const { registry, service, access, accessed, effects } = harness();
  const cancelled = await service.cancel("device-a", "run-1", KEY_A, access);
  assert.deepEqual(cancelled, {
    runId: "run-1",
    chatId: "chat-1",
    state: "cancelled",
    cancelRequested: true,
  });
  assert.deepEqual(accessed, ["chat-1"]);
  assert.equal(registry.summary("run-1")!.state, "cancelled");

  assert.deepEqual(await service.cancel("device-a", "run-1", KEY_A, access), cancelled);
  const stale = await rejection(service.cancel("device-b", "run-1", KEY_B, access));
  assert.equal(stale.code, "operation_stale");
  assert.equal(effects.cancels, 1);
});

test("chat access is checked inside the control and a refusal causes no effect", async () => {
  const { registry, service, effects } = harness();
  registry.publish("run-1", "chat:approval", approval("approval-1"));
  const deny: AidenRemoteRunChatAccess = async () => {
    throw new AidenRemoteServiceError("capability_denied", "Bot chats need bot:write.", 403);
  };
  const error = await rejection(service.cancel("device-a", "run-1", KEY_A, deny));
  assert.equal(error.code, "capability_denied");
  const approvalError = await rejection(
    service.respondApproval("device-a", "run-1", "approval-1", { decision: "allow" }, KEY_B, deny),
  );
  assert.equal(approvalError.code, "capability_denied");
  assert.equal(effects.cancels, 0);
  assert.deepEqual(effects.approvals, []);
  assert.equal(registry.summary("run-1")!.state, "needs_approval");
});

test("inputs are admitted once per key and malformed inputs are refused", async () => {
  const { service, access, effects } = harness();
  const admitted = await service.submitInput(
    "device-a",
    "run-1",
    { mode: "steer", text: "Use pnpm" },
    KEY_A,
    access,
  );
  assert.deepEqual(admitted, {
    runId: "run-1",
    chatId: "chat-1",
    mode: "steer",
    status: "admitted",
    queue: "steer",
    committed: true,
    messageId: "message-1",
  });
  await service.submitInput(
    "device-a",
    "run-1",
    { mode: "steer", text: "Use pnpm" },
    KEY_A,
    access,
  );
  assert.deepEqual(effects.inputs, ["steer:Use pnpm"]);

  for (const body of [
    { mode: "steer", text: "   " },
    { mode: "shout", text: "hi" },
    { mode: "queue", text: "hi", extra: 1 },
  ]) {
    const invalid = await rejection(service.submitInput("device-a", "run-1", body, KEY_B, access));
    assert.equal(invalid.code, "invalid_request");
  }
});

test("revocation closes a device's run streams but never cancels the run", () => {
  const { registry, service, effects } = harness();
  const revoked = open(service, controller("device-revoked"), "run-1");
  const kept = open(service, controller("device-kept"), "run-1");

  service.revokeDevice("device-revoked");
  assert.equal(revoked.destroyed, true);
  assert.equal(kept.destroyed, false);
  assert.equal(effects.cancels, 0);
  assert.equal(registry.summary("run-1")!.state, "working");

  registry.publish("run-1", "chat:delta", { delta: "still running" });
  const keptFrames = kept.frames();
  assert.equal(keptFrames[keptFrames.length - 1]!.event, "text_delta");
  assert.equal(revoked.frames().length, 1);
});

test("a run stream refused at admission writes nothing and never follows the run", () => {
  const { registry, service } = harness();
  const refusedResponse = new RecordingResponse();
  const refused = thrown(() =>
    service.openRunEvents(
      controller("device-revoked"),
      "run-1",
      0,
      refusedResponse.asServerResponse(),
      () => {
        throw new AidenRemoteServiceError("credential_revoked", "This device was revoked.", 403);
      },
    ),
  );
  assert.equal(refused.code, "credential_revoked");
  assert.equal(refusedResponse.status, 0);

  const kept = open(service, controller("device-kept"), "run-1");
  registry.publish("run-1", "chat:delta", { delta: "after revocation" });
  assert.equal(refusedResponse.body, "");
  const keptFrames = kept.frames();
  assert.equal(keptFrames[keptFrames.length - 1]!.event, "text_delta");
  assert.equal(registry.summary("run-1")!.state, "working");
});

test("a late reader joins a long active run in one frame and the next token advances its cursor", () => {
  const { registry, service } = harness();
  registry.publish("run-1", "chat:timeline", {
    timeline: {
      version: 3,
      generationId: "run-1",
      startedAt: 1000,
      status: "running",
      steps: [],
    },
  });
  for (let i = 0; i < 70; i++) registry.publish("run-1", "chat:status", {});
  registry.publish("run-1", "chat:approval", approval("approval-1"));
  registry.publish("run-1", "chat:delta", { delta: "Before attach" });
  const stream = open(service, phone("phone"), "run-1", 0, true);
  const frames = stream.frames();
  assert.equal(frames.length, 1);
  const { sequence, payload } = frames[0]!.data;
  assert.equal(payload.replyText, "Before attach");
  assert.equal(payload.nextSequence, sequence + 1);
  const [prompt] = payload.approvals as Array<Record<string, unknown>>;
  assert.equal(prompt?.canAllow, true);
  assert.equal(prompt?.details, undefined);
  registry.publish("run-1", "chat:delta", { delta: " and after" });
  assert.deepEqual(
    stream
      .frames()
      .slice(1)
      .map(({ event, data }) => [event, data.sequence, data.payload.text]),
    [["text_delta", sequence + 1, " and after"]],
  );
  const resumed = open(service, phone("another"), "run-1", sequence, true);
  assert.deepEqual(
    resumed.frames().map(({ event }) => event),
    ["text_delta"],
  );
});

test("a capped channel preserves the other live content and a provider reset starts both over", () => {
  const { registry, service } = harness({ maxEventsPerRun: 2, deltaCoalesceMs: 0 });
  registry.publish("run-1", "chat:reasoning-delta", { delta: "x".repeat(32_769) });
  registry.publish("run-1", "chat:delta", { delta: "Visible answer" });
  const gap = open(service, observer("new"), "run-1", 0, true).frames()[0]!.data.payload;
  assert.equal(gap.replyReasoning, undefined);
  assert.equal(gap.replyText, "Visible answer");
  const legacy = open(service, observer("old"), "run-1").frames();
  assert.equal(legacy[0]!.data.payload.replyText, undefined);
  assert.deepEqual(
    legacy.slice(1).map(({ event }) => event),
    ["reasoning_delta", "text_delta"],
  );
  registry.publish("run-1", "chat:delta", { reset: true });
  registry.publish("run-1", "chat:reasoning-delta", { delta: "Retrying" });
  const retry = open(service, observer("retry"), "run-1", 0, true).frames()[0]!.data.payload;
  assert.equal(retry.replyText, "");
  assert.equal(retry.replyReasoning, "Retrying");
});

test("a Mac card's Allow in this workspace never reaches a Remote reader and cannot be answered from one", async () => {
  const { registry, service, access, effects } = harness();
  registry.publish(
    "run-1",
    "chat:approval",
    approval("approval-1", {
      toolName: "computer_use",
      details: { kind: "computer-use-access" },
      scopes: ["once", "chat", "workspace"],
    }),
  );
  for (const device of [controller("device-a"), observer("device-o"), phone("device-phone")]) {
    const prompt = open(service, device, "run-1")
      .frames()
      .find((frame) => frame.event === "approval_required")!.data.payload;
    assert.equal(
      Array.isArray(prompt.scopes) && prompt.scopes.includes("workspace"),
      false,
      device.id,
    );
  }

  for (const [key, phoneScoped] of [
    [KEY_A, false],
    [KEY_B, true],
  ] as const) {
    const refused = await rejection(
      service.respondApproval(
        "device-a",
        "run-1",
        "approval-1",
        { decision: "allow", scope: "workspace" },
        key,
        access,
        {
          phoneScoped,
        },
      ),
    );
    assert.equal(refused.code, "invalid_request");
  }
  assert.deepEqual(effects.approvals, []);
  const denied = await service.respondApproval(
    "device-a",
    "run-1",
    "approval-1",
    { decision: "deny" },
    "key-controller-c-0001",
    access,
  );
  assert.equal(denied.decision, "deny");
});

test("a Mac card left with only a one-time allow carries no scopes to any Remote reader", async () => {
  const { registry, service } = harness();
  registry.publish(
    "run-1",
    "chat:approval",
    approval("approval-1", {
      toolName: "computer_use",
      details: { kind: "computer-use-access" },
      scopes: ["once", "workspace"],
    }),
  );
  for (const device of [controller("device-a"), observer("device-o"), phone("device-phone")]) {
    const prompt = open(service, device, "run-1")
      .frames()
      .find((frame) => frame.event === "approval_required")!.data.payload;
    assert.equal("scopes" in prompt, false, device.id);
  }
});

test("revision 61: a phone holding approval:cards gets the typed card and may allow exactly what it offers", async () => {
  const { registry, service, access, effects } = harness();
  registry.publish(
    "run-1",
    "chat:approval",
    approval("approval-1", { summary: "Run command: npm test", details: undefined }),
  );
  registry.publish(
    "run-1",
    "chat:approval",
    approval("approval-2", { details: { kind: "unrecognized" } }),
  );
  const carded = {
    ...phone("device-cards"),
    capabilities: new Set<AidenRemoteCapability>([
      "runs:observe",
      "runs:control",
      "approval:cards",
    ]),
  };
  type ApprovalPromptPayload = {
    card: {
      kind?: string;
      body?: unknown;
      buttons: Array<{ label: string; decision: string }>;
      explanation?: string;
      tags?: unknown;
    };
    canAllow?: boolean;
  };
  const prompts = open(service, carded, "run-1")
    .frames()
    .filter((frame) => frame.event === "approval_required")
    .map((frame) => frame.data.payload as ApprovalPromptPayload);
  assert.equal(prompts[0]!.card.kind, "mac");
  assert.deepEqual(prompts[0]!.card.body, { format: "command", text: "npm test" });
  assert.deepEqual(
    prompts[0]!.card.buttons.map((button: { label: string }) => button.label),
    ["Deny", "Allow once", "Allow in this chat"],
  );
  assert.equal(prompts[0]!.canAllow, true);
  // A kind the card model does not know is deny-only, on the card and in canAllow.
  assert.deepEqual(
    prompts[1]!.card.buttons.map((button: { decision: string }) => button.decision),
    ["deny"],
  );
  assert.equal(prompts[1]!.canAllow, false);
  // A phone without the opt-in sees no card.
  assert.equal(
    open(service, phone("device-plain"), "run-1")
      .frames()
      .some(
        (frame) => frame.event === "approval_required" && "card" in (frame.data.payload as object),
      ),
    false,
  );

  const always = await rejection(
    service.respondApproval(
      "device-cards",
      "run-1",
      "approval-1",
      { decision: "allow", scope: "always" },
      KEY_A,
      access,
      { phoneScoped: true, capabilities: carded.capabilities },
    ),
  );
  assert.equal(always.code, "capability_denied", "a scope the card does not offer is refused");
  const refused = await rejection(
    service.respondApproval(
      "device-cards",
      "run-1",
      "approval-2",
      { decision: "allow" },
      KEY_B,
      access,
      { phoneScoped: true, capabilities: carded.capabilities },
    ),
  );
  assert.equal(refused.code, "capability_denied");
  assert.deepEqual(effects.approvals, []);
  await service.respondApproval(
    "device-cards",
    "run-1",
    "approval-1",
    { decision: "allow", scope: "chat" },
    "key-controller-c-0001",
    access,
    { phoneScoped: true, capabilities: carded.capabilities },
  );
  assert.deepEqual(effects.approvals, ["approval-1:allow"]);
});

test("revision 69: only a phone holding approval:plain-words gets the command's plain words, and no reader sees the raw reading", () => {
  const { registry, service } = harness();
  const reading = {
    explanation: "Runs the project's tests",
    tags: [{ label: "Uses the internet", tone: "risk" }],
  };
  registry.publish(
    "run-1",
    "chat:approval",
    approval("approval-1", { summary: "Run command: npm test", details: undefined, reading }),
  );
  const prompt = (device: Parameters<typeof open>[1]) =>
    open(service, device, "run-1")
      .frames()
      .find((frame) => frame.event === "approval_required")!.data.payload as {
      card: { explanation?: string; tags?: unknown; body?: unknown };
    };

  const words = prompt({
    ...phone("device-words"),
    capabilities: new Set<AidenRemoteCapability>([
      "runs:observe",
      "runs:control",
      "approval:cards",
      "approval:plain-words",
    ]),
  });
  assert.equal(words.card.explanation, "Runs the project's tests");
  assert.deepEqual(words.card.tags, reading.tags);
  assert.deepEqual(words.card.body, { format: "command", text: "npm test" });

  const cards = prompt({
    ...phone("device-cards"),
    capabilities: new Set<AidenRemoteCapability>([
      "runs:observe",
      "runs:control",
      "approval:cards",
    ]),
  });
  assert.equal("explanation" in cards.card, false);
  assert.equal("tags" in cards.card, false);

  for (const reader of [
    words,
    cards,
    prompt(phone("device-plain")),
    prompt(controller("device-a")),
    prompt(observer("device-o")),
  ]) {
    assert.equal("reading" in reader, false);
  }
});

test("revision 73: currentPendingPrompt reads only summary/pendingPrompt (never read/checkpoint) and matches SSE projections byte-for-byte", () => {
  const { registry, service } = harness();
  const reading = {
    explanation: "Runs the project's tests",
    tags: [{ label: "Uses the internet", tone: "risk" }],
  };
  registry.publish(
    "run-1",
    "chat:approval",
    approval("approval-shell", {
      summary: "Run command: npm test",
      details: { kind: "command", command: "npm test" },
      scopes: ["once", "chat", "workspace", "always"],
      reading,
    }),
  );
  registry.publish(
    "run-1",
    "chat:approval",
    approval("approval-sched", {
      toolName: "assistant_automation",
      summary: "Create daily check",
      details: {
        kind: "scheduled-task",
        action: "create",
        name: "Daily check",
        schedule: { kind: "cron", expression: "0 9 * * *" },
        prompt: "Check CI",
        enabled: true,
      },
      scopes: ["once"],
    }),
  );
  registry.publish("run-1", "chat:questionnaire", questionnaire("question-1", "run-1"));

  // Spy on registry.read to guarantee currentPendingPrompt NEVER reads the journal/transcript checkpoint.
  const originalRead = registry.read.bind(registry);
  let readCalls = 0;
  registry.read = ((...args: Parameters<typeof originalRead>) => {
    readCalls += 1;
    return originalRead(...args);
  }) as typeof registry.read;

  const devices = [
    phone("phone-plain"),
    {
      ...phone("phone-cards"),
      capabilities: new Set<AidenRemoteCapability>(["runs:observe", "approval:cards"]),
    },
    {
      ...phone("phone-words"),
      capabilities: new Set<AidenRemoteCapability>([
        "runs:observe",
        "approval:cards",
        "approval:plain-words",
      ]),
    },
    {
      ...phone("phone-sched"),
      capabilities: new Set<AidenRemoteCapability>([
        "runs:observe",
        "schedule:cards",
        "schedule:read",
      ]),
    },
    {
      ...phone("phone-all"),
      capabilities: new Set<AidenRemoteCapability>([
        "runs:observe",
        "approval:cards",
        "approval:plain-words",
        "schedule:cards",
        "schedule:read",
      ]),
    },
  ];

  for (const device of devices) {
    readCalls = 0;
    const snap = service.currentPendingPrompt("chat-1", device);
    assert.equal(readCalls, 0, `currentPendingPrompt must never call registry.read (${device.id})`);
    assert.equal(snap.protocolVersion, 1);
    assert.equal(snap.chatId, "chat-1");
    assert.equal(snap.runId, "run-1");
    assert.equal(snap.state, "needs_approval");

    // Compare byte-for-byte with SSE approval_required and question_required frames.
    const sseFrames = open(service, device, "run-1").frames();
    const sseApprovals = sseFrames
      .filter((frame) => frame.event === "approval_required")
      .map((frame) => frame.data.payload);
    const sseQuestions = sseFrames
      .filter((frame) => frame.event === "question_required")
      .map((frame) => frame.data.payload);
    assert.deepEqual(
      snap.approvals,
      sseApprovals,
      `approvals must match SSE byte-for-byte (${device.id})`,
    );
    assert.deepEqual(
      snap.questions,
      sseQuestions,
      `questions must match SSE byte-for-byte (${device.id})`,
    );
    assert.equal(JSON.stringify(snap.approvals), JSON.stringify(sseApprovals));
  }

  // Idle chat with no retained run returns HTTP 200 shape with null runId/state and empty arrays.
  readCalls = 0;
  assert.deepEqual(service.currentPendingPrompt("chat-idle", phone("phone-plain")), {
    protocolVersion: 1,
    chatId: "chat-idle",
    runId: null,
    state: null,
    approvals: [],
    questions: [],
  });
  assert.equal(readCalls, 0);

  // Active run with no pending prompts returns its runId/state and empty arrays.
  registry.begin({ runId: "run-2", chatId: "chat-working", origin: "renderer" });
  readCalls = 0;
  assert.deepEqual(service.currentPendingPrompt("chat-working", phone("phone-plain")), {
    protocolVersion: 1,
    chatId: "chat-working",
    runId: "run-2",
    state: "working",
    approvals: [],
    questions: [],
  });
  assert.equal(readCalls, 0);
});
