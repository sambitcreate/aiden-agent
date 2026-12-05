import assert from "node:assert/strict";
import test from "node:test";
import {
  canonicalizeJsonForFingerprint,
  computeWorkflowDefinitionDigest,
  computeWorkflowStepFingerprint,
  evaluateWorkflowStepReuseEligibility,
  isWorkflowEligibleForAutoResume,
  isWorkflowExplicitlyResumable,
  MAX_WORKFLOW_REPLAY_BYTES,
  MAX_WORKFLOW_RESUME_CHAIN_DEPTH,
  parseWorkflowRunRecordV2,
  reconcileWorkflowRunAfterRestart,
  sanitizeWorkflowDescriptorPayloadJson,
  sanitizeWorkflowReplayStructuredJson,
  sanitizeWorkflowReplaySummary,
  WORKFLOW_AUTO_RESUME_MAX_AGE_MS,
  WORKFLOW_RECORD_VERSION_V2,
  WORKFLOW_RESUME_ERROR_CODES,
  workflowHasUncompletedMutatingSteps,
  type WorkflowRunRecordV2,
  type WorkflowStepJournalEntryV2,
} from "./workflow-reuse-core.js";
import { createSubagentAuthorityV2 } from "./authority-v2.js";
import { parseSubagentRunSnapshotV2 } from "../../../renderer/shared/subagent-runs.js";
import { createSubagentRunStoreV2 } from "./subagent-run-store-v2-core.js";
import {
  SubagentRunStoreStorageError,
  type SubagentRunStoreGeneration,
  type SubagentRunStoreStorage,
} from "./subagent-run-store-io.js";

function createInMemoryStorage(initialJson?: string): SubagentRunStoreStorage {
  let contents: string | undefined = initialJson;
  let counter = initialJson !== undefined ? 1 : 0;
  let generation: SubagentRunStoreGeneration =
    initialJson !== undefined ? "1-1-1-1-1-1-1-1-1" : "missing";
  return {
    async cleanup() {
      return false;
    },
    async read() {
      if (contents === undefined) {
        return { status: "missing" as const, contents: undefined, generation: "missing" as const };
      }
      return {
        status: "data" as const,
        contents: Buffer.from(contents, "utf8"),
        generation: generation as string,
      };
    },
    async write(expected, nextContent) {
      if (expected !== generation) {
        throw new SubagentRunStoreStorageError("destination_changed");
      }
      counter += 1;
      generation = `${counter.toString(16)}-1-1-1-1-1-1-1-1`;
      contents = nextContent;
      return generation;
    },
    async syncDirectory() {},
    async close() {},
  };
}

function makeStep(overrides: Partial<WorkflowStepJournalEntryV2> = {}): WorkflowStepJournalEntryV2 {
  const definitionDigest = computeWorkflowDefinitionDigest({
    kind: "pipeline",
    payload: { lanes: [] },
  });
  const fingerprint = computeWorkflowStepFingerprint({
    definitionDigest,
    laneId: "lane-api",
    stepKey: "implement",
    canonicalParams: { role: "implementer", task: "Build API" },
    baseGitHeadSha: "0123456789abcdef0123456789abcdef01234567",
  });
  return {
    stepKey: "implement",
    laneId: "lane-api",
    stageIndex: 0,
    runId: "run_wf_step_1",
    role: "implementer",
    fingerprint,
    outcome: "completed",
    acceptanceRequired: true,
    acceptanceOutcome: "passed",
    requiredCapabilities: {
      workspaceRead: true,
      workspaceWrite: true,
      shell: false,
      web: false,
      delegation: false,
    },
    baseGitHeadSha: "0123456789abcdef0123456789abcdef01234567",
    worktreeHeadSha: "abcdef0123456789abcdef0123456789abcdef01",
    replaySummary: "Implemented API route and unit tests.",
    replayStructuredOutputJson: JSON.stringify({ ok: true, files: ["api.ts"] }),
    recordedAt: 1_700_000_000_000,
    ...overrides,
  };
}

