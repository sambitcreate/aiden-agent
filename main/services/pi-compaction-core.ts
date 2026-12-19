import { createHash } from "node:crypto";
import { compactionEngineFrom, type CompactionEngine } from "../../renderer/shared/compaction.js";
import { compileVccInWorker } from "./pi-vcc/worker-client.js";
import { VccError } from "./pi-vcc/errors.js";
import { writeDiagnosticEvent } from "./diagnostic-journal.js";
import { type AgentMessage, type ThinkingLevel } from "@earendil-works/pi-agent-core";
import {
  DEFAULT_COMPACTION_SETTINGS,
  CompactionError,
  calculateContextTokens,
  compact,
  createBranchSummaryMessage,
  createCompactionSummaryMessage,
  estimateContextTokens,
  estimateTokens,
  prepareCompaction,
  shouldCompact,
  uuidv7,
  TODO_CONTEXT,
  withAbortSignal,
  type CompactionSettings,
  type CompactionPreparation,
  type CompactResult,
} from "./pi-legacy-harness.js";
import {
  isContextOverflow,
  isRetryableAssistantError,
  type AssistantMessage,
  type AssistantMessageEventStream,
  type Api,
  type Model,
  type Models,
  type RetryCallbacks,
  type RetryPolicy,
  type Usage,
  type UserMessage,
  normalizeContext,
} from "@earendil-works/pi-ai";
import type { ResolvedModelRuntime } from "./model-runtime-core.js";
import { withPromptCacheBreakpoints } from "./prompt-cache-breakpoints.js";
import {
  isModelCallTimeout,
  MODEL_CALL_RETRY_POLICY,
  MODEL_CALL_TIMEOUT_MAX_RETRIES,
  modelCallRetryDelayMs,
} from "./model-call-retry.js";
import {
  classifyMediaRejection,
  MAX_MEDIA_RECOVERY_RETRIES,
  MediaLimitStore,
  mediaRouteForModel,
  type MediaRouteKey,
} from "./media-limit.js";
import {
  measureInlineMedia,
  SCREENSHOT_TOOL_NOTES,
  trimScreenshots,
  type ScreenshotTrimLimits,
} from "./screenshot-trimming.js";
import { modelRetainsSystemUpdates, retainedTailSystemTokens } from "./generation-context.js";
import {
  memoryFactLinesInBranch,
  withoutMemoryFacts,
  withoutMemoryFactsBranch,
  withoutStatedMemoryFacts,
} from "./chat-frozen-state.js";
import {
  memoryFactLinesIn,
  sideCallContinuation,
  sideCallModelKey,
  type ApprovedMemoryFacts,
  type SideCallPrefix,
} from "./side-call-prefix.js";
import type {
  CompactionPrecomputeSnapshot,
  CompactionPrecomputes,
} from "./compaction-precompute.js";
import { isUsageLimitFailure } from "./usage-limit-core.js";
import type { PiSessionEntry, PiSessionPort } from "./pi-session-port.js";

export type PiCompactionReason = "threshold" | "overflow" | "manual";

export interface PiCompactionDetails {
  engine?: CompactionEngine;
  version?: number;
  readFiles: string[];
  modifiedFiles: string[];
}

export interface PiCompactionResult {
  engine?: CompactionEngine;
  durationMs?: number;
  summary: string;
  retainedTail: AgentMessage[];
  tokensBefore: number;
  estimatedTokensAfter: number;
  usage?: Usage;
  details?: PiCompactionDetails;
}

export type PiCompactionEvent =
  | { type: "start"; reason: PiCompactionReason }
  | {
      type: "end";
      reason: PiCompactionReason;
      result?: PiCompactionResult;
      aborted: boolean;
      willRetry: boolean;
      errorMessage?: string;
    };

export interface PiCompactionCheckResult {
  compacted: boolean;
  shouldRetry: boolean;
  /** True when staged media recovery tightened learned media bounds for a retry. */
  mediaRecovery?: boolean;
  /** The checked assistant was removed from the durable branch. */
  assistantAbandoned?: boolean;
  /** Pi-reconstructed state to install on the live Agent after compaction. */
  messages?: AgentMessage[];
  errorMessage?: string;
  failureCode?:
    | "context-overflow"
    | "retry-exhausted"
    | "compaction-failed"
    | "host-inference"
    | "host-policy"
    | "session-failed"
    | "unsafe-rollback";
  retryDelayMs?: number;
  /** The try a provider retry starts (2 for the first retry), out of `maxAttempts`. */
  retryAttempt?: number;
  maxAttempts?: number;
}

export interface PiCompactionCoordinatorOptions {
  engine?: CompactionEngine;
  /** Deterministic seam for worker failure/cancellation tests. */
  compileVcc?: typeof compileVccInWorker;
  session: PiSessionPort;
  models: Models;
  model: ResolvedModelRuntime["model"];
  thinkingLevel: ThinkingLevel;
  consumeHostFailure?: () => "inference" | "policy" | undefined;
  settings?: Partial<CompactionSettings>;
  signal?: AbortSignal;
  onEvent?: (event: PiCompactionEvent) => void;
  /**
   * Asked once each compaction starts, after its `start` event, for extra
   * summary instructions (a chat's PreCompact hooks). It must bound its own
   * wait; a throw or no text adds none, and the local engine only observes.
   */
  summaryInstructions?: (
    reason: PiCompactionReason,
    signal: AbortSignal,
  ) => Promise<string | undefined>;
  /**
   * Whether `summaryInstructions` can add anything now (the chat has a
   * PreCompact hook). Without it, a set `summaryInstructions` counts as
   * configured. A background summary is never written while it is.
   */
  hasSummaryInstructions?: () => boolean;
  /** Retries and backoff for transient provider/transport failures. */
  providerRetry?: RetryPolicy;
  /** Current-Pi-compatible retry policy for each standalone hidden summary request. */
  summaryRetry?: RetryPolicy;
  /** Native Pi retry lifecycle callbacks for the isolated summary request. */
  summaryRetryCallbacks?: RetryCallbacks;
  /**
   * The chat's last foreground request (see side-call-prefix). When the
   * journal still ends at its reply, a threshold or manual summary is sent
   * as its continuation, so the provider reads the prefix it already cached.
   * Overflow and the local engine never use it.
   */
  cachedPrefix?: () => Promise<SideCallPrefix | undefined>;
  /**
   * The memory fact lines the chat may be told now. A summary is written on
   * the cached prefix only when there are none and the prefix states none,
   * since a paraphrase of a fact cannot be filtered out of the reply.
   */
  approvedMemoryFacts?: ApprovedMemoryFacts;
  /**
   * Every memory fact line the journal itself holds, when `session` reads it
   * with removed facts projected out (`withoutForgottenFactsSession`). A
   * summary may restate none of them either: chat text can still state a
   * fact the person removed, and the projected branch no longer names it.
   */
  journalMemoryFacts?: () => Promise<readonly string[]>;
  /**
   * Background summaries for an attended chat whose turn ends close to its
   * trigger. One is stored only when compaction is due and the chat has only
   * been appended to since; see compaction-precompute.
   */
  precompute?: {
    registry: CompactionPrecomputes;
    chatKey: string;
    /**
     * Whether a summary may start now: the chat is attended and generating,
     * and under its spending limit.
     */
    allowed: () => boolean | Promise<boolean>;
    /** Share of the trigger at which one starts. Defaults to 0.8. */
    fraction?: number;
  };
  /** In-memory store for learned per-route and per-session media limits. */
  mediaLimits?: MediaLimitStore;
  /** Session/chat identifier scoping learned fallback media bounds. */
  mediaSessionId?: string;
}

/**
 * The instruction a cached-prefix summary appends as the last user message.
 * It asks for Pi's checkpoint format and for no memory fact; the reply is
 * still filtered before anything is stored.
 */
