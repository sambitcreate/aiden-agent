import assert from "node:assert/strict";
import { EventEmitter } from "node:events";
import * as fs from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import type { ServerResponse } from "node:http";
import {
  AidenRemoteStreamService,
  mergeAidenRemoteStreamJournal,
  normalizeAidenRemoteStreamSnapshot,
  removeRevokedDeviceStreams,
  type AidenRemoteStreamSnapshot,
} from "./aiden-remote-streams.js";
import { AidenRemoteStreamJournal } from "./aiden-remote-stream-journal.js";
import { AidenRemoteServiceError } from "./aiden-remote-errors.js";
import {
  assertOrderedAidenRemoteEvents,
  parseAidenRemoteStreamEvent,
} from "./aiden-remote-protocol.js";

function assertExactSnapshotBytes(service: AidenRemoteStreamService): void {
  // Independent oracle includes UTF-8 encoding, all JSON punctuation, metadata,
  // and identities retained after a journal disappears.
  const actual = Buffer.byteLength(JSON.stringify(service.snapshot()), "utf8");
  const accounting = service as unknown as { snapshotBytes(): number };
  assert.equal(accounting.snapshotBytes(), actual);
  assert.ok(actual <= 16 * 1_024 * 1_024);
}

function fixture() {
  let now = 1_000;
  const cancelled: string[] = [];
  const approvals: string[] = [];
  const service = new AidenRemoteStreamService({
    now: () => now,
    cancel: (streamId, ownerId) => {
      cancelled.push(`${streamId}:${ownerId}`);
      return true;
    },
    approve: (approvalId, decision, ownerId) => {
      approvals.push(`${approvalId}:${decision}:${ownerId}`);
      return true;
    },
  });
  return {
    service,
    cancelled,
    approvals,
    setNow: (value: number) => {
      now = value;
    },
  };
}

test("remote stream journals typed events and is isolated to its paired device", () => {
  const app = fixture();
  const owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1");
  owner.owner.send("chat:delta", { streamId: "stream-1", delta: "Hello" });
  owner.owner.send("chat:reasoning-delta", { streamId: "stream-1", delta: "Think" });
  owner.owner.send("chat:tool", { streamId: "stream-1", phase: "call", toolName: "read_file" });
  owner.owner.send("chat:tool", { streamId: "stream-1", phase: "result", toolName: "read_file" });
  owner.owner.send("chat:done", {
    streamId: "stream-1",
    chat: { messages: [{ id: "assistant-1", role: "assistant" }] },
  });
  const status = app.service.status("device-1", "stream-1");
  assert.equal(status.state, "done");
  assert.equal(status.lastSequence, 6);
  assert.throws(
    () => app.service.status("device-2", "stream-1"),
    (error: unknown) => (error as { code?: string }).code === "not_found",
  );
});

test("remote stream forwards the renderer-safe chronological timeline without raw tool data", () => {
  const app = fixture();
  const owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1");
  const timeline = {
    version: 3,
    generationId: "stream-1",
    status: "running",
    startedAt: 1_000,
    steps: [
      {
        id: "tool-1",
        order: 0,
        kind: "tool",
        toolCallId: "call-1",
        toolName: "run_command",
        label: "Run command",
        status: "running",
        startedAt: 1_000,
        updatedAt: 1_000,
        contentOffset: 0,
        detail: "Check project status",
      },
    ],
  };
  owner.owner.send("chat:timeline", { timeline, rawCommand: "cat ~/.ssh/id_rsa" });
  const event = app.service.snapshot().streams[0]?.events[1];
  assert.equal(event?.type, "timeline");
  assert.deepEqual(event?.payload, { timeline });
  timeline.steps[0]!.detail = "mutated caller value";
  assert.deepEqual(app.service.snapshot().streams[0]!.events[1]!.payload, event!.payload);
  assertExactSnapshotBytes(app.service);
  assert.doesNotMatch(JSON.stringify(event), /cat |\.ssh/u);
});

test("Mac-side cancellation is projected as cancelled instead of a successful completion", () => {
  const app = fixture();
  const owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1");
  owner.owner.send("chat:delta", { delta: "Partial" });
  owner.owner.send("chat:done", {
    chat: { messages: [{ id: "assistant-1", role: "assistant" }] },
    timeline: {
      version: 3,
      generationId: "stream-1",
      status: "cancelled",
      startedAt: 1_000,
      finishedAt: 2_000,
      cancellationOrigin: "user_stop",
      steps: [],
    },
  });
  const status = app.service.status("device-1", "stream-1");
  const events = app.service.snapshot().streams[0]?.events ?? [];
  const terminalEvent = events[events.length - 1];
  assert.equal(status.state, "cancelled");
  assert.equal(terminalEvent?.type, "cancelled");
  assert.deepEqual(terminalEvent?.payload, { source: "server" });
});

test("Mac-side initialization cancellation without a timeline remains a terminal cancellation", () => {
  const app = fixture();
  const owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1");
  owner.owner.send("chat:done", {
    streamId: "stream-1",
    content: "",
    cancelled: true,
    cancellationOrigin: "user_stop",
  });
  const status = app.service.status("device-1", "stream-1");
  const events = app.service.snapshot().streams[0]?.events ?? [];
  const terminal = events[events.length - 1];
  assert.equal(status.state, "cancelled");
  assert.equal(terminal?.type, "cancelled");
  assert.deepEqual(terminal?.payload, { source: "server" });
});

test("provider failure remains a replayable terminal error with its safe message", () => {
  const app = fixture();
  const owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1");
  owner.owner.send("chat:error", {
    message: "The model provider could not complete this response.",
  });
  assert.equal(app.service.status("device-1", "stream-1").state, "error");

  const output: string[] = [];
  let ended = false;
  const response = Object.assign(new EventEmitter(), {
    writeHead() {
      return this;
    },
    write(value: string) {
      output.push(value);
      return true;
    },
    end() {
      ended = true;
      (this as unknown as EventEmitter).emit("finish");
      return this;
    },
  }) as unknown as ServerResponse;
  app.service.openEvents("device-1", "stream-1", 0, response);
  assert.equal(ended, true);
  assert.match(output.join(""), /event: error/u);
  assert.match(output.join(""), /The model provider could not complete this response\./u);
});

test("explicit cancellation dominates a racing provider error and private diagnostics stay local", async () => {
  const app = fixture();
  const owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1");
  await app.service.cancel("device-1", "stream-1", "cancel-race-key-0001");
  owner.owner.send("chat:error", {
    message: "/Users/private/project: provider token sk-private failed",
  });
  const events = app.service.snapshot().streams[0]?.events ?? [];
  const terminal = events[events.length - 1];
  assert.equal(app.service.status("device-1", "stream-1").state, "cancelled");
  assert.equal(terminal?.type, "cancelled");
  assert.doesNotMatch(JSON.stringify(terminal), /Users|sk-private/u);
});

test("provider errors expose only fixed product-owned copy", () => {
  const app = fixture();
  const owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1");
  owner.owner.send("chat:error", {
    message: "/Users/private/project: provider token sk-private failed",
  });
  const events = app.service.snapshot().streams[0]?.events ?? [];
  const terminal = events[events.length - 1];
  assert.equal(terminal?.type, "error");
  assert.deepEqual(terminal?.payload, {
    code: "internal_error",
    message: "The model provider could not complete this response.",
  });
});

test("subscriber disconnect does not cancel work and reconnect replays completion", () => {
  const app = fixture();
  const owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1");
  const firstOutput: string[] = [];
  const first = Object.assign(new EventEmitter(), {
    writeHead() {
      return this;
    },
    write(value: string) {
      firstOutput.push(value);
      return true;
    },
    end() {
      return this;
    },
  }) as unknown as ServerResponse;
  app.service.openEvents("device-1", "stream-1", 0, first);
  first.emit("close");
  owner.owner.send("chat:delta", { delta: "Finished while offline" });
  owner.owner.send("chat:done", { chat: { messages: [{ id: "assistant-1", role: "assistant" }] } });
  assert.equal(app.service.status("device-1", "stream-1").state, "done");

  const replayOutput: string[] = [];
  let replayEnded = false;
  const replay = Object.assign(new EventEmitter(), {
    writeHead() {
      return this;
    },
    write(value: string) {
      replayOutput.push(value);
      return true;
    },
    end() {
      replayEnded = true;
      (this as unknown as EventEmitter).emit("finish");
      return this;
    },
  }) as unknown as ServerResponse;
  app.service.openEvents("device-1", "stream-1", 1, replay);
  assert.equal(replayEnded, true);
  assert.match(replayOutput.join(""), /Finished while offline/u);
  assert.match(replayOutput.join(""), /event: done/u);
});

test("SSE replay emits frozen envelopes and closes after a terminal event", () => {
  const app = fixture();
  const owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1");
  owner.owner.send("chat:delta", { delta: "Hello" });
  owner.owner.send("chat:done", { chat: { messages: [{ id: "assistant-1", role: "assistant" }] } });
  const output: string[] = [];
  let status = 0;
  let ended = false;
  const response = Object.assign(new EventEmitter(), {
    writeHead(value: number) {
      status = value;
      return this;
    },
    write(value: string) {
      output.push(value);
      return true;
    },
    end() {
      ended = true;
      (this as unknown as EventEmitter).emit("finish");
      return this;
    },
  }) as unknown as ServerResponse;
  app.service.openEvents("device-1", "stream-1", 0, response);
  assert.equal(status, 200);
  assert.equal(ended, true);
  assert.match(output.join(""), /event: text_delta/u);
  assert.match(output.join(""), /"messageId":"assistant-1"/u);
});

test("approval scopes reach the host only when offered, allowed and chosen", async () => {
  const decisions: string[] = [];
  const service = new AidenRemoteStreamService({
    now: () => 1_000,
    cancel: () => true,
    approve: (approvalId, decision, _ownerId, scope) => {
      decisions.push(`${approvalId}:${decision}:${scope ?? "once"}`);
      return true;
    },
  });
  const owner = service.create("device-1", "stream-1", "chat-1", "turn-1");
  const ask = (approvalId: string, extra: Record<string, unknown>) =>
    owner.owner.send("chat:approval", {
      approvalId,
      toolCallId: `${approvalId}-call`,
      toolName: "run_command",
      summary: "npm test",
      ...extra,
    });

  // Unknown names are dropped and the offer is canonicalized.
  ask("scoped", { scopes: ["always", "bogus", "chat"] });
  assert.deepEqual(service.pendingApproval("device-1", "stream-1")?.scopes, [
    "once",
    "chat",
    "always",
  ]);
  const resolved = await service.respondApproval(
    "device-1",
    "scoped",
    "allow",
    "scope-allow-key-00001",
    inputPassthrough,
    "always",
  );
  assert.equal(resolved.scope, "always");
  // A retry with a different scope is a different request.
  await assert.rejects(
    service.respondApproval(
      "device-1",
      "scoped",
      "allow",
      "scope-allow-key-00001",
      inputPassthrough,
      "chat",
    ),
    (error: unknown) => (error as { code?: string }).code === "idempotency_conflict",
  );

  // Only "once" offered: the snapshot hides scopes and a broader scope is refused.
  ask("once-only", { scopes: ["once"] });
  assert.equal(service.pendingApproval("device-1", "stream-1")?.scopes, undefined);
  await assert.rejects(
    service.respondApproval(
      "device-1",
      "once-only",
      "allow",
      "scope-refused-key-001",
      inputPassthrough,
      "always",
    ),
    (error: unknown) => (error as { code?: string }).code === "invalid_request",
  );
  const once = await service.respondApproval(
    "device-1",
    "once-only",
    "allow",
    "scope-once-key-000001",
    inputPassthrough,
  );
  assert.equal(once.scope, undefined);

  // Host-only structured approvals are never allowable, so never scoped.
  ask("host-only", { scopes: ["once", "chat"], details: { kind: "not-a-real-kind" } });
  const hostOnly = service.pendingApproval("device-1", "stream-1");
  assert.equal(hostOnly?.canAllow, false);
  assert.equal(hostOnly?.scopes, undefined);

  // From the host UI a deny never widens, and an unoffered scope degrades to once.
  ask("host-deny", { scopes: ["once", "chat", "always"] });
  assert.equal(service.respondApprovalFromHost("chat-1", "host-deny", "deny", "always"), true);
  ask("host-partial", { scopes: ["once", "chat"] });
  assert.equal(service.respondApprovalFromHost("chat-1", "host-partial", "allow", "always"), true);
  assert.deepEqual(decisions, [
    "scoped:allow:always",
    "once-only:allow:once",
    "host-deny:deny:once",
    "host-partial:allow:once",
  ]);
});

test("the desktop card's change preview never reaches a paired phone", () => {
  const app = fixture();
  const owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1");
  owner.owner.send("chat:approval", {
    approvalId: "approval-preview",
    toolCallId: "call-1",
    toolName: "edit_file",
    summary: "Edit file: src/secret.ts",
    preview: {
      kind: "file",
      operation: "edit",
      path: "src/secret.ts",
      lines: [{ type: "added", text: "const token = 'preview-only-contents';" }],
      added: 1,
      removed: 0,
      omittedLines: 0,
    },
  });

  // The phone gets the summary and can still answer; the file's contents stay on the desktop.
  const pending = app.service.pendingApproval("device-1", "stream-1");
  assert.equal(pending?.summary, "Edit file: src/secret.ts");
  assert.equal(pending?.canAllow, true);
  const output: string[] = [];
  const response = Object.assign(new EventEmitter(), {
    writeHead() {
      return this;
    },
    write(value: string) {
      output.push(value);
      return true;
    },
    end() {
      (this as unknown as EventEmitter).emit("finish");
      return this;
    },
  }) as unknown as ServerResponse;
  app.service.openEvents("device-1", "stream-1", 0, response);
  assert.match(output.join(""), /event: approval_required/u);
  assert.doesNotMatch(
    JSON.stringify(pending) + output.join(""),
    /preview-only-contents|"preview"/u,
  );
});

test("cancel and approval decisions are bound to the owning device and owner identity", async () => {
  const app = fixture();
  const owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1");
  owner.owner.send("chat:approval", {
    approvalId: "approval-1",
    summary: "Write a file",
  });
  await assert.rejects(
    app.service.respondApproval(
      "device-2",
      "approval-1",
      "allow",
      "wrong-device-key-0001",
      inputPassthrough,
    ),
    (error: unknown) => (error as { code?: string }).code === "approval_expired",
  );
  const resolved = await app.service.respondApproval(
    "device-1",
    "approval-1",
    "deny",
    "approval-deny-key-001",
    inputPassthrough,
  );
  assert.deepEqual(
    await app.service.respondApproval(
      "device-1",
      "approval-1",
      "deny",
      "approval-deny-key-001",
      inputPassthrough,
    ),
    resolved,
  );
  await assert.rejects(
    app.service.respondApproval(
      "device-1",
      "approval-1",
      "allow",
      "approval-deny-key-001",
      inputPassthrough,
    ),
    (error: unknown) => (error as { code?: string }).code === "idempotency_conflict",
  );
  assert.equal(resolved.decision, "deny");
  assert.equal(app.approvals.length, 1);
  const status = await app.service.cancel("device-1", "stream-1", "cancel-stream-key-001");
  assert.deepEqual(
    await app.service.cancel("device-1", "stream-1", "cancel-stream-key-001"),
    status,
  );
  assert.equal(status.state, "reconciling");
  assert.equal(app.cancelled.length, 1);
});

test("a stop sent before the turn is admitted reaches the generation once it starts", async () => {
  const cancelled: string[] = [];
  let generationStarted = false;
  const service = new AidenRemoteStreamService({
    now: () => 1_000,
    // The host can only cancel a generation it has registered.
    cancel: (streamId, ownerId) => {
      if (!generationStarted) return false;
      cancelled.push(`${streamId}:${ownerId}`);
      return true;
    },
    approve: () => true,
  });
  const owner = service.create("device-1", "stream-1", "chat-1", "turn-1");
  const stopped = await service.cancel("device-1", "stream-1", "early-stop-key-00001");
  assert.equal(stopped.state, "reconciling");
  assert.deepEqual(cancelled, []);

  generationStarted = true;
  service.markRunning("device-1", "stream-1");
  assert.deepEqual(cancelled, [`stream-1:${owner.owner.documentId}`]);
  assert.equal(service.status("device-1", "stream-1").state, "reconciling");
  const states = service
    .snapshot()
    .streams[0]!.events.filter(({ type }) => type === "status")
    .map(({ payload }) => payload.state);
  assert.equal(states.includes("running"), false);
});