function makeWorkflowRecord(overrides: Partial<WorkflowRunRecordV2> = {}): WorkflowRunRecordV2 {
  const definitionDigest = computeWorkflowDefinitionDigest({
    kind: "pipeline",
    payload: { lanes: [] },
  });
  return {
    version: WORKFLOW_RECORD_VERSION_V2,
    workflowId: "wf_reuse_core_1",
    chatId: "chat_wf_1",
    workspaceId: "ws_wf_1",
    state: "interrupted",
    createdAt: 1_700_000_000_000,
    updatedAt: 1_700_000_010_000,
    finishedAt: 1_700_000_010_000,
    resumeChainDepth: 0,
    autoResumeEligible: true,
    descriptor: {
      version: WORKFLOW_RECORD_VERSION_V2,
      kind: "pipeline",
      definitionDigest,
      label: "Release pipeline",
      isolation: "lane-worktree",
      sanitizedPayloadJson: JSON.stringify({ lanes: [] }),
      reusableAuthority: false,
    },
    steps: [makeStep()],
    ...overrides,
  };
}

test("workflow-reuse-core parses valid WorkflowRunRecordV2 and rejects reusableAuthority!==false, unknown keys, and over-limit depth", () => {
  const valid = makeWorkflowRecord();
  const parsed = parseWorkflowRunRecordV2(valid);
  assert.ok(parsed);
  assert.equal(parsed.descriptor.reusableAuthority, false);
  assert.equal(parsed.steps.length, 1);

  // Rejects reusableAuthority: true
  assert.equal(
    parseWorkflowRunRecordV2({
      ...valid,
      descriptor: { ...valid.descriptor, reusableAuthority: true },
    }),
    undefined,
  );

  // Rejects unknown top-level key
  assert.equal(parseWorkflowRunRecordV2({ ...valid, extraKey: "smuggled" }), undefined);

  // Rejects resumeChainDepth > 16
  assert.equal(
    parseWorkflowRunRecordV2({ ...valid, resumeChainDepth: MAX_WORKFLOW_RESUME_CHAIN_DEPTH + 1 }),
    undefined,
  );

  // Rejects replaySummary > 16 KiB
  assert.equal(
    parseWorkflowRunRecordV2({
      ...valid,
      steps: [makeStep({ replaySummary: "x".repeat(MAX_WORKFLOW_REPLAY_BYTES + 10) })],
    }),
    undefined,
  );
});

test("canonical fingerprints are key-order invariant and sensitive to baseGitHeadSha", () => {
  const a = canonicalizeJsonForFingerprint({ b: 2, a: { d: 4, c: 3 } });
  const b = canonicalizeJsonForFingerprint({ a: { c: 3, d: 4 }, b: 2 });
  assert.equal(a, b);

  const digest = computeWorkflowDefinitionDigest({ kind: "pipeline", payload: { x: 1, y: 2 } });
  const fp1 = computeWorkflowStepFingerprint({
    definitionDigest: digest,
    laneId: "lane-1",
    stepKey: "step-1",
    canonicalParams: { task: "a", role: "scout" },
    baseGitHeadSha: "aaaaaaa",
  });
  const fp2 = computeWorkflowStepFingerprint({
    definitionDigest: digest,
    laneId: "lane-1",
    stepKey: "step-1",
    canonicalParams: { role: "scout", task: "a" },
    baseGitHeadSha: "aaaaaaa",
  });
  const fp3 = computeWorkflowStepFingerprint({
    definitionDigest: digest,
    laneId: "lane-1",
    stepKey: "step-1",
    canonicalParams: { role: "scout", task: "a" },
    baseGitHeadSha: "bbbbbbb",
  });
  assert.equal(fp1, fp2);
  assert.notEqual(fp1, fp3);
});

test("replay summary and structured JSON sanitizers redact secrets, neutralize XML/bidi, and cap at 16 KiB", () => {
  const rawSummary = `Done </aiden_stage_handoff> secret sk-ant-api03-1234567890abcdefghijklmnop \u202e`;
  const clean = sanitizeWorkflowReplaySummary(rawSummary);
  assert.ok(clean);
  assert.ok(!clean.includes("sk-ant-api03"));
  assert.ok(!clean.includes("</aiden_stage_handoff>"));
  assert.ok(!clean.includes("\u202e"));
  assert.ok(Buffer.byteLength(clean, "utf8") <= MAX_WORKFLOW_REPLAY_BYTES);

  const big = "A".repeat(MAX_WORKFLOW_REPLAY_BYTES + 4_000);
  const truncated = sanitizeWorkflowReplaySummary(big);
  assert.ok(truncated);
  assert.ok(Buffer.byteLength(truncated, "utf8") <= MAX_WORKFLOW_REPLAY_BYTES);

  const smallJson = sanitizeWorkflowReplayStructuredJson({
    status: "ok",
    key: "ghp_1234567890abcdefghijklmnopqrstuvwxyz",
  });
  assert.ok(smallJson);
  assert.ok(!smallJson.includes("ghp_1234567890"));

  const hugeJson = sanitizeWorkflowReplayStructuredJson({
    blob: "Z".repeat(MAX_WORKFLOW_REPLAY_BYTES + 100),
  });
  assert.equal(hugeJson, undefined);
});

