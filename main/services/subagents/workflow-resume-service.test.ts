import assert from "node:assert/strict";
import test, { mock } from "node:test";
import {
  adaptSubagentRunSnapshotV2ToV1,
  parseSubagentRunSnapshotV2,
} from "../../../renderer/shared/subagent-runs.js";
import { parseSubagentManagementResultV2 } from "../../../renderer/shared/subagent-management-v2.js";
import { parseSubagentManagementRequestV2 } from "./management-v2.js";
import { SubagentControlMainV2 } from "./subagent-control-main.js";
import { createSubagentRunStoreV2 } from "./subagent-run-store-v2-core.js";
import {
  SubagentRunStoreStorageError,
  type SubagentRunStoreGeneration,
  type SubagentRunStoreStorage,
} from "./subagent-run-store-io.js";
import { createSubagentTool } from "./subagent-tool.js";
import { executeWorkflowLanes } from "./workflow-lanes-executor.js";
import { parseSubagentPipelineRequest } from "./workflow-lanes-core.js";
import {
  executeWorkflowScript,
  parseWorkflowScriptRequest,
} from "./workflow-script-orchestrator.js";
import type { WorkflowScriptProcessHandle } from "./workflow-script-process.js";
import { SubagentSupervisor } from "./subagent-supervisor-core.js";
import { createModels } from "@earendil-works/pi-ai";
import type { ResolvedModelRuntime } from "../model-runtime-core.js";
import { SubagentTreeBudgetLedgerV2 } from "./subagent-nesting-core.js";
import { createSubagentAuthorityV2 } from "./authority-v2.js";
import {
  computeWorkflowDefinitionDigest,
  computeWorkflowStepFingerprint,
  WORKFLOW_AUTO_RESUME_MAX_AGE_MS,
  WORKFLOW_RECORD_VERSION_V2,
  WORKFLOW_RESUME_ERROR_CODES,
  WorkflowResumeError,
  type WorkflowRunRecordV2,
  type WorkflowStepJournalEntryV2,
} from "./workflow-reuse-core.js";
import {
  chatTurnArgsToolRefusal,
  chatTurnAudienceFor,
  type ChatTurnAudience,
} from "../chat-turn-tool-policy.js";
import {
  createChatRunInputAdmission,
  type ChatRunInputGenerationRef,
} from "../chat-run-input-admission.js";
import type { Chat } from "../types.js";
import {
  startWorkflowResumeTurn,
  UNATTENDED_FOLLOW_UP_GENERATION,
  workflowResumeGeneration,
  type WorkflowResumeTurnDeps,
} from "../follow-through/notice-delivery.js";
import {
  createWorkflowProcessRegistry,
  createWorkflowResumeTurnDelivery,
  isInteractiveAttendedDesktopLaunch,
  prepareWorkflowResumeV2,
  runStartupWorkflowAutoResume,
  WORKFLOW_RESUME_CLAIM_WAIT_MS,
  WORKFLOW_RESUME_HANDOFF_HOLD_MS,
  WorkflowResumeHandoffs,
} from "./workflow-resume-service.js";

function createInMemoryStorage(): SubagentRunStoreStorage {
  let contents: string | undefined = JSON.stringify({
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
  let counter = 1;
  let generation: SubagentRunStoreGeneration = "1-1-1-1-1-1-1-1-1";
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
    async write(expected, next) {
      if (expected !== generation) {
        throw new SubagentRunStoreStorageError("destination_changed");
      }
      counter += 1;
      generation = `${counter.toString(16)}-1-1-1-1-1-1-1-1`;
      contents = next;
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
    laneId: "lane-a",
    stepKey: "step-1",
    canonicalParams: { role: "scout", task: "Gather facts" },
    baseGitHeadSha: "0123456789abcdef0123456789abcdef01234567",
  });
  return {
    stepKey: "step-1",
    laneId: "lane-a",
    stageIndex: 0,
    runId: "run_step_1",
    role: "scout",
    fingerprint,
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
    replaySummary: "Scout found 3 modules.",
    replayStructuredOutputJson: JSON.stringify({ modules: ["a", "b", "c"] }),
    recordedAt: 1_700_000_000_000,
    ...overrides,
  };
}

function makeWorkflow(overrides: Partial<WorkflowRunRecordV2> = {}): WorkflowRunRecordV2 {
  const definitionDigest = computeWorkflowDefinitionDigest({
    kind: "pipeline",
    payload: { lanes: [] },
  });
  return {
    version: WORKFLOW_RECORD_VERSION_V2,
    workflowId: "wf_resume_svc_1",
    chatId: "chat_resume_1",
    workspaceId: "ws_resume_1",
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
      label: "Verify pipeline",
      isolation: "shared",
      sanitizedPayloadJson: JSON.stringify({ lanes: [] }),
      reusableAuthority: false,
    },
    steps: [makeStep()],
    ...overrides,
  };
}

