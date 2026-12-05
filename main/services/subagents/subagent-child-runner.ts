import type {
  CompactionEngine,
  CompactionModelOverrides,
} from "../../../renderer/shared/compaction.js";
import { MAX_SUBAGENT_ESCALATION_PAUSE_TOTAL_MS } from "../../../renderer/shared/subagent-escalations.js";
import type { AssistantMessage, Tool } from "@earendil-works/pi-ai";
import type {
  AgentEvent,
  AgentMessage,
  AgentOptions,
  AgentTool,
  BeforeToolCallContext,
  BeforeToolCallResult,
  ThinkingLevel,
} from "@earendil-works/pi-agent-core";
import { performance } from "node:perf_hooks";
import {
  terminalAssistantText,
  terminalGenerationError,
  terminalGenerationLengthError,
  terminalGenerationWasAborted,
} from "../generation-runtime.js";
import type { ResolvedModelRuntime } from "../model-runtime-core.js";
import type { SubagentRuntimeTransform } from "./subagent-runtime-authority.js";
import { reportedTokens } from "../usage-accounting.js";
import { piRuntimePrivateFailure } from "../pi-runtime-failure.js";
import type { WorkspacePermission } from "../types.js";
import {
  MAX_SUBAGENT_SUMMARY_CHARS,
  parseSubagentToolRequest,
  type SubagentTaskRequest,
  type SubagentTaskResult,
} from "./contracts.js";
import { subagentRoleSystemPrompt, subagentTaskPrompt } from "./role-catalog.js";
import {
  subagentRuntimeRegistry,
  type SubagentRuntimeAuthority,
  type SubagentRuntimeChild,
} from "./child-agent-runtime.js";
import { SUBAGENT_READ_TOOL_NAMES, type SubagentReadToolName } from "./capability-profile.js";
import {
  captureLiveSubagentContext,
  type SubagentContextCapture,
  type SubagentContextMode,
} from "./forked-context.js";
import { buildCachedForkFramePrompt, buildCachedForkTools } from "./forked-context-cached.js";
import type { SideCallPrefix } from "../side-call-prefix.js";
import { normalizeSubagentModelText } from "./model-text.js";
import { sanitizePartialFindingsForParent } from "./subagent-work-text-filter.js";
import type { SubagentTranscriptRecorder } from "./subagent-transcript-recorder.js";
import type { SubagentAuthorityV2 } from "./authority-v2.js";
import { createSubagentTool } from "./subagent-tool.js";
import type { SubagentModelToolOptions } from "./subagent-model-selection.js";
import type { SubagentSupervisor } from "./subagent-supervisor.js";
import {
  projectRequestableSubagentMcpInventoryV2,
  projectRequestableSubagentMcpMutationInventoryV2,
} from "./request-capabilities-v2.js";
import type { SubagentOutboundToolBindingV2 } from "./outbound-approval-v2.js";
import type { SubagentOutboundApprovalGateV2 } from "./outbound-approval-v2.js";
import {
  subagentWorkspaceWriteTargetPath,
  type SubagentWorkspaceWriteApprovalGateV2,
  type SubagentWorkspaceWriteToolBindingV2,
} from "./subagent-workspace-write.js";
import type {
  SubagentMcpMutationBindingV2,
  SubagentMcpMutationGateV2,
} from "./subagent-mcp-mutation.js";
import type { SubagentShellGateV2, SubagentShellToolBindingV2 } from "./subagent-shell.js";
import {
  subagentAgentMemoryEnabled,
  subagentLspPrepassEnabled,
  subagentRefinementsEnabled,
  subagentResponseModelVerifyEnabled,
  subagentStructuredOutputEnabled,
} from "./feature-flag.js";
import { AGENT_MEMORY_TOOL_NAME } from "./agent-memory-tool.js";
import {
  accumulateSubagentRunUsage,
  type SubagentRunUsageSummaryV2,
  type SubagentWatchdogStatus,
} from "../../../renderer/shared/subagent-runs.js";
import {
  SubagentModelVerificationError,
  verifySubagentResponseModel,
} from "./subagent-model-verification.js";
import {
  canonicalLspRelativePath,
  LSP_PREPASS_TIMEOUT_MS,
  MAX_LSP_FILES,
} from "./watchdog/lsp-prepass-core.js";
import {
  runWorkspaceLspPrepass,
  snapshotWorkspaceLspBaselineFile,
  type LspBaselineSnapshot,
} from "./watchdog/lsp-prepass-io.js";
import type { SubagentWatchdogToolEventSummary } from "./watchdog/subagent-watchdog-core.js";
import type { SubagentChildWatchdogHook } from "./watchdog/subagent-watchdog-runner.js";
import {
  createSubagentStructuredOutputCollector,
  createSubagentSubmitResultTool,
  SUBMIT_RESULT_TOOL_NAME,
  type SubagentStructuredOutputCollector,
} from "./subagent-structured-output.js";

import {
  SUBAGENT_PARTIAL_WORK_NOTE,
  SUBAGENT_TIME_LIMIT_WARNING,
  type SubagentTimeLimit,
  DEFAULT_SUBAGENT_CHILD_DEADLINE_MS,
  DEFAULT_SUBAGENT_CANCELLATION_GRACE_MS,
  MAX_SUBAGENT_CHILD_TURNS,
  MAX_SUBAGENT_CHILD_TOOL_CALLS,
  MAX_SUBAGENT_CHILD_EVENTS,
  MAX_SUBAGENT_CHILD_OUTPUT_CHARS,
  MAX_SUBAGENT_CHILD_PROTOCOL_CHARS,
} from "./subagent-child-policy.js";
export * from "./subagent-child-policy.js";
const SAFE_CHILD_PROVIDER_FAILURE = "The model provider returned an error.";
const CHILD_TURN_LIMIT_WARNING = "The child reached its turn limit.";
const CHILD_REPORT_INSTRUCTION =
  "Your remaining allowance is for one text-only final report. No tools or further actions are available. Report only what the settled history supports: partial findings, checks actually run and their observed results, remaining checks and blockers. Work is incomplete and unverified; do not claim task acceptance or that interrupted/unknown effects succeeded. Keep the report concise.";

export interface SubagentChildRunnerPolicy {
  deadlineMs?: number;
  /**
   * Which named limit the deadline enforces. Only a Bot reply's 60 minutes is
   * a real limit, so only "bot" saves a last turn for a report before it.
   * The chat limit is a 24-hour safety net. Defaults to "chat".
   */
  timeLimit?: SubagentTimeLimit;
  cancellationGraceMs?: number;
  maxTurns?: number;
  /** Cumulative share of the remaining parent budget, including the last report. */
  maxTokens?: number;
  maxToolCalls?: number;
  maxEvents?: number;
  maxOutputChars?: number;
  maxProtocolChars?: number;
}

export interface SubagentChildRunnerDependencies {
  createChild?: (input: {
    authority: SubagentRuntimeAuthority;
    execution?: "foreground" | "background";
    runId?: string;
    groupId: string;
    childId?: string;
    runtime: ResolvedModelRuntime;
    transformRuntime?: SubagentRuntimeTransform;
    thinkingLevel: ThinkingLevel;
    compactionEngine?: CompactionEngine;
    compactionModelOverrides?: CompactionModelOverrides;
    systemPrompt: string;
    tools: AgentTool[];
    initialMessages: AgentMessage[];
    cachedForkPrefix?: SideCallPrefix;
    beforeToolCall?: (
      context: BeforeToolCallContext,
      signal?: AbortSignal,
    ) => Promise<BeforeToolCallResult | undefined>;
    prepareNextTurnWithContext?: AgentOptions["prepareNextTurnWithContext"];
    finishTurn?: AgentOptions["finishTurn"];
    onStarting?: () => void;
  }) => SubagentRuntimeChild;
  buildTools?: (input: {
    workspaceRoot: string;
    permission: WorkspacePermission;
    role: string;
    inheritedCeiling: readonly SubagentReadToolName[];
    authority?: SubagentAuthorityV2;
    currentAuthority?: () => SubagentAuthorityV2 | undefined;
    consumeNetworkOperation?: (authority: SubagentAuthorityV2) => boolean;
    allowedWriteTools?: readonly ("write_file" | "edit_file")[];
    contactSupervisorTool?: AgentTool;
    signal?: AbortSignal;
  }) => Promise<AgentTool[] | SubagentChildToolAssembly>;
  recordUsage?: (message: AssistantMessage, runtime: ResolvedModelRuntime) => Promise<void>;
  runLspPrepass?: typeof runWorkspaceLspPrepass;
}

export interface SubagentChildToolAssembly {
  tools: AgentTool[];
  outboundApprovalBindings: SubagentOutboundToolBindingV2[];
  workspaceWriteApprovalBindings: SubagentWorkspaceWriteToolBindingV2[];
  mcpMutationApprovalBindings: SubagentMcpMutationBindingV2[];
  shellApprovalBindings: SubagentShellToolBindingV2[];
}

