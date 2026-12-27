import {
  configuredCompactionReserveTokens,
  resolveCompactionModelBudget,
} from "../../../renderer/shared/compaction.js";
import { createVccRecallTool } from "../pi-vcc/recall.js";
import type {
  CompactionEngine,
  CompactionModelOverrides,
} from "../../../renderer/shared/compaction.js";
import { randomUUID } from "node:crypto";
import { convertToLlm } from "../pi-legacy-harness.js";
import type {
  AgentMessage,
  AgentOptions,
  AgentTool,
  BeforeToolCallContext,
  BeforeToolCallResult,
  ThinkingLevel,
} from "@earendil-works/pi-agent-core";
import { getCurrentSystemPrompt, type AssistantMessage } from "@earendil-works/pi-ai";
import { writeDevLog } from "../dev-log.js";
import { buildAgentRuntimeOptions } from "../generation-runtime.js";
import { isAcpHarnessProvider } from "../../../renderer/shared/acp-harness.js";
import type { UsageLimitOwner } from "../usage-limit-core.js";
import { withUsageLimitWait, type UsageLimitStreamOptions } from "../usage-limit-stream.js";
import {
  createSpendingMeter,
  spendCounts,
  type SpendingMeterOptions,
} from "../spending-service.js";
import {
  assertGenerationContextCapacity,
  createGenerationContextTransform,
} from "../generation-context.js";
import type { ResolvedModelRuntime } from "../model-runtime-core.js";
import type { SubagentRuntimeTransform } from "./subagent-runtime-authority.js";
import { isLocalProviderDeployment } from "../../../renderer/shared/provider-deployment.js";
import {
  SubagentConcurrencyGate,
  type SubagentConcurrencyLane,
  type SubagentDeployment,
} from "./concurrency-gate.js";
import { sanitizeSubagentText } from "../../../renderer/shared/subagent-safe-text.js";
import type { SubagentHealthMetricsSink } from "./subagent-health-metrics-core.js";
import { createPiCompactionModels } from "../pi-compaction-core.js";
import { defaultMediaLimitStore, mediaRouteForModel } from "../media-limit.js";
import {
  createSideCallPrefixLedger,
  withSideCallPrefixLedger,
  type SideCallPrefix,
  type SideCallPrefixLedger,
} from "../side-call-prefix.js";
import { cachedForkStreamOptions } from "./forked-context-cached.js";
import {
  PiAgentRuntimeHarness,
  type PiRuntimeSessionBinding,
  type PiRuntimeTerminalOutcome,
} from "../pi-agent-runtime-harness.js";
import {
  ElectronSubagentInferenceIsolation,
  type SubagentInferenceIsolation,
} from "./subagent-inference-process.js";
import { piRuntimeEffectStore, type PiRuntimeEffectStore } from "../pi-runtime-effect-store.js";
import { createInMemoryPiSession } from "../pi-session-repository-port.js";

const DEFAULT_SHUTDOWN_GRACE_MS = 5_000;
export const MAX_REGISTERED_SUBAGENT_CHILDREN = 32;
const MAX_SUBAGENT_CHILD_STEER_CHARS = 8_000;

export interface SubagentRuntimeAuthority {
  readonly generationId: string;
  readonly chatId: string;
  readonly workspaceId: string;
}