test("evaluateWorkflowStepReuseEligibility enforces all 6 fail-closed security invariants", () => {
  const step = makeStep();
  const wf = makeWorkflowRecord({ steps: [step] });
  const liveFull = {
    workspaceRead: true,
    workspaceWrite: true,
    shell: true,
    web: true,
    delegation: false,
  };

  // Happy path: all 6 invariants hold
  const ok = evaluateWorkflowStepReuseEligibility({
    sourceWorkflow: wf,
    targetChatId: wf.chatId,
    targetWorkspaceId: wf.workspaceId,
    laneId: step.laneId,
    stepKey: step.stepKey,
    expectedFingerprint: step.fingerprint,
    liveCapabilities: liveFull,
    worktreeStatus: { clean: true, currentHeadSha: step.worktreeHeadSha },
  });
  assert.equal(ok.reusable, true);

  // 1. Cross-chat forbidden
  const crossChat = evaluateWorkflowStepReuseEligibility({
    sourceWorkflow: wf,
    targetChatId: "chat_other",
    targetWorkspaceId: wf.workspaceId,
    laneId: step.laneId,
    stepKey: step.stepKey,
    expectedFingerprint: step.fingerprint,
    liveCapabilities: liveFull,
    worktreeStatus: { clean: true, currentHeadSha: step.worktreeHeadSha },
  });
  assert.equal(crossChat.reusable, false);
  assert.equal(crossChat.errorCode, WORKFLOW_RESUME_ERROR_CODES.CROSS_SCOPE_REUSE_FORBIDDEN);

  // 2. Outcome not completed
  const failedWf = makeWorkflowRecord({ steps: [makeStep({ outcome: "failed" })] });
  const failedRes = evaluateWorkflowStepReuseEligibility({
    sourceWorkflow: failedWf,
    targetChatId: failedWf.chatId,
    targetWorkspaceId: failedWf.workspaceId,
    laneId: step.laneId,
    stepKey: step.stepKey,
    expectedFingerprint: step.fingerprint,
    liveCapabilities: liveFull,
    worktreeStatus: { clean: true, currentHeadSha: step.worktreeHeadSha },
  });
  assert.equal(failedRes.reusable, false);
  assert.equal(failedRes.reason, "not_completed");

  // 3. Track B acceptance rejected/pending
  const rejectedWf = makeWorkflowRecord({
    steps: [makeStep({ acceptanceRequired: true, acceptanceOutcome: "rejected" })],
  });
  const rejectedRes = evaluateWorkflowStepReuseEligibility({
    sourceWorkflow: rejectedWf,
    targetChatId: rejectedWf.chatId,
    targetWorkspaceId: rejectedWf.workspaceId,
    laneId: step.laneId,
    stepKey: step.stepKey,
    expectedFingerprint: step.fingerprint,
    liveCapabilities: liveFull,
    worktreeStatus: { clean: true, currentHeadSha: step.worktreeHeadSha },
  });
  assert.equal(rejectedRes.reusable, false);
  assert.equal(rejectedRes.reason, "acceptance_not_passed");

  // 4. Fingerprint mismatch
  const fpMismatch = evaluateWorkflowStepReuseEligibility({
    sourceWorkflow: wf,
    targetChatId: wf.chatId,
    targetWorkspaceId: wf.workspaceId,
    laneId: step.laneId,
    stepKey: step.stepKey,
    expectedFingerprint: "0".repeat(64),
    liveCapabilities: liveFull,
    worktreeStatus: { clean: true, currentHeadSha: step.worktreeHeadSha },
  });
  assert.equal(fpMismatch.reusable, false);
  assert.equal(fpMismatch.reason, "fingerprint_mismatch");

  // 5. Capability revoked
  const capDenied = evaluateWorkflowStepReuseEligibility({
    sourceWorkflow: wf,
    targetChatId: wf.chatId,
    targetWorkspaceId: wf.workspaceId,
    laneId: step.laneId,
    stepKey: step.stepKey,
    expectedFingerprint: step.fingerprint,
    liveCapabilities: { ...liveFull, workspaceWrite: false },
    worktreeStatus: { clean: true, currentHeadSha: step.worktreeHeadSha },
  });
  assert.equal(capDenied.reusable, false);
  assert.equal(capDenied.errorCode, WORKFLOW_RESUME_ERROR_CODES.AUTHORITY_DENIED_ON_RESUME);

  // 6. Worktree dirty or HEAD moved
  const dirty = evaluateWorkflowStepReuseEligibility({
    sourceWorkflow: wf,
    targetChatId: wf.chatId,
    targetWorkspaceId: wf.workspaceId,
    laneId: step.laneId,
    stepKey: step.stepKey,
    expectedFingerprint: step.fingerprint,
    liveCapabilities: liveFull,
    worktreeStatus: { clean: false, currentHeadSha: step.worktreeHeadSha },
  });
  assert.equal(dirty.reusable, false);
  assert.equal(dirty.errorCode, WORKFLOW_RESUME_ERROR_CODES.WORKTREE_DRIFT_DETECTED);

  const movedHead = evaluateWorkflowStepReuseEligibility({
    sourceWorkflow: wf,
    targetChatId: wf.chatId,
    targetWorkspaceId: wf.workspaceId,
    laneId: step.laneId,
    stepKey: step.stepKey,
    expectedFingerprint: step.fingerprint,
    liveCapabilities: liveFull,
    worktreeStatus: { clean: true, currentHeadSha: "9999999999999999999999999999999999999999" },
  });
  assert.equal(movedHead.reusable, false);
  assert.equal(movedHead.errorCode, WORKFLOW_RESUME_ERROR_CODES.WORKTREE_DRIFT_DETECTED);
});

