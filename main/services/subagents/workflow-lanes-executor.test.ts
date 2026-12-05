import test from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createModels } from "@earendil-works/pi-ai";
import { createSubagentAuthorityV2 } from "./authority-v2.js";
import { SubagentTreeBudgetLedgerV2 } from "./subagent-nesting-core.js";
import { parseSubagentPipelineRequest } from "./workflow-lanes-core.js";
import {
  executeWorkflowLanes,
  formatWorkflowPipelineToolResult,
} from "./workflow-lanes-executor.js";
import { createSubagentTool } from "./subagent-tool.js";
import { SubagentSupervisor } from "./subagent-supervisor-core.js";
import { createForegroundSubagentPersistenceV2 } from "./subagent-foreground-persistence-v2.js";
import { SubagentEventProjector } from "./subagent-event-projector.js";
import { MAX_SUBAGENT_TOOL_RESULT_CHARS } from "./contracts.js";
import { SUBAGENT_FORK_MODE_V2_FEATURE_FLAG } from "./feature-flag.js";
import { readPrunedForkOverflowSidecar } from "./forked-context-pruned.js";
import type { ResolvedModelRuntime } from "../model-runtime-core.js";
import type { ProductionSubagentRunStore } from "./subagent-run-store-production.js";
import type { Workspace } from "../types.js";
import {
  subagentRunSnapshotUpdateIsMonotonic,
  type SubagentRunSnapshotV2,
  type SubagentWorktreeSummary,
} from "../../../renderer/shared/subagent-runs.js";

const TEST_WORKSPACE: Workspace = {
  id: "ws-wf",
  name: "Repo",
  folderPath: "/tmp/aiden-wf-repo",
  permission: "full",
  createdAt: 1,
  updatedAt: 1,
};

function testFixedCeiling() {
  return Object.freeze({
    workspace: Object.freeze({
      generationId: "gen-wf-1",
      chatId: "chat-wf-1",
      workspaceId: "ws-wf",
      workspaceRevision: "ws-wf:full",
      ownerDocumentId: "doc-wf-1",
    }),
    runtime: Object.freeze({
      providerFingerprint: "anthropic:anthropic-messages",
      modelFingerprint: "anthropic/claude-sonnet-4-6",
      execution: "foreground" as const,
      thinkingLevel: "off" as const,
    }),
    context: Object.freeze({
      mode: "fresh" as const,
      revision: "fresh-rev-1",
      maxInputTokens: 200_000,
    }),
  });
}

