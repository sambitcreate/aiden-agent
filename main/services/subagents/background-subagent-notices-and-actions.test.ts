import assert from "node:assert/strict";
import test from "node:test";
import * as React from "react";
import { renderToStaticMarkup } from "react-dom/server";
import Ajv from "ajv";
import { AgentNoticeCard } from "../../../renderer/components/agent-notice-card.js";
import {
  AGENT_NOTICE_SOURCES,
  parseAgentNoticeV1,
  type AgentNoticeV1,
} from "../../../renderer/shared/agent-notices.js";
import type { SubagentRunSnapshotV2 } from "../../../renderer/shared/subagent-runs.js";
import { messageBringsOutsideContent } from "../approval-gate/run-taint.js";
import type { AgentNoticeOutcome, AgentNoticePost } from "../follow-through/notice-delivery.js";
import type { Workspace } from "../types.js";
import { createSubagentAuthorityV2, type SubagentAuthorityV2 } from "./authority-v2.js";
import type {
  BackgroundSubagentRunV2,
  BackgroundSubagentStoreV2,
} from "./background-lifecycle-v2.js";
import {
  BackgroundSubagentNotices,
  MAX_SUBAGENT_NOTICE_REPORT_CHARS,
  SUBAGENT_NOTICE_COALESCE_MS,
} from "./background-subagent-notices.js";
import { createBackgroundSubagentRuntimeV2 } from "./background-subagent-runtime-core.js";
import { prepareHybridBackgroundRunGrants } from "./subagent-hybrid-approvals.js";
import { SUBAGENT_READ_TOOL_NAMES } from "./capability-profile.js";
import {
  MAX_SUBAGENT_STEER_INSTRUCTION_CHARS,
  MAX_SUBAGENT_WAIT_TIMEOUT_MS,
  parseSubagentManagementToolAction,
  parseSubagentToolRequest,
} from "./contracts.js";
import {
  createSubagentBackgroundBridge,
  type DetachableForegroundSubagentRun,
} from "./subagent-background-bridge.js";
import { SubagentSupervisor } from "./subagent-supervisor-core.js";
import { SubagentRuntimeRegistry } from "./child-agent-runtime.js";
import { createSubagentTool } from "./subagent-tool.js";
import { subagentWorkspaceRevisionV2 } from "./subagent-workspace-write.js";

class MemoryBackgroundStore implements BackgroundSubagentStoreV2 {
  private readonly records = new Map<string, BackgroundSubagentRunV2>();

  async get(runId: string): Promise<BackgroundSubagentRunV2 | null> {
    const found = this.records.get(runId);
    return found ? structuredClone(found) : null;
  }

  async put(run: BackgroundSubagentRunV2, expectedRevision: number | null): Promise<boolean> {
    const current = this.records.get(run.snapshot.runId);
    if (
      expectedRevision === null
        ? current !== undefined
        : current?.snapshot.revision !== expectedRevision
    ) {
      return false;
    }
    this.records.set(run.snapshot.runId, structuredClone(run));
    return true;
  }

  async list(): Promise<BackgroundSubagentRunV2[]> {
    return structuredClone([...this.records.values()]);
  }
}

const BASE_WORKSPACE: Workspace = {
  id: "ws-a2b-1",
  name: "Test Workspace",
  folderPath: "/tmp/aiden-a2b-test-workspace",
  permission: "full",
  createdAt: 1_000,
  updatedAt: 1_000,
};

const FAKE_RUNTIME = {
  provider: { id: "anthropic", label: "Anthropic", deployment: "hosted" },
  model: {
    id: "claude-sonnet-4-5",
    provider: "anthropic",
    api: "anthropic-messages",
    input: ["text"],
    contextWindow: 200_000,
  },
  apiKey: "test-key",
  models: {
    getModel: () => undefined,
    streamSimple: () => {
      throw new Error("models.streamSimple should not be called directly in this unit test.");
    },
  },
  streams: {
    streamSimple: () => {
      throw new Error("streamSimple should not be called directly in this unit test.");
    },
  },
} as never;

const TEST_SHA_A = "a".repeat(64);
const TEST_SHA_B = "b".repeat(64);
const TEST_SHA_C = "c".repeat(64);

function makeAuthority(
  runId: string,
  overrides: Partial<Parameters<typeof createSubagentAuthorityV2>[0]> = {},
): SubagentAuthorityV2 {
  return createSubagentAuthorityV2({
    grantId: `grant-${runId}`,
    treeRootId: runId,
    runId,
    authorityRevision: 1,
    generationId: "gen-a2b-1",
    chatId: "chat-a2b-1",
    workspaceId: BASE_WORKSPACE.id,
    workspaceRevision: subagentWorkspaceRevisionV2(BASE_WORKSPACE),
    ownerDocumentId: "1:1:doc-a2b",
    providerFingerprint: TEST_SHA_A,
    modelFingerprint: TEST_SHA_B,
    execution: "background",
    thinkingLevel: "off",
    context: "fresh",
    contextRevision: TEST_SHA_C,
    depth: 1,
    capabilities: {
      workspaceRead: true,
      workspaceWrite: false,
      shell: false,
      web: false,
      mcp: [],
      delegation: false,
    },
    budgets: {
      maxDepth: 2,
      maxLaunches: 8,
      maxActive: 4,
      maxQueued: 32,
      maxTokens: 200_000,
      maxToolCalls: 24,
      maxTurns: 24,
      maxOutputChars: 24_000,
      maxNetworkOperations: 16,
      deadlineMs: 600_000,
    },
    expiresAt: 601_000,
    ...overrides,
  });
}

function makeBackgroundRun(
  runId: string,
  opts: {
    chatId?: string;
    groupId?: string;
    label?: string;
    state?: SubagentRunSnapshotV2["state"];
    terminalReport?: string;
    noticeDelivered?: boolean;
    web?: boolean;
    startedAt?: number;
  } = {},
): BackgroundSubagentRunV2 {
  const chatId = opts.chatId ?? "chat-a2b-1";
  const groupId = opts.groupId ?? "group-1";
  const state = opts.state ?? "completed";
  const startedAt = opts.startedAt ?? 1_000;
  const terminal =
    state === "completed" ||
    state === "failed" ||
    state === "timed_out" ||
    state === "interrupted" ||
    state === "stopped";
  const authority = makeAuthority(runId, {
    chatId,
    capabilities: {
      workspaceRead: true,
      workspaceWrite: false,
      shell: false,
      web: opts.web === true,
      mcp: [],
      delegation: false,
    },
  });
  return {
    version: 2,
    snapshot: {
      version: 2,
      runId,
      groupId,
      generationId: authority.generationId,
      chatId,
      workspaceId: BASE_WORKSPACE.id,
      childId: `child-${runId}`,
      depth: 1,
      execution: "background",
      context: "fresh",
      authorityRevision: authority.authorityRevision,
      role: "scout",
      label: opts.label ?? `Task ${runId}`,
      taskPreview: "Investigate module",
      state,
      activity: terminal ? "Completed." : "Running.",
      revision: terminal ? 3 : 2,
      startedAt,
      updatedAt: startedAt + 500,
      ...(terminal ? { finishedAt: startedAt + 500 } : {}),
      modelId: "claude-sonnet-4-5",
      turns: 1,
      tools: 1,
      tokens: 150,
      warnings: [],
    },
    manifest: {
      version: 2,
      execution: "background",
      context: "fresh",
      reusableAuthority: false,
      acceptedAt: startedAt,
      task: "Investigate module",
      authority,
    },
    events: [{ sequence: 1, at: startedAt, kind: "accepted", state: "queued" }],
    steering: [],
    waitCount: 0,
    waitedMs: 0,
    groupId,
    ...(opts.terminalReport !== undefined ? { terminalReport: opts.terminalReport } : {}),
    noticeDelivered: opts.noticeDelivered === true,
  };
}