test("restart reconciliation, 24h auto-resume cutoff, and explicit resumability enforce lifecycle rules", () => {
  const now = 1_700_000_050_000;
  const runningWithClaim = makeWorkflowRecord({
    state: "running",
    finishedAt: undefined,
    activeClaim: {
      claimId: "wfclaim_stale",
      ownerId: "dead_pid",
      claimedAt: now - 10_000,
      expiresAt: now + 60_000,
    },
  });
  const reconciled = reconcileWorkflowRunAfterRestart(runningWithClaim, now);
  assert.equal(reconciled.state, "interrupted");
  assert.equal(reconciled.activeClaim, undefined);
  assert.equal(isWorkflowEligibleForAutoResume(reconciled, now + 1_000), true);
  assert.equal(
    isWorkflowEligibleForAutoResume(reconciled, now + WORKFLOW_AUTO_RESUME_MAX_AGE_MS + 1),
    false,
  );

  // Manually stopped workflow is explicitly resumable, NOT auto-resumed
  const stopped = makeWorkflowRecord({ state: "stopped" });
  assert.equal(isWorkflowEligibleForAutoResume(stopped, stopped.updatedAt + 1_000), false);
  assert.equal(isWorkflowExplicitlyResumable(stopped), true);

  // Chain depth 16 is neither auto-resumable nor explicitly resumable
  const maxed = makeWorkflowRecord({ resumeChainDepth: MAX_WORKFLOW_RESUME_CHAIN_DEPTH });
  assert.equal(isWorkflowEligibleForAutoResume(maxed, maxed.updatedAt + 1_000), false);
  assert.equal(isWorkflowExplicitlyResumable(maxed), false);
});