export function cachedPrefixSummaryInstruction(customInstructions?: string): string {
  const lines = [
    "Stop here and write a checkpoint summary of this conversation so far, for another assistant that will continue the work. Do not answer or continue the conversation and do not call any tool: reply with the summary only.",
    "",
    "Use this EXACT format:",
    "",
    "## Goal",
    "[What is the user trying to accomplish? Can be multiple items if the session covers different tasks.]",
    "",
    "## Constraints & Preferences",
    "- [Any constraints, preferences, reply language, or requirements mentioned or used by the user]",
    '- [Or "(none)" if none were mentioned]',
    "",
    "## Progress",
    "### Done",
    "- [x] [Completed tasks/changes]",
    "",
    "### In Progress",
    "- [ ] [Current work]",
    "",
    "### Blocked",
    "- [Issues preventing progress, if any]",
    "",
    "## Key Decisions",
    "- **[Decision]**: [Brief rationale]",
    "",
    "## Next Steps",
    "1. [Ordered list of what should happen next]",
    "",
    "## Critical Context",
    "- [Any data, examples, or references needed to continue]",
    '- [Or "(none)" if not applicable]',
    "",
    "Keep each section concise. Preserve exact file paths, function names, and error messages. Note and preserve the user's reply language so the continuing assistant responds in the same language. Include what any earlier summary in the conversation records. The latest messages stay in the conversation word for word after this summary.",
    "",
    "Do not restate memory: leave out every `[memory:...]` line and every fact from the person's saved memory. The assistant is told the current memory separately.",
  ];
  if (customInstructions) lines.push("", `Additional focus: ${customInstructions}`);
  return lines.join("\n");
}

/** Pi's file lists for a checkpoint: read-only files, then modified ones. */
function checkpointFileLists(fileOps: CachedPrefixSummaryRequest["fileOps"]) {
  const modified = new Set([...fileOps.edited, ...fileOps.written]);
  const readFiles = [...fileOps.read].filter((file) => !modified.has(file)).sort();
  const modifiedFiles = [...modified].sort();
  const sections: string[] = [];
  if (readFiles.length > 0) sections.push(`<read-files>\n${readFiles.join("\n")}\n</read-files>`);
  if (modifiedFiles.length > 0)
    sections.push(`<modified-files>\n${modifiedFiles.join("\n")}\n</modified-files>`);
  return {
    readFiles,
    modifiedFiles,
    text: sections.length > 0 ? `\n\n${sections.join("\n\n")}` : "",
  };
}

function memoryKeyOf(lines: readonly string[]): string {
  return createHash("sha256")
    .update(JSON.stringify([...lines].sort()))
    .digest("hex");
}

/** Hash of the messages a request built from the journal would send. */
function contextKeyOf(messages: readonly AgentMessage[]): string {
  return createHash("sha256").update(JSON.stringify(messages)).digest("hex");
}

class MemoryFactInSummaryError extends Error {
  constructor() {
    super("The compaction summary still stated a memory fact, so it was not stored.");
    this.name = "MemoryFactInSummaryError";
  }
}

class CompactionAbortedError extends Error {
  constructor() {
    super("Compaction was cancelled.");
    this.name = "CompactionAbortedError";
  }
}

/**
 * Whether a summary sent as `prefix`'s continuation covers everything the
 * next request would send: the prefix went to `model` with usage recorded,
 * and `messages` (the context the next request is built from) still ends at
 * the prefix's reply.
 */
export function prefixContinuesContext(
  prefix: SideCallPrefix | undefined,
  model: Model<Api>,
  messages: readonly AgentMessage[],
): prefix is SideCallPrefix {
  if (!prefix?.response.usage || prefix.modelKey !== sideCallModelKey(model)) return false;
  const tail = messages[messages.length - 1];
  const reply = prefix.response;
  return (
    tail?.role === "assistant" &&
    tail.timestamp === reply.timestamp &&
    tail.provider === reply.provider &&
    tail.model === reply.model &&
    tail.stopReason === reply.stopReason
  );
}

export interface CachedPrefixSummaryRequest {
  prefix: SideCallPrefix;
  model: Model<Api>;
  /** The files the summarized messages touched, listed after the summary as Pi lists them. */
  fileOps: { read: Iterable<string>; edited: Iterable<string>; written: Iterable<string> };
  reserveTokens: number;
  signal: AbortSignal;
  customInstructions?: string;
  /** The facts the chat may be told now; any approved fact sends the isolated request instead. */
  approvedMemoryFacts?: ApprovedMemoryFacts;
  complete(...args: Parameters<Models["completeSimple"]>): Promise<AssistantMessage>;
}

export interface CachedPrefixSummary {
  /** The summary with Pi's file lists appended. */
  summary: string;
  usage?: Usage;
  readFiles: string[];
  modifiedFiles: string[];
}

/**
 * One summary request sent as the prefix's continuation, at "short"
 * retention. Undefined, so the caller sends Pi's isolated and scrubbed
 * request instead, when the prefix states a memory fact or the chat may be
 * told one (a paraphrase could not be filtered out of the reply), when the
 * approved facts cannot be read, and when it would not fit, fails, is cut
 * off or calls a tool. Throws when `signal` aborts.
 */
export async function summaryOnCachedPrefix(
  request: CachedPrefixSummaryRequest,
): Promise<CachedPrefixSummary | undefined> {
  const { prefix, model, signal } = request;
  if (memoryFactLinesIn(prefix.context).length > 0) return undefined;
  try {
    if (((await request.approvedMemoryFacts?.()) ?? []).length > 0) return undefined;
  } catch {
    return undefined;
  }
  const maxTokens = Math.min(Math.floor(0.8 * request.reserveTokens), model.maxTokens);
  const instruction: UserMessage = {
    role: "user",
    content: [{ type: "text", text: cachedPrefixSummaryInstruction(request.customInstructions) }],
    timestamp: Date.now(),
  };
  const inputTokens = calculateContextTokens(prefix.response.usage) + estimateTokens(instruction);
  if (maxTokens <= 0 || inputTokens + maxTokens > model.contextWindow) return undefined;
  // The summary is never continued, so it writes the short cache even
  // when the parent paid for a longer one.
  const continuation = sideCallContinuation(prefix, [instruction], {
    signal,
    maxTokens,
    cacheRetention: "short",
  });
  let reply: AssistantMessage;
  try {
    reply = await request.complete(model, continuation.context, continuation.options);
  } catch {
    if (signal.aborted) throw new CompactionAbortedError();
    return undefined;
  }
  if (signal.aborted) throw new CompactionAbortedError();
  if (reply.stopReason !== "stop") return undefined;
  const summary = reply.content
    .flatMap((part) => (part.type === "text" ? [part.text] : []))
    .join("\n")
    .trim();
  if (!summary) return undefined;
  const files = checkpointFileLists(request.fileOps);
  return {
    summary: summary + files.text,
    ...(reply.usage ? { usage: reply.usage } : {}),
    readFiles: files.readFiles,
    modifiedFiles: files.modifiedFiles,
  };
}

class PiCompactionSessionError extends Error {
  constructor() {
    super("The Pi compaction journal operation failed.");
    this.name = "PiCompactionSessionError";
  }
}

export class CompactionSummaryBudgetError extends Error {
  readonly name = "CompactionSummaryBudgetError";

  constructor(
    readonly inputTokens: number,
    readonly outputTokens: number,
    readonly safetyTokens: number,
    readonly contextWindowTokens: number,
  ) {
    super(
      "Compaction summary exceeds the selected model context window; use a larger-context model to compact this history.",
    );
  }

  get overBudgetTokens(): number {
    return this.inputTokens + this.outputTokens + this.safetyTokens - this.contextWindowTokens;
  }
}

function budgetDiagnosticFields(error: CompactionSummaryBudgetError) {
  return {
    inputTokens: error.inputTokens,
    outputTokens: error.outputTokens,
    safetyTokens: error.safetyTokens,
    contextWindowTokens: error.contextWindowTokens,
    overBudgetTokens: error.overBudgetTokens,
  };
}

type CompactionRecoveryStage = "local-compiler" | "semantic-summary" | "checkpoint";

/**
 * Closed diagnostic fields for a failed compaction. The caught error's own
 * cause wins; an attempted budget recovery is reported through the recovery
 * stage and budget token counts, and is the top-level cause only when nothing
 * more specific is known.
 */
export function compactionFailureDiagnosticFields(input: {
  error: unknown;
  reason: string;
  sessionFailed: boolean;
  hostFailure?: "inference" | "policy";
  budgetFailure?: CompactionSummaryBudgetError;
  recoveryStage?: CompactionRecoveryStage;
}): Record<string, string | number> {
  const { error, hostFailure, budgetFailure, recoveryStage } = input;
  const budget = error instanceof CompactionSummaryBudgetError ? error : budgetFailure;
  return {
    compactionReason: input.reason,
    compactionFailure: input.sessionFailed
      ? "journal"
      : error instanceof CompactionSummaryBudgetError
        ? "summary-budget"
        : error instanceof CompactionError && error.code === "summarization_failed"
          ? "summary-provider"
          : error instanceof VccError
            ? "local-compiler"
            : hostFailure === "inference"
              ? "host-inference"
              : hostFailure === "policy"
                ? "host-policy"
                : budgetFailure
                  ? "budget-recovery"
                  : "other",
    ...(budget ? budgetDiagnosticFields(budget) : {}),
    ...(recoveryStage ? { recoveryStage } : {}),
    ...(error instanceof VccError ? { localCompilerCause: error.code } : {}),
  };
}