export interface SubagentChildSpec {
  compactionEngine?: CompactionEngine;
  compactionModelOverrides?: CompactionModelOverrides;
  authority: SubagentRuntimeAuthority;
  execution?: SubagentConcurrencyLane;
  runId?: string;
  groupId: string;
  childId?: string;
  runtime: ResolvedModelRuntime;
  /** Retains parent task accounting after the isolated provider wrapper. */
  transformRuntime?: SubagentRuntimeTransform;
  thinkingLevel: ThinkingLevel;
  systemPrompt: string;
  tools: AgentTool[];
  /** Already-sanitized, child-owned fork transcript. */
  initialMessages?: AgentMessage[];
  /**
   * Warm parent prefix for cache-preserving `"full"` fork (Slice C4).
   * When present, every provider request replays the parent's prefix-shaping
   * options with forced `cacheRetention: "short"` and `disableContinuation: true`,
   * and child tool declarations stay byte-identical to `spec.tools` (no extra
   * `vcc_recall` tool appended).
   */
  cachedForkPrefix?: SideCallPrefix;
  beforeToolCall?: (
    context: BeforeToolCallContext,
    signal?: AbortSignal,
  ) => Promise<BeforeToolCallResult | undefined>;
  /** Host-owned budget transition; may remove tools for a final report. */
  prepareNextTurnWithContext?: AgentOptions["prepareNextTurnWithContext"];
  finishTurn?: AgentOptions["finishTurn"];
  onStarting?: () => void;
}

export interface SubagentRuntimeChild {
  childId: string;
  sessionId: string;
  agent: Pick<PiAgentRuntimeHarness, "state" | "signal" | "subscribe">;
  prompt(input: string): Promise<PiRuntimeTerminalOutcome>;
  /** Deliver sanitized steering guidance to a live child between tool calls/turns. */
  steer?(instruction: string): void;
  /** Queue a sanitized follow-up prompt on a live child after its current turn. */
  followUp?(instruction: string): void;
  /** Temporarily yield the real provider inference slot while a nested batch runs. */
  withoutInferenceLease?<T>(operation: () => Promise<T>): Promise<T>;
  /** Quarantine this deployment after cancellation grace expires. */
  markCleanupPending?(): void;
  cancel(reason?: Error): void;
}

interface RegisteredSubagentChild {
  runId?: string;
  agent: PiAgentRuntimeHarness;
  cancellation: AbortController;
  completion: Promise<PiRuntimeTerminalOutcome> | null;
  closed: boolean;
  providerResponseReceived: boolean;
  authority: SubagentRuntimeAuthority;
  execution: SubagentConcurrencyLane;
  deployment: SubagentDeployment;
  releaseInference?: () => void;
  yieldingInference: boolean;
  cleanupPending: boolean;
}

export interface SubagentRuntimeRegistryOptions {
  /** Failure-injection seam; production lets the shared facade own its default. */
  appendSessionMessages?: NonNullable<PiRuntimeSessionBinding["appendMessages"]>;
  onPiJournalError?: (error: unknown) => void;
  recordCompactionUsage?: (
    message: AssistantMessage,
    runtime: ResolvedModelRuntime,
  ) => void | Promise<void>;
  /** Production-only provider-request process boundary; tests may inject a fake. */
  inferenceIsolation?: SubagentInferenceIsolation;
  /** Separate crash-safe tool-effect journal; omitted by isolated unit registries. */
  effectStore?: PiRuntimeEffectStore;
  /** Waits out provider usage limits for the parent chat; omitted by unit registries. */
  usageLimits?: (
    owner: UsageLimitOwner,
    providerLabel: string,
    extra: { observeFetch: boolean },
  ) => UsageLimitStreamOptions;
  /** Counts the child's spending toward the parent chat's limit; omitted by unit registries. */
  spending?: SpendingMeterOptions["spending"];
}

function childIdentity(
  groupId: string,
  requestedChildId?: string,
): { childId: string; sessionId: string } {
  const nonce = requestedChildId?.replace(/^child-/u, "") || randomUUID();
  return {
    childId: `child-${nonce}`,
    sessionId: `subagent:${groupId}:${nonce}`,
  };
}

function boundedSettlement(
  promises: readonly Promise<unknown>[],
  graceMs: number,
): Promise<boolean> {
  if (promises.length === 0) return Promise.resolve(true);
  return new Promise<boolean>((resolve) => {
    let settled = false;
    const finish = (completed: boolean) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      resolve(completed);
    };
    const timer = setTimeout(() => finish(false), Math.max(0, graceMs));
    void Promise.allSettled(promises).then(() => finish(true));
  });
}

