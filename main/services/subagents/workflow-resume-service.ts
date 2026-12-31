// Electron-free Workflow Pre-Resume Security Gate & 24h Auto-Resume Service
// (Track D, Slice D3, Decision D6).
//
// Shared by Desktop (Electron main) and `aiden serve` (`packages/cli`):
// Every resume entry point (24h auto-resume on reopen, Desktop UI Resume, Remote Resume,
// and LLM `reuseFrom` / `action: "resume_workflow"`) MUST pass through `prepareWorkflowResumeV2`:
//   1. Cross-chat & cross-workspace isolation + `resumeChainDepth < 16` + `reusableAuthority === false`.
//   2. Observed OS process-terminal proof (`KillableInferenceProcess.hasExited()` AND
//      `WorkflowScriptProcessHandle.hasExited()`; fails closed with `PRIOR_PROCESS_STILL_ALIVE`).
//   3. Exclusive atomic V2 store claim (`WORKFLOW_RESUME_BUSY` on concurrent race; released in `finally`).
//   4. Fresh `SubagentAuthorityV2` re-resolution from live workspace/model/trust policy
//      (never replays persisted grants; fails closed with `AUTHORITY_DENIED_ON_RESUME`).
//   5. Strict content-addressed step cache-hit evaluation & worktree drift check
//      (`WORKTREE_DRIFT_DETECTED` if dirty or HEAD moved; `"stage_reused"` milestone on hit),
//      plus visible `needs_attention` pause when any remaining step requires fresh `Ask` approval.

import { execFile } from "node:child_process";
import { randomUUID } from "node:crypto";
import { promisify } from "node:util";
import { agentNotice } from "../../../renderer/shared/agent-notices.js";
import { isSafeSubagentIdentifier } from "../../../renderer/shared/subagent-runs.js";
import type {
  AgentNoticePost,
  WorkflowResumeTurnOutcome,
} from "../follow-through/notice-delivery.js";
import { subagentWorkflowResumeEnabled } from "./feature-flag.js";
import type { KillableInferenceProcess } from "./subagent-inference-process-core.js";
import type { SubagentWorktreeManager } from "./subagent-worktree-manager.js";
import type { WorkflowScriptProcessHandle } from "./workflow-script-process.js";
import {
  DEFAULT_WORKFLOW_CLAIM_TTL_MS,
  evaluateWorkflowStepReuseEligibility,
  isWorkflowEligibleForAutoResume,
  isWorkflowExplicitlyResumable,
  MAX_WORKFLOW_RESUME_CHAIN_DEPTH,
  WORKFLOW_AUTO_RESUME_SCAN_LIMIT,
  WORKFLOW_RESUME_ERROR_CODES,
  WorkflowResumeError,
  type StepReuseEvaluationResult,
  type WorkflowRunRecordV2,
  type WorkflowStepCapabilitiesV2,
  type WorkflowStepJournalEntryV2,
} from "./workflow-reuse-core.js";

export type WorkflowResumeMode = "auto_resume" | "explicit_resume" | "reuse_from";

export interface WorkflowResumeStorePort {
  getWorkflowRun(workflowId: string): Promise<WorkflowRunRecordV2 | null>;
  listInterruptedWorkflowRuns(limit?: number): Promise<WorkflowRunRecordV2[]>;
  claimWorkflowResume(input: {
    readonly workflowId: string;
    readonly chatId: string;
    readonly claimId: string;
    readonly ownerId: string;
    readonly ttlMs?: number;
  }): Promise<
    | { readonly claimed: true; readonly workflow: WorkflowRunRecordV2 }
    | { readonly claimed: false; readonly reason: "not_found" | "busy" | "deleted" }
  >;
  releaseWorkflowResumeClaim(workflowId: string, claimId: string): Promise<boolean>;
}

export interface WorkflowProcessProofInput {
  readonly inferenceProcesses?: readonly Pick<KillableInferenceProcess, "hasExited">[];
  readonly scriptProcesses?: readonly Pick<WorkflowScriptProcessHandle, "hasExited">[];
  readonly verifyCustomProcessesExited?: () => Promise<boolean>;
}

export interface WorkflowProcessRegistry {
  registerInferenceProcess(
    workflowId: string,
    proc: Pick<KillableInferenceProcess, "hasExited">,
  ): () => void;
  registerScriptProcess(
    workflowId: string,
    proc: Pick<WorkflowScriptProcessHandle, "hasExited">,
  ): () => void;
  getProcessProof(workflowId: string): WorkflowProcessProofInput;
  clear(workflowId: string): void;
}

export function createWorkflowProcessRegistry(): WorkflowProcessRegistry {
  const inferenceByWorkflow = new Map<string, Set<Pick<KillableInferenceProcess, "hasExited">>>();
  const scriptByWorkflow = new Map<string, Set<Pick<WorkflowScriptProcessHandle, "hasExited">>>();

  return {
    registerInferenceProcess(workflowId, proc) {
      let set = inferenceByWorkflow.get(workflowId);
      if (!set) {
        set = new Set();
        inferenceByWorkflow.set(workflowId, set);
      }
      set.add(proc);
      return () => {
        set?.delete(proc);
        if (set && set.size === 0) inferenceByWorkflow.delete(workflowId);
      };
    },
    registerScriptProcess(workflowId, proc) {
      let set = scriptByWorkflow.get(workflowId);
      if (!set) {
        set = new Set();
        scriptByWorkflow.set(workflowId, set);
      }
      set.add(proc);
      return () => {
        set?.delete(proc);
        if (set && set.size === 0) scriptByWorkflow.delete(workflowId);
      };
    },
    getProcessProof(workflowId) {
      return {
        inferenceProcesses: [...(inferenceByWorkflow.get(workflowId) ?? [])],
        scriptProcesses: [...(scriptByWorkflow.get(workflowId) ?? [])],
      };
    },
    clear(workflowId) {
      inferenceByWorkflow.delete(workflowId);
      scriptByWorkflow.delete(workflowId);
    },
  };
}