export interface RunSubagentChildInput {
  compactionEngine?: CompactionEngine;
  compactionModelOverrides?: CompactionModelOverrides;
  authority: SubagentRuntimeAuthority;
  execution?: "foreground" | "background";
  runId?: string;
  childId?: string;
  groupId: string;
  runtime: ResolvedModelRuntime;
  transformRuntime?: SubagentRuntimeTransform;
  thinkingLevel: ThinkingLevel;
  workspaceRoot: string;
  permission: WorkspacePermission;
  inheritedCeiling: readonly SubagentReadToolName[];
  /** Exact private V2 ceiling; absent only on the V1 rollback path. */
  v2Authority?: SubagentAuthorityV2;
  currentV2Authority?: () => SubagentAuthorityV2 | undefined;
  consumeNetworkOperation?: (authority: SubagentAuthorityV2) => boolean;
  prepareOutboundApproval?: (
    bindings: readonly SubagentOutboundToolBindingV2[],
  ) => SubagentOutboundApprovalGateV2;
  prepareWorkspaceWriteApproval?: (
    bindings: readonly SubagentWorkspaceWriteToolBindingV2[],
    runSignal?: AbortSignal,
  ) => SubagentWorkspaceWriteApprovalGateV2;
  prepareMcpMutationApproval?: (
    bindings: readonly SubagentMcpMutationBindingV2[],
    runSignal?: AbortSignal,
  ) => SubagentMcpMutationGateV2;
  prepareShellApproval?: (
    bindings: readonly SubagentShellToolBindingV2[],
    runSignal?: AbortSignal,
  ) => SubagentShellGateV2;
  /** Main-owned depth-2 execution seam. Absent for V1, depth-2, rollback, or denied authority. */
  executeNested?: (
    params: unknown,
    signal?: AbortSignal,
    forkContext?: SubagentContextCapture,
  ) => Promise<string>;
  /** Requestable models and efforts advertised on the nested subagent tool. */
  nestedModelOptions?: SubagentModelToolOptions;
  /** Private context binding and a transcript allocated only for this child. */
  context: {
    mode: SubagentContextMode;
    revisionHash: string;
    messages: AgentMessage[];
    /** Present only for cache-preserving `"full"` fork runs (Slice C4). */
    cachedFork?: {
      readonly prefix: SideCallPrefix;
      readonly parentToolDeclarations: readonly Tool[];
    };
  };
  request: SubagentTaskRequest;
  /** Instructs the child to append an explicit `ACCEPTANCE:` attestation line. */
  acceptanceAttestationRequired?: boolean;
  /** Approved custom Markdown agent instructions wrapped inside Aiden's security envelope. */
  customAgent?: {
    readonly name: string;
    readonly promptBody: string;
  };
  /** Validated refinement overlay injected inside `<aiden_agent_refinement>` (Slice C2). */
  agentRefinement?: {
    readonly agentName: string;
    readonly text: string;
  };
  /** HMAC-nonced, XML-escaped per-agent MEMORY.md prompt block (Slice C2). */
  agentMemoryPrompt?: string;
  /**
   * Opt-in factory for the Slice C2 bounded `agent_memory` tool. Mounted ONLY for
   * depth-1 non-Bot write-authorized custom agents with `memory.enabled: true`.
   */
  createAgentMemoryTool?: (hooks: {
    readonly isReportingTurn: () => boolean;
    readonly assertCurrent: () => Promise<void>;
  }) => AgentTool;
  /** Narrow-only write-tool subset declared by an approved custom agent. */
  customAgentAllowedWriteTools?: readonly ("write_file" | "edit_file")[];
  /** Strict provider response-model ID verification policy (Slice C3). */
  responseModelVerification?: {
    readonly enabled: boolean;
    readonly aliases?: Readonly<Record<string, readonly string[]>>;
  };
  /** User setting override for deterministic workspace LSP pre-pass (default true; env flag stays authoritative). */
  lspPrepassEnabled?: boolean;
  /** Optional opt-in second-model watchdog hook for mid-run checks (Slice B4; never passed for Bots/depth-2). */
  watchdog?: SubagentChildWatchdogHook;
  signal?: AbortSignal;
  /**
   * Saves this helper's conversation for the chat. The supervisor creates it
   * and writes the final state once the child settles; the runner only feeds
   * it events.
   */
  transcript?: SubagentTranscriptRecorder;
  /** Reports a bounded cancellation/teardown deadline miss without runtime context. */
  onCleanupFailure?: () => void;
  /** Live child handle hook used by control-plane steering. */
  onChildCreated?: (child: SubagentRuntimeChild) => void;
  /** Called between model turns / tool executions so queued background steering can be delivered. */
  onSafeBoundary?: () => Promise<void> | void;
  /** Exposes pausable child deadline control for `needs_attention` waits (D3/D5). */
  onDeadlineControl?: (control: { pause(): void; resume(): void }) => void;
  /**
   * Opt-in factory for the Slice A4 `contact_supervisor` child tool. Mounted
   * ONLY for eligible depth-1 workspace chats (never Bots, unattended turns,
   * goal-round helpers, or depth-2 nested children).
   */
  contactSupervisor?: (hooks: {
    readonly isReportingTurn: () => boolean;
    readonly pauseDeadline: () => void;
    readonly resumeDeadline: () => void;
    readonly withoutInferenceLease: <T>(operation: () => Promise<T>) => Promise<T>;
  }) => AgentTool | undefined;
  now?: () => number;
  policy?: SubagentChildRunnerPolicy;
  dependencies?: SubagentChildRunnerDependencies;
  telemetry?: {
    starting(): void;
    running(): void;
    turnStarted(): void;
    toolStarted(toolName: string): void;
    textDelta(delta: string): void;
    /** Exact terminal text not already observed through text deltas. */
    textReconciled(additionalChars: number): void;
    /** Hidden thinking/tool-call protocol charged to the shared tree ceiling. */
    protocolDelta?(additionalChars: number): void;
    protocolReconciled?(additionalChars: number): void;
    usage(message: AssistantMessage): void;
    watchdogStatus?(status: SubagentWatchdogStatus): void;
  };
}

/**
 * A stopped helper's partial findings for the parent: the same cross-line
 * credential filter as settled partial work, then the summary size cap.
 */
export function projectSubagentPartialFindings(
  reports: readonly string[],
): Pick<SubagentTaskResult, "summary" | "summaryTruncated"> {
  return projectSubagentCompletedSummary(sanitizePartialFindingsForParent(reports));
}

export function projectSubagentCompletedSummary(
  text: string,
): Pick<SubagentTaskResult, "summary" | "summaryTruncated"> {
  text = normalizeSubagentModelText(text);
  if (text.length <= MAX_SUBAGENT_SUMMARY_CHARS) return { summary: text };
  const marker = "\n\n… [middle of child summary truncated] …\n\n";
  const available = MAX_SUBAGENT_SUMMARY_CHARS - marker.length;
  const head = Math.min(2_000, Math.floor(available / 2));
  let headEnd = head;
  if (headEnd > 0 && /[\uD800-\uDBFF]/u.test(text[headEnd - 1]!)) headEnd -= 1;
  let tailStart = text.length - (available - head);
  if (tailStart < text.length && /[\uDC00-\uDFFF]/u.test(text[tailStart]!)) tailStart += 1;
  return {
    summary: `${text.slice(0, headEnd)}${marker}${text.slice(tailStart)}`,
    summaryTruncated: true,
  };
}

function safeFailure(
  request: SubagentTaskRequest,
  warning = "This helper couldn't finish.",
): SubagentTaskResult {
  return {
    role: request.role,
    label: request.label,
    status: "failed",
    summary: "",
    warning,
  };
}

function assistantProtocolChars(message: AssistantMessage): number {
  let total = 0;
  for (const block of message.content) {
    if (block.type === "text") total += block.text.length;
    else if (block.type === "thinking") total += block.thinking.length;
    else {
      total += block.id.length + block.name.length;
      try {
        total += JSON.stringify(block.arguments).length;
      } catch {
        return Number.MAX_SAFE_INTEGER;
      }
    }
    if (!Number.isSafeInteger(total)) return Number.MAX_SAFE_INTEGER;
  }
  return total;
}

function assistantHiddenProtocolChars(message: AssistantMessage): number {
  let total = 0;
  for (const block of message.content) {
    if (block.type === "text") continue;
    if (block.type === "thinking") total += block.thinking.length;
    else {
      total += block.id.length + block.name.length;
      try {
        total += JSON.stringify(block.arguments).length;
      } catch {
        return Number.MAX_SAFE_INTEGER;
      }
    }
    if (!Number.isSafeInteger(total)) return Number.MAX_SAFE_INTEGER;
  }
  return total;
}

function throwIfParentAborted(signal: AbortSignal | undefined): void {
  if (!signal?.aborted) return;
  throw signal.reason instanceof Error ? signal.reason : new Error("Parent generation cancelled.");
}

/** Files a stopped helper lists for the parent, after which "and N more" is shown. */
const MAX_PARTIAL_CHANGED_FILES_LISTED = 20;
/** Distinct changed paths tracked per helper; later paths only count. */
const MAX_PARTIAL_CHANGED_FILES_TRACKED = 1_000;
const RAN_COMMANDS_NOTE = "It also ran commands, which may have changed other files.";
const CHANGED_FILES_MAY_BE_INCOMPLETE_NOTE =
  "The helper had not finished stopping, so this list may be incomplete.";