type RecoveryChannel = "history" | "turn-prefix";
const RECOVERY_REDUCTION_ATTEMPTS = 3;

function recoveryMessage(content: string): AgentMessage {
  return { role: "user", content, timestamp: Date.now() };
}

/** The Pi preparation whose single summary request covers only `channel`. */
function recoveryChannelRequest(
  channel: RecoveryChannel,
  messages: AgentMessage[],
  preparation: CompactionPreparation,
): CompactionPreparation {
  return channel === "history"
    ? { ...preparation, messagesToSummarize: messages, turnPrefixMessages: [], isSplitTurn: false }
    : { ...preparation, messagesToSummarize: [], turnPrefixMessages: messages, isSplitTurn: true };
}

/** One prepared compaction channel as a self-contained local-compiler input. */
function recoveryChannelInput(
  messages: readonly AgentMessage[],
  preparation: CompactionPreparation,
  contextWindow: number,
) {
  const branch: PiSessionEntry[] = messages.map((message, index) => ({
    type: "message",
    id: `budget-recovery:${index}`,
    seq: index,
    parentId: index === 0 ? null : `budget-recovery:${index - 1}`,
    timestamp: message.timestamp,
    message,
  }));
  return {
    branch,
    preparation: {
      ...preparation,
      messagesToSummarize: [...messages],
      turnPrefixMessages: [],
      isSplitTurn: false,
      retainedTail: [],
      previousSummary: undefined,
    },
    contextWindow,
  };
}

async function sessionOperation<T>(operation: () => Promise<T>): Promise<T> {
  try {
    return await operation();
  } catch {
    throw new PiCompactionSessionError();
  }
}

function latestCompaction(entries: Awaited<ReturnType<PiSessionPort["getBranch"]>>) {
  for (let index = entries.length - 1; index >= 0; index -= 1) {
    const entry = entries[index];
    if (entry.type === "compaction") return entry;
  }
  return undefined;
}

/** The messages an entry adds to a compaction's kept tail, as Pi's own cut maps them. */
function compactionMessageOf(entry: PiSessionEntry): AgentMessage[] {
  if (entry.type === "message") return [entry.message];
  if (entry.type === "branch_summary" && entry.summary) {
    return [createBranchSummaryMessage(entry.summary, entry.fromId, entry.timestamp)];
  }
  return [];
}

function estimatedMessageTokens(messages: readonly AgentMessage[]): number {
  return messages.reduce((total, message) => total + estimateTokens(message), 0);
}

function withoutRetryableAssistantTail(messages: readonly AgentMessage[]): AgentMessage[] {
  const tail = messages[messages.length - 1];
  return tail?.role === "assistant" && (tail.stopReason === "error" || tail.stopReason === "length")
    ? messages.slice(0, -1)
    : [...messages];
}

/**
 * Pi coding-agent's auto-compaction orchestration, expressed against the Pi
 * Core session APIs Aiden already ships. Cut points, prompts, summaries,
 * split-turn behavior, and context reconstruction remain owned by Pi Core.
 */
export class PiCompactionCoordinator {
  private readonly settings: CompactionSettings;
  private readonly mediaLimits: MediaLimitStore;
  private readonly mediaSessionId: string;
  private readonly mediaRoute: MediaRouteKey;
  private overflowRecoveryAttempted = false;
  /** Retries in the current run of failures; any answer that succeeds in between starts over. */
  private providerRetries = 0;
  private timeoutRetries = 0;
  private mediaRetries = 0;
  /**
   * When the failure behind the last retry started. A later answer means the
   * run moved on; timestamps survive compaction, unlike transcript positions.
   */
  private providerRetryFailedAt = 0;
  private activeAbortController?: AbortController;

  constructor(private readonly options: PiCompactionCoordinatorOptions) {
    this.mediaLimits = options.mediaLimits ?? new MediaLimitStore();
    this.mediaSessionId = options.mediaSessionId ?? "default";
    this.mediaRoute = mediaRouteForModel(options.model);
    this.settings = {
      ...DEFAULT_COMPACTION_SETTINGS,
      ...options.settings,
    };
    // Preserve Pi's defaults when both budgets fit. Small custom/local models
    // otherwise get a non-positive trigger or retain their entire input while
    // repeatedly adding summary checkpoints. Use the existing VCC bounds for
    // those infeasible pairs across every coordinator surface.
    if (
      options.engine === "vcc" ||
      this.settings.reserveTokens >= options.model.contextWindow ||
      this.settings.keepRecentTokens > options.model.contextWindow - this.settings.reserveTokens
    ) {
      this.settings.reserveTokens = Math.min(
        this.settings.reserveTokens,
        Math.floor(options.model.contextWindow / 4),
      );
      this.settings.keepRecentTokens = Math.min(
        this.settings.keepRecentTokens,
        Math.floor((options.model.contextWindow - this.settings.reserveTokens) / 2),
      );
    }
    if (this.settings.enabled && this.settings.reserveTokens < 2) {
      throw new Error("The selected model has insufficient output reserve for compaction.");
    }
  }

  abort(): void {
    this.activeAbortController?.abort();
  }

  /**
   * The chat's cached prefix when a summary can continue it: the same model,
   * and the journal's context still ends at the prefix's reply, so the
   * continuation covers everything the next request would send.
   */
  private async usablePrefix(
    contextMessages?: readonly AgentMessage[],
  ): Promise<SideCallPrefix | undefined> {
    if (!this.options.cachedPrefix || compactionEngineFrom(this.options.engine) === "vcc")
      return undefined;
    let prefix: SideCallPrefix | undefined;
    try {
      prefix = await this.options.cachedPrefix();
    } catch {
      return undefined;
    }
    if (!prefix?.response.usage || prefix.modelKey !== sideCallModelKey(this.options.model))
      return undefined;
    let messages: readonly AgentMessage[];
    try {
      messages = contextMessages ?? (await this.options.session.buildContext()).messages;
    } catch {
      return undefined;
    }
    return prefixContinuesContext(prefix, this.options.model, messages) ? prefix : undefined;
  }

  /** The memory fact lines the chat may be told now; none when the store cannot be read. */
  private async approvedFactLines(): Promise<readonly string[]> {
    try {
      return (await this.options.approvedMemoryFacts?.()) ?? [];
    } catch {
      return [];
    }
  }

  /** Hash of the approved memory fact lines; undefined when the store cannot be read. */
  private async memoryKey(): Promise<string | undefined> {
    try {
      return memoryKeyOf((await this.options.approvedMemoryFacts?.()) ?? []);
    } catch {
      return undefined;
    }
  }

  /** Whether summary instructions can add anything now; a failing check counts as yes. */
  private summaryInstructionsConfigured(): boolean {
    if (!this.options.summaryInstructions) return false;
    try {
      return this.options.hasSummaryInstructions?.() ?? true;
    } catch {
      return true;
    }
  }

  /**
   * One summary request sent as the prefix's continuation. Undefined, so the
   * caller sends Pi's isolated and scrubbed request instead, when the prefix
   * states a memory fact or the chat may be told one (a paraphrase could not
   * be filtered out of the reply), when the approved facts cannot be read,
   * and when it would not fit, fails, is cut off or calls a tool.
   */
  private async cachedSummary(
    prefix: SideCallPrefix,
    preparation: CompactionPreparation,
    signal: AbortSignal,
    customInstructions?: string,
  ): Promise<CompactResult | undefined> {
    const result = await summaryOnCachedPrefix({
      prefix,
      model: this.options.model,
      fileOps: preparation.fileOps,
      reserveTokens: this.settings.reserveTokens,
      signal,
      customInstructions,
      approvedMemoryFacts: this.options.approvedMemoryFacts ?? prefix.approvedMemoryFacts,
      complete: (model, context, options) =>
        this.options.models.completeSimple(model, context, options),
    });
    if (!result) return undefined;
    return {
      summary: result.summary,
      tokensBefore: preparation.tokensBefore,
      retainedTail: preparation.retainedTail,
      ...(result.usage ? { usage: result.usage } : {}),
      details: { readFiles: result.readFiles, modifiedFiles: result.modifiedFiles },
    };
  }