test("schedule-tool approvals declare the schedule-write capability boundary", () => {
  const app = fixture();
  const owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1");
  owner.owner.send("chat:approval", {
    approvalId: "approval-1",
    summary: "Create a daily brief",
    toolName: "schedule_task",
  });
  assert.equal(app.service.approvalRequiredCapability("device-1", "approval-1"), "schedule:write");

  owner.owner.send("chat:approval", {
    approvalId: "approval-edit",
    summary: "Update a daily brief",
    toolName: "edit_automation",
  });
  assert.equal(
    app.service.approvalRequiredCapability("device-1", "approval-edit"),
    "schedule:write",
  );
  assert.throws(
    () => app.service.approvalRequiredCapability("device-2", "approval-1"),
    (error: unknown) => (error as { code?: string }).code === "approval_expired",
  );

  owner.owner.send("chat:approval", {
    approvalId: "approval-2",
    summary: "Read a file",
    toolName: "read_file",
  });
  assert.equal(app.service.approvalRequiredCapability("device-1", "approval-2"), undefined);
});

test("approval status is authoritative across reconnect and can be resolved from the host", () => {
  const changed: string[] = [];
  const decisions: string[] = [];
  const service = new AidenRemoteStreamService({
    now: () => 1_000,
    cancel: () => true,
    approve: (approvalId, decision, ownerId) => {
      decisions.push(`${approvalId}:${decision}:${ownerId}`);
      return true;
    },
    notifyApprovalChanged: (chatId) => changed.push(chatId),
  });
  const owner = service.create("device-1", "stream-1", "chat-1", "turn-1");
  owner.owner.send("chat:approval", {
    approvalId: "approval-1",
    summary: "",
    toolCallId: "tool-call-1",
    toolName: "run_command",
  });

  assert.deepEqual(service.pendingApproval("device-1", "stream-1"), {
    approvalId: "approval-1",
    streamId: "stream-1",
    chatId: "chat-1",
    summary: "Aiden needs approval.",
    toolCallId: "tool-call-1",
    toolName: "run_command",
    expiresAt: "1970-01-01T00:05:01.000Z",
    canAllow: true,
  });
  assert.equal(service.pendingApprovalForChat("chat-1")?.approvalId, "approval-1");
  assert.equal(service.respondApprovalFromHost("wrong-chat", "approval-1", "allow"), false);
  assert.equal(service.respondApprovalFromHost("chat-1", "approval-1", "allow"), true);
  assert.equal(service.pendingApproval("device-1", "stream-1"), null);
  assert.equal(service.status("device-1", "stream-1").state, "running");
  assert.equal(decisions.length, 1);
  assert.deepEqual(changed, ["chat-1", "chat-1"]);
});

test("privileged approval details remain host-only and mobile can deny but cannot allow", async () => {
  const app = fixture();
  const service = app.service;
  const owner = service.create("device-1", "stream-1", "chat-1", "turn-1");
  const details = {
    kind: "subagent-shell" as const,
    childLabel: "Run checks",
    command: "npm test",
    initialCwd: "/Users/example/project",
    shell: "/bin/zsh -f -c" as const,
    argumentDigestPrefix: "a".repeat(12),
    rootDigestPrefix: "b".repeat(12),
    effectDigestPrefix: "c".repeat(12),
    timeoutMs: 120_000,
    stdoutLimitBytes: 512 * 1024,
    stderrLimitBytes: 512 * 1024,
    workspaceLabel: "Project",
    isManagedWorktree: false,
    worktreeLabel: null,
    environmentProfile: "minimal-private-0700-v1" as const,
    osSandboxed: false as const,
    rollbackAvailable: false as const,
    outputSentToModel: true as const,
    arbitraryNetworkAvailable: true as const,
    detachedProcessesMaySurvive: true as const,
  };
  owner.owner.send("chat:approval", {
    approvalId: "approval-1",
    summary: "Run a full-host command for Run checks",
    details,
  });

  assert.deepEqual(service.pendingApprovalForChat("chat-1")?.details, details);
  const mobile = service.pendingApproval("device-1", "stream-1");
  assert.equal(mobile?.details, undefined);
  assert.equal(mobile?.canAllow, false);

  await assert.rejects(
    service.respondApproval(
      "device-1",
      "approval-1",
      "allow",
      "approval-host-only-allow-key",
      inputPassthrough,
    ),
    (error: unknown) =>
      error instanceof AidenRemoteServiceError && error.code === "capability_denied",
  );
  assert.equal(service.pendingApproval("device-1", "stream-1")?.approvalId, "approval-1");
  assert.deepEqual(app.approvals, []);

  const denied = await service.respondApproval(
    "device-1",
    "approval-1",
    "deny",
    "approval-host-only-deny-key",
    inputPassthrough,
  );
  assert.equal(denied.decision, "deny");
  assert.equal(service.pendingApproval("device-1", "stream-1"), null);
  assert.match(app.approvals[0] ?? "", /:deny:/u);
});

test("implementer run grants remain Mac-only approvals", async () => {
  const app = fixture();
  const owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1");
  const details = {
    kind: "subagent-run-grant" as const,
    lane: "shell" as const,
    runId: "run-implementer",
    childLabel: "Implement checks",
    workspaceLabel: "Project",
    worktreeLabel: null,
    isManagedWorktree: false,
    workspaceRevisionPrefix: "a".repeat(12),
    fullHostAccess: true,
    noRollback: true,
  };
  owner.owner.send("chat:approval", {
    approvalId: "approval-run",
    summary: "Allow shell for this subagent run",
    details,
  });
  assert.deepEqual(app.service.pendingApprovalForChat("chat-1")?.details, details);
  assert.equal(app.service.pendingApproval("device-1", "stream-1")?.canAllow, false);
  await assert.rejects(
    app.service.respondApproval(
      "device-1",
      "approval-run",
      "allow",
      "approval-run-grant-allow-key",
      inputPassthrough,
    ),
    (error: unknown) =>
      error instanceof AidenRemoteServiceError && error.code === "capability_denied",
  );
  assert.deepEqual(app.approvals, []);
});

test("agent hook proposals remain Mac-only approvals", async () => {
  const app = fixture();
  const owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1");
  const details = {
    kind: "hook-proposal" as const,
    action: "create" as const,
    name: "Block force pushes",
    scopeLabel: "This workspace (repo)",
    warnings: [],
    previous: null,
    digestPrefix: "0123456789ab",
    event: "PreToolUse",
    matcher: "run_command",
    command: "jq -r '.tool_input.command' | grep -q 'push -f' && exit 2 || exit 0",
    timeoutSeconds: 30,
    async: false,
    failClosed: false,
    envAllow: [],
  };
  owner.owner.send("chat:approval", {
    approvalId: "approval-hook",
    summary: "Aiden wants to add a hook. Review and approve it on the computer running this chat.",
    details,
  });
  const pending = app.service.pendingApproval("device-1", "stream-1");
  assert.equal(pending?.canAllow, false);
  assert.match(pending?.summary ?? "", /on the computer running this chat/u);
  await assert.rejects(
    app.service.respondApproval(
      "device-1",
      "approval-hook",
      "allow",
      "approval-hook-allow-key",
      inputPassthrough,
    ),
    (error: unknown) =>
      error instanceof AidenRemoteServiceError && error.code === "capability_denied",
  );
  assert.deepEqual(app.approvals, []);
  const denied = await app.service.respondApproval(
    "device-1",
    "approval-hook",
    "deny",
    "approval-hook-deny-key",
    inputPassthrough,
  );
  assert.equal(denied.decision, "deny");
});

test("bounded standard schedule approvals remain mobile-allowable without exposing details", async () => {
  const app = fixture();
  const owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1");
  owner.owner.send("chat:approval", {
    approvalId: "approval-schedule",
    summary:
      'Create scheduled task "Inbox monitor" · Every day at 9:00 AM · Full access · MCP Gmail (gmail) · Local Provider / Local Model',
    details: {
      kind: "scheduled-task",
      action: "create",
      taskId: null,
      expectedUpdatedAt: null,
      enabled: true,
      name: "Inbox monitor",
      prompt: "Summarize inbox changes.",
      script: null,
      cron: "0 9 * * *",
      timezone: "UTC",
      nextRunAt: 2_000_000_000_000,
      notify: true,
      mode: "llm",
      permission: "full",
      workspaceId: null,
      workspaceName: null,
      mcpServerIds: ["gmail"],
      mcpServerNames: ["Gmail"],
      providerId: "local-provider",
      providerName: "Local Provider",
      model: "local-model",
      modelName: "Local Model",
      legacyGlobalMcp: false,
      schedulerEnabled: true,
    },
  });

  const mobile = app.service.pendingApproval("device-1", "stream-1");
  assert.equal(mobile?.details, undefined);
  assert.equal(mobile?.canAllow, true);
  assert.match(mobile?.summary ?? "", /Full access · MCP Gmail \(gmail\)/u);
  const allowed = await app.service.respondApproval(
    "device-1",
    "approval-schedule",
    "allow",
    "approval-schedule-allow-key",
    inputPassthrough,
  );
  assert.equal(allowed.decision, "allow");
  assert.match(app.approvals[0] ?? "", /:allow:/u);
});

test("a schedule card reaches only a device that asks for one and never changes whether it may allow", () => {
  const app = fixture();
  const owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1");
  owner.owner.send("chat:approval", {
    approvalId: "approval-schedule",
    summary:
      'Create scheduled task "Inbox monitor" · Every day at 9:00 AM · Full access · MCP Gmail (gmail)',
    scopes: ["once", "chat"],
    details: {
      kind: "scheduled-task",
      action: "create",
      taskId: null,
      expectedUpdatedAt: null,
      enabled: true,
      name: "Inbox monitor",
      prompt: "Summarize inbox changes.",
      script: null,
      cron: "0 9 * * *",
      timezone: "UTC",
      nextRunAt: 2_000_000_000_000,
      notify: true,
      mode: "llm",
      permission: "full",
      workspaceId: null,
      workspaceName: null,
      mcpServerIds: ["gmail"],
      mcpServerNames: ["Gmail"],
      providerId: "local-provider",
      providerName: "Local Provider",
      model: "local-model",
      modelName: "Local Model",
      legacyGlobalMcp: false,
      schedulerEnabled: true,
    },
  });

  const plain = app.service.pendingApproval("device-1", "stream-1");
  const carded = app.service.pendingApproval("device-1", "stream-1", { scheduleCard: true });
  assert.equal(plain?.schedule, undefined);
  assert.ok(carded?.schedule);
  const { schedule, ...rest } = carded;
  assert.deepEqual(rest, plain, "the card is the only difference");
  assert.equal(carded.details, undefined);
  assert.equal(carded.canAllow, true);
  assert.equal(schedule.name, "Inbox monitor");
  assert.equal(schedule.permission, "full");
  assert.deepEqual(schedule.connectors, ["Gmail"]);
  assert.equal(schedule.nextRunAt, new Date(2_000_000_000_000).toISOString());
  assert.equal(schedule.prompt, "Summarize inbox changes.");

  // Any other approval stays exactly as before, card or no card.
  const other = app.service.create("device-1", "stream-2", "chat-2", "turn-2");
  other.owner.send("chat:approval", {
    approvalId: "approval-run",
    summary: "Allow shell for this subagent run",
    details: {
      kind: "subagent-run-grant",
      lane: "shell",
      runId: "run-implementer",
      childLabel: "Implement checks",
      workspaceLabel: "Project",
      worktreeLabel: null,
      isManagedWorktree: false,
      workspaceRevisionPrefix: "a".repeat(12),
      fullHostAccess: true,
      noRollback: true,
    },
  });
  const hostOnly = app.service.pendingApproval("device-1", "stream-2", { scheduleCard: true });
  assert.equal(hostOnly?.approvalId, "approval-run");
  assert.equal(hostOnly?.schedule, undefined);
  assert.equal(hostOnly?.canAllow, false);
});

test("approval detail fields outside the declared shape never reach the host, a device or the journal", async () => {
  const app = persistenceFixture(0);
  const owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1");
  const secret = "classifier-secret-7f3a";
  const schedule = {
    kind: "scheduled-task",
    action: "create",
    taskId: null,
    expectedUpdatedAt: null,
    enabled: true,
    name: "Inbox monitor",
    prompt: "Summarize inbox changes.",
    script: null,
    cron: "0 9 * * *",
    timezone: "UTC",
    nextRunAt: 2_000_000_000_000,
    notify: true,
    mode: "llm",
    permission: "full",
    workspaceId: null,
    workspaceName: null,
    mcpServerIds: ["gmail"],
    mcpServerNames: ["Gmail"],
    providerId: "local-provider",
    providerName: "Local Provider",
    model: "local-model",
    modelName: "Local Model",
    legacyGlobalMcp: false,
    schedulerEnabled: true,
  };
  owner.owner.send("chat:approval", {
    approvalId: "approval-known",
    summary: "Create scheduled task",
    details: { ...schedule, state: { classifier: secret } },
  });
  assert.deepEqual(app.service.pendingApprovalForChat("chat-1")?.details, schedule);
  assert.equal(app.service.respondApprovalFromHost("chat-1", "approval-known", "deny"), true);

  owner.owner.send("chat:approval", {
    approvalId: "approval-unknown",
    summary: "Classify this action",
    details: { kind: "permission-classifier", state: { classifier: secret } },
  });
  assert.equal(app.service.pendingApprovalForChat("chat-1")?.details, undefined);
  await app.service.settlePersistence();

  const views = [
    JSON.stringify(app.service.pendingApprovalForChat("chat-1")),
    JSON.stringify(app.service.pendingApproval("device-1", "stream-1")),
    JSON.stringify(app.service.snapshot()),
    ...app.writes.map((write) => JSON.stringify(write)),
  ];
  assert.ok(app.writes.length > 0);
  for (const view of views) assert.equal(view.includes(secret), false);
});

test("multiple approvals remain queued and cancellation synchronously clears them", async () => {
  const app = fixture();
  const owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1");
  owner.owner.send("chat:approval", { approvalId: "approval-1", summary: "First" });
  owner.owner.send("chat:approval", { approvalId: "approval-2", summary: "Second" });
  assert.equal(app.service.pendingApproval("device-1", "stream-1")?.approvalId, "approval-1");
  assert.equal(app.service.respondApprovalFromHost("chat-1", "approval-1", "allow"), true);
  assert.equal(app.service.status("device-1", "stream-1").state, "waiting_for_approval");
  assert.equal(app.service.pendingApproval("device-1", "stream-1")?.approvalId, "approval-2");

  const cancelled = await app.service.cancel("device-1", "stream-1", "cancel-waiting-key-01");
  assert.equal(cancelled.state, "reconciling");
  assert.equal(app.service.pendingApproval("device-1", "stream-1"), null);
  assert.equal(app.service.pendingApprovalForChat("chat-1"), null);
  assert.equal(
    app.approvals.some((entry) => entry.includes("approval-2:deny")),
    true,
  );
  await assert.rejects(
    app.service.respondApproval(
      "device-1",
      "approval-2",
      "allow",
      "approval-after-cancel-1",
      inputPassthrough,
    ),
    (error: unknown) => (error as { code?: string }).code === "approval_expired",
  );
});

test("Bot inbox activity is batched and approval response authority stays device-owned", () => {
  const app = fixture();
  const first = app.service.create("device-1", "stream-1", "chat-1", "turn-1");
  const second = app.service.create("device-2", "stream-2", "chat-2", "turn-2");
  first.owner.send("chat:approval", {
    approvalId: "approval-1",
    summary: "Review this action",
  });
  second.owner.send("chat:delta", { delta: "Working" });

  assert.deepEqual(
    app.service.projectChatActivities("device-1", ["chat-1", "chat-2", "chat-idle"]),
    [
      {
        chatId: "chat-1",
        activityState: "waiting_for_approval",
        canRespondToApproval: true,
      },
      {
        chatId: "chat-2",
        activityState: "running",
        canRespondToApproval: false,
      },
      {
        chatId: "chat-idle",
        activityState: "idle",
        canRespondToApproval: false,
      },
    ],
  );
  assert.equal(
    app.service.projectChatActivities("device-2", ["chat-1"])[0]?.canRespondToApproval,
    false,
  );
  assert.throws(
    () =>
      app.service.projectChatActivities(
        "device-1",
        Array.from({ length: 201 }, (_, index) => `chat-${index}`),
      ),
    (error: unknown) => (error as { code?: string }).code === "invalid_request",
  );
});

test("empty assistant IDs never poison the durable stream journal", async () => {
  let persisted = 0;
  const service = new AidenRemoteStreamService({
    now: () => 1_000,
    cancel: () => true,
    approve: () => true,
    persist: async (write) => {
      normalizeAidenRemoteStreamSnapshot(write.live);
      if (write.archive) normalizeAidenRemoteStreamSnapshot(write.archive);
      persisted += 1;
    },
  });
  const owner = service.create("device-1", "stream-1", "chat-1", "turn-1");
  owner.owner.send("chat:delta", { delta: "" });
  owner.owner.send("chat:reasoning-delta", { delta: "" });
  owner.owner.send("chat:tool", { phase: "call", toolName: "" });
  owner.owner.send("chat:done", {
    chat: { messages: [{ id: "", role: "assistant" }] },
  });
  await service.settlePersistence();

  const events = service.snapshot().streams[0]?.events ?? [];
  const terminal = events[events.length - 1];
  assert.deepEqual(terminal?.payload, { messageId: "assistant_turn-1" });
  assert.deepEqual(events[events.length - 2]?.payload, {
    toolId: "tool_1",
    name: "Tool",
  });
  assert.doesNotThrow(() => normalizeAidenRemoteStreamSnapshot(service.snapshot()));
  assert.equal(persisted > 0, true);
});

