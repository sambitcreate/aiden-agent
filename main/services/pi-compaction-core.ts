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
  type ToolCall,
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
 * still filtered before anything is stored. With `tailShortened`, few or none
 * of the latest messages are kept, so the summary has to cover them.
 */
export function cachedPrefixSummaryInstruction(
  customInstructions?: string,
  tailShortened = false,
): string {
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
    `Keep each section concise. Preserve exact file paths, function names, and error messages. Note and preserve the user's reply language so the continuing assistant responds in the same language. Include what any earlier summary in the conversation records. ${
      tailShortened
        ? "Most of the latest messages are removed too, so also record what they asked for, did and found."
        : "The latest messages stay in the conversation word for word after this summary."
    }`,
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
  /** The kept tail was cut short, so the summary must cover the latest messages too. */
  tailShortened?: boolean;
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
    content: [
      {
        type: "text",
        text: cachedPrefixSummaryInstruction(request.customInstructions, request.tailShortened),
      },
    ],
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

const SUMMARY_TOOL_ARG_MAX_CHARS = 2_000;
const SUMMARY_TOOL_ARGS_TOTAL_BUDGET_CHARS = 4_000;
const SUMMARY_TOOL_ARG_MAX_DEPTH = 8;
/** Pi's summary request quotes at most this much of each tool result. */
const SUMMARY_TOOL_RESULT_MAX_CHARS = 2_000;
const SUMMARY_TOOL_ARG_SHORT_SCALAR_MAX_CHARS = 160;
const PRIORITY_SUMMARY_ARG_KEYS = new Set([
  "path",
  "file",
  "filePath",
  "command",
  "url",
  "name",
  "id",
]);

export interface BoundableCompactionPreparation {
  messagesToSummarize: AgentMessage[];
  turnPrefixMessages: AgentMessage[];
  retainedTail: AgentMessage[];
  isSplitTurn: boolean;
  fileOps: CompactionPreparation["fileOps"];
  settings: Pick<CompactionSettings, "reserveTokens" | "keepRecentTokens">;
}

function isRetainedTailTurnStart(message: AgentMessage | undefined): boolean {
  const role = message?.role;
  return role === "user" || role === "bashExecution" || role === "branchSummary";
}

/**
 * True when cutting `tail` at `cutIndex` would leave a `toolResult` at or after
 * `cutIndex` whose matching `toolCall` belongs to an `assistant` moved before
 * `cutIndex` (even if `system`, `custom`, `branchSummary`, or `user` sits in
 * between).
 */
function orphansToolResultAt(tail: readonly AgentMessage[], cutIndex: number): boolean {
  const droppedToolCallIds = new Set<string>();
  for (let index = 0; index < cutIndex; index += 1) {
    const message = tail[index];
    if (message?.role !== "assistant" || !Array.isArray(message.content)) continue;
    for (const part of message.content) {
      if (part.type === "toolCall" && typeof part.id === "string" && part.id.length > 0) {
        droppedToolCallIds.add(part.id);
      }
    }
  }
  if (droppedToolCallIds.size === 0) return false;
  for (let index = cutIndex; index < tail.length; index += 1) {
    const message = tail[index];
    if (message?.role === "toolResult" && droppedToolCallIds.has(message.toolCallId)) {
      return true;
    }
  }
  return false;
}

/**
 * Precompute `orphansToolResultAt(tail, cutIndex)` for every `cutIndex` in
 * `0..tail.length` in O(N) time. A `toolCallId` is orphaned by `cutIndex` iff
 * its earliest `assistant` `toolCall` appears before `cutIndex` and its latest
 * `toolResult` appears at or after `cutIndex`.
 */
function computeOrphanedCutIndexes(tail: readonly AgentMessage[]): Uint8Array {
  const firstCallIndex = new Map<string, number>();
  const lastResultIndex = new Map<string, number>();
  for (let index = 0; index < tail.length; index += 1) {
    const message = tail[index];
    if (message?.role === "assistant" && Array.isArray(message.content)) {
      for (const part of message.content) {
        if (
          part.type === "toolCall" &&
          typeof part.id === "string" &&
          part.id.length > 0 &&
          !firstCallIndex.has(part.id)
        ) {
          firstCallIndex.set(part.id, index);
        }
      }
    } else if (
      message?.role === "toolResult" &&
      typeof message.toolCallId === "string" &&
      message.toolCallId.length > 0
    ) {
      lastResultIndex.set(message.toolCallId, index);
    }
  }
  const orphansAt = new Uint8Array(tail.length + 1);
  if (firstCallIndex.size === 0 || lastResultIndex.size === 0) return orphansAt;

  const diff = new Int32Array(tail.length + 1);
  for (const [toolCallId, firstCall] of firstCallIndex) {
    const lastResult = lastResultIndex.get(toolCallId);
    if (lastResult !== undefined && firstCall < lastResult) {
      diff[firstCall + 1] += 1;
      diff[lastResult + 1] -= 1;
    }
  }
  let active = 0;
  for (let index = 0; index <= tail.length; index += 1) {
    active += diff[index]!;
    if (active > 0) orphansAt[index] = 1;
  }
  return orphansAt;
}

/** Whether a summary request would quote this tool result in full. */
function summaryQuotesToolResultInFull(message: Extract<AgentMessage, { role: "toolResult" }>) {
  let chars = 0;
  for (const part of message.content) {
    if (part.type !== "text") return false;
    chars += part.text.length;
  }
  return chars <= SUMMARY_TOOL_RESULT_MAX_CHARS;
}

/**
 * The first message of `tail` that bounding must keep because the model has
 * not answered it: input after its last completed reply, or that reply itself
 * when its tool calls are still open or their unread results are too large for
 * a summary to quote. A failed, cut-off or stopped reply answers nothing; an
 * overflow retry resends the prompt before it. `tail.length` when every
 * message was answered.
 */
function unansweredInputStart(tail: readonly AgentMessage[]): number {
  let answered = tail.length - 1;
  for (; answered >= 0; answered -= 1) {
    const message = tail[answered];
    if (
      message?.role === "assistant" &&
      (message.stopReason === "stop" || message.stopReason === "toolUse")
    )
      break;
  }
  let start = tail.length;
  for (let index = answered + 1; index < tail.length; index += 1) {
    if (isRetainedTailTurnStart(tail[index]) || tail[index]?.role === "custom") {
      start = index;
      break;
    }
  }
  const reply = tail[answered];
  if (reply?.role !== "assistant") return start;
  const openCalls = new Set(
    reply.content.flatMap((part) => (part.type === "toolCall" ? [part.id] : [])),
  );
  for (const message of tail.slice(answered + 1)) {
    if (message.role !== "toolResult") continue;
    openCalls.delete(message.toolCallId);
    if (!summaryQuotesToolResultInFull(message)) return answered;
  }
  return openCalls.size > 0 || orphansToolResultAt(tail, start) ? answered : start;
}

function extractAidenFileOpsFromMessage(
  message: AgentMessage,
  fileOps: CompactionPreparation["fileOps"],
): void {
  if (message.role !== "assistant" || !Array.isArray(message.content)) return;
  for (const part of message.content) {
    if (part.type !== "toolCall") continue;
    const path =
      part.arguments &&
      typeof part.arguments === "object" &&
      typeof part.arguments.path === "string"
        ? part.arguments.path
        : undefined;
    if (!path) continue;
    if (part.name === "read" || part.name === "read_file") fileOps.read.add(path);
    else if (part.name === "write" || part.name === "write_file") fileOps.written.add(path);
    else if (part.name === "edit" || part.name === "edit_file") fileOps.edited.add(path);
  }
}

/**
 * Preserve Pi's defaults when both budgets fit. Small custom/local models
 * otherwise get a non-positive trigger or retain their entire input while
 * repeatedly adding summary checkpoints, so bound infeasible pairs (and, with
 * `always`, every pair) to the window.
 */
export function feasibleCompactionBudgets<
  T extends Pick<CompactionSettings, "reserveTokens" | "keepRecentTokens">,
>(settings: T, contextWindow: number, always = false): T {
  if (
    !always &&
    settings.reserveTokens < contextWindow &&
    settings.keepRecentTokens <= contextWindow - settings.reserveTokens
  )
    return settings;
  const reserveTokens = Math.min(settings.reserveTokens, Math.floor(contextWindow / 4));
  const keepRecentTokens = Math.min(
    settings.keepRecentTokens,
    Math.floor((contextWindow - reserveTokens) / 2),
  );
  return { ...settings, reserveTokens, keepRecentTokens };
}

function maxRetainedTailTokensForModel(
  contextWindow: number,
  settings: Pick<CompactionSettings, "reserveTokens" | "keepRecentTokens">,
): number {
  const usableWindow = Math.max(0, contextWindow - settings.reserveTokens);
  // Small models clamp `keepRecentTokens` to `usableWindow / 2`, so a normal
  // cut point can land slightly above 50%. Cap at 65% of the usable window (or
  // 2x `keepRecentTokens` on larger windows) to catch truly oversized tails
  // without perturbing ordinary cuts.
  return Math.min(
    Math.floor(usableWindow * 0.65),
    Math.max(settings.keepRecentTokens * 2, Math.min(2_000, Math.floor(usableWindow * 0.4))),
  );
}

/**
 * Legacy cut selection includes the boundary message that crosses
 * `keepRecentTokens`, so a single oversized assistant step (for example long
 * reasoning plus a large file write) can pin most of the model window in
 * `retainedTail`. Advance past oversized messages to the earliest valid suffix
 * that fits. When none fits, summarize everything the model already answered,
 * but never input it has not answered yet.
 */
export function boundPreparationRetainedTail<T extends BoundableCompactionPreparation>(
  preparation: T,
  model: Pick<Model<Api>, "contextWindow"> & { compat?: unknown },
): T {
  const tail = preparation.retainedTail;
  if (tail.length === 0) return preparation;
  const retainsSystemUpdates = modelRetainsSystemUpdates(model);
  const maxTailTokens = maxRetainedTailTokensForModel(model.contextWindow, preparation.settings);
  const suffixTokens = new Array<number>(tail.length + 1);
  suffixTokens[tail.length] = 0;
  for (let index = tail.length - 1; index >= 0; index -= 1) {
    const message = tail[index]!;
    const systemTokens =
      retainsSystemUpdates && message.role === "system"
        ? retainedTailSystemTokens([message], { retainsSystemUpdates })
        : 0;
    suffixTokens[index] = suffixTokens[index + 1]! + estimateTokens(message) + systemTokens;
  }
  if (suffixTokens[0]! <= maxTailTokens) return preparation;

  const latestCut = unansweredInputStart(tail);
  const lastCandidate = Math.min(latestCut, tail.length - 1);
  const orphanedCutIndexes = computeOrphanedCutIndexes(tail);
  let cutIndex = -1;
  // Prefer clean turn boundaries: a cut inside a turn needs its own summary of
  // the turn's earlier part. A turn not split yet is only worth one when a fair
  // share of recent work survives.
  for (let index = 1; index <= lastCandidate; index += 1) {
    if (!isRetainedTailTurnStart(tail[index])) continue;
    if (orphanedCutIndexes[index]) continue;
    if (suffixTokens[index]! <= maxTailTokens) {
      cutIndex = index;
      break;
    }
  }
  if (cutIndex < 0) {
    for (let index = 1; index <= lastCandidate; index += 1) {
      if (tail[index]?.role === "toolResult") continue;
      if (orphanedCutIndexes[index]) continue;
      const keptTokens = suffixTokens[index]!;
      if (keptTokens > maxTailTokens) continue;
      if (preparation.isSplitTurn || keptTokens >= preparation.settings.keepRecentTokens / 4)
        cutIndex = index;
      break;
    }
  }
  if (cutIndex < 0) cutIndex = latestCut;
  const moved = tail.slice(0, cutIndex);
  // System messages alone add nothing to a summary.
  if (moved.every((message) => message.role === "system")) return preparation;
  const keptTail = tail.slice(cutIndex);
  const fileOps: CompactionPreparation["fileOps"] = {
    read: new Set(preparation.fileOps.read),
    written: new Set(preparation.fileOps.written),
    edited: new Set(preparation.fileOps.edited),
  };
  for (const message of moved) extractAidenFileOpsFromMessage(message, fileOps);

  const firstKept = keptTail[0];
  if (!firstKept || isRetainedTailTurnStart(firstKept)) {
    return {
      ...preparation,
      messagesToSummarize: [
        ...preparation.messagesToSummarize,
        ...preparation.turnPrefixMessages,
        ...moved,
      ],
      turnPrefixMessages: [],
      retainedTail: keptTail,
      isSplitTurn: false,
      fileOps,
    };
  }

  let lastTurnStartInMoved = -1;
  for (let index = moved.length - 1; index >= 0; index -= 1) {
    if (isRetainedTailTurnStart(moved[index])) {
      lastTurnStartInMoved = index;
      break;
    }
  }
  if (lastTurnStartInMoved >= 0) {
    return {
      ...preparation,
      messagesToSummarize: [
        ...preparation.messagesToSummarize,
        ...preparation.turnPrefixMessages,
        ...moved.slice(0, lastTurnStartInMoved),
      ],
      turnPrefixMessages: moved.slice(lastTurnStartInMoved),
      retainedTail: keptTail,
      isSplitTurn: true,
      fileOps,
    };
  }
  if (preparation.isSplitTurn) {
    return {
      ...preparation,
      turnPrefixMessages: [...preparation.turnPrefixMessages, ...moved],
      retainedTail: keptTail,
      fileOps,
    };
  }
  return {
    ...preparation,
    messagesToSummarize: [...preparation.messagesToSummarize, ...moved],
    turnPrefixMessages: [],
    retainedTail: keptTail,
    isSplitTurn: false,
    fileOps,
  };
}

function clipSummaryToolArgString(value: string, maxChars: number): string {
  if (value.length <= maxChars) return value;
  const omitted = value.length - maxChars;
  const half = Math.floor(maxChars / 2);
  return `${value.slice(0, half)}\n[... ${omitted} characters omitted ...]\n${value.slice(-half)}`;
}

function isShortScalarSummaryArg(value: unknown): boolean {
  if (value === null || typeof value === "boolean" || typeof value === "number") return true;
  return typeof value === "string" && value.length <= SUMMARY_TOOL_ARG_SHORT_SCALAR_MAX_CHARS;
}

function estimateScalarSummaryArgChars(value: unknown): number {
  if (typeof value === "string") return value.length + 2;
  if (typeof value === "number") return String(value).length;
  if (typeof value === "boolean") return value ? 4 : 5;
  if (value === null) return 4;
  return 16;
}

function boundSummaryToolArgValue(
  value: unknown,
  depth: number,
  ancestors: WeakSet<object>,
  budget: { remaining: number },
): { value: unknown; changed: boolean } {
  if (depth > SUMMARY_TOOL_ARG_MAX_DEPTH) {
    budget.remaining -= 26;
    return { value: "[nested content omitted]", changed: true };
  }
  if (typeof value === "string") {
    const allowed = Math.min(SUMMARY_TOOL_ARG_MAX_CHARS, Math.max(64, budget.remaining));
    if (value.length <= allowed) {
      budget.remaining -= value.length + 2;
      return { value, changed: false };
    }
    const clipped = clipSummaryToolArgString(value, allowed);
    budget.remaining -= clipped.length + 2;
    return { value: clipped, changed: true };
  }
  if (typeof value === "bigint") {
    const allowed = Math.min(SUMMARY_TOOL_ARG_MAX_CHARS, Math.max(64, budget.remaining));
    const text = clipSummaryToolArgString(value.toString(), allowed);
    budget.remaining -= text.length + 2;
    return { value: text, changed: true };
  }
  if (typeof value === "function" || typeof value === "symbol") {
    budget.remaining -= 18;
    return { value: "[unserializable]", changed: true };
  }
  if (value === null || typeof value !== "object") {
    budget.remaining -= estimateScalarSummaryArgChars(value);
    return { value, changed: false };
  }
  if (value instanceof ArrayBuffer || ArrayBuffer.isView(value)) {
    budget.remaining -= 26;
    return { value: "[binary payload omitted]", changed: true };
  }
  if (ancestors.has(value)) {
    budget.remaining -= 12;
    return { value: "[circular]", changed: true };
  }
  ancestors.add(value);
  try {
    if (Array.isArray(value)) {
      budget.remaining -= 2;
      let changed = false;
      const next: unknown[] = [];
      for (let index = 0; index < value.length; index += 1) {
        if (budget.remaining <= 0) {
          const omitted = value.length - index;
          next.push(`[... ${omitted} more ${omitted === 1 ? "item" : "items"} omitted ...]`);
          changed = true;
          break;
        }
        const item = boundSummaryToolArgValue(value[index], depth + 1, ancestors, budget);
        if (item.changed) changed = true;
        next.push(item.value);
        budget.remaining -= 2;
      }
      return changed ? { value: next, changed: true } : { value, changed: false };
    }

    budget.remaining -= 2;
    const entries = Object.entries(value as Record<string, unknown>);
    const reserved = new Set<string>();
    if (depth === 0) {
      // Reserve budget for short scalar keys (priority keys like `path` first)
      // so an earlier huge array or thousands of sibling keys never evicts them.
      let reserveCap = Math.min(1_000, Math.max(0, Math.floor(budget.remaining / 2)));
      const tryReserve = (key: string, item: unknown) => {
        if (reserved.has(key) || !isShortScalarSummaryArg(item)) return;
        const cost = key.length + 4 + estimateScalarSummaryArgChars(item);
        if (cost <= reserveCap && cost <= budget.remaining) {
          reserved.add(key);
          reserveCap -= cost;
          budget.remaining -= cost;
        }
      };
      for (const [key, item] of entries) {
        if (PRIORITY_SUMMARY_ARG_KEYS.has(key)) tryReserve(key, item);
      }
      for (const [key, item] of entries) {
        if (reserveCap < 10) break;
        tryReserve(key, item);
      }
    }
    let changed = false;
    let omittedKeys = 0;
    const nextEntries: Array<[string, unknown]> = [];
    for (const [key, item] of entries) {
      if (reserved.has(key)) {
        nextEntries.push([key, item]);
        continue;
      }
      if (budget.remaining <= 0) {
        omittedKeys += 1;
        changed = true;
        continue;
      }
      budget.remaining -= key.length + 4;
      const bounded = boundSummaryToolArgValue(item, depth + 1, ancestors, budget);
      if (bounded.changed) changed = true;
      nextEntries.push([key, bounded.value]);
    }
    if (omittedKeys > 0) {
      let markerKey = "...";
      if (Object.prototype.hasOwnProperty.call(value, markerKey)) {
        markerKey = "__omitted__";
        let suffix = 1;
        while (Object.prototype.hasOwnProperty.call(value, markerKey)) {
          markerKey = `__omitted_${suffix}__`;
          suffix += 1;
        }
      }
      nextEntries.push([
        markerKey,
        `[${omittedKeys} more ${omittedKeys === 1 ? "key" : "keys"} omitted]`,
      ]);
    }
    return changed
      ? { value: Object.fromEntries(nextEntries), changed: true }
      : { value, changed: false };
  } finally {
    ancestors.delete(value);
  }
}

function boundSummaryToolCallArgs(args: unknown): {
  value: ToolCall["arguments"];
  changed: boolean;
} {
  if (args === null || args === undefined) {
    return { value: {}, changed: true };
  }
  const budget = { remaining: SUMMARY_TOOL_ARGS_TOTAL_BUDGET_CHARS };
  const ancestors = new WeakSet<object>();
  if (typeof args !== "object" || Array.isArray(args)) {
    const bounded = boundSummaryToolArgValue(args, 1, ancestors, budget);
    return { value: { value: bounded.value as ToolCall["arguments"][string] }, changed: true };
  }
  const bounded = boundSummaryToolArgValue(args, 0, ancestors, budget);
  if (bounded.value && typeof bounded.value === "object" && !Array.isArray(bounded.value)) {
    return { value: bounded.value as ToolCall["arguments"], changed: bounded.changed };
  }
  return { value: { value: bounded.value as ToolCall["arguments"][string] }, changed: true };
}

/**
 * Isolated LLM summarization serializes assistant thinking blocks and tool call
 * arguments verbatim. Strip raw thinking and bound oversized tool-call
 * arguments in the summary copy so one large reasoning/file-write step does not
 * blow the summary prompt budget. Never mutates the journal or retained tail.
 */
export function compactMessagesForLlmSummary(messages: readonly AgentMessage[]): AgentMessage[] {
  return messages.map((message) => {
    if (message.role !== "assistant" || !Array.isArray(message.content)) return message;
    let changed = false;
    const nextContent: typeof message.content = [];
    for (const part of message.content) {
      if (part.type === "thinking") {
        changed = true;
        continue;
      }
      if (part.type === "toolCall") {
        const bounded = boundSummaryToolCallArgs(part.arguments);
        if (bounded.changed) {
          changed = true;
          nextContent.push({ ...part, arguments: bounded.value });
          continue;
        }
      }
      nextContent.push(part);
    }
    return changed ? { ...message, content: nextContent } : message;
  });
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
    this.settings = feasibleCompactionBudgets(
      { ...DEFAULT_COMPACTION_SETTINGS, ...options.settings },
      options.model.contextWindow,
      options.engine === "vcc",
    );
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
    tailShortened: boolean,
    customInstructions?: string,
  ): Promise<CompactResult | undefined> {
    const result = await summaryOnCachedPrefix({
      prefix,
      model: this.options.model,
      fileOps: preparation.fileOps,
      reserveTokens: this.settings.reserveTokens,
      signal,
      customInstructions,
      tailShortened,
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
    const preparation =
      prepared.ok && prepared.value
        ? boundPreparationRetainedTail(prepared.value, this.options.model)
        : undefined;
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
      this.cachedSummary(
        prefix,
        preparation,
        signal,
        prepared.ok && preparation !== prepared.value,
      ),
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
      const rawPreparation = preparationResult.value;
      if (!rawPreparation) return { compacted: false, shouldRetry: false };
      const preparation = boundPreparationRetainedTail(rawPreparation, this.options.model);
      const hasEffectiveInput = (candidate: CompactionPreparation) =>
        candidate.messagesToSummarize.some(
          (message) => engine === "vcc" || message.role !== "system",
        ) ||
        candidate.turnPrefixMessages.some(
          (message) => engine === "vcc" || message.role !== "system",
        );
      if (requireEffectiveInput) {
        // LLM serialization omits system messages. A system-only prepared
        // conversation cannot reduce pressure or preserve additional evidence,
        // unless bounding an oversized tail cleanly cut at a newer turn start.
        // VCC and explicit manual/overflow operations keep their own semantics.
        const rawHadEffectiveInput = hasEffectiveInput(rawPreparation);
        const boundedCutAtNewerTurn =
          preparation !== rawPreparation &&
          preparation.retainedTail.length > 0 &&
          isRetainedTailTurnStart(preparation.retainedTail[0]) &&
          hasEffectiveInput(preparation);
        if (!rawHadEffectiveInput && !boundedCutAtNewerTurn) {
          return { compacted: false, shouldRetry: false };
        }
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
      const llmSummaryPreparation: CompactionPreparation = {
        ...summaryPreparation,
        messagesToSummarize: compactMessagesForLlmSummary(summaryPreparation.messagesToSummarize),
        turnPrefixMessages: compactMessagesForLlmSummary(summaryPreparation.turnPrefixMessages),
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
        ? await this.cachedSummary(
            prefix,
            preparation,
            abortController.signal,
            preparation !== rawPreparation,
            customInstructions,
          )
        : undefined;
      if (precomputed) {
        result = precomputed;
      } else if (engine === "vcc") {
        result = await compileLocal();
      } else if (cached) {
        result = cached;
      } else {
        try {
          result = await summarize(llmSummaryPreparation);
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
            rawMessages: AgentMessage[],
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
              // Feed the unclipped channel into VCC so its encoded-payload
              // scrubber sees complete base64 runs and data URIs intact.
              const local = await (this.options.compileVcc ?? compileVccInWorker)(
                recoveryChannelInput(
                  rawMessages,
                  summaryPreparation,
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
            llmSummaryPreparation.messagesToSummarize,
            summaryPreparation.messagesToSummarize,
          );
          const turnPrefixMessages = preparation.isSplitTurn
            ? await reduceChannel(
                "turn-prefix",
                llmSummaryPreparation.turnPrefixMessages,
                summaryPreparation.turnPrefixMessages,
              )
            : llmSummaryPreparation.turnPrefixMessages;
          recoveryStage = "semantic-summary";
          result = await summarize({
            ...llmSummaryPreparation,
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