/**
 * The parent-facing notes about a stopped helper's side effects: the files it
 * changed through approved writes, and whether it ran shell commands.
 */
export function subagentPartialWorkNotes(
  changedFiles: readonly string[],
  untrackedChangedFiles: number,
  ranCommands: boolean,
  options: { mayBeIncomplete?: boolean } = {},
): string[] {
  const notes: string[] = [];
  if (changedFiles.length > 0) {
    const listed = changedFiles.slice(0, MAX_PARTIAL_CHANGED_FILES_LISTED);
    const more = changedFiles.length - listed.length + untrackedChangedFiles;
    // One path per line: a name can itself contain ", " or " and ".
    notes.push(
      [
        "Files it changed:",
        ...listed.map((path) => `- ${path}`),
        ...(more > 0 ? [`- and ${more} more`] : []),
        ...(options.mayBeIncomplete ? [CHANGED_FILES_MAY_BE_INCOMPLETE_NOTE] : []),
      ].join("\n"),
    );
  }
  if (ranCommands) notes.push(RAN_COMMANDS_NOTE);
  return notes;
}

const TOKEN_REPORT_WARNING = "The helper reserved its remaining token allowance for this report.";

function timedOutResult(
  request: SubagentTaskRequest,
  timeLimit: SubagentTimeLimit,
): SubagentTaskResult {
  return {
    role: request.role,
    label: request.label,
    status: "timed_out",
    // A deadline can split a credential or path at any character. Never
    // promote accumulated stream fragments into renderer-visible terminal
    // state when the child did not complete. Settled partial work is added
    // separately, through the parent-facing partial-findings filter.
    summary: "",
    warning: SUBAGENT_TIME_LIMIT_WARNING[timeLimit],
  };
}

async function boundedDrain(promise: Promise<unknown>, graceMs: number): Promise<boolean> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  try {
    return await Promise.race([
      promise.then(
        () => true,
        () => true,
      ),
      new Promise<boolean>((resolve) => {
        timer = setTimeout(() => resolve(false), graceMs);
      }),
    ]);
  } finally {
    clearTimeout(timer);
  }
}

function reportCleanupFailure(input: RunSubagentChildInput): void {
  try {
    input.onCleanupFailure?.();
  } catch {
    // Aggregate health evidence cannot affect cancellation settlement.
  }
}

function assistantMessage(event: AgentEvent): AssistantMessage | null {
  if (
    (event.type === "message_end" || event.type === "turn_end") &&
    event.message.role === "assistant"
  ) {
    return event.message as AssistantMessage;
  }
  return null;
}

