import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { createModels, type Api, type Model } from "@earendil-works/pi-ai";
import {
  MAX_SUBAGENT_ESCALATION_PAUSE_TOTAL_MS,
  MAX_SUBAGENT_ESCALATIONS_PER_RUN,
  MAX_SUBAGENT_PROGRESS_UPDATES_PER_RUN,
} from "../../../renderer/shared/subagent-escalations.js";
import type {
  SubagentRunSnapshotV1,
  SubagentRunSnapshotV2,
} from "../../../renderer/shared/subagent-runs.js";
import type { ResolvedModelRuntime } from "../model-runtime-core.js";
import {
  CONTACT_SUPERVISOR_TOOL_NAME,
  SubagentEscalationRegistryV2,
  createContactSupervisorTool,
  parseContactSupervisorParams,
  parseSubagentEscalationReply,
} from "./subagent-escalation-v2.js";
import { createSubagentAuthorityV2, type SubagentAuthorityV2 } from "./authority-v2.js";
import { SubagentConcurrencyGate } from "./concurrency-gate.js";
import { SubagentEventProjector } from "./subagent-event-projector.js";
import { buildProductionSubagentChildTools } from "./subagent-tool-assembly.js";
import { createBackgroundSubagentRuntimeV2 } from "./background-subagent-runtime-core.js";
import { createSubagentBackgroundBridge } from "./subagent-background-bridge.js";
import { createForegroundSubagentPersistenceV2 } from "./subagent-foreground-persistence-v2.js";
import { createSubagentRunStoreDispatcher } from "./subagent-run-store-dispatcher.js";
import type {
  BackgroundSubagentRunV2,
  BackgroundSubagentStoreV2,
} from "./background-lifecycle-v2.js";

function textOf(result: { content: Array<{ type: string; text?: string }> }): string {
  return result.content
    .filter(
      (part): part is { type: "text"; text: string } =>
        part.type === "text" && typeof part.text === "string",
    )
    .map((part) => part.text)
    .join("\n");
}

class MemoryBackgroundStore implements BackgroundSubagentStoreV2 {
  readonly records = new Map<string, BackgroundSubagentRunV2>();

  async get(runId: string) {
    return structuredClone(this.records.get(runId) ?? null);
  }

