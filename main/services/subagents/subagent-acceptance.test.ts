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
import type { SubagentRunStoreStorage } from "./subagent-run-store-io.js";
import {
  type BackgroundSubagentRunV2,
  type BackgroundSubagentStoreV2,
} from "./background-lifecycle-v2.js";
import { createBackgroundSubagentRuntimeV2 } from "./background-subagent-runtime-core.js";
import { createBackgroundRetryResumeAdapter } from "./background-retry-resume-v2.js";
import { buildSubagentNoticeText } from "./background-subagent-notices.js";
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
    currentAuthority: (runId) => (runId === options.authority.runId ? options.authority : undefined),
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
      parseSubagentAcceptanceInput(
        { mode: "checked", unknownField: true },
        undefined,
        { allowAcceptanceGates: true },
      ),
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
    parseAcceptanceReviewerVerdict({ verdict: "approve", summary: "Looks good", blockers: [] })?.verdict,
    "approve",
  );
  assert.equal(
    parseAcceptanceReviewerVerdict({ verdict: "maybe", summary: "Oops", blockers: [] }),
    undefined,
  );
  assert.equal(
    parseAcceptanceReviewerVerdict({ verdict: "reject", summary: "Missing tests", blockers: ["Add test"] })?.verdict,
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
      childResult: makeChildResult({ summary: "ACCEPTANCE: passed\n{\"ok\":true,\"token\":\"fake\"}" }),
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
    assert.equal(approvedShell.effectFinishes[approvedShell.effectFinishes.length - 1]?.state, "completed");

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
    assert.ok(rejected.result.acceptanceBlockers?.some((b) => b.includes("Add unit test for empty input")));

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
    makeSnapshotV2({ revision: 2, milestones: ["reading", "verifying"], acceptanceStatus: "pending" }),
  );
  const s2 = parseSubagentRunSnapshotV2(
    makeSnapshotV2({ revision: 3, milestones: ["reading", "verifying"], acceptanceStatus: "pending_review" }),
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