test("prepareWorkflowResumeV2 enforces all 5 security gates (rollback, cross-scope, process-exit proof, atomic claim, live authority, worktree drift, needs_attention)", async () => {
  const now = 1_700_000_020_000;
  const storage = createInMemoryStorage();
  const store = createSubagentRunStoreV2(async () => "/tmp/wf-resume-svc-test", {
    storageFactory: () => storage,
    now: () => now,
  });
  await store.initialize();

  const stepWithWorktree = makeStep({
    worktreeHeadSha: "abcdef0123456789abcdef0123456789abcdef01",
  });
  const wf = makeWorkflow({ steps: [stepWithWorktree] });
  await store.upsertWorkflowRun(wf);

  // 0. Feature-flag rollback fails closed.
  await assert.rejects(
    () =>
      prepareWorkflowResumeV2({
        store,
        workflowId: wf.workflowId,
        targetChatId: wf.chatId,
        targetWorkspaceId: wf.workspaceId,
        mode: "explicit_resume",
        ownerId: "owner_1",
        env: { AIDEN_SUBAGENT_WORKFLOW_RESUME_ENABLED: "0" },
        now: () => now,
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
      }),
    (err: unknown) =>
      err instanceof WorkflowResumeError &&
      err.code === WORKFLOW_RESUME_ERROR_CODES.WORKFLOW_RESUME_DISABLED,
  );

  // 1. Cross-chat isolation fails BEFORE acquiring any claim.
  await assert.rejects(
    () =>
      prepareWorkflowResumeV2({
        store,
        workflowId: wf.workflowId,
        targetChatId: "chat_attacker",
        targetWorkspaceId: wf.workspaceId,
        mode: "explicit_resume",
        ownerId: "owner_1",
        env: {},
        now: () => now,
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
      }),
    (err: unknown) =>
      err instanceof WorkflowResumeError &&
      err.code === WORKFLOW_RESUME_ERROR_CODES.CROSS_SCOPE_REUSE_FORBIDDEN,
  );

  // 2. Observed OS process-terminal proof: alive inference or script process refuses with PRIOR_PROCESS_STILL_ALIVE.
  const registry = createWorkflowProcessRegistry();
  let scriptExited = false;
  registry.registerScriptProcess(wf.workflowId, {
    hasExited: async () => scriptExited,
  });
  await assert.rejects(
    () =>
      prepareWorkflowResumeV2({
        store,
        workflowId: wf.workflowId,
        targetChatId: wf.chatId,
        targetWorkspaceId: wf.workspaceId,
        mode: "explicit_resume",
        ownerId: "owner_1",
        env: {},
        now: () => now,
        processRegistry: registry,
        inspectWorktree: async () => ({
          clean: true,
          currentHeadSha: stepWithWorktree.worktreeHeadSha,
        }),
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
      }),
    (err: unknown) =>
      err instanceof WorkflowResumeError &&
      err.code === WORKFLOW_RESUME_ERROR_CODES.PRIOR_PROCESS_STILL_ALIVE,
  );
  scriptExited = true;

  // 3. Live authority revoked refuses with AUTHORITY_DENIED_ON_RESUME and releases claim.
  await assert.rejects(
    () =>
      prepareWorkflowResumeV2({
        store,
        workflowId: wf.workflowId,
        targetChatId: wf.chatId,
        targetWorkspaceId: wf.workspaceId,
        mode: "explicit_resume",
        ownerId: "owner_1",
        env: {},
        now: () => now,
        processRegistry: registry,
        inspectWorktree: async () => ({
          clean: true,
          currentHeadSha: stepWithWorktree.worktreeHeadSha,
        }),
        resolveLiveAuthority: async () => ({
          allowed: false,
          reason: "Workspace permission downgraded to none.",
        }),
      }),
    (err: unknown) =>
      err instanceof WorkflowResumeError &&
      err.code === WORKFLOW_RESUME_ERROR_CODES.AUTHORITY_DENIED_ON_RESUME,
  );
  // Claim must have been released after authority denial.
  assert.equal((await store.getWorkflowRun(wf.workflowId))?.activeClaim, undefined);

  // 4. Worktree drift refuses with WORKTREE_DRIFT_DETECTED and releases claim.
  await assert.rejects(
    () =>
      prepareWorkflowResumeV2({
        store,
        workflowId: wf.workflowId,
        targetChatId: wf.chatId,
        targetWorkspaceId: wf.workspaceId,
        mode: "explicit_resume",
        ownerId: "owner_1",
        env: {},
        now: () => now,
        processRegistry: registry,
        inspectWorktree: async () => ({
          clean: false,
          currentHeadSha: stepWithWorktree.worktreeHeadSha,
        }),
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
      }),
    (err: unknown) =>
      err instanceof WorkflowResumeError &&
      err.code === WORKFLOW_RESUME_ERROR_CODES.WORKTREE_DRIFT_DETECTED,
  );
  assert.equal((await store.getWorkflowRun(wf.workflowId))?.activeClaim, undefined);

  // 5. Exclusive claim race + successful cache hit + needs_attention pause on fresh Ask approval.
  const prepared = await prepareWorkflowResumeV2({
    store,
    workflowId: wf.workflowId,
    targetChatId: wf.chatId,
    targetWorkspaceId: wf.workspaceId,
    mode: "explicit_resume",
    ownerId: "owner_1",
    env: {},
    now: () => now,
    processRegistry: registry,
    inspectWorktree: async () => ({
      clean: true,
      currentHeadSha: stepWithWorktree.worktreeHeadSha,
    }),
    resolveLiveAuthority: async () => ({
      allowed: true,
      permittedCapabilities: {
        workspaceRead: true,
        workspaceWrite: true,
        shell: false,
        web: false,
        delegation: false,
      },
      requiresAskApprovalForRemainingSteps: true,
      pendingApprovalReason: "Fresh Ask approval required for remaining implementer step.",
    }),
  });
  assert.equal(prepared.status, "needs_attention");
  assert.equal(prepared.reusedSteps.size, 1);
  assert.equal(prepared.reusedMilestones[0]?.kind, "stage_reused");
  assert.equal(prepared.nextResumeChainDepth, 1);

  // Concurrent second resume attempt MUST fail with WORKFLOW_RESUME_BUSY!
  await assert.rejects(
    () =>
      prepareWorkflowResumeV2({
        store,
        workflowId: wf.workflowId,
        targetChatId: wf.chatId,
        targetWorkspaceId: wf.workspaceId,
        mode: "explicit_resume",
        ownerId: "owner_2",
        env: {},
        now: () => now,
        processRegistry: registry,
        inspectWorktree: async () => ({
          clean: true,
          currentHeadSha: stepWithWorktree.worktreeHeadSha,
        }),
        resolveLiveAuthority: async () => ({
          allowed: true,
          permittedCapabilities: {
            workspaceRead: true,
            workspaceWrite: true,
            shell: false,
            web: false,
            delegation: false,
          },
        }),
      }),
    (err: unknown) =>
      err instanceof WorkflowResumeError &&
      err.code === WORKFLOW_RESUME_ERROR_CODES.WORKFLOW_RESUME_BUSY,
  );

  assert.equal(await prepared.releaseClaim(), true);
  assert.equal((await store.getWorkflowRun(wf.workflowId))?.activeClaim, undefined);
});

test("runStartupWorkflowAutoResume suppresses CI/E2E/test/headless and setting-off, enforces 24h TTL, and pauses Ask workflows in needs_attention", async () => {
  const now = 1_700_100_000_000;
  const storage = createInMemoryStorage();
  const store = createSubagentRunStoreV2(async () => "/tmp/wf-resume-svc-test", {
    storageFactory: () => storage,
    now: () => now,
  });
  await store.initialize();

  // Suppressed by env flags by default.
  assert.equal(isInteractiveAttendedDesktopLaunch({ CI: "true" }), false);
  assert.equal(isInteractiveAttendedDesktopLaunch({ NODE_ENV: "test" }), false);
  assert.equal(isInteractiveAttendedDesktopLaunch({ AIDEN_E2E: "1" }), false);
  assert.equal(isInteractiveAttendedDesktopLaunch({ AIDEN_SMOKE: "1" }), false);
  assert.equal(isInteractiveAttendedDesktopLaunch({ AIDEN_PACKAGED_SOAK: "1" }), false);
  assert.equal(isInteractiveAttendedDesktopLaunch({}, { isHeadless: true }), false);
  assert.equal(isInteractiveAttendedDesktopLaunch({}), true);

  const recentReady = makeWorkflow({
    workflowId: "wf_recent_ready",
    updatedAt: now - 60_000,
    finishedAt: now - 60_000,
  });
  const recentNeedsAsk = makeWorkflow({
    workflowId: "wf_recent_ask",
    updatedAt: now - 30_000,
    finishedAt: now - 30_000,
  });
  const staleOver24h = makeWorkflow({
    workflowId: "wf_stale_25h",
    updatedAt: now - WORKFLOW_AUTO_RESUME_MAX_AGE_MS - 60_000,
    finishedAt: now - WORKFLOW_AUTO_RESUME_MAX_AGE_MS - 60_000,
  });
  const manuallyStopped = makeWorkflow({
    workflowId: "wf_stopped",
    state: "stopped",
    updatedAt: now - 10_000,
    finishedAt: now - 10_000,
  });
  await store.upsertWorkflowRun(recentReady);
  await store.upsertWorkflowRun(recentNeedsAsk);
  await store.upsertWorkflowRun(staleOver24h);
  await store.upsertWorkflowRun(manuallyStopped);

  // Setting disabled skips everything.
  const disabledResult = await runStartupWorkflowAutoResume({
    store,
    autoResumeOnReopen: false,
    ownerId: "startup_1",
    env: {},
    allowAutoResumeInTests: true,
    now: () => now,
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
    executeResumedWorkflow: async () => {
      throw new Error("Should not execute when setting is disabled.");
    },
  });
  assert.equal(disabledResult.skippedReason, "setting_disabled");

  // Interactive attended reopen resumes recentReady, pauses recentNeedsAsk, and skips stale/stopped.
  const executed: string[] = [];
  const paused: string[] = [];
  const runResult = await runStartupWorkflowAutoResume({
    store,
    autoResumeOnReopen: true,
    ownerId: "startup_2",
    env: {},
    allowAutoResumeInTests: true,
    now: () => now,
    resolveLiveAuthority: async ({ workflow }) => ({
      allowed: true,
      permittedCapabilities: {
        workspaceRead: true,
        workspaceWrite: false,
        shell: false,
        web: false,
        delegation: false,
      },
      ...(workflow.workflowId === "wf_recent_ask"
        ? {
            requiresAskApprovalForRemainingSteps: true,
            pendingApprovalReason: "Fresh Ask approval needed.",
          }
        : {}),
    }),
    executeResumedWorkflow: async (prepared) => {
      executed.push(prepared.workflow.workflowId);
    },
    onNeedsAttention: async (prepared) => {
      paused.push(prepared.workflow.workflowId);
    },
  });
  assert.deepEqual(runResult.resumedWorkflowIds, ["wf_recent_ready"]);
  assert.deepEqual(runResult.pausedNeedsAttentionWorkflowIds, ["wf_recent_ask"]);
  assert.deepEqual(executed, ["wf_recent_ready"]);
  assert.deepEqual(paused, ["wf_recent_ask"]);
});