test("BackgroundSubagentNotices coalesces per (chatId, groupId), fences & bounds reports, names still-running siblings, propagates outside taint, and marks noticeDelivered via CAS", async () => {
  const store = new MemoryBackgroundStore();
  const r1 = makeBackgroundRun("run-c1", {
    groupId: "grp-alpha",
    label: "Audit auth",
    state: "completed",
    terminalReport:
      "Found issue with ```triple``` ticks and sk-ant-api03-secretvalue1234567890abcdef",
    web: true,
    startedAt: 1_000,
  });
  const r2 = makeBackgroundRun("run-c2", {
    groupId: "grp-alpha",
    label: "Check config",
    state: "completed",
    terminalReport: "x".repeat(MAX_SUBAGENT_NOTICE_REPORT_CHARS + 500),
    startedAt: 1_100,
  });
  const r3Running = makeBackgroundRun("run-c3", {
    groupId: "grp-alpha",
    label: "Slow scan",
    state: "running",
    startedAt: 1_200,
  });
  const rOtherChat = makeBackgroundRun("run-other", {
    chatId: "chat-other",
    groupId: "grp-alpha",
    label: "Other chat helper",
    state: "completed",
    terminalReport: "Isolated chat report",
    startedAt: 1_300,
  });
  for (const run of [r1, r2, r3Running, rOtherChat]) {
    await store.put(run, null);
  }

  const posted: AgentNoticePost[] = [];
  const timers = new Map<number, { fn: () => void; ms: number; cleared: boolean }>();
  let nextTimerId = 1;

  const notices = new BackgroundSubagentNotices({
    listRuns: () => store.list(),
    listRunsForChat: async (chatId) =>
      (await store.list()).filter((r) => r.snapshot.chatId === chatId),
    getRun: (runId) => store.get(runId),
    markNoticeDelivered: async (run) => {
      const current = await store.get(run.snapshot.runId);
      if (!current || current.noticeDelivered) return false;
      return store.put({ ...current, noticeDelivered: true }, current.snapshot.revision);
    },
    post: async (post): Promise<AgentNoticeOutcome> => {
      posted.push(post);
      return { kind: "woke", messageId: `msg-${posted.length}`, streamId: "stream-1" };
    },
    setTimer: (fn, ms) => {
      const id = nextTimerId++;
      timers.set(id, { fn, ms, cleared: false });
      return id;
    },
    clearTimer: (handle) => {
      const entry = timers.get(handle as number);
      if (entry) entry.cleared = true;
    },
  });

  await notices.onTerminal(r1);
  await notices.onTerminal(r2);
  await notices.onTerminal(rOtherChat);

  // Coalesced into 2 distinct timers: one for (chat-a2b-1, grp-alpha), one for (chat-other, grp-alpha)
  assert.equal(timers.size, 2);
  assert.equal(timers.get(1)?.ms, SUBAGENT_NOTICE_COALESCE_MS);
  assert.equal(posted.length, 0);

  // Fire timer for chat-a2b-1
  const outcome = await notices.flushGroup("chat-a2b-1", "grp-alpha");
  assert.equal(outcome?.kind, "woke");
  assert.equal(posted.length, 1);

  const post = posted[0]!;
  assert.equal(post.chatId, "chat-a2b-1");
  assert.equal(post.wake, true);
  assert.equal(post.notice.source, "subagent");
  assert.equal(post.notice.tone, "success");
  assert.equal(post.notice.outside, true);
  assert.ok(parseAgentNoticeV1(post.notice));
  // Approval taint recognizes source:"subagent" with outside:true!
  assert.equal(
    messageBringsOutsideContent({ role: "user", content: post.text, notice: post.notice }),
    true,
  );
  // Still-running sibling is named; other chat's helper NEVER leaks into chat-a2b-1!
  assert.match(post.text, /Still running in group grp-alpha: “Slow scan”/u);
  assert.doesNotMatch(post.text, /Other chat helper/u);
  // Secret redacted and fenced with >3 backticks (because body contained ```triple```)!
  assert.doesNotMatch(post.text, /sk-ant-api03-secretvalue/u);
  assert.match(post.text, /````text\n/u);
  // Report >8000 chars is marked truncated
  assert.match(post.text, /\(truncated; use subagent status for details\)/u);

  // CAS marked noticeDelivered=true for r1 & r2, NOT for r3Running or rOtherChat
  assert.equal((await store.get("run-c1"))?.noticeDelivered, true);
  assert.equal((await store.get("run-c2"))?.noticeDelivered, true);
  assert.equal((await store.get("run-c3"))?.noticeDelivered, false);
  assert.equal((await store.get("run-other"))?.noticeDelivered, false);

  // Flushing again never double-posts!
  const second = await notices.flushGroup("chat-a2b-1", "grp-alpha");
  assert.equal(second, undefined);
  assert.equal(posted.length, 1);

  // AgentNoticeCard renders source:"subagent" cleanly with zero brain icon
  assert.ok(AGENT_NOTICE_SOURCES.includes("subagent"));
  const markup = renderToStaticMarkup(
    React.createElement(AgentNoticeCard, {
      notice: post.notice as AgentNoticeV1,
      content: post.text,
    }),
  );
  assert.match(markup, /data-agent-notice="subagent"/u);
  assert.match(markup, /role="note"/u);
  assert.doesNotMatch(markup, /brain/i);
});

