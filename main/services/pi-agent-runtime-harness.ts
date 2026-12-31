import {
  INITIAL_PI_MANAGED_RUN_STATE,
  piManagedQueueBlock,
  transitionPiManagedRun,
  type PiManagedRunEvent,
} from "./pi-managed-run-state.js";
import { MODEL_CALL_RETRY_POLICY } from "./model-call-retry.js";
import { mediaRouteForModel } from "./media-limit.js";
import { createSideBySideToolPolicy } from "./side-by-side-tools.js";
import { cutOffContinuationMessage, keptCutOffReply, type CutOffReason } from "./cut-off-reply.js";
import { runtimeSupportsPdf } from "./generation-runtime.js";
import { verificationIdentity } from "./pi-verification-store.js";
import { hostCommandObservation } from "./pi-host-command-observation.js";
import { toolOutputScope } from "./tool-output-store.js";
import { recordAttendedToolArguments } from "./assistant/tool-loop-guard.js";
import { AIDEN_PI_CLIENT_IDENTITY } from "./pi-client-identity.js";
import {
  Agent,
  runToolCall,
  type AgentToolCallOutcome,
  type AgentTurnDecision,
  type AfterToolCallContext,
  type AfterToolCallResult,
  type AgentEvent,
  type AgentMessage,
  type AgentOptions,
  type AgentState,
  type AgentTool,
  type BeforeToolCallContext,
  type BeforeToolCallResult,
} from "@earendil-works/pi-agent-core";
import {
  type AgentHarnessResources,
  type AgentHarnessStreamOptions,
  type AgentHarnessStreamOptionsPatch,
  formatSkillsForSystemPrompt,
} from "./pi-legacy-harness.js";
import {
  getCurrentSystemPrompt,
  getCurrentSystemMessage,
  type Api,
  type AssistantMessage,
  type ImageContent,
  type ToolResultMessage,
  type Model,
  type Models,
  type ProviderResponse,
  type SimpleStreamOptions,
  type NestedToolCalls,
  type JsonObject,
} from "@earendil-works/pi-ai";
import { randomUUID } from "node:crypto";
import {
  PiCompactionCoordinator as PiCompactionCoordinatorImpl,
  type PiCompactionCheckResult,
  type PiCompactionCoordinator,
  type PiCompactionCoordinatorOptions,
} from "./pi-compaction-core.js";
import { appendPiMessages } from "./pi-compaction-session-store.js";
import type { PiEntryProjector, PiSessionPort } from "./pi-session-port.js";
import {
  PiRuntimeEventChannel,
  projectPiRuntimeAgentEvent,
  type PiRuntimeEventObserver,
  type PiRuntimeEventState,
  type PiRuntimeIdentity,
} from "./pi-runtime-events.js";
import {
  piRuntimeTerminalDigest,
  type DurablePiRuntimeEffectOwner,
  type DurablePiRuntimeOperationState,
} from "./pi-runtime-effect-core.js";
import type { PiRuntimeEffectStore } from "./pi-runtime-effect-store.js";
import { piRuntimePrivateFailure } from "./pi-runtime-failure.js";
import { isPiCodemodeCallable, piRuntimeReplayPolicy } from "./pi-runtime-tool.js";
import {
  providerFailureDiagnosticFields,
  providerFailureFromTerminalOutcome,
} from "./provider-failure.js";
import { writeDiagnosticEvent } from "./diagnostic-journal.js";
import type { ProviderFailureV1 } from "../../renderer/shared/provider-failure.js";
import {
  modelRetainsSystemUpdates,
  projectNextContextUsage,
  type GenerationContextTransform,
  type GenerationEmergencyProjection,
  type GenerationContextOptions,
  type NextContextUsageProjection,
} from "./generation-context.js";

export type PiHarnessFaultSource =
  | "extension_context"
  | "extension_before_tool"
  | "extension_after_tool"
  | "extension_finish_turn"
  | "extension_before_provider"
  | "extension_provider_payload"
  | "extension_after_provider"
  | "extension_runtime_observer"
  | "extension_observer"
  | "host_context"
  | "host_before_tool"
  | "host_after_tool"
  | "host_provider_hook"
  | "inference"
  | "host_prepare_turn"
  | "session"
  | "compaction"
  | "lifecycle_subscriber";

export interface PiHarnessFault {
  source: PiHarnessFaultSource;
  extensionId?: string;
  error: Error;
}

/** A frozen view of one finished turn, offered to extensions. */
export interface PiExtensionTurn {
  readonly message: AssistantMessage;
  readonly toolResults: readonly ToolResultMessage[];
}

/** Extensions may only end a run; they can never force another request. */
export interface PiExtensionTurnDecision {
  action: "end";
}

export interface PiAgentRuntimeExtension {
  /** Stable identity used for diagnostics and future trusted-plugin loading. */
  id: string;
  /** Static prompt contribution snapshotted when the harness is created. */
  systemPrompt?: string;
  /** Bounded per-turn data appended after every cache-stable prompt/resource block. */
  volatileSystemPrompt?: string;
  /** Pi-native tools contributed to this one runtime. */
  tools?: readonly AgentTool[];
  /** Pi-compatible skills/templates snapshotted with the runtime. */
  resources?: AgentHarnessResources;
  /** Custom durable entry projection into provider context. */
  entryProjectors?: Readonly<Record<string, PiEntryProjector>>;
  transformContext?: (messages: AgentMessage[], signal?: AbortSignal) => Promise<AgentMessage[]>;
  beforeToolCall?: (
    context: BeforeToolCallContext,
    signal?: AbortSignal,
  ) => Promise<BeforeToolCallResult | undefined>;
  afterToolCall?: (
    context: AfterToolCallContext,
    signal?: AbortSignal,
  ) => Promise<AfterToolCallResult | undefined>;
  /**
   * Turn-end vote composed by the harness. Error and aborted responses never
   * reach it; any extension returning `{ action: "end" }` ends the run.
   */
  finishTurn?: (
    turn: PiExtensionTurn,
    signal?: AbortSignal,
  ) => Promise<PiExtensionTurnDecision | undefined> | PiExtensionTurnDecision | undefined;
  beforeProviderRequest?: (
    context: PiProviderRequestContext,
    signal?: AbortSignal,
  ) => Promise<PiProviderRequestPatch | undefined>;
  beforeProviderPayload?: (
    context: PiProviderPayloadContext,
    signal?: AbortSignal,
  ) => Promise<unknown | undefined>;
  afterProviderResponse?: (
    context: PiProviderResponseContext,
    signal?: AbortSignal,
  ) => Promise<void> | void;
  /** Ordered best-effort canonical events; never part of critical durability. */
  onRuntimeEvent?: PiRuntimeEventObserver;
  /** Passive observers can report activity but cannot break a Pi run. */
  onEvent?: (event: AgentEvent, signal: AbortSignal) => Promise<void> | void;
}

/**
 * Pi's own `identity` option (the request `ClientIdentity`) is fixed by the
 * host to `AIDEN_PI_CLIENT_IDENTITY`; `identity` here is the runtime identity.
 */
export interface PiAgentRuntimeHarnessOptions extends Omit<
  AgentOptions,
  "toolExecution" | "identity"
> {
  /** A settled spending stop ends both Pi tool turns and managed provider recovery. */
  spendingLimitReached?: () => Promise<boolean>;
  extensions?: readonly PiAgentRuntimeExtension[];
  /** Fully resolved immutable contributions for one foreground operation. */
  contributions?: PiRuntimeContributionSnapshot;
  /** Host-admitted tools callable through codemode, omitted from provider declarations. */
  deferredTools?: readonly AgentTool[];
  /**
   * Host-admitted deferred tools that became available after the run started
   * (MCP servers that finished discovery late). Read on every inventory
   * lookup; a tool whose name is already taken or that is not codemode
   * callable is ignored. Never part of provider declarations.
   */
  lateDeferredTools?: () => readonly AgentTool[];
  /** Owning Pi collection retained for native Harness-compatible operations. */
  models?: Models;
  resources?: AgentHarnessResources;
  identity?: PiRuntimeIdentity;
  onFault?: (fault: PiHarnessFault) => void;
  durability?: PiRuntimeSessionBinding;
  /**
   * Advisory snapshot of the next-request projection, emitted at the same
   * moments the runtime consults it (preflight, each prepared turn, and again
   * after a compaction changed the message set). Powers the composer meter.
   */
  onContextProjection?: (
    projection: NextContextUsageProjection,
    options: GenerationContextOptions,
  ) => void;
  /** Prompt parts the host recorded while assembling the prompt, for the context breakdown. */
  contextPromptSections?: GenerationContextOptions["promptSections"];
}

function compactionHostFault(
  result: PiCompactionCheckResult,
): Extract<PiRuntimeHostFaultKind, "inference" | "policy"> | undefined {
  return result.failureCode === "host-inference"
    ? "inference"
    : result.failureCode === "host-policy"
      ? "policy"
      : undefined;
}

export interface PiRuntimeContributionSnapshot {
  revision: number;
  extensions: readonly PiAgentRuntimeExtension[];
  systemPrompt: string;
  tools: readonly AgentTool[];
  resources: AgentHarnessResources;
}

export interface PiProviderRequestContext {
  model: Model<Api>;
  sessionId?: string;
  /** Secret-free curated options. Auth, callbacks, and the live signal are never exposed. */
  options: Readonly<AgentHarnessStreamOptions>;
}

export type PiProviderRequestPatch = AgentHarnessStreamOptionsPatch;

export interface PiProviderPayloadContext {
  model: Model<Api>;
  payload: unknown;
}

export interface PiProviderResponseContext {
  model: Model<Api>;
  response: ProviderResponse;
}

export type PiRuntimeFailureReason =
  | "request-failed"
  | "context-overflow"
  | "compaction-failed"
  | "output-limit"
  | "interrupted";

export type PiRuntimeHostFaultKind =
  | "session"
  | "compaction"
  | "inference"
  | "lifecycle"
  | "policy"
  | "invariant";

export type PiRuntimeTerminalOutcome = (
  | {
      kind: "completed";
      finalMessage: AssistantMessage;
      finalMessageWasAbandoned?: false;
      attempts: number;
    }
  | {
      kind: "app_cancelled";
      finalMessage?: AssistantMessage;
      finalMessageWasAbandoned?: boolean;
      attempts: number;
    }
  | {
      kind: "provider_failed";
      reason: PiRuntimeFailureReason;
      finalMessage?: AssistantMessage;
      /** Closed renderer-safe classification captured before raw error text is removed. */
      providerFailure?: ProviderFailureV1;
      /** True only when recovery removed finalMessage from the Pi branch. */
      finalMessageWasAbandoned?: boolean;
      attempts: number;
    }
  | {
      kind: "host_failed";
      faultKind: PiRuntimeHostFaultKind;
      finalMessage?: AssistantMessage;
      finalMessageWasAbandoned?: boolean;
      attempts: number;
    }
) & { emergencyProjection?: Exclude<GenerationEmergencyProjection, { kind: "none" }> };

export interface PiRuntimeSessionBinding {
  session: PiSessionPort | Promise<PiSessionPort>;
  initialMessages?: readonly AgentMessage[];
  compaction: Omit<PiCompactionCoordinatorOptions, "session">;
  /** Explicit model override; omitted to preserve the default request safety budget. */
  compactionReserveTokens?: number;
  appendMessages?: (
    session: PiSessionPort,
    messages: readonly AgentMessage[],
    visibleChatMessageId?: string,
  ) => Promise<void>;
  /**
   * Host adapter for atomically journaling a visible user plus its sync
   * marker, followed by the run input's `following` host messages.
   */
  appendInput?: (
    session: PiSessionPort,
    message: AgentMessage,
    following: readonly AgentMessage[],
  ) => Promise<void>;
  /**
   * Foreground projection must save queued user guidance before Pi can
   * continue. It runs inside the managed fault boundary: app cancellation
   * aborts `signal` and stops waiting, while a rejection closes the run as a
   * `session` host failure. Accepted input that never became visible chat is
   * returned by `takeUndeliveredQueuedMessages()`.
   */
  beforeQueuedUser?: (message: AgentMessage, signal: AbortSignal) => Promise<string>;
  signal?: AbortSignal;
  onJournalError?: (error: unknown) => void;
  /**
   * Section keys of system patches the host adds between model steps that
   * belong in the journal. A system message the host's prepareNextTurn adds
   * with one of these sections is journaled; every other host patch stays
   * per-run memory. The journal is model context only, never visible chat.
   */
  durableSections?: readonly string[];
  /** Separate, non-rollbackable evidence for tool effects that may escape the chat journal. */
  effects?: {
    store: PiRuntimeEffectStore;
    chatId: string;
  };
}

export type PiRuntimeRunInput =
  | { kind: "continue-durable-tail" }
  | {
      kind: "append-and-run";
      message: AgentMessage;
      /**
       * Host messages journaled right after `message`, never shown as the
       * person's words: the turn's hook context and state update. Journaling
       * them keeps every later request's history identical to this one's.
       */
      following?: readonly AgentMessage[];
    };

/** Every provider retry of a run of failures plus one compact-and-retry. */
const PI_RUNTIME_MAX_ATTEMPTS = MODEL_CALL_RETRY_POLICY.maxRetries + 2;

export interface PiRuntimeRetryEvent {
  /** The try about to start, from 2. */
  attempt: number;
  /** The most tries this run of failures may take. */
  maxAttempts: number;
  reason: "provider" | "overflow";
  delayMs: number;
  /** The failed reply's text stays, and the next try continues it. */
  keepsPartial?: boolean;
}

export interface PiRuntimeContinueEvent {
  /** 1 for the first continuation of this run. */
  continuation: number;
  maxContinuations: number;
  reason: CutOffReason;
}

export interface PiRuntimeRunOptions {
  /** Opens the host's visible-turn transaction after prior-tail repair. */
  beforeDurableTurn?: (signal: AbortSignal) => Promise<void> | void;
  onRetry?: (event: PiRuntimeRetryEvent) => Promise<void> | void;
  /**
   * Continue a reply cut off by the output limit or by a stream that dropped
   * after it started, keeping what it wrote, up to this many times per run.
   * Unset or 0 keeps the earlier behavior: the output limit ends the run and
   * a dropped stream retries from the start of that reply.
   */
  maxCutOffContinuations?: number;
  /** Called before the continuation is sent; a dropped stream also reports its retry. */
  onContinue?: (event: PiRuntimeContinueEvent) => Promise<void> | void;
  /**
   * Asked when a reply ends normally (stop reason "stop"), before the run
   * completes. Returning `continueWith` text keeps the run going with that
   * text as a host message, at most `maxStopContinuations` times per run.
   * Never asked after an abort, an error, an output-limit stop or a Stop by
   * the person; a throw or a cancellation completes the run as it was.
   */
  onStop?: (
    event: PiRuntimeStopEvent,
  ) => Promise<PiRuntimeStopDecision | undefined> | PiRuntimeStopDecision | undefined;
  /** Unset or 0 never asks `onStop`. */
  maxStopContinuations?: number;
}

export interface PiRuntimeStopEvent {
  finalMessage: AssistantMessage;
  /** Stop continuations already made in this run; 0 for the first ask. */
  continuations: number;
  maxContinuations: number;
  signal: AbortSignal;
}

export interface PiRuntimeStopDecision {
  /** The host message the model receives before it continues. Blank ends the run. */
  continueWith?: string;
}

export interface PiRuntimeQueueOptions {
  /**
   * The host already committed this input to the visible chat under this id
   * before admission. Emission reuses it instead of projecting a second copy,
   * and a run that ends before emission does not report it as undelivered:
   * it is durable conversation history the next turn syncs into Pi.
   */
  visibleChatMessageId?: string;
}

export type PiRuntimeQueueReceipt =
  | { accepted: true; queue: "steer" | "follow-up" }
  | {
      accepted: false;
      reason: "not-active" | "cancelled" | "invalid-message" | "capacity";
    };

export class PiAgentRuntimeHostError extends Error {
  readonly code = "pi_harness_host_failure";

  constructor(
    message: string,
    readonly faultKind: PiRuntimeHostFaultKind,
  ) {
    super(message);
    this.name = "PiAgentRuntimeHostError";
  }
}

class PiManagedCancellationError extends Error {
  constructor() {
    super("The app cancelled the managed Pi runtime operation.");
    this.name = "PiManagedCancellationError";
  }
}

/**
 * True when `onJournalError` reports that Stop interrupted a journal write
 * rather than that the write failed. The write may still land, so the host
 * must still treat the journal as unhealthy and recover the visible turn.
 */
export function isPiManagedCancellationError(error: unknown): boolean {
  return error instanceof PiManagedCancellationError;
}

