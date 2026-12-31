// Opt-In Second-Model Subagent Watchdog Runner & Per-Run Controller (Track B, Slice B4).
//
// Electron-free: accepts `SubagentInferenceIsolation` (Desktop passes the shared
// `ElectronSubagentInferenceIsolation` from `subagentRuntimeRegistry`, which shuts down
// cleanly on app quit; `aiden serve` passes its isolated CLI runtime).
//
// Invariants (D8 + #189/#190):
// - Strictly tool-free (`tools: []`), `WATCHDOG_TIMEOUT_MS = 30_000`, `WATCHDOG_MAX_TOKENS = 600`,
//   `maxRetries = 0`, `cacheRetention: "none"`, non-ACP providers ONLY.
// - Checks spending limits BEFORE dispatch, enforces strict response-model ID verification
//   when enabled, rejects `toolCall` blocks and non-JSON responses, and records usage on verified turns.
// - Logs failures/outages to `subagent-runtime.log` via `writeSubagentRuntimeFailure`.
// - LLM outage/timeout NEVER hangs the child: aborts cleanly within 30 s and returns
//   `status: "unavailable"` (falling back to deterministic LSP/gate verdict unless `failClosedOnError`).
// - Never approves or bypasses any tool gate (`SubagentApprovalLedgerV2` / `SubagentRunGrantV2`).

import type { AssistantMessage, Context, ModelsSimpleStreamOptions } from "@earendil-works/pi-ai";
import type { ThinkingLevel } from "@earendil-works/pi-agent-core";
import { isAcpHarnessProvider } from "../../../../renderer/shared/acp-harness.js";
import type {
  SubagentWatchdogStatus,
  SubagentWorktreeSummary,
} from "../../../../renderer/shared/subagent-runs.js";
import type { ResolvedModelRuntime } from "../../model-runtime-core.js";
import { canDispatchSubagentModel } from "../eligibility.js";
import { subagentResponseModelVerifyEnabled, subagentWatchdogEnabled } from "../feature-flag.js";
import type {
  SubagentInferenceDiagnosticContext,
  SubagentInferenceIsolation,
} from "../subagent-inference-process.js";
import { verifySubagentResponseModel } from "../subagent-model-verification.js";
import {
  createSubagentDiagnosticId,
  writeSubagentRuntimeFailure,
} from "../subagent-runtime-diagnostics.js";
import {
  buildSubagentWatchdogPrompt,
  computeSubagentChangeSignature,
  formatWatchdogBlockerLines,
  formatWatchdogSteerGuidance,
  parseSubagentWatchdogVerdict,
  SubagentWatchdogRunTracker,
  WATCHDOG_MAX_TOKENS,
  WATCHDOG_TIMEOUT_MS,
  type EffectiveSubagentWatchdogConfig,
  type SubagentWatchdogToolEventSummary,
  type SubagentWatchdogVerdict,
} from "./subagent-watchdog-core.js";
import type { ApprovedWatchdogGuidance } from "./subagent-watchdog-trust.js";

export type SubagentWatchdogCallOutcome =
  | {
      readonly ok: true;
      readonly verdict: SubagentWatchdogVerdict;
      readonly message: AssistantMessage;
    }
  | {
      readonly ok: false;
      readonly status: "unavailable";
      readonly reason: string;
    };