const execFileAsync = promisify(execFile);
const SAFE_GIT_ENV = {
  PATH: process.env.PATH ?? "/usr/bin:/bin:/usr/sbin:/sbin",
  LANG: "C",
  LC_ALL: "C",
  GIT_TERMINAL_PROMPT: "0",
  GIT_CONFIG_NOSYSTEM: "1",
};
const GIT_SHA_PATTERN = /^[0-9a-f]{40}$/iu;

/**
 * Fail-soft live `git rev-parse HEAD` helper for workflow step fingerprinting.
 * Returns `undefined` for non-Git folders or unreadable checkouts.
 */
export async function readGitHeadSha(folderPath: string): Promise<string | undefined> {
  if (!folderPath) return undefined;
  try {
    const { stdout } = await execFileAsync(
      "git",
      ["-C", folderPath, "rev-parse", "--verify", "HEAD"],
      { timeout: 3_000, maxBuffer: 16 * 1024, env: SAFE_GIT_ENV },
    );
    const trimmed = stdout.trim();
    return GIT_SHA_PATTERN.test(trimmed) ? trimmed.toLowerCase() : undefined;
  } catch {
    return undefined;
  }
}

/**
 * Fail-closed worktree cleanliness & HEAD SHA inspector for step reuse drift detection.
 * Returns `{ clean: false }` on any error or uncommitted/untracked modification.
 */
export async function inspectGitWorktreeAtPath(
  worktreePath: string,
): Promise<{ readonly clean: boolean; readonly currentHeadSha?: string }> {
  if (!worktreePath) return { clean: false };
  try {
    const [{ stdout: statusOut }, { stdout: headOut }] = await Promise.all([
      execFileAsync(
        "git",
        ["-C", worktreePath, "status", "--porcelain", "--untracked-files=normal"],
        { timeout: 5_000, maxBuffer: 512 * 1024, env: SAFE_GIT_ENV },
      ),
      execFileAsync("git", ["-C", worktreePath, "rev-parse", "--verify", "HEAD"], {
        timeout: 3_000,
        maxBuffer: 16 * 1024,
        env: SAFE_GIT_ENV,
      }),
    ]);
    const head = headOut.trim();
    const currentHeadSha = GIT_SHA_PATTERN.test(head) ? head.toLowerCase() : undefined;
    return {
      clean: statusOut.trim().length === 0 && currentHeadSha !== undefined,
      ...(currentHeadSha !== undefined ? { currentHeadSha } : {}),
    };
  } catch {
    return { clean: false };
  }
}

/**
 * Create a scoped, fail-closed worktree inspector backed by `SubagentWorktreeManager`.
 * Resolves the managed worktree record for `step.runId` (or stage 0 of the same `laneId`
 * for shared `lane-worktree` lanes) and enforces exact `(chatId, workspaceId)` ownership.
 */
export function createWorkflowWorktreeInspector(
  worktreeManager: Pick<SubagentWorktreeManager, "getRecord">,
): (
  step: WorkflowStepJournalEntryV2,
  workflow?: WorkflowRunRecordV2,
) => Promise<{ readonly clean: boolean; readonly currentHeadSha?: string }> {
  return async (step, workflow) => {
    const candidateRunIds: string[] = [];
    if (step.runId) candidateRunIds.push(step.runId);
    if (workflow) {
      const stage0 = workflow.steps.find(
        (entry) => entry.laneId === step.laneId && entry.stageIndex === 0 && entry.runId,
      );
      if (stage0?.runId && !candidateRunIds.includes(stage0.runId)) {
        candidateRunIds.push(stage0.runId);
      }
    }
    for (const runId of candidateRunIds) {
      const record = await worktreeManager.getRecord(runId).catch(() => undefined);
      if (!record || record.deletionTombstone === true) continue;
      if (
        workflow &&
        (record.chatId !== workflow.chatId || record.workspaceId !== workflow.workspaceId)
      ) {
        continue;
      }
      if (record.disposition === "discarded" || record.disposition === "cleaned") {
        return { clean: false };
      }
      return inspectGitWorktreeAtPath(record.managedWorktree.worktreePath);
    }
    return { clean: false };
  };
}

export function allocateSafeWorkflowId(prefix: string): string {
  for (let attempt = 0; attempt < 128; attempt += 1) {
    const candidate = `${prefix}_${randomUUID().replace(/-/gu, "")}`.slice(0, 64);
    if (isSafeSubagentIdentifier(candidate)) return candidate;
  }
  throw new Error("Could not allocate a safe workflow identifier.");
}

export type WorkflowResumeLiveAuthorityVerdict<TAuthority = unknown> =
  | {
      readonly allowed: false;
      readonly reason: string;
    }
  | {
      readonly allowed: true;
      readonly permittedCapabilities: WorkflowStepCapabilitiesV2;
      readonly requiresAskApprovalForRemainingSteps?: boolean;
      readonly pendingApprovalReason?: string;
      readonly authority?: TAuthority;
    };