test("unpaired UTF-16 from provider notifications is sanitized before persistence", async () => {
  const service = new AidenRemoteStreamService({
    now: () => 1_000,
    cancel: () => true,
    approve: () => true,
    persist: async (write) => {
      mergeAidenRemoteStreamJournal(write.archive ?? { version: 1, streams: [] }, write.live);
    },
  });
  const owner = service.create("device-1", "stream-1", "chat-1", "turn-1");
  owner.owner.send("chat:delta", { delta: "bad\ud800delta" });
  owner.owner.send("chat:reasoning-delta", { delta: "bad\udc00reasoning" });
  owner.owner.send("chat:tool", { phase: "call", toolName: "bad\ud800tool" });
  owner.owner.send("chat:timeline", {
    timeline: { steps: [{ kind: "tool", label: "bad\udc00label" }] },
  });
  owner.owner.send("chat:approval", { approvalId: "approval-1", summary: "bad\ud800summary" });
  service.respondApprovalFromHost("chat-1", "approval-1", "deny");
  owner.owner.send("chat:done", { chat: { messages: [{ id: "bad\udc00id", role: "assistant" }] } });
  await service.settlePersistence();
  assert.doesNotThrow(() => normalizeAidenRemoteStreamSnapshot(service.snapshot()));
  assert.doesNotMatch(JSON.stringify(service.snapshot()), /\\ud800|\\udc00/u);
});

test("legacy label-only timeline journals load into the current safe timeline shape", () => {
  const app = fixture();
  const owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1");
  owner.owner.send("chat:timeline", {
    timeline: {
      version: 3,
      generationId: "stream-1",
      status: "running",
      startedAt: 1_000,
      steps: [],
    },
  });
  const legacy = app.service.snapshot();
  legacy.streams[0]!.events[1]!.payload = { label: "Run command" };

  const restored = new AidenRemoteStreamService({
    now: () => 2_000,
    cancel: () => true,
    approve: () => true,
    snapshot: legacy,
  });
  assertExactSnapshotBytes(restored);
  const normalized = normalizeAidenRemoteStreamSnapshot(legacy);
  const payload = normalized.streams[0]!.events[1]!.payload;
  assert.equal("label" in payload, false);
  assert.deepEqual(payload, {
    timeline: {
      version: 2,
      generationId: "stream-1",
      status: "running",
      startedAt: 1_000,
      steps: [
        {
          id: "tool-2",
          order: 0,
          kind: "tool",
          toolCallId: "call-2",
          toolName: "legacy_activity",
          label: "Run command",
          status: "running",
          startedAt: 1_000,
          updatedAt: 1_000,
        },
      ],
    },
  });
});

test("legacy timeline migration strips only label and still rejects unknown payload fields", () => {
  const app = fixture();
  const owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1");
  owner.owner.send("chat:timeline", {
    timeline: {
      version: 3,
      generationId: "stream-1",
      status: "running",
      startedAt: 1_000,
      steps: [],
    },
  });
  const snapshot = app.service.snapshot();
  const currentTimeline = structuredClone(snapshot.streams[0]!.events[1]!.payload.timeline);
  snapshot.streams[0]!.events[1]!.payload = {
    label: "Thinking",
    timeline: currentTimeline,
  };
  assert.deepEqual(normalizeAidenRemoteStreamSnapshot(snapshot).streams[0]!.events[1]!.payload, {
    timeline: currentTimeline,
  });

  snapshot.streams[0]!.events[1]!.payload = {
    label: "Thinking",
    timeline: currentTimeline,
    hiddenPrompt: "must remain rejected",
  };
  assert.throws(() => normalizeAidenRemoteStreamSnapshot(snapshot), /unsupported field/u);
});

test("aggregate stream journals stay within the durable snapshot budget", async () => {
  const service = new AidenRemoteStreamService({
    now: () => 1_000,
    cancel: () => true,
    approve: () => true,
    persist: async (write) => {
      mergeAidenRemoteStreamJournal(write.archive ?? { version: 1, streams: [] }, write.live);
    },
  });
  const old = service.create("device-1", "old", "old-chat", "old-turn");
  old.owner.send("chat:done", { chat: { messages: [{ id: "assistant", role: "assistant" }] } });
  for (let streamIndex = 0; streamIndex < 3; streamIndex += 1) {
    const owner = service.create(
      "device-1",
      `stream-${streamIndex}`,
      `chat-${streamIndex}`,
      `turn-${streamIndex}`,
    );
    for (let index = 0; index < 35; index += 1) {
      owner.owner.send("chat:delta", { delta: `${streamIndex}:${index}:` + "x".repeat(199_990) });
      assertExactSnapshotBytes(service);
    }
  }
  await service.settlePersistence();
  const snapshot = service.snapshot();
  assert.doesNotThrow(() => normalizeAidenRemoteStreamSnapshot(snapshot));
  assert.equal(Buffer.byteLength(JSON.stringify(snapshot), "utf8") <= 16 * 1_024 * 1_024, true);
  assert.equal(
    snapshot.streams.some((stream) => stream.streamId === "old"),
    false,
  );
  assert.equal(service.turnIdFor("old-chat", "old"), "old-turn");
});

test("restart restores terminal journals and marks active work interrupted", () => {
  const app = fixture();
  const owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1");
  owner.owner.send("chat:delta", { delta: "Partial" });
  const snapshot = app.service.snapshot();
  const restarted = new AidenRemoteStreamService({
    now: () => 20_000,
    cancel: () => false,
    approve: () => false,
    snapshot,
  });
  const status = restarted.status("device-1", "stream-1");
  assert.equal(status.state, "interrupted");
  assert.equal(status.lastSequence, 3);
  assertExactSnapshotBytes(restarted);
});

test("a journal this build cannot read is kept aside so persistence and revocation keep working", async () => {
  const directory = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-remote-streams-"));
  const openJournal = () => new AidenRemoteStreamJournal("streams.json", () => directory);
  try {
    // Well-formed JSON from a build whose event vocabulary this one rejects.
    const unreadable = JSON.stringify({
      version: 1,
      streams: [
        {
          streamId: "old",
          chatId: "chat-old",
          turnId: "turn-old",
          deviceId: "device-1",
          state: "done",
          updatedAt: 1,
          events: [
            {
              protocolVersion: 1,
              streamId: "old",
              sequence: 1,
              timestamp: "2026-01-01T00:00:00.000Z",
              type: "finished_v2",
              terminal: true,
              payload: {},
            },
          ],
        },
      ],
    });
    await fs.writeFile(path.join(directory, "streams.json"), unreadable);
    const journal = openJournal();
    const errors: unknown[] = [];
    const service = new AidenRemoteStreamService({
      now: () => 1_000,
      cancel: () => true,
      approve: () => true,
      snapshot: await journal.load(),
      persist: (write) => journal.save(write),
      onPersistenceError: (error) => errors.push(error),
    });
    service.create("device-1", "stream-1", "chat-1", "turn-1");
    service.create("device-2", "stream-2", "chat-2", "turn-2");
    await service.settlePersistence();
    await service.revokeDevice("device-1");
    assert.deepEqual(errors, []);

    const names = await fs.readdir(directory);
    const rescues = names.filter((name) => name.startsWith("streams.json.invalid-"));
    assert.equal(rescues.length, 1);
    assert.equal(await fs.readFile(path.join(directory, rescues[0]!), "utf8"), unreadable);

    const restarted = await openJournal().load();
    assert.deepEqual(
      restarted.streams.map(({ streamId }) => streamId),
      ["stream-2"],
    );
    const restored = new AidenRemoteStreamService({
      now: () => 2_000,
      cancel: () => true,
      approve: () => true,
      snapshot: restarted,
    });
    assert.equal(restored.turnIdFor("chat-2", "stream-2"), "turn-2");
  } finally {
    await fs.rm(directory, { recursive: true, force: true });
  }
});

test("a single-file journal from an earlier build restores and is split on the next write", async () => {
  const directory = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-remote-streams-"));
  try {
    const earlier = new AidenRemoteStreamService({
      now: () => 1_000,
      cancel: () => true,
      approve: () => true,
    });
    const finished = earlier.create("device-1", "finished", "chat-1", "turn-1");
    finished.owner.send("chat:done", {
      chat: { messages: [{ id: "assistant-1", role: "assistant" }] },
    });
    const running = earlier.create("device-1", "running", "chat-2", "turn-2");
    running.owner.send("chat:delta", { delta: "Partial" });
    await fs.writeFile(path.join(directory, "streams.json"), JSON.stringify(earlier.snapshot()));

    const journal = new AidenRemoteStreamJournal("streams.json", () => directory);
    const service = new AidenRemoteStreamService({
      now: () => 2_000,
      cancel: () => true,
      approve: () => true,
      snapshot: await journal.load(),
      persist: (write) => journal.save(write),
    });
    assert.equal(service.status("device-1", "finished").state, "done");
    assert.equal(service.status("device-1", "running").state, "interrupted");
    service.create("device-1", "next", "chat-3", "turn-3");
    await service.settlePersistence();

    const restored = new AidenRemoteStreamService({
      now: () => 3_000,
      cancel: () => true,
      approve: () => true,
      snapshot: await new AidenRemoteStreamJournal("streams.json", () => directory).load(),
    });
    assert.equal(restored.status("device-1", "finished").state, "done");
    assert.equal(restored.status("device-1", "running").state, "interrupted");
    assert.equal(restored.status("device-1", "next").state, "interrupted");
    assert.equal(restored.turnIdFor("chat-2", "running"), "turn-2");
  } finally {
    await fs.rm(directory, { recursive: true, force: true });
  }
});

test("revocation closes only the selected device streams and approval expiry denies safely", async () => {
  const app = fixture();
  const first = app.service.create("device-1", "stream-1", "chat-1", "turn-1");
  const second = app.service.create("device-2", "stream-2", "chat-2", "turn-2");
  first.owner.send("chat:approval", { approvalId: "approval-1", summary: "Change a file" });
  await app.service.revokeDevice("device-1");
  assert.throws(
    () => app.service.status("device-1", "stream-1"),
    (error: unknown) => (error as { code?: string }).code === "not_found",
  );
  assert.equal(app.service.status("device-2", "stream-2").state, "queued");
  assert.equal(app.cancelled.length, 1);
  assert.equal(
    app.approvals.some((entry) => entry.includes("approval-1:deny")),
    true,
  );

  second.owner.send("chat:approval", { approvalId: "approval-2", summary: "Run a command" });
  app.setNow(1_000 + 5 * 60 * 1_000 + 1);
  const expiredStatus = app.service.status("device-2", "stream-2");
  assert.equal(
    app.approvals.some((entry) => entry.includes("approval-2:deny")),
    true,
  );
  assert.equal(expiredStatus.state, "running");
  assert.equal(app.service.pendingApproval("device-2", "stream-2"), null);
});

test("revoking one device releases every retained journal without consuming another device's capacity", async () => {
  const app = fixture();
  for (let index = 0; index < 256; index += 1) {
    const streamId = `stream-a-${index}`;
    const owner = app.service.create("device-a", streamId, `chat-${index}`, `turn-${index}`);
    owner.owner.send("chat:done", {
      chat: { messages: [{ id: `assistant-${index}`, role: "assistant" }] },
    });
  }
  assert.throws(
    () => app.service.create("device-b", "stream-b-blocked", "chat-b", "turn-b"),
    (error: unknown) => (error as { code?: string }).code === "rate_limited",
  );

  await app.service.revokeDevice("device-a");
  const owner = app.service.create("device-b", "stream-b", "chat-b", "turn-b");
  assert.equal(owner.owner.documentId.length > 0, true);
  assert.equal(app.service.status("device-b", "stream-b").state, "queued");
  assert.equal(
    app.service.snapshot().streams.some(({ deviceId }) => deviceId === "device-a"),
    false,
  );
});

test("restart filtering durably excludes journals owned by authoritative revoked devices", () => {
  const app = fixture();
  app.service.create("device-a", "stream-a", "chat-a", "turn-a");
  app.service.create("device-b", "stream-b", "chat-b", "turn-b");
  const filtered = removeRevokedDeviceStreams(app.service.snapshot(), new Set(["device-a"]));
  assert.deepEqual(
    filtered.streams.map(({ deviceId }) => deviceId),
    ["device-b"],
  );
});

test("turnIdFor resolves issued turn identities and survives pruning and restart", () => {
  const app = fixture();
  app.service.create("device-1", "stream-1", "chat-1", "turn-1");
  assert.equal(app.service.turnIdFor("chat-1", "stream-1"), "turn-1");
  // Cross-chat and unknown generations resolve to nothing.
  assert.equal(app.service.turnIdFor("chat-2", "stream-1"), undefined);
  assert.equal(app.service.turnIdFor("chat-1", "stream-9"), undefined);

  const owner = app.service.create("device-1", "stream-2", "chat-1", "turn-2");
  owner.owner.send("chat:done", {
    chat: { messages: [{ id: "assistant-2", role: "assistant" }] },
  });
  // Terminal retention pruning drops the stream record but keeps the identity.
  app.setNow(1_000 + 30 * 24 * 60 * 60 * 1000);
  app.service.create("device-1", "stream-3", "chat-1", "turn-3");
  assert.equal(
    app.service.snapshot().streams.some(({ streamId }) => streamId === "stream-2"),
    false,
    "the aged terminal stream is pruned",
  );
  assert.equal(app.service.turnIdFor("chat-1", "stream-2"), "turn-2");

  // The index round-trips through the durable snapshot into a fresh service.
  const restored = new AidenRemoteStreamService({
    now: () => 2_000,
    cancel: () => true,
    approve: () => true,
    snapshot: app.service.snapshot(),
  });
  assert.equal(restored.turnIdFor("chat-1", "stream-2"), "turn-2");
  assert.equal(restored.turnIdFor("chat-1", "stream-1"), "turn-1");
  assert.equal(restored.turnIdFor("chat-2", "stream-2"), undefined);
});

function blockedResponse() {
  const output: string[] = [];
  const emitter = new EventEmitter();
  const response = Object.assign(emitter, {
    destroyed: false,
    ended: false,
    autoFinish: true,
    blocked: true,
    writeHead() {
      return this;
    },
    write(value: string) {
      output.push(value);
      return !this.blocked;
    },
    end() {
      this.ended = true;
      if (this.autoFinish) emitter.emit("finish");
      return this;
    },
    destroy() {
      this.destroyed = true;
      emitter.emit("close");
      return this;
    },
  });
  return { response, output, http: response as unknown as ServerResponse };
}

test("SSE replay waits for drain and delivers terminal completion in order", () => {
  const app = fixture();
  const owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1");
  owner.owner.send("chat:delta", { delta: "Hello" });
  owner.owner.send("chat:done", { chat: { messages: [{ id: "assistant-1", role: "assistant" }] } });
  const client = blockedResponse();
  app.service.openEvents("device-1", "stream-1", 0, client.http);
  assert.equal(client.output.length, 1);
  assert.equal(client.response.ended, false);
  client.response.blocked = false;
  client.response.emit("drain");
  assert.deepEqual(
    client.output.map((frame) => Number(/^id: (\d+)/u.exec(frame)?.[1])),
    [1, 2, 3],
  );
  assert.equal(client.response.ended, true);
  assert.equal(client.response.listenerCount("drain"), 0);
});

test("a blocked subscriber does not buffer live events or stall healthy subscribers", () => {
  const app = fixture();
  const owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1");
  const slow = blockedResponse();
  const fast = blockedResponse();
  fast.response.blocked = false;
  app.service.openEvents("device-1", "stream-1", 0, slow.http);
  app.service.openEvents("device-1", "stream-1", 0, fast.http);
  for (let i = 0; i < 30; i++) owner.owner.send("chat:delta", { delta: String(i) });
  owner.owner.send("chat:done", { chat: { messages: [{ id: "assistant-1", role: "assistant" }] } });
  assert.equal(slow.output.length, 1);
  assert.equal(slow.response.ended, false);
  assert.equal(fast.output.length, 32);
  assert.equal(fast.response.ended, true);
  slow.response.blocked = false;
  slow.response.emit("drain");
  assert.deepEqual(slow.output, fast.output);
  assert.equal(slow.response.ended, true);
  assert.deepEqual(app.cancelled, []);
});