export interface RunSubagentWatchdogCallInput {
  readonly runtime: ResolvedModelRuntime;
  readonly inferenceIsolation?: SubagentInferenceIsolation;
  readonly diagnosticContext?: SubagentInferenceDiagnosticContext;
  readonly thinkingLevel?: ThinkingLevel;
  readonly trigger: "mid_run" | "boundary";
  readonly childRole: string;
  readonly childLabel: string;
  readonly childTask: string;
  readonly changedFiles: readonly string[];
  readonly lspDiagnostics?: readonly string[];
  readonly recentWork: readonly string[];
  readonly recentToolEvents?: readonly SubagentWatchdogToolEventSummary[];
  readonly trustedWatchdogGuidance?: string;
  readonly responseModelVerification?: {
    readonly enabled: boolean;
    readonly aliases?: Readonly<Record<string, readonly string[]>>;
  };
  readonly checkSpendingRefusal?: () => Promise<string | undefined>;
  readonly recordUsage?: (
    message: AssistantMessage,
    runtime: ResolvedModelRuntime,
  ) => Promise<void>;
  readonly recordSpending?: (
    message: AssistantMessage,
    runtime: ResolvedModelRuntime,
  ) => Promise<void> | void;
  readonly signal?: AbortSignal;
  readonly timeoutMs?: number;
}

function extractAssistantTextAndToolFlag(message: AssistantMessage): {
  readonly text: string;
  readonly hadToolCalls: boolean;
} {
  const parts: string[] = [];
  let hadToolCalls = false;
  for (const block of message.content ?? []) {
    if (block.type === "toolCall") {
      hadToolCalls = true;
    } else if (block.type === "text" && typeof block.text === "string") {
      parts.push(block.text);
    }
  }
  return { text: parts.join(""), hadToolCalls };
}

function logWatchdogFailure(input: {
  readonly runtime: ResolvedModelRuntime;
  readonly diagnosticContext?: SubagentInferenceDiagnosticContext;
  readonly code: "provider_failure" | "runtime" | "invalid_message";
  readonly detail: string;
}): void {
  writeSubagentRuntimeFailure({
    diagnosticId: createSubagentDiagnosticId(),
    runId: input.diagnosticContext?.runId,
    generationId: input.diagnosticContext?.generationId,
    childId: input.diagnosticContext?.childId,
    providerId: input.runtime.provider?.id ?? input.runtime.model.provider,
    modelId: input.runtime.model.id,
    failure: input.code === "provider_failure" ? "provider" : "policy",
    attempts: 1,
    diagnostics: [
      {
        stage: "runtime",
        code: input.code === "runtime" ? "unknown" : input.code,
        detail: `watchdog: ${input.detail}`,
      },
    ],
  });
}

/**
 * Execute one isolated, strictly tool-free watchdog inference call.
 * Always settles within `timeoutMs` (default 30 s) and never throws.
 */