function makeStageAuthority(input: {
  runId: string;
  treeRootId: string;
  workspaceRevision: string;
  workspaceWrite: boolean;
  shell: boolean;
}) {
  return createSubagentAuthorityV2({
    runId: input.runId,
    grantId: `grant-${input.runId}`,
    treeRootId: input.treeRootId,
    generationId: "gen-wf-1",
    chatId: "chat-wf-1",
    workspaceId: "ws-wf",
    workspaceRevision: input.workspaceRevision,
    ownerDocumentId: "doc-wf-1",
    providerFingerprint: "anthropic:anthropic-messages",
    modelFingerprint: "anthropic/claude-sonnet-4-6",
    thinkingLevel: "off",
    depth: 1,
    execution: "foreground",
    context: "fresh",
    contextRevision: "fresh-rev-1",
    authorityRevision: 1,
    expiresAt: 60_000,
    capabilities: {
      workspaceRead: true,
      workspaceWrite: input.workspaceWrite,
      shell: input.shell,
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
  });
}

test("executeWorkflowLanes fans out stage 0 concurrently, debits one shared budget ledger, and isolates blocked lane without cancelling sibling lanes", async () => {
  const pipeline = parseSubagentPipelineRequest(
    {
      label: "Dual-lane check",
      concurrency: 2,
      failFast: false,
      lanes: [
        {
          laneId: "lane-a",
          stages: [
            { key: "impl", role: "implementer", task: "Build A" },
            { key: "review", role: "reviewer", task: "Review A", handoff: "previous_summary" },
            { key: "fix", role: "implementer", task: "Fix A", handoff: "previous_summary" },
          ],
        },
        {
          laneId: "lane-b",
          stages: [
            { key: "scout", role: "scout", task: "Scout B" },
            { key: "plan", role: "planner", task: "Plan B", handoff: "previous_summary" },
          ],
        },
      ],
    },
    { allowPipelines: true },
  );

  const ledger = new SubagentTreeBudgetLedgerV2("tree-shared-1", {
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

  let activeCount = 0;
  let peakConcurrency = 0;
  const launchedKeys: string[] = [];
  const skippedRecords: Array<{ laneId: string; stageKey: string; blockedByStageKey: string }> = [];
  const handoffPrompts = new Map<string, string>();

  const result = await executeWorkflowLanes({
    workflowId: "wf-dual-1",
    chatId: "chat-wf-1",
    workspace: TEST_WORKSPACE,
    pipeline,
    fixedCeiling: testFixedCeiling(),
    ledger,
    onStageSkipped: ({ lane, stage, blockedByStageKey }) => {
      skippedRecords.push({ laneId: lane.laneId, stageKey: stage.key, blockedByStageKey });
    },
    prepareStage: async (ctx) => {
      handoffPrompts.set(`${ctx.lane.laneId}:${ctx.stage.key}`, ctx.promptText);
      const isWriter = ctx.stage.role === "implementer";
      return {
        runId: ctx.runId,
        authority: makeStageAuthority({
          runId: ctx.runId,
          treeRootId: "tree-shared-1",
          workspaceRevision: "ws-wf:full",
          workspaceWrite: isWriter,
          shell: isWriter,
        }),
        toolNames: isWriter ? ["read_file", "write_file"] : ["read_file"],
        deployment: "hosted",
        execute: async () => {
          launchedKeys.push(`${ctx.lane.laneId}:${ctx.stage.key}`);
          activeCount += 1;
          peakConcurrency = Math.max(peakConcurrency, activeCount);
          await new Promise((resolve) => setTimeout(resolve, 15));
          activeCount -= 1;
          if (ctx.lane.laneId === "lane-a" && ctx.stage.key === "review") {
            return {
              result: {
                role: ctx.stage.role,
                label: ctx.stage.label,
                status: "completed",
                summary: "Found critical blocker in API handler",
                structuredOutputStatus: "valid",
                structuredOutput: { verdict: "blocked", reason: "Missing auth check" },
              },
              usage: {
                tokens: 1_000,
                toolCalls: 2,
                outputChars: 50,
                turns: 1,
                networkOperations: 0,
              },
            };
          }
          return {
            result: {
              role: ctx.stage.role,
              label: ctx.stage.label,
              status: "completed",
              summary: `Completed ${ctx.lane.laneId}:${ctx.stage.key}`,
            },
            usage: { tokens: 1_000, toolCalls: 1, outputChars: 40, turns: 1, networkOperations: 0 },
          };
        },
      };
    },
  });

  assert.equal(peakConcurrency, 2, "stage 0 should fan out concurrently across both lanes");
  assert.equal(result.status, "partial");

  // Lane A blocked at review -> fix was NEVER launched and was marked skipped with blockedByStageKey="review".
  const laneA = result.lanes.find((l) => l.laneId === "lane-a")!;
  assert.equal(laneA.status, "blocked");
  assert.equal(laneA.blockedByStageKey, "review");
  assert.equal(launchedKeys.includes("lane-a:fix"), false);
  assert.deepEqual(skippedRecords, [
    { laneId: "lane-a", stageKey: "fix", blockedByStageKey: "review" },
  ]);
  assert.equal(laneA.stages[2]!.status, "skipped");
  assert.equal(laneA.stages[2]!.workflowMeta.laneStatus, "skipped");

  // Sibling Lane B continued unaffected and received data-delimited handoff from stage 0.
  const laneB = result.lanes.find((l) => l.laneId === "lane-b")!;
  assert.equal(laneB.status, "completed");
  assert.match(
    handoffPrompts.get("lane-b:plan") ?? "",
    /<aiden_stage_handoff lane="lane-b" from_stage="scout" mode="previous_summary" untrusted="true">/u,
  );

  // All 4 executed stages debited the ONE shared SubagentTreeBudgetLedgerV2.
  assert.equal(result.budgetSnapshot.launched, 4);
  assert.equal(result.budgetSnapshot.tokens, 4_000);
  assert.equal(result.budgetSnapshot.turns, 4);
});

test("lane-worktree shares ONE worktree across implementer -> reviewer -> fixer, keeps reviewer read-only, validates admission, and preserves dirty worktree on lane block/quit", async () => {
  const pipeline = parseSubagentPipelineRequest(
    {
      isolation: "lane-worktree",
      lanes: [
        {
          laneId: "lane-wt",
          stages: [
            { key: "impl", role: "implementer", task: "Write patch" },
            { key: "review", role: "reviewer", task: "Review patch", handoff: "previous_summary" },
            { key: "fix", role: "implementer", task: "Fix findings", handoff: "previous_summary" },
          ],
        },
      ],
    },
    { allowPipelines: true },
  );

  const ledger = new SubagentTreeBudgetLedgerV2("tree-wt-1", {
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

  let allocateCalls = 0;
  let validateCalls = 0;
  let finalizeCalls = 0;
  let rollbackCalls = 0;
  const stageRoots: string[] = [];
  const stageAuthorities: Array<{ key: string; write: boolean; shell: boolean }> = [];
  const finalizedDuringStage: number[] = [];

  const worktreeSummaryActive: SubagentWorktreeSummary = {
    branch: "aiden/subagent-lane-wt",
    disposition: "active",
    changedFileCount: 0,
    aheadCommitCount: 0,
    changedFiles: [],
  };
  const worktreeSummaryDirty: SubagentWorktreeSummary = {
    branch: "aiden/subagent-lane-wt",
    disposition: "retained_dirty",
    changedFileCount: 1,
    aheadCommitCount: 0,
    changedFiles: ["src/app.ts"],
  };

  const result = await executeWorkflowLanes({
    workflowId: "wf-wt-1",
    chatId: "chat-wf-1",
    workspace: TEST_WORKSPACE,
    pipeline,
    fixedCeiling: testFixedCeiling(),
    ledger,
    isWorktreeEnabled: () => true,
    worktreeManager: {
      isGitRepository: async () => true,
      allocateForRun: async ({ runId, chatId, workspace }) => {
        allocateCalls += 1;
        const wtPath = `/tmp/aiden-wf-worktrees/${runId}`;
        return {
          record: {
            version: 1,
            runId,
            chatId,
            workspaceId: workspace.id,
            managedWorktree: {
              repositoryPath: workspace.folderPath!,
              worktreePath: wtPath,
              branch: "aiden/subagent-lane-wt",
              createdFromHead: "0123456789abcdef0123456789abcdef01234567",
              worktreeGitDir: `${wtPath}/.git`,
              ownershipToken: "tok-1",
              worktreeDevice: 1,
              worktreeInode: 2,
            },
            baseCommitSha: "0123456789abcdef0123456789abcdef01234567",
            createdAt: 1,
            disposition: "active",
            summary: worktreeSummaryActive,
          },
          effectiveWorkspace: { ...workspace, folderPath: wtPath },
          worktreeRoot: wtPath,
          summary: worktreeSummaryActive,
        };
      },
      validateAllocatedWorktree: async () => {
        validateCalls += 1;
      },
      rollbackPreLaunch: async () => {
        rollbackCalls += 1;
        return true;
      },
      finalizeWorktree: async () => {
        finalizeCalls += 1;
        return worktreeSummaryDirty;
      },
    },
    prepareStage: async (ctx) => {
      stageRoots.push(ctx.effectiveWorkspace.folderPath!);
      const isImplementer = ctx.stage.role === "implementer";
      const authority = makeStageAuthority({
        runId: ctx.runId,
        treeRootId: "tree-wt-1",
        workspaceRevision: `${ctx.effectiveWorkspace.folderPath}:full`,
        workspaceWrite: isImplementer,
        shell: isImplementer,
      });
      stageAuthorities.push({
        key: ctx.stage.key,
        write: authority.capabilities.workspaceWrite,
        shell: authority.capabilities.shell,
      });
      return {
        runId: ctx.runId,
        authority,
        toolNames: isImplementer ? ["read_file", "write_file"] : ["read_file"],
        deployment: "hosted",
        execute: async () => {
          finalizedDuringStage.push(finalizeCalls);
          if (ctx.stage.key === "review") {
            return {
              result: {
                role: "reviewer",
                label: "Review",
                status: "completed",
                summary: "Blocking issue remains",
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
              summary: "Wrote patch to lane worktree",
            },
          };
        },
      };
    },
  });

  // Exactly ONE worktree allocated for the entire lane, shared by impl and review, finalized ONCE after lane ends.
  assert.equal(allocateCalls, 1);
  assert.equal(
    validateCalls,
    1,
    "stage 1 must revalidate pinned lane worktree admission before running",
  );
  assert.equal(stageRoots.length, 2);
  assert.equal(stageRoots[0], stageRoots[1]);
  assert.deepEqual(finalizedDuringStage, [0, 0], "worktree must NOT be finalized between stages");
  assert.equal(finalizeCalls, 1, "lane worktree must finalize exactly once after lane settles");
  assert.equal(
    rollbackCalls,
    0,
    "dirty lane worktree must never be rolled back/deleted after stage 0 ran",
  );
  assert.equal(result.lanes[0]!.worktreeSummary?.disposition, "retained_dirty");

  // Positive per-stage authority intersection: reviewer in lane-worktree stays strictly read-only.
  assert.deepEqual(stageAuthorities, [
    { key: "impl", write: true, shell: true },
    { key: "review", write: false, shell: false },
  ]);
});

test("failFast: true cancels sibling lanes when one lane blocks, and defense-in-depth rejects widened reviewer authority", async () => {
  const pipeline = parseSubagentPipelineRequest(
    {
      failFast: true,
      concurrency: 2,
      lanes: [
        { laneId: "fast-fail", stages: [{ key: "s0", role: "reviewer", task: "Fail quickly" }] },
        {
          laneId: "slow-sibling",
          stages: [
            { key: "s0", role: "scout", task: "Slow work" },
            { key: "s1", role: "scout", task: "Never runs" },
          ],
        },
      ],
    },
    { allowPipelines: true },
  );
  const ledger = new SubagentTreeBudgetLedgerV2("tree-ff-1", {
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

  let slowSiblingObservedAbort = false;
  let s1Launched = false;
  let markSlowStarted!: () => void;
  const slowStarted = new Promise<void>((resolve) => {
    markSlowStarted = resolve;
  });
  const result = await executeWorkflowLanes({
    workflowId: "wf-ff-1",
    chatId: "chat-wf-1",
    workspace: TEST_WORKSPACE,
    pipeline,
    fixedCeiling: testFixedCeiling(),
    ledger,
    prepareStage: async (ctx) => ({
      runId: ctx.runId,
      authority: makeStageAuthority({
        runId: ctx.runId,
        treeRootId: "tree-ff-1",
        workspaceRevision: "ws-wf:full",
        workspaceWrite: false,
        shell: false,
      }),
      toolNames: ["read_file"],
      deployment: "hosted",
      execute: async (lease) => {
        if (ctx.lane.laneId === "fast-fail") {
          await slowStarted;
          return {
            result: {
              role: "reviewer",
              label: "Fast fail",
              status: "completed",
              summary: "Blocked",
              structuredOutputStatus: "valid",
              structuredOutput: { verdict: "blocked" },
            },
          };
        }
        if (ctx.stage.key === "s1") s1Launched = true;
        markSlowStarted();
        await new Promise<void>((resolve) => {
          if (lease.signal.aborted) {
            slowSiblingObservedAbort = true;
            resolve();
            return;
          }
          const timer = setTimeout(resolve, 1_000);
          lease.signal.addEventListener(
            "abort",
            () => {
              slowSiblingObservedAbort = true;
              clearTimeout(timer);
              resolve();
            },
            { once: true },
          );
        });
        return {
          result: {
            role: "scout",
            label: "Slow",
            status: lease.signal.aborted ? "interrupted" : "completed",
            summary: "",
          },
        };
      },
    }),
  });

  assert.equal(slowSiblingObservedAbort, true, "failFast must abort active sibling lane");
  assert.equal(s1Launched, false, "aborted sibling lane must not launch downstream stage");
  assert.equal(result.failFast, true);

  // Defense-in-depth: a non-implementer stage erroneously granted workspaceWrite fails closed.
  const badAuthPipeline = parseSubagentPipelineRequest(
    { lanes: [{ laneId: "l1", stages: [{ key: "rev", role: "reviewer", task: "Review" }] }] },
    { allowPipelines: true },
  );
  const badLedger = new SubagentTreeBudgetLedgerV2("tree-bad-1", {
    maxDepth: 1,
    maxLaunches: 8,
    maxActive: 4,
    maxQueued: 8,
    maxTokens: 100_000,
    maxToolCalls: 100,
    maxTurns: 100,
    maxNetworkOperations: 100,
    maxWallTimeMs: 60_000,
    maxOutputChars: 100_000,
  });
  let rolledBack = false;
  const badResult = await executeWorkflowLanes({
    workflowId: "wf-bad-1",
    chatId: "chat-wf-1",
    workspace: TEST_WORKSPACE,
    pipeline: badAuthPipeline,
    fixedCeiling: testFixedCeiling(),
    ledger: badLedger,
    prepareStage: async (ctx) => ({
      runId: ctx.runId,
      authority: makeStageAuthority({
        runId: ctx.runId,
        treeRootId: "tree-bad-1",
        workspaceRevision: "ws-wf:full",
        workspaceWrite: true, // Illegal widening for reviewer!
        shell: false,
      }),
      toolNames: ["read_file", "write_file"],
      deployment: "hosted",
      rollbackPreLaunch: () => {
        rolledBack = true;
      },
      execute: async () => {
        throw new Error("Must never execute widened reviewer");
      },
    }),
  });
  assert.equal(rolledBack, true);
  assert.equal(badResult.lanes[0]!.status, "failed");
});

test("createSubagentTool declares static run_pipeline schema behind pipelinesDeclared and rejects action when disabled", async () => {
  const receivedPipelines: unknown[] = [];
  const enabledTool = createSubagentTool(
    {
      execute: async () => "ok",
      runPipeline: async (pipeline) => {
        receivedPipelines.push(pipeline);
        return JSON.stringify({ status: "completed" });
      },
    },
    [],
    true,
    [],
    true,
    false,
    undefined,
    {
      pipelinesDeclared: true,
      backgroundDeclared: true,
      structuredOutputDeclared: true,
      acceptanceGatesDeclared: true,
      customAgentsDeclared: true,
    },
  );
  const enabledToolSecond = createSubagentTool(
    {
      execute: async () => "ok",
      runPipeline: async () => "ok",
    },
    [{ serverId: "github", tools: ["get_issue"] }],
    true,
    [],
    true,
    false,
    undefined,
    {
      pipelinesDeclared: true,
      backgroundDeclared: true,
      structuredOutputDeclared: true,
      acceptanceGatesDeclared: true,
      customAgentsDeclared: true,
    },
  );
  // Prompt-cache invariance: tool declaration is byte-identical regardless of live MCP inventory.
  assert.equal(
    JSON.stringify(enabledTool.parameters),
    JSON.stringify(enabledToolSecond.parameters),
  );
  assert.equal(enabledTool.description, enabledToolSecond.description);

  const runRes = await enabledTool.execute(
    "call-1",
    {
      action: "run_pipeline",
      pipeline: {
        lanes: [{ laneId: "l1", stages: [{ key: "s0", role: "scout", task: "Check" }] }],
      },
    },
    new AbortController().signal,
  );
  assert.equal(receivedPipelines.length, 1);
  assert.match((runRes.content[0] as { text: string }).text, /completed/u);

  // Extra top-level field on run_pipeline fails closed.
  await assert.rejects(
    () =>
      enabledTool.execute(
        "call-2",
        {
          action: "run_pipeline",
          pipeline: {
            lanes: [{ laneId: "l1", stages: [{ key: "s0", role: "scout", task: "Check" }] }],
          },
          tasks: [],
        },
        new AbortController().signal,
      ),
    /exact fields/u,
  );

  // Disabled tool omits run_pipeline and refuses invocation.
  const disabledTool = createSubagentTool(
    { execute: async () => "ok" },
    [],
    false,
    [],
    false,
    false,
    undefined,
    { pipelinesDeclared: false },
  );
  const actionEnum = (disabledTool.parameters as { properties?: { action?: { enum?: string[] } } })
    .properties?.action?.enum;
  assert.equal(actionEnum?.includes("run_pipeline"), false);
  await assert.rejects(
    () =>
      disabledTool.execute(
        "call-3",
        {
          action: "run_pipeline",
          pipeline: {
            lanes: [{ laneId: "l1", stages: [{ key: "s0", role: "scout", task: "Check" }] }],
          },
        },
        new AbortController().signal,
      ),
    /unavailable/u,
  );
});

function createTestRuntime(): ResolvedModelRuntime {
  return {
    models: createModels(),
    provider: {
      id: "test-provider",
      kind: "openai",
      label: "Test Provider",
      baseUrl: "https://provider.invalid/v1",
      models: ["test-model"],
      needsKey: false,
      deployment: "hosted",
    },
    apiKey: undefined,
    headers: undefined,
    model: {
      id: "test-model",
      name: "Test Model",
      provider: "test-provider",
      api: "openai-completions",
      baseUrl: "https://provider.invalid/v1",
      reasoning: false,
      input: ["text"],
      cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
      contextWindow: 32_000,
      maxTokens: 4_000,
    },
    streams: { streamSimple: (() => undefined) as never },
  };
}

function createMonotonicTestStore(): {
  readonly store: ProductionSubagentRunStore;
  readonly snapshots: Map<string, SubagentRunSnapshotV2>;
} {
  const snapshots = new Map<string, SubagentRunSnapshotV2>();
  const reserved = new Set<string>();
  const store = {
    selection: "v2" as const,
    async reserveRun(runId: string) {
      reserved.add(runId);
    },
    releaseRunReservation(runId: string) {
      reserved.delete(runId);
    },
    async upsert(snapshot: SubagentRunSnapshotV2) {
      const existing = snapshots.get(snapshot.runId);
      if (existing) {
        if (!subagentRunSnapshotUpdateIsMonotonic(existing, snapshot, { allowExactReplay: true })) {
          throw new Error(`Non-monotonic V2 snapshot update for ${snapshot.runId}.`);
        }
      }
      snapshots.set(snapshot.runId, snapshot);
    },
    async upsertAcceptanceRecord() {},
    async loadByChat() {
      return [...snapshots.values()];
    },
    async loadDetail() {
      return undefined;
    },
    async deleteChat() {},
    async flush() {},
    async close() {},
  } as unknown as ProductionSubagentRunStore;
  return { store, snapshots };
}

test("executeWorkflowLanes rejects non-implementer write/shell unconditionally, passes budget-exhausted failed result to onStageSettled, and formatWorkflowPipelineToolResult frames/redacts/bounds output", async () => {
  // 1. Even if a malformed/forged stage object has capabilities.workspaceWrite: true,
  //    assertRoleCannotWidenInLaneWorktree MUST unconditionally reject non-implementer write/shell.
  const basePipeline = parseSubagentPipelineRequest(
    { lanes: [{ laneId: "l1", stages: [{ key: "rev", role: "reviewer", task: "Review" }] }] },
    { allowPipelines: true },
  );
  const forgedPipeline = {
    ...basePipeline,
    lanes: [
      {
        ...basePipeline.lanes[0]!,
        stages: [
          {
            ...basePipeline.lanes[0]!.stages[0]!,
            capabilities: {
              workspaceRead: true,
              workspaceWrite: true,
              shell: true,
              web: false,
              mcp: [],
            },
          },
        ],
      },
    ],
  };
  let rolledBack = false;
  const badRes = await executeWorkflowLanes({
    workflowId: "wf-unconditional",
    chatId: "chat-wf-1",
    workspace: TEST_WORKSPACE,
    pipeline: forgedPipeline,
    fixedCeiling: testFixedCeiling(),
    ledger: new SubagentTreeBudgetLedgerV2("tree-uncond", {
      maxDepth: 1,
      maxLaunches: 4,
      maxActive: 2,
      maxQueued: 4,
      maxTokens: 100_000,
      maxToolCalls: 100,
      maxTurns: 100,
      maxNetworkOperations: 100,
      maxWallTimeMs: 60_000,
      maxOutputChars: 100_000,
    }),
    prepareStage: async (ctx) => ({
      runId: ctx.runId,
      authority: makeStageAuthority({
        runId: ctx.runId,
        treeRootId: "tree-uncond",
        workspaceRevision: "ws-wf:full",
        workspaceWrite: true,
        shell: true,
      }),
      toolNames: ["read_file", "write_file"],
      deployment: "hosted",
      rollbackPreLaunch: () => {
        rolledBack = true;
      },
      execute: async () => ({
        result: {
          role: "reviewer",
          label: "Review",
          status: "completed",
          summary: "should never run",
        },
      }),
    }),
  });
  assert.equal(rolledBack, true);
  assert.equal(badRes.status, "failed");

  // 2. When ledger.consumeUsage throws, onStageSettled receives result.status === "failed" (not stale "completed").
  const tightPipeline = parseSubagentPipelineRequest(
    {
      lanes: [
        {
          laneId: "l1",
          stages: [
            { key: "s0", role: "scout", task: "Run" },
            { key: "s1", role: "planner", task: "Followup" },
          ],
        },
      ],
    },
    { allowPipelines: true },
  );
  let settledStatus: string | undefined;
  let settledMilestone: string | undefined;
  const tightRes = await executeWorkflowLanes({
    workflowId: "wf-budget",
    chatId: "chat-wf-1",
    workspace: TEST_WORKSPACE,
    pipeline: tightPipeline,
    fixedCeiling: testFixedCeiling(),
    ledger: new SubagentTreeBudgetLedgerV2("tree-tight", {
      maxDepth: 1,
      maxLaunches: 4,
      maxActive: 2,
      maxQueued: 4,
      maxTokens: 100, // Exceeded by stage 0 usage (500 tokens).
      maxToolCalls: 100,
      maxTurns: 100,
      maxNetworkOperations: 100,
      maxWallTimeMs: 60_000,
      maxOutputChars: 100_000,
    }),
    prepareStage: async (ctx) => ({
      runId: ctx.runId,
      authority: makeStageAuthority({
        runId: ctx.runId,
        treeRootId: "tree-tight",
        workspaceRevision: "ws-wf:full",
        workspaceWrite: false,
        shell: false,
      }),
      toolNames: ["read_file"],
      deployment: "hosted",
      execute: async () => ({
        result: {
          role: "scout",
          label: "s0",
          status: "completed",
          summary: "Leaked secret sk-proj-1234567890abcdefghijklmnop " + "X".repeat(30_000),
          structuredOutputStatus: "valid",
          structuredOutput: { token: "ghp_1234567890abcdefghijklmnopqrstuvwx" },
        },
        usage: { tokens: 500, toolCalls: 1, outputChars: 10, turns: 1, networkOperations: 0 },
      }),
    }),
    onStageSettled: (record) => {
      settledStatus = record.result.status;
      settledMilestone = record.milestone;
    },
  });
  assert.equal(tightRes.budgetExhausted, true);
  assert.equal(settledStatus, "failed");
  assert.equal(settledMilestone, "lane_blocked");

  // 3. formatWorkflowPipelineToolResult wraps with SECURITY BOUNDARY, redacts secrets, and bounds <= MAX_SUBAGENT_TOOL_RESULT_CHARS.
  const formatted = formatWorkflowPipelineToolResult(tightRes);
  assert.match(formatted, /^SECURITY BOUNDARY:/u);
  assert.doesNotMatch(formatted, /sk-proj-/u);
  assert.doesNotMatch(formatted, /ghp_/u);
  assert.ok(formatted.length <= MAX_SUBAGENT_TOOL_RESULT_CHARS);
});

test("SubagentSupervisor.runPipeline narrows reviewer in lane-worktree with pipeline write+shell capabilities, finalizes stage-0 persisted worktreeSummary, and passes acceptanceAttestationRequired", async () => {
  const { store, snapshots } = createMonotonicTestStore();
  const runtime = createTestRuntime();
  const fullWorkspace: Workspace = { ...TEST_WORKSPACE, permission: "full" };
  let clockMs = 1_000;
  const persistence = createForegroundSubagentPersistenceV2({
    store,
    generationId: "gen-sup-1",
    chatId: "chat-sup-1",
    workspace: fullWorkspace,
    runtime,
    thinkingLevel: "off",
    ownerDocumentId: "doc-sup-1",
    permission: "full",
    writeEnabled: true,
    shellEnabled: true,
    shellBinary: "/bin/zsh",
    requestApproval: async () => true,
    currentWorkspace: async () => fullWorkspace,
    validateWorkspace: async () => {},
    now: () => (clockMs += 10),
  });
  const projector = new SubagentEventProjector({
    generationId: "gen-sup-1",
    chatId: "chat-sup-1",
    workspaceId: fullWorkspace.id,
    modelId: runtime.model.id,
    onSnapshot: (s) => persistence.upsert(s),
    now: () => (clockMs += 10),
  });

  const laneWorktreeRoot = "/tmp/aiden-wf-repo-lane-wt-1";
  const activeSummary: SubagentWorktreeSummary = {
    branch: "aiden/subagent/lane-1",
    disposition: "active",
    changedFileCount: 0,
    aheadCommitCount: 0,
    changedFiles: [],
  };
  const finalizedSummary: SubagentWorktreeSummary = {
    branch: "aiden/subagent/lane-1",
    disposition: "retained_dirty",
    changedFileCount: 2,
    aheadCommitCount: 0,
    changedFiles: ["src/a.ts", "src/b.ts"],
    statLine: "2 files changed",
  };
  const worktreeManager = {
    isGitRepository: async () => true,
    allocateForRun: async ({ runId }: { runId: string }) => ({
      runId,
      worktreePath: laneWorktreeRoot,
      branch: activeSummary.branch,
      effectiveWorkspace: { ...fullWorkspace, folderPath: laneWorktreeRoot },
      summary: activeSummary,
    }),
    validateAllocatedWorktree: async () => undefined,
    finalizeWorktree: async () => finalizedSummary,
    rollbackPreLaunch: async () => undefined,
  };

  const observedCaps = new Map<
    string,
    { write: boolean; shell: boolean; attested?: boolean; root: string }
  >();
  const supervisor = new SubagentSupervisor({
    generationId: "gen-sup-1",
    chatId: "chat-sup-1",
    workspaceId: fullWorkspace.id,
    workspaceRoot: fullWorkspace.folderPath!,
    workspace: fullWorkspace,
    permission: "full",
    runtime,
    thinkingLevel: "off",
    inheritedCeiling: ["read_file"],
    allowPipelines: true,
    allowAcceptanceGates: true,
    worktreeManager: worktreeManager as never,
    projector,
    prepareRun: (args) => persistence.prepareRun(args),
    persistSkippedWorkflowStage: async (s) => {
      await persistence.persistSkippedWorkflowStage(s);
    },
    finalizeLaneWorktreeSummary: async (ownerRunId, summary) => {
      await persistence.finalizeLaneWorktreeSummary(ownerRunId, summary);
    },
    runChild: async (childInput) => {
      observedCaps.set(childInput.request.label, {
        write: childInput.v2Authority?.capabilities.workspaceWrite === true,
        shell: childInput.v2Authority?.capabilities.shell === true,
        attested: childInput.acceptanceAttestationRequired,
        root: childInput.workspaceRoot,
      });
      return {
        role: childInput.request.role,
        label: childInput.request.label,
        status: "completed",
        summary:
          childInput.request.role === "implementer"
            ? "Done implementer.\nACCEPTANCE: passed"
            : childInput.request.task.includes("BLOCK_ME")
              ? "Blocked: missing check"
              : `Done ${childInput.request.role}`,
        ...(childInput.request.task.includes("BLOCK_ME")
          ? {
              structuredOutputStatus: "valid" as const,
              structuredOutput: { verdict: "blocked", summary: "missing check" },
            }
          : {}),
      };
    },
    now: () => (clockMs += 10),
  });

  const pipeline = parseSubagentPipelineRequest(
    {
      label: "Write then review",
      isolation: "lane-worktree",
      capabilities: { workspaceRead: true, workspaceWrite: true, shell: true, web: false, mcp: [] },
      lanes: [
        {
          laneId: "lane-code",
          stages: [
            {
              key: "impl",
              role: "implementer",
              task: "Implement feature",
              acceptance: { mode: "attested" },
            },
            {
              key: "rev",
              role: "reviewer",
              task: "Review feature in shared lane worktree",
            },
          ],
        },
        {
          laneId: "lane-block",
          isolation: "shared",
          stages: [
            {
              key: "check",
              role: "reviewer",
              task: "BLOCK_ME check with sk-proj-1234567890abcdefghijklmnop",
              blockOnVerdicts: ["blocked"],
            },
            {
              key: "after",
              role: "scout",
              task: "Followup with secret sk-proj-9999999999abcdefghijklmnop",
            },
          ],
        },
      ],
    },
    { allowPipelines: true, allowAcceptanceGates: true },
  );

  const output = await supervisor.runPipeline(pipeline);
  assert.match(output, /^SECURITY BOUNDARY:/u);
  // Implementer received write+shell+attestation; reviewer stayed strictly read-only in the same lane worktree.
  assert.deepEqual(observedCaps.get("lane-code:impl"), {
    write: true,
    shell: true,
    attested: true,
    root: laneWorktreeRoot,
  });
  assert.deepEqual(observedCaps.get("lane-code:rev"), {
    write: false,
    shell: false,
    attested: undefined,
    root: laneWorktreeRoot,
  });

  // Stage 0's persisted V2 snapshot transitioned monotonically from "active" -> "retained_dirty".
  const stage0Snapshot = [...snapshots.values()].find((s) => s.workflow?.stageKey === "impl");
  assert.ok(stage0Snapshot, "stage 0 snapshot must be persisted");
  assert.equal(stage0Snapshot.worktreeSummary?.disposition, "retained_dirty");
  assert.equal(stage0Snapshot.worktreeSummary?.changedFileCount, 2);
  assert.deepEqual(stage0Snapshot.worktreeSummary?.changedFiles, ["src/a.ts", "src/b.ts"]);

  // Skipped downstream stage persisted cleanly with authorityRevision >= 1 and credential-redacted taskPreview.
  const skippedSnapshot = [...snapshots.values()].find((s) => s.workflow?.stageKey === "after");
  assert.ok(skippedSnapshot, "skipped stage snapshot must be persisted");
  assert.equal(skippedSnapshot.workflow?.laneStatus, "skipped");
  assert.doesNotMatch(skippedSnapshot.taskPreview, /sk-proj-/u);
});

test("SubagentSupervisor.runPipeline supports forked context + 0o600 overflow sidecar, rollback, cross-chat check, pendingUserGuidance, and shared generation launch/budget caps", async (t) => {
  const profileRoot = mkdtempSync(join(tmpdir(), "aiden-wf-fork-"));
  t.after(() => rmSync(profileRoot, { recursive: true, force: true }));

  const runtime = createTestRuntime();
  const fullWorkspace: Workspace = { ...TEST_WORKSPACE, permission: "full" };
  let guidancePending = false;
  let clockMs = 5_000;
  const { store } = createMonotonicTestStore();
  const persistence = createForegroundSubagentPersistenceV2({
    store,
    generationId: "gen-fork-1",
    chatId: "chat-fork-1",
    workspace: fullWorkspace,
    runtime,
    thinkingLevel: "off",
    ownerDocumentId: "doc-fork-1",
    permission: "full",
    now: () => (clockMs += 10),
  });
  const projector = new SubagentEventProjector({
    generationId: "gen-fork-1",
    chatId: "chat-fork-1",
    workspaceId: fullWorkspace.id,
    modelId: runtime.model.id,
    onSnapshot: (s) => persistence.upsert(s),
    now: () => (clockMs += 10),
  });

  const persistedChat = {
    id: "chat-fork-1",
    updatedAt: 4_000,
    messages: [
      { id: "m1", role: "user", content: "Inspect the logs", createdAt: 1_000 },
      {
        id: "m2",
        role: "assistant",
        content: "Here is a huge tool output: " + "L".repeat(70_000),
        createdAt: 2_000,
      },
      { id: "m3", role: "user", content: "Now run the pipeline", createdAt: 3_000 },
    ],
  };

  let capturedRunId: string | undefined;
  let capturedContextMode: string | undefined;
  let childCalls = 0;
  const supervisor = new SubagentSupervisor({
    generationId: "gen-fork-1",
    chatId: "chat-fork-1",
    workspaceId: fullWorkspace.id,
    workspaceRoot: fullWorkspace.folderPath!,
    workspace: fullWorkspace,
    permission: "full",
    runtime,
    thinkingLevel: "off",
    inheritedCeiling: ["read_file"],
    allowPipelines: true,
    allowForkMode: true,
    forkOverflowProfileRoot: profileRoot,
    loadPersistedChatForFork: async () => persistedChat,
    policy: { launchBudget: 2 },
    projector,
    prepareRun: (args) => persistence.prepareRun(args),
    runChild: async (childInput) => {
      childCalls += 1;
      capturedRunId = childInput.runId;
      capturedContextMode = childInput.context.mode;
      return {
        role: childInput.request.role,
        label: childInput.request.label,
        status: "completed",
        summary: "Forked pipeline ok",
      };
    },
    now: () => (clockMs += 10),
  });
  supervisor.observePendingUserGuidance(() => guidancePending);

  const forkPipeline = parseSubagentPipelineRequest(
    {
      context: "fork",
      forkMode: "pruned",
      lanes: [{ laneId: "l1", stages: [{ key: "s0", role: "scout", task: "Inspect fork" }] }],
    },
    { allowPipelines: true, allowForkMode: true },
  );

  // 1. pendingUserGuidance defers without launching or charging budget.
  guidancePending = true;
  const deferred = await supervisor.runPipeline(forkPipeline);
  assert.match(deferred, /interrupted/u);
  assert.equal(childCalls, 0);
  guidancePending = false;

  // 2. Forked pipeline succeeds, passes persisted chat directly, and persists 0o600 overflow sidecar.
  const okOutput = await supervisor.runPipeline(forkPipeline);
  assert.match(okOutput, /Forked pipeline ok/u);
  assert.equal(capturedContextMode, "fork");
  assert.ok(capturedRunId);
  const sidecar = await readPrunedForkOverflowSidecar(profileRoot, capturedRunId);
  assert.ok(
    sidecar && sidecar.entries.length > 0,
    "pruned fork overflow sidecar must be persisted",
  );

  // 3. Rollback flag (AIDEN_SUBAGENT_FORK_MODE_V2=0) falls back to capturePersistedSubagentContext.
  const prevFlag = process.env[SUBAGENT_FORK_MODE_V2_FEATURE_FLAG];
  process.env[SUBAGENT_FORK_MODE_V2_FEATURE_FLAG] = "0";
  try {
    const legacyFork = parseSubagentPipelineRequest(
      {
        context: "fork",
        lanes: [{ laneId: "l1", stages: [{ key: "s0", role: "scout", task: "Legacy fork" }] }],
      },
      { allowPipelines: true, allowForkMode: false },
    );
    await supervisor.runPipeline(legacyFork);
    assert.equal(childCalls, 2);
  } finally {
    if (prevFlag === undefined) delete process.env[SUBAGENT_FORK_MODE_V2_FEATURE_FLAG];
    else process.env[SUBAGENT_FORK_MODE_V2_FEATURE_FLAG] = prevFlag;
  }

  // 4. Repeat runPipeline call exceeding shared generation launchBudget (2/2 used) fails closed!
  await assert.rejects(() => supervisor.runPipeline(forkPipeline), /launch budget exceeded/u);
  assert.equal(childCalls, 2);

  // 5. Cross-chat mismatch on loadPersistedChatForFork fails closed.
  const crossChatSupervisor = new SubagentSupervisor({
    generationId: "gen-fork-2",
    chatId: "chat-other",
    workspaceId: fullWorkspace.id,
    workspaceRoot: fullWorkspace.folderPath!,
    workspace: fullWorkspace,
    permission: "full",
    runtime,
    thinkingLevel: "off",
    inheritedCeiling: ["read_file"],
    allowPipelines: true,
    allowForkMode: true,
    loadPersistedChatForFork: async () => persistedChat, // belongs to chat-fork-1!
    prepareRun: (args) => persistence.prepareRun(args),
    runChild: async () => ({ role: "scout", label: "x", status: "completed", summary: "x" }),
  });
  await assert.rejects(
    () => crossChatSupervisor.runPipeline(forkPipeline),
    /does not belong to this chat/u,
  );
});