test("SubagentRunStoreV2 loads legacy V2 store lacking workflows, reconciles running workflows on restart, enforces atomic CAS claims, and purges workflows on deleteChat", async () => {
  // Legacy V2 database JSON without `workflows` property must parse cleanly.
  const legacyJson = JSON.stringify({
    version: 2,
    storeRevision: 2,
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
    backgroundRuns: [],
    acceptanceRecords: [],
    approvals: [],
    effects: [],
    pendingChatDeletions: [],
    deletionTransactions: [],
  });
  const storage = createInMemoryStorage(legacyJson);
  let clock = 1_700_000_010_000;
  const store1 = createSubagentRunStoreV2(async () => "/tmp/wf-reuse-core-test", {
    storageFactory: () => storage,
    now: () => clock,
  });
  await store1.initialize();
  assert.deepEqual(await store1.listInterruptedWorkflowRuns(), []);

  // Upsert a running workflow with an active claim (simulating crash before clean stop).
  const running = makeWorkflowRecord({
    state: "running",
    finishedAt: undefined,
    activeClaim: {
      claimId: "wfclaim_crash",
      ownerId: "old_process",
      claimedAt: clock,
      expiresAt: clock + 60_000,
    },
  });
  await store1.upsertWorkflowRun(running);
  await store1.flush();

  // Reopen store after restart: running -> interrupted and stale claim cleared!
  clock += 5_000;
  const store2 = createSubagentRunStoreV2(async () => "/tmp/wf-reuse-core-test", {
    storageFactory: () => storage,
    now: () => clock,
  });
  await store2.initialize();
  const interrupted = await store2.listInterruptedWorkflowRuns();
  assert.equal(interrupted.length, 1);
  assert.equal(interrupted[0]!.state, "interrupted");
  assert.equal(interrupted[0]!.activeClaim, undefined);

  // Atomic claim CAS: first acquires, second gets busy, release allows re-claim.
  const c1 = await store2.claimWorkflowResume({
    workflowId: running.workflowId,
    chatId: running.chatId,
    claimId: "wfclaim_a",
    ownerId: "owner_a",
  });
  assert.equal(c1.claimed, true);

  const c2 = await store2.claimWorkflowResume({
    workflowId: running.workflowId,
    chatId: running.chatId,
    claimId: "wfclaim_b",
    ownerId: "owner_b",
  });
  assert.equal(c2.claimed, false);
  if (!c2.claimed) assert.equal(c2.reason, "busy");

  assert.equal(await store2.releaseWorkflowResumeClaim(running.workflowId, "wfclaim_wrong"), false);
  assert.equal(await store2.releaseWorkflowResumeClaim(running.workflowId, "wfclaim_a"), true);

  // deleteChat purges workflows atomically!
  await store2.deleteChat(running.chatId);
  assert.equal(await store2.getWorkflowRun(running.workflowId), null);
  assert.deepEqual(await store2.listWorkflowRunsByChat(running.chatId), []);
  assert.deepEqual(await store2.listInterruptedWorkflowRuns(), []);
});

test("reconcileWorkflowRunAfterRestart preserves updatedAt so >24h crashed workflows are NOT auto-resumed (#268-1)", () => {
  const now = 1_700_200_000_000;
  const staleRunning = makeWorkflowRecord({
    state: "running",
    createdAt: now - WORKFLOW_AUTO_RESUME_MAX_AGE_MS - 3_600_000,
    updatedAt: now - WORKFLOW_AUTO_RESUME_MAX_AGE_MS - 3_600_000, // 25h ago
    finishedAt: undefined,
    autoResumeEligible: true,
    activeClaim: {
      claimId: "wfclaim_old",
      ownerId: "dead_pid",
      claimedAt: now - WORKFLOW_AUTO_RESUME_MAX_AGE_MS - 3_600_000,
      expiresAt: now - 1000,
    },
  });
  const reconciled = reconcileWorkflowRunAfterRestart(staleRunning, now);
  assert.equal(reconciled.state, "interrupted");
  assert.equal(reconciled.activeClaim, undefined);
  assert.equal(reconciled.updatedAt, staleRunning.updatedAt);
  assert.equal(isWorkflowEligibleForAutoResume(reconciled, now), false);
});