export interface WorkflowExpectedStepFingerprint {
  readonly laneId: string;
  readonly stepKey: string;
  readonly fingerprint: string;
}

export interface WorkflowReusedStepMilestone {
  readonly kind: "stage_reused";
  readonly workflowId: string;
  readonly laneId: string;
  readonly stepKey: string;
  readonly fingerprint: string;
}

export interface PrepareWorkflowResumeInput<TAuthority = unknown> {
  readonly store: WorkflowResumeStorePort;
  readonly workflowId: string;
  readonly targetChatId: string;
  readonly targetWorkspaceId: string;
  readonly mode: WorkflowResumeMode;
  readonly ownerId: string;
  readonly env?: NodeJS.ProcessEnv;
  readonly now?: () => number;
  readonly claimTtlMs?: number;
  readonly processRegistry?: WorkflowProcessRegistry;
  readonly processProof?: WorkflowProcessProofInput;
  /**
   * Required live authority resolver: MUST re-resolve fresh `SubagentAuthorityV2`
   * from current workspace permission, model policy, and digest-pinned custom agent /
   * workflow trust stores. Never replay persisted grants.
   */
  readonly resolveLiveAuthority: (input: {
    readonly workflow: WorkflowRunRecordV2;
    readonly chatId: string;
    readonly workspaceId: string;
    readonly mode: WorkflowResumeMode;
  }) => Promise<WorkflowResumeLiveAuthorityVerdict<TAuthority>>;
  /**
   * Optional expected step fingerprints for the resumed execution (computed against
   * live `baseGitHeadSha` and canonical params). When omitted, evaluates each persisted
   * step against its recorded fingerprint.
   */
  readonly expectedSteps?: readonly WorkflowExpectedStepFingerprint[];
  /**
   * Optional live workspace git HEAD SHA to detect repository drift when `expectedSteps`
   * is not supplied (e.g. startup auto-resume or dynamic scripted workflows).
   */
  readonly expectedBaseGitHeadSha?: string;
  /**
   * Required when any reusable step recorded `worktreeHeadSha`. Must verify the worktree
   * is clean and report its current `HEAD` SHA.
   */
  readonly inspectWorktree?: (
    step: WorkflowStepJournalEntryV2,
    workflow?: WorkflowRunRecordV2,
  ) => Promise<{ readonly clean: boolean; readonly currentHeadSha?: string }>;
}

export interface PreparedWorkflowResumeV2<TAuthority = unknown> {
  readonly status: "ready" | "needs_attention";
  readonly mode: WorkflowResumeMode;
  readonly workflow: WorkflowRunRecordV2;
  readonly claimId: string;
  readonly nextResumeChainDepth: number;
  readonly reusedSteps: ReadonlyMap<string, WorkflowStepJournalEntryV2>;
  readonly skippedReuseEvaluations: readonly {
    readonly laneId: string;
    readonly stepKey: string;
    readonly result: Extract<StepReuseEvaluationResult, { readonly reusable: false }>;
  }[];
  readonly reusedMilestones: readonly WorkflowReusedStepMilestone[];
  readonly permittedCapabilities: WorkflowStepCapabilitiesV2;
  readonly authority?: TAuthority;
  readonly pendingApprovalReason?: string;
  readonly releaseClaim: () => Promise<boolean>;
}

async function verifyObservedProcessExit(
  proof: WorkflowProcessProofInput | undefined,
): Promise<void> {
  if (!proof) return;
  for (const proc of proof.inferenceProcesses ?? []) {
    let exited = false;
    try {
      exited = Boolean(await proc.hasExited());
    } catch {
      exited = false;
    }
    if (!exited) {
      throw new WorkflowResumeError(
        WORKFLOW_RESUME_ERROR_CODES.PRIOR_PROCESS_STILL_ALIVE,
        "Cannot resume workflow while a prior subagent inference process has not exited.",
      );
    }
  }
  for (const proc of proof.scriptProcesses ?? []) {
    let exited = false;
    try {
      exited = Boolean(await proc.hasExited());
    } catch {
      exited = false;
    }
    if (!exited) {
      throw new WorkflowResumeError(
        WORKFLOW_RESUME_ERROR_CODES.PRIOR_PROCESS_STILL_ALIVE,
        "Cannot resume workflow while a prior workflow script host process has not exited.",
      );
    }
  }
  if (proof.verifyCustomProcessesExited) {
    let exited = false;
    try {
      exited = Boolean(await proof.verifyCustomProcessesExited());
    } catch {
      exited = false;
    }
    if (!exited) {
      throw new WorkflowResumeError(
        WORKFLOW_RESUME_ERROR_CODES.PRIOR_PROCESS_STILL_ALIVE,
        "Cannot resume workflow while prior workflow processes are still active.",
      );
    }
  }
}

function stepCompositeKey(laneId: string, stepKey: string): string {
  return `${laneId}::${stepKey}`;
}

/**
 * Non-negotiable 5-step pre-resume security gate (Slice D3).
 * Identical across 24h auto-resume, Desktop UI Resume, Remote Resume, and LLM `reuseFrom` /
 * `action: "resume_workflow"`.
 */