/**
 * System messages in `next` that carry one of `keys` as a section and were not
 * already in `previous`. Messages are compared by role, timestamp and sections,
 * not identity, since a host step may copy the transcript it returns.
 */
function newDurableSectionMessages(
  previous: readonly AgentMessage[],
  next: readonly AgentMessage[],
  keys: readonly string[],
): AgentMessage[] {
  const sectionsOf = (message: AgentMessage): Record<string, unknown> | undefined => {
    if (message.role !== "system") return undefined;
    const sections = (message as { sections?: unknown }).sections;
    return sections && typeof sections === "object"
      ? (sections as Record<string, unknown>)
      : undefined;
  };
  const durable = (message: AgentMessage) => {
    const sections = sectionsOf(message);
    return Boolean(sections && keys.some((key) => key in sections));
  };
  const fingerprint = (message: AgentMessage) =>
    JSON.stringify([message.timestamp, sectionsOf(message)]);
  const seen = new Set(previous.filter(durable).map(fingerprint));
  const added: AgentMessage[] = [];
  for (const message of next) {
    if (!durable(message)) continue;
    const key = fingerprint(message);
    if (seen.has(key)) continue;
    seen.add(key);
    added.push(message);
  }
  return added;
}

function toError(error: unknown): Error {
  return error instanceof Error ? error : new Error(String(error));
}

function closedFailureMessage(message: AssistantMessage, errorMessage: string): AssistantMessage {
  const { diagnostics: _diagnostics, ...safe } = message;
  return {
    ...structuredClone(safe),
    errorMessage,
  };
}

function validateExtensions(extensions: readonly PiAgentRuntimeExtension[]): void {
  const extensionIds = new Set<string>();
  for (const extension of extensions) {
    const id = extension.id.trim();
    if (!/^[a-z][a-z0-9._-]{0,63}$/u.test(id) || extensionIds.has(id)) {
      throw new Error("Pi runtime extension identities must be unique and non-empty.");
    }
    extensionIds.add(id);
  }
}

/** Deep-frozen host snapshots need not be cloned or frozen again across passes. */
const frozenHostSnapshots = new WeakSet<object>();

function snapshotExtension(extension: PiAgentRuntimeExtension): PiAgentRuntimeExtension {
  if (frozenHostSnapshots.has(extension)) return extension;
  const seen = new Map<object, object>();
  const tools = extension.tools
    ? Object.freeze(extension.tools.map((tool) => snapshotAgentTool(tool, seen)))
    : undefined;
  if (tools) frozenHostSnapshots.add(tools);
  const entryProjectors = extension.entryProjectors
    ? Object.freeze({ ...extension.entryProjectors })
    : undefined;
  if (entryProjectors) frozenHostSnapshots.add(entryProjectors);
  const snapshot = Object.freeze({
    id: extension.id.trim(),
    ...(extension.systemPrompt === undefined ? {} : { systemPrompt: extension.systemPrompt }),
    ...(extension.volatileSystemPrompt === undefined
      ? {}
      : { volatileSystemPrompt: extension.volatileSystemPrompt }),
    ...(tools === undefined ? {} : { tools }),
    ...(extension.resources === undefined
      ? {}
      : { resources: snapshotResources(extension.resources) }),
    ...(entryProjectors === undefined ? {} : { entryProjectors }),
    ...(extension.transformContext === undefined
      ? {}
      : { transformContext: extension.transformContext }),
    ...(extension.beforeToolCall === undefined ? {} : { beforeToolCall: extension.beforeToolCall }),
    ...(extension.afterToolCall === undefined ? {} : { afterToolCall: extension.afterToolCall }),
    ...(extension.finishTurn === undefined ? {} : { finishTurn: extension.finishTurn }),
    ...(extension.beforeProviderRequest === undefined
      ? {}
      : { beforeProviderRequest: extension.beforeProviderRequest }),
    ...(extension.beforeProviderPayload === undefined
      ? {}
      : { beforeProviderPayload: extension.beforeProviderPayload }),
    ...(extension.afterProviderResponse === undefined
      ? {}
      : { afterProviderResponse: extension.afterProviderResponse }),
    ...(extension.onRuntimeEvent === undefined ? {} : { onRuntimeEvent: extension.onRuntimeEvent }),
    ...(extension.onEvent === undefined ? {} : { onEvent: extension.onEvent }),
  });
  frozenHostSnapshots.add(snapshot);
  return snapshot;
}

/** `seen` is shared across one inventory so tools that reference one server's discovery record keep sharing one frozen copy. */
function snapshotAgentTool(tool: AgentTool, seen: Map<object, object>): AgentTool {
  if (frozenHostSnapshots.has(tool)) return tool;
  const cached = seen.get(tool);
  if (cached) return cached as AgentTool;
  const discovery = (tool as AgentTool & { discovery?: unknown }).discovery;
  const snapshot = Object.freeze({
    ...tool,
    parameters: cloneAndDeepFreeze(tool.parameters, seen),
    ...(discovery === undefined ? {} : { discovery: cloneAndDeepFreeze(discovery, seen) }),
  });
  seen.set(tool, snapshot);
  frozenHostSnapshots.add(snapshot);
  return snapshot;
}

function snapshotResources(resources: AgentHarnessResources): AgentHarnessResources {
  if (frozenHostSnapshots.has(resources)) return resources;
  const skills = resources.skills
    ? Object.freeze(resources.skills.map((skill) => cloneAndDeepFreeze(skill)))
    : undefined;
  if (skills) frozenHostSnapshots.add(skills);
  const promptTemplates = resources.promptTemplates
    ? Object.freeze(resources.promptTemplates.map((template) => cloneAndDeepFreeze(template)))
    : undefined;
  if (promptTemplates) frozenHostSnapshots.add(promptTemplates);
  const snapshot = Object.freeze({
    ...(skills ? { skills } : {}),
    ...(promptTemplates ? { promptTemplates } : {}),
  }) as AgentHarnessResources;
  frozenHostSnapshots.add(snapshot);
  return snapshot;
}

function cloneAndDeepFreeze<T>(value: T, seen = new Map<object, object>(), depth = 0): T {
  if (!value || typeof value !== "object") return value;
  if (frozenHostSnapshots.has(value)) return value;
  const existing = seen.get(value);
  if (existing) return existing as T;
  const isArr = Array.isArray(value);
  const proto = Object.getPrototypeOf(value);
  const isPlain =
    proto === Object.prototype || proto === null || (isArr && proto === Array.prototype);
  const clone: object = isArr
    ? proto === Array.prototype
      ? new Array(value.length)
      : Object.setPrototypeOf(new Array(value.length), proto)
    : proto === Object.prototype
      ? {}
      : Object.create(proto);
  seen.set(value, clone);
  const keys = Reflect.ownKeys(value);
  for (let i = 0; i < keys.length; i += 1) {
    const key = keys[i]!;
    if (isArr && key === "length") continue;
    const descriptor = Object.getOwnPropertyDescriptor(value, key);
    if (!descriptor) continue;
    if (
      isPlain &&
      "value" in descriptor &&
      descriptor.enumerable &&
      descriptor.configurable &&
      descriptor.writable &&
      key !== "__proto__"
    ) {
      const propValue = descriptor.value;
      (clone as Record<PropertyKey, unknown>)[key] =
        propValue && typeof propValue === "object"
          ? cloneAndDeepFreeze(propValue, seen, depth + 1)
          : propValue;
    } else {
      Object.defineProperty(
        clone,
        key,
        "value" in descriptor
          ? {
              ...descriptor,
              value: cloneAndDeepFreeze(descriptor.value, seen, depth + 1),
            }
          : descriptor,
      );
    }
  }
  const frozen = Object.freeze(clone) as T;
  if (depth === 0) {
    for (const frozenClone of seen.values()) {
      frozenHostSnapshots.add(frozenClone);
    }
  }
  return frozen;
}

/**
 * Builds a deeply-immutable view of a plain object whose own object-valued data
 * properties are cloned and deep-frozen lazily on first read. Non-plain objects,
 * arrays, symbols, accessors, and non-default descriptors fall back to eager
 * `cloneAndDeepFreeze`.
 */
function lazyFreezePlainObject<T>(value: T, maxLazyDepth: number): T {
  if (!value || typeof value !== "object") return value;
  if (frozenHostSnapshots.has(value)) return value;
  if (maxLazyDepth <= 0 || Array.isArray(value)) return cloneAndDeepFreeze(value);
  const proto = Object.getPrototypeOf(value);
  if (proto !== Object.prototype && proto !== null) return cloneAndDeepFreeze(value);
  const keys = Reflect.ownKeys(value);
  const entries: Array<{ key: string; raw: unknown }> = [];
  for (let i = 0; i < keys.length; i += 1) {
    const key = keys[i]!;
    if (typeof key !== "string" || key === "__proto__") return cloneAndDeepFreeze(value);
    const descriptor = Object.getOwnPropertyDescriptor(value, key);
    if (
      !descriptor ||
      !("value" in descriptor) ||
      !descriptor.enumerable ||
      !descriptor.configurable ||
      !descriptor.writable
    ) {
      return cloneAndDeepFreeze(value);
    }
    entries.push({ key, raw: descriptor.value });
  }
  const wrapper: Record<string, unknown> = proto === null ? Object.create(null) : {};
  for (let i = 0; i < entries.length; i += 1) {
    const { key, raw } = entries[i]!;
    if (!raw || typeof raw !== "object" || frozenHostSnapshots.has(raw)) {
      wrapper[key] = raw;
    } else {
      let cached: unknown;
      let resolved = false;
      Object.defineProperty(wrapper, key, {
        enumerable: true,
        get() {
          if (!resolved) {
            cached = lazyFreezePlainObject(raw, maxLazyDepth - 1);
            resolved = true;
          }
          return cached;
        },
      });
    }
  }
  const frozen = Object.freeze(wrapper);
  frozenHostSnapshots.add(frozen);
  return frozen as T;
}

function defineLazyFrozenProperty(
  target: Record<string, unknown>,
  key: string,
  compute: () => unknown,
): void {
  let cached: unknown;
  let resolved = false;
  Object.defineProperty(target, key, {
    enumerable: true,
    get() {
      if (!resolved) {
        cached = compute();
        resolved = true;
      }
      return cached;
    },
  });
}

/**
 * Freezes tool-call hook inputs while deferring deep cloning of `context`
 * (`messages` / `tools`) until an extension explicitly accesses it. When
 * `lazyFields` is enabled (for finalized `afterToolCall` snapshots), `toolCall`,
 * `args`, and `result` fields are likewise frozen lazily on first read.
 */
function snapshotToolHookContext<
  T extends {
    toolCall: unknown;
    args: unknown;
    context: unknown;
    result?: unknown;
    isError?: boolean;
  },
>(value: T, options?: { lazyFields?: boolean }): T {
  const snapshot: Record<string, unknown> = {};
  if (options?.lazyFields) {
    defineLazyFrozenProperty(snapshot, "toolCall", () => cloneAndDeepFreeze(value.toolCall));
    defineLazyFrozenProperty(snapshot, "args", () => cloneAndDeepFreeze(value.args));
    if ("result" in value) {
      defineLazyFrozenProperty(snapshot, "result", () => lazyFreezePlainObject(value.result, 2));
    }
  } else {
    snapshot.toolCall = cloneAndDeepFreeze(value.toolCall);
    snapshot.args = cloneAndDeepFreeze(value.args);
    if ("result" in value) {
      snapshot.result = cloneAndDeepFreeze(value.result);
    }
  }
  if ("isError" in value) {
    snapshot.isError = value.isError;
  }
  defineLazyFrozenProperty(snapshot, "context", () => cloneAndDeepFreeze(value.context));
  return Object.freeze(snapshot) as T;
}

function composeTools(
  baseTools: readonly AgentTool[],
  extensions: readonly PiAgentRuntimeExtension[],
): AgentTool[] {
  const seen = new Map<object, object>();
  const tools = [
    ...baseTools.map((tool) => snapshotAgentTool(tool, seen)),
    ...extensions.flatMap(
      (extension) => extension.tools?.map((tool) => snapshotAgentTool(tool, seen)) ?? [],
    ),
  ];
  const names = new Set<string>();
  for (const tool of tools) {
    if (!tool.name || names.has(tool.name)) {
      throw new Error(`Pi runtime tool name is missing or duplicated: ${tool.name || "<empty>"}.`);
    }
    names.add(tool.name);
  }
  return tools;
}

/** The skills listing extensions contribute to the composed system prompt. */
export function extensionSkillsPrompt(extensions: readonly PiAgentRuntimeExtension[]): string {
  return formatSkillsForSystemPrompt(
    extensions.flatMap((extension) => extension.resources?.skills ?? []),
  );
}

/**
 * The frozen-state tail extensions append to the composed system prompt, after
 * every cache-stable part. Empty when no extension has one.
 */
export function extensionVolatileSystemPrompt(
  extensions: readonly PiAgentRuntimeExtension[],
): string {
  return extensions
    .map((extension) => extension.volatileSystemPrompt?.trim())
    .filter((value): value is string => Boolean(value))
    .join("\n\n");
}

function composeSystemPrompt(
  basePrompt: string,
  extensions: readonly PiAgentRuntimeExtension[],
): string {
  const contributions = extensions
    .map((extension) => extension.systemPrompt?.trim())
    .filter((value): value is string => Boolean(value));
  const skillsPrompt = extensionSkillsPrompt(extensions);
  return [basePrompt, ...contributions, skillsPrompt, extensionVolatileSystemPrompt(extensions)]
    .filter(Boolean)
    .join("\n\n");
}

function composeResources(
  baseResources: AgentHarnessResources,
  extensions: readonly PiAgentRuntimeExtension[],
): AgentHarnessResources {
  const skills = [
    ...(baseResources.skills ?? []),
    ...extensions.flatMap((extension) => extension.resources?.skills ?? []),
  ];
  const promptTemplates = [
    ...(baseResources.promptTemplates ?? []),
    ...extensions.flatMap((extension) => extension.resources?.promptTemplates ?? []),
  ];
  for (const [kind, resources] of [
    ["skill", skills],
    ["prompt template", promptTemplates],
  ] as const) {
    const names = new Set<string>();
    for (const resource of resources) {
      if (!resource.name.trim() || names.has(resource.name)) {
        throw new Error(`Pi runtime ${kind} name is missing or duplicated: ${resource.name}.`);
      }
      names.add(resource.name);
    }
  }
  return snapshotResources({ skills, promptTemplates });
}

function composeEntryProjectors(
  extensions: readonly PiAgentRuntimeExtension[],
  onError: (extensionId: string, error: unknown) => never,
): Readonly<Record<string, PiEntryProjector>> {
  const projectors: Record<string, PiEntryProjector> = {};
  for (const extension of extensions) {
    for (const [customType, projector] of Object.entries(extension.entryProjectors ?? {})) {
      if (!customType.trim() || customType.startsWith("aiden.") || projectors[customType]) {
        throw new Error(
          `Pi runtime custom entry projector is reserved, missing, or duplicated: ${customType || "<empty>"}.`,
        );
      }
      projectors[customType] = (entry, index, entries) => {
        try {
          const visibleEntries = entries.filter(
            (candidate) => candidate.type !== "custom" || candidate.customType === customType,
          );
          const visibleIndex = visibleEntries.findIndex((candidate) => candidate.id === entry.id);
          const projected = projector(
            structuredClone(entry),
            visibleIndex < 0 ? index : visibleIndex,
            structuredClone(visibleEntries),
          );
          return projected === undefined ? undefined : structuredClone(projected);
        } catch (error) {
          return onError(extension.id, error);
        }
      };
    }
  }
  return Object.freeze(projectors);
}

const PRIVATE_PROVIDER_HEADERS = new Set([
  "authorization",
  "authentication-info",
  "proxy-authenticate",
  "proxy-authorization",
  "proxy-authentication-info",
  "set-cookie",
  "cookie",
  "api-key",
  "x-api-key",
  "x-auth-token",
  "x-goog-api-key",
  "x-goog-user-project",
  "ocp-apim-subscription-key",
  "cf-access-client-id",
  "cf-access-client-secret",
  "cf-aig-authorization",
]);

function isPrivateProviderHeader(name: string): boolean {
  const lower = name.toLowerCase();
  return PRIVATE_PROVIDER_HEADERS.has(lower) || lower.startsWith("x-amz-");
}

function publicProviderResponseHeaders(
  headers: Readonly<Record<string, string>>,
): Record<string, string> {
  return Object.fromEntries(
    Object.entries(headers).filter(([name]) => {
      const lower = name.toLowerCase();
      return (
        lower === "content-length" ||
        lower === "content-type" ||
        lower === "date" ||
        lower === "request-id" ||
        lower === "retry-after" ||
        lower === "server-timing" ||
        lower === "traceparent" ||
        lower === "x-correlation-id" ||
        lower === "x-request-id" ||
        lower.startsWith("ratelimit-") ||
        lower.startsWith("x-ratelimit-")
      );
    }),
  );
}