test("workflowHasUncompletedMutatingSteps detects unstarted downstream mutating stages in descriptor (#268-2) and sanitizeWorkflowDescriptorPayloadJson strips reuseFrom and redacts secrets (#267-1, #268-4)", () => {
  const twoStagePayload = {
    label: "Scout then Implement",
    reuseFrom: "wf_prior",
    lanes: [
      {
        laneId: "lane-a",
        stages: [
          {
            key: "s0",
            role: "scout",
            task: "Inspect with sk-ant-api03-1234567890abcdefghijklmnop",
          },
          {
            key: "s1",
            role: "implementer",
            task: "Edit files",
            capabilities: { workspaceWrite: true },
          },
        ],
      },
    ],
  };
  const sanitizedJson = sanitizeWorkflowDescriptorPayloadJson(twoStagePayload);
  assert.ok(!sanitizedJson.includes("reuseFrom"));
  assert.ok(!sanitizedJson.includes("sk-ant-api03-1234567890"));

  // Digest ignores reuseFrom so retry with reuseFrom matches original workflow digest.
  const d1 = computeWorkflowDefinitionDigest({ kind: "pipeline", payload: twoStagePayload });
  const { reuseFrom: _omit, ...withoutReuseFrom } = twoStagePayload;
  const d2 = computeWorkflowDefinitionDigest({ kind: "pipeline", payload: withoutReuseFrom });
  assert.equal(d1, d2);

  // Crashed after stage 0 (scout) completed; stage 1 (implementer) is NOT in steps yet!
  const crashedAfterScout = makeWorkflowRecord({
    state: "interrupted",
    descriptor: {
      version: WORKFLOW_RECORD_VERSION_V2,
      kind: "pipeline",
      definitionDigest: d1,
      isolation: "shared",
      sanitizedPayloadJson: sanitizedJson,
      reusableAuthority: false,
    },
    steps: [
      makeStep({
        laneId: "lane-a",
        stepKey: "s0",
        stageIndex: 0,
        role: "scout",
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
      }),
    ],
  });
  assert.equal(workflowHasUncompletedMutatingSteps(crashedAfterScout), true);

  // Pure read-only 2-stage pipeline returns false.
  const readOnlyPayload = {
    lanes: [
      {
        laneId: "lane-ro",
        stages: [
          { key: "s0", role: "scout", task: "Read" },
          { key: "s1", role: "planner", task: "Plan" },
        ],
      },
    ],
  };
  const readOnlyWf = makeWorkflowRecord({
    state: "interrupted",
    descriptor: {
      version: WORKFLOW_RECORD_VERSION_V2,
      kind: "pipeline",
      definitionDigest: computeWorkflowDefinitionDigest({
        kind: "pipeline",
        payload: readOnlyPayload,
      }),
      isolation: "shared",
      sanitizedPayloadJson: sanitizeWorkflowDescriptorPayloadJson(readOnlyPayload),
      reusableAuthority: false,
    },
    steps: [],
  });
  assert.equal(workflowHasUncompletedMutatingSteps(readOnlyWf), false);

  // Root pipeline capabilities (`web: true` or `mcp: ["tool"]`) inherited by unstarted scout MUST trigger true (#274-2).
  const rootWebPayload = {
    capabilities: { web: true },
    lanes: [{ laneId: "lane-web", stages: [{ key: "s0", role: "scout", task: "Browse docs" }] }],
  };
  const rootWebWf = makeWorkflowRecord({
    state: "interrupted",
    descriptor: {
      version: WORKFLOW_RECORD_VERSION_V2,
      kind: "pipeline",
      definitionDigest: computeWorkflowDefinitionDigest({
        kind: "pipeline",
        payload: rootWebPayload,
      }),
      isolation: "shared",
      sanitizedPayloadJson: sanitizeWorkflowDescriptorPayloadJson(rootWebPayload),
      reusableAuthority: false,
    },
    steps: [],
  });
  assert.equal(workflowHasUncompletedMutatingSteps(rootWebWf), true);

  const rootMcpPayload = {
    capabilities: { mcp: ["github.search"] },
    lanes: [
      {
        laneId: "lane-mcp",
        stages: [
          { key: "s0", role: "scout", task: "Query issues", capabilities: { workspaceRead: true } },
        ],
      },
    ],
  };
  const rootMcpWf = makeWorkflowRecord({
    state: "interrupted",
    descriptor: {
      version: WORKFLOW_RECORD_VERSION_V2,
      kind: "pipeline",
      definitionDigest: computeWorkflowDefinitionDigest({
        kind: "pipeline",
        payload: rootMcpPayload,
      }),
      isolation: "shared",
      sanitizedPayloadJson: sanitizeWorkflowDescriptorPayloadJson(rootMcpPayload),
      reusableAuthority: false,
    },
    steps: [],
  });
  assert.equal(workflowHasUncompletedMutatingSteps(rootMcpWf), true);
});