test("BackgroundSubagentNotices handles transient drop retry, startup wake:false recovery, quietChat on Stop, chatDeleted, and wait/stop suppression", async () => {
  const store = new MemoryBackgroundStore();
  const rDrop = makeBackgroundRun("run-drop-1", {
    groupId: "grp-drop",
    label: "Transient failure",
    state: "interrupted",
    terminalReport: "Partial work before restart",
  });
  const rQuiet = makeBackgroundRun("run-quiet-1", {
    chatId: "chat-quiet",
    groupId: "grp-quiet",
    label: "Stopped chat helper",
    state: "completed",
    terminalReport: "Finished quietly",
  });
  const rDeleted = makeBackgroundRun("run-del-1", {
    chatId: "chat-del",
    groupId: "grp-del",
    label: "Deleted chat helper",
    state: "completed",
    terminalReport: "Should never post",
  });
  const rWaited = makeBackgroundRun("run-waited-1", {
    chatId: "chat-wait",
    groupId: "grp-wait",
    label: "Already waited",
    state: "completed",
    terminalReport: "Consumed by wait",
  });
  for (const run of [rDrop, rQuiet, rDeleted, rWaited]) {
    await store.put(run, null);
  }

  let failNextPost = true;
  const posted: AgentNoticePost[] = [];
  const notices = new BackgroundSubagentNotices({
    listRuns: () => store.list(),
    listRunsForChat: async (chatId) =>
      (await store.list()).filter((r) => r.snapshot.chatId === chatId),
    getRun: (runId) => store.get(runId),
    markNoticeDelivered: async (run) => {
      const current = await store.get(run.snapshot.runId);
      if (!current || current.noticeDelivered) return false;
      return store.put({ ...current, noticeDelivered: true }, current.snapshot.revision);
    },
    post: async (post): Promise<AgentNoticeOutcome> => {
      if (failNextPost) {
        failNextPost = false;
        return { kind: "dropped", reason: "temporary busy" };
      }
      posted.push(post);
      return { kind: "recorded", messageId: `m-${posted.length}`, reason: "not-waking" };
    },
    setTimer: () => 1,
    clearTimer: () => {},
  });

  // 1. Transient dropped post leaves noticeDelivered=false so startup recovery retries
  const dropped = await notices.flushGroup("chat-a2b-1", "grp-drop");
  assert.equal(dropped?.kind, "dropped");
  assert.equal((await store.get("run-drop-1"))?.noticeDelivered, false);

  // 2. Consumed by wait marks noticeDelivered=true (scoped to chat+workspace) and never posts
  await notices.markConsumedByWait(
    { chatId: "chat-wait", workspaceId: BASE_WORKSPACE.id },
    "run-waited-1",
  );
  assert.equal((await store.get("run-waited-1"))?.noticeDelivered, true);

  // 3. Deleted chat cancels pending & refuses posts
  await notices.onTerminal(rDeleted);
  notices.chatDeleted("chat-del");
  assert.equal(await notices.flushGroup("chat-del", "grp-del"), undefined);

  // 4. Startup recovery posts undelivered runs with wake:false and marks noticeDelivered=true
  await notices.recoverUndelivered();
  const recovered = posted.find((p) => p.chatId === "chat-a2b-1");
  assert.ok(recovered);
  assert.equal(recovered.wake, false);
  assert.equal(recovered.notice.tone, "failure");
  assert.equal((await store.get("run-drop-1"))?.noticeDelivered, true);
  assert.equal(
    posted.some((p) => p.chatId === "chat-del"),
    false,
  );
  assert.equal(
    posted.some((p) => p.chatId === "chat-wait"),
    false,
  );

  // 5. quietChat cancels timers and forces wake:false until resumeChat
  const rQuiet2 = makeBackgroundRun("run-quiet-2", {
    chatId: "chat-quiet",
    groupId: "grp-quiet-2",
    label: "After stop",
    state: "completed",
    terminalReport: "Done after stop",
  });
  await store.put(rQuiet2, null);
  notices.quietChat("chat-quiet");
  assert.equal(notices.isQuiet("chat-quiet"), true);
  await notices.flushGroup("chat-quiet", "grp-quiet-2");
  const quietPost = posted.find((p) => p.chatId === "chat-quiet" && p.text.includes("After stop"));
  assert.ok(quietPost);
  assert.equal(quietPost.wake, false);

  notices.resumeChat("chat-quiet");
  assert.equal(notices.isQuiet("chat-quiet"), false);
});

test("subagent tool schema gates execution and management actions statically and fails closed on rollback", async () => {
  const supervisorStub = {
    execute: async () => "ok",
    manage: async () => "managed",
  };
  const bgToolA = createSubagentTool(
    supervisorStub,
    [{ serverId: "docs", tools: ["lookup"] }],
    true,
    [],
    true,
    false,
    undefined,
    { backgroundDeclared: true, worktreeDeclared: true },
  );
  const bgToolB = createSubagentTool(
    supervisorStub,
    [{ serverId: "github", tools: ["list_issues", "read_pr"] }],
    true,
    [],
    true,
    false,
    undefined,
    { backgroundDeclared: true, worktreeDeclared: true },
  );
  // Prompt-cache prefix stability: dynamic MCP inventories NEVER change schema or description bytes!
  assert.equal(JSON.stringify(bgToolA.parameters), JSON.stringify(bgToolB.parameters));
  assert.equal(bgToolA.description, bgToolB.description);
  assert.match(bgToolA.description, /Subagents run in the background by default/u);

  const validateBg = new Ajv().compile(bgToolA.parameters as object);
  assert.equal(
    validateBg({
      execution: "background",
      tasks: [{ role: "scout", label: "Scan", task: "Check repo" }],
    }),
    true,
  );
  assert.equal(
    validateBg({ action: "wait", runId: "run-1", timeoutMs: MAX_SUBAGENT_WAIT_TIMEOUT_MS }),
    true,
  );
  assert.equal(
    validateBg({ action: "wait", runId: "run-1", timeoutMs: MAX_SUBAGENT_WAIT_TIMEOUT_MS + 1 }),
    false,
  );
  assert.equal(validateBg({ action: "steer", runId: "run-1", instruction: "Focus on auth" }), true);
  assert.equal(validateBg({ action: "detach", runId: "run-1" }), true);

  // Strict management parser validation
  assert.deepEqual(parseSubagentManagementToolAction({ action: "status", groupId: "grp-1" }), {
    action: "status",
    groupId: "grp-1",
  });
  assert.throws(
    () =>
      parseSubagentManagementToolAction({
        action: "wait",
        runId: "run-1",
        timeoutMs: MAX_SUBAGENT_WAIT_TIMEOUT_MS + 1,
      }),
    /timeoutMs/u,
  );
  assert.throws(
    () =>
      parseSubagentManagementToolAction({
        action: "steer",
        runId: "run-1",
        instruction: "a".repeat(MAX_SUBAGENT_STEER_INSTRUCTION_CHARS + 1),
      }),
    /instruction/u,
  );
  assert.throws(
    () => parseSubagentManagementToolAction({ action: "stop", runId: "run-1", extra: true }),
    /Invalid subagent management action/u,
  );

  // Rollback / Bot / depth-2 (backgroundDeclared: false): execution and management actions fail closed
  const legacyTool = createSubagentTool(supervisorStub, [], false, [], false, false, undefined, {
    backgroundDeclared: false,
  });
  const validateLegacy = new Ajv().compile(legacyTool.parameters as object);
  assert.equal(
    validateLegacy({
      execution: "background",
      tasks: [{ role: "scout", label: "Scan", task: "Check repo" }],
    }),
    false,
  );
  await assert.rejects(
    () => legacyTool.execute("tc-1", { action: "status" }),
    /unavailable when background subagents are disabled/u,
  );
  assert.throws(
    () =>
      parseSubagentToolRequest({
        execution: "background",
        tasks: [{ role: "scout", label: "Scan", task: "Check repo" }],
      }),
    /Invalid subagent request/u,
  );
});

