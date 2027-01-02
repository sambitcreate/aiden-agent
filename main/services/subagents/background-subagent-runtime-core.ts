import type { ThinkingLevel } from "@earendil-works/pi-agent-core";
import type {
  CompactionEngine,
  CompactionModelOverrides,
} from "../../../renderer/shared/compaction.js";
import {
  isSafeSubagentIdentifier,
  isSubagentRunStateTerminal,
  type SubagentRunSnapshotV2,
} from "../../../renderer/shared/subagent-runs.js";
import type { ResolvedModelRuntime } from "../model-runtime-core.js";
import type { WorkspacePermission } from "../types.js";
import type { SubagentAuthorityV2 } from "./authority-v2.js";
import {
  BackgroundSubagentLifecycleV2,
  MAX_BACKGROUND_TERMINAL_REPORT_CHARS_V2,
  type BackgroundSubagentRunV2,
  type BackgroundSubagentStoreV2,
} from "./background-lifecycle-v2.js";
import {
  subagentAcceptanceGatesEnabled,
  subagentBackgroundEnabled,
  subagentLspPrepassEnabled,
  subagentStructuredOutputEnabled,
} from "./feature-flag.js";
import {
  formatBackgroundStructuredReport,
  validateAndFreezeSubagentOutputSchema,
} from "./subagent-structured-output.js";
import {
  resolveSubagentAcceptancePolicy,
  type SubagentAcceptanceRecordV2,
  type SubagentAcceptanceSpec,
} from "./subagent-acceptance-core.js";
import {
  evaluateSubagentAcceptanceGate,
  type SubagentAcceptanceHostShellDependencies,
  type SubagentAcceptanceReviewerRunner,
} from "./subagent-acceptance-gate.js";
import {
  BackgroundSubagentCoordinatorV2,
  type BackgroundSubagentChildOutcomeV2,
  type PreparedBackgroundSubagentRunV2,
} from "./background-subagent-coordinator-v2.js";
import type { SubagentReadToolName } from "./capability-profile.js";
import type { SubagentRuntimeChild } from "./child-agent-runtime.js";
import type { SubagentTaskRequest, SubagentTaskResult } from "./contracts.js";
import { cloneSubagentContextMessages, createFreshSubagentContext } from "./forked-context.js";
import {
  parseSubagentManagementRequestV2,
  type SubagentManagementRequestV2,
} from "./management-v2.js";
import type { RunSubagentChildInput, SubagentChildRunnerPolicy } from "./subagent-child-runner.js";
import type { SubagentManagementResultV2 } from "./subagent-control-v2.js";
import type { SubagentRuntimeTransform } from "./subagent-runtime-authority.js";
import { transcriptStatus, type SubagentTranscriptFactory } from "./subagent-supervisor-core.js";
import type { SubagentWorktreeManager } from "./subagent-worktree-manager.js";
import {
  createContactSupervisorTool,
  type SubagentEscalationRegistryV2,
} from "./subagent-escalation-v2.js";

const DEFAULT_BACKGROUND_SHUTDOWN_GRACE_MS = 3_500;
const MAX_MANAGEMENT_CAS_ATTEMPTS = 6;

function isRevisionConflictError(error: unknown): boolean {
  if (!(error instanceof Error)) return false;
  return (
    error.message === "Background subagent ownership or revision changed." ||
    error.message === "Background subagent revision changed before persistence."
  );
}

export interface BackgroundSubagentNeedsAttentionHooksV2 {
  readonly markNeedsAttention: (activity: string) => Promise<void>;
  readonly resumeFromNeedsAttention: () => Promise<void>;
  readonly pauseDeadline: () => void;
  readonly resumeDeadline: () => void;
  readonly withoutInferenceLease: <T>(operation: () => Promise<T>) => Promise<T>;
}

export interface BackgroundSubagentExecutionContextV2 {
  readonly runtime: ResolvedModelRuntime;
  readonly thinkingLevel: ThinkingLevel;
  readonly workspaceRoot: string;
  readonly permission: WorkspacePermission;
  readonly inheritedCeiling: readonly SubagentReadToolName[];
  readonly request: SubagentTaskRequest;
  readonly compactionEngine?: CompactionEngine;
  readonly compactionModelOverrides?: CompactionModelOverrides;
  readonly transformRuntime?: SubagentRuntimeTransform;
  readonly policy?: SubagentChildRunnerPolicy;
  readonly consumeNetworkOperation?: RunSubagentChildInput["consumeNetworkOperation"];
  readonly prepareOutboundApproval?: RunSubagentChildInput["prepareOutboundApproval"];
  readonly prepareWorkspaceWriteApproval?: RunSubagentChildInput["prepareWorkspaceWriteApproval"];
  readonly prepareMcpMutationApproval?: RunSubagentChildInput["prepareMcpMutationApproval"];
  readonly prepareShellApproval?: RunSubagentChildInput["prepareShellApproval"];
  /** Called once runtime deadline & lease-yield hooks are ready for mid-run `needs_attention` approvals. */
  readonly bindNeedsAttentionHooks?: (hooks: BackgroundSubagentNeedsAttentionHooksV2) => void;
  /** True when this run owns an isolated worktree registered in `worktreeManager`. */
  readonly hasAllocatedWorktree?: boolean;
  /** Host shell dependencies for `acceptance.mode === "verified"` / `gate`. */
  readonly acceptanceHostShell?: SubagentAcceptanceHostShellDependencies;
  /** Optional per-run override for independent acceptance `reviewer` dispatch. */
  readonly runAcceptanceReviewer?: SubagentAcceptanceReviewerRunner;
  /** Approved custom Markdown agent instructions & verified digest (Slice C1). */
  readonly customAgent?: {
    readonly name: string;
    readonly promptBody: string;
    readonly digest: string;
  };
  /** Validated refinement overlay for depth-1 non-Bot runs (Slice C2). */
  readonly agentRefinement?: RunSubagentChildInput["agentRefinement"];
  /** HMAC-nonced XML-fenced per-agent MEMORY.md prompt block (Slice C2). */
  readonly agentMemoryPrompt?: RunSubagentChildInput["agentMemoryPrompt"];
  /** Bounded `agent_memory` tool factory for write-authorized custom agents with `memory.enabled: true` (Slice C2). */
  readonly createAgentMemoryTool?: RunSubagentChildInput["createAgentMemoryTool"];
  /** Narrow-only write-tool subset declared by an approved custom agent. */
  readonly customAgentAllowedWriteTools?: readonly ("write_file" | "edit_file")[];
  /** Optional strict response-model ID verification configuration (Slice C3). */
  readonly responseModelVerification?: RunSubagentChildInput["responseModelVerification"];
  /** User setting override for deterministic workspace LSP pre-pass (default true; env flag stays authoritative). */
  readonly lspPrepassEnabled?: boolean;
  /** Optional opt-in second-model watchdog controller factory for this background run (Slice B4; never set for Bots). */
  readonly createWatchdogController?: (params: {
    readonly runId: string;
    readonly childId: string;
    readonly generationId: string;
    readonly role: string;
    readonly label: string;
    readonly task: string;
    readonly workspaceRoot: string;
    readonly childRuntime: ResolvedModelRuntime;
    readonly childThinkingLevel: ThinkingLevel;
    readonly depth: number;
  }) => import("./watchdog/subagent-watchdog-runner.js").SubagentWatchdogController;
  /**
   * Present only when adopting an already-running foreground child via `detach`.
   * Reuses the live child execution instead of starting a new `runChild` invocation.
   */
  readonly detachedRunner?: {
    readonly waitForResult: (signal: AbortSignal) => Promise<SubagentTaskResult>;
    readonly steer?: (instruction: string) => void;
    readonly cancel: (reason?: Error) => void;
    readonly worktreeOwnerRunId?: string;
  };
}