  /**
   * Whether the chat has only been appended to since `snapshot`: the same
   * model and approved facts, a branch that starts with the snapshot's
   * entries and holds no compaction after them, and a context that still
   * starts with the snapshot's messages.
   */
  private async appendedSince(
    snapshot: CompactionPrecomputeSnapshot,
    branch: readonly PiSessionEntry[],
    messages: readonly AgentMessage[],
  ): Promise<boolean> {
    if (snapshot.modelKey !== sideCallModelKey(this.options.model)) return false;
    if (branch.length < snapshot.branchIds.length) return false;
    if (snapshot.branchIds.some((id, index) => branch[index]?.id !== id)) return false;
    if (branch.slice(snapshot.branchIds.length).some((entry) => entry.type === "compaction"))
      return false;
    if (messages.length < snapshot.contextLength) return false;
    if (contextKeyOf(messages.slice(0, snapshot.contextLength)) !== snapshot.contextKey)
      return false;
    return (await this.memoryKey()) === snapshot.memoryKey;
  }

  /** Whether a background summary may be written or used for this chat at all. */
  private precomputes(): boolean {
    return Boolean(
      this.options.precompute &&
      this.settings.enabled &&
      !this.summaryInstructionsConfigured() &&
      compactionEngineFrom(this.options.engine) !== "vcc",
    );
  }

  /** The trigger, and the share of it past which a background summary starts. */
  private precomputeThresholds(): { trigger: number; start: number } {
    const trigger = this.options.model.contextWindow - this.settings.reserveTokens;
    return { trigger, start: trigger * (this.options.precompute?.fraction ?? 0.8) };
  }

  /**
   * After a turn ends close to the trigger, starts its summary in the
   * background on the cached prefix. Only the model call runs after this
   * returns; it never writes the journal. A chat whose summary is still
   * usable keeps it.
   */
  private async startPrecompute(contextTokens: number): Promise<void> {
    const precompute = this.options.precompute;
    if (!precompute || !this.precomputes()) return;
    if (contextTokens < this.precomputeThresholds().start || !(await precompute.allowed())) return;
    let branch;
    try {
      branch = await this.options.session.getBranch();
    } catch {
      return;
    }
    const prepared = prepareCompaction(branch, this.settings);
    const preparation = prepared.ok ? prepared.value : undefined;
    if (
      !preparation ||
      ![...preparation.messagesToSummarize, ...preparation.turnPrefixMessages].some(
        (message) => message.role !== "system",
      )
    ) {
      return;
    }
    let messages: readonly AgentMessage[];
    try {
      messages = (await this.options.session.buildContext(branch)).messages;
    } catch {
      return;
    }
    const existing = precompute.registry.current(precompute.chatKey);
    if (existing && (await this.appendedSince(existing, branch, messages))) return;
    const prefix = await this.usablePrefix(messages);
    const memoryKey = await this.memoryKey();
    if (!prefix || memoryKey === undefined || !(await precompute.allowed())) return;
    const snapshot: CompactionPrecomputeSnapshot = {
      branchIds: branch.map((entry) => entry.id),
      contextKey: contextKeyOf(messages),
      contextLength: messages.length,
      modelKey: prefix.modelKey,
      memoryKey,
      overheadTokens: this.requestOverheadTokens(prefix),
    };
    precompute.registry.start(precompute.chatKey, snapshot, (signal) =>
      this.cachedSummary(prefix, preparation, signal),
    );
  }

  /**
   * At a turn boundary, drops a background summary the chat moved away
   * from: an edit, a regenerate, a branch switch, a compaction, or another
   * model or memory. A follow-up only appends, so it keeps the summary.
   */
  private async discardStalePrecompute(): Promise<void> {
    const precompute = this.options.precompute;
    const snapshot = precompute?.registry.current(precompute.chatKey);
    if (!precompute || !snapshot) return;
    let usable = false;
    try {
      if (this.precomputes()) {
        const branch = await this.options.session.getBranch();
        usable = await this.appendedSince(
          snapshot,
          branch,
          (await this.options.session.buildContext(branch)).messages,
        );
      }
    } catch {
      usable = false;
    }
    if (!usable && precompute.registry.current(precompute.chatKey) === snapshot)
      precompute.registry.discard(precompute.chatKey);
  }

  /**
   * The prefix request's tokens besides its messages (system prompt and
   * tools): the provider's count less Pi's estimate of the messages, which
   * also absorbs that estimate's shortfall. Never below zero.
   */
  private requestOverheadTokens(prefix: SideCallPrefix): number {
    const messages = [...prefix.context.messages, prefix.response];
    const counted = prefix.response.usage ? calculateContextTokens(prefix.response.usage) : 0;
    const estimated =
      estimatedMessageTokens(messages) +
      retainedTailSystemTokens(messages, {
        retainsSystemUpdates: modelRetainsSystemUpdates(this.options.model),
      });
    return Math.max(0, counted - estimated);
  }

  /**
   * When compaction is due, takes the chat's finished background summary if
   * the chat has only been appended to since it started. Its summary replaces
   * the messages it covered, and everything after them joins its kept tail.
   * It is used only when that tail stays within twice the keep budget (at
   * most one keep budget of growth) and the compacted request, its summary,
   * tail and fixed overhead, lands below the share that starts a background
   * summary, so the chat does not compact again straight away. Anything
   * else, including one still being written, is dropped without a word: the
   * caller compacts as usual.
   */
  private async takePrecomputed(
    branch: readonly PiSessionEntry[],
    preparation: CompactionPreparation,
  ): Promise<CompactResult | undefined> {
    const precompute = this.options.precompute;
    if (!precompute) return undefined;
    const taken = precompute.registry.take(precompute.chatKey);
    if (!taken || !this.precomputes()) return undefined;
    try {
      const messages = (await this.options.session.buildContext(branch)).messages;
      if (!(await this.appendedSince(taken.snapshot, branch, messages))) return undefined;
    } catch {
      return undefined;
    }
    const retainedTail = [
      ...taken.result.retainedTail,
      ...branch.slice(taken.snapshot.branchIds.length).flatMap(compactionMessageOf),
    ];
    const { trigger, start } = this.precomputeThresholds();
    const keep = this.settings.keepRecentTokens;
    const tailTokens =
      estimatedMessageTokens(retainedTail) +
      retainedTailSystemTokens(retainedTail, {
        retainsSystemUpdates: modelRetainsSystemUpdates(this.options.model),
      });
    if (tailTokens > keep + Math.min(keep, Math.max(0, trigger - start))) return undefined;
    const summaryTokens = estimateTokens(
      createCompactionSummaryMessage(taken.result.summary, preparation.tokensBefore, Date.now()),
    );
    if (taken.snapshot.overheadTokens + summaryTokens + tailTokens >= start) return undefined;
    return { ...taken.result, retainedTail, tokensBefore: preparation.tokensBefore };
  }

  private isCurrentModel(message: AssistantMessage): boolean {
    return (
      message.provider === this.options.model.provider && message.model === this.options.model.id
    );
  }

  /**
   * Pi's anchored estimate prices system messages at zero. A model that keeps
   * later system messages is sent each one after the usage anchor in full.
   */
  private anchoredEstimateTokens(
    messages: readonly AgentMessage[],
    estimate: ReturnType<typeof estimateContextTokens>,
  ): number {
    if (estimate.lastUsageIndex === null) return estimate.tokens;
    return estimate.tokens + this.retainedSystemTokensAfter(messages, estimate.lastUsageIndex);
  }

  /**
   * Whole-transcript heuristic for a transcript without a current-model usage
   * anchor. A model that keeps later system messages is sent each one after
   * the leading head, which Pi's per-message estimate prices at zero.
   */
  private transcriptEstimateTokens(messages: readonly AgentMessage[]): number {
    const laterMessages = messages[0]?.role === "system" ? messages.slice(1) : messages;
    return (
      estimatedMessageTokens(messages) +
      retainedTailSystemTokens(laterMessages, {
        retainsSystemUpdates: modelRetainsSystemUpdates(this.options.model),
      })
    );
  }

  /** Tokens sent after a known usage anchor that the anchor's usage cannot include. */
  private retainedSystemTokensAfter(
    messages: readonly AgentMessage[],
    anchorIndex: number,
  ): number {
    return retainedTailSystemTokens(messages.slice(anchorIndex + 1), {
      retainsSystemUpdates: modelRetainsSystemUpdates(this.options.model),
    });
  }