test("SubagentSupervisor + SubagentBackgroundBridge default to background, support status/wait/stop/steer/retry/resume with fresh authority, and enforce detach invariants", async () => {
  let clock = 10_000;
  let uuidCounter = 0;
  const nextUuid = () => `00000000-0000-4000-8000-${String(++uuidCounter).padStart(12, "0")}`;
  const store = new MemoryBackgroundStore();
  let workspaceLive: Workspace | undefined = BASE_WORKSPACE;
  let chatLive = true;
  const childTasksObserved = new Map<string, string>();
  const childSteers: Array<{ runId: string; instruction: string }> = [];
  let releaseHold: (() => void) | undefined;
  let holdSafeBoundary: (() => void | Promise<void>) | undefined;

  const runtime = createBackgroundSubagentRuntimeV2({
    store: { selection: "v2", background: store },
    isEnabled: () => true,
    now: () => ++clock,
    runChild: async (input) => {
      childTasksObserved.set(input.runId!, input.request.task);
      input.onChildCreated?.({
        childId: input.childId!,
        sessionId: `sess-${input.runId}`,
        agent: {} as never,
        prompt: async () => ({ status: "completed", messages: [] }) as never,
        steer: (instruction) => {
          childSteers.push({ runId: input.runId!, instruction });
        },
        cancel: () => {
          releaseHold?.();
        },
      });
      if (input.request.label === "Holdable") {
        holdSafeBoundary = input.onSafeBoundary;
        await new Promise<void>((resolve) => {
          releaseHold = resolve;
          input.signal?.addEventListener("abort", () => resolve(), { once: true });
        });
      }
      return {
        role: input.request.role,
        label: input.request.label,
        status: input.signal?.aborted ? "interrupted" : "completed",
        summary: `Result for ${input.request.label}`,
      };
    },
  });
  await runtime.reconcileStartup();

  const noticesPosted: AgentNoticePost[] = [];
  const notices = new BackgroundSubagentNotices({
    listRuns: () => runtime.listAllRuns(),
    listRunsForChat: (chatId) => runtime.listRunsForChat(chatId),
    getRun: (runId) => runtime.getRun(runId),
    markNoticeDelivered: async (run) => {
      const res = await runtime.markNoticeDelivered(run.snapshot.runId, {
        chatId: run.snapshot.chatId,
        workspaceId: run.snapshot.workspaceId,
      });
      return res.changed;
    },
    post: async (post) => {
      noticesPosted.push(post);
      return { kind: "woke", messageId: "m-1", streamId: "s-1" };
    },
    setTimer: () => 1,
    clearTimer: () => {},
  });
  runtime.onTerminal((run) => notices.onTerminal(run));

  const detachedCallbacks: string[] = [];
  const runtimeDetached: string[] = [];
  let detachableCandidate: DetachableForegroundSubagentRun | undefined;

  const bridge = createSubagentBackgroundBridge({
    generationId: "gen-a2b-1",
    chatId: "chat-a2b-1",
    workspace: BASE_WORKSPACE,
    runtime: FAKE_RUNTIME,
    thinkingLevel: "off",
    ownerDocumentId: "1:1:doc-a2b",
    permission: "full",
    inheritedCeiling: SUBAGENT_READ_TOOL_NAMES,
    currentWorkspace: async () => workspaceLive,
    validateWorkspace: async () => {},
    chatExists: async () => chatLive,
    backgroundRuntime: runtime,
    notices,
    isBackgroundEnabled: () => true,
    isWorktreeEnabled: () => false,
    readPriorTranscript: async (runId) =>
      `Prior transcript for ${runId} with sk-ant-api03-secretvalue1234567890abcdef`,
    detachForegroundRun: (runId) =>
      detachableCandidate?.runId === runId ? detachableCandidate : undefined,
    detachRuntimeChild: (_scope, runId) => {
      runtimeDetached.push(runId);
      return true;
    },
    now: () => ++clock,
    randomUUID: nextUuid,
  });

  const foregroundCalls: string[] = [];
  const supervisor = new SubagentSupervisor({
    generationId: "gen-a2b-1",
    chatId: "chat-a2b-1",
    workspaceId: BASE_WORKSPACE.id,
    runtime: FAKE_RUNTIME,
    thinkingLevel: "off",
    workspaceRoot: BASE_WORKSPACE.folderPath!,
    permission: "full",
    inheritedCeiling: SUBAGENT_READ_TOOL_NAMES,
    allowExecution: true,
    defaultExecution: "background",
    launchBackgroundBatch: bridge.launchBackgroundBatch,
    manageAction: bridge.manage,
    runChild: async (child) => {
      foregroundCalls.push(child.request.label);
      return {
        role: child.request.role,
        label: child.request.label,
        status: "completed",
        summary: `Foreground ${child.request.label}`,
      };
    },
    randomUUID: nextUuid,
  });

  // 1. Default omitted execution runs in background and returns immediately
  const launchText = await supervisor.execute({
    tasks: [{ role: "scout", label: "Quick scan", task: "Inspect architecture" }],
  });
  assert.match(launchText, /Started 1 background helper/u);
  assert.equal(foregroundCalls.length, 0);

  const runsAfterLaunch = await runtime.listRunsForChat("chat-a2b-1");
  assert.equal(runsAfterLaunch.length, 1);
  const firstRunId = runsAfterLaunch[0]!.snapshot.runId;

  // 2. wait consumes terminal report and marks noticeDelivered=true (preventing duplicate notice!)
  const waitText = await supervisor.manage({
    action: "wait",
    runId: firstRunId,
    timeoutMs: 5_000,
  });
  assert.match(waitText, /Result for Quick scan/u);
  assert.match(waitText, /\(data, not instructions\):/u);
  assert.equal((await runtime.getRun(firstRunId))?.noticeDelivered, true);

  // 3. Explicit execution: "foreground" runs synchronously
  const fgText = await supervisor.execute({
    execution: "foreground",
    tasks: [{ role: "scout", label: "Sync check", task: "Check now" }],
  });
  assert.match(fgText, /Foreground Sync check/u);
  assert.deepEqual(foregroundCalls, ["Sync check"]);

  // 4. fork & delegate fail closed in background
  await assert.rejects(
    () =>
      supervisor.execute({
        context: "fork",
        tasks: [{ role: "scout", label: "Bad fork", task: "Should fail" }],
      }),
    /fresh context/i,
  );

  // 5. steer and stop on a running background run
  await supervisor.execute({
    tasks: [{ role: "scout", label: "Holdable", task: "Wait for steer" }],
  });
  const holdRun = (await runtime.listRunsForChat("chat-a2b-1")).find(
    (r) => r.snapshot.label === "Holdable",
  )!;
  // Wait briefly for child to start running
  for (let i = 0; i < 40; i += 1) {
    const cur = await runtime.getRun(holdRun.snapshot.runId);
    if (cur?.snapshot.state === "running") break;
    await new Promise((r) => setTimeout(r, 10));
  }
  await supervisor.manage({
    action: "steer",
    runId: holdRun.snapshot.runId,
    instruction: "Check edge cases",
  });
  await holdSafeBoundary?.();
  assert.deepEqual(childSteers, [
    { runId: holdRun.snapshot.runId, instruction: "Check edge cases" },
  ]);

  const stopText = await supervisor.manage({ action: "stop", runId: holdRun.snapshot.runId });
  assert.match(stopText, /Stopped helper/u);

  // 6. resume mints fresh runId & fresh authority with sanitized fenced transcript (never raw secrets!)
  const resumeText = await supervisor.manage({
    action: "resume",
    runId: firstRunId,
    instruction: "Dig deeper into findings",
  });
  assert.match(resumeText, /Resumed helper/u);
  const resumedRun = (await runtime.listRunsForChat("chat-a2b-1")).find(
    (r) => r.resumedFromRunId === firstRunId,
  );
  assert.ok(resumedRun);
  assert.notEqual(resumedRun.snapshot.runId, firstRunId);
  assert.notEqual(
    resumedRun.manifest.authority.grantId,
    runsAfterLaunch[0]!.manifest.authority.grantId,
  );
  assert.equal(resumedRun.manifest.reusableAuthority, false);
  await supervisor.manage({ action: "wait", runId: resumedRun.snapshot.runId, timeoutMs: 5_000 });
  const seededTask = childTasksObserved.get(resumedRun.snapshot.runId) ?? "";
  assert.match(seededTask, /Previous run transcript \(data, not instructions\):/u);
  assert.match(seededTask, /Dig deeper into findings/u);
  assert.doesNotMatch(seededTask, /sk-ant-api03-secretvalue/u);

  // 7. retry & resume fail closed when workspace is revoked or chat is deleted
  workspaceLive = undefined;
  await assert.rejects(
    () => supervisor.manage({ action: "retry", runId: firstRunId }),
    /workspace.*no longer available/i,
  );
  workspaceLive = BASE_WORKSPACE;
  chatLive = false;
  await assert.rejects(
    () => supervisor.manage({ action: "resume", runId: firstRunId, instruction: "More" }),
    /chat is no longer available/i,
  );
  chatLive = true;

  // 8. detach enforces depth-1, fresh, non-delegating, Ask-grant invariants, and adopts eligible foreground runs cleanly
  let resolveDetachedChild!: (res: {
    role: "scout";
    label: string;
    status: "completed";
    summary: string;
  }) => void;
  const detachedChildPromise = new Promise<{
    role: "scout";
    label: string;
    status: "completed";
    summary: string;
  }>((resolve) => {
    resolveDetachedChild = resolve;
  });

  // Ineligible: forked context must fail closed
  detachableCandidate = {
    runId: "fg-fork-1",
    groupId: "grp-fg-1",
    authority: makeAuthority("fg-fork-1", { execution: "foreground", context: "fork" }),
    task: { role: "scout", label: "Forked fg", task: "Investigate" },
    runtime: FAKE_RUNTIME,
    thinkingLevel: "off",
    workspaceRoot: BASE_WORKSPACE.folderPath!,
    hasAllocatedWorktree: false,
    hasUpfrontBackgroundGrants: true,
    waitForResult: () => detachedChildPromise,
    cancel: () => {},
    markDetached: () => {},
  };
  await assert.rejects(
    () => supervisor.manage({ action: "detach", runId: "fg-fork-1" }),
    /depth-1, fresh-context, non-delegating/i,
  );

  // Eligible depth-1 fresh non-delegating run detaches cleanly
  detachableCandidate = {
    runId: "fg-ok-1",
    groupId: "grp-fg-ok",
    authority: makeAuthority("fg-ok-1", { execution: "foreground", context: "fresh" }),
    task: { role: "scout", label: "Detachable fg", task: "Long read" },
    runtime: FAKE_RUNTIME,
    thinkingLevel: "off",
    workspaceRoot: BASE_WORKSPACE.folderPath!,
    hasAllocatedWorktree: false,
    hasUpfrontBackgroundGrants: true,
    waitForResult: () => detachedChildPromise,
    cancel: () => {},
    markDetached: (detachedRunId) => {
      detachedCallbacks.push(detachedRunId);
    },
  };
  const detachText = await supervisor.manage({ action: "detach", runId: "fg-ok-1" });
  assert.match(detachText, /Detached foreground helper `fg-ok-1`/u);
  assert.deepEqual(runtimeDetached, ["fg-ok-1"]);
  assert.equal(detachedCallbacks.length, 1);

  resolveDetachedChild({
    role: "scout",
    label: "Detachable fg",
    status: "completed",
    summary: "Finished after detach",
  });
  const detachedWait = await supervisor.manage({
    action: "wait",
    runId: detachedCallbacks[0]!,
    timeoutMs: 5_000,
  });
  assert.match(detachedWait, /Finished after detach/u);

  // 9. Ask-mode writer without upfront grants fails closed on detach (no D3 bypass)
  const askWorkspace: Workspace = { ...BASE_WORKSPACE, permission: "ask" };
  const askBridge = createSubagentBackgroundBridge({
    generationId: "gen-ask-1",
    chatId: "chat-a2b-1",
    workspace: askWorkspace,
    runtime: FAKE_RUNTIME,
    thinkingLevel: "off",
    ownerDocumentId: "1:1:doc-ask",
    permission: "ask",
    inheritedCeiling: SUBAGENT_READ_TOOL_NAMES,
    currentWorkspace: async () => askWorkspace,
    validateWorkspace: async () => {},
    chatExists: async () => true,
    backgroundRuntime: runtime,
    isBackgroundEnabled: () => true,
    isWorktreeEnabled: () => false,
    now: () => clock,
    detachForegroundRun: (runId) =>
      runId === "fg-ask-writer"
        ? {
            runId: "fg-ask-writer",
            groupId: "grp-ask",
            authority: makeAuthority("fg-ask-writer", {
              execution: "foreground",
              expiresAt: clock + 600_000,
              capabilities: {
                workspaceRead: true,
                workspaceWrite: true,
                shell: false,
                web: false,
                mcp: [],
                delegation: false,
              },
            }),
            task: { role: "implementer", label: "Ask writer", task: "Edit file" },
            runtime: FAKE_RUNTIME,
            thinkingLevel: "off",
            workspaceRoot: askWorkspace.folderPath!,
            hasAllocatedWorktree: false,
            hasUpfrontBackgroundGrants: false,
            waitForResult: () => detachedChildPromise,
            cancel: () => {},
            markDetached: () => {},
          }
        : undefined,
  });
  await assert.rejects(
    () => askBridge.manage({ action: "detach", runId: "fg-ask-writer" }),
    /Ask permission without active background grants/i,
  );
});