/**
 * Owns every in-process child Agent so application shutdown has one complete,
 * inspectable cancellation boundary.
 */
export class SubagentRuntimeRegistry {
  private readonly children = new Map<string, RegisteredSubagentChild>();
  private readonly concurrency: SubagentConcurrencyGate;
  private readonly appendSessionMessages?: NonNullable<PiRuntimeSessionBinding["appendMessages"]>;
  private readonly onPiJournalError: (error: unknown) => void;
  private readonly recordCompactionUsage?: SubagentRuntimeRegistryOptions["recordCompactionUsage"];
  private readonly inferenceIsolation?: SubagentInferenceIsolation;
  private readonly effectStore?: PiRuntimeEffectStore;
  private usageLimits?: SubagentRuntimeRegistryOptions["usageLimits"];
  private spending?: SubagentRuntimeRegistryOptions["spending"];
  private reportRuntimeFault: (source: string) => void = () => {};
  private shuttingDown = false;
  private readonly quarantinedDeployments = new Set<SubagentDeployment>();

  constructor(
    private healthMetrics?: SubagentHealthMetricsSink,
    private readonly maxChildren = MAX_REGISTERED_SUBAGENT_CHILDREN,
    options: SubagentRuntimeRegistryOptions = {},
  ) {
    if (!Number.isInteger(maxChildren) || maxChildren < 1 || maxChildren > 1_024) {
      throw new Error("Invalid subagent runtime child limit.");
    }
    this.concurrency = new SubagentConcurrencyGate();
    this.appendSessionMessages = options.appendSessionMessages;
    this.onPiJournalError =
      options.onPiJournalError ??
      ((error) => {
        writeDevLog("error", "subagents", ["Could not append child Pi session messages.", error]);
      });
    this.recordCompactionUsage = options.recordCompactionUsage;
    this.inferenceIsolation = options.inferenceIsolation;
    this.effectStore = options.effectStore;
    this.usageLimits = options.usageLimits;
    this.spending = options.spending;
  }

  setHealthMetrics(healthMetrics: SubagentHealthMetricsSink): void {
    this.healthMetrics = healthMetrics;
  }

  /** The app's usage-limit waits and spending limits, bound by the Electron main process. */
  setLimits(limits: Pick<SubagentRuntimeRegistryOptions, "usageLimits" | "spending">): void {
    this.usageLimits = limits.usageLimits;
    this.spending = limits.spending;
  }

  setRuntimeFaultReporter(reporter: (source: string) => void): void {
    this.reportRuntimeFault = reporter;
  }

  /** Shared Electron inference isolation owner (shuts down cleanly on app quit). */
  getInferenceIsolation(): SubagentInferenceIsolation | undefined {
    return this.inferenceIsolation;
  }