export async function prepareWorkflowResumeV2<TAuthority = unknown>(
  input: PrepareWorkflowResumeInput<TAuthority>,
): Promise<PreparedWorkflowResumeV2<TAuthority>> {
  const env = input.env ?? process.env;
  if (!subagentWorkflowResumeEnabled(env)) {
    throw new WorkflowResumeError(
      WORKFLOW_RESUME_ERROR_CODES.WORKFLOW_RESUME_DISABLED,
      "Workflow resume and step reuse are disabled by AIDEN_SUBAGENT_WORKFLOW_RESUME_ENABLED=0.",
    );
  }
  const now = (input.now ?? Date.now)();
  const sourceWorkflow = await input.store.getWorkflowRun(input.workflowId);
  if (!sourceWorkflow) {
    throw new WorkflowResumeError(
      WORKFLOW_RESUME_ERROR_CODES.WORKFLOW_NOT_FOUND,
      `Workflow "${input.workflowId}" was not found.`,
    );
  }

  // Gate 0a: Strict cross-chat & cross-workspace isolation (checked BEFORE any read/claim).
  if (
    sourceWorkflow.chatId !== input.targetChatId ||
    sourceWorkflow.workspaceId !== input.targetWorkspaceId
  ) {
    throw new WorkflowResumeError(
      WORKFLOW_RESUME_ERROR_CODES.CROSS_SCOPE_REUSE_FORBIDDEN,
      "Workflow resume and step reuse are forbidden across different chats or workspaces.",
    );
  }

  // Gate 0b: Never trust persisted authority.
  if (sourceWorkflow.descriptor.reusableAuthority !== false) {
    throw new WorkflowResumeError(
      WORKFLOW_RESUME_ERROR_CODES.AUTHORITY_DENIED_ON_RESUME,
      "Persisted workflow descriptor violated reusableAuthority=false invariant.",
    );
  }

  // Gate 0c: Resume chain depth ceiling (0..16).
  if (sourceWorkflow.resumeChainDepth >= MAX_WORKFLOW_RESUME_CHAIN_DEPTH) {
    throw new WorkflowResumeError(
      WORKFLOW_RESUME_ERROR_CODES.RESUME_CHAIN_LIMIT_EXCEEDED,
      `Workflow "${sourceWorkflow.workflowId}" reached the maximum resume chain depth (${MAX_WORKFLOW_RESUME_CHAIN_DEPTH}).`,
    );
  }

  // Gate 0d: Lifecycle eligibility for the requested mode.
  if (input.mode === "auto_resume") {
    if (!isWorkflowEligibleForAutoResume(sourceWorkflow, now)) {
      throw new WorkflowResumeError(
        WORKFLOW_RESUME_ERROR_CODES.WORKFLOW_NOT_FOUND,
        `Workflow "${sourceWorkflow.workflowId}" is not eligible for 24h auto-resume.`,
      );
    }
  } else if (input.mode === "explicit_resume") {
    if (!isWorkflowExplicitlyResumable(sourceWorkflow)) {
      throw new WorkflowResumeError(
        WORKFLOW_RESUME_ERROR_CODES.WORKFLOW_RESUME_BUSY,
        `Workflow "${sourceWorkflow.workflowId}" in state "${sourceWorkflow.state}" cannot be resumed.`,
      );
    }
  } else if (sourceWorkflow.state === "running") {
    throw new WorkflowResumeError(
      WORKFLOW_RESUME_ERROR_CODES.WORKFLOW_RESUME_BUSY,
      `Workflow "${sourceWorkflow.workflowId}" is still running and cannot be reused.`,
    );
  }

  // Gate 1: Observed OS process-terminal proof (fail-closed).
  const registryProof = input.processRegistry?.getProcessProof(sourceWorkflow.workflowId);
  await verifyObservedProcessExit(registryProof);
  await verifyObservedProcessExit(input.processProof);

  // Gate 2: Exclusive atomic V2 store claim (`WORKFLOW_RESUME_BUSY` on race).
  const claimId = allocateSafeWorkflowId("wfclaim");
  const claimResult = await input.store.claimWorkflowResume({
    workflowId: sourceWorkflow.workflowId,
    chatId: input.targetChatId,
    claimId,
    ownerId: input.ownerId,
    ttlMs: input.claimTtlMs ?? DEFAULT_WORKFLOW_CLAIM_TTL_MS,
  });
  if (!claimResult.claimed) {
    if (claimResult.reason === "busy") {
      throw new WorkflowResumeError(
        WORKFLOW_RESUME_ERROR_CODES.WORKFLOW_RESUME_BUSY,
        `Workflow "${sourceWorkflow.workflowId}" already has an active resume claim.`,
      );
    }
    throw new WorkflowResumeError(
      WORKFLOW_RESUME_ERROR_CODES.WORKFLOW_NOT_FOUND,
      `Workflow "${sourceWorkflow.workflowId}" is no longer available to resume.`,
    );
  }

  let released = false;
  const releaseClaim = async (): Promise<boolean> => {
    if (released) return false;
    released = true;
    return input.store.releaseWorkflowResumeClaim(sourceWorkflow.workflowId, claimId);
  };

  try {
    // Gate 3: Fresh `SubagentAuthorityV2` re-resolution from live workspace/model/trust policy.
    let authorityVerdict: WorkflowResumeLiveAuthorityVerdict<TAuthority>;
    try {
      authorityVerdict = await input.resolveLiveAuthority({
        workflow: claimResult.workflow,
        chatId: input.targetChatId,
        workspaceId: input.targetWorkspaceId,
        mode: input.mode,
      });
    } catch (error) {
      if (error instanceof WorkflowResumeError) throw error;
      throw new WorkflowResumeError(
        WORKFLOW_RESUME_ERROR_CODES.AUTHORITY_DENIED_ON_RESUME,
        error instanceof Error ? error.message : "Live authority re-resolution failed on resume.",
      );
    }
    if (!authorityVerdict.allowed) {
      throw new WorkflowResumeError(
        WORKFLOW_RESUME_ERROR_CODES.AUTHORITY_DENIED_ON_RESUME,
        authorityVerdict.reason || "Live workspace authority denied workflow resume.",
      );
    }

    // Gate 4: Strict content-addressed step cache-hit evaluation & worktree drift check.
    const reusedSteps = new Map<string, WorkflowStepJournalEntryV2>();
    const skippedReuseEvaluations: {
      readonly laneId: string;
      readonly stepKey: string;
      readonly result: Extract<StepReuseEvaluationResult, { readonly reusable: false }>;
    }[] = [];
    const reusedMilestones: WorkflowReusedStepMilestone[] = [];

    const candidates: readonly WorkflowExpectedStepFingerprint[] =
      input.expectedSteps ??
      claimResult.workflow.steps.map((step) => ({
        laneId: step.laneId,
        stepKey: step.stepKey,
        fingerprint: step.fingerprint,
      }));

    for (const candidate of candidates) {
      const priorEntry = claimResult.workflow.steps.find(
        (step) => step.laneId === candidate.laneId && step.stepKey === candidate.stepKey,
      );
      if (
        input.expectedSteps === undefined &&
        input.expectedBaseGitHeadSha !== undefined &&
        priorEntry?.baseGitHeadSha !== undefined &&
        priorEntry.baseGitHeadSha !== input.expectedBaseGitHeadSha
      ) {
        skippedReuseEvaluations.push({
          laneId: candidate.laneId,
          stepKey: candidate.stepKey,
          result: {
            reusable: false,
            reason: "fingerprint_mismatch",
            detail: `Step ${candidate.laneId}/${candidate.stepKey} base git HEAD moved (${priorEntry.baseGitHeadSha} -> ${input.expectedBaseGitHeadSha}).`,
          },
        });
        continue;
      }
      let worktreeStatus: { readonly clean: boolean; readonly currentHeadSha?: string } | undefined;
      if (priorEntry?.worktreeHeadSha !== undefined) {
        if (!input.inspectWorktree) {
          throw new WorkflowResumeError(
            WORKFLOW_RESUME_ERROR_CODES.WORKTREE_DRIFT_DETECTED,
            `Step ${candidate.laneId}/${candidate.stepKey} requires worktree verification at ${priorEntry.worktreeHeadSha}, but no worktree inspector was provided.`,
          );
        }
        try {
          worktreeStatus = await input.inspectWorktree(priorEntry, claimResult.workflow);
        } catch {
          worktreeStatus = { clean: false };
        }
      }

      const evaluation = evaluateWorkflowStepReuseEligibility({
        sourceWorkflow: claimResult.workflow,
        targetChatId: input.targetChatId,
        targetWorkspaceId: input.targetWorkspaceId,
        laneId: candidate.laneId,
        stepKey: candidate.stepKey,
        expectedFingerprint: candidate.fingerprint,
        liveCapabilities: authorityVerdict.permittedCapabilities,
        worktreeStatus,
      });

      if (evaluation.reusable) {
        reusedSteps.set(stepCompositeKey(candidate.laneId, candidate.stepKey), evaluation.entry);
        reusedMilestones.push({
          kind: "stage_reused",
          workflowId: claimResult.workflow.workflowId,
          laneId: candidate.laneId,
          stepKey: candidate.stepKey,
          fingerprint: evaluation.entry.fingerprint,
        });
      } else {
        if (evaluation.errorCode === WORKFLOW_RESUME_ERROR_CODES.CROSS_SCOPE_REUSE_FORBIDDEN) {
          throw new WorkflowResumeError(
            WORKFLOW_RESUME_ERROR_CODES.CROSS_SCOPE_REUSE_FORBIDDEN,
            evaluation.detail,
          );
        }
        if (evaluation.errorCode === WORKFLOW_RESUME_ERROR_CODES.WORKTREE_DRIFT_DETECTED) {
          throw new WorkflowResumeError(
            WORKFLOW_RESUME_ERROR_CODES.WORKTREE_DRIFT_DETECTED,
            evaluation.detail,
          );
        }
        skippedReuseEvaluations.push({
          laneId: candidate.laneId,
          stepKey: candidate.stepKey,
          result: evaluation,
        });
      }
    }

    // Gate 5: If any uncompleted step needs a fresh Ask approval after restart,
    // pause visibly in `needs_attention` instead of silently running unapproved side effects.
    const status =
      authorityVerdict.requiresAskApprovalForRemainingSteps === true ? "needs_attention" : "ready";

    return {
      status,
      mode: input.mode,
      workflow: claimResult.workflow,
      claimId,
      nextResumeChainDepth: claimResult.workflow.resumeChainDepth + 1,
      reusedSteps,
      skippedReuseEvaluations,
      reusedMilestones,
      permittedCapabilities: authorityVerdict.permittedCapabilities,
      ...(authorityVerdict.authority !== undefined
        ? { authority: authorityVerdict.authority }
        : {}),
      ...(status === "needs_attention"
        ? {
            pendingApprovalReason:
              authorityVerdict.pendingApprovalReason ??
              "Remaining workflow steps require fresh human approval before resuming.",
          }
        : {}),
      releaseClaim,
    };
  } catch (error) {
    await releaseClaim().catch(() => undefined);
    throw error;
  }
}