export async function runSubagentWatchdogCall(
  input: RunSubagentWatchdogCallInput,
): Promise<SubagentWatchdogCallOutcome> {
  const providerId = input.runtime.provider?.id ?? input.runtime.model.provider;
  if (!canDispatchSubagentModel(providerId) || isAcpHarnessProvider(providerId)) {
    const reason = "Watchdog requires a non-ACP model provider.";
    logWatchdogFailure({
      runtime: input.runtime,
      diagnosticContext: input.diagnosticContext,
      code: "runtime",
      detail: reason,
    });
    return { ok: false, status: "unavailable", reason };
  }

  if (input.signal?.aborted) {
    return { ok: false, status: "unavailable", reason: "Watchdog review cancelled." };
  }

  if (input.checkSpendingRefusal) {
    try {
      const refusal = await input.checkSpendingRefusal();
      if (refusal) {
        logWatchdogFailure({
          runtime: input.runtime,
          diagnosticContext: input.diagnosticContext,
          code: "runtime",
          detail: "spending limit reached before watchdog dispatch",
        });
        return {
          ok: false,
          status: "unavailable",
          reason: "Watchdog skipped because the chat spending limit was reached.",
        };
      }
    } catch {
      logWatchdogFailure({
        runtime: input.runtime,
        diagnosticContext: input.diagnosticContext,
        code: "runtime",
        detail: "spending check failed before watchdog dispatch",
      });
      return {
        ok: false,
        status: "unavailable",
        reason: "Watchdog skipped because the spending check failed.",
      };
    }
  }

  const prompt = buildSubagentWatchdogPrompt({
    trigger: input.trigger,
    childRole: input.childRole,
    childLabel: input.childLabel,
    childTask: input.childTask,
    changedFiles: input.changedFiles,
    lspDiagnostics: input.lspDiagnostics,
    recentWork: input.recentWork,
    recentToolEvents: input.recentToolEvents,
    trustedWatchdogGuidance: input.trustedWatchdogGuidance,
  });

  const timeoutMs =
    typeof input.timeoutMs === "number" && Number.isFinite(input.timeoutMs) && input.timeoutMs > 0
      ? Math.min(WATCHDOG_TIMEOUT_MS, Math.floor(input.timeoutMs))
      : WATCHDOG_TIMEOUT_MS;
  const timeoutController = new AbortController();
  let timedOut = false;
  const timer = setTimeout(() => {
    timedOut = true;
    timeoutController.abort(new Error("Subagent watchdog timed out."));
  }, timeoutMs);

  const combinedSignal = input.signal
    ? AbortSignal.any([input.signal, timeoutController.signal])
    : timeoutController.signal;

  try {
    const isolatedRuntime = input.inferenceIsolation
      ? input.inferenceIsolation.wrap(input.runtime, input.diagnosticContext)
      : input.runtime;

    const context: Context = {
      systemPrompt: prompt.systemPrompt,
      messages: [
        {
          role: "user",
          content: prompt.userPrompt,
          timestamp: Date.now(),
        },
      ],
      // Strictly tool-free: watchdog never receives tool declarations or execution authority.
      tools: [],
    };

    const reasoning =
      input.thinkingLevel && input.thinkingLevel !== "off" ? input.thinkingLevel : undefined;
    const options: ModelsSimpleStreamOptions = {
      ...(isolatedRuntime.apiKey ? { apiKey: isolatedRuntime.apiKey } : {}),
      ...(isolatedRuntime.headers ? { headers: isolatedRuntime.headers } : {}),
      ...(reasoning ? { reasoning } : {}),
      maxTokens: WATCHDOG_MAX_TOKENS,
      maxRetryDelayMs: 0,
      cacheRetention: "none",
      signal: combinedSignal,
    };

    const stream = isolatedRuntime.models.streamSimple(isolatedRuntime.model, context, options);
    const resultPromise = stream.result();
    void resultPromise.catch(() => undefined);
    let onAbort: (() => void) | undefined;
    const timeoutGuard = new Promise<never>((_, reject) => {
      if (combinedSignal.aborted) {
        reject(
          new Error(timedOut ? "Subagent watchdog timed out." : "Subagent watchdog cancelled."),
        );
        return;
      }
      onAbort = () =>
        reject(
          new Error(timedOut ? "Subagent watchdog timed out." : "Subagent watchdog cancelled."),
        );
      combinedSignal.addEventListener("abort", onAbort, { once: true });
    });
    void timeoutGuard.catch(() => undefined);

    let assistantMessage: AssistantMessage;
    try {
      assistantMessage = await Promise.race([resultPromise, timeoutGuard]);
    } finally {
      if (onAbort) {
        combinedSignal.removeEventListener("abort", onAbort);
      }
    }
    if (!assistantMessage || assistantMessage.role !== "assistant") {
      const reason = "Watchdog did not return an assistant message.";
      logWatchdogFailure({
        runtime: input.runtime,
        diagnosticContext: input.diagnosticContext,
        code: "invalid_message",
        detail: reason,
      });
      return { ok: false, status: "unavailable", reason };
    }

    if (assistantMessage.stopReason === "aborted" || assistantMessage.stopReason === "error") {
      const reason = timedOut
        ? "Watchdog timed out before returning a verdict."
        : "Watchdog provider call ended with an error.";
      logWatchdogFailure({
        runtime: input.runtime,
        diagnosticContext: input.diagnosticContext,
        code: "provider_failure",
        detail: reason,
      });
      return { ok: false, status: "unavailable", reason };
    }

    const shouldVerifyModel =
      subagentResponseModelVerifyEnabled() && input.responseModelVerification?.enabled !== false;
    if (shouldVerifyModel) {
      const verified = verifySubagentResponseModel({
        expectedProviderId: providerId,
        expectedModelId: input.runtime.model.id,
        observedModel: assistantMessage.model,
        aliases: input.responseModelVerification?.aliases,
      });
      if (!verified.ok) {
        logWatchdogFailure({
          runtime: input.runtime,
          diagnosticContext: input.diagnosticContext,
          code: "invalid_message",
          detail: verified.message,
        });
        return { ok: false, status: "unavailable", reason: verified.message };
      }
    }

    // Record usage & spending only after response-model verification succeeds.
    await Promise.resolve(input.recordSpending?.(assistantMessage, input.runtime)).catch(
      () => undefined,
    );
    await Promise.resolve(input.recordUsage?.(assistantMessage, input.runtime)).catch(
      () => undefined,
    );

    const { text, hadToolCalls } = extractAssistantTextAndToolFlag(assistantMessage);
    const parsed = parseSubagentWatchdogVerdict(text, { hadToolCalls });
    if (!parsed.ok) {
      logWatchdogFailure({
        runtime: input.runtime,
        diagnosticContext: input.diagnosticContext,
        code: "invalid_message",
        detail: parsed.error,
      });
      return { ok: false, status: "unavailable", reason: parsed.error };
    }

    return { ok: true, verdict: parsed.verdict, message: assistantMessage };
  } catch (error) {
    const reason = timedOut
      ? "Watchdog review timed out."
      : error instanceof Error && error.message
        ? error.message
        : "Watchdog review failed.";
    logWatchdogFailure({
      runtime: input.runtime,
      diagnosticContext: input.diagnosticContext,
      code: "provider_failure",
      detail: reason,
    });
    return { ok: false, status: "unavailable", reason };
  } finally {
    clearTimeout(timer);
  }
}