test("SubagentRunStoreV2 preserves activeClaim against unrelated upserts (#268-5c) and projects canResumeWorkflow on read (#267-3)", async () => {
  const baseJson = JSON.stringify({
    version: 2,
    storeRevision: 2,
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
    backgroundRuns: [],
    acceptanceRecords: [],
    approvals: [],
    effects: [],
    pendingChatDeletions: [],
    deletionTransactions: [],
  });
  const storage = createInMemoryStorage(baseJson);
  const now = 1_700_000_050_000;
  const store = createSubagentRunStoreV2(async () => "/tmp/wf-claim-resumable-test", {
    storageFactory: () => storage,
    now: () => now,
  });
  await store.initialize();

  const wf = makeWorkflowRecord({ workflowId: "wf_res_proj_1", state: "interrupted" });
  await store.upsertWorkflowRun(wf);

  // Claim the workflow, then verify an upsert omitting activeClaim preserves it and conflicting claimId throws.
  const claimed = await store.claimWorkflowResume({
    workflowId: wf.workflowId,
    chatId: wf.chatId,
    claimId: "wfclaim_live_1",
    ownerId: "owner_1",
    ttlMs: 60_000,
  });
  assert.equal(claimed.claimed, true);
  await store.upsertWorkflowRun({ ...wf, autoResumeEligible: false });
  const afterUpsert = await store.getWorkflowRun(wf.workflowId);
  assert.equal(afterUpsert?.activeClaim?.claimId, "wfclaim_live_1");

  await assert.rejects(
    () =>
      store.upsertWorkflowRun({
        ...wf,
        activeClaim: {
          claimId: "wfclaim_hijack",
          ownerId: "attacker",
          claimedAt: now,
          expiresAt: now + 60_000,
        },
      }),
    /cannot overwrite an active resume claim/u,
  );
  await store.releaseWorkflowResumeClaim(wf.workflowId, "wfclaim_live_1");

  // Upsert a workflow stage snapshot without canResumeWorkflow; store.listByChat & store.get project canResumeWorkflow: true.
  const snap = parseSubagentRunSnapshotV2({
    version: 2,
    runId: "run_proj_1",
    groupId: "group_proj_1",
    generationId: "gen_proj_1",
    childId: "child_proj_1",
    chatId: wf.chatId,
    workspaceId: wf.workspaceId,
    revision: 1,
    role: "scout",
    label: "Stage 0",
    taskPreview: "Inspect",
    state: "interrupted",
    startedAt: now - 1000,
    updatedAt: now,
    finishedAt: now,
    modelId: "claude-sonnet-4-6",
    turns: 1,
    tools: 1,
    tokens: 50,
    milestones: ["reading"],
    warnings: [],
    depth: 1,
    execution: "foreground",
    context: "fresh",
    authorityRevision: 1,
    workflow: {
      workflowId: wf.workflowId,
      laneId: "lane-api",
      laneIndex: 0,
      stageKey: "implement",
      stageIndex: 0,
      stageCount: 2,
      laneStatus: "failed",
    },
  });
  assert.ok(snap);
  const authority = createSubagentAuthorityV2({
    runId: snap.runId,
    grantId: "grant_proj_1",
    treeRootId: snap.runId,
    generationId: snap.generationId,
    chatId: snap.chatId,
    workspaceId: snap.workspaceId,
    workspaceRevision: "rev-1",
    ownerDocumentId: "doc-1",
    providerFingerprint: "p",
    modelFingerprint: "m",
    thinkingLevel: "off",
    depth: 1,
    execution: "foreground",
    context: "fresh",
    contextRevision: "fresh",
    authorityRevision: 1,
    expiresAt: now + 60_000,
    capabilities: {
      workspaceRead: true,
      workspaceWrite: false,
      shell: false,
      web: false,
      delegation: false,
      mcp: [],
    },
    budgets: {
      maxTurns: 4,
      maxToolCalls: 8,
      maxOutputChars: 10_000,
      maxTokens: 20_000,
      maxNetworkOperations: 2,
      deadlineMs: 30_000,
      maxLaunches: 1,
      maxDepth: 1,
      maxActive: 1,
      maxQueued: 1,
    },
  });
  await store.upsert(snap, {
    version: 2,
    provenance: "v2_native",
    runId: snap.runId,
    generationId: snap.generationId,
    childId: snap.childId,
    chatId: snap.chatId,
    workspaceId: snap.workspaceId,
    task: "Inspect",
    reusableAuthority: false,
    authority,
  });

  const listed = await store.listByChat(wf.chatId);
  assert.equal(listed[0]?.canResumeWorkflow, true);
  assert.equal((await store.get(snap.runId))?.canResumeWorkflow, true);

  // Once workflow completes, canResumeWorkflow disappears on read.
  await store.upsertWorkflowRun({ ...wf, state: "completed", updatedAt: now + 100 });
  const listedAfter = await store.listByChat(wf.chatId);
  assert.equal(listedAfter[0]?.canResumeWorkflow, undefined);
});
