import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import {
  ACCEPTANCE_REVIEWER_OUTPUT_SCHEMA,
  computeSubagentAcceptancePolicyDigest,
  parseAcceptanceReviewerVerdict,
  parseSubagentAcceptanceAttestation,
  parseSubagentAcceptanceInput,
  parseSubagentAcceptanceRecordV2,
  resolveSubagentAcceptancePolicy,
  subagentAcceptanceRecordIsMonotonic,
} from "./subagent-acceptance-core.js";
import {
  evaluateSubagentAcceptanceGate,
  type SubagentAcceptanceHostShellDependencies,
  type SubagentAcceptanceReviewerDispatchInput,
} from "./subagent-acceptance-gate.js";
import { SUBAGENT_ACCEPTANCE_GATES_FEATURE_FLAG } from "./feature-flag.js";
import { parseSubagentToolRequest, type SubagentTaskResult } from "./contracts.js";
import { createSubagentTool } from "./subagent-tool.js";
import { SubagentApprovalLedgerV2, SubagentRunGrantV2 } from "./approval-v2.js";
import { createSubagentAuthorityV2, type SubagentAuthorityV2 } from "./authority-v2.js";
import { createSubagentRunStoreV2 } from "./subagent-run-store-v2-core.js";
import { createSubagentRunStoreDispatcher } from "./subagent-run-store-dispatcher.js";
import type { SubagentRunStoreStorage } from "./subagent-run-store-io.js";
import {
  type BackgroundSubagentRunV2,
  type BackgroundSubagentStoreV2,
} from "./background-lifecycle-v2.js";
import { createBackgroundSubagentRuntimeV2 } from "./background-subagent-runtime-core.js";
import { createBackgroundRetryResumeAdapter } from "./background-retry-resume-v2.js";
import { buildSubagentNoticeText } from "./background-subagent-notices.js";
import { createSubagentBackgroundBridge } from "./subagent-background-bridge.js";
import { createForegroundSubagentPersistenceV2 } from "./subagent-foreground-persistence-v2.js";
import { SubagentEventProjector } from "./subagent-event-projector.js";
import { createSubagentRetryPreparationAdapterV2 } from "./subagent-retry-v2.js";
import { buildProductionSubagentChildTools } from "./subagent-tool-assembly.js";
import { SUBAGENT_READ_TOOL_NAMES } from "./capability-profile.js";
import { subagentRoleSystemPrompt } from "./role-catalog.js";
import { SubagentSupervisor } from "./subagent-supervisor-core.js";
import { subagentWorkspaceRevisionV2 } from "./subagent-workspace-write.js";
import type { ResolvedModelRuntime } from "../model-runtime-core.js";
import type { Workspace, WorkspacePermission } from "../types.js";
import type { SubagentMcpMutationJournalV2 } from "./subagent-mcp-mutation.js";
import {
  adaptSubagentRunSnapshotV2ToV1,
  parseSubagentRunSnapshotV2,
  subagentRunSnapshotProgresses,
  type SubagentRunSnapshotV2,
} from "../../../renderer/shared/subagent-runs.js";

function makeTempDir(prefix: string): string {
  return fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), prefix)));
}

function makeTestRuntime(): ResolvedModelRuntime {
  return {
    provider: {
      id: "openai",
      name: "OpenAI",
      api: "openai-responses",
      deployment: "hosted",
      baseUrl: "https://api.openai.com/v1",
      authType: "apiKey",
      models: [],
    },
    model: {
      id: "gpt-4.1-mini",
      name: "GPT-4.1 mini",
      provider: "openai",
      api: "openai-responses",
      baseUrl: "https://api.openai.com/v1",
      reasoning: false,
      input: ["text"],
      cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
      contextWindow: 128_000,
      maxTokens: 4_096,
    },
    apiKey: "test-key",
  } as unknown as ResolvedModelRuntime;
}

function makeWorkspace(workspaceRoot: string, permission: WorkspacePermission = "full"): Workspace {
  return {
    id: "ws-acc",
    name: "Acceptance WS",
    folderPath: workspaceRoot,
    permission,
    createdAt: 1_000,
    updatedAt: 1_000,
  } as unknown as Workspace;
}

function makeAuthority(
  workspace: Workspace,
  overrides: Partial<Parameters<typeof createSubagentAuthorityV2>[0]> = {},
): SubagentAuthorityV2 {
  const now = Date.now();
  const runId = overrides.runId ?? "run-acc-1";
  return createSubagentAuthorityV2({
    grantId: "grant-acc-1",
    treeRootId: overrides.treeRootId ?? runId,
    runId,
    depth: 1,
    authorityRevision: 1,
    generationId: "gen-acc-1",
    chatId: "chat-acc",
    workspaceId: workspace.id,
    workspaceRevision: subagentWorkspaceRevisionV2(workspace),
    ownerDocumentId: "doc-acc-1",
    providerFingerprint: "prov-fp-1",
    modelFingerprint: "model-fp-1",
    contextRevision: "ctx-rev-1",
    execution: "background",
    context: "fresh",
    thinkingLevel: "low",
    capabilities: {
      workspaceRead: true,
      workspaceWrite: true,
      shell: true,
      web: false,
      delegation: false,
      mcp: [],
    },
    budgets: {
      deadlineMs: 60_000,
      maxTurns: 24,
      maxToolCalls: 32,
      maxOutputChars: 32_000,
      maxTokens: 128_000,
      maxLaunches: 8,
      maxDepth: 2,
      maxActive: 2,
      maxQueued: 8,
      maxNetworkOperations: 4,
    },
    expiresAt: now + 60_000,
    ...overrides,
  });
}

function makeChildResult(overrides: Partial<SubagentTaskResult> = {}): SubagentTaskResult {
  return {
    role: "implementer",
    label: "Edit feature",
    status: "completed",
    summary: "Implemented feature\nACCEPTANCE: passed",
    ...overrides,
  };
}