  /**
   * The child's provider transport. Its requests wait out usage limits as the
   * parent chat's would; an isolated request process cannot take a recording
   * fetch, so only its response hook is read there.
   */
  private childStreamOptions(
    sessionId: string,
    childRuntime: ResolvedModelRuntime,
    spec: SubagentChildSpec,
    prefixes: SideCallPrefixLedger,
  ) {
    const options = buildAgentRuntimeOptions(sessionId, childRuntime);
    if (!options.streamFn || isAcpHarnessProvider(spec.runtime.provider.id))
      return { agentOptions: options, keepsPrefix: false };
    const owner = { kind: "chat", id: spec.authority.chatId } as const;
    // A task-owned transform records this request under its frozen Bot/root
    // scopes; the ordinary foreground-chat meter would count it a second time.
    const spending = spec.transformRuntime ? undefined : this.spending;
    const spendingMeter = spending
      ? createSpendingMeter({
          spending,
          owner,
          refuse: true,
          counts: () =>
            spendCounts({
              local: isLocalProviderDeployment(spec.runtime.provider),
              provider: spec.runtime.provider,
              models: spec.runtime.models,
            }),
        })
      : undefined;
    const beforeSendRefusal =
      spending && spendingMeter
        ? async () => {
            await spendingMeter.settled();
            return spending.refusal(owner);
          }
        : undefined;
    let streamFn = options.streamFn;
    if (spec.cachedForkPrefix) {
      const forkPrefix = spec.cachedForkPrefix;
      const baseStream = streamFn;
      streamFn = (model, context, requestOptions) =>
        baseStream(model, context, cachedForkStreamOptions(forkPrefix, requestOptions));
    }
    if (this.usageLimits) {
      const limits = this.usageLimits(owner, spec.runtime.provider.label, {
        observeFetch: childRuntime === spec.runtime,
      });
      streamFn = withUsageLimitWait(
        streamFn,
        beforeSendRefusal
          ? {
              ...limits,
              beforeSendRefusal: async () => {
                // The cap or shared chat spending can change while this request waits.
                return (await limits.beforeSendRefusal?.()) ?? beforeSendRefusal();
              },
            }
          : limits,
      );
    }
    if (spendingMeter) {
      // A helper's spending is its chat's, including requests after a provider wait.
      streamFn = spendingMeter.wrap(streamFn);
    }
    // The child's compactions continue its own last request, as a chat's do.
    // A Bot helper keeps none, as a Bot chat keeps none.
    const keepsPrefix = !spec.transformRuntime;
    if (keepsPrefix)
      streamFn = withSideCallPrefixLedger(streamFn, { ledger: prefixes, chatKey: sessionId });
    return {
      agentOptions: { ...options, streamFn },
      spendingMeter,
      beforeSendRefusal,
      keepsPrefix,
    };
  }

  get activeCount(): number {
    return this.children.size;
  }

  isDeploymentQuarantined(deployment: SubagentDeployment): boolean {
    return this.quarantinedDeployments.has(deployment);
  }