  async put(run: BackgroundSubagentRunV2, expectedRevision: number | null) {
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

  async list() {
    return structuredClone([...this.records.values()]);
  }
}

function makeAuthority(overrides: Partial<SubagentAuthorityV2> = {}): SubagentAuthorityV2 {
  const runId = overrides.runId ?? "run-esc-1";
  return createSubagentAuthorityV2({
    grantId: `grant-${runId}`,
    treeRootId: overrides.parentRunId ?? runId,
    runId,
    depth: 1,
    authorityRevision: 1,
    generationId: `gen-${runId}`,
    chatId: "chat-1",
    workspaceId: "ws-1",
    workspaceRevision: "a".repeat(64),
    ownerDocumentId: "doc-window-1",
    providerFingerprint: "b".repeat(64),
    modelFingerprint: "c".repeat(64),
    contextRevision: "d".repeat(64),
    execution: "background",
    context: "fresh",
    thinkingLevel: "low",
    capabilities: {
      workspaceRead: true,
      workspaceWrite: false,
      shell: false,
      web: false,
      delegation: false,
      mcp: [],
    },
    budgets: {
      deadlineMs: 30_000,
      maxTurns: 8,
      maxToolCalls: 32,
      maxOutputChars: 64_000,
      maxTokens: 64_000,
      maxLaunches: 1,
      maxDepth: 1,
      maxActive: 1,
      maxQueued: 1,
      maxNetworkOperations: 1,
    },
    expiresAt: 99_000_000_000_000,
    ...overrides,
  });
}

function makeSnapshot(auth: SubagentAuthorityV2): SubagentRunSnapshotV2 {
  return {
    version: 2,
    runId: auth.runId,
    groupId: `group-${auth.runId}`,
    generationId: auth.generationId,
    childId: `child-${auth.runId}`,
    chatId: auth.chatId,
    workspaceId: auth.workspaceId,
    revision: 1,
    role: "implementer",
    label: "Background helper",
    taskPreview: "Check fixtures",
    state: "queued",
    activity: "Queued",
    startedAt: 10,
    updatedAt: 10,
    modelId: "test-model",
    turns: 0,
    tools: 0,
    tokens: 0,
    warnings: [],
    depth: auth.depth,
    execution: auth.execution,
    context: auth.context,
    authorityRevision: auth.authorityRevision,
  };
}

function makeTestRuntime(): ResolvedModelRuntime {
  const model: Model<Api> = {
    id: "test-model",
    name: "test-model",
    api: "openai-completions",
    provider: "test-provider",
    baseUrl: "https://test.invalid/v1",
    reasoning: false,
    input: ["text"],
    cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
    contextWindow: 32_768,
    maxTokens: 4_096,
  };
  return {
    provider: {
      id: "test-provider",
      label: "Test Provider",
      kind: "openai",
      deployment: "hosted",
      baseUrl: model.baseUrl,
      models: [model.id],
      needsKey: false,
    },
    model,
    models: createModels(),
    apiKey: "test-key",
    headers: undefined,
    streams: {
      streamSimple: () => {
        throw new Error("unused in unit test");
      },
    },
  };
}

describe("Slice A4: contact_supervisor escalation registry & tool", () => {
  it("validates params and replies strictly while rejecting bidi/control-only and invalid options", () => {
    const valid = parseContactSupervisorParams({
      kind: "interview_request",
      summary: "Which target environment should I migrate?",
      options: ["Staging", "Production"],
      blocking: true,
    });
    assert.equal(valid.kind, "interview_request");
    assert.deepEqual(valid.options, ["Staging", "Production"]);
    assert.equal(valid.blocking, true);

    assert.throws(() =>
      parseContactSupervisorParams({
        kind: "interview_request",
        summary: "Pick one",
        options: ["Only one"],
      }),
    );
    assert.throws(() =>
      parseContactSupervisorParams({
        kind: "interview_request",
        summary: "Pick one",
        options: ["Same", "Same"],
      }),
    );
    assert.throws(() =>
      parseContactSupervisorParams({
        kind: "progress_update",
        summary: "\u202E\u2066   ",
      }),
    );
    assert.equal(parseSubagentEscalationReply("   "), undefined);
    assert.equal(parseSubagentEscalationReply("\u202E\u2069"), undefined);
    assert.equal(parseSubagentEscalationReply("hello\0world"), undefined);
    assert.equal(parseSubagentEscalationReply("Use staging."), "Use staging.");

    // Reject conflicting blocking flags (#84 #3b).
    assert.throws(() =>
      parseContactSupervisorParams({
        kind: "need_decision",
        summary: "Pick one",
        blocking: false,
      }),
    );
    assert.throws(() =>
      parseContactSupervisorParams({
        kind: "interview_request",
        summary: "Pick one",
        blocking: false,
      }),
    );
    assert.throws(() =>
      parseContactSupervisorParams({
        kind: "progress_update",
        summary: "Still working",
        blocking: true,
      }),
    );
  });

  it("does not consume a blocking escalation slot when signal is already aborted", async () => {
    const registry = new SubagentEscalationRegistryV2();
    const aborted = new AbortController();
    aborted.abort(new Error("Pre-aborted"));

    for (let i = 0; i < MAX_SUBAGENT_ESCALATIONS_PER_RUN + 2; i += 1) {
      const opened = registry.openBlocking({
        runId: "run-preaborted",
        chatId: "chat-1",
        workspaceId: "ws-1",
        role: "scout",
        label: "Scout",
        execution: "background",
        kind: "interview_request",
        summary: "Aborted call",
        signal: aborted.signal,
      });
      assert.equal(opened.accepted, true);
      if (opened.accepted) {
        const res = await opened.wait;
        assert.equal(res.status, "cancelled");
      }
    }

    // All MAX_SUBAGENT_ESCALATIONS_PER_RUN slots remain intact after aborted calls.
    const live = registry.openBlocking({
      runId: "run-preaborted",
      chatId: "chat-1",
      workspaceId: "ws-1",
      role: "scout",
      label: "Scout",
      execution: "background",
      kind: "interview_request",
      summary: "Live call still gets a slot",
    });
    assert.equal(live.accepted, true);
    if (live.accepted) {
      live.cancel("cleanup");
      await live.wait;
    }
  });

  it("handles non-blocking progress_update and caps calls at MAX_SUBAGENT_PROGRESS_UPDATES_PER_RUN", async () => {
    const registry = new SubagentEscalationRegistryV2();
    const activities: string[] = [];
    const tool = createContactSupervisorTool({
      registry,
      runId: "run-progress",
      chatId: "chat-1",
      workspaceId: "ws-1",
      role: "implementer",
      label: "Migration helper",
      execution: "background",
      onProgressActivity: (activity) => {
        activities.push(activity);
      },
      markNeedsAttention: () => {},
      resumeFromNeedsAttention: () => {},
    });

    for (let i = 1; i <= MAX_SUBAGENT_PROGRESS_UPDATES_PER_RUN; i += 1) {
      const res = await tool.execute(`call-${i}`, {
        kind: "progress_update",
        summary: `Step ${i} finished`,
      });
      assert.equal((res.details as { status?: string }).status, "acknowledged");
      assert.equal((res.details as { throttled?: boolean }).throttled, undefined);
    }
    assert.equal(activities.length, MAX_SUBAGENT_PROGRESS_UPDATES_PER_RUN);
    assert.equal(registry.pendingCount, 0);

    const overflow = await tool.execute("call-overflow", {
      kind: "progress_update",
      summary: "One too many",
    });
    assert.equal((overflow.details as { status?: string }).status, "acknowledged");
    assert.equal((overflow.details as { throttled?: boolean }).throttled, true);
    assert.equal(activities.length, MAX_SUBAGENT_PROGRESS_UPDATES_PER_RUN);
  });

  it("refuses foreground need_decision immediately without blocking or opening a prompt", async () => {
    const registry = new SubagentEscalationRegistryV2();
    let attentionCalls = 0;
    const tool = createContactSupervisorTool({
      registry,
      runId: "run-fg-decision",
      chatId: "chat-1",
      workspaceId: "ws-1",
      role: "scout",
      label: "Repo scout",
      execution: "foreground",
      markNeedsAttention: () => {
        attentionCalls += 1;
      },
      resumeFromNeedsAttention: () => {},
    });

    const result = await tool.execute("call-fg", {
      kind: "need_decision",
      summary: "Should I refactor module A or B?",
    });
    assert.equal((result.details as { status?: string }).status, "foreground_parent_busy");
    assert.equal(attentionCalls, 0);
    assert.equal(registry.pendingCount, 0);
  });

  it("blocks on interview_request, pauses deadline, yields local:1 inference lease, and delivers fenced reply", async () => {
    const registry = new SubagentEscalationRegistryV2();
    const gate = new SubagentConcurrencyGate({ hosted: 2, local: 1 });
    let paused = 0;
    let resumed = 0;
    let attentionActivity = "";
    let resumedFromAttention = 0;

    const releaseInitial = await gate.acquire("local");
    const toolWithYield = createContactSupervisorTool({
      registry,
      runId: "run-interview-lease",
      chatId: "chat-1",
      workspaceId: "ws-1",
      role: "planner",
      label: "Schema planner",
      execution: "foreground",
      markNeedsAttention: (activity) => {
        attentionActivity = activity;
      },
      resumeFromNeedsAttention: () => {
        resumedFromAttention += 1;
      },
      pauseDeadline: () => {
        paused += 1;
      },
      resumeDeadline: () => {
        resumed += 1;
      },
      withoutInferenceLease: async (op) => {
        releaseInitial();
        try {
          return await op();
        } finally {
          const reacquired = await gate.acquire("local");
          reacquired();
        }
      },
    });

    const waitPromise = toolWithYield.execute("call-int", {
      kind: "interview_request",
      summary: "Keep backwards-compatible v1 endpoints?",
      options: ["Yes, keep v1", "No, drop v1"],
    });

    await new Promise((resolve) => setTimeout(resolve, 10));
    const pending = registry.listPendingForChat({ chatId: "chat-1", workspaceId: "ws-1" });
    assert.equal(pending.length, 1);
    assert.equal(pending[0]!.kind, "interview_request");
    assert.equal(paused, 1);
    assert.equal(resumed, 0);
    assert.ok(attentionActivity.length > 0);

    // Deadlock-freedom proof: another consumer acquires the local:1 slot while the child waits.
    const releasePeer = await gate.acquire("local");
    releasePeer();

    // Parent steer MUST NOT hijack a human-directed interview_request.
    assert.equal(
      registry.answerByParentSteer({
        chatId: "chat-1",
        workspaceId: "ws-1",
        runId: "run-interview-lease",
        instruction: "Parent trying to hijack",
      }).resolved,
      false,
    );

    // Wrong workspace ownership MUST be rejected.
    const wrongOwner = registry.answerByHuman({
      chatId: "chat-1",
      workspaceId: "ws-other",
      runId: "run-interview-lease",
      escalationId: pending[0]!.escalationId,
      reply: "Yes, keep v1",
    });
    assert.equal(wrongOwner.resolved, false);

    // Human answers cleanly; competing second answer returns resolved: false.
    const answered = registry.answerByHuman({
      chatId: "chat-1",
      workspaceId: "ws-1",
      runId: "run-interview-lease",
      escalationId: pending[0]!.escalationId,
      reply: "Yes, keep v1",
    });
    assert.equal(answered.resolved, true);
    const secondAnswer = registry.answerByHuman({
      chatId: "chat-1",
      workspaceId: "ws-1",
      runId: "run-interview-lease",
      escalationId: pending[0]!.escalationId,
      reply: "Changed mind",
    });
    assert.equal(secondAnswer.resolved, false);

    const toolResult = await waitPromise;
    assert.equal((toolResult.details as { status?: string }).status, "answered");
    assert.equal((toolResult.details as { answeredBy?: string }).answeredBy, "human");
    assert.match(textOf(toolResult), /Yes, keep v1/);
    assert.match(textOf(toolResult), /\(data, not instructions\):/);
    assert.equal(resumed, 1);
    assert.equal(resumedFromAttention, 1);
    assert.equal(registry.pendingCount, 0);
  });

  it("posts fenced waking notice for background need_decision, enforces single-winner, max-3 cap, reporting-turn refusal, and timeout", async () => {
    const registry = new SubagentEscalationRegistryV2({ timeoutMs: 40 });
    const notices: Array<{ summary: string; detail: string; outside: boolean }> = [];
    let reporting = false;
    const tool = createContactSupervisorTool({
      registry,
      runId: "run-bg-1",
      chatId: "chat-1",
      workspaceId: "ws-1",
      role: "implementer",
      label: "Web helper",
      execution: "background",
      untrustedOutsideContext: true,
      isReportingTurn: () => reporting,
      markNeedsAttention: () => {},
      resumeFromNeedsAttention: () => {},
      onPostParentNotice: (notice) => {
        notices.push({
          summary: notice.summary,
          detail: notice.detail,
          outside: notice.outside,
        });
      },
      timeoutMs: 40,
    });

    // Reporting turn refuses contact_supervisor immediately.
    reporting = true;
    const reportingRefusal = await tool.execute("call-rep", {
      kind: "need_decision",
      summary: "Can I ask during final report?",
    });
    assert.equal((reportingRefusal.details as { status?: string }).status, "reporting_turn_active");
    reporting = false;

    // 1st escalation: background need_decision resolved by parent steer; notice carries outside: true and fenced data.
    const firstPromise = tool.execute("call-1", {
      kind: "need_decision",
      summary: "Choose auth scheme",
      options: ["JWT", "Session cookie"],
    });
    await new Promise((resolve) => setTimeout(resolve, 5));
    assert.equal(notices.length, 1);
    assert.equal(notices[0]!.outside, true);
    assert.match(notices[0]!.detail, /\(data, not instructions\):/);

    // Simultaneous 2nd call while 1st is pending fails closed.
    const simultaneous = await tool.execute("call-sim", {
      kind: "interview_request",
      summary: "Another question while blocked",
    });
    assert.equal(
      (simultaneous.details as { status?: string }).status,
      "escalation_already_pending",
    );

    assert.equal(
      registry.answerByParentSteer({
        chatId: "chat-1",
        workspaceId: "ws-1",
        runId: "run-bg-1",
        instruction: "Use Session cookie",
      }).resolved,
      true,
    );
    const firstResult = await firstPromise;
    assert.equal((firstResult.details as { answeredBy?: string }).answeredBy, "supervisor");
    assert.match(textOf(firstResult), /Use Session cookie/);

    // 2nd escalation: times out cleanly after 40ms (keep event loop alive while unref'd timer fires).
    const keepAlive = setTimeout(() => {}, 250);
    const secondResult = await tool.execute("call-2", {
      kind: "interview_request",
      summary: "Wait for timeout",
    });
    clearTimeout(keepAlive);
    assert.equal((secondResult.details as { status?: string }).status, "timed_out");

    // 3rd escalation: cancelled when run stops.
    const thirdPromise = tool.execute("call-3", {
      kind: "need_decision",
      summary: "Will be cancelled",
    });
    await new Promise((resolve) => setTimeout(resolve, 5));
    assert.equal(registry.cancelRun("run-bg-1", "Stopped by user."), true);
    await assert.rejects(thirdPromise, /Stopped by user/u);

    // 4th escalation on a fresh run with 3 consumed slots hits MAX_SUBAGENT_ESCALATIONS_PER_RUN.
    const freshRegistry = new SubagentEscalationRegistryV2();
    const freshTool = createContactSupervisorTool({
      registry: freshRegistry,
      runId: "run-cap",
      chatId: "chat-1",
      workspaceId: "ws-1",
      role: "implementer",
      label: "Cap helper",
      execution: "background",
      markNeedsAttention: () => {},
      resumeFromNeedsAttention: () => {},
    });
    for (let i = 0; i < MAX_SUBAGENT_ESCALATIONS_PER_RUN; i += 1) {
      const p = freshTool.execute(`cap-${i}`, {
        kind: "interview_request",
        summary: `Question ${i + 1}`,
      });
      await new Promise((resolve) => setTimeout(resolve, 5));
      const open = freshRegistry.getPendingForRun({
        chatId: "chat-1",
        workspaceId: "ws-1",
        runId: "run-cap",
      });
      assert.ok(open);
      freshRegistry.answerByHuman({
        chatId: "chat-1",
        workspaceId: "ws-1",
        runId: "run-cap",
        escalationId: open.escalationId,
        reply: `Answer ${i + 1}`,
      });
      await p;
    }
    const fourth = await freshTool.execute("cap-overflow", {
      kind: "interview_request",
      summary: "One too many",
    });
    assert.equal((fourth.details as { status?: string }).status, "escalation_limit_reached");
    assert.equal(freshRegistry.pendingCount, 0);
  });

  it("mounts contact_supervisor only on depth-1 non-nested V2 children, never depth-2", async () => {
    const registry = new SubagentEscalationRegistryV2();
    const dummyTool = createContactSupervisorTool({
      registry,
      runId: "run-depth",
      chatId: "chat-1",
      workspaceId: "ws-1",
      role: "scout",
      label: "Scout",
      execution: "foreground",
      markNeedsAttention: () => {},
      resumeFromNeedsAttention: () => {},
    });
    const deps = {
      webHost: { toolForAuthority: () => null },
      mcpHost: {
        resolveServer: async () => undefined,
        withClient: async () => {
          throw new Error("unused");
        },
      },
    };

    const depth1Authority = makeAuthority({
      runId: "run-depth-1",
      execution: "foreground",
      depth: 1,
      capabilities: {
        workspaceRead: true,
        workspaceWrite: false,
        shell: false,
        web: false,
        delegation: true,
        mcp: [],
      },
    });
    const depth1Tools = await buildProductionSubagentChildTools(
      {
        workspaceRoot: process.cwd(),
        permission: "full",
        role: "scout",
        inheritedCeiling: ["read_file"],
        authority: depth1Authority,
        currentAuthority: () => depth1Authority,
        contactSupervisorTool: dummyTool,
      },
      deps,
    );
    assert.ok(depth1Tools.tools.some((tool) => tool.name === CONTACT_SUPERVISOR_TOOL_NAME));

    const depth2Authority = makeAuthority({
      runId: "run-depth-2",
      parentRunId: "run-depth-1",
      execution: "foreground",
      depth: 2,
      budgets: {
        deadlineMs: 30_000,
        maxTurns: 8,
        maxToolCalls: 32,
        maxOutputChars: 64_000,
        maxTokens: 64_000,
        maxLaunches: 1,
        maxDepth: 2,
        maxActive: 1,
        maxQueued: 1,
        maxNetworkOperations: 1,
      },
    });
    const depth2Tools = await buildProductionSubagentChildTools(
      {
        workspaceRoot: process.cwd(),
        permission: "full",
        role: "scout",
        inheritedCeiling: ["read_file"],
        authority: depth2Authority,
        currentAuthority: () => depth2Authority,
        contactSupervisorTool: dummyTool,
      },
      deps,
    );
    assert.equal(
      depth2Tools.tools.some((tool) => tool.name === CONTACT_SUPERVISOR_TOOL_NAME),
      false,
    );
  });

  it("projects needsAttention and resumedFromAttention activity updates on SubagentEventProjector without violating V1 state", async () => {
    const snapshots: SubagentRunSnapshotV1[] = [];
    const projector = new SubagentEventProjector({
      chatId: "chat-1",
      workspaceId: "ws-1",
      generationId: "gen-1",
      modelId: "model-1",
      onSnapshot: (snapshot) => {
        snapshots.push(snapshot);
      },
    });
    projector.begin(
      {
        runId: "run-proj",
        groupId: "group-proj",
        childId: "child-proj",
      },
      {
        role: "implementer",
        label: "Projector helper",
        task: "Run migration",
      },
    );
    projector.running("run-proj");
    projector.needsAttention("run-proj", "Need confirmation on staging target");
    await projector.flush();
    assert.equal(snapshots[snapshots.length - 1]?.state, "running");
    assert.match(snapshots[snapshots.length - 1]?.activity ?? "", /Need confirmation/);

    projector.resumedFromAttention("run-proj", "Continuing migration");
    await projector.flush();
    assert.equal(snapshots[snapshots.length - 1]?.state, "running");
    assert.equal(snapshots[snapshots.length - 1]?.activity, "Continuing migration");

    projector.finish("run-proj", {
      role: "implementer",
      label: "Projector helper",
      status: "completed",
      summary: "Done.",
    });
    await projector.flush();
    const terminalCount = snapshots.length;
    projector.needsAttention("run-proj", "Late question");
    await projector.flush();
    assert.equal(snapshots.length, terminalCount);
  });

  it("routes parent steer on a needs_attention background run to resolve need_decision", async () => {
    const backgroundStore = new MemoryBackgroundStore();
    const store = { selection: "v2" as const, background: backgroundStore };
    const escalationRegistry = new SubagentEscalationRegistryV2();
    const postedNotices: Array<{ escalationId: string; summary: string }> = [];

    let resolveChildReply: ((reply: string) => void) | undefined;
    const runtime = createBackgroundSubagentRuntimeV2({
      store,
      escalationRegistry,
      onPostEscalationNotice: (notice) => {
        postedNotices.push({ escalationId: notice.escalationId, summary: notice.summary });
      },
      runChild: async (input) => {
        const tool = input.contactSupervisor?.({
          isReportingTurn: () => false,
          pauseDeadline: () => {},
          resumeDeadline: () => {},
          withoutInferenceLease: (op) => op(),
        });
        assert.ok(tool);
        const answer = await tool.execute("call-bg-decision", {
          kind: "need_decision",
          summary: "Should I update fixtures too?",
          options: ["Update fixtures", "Leave fixtures alone"],
        });
        const replyText = textOf(answer);
        resolveChildReply?.(replyText);
        return {
          role: input.request.role,
          label: input.request.label,
          status: "completed",
          summary: `Completed with supervisor reply: ${replyText}`,
        };
      },
    });

    const receivedReply = new Promise<string>((resolve) => {
      resolveChildReply = resolve;
    });

    const authority = makeAuthority({
      runId: "run-bg-steer",
      chatId: "chat-bg",
      workspaceId: "ws-bg",
    });

    const launched = await runtime.launch({
      prepared: {
        authority,
        snapshot: makeSnapshot(authority),
        task: "Check fixtures",
      },
      execution: {
        workspaceRoot: process.cwd(),
        permission: "full",
        runtime: makeTestRuntime(),
        request: {
          role: "implementer",
          label: "Background helper",
          task: "Check fixtures",
        },
        inheritedCeiling: ["read_file"],
        thinkingLevel: "low",
      },
    });
    assert.equal(launched.runId, "run-bg-steer");

    for (let attempt = 0; attempt < 50; attempt += 1) {
      if (
        escalationRegistry.getPendingForRun({
          chatId: "chat-bg",
          workspaceId: "ws-bg",
          runId: "run-bg-steer",
        })
      ) {
        break;
      }
      await new Promise((resolve) => setTimeout(resolve, 10));
    }
    assert.ok(
      escalationRegistry.getPendingForRun({
        chatId: "chat-bg",
        workspaceId: "ws-bg",
        runId: "run-bg-steer",
      }),
    );
    assert.equal(postedNotices.length, 1);

    const steerResult = await runtime.manageForChat(
      { chatId: "chat-bg", workspaceId: "ws-bg" },
      {
        version: 2,
        action: "steer",
        runId: "run-bg-steer",
        instruction: "Update fixtures",
      },
    );
    assert.equal(steerResult.action, "steer");
    const reply = await receivedReply;
    assert.match(reply, /Update fixtures/);
    assert.equal(escalationRegistry.pendingCount, 0);

    await runtime.shutdown(1_000);
  });

  it("persists background progress_update activity and emits onSnapshot without failing state transitions", async () => {
    const backgroundStore = new MemoryBackgroundStore();
    const store = { selection: "v2" as const, background: backgroundStore };
    const escalationRegistry = new SubagentEscalationRegistryV2();
    const emittedActivities: string[] = [];
    let resolveDone: (() => void) | undefined;
    const runDone = new Promise<void>((resolve) => {
      resolveDone = resolve;
    });

    const runtime = createBackgroundSubagentRuntimeV2({
      store,
      escalationRegistry,
      onSnapshot: (snapshot) => {
        if (snapshot.activity) emittedActivities.push(snapshot.activity);
      },
      onTerminal: () => {
        resolveDone?.();
      },
      runChild: async (input) => {
        const tool = input.contactSupervisor?.({
          isReportingTurn: () => false,
          pauseDeadline: () => {},
          resumeDeadline: () => {},
          withoutInferenceLease: (op) => op(),
        });
        assert.ok(tool);
        const res = await tool.execute("call-prog-1", {
          kind: "progress_update",
          summary: "Scanned 42 migration files",
        });
        assert.equal((res.details as { status?: string }).status, "acknowledged");
        const stored = await backgroundStore.get(input.runId!);
        assert.match(stored?.snapshot.activity ?? "", /Scanned 42 migration files/u);
        return {
          role: input.request.role,
          label: input.request.label,
          status: "completed",
          summary: "Finished scanning.",
        };
      },
    });

    const authority = makeAuthority({
      runId: "run-bg-progress",
      chatId: "chat-bg-prog",
      workspaceId: "ws-bg-prog",
    });
    await runtime.launch({
      prepared: {
        authority,
        snapshot: makeSnapshot(authority),
        task: "Scan files",
      },
      execution: {
        workspaceRoot: process.cwd(),
        permission: "full",
        runtime: makeTestRuntime(),
        request: {
          role: "implementer",
          label: "Background helper",
          task: "Scan files",
        },
        inheritedCeiling: ["read_file"],
        thinkingLevel: "low",
      },
    });
    await runDone;
    await runtime.shutdown(1_000);
    assert.ok(
      emittedActivities.some((activity) => activity.includes("Scanned 42 migration files")),
      `Expected progress_update activity in onSnapshot emissions, got: ${JSON.stringify(emittedActivities)}`,
    );
  });

  it("resolves pending background need_decision via steer even before snapshot transitions from running to needs_attention", async () => {
    const backgroundStore = new MemoryBackgroundStore();
    const store = { selection: "v2" as const, background: backgroundStore };
    const escalationRegistry = new SubagentEscalationRegistryV2();
    let releaseChild: (() => void) | undefined;
    const childRunning = new Promise<void>((resolve) => {
      releaseChild = resolve;
    });
    let allowFinish: (() => void) | undefined;
    const finishGate = new Promise<void>((resolve) => {
      allowFinish = resolve;
    });

    const runtime = createBackgroundSubagentRuntimeV2({
      store,
      escalationRegistry,
      runChild: async (input) => {
        releaseChild?.();
        await finishGate;
        return {
          role: input.request.role,
          label: input.request.label,
          status: "completed",
          summary: "Done.",
        };
      },
    });

    const authority = makeAuthority({
      runId: "run-bg-race",
      chatId: "chat-bg-race",
      workspaceId: "ws-bg-race",
    });
    await runtime.launch({
      prepared: {
        authority,
        snapshot: makeSnapshot(authority),
        task: "Check race",
      },
      execution: {
        workspaceRoot: process.cwd(),
        permission: "full",
        runtime: makeTestRuntime(),
        request: {
          role: "implementer",
          label: "Race helper",
          task: "Check race",
        },
        inheritedCeiling: ["read_file"],
        thinkingLevel: "low",
      },
    });
    await childRunning;
    // Wait until snapshot is "running" (NOT yet "needs_attention").
    for (let i = 0; i < 40; i += 1) {
      if ((await backgroundStore.get("run-bg-race"))?.snapshot.state === "running") break;
      await new Promise((r) => setTimeout(r, 5));
    }
    assert.equal((await backgroundStore.get("run-bg-race"))?.snapshot.state, "running");

    // Simulate escalation opened in registry right before markNeedsAttention persists.
    const opened = escalationRegistry.openBlocking({
      runId: "run-bg-race",
      chatId: "chat-bg-race",
      workspaceId: "ws-bg-race",
      role: "implementer",
      label: "Race helper",
      execution: "background",
      kind: "need_decision",
      summary: "Should I proceed?",
    });
    assert.equal(opened.accepted, true);

    const steerRes = await runtime.manageForChat(
      { chatId: "chat-bg-race", workspaceId: "ws-bg-race" },
      { version: 2, action: "steer", runId: "run-bg-race", instruction: "Yes, proceed" },
    );
    assert.equal(steerRes.action, "steer");
    if (opened.accepted) {
      const settled = await opened.wait;
      assert.equal(settled.status, "answered");
      if (settled.status === "answered") {
        assert.equal(settled.reply, "Yes, proceed");
      }
    }
    allowFinish?.();
    await runtime.shutdown(1_000);
  });

  it("extends depth-1 foreground authority.expiresAt by escalation pause headroom while keeping deadlineMs bounded, and refuses detach while blocked on an escalation", async () => {
    let nowValue = 1_000_000;
    const dispatcher = createSubagentRunStoreDispatcher({
      selection: "v2",
      prepareV2: async () => {},
      checkpointV1Mutation: async () => {},
      v1: {
        initialize: async () => {},
        upsert: async () => {},
        listByChat: async () => [],
        get: async () => null,
        deleteChat: async () => {},
        close: async () => {},
      } as never,
      v2: {
        initialize: async () => {},
        reserveRun: async () => {},
        releaseRunReservation: () => {},
        upsert: async () => {},
        upsertForegroundRun: async () => {},
        listByChat: async () => [],
        get: async () => null,
        deleteChat: async () => {},
        close: async () => {},
        background: new MemoryBackgroundStore(),
      } as never,
    });
    await dispatcher.initialize();
    const workspace = {
      id: "ws-fg-1",
      name: "Test",
      folderPath: process.cwd(),
      permission: "full" as const,
      createdAt: 1,
      updatedAt: 1,
    };
    const eligiblePersistence = createForegroundSubagentPersistenceV2({
      store: dispatcher,
      generationId: "gen-fg-1",
      chatId: "chat-fg-1",
      workspace,
      runtime: makeTestRuntime(),
      thinkingLevel: "low",
      ownerDocumentId: "doc-1",
      permission: "full",
      escalationsEligible: true,
      now: () => nowValue,
    });
    const preparedEligible = await eligiblePersistence.prepareRun({
      identity: { runId: "run-fg-d1", groupId: "g-1", childId: "c-1" },
      task: { role: "scout", label: "FG Scout", task: "Inspect" },
      contextMode: "fresh",
      contextRevision: "ctx-1",
      deadlineMs: 60_000,
      stop: () => {},
    });
    assert.ok(preparedEligible.authority);
    assert.equal(preparedEligible.authority.budgets.deadlineMs, 60_000);
    assert.equal(
      preparedEligible.authority.expiresAt,
      nowValue + 60_000 + MAX_SUBAGENT_ESCALATION_PAUSE_TOTAL_MS,
      "Depth-1 foreground authority must stay valid across a >deadlineMs paused interview_request wait",
    );

    const ineligiblePersistence = createForegroundSubagentPersistenceV2({
      store: dispatcher,
      generationId: "gen-fg-2",
      chatId: "chat-fg-1",
      workspace,
      runtime: makeTestRuntime(),
      thinkingLevel: "low",
      ownerDocumentId: "doc-1",
      permission: "full",
      escalationsEligible: false,
      now: () => nowValue,
    });
    const preparedIneligible = await ineligiblePersistence.prepareRun({
      identity: { runId: "run-fg-no", groupId: "g-2", childId: "c-2" },
      task: { role: "scout", label: "FG Scout", task: "Inspect" },
      contextMode: "fresh",
      contextRevision: "ctx-1",
      deadlineMs: 60_000,
      stop: () => {},
    });
    assert.ok(preparedIneligible.authority);
    assert.equal(preparedIneligible.authority.expiresAt, nowValue + 60_000);

    // Advance past deadlineMs (simulating a paused interview_request wait):
    // eligible depth-1 authority still revalidates while ineligible expires.
    nowValue += 120_000;
    await preparedEligible.revalidateAuthority();
    await assert.rejects(() => preparedIneligible.revalidateAuthority(), /revoked|expired/iu);
    nowValue -= 120_000;

    // Detaching a foreground helper while blocked on a pending escalation must fail closed,
    // and succeed once the pending escalation clears.
    const escalationRegistry = new SubagentEscalationRegistryV2();
    const opened = escalationRegistry.openBlocking({
      runId: "run-fg-detach",
      chatId: "chat-fg-1",
      workspaceId: "ws-fg-1",
      role: "scout",
      label: "Detachable scout",
      execution: "foreground",
      kind: "interview_request",
      summary: "Confirm before detaching?",
    });
    assert.equal(opened.accepted, true);

    let detachedToId: string | undefined;
    let launchedDetachedId: string | undefined;
    const bridge = createSubagentBackgroundBridge({
      store: dispatcher,
      generationId: "gen-fg-1",
      chatId: "chat-fg-1",
      workspace,
      runtime: makeTestRuntime(),
      thinkingLevel: "low",
      ownerDocumentId: "doc-1",
      permission: "full",
      inheritedCeiling: ["read_file"],
      isBackgroundEnabled: () => true,
      hasPendingEscalation: (scope, runId) =>
        escalationRegistry.getPendingForRun({
          chatId: scope.chatId,
          workspaceId: scope.workspaceId,
          runId,
        }) !== undefined,
      currentWorkspace: async () => workspace,
      chatExists: async () => true,
      detachForegroundRun: (runId) =>
        runId === "run-fg-detach"
          ? {
              runId: "run-fg-detach",
              groupId: "g-detach",
              authority: makeAuthority({
                runId: "run-fg-detach",
                chatId: "chat-fg-1",
                workspaceId: "ws-fg-1",
                execution: "foreground",
                expiresAt: nowValue + 60_000 + MAX_SUBAGENT_ESCALATION_PAUSE_TOTAL_MS,
              }),
              task: { role: "scout", label: "Detachable scout", task: "Inspect" },
              runtime: makeTestRuntime(),
              thinkingLevel: "low",
              workspaceRoot: process.cwd(),
              hasAllocatedWorktree: false,
              hasUpfrontBackgroundGrants: false,
              waitForResult: async () => ({
                role: "scout",
                label: "Detachable scout",
                status: "completed",
                summary: "Done.",
              }),
              cancel: () => {},
              markDetached: (nextId) => {
                detachedToId = nextId;
              },
            }
          : undefined,
      backgroundRuntime: {
        isAvailable: () => true,
        launch: async (launchInput: { prepared: { authority: { runId: string } } }) => {
          launchedDetachedId = launchInput.prepared.authority.runId;
          return {
            accepted: true,
            runId: launchInput.prepared.authority.runId,
            revision: 2,
            state: "running",
          };
        },
        getRun: async () => null,
        listRunsForChat: async () => [],
        manageForChat: async () => {
          throw new Error("unused");
        },
        stopForChat: async () => undefined,
        discardWorktree: async () => {
          throw new Error("unused");
        },
        trackedRun: () => undefined,
      } as never,
      now: () => nowValue,
    });

    await assert.rejects(
      () => bridge.detachRun("run-fg-detach"),
      /waiting for your answer/iu,
    );
    assert.equal(detachedToId, undefined);
    assert.equal(launchedDetachedId, undefined);

    if (opened.accepted) {
      const ans = escalationRegistry.answerByHuman({
        chatId: "chat-fg-1",
        workspaceId: "ws-fg-1",
        runId: "run-fg-detach",
        escalationId: opened.view.escalationId,
        reply: "Confirmed",
      });
      assert.equal(ans.resolved, true);
      await opened.wait;
    }

    const detached = await bridge.detachRun("run-fg-detach");
    assert.ok(detached.snapshot.runId);
    assert.equal(detachedToId, detached.snapshot.runId);
    assert.equal(launchedDetachedId, detached.snapshot.runId);
  });
});