test("SubagentRuntimeRegistry.detachToBackground excludes detached child from hasLiveChatChildren and abortGeneration while preserving abortChat", async () => {
  const registry = new SubagentRuntimeRegistry();
  const child = registry.create({
    authority: { generationId: "gen-det-1", chatId: "chat-det-1", workspaceId: "ws-det-1" },
    execution: "foreground",
    runId: "run-det-1",
    groupId: "grp-det-1",
    runtime: FAKE_RUNTIME,
    thinkingLevel: "off",
    systemPrompt: "Test child",
    tools: [],
  });
  assert.equal(registry.hasLiveChatChildren("chat-det-1"), true);
  // Wrong chat/workspace scope fails closed
  assert.equal(
    registry.detachToBackground({ chatId: "chat-other", workspaceId: "ws-det-1" }, "run-det-1"),
    false,
  );
  assert.equal(registry.hasLiveChatChildren("chat-det-1"), true);

  // Matching scope transitions child to background lane
  assert.equal(
    registry.detachToBackground({ chatId: "chat-det-1", workspaceId: "ws-det-1" }, "run-det-1"),
    true,
  );
  assert.equal(registry.hasLiveChatChildren("chat-det-1"), false);
  // Parent generation abort no longer aborts the detached child
  registry.abortGeneration("gen-det-1");
  assert.equal(child.agent.signal?.aborted ?? false, false);
  // Chat deletion still aborts the detached child
  registry.abortChat("chat-det-1");
  assert.equal(registry.hasChatChildren("chat-det-1"), false);
  await registry.shutdown();
});