  private projectMedia(
    messages: readonly AgentMessage[],
    limits: ScreenshotTrimLimits,
  ): readonly AgentMessage[] {
    if (!this.options.model.input.includes("image")) {
      return [];
    }
    return trimScreenshots(messages, SCREENSHOT_TOOL_NOTES, limits);
  }

  private resetProviderRetries(): void {
    this.providerRetries = 0;
    this.timeoutRetries = 0;
    this.providerRetryFailedAt = 0;
  }

  /** Pi resets overflow recovery when a new user prompt enters the agent; retries start over too. */
  beginPrompt(): void {
    this.overflowRecoveryAttempted = false;
    this.mediaRetries = 0;
    this.resetProviderRetries();
  }

  /** Compact the durable branch. A local-only checkpoint must never invoke a summary model. */
  async compact({ localOnly = false } = {}): Promise<PiCompactionCheckResult> {
    if (localOnly && this.options.engine !== "vcc") return { compacted: false, shouldRetry: false };
    return this.run("manual", false);
  }

  /** Compact the prior durable tail before a new user entry is appended. */
  async prepareForPrompt(): Promise<PiCompactionCheckResult> {
    await this.discardStalePrecompute();
    const context = await this.options.session.buildContext();
    const previousAssistant = [...context.messages]
      .reverse()
      .find((message): message is AssistantMessage => message.role === "assistant");
    if (!previousAssistant) {
      return {
        compacted: false,
        shouldRetry: false,
        messages: context.messages,
      };
    }
    const result = await this.check(previousAssistant, {
      includeAborted: true,
      allowProviderRetry: false,
      startsBackgroundSummary: false,
    });
    // This check repairs the previous turn; retry admission belongs only to
    // the new top-level operation and is reset by beginPrompt().
    const repaired = result.shouldRetry ? { ...result, shouldRetry: false } : result;
    return repaired.messages ? repaired : { ...repaired, messages: context.messages };
  }

  /** Check the reconstructed journal before provider I/O, including the new user turn. */
  async checkContextPressure(projected?: {
    contextTokens: number;
    compressibleHistoryMessages: number;
    shouldCompact: boolean;
  }): Promise<PiCompactionCheckResult> {
    if (!this.settings.enabled) return { compacted: false, shouldRetry: false };
    let branch;
    let context;
    try {
      branch = await sessionOperation(() => this.options.session.getBranch());
      context = await sessionOperation(() => this.options.session.buildContext());
    } catch (error) {
      return {
        compacted: false,
        shouldRetry: false,
        errorMessage: error instanceof Error ? error.message : "Pi journal read failed.",
        failureCode: "session-failed",
      };
    }
    const compactionEntry = latestCompaction(branch);
    const previousAssistant = [...context.messages]
      .reverse()
      .find((message): message is AssistantMessage => message.role === "assistant");
    if (projected) {
      if (projected.compressibleHistoryMessages === 0 || !projected.shouldCompact) {
        return { compacted: false, shouldRetry: false, messages: context.messages };
      }
      return this.run("threshold", false, true);
    }
    if (!previousAssistant) return { compacted: false, shouldRetry: false };
    if (!this.isCurrentModel(previousAssistant)) {
      return shouldCompact(
        this.transcriptEstimateTokens(context.messages),
        this.options.model.contextWindow,
        this.settings,
      )
        ? this.run("threshold", false)
        : { compacted: false, shouldRetry: false };
    }
    if (
      compactionEntry &&
      previousAssistant.timestamp <= new Date(compactionEntry.timestamp).getTime()
    ) {
      return { compacted: false, shouldRetry: false };
    }
    const directContextTokens = previousAssistant.usage
      ? calculateContextTokens(previousAssistant.usage)
      : 0;
    let contextTokens =
      directContextTokens +
      this.retainedSystemTokensAfter(
        context.messages,
        context.messages.lastIndexOf(previousAssistant),
      );
    if (previousAssistant.stopReason === "error" || directContextTokens === 0) {
      const estimate = estimateContextTokens(context.messages);
      if (estimate.lastUsageIndex === null) {
        return { compacted: false, shouldRetry: false };
      }
      const usageMessage = context.messages[estimate.lastUsageIndex];
      if (
        compactionEntry &&
        usageMessage?.role === "assistant" &&
        this.isCurrentModel(usageMessage) &&
        usageMessage.timestamp <= new Date(compactionEntry.timestamp).getTime()
      ) {
        return { compacted: false, shouldRetry: false };
      }
      contextTokens =
        usageMessage?.role === "assistant" && !this.isCurrentModel(usageMessage)
          ? this.transcriptEstimateTokens(context.messages)
          : this.anchoredEstimateTokens(context.messages, estimate);
    }
    if (!shouldCompact(contextTokens, this.options.model.contextWindow, this.settings)) {
      return { compacted: false, shouldRetry: false };
    }
    return this.run("threshold", false);
  }