export interface SubagentWatchdogMidRunOutcome {
  readonly action: "skip" | "pass" | "warn" | "steer" | "halt_stalemate" | "unavailable_fail";
  readonly watchdogStatus?: SubagentWatchdogStatus;
  readonly steerGuidance?: string;
  readonly warning?: string;
  readonly blockers?: readonly string[];
}

export interface SubagentWatchdogBoundaryOutcome {
  readonly decision: "skip" | "pass" | "concern" | "unavailable" | "reject";
  readonly watchdogStatus?: SubagentWatchdogStatus;
  readonly reason?: string;
  readonly blockers?: readonly string[];
}

export interface SubagentChildWatchdogHook {
  readonly cadence: "boundary" | "mid_run";
  readonly midRunEveryToolCalls: number;
  /** Record every committed mutating/shell tool call synchronously so boundary change signatures never go stale. */
  noteCommittedMutation?(count: number): void;
  reviewMidRun(input: {
    readonly changedFiles: readonly string[];
    readonly recentWork: readonly string[];
    readonly recentToolEvents: readonly SubagentWatchdogToolEventSummary[];
    readonly committedMutatingToolCalls: number;
    readonly signal?: AbortSignal;
  }): Promise<SubagentWatchdogMidRunOutcome>;
  getLastStatus(): SubagentWatchdogStatus | undefined;
}

export interface SubagentAcceptanceWatchdogRunner {
  reviewBoundary(input: {
    readonly changedFiles: readonly string[];
    readonly lspBlockers?: readonly string[];
    readonly summary: string;
    readonly worktreeSummary?: SubagentWorktreeSummary;
    readonly signal?: AbortSignal;
  }): Promise<SubagentWatchdogBoundaryOutcome>;
}