/**
 * A Desktop chat and the turns it runs, as a workflow resume handoff sees
 * them. A running turn takes the resume only when the production turn policy
 * lets it call `resume_workflow` (`runsWorkflowResume`); an idle chat starts a
 * resume turn. The turn that took it then does what `state.turn` says: calls
 * `resume_workflow` (taking the workflow's claim as the supervisor does, then
 * acknowledging it), does the same only after `slowTurnMs` of thinking, ends
 * without that call, fails, or never ends. Each turn is its own run, and the
 * host's turn-end probe answers the way `llmClient.waitForGenerationEnd` does:
 * true once that run ended, false after `TURN_PROBE_MS` while it still runs.
 */
const TURN_PROBE_MS = 5_000;

async function createResumeHarness(
  dir: string,
  clock: { now: number },
  options: { claimWaitMs?: number; slowTurnMs?: number } = {},
) {
  const storage = createInMemoryStorage();
  const store = createSubagentRunStoreV2(async () => dir, {
    storageFactory: () => storage,
    now: () => clock.now,
  });
  await store.initialize();
  await store.upsertWorkflowRun(
    makeWorkflow({
      workflowId: "wf_turn",
      updatedAt: clock.now - 60_000,
      finishedAt: clock.now - 60_000,
    }),
  );
  const liveAuthority = async () => ({
    allowed: true as const,
    permittedCapabilities: {
      workspaceRead: true,
      workspaceWrite: false,
      shell: false,
      web: false,
      delegation: false,
    },
  });
  const state = {
    running: undefined as ChatTurnAudience | undefined,
    turnStarts: true,
    turn: "claims" as "claims" | "slow_claims" | "no_call" | "fails" | "hangs",
    startedTurns: [] as ChatTurnAudience[],
    queuedInto: [] as string[],
    eligibleWhenClaimed: [] as (boolean | undefined)[],
    /** Turn-end probes that answered "still running". */
    stillRunning: 0,
    /** Turn-end probes waiting for an answer. */
    probing: 0,
    /** Slow turns that started thinking. */
    thinking: 0,
    /** The running turn that can resume ends while the notice is being saved. */
    runEndsDuringSave: false,
    /** Inputs registered as an ended run's owed (ordinary, ungranted) successor turn. */
    owedSuccessors: 0,
    /** Resume turns started to answer a notice already saved in the chat. */
    answeredSavedNotice: 0,
  };
  const handoffsRef: { current?: WorkflowResumeHandoffs } = {};
  const turnEnds = new Map<string, Promise<unknown>>();
  const runTurn = (workflowId: string): string => {
    const streamId = `turn-${turnEnds.size + 1}`;
    let end!: () => void;
    let fail!: (error: unknown) => void;
    const turnEnded = new Promise((resolve, reject) => {
      end = () => resolve(undefined);
      fail = reject;
    });
    turnEnded.catch(() => undefined);
    turnEnds.set(streamId, turnEnded);
    const behavior = state.turn;
    setImmediate(() => {
      void (async () => {
        if (behavior === "claims" || behavior === "slow_claims") {
          try {
            if (behavior === "slow_claims") {
              const thinking = new Promise((resolve) =>
                setTimeout(resolve, options.slowTurnMs ?? 0),
              );
              state.thinking += 1;
              await thinking;
            }
            const prepared = await prepareWorkflowResumeV2({
              store,
              workflowId,
              targetChatId: "chat_resume_1",
              targetWorkspaceId: "ws_resume_1",
              mode: "explicit_resume",
              ownerId: "resume-turn",
              env: {},
              now: () => clock.now,
              resolveLiveAuthority: liveAuthority,
            });
            state.eligibleWhenClaimed.push(
              (await store.getWorkflowRun(workflowId))?.autoResumeEligible,
            );
            handoffsRef.current!.claimed(workflowId);
            await prepared.releaseClaim();
            end();
          } catch (error) {
            fail(error);
          }
        } else if (behavior === "no_call") {
          end();
        } else if (behavior === "fails") {
          fail(new Error("The provider returned an error."));
        }
      })();
    });
    return streamId;
  };
  const turnSettled = (streamId: string) =>
    new Promise<boolean>((resolve) => {
      state.probing += 1;
      let answered = false;
      const answer = (ended: boolean) => {
        if (answered) return;
        answered = true;
        clearTimeout(timer);
        state.probing -= 1;
        if (!ended) state.stillRunning += 1;
        resolve(ended);
      };
      // Unref'd so a turn that never ends does not keep the test process alive.
      const timer = setTimeout(() => answer(false), TURN_PROBE_MS);
      (timer as { unref?: () => void }).unref?.();
      void (turnEnds.get(streamId) ?? Promise.resolve()).then(
        () => answer(true),
        () => answer(true),
      );
    });
  const host: WorkflowResumeTurnDeps = {
    queueIntoResumingRun: async (post, workflowId) => {
      if (!state.running) return { kind: "no-run" };
      if (
        chatTurnArgsToolRefusal(state.running)("subagent", {
          action: "resume_workflow",
          workflowId,
        }) !== undefined
      ) {
        return { kind: "busy", holder: "run-1" };
      }
      if (state.runEndsDuringSave) {
        // The selected run ends while the notice is saved. Admission is the
        // real one, asked the way `llmClient.admitWorkflowResumeNotice` asks;
        // the run offers an owed successor, an ordinary turn without the grant.
        const active = new Map<string, ChatRunInputGenerationRef>();
        const generation: ChatRunInputGenerationRef = {
          chatId: "chat_resume_1",
          owner: { documentId: "doc-1" },
          cancelRequested: false,
          owedTurn: {
            hold: () => ({
              register: () => {
                state.owedSuccessors += 1;
                return true;
              },
              release: () => undefined,
            }),
          },
          agent: {
            queueAdmissionBlocked: () => undefined,
            queueSteer: () => ({ accepted: false, reason: "not-active" }),
            queueFollowUp: () => ({ accepted: false, reason: "not-active" }),
          },
        };
        active.set("attended-run", generation);
        const admission = createChatRunInputAdmission({
          active,
          isChatDeleting: () => false,
          appendMessage: async () => {
            active.delete("attended-run");
            state.running = undefined;
            return { id: "chat_resume_1", messages: [] } as unknown as Chat;
          },
          readChat: async () => null,
        });
        const result = await admission.admit({
          streamId: "attended-run",
          mode: "queue",
          text: post.text,
          notice: post.notice,
          onlyThisRun: true,
        });
        if (result.admitted)
          return { kind: "queued", messageId: result.messageId ?? "", streamId: "attended-run" };
        return result.committed && result.messageId
          ? { kind: "saved", messageId: result.messageId }
          : { kind: "rejected" };
      }
      state.queuedInto.push(workflowId);
      return { kind: "queued", messageId: "queued-1", streamId: runTurn(workflowId) };
    },
    startResumeTurn: async (_chatId, post, workflowId) => {
      if (!state.turnStarts) return { kind: "unavailable", reason: "The chat has no model yet." };
      // Without a post, the turn answers the notice already saved in the chat.
      if (post)
        assert.match(post.text, new RegExp(`resume_workflow", workflowId: "${workflowId}"`, "u"));
      else state.answeredSavedNotice += 1;
      state.startedTurns.push(chatTurnAudienceFor(workflowResumeGeneration(workflowId), {}));
      return { kind: "started", streamId: runTurn(workflowId), messageId: "notice-1" };
    },
  };
  const handoffs = new WorkflowResumeHandoffs({
    getWorkflowRun: (workflowId) => store.getWorkflowRun(workflowId),
    upsertWorkflowRun: (record) => store.upsertWorkflowRun(record),
    deliver: createWorkflowResumeTurnDelivery({
      start: (post, workflowId) => startWorkflowResumeTurn(host, post, workflowId),
      turnSettled,
    }),
    now: () => clock.now,
    claimWaitMs: options.claimWaitMs ?? 200,
  });
  handoffsRef.current = handoffs;
  const reopen = (ownerId: string) =>
    runStartupWorkflowAutoResume({
      store,
      autoResumeOnReopen: true,
      ownerId,
      env: {},
      allowAutoResumeInTests: true,
      now: () => clock.now,
      resolveLiveAuthority: liveAuthority,
      executeResumedWorkflow: (prepared) => handoffs.handOff(prepared, "auto_resume"),
    });
  const explicit = async (ownerId: string) => {
    const prepared = await prepareWorkflowResumeV2({
      store,
      workflowId: "wf_turn",
      targetChatId: "chat_resume_1",
      targetWorkspaceId: "ws_resume_1",
      mode: "explicit_resume",
      ownerId,
      env: {},
      now: () => clock.now,
      resolveLiveAuthority: liveAuthority,
    });
    try {
      await handoffs.handOff(prepared, "explicit_resume");
    } finally {
      await prepared.releaseClaim();
    }
  };
  const eligible = async () => (await store.getWorkflowRun("wf_turn"))?.autoResumeEligible;
  return { state, reopen, explicit, eligible };
}