function isEnvTruthy(value: string | undefined): boolean {
  if (!value) return false;
  const normalized = value.trim().toLowerCase();
  return normalized !== "" && normalized !== "0" && normalized !== "false";
}

export interface InteractiveLaunchCheckOptions {
  /** Explicitly override headless/attended detection (e.g. `aiden serve` sets `isHeadless: true`). */
  readonly isHeadless?: boolean;
  /** Test-only opt-in to exercise 24h auto-resume under NODE_ENV=test / CI. */
  readonly allowAutoResumeInTests?: boolean;
}

/**
 * True ONLY on an interactive attended desktop reopen (D6).
 * Suppresses 24h auto-resume in CI, unit tests, Playwright E2E, smoke scripts,
 * packaged soak runs, and headless server daemons unless explicitly opted in.
 */
export function isInteractiveAttendedDesktopLaunch(
  env: NodeJS.ProcessEnv = process.env,
  options?: InteractiveLaunchCheckOptions,
): boolean {
  if (options?.isHeadless === true) return false;
  if (options?.allowAutoResumeInTests === true) return true;
  if (env.NODE_ENV === "test") return false;
  if (
    isEnvTruthy(env.CI) ||
    isEnvTruthy(env.AIDEN_E2E) ||
    isEnvTruthy(env.AIDEN_SMOKE) ||
    isEnvTruthy(env.AIDEN_PACKAGED_SOAK) ||
    isEnvTruthy(env.AIDEN_HEADLESS)
  ) {
    return false;
  }
  return true;
}