export interface CreateSubagentWatchdogControllerInput {
  readonly config: EffectiveSubagentWatchdogConfig;
  /** False for Bots, unattended turns, depth > 1, or disabled feature flag. */
  readonly allowWatchdog: boolean;
  readonly childRole: string;
  readonly childLabel: string;
  readonly childTask: string;
  readonly workspaceRoot: string;
  readonly resolveWatchdogRuntime: () => Promise<
    | {
        readonly runtime: ResolvedModelRuntime;
        readonly thinkingLevel?: ThinkingLevel;
      }
    | undefined
  >;
  readonly inferenceIsolation?: SubagentInferenceIsolation;
  readonly diagnosticContext?: SubagentInferenceDiagnosticContext;
  readonly loadApprovedGuidance?: (
    workspaceRoot: string,
  ) => Promise<ApprovedWatchdogGuidance | undefined>;
  readonly responseModelVerification?: RunSubagentWatchdogCallInput["responseModelVerification"];
  readonly checkSpendingRefusal?: () => Promise<string | undefined>;
  readonly recordUsage?: (
    message: AssistantMessage,
    runtime: ResolvedModelRuntime,
  ) => Promise<void>;
  readonly recordSpending?: (
    message: AssistantMessage,
    runtime: ResolvedModelRuntime,
  ) => Promise<void> | void;
  readonly runCall?: typeof runSubagentWatchdogCall;
  readonly timeoutMs?: number;
}

export interface SubagentWatchdogController {
  readonly enabled: boolean;
  readonly tracker: SubagentWatchdogRunTracker;
  readonly childHook: SubagentChildWatchdogHook | undefined;
  readonly boundaryRunner: SubagentAcceptanceWatchdogRunner | undefined;
}

/**
 * Create a per-run Watchdog controller sharing ONE `SubagentWatchdogRunTracker`
 * across mid-run checks and boundary acceptance reviews.
 *
 * Returns `enabled: false` (and `undefined` hooks) whenever:
 * - `settings.subagentWatchdog.enabled` is false (default),
 * - `AIDEN_SUBAGENT_WATCHDOG_ENABLED=0`, or
 * - `allowWatchdog` is false (Bots, unattended turns, depth > 1).
 */