test("a reconnecting client replays folded deltas in order with contiguous ids", () => {
  const app = fixture();
  const owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1");
  const live = blockedResponse();
  live.response.blocked = false;
  app.service.openEvents("device-1", "stream-1", 0, live.http);
  owner.owner.send("chat:delta", { delta: "Hel" });
  owner.owner.send("chat:delta", { delta: "lo" });
  live.response.emit("close");
  // Offline: nothing is delivered, so consecutive deltas share one event.
  for (const delta of [" wor", "ld"]) owner.owner.send("chat:delta", { delta });
  owner.owner.send("chat:tool", { phase: "call", toolName: "read_file" });
  owner.owner.send("chat:tool", { phase: "result", toolName: "read_file" });
  for (const delta of ["!", "!"]) owner.owner.send("chat:delta", { delta });
  owner.owner.send("chat:done", { chat: { messages: [{ id: "assistant-1", role: "assistant" }] } });

  const frames = (output: string[]) =>
    output
      .filter((frame) => frame.startsWith("id: "))
      .map((frame) => {
        const event = JSON.parse(/^data: (.*)$/mu.exec(frame)![1]!);
        return {
          id: event.sequence as number,
          type: event.type as string,
          text: event.payload.text as string | undefined,
        };
      });
  // A live client was sent each delta as it arrived.
  assert.deepEqual(
    frames(live.output).map(({ type, text }) => [type, text]),
    [
      ["status", undefined],
      ["text_delta", "Hel"],
      ["text_delta", "lo"],
    ],
  );

  const replay = blockedResponse();
  replay.response.blocked = false;
  const liveFrames = frames(live.output);
  const resumeAfter = liveFrames[liveFrames.length - 1]!.id;
  app.service.openEvents("device-1", "stream-1", resumeAfter, replay.http);
  const replayed = frames(replay.output);
  assert.deepEqual(
    replayed.map(({ type, text }) => [type, text]),
    [
      ["text_delta", " world"],
      ["tool_started", undefined],
      ["tool_finished", undefined],
      ["text_delta", "!!"],
      ["done", undefined],
    ],
  );
  replayed.forEach(({ id }, index) => assert.equal(id, resumeAfter + 1 + index));
  assert.equal(replay.response.ended, true);
});

test("stalled SSE output skips heartbeats and times out without cancelling generation", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout", "setInterval"] });
  const app = fixture();
  const owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1");
  const client = blockedResponse();
  app.service.openEvents("device-1", "stream-1", 0, client.http);
  t.mock.timers.tick(15_000);
  assert.equal(client.output.length, 1);
  assert.equal(client.response.destroyed, false);
  t.mock.timers.tick(15_000);
  assert.equal(client.response.destroyed, true);
  assert.equal(client.response.listenerCount("drain"), 0);
  assert.equal(client.response.listenerCount("close"), 0);
  owner.owner.send("chat:delta", { delta: "Still running" });
  assert.deepEqual(app.cancelled, []);
  assert.equal(app.service.status("device-1", "stream-1").state, "running");
  const replay = blockedResponse();
  replay.response.blocked = false;
  app.service.openEvents("device-1", "stream-1", 1, replay.http);
  assert.match(replay.output.join(""), /Still running/u);
  replay.response.destroy();
});

test("heartbeat backpressure pauses live delivery until drain", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout", "setInterval"] });
  const app = fixture();
  const owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1");
  const client = blockedResponse();
  client.response.blocked = false;
  app.service.openEvents("device-1", "stream-1", 0, client.http);
  client.response.blocked = true;
  t.mock.timers.tick(15_000);
  assert.equal(client.output[1], ": heartbeat\n\n");
  owner.owner.send("chat:delta", { delta: "Pending" });
  assert.equal(client.output.length, 2);
  client.response.blocked = false;
  client.response.emit("drain");
  assert.match(client.output[2]!, /Pending/u);
  t.mock.timers.tick(30_000);
  assert.equal(client.response.destroyed, false);
  client.response.destroy();
});

test("disconnect and response errors release blocked SSE delivery", () => {
  for (const event of ["close", "error"]) {
    const app = fixture();
    const owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1");
    const client = blockedResponse();
    app.service.openEvents("device-1", "stream-1", 0, client.http);
    client.response.emit(event);
    owner.owner.send("chat:delta", { delta: "After disconnect" });
    client.response.emit("drain");
    assert.equal(client.output.length, 1);
    assert.equal(client.response.listenerCount("drain"), 0);
    assert.deepEqual(app.cancelled, []);
    assertExactSnapshotBytes(app.service);
  }
});

test("a subscriber overtaken by journal retention disconnects for snapshot recovery", () => {
  const app = fixture();
  const owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1");
  const client = blockedResponse();
  app.service.openEvents("device-1", "stream-1", 0, client.http);
  for (let i = 0; i < 140; i++) owner.owner.send("chat:delta", { delta: "x".repeat(65_536) });
  assert.equal(client.output.length, 1);
  client.response.blocked = false;
  client.response.emit("drain");
  assert.equal(client.response.destroyed, true);
  const replay = blockedResponse();
  replay.response.blocked = false;
  app.service.openEvents("device-1", "stream-1", 1, replay.http);
  assert.match(replay.output[0]!, /event: snapshot/u);
  assert.deepEqual(app.cancelled, []);
  replay.response.destroy();
});

test("terminal replay drains each accepted frame exactly once before ending", () => {
  const app = fixture();
  const owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1");
  owner.owner.send("chat:done", { chat: { messages: [] } });
  const client = blockedResponse();
  app.service.openEvents("device-1", "stream-1", 0, client.http);
  client.response.emit("drain");
  assert.equal(client.output.length, 2);
  assert.equal(client.response.ended, false);
  client.response.emit("drain");
  assert.equal(client.output.length, 2);
  assert.equal(client.response.ended, true);
});

test("revocation destroys blocked delivery and removes drain ownership", async () => {
  const app = fixture();
  app.service.create("device-1", "stream-1", "chat-1", "turn-1");
  const client = blockedResponse();
  app.service.openEvents("device-1", "stream-1", 0, client.http);
  await app.service.revokeDevice("device-1");
  assert.equal(client.response.destroyed, true);
  assert.equal(client.response.listenerCount("drain"), 0);
  client.response.emit("drain");
  assert.equal(client.output.length, 1);
});

test("a synchronous socket write failure cannot interrupt generation publication", () => {
  const app = fixture();
  const owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1");
  const client = blockedResponse();
  client.response.blocked = false;
  app.service.openEvents("device-1", "stream-1", 0, client.http);
  client.response.write = () => {
    throw new Error("socket closed");
  };
  assert.doesNotThrow(() => owner.owner.send("chat:delta", { delta: "Saved" }));
  assert.equal(client.response.destroyed, true);
  const events = app.service.snapshot().streams[0]!.events;
  assert.equal(events[events.length - 1]?.payload.text, "Saved");
});

for (const settlement of [
  "drain",
  "timeout",
  "abort",
  "finish-abort",
  "finish-timeout",
  "retention",
] as const) {
  test(`aggregate pressure preserves blocked terminal delivery until ${settlement}`, (t) => {
    t.mock.timers.enable({ apis: ["setTimeout", "setInterval"] });
    const app = fixture();
    const owner = app.service.create("device-1", "terminal", "chat-1", "turn-1");
    const client = blockedResponse();
    client.response.blocked = false;
    app.service.openEvents("device-1", "terminal", 0, client.http);
    client.response.blocked = true;
    owner.owner.send("chat:done", {
      chat: { messages: [{ id: "assistant-1", role: "assistant" }] },
    });
    assert.match(client.output[1]!, /event: done/u);
    assert.equal(client.response.ended, false);

    // Three active journals exceed the shared 16 MiB limit even though each
    // remains below its individual limit. The terminal journal is oldest.
    const producers = Array.from({ length: 3 }, (_, index) =>
      app.service.create("device-1", `load-${index}`, `chat-${index + 2}`, `turn-${index + 2}`),
    );
    for (let index = 0; index < 252; index++) {
      app.service.create("device-1", `idle-${index}`, `idle-chat-${index}`, `idle-turn-${index}`);
    }
    for (const producer of producers) {
      for (let index = 0; index < 30; index++)
        producer.owner.send("chat:delta", { delta: "x".repeat(200_000) });
    }
    assert.equal(
      client.response.destroyed,
      false,
      "pressure must not discard accepted terminal bytes",
    );
    assert.equal(app.service.status("device-1", "terminal").state, "done");
    assert.equal(
      Buffer.byteLength(JSON.stringify(app.service.snapshot()), "utf8") <= 16 * 1_024 * 1_024,
      true,
    );
    assert.throws(
      () => app.service.create("device-1", "new-stream", "new-chat", "new-turn"),
      (error: unknown) => error instanceof AidenRemoteServiceError && error.code === "rate_limited",
    );
    if (settlement === "drain") {
      client.response.emit("drain");
      assert.equal(client.response.ended, true);
      assert.equal(client.response.destroyed, false);
    } else if (settlement === "timeout" || settlement === "retention") {
      t.mock.timers.tick(30_000);
      assert.equal(client.response.destroyed, true);
    } else if (settlement === "finish-abort" || settlement === "finish-timeout") {
      client.response.autoFinish = false;
      client.response.emit("drain");
      assert.equal(client.response.ended, true);
      assert.equal(app.service.status("device-1", "terminal").state, "done");
      if (settlement === "finish-timeout") t.mock.timers.tick(30_000);
      else client.response.destroy();
    } else {
      client.response.destroy();
    }
    assert.equal(client.response.listenerCount("drain"), 0);
    if (settlement !== "drain") {
      assert.equal(app.service.status("device-1", "terminal").state, "done");
      assert.throws(
        () => app.service.create("device-1", "new-stream", "new-chat", "new-turn"),
        (error: unknown) =>
          error instanceof AidenRemoteServiceError && error.code === "rate_limited",
      );
      // New pressure must not evict the disconnected client's replay record.
      producers[0]!.owner.send("chat:delta", { delta: "y".repeat(200_000) });
      assert.equal(
        Buffer.byteLength(JSON.stringify(app.service.snapshot()), "utf8") <= 16 * 1_024 * 1_024,
        true,
      );
      if (settlement === "retention") {
        app.setNow(1_000 + 24 * 60 * 60 * 1_000);
      } else {
        const replay = blockedResponse();
        replay.response.blocked = false;
        app.service.openEvents("device-1", "terminal", 1, replay.http);
        assert.match(replay.output.join(""), /event: done/u);
        assert.equal(replay.response.ended, true);
      }
    }
    // Successful terminal delivery frees deferred capacity without another
    // append. Abandoned replay remains bounded by ordinary terminal retention.
    assert.doesNotThrow(() => app.service.create("device-1", "new-stream", "new-chat", "new-turn"));
    assert.throws(
      () => app.service.status("device-1", "terminal"),
      (error: unknown) => error instanceof AidenRemoteServiceError && error.code === "not_found",
    );
    assert.deepEqual(app.cancelled, []);
    assertExactSnapshotBytes(app.service);
  });
}

test("stream capacity does not reclaim genuinely active generations", () => {
  const app = fixture();
  for (let index = 0; index < 256; index++) {
    app.service.create("device-1", `active-${index}`, `chat-${index}`, `turn-${index}`);
  }
  assert.throws(
    () => app.service.create("device-1", "extra", "extra-chat", "extra-turn"),
    (error: unknown) => error instanceof AidenRemoteServiceError && error.code === "rate_limited",
  );
  assert.equal(app.service.snapshot().streams.length, 256);
  assert.deepEqual(app.cancelled, []);
});

function inputPassthrough<T>(_chatId: string, action: () => Promise<T>): Promise<T> {
  return action();
}

function inputFixture(
  submitInput?: (input: {
    streamId: string;
    chatId: string;
    mode: "steer" | "queue";
    text: string;
    ownerDocumentId?: string;
  }) => Promise<{
    admitted: boolean;
    queue?: "steer" | "follow-up";
    reason?: "run_not_active" | "cancelled" | "capacity" | "invalid";
    committed: boolean;
    messageId?: string;
  }>,
) {
  const now = 1_000;
  const calls: Array<Record<string, unknown>> = [];
  const service = new AidenRemoteStreamService({
    now: () => now,
    cancel: () => true,
    approve: () => true,
    ...(submitInput
      ? {
          submitInput: async (input) => {
            calls.push({ ...input });
            return submitInput(input);
          },
        }
      : {}),
  });
  return { service, calls };
}

test("run input admission binds to the stream owner and returns an accepted receipt", async () => {
  const app = inputFixture(async (input) => ({
    admitted: true,
    queue: input.mode === "steer" ? "steer" : "follow-up",
    committed: true,
    messageId: "message_remote_1",
  }));
  const owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1");
  owner.owner.send("chat:status", { streamId: "stream-1" });
  const result = await app.service.submitInput(
    "device-1",
    "stream-1",
    { mode: "queue", text: "Follow up after this." },
    "input-key-0000000001",
    inputPassthrough,
  );
  assert.equal(result.status, "admitted");
  assert.equal(result.queue, "follow-up");
  assert.equal(result.committed, true);
  assert.equal(result.messageId, "message_remote_1");
  assert.equal(result.streamId, "stream-1");
  assert.equal(result.chatId, "chat-1");
  assert.equal(result.turnId, "turn-1");
  assert.equal(result.mode, "queue");
  assert.equal(app.calls.length, 1);
  assert.equal(app.calls[0]!.streamId, "stream-1");
  assert.equal(app.calls[0]!.chatId, "chat-1");
  assert.equal(app.calls[0]!.mode, "queue");
  assert.equal(app.calls[0]!.text, "Follow up after this.");
  assert.equal(app.calls[0]!.ownerDocumentId, owner.owner.documentId);
});

test("input a lead chat sends to a chat it started reaches the host as the lead's, and a phone's as the person's", async () => {
  const app = inputFixture(async () => ({
    admitted: true,
    queue: "steer",
    committed: true,
    messageId: "m",
  }));
  app.service.create("chat:lead-1", "stream-lead", "chat-2", "turn-2");
  app.service.create("device-1", "stream-phone", "chat-3", "turn-3");
  await app.service.submitInput(
    "chat:lead-1",
    "stream-lead",
    { mode: "steer", text: "From the lead" },
    "input-key-lead-00001",
    inputPassthrough,
  );
  await app.service.submitInput(
    "device-1",
    "stream-phone",
    { mode: "steer", text: "From the phone" },
    "input-key-phone-0001",
    inputPassthrough,
  );
  assert.equal(app.calls[0]!.fromLeadChat, true);
  assert.equal("fromLeadChat" in app.calls[1]!, false);
});

test("run input admission rejects terminal and cancelled streams without calling the host", async () => {
  const app = inputFixture(async () => ({
    admitted: true,
    queue: "steer",
    committed: true,
    messageId: "m",
  }));
  const owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1");
  owner.owner.send("chat:done", {
    streamId: "stream-1",
    chat: { messages: [{ id: "assistant-1", role: "assistant" }] },
  });
  const terminal = await app.service.submitInput(
    "device-1",
    "stream-1",
    { mode: "steer", text: "too late" },
    "input-key-0000000002",
    inputPassthrough,
  );
  assert.deepEqual(terminal, {
    streamId: "stream-1",
    chatId: "chat-1",
    turnId: "turn-1",
    mode: "steer",
    status: "rejected",
    reason: "run_not_active",
    committed: false,
  });
  assert.equal(app.calls.length, 0);

  const cancelling = new AidenRemoteStreamService({
    now: () => 1_000,
    cancel: () => true,
    approve: () => true,
    submitInput: async () => {
      app.calls.push({});
      return { admitted: true, queue: "steer", committed: true, messageId: "m" };
    },
  });
  cancelling.create("device-1", "stream-2", "chat-1", "turn-2");
  await cancelling.cancel("device-1", "stream-2", "cancel-key-0000000001");
  const cancelled = await cancelling.submitInput(
    "device-1",
    "stream-2",
    { mode: "steer", text: "stop racing" },
    "input-key-0000000003",
    inputPassthrough,
  );
  assert.equal(cancelled.status, "rejected");
  assert.equal(cancelled.reason, "cancelled");
  assert.equal(cancelled.committed, false);
  assert.equal(app.calls.length, 0);
});