function makeSnapshotV2(overrides: Partial<SubagentRunSnapshotV2> = {}): SubagentRunSnapshotV2 {
  return {
    version: 2,
    runId: "run-acc-1",
    groupId: "group-acc-1",
    childId: "child-acc-1",
    chatId: "chat-acc",
    workspaceId: "ws-acc",
    generationId: "gen-acc-1",
    depth: 1,
    execution: "background",
    context: "fresh",
    authorityRevision: 1,
    role: "implementer",
    label: "Edit feature",
    taskPreview: "Implement changes",
    state: "running",
    activity: "Composing",
    modelId: "model-1",
    startedAt: 1_000,
    updatedAt: 2_000,
    revision: 2,
    turns: 1,
    tools: 2,
    tokens: 500,
    milestones: ["reading"],
    warnings: [],
    ...overrides,
  };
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

class MemoryFileStorage implements SubagentRunStoreStorage {
  private contents: Buffer | undefined;
  private generation = 0;

  seed(data: unknown): void {
    this.contents = Buffer.from(`${JSON.stringify(data, null, 2)}\n`, "utf8");
    this.generation += 1;
  }

  async cleanup(): Promise<boolean> {
    return false;
  }

  async read() {
    if (!this.contents) {
      return { status: "missing" as const, contents: undefined, generation: "missing" as const };
    }
    return {
      status: "data" as const,
      contents: Buffer.from(this.contents),
      generation: `gen-${this.generation}`,
    };
  }

  async write(expected: string, nextContents: string): Promise<string> {
    const currentGen = this.contents ? `gen-${this.generation}` : "missing";
    if (expected !== currentGen) throw new Error("generation conflict");
    this.contents = Buffer.from(nextContents, "utf8");
    this.generation += 1;
    return `gen-${this.generation}`;
  }

  async syncDirectory(): Promise<void> {}
  async close(): Promise<void> {}
}

function makeHostShell(options: {
  workspace: Workspace;
  authority: SubagentAuthorityV2;
  approveShell?: boolean;
  preGrantedShellRunGrant?: SubagentRunGrantV2;
  runShell: NonNullable<SubagentAcceptanceHostShellDependencies["runShell"]>;
}): {
  deps: SubagentAcceptanceHostShellDependencies;
  approvalRequests: Array<{ toolName: string; command?: string }>;
  effectFinishes: Array<{ state: string; effectId: string }>;
} {
  const approvalRequests: Array<{ toolName: string; command?: string }> = [];
  const effectFinishes: Array<{ state: string; effectId: string }> = [];
  const journal: SubagentMcpMutationJournalV2 = {
    prepareEffect: async () => undefined,
    authorizeEffect: async () => undefined,
    markEffectDispatchStarted: async () => undefined,
    cancelEffectBeforeDispatch: async () => undefined,
    finishEffect: async (input) => {
      effectFinishes.push({ state: input.state, effectId: input.effectId });
    },
  };
  const deps: SubagentAcceptanceHostShellDependencies = {
    workspace: options.workspace,
    parentPermission: options.workspace.permission,
    ledger: new SubagentApprovalLedgerV2(),
    journal,
    currentAuthority: (runId) =>
      runId === options.authority.runId ? options.authority : undefined,
    currentWorkspace: async (workspaceId) =>
      workspaceId === options.workspace.id ? options.workspace : undefined,
    validateWorkspace: async () => undefined,
    requestApproval: async (descriptor) => {
      const details = descriptor.details as { command?: string } | undefined;
      approvalRequests.push({ toolName: descriptor.toolName, command: details?.command });
      return options.approveShell === true;
    },
    preGrantedShellRunGrant: options.preGrantedShellRunGrant,
    runShell: options.runShell,
  };
  return { deps, approvalRequests, effectFinishes };
}

test("parseSubagentAcceptanceInput and parseSubagentToolRequest fail closed on invalid, combined, or disabled inputs", () => {
  // Combining acceptance and gate is rejected.
  assert.throws(
    () => parseSubagentAcceptanceInput("checked", "npm test", { allowAcceptanceGates: true }),
    /never both/iu,
  );

  // Disabled via allowAcceptanceGates: false (Bots, depth-2, or rollback flag).
  assert.throws(
    () =>
      parseSubagentToolRequest(
        {
          action: "run",
          tasks: [{ role: "implementer", label: "Edit", task: "Edit file", acceptance: "checked" }],
        },
        { allowAcceptanceGates: false },
      ),
    /unavailable/iu,
  );

  // Rollback env flag disables acceptance parsing even when caller does not pass allowAcceptanceGates.
  const prevFlag = process.env[SUBAGENT_ACCEPTANCE_GATES_FEATURE_FLAG];
  process.env[SUBAGENT_ACCEPTANCE_GATES_FEATURE_FLAG] = "0";
  try {
    assert.throws(
      () =>
        parseSubagentToolRequest({
          action: "run",
          tasks: [{ role: "implementer", label: "Edit", task: "Edit file", gate: "npm test" }],
        }),
      /unavailable/iu,
    );
  } finally {
    if (prevFlag === undefined) {
      delete process.env[SUBAGENT_ACCEPTANCE_GATES_FEATURE_FLAG];
    } else {
      process.env[SUBAGENT_ACCEPTANCE_GATES_FEATURE_FLAG] = prevFlag;
    }
  }

  // Gate shorthand normalizes to mode: "verified" with default timeout and deterministic digest.
  const shorthandA = parseSubagentAcceptanceInput(undefined, "npm test", {
    allowAcceptanceGates: true,
  });
  const shorthandB = parseSubagentAcceptanceInput(
    { mode: "verified", verify: { command: "npm test", timeoutMs: 60_000 } },
    undefined,
    { allowAcceptanceGates: true },
  );
  assert.ok(shorthandA && shorthandB);
  assert.equal(shorthandA.mode, "verified");
  assert.equal(
    computeSubagentAcceptancePolicyDigest({
      mode: "verified",
      reviewRequired: false,
      verify: shorthandA.verify,
    }),
    computeSubagentAcceptancePolicyDigest({
      mode: "verified",
      reviewRequired: false,
      verify: shorthandB.verify,
    }),
  );

  // Rejects control/bidi chars, out-of-range timeouts, non-json output, schema without json, and ReDoS pattern keywords.
  assert.throws(
    () => parseSubagentAcceptanceInput(undefined, "npm test\u202e", { allowAcceptanceGates: true }),
    /control|bidi|command/iu,
  );
  assert.throws(
    () =>
      parseSubagentAcceptanceInput(
        undefined,
        { command: "npm test", timeoutMs: 500 },
        { allowAcceptanceGates: true },
      ),
    /timeoutMs/iu,
  );
  assert.throws(
    () =>
      parseSubagentAcceptanceInput(
        undefined,
        { command: "npm test", timeoutMs: 120_001 },
        { allowAcceptanceGates: true },
      ),
    /timeoutMs/iu,
  );
  assert.throws(
    () =>
      parseSubagentAcceptanceInput(
        undefined,
        { command: "npm test", output: "text" },
        { allowAcceptanceGates: true },
      ),
    /output/iu,
  );
  assert.throws(
    () =>
      parseSubagentAcceptanceInput(
        undefined,
        { command: "npm test", schema: { type: "object" } },
        { allowAcceptanceGates: true },
      ),
    /output.*json/iu,
  );
  assert.throws(
    () =>
      parseSubagentAcceptanceInput(
        undefined,
        {
          command: "npm test",
          output: "json",
          schema: { type: "object", properties: { s: { type: "string", pattern: "(a+)+$" } } },
        },
        { allowAcceptanceGates: true },
      ),
    /pattern/iu,
  );
  assert.throws(
    () =>
      parseSubagentAcceptanceInput({ mode: "checked", unknownField: true }, undefined, {
        allowAcceptanceGates: true,
      }),
    /plain object/iu,
  );
});

test("D7 role-inferred acceptance defaults and attestation parser enforce strict background writer review", () => {
  // Read-only roles default to none.
  for (const role of ["scout", "planner", "reviewer"] as const) {
    const fg = resolveSubagentAcceptancePolicy({
      role,
      execution: "foreground",
      capabilities: { workspaceWrite: false, shell: false },
      enabled: true,
    });
    const bg = resolveSubagentAcceptancePolicy({
      role,
      execution: "background",
      capabilities: { workspaceWrite: false, shell: false },
      enabled: true,
    });
    assert.equal(fg.mode, "none");
    assert.equal(fg.reviewRequired, false);
    assert.equal(bg.mode, "none");
    assert.equal(bg.reviewRequired, false);
  }

  // Foreground implementer defaults to checked without mandatory review.
  const fgWriter = resolveSubagentAcceptancePolicy({
    role: "implementer",
    execution: "foreground",
    capabilities: { workspaceWrite: true, shell: true },
    enabled: true,
  });
  assert.equal(fgWriter.mode, "checked");
  assert.equal(fgWriter.reviewRequired, false);
  assert.equal(fgWriter.explicit, false);

  // Background implementer defaults to checked WITH mandatory reviewRequired: true (D7).
  const bgWriter = resolveSubagentAcceptancePolicy({
    role: "implementer",
    execution: "background",
    capabilities: { workspaceWrite: true, shell: true },
    enabled: true,
  });
  assert.equal(bgWriter.mode, "checked");
  assert.equal(bgWriter.reviewRequired, true);
  assert.equal(bgWriter.explicit, false);

  // Explicit opt-outs disable reviewRequired.
  const optOutNone = parseSubagentAcceptanceInput("none", undefined, {
    allowAcceptanceGates: true,
  });
  const resolvedNone = resolveSubagentAcceptancePolicy({
    role: "implementer",
    execution: "background",
    capabilities: { workspaceWrite: true, shell: true },
    spec: optOutNone,
    enabled: true,
  });
  assert.equal(resolvedNone.mode, "none");
  assert.equal(resolvedNone.reviewRequired, false);

  const optOutReview = parseSubagentAcceptanceInput(
    { mode: "checked", reviewRequired: false },
    undefined,
    { allowAcceptanceGates: true },
  );
  const resolvedOptOutReview = resolveSubagentAcceptancePolicy({
    role: "implementer",
    execution: "background",
    capabilities: { workspaceWrite: true, shell: true },
    spec: optOutReview,
    enabled: true,
  });
  assert.equal(resolvedOptOutReview.mode, "checked");
  assert.equal(resolvedOptOutReview.reviewRequired, false);

  // Attestation parsing.
  assert.equal(parseSubagentAcceptanceAttestation("Summary\nACCEPTANCE: passed").status, "passed");
  const blocked = parseSubagentAcceptanceAttestation("ACCEPTANCE: blocked - tests failed");
  assert.equal(blocked.present, true);
  assert.equal(blocked.status, "blocked");
  assert.equal(blocked.detail, "tests failed");
  assert.equal(parseSubagentAcceptanceAttestation("All done without line").present, false);

  // Reviewer verdict parser returns structured verdicts; malformed shapes return undefined.
  assert.ok(ACCEPTANCE_REVIEWER_OUTPUT_SCHEMA);
  assert.equal(
    parseAcceptanceReviewerVerdict({ verdict: "approve", summary: "Looks good", blockers: [] })
      ?.verdict,
    "approve",
  );
  assert.equal(
    parseAcceptanceReviewerVerdict({ verdict: "maybe", summary: "Oops", blockers: [] }),
    undefined,
  );
  assert.equal(
    parseAcceptanceReviewerVerdict({
      verdict: "reject",
      summary: "Missing tests",
      blockers: ["Add test"],
    })?.verdict,
    "reject",
  );
});

test("host verify gate enforces Ask approval, preGrantedShellRunGrant, cleanupConfirmed fail-closed, and unforgeable redacted host_gate JSON", async () => {
  const wsDir = makeTempDir("aiden-acc-ws-");
  const runtime = makeTestRuntime();
  try {
    const jsonGate = parseSubagentAcceptanceInput(
      undefined,
      {
        command: "node verify.mjs",
        timeoutMs: 5_000,
        output: "json",
        schema: {
          type: "object",
          required: ["ok", "token"],
          additionalProperties: false,
          properties: {
            ok: { type: "boolean" },
            token: { type: "string" },
          },
        },
      },
      { allowAcceptanceGates: true },
    );
    assert.ok(jsonGate);
    const policy = resolveSubagentAcceptancePolicy({
      role: "implementer",
      execution: "foreground",
      capabilities: { workspaceWrite: true, shell: true },
      spec: jsonGate,
      enabled: true,
    });

    // 1. Ask mode: declined approval fails closed without running command.
    const askWs = makeWorkspace(wsDir, "ask");
    const askAuth = makeAuthority(askWs, { runId: "run-ask-deny", execution: "foreground" });
    let ran = false;
    const declinedShell = makeHostShell({
      workspace: askWs,
      authority: askAuth,
      approveShell: false,
      runShell: async () => {
        ran = true;
        return {
          outcome: "exited",
          exitCode: 0,
          stdout: "",
          stderr: "",
          cleanupConfirmed: true,
        };
      },
    });
    const declined = await evaluateSubagentAcceptanceGate({
      policy,
      authority: askAuth,
      childId: "child-1",
      childLabel: "Edit",
      originalTask: "Edit file",
      childResult: makeChildResult({ summary: 'ACCEPTANCE: passed\n{"ok":true,"token":"fake"}' }),
      workspaceRoot: wsDir,
      runtime,
      thinkingLevel: "low",
      signal: new AbortController().signal,
      hostShell: declinedShell.deps,
      isEnabled: () => true,
      isShellEnabled: () => true,
    });
    assert.equal(declined.status, "rejected");
    assert.equal(declined.result.status, "failed");
    assert.equal(ran, false);
    assert.equal(declinedShell.approvalRequests.length, 1);

    // 2. Ask mode with approved shell grant: validates JSON, redacts secret, marks host_gate provenance.
    const allowAuth = makeAuthority(askWs, { runId: "run-ask-allow", execution: "foreground" });
    const approvedShell = makeHostShell({
      workspace: askWs,
      authority: allowAuth,
      approveShell: true,
      runShell: async () => ({
        outcome: "exited",
        exitCode: 0,
        stdout: JSON.stringify({
          ok: true,
          token: "sk-proj-1234567890abcdefghijklmnopqrstuvwxyz",
        }),
        stderr: "",
        cleanupConfirmed: true,
      }),
    });
    const approved = await evaluateSubagentAcceptanceGate({
      policy,
      authority: allowAuth,
      childId: "child-2",
      childLabel: "Edit",
      originalTask: "Edit file",
      childResult: makeChildResult({ summary: "Child prose" }),
      workspaceRoot: wsDir,
      runtime,
      thinkingLevel: "low",
      signal: new AbortController().signal,
      hostShell: approvedShell.deps,
      isEnabled: () => true,
      isShellEnabled: () => true,
    });
    assert.equal(approved.status, "accepted");
    assert.equal(approved.result.status, "completed");
    assert.equal(approved.result.structuredOutputSource, "host_gate");
    assert.equal(approved.result.structuredOutputStatus, "valid");
    assert.deepEqual(approved.result.structuredOutput, {
      ok: true,
      token: "[REDACTED CREDENTIAL]",
    });
    assert.equal(approvedShell.approvalRequests.length, 1);
    assert.equal(
      approvedShell.effectFinishes[approvedShell.effectFinishes.length - 1]?.state,
      "completed",
    );

    // 3. Ask mode with preGrantedShellRunGrant skips duplicate prompt.
    const preAuth = makeAuthority(askWs, { runId: "run-pregranted", execution: "foreground" });
    const preGrant = new SubagentRunGrantV2(preAuth, "ask");
    assert.equal(await preGrant.ensure(preAuth, "ask", async () => true), true);
    const preGrantedShell = makeHostShell({
      workspace: askWs,
      authority: preAuth,
      approveShell: false,
      preGrantedShellRunGrant: preGrant,
      runShell: async () => ({
        outcome: "exited",
        exitCode: 0,
        stdout: JSON.stringify({ ok: true, token: "clean" }),
        stderr: "",
        cleanupConfirmed: true,
      }),
    });
    const preGranted = await evaluateSubagentAcceptanceGate({
      policy,
      authority: preAuth,
      childId: "child-3",
      childLabel: "Edit",
      originalTask: "Edit file",
      childResult: makeChildResult({ summary: "Child prose" }),
      workspaceRoot: wsDir,
      runtime,
      thinkingLevel: "low",
      signal: new AbortController().signal,
      hostShell: preGrantedShell.deps,
      isEnabled: () => true,
      isShellEnabled: () => true,
    });
    assert.equal(preGranted.status, "accepted");
    assert.equal(preGrantedShell.approvalRequests.length, 0);

    // 4. cleanupConfirmed === false fails closed and journals effect as "unknown".
    const fullWs = makeWorkspace(wsDir, "full");
    const uncAuth = makeAuthority(fullWs, { runId: "run-unconfirmed", execution: "foreground" });
    const unconfirmedShell = makeHostShell({
      workspace: fullWs,
      authority: uncAuth,
      runShell: async () => ({
        outcome: "exited",
        exitCode: 0,
        stdout: JSON.stringify({ ok: true, token: "clean" }),
        stderr: "",
        cleanupConfirmed: false,
      }),
    });
    const unconfirmed = await evaluateSubagentAcceptanceGate({
      policy,
      authority: uncAuth,
      childId: "child-4",
      childLabel: "Edit",
      originalTask: "Edit file",
      childResult: makeChildResult(),
      workspaceRoot: wsDir,
      runtime,
      thinkingLevel: "low",
      signal: new AbortController().signal,
      hostShell: unconfirmedShell.deps,
      isEnabled: () => true,
      isShellEnabled: () => true,
    });
    assert.equal(unconfirmed.status, "rejected");
    assert.equal(unconfirmed.result.status, "failed");
    assert.equal(
      unconfirmedShell.effectFinishes[unconfirmedShell.effectFinishes.length - 1]?.state,
      "unknown",
    );

    // 5. Stdout exceeding 64 KiB is rejected before JSON.parse.
    const bigAuth = makeAuthority(fullWs, { runId: "run-oversized", execution: "foreground" });
    const oversizedShell = makeHostShell({
      workspace: fullWs,
      authority: bigAuth,
      runShell: async () => ({
        outcome: "exited",
        exitCode: 0,
        stdout: JSON.stringify({ ok: true, token: "x".repeat(70_000) }),
        stderr: "",
        cleanupConfirmed: true,
      }),
    });
    const oversized = await evaluateSubagentAcceptanceGate({
      policy,
      authority: bigAuth,
      childId: "child-5",
      childLabel: "Edit",
      originalTask: "Edit file",
      childResult: makeChildResult(),
      workspaceRoot: wsDir,
      runtime,
      thinkingLevel: "low",
      signal: new AbortController().signal,
      hostShell: oversizedShell.deps,
      isEnabled: () => true,
      isShellEnabled: () => true,
    });
    assert.equal(oversized.status, "rejected");
    assert.equal(oversized.result.structuredOutput, undefined);
  } finally {
    fs.rmSync(wsDir, { recursive: true, force: true });
  }
});

test("independent read-only reviewer enforces isolation, zero recursion, abort propagation, and strict verdict checks", async () => {
  const wsDir = makeTempDir("aiden-acc-rev-");
  const runtime = makeTestRuntime();
  try {
    const ws = makeWorkspace(wsDir, "full");
    const policy = resolveSubagentAcceptancePolicy({
      role: "implementer",
      execution: "background",
      capabilities: { workspaceWrite: true, shell: true },
      enabled: true,
    });
    assert.equal(policy.reviewRequired, true);

    const seenDispatches: SubagentAcceptanceReviewerDispatchInput[] = [];
    const progressEvents: string[] = [];

    // 1. Approving reviewer receives strictly read-only authority and acceptance: none.
    const approved = await evaluateSubagentAcceptanceGate({
      policy,
      authority: makeAuthority(ws, { runId: "run-rev-ok" }),
      childId: "child-rev-1",
      childLabel: "Edit feature",
      originalTask: "Add feature",
      childResult: makeChildResult(),
      workspaceRoot: wsDir,
      runtime,
      thinkingLevel: "low",
      signal: new AbortController().signal,
      onAcceptanceStatus: (status) => {
        progressEvents.push(status);
      },
      runReviewer: async (dispatch) => {
        seenDispatches.push(dispatch);
        return makeChildResult({
          role: "reviewer",
          status: "completed",
          structuredOutputStatus: "valid",
          structuredOutput: {
            verdict: "approve",
            summary: "Changes match task",
            blockers: [],
          },
        });
      },
      isEnabled: () => true,
    });
    assert.equal(approved.status, "accepted");
    assert.equal(approved.result.status, "completed");
    assert.deepEqual(progressEvents, ["pending", "pending_review", "accepted"]);
    assert.equal(seenDispatches.length, 1);
    const dispatch = seenDispatches[0]!;
    assert.equal(dispatch.authority.capabilities.workspaceRead, true);
    assert.equal(dispatch.authority.capabilities.workspaceWrite, false);
    assert.equal(dispatch.authority.capabilities.shell, false);
    assert.equal(dispatch.authority.capabilities.web, false);
    assert.equal(dispatch.authority.capabilities.delegation, false);
    assert.deepEqual(dispatch.authority.capabilities.mcp, []);
    assert.equal(dispatch.request.acceptance?.mode, "none");
    assert.match(dispatch.request.task, /SECURITY BOUNDARY/u);

    // 2. Rejecting reviewer surfaces blockers and rejects acceptance.
    const rejected = await evaluateSubagentAcceptanceGate({
      policy,
      authority: makeAuthority(ws, { runId: "run-rev-reject" }),
      childId: "child-rev-2",
      childLabel: "Edit feature",
      originalTask: "Add feature",
      childResult: makeChildResult(),
      workspaceRoot: wsDir,
      runtime,
      thinkingLevel: "low",
      signal: new AbortController().signal,
      runReviewer: async () =>
        makeChildResult({
          role: "reviewer",
          status: "completed",
          structuredOutputStatus: "valid",
          structuredOutput: {
            verdict: "reject",
            summary: "Missing regression test",
            blockers: ["Add unit test for empty input"],
          },
        }),
      isEnabled: () => true,
    });
    assert.equal(rejected.status, "rejected");
    assert.equal(rejected.result.status, "failed");
    assert.ok(
      rejected.result.acceptanceBlockers?.some((b) => b.includes("Add unit test for empty input")),
    );

    // 2b. Approving reviewer with non-empty blockers MUST still be rejected!
    const contradictory = await evaluateSubagentAcceptanceGate({
      policy,
      authority: makeAuthority(ws, { runId: "run-rev-contradict" }),
      childId: "child-rev-2b",
      childLabel: "Edit feature",
      originalTask: "Add feature",
      childResult: makeChildResult(),
      workspaceRoot: wsDir,
      runtime,
      thinkingLevel: "low",
      signal: new AbortController().signal,
      runReviewer: async () =>
        makeChildResult({
          role: "reviewer",
          status: "completed",
          structuredOutputStatus: "valid",
          structuredOutput: {
            verdict: "approve",
            summary: "Approved with caveat",
            blockers: ["Unresolved race condition"],
          },
        }),
      isEnabled: () => true,
    });
    assert.equal(contradictory.status, "rejected");
    assert.equal(contradictory.result.status, "failed");

    // 3. Aborted signal propagates to reviewer and fails closed.
    const controller = new AbortController();
    let observedAbort = false;
    const aborted = await evaluateSubagentAcceptanceGate({
      policy,
      authority: makeAuthority(ws, { runId: "run-rev-abort" }),
      childId: "child-rev-3",
      childLabel: "Edit feature",
      originalTask: "Add feature",
      childResult: makeChildResult(),
      workspaceRoot: wsDir,
      runtime,
      thinkingLevel: "low",
      signal: controller.signal,
      runReviewer: async (d) => {
        d.signal.addEventListener("abort", () => {
          observedAbort = true;
        });
        controller.abort();
        return makeChildResult({
          role: "reviewer",
          status: "interrupted",
          structuredOutputStatus: "missing",
        });
      },
      isEnabled: () => true,
    });
    assert.equal(observedAbort, true);
    assert.equal(aborted.status, "rejected");
  } finally {
    fs.rmSync(wsDir, { recursive: true, force: true });
  }
});

test("V2 snapshot monotonicity, V1 rollback stripping, and V2 store acceptanceRecords persistence + deleteChat purge", async () => {
  // 1. V2 snapshot monotonicity and V1 rollback stripping.
  const s1 = parseSubagentRunSnapshotV2(
    makeSnapshotV2({
      revision: 2,
      milestones: ["reading", "verifying"],
      acceptanceStatus: "pending",
    }),
  );
  const s2 = parseSubagentRunSnapshotV2(
    makeSnapshotV2({
      revision: 3,
      milestones: ["reading", "verifying"],
      acceptanceStatus: "pending_review",
    }),
  );
  const s3 = parseSubagentRunSnapshotV2(
    makeSnapshotV2({
      revision: 4,
      state: "completed",
      finishedAt: 3_000,
      milestones: ["reading", "verifying"],
      acceptanceStatus: "accepted",
    }),
  );
  const regressed = parseSubagentRunSnapshotV2(
    makeSnapshotV2({
      revision: 5,
      state: "completed",
      finishedAt: 3_500,
      milestones: ["reading", "verifying"],
      acceptanceStatus: "pending",
    }),
  );
  assert.ok(s1 && s2 && s3 && regressed);
  assert.equal(subagentRunSnapshotProgresses(s1, s2), true);
  assert.equal(subagentRunSnapshotProgresses(s2, s3), true);
  assert.equal(subagentRunSnapshotProgresses(s3, regressed), false);

  const v1 = adaptSubagentRunSnapshotV2ToV1(s3);
  assert.ok(v1);
  assert.equal("acceptanceStatus" in v1, false);
  assert.deepEqual(v1.milestones, ["reading"]);

  // 2. V2 store backward compatibility (legacy file without acceptanceRecords) + monotonic upsert + deleteChat purge.
  const storage = new MemoryFileStorage();
  storage.seed({
    version: 2,
    storeRevision: 1,
    migration: {
      status: "committed",
      adapterVersion: 1,
      source: "missing",
      sourceGeneration: "missing",
      sourceSha256: "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
      migratedAt: 1,
    },
    snapshots: [],
    manifests: [],
    approvals: [],
    effects: [],
    backgroundRuns: [],
    pendingChatDeletions: [],
    deletionTransactions: [],
  });

  const store = createSubagentRunStoreV2(async () => "/tmp/aiden-acc-store-mem", {
    storageFactory: () => storage,
  });
  await store.initialize();
  assert.deepEqual(await store.listAcceptanceRecordsByChat("chat-acc"), []);

  const recPending = parseSubagentAcceptanceRecordV2({
    version: 1,
    runId: "run-1",
    chatId: "chat-acc",
    workspaceId: "ws-acc",
    policyDigest: "a".repeat(64),
    mode: "verified",
    reviewRequired: true,
    status: "pending",
    updatedAt: 1_000,
  });
  const recAccepted = parseSubagentAcceptanceRecordV2({
    version: 1,
    runId: "run-1",
    chatId: "chat-acc",
    workspaceId: "ws-acc",
    policyDigest: "a".repeat(64),
    mode: "verified",
    reviewRequired: true,
    status: "accepted",
    updatedAt: 2_000,
  });
  assert.ok(recPending && recAccepted);
  assert.equal(subagentAcceptanceRecordIsMonotonic(recPending, recAccepted), true);
  assert.equal(subagentAcceptanceRecordIsMonotonic(recAccepted, recPending), false);

  assert.equal((await store.upsertAcceptanceRecord(recPending)).status, "pending");
  assert.equal((await store.upsertAcceptanceRecord(recAccepted)).status, "accepted");
  // Regressing status must be rejected monotonically.
  await assert.rejects(() => store.upsertAcceptanceRecord(recPending), /moved backward/iu);
  assert.equal((await store.getAcceptanceRecord("run-1"))?.status, "accepted");

  // Reload from storage verifies persistence and zero leaked raw commands/diffs.
  const reloaded = createSubagentRunStoreV2(async () => "/tmp/aiden-acc-store-mem", {
    storageFactory: () => storage,
  });
  await reloaded.initialize();
  assert.equal((await reloaded.getAcceptanceRecord("run-1"))?.status, "accepted");

  // deleteChat purges acceptanceRecords even when backgroundRuns is empty!
  await reloaded.deleteChat("chat-acc");
  assert.deepEqual(await reloaded.listAcceptanceRecordsByChat("chat-acc"), []);
});

test("background runtime runs acceptance before worktree finalize and retry fails closed when acceptance spec is absent after restart", async () => {
  const wsDir = makeTempDir("aiden-acc-bg-ws-");
  const runtimeModel = makeTestRuntime();
  try {
    const ws = makeWorkspace(wsDir, "full");
    const bgStore = new MemoryBackgroundStore();

    const gateSpec = parseSubagentAcceptanceInput(
      {
        mode: "verified",
        verify: { command: "echo ok", timeoutMs: 5_000 },
        reviewRequired: true,
      },
      undefined,
      { allowAcceptanceGates: true },
    );
    assert.ok(gateSpec);
    const policy = resolveSubagentAcceptancePolicy({
      role: "implementer",
      execution: "background",
      capabilities: { workspaceWrite: true, shell: true },
      spec: gateSpec,
      enabled: true,
    });

    const authority = makeAuthority(ws, { runId: "run-bg-acc-1" });
    const hostShell = makeHostShell({
      workspace: ws,
      authority,
      runShell: async () => ({
        outcome: "exited",
        exitCode: 0,
        stdout: "ok\n",
        stderr: "",
        cleanupConfirmed: true,
      }),
    });

    let reviewerSawDirAlive = false;
    const savedRecords: Array<{ runId: string; status: string }> = [];
    let settledResolve: ((run: BackgroundSubagentRunV2) => void) | undefined;
    const settled = new Promise<BackgroundSubagentRunV2>((resolve) => {
      settledResolve = resolve;
    });

    const bgRuntime = createBackgroundSubagentRuntimeV2({
      store: { selection: "v2", background: bgStore },
      onTerminal: (run) => {
        settledResolve?.(run);
      },
      recordAcceptance: async (record) => {
        savedRecords.push({ runId: record.runId, status: record.status });
      },
      runAcceptanceReviewer: async (dispatch) => {
        reviewerSawDirAlive = fs.existsSync(dispatch.workspaceRoot);
        return makeChildResult({
          role: "reviewer",
          status: "completed",
          structuredOutputStatus: "valid",
          structuredOutput: {
            verdict: "approve",
            summary: "Verified",
            blockers: [],
          },
        });
      },
      runChild: async () => makeChildResult(),
    });

    const launched = await bgRuntime.launch({
      prepared: {
        authority,
        snapshot: makeSnapshotV2({
          runId: "run-bg-acc-1",
          state: "queued",
          revision: 1,
          milestones: [],
        }),
        task: "Implement gated edit",
        groupId: "group-bg-1",
        acceptancePolicyDigest: policy.policyDigest,
      },
      execution: {
        runtime: runtimeModel,
        thinkingLevel: "low",
        workspaceRoot: wsDir,
        permission: "full",
        inheritedCeiling: ["read_file"],
        request: {
          role: "implementer",
          label: "Background gated edit",
          task: "Implement gated edit",
          acceptance: gateSpec,
        },
        acceptanceHostShell: hostShell.deps,
      },
    });
    assert.equal(launched.accepted, true);

    const run = await settled;
    assert.equal(reviewerSawDirAlive, true);
    assert.equal(run.snapshot.state, "completed");
    assert.equal(run.snapshot.acceptanceStatus, "accepted");
    assert.ok(run.snapshot.milestones?.includes("verifying"));
    assert.equal(savedRecords[savedRecords.length - 1]?.status, "accepted");

    const notice = buildSubagentNoticeText("group-bg-1", [run], []);
    assert.match(notice, /Acceptance: accepted\./u);

    // Retry after restart (when acceptance spec is no longer in memory) fails closed!
    const retryAdapterPostRestart = createBackgroundRetryResumeAdapter({
      getChat: async () => ({
        id: "chat-acc",
        workspaceId: ws.id,
        providerId: "openai",
        model: "gpt-4.1-mini",
      }),
      getWorkspace: async () => ws,
      validateWorkspace: async () => {},
      resolveRuntime: async () => runtimeModel,
      launch: async () => {
        throw new Error("should not launch");
      },
      resolveAcceptanceSpec: () => undefined,
    });
    await assert.rejects(
      () =>
        retryAdapterPostRestart.retry({
          scope: { chatId: "chat-acc", workspaceId: ws.id },
          prior: {
            ...run,
            manifest: {
              ...run.manifest,
              authority,
            },
          },
        }),
      /acceptance gate specification is no longer available/iu,
    );
    await bgRuntime.shutdown();
  } finally {
    fs.rmSync(wsDir, { recursive: true, force: true });
  }
});

test("foreground supervisor enforces checked attestation and tool schema stays prompt-cache stable", async () => {
  const wsDir = makeTempDir("aiden-acc-fg-");
  const runtimeModel = makeTestRuntime();
  try {
    // 1. Prompt-cache stability: static schema is identical across invocations.
    const noopExecutor = {
      execute: async () => ({
        text: "ok",
        details: {
          results: [],
          totalTurns: 0,
          totalToolCalls: 0,
          totalTokens: 0,
        },
      }),
    } as unknown as Parameters<typeof createSubagentTool>[0];
    const tool1 = createSubagentTool(noopExecutor, [], true, [], true, false, undefined, {
      backgroundDeclared: true,
      structuredOutputDeclared: true,
      acceptanceGatesDeclared: true,
    });
    const tool2 = createSubagentTool(noopExecutor, [], true, [], true, false, undefined, {
      backgroundDeclared: true,
      structuredOutputDeclared: true,
      acceptanceGatesDeclared: true,
    });
    assert.equal(JSON.stringify(tool1.parameters), JSON.stringify(tool2.parameters));
    assert.equal(tool1.description, tool2.description);
    const taskProps = (
      tool1.parameters as {
        properties: { tasks: { items: { properties: Record<string, unknown> } } };
      }
    ).properties.tasks.items.properties;
    assert.ok("acceptance" in taskProps);
    assert.ok("gate" in taskProps);

    // 2. Foreground writer missing ACCEPTANCE: passed fails closed under explicit checked policy.
    const supervisor = new SubagentSupervisor({
      generationId: "gen-fg-1",
      chatId: "chat-acc",
      workspaceId: "ws-acc",
      runtime: runtimeModel,
      thinkingLevel: "low",
      workspaceRoot: wsDir,
      permission: "full",
      inheritedCeiling: ["read_file"],
      allowAcceptanceGates: true,
      runChild: async () => makeChildResult({ summary: "I edited the file without attestation." }),
    });
    const missingAttestation = await supervisor.execute({
      tasks: [{ role: "implementer", label: "Edit", task: "Edit file", acceptance: "checked" }],
    });
    assert.match(missingAttestation, /Acceptance: rejected/u);
    assert.match(missingAttestation, /failed/iu);

    // 3. Bot supervisor rejects acceptance/gate fail-closed.
    const botSupervisor = new SubagentSupervisor({
      generationId: "gen-bot-acc",
      chatId: "chat-bot-acc",
      workspaceId: "ws-bot-acc",
      runtime: runtimeModel,
      thinkingLevel: "low",
      workspaceRoot: wsDir,
      permission: "full",
      inheritedCeiling: ["read_file"],
      policy: { timeLimit: "bot" },
      runChild: async () => {
        throw new Error("should not run");
      },
    });
    await assert.rejects(
      () =>
        botSupervisor.execute({
          tasks: [{ role: "scout", label: "Bot Scout", task: "Check", acceptance: "checked" }],
        }),
      /unavailable/iu,
    );
  } finally {
    fs.rmSync(wsDir, { recursive: true, force: true });
  }
});

test("Round 2 security fixes: reviewer read-only tools, live runtime revocation mid-approval, detached/Full bridge host shell, and workspace folderPath mismatch", async () => {
  const wsDir = makeTempDir("aiden-acc-sec2-");
  const otherDir = makeTempDir("aiden-acc-sec2-other-");
  const runtimeModel = makeTestRuntime();
  try {
    const ws = makeWorkspace(wsDir, "full");

    // Security #1: buildProductionSubagentChildTools with reviewer authority + permission: "ask"
    // exposes ONLY the 4 read tools (zero write/shell/web/MCP/delegation), while "none" exposes [].
    let capturedReviewerAuthority: SubagentAuthorityV2 | undefined;
    const revPolicy = resolveSubagentAcceptancePolicy({
      role: "implementer",
      execution: "background",
      capabilities: { workspaceWrite: true, shell: true },
      enabled: true,
    });
    await evaluateSubagentAcceptanceGate({
      policy: revPolicy,
      authority: makeAuthority(ws, { runId: "run-sec1-tools" }),
      childId: "child-sec1",
      childLabel: "Edit",
      originalTask: "Edit",
      childResult: makeChildResult(),
      workspaceRoot: wsDir,
      runtime: runtimeModel,
      thinkingLevel: "low",
      signal: new AbortController().signal,
      runReviewer: async (dispatch) => {
        capturedReviewerAuthority = dispatch.authority;
        return makeChildResult({
          role: "reviewer",
          status: "completed",
          structuredOutputStatus: "valid",
          structuredOutput: { verdict: "approve", summary: "OK", blockers: [] },
        });
      },
      isEnabled: () => true,
    });
    assert.ok(capturedReviewerAuthority);
    const dummyHosts = {
      webHost: {
        search: async () => {
          throw new Error("web should not be exposed to reviewer");
        },
      },
      mcpHost: {
        callTool: async () => {
          throw new Error("mcp should not be exposed to reviewer");
        },
      },
    } as unknown as Parameters<typeof buildProductionSubagentChildTools>[1];
    const assembledAsk = await buildProductionSubagentChildTools(
      {
        role: "reviewer",
        workspaceRoot: wsDir,
        permission: "ask",
        inheritedCeiling: SUBAGENT_READ_TOOL_NAMES,
        authority: capturedReviewerAuthority,
        currentAuthority: () => capturedReviewerAuthority,
      },
      dummyHosts,
    );
    assert.deepEqual(assembledAsk.tools.map((t) => t.name).sort(), [
      "glob",
      "grep",
      "list_dir",
      "read_file",
    ]);
    assert.equal(assembledAsk.workspaceWriteApprovalBindings.length, 0);
    assert.equal(assembledAsk.shellApprovalBindings.length, 0);
    assert.equal(assembledAsk.outboundApprovalBindings.length, 0);
    assert.equal(assembledAsk.mcpMutationApprovalBindings.length, 0);
    const assembledNone = await buildProductionSubagentChildTools(
      {
        role: "reviewer",
        workspaceRoot: wsDir,
        permission: "none",
        inheritedCeiling: SUBAGENT_READ_TOOL_NAMES,
        authority: capturedReviewerAuthority,
        currentAuthority: () => capturedReviewerAuthority,
      },
      dummyHosts,
    );
    assert.deepEqual(assembledNone.tools, []);

    // Security #4: workspace.folderPath !== workspaceRoot fails closed before approval/dispatch.
    const mismatchedWs = makeWorkspace(otherDir, "ask");
    const mismatchAuth = makeAuthority(mismatchedWs, {
      runId: "run-sec4-mismatch",
      execution: "foreground",
    });
    let mismatchRan = false;
    const mismatchShell = makeHostShell({
      workspace: mismatchedWs,
      authority: mismatchAuth,
      approveShell: true,
      runShell: async () => {
        mismatchRan = true;
        return { outcome: "exited", exitCode: 0, stdout: "", stderr: "", cleanupConfirmed: true };
      },
    });
    const gateSpec = parseSubagentAcceptanceInput(undefined, "echo ok", {
      allowAcceptanceGates: true,
    })!;
    const gatePolicy = resolveSubagentAcceptancePolicy({
      role: "implementer",
      execution: "foreground",
      capabilities: { workspaceWrite: true, shell: true },
      spec: gateSpec,
      enabled: true,
    });
    const mismatchOutcome = await evaluateSubagentAcceptanceGate({
      policy: gatePolicy,
      authority: mismatchAuth,
      childId: "child-sec4",
      childLabel: "Mismatch",
      originalTask: "Edit",
      childResult: makeChildResult(),
      workspaceRoot: wsDir, // deliberately differs from mismatchedWs.folderPath (otherDir)
      runtime: runtimeModel,
      thinkingLevel: "low",
      signal: new AbortController().signal,
      hostShell: mismatchShell.deps,
      isEnabled: () => true,
      isShellEnabled: () => true,
    });
    assert.equal(mismatchOutcome.status, "rejected");
    assert.equal(mismatchShell.approvalRequests.length, 0);
    assert.equal(mismatchRan, false);

    // Security #2: Background runtime wraps acceptanceHostShell.currentAuthority with live
    // activeAuthorities revocation so stopping mid-approval blocks shell dispatch even when
    // the underlying closure returns the stale authority.
    const askWs = makeWorkspace(wsDir, "ask");
    const revokeAuth = makeAuthority(askWs, { runId: "run-sec2-revoke" });
    let resolvePendingApproval: ((allowed: boolean) => void) | undefined;
    let approvalOpenedResolve: (() => void) | undefined;
    const approvalOpened = new Promise<void>((resolve) => {
      approvalOpenedResolve = resolve;
    });
    let shellDispatchedAfterRevoke = false;
    const revokeHostShell = makeHostShell({
      workspace: askWs,
      authority: revokeAuth,
      runShell: async () => {
        shellDispatchedAfterRevoke = true;
        return { outcome: "exited", exitCode: 0, stdout: "", stderr: "", cleanupConfirmed: true };
      },
    });
    const revokeHostShellDeps: SubagentAcceptanceHostShellDependencies = {
      ...revokeHostShell.deps,
      requestApproval: async () => {
        approvalOpenedResolve?.();
        return new Promise<boolean>((resolve) => {
          resolvePendingApproval = resolve;
        });
      },
    };
    let revokeSettledResolve: ((run: BackgroundSubagentRunV2) => void) | undefined;
    const revokeSettled = new Promise<BackgroundSubagentRunV2>((resolve) => {
      revokeSettledResolve = resolve;
    });
    const revokeRuntime = createBackgroundSubagentRuntimeV2({
      store: { selection: "v2", background: new MemoryBackgroundStore() },
      onTerminal: (run) => revokeSettledResolve?.(run),
      runChild: async () => makeChildResult(),
    });
    const gateNoReview = parseSubagentAcceptanceInput(
      { mode: "verified", verify: { command: "echo ok", timeoutMs: 5_000 }, reviewRequired: false },
      undefined,
      { allowAcceptanceGates: true },
    )!;
    await revokeRuntime.launch({
      prepared: {
        authority: revokeAuth,
        snapshot: makeSnapshotV2({
          runId: "run-sec2-revoke",
          state: "queued",
          revision: 1,
          milestones: [],
        }),
        task: "Edit gated",
        groupId: "group-sec2",
      },
      execution: {
        runtime: runtimeModel,
        thinkingLevel: "low",
        workspaceRoot: wsDir,
        permission: "ask",
        inheritedCeiling: SUBAGENT_READ_TOOL_NAMES,
        request: {
          role: "implementer",
          label: "Revoke mid-approval",
          task: "Edit gated",
          acceptance: gateNoReview,
        },
        acceptanceHostShell: revokeHostShellDeps,
      },
    });
    await approvalOpened;
    // Stop/revoke while approval is pending, then resolve approval as true.
    await revokeRuntime.stopForChat(
      { chatId: "chat-acc", workspaceId: askWs.id },
      "run-sec2-revoke",
    );
    resolvePendingApproval?.(true);
    const revokedRun = await revokeSettled;
    assert.equal(shellDispatchedAfterRevoke, false);
    assert.notEqual(revokedRun.snapshot.state, "completed");
    await revokeRuntime.shutdown();

    // Security #3: Detaching a foreground `gate` run into background wires acceptanceHostShell
    // even in Full-mode without requestApproval, AND normal Full-mode bridge launches wire it too.
    const storage = new MemoryFileStorage();
    storage.seed({
      version: 2,
      storeRevision: 1,
      migration: {
        status: "committed",
        adapterVersion: 1,
        source: "missing",
        sourceGeneration: "missing",
        sourceSha256: "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
        migratedAt: 1,
      },
      snapshots: [],
      manifests: [],
      approvals: [],
      effects: [],
      backgroundRuns: [],
      acceptanceRecords: [],
      pendingChatDeletions: [],
      deletionTransactions: [],
    });
    const v2Store = createSubagentRunStoreV2(async () => wsDir, {
      storageFactory: () => storage,
    });
    await v2Store.initialize();
    const dispatcher = createSubagentRunStoreDispatcher({
      selection: "v2",
      prepareV2: async () => {},
      checkpointV1Mutation: async () => {},
      v1: {} as never,
      v2: v2Store,
    });
    await dispatcher.initialize();
    let capturedDetachedHostShell: SubagentAcceptanceHostShellDependencies | undefined;
    let capturedLaunchedHostShell: SubagentAcceptanceHostShellDependencies | undefined;
    const fakeBgRuntime = {
      launch: async (launchInput: {
        execution: {
          acceptanceHostShell?: SubagentAcceptanceHostShellDependencies;
          detachedRunner?: unknown;
        };
        prepared: { snapshot: SubagentRunSnapshotV2 };
      }) => {
        if (launchInput.execution.detachedRunner) {
          capturedDetachedHostShell = launchInput.execution.acceptanceHostShell;
        } else {
          capturedLaunchedHostShell = launchInput.execution.acceptanceHostShell;
        }
        return {
          accepted: true as const,
          runId: launchInput.prepared.snapshot.runId,
          revision: 1,
          state: "queued" as const,
        };
      },
      listRunsForChat: async () => [],
      getRun: async () => null,
      waitForRuns: async () => ({ settled: [], pending: [], timedOut: false }),
    } as unknown as Parameters<typeof createSubagentBackgroundBridge>[0]["backgroundRuntime"];

    const fullBridge = createSubagentBackgroundBridge({
      store: dispatcher,
      generationId: "gen-sec3",
      chatId: "chat-acc",
      workspace: ws,
      runtime: runtimeModel,
      thinkingLevel: "low",
      ownerDocumentId: "doc-sec3",
      permission: "full",
      writeEnabled: true,
      shellEnabled: true,
      shellBinary: "/bin/sh",
      // Deliberately omit requestApproval to verify Full-mode bridge still wires acceptanceHostShell.
      inheritedCeiling: SUBAGENT_READ_TOOL_NAMES,
      currentWorkspace: async () => ws,
      chatExists: async () => true,
      backgroundRuntime: fakeBgRuntime,
      detachForegroundRun: (runId) =>
        runId === "run-fg-gate"
          ? {
              runId: "run-fg-gate",
              groupId: "group-fg-gate",
              authority: makeAuthority(ws, { runId: "run-fg-gate", execution: "foreground" }),
              task: {
                role: "implementer",
                label: "Detached Gate",
                task: "Edit and verify",
                acceptance: gateNoReview,
              },
              runtime: runtimeModel,
              thinkingLevel: "low",
              workspaceRoot: wsDir,
              hasAllocatedWorktree: false,
              hasUpfrontBackgroundGrants: true,
              waitForResult: async () => makeChildResult(),
              cancel: () => {},
              markDetached: () => {},
            }
          : undefined,
    });
    await fullBridge.detachRun("run-fg-gate");
    assert.ok(
      capturedDetachedHostShell,
      "detached foreground gate run must receive acceptanceHostShell",
    );
    assert.equal(capturedDetachedHostShell.workspace.folderPath, wsDir);

    // Detached run without a worktree record must NOT spoof folderPath when target.workspaceRoot drifts.
    let capturedDriftedHostShell: SubagentAcceptanceHostShellDependencies | undefined;
    const driftedBridge = createSubagentBackgroundBridge({
      store: dispatcher,
      generationId: "gen-sec3-drift",
      chatId: "chat-acc",
      workspace: ws,
      runtime: runtimeModel,
      thinkingLevel: "low",
      ownerDocumentId: "doc-sec3",
      permission: "full",
      writeEnabled: true,
      shellEnabled: true,
      shellBinary: "/bin/sh",
      inheritedCeiling: SUBAGENT_READ_TOOL_NAMES,
      currentWorkspace: async () => ws,
      chatExists: async () => true,
      backgroundRuntime: {
        ...fakeBgRuntime,
        launch: async (launchInput: {
          execution: { acceptanceHostShell?: SubagentAcceptanceHostShellDependencies };
          prepared: { snapshot: SubagentRunSnapshotV2 };
        }) => {
          capturedDriftedHostShell = launchInput.execution.acceptanceHostShell;
          return {
            accepted: true as const,
            runId: launchInput.prepared.snapshot.runId,
            revision: 1,
            state: "queued" as const,
          };
        },
      } as unknown as Parameters<typeof createSubagentBackgroundBridge>[0]["backgroundRuntime"],
      detachForegroundRun: (runId) =>
        runId === "run-fg-drift"
          ? {
              runId: "run-fg-drift",
              groupId: "group-fg-drift",
              authority: makeAuthority(ws, { runId: "run-fg-drift", execution: "foreground" }),
              task: {
                role: "implementer",
                label: "Drifted Detach",
                task: "Edit",
                acceptance: gateNoReview,
              },
              runtime: runtimeModel,
              thinkingLevel: "low",
              workspaceRoot: otherDir, // differs from ws.folderPath (wsDir) with no worktree record
              hasAllocatedWorktree: false,
              hasUpfrontBackgroundGrants: true,
              waitForResult: async () => makeChildResult(),
              cancel: () => {},
              markDetached: () => {},
            }
          : undefined,
    });
    await driftedBridge.detachRun("run-fg-drift");
    assert.ok(capturedDriftedHostShell);
    // folderPath stays wsDir (unspoofed), so runHostVerifyCommand fails closed against workspaceRoot=otherDir.
    assert.equal(capturedDriftedHostShell.workspace.folderPath, wsDir);
    assert.equal((await capturedDriftedHostShell.currentWorkspace(ws.id))?.folderPath, wsDir);

    await fullBridge.launchBackgroundBatch({
      groupId: "group-full-bg",
      request: {
        execution: "background",
        context: "fresh",
        tasks: [
          {
            role: "implementer",
            label: "Full BG Gate",
            task: "Edit and verify",
            acceptance: gateNoReview,
          },
        ],
      },
      identities: [
        { runId: "run-full-bg-1", childId: "child-full-bg-1", groupId: "group-full-bg" },
      ],
    });
    assert.ok(
      capturedLaunchedHostShell,
      "Full-mode background launch without requestApproval must receive acceptanceHostShell",
    );
  } finally {
    fs.rmSync(wsDir, { recursive: true, force: true });
    fs.rmSync(otherDir, { recursive: true, force: true });
  }
});

test("Round 2 blast-radius fixes: foreground/background SubagentRunStoreV2 manifest persistence with JSON host_gate, foreground attestation prompt, rejected outputSchema suppression, and foreground retry fail-closed", async () => {
  const wsDir = makeTempDir("aiden-acc-blast2-");
  const runtimeModel = makeTestRuntime();
  try {
    const ws = makeWorkspace(wsDir, "full");
    const storage = new MemoryFileStorage();
    storage.seed({
      version: 2,
      storeRevision: 1,
      migration: {
        status: "committed",
        adapterVersion: 1,
        source: "missing",
        sourceGeneration: "missing",
        sourceSha256: "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
        migratedAt: 1,
      },
      snapshots: [],
      manifests: [],
      approvals: [],
      effects: [],
      backgroundRuns: [],
      acceptanceRecords: [],
      pendingChatDeletions: [],
      deletionTransactions: [],
    });
    const v2Store = createSubagentRunStoreV2(async () => wsDir, {
      storageFactory: () => storage,
    });
    await v2Store.initialize();
    const dispatcher = createSubagentRunStoreDispatcher({
      selection: "v2",
      prepareV2: async () => {},
      checkpointV1Mutation: async () => {},
      v1: {} as never,
      v2: v2Store,
    });
    await dispatcher.initialize();

    // Blast #1 + #2 (Foreground): Drive SubagentSupervisor + createForegroundSubagentPersistenceV2 +
    // SubagentEventProjector + real SubagentRunStoreV2 across queued -> running -> verifying -> completed
    // with gate: { output: "json", schema } and NO task.outputSchema.
    const persistence = createForegroundSubagentPersistenceV2({
      store: dispatcher,
      generationId: "gen-blast-fg",
      chatId: "chat-blast",
      workspace: ws,
      runtime: runtimeModel,
      thinkingLevel: "low",
      ownerDocumentId: "doc-blast",
      permission: "full",
      writeEnabled: true,
      shellEnabled: true,
      shellBinary: "/bin/sh",
      requestApproval: async () => true,
      currentWorkspace: async () => ws,
      validateWorkspace: async () => {},
    });
    let upsertError: unknown;
    const projector = new SubagentEventProjector({
      generationId: "gen-blast-fg",
      chatId: "chat-blast",
      workspaceId: ws.id,
      modelId: runtimeModel.model.id,
      onSnapshot: async (snapshot) => {
        try {
          await persistence.upsert(snapshot);
        } catch (err) {
          upsertError = err;
          throw err;
        }
      },
    });
    const fgSupervisor = new SubagentSupervisor({
      generationId: "gen-blast-fg",
      chatId: "chat-blast",
      workspaceId: ws.id,
      runtime: runtimeModel,
      thinkingLevel: "low",
      workspaceRoot: wsDir,
      permission: "full",
      inheritedCeiling: SUBAGENT_READ_TOOL_NAMES,
      projector,
      allowAcceptanceGates: true,
      prepareRun: async (prepInput) => {
        const prepared = await persistence.prepareRun(prepInput);
        // Stub runShell so test does not depend on shell binary while keeping full store/manifest pipeline real.
        return {
          ...prepared,
          acceptanceHostShell: prepared.acceptanceHostShell
            ? {
                ...prepared.acceptanceHostShell,
                runShell: async () => ({
                  outcome: "exited",
                  exitCode: 0,
                  stdout: JSON.stringify({ ok: true }),
                  stderr: "",
                  cleanupConfirmed: true,
                }),
              }
            : undefined,
        };
      },
      runChild: async () => makeChildResult({ summary: "Edited cleanly" }),
    });
    const fgFormatted = await fgSupervisor.execute({
      tasks: [
        {
          role: "implementer",
          label: "FG JSON Gate",
          task: "Run JSON gate without outputSchema",
          gate: {
            command: "node -e 'process.stdout.write(JSON.stringify({ok:true}))'",
            timeoutMs: 10_000,
            output: "json",
            schema: {
              type: "object",
              required: ["ok"],
              additionalProperties: false,
              properties: { ok: { type: "boolean" } },
            },
          },
        },
      ],
    });
    await projector.flush();
    assert.equal(
      upsertError,
      undefined,
      `SubagentRunStoreV2 upsert must not reject: ${String(upsertError)}`,
    );
    assert.match(fgFormatted, /Acceptance: accepted/u);
    assert.match(fgFormatted, /Structured Output \(host_gate\): valid/u);
    const persistedSnapshots = await v2Store.listByChat("chat-blast");
    assert.equal(persistedSnapshots.length, 1);
    const fgSnap = persistedSnapshots[0]!;
    assert.equal(fgSnap.state, "completed");
    assert.equal(fgSnap.acceptanceStatus, "accepted");
    assert.ok(fgSnap.milestones?.includes("verifying"));
    const rawStored = await storage.read();
    assert.equal(rawStored.status, "data");
    const rawDb = JSON.parse(rawStored.contents!.toString("utf8")) as {
      manifests: Array<{
        runId: string;
        provenance: string;
        outputSchemaDigest?: string;
        acceptancePolicyDigest?: string;
        structuredOutputStatus?: string;
        acceptanceStatus?: string;
      }>;
    };
    const fgManifest = rawDb.manifests.find((m) => m.runId === fgSnap.runId);
    assert.ok(fgManifest && fgManifest.provenance === "v2_native");
    assert.equal(fgManifest.outputSchemaDigest, undefined);
    assert.ok(fgManifest.acceptancePolicyDigest);
    assert.equal(fgManifest.structuredOutputStatus, "valid");
    assert.equal(fgManifest.acceptanceStatus, "accepted");

    // Blast #2 (Background): Persist background gate: { output: "json" } without task.outputSchema
    // through real SubagentRunStoreV2 (asserting manifestProgressesValidly accepts structuredOutputStatus).
    const bgAuth = makeAuthority(ws, { runId: "run-blast-bg-json", chatId: "chat-blast" });
    const bgGateSpec = parseSubagentAcceptanceInput(
      {
        mode: "verified",
        verify: {
          command: "echo json",
          timeoutMs: 5_000,
          output: "json",
          schema: {
            type: "object",
            required: ["ok"],
            additionalProperties: false,
            properties: { ok: { type: "boolean" } },
          },
        },
        reviewRequired: false,
      },
      undefined,
      { allowAcceptanceGates: true },
    )!;
    const bgHostShell = makeHostShell({
      workspace: ws,
      authority: bgAuth,
      runShell: async () => ({
        outcome: "exited",
        exitCode: 0,
        stdout: JSON.stringify({ ok: true }),
        stderr: "",
        cleanupConfirmed: true,
      }),
    });
    let bgDoneResolve: ((run: BackgroundSubagentRunV2) => void) | undefined;
    const bgDone = new Promise<BackgroundSubagentRunV2>((resolve) => {
      bgDoneResolve = resolve;
    });
    const bgRuntime = createBackgroundSubagentRuntimeV2({
      store: { selection: "v2", background: v2Store.background },
      onTerminal: (run) => bgDoneResolve?.(run),
      recordAcceptance: async (record) => {
        await v2Store.upsertAcceptanceRecord(record);
      },
      runChild: async () => makeChildResult({ summary: "BG done" }),
    });
    await bgRuntime.launch({
      prepared: {
        authority: bgAuth,
        snapshot: makeSnapshotV2({
          runId: "run-blast-bg-json",
          chatId: "chat-blast",
          workspaceId: ws.id,
          state: "queued",
          revision: 1,
          milestones: [],
        }),
        task: "BG JSON gate",
        groupId: "group-blast-bg",
      },
      execution: {
        runtime: runtimeModel,
        thinkingLevel: "low",
        workspaceRoot: wsDir,
        permission: "full",
        inheritedCeiling: SUBAGENT_READ_TOOL_NAMES,
        request: {
          role: "implementer",
          label: "BG JSON Gate",
          task: "BG JSON gate",
          acceptance: bgGateSpec,
        },
        acceptanceHostShell: bgHostShell.deps,
      },
    });
    const bgCompleted = await bgDone;
    assert.equal(bgCompleted.snapshot.state, "completed");
    assert.equal(bgCompleted.snapshot.acceptanceStatus, "accepted");
    assert.equal(bgCompleted.structuredOutputStatus, "valid");
    assert.equal(bgCompleted.manifest.outputSchemaDigest, undefined);
    assert.ok(bgCompleted.manifest.acceptancePolicyDigest);
    await bgRuntime.shutdown();

    // Blast #3: Foreground SubagentSupervisor passes acceptanceAttestationRequired: true for
    // omitted acceptance and acceptance: "auto" on writers when foreground acceptance is active,
    // and subagentRoleSystemPrompt includes ACCEPTANCE: guidance when enabled.
    const seenAttestationFlags: boolean[] = [];
    const attSupervisor = new SubagentSupervisor({
      generationId: "gen-blast-att",
      chatId: "chat-blast",
      workspaceId: ws.id,
      runtime: runtimeModel,
      thinkingLevel: "low",
      workspaceRoot: wsDir,
      permission: "full",
      inheritedCeiling: SUBAGENT_READ_TOOL_NAMES,
      allowAcceptanceGates: true,
      prepareRun: (prepInput) => persistence.prepareRun(prepInput),
      runChild: async (childInput) => {
        seenAttestationFlags.push(childInput.acceptanceAttestationRequired === true);
        return makeChildResult();
      },
    });
    await attSupervisor.execute({
      tasks: [
        { role: "implementer", label: "Omitted Default", task: "Edit A" },
        { role: "implementer", label: "Explicit Auto", task: "Edit B", acceptance: "auto" },
      ],
    });
    assert.deepEqual(seenAttestationFlags, [true, true]);
    const promptWithAttestation = subagentRoleSystemPrompt("implementer", {
      workspaceRead: true,
      workspaceWrite: true,
      shell: true,
      permission: "full",
      acceptanceAttestationRequired: true,
    });
    assert.match(promptWithAttestation, /ACCEPTANCE:\s*passed/u);

    // Blast #4: Rejected acceptance gate with outputSchema clears structuredOutput and NEVER
    // leaks "Verified structured output (JSON)" or "Structured Output: valid".
    const rejectedOutputSupervisor = new SubagentSupervisor({
      generationId: "gen-blast-rej-so",
      chatId: "chat-blast",
      workspaceId: ws.id,
      runtime: runtimeModel,
      thinkingLevel: "low",
      workspaceRoot: wsDir,
      permission: "full",
      inheritedCeiling: SUBAGENT_READ_TOOL_NAMES,
      allowAcceptanceGates: true,
      runChild: async () =>
        makeChildResult({
          summary: "Edited without attestation line.",
          structuredOutput: { ok: true },
          structuredOutputStatus: "valid",
        }),
    });
    const rejectedOutputText = await rejectedOutputSupervisor.execute({
      tasks: [
        {
          role: "implementer",
          label: "Schema + Rejected Gate",
          task: "Edit with schema",
          outputSchema: {
            type: "object",
            required: ["ok"],
            additionalProperties: false,
            properties: { ok: { type: "boolean" } },
          },
          acceptance: "checked",
        },
      ],
    });
    assert.match(rejectedOutputText, /Status: failed/u);
    assert.match(rejectedOutputText, /Acceptance: rejected/u);
    assert.doesNotMatch(rejectedOutputText, /Verified structured output \(JSON\)/u);
    assert.doesNotMatch(rejectedOutputText, /Structured Output: valid/u);

    // Blast #5b: Foreground retry preparation fails closed when source has acceptanceStatus or record.
    const retryAdapter = createSubagentRetryPreparationAdapterV2({
      store: dispatcher,
      control: { update: () => {} } as unknown as Parameters<
        typeof createSubagentRetryPreparationAdapterV2
      >[0]["control"],
      getChat: async () => ({
        id: "chat-blast",
        workspaceId: ws.id,
        providerId: "openai",
        model: "gpt-4.1-mini",
      }),
      getWorkspace: async () => ws,
      validateWorkspace: async () => {},
      resolveRuntime: async () => runtimeModel,
      runChild: async () => makeChildResult(),
      writeEnabled: () => true,
      requestApproval: async () => true,
    });
    await assert.rejects(
      async () =>
        await retryAdapter({
          source: fgSnap,
          retryOfRunId: fgSnap.runId,
          runId: "run-retry-blocked-1",
          childId: "child-retry-blocked-1",
          groupId: "group-retry-blocked-1",
          owner: {
            chatId: "chat-blast",
            workspaceId: ws.id,
            ownerDocumentId: "doc-blast",
            authorityRevision: 1,
          },
        }),
      /acceptance gate specification is no longer available/iu,
    );

    // Round 2 parity: shellEnabled: false + acceptanceGatesEnabled: true + acceptanceReviewerAvailable: true
    // pre-populates acceptancePolicyDigest in prepareRun so SubagentEventProjector + SubagentRunStoreV2
    // persist default foreground writer runs without manifestProgressesValidly rejection.
    const noShellPersistence = createForegroundSubagentPersistenceV2({
      store: dispatcher,
      generationId: "gen-blast-noshell",
      chatId: "chat-blast-noshell",
      workspace: ws,
      runtime: runtimeModel,
      thinkingLevel: "low",
      ownerDocumentId: "doc-blast-noshell",
      permission: "full",
      writeEnabled: true,
      shellEnabled: false,
      acceptanceGatesEnabled: true,
      acceptanceReviewerAvailable: true,
      requestApproval: async () => true,
      currentWorkspace: async () => ws,
      validateWorkspace: async () => {},
    });
    let noShellUpsertError: unknown;
    const noShellProjector = new SubagentEventProjector({
      generationId: "gen-blast-noshell",
      chatId: "chat-blast-noshell",
      workspaceId: ws.id,
      modelId: runtimeModel.model.id,
      onSnapshot: async (snapshot) => {
        try {
          await noShellPersistence.upsert(snapshot);
        } catch (err) {
          noShellUpsertError = err;
          throw err;
        }
      },
    });
    const noShellSupervisor = new SubagentSupervisor({
      generationId: "gen-blast-noshell",
      chatId: "chat-blast-noshell",
      workspaceId: ws.id,
      runtime: runtimeModel,
      thinkingLevel: "low",
      workspaceRoot: wsDir,
      permission: "full",
      inheritedCeiling: SUBAGENT_READ_TOOL_NAMES,
      projector: noShellProjector,
      allowAcceptanceGates: true,
      runAcceptanceReviewer: async () =>
        makeChildResult({
          role: "reviewer",
          status: "completed",
          structuredOutputStatus: "valid",
          structuredOutput: { verdict: "approve", summary: "OK", blockers: [] },
        }),
      prepareRun: (prepInput) => noShellPersistence.prepareRun(prepInput),
      runChild: async () => makeChildResult(),
    });
    const noShellFormatted = await noShellSupervisor.execute({
      tasks: [{ role: "implementer", label: "No-Shell Writer", task: "Edit file" }],
    });
    await noShellProjector.flush();
    assert.equal(
      noShellUpsertError,
      undefined,
      `No-shell upsert failed: ${String(noShellUpsertError)}`,
    );
    assert.match(noShellFormatted, /Acceptance: accepted/u);
    const noShellSnaps = await v2Store.listByChat("chat-blast-noshell");
    assert.equal(noShellSnaps.length, 1);
    assert.equal(noShellSnaps[0]?.acceptanceStatus, "accepted");
    assert.ok(noShellSnaps[0]?.milestones?.includes("verifying"));
  } finally {
    fs.rmSync(wsDir, { recursive: true, force: true });
  }
});