  create(spec: SubagentChildSpec): SubagentRuntimeChild {
    if (this.shuttingDown) throw new Error("Subagent runtime is shutting down.");
    if (this.children.size >= this.maxChildren) {
      throw new Error("The app-wide subagent runtime limit was reached.");
    }
    if (!spec.authority.generationId || !spec.authority.chatId || !spec.authority.workspaceId) {
      throw new Error("Subagent runtime authority is incomplete.");
    }
    const execution: SubagentConcurrencyLane = spec.execution ?? "foreground";
    if (execution !== "foreground" && execution !== "background") {
      throw new Error("Invalid subagent execution lane.");
    }
    const deployment: SubagentDeployment = isLocalProviderDeployment(spec.runtime.provider)
      ? "local"
      : "hosted";
    if (this.quarantinedDeployments.has(deployment)) {
      throw new Error(
        `The ${deployment} subagent runtime is waiting for an unresponsive request to settle.`,
      );
    }
    const { childId, sessionId } = childIdentity(spec.groupId, spec.childId);
    if (this.children.has(childId)) throw new Error("Subagent child identity was reused.");
    const entryRef: { current?: RegisteredSubagentChild } = {};
    const isolatedRuntime =
      this.inferenceIsolation?.wrap(spec.runtime, {
        runId: spec.runId ?? childId,
        generationId: spec.authority.generationId,
        childId,
      }) ?? spec.runtime;
    const childRuntime =
      spec.transformRuntime?.(isolatedRuntime, { childId, runId: spec.runId ?? childId }) ??
      isolatedRuntime;
    if (
      childRuntime.provider.id !== spec.runtime.provider.id ||
      childRuntime.model.provider !== spec.runtime.model.provider ||
      childRuntime.model.id !== spec.runtime.model.id
    )
      throw new Error("A child runtime transform cannot switch its admitted model.");
    // One child, one session: its ledger holds only its own last request and goes with it.
    const prefixes = createSideCallPrefixLedger({ maxChats: 1 });
    const { agentOptions, spendingMeter, beforeSendRefusal, keepsPrefix } = this.childStreamOptions(
      sessionId,
      childRuntime,
      spec,
      prefixes,
    );
    const budget = resolveCompactionModelBudget(
      spec.compactionModelOverrides,
      childRuntime.model,
      spec.compactionEngine,
    );
    const inputReserveTokens = configuredCompactionReserveTokens(
      spec.compactionModelOverrides,
      childRuntime.model,
      spec.compactionEngine,
    );
    const fallbackCachedSystemPrompt =
      spec.cachedForkPrefix &&
      typeof (spec.cachedForkPrefix.context as { systemPrompt?: unknown }).systemPrompt === "string"
        ? ((spec.cachedForkPrefix.context as { systemPrompt?: string }).systemPrompt ?? "")
        : "";
    const effectiveSystemPrompt =
      spec.cachedForkPrefix && spec.initialMessages
        ? getCurrentSystemPrompt(
            spec.initialMessages as Parameters<typeof getCurrentSystemPrompt>[0],
          ) ||
          fallbackCachedSystemPrompt ||
          spec.systemPrompt
        : spec.systemPrompt;
    const mediaRoute = mediaRouteForModel(childRuntime.model);
    const contextOptions = {
      compactionReserveTokens: inputReserveTokens,
      contextWindow: childRuntime.model.contextWindow,
      systemPrompt: effectiveSystemPrompt,
      tools: spec.tools,
      supportsImages: childRuntime.model.input.includes("image"),
      providerId: childRuntime.model.provider,
      modelId: childRuntime.model.id,
      mediaLimits: () => defaultMediaLimitStore.limitsFor(sessionId, mediaRoute),
    };
    const sessionPromise = createInMemoryPiSession(sessionId);
    const cancellation = new AbortController();
    const compactionOptions = {
      engine: spec.compactionEngine,
      settings: budget,
      models: createPiCompactionModels(
        childRuntime,
        async (message) => {
          spendingMeter?.count(message);
          await spendingMeter?.settled();
          await this.recordCompactionUsage?.(message, spec.runtime);
        },
        beforeSendRefusal,
      ),
      model: childRuntime.model,
      thinkingLevel: spec.thinkingLevel,
      signal: cancellation.signal,
      consumeHostFailure: childRuntime.consumeIsolatedHostFailure,
      mediaLimits: defaultMediaLimitStore,
      mediaSessionId: sessionId,
      ...(keepsPrefix ? { cachedPrefix: () => prefixes.latest(sessionId) } : {}),
    };
    // Preserve exact parent tool declarations for cache-preserving `"full"` forks
    // so Pi's `declareToolChanges` emits zero tool diffs on the wire.
    const childTools = spec.cachedForkPrefix
      ? [...spec.tools]
      : [...spec.tools, createVccRecallTool(() => sessionPromise)];
    contextOptions.tools = childTools;
    assertGenerationContextCapacity(contextOptions);
    const agent = new PiAgentRuntimeHarness({
      models: childRuntime.models,
      identity: {
        runId: spec.runId ?? childId,
        sessionId,
        lane: "child",
        parentRunId: spec.authority.generationId,
      },
      onFault: ({ source, extensionId }) => {
        this.reportRuntimeFault(source);
        if (extensionId) {
          writeDevLog("error", "subagents", [
            `Pi child extension fault (${source}:${extensionId}).`,
          ]);
        }
      },
      ...agentOptions,
      convertToLlm,
      transformContext: createGenerationContextTransform(contextOptions),
      durability: {
        session: sessionPromise,
        initialMessages: spec.initialMessages,
        compaction: compactionOptions,
        compactionReserveTokens: inputReserveTokens,
        ...(this.appendSessionMessages ? { appendMessages: this.appendSessionMessages } : {}),
        signal: cancellation.signal,
        ...(this.effectStore
          ? { effects: { store: this.effectStore, chatId: spec.authority.chatId } }
          : {}),
        onJournalError: (error) => this.onPiJournalError(error),
      },
      // This is the first point at which Pi has received an actual provider
      // response for this child. It deliberately carries no response content,
      // headers, model metadata, or identity beyond the already-owned entry.
      onResponse: () => {
        if (entryRef.current) entryRef.current.providerResponseReceived = true;
      },
      beforeToolCall: spec.beforeToolCall,
      prepareNextTurnWithContext: spec.prepareNextTurnWithContext,
      finishTurn: spec.finishTurn,
      initialState: {
        systemPrompt: effectiveSystemPrompt,
        model: childRuntime.model,
        thinkingLevel: spec.thinkingLevel,
        tools: childTools,
        messages: spec.initialMessages ?? [],
      },
    });
    const entry: RegisteredSubagentChild = {
      ...(spec.runId ? { runId: spec.runId } : {}),
      agent,
      cancellation,
      completion: null,
      closed: false,
      providerResponseReceived: false,
      authority: { ...spec.authority },
      execution,
      deployment,
      yieldingInference: false,
      cleanupPending: false,
    };
    entryRef.current = entry;
    this.children.set(childId, entry);

    const cancel = (reason = new Error("Subagent task cancelled.")) => {
      if (!entry.cancellation.signal.aborted) entry.cancellation.abort(reason);
      agent.abort();
      if (!entry.completion) this.children.delete(childId);
    };
    const deliverLiveInstruction = (kind: "steer" | "followUp", instruction: string): void => {
      if (
        this.shuttingDown ||
        entry.closed ||
        entry.cancellation.signal.aborted ||
        !entry.completion ||
        !this.children.has(childId)
      ) {
        throw new Error("Subagent child is not active for guidance.");
      }
      if (
        typeof instruction !== "string" ||
        instruction.length === 0 ||
        instruction.length > MAX_SUBAGENT_CHILD_STEER_CHARS ||
        instruction.includes("\0")
      ) {
        throw new Error("Invalid subagent guidance instruction.");
      }
      const safe = sanitizeSubagentText(instruction);
      if (!safe.trim()) throw new Error("Invalid subagent guidance instruction.");
      const message: AgentMessage = {
        role: "user",
        content: [{ type: "text", text: safe }],
        timestamp: Date.now(),
      };
      const receipt = kind === "steer" ? agent.queueSteer(message) : agent.queueFollowUp(message);
      if (!receipt.accepted) {
        throw new Error(`Subagent child could not accept ${kind} guidance (${receipt.reason}).`);
      }
    };
    const publicAgent: SubagentRuntimeChild["agent"] = {
      get state() {
        return agent.state;
      },
      get signal() {
        return agent.signal;
      },
      subscribe: (listener) => agent.subscribe(listener),
    };

    return {
      childId,
      sessionId,
      agent: publicAgent,
      prompt: async (input) => {
        if (this.shuttingDown || entry.closed || entry.cancellation.signal.aborted) {
          throw entry.cancellation.signal.reason instanceof Error
            ? entry.cancellation.signal.reason
            : new Error("Subagent runtime is shutting down.");
        }
        if (entry.completion) throw new Error("Subagent child has already started.");
        const completion = (async (): Promise<PiRuntimeTerminalOutcome> => {
          try {
            const userMessage: AgentMessage = {
              role: "user",
              content: [{ type: "text", text: input }],
              timestamp: Date.now(),
            };
            entry.releaseInference = await this.concurrency.acquire(
              deployment,
              entry.cancellation.signal,
              entry.execution,
            );
            if (this.shuttingDown || entry.closed || entry.cancellation.signal.aborted) {
              throw entry.cancellation.signal.reason instanceof Error
                ? entry.cancellation.signal.reason
                : new Error("Subagent runtime is shutting down.");
            }
            try {
              this.healthMetrics?.started(this.concurrency.activeCount);
            } catch {
              // Aggregate health evidence cannot affect child execution.
            }
            spec.onStarting?.();
            return await agent.runManaged({
              kind: "append-and-run",
              message: userMessage,
            });
          } finally {
            entry.releaseInference?.();
            entry.releaseInference = undefined;
          }
        })();
        entry.completion = completion;
        try {
          return await completion;
        } finally {
          this.children.delete(childId);
          if (
            entry.cleanupPending &&
            ![...this.children.values()].some(
              (candidate) => candidate.cleanupPending && candidate.deployment === deployment,
            )
          ) {
            this.quarantinedDeployments.delete(deployment);
          }
        }
      },
      steer: (instruction) => deliverLiveInstruction("steer", instruction),
      followUp: (instruction) => deliverLiveInstruction("followUp", instruction),
      withoutInferenceLease: async <T>(operation: () => Promise<T>): Promise<T> => {
        if (
          !entry.completion ||
          entry.closed ||
          entry.cancellation.signal.aborted ||
          !entry.releaseInference ||
          entry.yieldingInference
        ) {
          throw new Error("Subagent inference capacity cannot be yielded in this state.");
        }
        entry.yieldingInference = true;
        entry.releaseInference();
        entry.releaseInference = undefined;
        try {
          return await operation();
        } finally {
          try {
            if (!entry.closed && !entry.cancellation.signal.aborted && !this.shuttingDown) {
              entry.releaseInference = await this.concurrency.acquire(
                entry.deployment,
                entry.cancellation.signal,
                entry.execution,
              );
            }
          } finally {
            entry.yieldingInference = false;
          }
        }
      },
      markCleanupPending: () => {
        if (entry.closed || !entry.completion) return;
        entry.cleanupPending = true;
        this.quarantinedDeployments.add(deployment);
      },
      cancel,
    };
  }