export interface BackgroundSubagentLaunchInputV2 {
  readonly prepared: PreparedBackgroundSubagentRunV2;
  readonly execution: BackgroundSubagentExecutionContextV2;
}

export interface BackgroundSubagentRuntimeDependenciesV2 {
  readonly store: {
    readonly selection: "v1" | "v2";
    readonly background?: BackgroundSubagentStoreV2;
  };
  readonly runChild: (input: RunSubagentChildInput) => Promise<SubagentTaskResult>;
  /** Independent fresh read-only `reviewer` runner for `reviewRequired: true` acceptance gates. */
  readonly runAcceptanceReviewer?: SubagentAcceptanceReviewerRunner;
  /** Persists digest-only `SubagentAcceptanceRecordV2` entries into the V2 run store. */
  readonly recordAcceptance?: (record: SubagentAcceptanceRecordV2) => void | Promise<void>;
  readonly createTranscript?: SubagentTranscriptFactory;
  readonly worktreeManager?: SubagentWorktreeManager;
  /**
   * Opt-in escalation registry enabling `contact_supervisor` on background runs
   * for eligible desktop & `aiden serve` workspace chats. Never wired for Bots.
   */
  readonly escalationRegistry?: SubagentEscalationRegistryV2;
  /** Posts an immediate waking notice to the parent chat for background `need_decision`. */
  readonly onPostEscalationNotice?: (notice: {
    readonly chatId: string;
    readonly runId: string;
    readonly escalationId: string;
    readonly title: string;
    readonly summary: string;
    readonly detail: string;
    readonly outside: boolean;
  }) => void | Promise<void>;
  readonly abortChatChildren?: (chatId: string) => void;
  readonly abortWorkspaceChildren?: (workspaceId: string) => void;
  readonly isEnabled?: () => boolean;
  readonly now?: () => number;
  readonly onTerminal?: (run: BackgroundSubagentRunV2) => void | Promise<void>;
  readonly onNeedsAttention?: (run: BackgroundSubagentRunV2) => void | Promise<void>;
  readonly onSnapshot?: (snapshot: SubagentRunSnapshotV2) => void;
  readonly onStoppedByCaller?: (
    scope: { readonly chatId: string; readonly workspaceId: string },
    runId: string,
  ) => void | Promise<void>;
  readonly retryBackgroundRun?: (input: {
    readonly scope: { readonly chatId: string; readonly workspaceId: string };
    readonly prior: BackgroundSubagentRunV2;
  }) => Promise<{
    readonly sourceSnapshot: SubagentRunSnapshotV2;
    readonly snapshot: SubagentRunSnapshotV2;
  }>;
  readonly resumeBackgroundRun?: (input: {
    readonly scope: { readonly chatId: string; readonly workspaceId: string };
    readonly prior: BackgroundSubagentRunV2;
    readonly instruction: string;
  }) => Promise<{
    readonly sourceSnapshot: SubagentRunSnapshotV2;
    readonly snapshot: SubagentRunSnapshotV2;
  }>;
}

interface BackgroundLiveChildHandle {
  readonly runId: string;
  readonly prepared: Readonly<PreparedBackgroundSubagentRunV2>;
  readonly execution: BackgroundSubagentExecutionContextV2;
  liveChild?: SubagentRuntimeChild;
  stopped: boolean;
  stopReason?: Error;
}

function outcomeFromTaskResult(result: SubagentTaskResult): BackgroundSubagentChildOutcomeV2 {
  const outcome =
    result.status === "completed" ||
    result.status === "failed" ||
    result.status === "timed_out" ||
    result.status === "interrupted"
      ? result.status
      : "failed";
  const defaultActivity =
    outcome === "completed"
      ? "Background work completed."
      : outcome === "timed_out"
        ? "Background work timed out."
        : outcome === "interrupted"
          ? "Background work interrupted."
          : "Background work failed.";
  let report: string | undefined = result.summary || undefined;
  let reportTruncated = result.summaryTruncated === true;
  if (
    outcome === "completed" &&
    result.structuredOutputStatus === "valid" &&
    result.structuredOutput !== undefined
  ) {
    const formatted = formatBackgroundStructuredReport(
      result.summary,
      result.structuredOutput,
      MAX_BACKGROUND_TERMINAL_REPORT_CHARS_V2,
    );
    report = formatted.report;
    reportTruncated = formatted.reportTruncated || reportTruncated;
  }
  return {
    outcome,
    ...(report ? { report } : {}),
    ...(reportTruncated ? { reportTruncated: true } : {}),
    activity: outcome === "completed" ? defaultActivity : (result.warning ?? defaultActivity),
    ...(result.structuredOutputStatus === undefined
      ? {}
      : { structuredOutputStatus: result.structuredOutputStatus }),
    ...(result.acceptanceStatus === undefined ? {} : { acceptanceStatus: result.acceptanceStatus }),
    ...(result.watchdogStatus === undefined ? {} : { watchdogStatus: result.watchdogStatus }),
    ...(result.usage === undefined ? {} : { usage: result.usage }),
  };
}

/**
 * Pure, Electron-free background subagent runtime core shared by Electron main
 * and the headless `aiden serve` daemon.
 */