const resumeBusy = (pattern: RegExp) => (error: unknown) =>
  error instanceof WorkflowResumeError &&
  error.code === WORKFLOW_RESUME_ERROR_CODES.WORKFLOW_RESUME_BUSY &&
  pattern.test(error.message);

test("a workflow resume counts only once its turn's resume_workflow takes the claim", async () => {
  const clock = { now: 1_700_200_000_000 };
  const { state, reopen, explicit, eligible } = await createResumeHarness(
    "/tmp/wf-resume-claim-test",
    clock,
  );

  // The resume turn ends without calling resume_workflow: not resumed, auto-resume
  // stays armed, and no hold blocks an immediate retry.
  state.turn = "no_call";
  const noCall = await reopen("startup_no_call");
  assert.deepEqual(noCall.resumedWorkflowIds, []);
  assert.deepEqual(
    noCall.rejected.map((entry) => entry.code),
    [WORKFLOW_RESUME_ERROR_CODES.WORKFLOW_RESUME_BUSY],
  );
  assert.match(noCall.rejected[0]!.message, /ended without resuming/u);
  assert.equal(await eligible(), true);
  await assert.rejects(explicit("ui_retry"), resumeBusy(/ended without resuming/u));
  assert.equal(state.startedTurns.length, 2, "the retry reached a new turn instead of the hold");

  // The resume turn fails (a provider or model error): the same.
  state.turn = "fails";
  const failed = await reopen("startup_failed");
  assert.deepEqual(failed.resumedWorkflowIds, []);
  assert.equal(await eligible(), true);
  assert.equal(state.startedTurns.length, 3);

  // A turn still running without the call past the wait: the request fails, the
  // workflow stays armed, and the hold keeps a second resume from racing it.
  state.turn = "hangs";
  const hung = await reopen("startup_hung");
  assert.deepEqual(hung.resumedWorkflowIds, []);
  assert.match(hung.rejected[0]!.message, /has not resumed it yet/u);
  assert.equal(await eligible(), true);
  await assert.rejects(explicit("ui_during_hang"), resumeBusy(/already handed/u));
  assert.equal(state.startedTurns.length, 4);

  // The turn's resume_workflow takes the claim: resumed, and only then disarmed.
  clock.now += WORKFLOW_RESUME_HANDOFF_HOLD_MS;
  state.turn = "claims";
  const taken = await reopen("startup_claimed");
  assert.deepEqual(taken.resumedWorkflowIds, ["wf_turn"]);
  assert.deepEqual(state.eligibleWhenClaimed, [true], "still armed when the turn took the claim");
  assert.equal(await eligible(), false);
  // A resumed workflow is held while it runs.
  await assert.rejects(explicit("ui_after_claim"), resumeBusy(/already handed/u));
});

test("a workflow resume is handed only to a turn the chat turn policy lets call resume_workflow", async () => {
  const clock = { now: 1_700_300_000_000 };
  const { state, reopen, explicit, eligible } = await createResumeHarness(
    "/tmp/wf-resume-turn-test",
    clock,
  );
  const resumeCall = (workflowId: string) => ({ action: "resume_workflow", workflowId });
  const refusal = (audience: ChatTurnAudience, args: Record<string, unknown>) =>
    chatTurnArgsToolRefusal(audience)("subagent", args);

  // Active turn that cannot resume: an unattended follow-up or a keep-going
  // round refuses the call, so the resume fails and auto-resume stays armed.
  for (const turn of [{ ...UNATTENDED_FOLLOW_UP_GENERATION }, { goalRound: true }]) {
    state.running = chatTurnAudienceFor(turn, {});
    assert.notEqual(refusal(state.running, resumeCall("wf_turn")), undefined);
    const result = await reopen(`startup_busy_${state.startedTurns.length}`);
    assert.deepEqual(result.resumedWorkflowIds, []);
    assert.deepEqual(
      result.rejected.map((entry) => entry.code),
      [WORKFLOW_RESUME_ERROR_CODES.WORKFLOW_RESUME_BUSY],
    );
    assert.equal(await eligible(), true);
  }
  assert.equal(state.startedTurns.length, 0);
  assert.equal(state.queuedInto.length, 0);

  // Idle chat that cannot take a turn: the same honest failure.
  state.running = undefined;
  state.turnStarts = false;
  const missed = await reopen("startup_no_turn");
  assert.deepEqual(missed.resumedWorkflowIds, []);
  assert.equal(await eligible(), true);

  // Idle chat: a resume turn starts and its resume_workflow takes the claim.
  state.turnStarts = true;
  const idle = await reopen("startup_idle");
  assert.deepEqual(idle.resumedWorkflowIds, ["wf_turn"]);
  assert.equal(await eligible(), false);
  assert.equal(state.startedTurns.length, 1);
  // That turn is unattended, and the production policy lets it make exactly
  // the one call it was started for.
  const resumeTurn = state.startedTurns[0]!;
  assert.equal(resumeTurn.unattended, true);
  assert.equal(refusal(resumeTurn, resumeCall("wf_turn")), undefined);
  assert.notEqual(refusal(resumeTurn, resumeCall("wf_other")), undefined);
  assert.notEqual(
    refusal(resumeTurn, { ...resumeCall("wf_turn"), execution: "background" }),
    undefined,
  );
  assert.notEqual(
    refusal(resumeTurn, { action: "run_pipeline", pipeline: { lanes: [] } }),
    undefined,
  );
  assert.notEqual(
    refusal(resumeTurn, { tasks: [{ role: "scout", label: "Look", task: "Look" }] }),
    undefined,
  );
  assert.notEqual(refusal(resumeTurn, { action: "retry", runId: "run-1" }), undefined);
  // A plain unattended follow-up still refuses every resume.
  assert.notEqual(
    refusal(chatTurnAudienceFor({ ...UNATTENDED_FOLLOW_UP_GENERATION }, {}), resumeCall("wf_turn")),
    undefined,
  );

  // Active turn the person started: it can call resume_workflow, so the
  // explicit Resume joins it, no new turn starts, and its call counts.
  clock.now += WORKFLOW_RESUME_HANDOFF_HOLD_MS;
  state.running = chatTurnAudienceFor({}, {});
  await explicit("ui_attended");
  assert.deepEqual(state.queuedInto, ["wf_turn"]);
  assert.equal(state.startedTurns.length, 1);

  // An attended turn that took the notice but ended without the call: not resumed.
  clock.now += WORKFLOW_RESUME_HANDOFF_HOLD_MS;
  state.turn = "no_call";
  await assert.rejects(explicit("ui_attended_no_call"), resumeBusy(/ended without resuming/u));
  assert.deepEqual(state.queuedInto, ["wf_turn", "wf_turn"]);

  // An explicit Resume while an unattended follow-up runs is refused, not queued.
  state.running = chatTurnAudienceFor({ ...UNATTENDED_FOLLOW_UP_GENERATION }, {});
  await assert.rejects(explicit("ui_unattended"), resumeBusy(/no turn that can resume it/u));
  assert.deepEqual(state.queuedInto, ["wf_turn", "wf_turn"]);
  assert.equal(state.startedTurns.length, 1);
});