  abortAll(): void {
    for (const [childId, entry] of this.children) {
      if (!entry.cancellation.signal.aborted) {
        entry.cancellation.abort(new Error("Subagent task cancelled."));
      }
      entry.agent.abort();
      if (!entry.completion) this.children.delete(childId);
    }
  }

  private abortMatching(
    matches: (authority: SubagentRuntimeAuthority, execution: SubagentConcurrencyLane) => boolean,
    reason: Error,
  ): void {
    for (const [childId, entry] of this.children) {
      if (!matches(entry.authority, entry.execution)) continue;
      if (!entry.cancellation.signal.aborted) entry.cancellation.abort(reason);
      entry.agent.abort();
      if (!entry.completion) this.children.delete(childId);
    }
  }

  private hasMatching(
    matches: (authority: SubagentRuntimeAuthority, execution: SubagentConcurrencyLane) => boolean,
  ): boolean {
    return [...this.children.values()].some((entry) => matches(entry.authority, entry.execution));
  }

  abortWorkspace(workspaceId: string): void {
    this.abortMatching(
      (authority) => authority.workspaceId === workspaceId,
      new Error("The subagent workspace is changing."),
    );
  }

  hasWorkspaceChildren(workspaceId: string): boolean {
    return this.hasMatching((authority) => authority.workspaceId === workspaceId);
  }

