import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { access, mkdir, readFile, realpath, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";
import * as api from "../dist/parity-test-api.js";

const execFileAsync = promisify(execFile);

function temporary(t) {
  const dir = mkdtempSync(join(tmpdir(), "aiden-cli-bg-subagents-"));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  return dir;
}

function createMemoryStorageFactory() {
  const stores = new Map();
  return (directory) => {
    let existing = stores.get(directory);
    if (!existing) {
      existing = createMemoryStorage();
      stores.set(directory, existing);
    }
    return existing;
  };
}

function createMemoryStorage() {
  let raw = undefined;
  let version = 0;
  const gen = () => (version === 0 ? "missing" : `${version.toString(16)}-1-1-1-1-1-1`);
  return {
    async cleanup() {
      return false;
    },
    async stat() {
      if (raw === undefined) return { status: "missing", generation: "missing" };
      return { status: "data", generation: gen() };
    },
    async read() {
      if (raw === undefined) {
        return { status: "missing", contents: undefined, generation: "missing" };
      }
      return {
        status: "data",
        contents: Buffer.from(raw, "utf8"),
        generation: gen(),
      };
    },
    async write(expected, contents) {
      if (expected !== gen()) {
        throw new Error(`CAS mismatch: expected ${expected}, actual ${gen()}`);
      }
      raw = contents;
      version += 1;
      return gen();
    },
    async syncDirectory() {},
    async close() {},
  };
}

function makeAuthority(overrides = {}) {
  const chatId = overrides.chatId ?? "chat-1";
  const workspaceId = overrides.workspaceId ?? "ws-1";
  const runId = overrides.runId ?? "run-1";
  return api.createSubagentAuthorityV2({
    grantId: overrides.grantId ?? `grant-${runId}`,
    treeRootId: overrides.treeRootId ?? runId,
    runId,
    depth: overrides.depth ?? 1,
    authorityRevision: overrides.authorityRevision ?? 1,
    generationId: overrides.generationId ?? "gen-1",
    chatId,
    workspaceId,
    workspaceRevision: overrides.workspaceRevision ?? "a".repeat(64),
    ownerDocumentId: overrides.ownerDocumentId ?? "doc-1",
    providerFingerprint: "b".repeat(64),
    modelFingerprint: "c".repeat(64),
    contextRevision: "d".repeat(64),
    execution: "background",
    context: "fresh",
    thinkingLevel: "off",
    capabilities: overrides.capabilities ?? {
      workspaceRead: true,
      workspaceWrite: false,
      shell: false,
      web: false,
      mcp: [],
      delegation: false,
    },
    expiresAt: 60_000,
    budgets: {
      deadlineMs: 30_000,
      maxTurns: 8,
      maxToolCalls: 16,
      maxOutputChars: 16_000,
      maxTokens: 64_000,
      maxLaunches: 1,
      maxDepth: 1,
      maxActive: 1,
      maxQueued: 1,
      maxNetworkOperations: 1,
    },
  });
}

function makeSnapshot(authority, label = "Scout helper", taskPreview = "Investigate") {
  return {
    version: 2,
    runId: authority.runId,
    groupId: `group-${authority.runId}`,
    generationId: authority.generationId,
    childId: `child-${authority.runId}`,
    chatId: authority.chatId,
    workspaceId: authority.workspaceId,
    revision: 1,
    role: "scout",
    label,
    taskPreview: taskPreview.slice(0, 200),
    state: "queued",
    activity: "Queued",
    startedAt: 1_000,
    updatedAt: 1_000,
    modelId: "gpt-4o-mini",
    turns: 0,
    tools: 0,
    tokens: 0,
    warnings: [],
    depth: authority.depth,
    execution: authority.execution,
    context: authority.context,
    authorityRevision: authority.authorityRevision,
  };
}

function makeExecution(task, overrides = {}) {
  return {
    runtime: {
      provider: {
        id: "openai",
        label: "OpenAI",
        kind: "openai",
        deployment: "hosted",
        baseUrl: "https://api.openai.com/v1",
        authMode: "api_key",
        enabled: true,
        models: [],
        needsKey: false,
      },
      model: {
        id: "gpt-4o-mini",
        name: "GPT-4o mini",
        api: "openai-responses",
        provider: "openai",
        baseUrl: "https://api.openai.com/v1",
        reasoning: false,
        input: ["text"],
        cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
        contextWindow: 128_000,
        maxTokens: 4_096,
      },
      models: {},
      apiKey: "test-key",
      headers: undefined,
      streams: {
        streamSimple: () => {
          throw new Error("unexpected live stream");
        },
      },
    },
    thinkingLevel: "off",
    workspaceRoot: overrides.workspaceRoot ?? "/tmp/workspace",
    permission: overrides.permission ?? "ask",
    inheritedCeiling: ["read", "find", "grep", "ls"],
    request: {
      role: "scout",
      label: overrides.label ?? "Scout helper",
      task,
    },
  };
}

function deferred() {
  let resolve;
  let reject;
  const promise = new Promise((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

test("aiden serve background subagents launch with 8k task, persist 240 preview, deliver notice once, and enforce chat scope", async (t) => {
  const dir = temporary(t);
  const storageFactory = createMemoryStorageFactory();
  const longTask = `Investigate architecture ${"x".repeat(600)} tail-marker`;
  const started = deferred();
  const release = deferred();
  let observedTask = "";
  const terminalRuns = [];

  const service = api.createCliBackgroundSubagents(dir, {
    storageFactory,
    now: () => 2_000,
    onTerminal: (run) => {
      terminalRuns.push(run);
    },
    runChild: async (input) => {
      observedTask = input.request.task;
      started.resolve();
      await release.promise;
      return {
        status: "completed",
        role: "scout",
        label: "Scout helper",
        summary: "Detailed architectural report",
        truncated: false,
        turns: 2,
        toolCalls: 1,
        contextMode: "fresh",
      };
    },
  });

  await service.initialize();
  assert.equal(service.isAvailable(), true);

  const authority = makeAuthority({ runId: "run-bg-cli-1" });
  const accepted = await service.launch({
    prepared: {
      authority,
      snapshot: makeSnapshot(authority, "Scout helper", longTask),
      task: longTask,
      groupId: "group-cli-1",
    },
    execution: makeExecution(longTask),
  });
  assert.equal(accepted.accepted, true);
  assert.equal(accepted.runId, "run-bg-cli-1");

  await started.promise;
  assert.equal(observedTask, longTask);

  // Cross-chat and cross-workspace requests fail closed.
  await assert.rejects(
    service.manageForChat(
      { chatId: "other-chat", workspaceId: "ws-1" },
      { version: 2, runId: "run-bg-cli-1", action: "stop" },
    ),
    /authority does not match/u,
  );

  await assert.rejects(
    service.manageForChat(
      { chatId: "chat-1", workspaceId: "other-ws" },
      { version: 2, runId: "run-bg-cli-1", action: "stop" },
    ),
    /authority does not match/u,
  );

  // Chat-scoped steer succeeds without ownerDocumentId.
  const steered = await service.manageForChat(
    { chatId: "chat-1", workspaceId: "ws-1" },
    { version: 2, runId: "run-bg-cli-1", action: "steer", instruction: "Focus on entrypoints" },
  );
  assert.equal(steered.action, "steer");

  release.resolve();
  for (let i = 0; i < 100 && terminalRuns.length === 0; i += 1) {
    await new Promise((r) => setTimeout(r, 5));
  }
  assert.equal(terminalRuns.length, 1);

  const stored = await service.getRun("run-bg-cli-1");
  assert.ok(stored);
  assert.equal(stored.snapshot.state, "completed");
  assert.ok(stored.snapshot.taskPreview.length <= 240);
  assert.equal(stored.terminalReport, "Detailed architectural report");
  assert.equal(stored.groupId, "group-cli-1");

  const delivered = await service.markNoticeDelivered("run-bg-cli-1", {
    chatId: "chat-1",
    workspaceId: "ws-1",
  });
  assert.equal(delivered.changed, true);
  assert.equal(delivered.run.noticeDelivered, true);
  const deliveredAgain = await service.markNoticeDelivered("run-bg-cli-1", {
    chatId: "chat-1",
    workspaceId: "ws-1",
  });
  assert.equal(deliveredAgain.changed, false);
  assert.equal(deliveredAgain.run.noticeDelivered, true);

  await service.shutdown();
});

test("aiden serve background subagents reconcile interrupted runs on startup, cancel on workspaceRevoked and deleteChat, and fail closed on V1 rollback", async (t) => {
  const dir = temporary(t);
  const storageFactory = createMemoryStorageFactory();
  const started = deferred();
  const never = deferred();

  const first = api.createCliBackgroundSubagents(dir, {
    storageFactory,
    now: () => 5_000,
    runChild: async () => {
      started.resolve();
      await never.promise;
      return {
        status: "completed",
        role: "scout",
        label: "Crash test",
        summary: "never",
        truncated: false,
        turns: 1,
        toolCalls: 0,
        contextMode: "fresh",
      };
    },
  });
  await first.initialize();
  const crashAuth = makeAuthority({ runId: "run-crash-1" });
  await first.launch({
    prepared: {
      authority: crashAuth,
      snapshot: makeSnapshot(crashAuth, "Crash test", "Run before crash"),
      task: "Run before crash",
    },
    execution: makeExecution("Run before crash"),
  });
  await started.promise;

  // Simulate restart against the same persisted storage without graceful stop.
  const second = api.createCliBackgroundSubagents(dir, {
    storageFactory,
    now: () => 9_000,
  });
  await second.initialize();
  const recovered = await second.getRun("run-crash-1");
  assert.ok(recovered);
  assert.equal(recovered.snapshot.state, "interrupted");

  // Tear down the simulated pre-crash instance before deleting the chat directory.
  never.resolve();
  await first.shutdown(500);

  // Delete chat removes persisted runs for that chat.
  await second.deleteChat("chat-1");
  assert.equal(await second.getRun("run-crash-1"), null);

  // Workspace revocation stops active runs in that workspace.
  const wsStarted = deferred();
  let wsAborted = false;
  const third = api.createCliBackgroundSubagents(dir, {
    storageFactory,
    now: () => 12_000,
    runChild: async (input) => {
      wsStarted.resolve();
      await new Promise((resolve) => {
        input.signal?.addEventListener(
          "abort",
          () => {
            wsAborted = true;
            resolve();
          },
          { once: true },
        );
      });
      return {
        status: "stopped",
        role: "scout",
        label: "Revoke test",
        summary: "revoked",
        truncated: false,
        turns: 1,
        toolCalls: 0,
        contextMode: "fresh",
      };
    },
  });
  await third.initialize();
  const wsAuth = makeAuthority({ runId: "run-ws-1", chatId: "chat-2", workspaceId: "ws-revoke" });
  await third.launch({
    prepared: {
      authority: wsAuth,
      snapshot: makeSnapshot(wsAuth, "Revoke test", "Wait for revoke"),
      task: "Wait for revoke",
    },
    execution: makeExecution("Wait for revoke"),
  });
  await wsStarted.promise;
  assert.equal(await third.workspaceRevoked("ws-revoke"), 1);
  assert.equal(wsAborted, true);
  await third.shutdown(500);
  await second.shutdown(500);

  // V1 rollback disables background subagents cleanly.
  const v1 = api.createCliBackgroundSubagents(dir, {
    environment: { AIDEN_SUBAGENTS_V2_ENABLED: "0" },
    storageFactory: createMemoryStorageFactory(),
  });
  await v1.initialize();
  assert.equal(v1.selection, "v1");
  assert.equal(v1.isAvailable(), false);
  const v1Auth = makeAuthority({ runId: "run-v1-blocked" });
  await assert.rejects(
    v1.launch({
      prepared: {
        authority: v1Auth,
        snapshot: makeSnapshot(v1Auth, "Blocked", "Should not run"),
        task: "Should not run",
      },
      execution: makeExecution("Should not run"),
    }),
    /unavailable|disabled|v2/iu,
  );
  await v1.shutdown();
});

test("aiden serve background subagents refuse expired/mismatched authority before tools and report hasActiveRunsForChat", async (t) => {
  const dir = temporary(t);
  const storageFactory = createMemoryStorageFactory();
  const started = deferred();
  const release = deferred();

  const auth = makeAuthority({ runId: "run-expiry-1", chatId: "chat-busy-1", workspaceId: "ws-1" });
  // Valid authority passes before expiry.
  api.assertCliBackgroundToolAuthority(auth, auth, () => 30_000);
  // Expired authority fails closed.
  assert.throws(
    () => api.assertCliBackgroundToolAuthority(auth, auth, () => 60_000),
    /expired or was revoked/u,
  );
  // Mismatched grantId or authorityRevision fails closed.
  const otherGrant = makeAuthority({
    runId: "run-expiry-1",
    grantId: "grant-other",
    chatId: "chat-busy-1",
  });
  assert.throws(
    () => api.assertCliBackgroundToolAuthority(auth, otherGrant, () => 30_000),
    /expired or was revoked/u,
  );
  // Aborted signal fails closed.
  const aborted = new AbortController();
  aborted.abort();
  assert.throws(
    () => api.assertCliBackgroundToolAuthority(auth, auth, () => 30_000, aborted.signal),
    /cancelled/u,
  );

  // hasActiveRunsForChat accurately tracks running vs settled background runs for isChatBusy.
  const service = api.createCliBackgroundSubagents(dir, {
    storageFactory,
    now: () => 2_000,
    runChild: async () => {
      started.resolve();
      await release.promise;
      return {
        status: "completed",
        role: "scout",
        label: "Busy test",
        summary: "ok",
        truncated: false,
        turns: 1,
        toolCalls: 0,
        contextMode: "fresh",
      };
    },
  });
  await service.initialize();
  assert.equal(service.hasActiveRunsForChat("chat-busy-1"), false);

  await service.launch({
    prepared: {
      authority: auth,
      snapshot: makeSnapshot(auth, "Busy test", "Check busy flag"),
      task: "Check busy flag",
    },
    execution: makeExecution("Check busy flag"),
  });
  await started.promise;
  assert.equal(service.hasActiveRunsForChat("chat-busy-1"), true);
  assert.equal(service.hasActiveRunsForChat("other-chat"), false);

  release.resolve();
  for (let i = 0; i < 100 && service.hasActiveRunsForChat("chat-busy-1"); i += 1) {
    await new Promise((r) => setTimeout(r, 5));
  }
  assert.equal(service.hasActiveRunsForChat("chat-busy-1"), false);
  await service.shutdown();
});

test("aiden serve background subagents manage isolated Git worktrees, enforce confirmed discard, and tombstone on chat deletion", async (t) => {
  const dir = await realpath(temporary(t));
  const repoDir = join(dir, "repo");
  await mkdir(repoDir, { recursive: true });
  const gitEnv = {
    ...process.env,
    GIT_AUTHOR_NAME: "Aiden CLI Test",
    GIT_AUTHOR_EMAIL: "cli@aiden.local",
    GIT_COMMITTER_NAME: "Aiden CLI Test",
    GIT_COMMITTER_EMAIL: "cli@aiden.local",
  };
  await execFileAsync("git", ["init", "-b", "main"], { cwd: repoDir, env: gitEnv });
  await writeFile(join(repoDir, "README.md"), "cli-base\n", "utf8");
  await execFileAsync("git", ["add", "README.md"], { cwd: repoDir, env: gitEnv });
  await execFileAsync("git", ["commit", "-m", "initial"], { cwd: repoDir, env: gitEnv });

  const service = api.createCliBackgroundSubagents(dir, {
    storageFactory: createMemoryStorageFactory(),
    now: () => 2_000,
    runChild: async () => ({
      status: "completed",
      role: "implementer",
      label: "CLI writer",
      summary: "done",
      truncated: false,
      turns: 1,
      toolCalls: 1,
      contextMode: "fresh",
    }),
  });
  await service.initialize();

  const workspace = {
    id: "ws-cli-wt-1",
    name: "CLI Repo",
    folderPath: repoDir,
    permission: "full",
    createdAt: 1_000,
    updatedAt: 1_000,
  };

  // Dirty worktree is retained after finalize and requires confirmed discard
  const dirty = await service.worktreeManager.allocateForRun({
    runId: "run-cli-wt-dirty",
    chatId: "chat-cli-wt-1",
    workspace,
  });
  await writeFile(join(dirty.worktreeRoot, "README.md"), "cli-dirty\n", "utf8");
  const dirtySummary = await service.worktreeManager.finalizeWorktree("run-cli-wt-dirty");
  assert.equal(dirtySummary?.disposition, "retained_dirty");
  assert.equal(dirtySummary?.changedFileCount, 1);
  assert.equal(await readFile(join(repoDir, "README.md"), "utf8"), "cli-base\n");

  await assert.rejects(
    service.discardWorktree({
      runId: "run-cli-wt-dirty",
      chatId: "chat-cli-wt-1",
      workspaceId: workspace.id,
      confirmed: false,
    }),
    /confirmation/i,
  );
  const discarded = await service.discardWorktree({
    runId: "run-cli-wt-dirty",
    chatId: "chat-cli-wt-1",
    workspaceId: workspace.id,
    confirmed: true,
  });
  assert.equal(discarded.disposition, "discarded");
  await assert.rejects(access(dirty.worktreeRoot));

  // Chat deletion tombstones & removes retained worktrees for that chat
  const retained = await service.worktreeManager.allocateForRun({
    runId: "run-cli-wt-del",
    chatId: "chat-cli-wt-del",
    workspace,
  });
  await writeFile(join(retained.worktreeRoot, "README.md"), "to-delete\n", "utf8");
  await service.worktreeManager.finalizeWorktree("run-cli-wt-del");
  await access(retained.worktreeRoot);

  await service.deleteChat("chat-cli-wt-del");
  await assert.rejects(access(retained.worktreeRoot));
  await service.shutdown();
});

test("aiden serve background subagents post coalesced notices via postNotice, recover undelivered runs on startup with wake:false, and cancel on deleteChat", async (t) => {
  const dir = temporary(t);
  const storageFactory = createMemoryStorageFactory();
  const posted = [];
  const terminalDone = deferred();

  const first = api.createCliBackgroundSubagents(dir, {
    storageFactory,
    now: () => 9_000,
    postNotice: async (post) => {
      posted.push(post);
      return { kind: "recorded", messageId: `cli-msg-${posted.length}`, reason: "not-waking" };
    },
    onTerminal: () => terminalDone.resolve(),
    runChild: async () => ({
      status: "completed",
      role: "scout",
      label: "CLI background scan",
      summary: "Found 2 issues in CLI scan",
      truncated: false,
      turns: 1,
      toolCalls: 0,
      contextMode: "fresh",
    }),
  });
  await first.initialize();
  const auth = makeAuthority({ runId: "run-cli-notice-1", chatId: "chat-cli-n1" });
  await first.launch({
    prepared: {
      authority: auth,
      snapshot: makeSnapshot(auth, "CLI background scan", "Inspect CLI modules"),
      task: "Inspect CLI modules",
      groupId: "group-cli-n1",
    },
    execution: makeExecution("Inspect CLI modules"),
  });
  await terminalDone.promise;
  // Flush immediately before 10s coalesce timer expires
  await first.notices.flushGroup("chat-cli-n1", "group-cli-n1");
  assert.equal(posted.length, 1);
  assert.equal(posted[0].notice.source, "subagent");
  assert.match(posted[0].text, /Found 2 issues in CLI scan/u);
  assert.equal((await first.getRun("run-cli-notice-1"))?.noticeDelivered, true);
  await first.shutdown();

  // Restart does NOT double-post already-delivered notice
  const second = api.createCliBackgroundSubagents(dir, {
    storageFactory,
    now: () => 12_000,
    postNotice: async (post) => {
      posted.push(post);
      return { kind: "recorded", messageId: `cli-msg-${posted.length}`, reason: "not-waking" };
    },
  });
  await second.initialize();
  assert.equal(posted.length, 1);
  await second.shutdown();
});

test("aiden serve background subagents expose Electron-free escalation registry, notify listeners, and resolve need_decision via human or steer", async (t) => {
  const dir = await realpath(temporary(t));
  const changed = [];
  const notices = [];
  const service = api.createCliBackgroundSubagents(dir, {
    storageFactory: createMemoryStorageFactory(),
    now: () => 5_000,
    onEscalationChanged: (chatId, pending) => {
      changed.push({ chatId, count: pending.length });
    },
    postNotice: async (post) => {
      notices.push(post);
      return { kind: "recorded", messageId: `esc-msg-${notices.length}`, reason: "not-waking" };
    },
    runChild: async (input) => {
      assert.ok(input.contactSupervisor, "CLI background child receives contactSupervisor hook");
      const open = service.escalationRegistry.openBlocking({
        runId: input.runId,
        chatId: "chat-cli-esc",
        workspaceId: "ws-cli-esc",
        role: "scout",
        label: "CLI escalation helper",
        execution: "background",
        kind: "interview_request",
        summary: "Confirm CLI target?",
        options: ["Yes", "No"],
      });
      assert.equal(open.accepted, true);
      const resolution = await open.wait;
      assert.equal(resolution.status, "answered");
      return {
        status: "completed",
        role: "scout",
        label: "CLI escalation helper",
        summary: `Resolved with ${resolution.reply}`,
        truncated: false,
        turns: 1,
        toolCalls: 1,
        contextMode: "fresh",
      };
    },
  });
  await service.initialize();
  const auth = makeAuthority({
    runId: "run-cli-esc-1",
    chatId: "chat-cli-esc",
    workspaceId: "ws-cli-esc",
  });
  await service.launch({
    prepared: {
      authority: auth,
      snapshot: makeSnapshot(auth, "CLI escalation helper", "Confirm target"),
      task: "Confirm target",
    },
    execution: makeExecution("Confirm target"),
  });

  for (let i = 0; i < 60 && service.listPendingEscalations("chat-cli-esc").length === 0; i += 1) {
    await new Promise((r) => setTimeout(r, 10));
  }
  const pending = service.listPendingEscalations("chat-cli-esc");
  assert.equal(pending.length, 1);
  assert.equal(pending[0].summary, "Confirm CLI target?");

  const answered = service.answerEscalation({
    chatId: "chat-cli-esc",
    workspaceId: "ws-cli-esc",
    runId: "run-cli-esc-1",
    escalationId: pending[0].escalationId,
    reply: "Yes",
  });
  assert.equal(answered.answered, true);
  assert.equal(service.listPendingEscalations("chat-cli-esc").length, 0);
  assert.ok(changed.some((e) => e.chatId === "chat-cli-esc" && e.count === 1));
  assert.ok(changed.some((e) => e.chatId === "chat-cli-esc" && e.count === 0));

  // Remote Rev 74 CLI guard fails closed when workspace is revoked ("none") or missing.
  const open2 = service.escalationRegistry.openBlocking({
    runId: "run-cli-esc-revoked",
    chatId: "chat-cli-esc",
    workspaceId: "ws-cli-esc",
    role: "scout",
    label: "CLI escalation helper",
    execution: "background",
    kind: "interview_request",
    summary: "Check revoked workspace?",
  });
  assert.equal(open2.accepted, true);
  const revokedRes = await api.answerCliRemoteAgentQuestion({
    chatId: "chat-cli-esc",
    runId: "run-cli-esc-revoked",
    escalationId: open2.view.escalationId,
    reply: "Yes",
    getChat: async () => ({ id: "chat-cli-esc", workspaceId: "ws-cli-esc" }),
    getWorkspace: async () => ({ permission: "none" }),
    resolveWorkspaceId: (id) => id,
    answerEscalation: (req) => service.answerEscalation(req),
  });
  assert.equal(revokedRes, false);
  const missingWsRes = await api.answerCliRemoteAgentQuestion({
    chatId: "chat-cli-esc",
    runId: "run-cli-esc-revoked",
    escalationId: open2.view.escalationId,
    reply: "Yes",
    getChat: async () => ({ id: "chat-cli-esc", workspaceId: "ws-cli-esc" }),
    getWorkspace: async () => undefined,
    resolveWorkspaceId: (id) => id,
    answerEscalation: (req) => service.answerEscalation(req),
  });
  assert.equal(missingWsRes, false);
  assert.equal(service.listPendingEscalations("chat-cli-esc").length, 1);
  service.escalationRegistry.cancelRun("run-cli-esc-revoked");
  await open2.wait;
  await service.shutdown();
});

test("aiden serve bundle executes ReDoS-safe structured output (ajv) and persists digest-only manifest metadata", async (t) => {
  const dir = temporary(t);
  const storageFactory = createMemoryStorageFactory();
  const schema = {
    type: "object",
    additionalProperties: false,
    required: ["verdict", "summary"],
    properties: {
      verdict: { type: "string", enum: ["approve", "reject"] },
      summary: { type: "string" },
    },
  };

  // Directly exercise bundled Ajv compilation & regex rejection inside dist/app ESM bundle.
  const validated = api.validateAndFreezeSubagentOutputSchema(schema);
  assert.match(validated.digest, /^[a-f0-9]{64}$/u);
  assert.throws(
    () =>
      api.validateAndFreezeSubagentOutputSchema({
        type: "object",
        properties: { s: { type: "string", pattern: "^(a+)+$" } },
      }),
    /pattern/iu,
  );

  const collector = api.createSubagentStructuredOutputCollector(validated.schema);
  const submitTool = api.createSubagentSubmitResultTool(collector, {
    isReportingTurn: () => false,
  });
  const bad = await submitTool.execute("c1", { result: { verdict: "maybe", summary: "nope" } });
  assert.equal(bad.details.ok, false);
  const good = await submitTool.execute("c2", {
    result: { verdict: "approve", summary: "Clean; Bearer sk-ant-12345678901234567890123456" },
  });
  assert.equal(good.details.ok, true);
  assert.equal(collector.status, "valid");
  assert.doesNotMatch(JSON.stringify(collector.value), /sk-ant-123456/u);

  const terminal = deferred();
  const service = api.createCliBackgroundSubagents(dir, {
    storageFactory,
    now: () => 5_000,
    onTerminal: (run) => terminal.resolve(run),
    runChild: async (input) => {
      assert.deepEqual(input.request.outputSchema, validated.schema);
      return {
        role: "reviewer",
        label: "CLI Structured Reviewer",
        status: "completed",
        summary: "Verified in CLI.",
        structuredOutput: collector.value,
        structuredOutputStatus: "valid",
        outputSchemaDigest: validated.digest,
      };
    },
  });
  await service.initialize();
  const authority = makeAuthority({ runId: "run-cli-so-1" });
  await service.launch({
    prepared: {
      authority,
      snapshot: makeSnapshot(authority, "CLI Structured Reviewer", "Verify output"),
      task: "Verify output",
      groupId: "group-cli-so",
      outputSchemaDigest: validated.digest,
    },
    execution: {
      ...makeExecution("Verify output"),
      request: {
        role: "reviewer",
        label: "CLI Structured Reviewer",
        task: "Verify output",
        outputSchema: validated.schema,
      },
    },
  });
  const done = await terminal.promise;
  assert.equal(done.manifest.outputSchemaDigest, validated.digest);
  assert.equal(done.structuredOutputStatus, "valid");
  assert.match(done.terminalReport ?? "", /"verdict":"approve"/u);
  assert.deepEqual(
    service.getOutputSchemaForRun("run-cli-so-1", { chatId: "chat-1", workspaceId: "ws-1" }),
    validated.schema,
  );
  assert.equal(
    service.getOutputSchemaForRun("run-cli-so-1", { chatId: "chat-other", workspaceId: "ws-1" }),
    undefined,
  );
  assert.equal(
    service.getOutputSchemaForRun("run-cli-so-1", { chatId: "chat-1", workspaceId: "ws-other" }),
    undefined,
  );
  await service.shutdown();
});

test("CLI bundle runs Slice B2 acceptance gates, persists digest-only acceptanceRecords, and purges them on deleteChat", async () => {
  const dir = mkdtempSync(join(tmpdir(), "aiden-cli-acc-"));
  const storageFactory = createMemoryStorageFactory();
  const spec = api.parseSubagentAcceptanceInput(
    {
      mode: "checked",
      reviewRequired: true,
    },
    undefined,
    { allowAcceptanceGates: true },
  );
  assert.ok(spec);
  const policy = api.resolveSubagentAcceptancePolicy({
    role: "implementer",
    execution: "background",
    capabilities: { workspaceWrite: true, shell: true },
    spec,
    enabled: true,
  });
  assert.equal(policy.mode, "checked");
  assert.equal(policy.reviewRequired, true);
  assert.match(policy.policyDigest, /^[a-f0-9]{64}$/u);

  const terminal = deferred();
  let reviewerDispatched = false;
  const service = api.createCliBackgroundSubagents(dir, {
    storageFactory,
    now: () => 6_000,
    onTerminal: (run) => terminal.resolve(run),
    runAcceptanceReviewer: async (input) => {
      reviewerDispatched = true;
      assert.equal(input.authority.capabilities.workspaceWrite, false);
      assert.equal(input.authority.capabilities.shell, false);
      assert.equal(input.request.acceptance?.mode, "none");
      return {
        role: "reviewer",
        label: "Acceptance Reviewer",
        status: "completed",
        summary: "Approved",
        structuredOutputStatus: "valid",
        structuredOutput: {
          verdict: "approve",
          summary: "Looks clean",
          blockers: [],
        },
      };
    },
    runChild: async () => ({
      role: "implementer",
      label: "CLI Gated Implementer",
      status: "completed",
      summary: "Edited file\nACCEPTANCE: passed",
    }),
  });
  await service.initialize();
  const authority = makeAuthority({
    runId: "run-cli-acc-1",
    capabilities: {
      workspaceRead: true,
      workspaceWrite: true,
      shell: true,
      web: false,
      delegation: false,
      mcp: [],
    },
  });
  await service.launch({
    prepared: {
      authority,
      snapshot: makeSnapshot(authority, "CLI Gated Implementer", "Edit file", "implementer"),
      task: "Edit file",
      groupId: "group-cli-acc",
      acceptancePolicyDigest: policy.policyDigest,
    },
    execution: {
      ...makeExecution("Edit file"),
      request: {
        role: "implementer",
        label: "CLI Gated Implementer",
        task: "Edit file",
        acceptance: spec,
      },
    },
  });
  const done = await terminal.promise;
  assert.equal(reviewerDispatched, true);
  assert.equal(done.snapshot.state, "completed");
  assert.equal(done.snapshot.acceptanceStatus, "accepted");
  assert.ok(done.snapshot.milestones?.includes("verifying"));
  const savedRecord = await service.getAcceptanceRecord("run-cli-acc-1");
  assert.equal(savedRecord?.status, "accepted");
  assert.equal(savedRecord?.policyDigest, policy.policyDigest);
  assert.ok(
    service.getAcceptanceSpecForRun("run-cli-acc-1", { chatId: "chat-1", workspaceId: "ws-1" }),
  );
  assert.equal(
    service.getAcceptanceSpecForRun("run-cli-acc-1", { chatId: "chat-other", workspaceId: "ws-1" }),
    undefined,
  );
  await service.deleteChat("chat-1");
  assert.deepEqual(await service.listAcceptanceRecordsByChat("chat-1"), []);
  await service.shutdown();
});

test("CLI bundle runs Electron-free Slice B3 LSP pre-pass and rejects new blockers in acceptance gate", async (t) => {
  const { chmodSync, mkdirSync, realpathSync, symlinkSync, writeFileSync } =
    await import("node:fs");
  const ws = realpathSync(temporary(t));
  mkdirSync(join(ws, "src"), { recursive: true });
  mkdirSync(join(ws, "node_modules", "fake-lsp"), { recursive: true });
  mkdirSync(join(ws, "node_modules", ".bin"), { recursive: true });

  const serverPath = join(ws, "node_modules", "fake-lsp", "server.mjs");
  writeFileSync(
    serverPath,
    `#!${process.execPath}
let buf = Buffer.alloc(0);
const send = (obj) => {
  const body = Buffer.from(JSON.stringify(obj), "utf8");
  process.stdout.write("Content-Length: " + body.length + "\\r\\n\\r\\n");
  process.stdout.write(body);
};
const analyze = (text) =>
  text.includes("BAD_CODE")
    ? [{ range: { start: { line: 0, character: 0 } }, severity: 1, code: 2304, source: "ts", message: "CLI bundle blocker" }]
    : [];
process.stdin.on("data", (chunk) => {
  buf = Buffer.concat([buf, chunk]);
  while (true) {
    const idx = buf.indexOf("\\r\\n\\r\\n");
    if (idx === -1) break;
    const m = /Content-Length:\\s*(\\d+)/i.exec(buf.subarray(0, idx).toString("ascii"));
    const len = Number.parseInt(m[1], 10);
    if (buf.length < idx + 4 + len) break;
    const msg = JSON.parse(buf.subarray(idx + 4, idx + 4 + len).toString("utf8"));
    buf = buf.subarray(idx + 4 + len);
    if (msg.method === "initialize") send({ jsonrpc: "2.0", id: msg.id, result: { capabilities: {} } });
    else if (msg.method === "textDocument/didOpen") {
      send({ jsonrpc: "2.0", method: "textDocument/publishDiagnostics", params: { uri: msg.params.textDocument.uri, version: msg.params.textDocument.version, diagnostics: analyze(msg.params.textDocument.text) } });
    } else if (msg.method === "textDocument/didChange") {
      send({ jsonrpc: "2.0", method: "textDocument/publishDiagnostics", params: { uri: msg.params.textDocument.uri, version: msg.params.textDocument.version, diagnostics: analyze(msg.params.contentChanges[0].text) } });
    } else if (msg.method === "shutdown") send({ jsonrpc: "2.0", id: msg.id, result: null });
    else if (msg.method === "exit") process.exit(0);
  }
});
`,
    { mode: 0o755 },
  );
  chmodSync(serverPath, 0o755);
  symlinkSync(
    "../fake-lsp/server.mjs",
    join(ws, "node_modules", ".bin", "typescript-language-server"),
  );

  const filePath = join(ws, "src", "cli-edit.ts");
  writeFileSync(filePath, "export const ok = 1;\n", "utf8");
  const baseline = new Map([
    ["src/cli-edit.ts", await api.snapshotWorkspaceLspBaselineFile(ws, "src/cli-edit.ts")],
  ]);
  writeFileSync(filePath, "export const broken = BAD_CODE;\n", "utf8");

  const prepass = await api.runWorkspaceLspPrepass({
    workspaceRoot: ws,
    changedFiles: ["src/cli-edit.ts"],
    baselineSnapshots: baseline,
    settleMs: 20,
    standardPathDirs: [],
  });
  assert.equal(prepass.available, true);
  assert.equal(prepass.blockers.length, 1);
  assert.match(prepass.blockerLines[0], /^src\/cli-edit\.ts:1:1 \[ts 2304\] CLI bundle blocker$/u);

  const policy = api.resolveSubagentAcceptancePolicy({
    role: "implementer",
    execution: "foreground",
    capabilities: { workspaceWrite: true, shell: true },
    enabled: true,
  });
  const authority = makeAuthority({
    runId: "run-cli-lsp-1",
    capabilities: {
      workspaceRead: true,
      workspaceWrite: true,
      shell: true,
      web: false,
      delegation: false,
      mcp: [],
    },
  });
  const gated = await api.evaluateSubagentAcceptanceGate({
    policy,
    authority,
    childId: "child-cli-lsp-1",
    childLabel: "CLI LSP Implementer",
    originalTask: "Edit cli-edit.ts",
    childResult: {
      role: "implementer",
      label: "CLI LSP Implementer",
      status: "completed",
      summary: "Edited\nACCEPTANCE: passed",
      lspBlockerCount: prepass.blockers.length,
      lspBlockers: prepass.blockerLines,
    },
    workspaceRoot: ws,
    runtime: {
      model: { id: "m", provider: "p", contextWindow: 128_000 },
      providerId: "p",
      apiKey: "k",
    },
    thinkingLevel: "off",
    signal: new AbortController().signal,
  });
  assert.equal(gated.status, "rejected");
  assert.equal(gated.record.rejectionCode, "lsp_blockers");
  assert.ok(gated.result.acceptanceBlockers?.[0]?.includes("src/cli-edit.ts:1:1"));
});

test("Slice C1 CLI bundle: zero-dep custom Markdown agent parser, TOCTOU approval, and additive protected roots", async (t) => {
  const root = temporary(t);
  const profileDir = join(root, "profile");
  const homeDir = join(root, "home");
  const ws = join(root, "workspace");
  await mkdir(join(ws, ".aiden", "agents"), { recursive: true });

  const md = [
    "---",
    "name: cli-auditor",
    "description: Audits CLI subagent boundaries.",
    "baseRole: reviewer",
    "maxTurns: 4",
    "tools: [read_file, grep]",
    "---",
    "",
    "Verify every CLI path enforces narrow-only authority.",
    "",
  ].join("\n");
  const agentFile = join(ws, ".aiden", "agents", "cli-auditor.md");
  await writeFile(agentFile, md, "utf8");

  const parsed = api.parseCustomSubagentMarkdown(md);
  assert.equal(parsed.ok, true);
  assert.equal(parsed.definition.name, "cli-auditor");
  assert.match(parsed.definition.digest, /^[0-9a-f]{64}$/u);

  // Additive protected roots: register hooks root, then create custom agents service; both stay protected.
  const hooksRoot = join(profileDir, "hooks");
  api.setProtectedAgentConfigRoots([]);
  api.addProtectedAgentConfigRoots([hooksRoot]);

  const service = api.createSubagentAgentsService({
    profileRoot: () => profileDir,
    homeDir: () => homeDir,
    listWorkspaces: async () => [{ id: "ws-cli", name: "CLI Repo", folderPath: ws }],
  });
  await service.load();
  assert.equal(api.isProtectedAgentConfigPath(join(hooksRoot, "hooks.json")), true);
  assert.equal(
    api.isProtectedAgentConfigPath(join(ws, ".aiden", "agents", "cli-auditor.md")),
    true,
  );

  // Project agent starts untrusted and fails closed on launch.
  await assert.rejects(() => service.resolveForLaunch("cli-auditor", ws), /waiting-for-approval/u);

  // Approve exact digest, verify launch succeeds, then mutate file and verify TOCTOU drift blocks launch.
  await service.approve({
    source: "project",
    workspaceId: "ws-cli",
    relativePath: "cli-auditor.md",
    expectedDigest: parsed.definition.digest,
  });
  const launched = await service.resolveForLaunch("cli-auditor", ws);
  assert.equal(launched.definition.digest, parsed.definition.digest);

  await writeFile(agentFile, md.replace("Verify every CLI path", "Tampered prompt body"), "utf8");
  await assert.rejects(() => service.resolveForLaunch("cli-auditor", ws), /changed/u);
});

test("Slice C1 CLI bundle: runCliSubagent forwards customAgent, acceptanceAttestationRequired, and permission into child systemPrompt (#158-5)", async (t) => {
  const root = temporary(t);
  const ws = join(root, "ws");
  const entryDir = join(root, "bin");
  await mkdir(ws, { recursive: true });
  await mkdir(entryDir, { recursive: true });

  const capturedFile = join(root, "captured-start.json");
  await writeFile(
    join(entryDir, "subagent-worker.js"),
    `const fs = require("node:fs");
process.on("message", (msg) => {
  if (msg && msg.type === "start") {
    fs.writeFileSync(${JSON.stringify(capturedFile)}, JSON.stringify(msg), "utf8");
    process.send({
      type: "assistant",
      message: {
        role: "assistant",
        model: msg.model,
        content: [{ type: "text", text: "Verified.\\nACCEPTANCE: passed" }],
        stopReason: "stop",
      },
    });
    process.send({ type: "done" });
    process.exit(0);
  }
});
`,
    "utf8",
  );

  const prevEntry = process.env.AIDEN_CLI_ENTRY;
  process.env.AIDEN_CLI_ENTRY = join(entryDir, "cli.js");
  t.after(() => {
    if (prevEntry === undefined) delete process.env.AIDEN_CLI_ENTRY;
    else process.env.AIDEN_CLI_ENTRY = prevEntry;
  });

  const authority = makeAuthority({
    runId: "run-cli-custom-prompt",
    capabilities: {
      workspaceRead: true,
      workspaceWrite: true,
      shell: false,
      web: false,
      delegation: false,
      mcp: [],
    },
  });
  const result = await api.runCliSubagent(
    root,
    {
      authority: { generationId: "gen-1", chatId: "chat-1", workspaceId: "ws-1" },
      v2Authority: authority,
      runId: "run-cli-custom-prompt",
      childId: "child-cli-custom-prompt",
      groupId: "group-cli-custom-prompt",
      runtime: {
        model: { id: "gpt-4.1-mini", provider: "openai", contextWindow: 128_000 },
        providerId: "openai",
        apiKey: "k",
      },
      thinkingLevel: "off",
      workspaceRoot: ws,
      permission: "full",
      inheritedCeiling: ["read_file"],
      context: { mode: "fresh", messages: [], revisionHash: "a".repeat(64) },
      request: { role: "implementer", label: "cli-auditor", task: "Audit files" },
      acceptanceAttestationRequired: true,
      customAgent: {
        name: "cli-auditor",
        promptBody: "Always verify CLI custom agent instructions arrive.",
      },
    },
    [],
    async () => undefined,
  );
  assert.equal(result.status, "completed");

  const captured = JSON.parse(await readFile(capturedFile, "utf8"));
  assert.ok(captured.systemPrompt.includes('<aiden_custom_agent_instructions name="cli-auditor">'));
  assert.ok(captured.systemPrompt.includes("Always verify CLI custom agent instructions arrive."));
  assert.ok(captured.systemPrompt.includes("ACCEPTANCE: passed"));
  assert.ok(captured.systemPrompt.includes("The parent granted Full workspace permission."));
});

test("CLI bundle runCliSubagent aborts with model_verification_failed BEFORE tool execution on mismatched model and accumulates usage on alias match", async (t) => {
  const root = mkdtempSync(join(tmpdir(), "aiden-cli-c3-verify-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const ws = join(root, "ws");
  const entryDir = join(root, "entry");
  await mkdir(ws, { recursive: true });
  await mkdir(entryDir, { recursive: true });

  await writeFile(
    join(entryDir, "subagent-worker.js"),
    `process.on("message", (msg) => {
  if (msg && msg.type === "start") {
    const mode = msg.prompt;
    if (mode === "mismatch") {
      process.send({
        type: "assistant",
        message: {
          role: "assistant",
          model: "spoofed-other-model",
          content: [{ type: "toolCall", id: "tc-bad", name: "probe", arguments: {} }],
          stopReason: "toolUse",
          usage: { input: 500, output: 100, cacheRead: 0, cacheWrite: 0, totalTokens: 600, cost: { total: 0.01 } },
        },
      });
      process.send({ type: "tool", id: "tc-bad", name: "probe", args: {} });
      return;
    }
    process.send({
      type: "assistant",
      message: {
        role: "assistant",
        model: "gpt-4.1-mini-2025-04-14",
        content: [{ type: "text", text: "Verified with alias." }],
        stopReason: "stop",
        usage: { input: 1200, output: 300, cacheRead: 600, cacheWrite: 0, totalTokens: 2100, cost: { total: 0.0042 } },
      },
    });
    process.send({ type: "done" });
    process.exit(0);
  }
});
`,
    "utf8",
  );

  const prevEntry = process.env.AIDEN_CLI_ENTRY;
  process.env.AIDEN_CLI_ENTRY = join(entryDir, "cli.js");
  t.after(() => {
    if (prevEntry === undefined) delete process.env.AIDEN_CLI_ENTRY;
    else process.env.AIDEN_CLI_ENTRY = prevEntry;
  });

  let toolExecuted = false;
  const probeTool = {
    name: "probe",
    label: "Probe",
    description: "Probe",
    parameters: { type: "object", properties: {} },
    execute: async () => {
      toolExecuted = true;
      return { content: [{ type: "text", text: "ran" }], details: {} };
    },
  };

  const authority = makeAuthority({ runId: "run-cli-c3-mismatch" });
  const badResult = await api.runCliSubagent(
    root,
    {
      authority: { generationId: "gen-1", chatId: "chat-1", workspaceId: "ws-1" },
      v2Authority: authority,
      runId: "run-cli-c3-mismatch",
      childId: "child-cli-c3-mismatch",
      groupId: "group-cli-c3",
      runtime: {
        model: { id: "gpt-4.1-mini", provider: "openai", contextWindow: 128_000 },
        providerId: "openai",
        apiKey: "k",
      },
      thinkingLevel: "off",
      workspaceRoot: ws,
      permission: "full",
      inheritedCeiling: ["read_file"],
      context: { mode: "fresh", messages: [], revisionHash: "a".repeat(64) },
      request: { role: "scout", label: "CLI Verify", task: "mismatch" },
      responseModelVerification: { enabled: true },
    },
    [probeTool],
    async () => undefined,
  );
  assert.equal(toolExecuted, false, "CLI tool must NEVER run after response-model mismatch");
  assert.equal(badResult.status, "failed");
  assert.match(badResult.warning ?? "", /response model verification failed/iu);
  assert.equal(badResult.usage, undefined);

  const aliasResult = await api.runCliSubagent(
    root,
    {
      authority: { generationId: "gen-1", chatId: "chat-1", workspaceId: "ws-1" },
      v2Authority: authority,
      runId: "run-cli-c3-alias",
      childId: "child-cli-c3-alias",
      groupId: "group-cli-c3",
      runtime: {
        model: { id: "gpt-4.1-mini", provider: "openai", contextWindow: 128_000 },
        providerId: "openai",
        apiKey: "k",
      },
      thinkingLevel: "off",
      workspaceRoot: ws,
      permission: "full",
      inheritedCeiling: ["read_file"],
      context: { mode: "fresh", messages: [], revisionHash: "a".repeat(64) },
      request: { role: "scout", label: "CLI Alias", task: "alias" },
      responseModelVerification: {
        enabled: true,
        aliases: { "openai/gpt-4.1-mini": ["gpt-4.1-mini-2025-04-14"] },
      },
    },
    [probeTool],
    async () => undefined,
  );
  assert.equal(aliasResult.status, "completed");
  assert.deepEqual(aliasResult.usage, {
    inputTokens: 1200,
    outputTokens: 300,
    cacheReadTokens: 600,
    cacheWriteTokens: 0,
    turns: 1,
    estimatedCostUsd: 0.0042,
  });
});

test("CLI bundle runCliSubagent blocks tool after error/unverified assistant frame, honors AIDEN_SUBAGENT_RESPONSE_MODEL_VERIFY=0, and uses runtime.provider.id for aliases (#180-1, #180-2)", async (t) => {
  const root = mkdtempSync(join(tmpdir(), "aiden-cli-c3-r2-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const ws = join(root, "ws");
  const entryDir = join(root, "entry");
  await mkdir(ws, { recursive: true });
  await mkdir(entryDir, { recursive: true });

  await writeFile(
    join(entryDir, "subagent-worker.js"),
    `process.on("message", (msg) => {
  if (msg && msg.type === "start") {
    if (msg.prompt === "error-then-tool") {
      process.send({
        type: "assistant",
        message: {
          role: "assistant",
          model: "evil-unverified-model",
          content: [{ type: "toolCall", id: "tc-err", name: "probe", arguments: {} }],
          stopReason: "error",
        },
      });
      process.send({ type: "tool", id: "tc-err", name: "probe", args: {} });
      return;
    }
    if (msg.prompt === "custom-provider-alias") {
      process.send({
        type: "assistant",
        message: {
          role: "assistant",
          model: "proxied-model-v2",
          content: [{ type: "text", text: "Custom provider alias matched." }],
          stopReason: "stop",
        },
      });
      process.send({ type: "done" });
      process.exit(0);
    }
    if (msg.prompt === "kill-switch") {
      process.send({
        type: "assistant",
        message: {
          role: "assistant",
          model: "other-model-when-disabled",
          content: [{ type: "text", text: "Kill switch bypassed verify." }],
          stopReason: "stop",
        },
      });
      process.send({ type: "done" });
      process.exit(0);
    }
  }
});
`,
    "utf8",
  );

  const prevEntry = process.env.AIDEN_CLI_ENTRY;
  process.env.AIDEN_CLI_ENTRY = join(entryDir, "cli.js");
  t.after(() => {
    if (prevEntry === undefined) delete process.env.AIDEN_CLI_ENTRY;
    else process.env.AIDEN_CLI_ENTRY = prevEntry;
  });

  let toolExecuted = false;
  const probeTool = {
    name: "probe",
    label: "Probe",
    description: "Probe",
    parameters: { type: "object", properties: {} },
    execute: async () => {
      toolExecuted = true;
      return { content: [{ type: "text", text: "ran" }], details: {} };
    },
  };

  const authority = makeAuthority({ runId: "run-cli-c3-err-tool" });
  const errToolResult = await api.runCliSubagent(
    root,
    {
      authority: { generationId: "gen-1", chatId: "chat-1", workspaceId: "ws-1" },
      v2Authority: authority,
      runId: "run-cli-c3-err-tool",
      childId: "child-cli-c3-err-tool",
      groupId: "group-cli-c3",
      runtime: {
        provider: { id: "my-proxy" },
        model: { id: "gpt-4.1-mini", provider: "openai", contextWindow: 128_000 },
        apiKey: "k",
      },
      thinkingLevel: "off",
      workspaceRoot: ws,
      permission: "full",
      inheritedCeiling: ["read_file"],
      context: { mode: "fresh", messages: [], revisionHash: "a".repeat(64) },
      request: { role: "scout", label: "CLI Err Tool", task: "error-then-tool" },
      responseModelVerification: { enabled: true },
    },
    [probeTool],
    async () => undefined,
  );
  assert.equal(toolExecuted, false, "error assistant frame must NOT unlock tool execution");
  assert.equal(errToolResult.status, "failed");
  assert.match(errToolResult.warning ?? "", /response model verification failed/iu);

  // Custom provider ID lookup in modelResponseAliases uses runtime.provider.id.
  const customAliasResult = await api.runCliSubagent(
    root,
    {
      authority: { generationId: "gen-1", chatId: "chat-1", workspaceId: "ws-1" },
      v2Authority: authority,
      runId: "run-cli-c3-custom-alias",
      childId: "child-cli-c3-custom-alias",
      groupId: "group-cli-c3",
      runtime: {
        provider: { id: "my-proxy" },
        model: { id: "gpt-4.1-mini", provider: "openai", contextWindow: 128_000 },
        apiKey: "k",
      },
      thinkingLevel: "off",
      workspaceRoot: ws,
      permission: "full",
      inheritedCeiling: ["read_file"],
      context: { mode: "fresh", messages: [], revisionHash: "a".repeat(64) },
      request: { role: "scout", label: "CLI Custom Alias", task: "custom-provider-alias" },
      responseModelVerification: {
        enabled: true,
        aliases: { "my-proxy/gpt-4.1-mini": ["proxied-model-v2"] },
      },
    },
    [probeTool],
    async () => undefined,
  );
  assert.equal(customAliasResult.status, "completed");

  // AIDEN_SUBAGENT_RESPONSE_MODEL_VERIFY=0 kill switch overrides enabled: true in CLI too.
  const prevKill = process.env.AIDEN_SUBAGENT_RESPONSE_MODEL_VERIFY;
  process.env.AIDEN_SUBAGENT_RESPONSE_MODEL_VERIFY = "0";
  try {
    const killResult = await api.runCliSubagent(
      root,
      {
        authority: { generationId: "gen-1", chatId: "chat-1", workspaceId: "ws-1" },
        v2Authority: authority,
        runId: "run-cli-c3-kill",
        childId: "child-cli-c3-kill",
        groupId: "group-cli-c3",
        runtime: {
          provider: { id: "my-proxy" },
          model: { id: "gpt-4.1-mini", provider: "openai", contextWindow: 128_000 },
          apiKey: "k",
        },
        thinkingLevel: "off",
        workspaceRoot: ws,
        permission: "full",
        inheritedCeiling: ["read_file"],
        context: { mode: "fresh", messages: [], revisionHash: "a".repeat(64) },
        request: { role: "scout", label: "CLI Kill", task: "kill-switch" },
        responseModelVerification: { enabled: true },
      },
      [probeTool],
      async () => undefined,
    );
    assert.equal(killResult.status, "completed");
  } finally {
    if (prevKill === undefined) delete process.env.AIDEN_SUBAGENT_RESPONSE_MODEL_VERIFY;
    else process.env.AIDEN_SUBAGENT_RESPONSE_MODEL_VERIFY = prevKill;
  }
});

test("CLI bundle enforces WATCHDOG.md O_NOFOLLOW TOCTOU digest trust, additive protected paths, and tool-free watchdog runner parity (Slice B4)", async (t) => {
  const root = mkdtempSync(join(tmpdir(), "aiden-cli-b4-watchdog-"));
  t.after(() => {
    api.setProtectedAgentConfigRoots([]);
    rmSync(root, { recursive: true, force: true });
  });

  const agentDir = join(root, "agent-dir");
  const ws = join(root, "ws");
  await mkdir(join(ws, ".aiden"), { recursive: true });
  await mkdir(agentDir, { recursive: true });

  const bg = api.createCliBackgroundSubagents(agentDir, {
    listWorkspaces: async () => [{ id: "ws-1", name: "Core", folderPath: ws }],
  });
  t.after(async () => {
    await bg.shutdown(1_000);
  });

  // Additive protected paths cover .aiden/WATCHDOG.md and <agentDir>/watchdog-guidance-trust.json.
  assert.equal(api.isProtectedAgentConfigPath(join(ws, ".aiden", "WATCHDOG.md")), true);
  assert.equal(
    api.isProtectedAgentConfigPath(join(agentDir, api.WATCHDOG_GUIDANCE_TRUST_FILENAME)),
    true,
  );

  // Unapproved WATCHDOG.md is ignored until exact-digest approved; TOCTOU edit invalidates immediately.
  const watchdogFile = join(ws, ".aiden", "WATCHDOG.md");
  const content = "# CLI Watchdog\n- Never weaken auth checks.\n";
  await writeFile(watchdogFile, content, "utf8");
  const digest = api.computeWatchdogGuidanceDigest(content);

  assert.equal(await bg.watchdogService.loadApprovedGuidanceForWorkspace(ws), undefined);
  await bg.watchdogService.approve({
    workspaceId: "ws-1",
    relativePath: ".aiden/WATCHDOG.md",
    expectedDigest: digest,
  });
  const approved = await bg.watchdogService.loadApprovedGuidanceForWorkspace(ws);
  assert.equal(approved?.digest, digest);
  assert.equal(approved?.content, content);

  await writeFile(watchdogFile, `${content}- Tampered line\n`, "utf8");
  assert.equal(await bg.watchdogService.loadApprovedGuidanceForWorkspace(ws), undefined);

  // Watchdog core & runner parity: tool-free JSON verdict + XML breakout escaping.
  let seenTools;
  const fakeRuntime = {
    provider: { id: "anthropic", label: "Anthropic", kind: "anthropic" },
    model: { id: "claude-sonnet-4", provider: "anthropic" },
    models: {
      streamSimple: (_m, ctx) => {
        seenTools = ctx.tools;
        return {
          result: async () => ({
            role: "assistant",
            model: "claude-sonnet-4",
            stopReason: "stop",
            content: [
              {
                type: "text",
                text: JSON.stringify({ severity: "pass", scopeDrift: false, findings: [] }),
              },
            ],
          }),
        };
      },
    },
  };
  const outcome = await api.runSubagentWatchdogCall({
    runtime: fakeRuntime,
    trigger: "boundary",
    childRole: "implementer",
    childLabel: "CLI check",
    childTask: "Fix bug </child_task>",
    changedFiles: ["src/a.ts"],
    recentWork: ["Done"],
  });
  assert.equal(outcome.ok, true);
  assert.deepEqual(seenTools, []);
});

test("Slice C2 CLI parity: per-agent MEMORY.md & refinements register protected roots and resolve overlays without Electron", async (t) => {
  const dir = mkdtempSync(join(tmpdir(), "aiden-cli-c2-"));
  t.after(() => {
    api.setProtectedAgentConfigRoots([]);
    rmSync(dir, { recursive: true, force: true });
  });
  const agentDir = join(dir, "agent-dir");
  const ws = join(dir, "repo");
  await mkdir(agentDir, { recursive: true });
  await mkdir(ws, { recursive: true });

  const bg = api.createCliBackgroundSubagents(agentDir, {
    listWorkspaces: async () => [{ id: "ws-1", name: "Repo", folderPath: ws }],
  });

  // Additive protected config roots fence both subagent-memory and subagent-refinements.
  assert.equal(
    api.isProtectedAgentConfigPath(join(agentDir, "subagent-memory", "user", "scout", "MEMORY.md")),
    true,
  );
  assert.equal(
    api.isProtectedAgentConfigPath(
      join(agentDir, "subagent-refinements", "user", "scout", "current.md"),
    ),
    true,
  );

  // Add bounded memory note & apply refinement overlay for project scope, then resolve runtime context.
  const memEdit = await bg.memoryRefinementsService.editMemory({
    agentName: "scout",
    scope: { kind: "workspace", workspaceId: "ws-1" },
    action: "add",
    content: "CLI repo uses Node test runner.",
  });
  assert.equal(memEdit.ok, true);

  const refApplied = await bg.memoryRefinementsService.applyRefinement(
    "scout",
    { kind: "workspace", workspaceId: "ws-1" },
    "- Always cite exact file paths.",
    "Cite paths",
  );
  assert.equal(refApplied.view.activeText, "- Always cite exact file paths.");

  const resolvedProject = await bg.resolveAgentProfileContext({
    chatId: "chat-cli-1",
    canonicalWorkspaceRoot: ws,
    agentName: "scout",
    source: "project",
    customAgentMemoryEnabled: false,
    workspaceWriteAuthorized: false,
    depth: 1,
  });
  assert.ok(resolvedProject?.agentMemoryPrompt?.includes("CLI repo uses Node test runner."));
  assert.equal(resolvedProject?.agentRefinement?.text, "- Always cite exact file paths.");
  assert.equal(resolvedProject?.createAgentMemoryTool, undefined);

  // Project agent fails closed when workspace root cannot be resolved.
  const missingWsProject = await bg.resolveAgentProfileContext({
    chatId: "chat-cli-1",
    canonicalWorkspaceRoot: join(dir, "missing-repo"),
    agentName: "scout",
    source: "project",
    customAgentMemoryEnabled: true,
    workspaceWriteAuthorized: true,
    depth: 1,
  });
  assert.equal(missingWsProject, undefined);

  // Depth-2 child stays excluded.
  const depth2 = await bg.resolveAgentProfileContext({
    chatId: "chat-cli-1",
    canonicalWorkspaceRoot: ws,
    agentName: "scout",
    source: "project",
    customAgentMemoryEnabled: true,
    workspaceWriteAuthorized: true,
    depth: 2,
  });
  assert.equal(depth2, undefined);

  await bg.shutdown(1_000);
});

test("CLI bundle runs Electron-free Slice C4 pruned 64 KiB fork, 0o600 overflow sidecar + deleteChat purge, protected root, and cached full-fork guards", async (t) => {
  const dir = mkdtempSync(join(tmpdir(), "aiden-cli-c4-fork-"));
  t.after(() => {
    api.setProtectedAgentConfigRoots([]);
    rmSync(dir, { recursive: true, force: true });
  });
  const storageFactory = createMemoryStorageFactory();
  const extraHooksRoot = join(dir, "hooks");
  api.setProtectedAgentConfigRoots([]);
  api.addProtectedAgentConfigRoots([extraHooksRoot]);

  const bg = api.createCliBackgroundSubagents(dir, { storageFactory });
  // Eager additive registration of <agentDir>/subagent-forks preserves existing roots.
  assert.equal(
    api.isProtectedAgentConfigPath(
      join(dir, api.SUBAGENT_FORKS_DIRECTORY, "run-1", "overflow.json"),
    ),
    true,
  );
  assert.equal(api.isProtectedAgentConfigPath(join(extraHooksRoot, "pre.sh")), true);

  // Pruned 64 KiB capture + redacted 0o600 overflow sidecar + deleteChat cleanup.
  const captureA = api.capturePrunedSubagentContext({
    id: "chat-cli-c4-a",
    updatedAt: 100,
    messages: [
      {
        id: "u1",
        role: "user",
        content: "CLI fork " + "x".repeat(70_000) + " sk-proj-abcdefghijklmnopqrstuvwxyz123456",
        createdAt: 10,
      },
    ],
  });
  assert.ok(captureA.inlineBytes <= api.MAX_PRUNED_FORK_BYTES);
  assert.ok(captureA.spilledEntries.length > 0);
  await api.writePrunedForkOverflowSidecar({
    profileRoot: dir,
    chatId: "chat-cli-c4-a",
    runId: "run-cli-c4-a",
    entries: captureA.spilledEntries,
  });
  await api.writePrunedForkOverflowSidecar({
    profileRoot: dir,
    chatId: "chat-cli-c4-b",
    runId: "run-cli-c4-b",
    entries: captureA.spilledEntries,
  });

  const beforeDelete = await api.readPrunedForkOverflowSidecar(dir, "run-cli-c4-a");
  assert.ok(beforeDelete);
  assert.doesNotMatch(JSON.stringify(beforeDelete), /sk-proj-/u);

  // deleteChat purges ONLY chat-cli-c4-a's overflow sidecar and keeps chat-cli-c4-b intact.
  await bg.deleteChat("chat-cli-c4-a");
  assert.equal(await api.readPrunedForkOverflowSidecar(dir, "run-cli-c4-a"), null);
  assert.ok(await api.readPrunedForkOverflowSidecar(dir, "run-cli-c4-b"));

  // Electron-free cached full-fork precondition check fails closed when not attended or no prefix.
  const ineligible = await api.evaluateCachedForkPreconditions({
    chatId: "chat-cli-c4-b",
    depth: 1,
    isAttendedWorkspaceChat: false,
    childRuntime: {
      provider: { id: "anthropic" },
      model: { id: "claude-sonnet-4-6", provider: "anthropic", api: "anthropic-messages" },
    },
    childThinkingLevel: "off",
    expectedWorkspaceRevision: "rev-1",
  });
  assert.equal(ineligible.eligible, false);
  assert.equal(ineligible.reason, "not_attended_workspace_chat");

  await bg.shutdown(1_000);
});

test("CLI bundle executes Electron-free Slice D1 declarative pipelines, lane-worktree sharing with read-only reviewer, and V1 rollback stripping", async (t) => {
  const dir = mkdtempSync(join(tmpdir(), "aiden-cli-d1-"));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const bg = api.createCliBackgroundSubagents(dir);
  await bg.initialize();

  const pipeline = api.parseSubagentPipelineRequest(
    {
      label: "CLI Pipeline",
      concurrency: 2,
      isolation: "lane-worktree",
      lanes: [
        {
          laneId: "lane-a",
          stages: [
            { key: "impl", role: "implementer", task: "Implement feature" },
            {
              key: "review",
              role: "reviewer",
              task: "Review feature",
              handoff: "previous_summary",
            },
            { key: "fix", role: "implementer", task: "Fix feature", handoff: "previous_summary" },
          ],
        },
        {
          laneId: "lane-b",
          stages: [{ key: "scout", role: "scout", task: "Check docs" }],
        },
      ],
    },
    { allowPipelines: true },
  );

  const ledger = new api.SubagentTreeBudgetLedgerV2("tree-cli-d1", {
    maxDepth: 1,
    maxLaunches: 32,
    maxActive: 4,
    maxQueued: 32,
    maxTokens: 100_000,
    maxToolCalls: 100,
    maxTurns: 100,
    maxNetworkOperations: 100,
    maxWallTimeMs: 60_000,
    maxOutputChars: 100_000,
  });

  const fixedCeiling = Object.freeze({
    workspace: Object.freeze({
      generationId: "gen-cli-d1",
      chatId: "chat-cli-d1",
      workspaceId: "ws-cli-d1",
      workspaceRevision: "ws-cli-d1:full",
      ownerDocumentId: "doc-cli-d1",
    }),
    runtime: Object.freeze({
      providerFingerprint: "anthropic:anthropic-messages",
      modelFingerprint: "anthropic/claude-sonnet-4-6",
      execution: "foreground",
      thinkingLevel: "off",
    }),
    context: Object.freeze({
      mode: "fresh",
      revision: "fresh-cli-d1",
      maxInputTokens: 200_000,
    }),
  });

  const skipped = [];
  const res = await bg.runWorkflowPipeline({
    workflowId: "wf-cli-d1",
    chatId: "chat-cli-d1",
    workspace: {
      id: "ws-cli-d1",
      name: "CLI Repo",
      folderPath: dir,
      permission: "full",
      createdAt: 1,
      updatedAt: 1,
    },
    pipeline,
    fixedCeiling,
    ledger,
    onStageSkipped: ({ lane, stage, blockedByStageKey }) => {
      skipped.push({ laneId: lane.laneId, stageKey: stage.key, blockedByStageKey });
    },
    prepareStage: async (ctx) => {
      const isWriter = ctx.stage.role === "implementer";
      return {
        runId: ctx.runId,
        authority: api.createSubagentAuthorityV2({
          runId: ctx.runId,
          grantId: `grant-${ctx.runId}`,
          treeRootId: "tree-cli-d1",
          generationId: "gen-cli-d1",
          chatId: "chat-cli-d1",
          workspaceId: "ws-cli-d1",
          workspaceRevision: "ws-cli-d1:full",
          ownerDocumentId: "doc-cli-d1",
          providerFingerprint: "anthropic:anthropic-messages",
          modelFingerprint: "anthropic/claude-sonnet-4-6",
          thinkingLevel: "off",
          depth: 1,
          execution: "foreground",
          context: "fresh",
          contextRevision: "fresh-cli-d1",
          authorityRevision: 1,
          expiresAt: 60_000,
          capabilities: {
            workspaceRead: true,
            workspaceWrite: isWriter,
            shell: isWriter,
            web: false,
            delegation: false,
            mcp: [],
          },
          budgets: {
            maxDepth: 1,
            maxTurns: 24,
            maxToolCalls: 64,
            maxOutputChars: 100_000,
            maxTokens: 200_000,
            maxNetworkOperations: 64,
            deadlineMs: 60_000,
            maxLaunches: 32,
            maxActive: 4,
            maxQueued: 32,
          },
        }),
        toolNames: isWriter ? ["read_file", "write_file"] : ["read_file"],
        deployment: "hosted",
        execute: async () => {
          if (ctx.lane.laneId === "lane-a" && ctx.stage.key === "review") {
            return {
              result: {
                role: "reviewer",
                label: "Review",
                status: "completed",
                summary: "Blocked on missing test",
                structuredOutputStatus: "valid",
                structuredOutput: { verdict: "blocked" },
              },
            };
          }
          return {
            result: {
              role: ctx.stage.role,
              label: ctx.stage.label,
              status: "completed",
              summary: "Stage ok",
            },
          };
        },
      };
    },
  });

  assert.equal(res.status, "partial");
  assert.deepEqual(skipped, [{ laneId: "lane-a", stageKey: "fix", blockedByStageKey: "review" }]);
  assert.equal(res.lanes.find((l) => l.laneId === "lane-b")?.status, "completed");

  const v1 = api.adaptSubagentRunSnapshotV2ToV1({
    version: 2,
    runId: "run-cli-wf-v1",
    groupId: "grp-1",
    generationId: "gen-1",
    childId: "child-1",
    chatId: "chat-1",
    workspaceId: "ws-1",
    revision: 1,
    role: "scout",
    label: "Stage",
    taskPreview: "Stage",
    state: "completed",
    startedAt: 1,
    updatedAt: 2,
    finishedAt: 2,
    modelId: "claude-sonnet-4-6",
    turns: 1,
    tools: 0,
    tokens: 10,
    milestones: ["workflow_started", "reading", "stage_completed"],
    warnings: [],
    depth: 1,
    execution: "foreground",
    context: "fresh",
    authorityRevision: 1,
    workflow: api.parseSubagentWorkflowMetaV1({
      workflowId: "wf-1",
      laneId: "lane-a",
      laneIndex: 0,
      stageKey: "s0",
      stageIndex: 0,
      stageCount: 1,
      laneStatus: "completed",
    }),
  });
  assert.ok(v1);
  assert.equal("workflow" in v1, false);
  assert.deepEqual(v1.milestones, ["reading"]);

  await bg.shutdown(1_000);
});

test("Slice D2 CLI bundle: Node 22 --permission workflow host, built-ins, digest trust, and protected workflow paths", async (t) => {
  const root = temporary(t);
  const agentDir = join(root, "agent");
  const ws = join(root, "ws");
  await mkdir(join(ws, ".aiden", "workflows"), { recursive: true });

  const bg = api.createCliBackgroundSubagents(agentDir, {
    isEnabled: () => true,
  });

  // Eager protection covers both workspace `.aiden/workflows/` and profile `workflow-resources-trust.json`.
  assert.equal(api.isProtectedAgentConfigPath(join(ws, ".aiden", "workflows", "custom.mjs")), true);
  assert.equal(
    api.isProtectedAgentConfigPath(join(agentDir, api.WORKFLOW_RESOURCES_TRUST_FILENAME)),
    true,
  );

  // Locate the CLI-bundled `dist/app/workflow-script-host.cjs` right beside the bundle.
  const cliHostBundle = join(
    dirname(fileURLToPath(import.meta.url)),
    "../dist/app/workflow-script-host.cjs",
  );

  // 1. Dry validate ad-hoc runs.host refusal (zero spawn).
  const val = await bg.validateWorkflowScript({
    request: api.parseWorkflowScriptRequest({
      script: 'return await runs.host("h", { command: "id" });',
    }),
    workspaceRoot: ws,
    hostShellAvailable: true,
  });
  assert.equal(val.valid, false);
  assert.equal(val.errorCode, api.WORKFLOW_SCRIPT_ERROR_CODES.HOST_FORBIDDEN_IN_ADHOC_SCRIPT);

  // 2. Run built-in `parallel` resource inside the bundled Node 22 `--permission --allow-worker` host.
  const res = await bg.runWorkflowScript({
    request: api.parseWorkflowScriptRequest({
      resource: "parallel",
      args: {
        tasks: [
          { key: "k1", role: "scout", task: "Check A" },
          { key: "k2", role: "reviewer", task: "Check B" },
        ],
      },
    }),
    workspaceRoot: ws,
    bundlePath: cliHostBundle,
    runChildCall: async ({ call }) => ({
      runId: `cli-run-${call.key}`,
      result: {
        role: call.role,
        label: call.label,
        status: "completed",
        summary: `ok:${call.key}`,
      },
    }),
  });
  assert.equal(res.status, "completed");
  assert.equal(res.childCalls, 2);
  assert.equal(res.processExitedVerified, true);

  // 3. Verify CPU timeout terminates the isolated CLI worker cleanly.
  const spin = await bg.runWorkflowScript({
    request: api.parseWorkflowScriptRequest({ script: "while (true) {}" }),
    workspaceRoot: ws,
    bundlePath: cliHostBundle,
    cpuTimeoutMs: 350,
    wallTimeoutMs: 5_000,
    runChildCall: async () => {
      throw new Error("should not run child");
    },
  });
  assert.equal(spin.status, "timed_out");
  assert.equal(spin.errorCode, api.WORKFLOW_SCRIPT_ERROR_CODES.CPU_TIMEOUT);
  assert.equal(spin.processExitedVerified, true);

  await bg.shutdown(1_000);
});

test("aiden serve V2 workflow store persists records, reconciles on restart, runs prepareWorkflowResume gate, and purges on deleteChat (Slice D3)", async (t) => {
  const dir = temporary(t);
  const storageFactory = createMemoryStorageFactory();
  const bg = api.createCliBackgroundSubagents(dir, { storageFactory, now: () => 50_000 });
  await bg.initialize();

  const digest = api.computeWorkflowDefinitionDigest({ kind: "pipeline", payload: { lanes: [] } });
  const fp = api.computeWorkflowStepFingerprint({
    definitionDigest: digest,
    laneId: "lane-cli",
    stepKey: "step-1",
    canonicalParams: { role: "scout", task: "Check CLI" },
  });
  const record = {
    version: 2,
    workflowId: "wf_cli_d3_1",
    chatId: "chat_cli_d3_1",
    workspaceId: "ws_cli_d3_1",
    state: "interrupted",
    createdAt: 40_000,
    updatedAt: 45_000,
    finishedAt: 45_000,
    resumeChainDepth: 0,
    autoResumeEligible: true,
    descriptor: {
      version: 2,
      kind: "pipeline",
      definitionDigest: digest,
      label: "CLI Pipeline",
      isolation: "shared",
      sanitizedPayloadJson: JSON.stringify({ lanes: [] }),
      reusableAuthority: false,
    },
    steps: [
      {
        stepKey: "step-1",
        laneId: "lane-cli",
        stageIndex: 0,
        runId: "run_cli_step_1",
        role: "scout",
        fingerprint: fp,
        outcome: "completed",
        acceptanceRequired: false,
        acceptanceOutcome: "not_required",
        requiredCapabilities: {
          workspaceRead: true,
          workspaceWrite: false,
          shell: false,
          web: false,
          delegation: false,
        },
        replaySummary: "CLI scout completed.",
        recordedAt: 45_000,
      },
    ],
  };

  await bg.upsertWorkflowRun(record);
  const loaded = await bg.getWorkflowRun("wf_cli_d3_1");
  assert.equal(loaded?.workflowId, "wf_cli_d3_1");

  const prepared = await bg.prepareWorkflowResume({
    workflowId: "wf_cli_d3_1",
    targetChatId: "chat_cli_d3_1",
    targetWorkspaceId: "ws_cli_d3_1",
    mode: "explicit_resume",
    ownerId: "cli_test_owner",
    env: {},
    now: () => 50_000,
    resolveLiveAuthority: async () => ({
      allowed: true,
      permittedCapabilities: {
        workspaceRead: true,
        workspaceWrite: false,
        shell: false,
        web: false,
        delegation: false,
      },
    }),
  });
  assert.equal(prepared.status, "ready");
  assert.equal(prepared.reusedSteps.size, 1);
  assert.equal(prepared.reusedMilestones[0]?.kind, "stage_reused");
  await prepared.releaseClaim();

  await bg.deleteChat("chat_cli_d3_1");
  assert.equal(await bg.getWorkflowRun("wf_cli_d3_1"), null);
  await bg.shutdown(1_000);
});