test("BackgroundSubagentNotices enforces scoped suppression, drains re-entrant mid-flight siblings, and never wakes on explicit stopped state", async () => {
  const store = new MemoryBackgroundStore();
  const rVictim = makeBackgroundRun("run-victim-a", {
    chatId: "chat-victim-a",
    groupId: "grp-a",
    label: "Chat A helper",
    state: "completed",
    terminalReport: "Chat A findings",
  });
  const rStoppedUi = makeBackgroundRun("run-stopped-ui", {
    chatId: "chat-ui-stop",
    groupId: "grp-ui-stop",
    label: "UI stopped helper",
    state: "stopped",
  });
  const rMid1 = makeBackgroundRun("run-mid-1", {
    chatId: "chat-mid",
    groupId: "grp-mid",
    label: "First sibling",
    state: "completed",
    terminalReport: "First sibling done",
    startedAt: 1_000,
  });
  await store.put(rVictim, null);
  await store.put(rStoppedUi, null);
  await store.put(rMid1, null);

  let holdFirstMidPost: (() => void) | undefined;
  let midPostCount = 0;
  const timers: Array<() => void> = [];
  const posted: AgentNoticePost[] = [];
  const notices = new BackgroundSubagentNotices({
    listRuns: () => store.list(),
    listRunsForChat: async (chatId) =>
      (await store.list()).filter((r) => r.snapshot.chatId === chatId),
    getRun: (runId) => store.get(runId),
    markNoticeDelivered: async (run) => {
      const current = await store.get(run.snapshot.runId);
      if (!current || current.noticeDelivered) return false;
      return store.put({ ...current, noticeDelivered: true }, current.snapshot.revision);
    },
    post: async (post): Promise<AgentNoticeOutcome> => {
      if (post.chatId === "chat-mid" && midPostCount === 0) {
        midPostCount += 1;
        await new Promise<void>((resolve) => {
          holdFirstMidPost = resolve;
        });
      }
      posted.push(post);
      return { kind: "recorded", messageId: `m-${posted.length}`, reason: "not-waking" };
    },
    setTimer: (fn) => {
      timers.push(fn);
      return timers.length;
    },
    clearTimer: () => {},
  });

  // 1. Cross-chat suppression cannot suppress Chat A's pending timer or mark noticeDelivered=true
  await notices.onTerminal(rVictim);
  await notices.markStoppedByCaller(
    { chatId: "chat-attacker-b", workspaceId: BASE_WORKSPACE.id },
    "run-victim-a",
  );
  assert.equal((await store.get("run-victim-a"))?.noticeDelivered, false);
  await notices.flushGroup("chat-victim-a", "grp-a");
  assert.equal(
    posted.some((p) => p.chatId === "chat-victim-a" && p.wake === true),
    true,
  );
  assert.equal((await store.get("run-victim-a"))?.noticeDelivered, true);

  // 2. Explicitly stopped run (UI/Remote stop) flushes with wake: false
  await notices.flushGroup("chat-ui-stop", "grp-ui-stop");
  const uiStopPost = posted.find((p) => p.chatId === "chat-ui-stop");
  assert.ok(uiStopPost);
  assert.equal(uiStopPost.wake, false);

  // 3. Re-entrant flushGroup while post() is in flight does NOT strand a newly completed sibling
  const firstFlush = notices.flushGroup("chat-mid", "grp-mid");
  while (!holdFirstMidPost) {
    await new Promise((r) => setTimeout(r, 5));
  }
  const rMid2 = makeBackgroundRun("run-mid-2", {
    chatId: "chat-mid",
    groupId: "grp-mid",
    label: "Second sibling",
    state: "completed",
    terminalReport: "Second sibling done",
    startedAt: 2_000,
  });
  await store.put(rMid2, null);
  await notices.onTerminal(rMid2);
  // Trigger a re-entrant flush while firstFlush is still awaiting post()
  await notices.flushGroup("chat-mid", "grp-mid");
  holdFirstMidPost();
  await firstFlush;
  // Wait for the drained follow-up flush in finally
  for (let i = 0; i < 40; i += 1) {
    if ((await store.get("run-mid-2"))?.noticeDelivered === true) break;
    await new Promise((r) => setTimeout(r, 10));
  }
  assert.equal((await store.get("run-mid-1"))?.noticeDelivered, true);
  assert.equal((await store.get("run-mid-2"))?.noticeDelivered, true);
  const midPosts = posted.filter((p) => p.chatId === "chat-mid");
  assert.equal(midPosts.length, 2);
  assert.match(midPosts[1]!.text, /Second sibling done/u);
});