export interface StartupWorkflowAutoResumeOptions<
  TAuthority = unknown,
> extends InteractiveLaunchCheckOptions {
  readonly store: WorkflowResumeStorePort;
  readonly autoResumeOnReopen: boolean;
  readonly ownerId: string;
  readonly env?: NodeJS.ProcessEnv;
  readonly now?: () => number;
  readonly scanLimit?: number;
  readonly processRegistry?: WorkflowProcessRegistry;
  readonly resolveLiveAuthority: PrepareWorkflowResumeInput<TAuthority>["resolveLiveAuthority"];
  readonly resolveExpectedBaseGitHeadSha?: (
    workflow: WorkflowRunRecordV2,
  ) => Promise<string | undefined>;
  readonly inspectWorktree?: PrepareWorkflowResumeInput<TAuthority>["inspectWorktree"];
  readonly executeResumedWorkflow: (
    prepared: PreparedWorkflowResumeV2<TAuthority>,
  ) => Promise<void>;
  readonly onNeedsAttention?: (
    prepared: PreparedWorkflowResumeV2<TAuthority>,
  ) => Promise<void> | void;
}

export interface StartupWorkflowAutoResumeResult {
  readonly skippedReason?: "feature_disabled" | "setting_disabled" | "non_interactive_launch";
  readonly scanned: number;
  readonly resumedWorkflowIds: readonly string[];
  readonly pausedNeedsAttentionWorkflowIds: readonly string[];
  readonly rejected: readonly {
    readonly workflowId: string;
    readonly code: string;
    readonly message: string;
  }[];
}

/**
 * 24h Auto-Resume on Interactive Attended Reopen (D6).
 * Runs after V2 store startup reconciliation has marked prior `"running"` workflows
 * `"interrupted"` and cleared stale claims.
 */
export async function runStartupWorkflowAutoResume<TAuthority = unknown>(
  options: StartupWorkflowAutoResumeOptions<TAuthority>,
): Promise<StartupWorkflowAutoResumeResult> {
  const env = options.env ?? process.env;
  if (!subagentWorkflowResumeEnabled(env)) {
    return {
      skippedReason: "feature_disabled",
      scanned: 0,
      resumedWorkflowIds: [],
      pausedNeedsAttentionWorkflowIds: [],
      rejected: [],
    };
  }
  if (options.autoResumeOnReopen === false) {
    return {
      skippedReason: "setting_disabled",
      scanned: 0,
      resumedWorkflowIds: [],
      pausedNeedsAttentionWorkflowIds: [],
      rejected: [],
    };
  }
  if (!isInteractiveAttendedDesktopLaunch(env, options)) {
    return {
      skippedReason: "non_interactive_launch",
      scanned: 0,
      resumedWorkflowIds: [],
      pausedNeedsAttentionWorkflowIds: [],
      rejected: [],
    };
  }

  const nowFn = options.now ?? Date.now;
  const limit = Math.max(
    1,
    Math.min(
      WORKFLOW_AUTO_RESUME_SCAN_LIMIT,
      Math.floor(options.scanLimit ?? WORKFLOW_AUTO_RESUME_SCAN_LIMIT),
    ),
  );
  const candidates = await options.store.listInterruptedWorkflowRuns(limit);
  const resumedWorkflowIds: string[] = [];
  const pausedNeedsAttentionWorkflowIds: string[] = [];
  const rejected: {
    readonly workflowId: string;
    readonly code: string;
    readonly message: string;
  }[] = [];

  for (const workflow of candidates) {
    const now = nowFn();
    if (!isWorkflowEligibleForAutoResume(workflow, now)) {
      continue;
    }
    let prepared: PreparedWorkflowResumeV2<TAuthority> | undefined;
    try {
      const expectedBaseGitHeadSha = await options
        .resolveExpectedBaseGitHeadSha?.(workflow)
        .catch(() => undefined);
      prepared = await prepareWorkflowResumeV2({
        store: options.store,
        workflowId: workflow.workflowId,
        targetChatId: workflow.chatId,
        targetWorkspaceId: workflow.workspaceId,
        mode: "auto_resume",
        ownerId: options.ownerId,
        env,
        now: nowFn,
        processRegistry: options.processRegistry,
        resolveLiveAuthority: options.resolveLiveAuthority,
        ...(expectedBaseGitHeadSha !== undefined ? { expectedBaseGitHeadSha } : {}),
        inspectWorktree: options.inspectWorktree,
      });

      if (prepared.status === "needs_attention") {
        await options.onNeedsAttention?.(prepared);
        pausedNeedsAttentionWorkflowIds.push(workflow.workflowId);
      } else {
        await options.executeResumedWorkflow(prepared);
        resumedWorkflowIds.push(workflow.workflowId);
      }
    } catch (error) {
      rejected.push({
        workflowId: workflow.workflowId,
        code: error instanceof WorkflowResumeError ? error.code : "RESUME_FAILED",
        message: error instanceof Error ? error.message : String(error),
      });
    } finally {
      if (prepared) {
        await prepared.releaseClaim().catch(() => undefined);
      }
    }
  }

  return {
    scanned: candidates.length,
    resumedWorkflowIds,
    pausedNeedsAttentionWorkflowIds,
    rejected,
  };
}