test("run input admission replays the original outcome and rejects conflicting reuse", async () => {
  let outcome = {
    admitted: true,
    queue: "follow-up" as const,
    committed: true,
    messageId: "message_remote_2",
  };
  const app = inputFixture(async () => outcome);
  app.service.create("device-1", "stream-1", "chat-1", "turn-1");
  const input = { mode: "queue" as const, text: "Queue this." };
  const first = await app.service.submitInput(
    "device-1",
    "stream-1",
    input,
    "input-key-0000000004",
    inputPassthrough,
  );
  const replay = await app.service.submitInput(
    "device-1",
    "stream-1",
    input,
    "input-key-0000000004",
    inputPassthrough,
  );
  assert.deepEqual(replay, first);
  assert.equal(app.calls.length, 1);
  await assert.rejects(
    app.service.submitInput(
      "device-1",
      "stream-1",
      { mode: "queue", text: "Different text." },
      "input-key-0000000004",
      inputPassthrough,
    ),
    (error: unknown) => (error as { code?: string }).code === "idempotency_conflict",
  );

  // A host rejection is a recorded domain outcome: same request UUID replays it.
  outcome = { admitted: false, reason: "capacity", committed: false } as never;
  const rejected = await app.service.submitInput(
    "device-1",
    "stream-1",
    { mode: "steer", text: "Full queue." },
    "input-key-0000000005",
    inputPassthrough,
  );
  assert.equal(rejected.status, "rejected");
  assert.equal(rejected.reason, "capacity");
  const rejectedReplay = await app.service.submitInput(
    "device-1",
    "stream-1",
    { mode: "steer", text: "Full queue." },
    "input-key-0000000005",
    inputPassthrough,
  );
  assert.deepEqual(rejectedReplay, rejected);
  assert.equal(app.calls.length, 2);
});

test("run input admission reports committed rejections and stays hidden when unwired", async () => {
  const app = inputFixture(async () => ({
    admitted: false,
    reason: "run_not_active",
    committed: true,
    messageId: "message_orphaned_1",
  }));
  app.service.create("device-1", "stream-1", "chat-1", "turn-1");
  const result = await app.service.submitInput(
    "device-1",
    "stream-1",
    { mode: "steer", text: "ended mid-flight" },
    "input-key-0000000006",
    inputPassthrough,
  );
  assert.equal(result.status, "rejected");
  assert.equal(result.reason, "run_not_active");
  assert.equal(result.committed, true);
  assert.equal(result.messageId, "message_orphaned_1");

  const unwired = new AidenRemoteStreamService({
    now: () => 1_000,
    cancel: () => true,
    approve: () => true,
  });
  unwired.create("device-1", "stream-9", "chat-9", "turn-9");
  assert.equal(unwired.supportsRunInput(), false);
  await assert.rejects(
    unwired.submitInput(
      "device-1",
      "stream-9",
      { mode: "queue", text: "x" },
      "input-key-0000000007",
      inputPassthrough,
    ),
    (error: unknown) => (error as { code?: string }).code === "not_found",
  );
  assert.equal(app.service.supportsRunInput(), true);
});

test("run input admission validates the body and binds to the owning device", async () => {
  const app = inputFixture(async () => ({
    admitted: true,
    queue: "steer",
    committed: true,
    messageId: "m",
  }));
  app.service.create("device-1", "stream-1", "chat-1", "turn-1");
  await assert.rejects(
    app.service.submitInput(
      "device-1",
      "stream-1",
      { mode: "read", text: "x" },
      "input-key-0000000008",
      inputPassthrough,
    ),
    (error: unknown) => (error as { code?: string }).code === "invalid_request",
  );
  await assert.rejects(
    app.service.submitInput(
      "device-1",
      "stream-1",
      { mode: "steer", text: "" },
      "input-key-0000000008",
      inputPassthrough,
    ),
    (error: unknown) => (error as { code?: string }).code === "invalid_request",
  );
  await assert.rejects(
    app.service.submitInput(
      "device-2",
      "stream-1",
      { mode: "steer", text: "x" },
      "input-key-0000000008",
      inputPassthrough,
    ),
    (error: unknown) => (error as { code?: string }).code === "not_found",
  );
  await assert.rejects(
    app.service.submitInput(
      "device-1",
      "stream-1",
      { mode: "steer", text: "x" },
      "short",
      inputPassthrough,
    ),
    (error: unknown) => (error as { code?: string }).code === "invalid_request",
  );
});

test("run input admission replays settled outcomes across a durable ledger restore", async () => {
  const { AidenIdempotencyLedger } = await import("./aiden-remote-operation-contract.js");
  const snapshots: unknown[] = [];
  const calls: unknown[] = [];
  const first = new AidenRemoteStreamService({
    now: () => 1_000,
    cancel: () => true,
    approve: () => true,
    persistIdempotency: async (snapshot) => {
      snapshots.push(snapshot);
    },
    submitInput: async (input) => {
      calls.push(input);
      return { admitted: false, reason: "capacity", committed: false };
    },
  });
  first.create("device-1", "stream-1", "chat-1", "turn-1");
  const original = await first.submitInput(
    "device-1",
    "stream-1",
    { mode: "queue", text: "Remember this." },
    "input-key-durable-00001",
    inputPassthrough,
  );
  assert.equal(original.status, "rejected");
  assert.equal(original.reason, "capacity");
  assert.equal(calls.length, 1);

  // A restart rebuilds the ledger from the persisted snapshot; the stream
  // record is gone, yet the settled rejection must still replay verbatim.
  const restored = new AidenRemoteStreamService({
    now: () => 2_000,
    cancel: () => true,
    approve: () => true,
    idempotency: new AidenIdempotencyLedger(snapshots[snapshots.length - 1] as never),
    persistIdempotency: async (snapshot) => {
      snapshots.push(snapshot);
    },
    submitInput: async (input) => {
      calls.push(input);
      return { admitted: true, queue: "follow-up", committed: true, messageId: "m" };
    },
  });
  const replayed = await restored.submitInput(
    "device-1",
    "stream-1",
    { mode: "queue", text: "Remember this." },
    "input-key-durable-00001",
    inputPassthrough,
  );
  assert.deepEqual(replayed, original);
  assert.equal(calls.length, 1);
});

test("run input admission reports an unknown outcome when outcome persistence fails", async () => {
  let persists = 0;
  const service = new AidenRemoteStreamService({
    now: () => 1_000,
    cancel: () => true,
    approve: () => true,
    persistIdempotency: async () => {
      persists += 1;
      if (persists > 1) throw new Error("disk lost");
    },
    submitInput: async () => ({
      admitted: true,
      queue: "steer",
      committed: true,
      messageId: "m",
    }),
  });
  service.create("device-1", "stream-1", "chat-1", "turn-1");
  await assert.rejects(
    service.submitInput(
      "device-1",
      "stream-1",
      { mode: "steer", text: "x" },
      "input-key-durable-00002",
      inputPassthrough,
    ),
    (error: unknown) => (error as { code?: string }).code === "idempotency_in_flight",
  );
});

const QUESTION_PROMPT = {
  version: 1,
  promptId: "q-prompt-1",
  streamId: "stream-1",
  toolCallId: "tool-call-1",
  questions: [
    {
      question: "Which chamfer?",
      header: "Chamfer",
      multiSelect: false,
      options: [
        { label: "0.5 mm", description: "Standard." },
        { label: "1.0 mm", description: "Heavy." },
      ],
    },
    {
      question: "Which faces?",
      header: "Faces",
      multiSelect: true,
      options: [
        { label: "Front", description: "Front face." },
        { label: "Back", description: "Back face." },
      ],
    },
  ],
};

test("queued run input while a question is pending keeps the waiting state", async () => {
  const service = new AidenRemoteStreamService({
    now: () => 1_000,
    cancel: () => true,
    approve: () => true,
    respondQuestion: () => true,
    submitInput: async () => ({
      admitted: true,
      queue: "follow-up",
      committed: true,
      messageId: "message_remote_queued",
    }),
  });
  const owner = service.create("device-1", "stream-1", "chat-1", "turn-1");
  owner.owner.send("chat:questionnaire", QUESTION_PROMPT);
  assert.equal(service.status("device-1", "stream-1").state, "waiting_for_approval");

  const result = await service.submitInput(
    "device-1",
    "stream-1",
    { mode: "queue", text: "Queue behind the prompt." },
    "input-key-question-queued",
    inputPassthrough,
  );
  assert.equal(result.status, "admitted");
  // The queued admission commits, but the run is still parked on the pending
  // question — reporting running would hide the prompt from clients.
  assert.equal(service.status("device-1", "stream-1").state, "waiting_for_approval");
  assert.equal(service.pendingQuestion("device-1", "stream-1")?.promptId, "q-prompt-1");
});

test("remote question prompts bind to their stream and resolve once", async () => {
  const settled: string[] = [];
  const changed: string[] = [];
  const service = new AidenRemoteStreamService({
    now: () => 1_000,
    cancel: () => true,
    approve: () => true,
    respondQuestion: (promptId, response, ownerId) => {
      settled.push(`${promptId}:${response.cancelled}:${ownerId}`);
      return true;
    },
    notifyApprovalChanged: (chatId) => changed.push(chatId),
  });
  assert.equal(service.supportsQuestionPrompts(), true);
  const owner = service.create("device-1", "stream-1", "chat-1", "turn-1");
  owner.owner.send("chat:questionnaire", QUESTION_PROMPT);

  const pending = service.pendingQuestion("device-1", "stream-1");
  assert.equal(pending?.promptId, "q-prompt-1");
  assert.equal(pending?.questions.length, 2);
  assert.equal(pending?.expiresAt, "1970-01-01T00:05:01.000Z");
  assert.equal(service.status("device-1", "stream-1").state, "waiting_for_approval");
  await assert.rejects(
    () =>
      service.respondQuestion(
        "device-2",
        "q-prompt-1",
        { cancelled: true, answers: [] },
        "wrong-device-question-key-01",
        inputPassthrough,
      ),
    (error: unknown) => (error as { code?: string }).code === "question_expired",
  );

  let accessedChatId: string | undefined;
  const resolved = await service.respondQuestion(
    "device-1",
    "q-prompt-1",
    {
      cancelled: false,
      answers: [
        { questionIndex: 0, kind: "option", answer: "0.5 mm" },
        { questionIndex: 1, kind: "multi", selected: ["Front", "Back"] },
      ],
    },
    "question-answer-key-01",
    async (chatId, action) => {
      accessedChatId = chatId;
      return action();
    },
  );
  assert.equal(accessedChatId, "chat-1");
  assert.equal(resolved.promptId, "q-prompt-1");
  assert.equal(settled.length, 1);
  assert.equal(service.pendingQuestion("device-1", "stream-1"), null);
  assert.equal(service.status("device-1", "stream-1").state, "running");
  assert.deepEqual(changed, ["chat-1", "chat-1"]);
  assert.deepEqual(
    await service.respondQuestion(
      "device-1",
      "q-prompt-1",
      {
        cancelled: false,
        answers: [
          { questionIndex: 0, kind: "option", answer: "0.5 mm" },
          { questionIndex: 1, kind: "multi", selected: ["Front", "Back"] },
        ],
      },
      "question-answer-key-01",
      inputPassthrough,
    ),
    resolved,
  );
  await assert.rejects(
    service.respondQuestion(
      "device-1",
      "q-prompt-1",
      { cancelled: true, answers: [] },
      "question-answer-key-01",
      inputPassthrough,
    ),
    (error: unknown) => (error as { code?: string }).code === "idempotency_conflict",
  );
  await assert.rejects(
    service.respondQuestion(
      "device-1",
      "q-prompt-1",
      { cancelled: false, answers: [{ questionIndex: 0, kind: "option", answer: "0.5 mm" }] },
      "question-answer-key-02",
      inputPassthrough,
    ),
    (error: unknown) => (error as { code?: string }).code === "question_expired",
  );
});

test("desktop can recover and answer a phone question without crossing chats or settling twice", async () => {
  let answers = 0;
  let now = 1_000;
  const service = new AidenRemoteStreamService({
    now: () => now,
    cancel: () => true,
    approve: () => true,
    respondQuestion: () => {
      answers += 1;
      return true;
    },
  });
  const owner = service.create("device-1", "stream-1", "chat-1", "turn-1");
  owner.owner.send("chat:questionnaire", QUESTION_PROMPT);
  assert.equal(service.pendingQuestionForChat("unrelated"), null);
  assert.equal(
    service.pendingQuestionForChat("chat-1")?.questions[0]?.question,
    QUESTION_PROMPT.questions[0]?.question,
  );
  const answer = {
    version: 1,
    promptId: "q-prompt-1",
    cancelled: false,
    answers: [{ questionIndex: 0, kind: "custom", answer: "Use 1 mm" }],
  };
  assert.equal(service.respondQuestionFromHost("unrelated", "q-prompt-1", answer), false);
  assert.equal(
    service.respondQuestionFromHost("chat-1", "q-prompt-1", {
      ...answer,
      answers: [{ questionIndex: 0, kind: "option", answer: "Invented option" }],
    }),
    false,
  );
  assert.equal(answers, 0);
  assert.ok(service.pendingQuestionForChat("chat-1"));
  assert.equal(service.respondQuestionFromHost("chat-1", "q-prompt-1", answer), true);
  assert.equal(service.pendingQuestionForChat("chat-1"), null);
  assert.equal(service.pendingQuestion("device-1", "stream-1"), null);
  assert.equal(service.status("device-1", "stream-1").state, "running");
  assert.equal(service.respondQuestionFromHost("chat-1", "q-prompt-1", answer), false);
  assert.equal(answers, 1);

  owner.owner.send("chat:questionnaire", { ...QUESTION_PROMPT, promptId: "q-expired" });
  now += 300_001;
  assert.equal(service.pendingQuestionForChat("chat-1"), null);
  assert.equal(
    service.respondQuestionFromHost("chat-1", "q-expired", { ...answer, promptId: "q-expired" }),
    false,
  );
});

test("remote question responses are semantically validated against the stored prompt", async () => {
  const service = new AidenRemoteStreamService({
    now: () => 1_000,
    cancel: () => true,
    approve: () => true,
    respondQuestion: () => true,
  });
  const owner = service.create("device-1", "stream-1", "chat-1", "turn-1");
  owner.owner.send("chat:questionnaire", QUESTION_PROMPT);

  await assert.rejects(
    service.respondQuestion(
      "device-1",
      "q-prompt-1",
      { cancelled: false, answers: [{ questionIndex: 0, kind: "option", answer: "2.0 mm" }] },
      "question-answer-key-03",
      inputPassthrough,
    ),
    (error: unknown) => (error as { code?: string }).code === "invalid_request",
  );
  await assert.rejects(
    service.respondQuestion(
      "device-1",
      "q-prompt-1",
      { cancelled: false, answers: [{ questionIndex: 0, kind: "multi", selected: ["Front"] }] },
      "question-answer-key-04",
      inputPassthrough,
    ),
    (error: unknown) => (error as { code?: string }).code === "invalid_request",
  );
  await assert.rejects(
    service.respondQuestion(
      "device-1",
      "q-prompt-1",
      { cancelled: false, answers: [{ questionIndex: 9, kind: "option", answer: "0.5 mm" }] },
      "question-answer-key-05",
      inputPassthrough,
    ),
    (error: unknown) => (error as { code?: string }).code === "invalid_request",
  );
  const resolved = await service.respondQuestion(
    "device-1",
    "q-prompt-1",
    { cancelled: true, answers: [] },
    "question-answer-key-06",
    inputPassthrough,
  );
  assert.equal(resolved.promptId, "q-prompt-1");
});

test("remote questions expire and are dropped on terminal state", async () => {
  let now = 1_000;
  const settled: string[] = [];
  const service = new AidenRemoteStreamService({
    now: () => now,
    cancel: () => true,
    approve: () => true,
    respondQuestion: (promptId, response) => {
      settled.push(`${promptId}:${response.cancelled}`);
      return true;
    },
  });
  const owner = service.create("device-1", "stream-1", "chat-1", "turn-1");
  owner.owner.send("chat:questionnaire", QUESTION_PROMPT);
  now = 1_000 + 5 * 60 * 1_000;
  assert.equal(service.pendingQuestion("device-1", "stream-1"), null);
  await assert.rejects(
    () =>
      service.respondQuestion(
        "device-1",
        "q-prompt-1",
        { cancelled: true, answers: [] },
        "expired-question-key-01",
        inputPassthrough,
      ),
    (error: unknown) => (error as { code?: string }).code === "question_expired",
  );
  assert.deepEqual(settled, ["q-prompt-1:true"]);

  const owner2 = service.create("device-1", "stream-2", "chat-1", "turn-2");
  owner2.owner.send("chat:questionnaire", {
    ...QUESTION_PROMPT,
    promptId: "q-prompt-2",
    streamId: "stream-2",
  });
  assert.equal(service.pendingQuestion("device-1", "stream-2")?.promptId, "q-prompt-2");
  owner2.owner.send("chat:done", { chat: { messages: [{ id: "a-1", role: "assistant" }] } });
  assert.equal(service.pendingQuestion("device-1", "stream-2"), null);
  await assert.rejects(
    () =>
      service.respondQuestion(
        "device-1",
        "q-prompt-2",
        { cancelled: true, answers: [] },
        "dropped-question-key-01",
        inputPassthrough,
      ),
    (error: unknown) => (error as { code?: string }).code === "question_expired",
  );
});