export function createSubagentWatchdogController(
  input: CreateSubagentWatchdogControllerInput,
): SubagentWatchdogController {
  const tracker = new SubagentWatchdogRunTracker();
  const active = input.allowWatchdog && input.config.enabled && subagentWatchdogEnabled();
  if (!active) {
    return {
      enabled: false,
      tracker,
      childHook: undefined,
      boundaryRunner: undefined,
    };
  }

  const executeCall = input.runCall ?? runSubagentWatchdogCall;
  let totalCommittedMutatingCalls = 0;
  let reviewQueue: Promise<void> = Promise.resolve();
  const enqueueReview = <T>(fn: () => Promise<T>): Promise<T> => {
    const next = reviewQueue.then(fn, fn);
    reviewQueue = next.then(
      () => undefined,
      () => undefined,
    );
    return next;
  };

  const invokeWatchdog = async (params: {
    readonly trigger: "mid_run" | "boundary";
    readonly changedFiles: readonly string[];
    readonly lspDiagnostics?: readonly string[];
    readonly recentWork: readonly string[];
    readonly recentToolEvents?: readonly SubagentWatchdogToolEventSummary[];
    readonly signal?: AbortSignal;
  }): Promise<SubagentWatchdogCallOutcome> => {
    const resolved = await input.resolveWatchdogRuntime().catch(() => undefined);
    if (!resolved) {
      return {
        ok: false,
        status: "unavailable",
        reason: "No eligible non-ACP model is available for the subagent watchdog.",
      };
    }
    const approvedGuidance = input.loadApprovedGuidance
      ? await input.loadApprovedGuidance(input.workspaceRoot).catch(() => undefined)
      : undefined;
    return executeCall({
      runtime: resolved.runtime,
      inferenceIsolation: input.inferenceIsolation,
      diagnosticContext: input.diagnosticContext,
      thinkingLevel: resolved.thinkingLevel,
      trigger: params.trigger,
      childRole: input.childRole,
      childLabel: input.childLabel,
      childTask: input.childTask,
      changedFiles: params.changedFiles,
      lspDiagnostics: params.lspDiagnostics,
      recentWork: params.recentWork,
      recentToolEvents: params.recentToolEvents,
      trustedWatchdogGuidance: approvedGuidance?.content,
      responseModelVerification: input.responseModelVerification,
      checkSpendingRefusal: input.checkSpendingRefusal,
      recordUsage: input.recordUsage,
      recordSpending: input.recordSpending,
      signal: params.signal,
      timeoutMs: input.timeoutMs,
    });
  };

  const childHook: SubagentChildWatchdogHook = {
    cadence: input.config.cadence,
    midRunEveryToolCalls: input.config.midRunEveryToolCalls,

    noteCommittedMutation(count: number): void {
      if (Number.isFinite(count) && count > totalCommittedMutatingCalls) {
        totalCommittedMutatingCalls = Math.floor(count);
      }
    },

    reviewMidRun(midInput): Promise<SubagentWatchdogMidRunOutcome> {
      if (
        Number.isFinite(midInput.committedMutatingToolCalls) &&
        midInput.committedMutatingToolCalls > totalCommittedMutatingCalls
      ) {
        totalCommittedMutatingCalls = Math.floor(midInput.committedMutatingToolCalls);
      }
      if (input.config.cadence !== "mid_run") {
        return Promise.resolve({ action: "skip", watchdogStatus: tracker.lastStatus });
      }
      // Serialize concurrent tool completions so parallel tool calls can never race
      // tracker state or exceed MAX_WATCHDOG_REVIEWS_PER_RUN.
      return enqueueReview(async (): Promise<SubagentWatchdogMidRunOutcome> => {
        if (midInput.signal?.aborted) {
          return { action: "skip", watchdogStatus: tracker.lastStatus };
        }
        const signature = computeSubagentChangeSignature({
          changedFiles: midInput.changedFiles,
          committedMutatingToolCalls: midInput.committedMutatingToolCalls,
        });
        const skipCheck = tracker.checkSkip(signature);
        if (skipCheck.skip) {
          return { action: "skip", watchdogStatus: tracker.lastStatus };
        }

        const callOutcome = await invokeWatchdog({
          trigger: "mid_run",
          changedFiles: midInput.changedFiles,
          recentWork: midInput.recentWork,
          recentToolEvents: midInput.recentToolEvents,
          signal: midInput.signal,
        });
        if (!callOutcome.ok) {
          tracker.recordUnavailable();
          if (input.config.failClosedOnError) {
            return {
              action: "unavailable_fail",
              watchdogStatus: "unavailable",
              warning: callOutcome.reason,
            };
          }
          return {
            action: "warn",
            watchdogStatus: "unavailable",
            warning: `Subagent watchdog unavailable: ${callOutcome.reason}`,
          };
        }

        const decision = tracker.recordVerdict(signature, callOutcome.verdict);
        if (decision.action === "halt_stalemate") {
          return {
            action: "halt_stalemate",
            watchdogStatus: "blocked",
            warning: "Subagent watchdog reached 2 consecutive blockers and halted steering.",
            blockers: formatWatchdogBlockerLines(callOutcome.verdict),
          };
        }
        if (decision.action === "steer") {
          return {
            action: "steer",
            watchdogStatus: "blocked",
            steerGuidance: formatWatchdogSteerGuidance(callOutcome.verdict),
            blockers: formatWatchdogBlockerLines(callOutcome.verdict),
          };
        }
        if (decision.action === "warn") {
          return {
            action: "warn",
            watchdogStatus: "concern",
            warning: formatWatchdogBlockerLines(callOutcome.verdict)[0],
          };
        }
        return { action: "pass", watchdogStatus: "passed" };
      });
    },

    getLastStatus(): SubagentWatchdogStatus | undefined {
      return tracker.lastStatus;
    },
  };

  const boundaryRunner: SubagentAcceptanceWatchdogRunner = {
    reviewBoundary(boundaryInput): Promise<SubagentWatchdogBoundaryOutcome> {
      return enqueueReview(async (): Promise<SubagentWatchdogBoundaryOutcome> => {
        const mergedFiles = [
          ...new Set([
            ...boundaryInput.changedFiles,
            ...(boundaryInput.worktreeSummary?.changedFiles ?? []),
          ]),
        ];
        const signature = computeSubagentChangeSignature({
          changedFiles: mergedFiles,
          gitDiffStat: boundaryInput.worktreeSummary?.statLine,
          lspBlockers: boundaryInput.lspBlockers,
          committedMutatingToolCalls: totalCommittedMutatingCalls,
        });
        const skipCheck = tracker.checkSkip(signature);
        if (skipCheck.skip) {
          if (tracker.lastStatus === "blocked") {
            const reason =
              skipCheck.reason === "stalemate"
                ? "Subagent watchdog reached 2 consecutive blockers and rejected acceptance."
                : skipCheck.reason === "unchanged"
                  ? "Subagent watchdog flagged an unresolved blocker and no changes were made after steering."
                  : "Subagent watchdog reached its review limit with an unresolved blocker.";
            return {
              decision: "reject",
              watchdogStatus: "blocked",
              reason,
              blockers: tracker.lastVerdict
                ? formatWatchdogBlockerLines(tracker.lastVerdict)
                : undefined,
            };
          }
          if (tracker.lastStatus === "unavailable" && input.config.failClosedOnError) {
            return {
              decision: "reject",
              watchdogStatus: "unavailable",
              reason:
                "Subagent watchdog remained unavailable (fail-closed) and rejected acceptance.",
            };
          }
          return {
            decision: "skip",
            watchdogStatus: tracker.lastStatus,
          };
        }

        const callOutcome = await invokeWatchdog({
          trigger: "boundary",
          changedFiles: mergedFiles,
          lspDiagnostics: boundaryInput.lspBlockers,
          recentWork: [
            boundaryInput.summary,
            ...(boundaryInput.worktreeSummary?.statLine
              ? [`Worktree diff stat: ${boundaryInput.worktreeSummary.statLine}`]
              : []),
          ],
          signal: boundaryInput.signal,
        });

        if (!callOutcome.ok) {
          tracker.recordUnavailable();
          if (input.config.failClosedOnError) {
            return {
              decision: "reject",
              watchdogStatus: "unavailable",
              reason: `Subagent watchdog unavailable (fail-closed): ${callOutcome.reason}`,
            };
          }
          return {
            decision: "unavailable",
            watchdogStatus: "unavailable",
            reason: `Subagent watchdog unavailable: ${callOutcome.reason}`,
          };
        }

        const decision = tracker.recordVerdict(signature, callOutcome.verdict);
        if (decision.action === "halt_stalemate" || decision.action === "steer") {
          return {
            decision: "reject",
            watchdogStatus: "blocked",
            reason:
              decision.action === "halt_stalemate"
                ? "Subagent watchdog reached 2 consecutive blockers and rejected acceptance."
                : "Subagent watchdog flagged blocking issues at completion.",
            blockers: formatWatchdogBlockerLines(callOutcome.verdict),
          };
        }
        if (decision.action === "warn") {
          return {
            decision: "concern",
            watchdogStatus: "concern",
            reason: formatWatchdogBlockerLines(callOutcome.verdict)[0],
          };
        }
        return {
          decision: "pass",
          watchdogStatus: "passed",
        };
      });
    },
  };

  return {
    enabled: true,
    tracker,
    childHook,
    boundaryRunner,
  };
}