function unwrapExtensionAgentMessages(
  messages: unknown,
  hostMessagesByFrozen: WeakMap<object, AgentMessage>,
): AgentMessage[] {
  if (!Array.isArray(messages)) {
    throw new Error("Pi runtime context extension returned an invalid message list.");
  }
  const result = new Array<AgentMessage>(messages.length);
  for (let i = 0; i < messages.length; i += 1) {
    const message: unknown = messages[i];
    if (
      message === null ||
      typeof message !== "object" ||
      typeof (message as { role?: unknown }).role !== "string"
    ) {
      throw new Error("Pi runtime context extension returned an invalid message.");
    }
    const original = hostMessagesByFrozen.get(message);
    // Unchanged frozen views map back to their immutable host message so
    // downstream WeakMap caches (such as prompt-cache telemetry) keep hitting.
    // Any newly created or modified message is defensively cloned to break aliases.
    result[i] = original ?? (structuredClone(message) as AgentMessage);
  }
  return result;
}

function cloneAfterToolPatch(patch: AfterToolCallResult): AfterToolCallResult {
  if (patch === null || typeof patch !== "object" || Array.isArray(patch)) {
    throw new Error("Pi runtime tool-result extension returned an invalid patch.");
  }
  return structuredClone(patch);
}

function snapshotQueuedMessage(
  message: AgentMessage,
): { message: AgentMessage; fingerprint: string } | undefined {
  try {
    const snapshot = structuredClone(message);
    return { message: snapshot, fingerprint: JSON.stringify(snapshot) };
  } catch {
    return undefined;
  }
}

export function resolvePiAgentRuntimeStaticContributions(
  systemPrompt: string,
  tools: readonly AgentTool[],
  extensions: readonly PiAgentRuntimeExtension[],
): { systemPrompt: string; tools: AgentTool[] } {
  validateExtensions(extensions);
  return {
    systemPrompt: composeSystemPrompt(systemPrompt, extensions),
    tools: composeTools(tools, extensions),
  };
}

export function resolvePiAgentRuntimeContributionSnapshot(
  systemPrompt: string,
  tools: readonly AgentTool[],
  resources: AgentHarnessResources,
  extensions: readonly PiAgentRuntimeExtension[],
  revision = 0,
): PiRuntimeContributionSnapshot {
  const extensionSnapshot = Object.freeze(extensions.map(snapshotExtension));
  validateExtensions(extensionSnapshot);
  return Object.freeze({
    revision,
    extensions: extensionSnapshot,
    systemPrompt: composeSystemPrompt(systemPrompt, extensionSnapshot),
    tools: Object.freeze(composeTools(tools, extensionSnapshot)),
    resources: composeResources(resources, extensionSnapshot),
  });
}