test("remote questions expire at the agent deadline, never later than the Remote lifetime", async () => {
  let now = Date.parse("2026-09-27T10:00:00.000Z");
  const settled: string[] = [];
  const service = new AidenRemoteStreamService({
    now: () => now,
    cancel: () => true,
    approve: () => true,
    respondQuestion: (promptId) => {
      settled.push(promptId);
      return true;
    },
  });
  const owner = service.create("device-1", "stream-1", "chat-1", "turn-1");
  owner.owner.send("chat:questionnaire", {
    ...QUESTION_PROMPT,
    expiresAt: "2026-09-27T10:01:00.000Z",
  });
  assert.equal(
    service.pendingQuestion("device-1", "stream-1")?.expiresAt,
    "2026-09-27T10:01:00.000Z",
  );
  now = Date.parse("2026-09-27T10:01:00.000Z");
  assert.equal(service.pendingQuestion("device-1", "stream-1"), null);
  await assert.rejects(
    () =>
      service.respondQuestion(
        "device-1",
        "q-prompt-1",
        { cancelled: true, answers: [] },
        "deadline-question-key-01",
        inputPassthrough,
      ),
    (error: unknown) => (error as { code?: string }).code === "question_expired",
  );
  // The host is asked to settle it, which the coordinator records as a timeout.
  assert.deepEqual(settled, ["q-prompt-1"]);

  const owner2 = service.create("device-1", "stream-2", "chat-1", "turn-2");
  owner2.owner.send("chat:questionnaire", {
    ...QUESTION_PROMPT,
    promptId: "q-prompt-2",
    streamId: "stream-2",
    expiresAt: "2026-09-27T12:00:00.000Z",
  });
  assert.equal(
    service.pendingQuestion("device-1", "stream-2")?.expiresAt,
    new Date(now + 5 * 60 * 1_000).toISOString(),
  );
  owner2.owner.send("chat:done", { chat: { messages: [{ id: "a-1", role: "assistant" }] } });
});

test("questionnaire publishes reject unbound prompts and duplicate stream prompts", () => {
  const service = new AidenRemoteStreamService({
    now: () => 1_000,
    cancel: () => true,
    approve: () => true,
    respondQuestion: () => true,
  });
  const owner = service.create("device-1", "stream-1", "chat-1", "turn-1");
  assert.throws(() =>
    owner.owner.send("chat:questionnaire", { ...QUESTION_PROMPT, streamId: "stream-9" }),
  );
  assert.equal(service.pendingQuestion("device-1", "stream-1"), null);
  owner.owner.send("chat:questionnaire", QUESTION_PROMPT);
  assert.throws(() =>
    owner.owner.send("chat:questionnaire", { ...QUESTION_PROMPT, promptId: "q-prompt-3" }),
  );
  assert.equal(service.pendingQuestion("device-1", "stream-1")?.promptId, "q-prompt-1");
});

test("question prompts stay unadvertised without a host responder", () => {
  const app = fixture();
  assert.equal(app.service.supportsQuestionPrompts(), false);
});

test("resolving one pending surface keeps the other's waiting prompt", async () => {
  const questions: string[] = [];
  const service = new AidenRemoteStreamService({
    now: () => 1_000,
    cancel: () => true,
    approve: () => true,
    respondQuestion: (promptId, response) => {
      questions.push(`${promptId}:${response.cancelled}`);
      return true;
    },
  });
  const owner = service.create("device-1", "stream-1", "chat-1", "turn-1");
  owner.owner.send("chat:approval", { approvalId: "approval-1", summary: "Change a file" });
  owner.owner.send("chat:questionnaire", QUESTION_PROMPT);
  assert.equal(service.status("device-1", "stream-1").state, "waiting_for_approval");

  // Resolving the approval must not drop the surviving question prompt.
  await service.respondApproval(
    "device-1",
    "approval-1",
    "deny",
    "approval-coexist-key-01",
    inputPassthrough,
  );
  assert.equal(service.status("device-1", "stream-1").state, "waiting_for_approval");
  assert.equal(service.pendingQuestion("device-1", "stream-1")?.promptId, "q-prompt-1");

  // Resolving the question then leaves no waiting surface.
  await service.respondQuestion(
    "device-1",
    "q-prompt-1",
    { cancelled: true, answers: [] },
    "question-coexist-key-01",
    inputPassthrough,
  );
  assert.equal(service.status("device-1", "stream-1").state, "running");

  // The symmetric case: question first, approval second.
  const owner2 = service.create("device-1", "stream-2", "chat-1", "turn-2");
  owner2.owner.send("chat:questionnaire", {
    ...QUESTION_PROMPT,
    promptId: "q-prompt-2",
    streamId: "stream-2",
  });
  owner2.owner.send("chat:approval", { approvalId: "approval-2", summary: "Run a command" });
  await service.respondQuestion(
    "device-1",
    "q-prompt-2",
    { cancelled: true, answers: [] },
    "question-coexist-key-02",
    inputPassthrough,
  );
  assert.equal(service.status("device-1", "stream-2").state, "waiting_for_approval");
  assert.equal(service.pendingApproval("device-1", "stream-2")?.approvalId, "approval-2");
});

test("revocation settles a revoked device's pending question without waiting for expiry", async () => {
  const settled: string[] = [];
  const service = new AidenRemoteStreamService({
    now: () => 1_000,
    cancel: () => true,
    approve: () => true,
    respondQuestion: (promptId, response) => {
      settled.push(`${promptId}:${response.cancelled}`);
      return true;
    },
  });
  const owner = service.create("device-1", "stream-1", "chat-1", "turn-1");
  owner.owner.send("chat:questionnaire", QUESTION_PROMPT);
  const other = service.create("device-2", "stream-2", "chat-2", "turn-2");
  other.owner.send("chat:questionnaire", {
    ...QUESTION_PROMPT,
    promptId: "q-prompt-2",
    streamId: "stream-2",
  });

  await service.revokeDevice("device-1");
  assert.deepEqual(settled, ["q-prompt-1:true"]);
  await assert.rejects(
    () =>
      service.respondQuestion(
        "device-1",
        "q-prompt-1",
        { cancelled: true, answers: [] },
        "revoked-question-key-01",
        inputPassthrough,
      ),
    (error: unknown) => (error as { code?: string }).code === "question_expired",
  );
  assert.equal(service.pendingQuestion("device-2", "stream-2")?.promptId, "q-prompt-2");
});

test("cancellation settles a pending question with a cancelled response", async () => {
  const settled: string[] = [];
  const service = new AidenRemoteStreamService({
    now: () => 1_000,
    cancel: () => true,
    approve: () => true,
    respondQuestion: (promptId, response) => {
      settled.push(`${promptId}:${response.cancelled}`);
      return true;
    },
  });
  const owner = service.create("device-1", "stream-1", "chat-1", "turn-1");
  owner.owner.send("chat:questionnaire", QUESTION_PROMPT);
  assert.equal(service.pendingQuestion("device-1", "stream-1")?.promptId, "q-prompt-1");

  const cancelled = await service.cancel("device-1", "stream-1", "cancel-question-key-01");
  assert.equal(cancelled.state, "reconciling");
  assert.deepEqual(settled, ["q-prompt-1:true"]);
  assert.equal(service.pendingQuestion("device-1", "stream-1"), null);
  await assert.rejects(
    service.respondQuestion(
      "device-1",
      "q-prompt-1",
      { cancelled: true, answers: [] },
      "question-after-cancel-01",
      inputPassthrough,
    ),
    (error: unknown) => (error as { code?: string }).code === "question_expired",
  );
});

test("snapshot accounting follows Unicode payloads, state changes, pruning, restore and revocation", async () => {
  const app = fixture();
  assertExactSnapshotBytes(app.service);
  const device = 'device-雪😀"\\\n';
  const owner = app.service.create(device, "stream-1", "chat-1", "turn-1");
  const deltas = Array.from({ length: 120 }, (_, index) => `${index}:雪😀\n\t"\\`);
  for (const delta of deltas) {
    app.setNow(10 ** (1 + (delta.length % 9)));
    owner.owner.send("chat:delta", { delta });
    assertExactSnapshotBytes(app.service);
  }
  const retained = app.service.snapshot().streams[0]!;
  assert.equal(
    retained.events
      .filter((event) => event.type === "text_delta")
      .map((event) => event.payload.text)
      .join(""),
    deltas.join(""),
  );
  const firstText = retained.events[1]!.payload.text;
  assert.ok(String(firstText).startsWith(deltas[0]!));
  // A consumer may mutate an exported snapshot without changing the journal.
  retained.events[1]!.payload.text = "external mutation";
  assertExactSnapshotBytes(app.service);
  assert.equal(app.service.snapshot().streams[0]!.events[1]!.payload.text, firstText);
  owner.owner.send("chat:approval", { approvalId: "approval-1", summary: "雪😀\nRun?" });
  assert.equal(app.service.status(device, "stream-1").state, "waiting_for_approval");
  assertExactSnapshotBytes(app.service);
  owner.owner.send("chat:error", { cancelled: true });
  assertExactSnapshotBytes(app.service);
  const saved = app.service.snapshot();
  const restored = new AidenRemoteStreamService({
    now: () => 1_000,
    cancel: () => true,
    approve: () => true,
    snapshot: saved,
  });
  saved.streams[0]!.events[1]!.payload.text = "mutated restore source";
  assertExactSnapshotBytes(restored);
  assert.equal(restored.snapshot().streams[0]!.events[1]!.payload.text, firstText);
  await restored.revokeDevice(device);
  assertExactSnapshotBytes(restored);
  assert.equal(restored.snapshot().streams.length, 0);
  assert.equal(restored.turnIdFor("chat-1", "stream-1"), "turn-1");
  app.setNow(10 ** 12);
  app.service.create("other", "stream-2", "chat-2", "turn-2");
  assertExactSnapshotBytes(app.service);
  assert.equal(app.service.snapshot().streams.length, 1);
  assert.equal(app.service.snapshot().turnIndex!.length, 2);
});

test("snapshot accounting covers escaped identities and bounded turn index eviction", async () => {
  const app = fixture();
  const unusual = '雪😀"\\\n';
  app.service.create(unusual, unusual, unusual, unusual);
  assertExactSnapshotBytes(app.service);
  await app.service.revokeDevice(unusual);
  for (let index = 0; index < 1_030; index++) {
    const owner = app.service.create("device", `s-${index}`, `c-${index}`, `t-${index}`);
    owner.owner.send("chat:error", {});
    app.setNow(1_000 + (index + 1) * 24 * 60 * 60 * 1_000);
  }
  assertExactSnapshotBytes(app.service);
  assert.equal(app.service.snapshot().turnIndex!.length, 1_024);
  assert.equal(app.service.turnIdFor("c-0", "s-0"), undefined);
  assert.equal(app.service.turnIdFor("c-1029", "s-1029"), "t-1029");
});

test("event count and byte trimming keep exact accounting and contiguous newest replay", () => {
  const app = fixture();
  const owner = app.service.create("device", "stream", "chat", "turn");
  let now = 1_000;
  // Each delta lands after the folding window so every one is its own event.
  for (let index = 0; index < 4_100; index++) {
    app.setNow((now += 1_000));
    owner.owner.send("chat:delta", { delta: `chunk-${index}` });
  }
  assertExactSnapshotBytes(app.service);
  let events = app.service.snapshot().streams[0]!.events;
  assert.equal(events.length, 4_096);
  assert.equal(events[0]!.sequence, 6);
  assert.equal(events[events.length - 1]!.payload.text, "chunk-4099");
  for (let index = 0; index < 50; index++) {
    app.setNow((now += 1_000));
    owner.owner.send("chat:delta", { delta: "雪".repeat(100_000) });
  }
  owner.owner.send("chat:done", { chat: { messages: [{ id: "assistant", role: "assistant" }] } });
  assertExactSnapshotBytes(app.service);
  events = app.service.snapshot().streams[0]!.events;
  assert.ok(events.length < 50, "the per-stream byte limit prunes old events");
  assert.equal(events[events.length - 1]!.type, "done");
  assert.equal(events[events.length - 1]!.terminal, true);
  for (let index = 1; index < events.length; index++) {
    assert.equal(events[index]!.sequence, events[index - 1]!.sequence + 1);
  }
});

test("classifier approvals remain deny-only remotely even when details are missing or forged", async () => {
  const { classifierApprovalFor } = await import("./pi-model-tools.js");
  const complete = classifierApprovalFor({
    provider: "research",
    model: "judge",
    state: { private: "never project to Remote" },
    questions: {
      safe: { type: "bool", instructions: "Inspect", criteria: { true: "Yes", false: "No" } },
    },
  });
  for (const details of [
    undefined,
    complete,
    { kind: "model-classification", payloadComplete: false },
    { kind: "invalid" },
  ]) {
    const app = fixture();
    const owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1");
    owner.owner.send("chat:approval", {
      approvalId: "classifier-approval",
      toolName: "classify",
      summary: "Review complete classification inputs on desktop",
      ...(details ? { details } : {}),
    });
    assert.equal(app.service.pendingApproval("device-1", "stream-1")?.canAllow, false);
    assert.equal(app.service.pendingApproval("device-1", "stream-1")?.details, undefined);
    await assert.rejects(
      app.service.respondApproval(
        "device-1",
        "classifier-approval",
        "allow",
        "classifier-forged-allow",
        inputPassthrough,
      ),
      (error: unknown) =>
        error instanceof AidenRemoteServiceError && error.code === "capability_denied",
    );
    assert.deepEqual(app.approvals, []);
    await app.service.respondApproval(
      "device-1",
      "classifier-approval",
      "deny",
      "classifier-valid-deny",
      inputPassthrough,
    );
    assert.equal(app.approvals.length, 1);
    assert.match(app.approvals[0]!, /:deny:/u);
  }
});

function persistenceFixture(persistCoalesceMs: number) {
  // Each entry is the journal as a restart would read it after that write.
  const writes: AidenRemoteStreamSnapshot[] = [];
  const archiveWrites: AidenRemoteStreamSnapshot[] = [];
  let archive: AidenRemoteStreamSnapshot = { version: 1, streams: [] };
  const service = new AidenRemoteStreamService({
    now: () => 1_000,
    cancel: () => true,
    approve: () => true,
    persistCoalesceMs,
    persist: async (write) => {
      if (write.archive) {
        archive = structuredClone(write.archive);
        archiveWrites.push(archive);
      }
      writes.push(mergeAidenRemoteStreamJournal(archive, write.live));
    },
  });
  const lastWrittenEvents = () => writes[writes.length - 1]?.streams[0]?.events ?? [];
  return { service, writes, archiveWrites, lastWrittenEvents };
}

// Lets an already-started persistence write settle without firing timers.
const afterPendingWrites = () => new Promise<void>((resolve) => setImmediate(resolve));

test("streaming deltas are coalesced into a bounded number of journal writes", async () => {
  const app = persistenceFixture(60 * 1_000);
  const owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1");
  app.service.markRunning("device-1", "stream-1");
  // Provider deltas arrive on separate turns of the event loop, so the
  // single-flight writer alone would journal (nearly) every one of them.
  for (let index = 0; index < 500; index++) {
    owner.owner.send("chat:delta", { delta: "x" });
    await afterPendingWrites();
  }
  await app.service.settlePersistence();

  assert.ok(app.writes.length <= 3, `expected at most 3 journal writes, saw ${app.writes.length}`);
  const deltas = app.lastWrittenEvents().filter((event) => event.type === "text_delta");
  // Nobody was attached, so the whole window's text folded into one event.
  assert.deepEqual(
    deltas.map((event) => event.payload.text),
    ["x".repeat(500)],
  );
  assert.equal(app.lastWrittenEvents()[app.lastWrittenEvents().length - 1]?.type, "text_delta");
});

test("a terminal event is journaled without waiting for the coalescing window", async () => {
  const app = persistenceFixture(60 * 60 * 1_000);
  const owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1");
  app.service.markRunning("device-1", "stream-1");
  for (let index = 0; index < 20; index++) {
    owner.owner.send("chat:delta", { delta: "x" });
  }
  owner.owner.send("chat:done", { chat: { messages: [{ id: "assistant-1", role: "assistant" }] } });
  // An hour-long window cannot elapse here, so only an immediate write can
  // have produced the terminal journal entry.
  await afterPendingWrites();

  const events = app.lastWrittenEvents();
  assert.equal(events[events.length - 1]?.type, "done");
  assert.equal(events[events.length - 1]?.terminal, true);
  assert.deepEqual(
    events.filter((event) => event.type === "text_delta").map((event) => event.payload.text),
    ["x".repeat(20)],
  );
  const writesBeforeSettle = app.writes.length;
  await app.service.settlePersistence();
  assert.equal(
    app.writes.length,
    writesBeforeSettle,
    "the boundary write already covered the pending deltas",
  );
});