  abortChat(chatId: string): void {
    this.abortMatching(
      (authority) => authority.chatId === chatId,
      new Error("The subagent chat is being deleted."),
    );
  }

  hasChatChildren(chatId: string): boolean {
    return this.hasMatching((authority) => authority.chatId === chatId);
  }

  /**
   * Foreground children that can still act for this chat. A cancelled child that
   * has not drained yet is excluded, and detached background children are
   * excluded so they never hold the parent chat's turn or block new user sends.
   */
  hasLiveChatChildren(chatId: string): boolean {
    return [...this.children.values()].some(
      (entry) =>
        entry.execution !== "background" &&
        entry.authority.chatId === chatId &&
        !entry.cancellation.signal.aborted,
    );
  }

  /** True only once a child has crossed Pi's actual provider-response boundary. */
  hasChatProviderResponse(chatId: string): boolean {
    return [...this.children.values()].some(
      (entry) => entry.authority.chatId === chatId && entry.providerResponseReceived,
    );
  }

  hasGenerationChildren(generationId: string): boolean {
    return this.hasMatching((authority) => authority.generationId === generationId);
  }

  abortGeneration(generationId: string): void {
    this.abortMatching(
      (authority, execution) =>
        execution !== "background" && authority.generationId === generationId,
      new Error("The parent generation was cancelled."),
    );
  }