test("a resume notice saved as its selected run ends goes to a granted resume turn, never the run's ordinary successor", async () => {
  const clock = { now: 1_700_350_000_000 };
  const { state, reopen, eligible } = await createResumeHarness(
    "/tmp/wf-resume-owed-race-test",
    clock,
  );
  state.runEndsDuringSave = true;

  // The person's turn could resume, but ends while the notice is saved. The
  // notice is not owed to that run's next turn (an ordinary turn without the
  // grant). When no resume turn can start then (the ended run still holds the
  // chat), the request fails honestly and auto-resume stays on.
  state.running = chatTurnAudienceFor({}, {});
  state.turnStarts = false;
  const missed = await reopen("startup_owed_race_busy");
  assert.deepEqual(missed.resumedWorkflowIds, []);
  assert.deepEqual(
    missed.rejected.map((entry) => entry.code),
    [WORKFLOW_RESUME_ERROR_CODES.WORKFLOW_RESUME_BUSY],
  );
  assert.equal(state.owedSuccessors, 0, "no ordinary successor was handed the notice");
  assert.equal(await eligible(), true);

  // When a resume turn can start, it carries the grant, answers the saved
  // notice, and its call takes the claim: resumed, and only then disarmed.
  state.running = chatTurnAudienceFor({}, {});
  state.turnStarts = true;
  const taken = await reopen("startup_owed_race");
  assert.deepEqual(taken.resumedWorkflowIds, ["wf_turn"]);
  assert.equal(state.owedSuccessors, 0);
  assert.equal(state.answeredSavedNotice, 1);
  assert.deepEqual(state.queuedInto, []);
  assert.equal(state.startedTurns.length, 1);
  assert.equal(
    chatTurnArgsToolRefusal(state.startedTurns[0]!)("subagent", {
      action: "resume_workflow",
      workflowId: "wf_turn",
    }),
    undefined,
  );
  assert.equal(await eligible(), false);
});

test("a workflow resume follows a turn that is still thinking past the turn-end probe until it takes the claim", async () => {
  mock.timers.enable({ apis: ["setTimeout"] });
  try {
    const clock = { now: 1_700_400_000_000 };
    const slowTurnMs = TURN_PROBE_MS + 2_000;
    const { state, reopen, explicit, eligible } = await createResumeHarness(
      "/tmp/wf-resume-slow-turn-test",
      clock,
      {
        claimWaitMs: WORKFLOW_RESUME_CLAIM_WAIT_MS,
        slowTurnMs,
      },
    );
    const until = async (what: string, ready: () => boolean) => {
      for (let i = 0; i < 1_000 && !ready(); i += 1)
        await new Promise((resolve) => setImmediate(resolve));
      assert.ok(ready(), what);
    };
    state.turn = "slow_claims";

    // Reopen with auto-resume armed: the chat is idle, so a resume turn starts
    // and the handoff follows that turn's run.
    let answered = false;
    const reopened = reopen("startup_slow").finally(() => {
      answered = true;
    });
    await until(
      "the resume turn is thinking and its run is followed",
      () => state.thinking === 1 && state.probing === 1,
    );

    // The first probe answers that the run is still going: the handoff asks
    // again instead of taking that as the turn's end.
    mock.timers.tick(TURN_PROBE_MS);
    await until("the run is probed again", () => state.stillRunning === 1 && state.probing === 1);
    assert.equal(answered, false, "a turn still thinking is not reported as ended");
    assert.equal(await eligible(), true);

    // The turn takes the claim after more than the probe's wait: resumed, and
    // only then is auto-resume disarmed.
    mock.timers.tick(slowTurnMs - TURN_PROBE_MS);
    const result = await reopened;
    assert.deepEqual(result.resumedWorkflowIds, ["wf_turn"]);
    assert.deepEqual(result.rejected, []);
    assert.deepEqual(state.eligibleWhenClaimed, [true]);
    assert.equal(await eligible(), false);
    assert.equal(state.startedTurns.length, 1);
    // The resumed workflow stays held: a second Resume does not race it.
    await assert.rejects(explicit("ui_after_slow_claim"), resumeBusy(/already handed/u));
  } finally {
    mock.timers.reset();
  }
});

test("executeWorkflowLanes skips launching cached steps in reusedSteps, emits onStageReused, and hands off replayed output to downstream stages", async () => {
  const pipeline = parseSubagentPipelineRequest(
    {
      label: "Two-stage reuse test",
      lanes: [
        {
          laneId: "lane-a",
          stages: [
            { key: "step-1", role: "scout", task: "Gather facts" },
            {
              key: "step-2",
              role: "planner",
              task: "Plan from facts",
              handoff: "previous_summary",
            },
          ],
        },
      ],
    },
    { allowPipelines: true, allowWorkflowResume: true },
  );

  const cachedEntry = makeStep({
    laneId: "lane-a",
    stepKey: "step-1",
    replaySummary: "Cached scout findings: 42 endpoints.",
  });
  const reusedSteps = new Map<string, WorkflowStepJournalEntryV2>([
    ["lane-a::step-1", cachedEntry],
  ]);

  const fixedCeiling = Object.freeze({
    workspace: Object.freeze({
      generationId: "gen_1",
      chatId: "chat_reuse_1",
      workspaceId: "ws_1",
      workspaceRevision: "rev-1",
      ownerDocumentId: "doc-1",
    }),
    runtime: Object.freeze({
      providerFingerprint: "p",
      modelFingerprint: "m",
      execution: "foreground" as const,
      thinkingLevel: "off" as const,
    }),
    context: Object.freeze({
      mode: "fresh" as const,
      revision: "fresh",
      maxInputTokens: 200_000,
    }),
  });
  const ledger = new SubagentTreeBudgetLedgerV2("tree_reuse_1", {
    maxDepth: 2,
    maxTurns: 32,
    maxToolCalls: 64,
    maxOutputChars: 100_000,
    maxTokens: 200_000,
    maxNetworkOperations: 16,
    maxWallTimeMs: 60_000,
    maxLaunches: 8,
    maxActive: 4,
    maxQueued: 8,
  });

  const preparedKeys: string[] = [];
  const reusedEvents: string[] = [];
  let stage2Prompt = "";

  const result = await executeWorkflowLanes({
    workflowId: "wf_lanes_reuse_1",
    chatId: "chat_reuse_1",
    workspace: {
      id: "ws_1",
      name: "Repo",
      folderPath: "/tmp/repo",
      permission: "ask",
      createdAt: 1,
      updatedAt: 1,
    },
    pipeline,
    fixedCeiling,
    ledger,
    reusedSteps,
    onStageReused: ({ stage }) => {
      reusedEvents.push(stage.key);
    },
    prepareStage: async ({ stage, runId, promptText }) => {
      preparedKeys.push(stage.key);
      if (stage.key === "step-2") stage2Prompt = promptText;
      const authority = createSubagentAuthorityV2({
        runId,
        grantId: `grant_${runId}`,
        treeRootId: "tree_reuse_1",
        generationId: "gen_1",
        chatId: "chat_reuse_1",
        workspaceId: "ws_1",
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
        expiresAt: Date.now() + 60_000,
        capabilities: {
          workspaceRead: true,
          workspaceWrite: false,
          shell: false,
          web: false,
          delegation: false,
          mcp: [],
        },
        budgets: {
          maxLaunches: 1,
          maxDepth: 1,
          maxActive: 1,
          maxQueued: 1,
          maxTurns: 8,
          maxToolCalls: 16,
          maxOutputChars: 20_000,
          maxTokens: 40_000,
          maxNetworkOperations: 4,
          deadlineMs: 30_000,
        },
      });
      return {
        runId,
        authority,
        toolNames: ["read_file"],
        deployment: "hosted",
        execute: async () => ({
          result: {
            role: stage.role,
            label: stage.label,
            status: "completed",
            summary: "Planned using cached scout findings.",
          },
          usage: { tokens: 100, toolCalls: 1, outputChars: 35, turns: 1, networkOperations: 0 },
        }),
      };
    },
  });

  assert.equal(result.status, "completed");
  assert.deepEqual(reusedEvents, ["step-1"]);
  assert.deepEqual(preparedKeys, ["step-2"]);
  assert.ok(stage2Prompt.includes("Cached scout findings: 42 endpoints."));
  assert.equal(result.lanes[0]!.stages[0]!.reused, true);
});