test("an approval prompt is journaled without waiting for the coalescing window", async () => {
  const app = persistenceFixture(60 * 60 * 1_000);
  const owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1");
  app.service.markRunning("device-1", "stream-1");
  owner.owner.send("chat:delta", { delta: "Checking" });
  owner.owner.send("chat:approval", {
    approvalId: "approval-1",
    summary: "Run a command",
    toolCallId: "tool-call-1",
    toolName: "run_command",
  });
  await afterPendingWrites();

  const events = app.lastWrittenEvents();
  assert.equal(events[events.length - 1]?.type, "approval_required");
  assert.equal(events[events.length - 2]?.type, "text_delta");
  assert.equal(app.writes[app.writes.length - 1]?.streams[0]?.state, "waiting_for_approval");
});

test("tool progress is journaled without waiting for the coalescing window", async () => {
  const app = persistenceFixture(60 * 60 * 1_000);
  const owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1");
  app.service.markRunning("device-1", "stream-1");
  owner.owner.send("chat:delta", { delta: "Reading" });
  owner.owner.send("chat:tool", { phase: "call", toolName: "read_file" });
  await afterPendingWrites();
  assert.deepEqual(
    app
      .lastWrittenEvents()
      .slice(-2)
      .map((event) => event.type),
    ["text_delta", "tool_started"],
  );

  owner.owner.send("chat:tool", { phase: "result", toolName: "read_file" });
  await afterPendingWrites();
  const written = app.lastWrittenEvents();
  assert.equal(written[written.length - 1]?.type, "tool_finished");
});

test("a streaming turn does not rewrite finished streams", async () => {
  const app = persistenceFixture(0);
  const earlier = app.service.create("device-1", "earlier", "chat-1", "turn-1");
  earlier.owner.send("chat:delta", { delta: "x".repeat(10_000) });
  earlier.owner.send("chat:done", {
    chat: { messages: [{ id: "assistant-1", role: "assistant" }] },
  });
  await app.service.settlePersistence();
  const archiveWritesBefore = app.archiveWrites.length;
  const writesBefore = app.writes.length;

  const owner = app.service.create("device-1", "stream-2", "chat-2", "turn-2");
  app.service.markRunning("device-1", "stream-2");
  for (let index = 0; index < 20; index++) {
    owner.owner.send("chat:delta", { delta: "y" });
    await afterPendingWrites();
  }
  await app.service.settlePersistence();

  assert.ok(app.writes.length > writesBefore);
  assert.equal(app.archiveWrites.length, archiveWritesBefore, "finished history was not rewritten");
  const latest = app.writes[app.writes.length - 1]!;
  assert.deepEqual(
    latest.streams.map(({ streamId, state }) => [streamId, state]),
    [
      ["earlier", "done"],
      ["stream-2", "running"],
    ],
  );

  owner.owner.send("chat:done", { chat: { messages: [{ id: "assistant-2", role: "assistant" }] } });
  await app.service.settlePersistence();
  assert.equal(
    app.archiveWrites.length,
    archiveWritesBefore + 1,
    "a finished turn moves to the archive",
  );
  assert.deepEqual(
    app.archiveWrites[app.archiveWrites.length - 1]!.streams.map(({ streamId }) => streamId),
    ["earlier", "stream-2"],
  );
});

test("a crash between the two journal writes restores the finished copy", () => {
  const app = persistenceFixture(0);
  const owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1");
  owner.owner.send("chat:delta", { delta: "Partial" });
  const live = app.service.snapshot();
  owner.owner.send("chat:done", { chat: { messages: [{ id: "assistant-1", role: "assistant" }] } });
  const archive = app.service.snapshot();

  const restored = new AidenRemoteStreamService({
    now: () => 2_000,
    cancel: () => true,
    approve: () => true,
    snapshot: mergeAidenRemoteStreamJournal(archive, live),
  });
  const status = restored.status("device-1", "stream-1");
  assert.equal(status.state, "done");
  const archived = archive.streams[0]!.events;
  assert.equal(status.lastSequence, archived[archived.length - 1]!.sequence);
});

test("settling persistence flushes a pending coalesced write exactly once", async () => {
  const app = persistenceFixture(60 * 60 * 1_000);
  const owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1");
  app.service.markRunning("device-1", "stream-1");
  await app.service.settlePersistence();
  const settledWrites = app.writes.length;

  owner.owner.send("chat:delta", { delta: "first" });
  owner.owner.send("chat:delta", { delta: "second" });
  await afterPendingWrites();
  assert.equal(app.writes.length, settledWrites, "deltas wait for the coalescing window");

  await app.service.settlePersistence();
  assert.equal(app.writes.length, settledWrites + 1);
  assert.deepEqual(
    app
      .lastWrittenEvents()
      .filter((event) => event.type === "text_delta")
      .map((event) => event.payload.text),
    ["firstsecond"],
  );
  await app.service.settlePersistence();
  assert.equal(app.writes.length, settledWrites + 1, "a settled journal is not rewritten");
});

test("image prompts cannot be authorized through a truncated Remote summary", async () => {
  const { summarizeToolCall } = await import("./coding-tools.js");
  const app = fixture();
  const owner = app.service.create("device-1", "stream-1", "chat-1", "turn-1");
  owner.owner.send("chat:approval", {
    approvalId: "image-approval",
    toolName: "generate_image",
    summary: summarizeToolCall("generate_image", {
      provider: "studio",
      model: "canvas",
      prompt: "x".repeat(2400) + "PRIVATE-LATE-PROMPT",
    }),
  });
  const pending = app.service.pendingApproval("device-1", "stream-1")!;
  assert.equal(pending.canAllow, false);
  assert.doesNotMatch(pending.summary, /PRIVATE-LATE-PROMPT/);
  await assert.rejects(
    app.service.respondApproval(
      "device-1",
      "image-approval",
      "allow",
      "image-forged-allow",
      inputPassthrough,
    ),
    (error: unknown) =>
      error instanceof AidenRemoteServiceError && error.code === "capability_denied",
  );
  assert.deepEqual(app.approvals, []);
  await app.service.respondApproval(
    "device-1",
    "image-approval",
    "deny",
    "image-valid-deny",
    inputPassthrough,
  );
  assert.equal(app.approvals.length, 1);
  assert.match(app.approvals[0]!, /:deny:/u);
});

test("an older client's stream cancel stops a running Bot chat turn without the Bot stop route", async () => {
  // Bot chats run turns through the chat stream route, so a client that has not
  // adopted POST /bots/{id}/stop still stops the run with POST /streams/{id}/cancel.
  const runRef: { current?: ReturnType<AidenRemoteStreamService["create"]> } = {};
  const runStops: string[] = [];
  const service = new AidenRemoteStreamService({
    now: () => 1_000,
    cancel: (streamId) => {
      runStops.push(streamId);
      // The host run aborts and reports its own terminal back to the stream.
      runRef.current?.owner.send("chat:done", { streamId, chat: { messages: [] } });
      return true;
    },
    approve: () => false,
  });
  const run = service.create("device-1", "stream-bot-1", "bot-chat-1", "turn-1");
  runRef.current = run;
  run.owner.send("chat:delta", { streamId: "stream-bot-1", delta: "Working" });

  const cancelled = await service.cancel("device-1", "stream-bot-1", "older-client-stop-0001");

  assert.deepEqual(runStops, ["stream-bot-1"]);
  assert.equal(cancelled.state, "cancelled");
  assert.equal(service.status("device-1", "stream-bot-1").state, "cancelled");
  const events = service.snapshot().streams[0]?.events ?? [];
  const terminal = events[events.length - 1];
  assert.equal(terminal?.type, "cancelled");
  assert.deepEqual(terminal?.payload, { source: "device" });
  // The stopped run's owner is closed, so output it produces afterwards is refused.
  assert.throws(() => run!.owner.send("chat:delta", { streamId: "stream-bot-1", delta: " late" }));
  assert.equal(service.status("device-1", "stream-bot-1").state, "cancelled");
  const after = service.snapshot().streams[0]?.events ?? [];
  assert.equal(after.length, events.length);
});

function parseSseEventFrames(rawFrames: readonly string[]) {
  return rawFrames
    .filter((frame) => frame.startsWith("id: "))
    .map((frame) => {
      const sseId = Number(/^id: (\d+)$/mu.exec(frame)?.[1]);
      const sseEvent = /^event: ([a-z_]+)$/mu.exec(frame)?.[1];
      const dataLine = /^data: (.*)$/mu.exec(frame)?.[1];
      assert.ok(Number.isSafeInteger(sseId) && sseId >= 1);
      assert.ok(sseEvent);
      assert.ok(dataLine);
      const parsed = parseAidenRemoteStreamEvent(JSON.parse(dataLine));
      assert.ok(parsed);
      assert.equal(sseId, parsed.sequence);
      assert.equal(sseEvent, parsed.type);
      return parsed;
    });
}

test("lagging-cursor replay on count- and byte-trimmed finished streams synthesizes snapshot(earliest - 1) before the retained tail", async () => {
  for (const terminalKind of ["done", "error", "cancelled"] as const) {
    const app = fixture();
    const run = app.service.create(
      "device-1",
      `stream-${terminalKind}`,
      "chat-1",
      `turn-${terminalKind}`,
    );
    // Alternating text and reasoning prevents offline delta folding so retention trims by event count (> 4,096).
    for (let index = 0; index < 2_055; index++) {
      run.owner.send("chat:delta", { delta: `t${index}` });
      run.owner.send("chat:reasoning-delta", { delta: `r${index}` });
    }
    if (terminalKind === "done") {
      run.owner.send("chat:done", {
        chat: { messages: [{ id: "assistant-final", role: "assistant" }] },
      });
    } else if (terminalKind === "error") {
      run.owner.send("chat:error", {
        message: "The model provider could not complete this response.",
      });
    } else {
      await app.service.cancel(
        "device-1",
        `stream-${terminalKind}`,
        `cancel-${terminalKind}-key-01`,
      );
      run.owner.send("chat:done", { streamId: `stream-${terminalKind}`, chat: { messages: [] } });
    }

    const journal = app.service.snapshot().streams[0]!.events;
    const earliest = journal[0]!.sequence;
    const head = journal[journal.length - 1]!.sequence;
    assert.ok(earliest > 10, `expected trimmed earliest sequence > 10, got ${earliest}`);
    assert.equal(journal.length, 4_096);

    for (const [snapshotReasons, afterCursor] of [
      [true, 0],
      [false, 3],
    ] as const) {
      const replay = blockedResponse();
      replay.response.blocked = false;
      app.service.openEvents("device-1", `stream-${terminalKind}`, afterCursor, replay.http, {
        snapshotReasons,
      });
      assert.equal(replay.response.ended, true);
      const frames = parseSseEventFrames(replay.output);
      assertOrderedAidenRemoteEvents(frames);
      assert.equal(frames.length, journal.length + 1);
      assert.equal(frames[0]!.type, "snapshot");
      assert.equal(frames[0]!.sequence, earliest - 1);
      assert.equal(frames[0]!.terminal, false);
      assert.deepEqual(
        frames[0]!.payload,
        snapshotReasons
          ? {
              chatId: "chat-1",
              turnId: `turn-${terminalKind}`,
              reason: "gap",
              nextSequence: earliest,
            }
          : { chatId: "chat-1", turnId: `turn-${terminalKind}`, nextSequence: earliest },
      );
      assert.equal(frames[1]!.sequence, earliest);
      assert.equal(frames[frames.length - 1]!.sequence, head);
      assert.equal(frames[frames.length - 1]!.type, terminalKind);
      assert.equal(frames[frames.length - 1]!.terminal, true);
      // Journal did not mutate when the lagging cursor replayed.
      assert.equal(app.service.snapshot().streams[0]!.events.length, journal.length);
      assert.equal(app.service.snapshot().streams[0]!.events[0]!.sequence, earliest);
      assert.equal(app.service.snapshot().streams[0]!.events[journal.length - 1]!.sequence, head);
    }

    // Exact retention boundary (`after = earliest - 1`) replays directly from `earliest` with no synthetic snapshot.
    const exactBoundary = blockedResponse();
    exactBoundary.response.blocked = false;
    app.service.openEvents("device-1", `stream-${terminalKind}`, earliest - 1, exactBoundary.http, {
      snapshotReasons: true,
    });
    const boundaryFrames = parseSseEventFrames(exactBoundary.output);
    assert.equal(boundaryFrames.length, journal.length);
    assert.equal(boundaryFrames[0]!.sequence, earliest);
    assert.notEqual(boundaryFrames[0]!.type, "snapshot");
    boundaryFrames.forEach((frame, index) => assert.equal(frame.sequence, earliest + index));
    assert.equal(boundaryFrames[boundaryFrames.length - 1]!.terminal, true);

    // Caught-up cursor on a finished stream ends cleanly with zero frames; ahead-of-head rejects with 400 invalid_request.
    const caughtUp = blockedResponse();
    caughtUp.response.blocked = false;
    app.service.openEvents("device-1", `stream-${terminalKind}`, head, caughtUp.http, {
      snapshotReasons: true,
    });
    assert.equal(caughtUp.response.ended, true);
    assert.equal(parseSseEventFrames(caughtUp.output).length, 0);

    const ahead = blockedResponse();
    assert.throws(
      () =>
        app.service.openEvents("device-1", `stream-${terminalKind}`, head + 1, ahead.http, {
          snapshotReasons: true,
        }),
      (error: unknown) =>
        error instanceof AidenRemoteServiceError &&
        error.code === "invalid_request" &&
        error.status === 400,
    );
  }

  // Byte-trimmed (> 8 MiB) finished stream also yields snapshot(earliest - 1) -> contiguous tail -> done.
  const byteApp = fixture();
  const byteRun = byteApp.service.create("device-1", "stream-bytes", "chat-bytes", "turn-bytes");
  for (let index = 0; index < 75; index++) {
    byteRun.owner.send("chat:delta", { delta: "x".repeat(65_536) });
    byteRun.owner.send("chat:reasoning-delta", { delta: "r".repeat(65_536) });
  }
  byteRun.owner.send("chat:done", {
    chat: { messages: [{ id: "assistant-bytes", role: "assistant" }] },
  });
  const byteJournal = byteApp.service.snapshot().streams[0]!.events;
  const byteEarliest = byteJournal[0]!.sequence;
  assert.ok(byteEarliest > 2, `expected byte-trimmed earliest > 2, got ${byteEarliest}`);

  const byteReplay = blockedResponse();
  byteReplay.response.blocked = false;
  byteApp.service.openEvents("device-1", "stream-bytes", 1, byteReplay.http, {
    snapshotReasons: true,
  });
  assert.equal(byteReplay.response.ended, true);
  const byteFrames = parseSseEventFrames(byteReplay.output);
  assertOrderedAidenRemoteEvents(byteFrames);
  assert.equal(byteFrames[0]!.type, "snapshot");
  assert.equal(byteFrames[0]!.sequence, byteEarliest - 1);
  assert.equal(byteFrames[0]!.payload.reason, "gap");
  assert.equal(byteFrames[0]!.payload.nextSequence, byteEarliest);
  assert.equal(byteFrames[byteFrames.length - 1]!.type, "done");
  assertExactSnapshotBytes(byteApp.service);
});

test("lagging-cursor reconnect on a live stream stays connection-local without disturbing healthy subscribers or persistence", async () => {
  let now = 5_000;
  const writes: AidenRemoteStreamSnapshot[] = [];
  const service = new AidenRemoteStreamService({
    now: () => now,
    cancel: () => true,
    approve: () => true,
    persistCoalesceMs: 0,
    persist: async (write) => {
      writes.push(structuredClone(write.live));
    },
  });

  const run = service.create("device-1", "stream-live", "chat-live", "turn-live");
  const healthy = blockedResponse();
  healthy.response.blocked = false;
  service.openEvents("device-1", "stream-live", 0, healthy.http, { snapshotReasons: true });

  for (let index = 0; index < 4_105; index++) {
    run.owner.send("chat:delta", { delta: `chunk-${index}` });
  }
  await service.settlePersistence();

  const snapshotBefore = service.snapshot();
  const streamBefore = snapshotBefore.streams[0]!;
  const earliest = streamBefore.events[0]!.sequence;
  const headBefore = streamBefore.events[streamBefore.events.length - 1]!.sequence;
  const healthyFramesBefore = healthy.output.length;
  const writesBefore = writes.length;
  assert.ok(earliest > 5);

  // Advance clock and attach a lagging reader: neither journal, timestamps, persistence, nor `healthy` may change.
  now = 99_000;
  const lagging = blockedResponse();
  lagging.response.blocked = false;
  service.openEvents("device-1", "stream-live", 2, lagging.http, { snapshotReasons: true });
  await service.settlePersistence();

  assert.equal(
    healthy.output.length,
    healthyFramesBefore,
    "up-to-date subscriber received no fan-out snapshot",
  );
  assert.equal(
    writes.length,
    writesBefore,
    "lagging reconnect caused zero journal persistence writes",
  );
  assert.deepEqual(
    service.snapshot(),
    snapshotBefore,
    "shared stream journal and timestamps stayed untouched",
  );

  const laggingInitial = parseSseEventFrames(lagging.output);
  assertOrderedAidenRemoteEvents(laggingInitial);
  assert.equal(laggingInitial[0]!.type, "snapshot");
  assert.equal(laggingInitial[0]!.sequence, earliest - 1);
  assert.equal(laggingInitial[0]!.payload.reason, "gap");
  assert.equal(laggingInitial[0]!.payload.nextSequence, earliest);
  assert.equal(laggingInitial[laggingInitial.length - 1]!.sequence, headBefore);
  assert.equal(lagging.response.ended, false);

  // Subsequent live events reach both subscribers contiguously with no snapshot on the healthy connection.
  run.owner.send("chat:delta", { delta: "live-tail" });
  run.owner.send("chat:done", {
    chat: { messages: [{ id: "assistant-live", role: "assistant" }] },
  });

  const healthyAll = parseSseEventFrames(healthy.output);
  assertOrderedAidenRemoteEvents(healthyAll);
  assert.equal(
    healthyAll.some((event) => event.type === "snapshot"),
    false,
  );
  assert.equal(healthyAll[healthyAll.length - 1]!.type, "done");
  assert.equal(healthy.response.ended, true);

  const laggingAll = parseSseEventFrames(lagging.output);
  assertOrderedAidenRemoteEvents(laggingAll);
  assert.equal(laggingAll.filter((event) => event.type === "snapshot").length, 1);
  assert.equal(laggingAll[laggingAll.length - 1]!.type, "done");
  assert.equal(lagging.response.ended, true);
});