function applyProviderRequestPatch(
  options: SimpleStreamOptions,
  patch: PiProviderRequestPatch,
): SimpleStreamOptions {
  if (
    patch.transport !== undefined &&
    !["sse", "websocket", "websocket-cached", "auto"].includes(patch.transport)
  ) {
    throw new Error("Pi provider request patch transport is invalid.");
  }
  if (
    patch.cacheRetention !== undefined &&
    !["none", "short", "long"].includes(patch.cacheRetention)
  ) {
    throw new Error("Pi provider request patch cache retention is invalid.");
  }
  for (const [name, value] of [
    ["timeoutMs", patch.timeoutMs],
    ["maxRetries", patch.maxRetries],
    ["maxRetryDelayMs", patch.maxRetryDelayMs],
  ] as const) {
    if (value !== undefined && (!Number.isFinite(value) || value < 0)) {
      throw new Error(`Pi provider request patch ${name} must be a finite non-negative number.`);
    }
  }
  const hasOwn = (key: keyof PiProviderRequestPatch) =>
    Object.prototype.hasOwnProperty.call(patch, key);
  const headers = hasOwn("headers")
    ? patch.headers === undefined
      ? undefined
      : { ...options.headers }
    : options.headers;
  if (headers && patch.headers) {
    for (const [name, value] of Object.entries(patch.headers)) {
      if (!/^[!#$%&'*+.^_`|~0-9A-Za-z-]{1,128}$/u.test(name)) {
        throw new Error("Pi provider request patch header name is invalid.");
      }
      if (value !== undefined && (typeof value !== "string" || /[\r\n]/u.test(value))) {
        throw new Error("Pi provider request patch header value is invalid.");
      }
      if (isPrivateProviderHeader(name)) {
        throw new Error("Pi provider request patch cannot replace host authentication headers.");
      }
      if (value === undefined) delete headers[name];
      else headers[name] = value;
    }
  }
  const metadata = hasOwn("metadata")
    ? patch.metadata === undefined
      ? undefined
      : { ...options.metadata }
    : options.metadata;
  if (metadata && patch.metadata) {
    for (const [name, value] of Object.entries(patch.metadata)) {
      if (value === undefined) delete metadata[name];
      else metadata[name] = structuredClone(value);
    }
  }
  return {
    ...options,
    ...(patch.transport === undefined ? {} : { transport: patch.transport }),
    ...(patch.cacheRetention === undefined ? {} : { cacheRetention: patch.cacheRetention }),
    ...(patch.timeoutMs === undefined ? {} : { timeoutMs: patch.timeoutMs }),
    ...(patch.maxRetries === undefined ? {} : { maxRetries: patch.maxRetries }),
    ...(patch.maxRetryDelayMs === undefined ? {} : { maxRetryDelayMs: patch.maxRetryDelayMs }),
    ...(hasOwn("headers") ? { headers } : {}),
    ...(hasOwn("metadata") ? { metadata } : {}),
  };
}

function applyAfterToolPatch(
  context: AfterToolCallContext,
  patch: AfterToolCallResult,
): AfterToolCallContext {
  const structuredContent =
    patch.structuredContent ?? (patch.content ? undefined : context.result.structuredContent);
  const result = {
    ...context.result,
    ...(patch.content === undefined ? {} : { content: patch.content }),
    ...(patch.details === undefined ? {} : { details: patch.details }),
    ...(patch.usage === undefined ? {} : { usage: patch.usage }),
    ...(patch.terminate === undefined ? {} : { terminate: patch.terminate }),
  };
  if (structuredContent === undefined) delete result.structuredContent;
  else result.structuredContent = structuredContent;
  return {
    ...context,
    result,
    isError: patch.isError ?? context.isError,
  };
}

async function waitForManagedDelay(delayMs: number, signal: AbortSignal): Promise<void> {
  if (signal.aborted) return;
  await new Promise<void>((resolve) => {
    const timer = setTimeout(finish, Math.max(0, delayMs));
    function finish() {
      clearTimeout(timer);
      signal.removeEventListener("abort", finish);
      resolve();
    }
    signal.addEventListener("abort", finish, { once: true });
  });
}

async function waitForManagedHook(
  hook: Promise<void> | void,
  signal: AbortSignal,
): Promise<{ cancelled: boolean; error?: unknown }> {
  const settled = await waitForManagedPromise(Promise.resolve(hook), signal);
  if (settled.kind === "cancelled") return { cancelled: true };
  return settled.kind === "failed"
    ? { cancelled: false, error: settled.error }
    : { cancelled: false };
}

async function waitForManagedPromise<T>(
  operation: Promise<T>,
  signal: AbortSignal,
): Promise<
  { kind: "completed"; value: T } | { kind: "cancelled" } | { kind: "failed"; error: unknown }
> {
  if (signal.aborted) return { kind: "cancelled" };
  let removeAbort = () => {};
  const aborted = new Promise<{ kind: "cancelled" }>((resolve) => {
    const onAbort = () => resolve({ kind: "cancelled" });
    signal.addEventListener("abort", onAbort, { once: true });
    removeAbort = () => signal.removeEventListener("abort", onAbort);
  });
  const settled = operation.then(
    (value) => ({ kind: "completed" as const, value }),
    (error: unknown) => ({ kind: "failed" as const, error }),
  );
  try {
    return await Promise.race([settled, aborted]);
  } finally {
    removeAbort();
  }
}

/**
 * Aiden's Pi-shaped runtime boundary.
 *
 * Pi 1.0 removed its experimental AgentHarness. This adapter keeps Aiden's
 * durable journal/compaction protocol and sequential tools while centralizing
 * the stable Pi 1.0 Agent
 * surface that both foreground and child runs need. It is deliberately the
 * only place future trusted Pi extension adapters should contribute tools,
 * prompt resources, hooks, and passive events.
 */
export class PiAgentRuntimeHarness {
  private static readonly MAX_ACCEPTED_QUEUE_MESSAGES = 32;
  private readonly agent: Agent;
  private readonly deferredTools: readonly AgentTool[];
  private readonly lateDeferredTools: (() => readonly AgentTool[]) | undefined;
  /** One frozen snapshot per late tool object, so its identity is stable across lookups. */
  private readonly lateSnapshots = new WeakMap<AgentTool, AgentTool>();
  private readonly agentListeners = new Set<
    (event: AgentEvent, signal: AbortSignal) => Promise<void> | void
  >();
  private readonly activeTools = new Map<string, string>();
  private readonly nestedCalls = new Map<string, NestedToolCalls>();
  /** Running UTF-8 total of retained nested arguments per parent, so admission stays O(1) per call. */
  private readonly nestedRetainedBytes = new Map<string, number>();
  private readonly terminatedNestedParents = new Set<string>();
  private nestedToolQueue: Promise<unknown> = Promise.resolve();
  private readonly onFault: (fault: PiHarnessFault) => void;
  private readonly durability?: PiRuntimeSessionBinding;
  private readonly identity: PiRuntimeIdentity;
  readonly models?: Models;
  private readonly resources: AgentHarnessResources;
  private readonly contributionRevision: number;
  private readonly entryProjectors: Readonly<Record<string, PiEntryProjector>>;
  private readonly runtimeEvents?: PiRuntimeEventChannel;
  private readonly passiveObserverAbort = new AbortController();
  private providerObserverSettlement = Promise.resolve();
  private readonly passiveAgentObservers = new Set<Promise<void>>();
  private sessionPromise?: Promise<PiSessionPort>;
  private sessionSeedPromise?: Promise<void>;
  private compactionPromise?: Promise<PiCompactionCoordinator>;
  private pendingDurableMessages: AgentMessage[] = [];
  private acceptedQueuedMessages: Array<{
    message: AgentMessage;
    fingerprint: string;
    visibleChatMessageId?: string;
    /** Accepted through queueSteer: due at the next tool-batch boundary. */
    steer?: true;
  }> = [];
  /** Visible-chat projections that app cancellation stopped waiting for. */
  private uncertainQueuedProjections: Array<{ fingerprint: string; operation: Promise<unknown> }> =
    [];
  /**
   * Settlements of those projections, kept for the rest of the run even once
   * they settle. A save that lands after cancellation never reached Pi's
   * journal, so the host must run transaction recovery (not commit the turn)
   * however quickly the save finished.
   */
  private cancelledQueuedProjectionSettlements: Array<Promise<void>> = [];
  private capturedTurnMessages: AgentMessage[] = [];
  private turnHadToolExecution = false;
  private stoppedAtSpendingLimit = false;
  private activeEffectOperation:
    | {
        operationId: string;
        nextEffectOrdinal: number;
        effects: Map<
          string,
          {
            owner: DurablePiRuntimeEffectOwner;
            replay: "safe" | "never";
            state: "prepared" | "dispatch_started";
          }
        >;
      }
    | undefined;
  private lastAssistantMessage: AssistantMessage | undefined;
  private criticalFault: Error | undefined;
  private policyFault: Error | undefined;
  private managedHostFault: PiRuntimeHostFaultKind | undefined;
  private managedProviderFailure: PiRuntimeFailureReason | undefined;
  /** Run gate. Every change goes through transitionPiManagedRun. */
  private managedRun = INITIAL_PI_MANAGED_RUN_STATE;
  private managedAbortController: AbortController | undefined;
  private lastManagedOutcome: PiRuntimeTerminalOutcome | undefined;
  private managedOperationSettlement: Promise<void> | undefined;
  private readonly detachedDurabilityOperations = new Set<Promise<void>>();
  private running = false;
  private operationSettlement: Promise<void> | undefined;
  private disposed = false;
  private readonly contextProjectionOptions?: GenerationContextOptions;
  private readonly onContextProjection?: PiAgentRuntimeHarnessOptions["onContextProjection"];
  private pendingEmergencyCheckpoint = false;
  private lastEmergencyProjection: GenerationEmergencyProjection = { kind: "none" };

  constructor(options: PiAgentRuntimeHarnessOptions) {
    const {
      extensions: requestedExtensions = [],
      contributions,
      deferredTools = [],
      lateDeferredTools,
      onFault,
      durability,
      models,
      resources: requestedResources = {},
      identity,
      onContextProjection,
      spendingLimitReached,
      contextPromptSections,
      ...agentOptions
    } = options;
    this.onContextProjection = onContextProjection;
    if (contributions && requestedExtensions.length > 0) {
      throw new Error(
        "Pi runtime extensions must be supplied directly or as one contribution snapshot.",
      );
    }
    const extensions = (contributions?.extensions ?? requestedExtensions).map(snapshotExtension);
    validateExtensions(extensions);
    this.onFault = onFault ?? (() => {});
    this.durability = durability;
    this.models = models;
    this.identity = identity ?? {
      runId: agentOptions.sessionId ?? "pi-runtime",
      sessionId: agentOptions.sessionId ?? "pi-runtime",
      lane: "foreground",
    };
    this.contributionRevision = contributions?.revision ?? 0;
    this.resources = contributions
      ? snapshotResources(contributions.resources)
      : composeResources(requestedResources, extensions);
    this.entryProjectors = composeEntryProjectors(extensions, (extensionId, error) => {
      this.policyFault ??= toError(error);
      this.reportFault({ source: "extension_context", extensionId, error: toError(error) });
      throw new PiAgentRuntimeHostError("A Pi runtime entry projector failed.", "policy");
    });

    const baseState = agentOptions.initialState ?? {};
    const initialState = {
      ...baseState,
      systemPrompt:
        contributions?.systemPrompt ??
        composeSystemPrompt(baseState.systemPrompt ?? "", extensions),
      tools: contributions
        ? [...contributions.tools]
        : composeTools(baseState.tools ?? [], extensions),
    };
    const names = new Set(initialState.tools.map((tool) => tool.name));
    const snapshots = new Map<object, object>();
    this.deferredTools = Object.freeze(
      deferredTools.map((tool) => {
        if (!tool.name || names.has(tool.name) || !isPiCodemodeCallable(tool))
          throw new Error("Deferred tools must have unique admitted callable identities.");
        names.add(tool.name);
        return snapshotAgentTool(tool, snapshots);
      }),
    );
    this.lateDeferredTools = lateDeferredTools;
    if (initialState.model) {
      const mediaLimitsStore = this.durability?.compaction.mediaLimits;
      const mediaSessionId = this.durability?.compaction.mediaSessionId ?? this.identity.sessionId;
      const mediaRoute = mediaRouteForModel(initialState.model);
      this.contextProjectionOptions = {
        compactionReserveTokens: this.durability?.compactionReserveTokens,
        contextWindow: initialState.model.contextWindow,
        systemPrompt:
          getCurrentSystemPrompt(initialState.messages ?? []) || initialState.systemPrompt || "",
        tools: initialState.tools ?? [],
        supportsImages: initialState.model.input.includes("image"),
        supportsPdf: runtimeSupportsPdf(initialState.model),
        providerId: initialState.model.provider,
        modelId: initialState.model.id,
        retainsSystemUpdates: modelRetainsSystemUpdates(initialState.model),
        ...(mediaLimitsStore
          ? { mediaLimits: () => mediaLimitsStore.limitsFor(mediaSessionId, mediaRoute) }
          : {}),
        ...(contextPromptSections ? { promptSections: contextPromptSections } : {}),
        ...(this.deferredTools.length ? { deferredTools: this.deferredTools } : {}),
      };
    }
    const reportExtensionFault = (
      source: Exclude<PiHarnessFaultSource, "lifecycle_subscriber">,
      extensionId: string,
      error: unknown,
    ) => {
      this.reportFault({
        source,
        extensionId,
        error: toError(error),
      });
    };
    const runtimeObservers = extensions.flatMap((extension) =>
      extension.onRuntimeEvent ? [{ id: extension.id, observer: extension.onRuntimeEvent }] : [],
    );
    if (identity || runtimeObservers.length > 0) {
      this.runtimeEvents = new PiRuntimeEventChannel(this.identity);
      for (const { id, observer } of runtimeObservers) {
        this.runtimeEvents.observe(async (event, signal) => {
          try {
            await observer(event, signal);
          } catch (error) {
            reportExtensionFault("extension_runtime_observer", id, error);
          }
        });
      }
    }
    const hasProviderHooks = extensions.some(
      (extension) =>
        extension.beforeProviderRequest ||
        extension.beforeProviderPayload ||
        extension.afterProviderResponse,
    );
    const baseStreamFn = agentOptions.streamFn ?? models?.streamSimple.bind(models);
    if (hasProviderHooks && !baseStreamFn) {
      throw new Error("Pi provider hooks require an owning Models collection or stream function.");
    }
    const providerStreamFn: AgentOptions["streamFn"] = hasProviderHooks
      ? async (model, context, requestedOptions = {}) => {
          let streamOptions = { ...requestedOptions };
          for (const extension of extensions) {
            if (!extension.beforeProviderRequest) continue;
            try {
              const patch = await extension.beforeProviderRequest(
                {
                  model: cloneAndDeepFreeze(model),
                  sessionId: requestedOptions.sessionId ?? agentOptions.sessionId,
                  options: cloneAndDeepFreeze({
                    ...(streamOptions.transport === undefined
                      ? {}
                      : { transport: streamOptions.transport }),
                    ...(streamOptions.cacheRetention === undefined
                      ? {}
                      : { cacheRetention: streamOptions.cacheRetention }),
                    ...(streamOptions.timeoutMs === undefined
                      ? {}
                      : { timeoutMs: streamOptions.timeoutMs }),
                    ...(streamOptions.maxRetries === undefined
                      ? {}
                      : { maxRetries: streamOptions.maxRetries }),
                    ...(streamOptions.maxRetryDelayMs === undefined
                      ? {}
                      : { maxRetryDelayMs: streamOptions.maxRetryDelayMs }),
                    ...(streamOptions.headers === undefined
                      ? {}
                      : {
                          headers: Object.fromEntries(
                            Object.entries(streamOptions.headers).filter(
                              (entry): entry is [string, string] => typeof entry[1] === "string",
                            ),
                          ),
                        }),
                    ...(streamOptions.metadata === undefined
                      ? {}
                      : { metadata: structuredClone(streamOptions.metadata) }),
                  }),
                },
                requestedOptions.signal,
              );
              if (patch) streamOptions = applyProviderRequestPatch(streamOptions, patch);
            } catch (error) {
              this.policyFault ??= toError(error);
              reportExtensionFault("extension_before_provider", extension.id, error);
              throw new PiAgentRuntimeHostError(
                "A Pi runtime provider request extension failed.",
                "policy",
              );
            }
          }
          const hostOnPayload = streamOptions.onPayload;
          const hostOnResponse = streamOptions.onResponse;
          return baseStreamFn!(model, context, {
            ...streamOptions,
            onPayload: extensions.some((extension) => extension.beforeProviderPayload)
              ? async (payload, payloadModel) => {
                  let current = payload;
                  for (const extension of extensions) {
                    if (!extension.beforeProviderPayload) continue;
                    try {
                      const replacement = await extension.beforeProviderPayload(
                        {
                          model: cloneAndDeepFreeze(payloadModel),
                          payload: cloneAndDeepFreeze(current),
                        },
                        requestedOptions.signal,
                      );
                      if (replacement !== undefined) current = structuredClone(replacement);
                    } catch (error) {
                      this.policyFault ??= toError(error);
                      reportExtensionFault("extension_provider_payload", extension.id, error);
                      throw new PiAgentRuntimeHostError(
                        "A Pi runtime provider payload extension failed.",
                        "policy",
                      );
                    }
                  }
                  const hostReplacement = await hostOnPayload?.(current, payloadModel);
                  return hostReplacement ?? current;
                }
              : hostOnPayload,
            onResponse: extensions.some((extension) => extension.afterProviderResponse)
              ? async (response, responseModel) => {
                  await hostOnResponse?.(response, responseModel);
                  const modelSnapshot = cloneAndDeepFreeze(responseModel);
                  const responseSnapshot = cloneAndDeepFreeze({
                    status: response.status,
                    headers: publicProviderResponseHeaders(response.headers),
                  });
                  this.providerObserverSettlement = this.providerObserverSettlement.then(
                    async () => {
                      if (this.passiveObserverAbort.signal.aborted) return;
                      for (const extension of extensions) {
                        if (!extension.afterProviderResponse) continue;
                        try {
                          await extension.afterProviderResponse(
                            {
                              model: cloneAndDeepFreeze(modelSnapshot),
                              response: responseSnapshot,
                            },
                            this.passiveObserverAbort.signal,
                          );
                        } catch (error) {
                          reportExtensionFault("extension_after_provider", extension.id, error);
                        }
                      }
                    },
                  );
                  void this.providerObserverSettlement.catch((error: unknown) => {
                    if (!this.passiveObserverAbort.signal.aborted) {
                      this.reportFault({
                        source: "extension_after_provider",
                        error: toError(error),
                      });
                    }
                  });
                }
              : hostOnResponse,
          });
        }
      : agentOptions.streamFn;

    const sideBySideTools = createSideBySideToolPolicy();
    // Per-harness bidirectional cache between immutable host messages and their
    // deep-frozen extension views. Unchanged history messages are frozen once
    // across turns and unwrapped back to the host reference so downstream
    // WeakMap caches (e.g. pi-cache-telemetry) keep hitting.
    const frozenMessagesByHost = new WeakMap<AgentMessage, AgentMessage>();
    const hostMessagesByFrozen = new WeakMap<object, AgentMessage>();
    const freezeHostMessage = (message: AgentMessage): AgentMessage => {
      const cached = frozenMessagesByHost.get(message);
      if (cached !== undefined) return cached;
      const frozen = cloneAndDeepFreeze(message);
      frozenMessagesByHost.set(message, frozen);
      hostMessagesByFrozen.set(frozen, message);
      return frozen;
    };
    const finishTurnExtensions = extensions.filter(
      (extension) => extension.finishTurn !== undefined,
    );
    const transformContextExtensions = extensions.filter(
      (extension) => extension.transformContext !== undefined,
    );
    const hostFinishTurn = agentOptions.finishTurn;
    const finishTurn: AgentOptions["finishTurn"] =
      finishTurnExtensions.length === 0
        ? hostFinishTurn
        : async (turn, signal) => {
            const hostDecision = hostFinishTurn
              ? ((await hostFinishTurn(turn, signal)) as AgentTurnDecision | undefined)
              : undefined;
            // Pi treats error and aborted responses as hard exits; extensions never vote on them.
            if (turn.message.stopReason === "error" || turn.message.stopReason === "aborted") {
              return hostDecision;
            }
            const viewSnapshot: Record<string, unknown> = {};
            defineLazyFrozenProperty(viewSnapshot, "message", () =>
              freezeHostMessage(turn.message),
            );
            defineLazyFrozenProperty(viewSnapshot, "toolResults", () =>
              Object.freeze(
                turn.toolResults.map((result) => freezeHostMessage(result) as ToolResultMessage),
              ),
            );
            const view = Object.freeze(viewSnapshot) as unknown as PiExtensionTurn;
            let end = false;
            for (const extension of finishTurnExtensions) {
              try {
                if ((await extension.finishTurn!(view, signal))?.action === "end") end = true;
              } catch (error) {
                this.policyFault ??= toError(error);
                reportExtensionFault("extension_finish_turn", extension.id, error);
                throw new PiAgentRuntimeHostError("A Pi runtime turn extension failed.", "policy");
              }
            }
            return end ? ({ action: "end" } as const) : hostDecision;
          };

    this.agent = new Agent({
      ...agentOptions,
      ...(providerStreamFn ? { streamFn: providerStreamFn } : {}),
      initialState,
      // Aiden tools share workspace, scheduler, and external-service state,
      // so only reads run side by side; every other tool is marked sequential
      // on each request, which keeps its whole batch one call at a time.
      toolExecution: "parallel",
      prepareRequest: async (request, signal) => {
        const hostUpdate = await agentOptions.prepareRequest?.(request, signal);
        const context = hostUpdate?.context ?? request.context;
        return {
          ...hostUpdate,
          context: { ...context, tools: sideBySideTools(context.tools ?? []) },
        };
      },
      identity: AIDEN_PI_CLIENT_IDENTITY,
      finishTurn: spendingLimitReached
        ? async (turn, signal) => {
            const decision = await finishTurn?.(turn, signal);
            this.stoppedAtSpendingLimit = await spendingLimitReached();
            return this.stoppedAtSpendingLimit ? { action: "end" } : (decision ?? undefined);
          }
        : finishTurn,
      transformContext:
        options.transformContext || transformContextExtensions.length > 0
          ? async (messages, signal) => {
              let current: AgentMessage[];
              if (transformContextExtensions.length === 0) {
                // Shallow array copy protects agent.state.messages from array-level
                // edits while preserving every message object reference for WeakMap caches.
                current = messages.slice();
              } else {
                let working: readonly AgentMessage[] = messages;
                for (const extension of transformContextExtensions) {
                  try {
                    const frozenInput = Object.freeze(
                      working.map((message) => freezeHostMessage(message)),
                    );
                    working = unwrapExtensionAgentMessages(
                      await extension.transformContext!(frozenInput as AgentMessage[], signal),
                      hostMessagesByFrozen,
                    );
                  } catch (error) {
                    this.policyFault ??= toError(error);
                    reportExtensionFault("extension_context", extension.id, error);
                    throw new PiAgentRuntimeHostError(
                      "A Pi runtime context extension failed.",
                      "policy",
                    );
                  }
                }
                current = working as AgentMessage[];
              }
              // The host capacity/privacy transform is deliberately last so an
              // extension cannot re-expand an already bounded provider request.
              const preserveSystem = (next: AgentMessage[]): AgentMessage[] =>
                messages[0]?.role === "system" && next[0]?.role !== "system"
                  ? [messages[0], ...next]
                  : next;
              if (!options.transformContext) return preserveSystem(current);
              try {
                const transformed = await options.transformContext(current, signal);
                const emergency = (
                  options.transformContext as GenerationContextTransform
                ).takeLastEmergencyProjection?.();
                if (emergency && emergency.kind !== "none") {
                  this.lastEmergencyProjection = emergency;
                  if (emergency.kind === "history_removed") {
                    this.pendingEmergencyCheckpoint = true;
                  }
                }
                return preserveSystem(transformed);
              } catch (error) {
                this.policyFault ??= toError(error);
                this.reportFault({
                  source: "host_context",
                  error: toError(error),
                });
                throw new PiAgentRuntimeHostError("The host context policy failed.", "policy");
              }
            }
          : undefined,
      beforeToolCall:
        options.prepareNextTurnWithContext ||
        options.beforeToolCall ||
        durability?.effects ||
        extensions.some((extension) => extension.beforeToolCall)
          ? async (context, signal) => {
              recordAttendedToolArguments(context.toolCall, context.args);
              let hostResult: BeforeToolCallResult | undefined;
              try {
                hostResult = await options.beforeToolCall?.(context, signal);
              } catch (error) {
                this.policyFault ??= toError(error);
                this.reportFault({
                  source: "host_before_tool",
                  error: toError(error),
                });
                // A blocked tool result is normally non-terminal in Pi. Abort
                // here so a broken approval/policy boundary cannot trigger a
                // second context-bearing provider request.
                this.agent.abort();
                return {
                  block: true,
                  reason: "The host could not safely prepare this tool call.",
                };
              }
              if (hostResult?.block) return hostResult;
              let frozenBeforeContext: BeforeToolCallContext | undefined;
              for (const extension of extensions) {
                if (!extension.beforeToolCall) continue;
                try {
                  frozenBeforeContext ??= snapshotToolHookContext(context);
                  const result = await extension.beforeToolCall(frozenBeforeContext, signal);
                  if (result?.block) return result;
                } catch (error) {
                  this.policyFault ??= toError(error);
                  reportExtensionFault("extension_before_tool", extension.id, error);
                  this.agent.abort();
                  return {
                    block: true,
                    reason: `Extension ${extension.id} could not safely prepare this tool call.`,
                  };
                }
              }
              try {
                await this.prepareDurableEffect(context, signal);
              } catch (error) {
                if (error instanceof PiManagedCancellationError) {
                  this.agent.abort();
                  return { block: true, reason: "The tool operation was cancelled." };
                }
                this.managedHostFault ??= "session";
                this.reportFault({ source: "session", error: toError(error) });
                this.agent.abort();
                return {
                  block: true,
                  reason: "The tool effect could not be prepared durably.",
                };
              }
              return hostResult;
            }
          : undefined,
      afterToolCall:
        options.afterToolCall ||
        durability?.effects ||
        extensions.some((extension) => extension.afterToolCall)
          ? async (context, signal) => {
              try {
                await this.finishDurableEffect(context);
              } catch (error) {
                this.managedHostFault ??= "session";
                this.reportFault({ source: "session", error: toError(error) });
                this.agent.abort();
                return {
                  content: [
                    {
                      type: "text",
                      text: "The tool effect completed, but its durable outcome could not be recorded.",
                    },
                  ],
                  details: {},
                  isError: true,
                  terminate: true,
                };
              }
              let current = context;
              let combined: AfterToolCallResult | undefined;
              try {
                combined = await options.afterToolCall?.(current, signal);
              } catch (error) {
                this.policyFault ??= toError(error);
                this.reportFault({
                  source: "host_after_tool",
                  error: toError(error),
                });
                return {
                  content: [
                    {
                      type: "text",
                      text: "The host could not safely finalize this tool result.",
                    },
                  ],
                  details: {},
                  isError: true,
                  terminate: true,
                };
              }
              if (combined) current = applyAfterToolPatch(current, combined);
              let frozenAfterContext: AfterToolCallContext | undefined;
              for (const extension of extensions) {
                if (!extension.afterToolCall) continue;
                try {
                  frozenAfterContext ??= snapshotToolHookContext(current, { lazyFields: true });
                  const extensionPatch = await extension.afterToolCall(frozenAfterContext, signal);
                  if (!extensionPatch) continue;
                  const patch = cloneAfterToolPatch(extensionPatch);
                  combined = { ...combined, ...patch };
                  current = applyAfterToolPatch(current, patch);
                  frozenAfterContext = undefined;
                } catch (error) {
                  this.policyFault ??= toError(error);
                  reportExtensionFault("extension_after_tool", extension.id, error);
                  return {
                    content: [
                      {
                        type: "text",
                        text: "A runtime extension could not safely finalize this tool result.",
                      },
                    ],
                    details: {},
                    isError: true,
                    terminate: true,
                  };
                }
              }
              return current === context
                ? undefined
                : {
                    content: current.result.content,
                    details: current.result.details,
                    structuredContent: current.result.structuredContent,
                    usage: current.result.usage,
                    isError: current.isError,
                    terminate: current.result.terminate,
                  };
            }
          : undefined,
    });

    this.subscribeAgent((event) => {
      if (event.type === "tool_execution_start")
        this.activeTools.set(event.toolCallId, event.toolName);
      else if (event.type === "tool_execution_end") this.activeTools.delete(event.toolCallId);
      else if (event.type === "message_end" && event.message.role === "toolResult") {
        const calls = this.nestedCalls.get(event.message.toolCallId);
        if (calls) {
          event.message.nestedCalls = structuredClone(calls);
          this.nestedCalls.delete(event.message.toolCallId);
          this.nestedRetainedBytes.delete(event.message.toolCallId);
          this.terminatedNestedParents.delete(event.message.toolCallId);
        }
      }
      if (event.type === "agent_start") {
        this.advanceManagedRun({ type: "agent-started" });
      } else if (
        event.type === "message_end" &&
        event.message.role === "assistant" &&
        event.message.stopReason !== "stop" &&
        event.message.stopReason !== "toolUse"
      ) {
        // Pi does not drain steer/follow-up queues after an error, abort, or
        // output-limit terminal. Close admission before external subscribers
        // can observe the later turn_end event and enqueue work that cannot run.
        this.advanceManagedRun({ type: "queue-closed" });
      } else if (event.type === "agent_end") {
        this.advanceManagedRun({ type: "queue-closed" });
        this.activeTools.clear();
        this.nestedCalls.clear();
        this.nestedRetainedBytes.clear();
        this.terminatedNestedParents.clear();
      }
    });

    for (const extension of extensions) {
      const observer = extension.onEvent;
      if (!observer) continue;
      this.subscribeAgent((event) => {
        let snapshot: AgentEvent;
        try {
          snapshot = structuredClone(event) as AgentEvent;
        } catch (error) {
          reportExtensionFault("extension_observer", extension.id, error);
          return;
        }
        // Passive observers never participate in Pi's serial lifecycle or
        // receive mutable references used to construct the next model turn.
        if (this.passiveAgentObservers.size >= 128) return;
        const observation = Promise.resolve()
          .then(() => observer(snapshot, this.passiveObserverAbort.signal))
          .catch((error: unknown) =>
            reportExtensionFault("extension_observer", extension.id, error),
          );
        this.passiveAgentObservers.add(observation);
        void observation.finally(() => this.passiveAgentObservers.delete(observation));
      });
    }

    if (durability) {
      this.subscribeAgent(async (event) => {
        if (event.type === "tool_execution_start") {
          this.turnHadToolExecution = true;
          return;
        }
        if (event.type !== "message_end") return;
        if (event.message.role === "assistant") {
          const privateFailure = piRuntimePrivateFailure(event.message);
          if (privateFailure) {
            // Startup process failures belong to the host boundary, not the
            // provider transcript. Never journal the synthetic assistant error.
            this.managedHostFault ??= privateFailure === "policy" ? "policy" : "inference";
            this.reportFault({
              source: privateFailure === "policy" ? "host_provider_hook" : "inference",
              error: new Error(
                privateFailure === "policy"
                  ? "The main-owned provider hook failed."
                  : "The isolated inference process failed.",
              ),
            });
            this.lastAssistantMessage = event.message;
            this.agent.abort();
            return;
          }
        }
        // The managed initial input is already durable and Agent.continue()
        // does not re-emit it. Any emitted user is queued steer/follow-up input.
        const emittedFingerprint =
          event.message.role === "user"
            ? snapshotQueuedMessage(event.message)?.fingerprint
            : undefined;
        const acceptedIndex =
          event.message.role === "user"
            ? this.acceptedQueuedMessages.findIndex(
                (accepted) =>
                  accepted.message === event.message || accepted.fingerprint === emittedFingerprint,
              )
            : -1;
        // Host-committed input already has its visible chat message.
        const committedVisibleId =
          acceptedIndex >= 0
            ? this.acceptedQueuedMessages[acceptedIndex].visibleChatMessageId
            : undefined;
        const visibleChatMessageId =
          committedVisibleId ??
          (event.message.role === "user" && durability.beforeQueuedUser
            ? await this.projectQueuedUser(durability.beforeQueuedUser, event.message)
            : undefined);
        this.pendingDurableMessages.push(event.message);
        this.capturedTurnMessages.push(structuredClone(event.message));
        if (event.message.role === "user") {
          // Re-resolve: the projection await may have let the queue change.
          const index = this.acceptedQueuedMessages.findIndex(
            (accepted) =>
              accepted.message === event.message || accepted.fingerprint === emittedFingerprint,
          );
          if (index >= 0) this.acceptedQueuedMessages.splice(index, 1);
        }
        if (event.message.role === "assistant") {
          this.lastAssistantMessage = event.message;
        }
        // Pi emits an assistant tool plan before executing its tools and emits
        // tool results before the next provider step. Awaiting here makes both
        // boundaries durable before any external effect or continuation.
        await this.flushDurableMessages(visibleChatMessageId);
      });

      const hostPrepare = options.prepareNextTurnWithContext;
      this.agent.prepareNextTurnWithContext = async (input, signal) => {
        if (this.managedHostFault) {
          this.agent.abort();
          throw new PiAgentRuntimeHostError(
            "The active Pi runtime host boundary failed before the next model turn.",
            this.managedHostFault,
          );
        }
        if (this.policyFault) {
          this.agent.abort();
          throw new PiAgentRuntimeHostError(
            "The active Pi runtime policy failed before the next model turn.",
            "policy",
          );
        }
        let hostPrepared: Awaited<ReturnType<NonNullable<typeof hostPrepare>>> | undefined;
        try {
          hostPrepared = await hostPrepare?.(input, signal);
        } catch (error) {
          // A host revalidation can reject after Stop aborts its signal. Keep
          // that cancellation out of the policy-failure path, while preserving
          // an independently recorded or explicitly typed host failure.
          if (
            !this.managedHostFault &&
            !this.policyFault &&
            !(error instanceof PiAgentRuntimeHostError) &&
            (this.appCancelRequested || error instanceof PiManagedCancellationError)
          ) {
            this.agent.abort();
            throw new PiManagedCancellationError();
          }
          this.managedHostFault ??= "policy";
          this.reportFault({
            source: "host_prepare_turn",
            error: toError(error),
          });
          this.agent.abort();
          throw new PiAgentRuntimeHostError(
            "The host could not safely prepare the next model turn.",
            "policy",
          );
        }
        const context = hostPrepared?.context ?? input.context;
        // Host-disclosed tools must participate in compaction budgeting and remain
        // installed if emergency recovery continues this same generation. A Stop
        // after this synchronous install can leave schemas in the cancelled
        // generation's state; the checks below prevent a provider turn, and the
        // next generation constructs a fresh discovery registry.
        if (hostPrepared?.context) {
          this.agent.state.messages = [...context.messages];
          this.agent.state.tools = [...(context.tools ?? [])];
          if (this.contextProjectionOptions) {
            this.contextProjectionOptions.tools = context.tools ?? [];
            this.contextProjectionOptions.systemPrompt = getCurrentSystemPrompt(context.messages);
          }
        }
        if (hostPrepared?.context && durability.durableSections?.length) {
          // A host section patch is per-run memory unless the host declares it
          // durable; a declared one joins the journal where it now sits, so the
          // next turn rebuilds the same transcript instead of patching it again.
          this.pendingDurableMessages.push(
            ...newDurableSectionMessages(
              input.context.messages,
              context.messages,
              durability.durableSections,
            ),
          );
        }
        try {
          await this.flushDurableMessages();
          const coordinator = await this.resolveCompaction();
          // Pi v4 keeps accepted steering outside prepareNextTurnWithContext
          // until after this hook. Budget it now so history is compacted before
          // the queued payload becomes the next provider request.
          const projectedMessages = [
            ...context.messages,
            ...this.acceptedQueuedMessages.map(({ message }) => message),
          ];
          const projection = this.contextProjectionOptions
            ? projectNextContextUsage(projectedMessages, this.contextProjectionOptions)
            : undefined;
          if (projection) this.emitContextProjection(projection);
          const operation = coordinator.checkContextPressure(projection);
          const managedSignal = this.managedAbortController?.signal;
          const result = managedSignal
            ? await waitForManagedPromise(operation, managedSignal).then((settled) => {
                if (settled.kind === "cancelled") {
                  this.trackDetachedDurability(operation);
                  throw new PiManagedCancellationError();
                }
                if (settled.kind === "failed") throw settled.error;
                return settled.value;
              })
            : await operation;
          if (this.appCancelRequested || signal?.aborted) {
            this.agent.abort();
            return hostPrepared;
          }
          if (result.failureCode === "session-failed") {
            this.managedHostFault ??= this.policyFault ? "policy" : "session";
            this.agent.abort();
            return hostPrepared;
          }
          const hostFault = compactionHostFault(result);
          if (hostFault) {
            this.managedHostFault ??= hostFault;
            this.reportFault({
              source: hostFault === "policy" ? "host_provider_hook" : "inference",
              error: new Error("The isolated compaction boundary failed."),
            });
            this.agent.abort();
            return hostPrepared;
          }
          if (!result.messages) return hostPrepared;
          const compactedMessages = this.installCompactedMessages(
            result.messages,
            context.messages,
          );
          if (result.compacted) {
            this.pendingEmergencyCheckpoint = false;
            if (this.contextProjectionOptions) {
              this.emitContextProjection(
                projectNextContextUsage(compactedMessages, this.contextProjectionOptions),
              );
            }
          }
          return {
            ...hostPrepared,
            context: { ...context, messages: compactedMessages },
          };
        } catch (error) {
          if (error instanceof PiManagedCancellationError) {
            this.agent.abort();
            throw error;
          }
          this.managedHostFault ??=
            error instanceof PiAgentRuntimeHostError ? error.faultKind : "compaction";
          this.reportFault({ source: "compaction", error: toError(error) });
          this.agent.abort();
          throw new PiAgentRuntimeHostError(
            "The durable Pi turn could not be prepared.",
            this.managedHostFault,
          );
        }
      };
    }
    this.subscribeAgent((event) => {
      const privateFailure =
        event.type === "message_end" && event.message.role === "assistant"
          ? piRuntimePrivateFailure(event.message)
          : undefined;
      this.runtimeEvents?.emit({
        type: "agent_event",
        event: projectPiRuntimeAgentEvent(event),
        durable: Boolean(this.durability && event.type === "message_end" && !privateFailure),
      });
    });
  }

  get state(): AgentState {
    return this.agent.state;
  }

  /** Callable inventory is scoped to this admitted generation; never rebuild it from config. */
  getCallableTools(): readonly AgentTool[] {
    const tools = [...this.agent.state.tools];
    const names = new Set(tools.map((tool) => tool.name));
    for (const tool of this.deferredTools) {
      if (names.has(tool.name)) throw new Error("A deferred tool conflicts with a declared tool.");
      names.add(tool.name);
      tools.push(tool);
    }
    for (const tool of this.lateDeferredTools?.() ?? []) {
      if (!tool.name || names.has(tool.name) || !isPiCodemodeCallable(tool)) continue;
      names.add(tool.name);
      let snapshot = this.lateSnapshots.get(tool);
      if (!snapshot) {
        snapshot = snapshotAgentTool(tool, new Map());
        this.lateSnapshots.set(tool, snapshot);
      }
      tools.push(snapshot);
    }
    return tools;
  }

  private subscribeAgent(
    listener: (event: AgentEvent, signal: AbortSignal) => Promise<void> | void,
  ): () => void {
    this.agentListeners.add(listener);
    const unsubscribe = this.agent.subscribe(listener);
    return () => {
      unsubscribe();
      this.agentListeners.delete(listener);
    };
  }

  private async emitNestedEvent(event: AgentEvent, signal: AbortSignal): Promise<void> {
    for (const listener of [...this.agentListeners]) await listener(event, signal);
  }

  /** Programmatic calls use the same approvals, effects and observers as model-issued calls. */
  executeNestedToolCall(
    parentToolCallId: string,
    name: string,
    args: unknown,
    signal?: AbortSignal,
  ): Promise<AgentToolCallOutcome> {
    const operation = this.nestedToolQueue.then(async () => {
      this.assertUsable();
      if (!this.running || this.activeTools.get(parentToolCallId) !== "codemode")
        throw new Error("No active codemode tool owns this call.");
      if (
        this.criticalFault ||
        this.policyFault ||
        this.managedHostFault ||
        this.terminatedNestedParents.has(parentToolCallId)
      )
        throw new Error("The nested tool runtime has stopped.");
      const activeSignal = this.agent.signal;
      if (!activeSignal) throw new Error("The tool runtime is not active.");
      const callSignal = signal ? AbortSignal.any([signal, activeSignal]) : activeSignal;
      callSignal.throwIfAborted();
      // getCallableTools returns a fresh array owned by this call.
      const tools = this.getCallableTools() as AgentTool[];
      const tool = tools.find((item) => item.name === name && isPiCodemodeCallable(item));
      if (!tool) throw new Error("This tool is not available to codemode.");
      if (!args || typeof args !== "object" || Array.isArray(args))
        throw new Error("Tool arguments must be an object.");
      const serialized = JSON.stringify(args);
      if (Buffer.byteLength(serialized) > 32_768)
        throw new Error("Nested tool arguments exceed 32 KiB.");
      const messages = this.agent.state.messages;
      let assistantMessage: AssistantMessage | undefined;
      for (let index = messages.length - 1; index >= 0 && !assistantMessage; index -= 1) {
        const message = messages[index]!;
        if (
          message.role === "assistant" &&
          message.content.some((part) => part.type === "toolCall" && part.id === parentToolCallId)
        )
          assistantMessage = message;
      }
      if (!assistantMessage)
        throw new Error("The parent tool's durable assistant plan is unavailable.");
      const records = this.nestedCalls.get(parentToolCallId) ?? { calls: [], complete: true };
      if (records.calls.length >= 128)
        throw new Error("Codemode is limited to 128 nested calls per script.");
      this.nestedCalls.set(parentToolCallId, records);
      const id = `${parentToolCallId}/${records.calls.length + 1}`;
      const argumentsSnapshot = JSON.parse(serialized) as JsonObject;
      const argumentsBytes = Buffer.byteLength(serialized);
      const retainedBytes = this.nestedRetainedBytes.get(parentToolCallId) ?? 0;
      const retain = argumentsBytes <= 8192 && retainedBytes + argumentsBytes <= 32_768;
      if (retain) this.nestedRetainedBytes.set(parentToolCallId, retainedBytes + argumentsBytes);
      const record: NestedToolCalls["calls"][number] = {
        id,
        name,
        status: "unfinished",
        ...(retain
          ? {
              arguments: argumentsSnapshot as NonNullable<
                NestedToolCalls["calls"][number]["arguments"]
              >,
            }
          : { argumentsBytes }),
      };
      if (!retain) records.complete = false;
      records.calls.push(record);
      const started = Date.now();
      const toolCall = { type: "toolCall" as const, id, name, arguments: argumentsSnapshot };
      try {
        await this.emitNestedEvent(
          { type: "tool_execution_start", toolCallId: id, toolName: name, args: argumentsSnapshot },
          callSignal,
        );
        const outcome = await runToolCall(toolCall, {
          tools,
          assistantMessage,
          context: { messages: this.agent.state.messages, tools },
          signal: callSignal,
          beforeToolCall: async (context, hookSignal) => {
            callSignal.throwIfAborted();
            const result = await this.agent.beforeToolCall?.(context, hookSignal);
            callSignal.throwIfAborted();
            return result;
          },
          afterToolCall: this.agent.afterToolCall,
          onUpdate: (partialResult) =>
            this.emitNestedEvent(
              {
                type: "tool_execution_update",
                toolCallId: id,
                toolName: name,
                args: argumentsSnapshot,
                partialResult,
              },
              callSignal,
            ),
        });
        record.status = outcome.isError ? "error" : "ok";
        if (outcome.result.terminate) this.terminatedNestedParents.add(parentToolCallId);
        record.durationMs = Date.now() - started;
        await this.emitNestedEvent(
          {
            type: "tool_execution_end",
            toolCallId: id,
            toolName: name,
            result: outcome.result,
            isError: outcome.isError,
          },
          callSignal,
        );
        return outcome;
      } catch (error) {
        records.complete = false;
        this.criticalFault ??= toError(error);
        if (this.managedRunning) this.managedHostFault ??= "lifecycle";
        this.agent.abort();
        throw error;
      } finally {
        this.activeTools.delete(id);
      }
    });
    this.nestedToolQueue = operation.catch(() => undefined);
    return operation;
  }

  get signal(): AbortSignal | undefined {
    return this.agent.signal;
  }

  /** Immutable per-runtime resource snapshot used by prompt and explicit invocation adapters. */
  getResources(): AgentHarnessResources {
    return this.resources;
  }

  getContributionRevision(): number {
    return this.contributionRevision;
  }

  runtimeEventState(): PiRuntimeEventState | undefined {
    return this.runtimeEvents?.snapshot();
  }

  settleRuntimeObservers(): Promise<void> {
    return Promise.all([
      this.runtimeEvents?.settleObservers() ?? Promise.resolve(),
      this.providerObserverSettlement,
      ...this.passiveAgentObservers,
    ]).then(() => undefined);
  }

  subscribe(
    listener: (event: AgentEvent, signal: AbortSignal) => Promise<void> | void,
  ): () => void {
    return this.subscribeAgent(async (event, signal) => {
      try {
        await listener(event, signal);
      } catch (error) {
        const fault = toError(error);
        this.criticalFault ??= fault;
        if (this.managedRunning) this.managedHostFault ??= "lifecycle";
        this.reportFault({ source: "lifecycle_subscriber", error: fault });
        // Finish the current event, then prevent another provider/tool step.
        this.agent.abort();
      }
    });
  }

  prompt(message: AgentMessage | AgentMessage[]): Promise<void>;
  prompt(input: string, images?: ImageContent[]): Promise<void>;
  async prompt(
    input: string | AgentMessage | AgentMessage[],
    images?: ImageContent[],
  ): Promise<void> {
    await this.runLegacy(() =>
      typeof input === "string" ? this.agent.prompt(input, images) : this.agent.prompt(input),
    );
  }

  /** Continue from a user/tool-result tail already committed to Aiden's Pi session. */
  async continueFromDurableTail(): Promise<void> {
    await this.runLegacy(() => this.agent.continue());
  }

  async continue(): Promise<void> {
    await this.continueFromDurableTail();
  }

  /**
   * Execute one durable Pi operation, including preflight compaction, every
   * journal flush, checkpoint installation, and the single recovery retry.
   */
  async runManaged(
    input: PiRuntimeRunInput,
    options: PiRuntimeRunOptions = {},
  ): Promise<PiRuntimeTerminalOutcome> {
    const durability = this.durability;
    if (!durability) {
      throw new Error("Pi runtime durability is not configured.");
    }
    this.assertUsable();
    if (this.running || this.managedRunning) {
      throw new Error("Pi runtime harness is busy.");
    }
    // A Stop that arrived before this run started (while the caller was still
    // preparing the turn) must cancel it rather than be forgotten here.
    this.advanceManagedRun({ type: "run-started" });
    let settleManagedOperation!: () => void;
    const managedOperationSettlement = new Promise<void>((resolve) => {
      settleManagedOperation = resolve;
    });
    this.managedOperationSettlement = managedOperationSettlement;
    this.managedHostFault = undefined;
    this.managedProviderFailure = undefined;
    this.lastManagedOutcome = undefined;
    this.pendingDurableMessages = [];
    this.acceptedQueuedMessages = [];
    this.uncertainQueuedProjections = [];
    this.cancelledQueuedProjectionSettlements = [];
    this.capturedTurnMessages = [];
    this.turnHadToolExecution = false;
    this.lastAssistantMessage = undefined;
    this.pendingEmergencyCheckpoint = false;
    this.lastEmergencyProjection = { kind: "none" };
    const abortController = new AbortController();
    this.managedAbortController = abortController;
    const parentSignal = durability.signal;
    const abortFromParent = () => {
      this.advanceManagedRun({ type: "parent-aborted" });
      abortController.abort(parentSignal?.reason);
      this.agent.abort();
    };
    if (parentSignal?.aborted) abortFromParent();
    else
      parentSignal?.addEventListener("abort", abortFromParent, {
        once: true,
      });

    let attempts = 0;
    // Retry budget counts consecutive failures, never successful tool/continuation turns.
    let failedAttemptsInRun = 0;
    let continuations = 0;
    const maxContinuations = Math.max(0, options.maxCutOffContinuations ?? 0);
    let stopContinuations = 0;
    const maxStopContinuations = options.onStop
      ? Math.max(0, Math.floor(options.maxStopContinuations ?? 0))
      : 0;
    const cancelled = () => this.appCancelRequested || abortController.signal.aborted;
    const finish = async (outcome: PiRuntimeTerminalOutcome): Promise<PiRuntimeTerminalOutcome> => {
      let finalized = outcome;
      const interruptedByShutdown = this.managedRun.shutdownInterrupted;
      this.advanceManagedRun({ type: "shutdown-recorded" });
      try {
        await this.finishEffectOperation(
          outcome.kind === "completed"
            ? "completed"
            : outcome.kind === "app_cancelled"
              ? interruptedByShutdown
                ? "interrupted"
                : "app_cancelled"
              : outcome.kind === "provider_failed"
                ? "provider_failed"
                : "host_failed",
        );
      } catch (error) {
        this.managedHostFault ??= "session";
        this.reportFault({ source: "session", error: toError(error) });
        finalized = {
          kind: "host_failed",
          faultKind: "session",
          attempts: outcome.attempts,
          ...(outcome.finalMessage ? { finalMessage: outcome.finalMessage } : {}),
          ...(outcome.finalMessageWasAbandoned ? { finalMessageWasAbandoned: true } : {}),
        };
      }
      const providerFailure =
        finalized.kind === "provider_failed"
          ? providerFailureFromTerminalOutcome(finalized)
          : undefined;
      if (finalized.kind === "provider_failed") {
        // Classify before closing the raw provider message; only closed fields
        // reach the journal and all consumers retain the redacted outcome.
        writeDiagnosticEvent({
          level: "warn",
          area: "generation",
          event: "provider-failed",
          outcome: "failed",
          code: "provider-failed",
          fields: providerFailureDiagnosticFields(finalized),
        });
      }
      const closed =
        finalized.kind === "completed" || !finalized.finalMessage
          ? providerFailure
            ? { ...finalized, providerFailure }
            : finalized
          : {
              ...finalized,
              ...(providerFailure ? { providerFailure } : {}),
              finalMessage: closedFailureMessage(
                finalized.finalMessage,
                finalized.kind === "app_cancelled"
                  ? "The app cancelled the model operation."
                  : finalized.kind === "host_failed"
                    ? "The local agent runtime failed."
                    : "The provider did not complete the model operation.",
              ),
            };
      const projectedClosed =
        this.lastEmergencyProjection.kind === "none"
          ? closed
          : { ...closed, emergencyProjection: this.lastEmergencyProjection };
      this.lastManagedOutcome = projectedClosed;
      this.runtimeEvents?.emit({
        type: "run_end",
        outcome: projectedClosed.kind,
        attempts: projectedClosed.attempts,
        ...(projectedClosed.kind === "provider_failed"
          ? { reason: projectedClosed.reason }
          : projectedClosed.kind === "host_failed"
            ? { reason: projectedClosed.faultKind }
            : {}),
      });
      return projectedClosed;
    };
    // Cut-off replies: the kept text and the request to continue it join the
    // live context and the journal, so later turns replay what was shown.
    const appendCutOffMessages = async (
      messages: AgentMessage[],
      finalMessage: AssistantMessage,
    ): Promise<PiRuntimeTerminalOutcome | undefined> => {
      this.agent.state.messages = [...this.agent.state.messages, ...messages];
      this.pendingDurableMessages.push(...messages);
      this.capturedTurnMessages.push(...messages.map((message) => structuredClone(message)));
      try {
        await this.flushDurableMessages();
      } catch {
        return await finish(
          cancelled()
            ? { kind: "app_cancelled", finalMessage, attempts }
            : {
                kind: "host_failed",
                faultKind: this.managedHostFault ?? "session",
                finalMessage,
                attempts,
              },
        );
      }
      return undefined;
    };
    const continueCutOffReply = async (
      reason: CutOffReason,
      finalMessage: AssistantMessage,
    ): Promise<PiRuntimeTerminalOutcome | undefined> => {
      continuations += 1;
      const event: PiRuntimeContinueEvent = {
        continuation: continuations,
        maxContinuations,
        reason,
      };
      const hook = await waitForManagedHook(
        Promise.resolve().then(() => options.onContinue?.(event)),
        abortController.signal,
      );
      if (hook.error) {
        this.reportFault({ source: "lifecycle_subscriber", error: toError(hook.error) });
        return await finish({
          kind: "host_failed",
          faultKind: "lifecycle",
          finalMessage,
          attempts,
        });
      }
      if (hook.cancelled || cancelled()) {
        return await finish({ kind: "app_cancelled", finalMessage, attempts });
      }
      return await appendCutOffMessages([cutOffContinuationMessage()], finalMessage);
    };
    // A completed reply the host asks to keep going (a Stop hook). The host
    // message joins the live context and the journal like a cut-off
    // continuation. "continue" means the loop sends the next attempt.
    const continueAfterStop = async (
      finalMessage: AssistantMessage,
    ): Promise<PiRuntimeTerminalOutcome | "continue" | undefined> => {
      const onStop = options.onStop;
      if (!onStop || stopContinuations >= maxStopContinuations || cancelled()) return undefined;
      const decision = await waitForManagedPromise(
        Promise.resolve().then(() =>
          onStop({
            finalMessage: structuredClone(finalMessage),
            continuations: stopContinuations,
            maxContinuations: maxStopContinuations,
            signal: abortController.signal,
          }),
        ),
        abortController.signal,
      );
      // The person's Stop wins, and a failing host callback never breaks a
      // reply that already completed.
      if (decision.kind !== "completed" || cancelled()) return undefined;
      const text = decision.value?.continueWith?.trim();
      if (!text) return undefined;
      stopContinuations += 1;
      const stopped = await appendCutOffMessages(
        [{ role: "user", content: [{ type: "text", text }], timestamp: Date.now() }],
        finalMessage,
      );
      return stopped ?? "continue";
    };
    this.runtimeEvents?.setAttempt(0);
    this.runtimeEvents?.emit({ type: "run_start", input: input.kind });
    try {
      if (this.appCancelRequested) {
        return await finish({ kind: "app_cancelled", attempts });
      }
      const sessionResult = await waitForManagedPromise(
        this.resolveSession(),
        abortController.signal,
      );
      if (sessionResult.kind === "cancelled") {
        return await finish({ kind: "app_cancelled", attempts });
      }
      if (sessionResult.kind === "failed") {
        try {
          durability.onJournalError?.(sessionResult.error);
        } catch {
          // Diagnostics cannot widen a closed session failure.
        }
        this.reportFault({
          source: "session",
          error: toError(sessionResult.error),
        });
        return await finish({ kind: "host_failed", faultKind: "session", attempts });
      }
      const session = sessionResult.value;
      if (cancelled()) return await finish({ kind: "app_cancelled", attempts });
      try {
        await this.startEffectOperation();
      } catch (error) {
        this.managedHostFault ??= "session";
        this.reportFault({ source: "session", error: toError(error) });
        return await finish({ kind: "host_failed", faultKind: "session", attempts });
      }
      if (cancelled()) return await finish({ kind: "app_cancelled", attempts });
      try {
        const seedOperation = this.ensureSessionSeeded(session);
        const seeded = await waitForManagedPromise(seedOperation, abortController.signal);
        if (seeded.kind === "cancelled") {
          this.trackDetachedDurability(seedOperation);
          return await finish({ kind: "app_cancelled", attempts });
        }
        if (seeded.kind === "failed") throw seeded.error;
      } catch (error) {
        try {
          durability.onJournalError?.(error);
        } catch {
          // Diagnostics cannot widen a closed session failure.
        }
        this.reportFault({ source: "session", error: toError(error) });
        return await finish({ kind: "host_failed", faultKind: "session", attempts });
      }
      if (cancelled()) return await finish({ kind: "app_cancelled", attempts });
      let coordinator: PiCompactionCoordinator;
      try {
        const resolved = await waitForManagedPromise(
          this.resolveCompaction(),
          abortController.signal,
        );
        if (resolved.kind === "cancelled") {
          return await finish({ kind: "app_cancelled", attempts });
        }
        if (resolved.kind === "failed") throw resolved.error;
        coordinator = resolved.value;
      } catch (error) {
        this.reportFault({ source: "compaction", error: toError(error) });
        return await finish({
          kind: "host_failed",
          faultKind: "compaction",
          attempts,
        });
      }
      if (cancelled()) return await finish({ kind: "app_cancelled", attempts });

      // Settles a pending emergency checkpoint; a result means the run ended there.
      const recoverCheckpoint = async (
        assistant: AssistantMessage,
        alreadyCompacted: boolean,
      ): Promise<PiRuntimeTerminalOutcome | undefined> => {
        if (this.pendingEmergencyCheckpoint && !alreadyCompacted) {
          const recoveryOperation = coordinator.compact({ localOnly: this.stoppedAtSpendingLimit });
          const recovery = await waitForManagedPromise(recoveryOperation, abortController.signal);
          if (recovery.kind === "cancelled") {
            this.trackDetachedDurability(recoveryOperation);
            return await finish({ kind: "app_cancelled", finalMessage: assistant, attempts });
          }
          if (
            recovery.kind === "failed" ||
            recovery.value.errorMessage ||
            !recovery.value.compacted
          ) {
            return await finish({
              kind: "host_failed",
              faultKind: "compaction",
              finalMessage: assistant,
              attempts,
            });
          }
          if (recovery.value.messages) this.installCompactedMessages(recovery.value.messages);
          this.pendingEmergencyCheckpoint = false;
        }
        return undefined;
      };
      const complete = async (assistant: AssistantMessage, alreadyCompacted: boolean) =>
        (await recoverCheckpoint(assistant, alreadyCompacted)) ??
        (await finish({ kind: "completed", finalMessage: assistant, attempts }));

      try {
        const repairOperation = coordinator.prepareForPrompt();
        const repaired = await waitForManagedPromise(repairOperation, abortController.signal);
        if (repaired.kind === "cancelled") {
          this.trackDetachedDurability(repairOperation);
          return await finish({ kind: "app_cancelled", attempts });
        }
        if (repaired.kind === "failed") throw repaired.error;
        if (
          repaired.value.failureCode === "unsafe-rollback" ||
          repaired.value.failureCode === "session-failed"
        ) {
          return await finish({
            kind: "host_failed",
            faultKind: this.policyFault ? "policy" : "session",
            attempts,
          });
        }
        const repairHostFault = compactionHostFault(repaired.value);
        if (repairHostFault) {
          return await finish({ kind: "host_failed", faultKind: repairHostFault, attempts });
        }
        if (repaired.value.errorMessage) {
          return await finish({
            kind: "provider_failed",
            reason: "compaction-failed",
            attempts,
          });
        }
        if (repaired.value.messages) {
          this.installCompactedMessages(repaired.value.messages);
        }
      } catch (error) {
        this.reportFault({ source: "session", error: toError(error) });
        return await finish({ kind: "host_failed", faultKind: "session", attempts });
      }
      if (cancelled()) return await finish({ kind: "app_cancelled", attempts });

      const turnBoundaryOperation = Promise.resolve().then(() =>
        options.beforeDurableTurn?.(abortController.signal),
      );
      const turnBoundary = await waitForManagedHook(turnBoundaryOperation, abortController.signal);
      if (turnBoundary.cancelled || cancelled()) {
        this.trackDetachedDurability(turnBoundaryOperation);
        return await finish({ kind: "app_cancelled", attempts });
      }
      if (turnBoundary.error) {
        this.reportFault({
          source: "session",
          error: toError(turnBoundary.error),
        });
        return await finish({ kind: "host_failed", faultKind: "session", attempts });
      }

      if (input.kind === "append-and-run") {
        try {
          const following = input.following ?? [];
          const appendOperation = durability.appendInput
            ? durability.appendInput(session, input.message, following)
            : (durability.appendMessages ?? appendPiMessages)(session, [
                input.message,
                ...following,
              ]);
          const appended = await waitForManagedPromise(appendOperation, abortController.signal);
          if (appended.kind === "cancelled") {
            this.trackDetachedDurability(appendOperation);
            try {
              durability.onJournalError?.(new PiManagedCancellationError());
            } catch {
              // Diagnostics cannot alter app-cancellation precedence.
            }
            return await finish({ kind: "app_cancelled", attempts });
          }
          if (appended.kind === "failed") throw appended.error;
          this.agent.state.messages = [...this.agent.state.messages, input.message, ...following];
        } catch (error) {
          try {
            durability.onJournalError?.(error);
          } catch {
            // Diagnostics cannot widen a durable session failure.
          }
          this.reportFault({ source: "session", error: toError(error) });
          return await finish({ kind: "host_failed", faultKind: "session", attempts });
        }
        if (cancelled()) return await finish({ kind: "app_cancelled", attempts });
      }
      coordinator.beginPrompt();
      if (cancelled()) return await finish({ kind: "app_cancelled", attempts });

      if (this.contextProjectionOptions) {
        try {
          const projection = projectNextContextUsage(
            this.agent.state.messages,
            this.contextProjectionOptions,
          );
          this.emitContextProjection(projection);
          const preflightOperation = coordinator.checkContextPressure(projection);
          const preflight = await waitForManagedPromise(preflightOperation, abortController.signal);
          if (preflight.kind === "cancelled") {
            this.trackDetachedDurability(preflightOperation);
            return await finish({ kind: "app_cancelled", attempts });
          }
          if (preflight.kind === "failed") throw preflight.error;
          const preflightHostFault = compactionHostFault(preflight.value);
          if (preflightHostFault) {
            return await finish({ kind: "host_failed", faultKind: preflightHostFault, attempts });
          }
          if (preflight.value.failureCode === "session-failed") {
            return await finish({ kind: "host_failed", faultKind: "session", attempts });
          }
          if (preflight.value.errorMessage) {
            return await finish({ kind: "provider_failed", reason: "compaction-failed", attempts });
          }
          if (preflight.value.messages) {
            const compactedMessages = this.installCompactedMessages(preflight.value.messages);
            if (this.contextProjectionOptions) {
              this.emitContextProjection(
                projectNextContextUsage(compactedMessages, this.contextProjectionOptions),
              );
            }
          }
        } catch (error) {
          this.reportFault({ source: "compaction", error: toError(error) });
          return await finish({ kind: "host_failed", faultKind: "compaction", attempts });
        }
      }

      for (;;) {
        if (cancelled()) {
          return await finish({
            kind: "app_cancelled",
            finalMessage: this.lastAssistantMessage,
            attempts,
          });
        }
        attempts += 1;
        this.stoppedAtSpendingLimit = false;
        this.runtimeEvents?.setAttempt(attempts);
        this.lastAssistantMessage = undefined;
        try {
          // The operation input is already durable and installed in state, so
          // continue() is the sole provider entry point and cannot duplicate it.
          await this.executeAgentAttempt(() => this.agent.continue());
        } catch (error) {
          try {
            await this.flushDurableMessages();
          } catch {
            // The flush method already records the closed host-fault kind.
          }
          if (error instanceof PiAgentRuntimeHostError) {
            return await finish({
              kind: "host_failed",
              faultKind: error.faultKind,
              attempts,
            });
          }
          if (this.managedHostFault) {
            return await finish({
              kind: "host_failed",
              faultKind: this.managedHostFault,
              attempts,
            });
          }
          if (cancelled() || error instanceof PiManagedCancellationError) {
            return await finish({
              kind: "app_cancelled",
              finalMessage: this.lastAssistantMessage,
              attempts,
            });
          }
          this.reportFault({
            source: "lifecycle_subscriber",
            error: toError(error),
          });
          return await finish({
            kind: "host_failed",
            faultKind: "lifecycle",
            attempts,
          });
        }

        if (this.managedHostFault) {
          return await finish({
            kind: "host_failed",
            faultKind: this.managedHostFault,
            finalMessage: this.lastAssistantMessage,
            attempts,
          });
        }
        if (this.managedProviderFailure) {
          return await finish({
            kind: "provider_failed",
            reason: this.managedProviderFailure,
            finalMessage: this.lastAssistantMessage,
            attempts,
          });
        }

        try {
          await this.flushDurableMessages();
        } catch {
          return await finish({
            kind: "host_failed",
            faultKind: this.managedHostFault ?? "session",
            attempts,
          });
        }
        const assistant = this.lastAssistantMessage as AssistantMessage | undefined;
        if (!assistant) {
          return await finish(
            this.appCancelRequested
              ? { kind: "app_cancelled", attempts }
              : { kind: "host_failed", faultKind: "invariant", attempts },
          );
        }
        if (assistant.stopReason === "error") failedAttemptsInRun += 1;
        else failedAttemptsInRun = 0;

        // Pi has ended this step because the owner reached its spending cap.
        // Its outer recovery loop must not start another request or paid summary.
        if (this.stoppedAtSpendingLimit) {
          if (cancelled())
            return await finish({ kind: "app_cancelled", finalMessage: assistant, attempts });
          if (assistant.stopReason === "error" || assistant.stopReason === "aborted") {
            return await finish({
              kind: "provider_failed",
              reason: assistant.stopReason === "aborted" ? "interrupted" : "request-failed",
              finalMessage: assistant,
              attempts,
            });
          }
          if (assistant.stopReason === "length" && !keptCutOffReply(assistant, "output-limit")) {
            return await finish({
              kind: "provider_failed",
              reason: "output-limit",
              finalMessage: assistant,
              attempts,
            });
          }
          return await complete(assistant, false);
        }

        let compactionResult: PiCompactionCheckResult;
        try {
          const compactionOperation = coordinator.check(assistant, {
            liveMessages: this.agent.state.messages,
          });
          const checked = await waitForManagedPromise(compactionOperation, abortController.signal);
          if (checked.kind === "cancelled") {
            this.trackDetachedDurability(compactionOperation);
            return await finish({
              kind: "app_cancelled",
              finalMessage: assistant,
              attempts,
            });
          }
          if (checked.kind === "failed") throw checked.error;
          compactionResult = checked.value;
        } catch (error) {
          this.reportFault({ source: "compaction", error: toError(error) });
          return await finish({
            kind: "host_failed",
            faultKind: "compaction",
            attempts,
          });
        }
        if (compactionResult.messages) {
          this.installCompactedMessages(compactionResult.messages);
        }
        const abandonedFields = compactionResult.assistantAbandoned
          ? { finalMessageWasAbandoned: true as const }
          : {};
        const terminalCompactionHostFault = compactionHostFault(compactionResult);
        if (terminalCompactionHostFault) {
          return await finish({
            kind: "host_failed",
            faultKind: terminalCompactionHostFault,
            finalMessage: assistant,
            ...abandonedFields,
            attempts,
          });
        }
        if (compactionResult.shouldRetry) {
          const capturedTail = this.capturedTurnMessages[this.capturedTurnMessages.length - 1];
          if (
            capturedTail?.role === "assistant" &&
            capturedTail.timestamp === assistant.timestamp
          ) {
            this.capturedTurnMessages.pop();
          }
          // A stream that dropped after the reply started keeps its text.
          const kept =
            compactionResult.compacted !== true &&
            compactionResult.mediaRecovery !== true &&
            continuations < maxContinuations
              ? keptCutOffReply(assistant, "dropped")
              : undefined;
          const retryAttempt = Math.max(
            failedAttemptsInRun + 1,
            compactionResult.retryAttempt ?? failedAttemptsInRun + 1,
          );
          const retry: PiRuntimeRetryEvent = {
            attempt: retryAttempt,
            maxAttempts: Math.max(
              retryAttempt,
              compactionResult.maxAttempts ?? Math.max(2, retryAttempt),
            ),
            reason:
              compactionResult.compacted === true || compactionResult.mediaRecovery === true
                ? "overflow"
                : "provider",
            delayMs: compactionResult.retryDelayMs ?? 0,
            ...(kept ? { keepsPartial: true } : {}),
          };
          // The coordinator bounds each kind of retry; this also bounds them together.
          if (retry.attempt > PI_RUNTIME_MAX_ATTEMPTS) {
            if (
              !cancelled() &&
              compactionResult.failureCode !== "session-failed" &&
              compactionResult.failureCode !== "unsafe-rollback" &&
              this.requeueAcceptedMessagesAfterTerminal()
            ) {
              attempts = 0;
              this.lastAssistantMessage = undefined;
              continue;
            }
            return await finish({
              kind: "provider_failed",
              reason:
                compactionResult.failureCode === "context-overflow"
                  ? "context-overflow"
                  : "request-failed",
              finalMessage: assistant,
              ...abandonedFields,
              attempts,
            });
          }
          if (kept) {
            // Kept before the wait, so a Stop during it still leaves the text in the journal.
            const stopped = await appendCutOffMessages([kept], assistant);
            if (stopped) return stopped;
          }
          const delayMs = retry.delayMs;
          this.runtimeEvents?.emit({
            type: "retry",
            attempt: retry.attempt,
            maxAttempts: retry.maxAttempts,
            reason: retry.reason,
            delayMs,
          });
          const retryHook = await waitForManagedHook(
            Promise.resolve().then(() => options.onRetry?.(retry)),
            abortController.signal,
          );
          if (retryHook.error) {
            this.reportFault({
              source: "lifecycle_subscriber",
              error: toError(retryHook.error),
            });
            return await finish({
              kind: "host_failed",
              faultKind: "lifecycle",
              finalMessage: assistant,
              ...abandonedFields,
              attempts,
            });
          }
          if (retryHook.cancelled || cancelled()) {
            return await finish({
              kind: "app_cancelled",
              finalMessage: assistant,
              ...abandonedFields,
              attempts,
            });
          }
          await waitForManagedDelay(delayMs, abortController.signal);
          if (cancelled()) {
            return await finish({
              kind: "app_cancelled",
              finalMessage: assistant,
              ...abandonedFields,
              attempts,
            });
          }
          if (kept) {
            const stopped = await continueCutOffReply("dropped", assistant);
            if (stopped) return stopped;
          }
          // The loop counts this try as `retry.attempt`.
          attempts = retry.attempt - 1;
          continue;
        }

        if (cancelled()) {
          return await finish({
            kind: "app_cancelled",
            finalMessage: assistant,
            ...abandonedFields,
            attempts,
          });
        }
        if (compactionResult.failureCode === "session-failed") {
          return await finish({
            kind: "host_failed",
            faultKind: this.policyFault ? "policy" : "session",
            finalMessage: assistant,
            ...abandonedFields,
            attempts,
          });
        }
        if (compactionResult.failureCode === "unsafe-rollback") {
          return await finish({
            kind: "host_failed",
            faultKind: "session",
            finalMessage: assistant,
            ...abandonedFields,
            attempts,
          });
        }
        if (
          assistant.stopReason !== "stop" &&
          assistant.stopReason !== "toolUse" &&
          this.requeueAcceptedMessagesAfterTerminal()
        ) {
          attempts = 0;
          this.lastAssistantMessage = undefined;
          continue;
        }
        if (assistant.stopReason === "error") {
          return await finish({
            kind: "provider_failed",
            reason:
              compactionResult.failureCode === "context-overflow"
                ? "context-overflow"
                : compactionResult.failureCode === "compaction-failed"
                  ? "compaction-failed"
                  : "request-failed",
            finalMessage: assistant,
            ...abandonedFields,
            attempts,
          });
        }
        if (assistant.stopReason === "aborted") {
          return await finish({
            kind: "provider_failed",
            reason: "interrupted",
            finalMessage: assistant,
            ...abandonedFields,
            attempts,
          });
        }
        if (assistant.stopReason === "length") {
          if (continuations < maxContinuations && keptCutOffReply(assistant, "output-limit")) {
            const stopped = await continueCutOffReply("output-limit", assistant);
            if (stopped) return stopped;
            continue;
          }
          return await finish({
            kind: "provider_failed",
            reason: "output-limit",
            finalMessage: assistant,
            ...abandonedFields,
            attempts,
          });
        }
        const recovered = await recoverCheckpoint(assistant, compactionResult.compacted);
        if (recovered) return recovered;
        if (assistant.stopReason === "stop") {
          const afterStop = await continueAfterStop(assistant);
          if (afterStop === "continue") continue;
          if (afterStop) return afterStop;
        }
        return await finish({ kind: "completed", finalMessage: assistant, attempts });
      }
    } finally {
      parentSignal?.removeEventListener("abort", abortFromParent);
      if (this.activeEffectOperation) {
        try {
          await this.finishEffectOperation("host_failed");
        } catch (error) {
          this.reportFault({ source: "session", error: toError(error) });
        }
      }
      if (this.managedAbortController === abortController) {
        this.managedAbortController = undefined;
      }
      this.advanceManagedRun({ type: "run-settled" });
      settleManagedOperation();
      if (this.managedOperationSettlement === managedOperationSettlement) {
        this.managedOperationSettlement = undefined;
      }
    }
  }

  /**
   * Synchronous admission preflight mirroring rejectedQueueReceipt minus the
   * message check. Hosts probe before durable transcript writes so a closed or
   * exhausted queue fails fast instead of orphaning a committed user message.
   * A still-open probe does not reserve capacity: the queue may close before
   * the later queueSteer/queueFollowUp call, which re-validates atomically.
   */
  queueAdmissionBlocked(): "not-active" | "cancelled" | "capacity" | undefined {
    const blocked = piManagedQueueBlock(this.managedRun, this.disposed);
    if (blocked) return blocked;
    if (this.acceptedQueuedMessages.length >= PiAgentRuntimeHarness.MAX_ACCEPTED_QUEUE_MESSAGES) {
      return "capacity";
    }
    return undefined;
  }

  queueSteer(message: AgentMessage, options?: PiRuntimeQueueOptions): PiRuntimeQueueReceipt {
    const rejected = this.rejectedQueueReceipt(message);
    if (rejected) return rejected;
    const queued = snapshotQueuedMessage(message);
    if (!queued) return { accepted: false, reason: "invalid-message" };
    this.acceptedQueuedMessages.push({
      ...queued,
      visibleChatMessageId: options?.visibleChatMessageId,
      steer: true,
    });
    this.agent.steer(queued.message);
    return { accepted: true, queue: "steer" };
  }

  /** Whether accepted steering input is still waiting for Pi to deliver it. */
  hasUndeliveredSteer(): boolean {
    return this.acceptedQueuedMessages.some((item) => item.steer);
  }

  queueFollowUp(message: AgentMessage, options?: PiRuntimeQueueOptions): PiRuntimeQueueReceipt {
    const rejected = this.rejectedQueueReceipt(message);
    if (rejected) return rejected;
    const queued = snapshotQueuedMessage(message);
    if (!queued) return { accepted: false, reason: "invalid-message" };
    this.acceptedQueuedMessages.push({
      ...queued,
      visibleChatMessageId: options?.visibleChatMessageId,
    });
    this.agent.followUp(queued.message);
    return { accepted: true, queue: "follow-up" };
  }

  /**
   * Accepted steer/follow-up input that never became visible chat: still
   * queued in Pi when the run ended (for example after Stop), or its visible
   * projection failed. Call after the managed run settles and before reset();
   * the caller must return these to the user rather than silently drop them.
   *
   * This never waits on host storage, so the caller can deliver its terminal
   * at once. A projection that cancellation stopped waiting for is reported
   * separately: `late` settles with that input only if its visible save did
   * not land, so a late save is never returned to the user as well.
   *
   * Host-committed input is already visible history, so it is never returned
   * as a draft. Its visible ids are listed in `committed`, in queue order,
   * when the run ended before Pi read it: the host decides whether that
   * saved input is still owed an answer.
   */
  takeUndeliveredQueuedMessages(): {
    messages: AgentMessage[];
    late?: Promise<AgentMessage[]>;
    committed?: string[];
  } {
    if (this.running || this.managedRunning) {
      throw new Error("Pi runtime harness is busy.");
    }
    const committed = this.acceptedQueuedMessages.flatMap((item) =>
      item.visibleChatMessageId ? [item.visibleChatMessageId] : [],
    );
    const accepted = this.acceptedQueuedMessages.filter((item) => !item.visibleChatMessageId);
    const uncertain = this.uncertainQueuedProjections;
    this.acceptedQueuedMessages = [];
    this.uncertainQueuedProjections = [];
    const pending: Array<{ message: AgentMessage; operation: Promise<unknown> }> = [];
    for (const projection of uncertain) {
      const index = accepted.findIndex((item) => item.fingerprint === projection.fingerprint);
      if (index < 0) continue;
      const [item] = accepted.splice(index, 1);
      pending.push({ message: structuredClone(item.message), operation: projection.operation });
    }
    const messages = accepted.map(({ message }) => structuredClone(message));
    const owed = committed.length > 0 ? { committed } : {};
    if (pending.length === 0) return { messages, ...owed };
    const late = Promise.all(
      pending.map(({ message, operation }) =>
        operation.then(
          (id) => (typeof id === "string" && id.length > 0 ? [] : [message]),
          () => [message],
        ),
      ),
    ).then((results) => results.flat());
    return { messages, late, ...owed };
  }

  /**
   * Cancels like abort(), but records the run as interrupted rather than
   * cancelled: the app is quitting, so the person can resume it next launch.
   */
  abortForShutdown(): void {
    this.advanceManagedRun({ type: "shutdown-requested" });
    this.abort();
  }

  abort(): void {
    this.advanceManagedRun({ type: "stop-requested" });
    this.managedAbortController?.abort(new Error("The app cancelled the Pi runtime operation."));
    void this.compactionPromise?.then((coordinator) => coordinator.abort()).catch(() => undefined);
    this.agent.abort();
  }

  async cancelAndSettle(): Promise<PiRuntimeTerminalOutcome | undefined> {
    const operationSettlement = this.operationSettlement;
    const managedOperationSettlement = this.managedOperationSettlement;
    const hadActiveOperation = Boolean(operationSettlement || managedOperationSettlement);
    this.abort();
    await this.agent.waitForIdle();
    await operationSettlement;
    await managedOperationSettlement;
    return hadActiveOperation ? this.lastManagedOutcome : undefined;
  }

  /**
   * A non-abortable host storage callback can outlive app cancellation. The
   * caller must quarantine its session until this snapshot settles and then
   * run transaction recovery before allowing another turn. A queued-input
   * projection that cancellation stopped waiting for stays in the snapshot
   * even after it settles, because a late save is absent from Pi's journal.
   */
  pendingDurabilitySettlement(): Promise<void> | undefined {
    const operations = [
      ...this.detachedDurabilityOperations,
      ...this.cancelledQueuedProjectionSettlements,
    ];
    return operations.length > 0 ? Promise.allSettled(operations).then(() => undefined) : undefined;
  }

  waitForIdle(): Promise<void> {
    return this.agent.waitForIdle();
  }

  /**
   * Rebuild effect evidence after the visible-turn lease rolls back a failed
   * generated-message transaction. This is intentionally unavailable while a
   * run is active and emits a private user safety boundary before visible-chat
   * reconciliation appends its terminal assistant.
   */
  async reconcileDurableEvidenceAfterRollback(): Promise<boolean> {
    if (this.running || this.managedRunning) {
      throw new Error("Pi runtime harness is busy.");
    }
    if (!this.durability || !this.turnHadToolExecution) return false;
    const messages = this.capturedTurnMessages.filter((message) => message.role !== "user");
    if (messages.length === 0) return false;
    const session = await this.resolveSession();
    await (this.durability.appendMessages ?? appendPiMessages)(session, [
      ...messages,
      {
        role: "user",
        content: [
          {
            type: "text",
            text: "A prior tool effect crossed the execution boundary before its turn could be finalized. Treat the preceding tool evidence as authoritative and do not repeat that effect unless the user explicitly asks.",
          },
        ],
        timestamp: Date.now(),
      },
    ]);
    return true;
  }

  reset(): void {
    if (this.running || this.managedRunning) {
      throw new Error("Pi runtime harness is busy.");
    }
    this.criticalFault = undefined;
    this.policyFault = undefined;
    this.managedHostFault = undefined;
    this.managedProviderFailure = undefined;
    this.advanceManagedRun({ type: "reset" });
    this.lastManagedOutcome = undefined;
    this.pendingDurableMessages = [];
    this.acceptedQueuedMessages = [];
    this.uncertainQueuedProjections = [];
    this.cancelledQueuedProjectionSettlements = [];
    this.lastAssistantMessage = undefined;
    this.capturedTurnMessages = [];
    this.turnHadToolExecution = false;
    this.agent.reset();
  }

  async dispose(): Promise<void> {
    if (this.disposed) return;
    this.disposed = true;
    await this.cancelAndSettle();
    this.passiveObserverAbort.abort(new Error("Pi runtime observation ended."));
    this.runtimeEvents?.close();
    this.agent.reset();
  }

  private async runLegacy(operation: () => Promise<void>): Promise<void> {
    if (this.durability) {
      throw new Error("Durable Pi runtimes must use runManaged().");
    }
    if (this.managedRunning) throw new Error("Pi runtime harness is busy.");
    await this.executeAgentAttempt(operation);
  }

  private async startEffectOperation(): Promise<void> {
    const effects = this.durability?.effects;
    if (!effects) return;
    if (this.activeEffectOperation) {
      throw new Error("A Pi runtime effect operation is already active.");
    }
    const operationId = randomUUID();
    await effects.store.startOperation({
      operationId,
      runId: this.identity.runId,
      sessionId: this.identity.sessionId,
      chatId: effects.chatId,
      lane: this.identity.lane,
      contributionRevision: this.contributionRevision,
    });
    this.activeEffectOperation = { operationId, nextEffectOrdinal: 0, effects: new Map() };
  }

  private async prepareDurableEffect(
    context: BeforeToolCallContext,
    signal?: AbortSignal,
  ): Promise<void> {
    const binding = this.durability?.effects;
    const operation = this.activeEffectOperation;
    if (!binding && !operation) return;
    if (!binding || !operation) {
      throw new Error("The Pi runtime effect operation is unavailable.");
    }
    if (operation.effects.has(context.toolCall.id)) {
      throw new Error("The Pi runtime tool-call identity was reused.");
    }
    const tool = context.context.tools?.find(({ name }) => name === context.toolCall.name);
    if (!tool) throw new Error("The Pi runtime tool metadata is unavailable.");
    const effectId = randomUUID();
    const replay = piRuntimeReplayPolicy(tool);
    const prepared = await binding.store.prepareEffect({
      operationId: operation.operationId,
      runId: this.identity.runId,
      sessionId: this.identity.sessionId,
      chatId: binding.chatId,
      lane: this.identity.lane,
      contributionRevision: this.contributionRevision,
      effectId,
      turnId: `turn-${operation.nextEffectOrdinal++}`,
      toolCallId: context.toolCall.id,
      toolName: context.toolCall.name,
      replay,
      arguments: context.args,
    });
    const owner: DurablePiRuntimeEffectOwner = {
      effectId: prepared.effectId,
      operationId: prepared.operationId,
      runId: prepared.runId,
      chatId: prepared.chatId,
    };
    operation.effects.set(context.toolCall.id, { owner, replay, state: "prepared" });
    if (signal?.aborted || this.appCancelRequested) {
      await binding.store.cancelEffectBeforeDispatch(owner);
      operation.effects.delete(context.toolCall.id);
      throw new PiManagedCancellationError();
    }
    await binding.store.markEffectDispatchStarted(owner);
    const tracked = operation.effects.get(context.toolCall.id);
    if (tracked) tracked.state = "dispatch_started";
  }

  private async finishDurableEffect(context: AfterToolCallContext): Promise<void> {
    const binding = this.durability?.effects;
    const operation = this.activeEffectOperation;
    if (!binding && !operation) return;
    if (!binding || !operation) {
      throw new Error("The Pi runtime effect operation is unavailable.");
    }
    const tracked = operation.effects.get(context.toolCall.id);
    if (!tracked || tracked.state !== "dispatch_started") {
      throw new Error("The Pi runtime effect dispatch evidence is unavailable.");
    }
    const state = context.isError ? "remote_error" : "completed";
    await binding.store.finishEffect({
      ...tracked.owner,
      state,
      terminalDigest: piRuntimeTerminalDigest(state),
    });
    const observation = hostCommandObservation(context.result);
    if (observation) {
      // Receipts are private evidence: a failed write must not fail the tool effect or the run.
      await binding.store.verification
        .check(
          binding.chatId,
          toolOutputScope({ runId: this.identity.runId, sessionId: this.identity.sessionId }),
          {
            checkId: verificationIdentity("check", tracked.owner.effectId),
            runId: verificationIdentity("run", this.identity.runId),
            turnId: verificationIdentity("turn", operation.operationId),
            artifactId: verificationIdentity("artifact", tracked.owner.effectId),
            kind: "tool_execution",
            snapshot: async () => observation.snapshot,
            observe: async () => observation,
          },
          this.managedAbortController?.signal,
        )
        .catch(() => undefined);
    }
    operation.effects.delete(context.toolCall.id);
  }

  private async finishEffectOperation(
    state: Exclude<DurablePiRuntimeOperationState, "running">,
  ): Promise<void> {
    const binding = this.durability?.effects;
    const operation = this.activeEffectOperation;
    if (!binding || !operation) return;
    let failure: unknown;
    for (const tracked of operation.effects.values()) {
      try {
        if (tracked.state === "prepared") {
          await binding.store.cancelEffectBeforeDispatch(tracked.owner);
        } else {
          const terminalState = tracked.replay === "safe" ? "interrupted" : "unknown";
          await binding.store.finishEffect({
            ...tracked.owner,
            state: terminalState,
            terminalDigest: piRuntimeTerminalDigest(terminalState),
          });
        }
      } catch (error) {
        failure ??= error;
      }
    }
    operation.effects.clear();
    try {
      await binding.store.finishOperation(operation.operationId, failure ? "host_failed" : state);
    } catch (error) {
      failure ??= error;
    } finally {
      if (this.activeEffectOperation === operation) this.activeEffectOperation = undefined;
    }
    if (failure) throw failure;
  }

  private async executeAgentAttempt(operation: () => Promise<void>): Promise<void> {
    this.assertUsable();
    if (this.running) throw new Error("Pi runtime harness is busy.");
    this.running = true;
    let settleOperation!: () => void;
    const operationSettlement = new Promise<void>((resolve) => {
      settleOperation = resolve;
    });
    this.operationSettlement = operationSettlement;
    this.criticalFault = undefined;
    this.policyFault = undefined;
    try {
      await operation();
      await this.agent.waitForIdle();
      const criticalFault = this.criticalFault;
      const fault = criticalFault ?? this.policyFault;
      if (fault) {
        this.managedHostFault ??= criticalFault ? "lifecycle" : "policy";
        throw new PiAgentRuntimeHostError(
          criticalFault
            ? "A critical Pi harness lifecycle subscriber failed."
            : "An active Pi runtime extension policy failed.",
          criticalFault ? "lifecycle" : "policy",
        );
      }
    } finally {
      this.criticalFault = undefined;
      this.policyFault = undefined;
      this.running = false;
      settleOperation();
      if (this.operationSettlement === operationSettlement) {
        this.operationSettlement = undefined;
      }
    }
  }

  private async projectQueuedUser(
    project: NonNullable<PiRuntimeSessionBinding["beforeQueuedUser"]>,
    message: AgentMessage,
  ): Promise<string> {
    const durability = this.durability;
    const signal = this.managedAbortController?.signal ?? new AbortController().signal;
    let operation: Promise<string>;
    try {
      operation = Promise.resolve(project(message, signal));
    } catch (error) {
      operation = Promise.reject(error);
    }
    const settled = await waitForManagedPromise(operation, signal);
    if (settled.kind === "cancelled") {
      // The host write may still land. Quarantine it like any other detached
      // durability operation and decide delivery only once it settles.
      this.trackDetachedDurability(operation);
      this.cancelledQueuedProjectionSettlements.push(
        operation.then(
          () => undefined,
          () => undefined,
        ),
      );
      this.uncertainQueuedProjections.push({
        fingerprint: snapshotQueuedMessage(message)?.fingerprint ?? "",
        operation,
      });
      this.agent.abort();
      throw new PiManagedCancellationError();
    }
    const error =
      settled.kind === "failed"
        ? settled.error
        : typeof settled.value === "string" && settled.value.length > 0
          ? undefined
          : new Error("Queued user input was not saved in the visible chat.");
    if (error === undefined && settled.kind === "completed") return settled.value;
    // The accepted item stays in acceptedQueuedMessages, so the host can
    // return it to the user after this structured session failure.
    this.managedHostFault ??= "session";
    try {
      durability?.onJournalError?.(error);
    } catch {
      // Diagnostics cannot widen or replace the closed session fault.
    }
    this.reportFault({ source: "session", error: toError(error) });
    this.agent.abort();
    throw new PiAgentRuntimeHostError(
      "Queued user input could not be saved in the visible chat.",
      "session",
    );
  }

  private async flushDurableMessages(visibleChatMessageId?: string): Promise<void> {
    const durability = this.durability;
    if (!durability || this.pendingDurableMessages.length === 0) return;
    const batch = this.pendingDurableMessages;
    this.pendingDurableMessages = [];
    try {
      const operation = (durability.appendMessages ?? appendPiMessages)(
        await this.resolveSession(),
        batch,
        visibleChatMessageId,
      );
      const signal = this.managedAbortController?.signal;
      if (!signal) {
        await operation;
      } else {
        const appended = await waitForManagedPromise(operation, signal);
        if (appended.kind === "cancelled") {
          this.trackDetachedDurability(operation);
          throw new PiManagedCancellationError();
        }
        if (appended.kind === "failed") throw appended.error;
      }
    } catch (error) {
      if (error instanceof PiManagedCancellationError) {
        this.pendingDurableMessages = [...batch, ...this.pendingDurableMessages];
        try {
          durability.onJournalError?.(error);
        } catch {
          // Diagnostics cannot alter app-cancellation precedence.
        }
        this.agent.abort();
        throw error;
      }
      this.pendingDurableMessages = [...batch, ...this.pendingDurableMessages];
      this.managedHostFault ??= "session";
      try {
        durability.onJournalError?.(error);
      } catch {
        // Diagnostics cannot widen or replace the closed session fault.
      }
      this.reportFault({ source: "session", error: toError(error) });
      this.agent.abort();
      throw new PiAgentRuntimeHostError("The durable Pi journal could not be updated.", "session");
    }
  }

  private requeueAcceptedMessagesAfterTerminal(): boolean {
    if (this.acceptedQueuedMessages.length === 0 || !this.agent.hasQueuedMessages()) return false;
    // Pi does not drain either queue after an error/aborted terminal. Convert
    // every already-accepted item to steering so the next continuation emits
    // and journals it before making another provider request.
    this.agent.clearAllQueues();
    for (const accepted of this.acceptedQueuedMessages) this.agent.steer(accepted.message);
    return true;
  }

  private resolveCompaction(): Promise<PiCompactionCoordinator> {
    const durability = this.durability;
    if (!durability) {
      return Promise.reject(new Error("Pi runtime durability is not configured."));
    }
    this.compactionPromise ??= this.resolveSession().then(
      (session) =>
        new PiCompactionCoordinatorImpl({
          ...durability.compaction,
          mediaSessionId: durability.compaction.mediaSessionId ?? this.identity.sessionId,
          session,
        }),
    );
    return this.compactionPromise;
  }

  private resolveSession(): Promise<PiSessionPort> {
    const durability = this.durability;
    if (!durability) {
      return Promise.reject(new Error("Pi runtime durability is not configured."));
    }
    this.sessionPromise ??= Promise.resolve(durability.session).then((session) =>
      session.withEntryProjectors(this.entryProjectors),
    );
    return this.sessionPromise;
  }

  private installCompactedMessages(
    messages: readonly AgentMessage[],
    source: readonly AgentMessage[] = this.agent.state.messages,
  ): AgentMessage[] {
    const system = getCurrentSystemMessage(source);
    const next = system
      ? [system, ...messages.filter((message) => message.role !== "system")]
      : [...messages];
    this.agent.state.messages = next;
    return next;
  }

  private ensureSessionSeeded(session: PiSessionPort): Promise<void> {
    const durability = this.durability;
    if (!durability?.initialMessages?.length) return Promise.resolve();
    this.sessionSeedPromise ??= (durability.appendMessages ?? appendPiMessages)(
      session,
      durability.initialMessages,
    );
    return this.sessionSeedPromise;
  }

  private trackDetachedDurability(operation: Promise<unknown>): void {
    const settlement = operation.then(
      () => undefined,
      () => undefined,
    );
    this.detachedDurabilityOperations.add(settlement);
    void settlement.then(() => {
      this.detachedDurabilityOperations.delete(settlement);
    });
  }

  private advanceManagedRun(event: PiManagedRunEvent): void {
    this.managedRun = transitionPiManagedRun(this.managedRun, event);
  }

  private get appCancelRequested(): boolean {
    return this.managedRun.stop === "requested";
  }

  private get managedRunning(): boolean {
    return this.managedRun.running;
  }

  private assertUsable(): void {
    if (this.disposed) throw new Error("Pi runtime harness is disposed.");
  }

  private rejectedQueueReceipt(
    message: AgentMessage,
  ): Extract<PiRuntimeQueueReceipt, { accepted: false }> | undefined {
    const blocked = piManagedQueueBlock(this.managedRun, this.disposed);
    if (blocked) return { accepted: false, reason: blocked };
    if (message.role !== "user") return { accepted: false, reason: "invalid-message" };
    if (this.acceptedQueuedMessages.length >= PiAgentRuntimeHarness.MAX_ACCEPTED_QUEUE_MESSAGES) {
      return { accepted: false, reason: "capacity" };
    }
    return undefined;
  }

  /** Advisory meter update; observers can never fault the run. */
  private emitContextProjection(projection: NextContextUsageProjection): void {
    if (!this.contextProjectionOptions || !this.onContextProjection) return;
    try {
      this.onContextProjection(projection, this.contextProjectionOptions);
    } catch {
      // Presentation state must not alter runtime behavior.
    }
  }

  private reportFault(fault: PiHarnessFault): void {
    try {
      this.onFault(fault);
    } catch {
      // Diagnostics must never become another harness failure.
    }
  }
}

/** Host-owned registry. Loading executable extension files is a separate trust decision. */
export class PiAgentRuntimeExtensionRegistry {
  private readonly extensions = new Map<string, PiAgentRuntimeExtension>();
  private revision = 0;

  register(extension: PiAgentRuntimeExtension): () => void {
    const registered = snapshotExtension(extension);
    validateExtensions([...this.extensions.values(), registered]);
    const key = registered.id;
    this.extensions.set(key, registered);
    this.revision += 1;
    return () => {
      if (this.extensions.get(key) === registered) {
        this.extensions.delete(key);
        this.revision += 1;
      }
    };
  }

  /** Atomic trusted-extension reload; stale disposers cannot remove the replacement. */
  replace(extension: PiAgentRuntimeExtension): () => void {
    const registered = snapshotExtension(extension);
    const key = registered.id;
    validateExtensions([
      ...[...this.extensions.entries()].filter(([id]) => id !== key).map(([, value]) => value),
      registered,
    ]);
    this.extensions.set(key, registered);
    this.revision += 1;
    return () => {
      if (this.extensions.get(key) === registered) {
        this.extensions.delete(key);
        this.revision += 1;
      }
    };
  }

  snapshot(): readonly PiAgentRuntimeExtension[] {
    return Object.freeze([...this.extensions.values()].map(snapshotExtension));
  }

  snapshotWithRevision(): {
    revision: number;
    extensions: readonly PiAgentRuntimeExtension[];
  } {
    return Object.freeze({
      revision: this.revision,
      extensions: this.snapshot(),
    });
  }
}

/** Process-owned trusted contribution registry snapshotted by every new run. */
export const piAgentRuntimeExtensions = new PiAgentRuntimeExtensionRegistry();