  async check(
    assistantMessage: AssistantMessage,
    options: {
      includeAborted?: boolean;
      allowProviderRetry?: boolean;
      /** Current in-memory agent context, which may omit durable failed attempts. */
      liveMessages?: readonly AgentMessage[];
      /** False at a turn boundary: a summary started there would cover a branch the new turn moves past. */
      startsBackgroundSummary?: boolean;
    } = {},
  ): Promise<PiCompactionCheckResult> {
    if (!options.includeAborted && assistantMessage.stopReason === "aborted") {
      return { compacted: false, shouldRetry: false };
    }

    let branch;
    try {
      branch = await sessionOperation(() => this.options.session.getBranch());
    } catch (error) {
      return {
        compacted: false,
        shouldRetry: false,
        errorMessage: error instanceof Error ? error.message : "Pi journal read failed.",
        failureCode: "session-failed",
      };
    }
    const compactionEntry = this.settings.enabled ? latestCompaction(branch) : undefined;
    if (
      compactionEntry &&
      this.isCurrentModel(assistantMessage) &&
      assistantMessage.timestamp <= new Date(compactionEntry.timestamp).getTime()
    ) {
      return { compacted: false, shouldRetry: false };
    }

    const contextWindow = this.options.model.contextWindow;
    const sameModel =
      assistantMessage.provider === this.options.model.provider &&
      assistantMessage.model === this.options.model.id;
    if (assistantMessage.stopReason !== "error" && assistantMessage.stopReason !== "length") {
      this.overflowRecoveryAttempted = false;
    }
    if (assistantMessage.stopReason !== "error") {
      this.mediaRetries = 0;
      this.resetProviderRetries();
    }
    // Staged media recovery runs before full text compaction or provider_failed:
    // tighten learned media bounds and retry only when the next projected
    // request actually drops inline images or bytes.
    const mediaRejection =
      sameModel && options.allowProviderRetry !== false
        ? classifyMediaRejection(assistantMessage)
        : undefined;
    if (mediaRejection) {
      let liveMessages = options.liveMessages;
      if (!liveMessages) {
        try {
          liveMessages = (await sessionOperation(() => this.options.session.buildContext()))
            .messages;
        } catch (error) {
          return {
            compacted: false,
            shouldRetry: false,
            errorMessage: error instanceof Error ? error.message : "Pi journal read failed.",
            failureCode: "session-failed",
          };
        }
      }
      const retryMessages = withoutRetryableAssistantTail(liveMessages);
      const currentLimits = this.mediaLimits.limitsFor(this.mediaSessionId, this.mediaRoute);
      const before = measureInlineMedia(this.projectMedia(retryMessages, currentLimits));
      if (before.imageCount === 0) {
        // A 413 that still arrives with every image already trimmed out was
        // caused by the text body (or context), not the images: restore the
        // route byte bound so later turns keep their images.
        if (mediaRejection.kind === "payload-too-large") {
          this.mediaLimits.restoreRouteBytes(this.mediaRoute);
        }
      } else if (this.mediaRetries < MAX_MEDIA_RECOVERY_RETRIES) {
        const snapshot = this.mediaLimits.snapshot();
        const nextLimits = this.mediaLimits.recordRejection(
          this.mediaSessionId,
          this.mediaRoute,
          mediaRejection,
          before,
        );
        const after = measureInlineMedia(this.projectMedia(retryMessages, nextLimits));
        if (after.imageCount < before.imageCount || after.totalBytes < before.totalBytes) {
          this.mediaRetries += 1;
          writeDiagnosticEvent({
            level: "info",
            area: "generation",
            event: "generation-degraded",
            outcome: "recovered",
            fields: {
              accepted: after.imageCount,
              rejected: before.imageCount - after.imageCount,
              attempts: this.mediaRetries,
              message:
                mediaRejection.kind === "payload-too-large"
                  ? "Media payload recovery trimmed inline images."
                  : "Media count recovery trimmed inline images.",
            },
          });
          return {
            compacted: false,
            shouldRetry: true,
            mediaRecovery: true,
            messages: retryMessages,
            retryDelayMs: 0,
          };
        }
        this.mediaLimits.restore(snapshot);
      }
    }
    // Compaction-disabled sessions still get staged media recovery above, but
    // no full compaction, overflow retry, or provider retry below.
    if (!this.settings.enabled) return { compacted: false, shouldRetry: false };
    // Output below the current cap does not prove context overflow: the cap
    // may have changed since this response, or the provider may enforce less.
    // Let detected overflow or measured context pressure drive compaction.
    if (sameModel && isContextOverflow(assistantMessage, contextWindow)) {
      const willRetry = assistantMessage.stopReason !== "stop";
      if (!willRetry) return this.run("overflow", false);
      if (this.overflowRecoveryAttempted) {
        const errorMessage =
          "Context overflow recovery failed after one compact-and-retry attempt. Try reducing context or switching to a larger-context model.";
        this.options.onEvent?.({
          type: "end",
          reason: "overflow",
          aborted: false,
          willRetry: false,
          errorMessage,
        });
        return {
          compacted: false,
          shouldRetry: false,
          errorMessage,
          failureCode: "retry-exhausted",
        };
      }
      this.overflowRecoveryAttempted = true;
      return this.run("overflow", true);
    }

    // A usage limit the wait gave up on fails once, with its reset time.
    if (
      options.allowProviderRetry !== false &&
      isRetryableAssistantError(assistantMessage) &&
      !isUsageLimitFailure(assistantMessage)
    ) {
      let liveMessages = options.liveMessages;
      if (!liveMessages) {
        try {
          liveMessages = (await sessionOperation(() => this.options.session.buildContext()))
            .messages;
        } catch (error) {
          return {
            compacted: false,
            shouldRetry: false,
            errorMessage: error instanceof Error ? error.message : "Pi journal read failed.",
            failureCode: "session-failed",
          };
        }
      }
      const retryMessages = withoutRetryableAssistantTail(liveMessages);
      // A run that answered successfully since the last retry is a new run of
      // failures. A cut-off reply kept after a dropped stream is not an answer.
      if (
        this.providerRetries > 0 &&
        retryMessages.some(
          (message) =>
            message.role === "assistant" &&
            message.stopReason !== "error" &&
            message.stopReason !== "aborted" &&
            message.stopReason !== "length" &&
            message.timestamp > this.providerRetryFailedAt,
        )
      ) {
        this.resetProviderRetries();
      }
      const policy = this.options.providerRetry ?? MODEL_CALL_RETRY_POLICY;
      const maxRetries = policy.enabled ? Math.max(0, policy.maxRetries) : 0;
      const timeout = isModelCallTimeout(assistantMessage);
      if (
        this.providerRetries >= maxRetries ||
        (timeout && this.timeoutRetries >= MODEL_CALL_TIMEOUT_MAX_RETRIES)
      ) {
        const retries = this.providerRetries;
        this.resetProviderRetries();
        return {
          compacted: false,
          shouldRetry: false,
          messages: retryMessages,
          errorMessage:
            retries === 0
              ? "The provider request failed. Try again in a moment or switch models."
              : `The provider failed again after ${retries === 1 ? "one automatic retry" : `${retries} automatic retries`}. Try again in a moment or switch models.`,
          failureCode: "retry-exhausted",
        };
      }
      this.providerRetries += 1;
      if (timeout) this.timeoutRetries += 1;
      this.providerRetryFailedAt = assistantMessage.timestamp;
      return {
        compacted: false,
        shouldRetry: true,
        messages: retryMessages,
        retryDelayMs: modelCallRetryDelayMs(policy, this.providerRetries),
        retryAttempt: this.providerRetries + 1,
        // A timeout leaves fewer retries, counted from the ones it has left.
        maxAttempts:
          (timeout
            ? Math.min(
                maxRetries,
                this.providerRetries + MODEL_CALL_TIMEOUT_MAX_RETRIES - this.timeoutRetries,
              )
            : maxRetries) + 1,
      };
    }

    // Provider counters describe the originating model's request. After a
    // switch, measure the actual retained content against the new budget.
    if (!sameModel) {
      try {
        const context = await sessionOperation(() => this.options.session.buildContext());
        return shouldCompact(
          this.transcriptEstimateTokens(context.messages),
          contextWindow,
          this.settings,
        )
          ? this.run("threshold", false)
          : { compacted: false, shouldRetry: false };
      } catch (error) {
        return {
          compacted: false,
          shouldRetry: false,
          failureCode: "session-failed",
          errorMessage: error instanceof Error ? error.message : "Pi journal read failed.",
        };
      }
    }
    const directContextTokens = assistantMessage.usage
      ? calculateContextTokens(assistantMessage.usage)
      : 0;
    let contextTokens = directContextTokens;
    if (assistantMessage.stopReason === "error" || directContextTokens === 0) {
      let context;
      try {
        context = await sessionOperation(() => this.options.session.buildContext());
      } catch (error) {
        return {
          compacted: false,
          shouldRetry: false,
          errorMessage: error instanceof Error ? error.message : "Pi journal read failed.",
          failureCode: "session-failed",
        };
      }
      const estimate = estimateContextTokens(context.messages);
      if (estimate.lastUsageIndex === null) {
        return { compacted: false, shouldRetry: false };
      } else {
        const usageMessage = context.messages[estimate.lastUsageIndex];
        if (
          compactionEntry &&
          usageMessage.role === "assistant" &&
          this.isCurrentModel(usageMessage) &&
          usageMessage.timestamp <= new Date(compactionEntry.timestamp).getTime()
        ) {
          return { compacted: false, shouldRetry: false };
        }
        contextTokens =
          usageMessage?.role === "assistant" && !this.isCurrentModel(usageMessage)
            ? this.transcriptEstimateTokens(context.messages)
            : this.anchoredEstimateTokens(context.messages, estimate);
      }
    }

    if (shouldCompact(contextTokens, contextWindow, this.settings))
      return this.run("threshold", false);
    if (options.startsBackgroundSummary !== false && assistantMessage.stopReason === "stop") {
      // A failed precompute only means the next boundary compacts as before.
      await this.startPrecompute(contextTokens).catch(() => undefined);
    }
    return { compacted: false, shouldRetry: false };
  }