/** How long a resume handed to its chat blocks another request for the same workflow. */
export const WORKFLOW_RESUME_HANDOFF_HOLD_MS = 10 * 60 * 1_000;

/**
 * How long a Resume request waits for the turn it handed the resume to to
 * take the workflow's claim before answering that it has not resumed yet.
 */
export const WORKFLOW_RESUME_CLAIM_WAIT_MS = 2 * 60 * 1_000;

/** A turn that may call `resume_workflow` took the resume. */
export interface WorkflowResumeDelivery {
  /**
   * Settles, either way, only once that turn has ended: never while it is
   * still running, however long the model takes.
   */
  readonly turnEnded: Promise<unknown>;
}

export interface WorkflowResumeHandoffPorts {
  /** Reads the workflow record's current state before disarming auto-resume. */
  getWorkflowRun(workflowId: string): Promise<WorkflowRunRecordV2 | null>;
  /** Saves the workflow record, to disarm 24h auto-resume once the resume runs. */
  upsertWorkflowRun(record: WorkflowRunRecordV2): Promise<unknown>;
  /**
   * Hands the resume to a turn that may call `resume_workflow` for this
   * workflow: a resume turn started for it, or a running turn that can run it.
   * Undefined when none took it: never a turn whose rules refuse the call,
   * and never a notice that was only recorded.
   */
  deliver(
    prepared: PreparedWorkflowResumeV2<unknown>,
    trigger: "auto_resume" | "explicit_resume",
  ): Promise<WorkflowResumeDelivery | undefined>;
  now?(): number;
  /** Defaults to `WORKFLOW_RESUME_CLAIM_WAIT_MS`. */
  claimWaitMs?: number;
}

/**
 * The resume notice a turn reads, and the turn that took it. `start` is the
 * host's resume turn coordinator (`startWorkflowResumeTurn`), which names the
 * run that took the notice. `turnSettled` waits a while for that run to end:
 * true once it has ended, false while it is still running. The delivery asks
 * again until it is true, so the turn's end is that run's own end, never a
 * bounded wait on the chat.
 */
export function createWorkflowResumeTurnDelivery(ports: {
  start(post: AgentNoticePost, workflowId: string): Promise<WorkflowResumeTurnOutcome>;
  turnSettled(streamId: string): Promise<boolean>;
  onChanged?(chatId: string): void;
}): WorkflowResumeHandoffPorts["deliver"] {
  return async (prepared, trigger) => {
    const { workflow } = prepared;
    const reusedCount = prepared.reusedSteps.size;
    const steps = `${reusedCount} step${reusedCount === 1 ? "" : "s"}`;
    const title =
      trigger === "auto_resume"
        ? `Resuming interrupted workflow (${steps} reusable)`
        : `Workflow resume requested (${steps} reusable)`;
    const summary = `Workflow "${workflow.descriptor.label ?? workflow.workflowId}" has ${reusedCount} verified reusable step${reusedCount === 1 ? "" : "s"}.`;
    ports.onChanged?.(workflow.chatId);
    const outcome = await ports.start(
      {
        chatId: workflow.chatId,
        notice: agentNotice({ source: "subagent", tone: "info", title, summary }),
        text: `${summary} Continue by calling subagent({ action: "resume_workflow", workflowId: "${workflow.workflowId}" }).`,
        wake: true,
      },
      workflow.workflowId,
    );
    ports.onChanged?.(workflow.chatId);
    if (outcome.kind !== "queued" && outcome.kind !== "started") return undefined;
    const { streamId } = outcome;
    const turnEnded = (async () => {
      while (!(await ports.turnSettled(streamId))) {
        // Still running: keep following that run.
      }
    })();
    return { turnEnded };
  };
}

function resumeNotStarted(workflowId: string, why: string): WorkflowResumeError {
  return new WorkflowResumeError(
    WORKFLOW_RESUME_ERROR_CODES.WORKFLOW_RESUME_BUSY,
    `Workflow "${workflowId}" did not start resuming: ${why}`,
  );
}