  /**
   * Transition an active foreground child into the background execution lane so
   * parent-turn completion and `abortGeneration` no longer abort it, while
   * `abortChat`, `abortWorkspace`, and `shutdown` still terminate it.
   */
  detachToBackground(
    scope: { readonly chatId: string; readonly workspaceId: string },
    runId: string,
  ): boolean {
    for (const entry of this.children.values()) {
      if (
        entry.runId === runId &&
        entry.authority.chatId === scope.chatId &&
        entry.authority.workspaceId === scope.workspaceId &&
        entry.execution === "foreground" &&
        !entry.closed &&
        !entry.cancellation.signal.aborted
      ) {
        entry.execution = "background";
        return true;
      }
    }
    return false;
  }

  /**
   * Roll back `detachToBackground` if background launch fails before handing
   * the child over to the background coordinator.
   */
  reattachToForeground(
    scope: { readonly chatId: string; readonly workspaceId: string },
    runId: string,
  ): boolean {
    for (const entry of this.children.values()) {
      if (
        entry.runId === runId &&
        entry.authority.chatId === scope.chatId &&
        entry.authority.workspaceId === scope.workspaceId &&
        entry.execution === "background" &&
        !entry.closed
      ) {
        entry.execution = "foreground";
        return true;
      }
    }
    return false;
  }

  async shutdown(graceMs = DEFAULT_SHUTDOWN_GRACE_MS): Promise<boolean> {
    this.shuttingDown = true;
    const entries = [...this.children.values()];
    this.concurrency.close();
    for (const entry of entries) {
      entry.closed = true;
      if (!entry.cancellation.signal.aborted) {
        entry.cancellation.abort(new Error("Subagent runtime is shutting down."));
      }
      entry.agent.abort();
    }
    let isolationClean = true;
    const isolationShutdown = this.inferenceIsolation
      ? this.inferenceIsolation.shutdown().then((clean) => {
          isolationClean = clean;
        })
      : undefined;
    const settled = await boundedSettlement(
      [
        ...entries.map(({ agent, completion }) => completion ?? agent.waitForIdle()),
        ...(isolationShutdown ? [isolationShutdown] : []),
      ],
      graceMs,
    );
    if (!settled || !isolationClean) {
      try {
        this.healthMetrics?.cleanupFailed();
      } catch {
        // Aggregate health evidence cannot affect shutdown authority.
      }
      return false;
    }
    for (const { agent } of entries) agent.reset();
    this.children.clear();
    return true;
  }
}

export const subagentRuntimeRegistry = new SubagentRuntimeRegistry(undefined, undefined, {
  inferenceIsolation: new ElectronSubagentInferenceIsolation(),
  effectStore: piRuntimeEffectStore,
  recordCompactionUsage: async (message, runtime) => {
    const [{ assistantUsageRecord }, { usageStore }] = await Promise.all([
      import("../usage-accounting.js"),
      import("../usage-store.js"),
    ]);
    await usageStore.record(
      assistantUsageRecord({
        message,
        provider: runtime.provider,
        model: runtime.model,
        source: "compaction",
      }),
    );
  },
});

import { registerLoadedSubsystem } from "../../loaded-subsystems.js";
registerLoadedSubsystem("subagentRuntimeRegistry", subagentRuntimeRegistry);