export async function runSubagentChild(input: RunSubagentChildInput): Promise<SubagentTaskResult> {
  throwIfParentAborted(input.signal);
  const now = input.now ?? (() => performance.now());
  const startedAt = now();
  const policy = {
    deadlineMs: input.policy?.deadlineMs ?? DEFAULT_SUBAGENT_CHILD_DEADLINE_MS,
    timeLimit: input.policy?.timeLimit ?? "chat",
    cancellationGraceMs:
      input.policy?.cancellationGraceMs ?? DEFAULT_SUBAGENT_CANCELLATION_GRACE_MS,
    maxTurns: input.policy?.maxTurns ?? MAX_SUBAGENT_CHILD_TURNS,
    maxToolCalls: input.policy?.maxToolCalls ?? MAX_SUBAGENT_CHILD_TOOL_CALLS,
    maxEvents: input.policy?.maxEvents ?? MAX_SUBAGENT_CHILD_EVENTS,
    maxOutputChars: input.policy?.maxOutputChars ?? MAX_SUBAGENT_CHILD_OUTPUT_CHARS,
    maxProtocolChars: input.policy?.maxProtocolChars ?? MAX_SUBAGENT_CHILD_PROTOCOL_CHARS,
  };
  if (
    !Number.isFinite(policy.deadlineMs) ||
    policy.deadlineMs <= 0 ||
    (policy.timeLimit !== "chat" && policy.timeLimit !== "bot") ||
    !Number.isFinite(policy.cancellationGraceMs) ||
    policy.cancellationGraceMs < 0 ||
    policy.cancellationGraceMs > 30_000 ||
    !Number.isInteger(policy.maxTurns) ||
    policy.maxTurns <= 0 ||
    !Number.isInteger(policy.maxToolCalls) ||
    policy.maxToolCalls <= 0 ||
    !Number.isInteger(policy.maxEvents) ||
    policy.maxEvents <= 0 ||
    !Number.isInteger(policy.maxOutputChars) ||
    policy.maxOutputChars <= 0 ||
    !Number.isInteger(policy.maxProtocolChars) ||
    policy.maxProtocolChars <= 0
  ) {
    throw new Error("Invalid subagent child resource policy.");
  }
  if (!Number.isFinite(startedAt)) {
    throw new Error("Invalid subagent child clock.");
  }
  let deadlineAt = startedAt + policy.deadlineMs;
  if (!Number.isFinite(deadlineAt)) {
    throw new Error("Invalid subagent child deadline.");
  }

  const buildTools = input.dependencies?.buildTools;
  if (!buildTools) throw new Error("Subagent child tool construction is unavailable.");
  let deadlineTimer: ReturnType<typeof setTimeout> | undefined;
  const constructionCancellation = new AbortController();
  const constructionSignal = input.signal
    ? AbortSignal.any([input.signal, constructionCancellation.signal])
    : constructionCancellation.signal;
  let removeParentAbort = () => {};
  let unsubscribe = () => {};
  let workspaceWriteApproval: SubagentWorkspaceWriteApprovalGateV2 | undefined;
  let mcpMutationApproval: SubagentMcpMutationGateV2 | undefined;
  let shellApproval: SubagentShellGateV2 | undefined;
  let deadlinePauseDepth = 0;
  let deadlinePausedAt: number | undefined;
  let totalDeadlinePausedMs = 0;
  let deadlineSettled = false;
  let resolveDeadline!: (value: { kind: "timed_out" }) => void;
  const armDeadlineTimer = () => {
    if (deadlineTimer) {
      clearTimeout(deadlineTimer);
      deadlineTimer = undefined;
    }
    if (deadlineSettled || deadlinePauseDepth > 0) return;
    deadlineTimer = setTimeout(
      () => {
        if (deadlineSettled || deadlinePauseDepth > 0) return;
        deadlineSettled = true;
        constructionCancellation.abort(new Error("Subagent child construction deadline exceeded."));
        resolveDeadline({ kind: "timed_out" });
      },
      Math.max(0, deadlineAt - now()),
    );
  };
  const deadline = new Promise<{ kind: "timed_out" }>((resolve) => {
    resolveDeadline = resolve;
    armDeadlineTimer();
  });
  const pauseDeadline = () => {
    if (deadlineSettled) return;
    if (deadlinePauseDepth === 0) {
      deadlinePausedAt = now();
      if (deadlineTimer) {
        clearTimeout(deadlineTimer);
        deadlineTimer = undefined;
      }
    }
    deadlinePauseDepth += 1;
  };
  const resumeDeadline = () => {
    if (deadlineSettled || deadlinePauseDepth === 0) return;
    deadlinePauseDepth -= 1;
    if (deadlinePauseDepth === 0) {
      const resumedAt = now();
      if (
        deadlinePausedAt !== undefined &&
        Number.isFinite(resumedAt) &&
        resumedAt > deadlinePausedAt
      ) {
        const remainingPauseAllowance = Math.max(
          0,
          MAX_SUBAGENT_ESCALATION_PAUSE_TOTAL_MS - totalDeadlinePausedMs,
        );
        const appliedPauseMs = Math.min(resumedAt - deadlinePausedAt, remainingPauseAllowance);
        totalDeadlinePausedMs += appliedPauseMs;
        deadlineAt += appliedPauseMs;
      }
      deadlinePausedAt = undefined;
      armDeadlineTimer();
    }
  };
  input.onDeadlineControl?.({
    pause: pauseDeadline,
    resume: resumeDeadline,
  });
  const parentAbort = new Promise<{ kind: "parent_aborted" }>((resolve) => {
    if (!input.signal) return;
    const abort = () => {
      input.transcript?.cancelling();
      constructionCancellation.abort(
        input.signal?.reason ?? new Error("Parent generation cancelled."),
      );
      resolve({ kind: "parent_aborted" });
    };
    if (input.signal.aborted) abort();
    else {
      input.signal.addEventListener("abort", abort, { once: true });
      removeParentAbort = () => input.signal?.removeEventListener("abort", abort);
    }
  });
  const deadlineElapsed = () => {
    if (deadlinePauseDepth > 0) return false;
    const current = now();
    return !Number.isFinite(current) || current >= deadlineAt;
  };

  let child: SubagentRuntimeChild | undefined;
  let reportingWarning: string | undefined;
  let structuredOutputCollector: SubagentStructuredOutputCollector | undefined;
  let submitResultTool: AgentTool | undefined;
  if (input.request.outputSchema !== undefined) {
    if (!subagentStructuredOutputEnabled()) {
      throw new Error("Subagent structured output (outputSchema) is unavailable.");
    }
    structuredOutputCollector = createSubagentStructuredOutputCollector(input.request.outputSchema);
    submitResultTool = createSubagentSubmitResultTool(structuredOutputCollector, {
      isReportingTurn: () => reportingWarning !== undefined,
    });
  }
  const withStructuredMeta = (base: SubagentTaskResult): SubagentTaskResult => {
    if (!structuredOutputCollector) return base;
    return {
      ...base,
      structuredOutputStatus: structuredOutputCollector.status,
      outputSchemaDigest: structuredOutputCollector.digest,
    };
  };
  const cachedFork = input.context.cachedFork;
  const contactSupervisorTool =
    !cachedFork &&
    input.contactSupervisor &&
    input.v2Authority &&
    input.v2Authority.depth === 1 &&
    input.v2Authority.parentRunId === undefined
      ? input.contactSupervisor({
          isReportingTurn: () => reportingWarning !== undefined,
          pauseDeadline,
          resumeDeadline,
          withoutInferenceLease: async <T>(operation: () => Promise<T>): Promise<T> => {
            if (child?.withoutInferenceLease) {
              return child.withoutInferenceLease(operation);
            }
            return operation();
          },
        })
      : undefined;

  try {
    const toolConstruction = Promise.resolve()
      .then(() =>
        buildTools({
          workspaceRoot: input.workspaceRoot,
          permission: input.permission,
          role: input.request.role,
          inheritedCeiling: input.inheritedCeiling,
          authority: input.v2Authority,
          currentAuthority: input.currentV2Authority,
          consumeNetworkOperation: input.consumeNetworkOperation,
          ...(input.customAgentAllowedWriteTools
            ? { allowedWriteTools: input.customAgentAllowedWriteTools }
            : {}),
          ...(contactSupervisorTool ? { contactSupervisorTool } : {}),
          signal: constructionSignal,
        }),
      )
      .then(
        (tools) => ({ kind: "tools" as const, tools }),
        (error: unknown) => ({ kind: "failed" as const, error }),
      );
    const constructionOutcome = await Promise.race([toolConstruction, deadline, parentAbort]);
    if (constructionOutcome.kind === "parent_aborted") {
      if (!(await boundedDrain(toolConstruction, policy.cancellationGraceMs))) {
        reportCleanupFailure(input);
      }
      throwIfParentAborted(input.signal);
      throw new Error("Parent generation cancelled.");
    }
    if (constructionOutcome.kind === "timed_out" || deadlineElapsed()) {
      if (
        constructionOutcome.kind === "timed_out" &&
        !(await boundedDrain(toolConstruction, policy.cancellationGraceMs))
      ) {
        reportCleanupFailure(input);
      }
      return withStructuredMeta(timedOutResult(input.request, policy.timeLimit));
    }
    if (constructionOutcome.kind === "failed") throw constructionOutcome.error;

    throwIfParentAborted(input.signal);
    const createChild =
      input.dependencies?.createChild ?? ((spec) => subagentRuntimeRegistry.create(spec));
    const assembly = Array.isArray(constructionOutcome.tools)
      ? {
          tools: constructionOutcome.tools,
          outboundApprovalBindings: [],
          workspaceWriteApprovalBindings: [],
          mcpMutationApprovalBindings: [],
          shellApprovalBindings: [],
        }
      : constructionOutcome.tools;
    const outboundApproval =
      assembly.outboundApprovalBindings.length > 0
        ? input.prepareOutboundApproval?.(assembly.outboundApprovalBindings)
        : undefined;
    if (assembly.outboundApprovalBindings.length > 0 && !outboundApproval) {
      throw new Error("Subagent outbound approval is unavailable.");
    }
    workspaceWriteApproval =
      assembly.workspaceWriteApprovalBindings.length > 0
        ? input.prepareWorkspaceWriteApproval?.(
            assembly.workspaceWriteApprovalBindings,
            input.signal,
          )
        : undefined;
    if (assembly.workspaceWriteApprovalBindings.length > 0 && !workspaceWriteApproval) {
      throw new Error("Subagent workspace-write approval is unavailable.");
    }
    mcpMutationApproval =
      assembly.mcpMutationApprovalBindings.length > 0
        ? input.prepareMcpMutationApproval?.(assembly.mcpMutationApprovalBindings, input.signal)
        : undefined;
    if (assembly.mcpMutationApprovalBindings.length > 0 && !mcpMutationApproval) {
      throw new Error("Subagent MCP mutation approval is unavailable.");
    }
    shellApproval =
      assembly.shellApprovalBindings.length > 0
        ? input.prepareShellApproval?.(assembly.shellApprovalBindings, input.signal)
        : undefined;
    if (assembly.shellApprovalBindings.length > 0 && !shellApproval) {
      throw new Error("Subagent shell approval is unavailable.");
    }
    const outboundToolNames = new Set(
      assembly.outboundApprovalBindings.map(({ toolName }) => toolName),
    );
    const workspaceWriteToolNames = new Set<string>(
      assembly.workspaceWriteApprovalBindings.map(({ toolName }) => toolName),
    );
    const mutationToolNames = new Set(
      assembly.mcpMutationApprovalBindings.map(({ childAgentToolName }) => childAgentToolName),
    );
    const shellToolNames = new Set<string>(
      assembly.shellApprovalBindings.map(({ toolName }) => toolName),
    );
    if (
      [...workspaceWriteToolNames].some(
        (toolName) => outboundToolNames.has(toolName) || mutationToolNames.has(toolName),
      ) ||
      [...mutationToolNames].some((toolName) => outboundToolNames.has(toolName))
    ) {
      throw new Error("Subagent approval tool bindings overlap.");
    }
    // Side effects a stopped helper reports to its parent with its partial work.
    const changedFiles = new Set<string>();
    const baselineSnapshots = new Map<string, LspBaselineSnapshot>();
    // The language server runs workspace code (a local binary, or the workspace's
    // own TypeScript), so the pre-pass needs the same trust as running commands:
    // the implementer's full-permission shell grant, not workspace write alone.
    const lspPrepassEligible =
      subagentLspPrepassEnabled() &&
      input.lspPrepassEnabled !== false &&
      policy.timeLimit !== "bot" &&
      input.permission === "full" &&
      input.request.role === "implementer" &&
      input.v2Authority?.capabilities.shell === true &&
      Boolean(input.workspaceRoot) &&
      input.request.acceptance?.mode !== "none" &&
      input.request.acceptance?.mode !== "attested" &&
      workspaceWriteToolNames.size > 0;
    const pendingReads = new Map<string, string>();
    const inspectedFiles = new Set<string>();
    let untrackedChangedFiles = 0;
    let ranCommands = false;
    let committedMutatingToolCalls = 0;
    const recentToolEvents: SubagentWatchdogToolEventSummary[] = [];
    let lastWatchdogStatus: SubagentWatchdogStatus | undefined;
    let watchdogFailure: {
      readonly status: "blocked" | "unavailable";
      readonly reason: string;
      readonly blockers?: readonly string[];
    } | null = null;
    const recordCommittedMutation = async (toolName: string, args: unknown): Promise<void> => {
      committedMutatingToolCalls += 1;
      input.watchdog?.noteCommittedMutation?.(committedMutatingToolCalls);
      recentToolEvents.push({ toolName, arguments: args });
      if (recentToolEvents.length > 12) recentToolEvents.shift();
      const watchdog = input.watchdog;
      if (
        !watchdog ||
        watchdog.cadence !== "mid_run" ||
        watchdogFailure ||
        input.signal?.aborted ||
        committedMutatingToolCalls % watchdog.midRunEveryToolCalls !== 0
      ) {
        return;
      }
      pauseDeadline();
      try {
        const outcome = await watchdog.reviewMidRun({
          changedFiles: [...changedFiles],
          recentWork: partialReports,
          recentToolEvents: [...recentToolEvents],
          committedMutatingToolCalls,
          signal: input.signal,
        });
        if (watchdogFailure) return;
        if (outcome.watchdogStatus) {
          lastWatchdogStatus = outcome.watchdogStatus;
          input.telemetry?.watchdogStatus?.(outcome.watchdogStatus);
        }
        if (outcome.action === "steer" && outcome.steerGuidance && !input.signal?.aborted) {
          child?.steer?.(outcome.steerGuidance);
        } else if (outcome.action === "halt_stalemate") {
          const reason =
            outcome.warning ??
            "Subagent watchdog reached 2 consecutive blockers and halted steering.";
          watchdogFailure = {
            status: "blocked",
            reason,
            blockers: outcome.blockers,
          };
          input.transcript?.cancelling();
          child?.cancel(new Error(reason));
        } else if (outcome.action === "unavailable_fail") {
          const reason = outcome.warning ?? "Subagent watchdog is unavailable (fail-closed).";
          watchdogFailure = {
            status: "unavailable",
            reason,
          };
          input.transcript?.cancelling();
          child?.cancel(new Error(reason));
        }
      } catch {
        // Watchdog hook never throws into tool execution.
      } finally {
        resumeDeadline();
      }
    };
    const childTools = assembly.tools.map((tool) => {
      if (workspaceWriteToolNames.has(tool.name) && workspaceWriteApproval) {
        return {
          ...tool,
          execute: async (toolCallId: string, args: unknown, signal?: AbortSignal) => {
            const candidatePath = subagentWorkspaceWriteTargetPath(tool.name, args);
            let addedBaselineCanonical: string | undefined;
            if (lspPrepassEligible && candidatePath) {
              const canonical = canonicalLspRelativePath(candidatePath);
              if (
                canonical &&
                !baselineSnapshots.has(canonical) &&
                baselineSnapshots.size < MAX_LSP_FILES * 2
              ) {
                baselineSnapshots.set(
                  canonical,
                  await snapshotWorkspaceLspBaselineFile(input.workspaceRoot, canonical),
                );
                addedBaselineCanonical = canonical;
              }
            }
            let result;
            try {
              result = await workspaceWriteApproval!.execute({
                toolCallId,
                toolName: tool.name,
                arguments: args,
                signal,
              });
            } catch (error) {
              if (addedBaselineCanonical && !changedFiles.has(candidatePath ?? "")) {
                baselineSnapshots.delete(addedBaselineCanonical);
              }
              throw error;
            }
            // The gate resolves only once the change is committed.
            const path = candidatePath ?? subagentWorkspaceWriteTargetPath(tool.name, args);
            if (path && !changedFiles.has(path)) {
              if (changedFiles.size < MAX_PARTIAL_CHANGED_FILES_TRACKED) changedFiles.add(path);
              else untrackedChangedFiles += 1;
            }
            await recordCommittedMutation(tool.name, args);
            return result;
          },
        };
      }
      if (mutationToolNames.has(tool.name) && mcpMutationApproval) {
        return {
          ...tool,
          execute: (toolCallId: string, args: unknown, signal?: AbortSignal) =>
            mcpMutationApproval!.execute({
              toolCallId,
              toolName: tool.name,
              arguments: args,
              signal,
            }),
        };
      }
      if (shellToolNames.has(tool.name) && shellApproval) {
        return {
          ...tool,
          execute: async (toolCallId: string, args: unknown, signal?: AbortSignal) => {
            ranCommands = true;
            const result = await shellApproval!.execute({
              toolCallId,
              toolName: "run_command",
              arguments: args,
              signal,
            });
            await recordCommittedMutation("run_command", args);
            return result;
          },
        };
      }
      if (!outboundToolNames.has(tool.name) || !outboundApproval) return tool;
      const execute = tool.execute.bind(tool);
      return {
        ...tool,
        execute: (toolCallId: string, args: unknown, signal?: AbortSignal) => {
          outboundApproval.consume({
            toolCallId,
            toolName: tool.name,
            arguments: args,
          });
          return execute(toolCallId, args, signal);
        },
      };
    });
    if (
      contactSupervisorTool &&
      !childTools.some((tool) => tool.name === contactSupervisorTool.name)
    ) {
      childTools.push(contactSupervisorTool);
    }
    if (submitResultTool) {
      if (childTools.some((tool) => tool.name === SUBMIT_RESULT_TOOL_NAME)) {
        throw new Error("Subagent submit_result tool name collision.");
      }
      childTools.push(submitResultTool);
    }
    if (
      input.createAgentMemoryTool &&
      subagentAgentMemoryEnabled() &&
      policy.timeLimit !== "bot" &&
      input.v2Authority?.depth === 1 &&
      input.v2Authority.parentRunId === undefined &&
      input.v2Authority.capabilities.workspaceWrite === true
    ) {
      if (childTools.some((tool) => tool.name === AGENT_MEMORY_TOOL_NAME)) {
        throw new Error("Subagent agent_memory tool name collision.");
      }
      const boundAuthority = input.v2Authority;
      childTools.push(
        input.createAgentMemoryTool({
          isReportingTurn: () => reportingWarning !== undefined,
          assertCurrent: async () => {
            throwIfParentAborted(input.signal);
            const live = input.currentV2Authority?.();
            if (
              !live ||
              live.grantId !== boundAuthority.grantId ||
              live.chatId !== boundAuthority.chatId ||
              live.workspaceId !== boundAuthority.workspaceId ||
              live.runId !== boundAuthority.runId ||
              live.authorityRevision !== boundAuthority.authorityRevision ||
              live.expiresAt <= Date.now()
            ) {
              throw new Error(
                "Subagent authority is no longer current; agent_memory write aborted.",
              );
            }
          },
        }),
      );
    }
    let turns = 0;
    let toolCalls = 0;
    let modelVerificationFailure: SubagentModelVerificationError | null = null;
    let accumulatedUsage: SubagentRunUsageSummaryV2 | undefined;
    const responseModelVerifyActive =
      subagentResponseModelVerifyEnabled() && input.responseModelVerification?.enabled !== false;
    const withRunUsage = (result: SubagentTaskResult): SubagentTaskResult => {
      const effectiveWatchdogStatus =
        result.watchdogStatus ?? lastWatchdogStatus ?? input.watchdog?.getLastStatus();
      return {
        ...result,
        ...(accumulatedUsage ? { usage: { ...accumulatedUsage } } : {}),
        ...(effectiveWatchdogStatus ? { watchdogStatus: effectiveWatchdogStatus } : {}),
        ...(changedFiles.size > 0 && !result.changedFiles
          ? { changedFiles: [...changedFiles] }
          : {}),
      };
    };
    let usedTokens = 0;
    let lastRequestTokens = 0;
    if (input.executeNested) {
      const authority = input.v2Authority;
      if (
        !authority ||
        authority.depth !== 1 ||
        authority.execution !== "foreground" ||
        authority.capabilities.delegation !== true
      ) {
        throw new Error("Nested delegation authority is unavailable.");
      }
      childTools.push(
        createSubagentTool(
          {
            execute: (params: unknown, signal?: AbortSignal) => {
              const request = parseSubagentToolRequest(params, {
                allowStructuredOutput: false,
                allowAcceptanceGates: false,
                allowCustomAgents: false,
                allowForkMode: false,
              });
              const yieldInference = child?.withoutInferenceLease;
              if (!yieldInference) {
                throw new Error("Nested delegation cannot release parent inference capacity.");
              }
              const forkContext =
                request.context === "fork"
                  ? captureLiveSubagentContext({
                      chatId: input.authority.chatId,
                      parentRunId: authority.runId,
                      // This is the sole live-state read. Capture completes
                      // synchronously before the inference lease is yielded.
                      messages: child!.agent.state.messages,
                      descendantContextWindow: input.runtime.model.contextWindow ?? 1_000_000,
                    })
                  : undefined;
              return yieldInference(() => input.executeNested!(params, signal, forkContext));
            },
          } as SubagentSupervisor,
          projectRequestableSubagentMcpInventoryV2(authority.capabilities.mcp),
          authority.capabilities.workspaceWrite,
          projectRequestableSubagentMcpMutationInventoryV2(authority.capabilities.mcp),
          authority.capabilities.shell,
          false,
          input.nestedModelOptions,
          {
            structuredOutputDeclared: false,
            forkModeDeclared: false,
            pipelinesDeclared: false,
            workflowScriptsDeclared: false,
            workflowResumeDeclared: false,
          },
        ),
      );
    }
    const eligibleAgentRefinement =
      input.agentRefinement &&
      subagentRefinementsEnabled() &&
      policy.timeLimit !== "bot" &&
      (input.v2Authority?.depth ?? 1) === 1
        ? input.agentRefinement
        : undefined;
    const eligibleAgentMemoryPrompt =
      input.agentMemoryPrompt &&
      subagentAgentMemoryEnabled() &&
      policy.timeLimit !== "bot" &&
      (input.v2Authority?.depth ?? 1) === 1
        ? input.agentMemoryPrompt
        : undefined;
    const rolePromptAuthority = {
      contextMode: input.context.mode,
      workspaceRead: childTools.some((tool) =>
        (SUBAGENT_READ_TOOL_NAMES as readonly string[]).includes(tool.name),
      ),
      workspaceWrite: input.v2Authority?.capabilities.workspaceWrite === true,
      shell: input.v2Authority?.capabilities.shell === true,
      mcpRead:
        input.v2Authority?.capabilities.mcp.some((scope) =>
          scope.tools.some((tool) => tool.effect === "read"),
        ) === true,
      mcpMutation:
        input.v2Authority?.capabilities.mcp.some((scope) =>
          scope.tools.some((tool) => tool.effect === "mutating"),
        ) === true,
      delegation: input.executeNested !== undefined,
      ...(structuredOutputCollector ? { structuredOutputRequired: true } : {}),
      ...(input.acceptanceAttestationRequired === true ||
      input.request.acceptance?.mode === "attested" ||
      input.request.acceptance?.mode === "checked"
        ? { acceptanceAttestationRequired: true }
        : {}),
      permission: input.permission,
    };
    let effectiveTools = childTools;
    let disallowedDeclaredToolNames: ReadonlySet<string> | undefined;
    let validateCachedPermittedToolCall:
      | ((toolCall: BeforeToolCallContext["toolCall"]) => string | undefined)
      | undefined;
    let initialPromptText: string;
    let childSystemPrompt: string;
    if (cachedFork) {
      const parentDeclaredNames = new Set(cachedFork.parentToolDeclarations.map((t) => t.name));
      for (const tool of childTools) {
        if (!parentDeclaredNames.has(tool.name)) {
          throw new Error(
            `Required child tool "${tool.name}" is not present in the parent's cached tool declarations.`,
          );
        }
      }
      const built = buildCachedForkTools(cachedFork.parentToolDeclarations, childTools);
      effectiveTools = built.tools;
      disallowedDeclaredToolNames = built.disallowedDeclaredToolNames;
      validateCachedPermittedToolCall = built.validatePermittedToolCall;
      childSystemPrompt = "";
      initialPromptText = buildCachedForkFramePrompt({
        roleInstructions: subagentRoleSystemPrompt(input.request.role, rolePromptAuthority),
        permittedToolNames: built.permittedToolNames,
        task: input.request.task,
        ...(input.customAgent ? { customAgent: input.customAgent } : {}),
        ...(eligibleAgentRefinement ? { agentRefinement: eligibleAgentRefinement } : {}),
        ...(eligibleAgentMemoryPrompt ? { agentMemoryPrompt: eligibleAgentMemoryPrompt } : {}),
      });
    } else {
      childSystemPrompt = subagentRoleSystemPrompt(input.request.role, {
        ...rolePromptAuthority,
        ...(input.customAgent ? { customAgent: input.customAgent } : {}),
        ...(eligibleAgentRefinement ? { agentRefinement: eligibleAgentRefinement } : {}),
        ...(eligibleAgentMemoryPrompt ? { agentMemoryPrompt: eligibleAgentMemoryPrompt } : {}),
      });
      initialPromptText = subagentTaskPrompt(input.request.task);
    }
    child = createChild({
      authority: input.authority,
      ...(input.execution ? { execution: input.execution } : {}),
      runId: input.runId ?? input.childId ?? input.groupId,
      groupId: input.groupId,
      childId: input.childId,
      runtime: input.runtime,
      transformRuntime: input.transformRuntime,
      thinkingLevel: input.thinkingLevel,
      compactionEngine: input.compactionEngine,
      compactionModelOverrides: input.compactionModelOverrides,
      systemPrompt: childSystemPrompt,
      tools: effectiveTools,
      ...(cachedFork ? { cachedForkPrefix: cachedFork.prefix } : {}),
      prepareNextTurnWithContext: async ({ context }) => {
        throwIfParentAborted(input.signal);
        await input.onSafeBoundary?.();
        throwIfParentAborted(input.signal);
        if (deadlineElapsed()) {
          input.transcript?.cancelling();
          child!.cancel(new Error("Subagent child deadline exceeded."));
          throw new Error("Subagent child deadline exceeded.");
        }
        if (input.policy?.maxTokens !== undefined && usedTokens >= input.policy.maxTokens) {
          const warning = "The helper reached its token allowance.";
          stopForLimit(warning);
          throw new Error(warning);
        }
        if (turns >= policy.maxTurns) {
          stopForLimit(CHILD_TURN_LIMIT_WARNING);
          throw new Error(CHILD_TURN_LIMIT_WARNING);
        }
        // Reserve one of the already-authorized turns, with at most 30 seconds
        // (10% for shorter runs) of the existing wall clock. An in-flight tool
        // is never interrupted to manufacture a report or given extra time.
        // Only a Bot reply's limit is a real deadline worth reporting against;
        // the chat limit is a 24-hour safety net.
        const tokenLimit = input.policy?.maxTokens;
        const reserveReport =
          tokenLimit !== undefined &&
          usedTokens + Math.max(lastRequestTokens * 2, tokenLimit * 0.2) >= tokenLimit;
        if (
          reserveReport ||
          turns >= policy.maxTurns - 1 ||
          toolCalls >= policy.maxToolCalls ||
          (policy.timeLimit === "bot" &&
            now() >= deadlineAt - Math.min(30_000, policy.deadlineMs * 0.1))
        ) {
          reportingWarning ??= reserveReport
            ? TOKEN_REPORT_WARNING
            : turns >= policy.maxTurns - 1
              ? CHILD_TURN_LIMIT_WARNING
              : toolCalls >= policy.maxToolCalls
                ? "The child reached its tool-call limit."
                : "The child reserved its remaining deadline for reporting.";
          return {
            context: {
              ...context,
              tools: cachedFork ? context.tools : [],
              messages: [
                ...context.messages,
                {
                  role: "user",
                  content: [{ type: "text", text: CHILD_REPORT_INSTRUCTION }],
                  timestamp: Date.now(),
                },
              ],
            },
          };
        }
        return undefined;
      },
      // A noncompliant model can still emit a stale tool name. End after this
      // one report response, and deny it before any approval or effect dispatch.
      finishTurn: () => (reportingWarning ? { action: "end" } : undefined),
      beforeToolCall: async (context, signal) => {
        // Declared-but-disallowed parent tools in a `"full"` cached fork MUST be
        // blocked synchronously on every turn before any approval or dispatch.
        if (disallowedDeclaredToolNames?.has(context.toolCall.name)) {
          input.transcript?.toolBlocked(context.toolCall.id);
          return {
            block: true,
            ...(reportingWarning ? { terminate: true } : {}),
            reason: `Tool "${context.toolCall.name}" is outside this forked subagent's delegated capability profile.`,
          };
        }
        // Validate permitted tool arguments against the child's own narrower
        // schema before any approval broker runs (parent declarations may be wider).
        const permittedValidationError = validateCachedPermittedToolCall?.(context.toolCall);
        if (permittedValidationError !== undefined) {
          input.transcript?.toolBlocked(context.toolCall.id);
          return {
            block: true,
            ...(reportingWarning ? { terminate: true } : {}),
            reason: permittedValidationError,
          };
        }
        if (modelVerificationFailure) {
          input.transcript?.toolBlocked(context.toolCall.id);
          return {
            block: true,
            terminate: true,
            reason: modelVerificationFailure.message,
          };
        }
        if (watchdogFailure) {
          input.transcript?.toolBlocked(context.toolCall.id);
          return {
            block: true,
            terminate: true,
            reason: watchdogFailure.reason,
          };
        }
        const decide = async () => {
          if (modelVerificationFailure) {
            return {
              block: true,
              terminate: true,
              reason: modelVerificationFailure.message,
            };
          }
          if (reportingWarning)
            return {
              block: true,
              terminate: true,
              reason: "Only a final text report is permitted.",
            };
          const workspaceResult = await workspaceWriteApproval?.beforeToolCall(context, signal);
          if (workspaceResult !== undefined) return workspaceResult;
          const mutationResult = await mcpMutationApproval?.beforeToolCall(context, signal);
          if (mutationResult !== undefined) return mutationResult;
          const shellResult = await shellApproval?.beforeToolCall(context, signal);
          if (shellResult !== undefined) return shellResult;
          return outboundApproval?.beforeToolCall(context, signal);
        };
        const decision = await decide();
        // A refused call shows as blocked in the helper's conversation, as in the main chat.
        if (decision?.block) input.transcript?.toolBlocked(context.toolCall.id);
        return decision;
      },
      initialMessages: input.context.messages,
      onStarting: () => input.telemetry?.starting(),
    });
    input.onChildCreated?.(child);
    if (deadlineElapsed()) {
      input.transcript?.cancelling();
      child.cancel(new Error("Subagent child deadline exceeded."));
      return withStructuredMeta(timedOutResult(input.request, policy.timeLimit));
    }
    if (input.signal?.aborted) {
      input.transcript?.cancelling();
      child.cancel(
        input.signal.reason instanceof Error
          ? input.signal.reason
          : new Error("Parent generation cancelled."),
      );
      throwIfParentAborted(input.signal);
    }
    const recordUsage = input.dependencies?.recordUsage ?? (async () => {});

    let currentTurnOutput = "";
    let terminalOutput = "";
    // Keep the complete, output-budget-bounded assistant history so sanitizing
    // the final partial never loses an earlier credential-key prefix.
    const partialReports: string[] = [];
    // Settled partial work for the parent: the helper's settled messages plus
    // the files it changed, through the parent-facing partial-findings filter.
    type PartialWork = Pick<SubagentTaskResult, "summary" | "summaryTruncated">;
    // A child whose cancellation did not drain may still commit a gated write
    // after this snapshot, so its file list is marked as possibly incomplete.
    let cleanupPending = false;
    const partialWork = (): PartialWork | undefined => {
      const notes = subagentPartialWorkNotes(
        [...changedFiles],
        untrackedChangedFiles,
        ranCommands,
        { mayBeIncomplete: cleanupPending },
      );
      if (partialReports.length === 0 && inspectedFiles.size > 0) {
        notes.push(
          [
            "Files read before stopping (no conclusions recorded):",
            ...[...inspectedFiles].map((path) => "- " + path),
          ].join("\n"),
        );
      }
      if (partialReports.length === 0 && notes.length === 0) return undefined;
      const reports = notes.length > 0 ? [...partialReports, notes.join("\n")] : partialReports;
      return projectSubagentPartialFindings(reports);
    };
    const withPartial = (
      base: SubagentTaskResult,
      partial: PartialWork | undefined = partialWork(),
    ): SubagentTaskResult => {
      if (!partial) return base;
      return {
        ...base,
        ...partial,
        warning: `${base.warning ?? ""} ${SUBAGENT_PARTIAL_WORK_NOTE}`.trim(),
      };
    };
    const interruptedResult = (): SubagentTaskResult => ({
      role: input.request.role,
      label: input.request.label,
      status: "interrupted",
      summary: "",
      warning: "The child was interrupted before completion.",
    });
    let observedOutputChars = 0;
    let observedProtocolChars = 0;
    let currentTurnTextDeltaChars = 0;
    let currentTurnProtocolDeltaChars = 0;
    let currentTurnHiddenProtocolDeltaChars = 0;
    let observedTerminalAssistant = false;
    let lifecycleEvents = 0;
    let currentTurnHadTextDelta = false;
    let terminalError: string | null = null;
    let terminalAborted = false;
    let limitWarning: string | null = null;
    const stopForLimit = (warning: string) => {
      if (limitWarning) return;
      limitWarning = warning;
      input.transcript?.cancelling();
      child?.cancel(new Error(warning));
    };
    unsubscribe = child.agent.subscribe(async (event) => {
      // Display-only; a recorder failure never changes the run.
      input.transcript?.observe(event);
      const isStreamUpdate = event.type === "message_update";
      if (!isStreamUpdate) {
        lifecycleEvents += 1;
        if (lifecycleEvents > policy.maxEvents) {
          stopForLimit("The child reached its event limit.");
          return;
        }
      }
      if (event.type === "message_start" && event.message.role === "assistant") {
        currentTurnHadTextDelta = false;
        currentTurnTextDeltaChars = 0;
        currentTurnProtocolDeltaChars = 0;
        currentTurnHiddenProtocolDeltaChars = 0;
        currentTurnOutput = "";
        terminalError = null;
        terminalAborted = false;
      } else if (event.type === "message_update") {
        const update = event.assistantMessageEvent;
        if (update.type === "text_delta") {
          input.telemetry?.textDelta(update.delta);
          currentTurnHadTextDelta = true;
          currentTurnTextDeltaChars += update.delta.length;
          currentTurnProtocolDeltaChars += update.delta.length;
          observedProtocolChars += update.delta.length;
          observedOutputChars += update.delta.length;
          const remaining = policy.maxOutputChars - currentTurnOutput.length;
          if (remaining > 0) currentTurnOutput += update.delta.slice(0, remaining);
          if (observedOutputChars > policy.maxOutputChars || update.delta.length > remaining) {
            stopForLimit("The child reached its output limit.");
          }
          if (observedProtocolChars > policy.maxProtocolChars) {
            stopForLimit("The child reached its protocol limit.");
          }
        } else if (update.type === "thinking_delta" || update.type === "toolcall_delta") {
          currentTurnProtocolDeltaChars += update.delta.length;
          currentTurnHiddenProtocolDeltaChars += update.delta.length;
          observedProtocolChars += update.delta.length;
          input.telemetry?.protocolDelta?.(update.delta.length);
          if (observedProtocolChars > policy.maxProtocolChars) {
            stopForLimit("The child reached its protocol limit.");
          }
        } else if (update.type === "error" && update.reason === "error") {
          terminalError = SAFE_CHILD_PROVIDER_FAILURE;
        }
      } else if (event.type === "turn_start") {
        if (turns >= policy.maxTurns) {
          stopForLimit(CHILD_TURN_LIMIT_WARNING);
          return;
        }
        turns += 1;
        input.telemetry?.turnStarted();
      } else if (event.type === "agent_start") {
        input.telemetry?.running();
      } else if (event.type === "tool_execution_start") {
        if (toolCalls >= policy.maxToolCalls) {
          stopForLimit("The child reached its tool-call limit.");
          return;
        }
        toolCalls += 1;
        if (
          event.toolName === "read_file" &&
          typeof event.args?.path === "string" &&
          inspectedFiles.size < 12
        ) {
          pendingReads.set(event.toolCallId, event.args.path.slice(0, 1024));
        }
        input.telemetry?.toolStarted(event.toolName);
      } else if (event.type === "tool_execution_end" || event.type === "turn_end") {
        if (event.type === "tool_execution_end") {
          const path = pendingReads.get(event.toolCallId);
          pendingReads.delete(event.toolCallId);
          if (path && !event.isError && inspectedFiles.size < 12) inspectedFiles.add(path);
        }
        if (input.onSafeBoundary && !input.signal?.aborted) {
          await Promise.resolve(input.onSafeBoundary()).catch(() => undefined);
        }
      } else if (event.type === "message_end" && event.message.role === "assistant") {
        const message = assistantMessage(event);
        if (message) {
          const isSyntheticFailure = piRuntimePrivateFailure(message);
          const messageWasAborted = terminalGenerationWasAborted(message);
          // Strict zero-race response-model verification runs SYNCHRONOUSLY
          // before any await, usage recording, partial-report capture, or tool execution.
          if (
            responseModelVerifyActive &&
            !isSyntheticFailure &&
            !messageWasAborted &&
            message.stopReason !== "error"
          ) {
            const verification = verifySubagentResponseModel({
              expectedProviderId: input.runtime.provider?.id ?? input.runtime.model.provider,
              expectedModelId: input.runtime.model.id,
              observedModel: message.model,
              aliases: input.responseModelVerification?.aliases,
            });
            if (!verification.ok) {
              const verificationError = new SubagentModelVerificationError({
                expected: verification.expected,
                observed: verification.observed,
                message: verification.message,
              });
              modelVerificationFailure ??= verificationError;
              terminalError = verificationError.message;
              input.transcript?.cancelling();
              child?.cancel(verificationError);
              return;
            }
          }
          // Host-owned synthetic failures carry no provider request usage and
          // never belong in provider success/failure aggregates.
          if (!isSyntheticFailure) {
            lastRequestTokens = reportedTokens(message.usage)?.total ?? 0;
            usedTokens += lastRequestTokens;
            const breakdown = reportedTokens(message.usage);
            if (breakdown) {
              accumulatedUsage = accumulateSubagentRunUsage(accumulatedUsage, {
                inputTokens: breakdown.input,
                outputTokens: breakdown.output,
                cacheReadTokens: breakdown.cacheRead,
                cacheWriteTokens: breakdown.cacheWrite,
                turns: 1,
                estimatedCostUsd: message.usage?.cost?.total,
              });
            }
            input.telemetry?.usage(message);
            await recordUsage(message, input.runtime);
          }
          const error = terminalGenerationError(message) ?? terminalGenerationLengthError(message);
          if (error) {
            terminalError = message.stopReason === "error" ? SAFE_CHILD_PROVIDER_FAILURE : error;
          }
          if (messageWasAborted) terminalAborted = true;
          const exactOutput = terminalAssistantText(message);
          const additionalObserved = currentTurnHadTextDelta
            ? Math.max(0, exactOutput.length - currentTurnTextDeltaChars)
            : exactOutput.length;
          observedOutputChars += additionalObserved;
          if (
            !messageWasAborted &&
            observedOutputChars <= policy.maxOutputChars &&
            exactOutput.length <= policy.maxOutputChars &&
            exactOutput.trim()
          ) {
            partialReports.push(exactOutput.trim());
          }
          input.telemetry?.textReconciled(additionalObserved);
          const exactProtocolChars = assistantProtocolChars(message);
          observedProtocolChars += Math.max(0, exactProtocolChars - currentTurnProtocolDeltaChars);
          const additionalHiddenProtocolChars = Math.max(
            0,
            assistantHiddenProtocolChars(message) - currentTurnHiddenProtocolDeltaChars,
          );
          input.telemetry?.protocolReconciled?.(additionalHiddenProtocolChars);
          currentTurnOutput = exactOutput.slice(0, policy.maxOutputChars);
          if (
            observedOutputChars > policy.maxOutputChars ||
            exactOutput.length > policy.maxOutputChars
          ) {
            stopForLimit("The child reached its output limit.");
          }
          if (observedProtocolChars > policy.maxProtocolChars) {
            stopForLimit("The child reached its protocol limit.");
          }
          if (message.stopReason !== "toolUse") {
            observedTerminalAssistant = true;
            terminalOutput = currentTurnOutput;
          }
        }
      }
    });

    const activeChild = child;
    const prompt = Promise.resolve()
      .then(() => activeChild.prompt(initialPromptText))
      .then(
        (runtimeOutcome) => ({ kind: "settled" as const, runtimeOutcome }),
        (error: unknown) => ({ kind: "failed" as const, error }),
      );
    const outcome = await Promise.race([prompt, deadline, parentAbort]);
    if (outcome.kind === "parent_aborted") {
      input.transcript?.cancelling();
      child.cancel(
        input.signal?.reason instanceof Error
          ? input.signal.reason
          : new Error("Parent generation cancelled."),
      );
      if (!(await boundedDrain(prompt, policy.cancellationGraceMs))) {
        cleanupPending = true;
        child.markCleanupPending?.();
        reportCleanupFailure(input);
      }
      // A stopped helper hands its settled partial work to the supervisor,
      // which keeps it under the stop or time-limit status it decides.
      const partial = partialWork();
      if (partial)
        return withRunUsage(withStructuredMeta(withPartial(interruptedResult(), partial)));
      throwIfParentAborted(input.signal);
      throw new Error("Parent generation cancelled.");
    }
    if (outcome.kind === "timed_out" || deadlineElapsed()) {
      input.transcript?.cancelling();
      child.cancel(new Error("Subagent child deadline exceeded."));
      if (!(await boundedDrain(prompt, policy.cancellationGraceMs))) {
        cleanupPending = true;
        child.markCleanupPending?.();
        reportCleanupFailure(input);
      }
      return withRunUsage(
        withStructuredMeta(withPartial(timedOutResult(input.request, policy.timeLimit))),
      );
    }
    if (input.signal?.aborted) {
      const partial = partialWork();
      if (partial)
        return withRunUsage(withStructuredMeta(withPartial(interruptedResult(), partial)));
    }
    throwIfParentAborted(input.signal);
    // Every unfinished ending hands over the settled partial work. Source paths
    // stay useful to the parent; the renderer projector applies its stricter
    // snapshot/path policy separately. Never upgrade incomplete runs to completed
    // even if an earlier submit_result call succeeded.
    const verificationFailure = modelVerificationFailure as SubagentModelVerificationError | null;
    if (verificationFailure) {
      return withRunUsage(
        withStructuredMeta(withPartial(safeFailure(input.request, verificationFailure.message))),
      );
    }
    const settledWatchdogFailure = watchdogFailure as {
      readonly status: "blocked" | "unavailable";
      readonly reason: string;
      readonly blockers?: readonly string[];
    } | null;
    if (settledWatchdogFailure) {
      return withRunUsage(
        withStructuredMeta(
          withPartial({
            ...safeFailure(input.request, settledWatchdogFailure.reason),
            acceptanceStatus: "rejected",
            watchdogStatus: settledWatchdogFailure.status,
            ...(settledWatchdogFailure.blockers?.length
              ? { acceptanceBlockers: settledWatchdogFailure.blockers }
              : {}),
          }),
        ),
      );
    }
    if (limitWarning)
      return withRunUsage(
        withStructuredMeta(withPartial(safeFailure(input.request, limitWarning))),
      );
    if (outcome.kind === "failed")
      return withRunUsage(withStructuredMeta(withPartial(safeFailure(input.request))));
    if (outcome.runtimeOutcome.kind === "host_failed") {
      return withRunUsage(withStructuredMeta(withPartial(safeFailure(input.request))));
    }
    if (outcome.runtimeOutcome.kind === "provider_failed") {
      return withRunUsage(
        withStructuredMeta(
          withPartial(
            safeFailure(
              input.request,
              outcome.runtimeOutcome.reason === "output-limit"
                ? "The child reached its output limit."
                : SAFE_CHILD_PROVIDER_FAILURE,
            ),
          ),
        ),
      );
    }
    if (outcome.runtimeOutcome.kind === "app_cancelled")
      return withRunUsage(withStructuredMeta(withPartial(interruptedResult())));
    if (terminalError)
      return withRunUsage(
        withStructuredMeta(withPartial(safeFailure(input.request, terminalError))),
      );
    if (terminalAborted) return withRunUsage(withStructuredMeta(withPartial(interruptedResult())));
    if (reportingWarning) {
      if (reportingWarning === TOKEN_REPORT_WARNING) {
        return withRunUsage(
          withStructuredMeta(withPartial({ ...interruptedResult(), warning: reportingWarning })),
        );
      }
      if (!observedTerminalAssistant || !terminalOutput.trim()) {
        return withRunUsage(
          withStructuredMeta(
            withPartial(
              safeFailure(
                input.request,
                `${reportingWarning} The child did not provide a final text report.`,
              ),
            ),
          ),
        );
      }
      return withRunUsage(
        withStructuredMeta(withPartial(safeFailure(input.request, reportingWarning))),
      );
    }
    const runPostEditLspPrepass = async (): Promise<
      Pick<SubagentTaskResult, "lspBlockerCount" | "lspBlockers">
    > => {
      if (
        !lspPrepassEligible ||
        input.signal?.aborted ||
        terminalAborted ||
        Boolean(limitWarning) ||
        Boolean(reportingWarning) ||
        deadlineElapsed()
      ) {
        return {};
      }
      const supportedChangedFiles: string[] = [];
      for (const changed of changedFiles) {
        const canonical = canonicalLspRelativePath(changed);
        if (canonical && !supportedChangedFiles.includes(canonical)) {
          supportedChangedFiles.push(canonical);
          if (supportedChangedFiles.length >= MAX_LSP_FILES) break;
        }
      }
      if (supportedChangedFiles.length === 0) return {};
      const currentTime = now();
      const remainingMs = Number.isFinite(currentTime) ? Math.max(0, deadlineAt - currentTime) : 0;
      const budgetMs = Math.min(LSP_PREPASS_TIMEOUT_MS, remainingMs);
      if (budgetMs <= 0) return {};
      const runner = input.dependencies?.runLspPrepass ?? runWorkspaceLspPrepass;
      const prepass = await runner({
        workspaceRoot: input.workspaceRoot,
        changedFiles: supportedChangedFiles,
        baselineSnapshots,
        signal: input.signal,
        timeoutMs: budgetMs,
      }).catch(() => undefined);
      if (!prepass || !prepass.available || prepass.blockers.length === 0) {
        return {};
      }
      return {
        lspBlockerCount: prepass.blockers.length,
        ...(prepass.blockerLines.length > 0 ? { lspBlockers: prepass.blockerLines } : {}),
      };
    };

    if (structuredOutputCollector) {
      if (structuredOutputCollector.status !== "valid") {
        const schemaWarning =
          structuredOutputCollector.status === "invalid"
            ? `The child did not submit a valid structured result matching outputSchema (${structuredOutputCollector.lastError ?? "validation failed"}).`
            : "The child finished without calling submit_result to provide a valid structured result matching outputSchema.";
        return withRunUsage(
          withStructuredMeta(withPartial(safeFailure(input.request, schemaWarning))),
        );
      }
      if (!observedTerminalAssistant) {
        return withRunUsage(
          withStructuredMeta(
            withPartial(
              safeFailure(input.request, "The child completed without a terminal assistant turn."),
            ),
          ),
        );
      }
      const lspFields = await runPostEditLspPrepass();
      if (input.signal?.aborted) {
        const partial = partialWork();
        if (partial)
          return withRunUsage(withStructuredMeta(withPartial(interruptedResult(), partial)));
        throwIfParentAborted(input.signal);
      }
      return withRunUsage({
        role: input.request.role,
        label: input.request.label,
        status: "completed",
        ...projectSubagentCompletedSummary(terminalOutput.trim() || "Submitted structured result."),
        structuredOutput: structuredOutputCollector.value,
        structuredOutputStatus: "valid",
        outputSchemaDigest: structuredOutputCollector.digest,
        ...lspFields,
      });
    }
    if (!observedTerminalAssistant || !terminalOutput.trim()) {
      return withRunUsage(
        withPartial(
          safeFailure(input.request, "The child completed without a textual assistant result."),
        ),
      );
    }
    const lspFields = await runPostEditLspPrepass();
    if (input.signal?.aborted) {
      const partial = partialWork();
      if (partial)
        return withRunUsage(withStructuredMeta(withPartial(interruptedResult(), partial)));
      throwIfParentAborted(input.signal);
    }
    return withRunUsage({
      role: input.request.role,
      label: input.request.label,
      status: "completed",
      ...projectSubagentCompletedSummary(terminalOutput.trim() || "[No textual result.]"),
      ...lspFields,
    });
  } finally {
    deadlineSettled = true;
    deadlinePausedAt = undefined;
    clearTimeout(deadlineTimer);
    removeParentAbort();
    unsubscribe();
    if (workspaceWriteApproval) {
      let shutdownFailed = false;
      const shutdown = Promise.resolve()
        .then(() => workspaceWriteApproval!.shutdown())
        .catch(() => {
          shutdownFailed = true;
        });
      if (!(await boundedDrain(shutdown, policy.cancellationGraceMs)) || shutdownFailed) {
        reportCleanupFailure(input);
      }
    }
    if (mcpMutationApproval) {
      let shutdownFailed = false;
      const shutdown = Promise.resolve()
        .then(() => mcpMutationApproval!.shutdown())
        .catch(() => {
          shutdownFailed = true;
        });
      if (!(await boundedDrain(shutdown, policy.cancellationGraceMs)) || shutdownFailed) {
        reportCleanupFailure(input);
      }
    }
    if (shellApproval) {
      let shutdownFailed = false;
      const shutdown = Promise.resolve()
        .then(() => shellApproval!.shutdown())
        .catch(() => {
          shutdownFailed = true;
        });
      if (!(await boundedDrain(shutdown, policy.cancellationGraceMs)) || shutdownFailed) {
        reportCleanupFailure(input);
      }
    }
  }
}