/**
 * Hands a prepared resume to the chat turn that runs it. Resuming is done by
 * that turn calling `resume_workflow`, so a handoff counts as resumed only
 * when that call takes the workflow's exclusive claim (`claimed`), never when
 * a turn merely started or took the notice. Only then is 24h auto-resume
 * disarmed. A resume no turn took, or whose turn ends without that call
 * (a model error, a cancel, no tool call, another workflow), throws
 * `WORKFLOW_RESUME_BUSY`, leaves auto-resume armed, and clears the hold so
 * the workflow can be resumed again at once. A workflow has at most one
 * handoff in flight, and is not handed off again while its turn may still
 * resume it. A request waits at most `claimWaitMs` for the claim; past that
 * it fails, and the handoff still settles when the claim or the turn's end
 * comes.
 */
export class WorkflowResumeHandoffs {
  private readonly inFlight = new Set<string>();
  private readonly handedOffAt = new Map<string, number>();
  private readonly pendingClaims = new Map<string, () => void>();

  constructor(private readonly ports: WorkflowResumeHandoffPorts) {}

  private now(): number {
    return this.ports.now?.() ?? Date.now();
  }

  /**
   * The resume tool path took the exclusive claim for `workflowId` and is
   * running it: a pending handoff for that workflow counts as resumed.
   */
  claimed(workflowId: string): void {
    this.pendingClaims.get(workflowId)?.();
  }

  async handOff(
    prepared: PreparedWorkflowResumeV2<unknown>,
    trigger: "auto_resume" | "explicit_resume",
  ): Promise<void> {
    const workflowId = prepared.workflow.workflowId;
    const now = this.now();
    for (const [id, at] of this.handedOffAt) {
      if (now - at >= WORKFLOW_RESUME_HANDOFF_HOLD_MS) this.handedOffAt.delete(id);
    }
    if (this.inFlight.has(workflowId) || this.handedOffAt.has(workflowId)) {
      throw new WorkflowResumeError(
        WORKFLOW_RESUME_ERROR_CODES.WORKFLOW_RESUME_BUSY,
        `Workflow "${workflowId}" was already handed to its chat to resume.`,
      );
    }
    this.inFlight.add(workflowId);
    // Listen for the claim before any turn can make it.
    let markClaimed!: () => void;
    const claim = new Promise<"claimed">((resolve) => {
      markClaimed = () => resolve("claimed");
    });
    this.pendingClaims.set(workflowId, markClaimed);
    let settling = false;
    try {
      // The turn takes its own exclusive claim: give up the one taken to prepare.
      await prepared.releaseClaim().catch(() => undefined);
      const delivery = await this.ports.deliver(prepared, trigger).catch(() => undefined);
      if (!delivery) {
        throw resumeNotStarted(
          workflowId,
          "no turn that can resume it could take it now. Try again once the chat is idle.",
        );
      }
      const heldAt = this.now();
      this.handedOffAt.set(workflowId, heldAt);
      const ended = Promise.resolve(delivery.turnEnded).then(
        () => "ended" as const,
        () => "ended" as const,
      );
      settling = true;
      const settled = this.settle(prepared.workflow, trigger, markClaimed, heldAt, claim, ended);
      let timer: ReturnType<typeof setTimeout> | undefined;
      const timedOut = new Promise<"timeout">((resolve) => {
        timer = setTimeout(
          () => resolve("timeout"),
          this.ports.claimWaitMs ?? WORKFLOW_RESUME_CLAIM_WAIT_MS,
        );
      });
      const first = await Promise.race([settled, timedOut]).finally(() => clearTimeout(timer));
      if (first === "claimed") return;
      throw resumeNotStarted(
        workflowId,
        first === "ended"
          ? "its turn ended without resuming it. Try again."
          : "its turn has not resumed it yet.",
      );
    } finally {
      this.inFlight.delete(workflowId);
      if (!settling && this.pendingClaims.get(workflowId) === markClaimed) {
        this.pendingClaims.delete(workflowId);
      }
    }
  }

  /** Waits for the claim or the turn's end, whichever is first, and records it. */
  private async settle(
    workflow: WorkflowRunRecordV2,
    trigger: "auto_resume" | "explicit_resume",
    markClaimed: () => void,
    heldAt: number,
    claim: Promise<"claimed">,
    ended: Promise<"ended">,
  ): Promise<"claimed" | "ended"> {
    const first = await Promise.race([claim, ended]);
    if (this.pendingClaims.get(workflow.workflowId) === markClaimed) {
      this.pendingClaims.delete(workflow.workflowId);
    }
    if (first === "ended") {
      // Nothing resumed it: auto-resume was never disarmed, and the workflow
      // can be resumed again right away.
      if (this.handedOffAt.get(workflow.workflowId) === heldAt)
        this.handedOffAt.delete(workflow.workflowId);
      return first;
    }
    if (trigger === "auto_resume") {
      // Re-read so the claim the turn now holds is kept (`upsertWorkflowRun`
      // keeps an active claim the record leaves out).
      const current = await this.ports.getWorkflowRun(workflow.workflowId).catch(() => null);
      if (current?.autoResumeEligible === true) {
        const { activeClaim: _claim, ...rest } = current;
        await this.ports
          .upsertWorkflowRun({ ...rest, autoResumeEligible: false })
          .catch(() => undefined);
      }
    }
    return first;
  }
}