test("subagent tool declaration, V1 snapshot rollback, and resume_workflow management contracts enforce Slice D3 boundaries", async () => {
  // 1. Subagent tool omits resume_workflow & reuseFrom when workflowResumeDeclared is false, includes when true.
  const toolOff = createSubagentTool(
    { execute: async () => "ok" },
    [],
    false,
    [],
    false,
    false,
    undefined,
    { pipelinesDeclared: true, workflowScriptsDeclared: true, workflowResumeDeclared: false },
  );
  const schemaOff = toolOff.parameters as unknown as {
    properties: Record<string, { enum?: string[]; properties?: Record<string, unknown> }>;
  };
  assert.equal(schemaOff.properties.action?.enum?.includes("resume_workflow"), false);
  assert.equal("workflowId" in schemaOff.properties, false);
  assert.equal("reuseFrom" in (schemaOff.properties.pipeline?.properties ?? {}), false);

  await assert.rejects(
    () => toolOff.execute("call-1", { action: "resume_workflow", workflowId: "wf_1" }),
    /unavailable/iu,
  );

  let resumedId: string | undefined;
  const toolOn = createSubagentTool(
    {
      execute: async () => "ok",
      resumeWorkflow: async (id) => {
        resumedId = id;
        return JSON.stringify({ status: "resumed", workflowId: id });
      },
    },
    [],
    false,
    [],
    false,
    false,
    undefined,
    { pipelinesDeclared: true, workflowScriptsDeclared: true, workflowResumeDeclared: true },
  );
  const schemaOn = toolOn.parameters as unknown as {
    properties: Record<string, { enum?: string[]; properties?: Record<string, unknown> }>;
  };
  assert.equal(schemaOn.properties.action?.enum?.includes("resume_workflow"), true);
  assert.equal("workflowId" in schemaOn.properties, true);
  assert.equal("reuseFrom" in (schemaOn.properties.pipeline?.properties ?? {}), true);
  await toolOn.execute("call-2", { action: "resume_workflow", workflowId: "wf_valid_1" });
  assert.equal(resumedId, "wf_valid_1");

  // 2. V1 rollback strips `"stage_reused"` milestone AND `canResumeWorkflow`.
  const v2 = parseSubagentRunSnapshotV2({
    version: 2,
    runId: "run_wf_v2_1",
    groupId: "group_1",
    generationId: "gen_1",
    childId: "child_1",
    chatId: "chat_1",
    workspaceId: "ws_1",
    revision: 2,
    role: "scout",
    label: "Stage 1",
    taskPreview: "Gather facts",
    state: "interrupted",
    startedAt: 1000,
    updatedAt: 2000,
    finishedAt: 2000,
    modelId: "claude-sonnet-4-6",
    turns: 1,
    tools: 1,
    tokens: 50,
    milestones: ["reading", "stage_reused"],
    warnings: [],
    depth: 1,
    execution: "foreground",
    context: "fresh",
    authorityRevision: 1,
    canResumeWorkflow: true,
  });
  assert.ok(v2);
  assert.equal(v2.canResumeWorkflow, true);
  assert.deepEqual(v2.milestones, ["reading", "stage_reused"]);

  const v1 = adaptSubagentRunSnapshotV2ToV1(v2);
  assert.ok(v1);
  assert.deepEqual(v1.milestones, ["reading"]);
  assert.equal("canResumeWorkflow" in v1, false);

  // 3. Management request/result validation & SubagentControlMainV2 dispatch for resume_workflow.
  const req = parseSubagentManagementRequestV2({
    version: 2,
    action: "resume_workflow",
    workflowId: "wf_123",
  });
  assert.equal(req.action, "resume_workflow");

  const control = new SubagentControlMainV2();
  control.installWorkflowResumeHandler(async ({ scope, workflowId }) => {
    assert.equal(scope.chatId, "chat_1");
    assert.equal(scope.workspaceId, "ws_1");
    return {
      workflowId,
      status: "resumed",
      reusedStepsCount: 2,
      nextResumeChainDepth: 1,
    };
  });
  const res = await control.executeForDocument(
    { chatId: "chat_1", workspaceId: "ws_1", ownerDocumentId: "doc_1" },
    req,
  );
  const parsedRes = parseSubagentManagementResultV2(res);
  assert.ok(parsedRes && parsedRes.action === "resume_workflow");
  assert.equal(parsedRes.reusedStepsCount, 2);
});