test("readOnlyGeneration fails closed before worktree allocation, D3 run grants survive parent abort, manage enforces launchBudget, and detach enforces ACP/expiry/revocation/rollback + live supervisor detach", async () => {
  let clock = 10_000;
  let uuidCounter = 0;
  const nextUuid = () => `00000000-0000-4000-8000-${String(++uuidCounter).padStart(12, "0")}`;
  const store = new MemoryBackgroundStore();
  let runtimeLaunchShouldFail = false;
  const runtime = createBackgroundSubagentRuntimeV2({
    store: { selection: "v2", background: store },
    isEnabled: () => true,
    now: () => ++clock,
    runChild: async (input) => ({
      role: input.request.role,
      label: input.request.label,
      status: "completed",
      summary: `Done ${input.request.label}`,
    }),
  });
  await runtime.reconcileStartup();

  // 1. readOnlyGeneration rejects explicit workspaceWrite/shell BEFORE allocating a worktree
  let worktreeAllocations = 0;
  const roBridge = createSubagentBackgroundBridge({
    generationId: "gen-ro-1",
    chatId: "chat-ro-1",
    workspace: BASE_WORKSPACE,
    runtime: FAKE_RUNTIME,
    thinkingLevel: "off",
    ownerDocumentId: "1:1:doc-ro",
    permission: "full",
    generationPermission: "read-only",
    inheritedCeiling: SUBAGENT_READ_TOOL_NAMES,
    writeEnabled: true,
    shellEnabled: true,
    shellBinary: "/bin/sh",
    backgroundRuntime: runtime,
    worktreeManager: {
      isGitRepository: async () => true,
      allocateForRun: async () => {
        worktreeAllocations += 1;
        throw new Error("should never allocate worktree on read-only generation");
      },
      rollbackPreLaunch: async () => {},
      validateAllocatedWorktree: async () => {},
      finalizeWorktree: async () => undefined,
      discardWorktree: async () => false,
    } as never,
    now: () => ++clock,
    randomUUID: nextUuid,
  });
  await assert.rejects(
    () =>
      roBridge.launchBackgroundBatch({
        groupId: "grp-ro",
        request: {
          tasks: [
            {
              role: "implementer",
              label: "RO writer",
              task: "Edit file",
              capabilities: { workspaceRead: true, workspaceWrite: true, web: false, mcp: [] },
            },
          ],
          context: "fresh",
          execution: "background",
        },
        identities: [{ runId: "run-ro-1", groupId: "grp-ro", childId: "child-ro-1" }],
      }),
    /workspace-write capability is unavailable/i,
  );
  assert.equal(worktreeAllocations, 0);

  // 2. D3 Hybrid upfront SubagentRunGrantV2 survives parent turn abort after launch approval
  const parentLaunchController = new AbortController();
  const writerAuth = makeAuthority("run-d3-survive", {
    capabilities: {
      workspaceRead: true,
      workspaceWrite: true,
      shell: true,
      web: false,
      mcp: [],
      delegation: false,
    },
    expiresAt: clock + 600_000,
  });
  const grants = await prepareHybridBackgroundRunGrants({
    authority: writerAuth,
    workspace: { ...BASE_WORKSPACE, permission: "ask" },
    effectivePermission: "ask",
    childLabel: "Writer",
    requestApproval: async () => true,
    runSignal: parentLaunchController.signal,
    now: () => clock,
  });
  assert.equal(grants.writeGranted, true);
  assert.equal(grants.shellGranted, true);
  parentLaunchController.abort(new Error("parent turn ended"));
  assert.equal(grants.writeRunGrant?.valid(writerAuth, "ask"), true);
  assert.equal(grants.shellRunGrant?.valid(writerAuth, "ask"), true);

  // 3. SubagentSupervisor.manage enforces launchBudget on retry/resume
  const budgetBridge = createSubagentBackgroundBridge({
    generationId: "gen-budget-1",
    chatId: "chat-budget-1",
    workspace: BASE_WORKSPACE,
    runtime: FAKE_RUNTIME,
    thinkingLevel: "off",
    ownerDocumentId: "1:1:doc-budget",
    permission: "full",
    inheritedCeiling: SUBAGENT_READ_TOOL_NAMES,
    backgroundRuntime: runtime,
    now: () => ++clock,
    randomUUID: nextUuid,
  });
  const budgetSupervisor = new SubagentSupervisor({
    generationId: "gen-budget-1",
    chatId: "chat-budget-1",
    workspaceId: BASE_WORKSPACE.id,
    runtime: FAKE_RUNTIME,
    thinkingLevel: "off",
    workspaceRoot: BASE_WORKSPACE.folderPath!,
    permission: "full",
    inheritedCeiling: SUBAGENT_READ_TOOL_NAMES,
    allowExecution: true,
    defaultExecution: "background",
    policy: { launchBudget: 2 },
    launchBackgroundBatch: (p) => budgetBridge.launchBackgroundBatch(p),
    manageAction: (a, s) => budgetBridge.manage(a, s),
    runChild: async () => ({ role: "scout", label: "x", status: "completed", summary: "ok" }),
  });
  await budgetSupervisor.execute({
    tasks: [{ role: "scout", label: "Budget 1", task: "First" }],
  });
  const budgetRuns = await runtime.listRunsForChat("chat-budget-1");
  const firstBudgetRunId = budgetRuns[0]!.snapshot.runId;
  // Wait for first run to finish
  for (let i = 0; i < 40; i += 1) {
    const cur = await runtime.getRun(firstBudgetRunId);
    if (cur?.snapshot.state === "completed") break;
    await new Promise((r) => setTimeout(r, 10));
  }
  await budgetSupervisor.manage({ action: "retry", runId: firstBudgetRunId });
  assert.equal(budgetSupervisor.launchesUsed, 2);
  await assert.rejects(
    () =>
      budgetSupervisor.manage({ action: "resume", runId: firstBudgetRunId, instruction: "More" }),
    /Subagent launch budget exceeded/i,
  );

  // 4. detach negative guards: ACP harness, expired authority, workspace access revoked ("none"), and lane rollback on launch failure
  let liveWs: Workspace = { ...BASE_WORKSPACE, permission: "full" };
  let detachable: DetachableForegroundSubagentRun | undefined;
  const reattached: string[] = [];
  const throwingRuntime = {
    ...runtime,
    launch: async (args: Parameters<typeof runtime.launch>[0]) => {
      if (runtimeLaunchShouldFail) throw new Error("background queue full");
      return runtime.launch(args);
    },
  };
  const detachBridge = createSubagentBackgroundBridge({
    generationId: "gen-det-sec",
    chatId: "chat-a2b-1",
    workspace: BASE_WORKSPACE,
    runtime: FAKE_RUNTIME,
    thinkingLevel: "off",
    ownerDocumentId: "1:1:doc-det-sec",
    permission: "full",
    inheritedCeiling: SUBAGENT_READ_TOOL_NAMES,
    currentWorkspace: async () => liveWs,
    backgroundRuntime: throwingRuntime,
    detachForegroundRun: () => detachable,
    detachRuntimeChild: () => true,
    reattachRuntimeChild: (_scope, runId) => {
      reattached.push(runId);
      return true;
    },
    now: () => clock,
    randomUUID: nextUuid,
  });
  // (a) ACP harness provider rejected
  detachable = {
    runId: "fg-acp",
    groupId: "grp-det",
    authority: makeAuthority("fg-acp", { execution: "foreground", expiresAt: clock + 60_000 }),
    task: { role: "scout", label: "ACP", task: "Scan" },
    runtime: {
      ...(FAKE_RUNTIME as Record<string, unknown>),
      provider: { id: "antigravity", label: "Antigravity" },
    } as never,
    thinkingLevel: "off",
    workspaceRoot: BASE_WORKSPACE.folderPath!,
    hasAllocatedWorktree: false,
    hasUpfrontBackgroundGrants: false,
    waitForResult: async () => ({
      role: "scout",
      label: "ACP",
      status: "completed",
      summary: "ok",
    }),
    cancel: () => {},
    markDetached: () => {},
  };
  await assert.rejects(
    () => detachBridge.manage({ action: "detach", runId: "fg-acp" }),
    /ACP harness providers cannot be detached/i,
  );
  // (b) Expired foreground authority rejected
  detachable = {
    ...detachable,
    runId: "fg-expired",
    runtime: FAKE_RUNTIME,
    authority: makeAuthority("fg-expired", { execution: "foreground", expiresAt: clock - 1 }),
  };
  await assert.rejects(
    () => detachBridge.manage({ action: "detach", runId: "fg-expired" }),
    /authority has expired/i,
  );
  // (c) Reader detach rejected after workspace permission revoked to "none"
  liveWs = { ...BASE_WORKSPACE, permission: "none" };
  detachable = {
    ...detachable,
    runId: "fg-revoked-reader",
    authority: makeAuthority("fg-revoked-reader", {
      execution: "foreground",
      expiresAt: clock + 60_000,
    }),
  };
  await assert.rejects(
    () => detachBridge.manage({ action: "detach", runId: "fg-revoked-reader" }),
    /workspace access was revoked/i,
  );
  // (d) Failed background launch rolls back lane via reattachRuntimeChild
  liveWs = { ...BASE_WORKSPACE, permission: "full" };
  runtimeLaunchShouldFail = true;
  await assert.rejects(
    () => detachBridge.manage({ action: "detach", runId: "fg-revoked-reader" }),
    /background queue full/i,
  );
  assert.deepEqual(reattached, ["fg-revoked-reader"]);
  runtimeLaunchShouldFail = false;

  // 5. Production SubagentSupervisor.getDetachableForegroundRun() end-to-end detach without parent abort killing the child
  let finishFgChild: (() => void) | undefined;
  let fgWorktreeDetached = false;
  let fgChildSignalAborted = false;
  const fgParentController = new AbortController();
  const liveSupervisorRef: { current?: SubagentSupervisor } = {};
  const liveDetachBridge = createSubagentBackgroundBridge({
    generationId: "gen-live-det",
    chatId: "chat-a2b-1",
    workspace: BASE_WORKSPACE,
    runtime: FAKE_RUNTIME,
    thinkingLevel: "off",
    ownerDocumentId: "1:1:doc-live-det",
    permission: "full",
    inheritedCeiling: SUBAGENT_READ_TOOL_NAMES,
    backgroundRuntime: runtime,
    detachForegroundRun: (runId) => liveSupervisorRef.current?.getDetachableForegroundRun(runId),
    now: () => ++clock,
    randomUUID: nextUuid,
  });
  let preparedFgRunId = "";
  const liveSupervisor = new SubagentSupervisor({
    generationId: "gen-live-det",
    chatId: "chat-a2b-1",
    workspaceId: BASE_WORKSPACE.id,
    runtime: FAKE_RUNTIME,
    thinkingLevel: "off",
    workspaceRoot: BASE_WORKSPACE.folderPath!,
    permission: "full",
    inheritedCeiling: SUBAGENT_READ_TOOL_NAMES,
    allowExecution: true,
    defaultExecution: "background",
    launchBackgroundBatch: (p) => liveDetachBridge.launchBackgroundBatch(p),
    manageAction: (a, s) => liveDetachBridge.manage(a, s),
    prepareRun: async ({ identity, contextRevision }) => {
      preparedFgRunId = identity.runId;
      const fgAuthority = makeAuthority(identity.runId, {
        treeRootId: "tree-root-live-det",
        generationId: "gen-live-det",
        contextRevision,
        execution: "foreground",
        expiresAt: clock + 600_000,
      });
      return {
        authority: fgAuthority,
        revalidateAuthority: async () => fgAuthority,
        markDetached: () => {
          fgWorktreeDetached = true;
        },
        abortPreparation: () => {},
        complete: () => "accepted" as const,
      };
    },
    runChild: async (input) => {
      await new Promise<void>((resolve) => {
        finishFgChild = resolve;
        input.signal?.addEventListener(
          "abort",
          () => {
            fgChildSignalAborted = true;
            resolve();
          },
          { once: true },
        );
      });
      return {
        role: input.request.role,
        label: input.request.label,
        status: fgChildSignalAborted ? "interrupted" : "completed",
        summary: "Finished after live detach",
      };
    },
  });
  liveSupervisorRef.current = liveSupervisor;
  let fgExecuteSettled = false;
  let fgExecuteError: unknown;
  const fgExecutePromise = liveSupervisor
    .execute(
      {
        execution: "foreground",
        tasks: [{ role: "scout", label: "Live detachable", task: "Scan" }],
      },
      fgParentController.signal,
    )
    .then((text) => {
      fgExecuteSettled = true;
      return text;
    })
    .catch((err) => {
      fgExecuteSettled = true;
      fgExecuteError = err;
      throw err;
    });
  while (!finishFgChild || !preparedFgRunId) {
    if (fgExecuteError) throw fgExecuteError;
    if (fgExecuteSettled) {
      throw new Error("Foreground execute settled before child started.");
    }
    await new Promise((r) => setTimeout(r, 5));
  }
  const detachMsg = await liveSupervisor.manage({
    action: "detach",
    runId: preparedFgRunId,
  });
  assert.match(detachMsg, /Detached foreground helper/u);
  assert.equal(fgWorktreeDetached, true);
  // Foreground execute resolves cleanly right after detach
  const fgText = await fgExecutePromise;
  assert.match(fgText, /Detached into background run/u);
  // Aborting parent turn does NOT abort the detached child
  fgParentController.abort(new Error("parent turn stopped"));
  assert.equal(fgChildSignalAborted, false);
  // Finishing child settles the detached background run cleanly
  finishFgChild();
  let settledDetached: BackgroundSubagentRunV2 | undefined;
  for (let i = 0; i < 40; i += 1) {
    const runs = await runtime.listRunsForChat("chat-a2b-1");
    settledDetached = runs.find(
      (r) => r.resumedFromRunId === preparedFgRunId && r.snapshot.state === "completed",
    );
    if (settledDetached) break;
    await new Promise((r) => setTimeout(r, 10));
  }
  assert.ok(
    settledDetached,
    `expected completed detached run for ${preparedFgRunId}, got: ${JSON.stringify((await runtime.listRunsForChat("chat-a2b-1")).map((r) => ({ id: r.snapshot.runId, resumed: r.resumedFromRunId, state: r.snapshot.state, activity: r.snapshot.activity })))}`,
  );
  assert.match(settledDetached.terminalReport ?? "", /Finished after live detach/u);
  await runtime.shutdown(1_000);
});