export function createBackgroundSubagentRuntimeV2(
  dependencies: BackgroundSubagentRuntimeDependenciesV2,
) {
  const isEnabled = dependencies.isEnabled ?? (() => subagentBackgroundEnabled());
  const now = dependencies.now ?? Date.now;
  const terminalListeners = new Set<(run: BackgroundSubagentRunV2) => void | Promise<void>>();
  const attentionListeners = new Set<(run: BackgroundSubagentRunV2) => void | Promise<void>>();
  const snapshotListeners = new Set<(snapshot: SubagentRunSnapshotV2) => void>();
  if (dependencies.onTerminal) terminalListeners.add(dependencies.onTerminal);
  if (dependencies.onNeedsAttention) attentionListeners.add(dependencies.onNeedsAttention);
  if (dependencies.onSnapshot) snapshotListeners.add(dependencies.onSnapshot);

  const pendingExecution = new Map<string, BackgroundSubagentExecutionContextV2>();
  const activeAuthorities = new Map<string, SubagentAuthorityV2>();
  const handles = new Map<string, BackgroundLiveChildHandle>();
  const outputSchemasByRunId = new Map<
    string,
    {
      readonly chatId: string;
      readonly workspaceId: string;
      readonly schema: Readonly<Record<string, unknown>>;
      readonly digest: string;
    }
  >();
  const MAX_RETAINED_OUTPUT_SCHEMAS = 128;
  const rememberOutputSchema = (
    runId: string,
    entry: {
      readonly chatId: string;
      readonly workspaceId: string;
      readonly schema: Readonly<Record<string, unknown>>;
      readonly digest: string;
    },
  ) => {
    outputSchemasByRunId.delete(runId);
    outputSchemasByRunId.set(runId, entry);
    if (outputSchemasByRunId.size > MAX_RETAINED_OUTPUT_SCHEMAS) {
      const oldest = outputSchemasByRunId.keys().next().value;
      if (oldest !== undefined) outputSchemasByRunId.delete(oldest);
    }
  };
  const acceptanceSpecsByRunId = new Map<
    string,
    {
      readonly chatId: string;
      readonly workspaceId: string;
      readonly spec?: SubagentAcceptanceSpec;
      readonly policyDigest: string;
    }
  >();
  const rememberAcceptanceSpec = (
    runId: string,
    entry: {
      readonly chatId: string;
      readonly workspaceId: string;
      readonly spec?: SubagentAcceptanceSpec;
      readonly policyDigest: string;
    },
  ) => {
    acceptanceSpecsByRunId.delete(runId);
    acceptanceSpecsByRunId.set(runId, entry);
    if (acceptanceSpecsByRunId.size > MAX_RETAINED_OUTPUT_SCHEMAS) {
      const oldest = acceptanceSpecsByRunId.keys().next().value;
      if (oldest !== undefined) acceptanceSpecsByRunId.delete(oldest);
    }
  };

  const backgroundStore =
    dependencies.store.selection === "v2" ? dependencies.store.background : undefined;

  const lifecycle = backgroundStore
    ? new BackgroundSubagentLifecycleV2(backgroundStore, {}, now)
    : undefined;

  const coordinator = lifecycle
    ? new BackgroundSubagentCoordinatorV2<BackgroundLiveChildHandle>(lifecycle, {
        createChild(prepared) {
          const runId = prepared.snapshot.runId;
          const execution = pendingExecution.get(runId);
          if (!execution) {
            throw new Error("Background subagent execution context is unavailable.");
          }
          pendingExecution.delete(runId);
          activeAuthorities.set(runId, prepared.authority);
          const handle: BackgroundLiveChildHandle = {
            runId,
            prepared,
            execution,
            stopped: false,
          };
          handles.set(runId, handle);
          return handle;
        },
        async startChild(handle, { task, signal, safeBoundary }) {
          const { authority, snapshot } = handle.prepared;
          const { execution } = handle;
          let recorder;
          try {
            recorder = dependencies.createTranscript?.({
              runId: snapshot.runId,
              chatId: authority.chatId,
              task,
            });
          } catch {
            recorder = undefined;
          }
          let deadlineControl: { pause(): void; resume(): void } | undefined;
          execution.bindNeedsAttentionHooks?.({
            markNeedsAttention: async (activity) => {
              if (!coordinator) return;
              await coordinator.markNeedsAttention(handle.runId, activity);
            },
            resumeFromNeedsAttention: async () => {
              if (!coordinator) return;
              await coordinator.resumeFromNeedsAttention(handle.runId);
            },
            pauseDeadline: () => {
              deadlineControl?.pause();
            },
            resumeDeadline: () => {
              deadlineControl?.resume();
            },
            withoutInferenceLease: async <T>(operation: () => Promise<T>): Promise<T> => {
              if (handle.liveChild?.withoutInferenceLease) {
                return handle.liveChild.withoutInferenceLease(operation);
              }
              return operation();
            },
          });
          const worktreeRunId = execution.detachedRunner?.worktreeOwnerRunId ?? handle.runId;
          const acceptancePolicy = resolveSubagentAcceptancePolicy({
            role: snapshot.role,
            execution: "background",
            capabilities: authority.capabilities,
            spec: execution.request.acceptance,
            enabled: subagentAcceptanceGatesEnabled(),
          });
          const acceptanceRunner =
            execution.runAcceptanceReviewer ?? dependencies.runAcceptanceReviewer;
          const watchdogController =
            authority.depth === 1 && execution.createWatchdogController
              ? execution.createWatchdogController({
                  runId: handle.runId,
                  childId: snapshot.childId,
                  generationId: authority.generationId,
                  role: snapshot.role,
                  label: snapshot.label,
                  task,
                  workspaceRoot: execution.workspaceRoot,
                  childRuntime: execution.runtime,
                  childThinkingLevel: execution.thinkingLevel,
                  depth: authority.depth,
                })
              : undefined;
          const shouldRunAcceptance =
            ((acceptancePolicy.mode !== "none" || acceptancePolicy.reviewRequired) &&
              (acceptancePolicy.explicit ||
                Boolean(execution.acceptanceHostShell || acceptanceRunner))) ||
            Boolean(watchdogController?.boundaryRunner);
          try {
            const rawResult = execution.detachedRunner
              ? await execution.detachedRunner.waitForResult(signal)
              : await dependencies.runChild({
                  authority: {
                    generationId: authority.generationId,
                    chatId: authority.chatId,
                    workspaceId: authority.workspaceId,
                  },
                  execution: "background",
                  runId: snapshot.runId,
                  childId: snapshot.childId,
                  groupId: snapshot.groupId,
                  runtime: execution.runtime,
                  transformRuntime: execution.transformRuntime,
                  thinkingLevel: execution.thinkingLevel,
                  compactionEngine: execution.compactionEngine,
                  compactionModelOverrides: execution.compactionModelOverrides,
                  workspaceRoot: execution.workspaceRoot,
                  permission: execution.permission,
                  inheritedCeiling: execution.inheritedCeiling,
                  v2Authority: authority,
                  currentV2Authority: () => activeAuthorities.get(handle.runId),
                  consumeNetworkOperation: execution.consumeNetworkOperation,
                  prepareOutboundApproval: execution.prepareOutboundApproval,
                  prepareWorkspaceWriteApproval: execution.prepareWorkspaceWriteApproval,
                  prepareMcpMutationApproval: execution.prepareMcpMutationApproval,
                  prepareShellApproval: execution.prepareShellApproval,
                  acceptanceAttestationRequired:
                    shouldRunAcceptance &&
                    (acceptancePolicy.mode === "attested" || acceptancePolicy.mode === "checked"),
                  context: (() => {
                    const fresh = createFreshSubagentContext({
                      chatId: authority.chatId,
                      generationId: authority.generationId,
                    });
                    return {
                      mode: fresh.mode,
                      revisionHash: fresh.revisionHash,
                      messages: cloneSubagentContextMessages(fresh, execution.runtime),
                    };
                  })(),
                  request: {
                    ...execution.request,
                    task,
                  },
                  signal,
                  transcript: recorder,
                  ...(execution.customAgent
                    ? {
                        customAgent: {
                          name: execution.customAgent.name,
                          promptBody: execution.customAgent.promptBody,
                        },
                      }
                    : {}),
                  ...(execution.agentRefinement
                    ? { agentRefinement: execution.agentRefinement }
                    : {}),
                  ...(execution.agentMemoryPrompt
                    ? { agentMemoryPrompt: execution.agentMemoryPrompt }
                    : {}),
                  ...(execution.createAgentMemoryTool
                    ? { createAgentMemoryTool: execution.createAgentMemoryTool }
                    : {}),
                  ...(execution.customAgentAllowedWriteTools
                    ? { customAgentAllowedWriteTools: execution.customAgentAllowedWriteTools }
                    : {}),
                  ...(execution.responseModelVerification
                    ? { responseModelVerification: execution.responseModelVerification }
                    : {}),
                  ...(execution.lspPrepassEnabled !== undefined
                    ? { lspPrepassEnabled: execution.lspPrepassEnabled }
                    : {}),
                  ...(watchdogController?.childHook
                    ? { watchdog: watchdogController.childHook }
                    : {}),
                  telemetry: {
                    starting: () => {},
                    running: () => {},
                    turnStarted: () => {},
                    toolStarted: () => {},
                    textDelta: () => {},
                    textReconciled: () => {},
                    usage: () => {},
                    watchdogStatus: (status) => {
                      void coordinator
                        ?.recordVerificationProgress(handle.runId, {
                          watchdogStatus: status,
                        })
                        .catch(() => undefined);
                    },
                  },
                  policy: {
                    deadlineMs: authority.budgets.deadlineMs,
                    maxTurns: authority.budgets.maxTurns,
                    maxToolCalls: authority.budgets.maxToolCalls,
                    maxOutputChars: authority.budgets.maxOutputChars,
                    ...execution.policy,
                  },
                  onChildCreated: (child) => {
                    handle.liveChild = child;
                    if (handle.stopped || signal.aborted) {
                      child.cancel(
                        handle.stopReason ??
                          (signal.reason instanceof Error
                            ? signal.reason
                            : new Error("Background subagent stopped.")),
                      );
                    }
                  },
                  onDeadlineControl: (control) => {
                    deadlineControl = control;
                  },
                  ...(dependencies.escalationRegistry
                    ? {
                        contactSupervisor: (hooks) =>
                          createContactSupervisorTool({
                            registry: dependencies.escalationRegistry!,
                            runId: handle.runId,
                            chatId: authority.chatId,
                            workspaceId: authority.workspaceId,
                            role: snapshot.role,
                            label: snapshot.label,
                            execution: "background",
                            untrustedOutsideContext:
                              authority.capabilities.web || authority.capabilities.mcp.length > 0,
                            isReportingTurn: hooks.isReportingTurn,
                            onProgressActivity: async (activity) => {
                              await coordinator?.updateActivity(handle.runId, activity);
                            },
                            markNeedsAttention: async (activity) => {
                              if (!coordinator) return;
                              await coordinator.markNeedsAttention(handle.runId, activity);
                            },
                            resumeFromNeedsAttention: async () => {
                              if (!coordinator) return;
                              await coordinator.resumeFromNeedsAttention(handle.runId);
                            },
                            pauseDeadline: hooks.pauseDeadline,
                            resumeDeadline: hooks.resumeDeadline,
                            withoutInferenceLease: hooks.withoutInferenceLease,
                            onPostParentNotice: dependencies.onPostEscalationNotice,
                          }),
                      }
                    : {}),
                  onSafeBoundary: safeBoundary,
                });
            if (recorder) {
              await recorder.finish(transcriptStatus(rawResult.status)).catch(() => undefined);
            }
            let result = rawResult;
            if (shouldRunAcceptance) {
              const preFinalizeWorktree =
                execution.hasAllocatedWorktree && dependencies.worktreeManager
                  ? await dependencies.worktreeManager
                      .readWorktreeDiff({
                        runId: worktreeRunId,
                        chatId: authority.chatId,
                        workspaceId: authority.workspaceId,
                      })
                      .then((diff) => diff?.summary)
                      .catch(() => undefined)
                  : undefined;
              const liveAcceptanceHostShell = execution.acceptanceHostShell
                ? {
                    ...execution.acceptanceHostShell,
                    currentAuthority: (id: string) =>
                      activeAuthorities.has(id)
                        ? (execution.acceptanceHostShell?.currentAuthority(id) ??
                          activeAuthorities.get(id))
                        : undefined,
                  }
                : undefined;
              const gated = await evaluateSubagentAcceptanceGate({
                policy: acceptancePolicy,
                authority,
                childId: snapshot.childId,
                childLabel: snapshot.label,
                originalTask: task,
                childResult: rawResult,
                workspaceRoot: execution.workspaceRoot,
                runtime: execution.runtime,
                thinkingLevel: execution.thinkingLevel,
                worktreeSummary: preFinalizeWorktree,
                lspBlockerCount: rawResult.lspBlockerCount,
                lspBlockers: rawResult.lspBlockers,
                signal,
                hostShell: liveAcceptanceHostShell,
                runReviewer: acceptanceRunner,
                runWatchdogBoundary: watchdogController?.boundaryRunner,
                ...(execution.lspPrepassEnabled !== undefined
                  ? {
                      isLspPrepassEnabled: () =>
                        execution.lspPrepassEnabled !== false && subagentLspPrepassEnabled(),
                    }
                  : {}),
                onMilestone: async (milestone) => {
                  await coordinator?.recordVerificationProgress(handle.runId, {
                    milestone,
                    activity: "Verifying acceptance checks.",
                  });
                },
                onAcceptanceStatus: async (status) => {
                  if (status === "pending" || status === "pending_review") {
                    await coordinator?.recordVerificationProgress(handle.runId, {
                      acceptanceStatus: status,
                      activity:
                        status === "pending_review"
                          ? "Waiting for independent review."
                          : "Verifying acceptance checks.",
                    });
                  }
                },
                onWatchdogStatus: async (status) => {
                  await coordinator?.recordVerificationProgress(handle.runId, {
                    watchdogStatus: status,
                  });
                },
                recordAcceptance: dependencies.recordAcceptance,
                now,
              });
              result = gated.result;
            }
            const worktreeSummary =
              execution.hasAllocatedWorktree && dependencies.worktreeManager
                ? await dependencies.worktreeManager
                    .finalizeWorktree(worktreeRunId)
                    .catch(() => undefined)
                : undefined;
            return {
              ...outcomeFromTaskResult(result),
              ...(worktreeSummary ? { worktreeSummary } : {}),
            };
          } catch {
            if (recorder) {
              await recorder.finish(signal.aborted ? "cancelled" : "failed").catch(() => undefined);
            }
            const worktreeSummary =
              execution.hasAllocatedWorktree && dependencies.worktreeManager
                ? await dependencies.worktreeManager
                    .finalizeWorktree(worktreeRunId)
                    .catch(() => undefined)
                : undefined;
            return {
              outcome: signal.aborted ? "interrupted" : "failed",
              activity: signal.aborted ? "Background work interrupted." : "Background work failed.",
              ...(worktreeSummary ? { worktreeSummary } : {}),
            };
          } finally {
            dependencies.escalationRegistry?.cancelRun(handle.runId);
            activeAuthorities.delete(handle.runId);
            handles.delete(handle.runId);
          }
        },
        deliverSteer(handle, instruction) {
          if (handle.stopped) return;
          if (handle.execution.detachedRunner?.steer) {
            handle.execution.detachedRunner.steer(instruction);
            return;
          }
          handle.liveChild?.steer?.(instruction);
        },
        stopChild(handle, reason) {
          dependencies.escalationRegistry?.cancelRun(handle.runId, reason.message);
          activeAuthorities.delete(handle.runId);
          handle.stopped = true;
          handle.stopReason = reason;
          if (handle.execution.detachedRunner) {
            handle.execution.detachedRunner.cancel(reason);
            return;
          }
          handle.liveChild?.cancel(reason);
        },
        onTerminal(run) {
          for (const listener of [...terminalListeners]) {
            try {
              void Promise.resolve(listener(structuredClone(run))).catch(() => undefined);
            } catch {
              // Observers cannot affect lifecycle settlement.
            }
          }
        },
        onNeedsAttention(run) {
          for (const listener of [...attentionListeners]) {
            try {
              void Promise.resolve(listener(structuredClone(run))).catch(() => undefined);
            } catch {
              // Observers cannot affect lifecycle settlement.
            }
          }
        },
        onSnapshot(snapshot) {
          for (const listener of [...snapshotListeners]) {
            try {
              listener(structuredClone(snapshot));
            } catch {
              // Observers cannot affect lifecycle settlement.
            }
          }
        },
      })
    : undefined;

  function requireAvailable(): {
    store: BackgroundSubagentStoreV2;
    lifecycle: BackgroundSubagentLifecycleV2;
    coordinator: BackgroundSubagentCoordinatorV2<BackgroundLiveChildHandle>;
  } {
    if (!backgroundStore || !lifecycle || !coordinator || !isEnabled()) {
      throw new Error("Background subagent runtime is unavailable.");
    }
    return { store: backgroundStore, lifecycle, coordinator };
  }

  return {
    get activeCount(): number {
      return coordinator?.activeCount ?? 0;
    },

    isAvailable(): boolean {
      return Boolean(backgroundStore && lifecycle && coordinator && isEnabled());
    },

    onTerminal(listener: (run: BackgroundSubagentRunV2) => void | Promise<void>): () => void {
      terminalListeners.add(listener);
      return () => {
        terminalListeners.delete(listener);
      };
    },

    onNeedsAttention(listener: (run: BackgroundSubagentRunV2) => void | Promise<void>): () => void {
      attentionListeners.add(listener);
      return () => {
        attentionListeners.delete(listener);
      };
    },

    onSnapshot(listener: (snapshot: SubagentRunSnapshotV2) => void): () => void {
      snapshotListeners.add(listener);
      return () => {
        snapshotListeners.delete(listener);
      };
    },

    async launch(input: BackgroundSubagentLaunchInputV2): Promise<{
      accepted: true;
      runId: string;
      revision: number;
      state: "queued";
    }> {
      const runtime = requireAvailable();
      const runId = input.prepared.snapshot.runId;
      if (pendingExecution.has(runId)) {
        throw new Error("Background subagent is already active.");
      }
      let prepared = input.prepared;
      let execution = input.execution;
      if (input.execution.request.outputSchema !== undefined) {
        if (!subagentStructuredOutputEnabled()) {
          throw new Error("Subagent structured output (outputSchema) is unavailable.");
        }
        const validated = validateAndFreezeSubagentOutputSchema(
          input.execution.request.outputSchema,
        );
        if (
          prepared.outputSchemaDigest !== undefined &&
          prepared.outputSchemaDigest !== validated.digest
        ) {
          throw new Error(
            "Prepared background subagent outputSchemaDigest does not match outputSchema.",
          );
        }
        prepared = { ...prepared, outputSchemaDigest: validated.digest };
        execution = {
          ...execution,
          request: {
            ...execution.request,
            outputSchema: validated.schema,
          },
        };
        rememberOutputSchema(runId, {
          chatId: prepared.authority.chatId,
          workspaceId: prepared.authority.workspaceId,
          schema: validated.schema,
          digest: validated.digest,
        });
      } else if (prepared.outputSchemaDigest !== undefined) {
        throw new Error(
          "Prepared background subagent declared outputSchemaDigest without outputSchema.",
        );
      }
      if (input.execution.request.acceptance !== undefined && !subagentAcceptanceGatesEnabled()) {
        throw new Error("Subagent acceptance gates are unavailable.");
      }
      const resolvedAcceptance = resolveSubagentAcceptancePolicy({
        role: prepared.snapshot.role,
        execution: "background",
        capabilities: prepared.authority.capabilities,
        spec: input.execution.request.acceptance,
        enabled: subagentAcceptanceGatesEnabled(),
      });
      const hasAcceptanceEnforcement =
        (resolvedAcceptance.mode !== "none" || resolvedAcceptance.reviewRequired) &&
        (resolvedAcceptance.explicit ||
          Boolean(
            execution.acceptanceHostShell ||
            execution.runAcceptanceReviewer ||
            dependencies.runAcceptanceReviewer,
          ));
      if (hasAcceptanceEnforcement) {
        if (
          prepared.acceptancePolicyDigest !== undefined &&
          prepared.acceptancePolicyDigest !== resolvedAcceptance.policyDigest
        ) {
          throw new Error(
            "Prepared background subagent acceptancePolicyDigest does not match acceptance policy.",
          );
        }
        prepared = { ...prepared, acceptancePolicyDigest: resolvedAcceptance.policyDigest };
        rememberAcceptanceSpec(runId, {
          chatId: prepared.authority.chatId,
          workspaceId: prepared.authority.workspaceId,
          ...(input.execution.request.acceptance === undefined
            ? {}
            : { spec: input.execution.request.acceptance }),
          policyDigest: resolvedAcceptance.policyDigest,
        });
      }
      if (execution.customAgent !== undefined) {
        if (
          (prepared.customAgentName !== undefined &&
            prepared.customAgentName !== execution.customAgent.name) ||
          (prepared.customAgentDigest !== undefined &&
            prepared.customAgentDigest !== execution.customAgent.digest)
        ) {
          throw new Error(
            "Prepared background subagent customAgent metadata does not match verified custom agent.",
          );
        }
        prepared = {
          ...prepared,
          customAgentName: execution.customAgent.name,
          customAgentDigest: execution.customAgent.digest,
          snapshot: {
            ...prepared.snapshot,
            agentName: execution.customAgent.name,
          },
        };
      } else if (
        prepared.customAgentName !== undefined ||
        prepared.customAgentDigest !== undefined
      ) {
        throw new Error(
          "Prepared background subagent declared customAgent metadata without verified custom agent.",
        );
      }
      pendingExecution.set(runId, execution);
      try {
        return await runtime.coordinator.launch(prepared);
      } catch (error) {
        outputSchemasByRunId.delete(runId);
        acceptanceSpecsByRunId.delete(runId);
        if (
          input.execution.hasAllocatedWorktree &&
          dependencies.worktreeManager &&
          !runtime.coordinator.activeRun(runId)
        ) {
          await dependencies.worktreeManager.rollbackPreLaunch(runId).catch(() => undefined);
        }
        throw error;
      } finally {
        pendingExecution.delete(runId);
      }
    },

    getOutputSchemaForRun(
      runId: string,
      scope: { readonly chatId: string; readonly workspaceId: string },
    ): Readonly<Record<string, unknown>> | undefined {
      if (
        !isSafeSubagentIdentifier(runId) ||
        !isSafeSubagentIdentifier(scope.chatId) ||
        !isSafeSubagentIdentifier(scope.workspaceId)
      ) {
        return undefined;
      }
      const entry = outputSchemasByRunId.get(runId);
      if (!entry || entry.chatId !== scope.chatId || entry.workspaceId !== scope.workspaceId) {
        return undefined;
      }
      return entry.schema;
    },

    getAcceptanceSpecForRun(
      runId: string,
      scope: { readonly chatId: string; readonly workspaceId: string },
    ): { readonly spec?: SubagentAcceptanceSpec; readonly policyDigest: string } | undefined {
      if (
        !isSafeSubagentIdentifier(runId) ||
        !isSafeSubagentIdentifier(scope.chatId) ||
        !isSafeSubagentIdentifier(scope.workspaceId)
      ) {
        return undefined;
      }
      const entry = acceptanceSpecsByRunId.get(runId);
      if (!entry || entry.chatId !== scope.chatId || entry.workspaceId !== scope.workspaceId) {
        return undefined;
      }
      return {
        ...(entry.spec === undefined ? {} : { spec: entry.spec }),
        policyDigest: entry.policyDigest,
      };
    },

    async hasRun(runId: string): Promise<boolean> {
      if (!backgroundStore || !isSafeSubagentIdentifier(runId)) return false;
      if (coordinator?.activeRun(runId)) return true;
      return (await backgroundStore.get(runId)) !== null;
    },

    async getRun(runId: string): Promise<BackgroundSubagentRunV2 | null> {
      if (!backgroundStore || !isSafeSubagentIdentifier(runId)) return null;
      return backgroundStore.get(runId);
    },

    async listAllRuns(): Promise<BackgroundSubagentRunV2[]> {
      if (!backgroundStore) return [];
      return backgroundStore.list();
    },

    async listRunsForChat(chatId: string): Promise<BackgroundSubagentRunV2[]> {
      if (!backgroundStore || !isSafeSubagentIdentifier(chatId)) return [];
      return (await backgroundStore.list()).filter((run) => run.snapshot.chatId === chatId);
    },

    trackedRun(runId: string):
      | {
          chatId: string;
          workspaceId: string;
          generationId: string;
          terminal: boolean;
          execution: "background";
        }
      | undefined {
      const active = coordinator?.activeRun(runId);
      if (!active) return undefined;
      return {
        chatId: active.snapshot.chatId,
        workspaceId: active.snapshot.workspaceId,
        generationId: active.snapshot.generationId,
        terminal: isSubagentRunStateTerminal(active.snapshot.state),
        execution: "background",
      };
    },

    listActiveRuns(): BackgroundSubagentRunV2[] {
      if (!coordinator) return [];
      return coordinator.listActiveRuns();
    },

    hasActiveRunsForChat(chatId: string): boolean {
      if (!isSafeSubagentIdentifier(chatId)) return false;
      for (const authority of activeAuthorities.values()) {
        if (authority.chatId === chatId) return true;
      }
      if (!coordinator) return false;
      return coordinator
        .listActiveRuns()
        .some(
          (run) =>
            run.snapshot.chatId === chatId && !isSubagentRunStateTerminal(run.snapshot.state),
        );
    },

    listActiveChatIds(): string[] {
      const ids = new Set<string>();
      for (const authority of activeAuthorities.values()) {
        if (isSafeSubagentIdentifier(authority.chatId)) ids.add(authority.chatId);
      }
      if (coordinator) {
        for (const run of coordinator.listActiveRuns()) {
          if (!isSubagentRunStateTerminal(run.snapshot.state)) {
            ids.add(run.snapshot.chatId);
          }
        }
      }
      return [...ids];
    },

    async listSnapshotsForChat(scope: {
      chatId: string;
      workspaceId: string;
    }): Promise<SubagentRunSnapshotV2[]> {
      if (
        !backgroundStore ||
        !isSafeSubagentIdentifier(scope.chatId) ||
        !isSafeSubagentIdentifier(scope.workspaceId)
      ) {
        return [];
      }
      const runs = await backgroundStore.list();
      return runs
        .filter(
          (run) =>
            run.snapshot.chatId === scope.chatId && run.snapshot.workspaceId === scope.workspaceId,
        )
        .map((run) => structuredClone(run.snapshot));
    },

    /**
     * Reload-resilient chat-scoped management for background runs.
     * Ownership is verified strictly against main-resolved `(chatId, workspaceId)`
     * and the private durable `authorityRevision` (never renderer-supplied).
     * Bounded CAS retries absorb benign concurrent state/revision bumps
     * (e.g., `queued -> starting -> running`) while re-verifying ownership
     * against the authoritative durable record on every attempt.
     */
    async manageForChat(
      scope: { chatId: string; workspaceId: string },
      value: SubagentManagementRequestV2 | unknown,
    ): Promise<SubagentManagementResultV2> {
      const runtime = requireAvailable();
      const request = parseSubagentManagementRequestV2(value);
      if (!isSafeSubagentIdentifier(scope.chatId) || !isSafeSubagentIdentifier(scope.workspaceId)) {
        throw new Error("Invalid background subagent scope.");
      }
      if (request.action === "detach") {
        throw new Error("Only active foreground subagent runs can be detached.");
      }
      if (request.action === "resume_workflow") {
        throw new Error(
          "Workflow resume must be executed through the workflow resume coordinator.",
        );
      }
      if (request.action === "retry") {
        if (!dependencies.retryBackgroundRun) {
          throw new Error("Background subagent retry is unavailable.");
        }
        const existing = await runtime.store.get(request.runId);
        if (
          !existing ||
          existing.manifest.authority.chatId !== scope.chatId ||
          existing.manifest.authority.workspaceId !== scope.workspaceId
        ) {
          throw new Error("Subagent control authority does not match.");
        }
        if (!isSubagentRunStateTerminal(existing.snapshot.state)) {
          throw new Error("Only terminal background subagent runs can be retried.");
        }
        const retried = await dependencies.retryBackgroundRun({
          scope,
          prior: structuredClone(existing),
        });
        return {
          version: 2,
          action: "retry",
          sourceSnapshot: retried.sourceSnapshot,
          snapshot: retried.snapshot,
        };
      }
      if (request.action === "resume") {
        if (!dependencies.resumeBackgroundRun) {
          throw new Error("Background subagent resume is unavailable.");
        }
        const existing = await runtime.store.get(request.runId);
        if (
          !existing ||
          existing.manifest.authority.chatId !== scope.chatId ||
          existing.manifest.authority.workspaceId !== scope.workspaceId
        ) {
          throw new Error("Subagent control authority does not match.");
        }
        if (!isSubagentRunStateTerminal(existing.snapshot.state)) {
          throw new Error("Only terminal background subagent runs can be resumed.");
        }
        const resumed = await dependencies.resumeBackgroundRun({
          scope,
          prior: structuredClone(existing),
          instruction: request.instruction,
        });
        return {
          version: 2,
          action: "resume",
          sourceSnapshot: resumed.sourceSnapshot,
          snapshot: resumed.snapshot,
        };
      }
      if (request.action === "discard_worktree") {
        if (!dependencies.worktreeManager) {
          throw new Error("Subagent worktree management is unavailable.");
        }
        const existing = await runtime.store.get(request.runId);
        if (
          !existing ||
          existing.manifest.authority.chatId !== scope.chatId ||
          existing.manifest.authority.workspaceId !== scope.workspaceId
        ) {
          throw new Error("Subagent control authority does not match.");
        }
        if (!isSubagentRunStateTerminal(existing.snapshot.state)) {
          throw new Error("Cannot discard the worktree of an active subagent run.");
        }
        let worktreeOwnerRunId = request.runId;
        let record = await dependencies.worktreeManager.getRecord(worktreeOwnerRunId);
        const existingDisposition = existing.snapshot.worktreeSummary?.disposition;
        if (
          !record &&
          existing.worktreeOwnerRunId &&
          isSafeSubagentIdentifier(existing.worktreeOwnerRunId) &&
          (existingDisposition === "retained_dirty" || existingDisposition === "retained_commits")
        ) {
          const detachedRecord = await dependencies.worktreeManager.getRecord(
            existing.worktreeOwnerRunId,
          );
          if (
            detachedRecord &&
            detachedRecord.chatId === scope.chatId &&
            detachedRecord.workspaceId === scope.workspaceId &&
            detachedRecord.managedWorktree.branch === existing.snapshot.worktreeSummary?.branch
          ) {
            record = detachedRecord;
            worktreeOwnerRunId = existing.worktreeOwnerRunId;
          }
        }
        if (!record || record.chatId !== scope.chatId || record.workspaceId !== scope.workspaceId) {
          throw new Error("No managed worktree is owned by this subagent run.");
        }
        const discardedSummary = await dependencies.worktreeManager.discardWorktree({
          runId: worktreeOwnerRunId,
          chatId: scope.chatId,
          workspaceId: scope.workspaceId,
          confirmed: request.confirmed,
        });
        for (let attempt = 0; attempt < MAX_MANAGEMENT_CAS_ATTEMPTS; attempt += 1) {
          const latest = await runtime.store.get(request.runId);
          if (
            !latest ||
            latest.manifest.authority.chatId !== scope.chatId ||
            latest.manifest.authority.workspaceId !== scope.workspaceId
          ) {
            throw new Error("Subagent control authority does not match.");
          }
          try {
            const updated = await runtime.lifecycle.markWorktreeDiscarded(
              {
                version: 2 as const,
                action: "status" as const,
                runId: latest.snapshot.runId,
                chatId: latest.manifest.authority.chatId,
                workspaceId: latest.manifest.authority.workspaceId,
                authorityRevision: latest.manifest.authority.authorityRevision,
                expectedRevision: latest.snapshot.revision,
              },
              discardedSummary,
            );
            for (const listener of [...snapshotListeners]) {
              try {
                listener(structuredClone(updated.snapshot));
              } catch {
                // Observers cannot affect lifecycle settlement.
              }
            }
            return {
              version: 2,
              action: "discard_worktree",
              snapshot: updated.snapshot,
              worktreeSummary: discardedSummary,
            };
          } catch (error) {
            if (isRevisionConflictError(error) && attempt + 1 < MAX_MANAGEMENT_CAS_ATTEMPTS) {
              continue;
            }
            throw error;
          }
        }
        throw new Error("Background subagent revision changed before persistence.");
      }
      for (let attempt = 0; attempt < MAX_MANAGEMENT_CAS_ATTEMPTS; attempt += 1) {
        const existing = await runtime.store.get(request.runId);
        if (
          !existing ||
          existing.manifest.authority.chatId !== scope.chatId ||
          existing.manifest.authority.workspaceId !== scope.workspaceId
        ) {
          throw new Error("Subagent control authority does not match.");
        }
        const wasActive = !isSubagentRunStateTerminal(existing.snapshot.state);
        if (request.action === "steer" && wasActive && dependencies.escalationRegistry) {
          const answered = dependencies.escalationRegistry.answerByParentSteer({
            chatId: scope.chatId,
            workspaceId: scope.workspaceId,
            runId: existing.snapshot.runId,
            instruction: request.instruction,
          });
          if (answered.resolved) {
            return { version: 2, action: "steer", snapshot: existing.snapshot };
          }
        }
        const proof = {
          version: 2 as const,
          action: request.action,
          runId: existing.snapshot.runId,
          chatId: existing.manifest.authority.chatId,
          workspaceId: existing.manifest.authority.workspaceId,
          authorityRevision: existing.manifest.authority.authorityRevision,
          expectedRevision: existing.snapshot.revision,
          ...(request.action === "wait" ? { timeoutMs: request.timeoutMs } : {}),
          ...(request.action === "steer" ? { instruction: request.instruction } : {}),
        };
        try {
          const updated = await runtime.coordinator.manage(proof);
          switch (request.action) {
            case "status":
              return { version: 2, action: "status", snapshot: updated.snapshot };
            case "wait":
              return {
                version: 2,
                action: "wait",
                snapshot: updated.snapshot,
                timedOut: !isSubagentRunStateTerminal(updated.snapshot.state),
              };
            case "stop": {
              const changed = wasActive && updated.snapshot.state === "stopped";
              if (changed) {
                await Promise.resolve(dependencies.onStoppedByCaller?.(scope, request.runId)).catch(
                  () => undefined,
                );
              }
              return {
                version: 2,
                action: "stop",
                snapshot: updated.snapshot,
                changed,
              };
            }
            case "steer":
              return { version: 2, action: "steer", snapshot: updated.snapshot };
          }
        } catch (error) {
          if (isRevisionConflictError(error) && attempt + 1 < MAX_MANAGEMENT_CAS_ATTEMPTS) {
            continue;
          }
          throw error;
        }
      }
      throw new Error("Background subagent revision changed before persistence.");
    },

    async stopForChat(
      scope: { chatId: string; workspaceId: string },
      runId: string,
    ): Promise<Extract<SubagentManagementResultV2, { action: "stop" }> | undefined> {
      if (
        !backgroundStore ||
        !coordinator ||
        !isEnabled() ||
        !isSafeSubagentIdentifier(runId) ||
        !isSafeSubagentIdentifier(scope.chatId) ||
        !isSafeSubagentIdentifier(scope.workspaceId)
      ) {
        return undefined;
      }
      const existing = await backgroundStore.get(runId);
      if (
        !existing ||
        existing.manifest.authority.chatId !== scope.chatId ||
        existing.manifest.authority.workspaceId !== scope.workspaceId
      ) {
        return undefined;
      }
      const result = await this.manageForChat(scope, {
        version: 2,
        action: "stop",
        runId,
      });
      if (result.action !== "stop") {
        throw new Error("Subagent stop returned an unexpected result.");
      }
      return result;
    },

    async markNeedsAttention(runId: string, activity: string): Promise<BackgroundSubagentRunV2> {
      const runtime = requireAvailable();
      return runtime.coordinator.markNeedsAttention(runId, activity);
    },

    async resumeFromNeedsAttention(
      runId: string,
      activity = "Running in the background.",
    ): Promise<BackgroundSubagentRunV2> {
      const runtime = requireAvailable();
      return runtime.coordinator.resumeFromNeedsAttention(runId, activity);
    },

    async markNoticeDelivered(
      runId: string,
      scope: { chatId: string; workspaceId: string },
    ): Promise<{ run: BackgroundSubagentRunV2; changed: boolean }> {
      const runtime = requireAvailable();
      for (let attempt = 0; attempt < MAX_MANAGEMENT_CAS_ATTEMPTS; attempt += 1) {
        const existing = await runtime.store.get(runId);
        if (
          !existing ||
          existing.manifest.authority.chatId !== scope.chatId ||
          existing.manifest.authority.workspaceId !== scope.workspaceId
        ) {
          throw new Error("Subagent control authority does not match.");
        }
        try {
          return await runtime.lifecycle.markNoticeDelivered({
            version: 2,
            action: "status",
            runId: existing.snapshot.runId,
            chatId: existing.manifest.authority.chatId,
            workspaceId: existing.manifest.authority.workspaceId,
            authorityRevision: existing.manifest.authority.authorityRevision,
            expectedRevision: existing.snapshot.revision,
          });
        } catch (error) {
          if (isRevisionConflictError(error) && attempt + 1 < MAX_MANAGEMENT_CAS_ATTEMPTS) {
            continue;
          }
          throw error;
        }
      }
      throw new Error("Background subagent revision changed before persistence.");
    },

    async discardWorktree(input: {
      readonly runId: string;
      readonly chatId: string;
      readonly workspaceId: string;
      readonly confirmed: boolean;
      readonly signal?: AbortSignal;
    }) {
      if (!dependencies.worktreeManager) {
        throw new Error("Subagent worktree management is unavailable.");
      }
      return dependencies.worktreeManager.discardWorktree(input);
    },

    async readWorktreeDiff(
      scope: {
        readonly chatId: string;
        readonly workspaceId: string;
      },
      runId: string,
    ) {
      if (!dependencies.worktreeManager) {
        throw new Error("Subagent worktree management is unavailable.");
      }
      if (
        !isSafeSubagentIdentifier(runId) ||
        !isSafeSubagentIdentifier(scope.chatId) ||
        !isSafeSubagentIdentifier(scope.workspaceId)
      ) {
        throw new Error("Invalid subagent worktree diff scope.");
      }
      let targetRunId = runId;
      const direct = await dependencies.worktreeManager.getRecord(targetRunId);
      if (!direct && backgroundStore) {
        const bg = await backgroundStore.get(runId);
        const bgDisposition = bg?.snapshot.worktreeSummary?.disposition;
        if (
          bg &&
          bg.manifest.authority.chatId === scope.chatId &&
          bg.manifest.authority.workspaceId === scope.workspaceId &&
          bg.worktreeOwnerRunId &&
          isSafeSubagentIdentifier(bg.worktreeOwnerRunId) &&
          bgDisposition !== undefined &&
          bgDisposition !== "discarded" &&
          bgDisposition !== "cleaned"
        ) {
          const detachedRecord = await dependencies.worktreeManager.getRecord(
            bg.worktreeOwnerRunId,
          );
          if (
            detachedRecord &&
            detachedRecord.chatId === scope.chatId &&
            detachedRecord.workspaceId === scope.workspaceId &&
            detachedRecord.managedWorktree.branch === bg.snapshot.worktreeSummary?.branch
          ) {
            targetRunId = bg.worktreeOwnerRunId;
          }
        }
      }
      return dependencies.worktreeManager.readWorktreeDiff({
        runId: targetRunId,
        chatId: scope.chatId,
        workspaceId: scope.workspaceId,
      });
    },

    async reconcileStartup(): Promise<number> {
      const reconciled = coordinator ? await coordinator.reconcileStartup() : 0;
      await dependencies.worktreeManager?.reconcileStartup().catch(() => undefined);
      return reconciled;
    },

    async chatDeleted(chatId: string): Promise<number> {
      if (!isSafeSubagentIdentifier(chatId)) return 0;
      dependencies.escalationRegistry?.cancelChat(chatId);
      for (const [runId, entry] of outputSchemasByRunId) {
        if (entry.chatId === chatId) outputSchemasByRunId.delete(runId);
      }
      for (const [runId, entry] of acceptanceSpecsByRunId) {
        if (entry.chatId === chatId) acceptanceSpecsByRunId.delete(runId);
      }
      for (const [runId, authority] of activeAuthorities) {
        if (authority.chatId === chatId) activeAuthorities.delete(runId);
      }
      const count = coordinator ? await coordinator.chatDeleted(chatId) : 0;
      dependencies.abortChatChildren?.(chatId);
      if (dependencies.worktreeManager) {
        await dependencies.worktreeManager.tombstoneChatWorktrees(chatId);
      }
      return count;
    },

    async workspaceRevoked(workspaceId: string): Promise<number> {
      if (!isSafeSubagentIdentifier(workspaceId)) return 0;
      dependencies.escalationRegistry?.cancelWorkspace(workspaceId);
      for (const [runId, entry] of outputSchemasByRunId) {
        if (entry.workspaceId === workspaceId) outputSchemasByRunId.delete(runId);
      }
      for (const [runId, entry] of acceptanceSpecsByRunId) {
        if (entry.workspaceId === workspaceId) acceptanceSpecsByRunId.delete(runId);
      }
      for (const [runId, authority] of activeAuthorities) {
        if (authority.workspaceId === workspaceId) activeAuthorities.delete(runId);
      }
      const count = coordinator ? await coordinator.workspaceRevoked(workspaceId) : 0;
      dependencies.abortWorkspaceChildren?.(workspaceId);
      return count;
    },

    abortAll(): void {
      dependencies.escalationRegistry?.cancelAll();
      outputSchemasByRunId.clear();
      acceptanceSpecsByRunId.clear();
      activeAuthorities.clear();
      const reason = new Error("Background subagent runtime is shutting down.");
      for (const handle of handles.values()) {
        handle.stopped = true;
        handle.stopReason = reason;
        try {
          handle.liveChild?.cancel(reason);
        } catch {
          // Best-effort synchronous abort during teardown.
        }
      }
    },

    async shutdown(graceMs = DEFAULT_BACKGROUND_SHUTDOWN_GRACE_MS): Promise<boolean> {
      this.abortAll();
      if (!coordinator) return true;
      const boundedGraceMs =
        Number.isFinite(graceMs) && graceMs >= 0
          ? Math.floor(graceMs)
          : DEFAULT_BACKGROUND_SHUTDOWN_GRACE_MS;
      const startedAt = Date.now();
      const drain = (async (): Promise<boolean> => {
        await coordinator.shutdown();
        const remainingMs = Math.max(0, boundedGraceMs - (Date.now() - startedAt));
        return coordinator.waitForIdle(remainingMs);
      })();
      if (boundedGraceMs === 0) {
        void drain.catch(() => undefined);
        return false;
      }
      let timer: ReturnType<typeof setTimeout> | undefined;
      try {
        return await Promise.race([
          drain,
          new Promise<boolean>((resolve) => {
            timer = setTimeout(() => resolve(false), boundedGraceMs);
          }),
        ]);
      } finally {
        if (timer) clearTimeout(timer);
      }
    },
  };
}

export type BackgroundSubagentRuntimeV2 = ReturnType<typeof createBackgroundSubagentRuntimeV2>;

/**
 * Single-flight lazy initialization and one-time startup reconciliation gate.
 * Marks startup reconciliation complete only after `reconcileStartup()` succeeds,
 * so a transient failure retries on the next caller rather than silently skipping
 * persisted run/worktree recovery for the rest of the process.
 */
export function createBackgroundSubagentReadinessGate(deps: {
  installControls: () => void;
  initializeStore: () => Promise<void>;
  reconcileStartup: () => Promise<unknown>;
}) {
  let startupReconciled = false;
  let readyPromise: Promise<void> | undefined;
  return {
    noteStartupReconciled(): void {
      startupReconciled = true;
    },
    async ensureReady(): Promise<void> {
      deps.installControls();
      if (!readyPromise) {
        readyPromise = (async () => {
          await deps.initializeStore();
          if (!startupReconciled) {
            await deps.reconcileStartup();
            startupReconciled = true;
          }
        })().catch((error) => {
          readyPromise = undefined;
          throw error;
        });
      }
      await readyPromise;
    },
  };
}