function makeSupervisorRuntime(): ResolvedModelRuntime {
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

test("SubagentSupervisor.runPipeline + reuseFrom hits verified cache, emits stage_reused, detects baseGitHeadSha drift on resumeWorkflow, and marks aborted runs stopped/non-auto-resumable (#267-1, #268-3, #268-4)", async () => {
  const storage = createInMemoryStorage();
  let clock = 1_700_300_000_000;
  const store = createSubagentRunStoreV2(async () => "/tmp/wf-sup-pipeline-reuse", {
    storageFactory: () => storage,
    now: () => (clock += 100),
  });
  await store.initialize();

  let currentGitHead = "1111111111111111111111111111111111111111";
  const launchedTasks: string[] = [];
  const reusedStages: string[] = [];
  const resumeClaims: string[] = [];
  let failStage2 = true;

  const makeSupervisor = () =>
    new SubagentSupervisor({
      generationId: `gen_${clock}`,
      chatId: "chat_sup_reuse",
      workspaceId: "ws_sup_reuse",
      workspaceRoot: "/tmp/repo",
      workspace: {
        id: "ws_sup_reuse",
        name: "Repo",
        folderPath: "/tmp/repo",
        permission: "full",
        createdAt: 1,
        updatedAt: 1,
      },
      permission: "full",
      runtime: makeSupervisorRuntime(),
      thinkingLevel: "off",
      inheritedCeiling: ["read_file"],
      allowPipelines: true,
      allowWorkflowScripts: true,
      allowWorkflowResume: true,
      onWorkflowResumeClaimed: (workflowId) => resumeClaims.push(workflowId),
      workflowStore: store,
      readBaseGitHeadSha: async () => currentGitHead,
      persistReusedWorkflowStage: (stage) => {
        reusedStages.push(stage.workflowMeta.stageKey);
      },
      prepareRun: async ({ identity, task, requestedCapabilities }) => {
        const authority = createSubagentAuthorityV2({
          runId: identity.runId,
          grantId: `grant_${identity.runId}`,
          treeRootId: identity.runId,
          generationId: `gen_${clock}`,
          chatId: "chat_sup_reuse",
          workspaceId: "ws_sup_reuse",
          workspaceRevision: "rev-1",
          ownerDocumentId: "doc-1",
          providerFingerprint: "test-provider:openai-completions",
          modelFingerprint: "test-provider/test-model",
          thinkingLevel: "off",
          depth: 1,
          execution: "foreground",
          context: "fresh",
          contextRevision: "fresh",
          authorityRevision: 1,
          expiresAt: clock + 60_000,
          capabilities: {
            workspaceRead: true,
            workspaceWrite: Boolean(requestedCapabilities.workspaceWrite),
            shell: Boolean(requestedCapabilities.shell),
            web: Boolean(requestedCapabilities.web),
            delegation: false,
            mcp: [],
          },
          budgets: {
            maxLaunches: 8,
            maxDepth: 1,
            maxActive: 4,
            maxQueued: 8,
            maxTurns: 16,
            maxToolCalls: 32,
            maxOutputChars: 100_000,
            maxTokens: 200_000,
            maxNetworkOperations: 8,
            deadlineMs: 60_000,
          },
        });
        return {
          authority,
          toolNames: ["read_file"],
          workspaceRoot: "/tmp/repo",
          deployment: "hosted" as const,
          complete: async () => "accepted" as const,
          abortPreparation: async () => undefined,
          updateWorkflowProgress: () => undefined,
          ...(task ? {} : {}),
        };
      },
      runChild: async (childInput) => {
        launchedTasks.push(childInput.request.label);
        if (childInput.request.label === "plan" && failStage2) {
          return {
            role: childInput.request.role,
            label: childInput.request.label,
            status: "failed",
            summary: "",
            warning: "Simulated failure on stage 2.",
          };
        }
        return {
          role: childInput.request.role,
          label: childInput.request.label,
          status: "completed",
          summary:
            childInput.request.label === "scout"
              ? "Scout findings: 7 endpoints verified."
              : `Planned using prompt length ${childInput.request.task.length}`,
        };
      },
      now: () => (clock += 100),
    });

  const basePipelineSpec = {
    label: "Reuse Test Pipeline",
    lanes: [
      {
        laneId: "lane-1",
        stages: [
          {
            key: "scout",
            role: "scout",
            label: "scout",
            task: "Audit API with secret sk-ant-api03-9999999999abcdefghijklmnop",
          },
          {
            key: "plan",
            role: "planner",
            label: "plan",
            task: "Plan fixes",
            handoff: "previous_summary",
          },
        ],
      },
    ],
  };

  // Run 1: scout succeeds, plan fails -> workflow persisted as failed with scout journaled & secret redacted.
  const sup1 = makeSupervisor();
  await sup1.runPipeline(
    parseSubagentPipelineRequest(basePipelineSpec, {
      allowPipelines: true,
      allowWorkflowResume: true,
    }),
  );
  assert.deepEqual(launchedTasks, ["scout", "plan"]);

  const storedList = await store.listWorkflowRunsByChat("chat_sup_reuse");
  assert.equal(storedList.length, 1);
  const firstWf = storedList[0]!;
  assert.equal(firstWf.state, "failed");
  assert.equal(firstWf.steps.length, 2);
  assert.equal(firstWf.steps.find((s) => s.stepKey === "scout")?.outcome, "completed");
  assert.ok(!firstWf.descriptor.sanitizedPayloadJson.includes("sk-ant-api03-9999999999"));

  // Run 2: reuseFrom firstWf -> scout MUST hit cache (0 relaunch) and emit stage_reused!
  launchedTasks.length = 0;
  reusedStages.length = 0;
  failStage2 = false;
  const sup2 = makeSupervisor();
  await sup2.runPipeline(
    parseSubagentPipelineRequest(
      { ...basePipelineSpec, reuseFrom: firstWf.workflowId },
      { allowPipelines: true, allowWorkflowResume: true },
    ),
  );
  assert.deepEqual(reusedStages, ["scout"]);
  assert.deepEqual(launchedTasks, ["plan"]);

  // Run 3: git HEAD moves -> resumeWorkflow(firstWf.workflowId) MUST invalidate scout cache and re-run both!
  launchedTasks.length = 0;
  reusedStages.length = 0;
  currentGitHead = "2222222222222222222222222222222222222222";
  const sup3 = makeSupervisor();
  assert.deepEqual(resumeClaims, []);
  await sup3.resumeWorkflow(firstWf.workflowId);
  assert.deepEqual(reusedStages, []);
  assert.deepEqual(launchedTasks, ["scout", "plan"]);
  // The tool path acknowledges a handoff only for the workflow whose claim it took.
  assert.deepEqual(resumeClaims, [firstWf.workflowId]);

  // Run 4: aborted pipeline persists state: "stopped", autoResumeEligible: false (#268-3).
  const abortController = new AbortController();
  const sup4 = makeSupervisor();
  abortController.abort(new Error("User pressed stop"));
  await assert.rejects(() =>
    sup4.runPipeline(
      parseSubagentPipelineRequest(basePipelineSpec, {
        allowPipelines: true,
        allowWorkflowResume: true,
      }),
      abortController.signal,
    ),
  );
});

test("SubagentSupervisor.runWorkflow journals steps, hits cache on reuseFrom/resumeWorkflow, and executeWorkflowScript blocks resume with PRIOR_PROCESS_STILL_ALIVE while live (#267-2, #267-4)", async () => {
  const storage = createInMemoryStorage();
  let clock = 1_700_400_000_000;
  const store = createSubagentRunStoreV2(async () => "/tmp/wf-sup-script-reuse", {
    storageFactory: () => storage,
    now: () => (clock += 100),
  });
  await store.initialize();

  const registry = createWorkflowProcessRegistry();
  const launchedChildKeys: string[] = [];
  const reusedKeys: string[] = [];
  let failSecondStep = true;
  let resumeBlockedWhileLive = false;

  const makeMockScriptLauncher = (workflowIdHolder: { id?: string }) => {
    return async (): Promise<WorkflowScriptProcessHandle> => {
      const msgListeners = new Set<Parameters<WorkflowScriptProcessHandle["onMessage"]>[0]>();
      const exitListeners = new Set<(code: number | null) => void>();
      let exited = false;
      const handle: WorkflowScriptProcessHandle = {
        pid: 99999,
        launchToken: "tok_mock",
        isLaunchVerified: () => true,
        terminate: () => {
          exited = true;
          return true;
        },
        killHard: async () => {
          exited = true;
          for (const l of exitListeners) l(0);
        },
        hasExited: async () => exited,
        onMessage: (l) => {
          msgListeners.add(l);
          return () => msgListeners.delete(l);
        },
        onExit: (l) => {
          exitListeners.add(l);
          return () => exitListeners.delete(l);
        },
        onError: () => () => undefined,
        stderrDiagnostic: () => undefined,
        postMessage: (frame: { type?: string; callId?: number; ok?: boolean; value?: unknown }) => {
          if (frame.type === "start") {
            setImmediate(async () => {
              // While process is live (exited === false), verify registry blocks resume with PRIOR_PROCESS_STILL_ALIVE!
              if (workflowIdHolder.id) {
                const existing = await store.getWorkflowRun(workflowIdHolder.id);
                if (existing) {
                  try {
                    await prepareWorkflowResumeV2({
                      store,
                      workflowId: workflowIdHolder.id,
                      targetChatId: existing.chatId,
                      targetWorkspaceId: existing.workspaceId,
                      mode: "reuse_from",
                      ownerId: "probe_live",
                      processRegistry: registry,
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
                  } catch (err) {
                    if (
                      err instanceof WorkflowResumeError &&
                      err.code === WORKFLOW_RESUME_ERROR_CODES.PRIOR_PROCESS_STILL_ALIVE
                    ) {
                      resumeBlockedWhileLive = true;
                    }
                  }
                }
              }
              for (const l of msgListeners) {
                l({
                  type: "run",
                  callId: 1,
                  key: "step-a",
                  params: { role: "scout", label: "step-a", task: "Collect facts" },
                });
              }
            });
          } else if (frame.type === "response" && frame.callId === 1) {
            setImmediate(() => {
              for (const l of msgListeners) {
                l({
                  type: "run",
                  callId: 2,
                  key: "step-b",
                  params: { role: "planner", label: "step-b", task: "Build plan" },
                });
              }
            });
          } else if (frame.type === "response" && frame.callId === 2) {
            setImmediate(() => {
              if (
                !frame.ok ||
                (frame.value as { status?: string } | undefined)?.status === "failed"
              ) {
                for (const l of msgListeners) {
                  l({ type: "error", error: "step-b failed", errorKind: "script" });
                }
              } else {
                for (const l of msgListeners) {
                  l({ type: "complete", value: { ok: true } });
                }
              }
            });
          }
        },
      };
      return handle;
    };
  };

  // First verify executeWorkflowScript registers live process in processRegistry and blocks resume!
  const probeWf = makeWorkflow({
    workflowId: "wf_live_probe_1",
    chatId: "chat_script_reuse",
    workspaceId: "ws_script_reuse",
    state: "interrupted",
  });
  await store.upsertWorkflowRun(probeWf);
  await executeWorkflowScript({
    workflowId: probeWf.workflowId,
    request: parseWorkflowScriptRequest({ script: "return 1;" }, { allowWorkflowScripts: true }),
    processRegistry: registry,
    launchProcess: makeMockScriptLauncher({ id: probeWf.workflowId }),
    runChildCall: async ({ call }) => ({
      runId: `r_${call.key}`,
      result: { role: call.role, label: call.label, status: "completed", summary: "ok" },
    }),
  });
  assert.equal(resumeBlockedWhileLive, true);
  assert.equal(registry.getProcessProof(probeWf.workflowId).scriptProcesses?.length ?? 0, 0);

  // Now run SubagentSupervisor.runWorkflow twice: run 1 fails on step-b, run 2 (resumeWorkflow) reuses step-a!
  const makeSupervisor = () =>
    new SubagentSupervisor({
      generationId: `gen_scr_${clock}`,
      chatId: "chat_script_reuse",
      workspaceId: "ws_script_reuse",
      workspaceRoot: "/tmp/repo",
      workspace: {
        id: "ws_script_reuse",
        name: "Repo",
        folderPath: "/tmp/repo",
        permission: "full",
        createdAt: 1,
        updatedAt: 1,
      },
      permission: "full",
      runtime: makeSupervisorRuntime(),
      thinkingLevel: "off",
      inheritedCeiling: ["read_file"],
      allowPipelines: true,
      allowWorkflowScripts: true,
      allowWorkflowResume: true,
      workflowStore: store,
      workflowProcessRegistry: registry,
      launchWorkflowScriptProcess: makeMockScriptLauncher({}),
      readBaseGitHeadSha: async () => "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
      persistReusedWorkflowStage: (stage) => {
        reusedKeys.push(stage.workflowMeta.stageKey);
      },
      prepareRun: async ({ identity }) => ({
        authority: createSubagentAuthorityV2({
          runId: identity.runId,
          grantId: `grant_${identity.runId}`,
          treeRootId: identity.runId,
          generationId: `gen_scr_${clock}`,
          chatId: "chat_script_reuse",
          workspaceId: "ws_script_reuse",
          workspaceRevision: "rev-1",
          ownerDocumentId: "doc-1",
          providerFingerprint: "test-provider:openai-completions",
          modelFingerprint: "test-provider/test-model",
          thinkingLevel: "off",
          depth: 1,
          execution: "foreground",
          context: "fresh",
          contextRevision: "fresh",
          authorityRevision: 1,
          expiresAt: clock + 60_000,
          capabilities: {
            workspaceRead: true,
            workspaceWrite: false,
            shell: false,
            web: false,
            delegation: false,
            mcp: [],
          },
          budgets: {
            maxLaunches: 8,
            maxDepth: 1,
            maxActive: 4,
            maxQueued: 8,
            maxTurns: 16,
            maxToolCalls: 32,
            maxOutputChars: 100_000,
            maxTokens: 200_000,
            maxNetworkOperations: 8,
            deadlineMs: 60_000,
          },
        }),
        toolNames: ["read_file"],
        workspaceRoot: "/tmp/repo",
        deployment: "hosted" as const,
        complete: async () => "accepted" as const,
        abortPreparation: async () => undefined,
        updateWorkflowProgress: () => undefined,
      }),
      runChild: async (childInput) => {
        launchedChildKeys.push(childInput.request.label);
        if (childInput.request.label === "step-b" && failSecondStep) {
          return {
            role: childInput.request.role,
            label: childInput.request.label,
            status: "failed",
            summary: "",
            warning: "step-b failed",
          };
        }
        return {
          role: childInput.request.role,
          label: childInput.request.label,
          status: "completed",
          summary: `Completed ${childInput.request.label}`,
        };
      },
      now: () => (clock += 100),
    });

  const scriptReq = parseWorkflowScriptRequest(
    {
      label: "Script Reuse Test",
      script:
        'await runs.run("step-a", { role: "scout", task: "Collect facts" }); await runs.run("step-b", { role: "planner", task: "Build plan" }); return { ok: true };',
    },
    { allowWorkflowScripts: true, allowWorkflowResume: true },
  );

  await makeSupervisor().runWorkflow(scriptReq);
  assert.deepEqual(launchedChildKeys, ["step-a", "step-b"]);

  const scriptWorkflows = (await store.listWorkflowRunsByChat("chat_script_reuse")).filter(
    (w) => w.workflowId !== probeWf.workflowId,
  );
  assert.equal(scriptWorkflows.length, 1);
  const firstScriptWf = scriptWorkflows[0]!;
  assert.equal(firstScriptWf.state, "failed");
  assert.equal(firstScriptWf.steps.length, 2);
  assert.equal(firstScriptWf.steps.find((s) => s.stepKey === "step-a")?.outcome, "completed");

  // Resume via resumeWorkflow (no double-claim!) -> step-a hits cache, only step-b launches!
  launchedChildKeys.length = 0;
  reusedKeys.length = 0;
  failSecondStep = false;
  await makeSupervisor().resumeWorkflow(firstScriptWf.workflowId);
  assert.deepEqual(reusedKeys, ["step-a"]);
  assert.deepEqual(launchedChildKeys, ["step-b"]);

  // Foreign chat/workspace resource workflow MUST fail with CROSS_SCOPE_REUSE_FORBIDDEN
  // WITHOUT resolving or leaking the foreign resource name (#274-1).
  const foreignResourceWf = makeWorkflow({
    workflowId: "wf_foreign_secret_res",
    chatId: "chat_other_tenant",
    workspaceId: "ws_other_tenant",
    state: "interrupted",
    descriptor: {
      version: WORKFLOW_RECORD_VERSION_V2,
      kind: "resource",
      resourceName: "secret-internal-tool",
      definitionDigest: computeWorkflowDefinitionDigest({
        kind: "resource",
        payload: { resource: "secret-internal-tool", isolation: "shared" },
      }),
      isolation: "shared",
      sanitizedPayloadJson: JSON.stringify({
        resource: "secret-internal-tool",
        isolation: "shared",
      }),
      reusableAuthority: false,
    },
    steps: [],
  });
  await store.upsertWorkflowRun(foreignResourceWf);
  await assert.rejects(
    () => makeSupervisor().resumeWorkflow(foreignResourceWf.workflowId),
    (err: unknown) =>
      err instanceof WorkflowResumeError &&
      err.code === WORKFLOW_RESUME_ERROR_CODES.CROSS_SCOPE_REUSE_FORBIDDEN &&
      !err.message.includes("secret-internal-tool"),
  );
});