test("snapshot reason field is projected only for devices that negotiated stream:snapshot-reasons across reset and aggregate pressure", () => {
  const app = fixture();
  const run = app.service.create("device-1", "stream-reset", "chat-1", "turn-1");
  run.owner.send("chat:delta", { delta: "draft" });
  run.owner.send("chat:delta", { reset: true, delta: "replacement" });
  run.owner.send("chat:done", {
    chat: { messages: [{ id: "assistant-reset", role: "assistant" }] },
  });

  const legacyOut = blockedResponse();
  legacyOut.response.blocked = false;
  app.service.openEvents("device-1", "stream-reset", 0, legacyOut.http);
  const legacySnapshot = parseSseEventFrames(legacyOut.output).find(
    (event) => event.type === "snapshot",
  )!;
  assert.deepEqual(legacySnapshot.payload, { chatId: "chat-1", turnId: "turn-1", nextSequence: 4 });
  assert.equal("reason" in legacySnapshot.payload, false);

  const modernOut = blockedResponse();
  modernOut.response.blocked = false;
  app.service.openEvents("device-1", "stream-reset", 0, modernOut.http, { snapshotReasons: true });
  const modernSnapshot = parseSseEventFrames(modernOut.output).find(
    (event) => event.type === "snapshot",
  )!;
  assert.deepEqual(modernSnapshot.payload, {
    chatId: "chat-1",
    turnId: "turn-1",
    reason: "reset",
    nextSequence: 4,
  });

  // Aggregate budget replacement (`events.length === 1` snapshot) also strips `reason` for legacy readers.
  const pressure = fixture();
  for (let index = 0; index < 90; index++) {
    const heavy = pressure.service.create(
      "device-1",
      `heavy-${index}`,
      `chat-h-${index}`,
      `turn-h-${index}`,
    );
    heavy.owner.send("chat:delta", { delta: "y".repeat(200_000) });
  }
  const replacedStream = pressure.service
    .snapshot()
    .streams.find((entry) => entry.events.length === 1 && entry.events[0]?.type === "snapshot")!;
  assert.ok(replacedStream);
  const replacedSeq = replacedStream.events[0]!.sequence;

  const oldLegacy = blockedResponse();
  oldLegacy.response.blocked = false;
  pressure.service.openEvents(
    "device-1",
    replacedStream.streamId,
    replacedSeq - 1,
    oldLegacy.http,
    { snapshotReasons: false },
  );
  const oldLegacyFrames = parseSseEventFrames(oldLegacy.output);
  assert.equal(oldLegacyFrames.length, 1);
  assert.equal(oldLegacyFrames[0]!.type, "snapshot");
  assert.equal("reason" in oldLegacyFrames[0]!.payload, false);
  oldLegacy.response.destroy();

  const oldModern = blockedResponse();
  oldModern.response.blocked = false;
  pressure.service.openEvents(
    "device-1",
    replacedStream.streamId,
    replacedSeq - 1,
    oldModern.http,
    { snapshotReasons: true },
  );
  const oldModernFrames = parseSseEventFrames(oldModern.output);
  assert.equal(oldModernFrames.length, 1);
  assert.equal(oldModernFrames[0]!.type, "snapshot");
  assert.equal(oldModernFrames[0]!.payload.reason, "gap");
  oldModern.response.destroy();
});

test("blocked synthetic gap snapshot drains retained tail in order or disconnects cleanly if retention overtakes it again", () => {
  // 1. Drains cleanly on a trimmed finished stream.
  const finished = fixture();
  const doneRun = finished.service.create("device-1", "stream-drain", "chat-1", "turn-1");
  for (let index = 0; index < 2_052; index++) {
    doneRun.owner.send("chat:delta", { delta: `a${index}` });
    doneRun.owner.send("chat:reasoning-delta", { delta: `b${index}` });
  }
  doneRun.owner.send("chat:done", {
    chat: { messages: [{ id: "assistant-1", role: "assistant" }] },
  });
  const earliestDone = finished.service.snapshot().streams[0]!.events[0]!.sequence;

  const draining = blockedResponse();
  finished.service.openEvents("device-1", "stream-drain", 1, draining.http, {
    snapshotReasons: true,
  });
  assert.equal(
    draining.output.length,
    1,
    "wrote only synthetic snapshot while socket was backpressured",
  );
  assert.equal(draining.response.ended, false);
  draining.response.blocked = false;
  draining.response.emit("drain");
  assert.equal(draining.response.ended, true);
  const drainedFrames = parseSseEventFrames(draining.output);
  assertOrderedAidenRemoteEvents(drainedFrames);
  assert.equal(drainedFrames[0]!.sequence, earliestDone - 1);
  assert.equal(drainedFrames[1]!.sequence, earliestDone);
  assert.equal(drainedFrames[drainedFrames.length - 1]!.type, "done");

  // 2. Destroys cleanly for reconnect if retention overtakes `earliest` while blocked on the synthetic snapshot.
  const live = fixture();
  const liveRun = live.service.create("device-1", "stream-overtake", "chat-2", "turn-2");
  for (let index = 0; index < 2_052; index++) {
    liveRun.owner.send("chat:delta", { delta: `c${index}` });
    liveRun.owner.send("chat:reasoning-delta", { delta: `d${index}` });
  }
  const stalled = blockedResponse();
  live.service.openEvents("device-1", "stream-overtake", 1, stalled.http, {
    snapshotReasons: true,
  });
  assert.equal(stalled.output.length, 1);
  // Advance retention past the `nextSequence` promised in `stalled.output[0]`.
  liveRun.owner.send("chat:delta", { delta: "next-1" });
  liveRun.owner.send("chat:reasoning-delta", { delta: "next-2" });
  stalled.response.blocked = false;
  stalled.response.emit("drain");
  assert.equal(stalled.response.destroyed, true);
  assert.equal(stalled.response.listenerCount("drain"), 0);
});

test("a lead chat's started chat keeps approvals and questions open 30 minutes; a phone keeps 5", () => {
  const now = Date.parse("2026-11-22T10:00:00.000Z");
  const denied: string[] = [];
  const service = new AidenRemoteStreamService({
    now: () => now,
    cancel: () => true,
    approve: (approvalId, decision) => {
      denied.push(`${approvalId}:${decision}`);
      return true;
    },
    respondQuestion: () => true,
  });
  const child = service.create("chat:lead-1", "stream-child", "child-1", "turn-1");
  child.owner.send("chat:approval", {
    approvalId: "approval-child",
    summary: "Run tests",
    toolCallId: "call-1",
    toolName: "run_command",
  });
  assert.equal(
    service.pendingApproval("chat:lead-1", "stream-child")?.expiresAt,
    "2026-11-22T10:30:00.000Z",
  );
  const phone = service.create("device-1", "stream-phone", "chat-2", "turn-2");
  phone.owner.send("chat:approval", {
    approvalId: "approval-phone",
    summary: "Run tests",
    toolCallId: "call-2",
    toolName: "run_command",
  });
  assert.equal(
    service.pendingApproval("device-1", "stream-phone")?.expiresAt,
    "2026-11-22T10:05:00.000Z",
  );

  const childQuestion = service.create("chat:lead-1", "stream-child-2", "child-2", "turn-3");
  childQuestion.owner.send("chat:questionnaire", {
    ...QUESTION_PROMPT,
    promptId: "q-child",
    streamId: "stream-child-2",
  });
  assert.equal(
    service.pendingQuestion("chat:lead-1", "stream-child-2")?.expiresAt,
    "2026-11-22T10:30:00.000Z",
  );
  assert.deepEqual(denied, []);
  for (const owner of [child, phone, childQuestion]) {
    owner.owner.send("chat:done", { chat: { messages: [{ id: "a-1", role: "assistant" }] } });
  }
});

test("revision 69: a phone's stream approval carries the command's plain words only when it holds the opt-in", () => {
  const service = new AidenRemoteStreamService({
    now: () => 1_000,
    cancel: () => true,
    approve: () => true,
  });
  const owner = service.create("device-1", "stream-1", "chat-1", "turn-1");
  const reading = {
    explanation: "Deletes the old build folder",
    tags: [{ label: "Deletes files", tone: "risk" }],
  };
  owner.owner.send("chat:approval", {
    approvalId: "approval-1",
    summary: "Run command: rm -rf build",
    toolCallId: "tool-call-1",
    toolName: "run_command",
    reading,
  });
  // The host keeps the reading for its own card.
  assert.deepEqual(service.pendingApprovalForChat("chat-1")?.reading, reading);

  const words = service.pendingApproval("device-1", "stream-1", { card: true, plainWords: true })!;
  assert.equal(words.card?.explanation, "Deletes the old build folder");
  assert.deepEqual(words.card?.tags, reading.tags);
  const cards = service.pendingApproval("device-1", "stream-1", { card: true })!;
  assert.equal(cards.card?.explanation, undefined);
  assert.equal(cards.card?.tags, undefined);
  const plain = service.pendingApproval("device-1", "stream-1", { plainWords: true })!;
  assert.equal(plain.card, undefined, "plain words never come without the typed card");
  for (const approval of [words, cards, plain]) assert.equal("reading" in approval, false);

  // A malformed reading from the renderer side is dropped, not repaired.
  const other = service.create("device-1", "stream-2", "chat-2", "turn-2");
  other.owner.send("chat:approval", {
    approvalId: "approval-2",
    summary: "Run command: ls",
    toolCallId: "tool-call-2",
    toolName: "run_command",
    reading: { explanation: "Two\nlines", tags: [] },
  });
  assert.equal(service.pendingApprovalForChat("chat-2")?.reading, undefined);
});

test("default live journal coalescing scales up as live stream bytes grow", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  let writeCount = 0;
  const service = new AidenRemoteStreamService({
    now: () => 1_000,
    cancel: () => true,
    approve: () => true,
    persist: async () => {
      writeCount += 1;
    },
  });
  const owner = service.create("device-1", "stream-1", "chat-1", "turn-1");
  service.markRunning("device-1", "stream-1");
  await service.settlePersistence();
  const baseWrites = writeCount;

  // Small live stream (< 256 KiB) coalesces at default 1_000 ms.
  owner.owner.send("chat:delta", { delta: "small" });
  t.mock.timers.tick(999);
  await Promise.resolve();
  assert.equal(writeCount, baseWrites);
  t.mock.timers.tick(1);
  await service.settlePersistence();
  assert.equal(writeCount, baseWrites + 1);

  // Grow live stream past 256 KiB, flush once, then verify the next delta coalesces at 2_000 ms.
  owner.owner.send("chat:delta", { delta: "x".repeat(150_000) });
  owner.owner.send("chat:reasoning-delta", { delta: "x".repeat(150_000) });
  await service.settlePersistence();
  const writesAt256k = writeCount;

  owner.owner.send("chat:delta", { delta: "after-256k" });
  t.mock.timers.tick(1_999);
  await Promise.resolve();
  assert.equal(writeCount, writesAt256k);
  t.mock.timers.tick(1);
  await service.settlePersistence();
  assert.equal(writeCount, writesAt256k + 1);

  // Grow live stream past 1 MiB, flush once, then verify the next delta coalesces at 4_000 ms.
  for (let index = 0; index < 5; index += 1) {
    owner.owner.send(index % 2 === 0 ? "chat:delta" : "chat:reasoning-delta", {
      delta: "y".repeat(170_000),
    });
  }
  await service.settlePersistence();
  const writesAt1m = writeCount;

  owner.owner.send("chat:delta", { delta: "after-1m" });
  t.mock.timers.tick(3_999);
  await Promise.resolve();
  assert.equal(writeCount, writesAt1m);
  t.mock.timers.tick(1);
  await service.settlePersistence();
  assert.equal(writeCount, writesAt1m + 1);
});

test("AidenRemoteStreamJournal persists live and archive files and restores merged state", async () => {
  const dir = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-remote-journal-"));
  try {
    const journal = new AidenRemoteStreamJournal("aiden-remote-streams-v1.json", () => dir);
    const liveOnly = new AidenRemoteStreamService({
      now: () => 1_000,
      cancel: () => true,
      approve: () => true,
      persist: (write) => journal.save(write),
      persistCoalesceMs: 0,
    });
    const owner = liveOnly.create("device-1", "stream-1", "chat-1", "turn-1");
    liveOnly.markRunning("device-1", "stream-1");
    owner.owner.send("chat:delta", { delta: "streaming" });
    await liveOnly.settlePersistence();

    const restoredLive = await journal.load();
    assert.equal(restoredLive.streams.length, 1);
    assert.equal(restoredLive.streams[0]?.state, "running");

    owner.owner.send("chat:done", {
      chat: { messages: [{ id: "assistant-1", role: "assistant" }] },
    });
    await liveOnly.settlePersistence();

    const restoredDone = await journal.load();
    assert.equal(restoredDone.streams.length, 1);
    assert.equal(restoredDone.streams[0]?.state, "done");
  } finally {
    await fs.rm(dir, { recursive: true, force: true });
  }
});

test("desktop timeline revisions, timeline-step deltas, and command-output frames persist cleanly in the Remote stream journal", async () => {
  const directory = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-remote-timeline-delta-"));
  try {
    const journal = new AidenRemoteStreamJournal("streams.json", () => directory);
    const service = new AidenRemoteStreamService({
      now: () => 2_000,
      cancel: () => true,
      approve: () => true,
      persistCoalesceMs: 0,
      persist: (write) => journal.save(write),
    });
    const owner = service.create("device-1", "stream-delta", "chat-1", "turn-1");
    const step = {
      id: "tool-1",
      order: 0,
      kind: "tool" as const,
      toolCallId: "call-1",
      toolName: "run_command",
      label: "Run command",
      status: "pending" as const,
      startedAt: 2_000,
      updatedAt: 2_000,
      contentOffset: 0,
    };
    const timeline = {
      version: 3 as const,
      generationId: "stream-delta",
      status: "running" as const,
      startedAt: 2_000,
      steps: [step],
    };
    owner.owner.send("chat:timeline", { streamId: "stream-delta", revision: 1, timeline });
    owner.owner.send("chat:timeline-step", {
      streamId: "stream-delta",
      revision: 2,
      step: { ...step, status: "running", updatedAt: 2_050 },
    });
    owner.owner.send("chat:command-output", {
      streamId: "stream-delta",
      toolCallId: "call-1",
      kind: "append",
      text: "OPENAI_API_KEY=sk-secret-must-never-journal\n",
      truncated: false,
      finished: false,
    });
    owner.owner.send("chat:done", {
      streamId: "stream-delta",
      chat: { messages: [{ id: "assistant-1", role: "assistant" }] },
    });

    await service.settlePersistence();

    const reloaded = await new AidenRemoteStreamJournal("streams.json", () => directory).load();
    const record = reloaded.streams.find((entry) => entry.streamId === "stream-delta");
    assert.ok(record, "expected stream record to persist and reload cleanly");
    const timelineEvents = record.events.filter((event) => event.type === "timeline");
    assert.equal(timelineEvents.length, 2);
    for (const event of timelineEvents) {
      assert.deepEqual(Object.keys(event.payload), ["timeline"]);
      parseAidenRemoteStreamEvent(event);
    }
    const secondTimeline = timelineEvents[1]!.payload.timeline as {
      steps: Array<{ status: string }>;
    };
    assert.equal(secondTimeline.steps[0]?.status, "running");
    assert.doesNotMatch(JSON.stringify(record), /sk-secret-must-never-journal/u);
    assert.equal(
      record.events.some((event) => (event.type as string) === "timeline_step"),
      false,
    );
  } finally {
    await fs.rm(directory, { recursive: true, force: true });
  }
});