  private async run(
    reason: PiCompactionReason,
    willRetry: boolean,
    requireEffectiveInput = false,
    /** A background summary written for this exact branch; publishes it without a model call. */
  ): Promise<PiCompactionCheckResult> {
    const startedAt = performance.now();
    const engine = compactionEngineFrom(this.options.engine);
    let started = false;
    let budgetFailure: CompactionSummaryBudgetError | undefined;
    let recoveryStage: CompactionRecoveryStage | undefined;
    let removeParentAbort = () => {};
    try {
      const branch = await this.options.session.getBranch();
      const preparationResult = prepareCompaction(branch, this.settings);
      if (!preparationResult.ok) throw preparationResult.error;
      const preparation = preparationResult.value;
      if (!preparation) return { compacted: false, shouldRetry: false };
      if (
        requireEffectiveInput &&
        // LLM serialization omits system messages. A system-only prepared
        // conversation cannot reduce pressure or preserve additional evidence.
        // VCC and explicit manual/overflow operations keep their own semantics.
        !preparation.messagesToSummarize.some(
          (message) => engine === "vcc" || message.role !== "system",
        ) &&
        !preparation.turnPrefixMessages.some(
          (message) => engine === "vcc" || message.role !== "system",
        )
      ) {
        return { compacted: false, shouldRetry: false };
      }

      const abortController = new AbortController();
      this.activeAbortController = abortController;
      if (this.options.signal?.aborted) abortController.abort();
      else if (this.options.signal) {
        const abort = () => abortController.abort();
        this.options.signal.addEventListener("abort", abort, { once: true });
        removeParentAbort = () => this.options.signal?.removeEventListener("abort", abort);
      }
      started = true;
      this.options.onEvent?.({ type: "start", reason });
      // Every memory fact the journal ever held (removed ones too, also when
      // this branch reads them projected out) and every one the chat may be
      // told now; no stored summary may state one.
      const facts = [
        ...memoryFactLinesInBranch(branch),
        ...((await this.options.journalMemoryFacts?.()) ?? []),
        ...(await this.approvedFactLines()),
      ];
      // A background summary that no longer fits, or states a fact, is
      // dropped without a word, and this compaction runs as usual.
      let precomputed =
        reason === "threshold" ? await this.takePrecomputed(branch, preparation) : undefined;
      if (precomputed) {
        const kept = withoutStatedMemoryFacts(precomputed.summary, facts);
        precomputed =
          kept.restated || !kept.text.trim() ? undefined : { ...precomputed, summary: kept.text };
      }
      let customInstructions: string | undefined;
      if (!precomputed) {
        try {
          customInstructions =
            (await this.options.summaryInstructions?.(reason, abortController.signal))?.trim() ||
            undefined;
        } catch {
          customInstructions = undefined;
        }
      }
      // The summary is permanent and outlives the memory facts it could
      // quote, so no fact line in a `<state_update>` reaches the summarizer;
      // the head rebuilt after the compaction states the facts still
      // approved. The retained tail is kept as it is.
      const summaryPreparation: CompactionPreparation = {
        ...preparation,
        messagesToSummarize: withoutMemoryFacts(preparation.messagesToSummarize),
        turnPrefixMessages: withoutMemoryFacts(preparation.turnPrefixMessages),
      };
      const compileLocal = async (): Promise<CompactResult> => {
        const local = await (this.options.compileVcc ?? compileVccInWorker)(
          {
            branch: withoutMemoryFactsBranch(branch),
            // The compiler matches the tail against the branch, so both lose the same lines.
            preparation: {
              ...summaryPreparation,
              retainedTail: withoutMemoryFacts(preparation.retainedTail),
            },
            contextWindow: this.options.model.contextWindow,
          },
          abortController.signal,
        );
        return { ...local, retainedTail: preparation.retainedTail };
      };
      const summarize = async (input: CompactionPreparation): Promise<CompactResult> => {
        const compactResult = await compact(
          input,
          boundedCompactionModels(this.options.models),
          this.options.model,
          customInstructions,
          this.options.thinkingLevel,
          this.options.summaryRetry ?? {
            enabled: true,
            maxRetries: 3,
            baseDelayMs: 2_000,
          },
          this.options.summaryRetryCallbacks,
          withAbortSignal(abortController.signal, TODO_CONTEXT),
        );
        if (!compactResult.ok) throw compactResult.error;
        return compactResult.value;
      };
      let result: CompactResult;
      // Overflow recovery keeps Pi's isolated request: the prefix it would
      // continue is the one that no longer fits.
      const prefix =
        precomputed || engine === "vcc" || reason === "overflow"
          ? undefined
          : await this.usablePrefix();
      const cached = prefix
        ? await this.cachedSummary(prefix, preparation, abortController.signal, customInstructions)
        : undefined;
      if (precomputed) {
        result = precomputed;
      } else if (engine === "vcc") {
        result = await compileLocal();
      } else if (cached) {
        result = cached;
      } else {
        try {
          result = await summarize(summaryPreparation);
        } catch (error) {
          if (!(error instanceof CompactionSummaryBudgetError)) throw error;
          budgetFailure = error;
          writeDiagnosticEvent({
            level: "warn",
            area: "generation",
            event: "compaction-budget-exceeded",
            outcome: "degraded",
            fields: {
              compactionReason: reason,
              compactionFailure: "summary-budget",
              ...budgetDiagnosticFields(error),
            },
          });
          // The local compiler reduces each prepared channel without publishing
          // a checkpoint. Pi then writes the final semantic summary through its
          // ordinary bounded path, so the prior checkpoint still reaches the
          // update prompt and a split turn still gets its turn-prefix summary.
          recoveryStage = "local-compiler";
          const spareTokensFor = (channel: RecoveryChannel, messages: AgentMessage[]) =>
            summaryRequestSpareTokens(
              recoveryChannelRequest(channel, messages, preparation),
              this.options.model,
              this.options.thinkingLevel,
              abortController.signal,
              customInstructions,
            );
          const reduceChannel = async (
            channel: RecoveryChannel,
            messages: AgentMessage[],
          ): Promise<AgentMessage[]> => {
            // A channel whose own Pi request already fits stays raw.
            if (messages.length === 0 || (await spareTokensFor(channel, messages)) >= 0)
              return messages;
            // Budget the reduction against the complete request Pi will send
            // for this channel: its prompt, the preserved prior checkpoint,
            // output allowance and safety reserve all come out of the window.
            let contentBudget = await spareTokensFor(channel, [recoveryMessage("")]);
            for (
              let attempt = 0;
              attempt < RECOVERY_REDUCTION_ATTEMPTS && contentBudget > 0;
              attempt += 1
            ) {
              const local = await (this.options.compileVcc ?? compileVccInWorker)(
                recoveryChannelInput(
                  messages,
                  preparation,
                  contentBudget + preparation.settings.reserveTokens,
                ),
                abortController.signal,
              );
              const reduced = [recoveryMessage(local.summary)];
              const spare = await spareTokensFor(channel, reduced);
              if (spare >= 0) return reduced;
              // The local estimate differs from the request guard (for
              // example on dense Unicode); tighten by the measured overshoot.
              contentBudget += spare;
            }
            throw new VccError("insufficient_reduction");
          };
          const messagesToSummarize = await reduceChannel(
            "history",
            summaryPreparation.messagesToSummarize,
          );
          const turnPrefixMessages = preparation.isSplitTurn
            ? await reduceChannel("turn-prefix", summaryPreparation.turnPrefixMessages)
            : summaryPreparation.turnPrefixMessages;
          recoveryStage = "semantic-summary";
          result = await summarize({
            ...summaryPreparation,
            messagesToSummarize,
            turnPrefixMessages,
          });
          recoveryStage = "checkpoint";
        }
      }
      // Whichever path wrote it, the stored summary keeps no line that states
      // a memory fact. A fact split across kept lines fails the compaction.
      const kept = withoutStatedMemoryFacts(result.summary, facts);
      if (kept.restated) throw new MemoryFactInSummaryError();
      result = { ...result, summary: kept.text };
      if (abortController.signal.aborted) {
        this.options.onEvent?.({
          type: "end",
          reason,
          aborted: true,
          willRetry: false,
        });
        return { compacted: false, shouldRetry: false };
      }

      result.details = { ...(result.details as Record<string, unknown>), engine, version: 1 };
      const priorLeafId = await sessionOperation(() => this.options.session.getLeafId());
      if (priorLeafId !== (branch[branch.length - 1]?.id ?? null)) {
        throw new PiCompactionSessionError();
      }
      const checkpointId = uuidv7();
      const restorePriorLeaf = async () => {
        await sessionOperation(async () => {
          const leafId = await this.options.session.getLeafId();
          // A rejected append may have failed before or after publication.
          if (leafId === priorLeafId) return;
          if (leafId !== checkpointId) {
            throw new Error("The failed compaction checkpoint is no longer the journal leaf.");
          }
          await this.options.session.moveTo(priorLeafId);
        });
      };
      let context;
      try {
        await sessionOperation(() =>
          this.options.session.appendCompaction({
            id: checkpointId,
            summary: result.summary,
            retainedTail: result.retainedTail,
            tokensBefore: result.tokensBefore,
            ...(result.details === undefined ? {} : { details: result.details }),
            ...(result.usage === undefined ? {} : { usage: result.usage }),
          }),
        );
        context = await sessionOperation(() => this.options.session.buildContext());
        // A background summary covers messages this checkpoint replaced.
        this.options.precompute?.registry.discard(this.options.precompute.chatKey);
      } catch (error) {
        // Publication is not successful until its context can be installed.
        // Keep failed checkpoints as history, but restore the active branch.
        await restorePriorLeaf();
        throw error;
      }
      if (abortController.signal.aborted) {
        await restorePriorLeaf();
        this.options.onEvent?.({
          type: "end",
          reason,
          aborted: true,
          willRetry: false,
        });
        return { compacted: false, shouldRetry: false };
      }
      // Learned media bounds survive compaction: a retained tail keeps its
      // inline images, so clearing the bounds would re-learn the same 413 after
      // every threshold compaction.
      const messages = willRetry
        ? withoutRetryableAssistantTail(context.messages)
        : context.messages;
      const publicResult: PiCompactionResult = {
        engine,
        durationMs: Math.round(performance.now() - startedAt),
        summary: result.summary,
        retainedTail: result.retainedTail,
        tokensBefore: result.tokensBefore,
        estimatedTokensAfter: this.transcriptEstimateTokens(context.messages),
        ...(result.usage === undefined ? {} : { usage: result.usage }),
        ...(result.details ? { details: result.details as unknown as PiCompactionDetails } : {}),
      };
      if (budgetFailure) {
        writeDiagnosticEvent({
          level: "info",
          area: "generation",
          event: "compaction-budget-recovered",
          outcome: "recovered",
          fields: {
            compactionReason: reason,
            compactionFailure: "summary-budget",
            ...budgetDiagnosticFields(budgetFailure),
          },
        });
      }
      this.options.onEvent?.({
        type: "end",
        reason,
        result: publicResult,
        aborted: false,
        willRetry,
      });
      return {
        compacted: true,
        shouldRetry: willRetry,
        messages,
      };
    } catch (error) {
      const hostFailure = this.options.consumeHostFailure?.();
      const sessionFailed = error instanceof PiCompactionSessionError;
      const aborted = this.activeAbortController?.signal.aborted === true;
      if (!aborted) {
        writeDiagnosticEvent({
          level: "warn",
          area: "generation",
          event: "compaction-failed",
          outcome: "failed",
          fields: compactionFailureDiagnosticFields({
            error,
            reason,
            sessionFailed,
            hostFailure,
            budgetFailure,
            recoveryStage,
          }),
        });
      }
      const errorMessage = hostFailure
        ? hostFailure === "policy"
          ? "The main-owned provider hook failed during compaction."
          : "The isolated inference process failed during compaction."
        : sessionFailed
          ? error.message
          : error instanceof Error
            ? error.message
            : "compaction failed";
      if (started) {
        this.options.onEvent?.({
          type: "end",
          reason,
          aborted,
          willRetry: false,
          ...(aborted
            ? {}
            : {
                errorMessage:
                  reason === "overflow"
                    ? `Context overflow recovery failed: ${errorMessage}`
                    : `Auto-compaction failed: ${errorMessage}`,
              }),
        });
      }
      return {
        compacted: false,
        shouldRetry: false,
        errorMessage,
        failureCode: hostFailure
          ? hostFailure === "policy"
            ? "host-policy"
            : "host-inference"
          : sessionFailed
            ? "session-failed"
            : reason === "overflow"
              ? "context-overflow"
              : "compaction-failed",
      };
    } finally {
      removeParentAbort();
      this.activeAbortController = undefined;
    }
  }
}

/** Use Aiden's resolved, connection-bound transport for Pi's summary call. */
export function createPiCompactionModels(
  runtime: ResolvedModelRuntime,
  onAssistantMessage?: (message: AssistantMessage) => void | Promise<void>,
  beforeSummaryRefusal?: () => Promise<string | undefined>,
): Models {
  // The registry's own transport carries no cache breakpoints, so a summary
  // through it gets the same ones as the chat's turns: it then reads the
  // turn's cached system blocks instead of writing one unsplit block.
  const registeredStream = withPromptCacheBreakpoints(
    runtime.models.streamSimple.bind(runtime.models),
  );
  const streamSimple: Models["streamSimple"] = (model, context, options) => {
    const stream = runtime.models.getModel(model.provider, model.id)
      ? registeredStream(model, context, options)
      : runtime.streams.streamSimple(model, normalizeContext(context), {
          ...options,
          apiKey: options?.apiKey ?? runtime.apiKey,
          headers: runtime.headers ? { ...options?.headers, ...runtime.headers } : options?.headers,
        });
    if (!onAssistantMessage) return stream;
    const accountedResult = stream.result().then(async (message) => {
      await onAssistantMessage(message);
      return message;
    });
    return new Proxy(stream, {
      get(target, property, receiver) {
        if (property === "result") return () => accountedResult;
        const value = Reflect.get(target, property, receiver) as unknown;
        return typeof value === "function" ? value.bind(target) : value;
      },
    }) as AssistantMessageEventStream;
  };
  return new Proxy(runtime.models, {
    get(target, property) {
      if (property === "streamSimple") return streamSimple;
      if (property === "completeSimple") {
        return async (...args: Parameters<Models["completeSimple"]>) => {
          // Pi issues every summary, including split turns and retries, through completeSimple.
          const refusal = await beforeSummaryRefusal?.();
          if (refusal) throw new Error(refusal);
          return streamSimple(...args).result();
        };
      }
      const value = Reflect.get(target, property, target) as unknown;
      return typeof value === "function" ? value.bind(target) : value;
    },
  }) as Models;
}

/** Estimated size of one summary request; this is not a provider tokenizer. */
function summaryRequestTokens(...[model, context, options]: Parameters<Models["completeSimple"]>) {
  // Pi's ASCII heuristic undercounts high-density Unicode. Reserve UTF-8 bytes
  // for non-ASCII text; keep the existing content estimate for the remainder.
  const unicodeAllowance = (text: string) => {
    const nonAscii = text.replace(/\p{ASCII}/gu, "");
    return Buffer.byteLength(nonAscii, "utf8") - nonAscii.length / 4;
  };
  const systemPrompt = context.systemPrompt ?? "";
  const inputTokens =
    Math.ceil(systemPrompt.length / 4 + unicodeAllowance(systemPrompt)) +
    context.messages.reduce((total, message) => {
      const text =
        typeof message.content === "string"
          ? message.content
          : message.content.flatMap((part) => (part.type === "text" ? [part.text] : [])).join("");
      return total + estimateTokens(message) + Math.ceil(unicodeAllowance(text));
    }, 0);
  const outputTokens = options?.maxTokens ?? model.maxTokens;
  const safetyTokens = Math.max(64, Math.ceil(model.contextWindow * 0.05));
  return { inputTokens, outputTokens, safetyTokens, contextWindow: model.contextWindow };
}

class SummaryRequestProbe extends Error {
  readonly name = "SummaryRequestProbe";

  constructor(readonly spareTokens: number) {
    super("summary request probe");
  }
}

/**
 * Window tokens left over by the one summary request Pi would send for `input`
 * (negative when it would be rejected). Pi builds the real prompt; the probe
 * measures it and stops before any provider I/O.
 */
async function summaryRequestSpareTokens(
  input: CompactionPreparation,
  model: ResolvedModelRuntime["model"],
  thinkingLevel: ThinkingLevel,
  signal: AbortSignal,
  customInstructions?: string,
): Promise<number> {
  const probe = {
    completeSimple: (...args: Parameters<Models["completeSimple"]>) => {
      const size = summaryRequestTokens(...args);
      throw new SummaryRequestProbe(
        size.contextWindow - size.inputTokens - size.outputTokens - size.safetyTokens,
      );
    },
  } as unknown as Models;
  try {
    await compact(
      input,
      probe,
      model,
      customInstructions,
      thinkingLevel,
      { enabled: false, maxRetries: 0, baseDelayMs: 0 },
      undefined,
      withAbortSignal(signal, TODO_CONTEXT),
    );
  } catch (error) {
    if (error instanceof SummaryRequestProbe) return error.spareTokens;
    throw error;
  }
  signal.throwIfAborted();
  throw new Error("Compaction summary request could not be measured.");
}

/** Fail closed on estimated summary overflow before provider I/O. */
function boundedCompactionModels(models: Models): Models {
  const assertFits = (...args: Parameters<Models["completeSimple"]>) => {
    const { inputTokens, outputTokens, safetyTokens, contextWindow } = summaryRequestTokens(
      ...args,
    );
    if (inputTokens + outputTokens + safetyTokens > contextWindow) {
      throw new CompactionSummaryBudgetError(
        inputTokens,
        outputTokens,
        safetyTokens,
        contextWindow,
      );
    }
  };
  return new Proxy(models, {
    get(target, property) {
      if (property === "completeSimple")
        return (...args: Parameters<Models["completeSimple"]>) => {
          assertFits(...args);
          return models.completeSimple(...args);
        };
      if (property === "streamSimple")
        return (...args: Parameters<Models["streamSimple"]>) => {
          assertFits(...args);
          return models.streamSimple(...args);
        };
      const value = Reflect.get(target, property, target) as unknown;
      return typeof value === "function" ? value.bind(target) : value;
    },
  }) as Models;
}
