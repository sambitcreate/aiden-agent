import {
  getCurrentSystemMessage,
  getCurrentSystemPrompt,
  getSystemMessageText,
  renderSystemMessageUpdate,
  type AssistantMessage,
  type SystemMessage,
  type ToolCall,
  type ToolResultMessage,
  type UserMessage,
} from "@earendil-works/pi-ai";
import { type AgentMessage, type AgentTool } from "@earendil-works/pi-agent-core";
import {
  DEFAULT_COMPACTION_SETTINGS,
  estimateContextTokens,
  estimateTokens,
  shouldCompact,
} from "./pi-legacy-harness.js";
import type {
  ChatContextPressureV1,
  ContextBreakdownV1,
  ContextCategoryId,
  DeferredContextServer,
  PromptCacheWindowV1,
} from "../../renderer/shared/context-pressure.js";
import { withoutAgentsInstructions } from "./agents-instructions.js";
import { withoutMcpServersSection } from "./mcp-server-instructions.js";
import type { PiDiscoverableTool } from "./pi-tool-discovery.js";
import type { PiRuntimeTool } from "./pi-runtime-tool.js";

import { promptCacheTtlMs } from "./prompt-cache-lifetimes.js";
import {
  SCREENSHOT_TOOL_NOTES,
  trimScreenshots,
  type ScreenshotTrimLimits,
} from "./screenshot-trimming.js";
import { lookupPdfFilename } from "./generation-messages.js";
import { extractPdfTextFromBase64ForPrompt } from "./pdf-extract.js";

const TOOL_RESULT_TEXT_LIMIT_CHARS = 32_000;
const TOOL_CALL_ARG_TEXT_LIMIT_CHARS = 2_000;
const TOOL_CALL_ARG_TOTAL_LIMIT_CHARS = 4_000;
const TOOL_CALL_ARG_COMPACT_STRING_CHARS = 200;
const MAX_TOOL_ARG_DEPTH = 8;
const LARGE_THINKING_SIGNATURE_CHARS = 512;
const PRIORITY_TOOL_ARG_KEYS = new Set([
  "path",
  "file",
  "filePath",
  "filepath",
  "target",
  "command",
  "url",
  "name",
  "id",
]);
const RECENT_TOOL_OUTPUT_BUDGET_TOKENS = 40_000;
const MIN_RECENT_TOOL_RESULTS = 2;
const RESPONSE_RESERVE_RATIO = 0.2;
const SAFETY_RESERVE_RATIO = 0.05;
const MIN_RESERVE_TOKENS = 1_024;
const OMITTED_THINKING_TEXT = "[Prior reasoning omitted to stay within the model context window.]";
const PLAIN_TEXT_THINKING_SIGNATURES = new Set([
  "reasoning",
  "reasoning_content",
  "reasoning_text",
]);
const CONTEXT_FALLBACK_TEXT =
  "[Aiden context notice: The active conversation could not be safely retained within this model's context window. Explain that the user should retry with a larger-context model or fewer/lower-size attachments. Do not call tools for this notice.]";

export interface GenerationContextOptions {
  /** User budget can reserve more context, but never reduce the response safety floor. */
  compactionReserveTokens?: number;
  contextWindow: number;
  systemPrompt: string;
  tools: readonly AgentTool[];
  /** Exact Pi provider/model identity whose usage counters remain authoritative. */
  providerId?: string;
  modelId?: string;
  /** Project model-neutral journal images only when this request can accept them. */
  supportsImages?: boolean;
  /** Project model-neutral journal PDFs natively only when this request can accept them. */
  supportsPdf?: boolean;
  /**
   * The model receives later transcript system messages in place (Pi
   * `supportsMidConvoSystemMessages`) instead of one replayed prompt.
   */
  retainsSystemUpdates?: boolean;
  /**
   * Text of the prompt parts recorded where they were built, for the context
   * breakdown only. AGENTS.md guidance and the `mcp_servers` section are
   * measured from `systemPrompt` itself, since generation rebuilds the prompt
   * from the transcript.
   */
  promptSections?: Partial<Record<ContextPromptSectionId, string>>;
  /** Tools held back behind tool search: reported in the breakdown, never priced. */
  deferredTools?: readonly AgentTool[];
  /**
   * Applied to the messages of every request before they are fitted to the
   * window (the chat state's `chatStateRequestMessages`). Must not change the
   * messages it is given.
   */
  prepareMessages?: (messages: readonly AgentMessage[]) => AgentMessage[];
  /**
   * Rolling inline-media budget limits for outbound requests, or a resolver
   * returning the latest learned limits for the active session and route.
   */
  mediaLimits?: ScreenshotTrimLimits | (() => ScreenshotTrimLimits);
}

/** Breakdown categories recorded as prompt text where the prompt is assembled. */
export type ContextPromptSectionId = Exclude<
  ContextCategoryId,
  "system-prompt" | "builtin-tools" | "mcp-tools" | "project-instructions" | "mcp-instructions"
>;

/** Whether Pi sends this model's later system messages in place. */
export function modelRetainsSystemUpdates(model: { compat?: unknown }): boolean {
  const compat = model.compat as { supportsMidConvoSystemMessages?: boolean } | undefined;
  return compat?.supportsMidConvoSystemMessages === true;
}

export interface GenerationContextCompaction {
  messages: AgentMessage[];
  compacted: boolean;
  estimatedTokensBefore: number;
  estimatedTokensAfter: number;
  inputBudgetTokens: number;
  truncatedToolResults: number;
  compactedToolResults: number;
  reducedAssistantPayloads: number;
  removedHistoryMessages: number;
  removedCurrentTurnMessages: number;
  usedContextFallback: boolean;
  emergencyProjection: GenerationEmergencyProjection;
}

export type GenerationEmergencyProjection =
  | { kind: "none" }
  | {
      kind: "history_removed";
      removedHistoryMessages: number;
      requiresDurableCheckpoint: true;
    }
  | {
      kind: "active_payload_reduced";
      truncatedToolResults: number;
      compactedToolResults: number;
      reducedAssistantPayloads?: number;
      requiresDurableCheckpoint: false;
    }
  | {
      kind: "active_payload_replaced";
      category: "active_context_too_large";
      requiresDurableCheckpoint: false;
    };

type CompactionListener = (result: GenerationContextCompaction) => void;

function safeJsonLength(value: unknown): number {
  try {
    return (JSON.stringify(value) ?? "").length;
  } catch {
    return 0;
  }
}

type EstimatedTool = GenerationContextOptions["tools"][number];

interface ToolCharsEntry {
  name: string;
  label: string;
  description: string;
  parameters: unknown;
  chars: number;
}

/**
 * Serialized tool sizes, reused while a tool's fields are unchanged. Tool sets
 * are rebuilt rarely but estimated on every turn and draft refresh.
 */
const toolCharsCache = new WeakMap<EstimatedTool, ToolCharsEntry>();

function toolChars(tool: EstimatedTool): number {
  const cached = toolCharsCache.get(tool);
  if (
    cached &&
    cached.name === tool.name &&
    cached.label === tool.label &&
    cached.description === tool.description &&
    cached.parameters === tool.parameters
  ) {
    return cached.chars;
  }
  const serialized = safeJsonLength({
    name: tool.name,
    label: tool.label,
    description: tool.description,
    parameters: tool.parameters,
  });
  const chars =
    serialized ||
    tool.name.length +
      tool.label.length +
      tool.description.length +
      safeJsonLength(tool.parameters) +
      64;
  toolCharsCache.set(tool, {
    name: tool.name,
    label: tool.label,
    description: tool.description,
    parameters: tool.parameters,
    chars,
  });
  return chars;
}

export function estimateStaticContextTokens(options: GenerationContextOptions): number {
  let chars = options.systemPrompt.length;
  for (const tool of options.tools) chars += toolChars(tool);
  return Math.ceil(chars / 4);
}

const PROMPT_SECTION_IDS: readonly ContextPromptSectionId[] = [
  "skills",
  "memory",
  "bot-instructions",
];

function isMcpTool(tool: EstimatedTool): boolean {
  return (
    (tool as PiRuntimeTool).codemode === true && Boolean((tool as PiDiscoverableTool).discovery)
  );
}

/**
 * Convert per-category character counts to tokens that sum to exactly
 * `ceil(total / 4)`: every category gets its floor, and the few leftover tokens
 * go to the categories with the largest fractional remainders (ties favour the
 * earlier category, so the system prompt first).
 */
function apportionTokens<T extends string>(
  chars: readonly (readonly [T, number])[],
): Map<T, number> {
  const total = chars.reduce((sum, [, value]) => sum + value, 0);
  const tokens = new Map<T, number>();
  let leftover = Math.ceil(total / 4);
  for (const [id, value] of chars) {
    const whole = Math.floor(value / 4);
    tokens.set(id, whole);
    leftover -= whole;
  }
  const byRemainder = chars
    .map(([id, value], index) => ({ id, remainder: value % 4, index }))
    .filter(({ remainder }) => remainder > 0)
    .sort((left, right) => right.remainder - left.remainder || left.index - right.index);
  for (const { id } of byRemainder.slice(0, leftover)) tokens.set(id, (tokens.get(id) ?? 0) + 1);
  return tokens;
}

/**
 * Where `estimateStaticContextTokens` comes from. The static categories use the
 * same chars/4 rule and tool sizes, so their tokens sum exactly to it. The
 * system prompt is what the recorded sections leave of the prompt; a section
 * recorded longer than the prompt finally sent is scaled down to fit.
 */
export function estimateContextBreakdown(options: GenerationContextOptions): ContextBreakdownV1 {
  let builtinChars = 0;
  let mcpChars = 0;
  const declared = new Set<string>();
  for (const tool of options.tools) {
    declared.add(tool.name);
    if (isMcpTool(tool)) mcpChars += toolChars(tool);
    else builtinChars += toolChars(tool);
  }
  const promptChars = options.systemPrompt.length;
  const withoutProject = withoutAgentsInstructions(options.systemPrompt);
  const projectChars = promptChars - withoutProject.length;
  const mcpInstructionChars =
    withoutProject.length - withoutMcpServersSection(withoutProject).length;
  const recorded = PROMPT_SECTION_IDS.map(
    (id) => [id, options.promptSections?.[id]?.length ?? 0] as const,
  );
  const recordedChars = recorded.reduce((sum, [, value]) => sum + value, 0);
  const available = promptChars - projectChars - mcpInstructionChars;
  const scale = recordedChars > available ? available / recordedChars : 1;
  const sections = recorded.map(([id, value]) => [id, Math.floor(value * scale)] as const);
  const sectionChars = sections.reduce((sum, [, value]) => sum + value, 0);
  const tokens = apportionTokens<ContextCategoryId>([
    ["system-prompt", available - sectionChars],
    ["builtin-tools", builtinChars],
    ["mcp-tools", mcpChars],
    ...sections,
    ["mcp-instructions", mcpInstructionChars],
    ["project-instructions", projectChars],
  ]);
  const categories = [...tokens]
    .filter(([, value]) => value > 0)
    .map(([id, value]) => ({ id, tokens: value }));

  const servers = new Map<string, { name: string; count: number; chars: number }>();
  for (const tool of options.deferredTools ?? []) {
    if (declared.has(tool.name)) continue;
    const discovery = (tool as PiDiscoverableTool).discovery;
    const key = discovery?.namespace ?? "";
    const server = servers.get(key) ?? {
      name: discovery?.label || "MCP service",
      count: 0,
      chars: 0,
    };
    server.count += 1;
    server.chars += toolChars(tool);
    servers.set(key, server);
  }
  const deferredServers: DeferredContextServer[] = [...servers.values()]
    .map(({ name, count, chars }) => ({ name, count, tokens: Math.ceil(chars / 4) }))
    .sort((left, right) => right.tokens - left.tokens);
  const deferred = deferredServers.length
    ? [
        {
          id: "mcp-tools" as const,
          tokens: deferredServers.reduce((sum, server) => sum + server.tokens, 0),
          count: deferredServers.reduce((sum, server) => sum + server.count, 0),
          servers: deferredServers,
        },
      ]
    : [];
  return { categories, deferred };
}

function messageTokens(
  messages: AgentMessage[],
  tokenCost: (message: AgentMessage) => number = estimateTokens,
): number {
  return messages.reduce(
    (total, message) => total + (message.role === "system" ? 0 : tokenCost(message)),
    0,
  );
}

/**
 * Static context prices the replayed system prompt once. A model that keeps
 * later system messages receives each one in place instead, including
 * superseded section revisions (e.g. an older AGENTS.md) and Pi's update
 * framing. Price what that transcript sends beyond the replayed prompt.
 */
function retainedSystemUpdateTokens(messages: readonly AgentMessage[]): number {
  const system = messages.filter((message): message is SystemMessage => message.role === "system");
  if (system.length === 0) return 0;
  const leading = messages[0]?.role === "system" ? (messages[0] as SystemMessage) : undefined;
  let sentChars = 0;
  for (const message of system) {
    if (message !== leading) sentChars += renderSystemMessageUpdate(message).length;
  }
  const replayedChars =
    getCurrentSystemPrompt(system).length - (leading ? getSystemMessageText(leading).length : 0);
  return Math.max(0, Math.ceil((sentChars - replayedChars) / 4));
}

/**
 * Provider usage covers everything up to its anchor. For a model that keeps
 * later system messages, each one after the anchor is sent in full, so an
 * anchored tail must price it (Pi's own estimate and messageTokens price
 * system messages at zero).
 */
export function retainedTailSystemTokens(
  messages: readonly AgentMessage[],
  options: Pick<GenerationContextOptions, "retainsSystemUpdates">,
): number {
  if (!options.retainsSystemUpdates) return 0;
  let tokens = 0;
  for (const message of messages) {
    if (message.role === "system") {
      tokens += Math.ceil(renderSystemMessageUpdate(message as SystemMessage).length / 4);
    }
  }
  return tokens;
}

/**
 * Characters of the replayed prompt that come from system messages after
 * `anchorIndex`: their appended content, plus the sections they last set that
 * are still active. Pi replays content by appending and sections by replacing.
 */
function postAnchorPromptChars(messages: readonly AgentMessage[], anchorIndex: number): number {
  let chars = 0;
  const activeSections = new Map<string, { index: number; chars: number }>();
  messages.forEach((message, index) => {
    if (message.role !== "system") return;
    const system = message as SystemMessage;
    if (index > anchorIndex) {
      chars += getSystemMessageText({ ...system, sections: undefined }).length;
    }
    for (const [name, value] of Object.entries(system.sections ?? {})) {
      if (value === null) activeSections.delete(name);
      else activeSections.set(name, { index, chars: value.length });
    }
  });
  for (const section of activeSections.values()) {
    if (section.index > anchorIndex) chars += section.chars;
  }
  return chars;
}

/**
 * The post-anchor surcharge for a total that also adds `staticTokens`. The
 * static prompt already prices the replayed prompt, including content and
 * still-active sections set after the anchor, so only the rest of what the
 * retained updates send (superseded or removed revisions and Pi's update
 * framing) is added here.
 */
function retainedTailSystemTokensBeyondPrompt(
  messages: readonly AgentMessage[],
  anchorIndex: number,
  options: GenerationContextOptions,
): number {
  if (!options.retainsSystemUpdates) return 0;
  let sentChars = 0;
  for (const message of messages.slice(anchorIndex + 1)) {
    if (message.role === "system") {
      sentChars += renderSystemMessageUpdate(message as SystemMessage).length;
    }
  }
  return Math.max(0, Math.ceil((sentChars - postAnchorPromptChars(messages, anchorIndex)) / 4));
}

/**
 * Message tokens after a provider usage anchor, for a total that adds them to
 * both the anchor's usage and `staticTokens`.
 */
function staticAnchoredTailTokens(
  messages: AgentMessage[],
  anchorIndex: number,
  options: GenerationContextOptions,
  tokenCost: (message: AgentMessage) => number = estimateTokens,
): number {
  return (
    messageTokens(messages.slice(anchorIndex + 1), tokenCost) +
    retainedTailSystemTokensBeyondPrompt(messages, anchorIndex, options)
  );
}

/** Message tokens for a whole outbound transcript under the model's system-message handling. */
function transcriptMessageTokens(
  messages: AgentMessage[],
  options: GenerationContextOptions,
  tokenCost: (message: AgentMessage) => number = estimateTokens,
): number {
  return (
    messageTokens(messages, tokenCost) +
    (options.retainsSystemUpdates ? retainedSystemUpdateTokens(messages) : 0)
  );
}

function isToolResult(message: AgentMessage): message is ToolResultMessage {
  return message.role === "toolResult";
}

const OMITTED_IMAGE_TEXT =
  "[Image content retained in Aiden's private journal but omitted from this text-only model request.]";

/** Project model-neutral journal history onto one model's input modalities. */
export function projectMessagesForModel(
  messages: readonly AgentMessage[],
  supportsImages: boolean,
  supportsPdf = false,
): AgentMessage[] {
  if (supportsImages && supportsPdf) return messages as AgentMessage[];
  let changed = false;
  const projected = messages.map((message) => {
    if (
      (message.role !== "user" && message.role !== "toolResult") ||
      typeof message.content === "string" ||
      !message.content.some((part) => {
        if (part.type !== "image") return false;
        const isPdf = part.mimeType === "application/pdf";
        return isPdf ? !supportsPdf : !supportsImages;
      })
    ) {
      return message;
    }
    changed = true;
    const content: typeof message.content = [];
    let omittedImage = false;
    for (const part of message.content) {
      if (part.type !== "image") {
        content.push(part);
        continue;
      }
      if (part.mimeType === "application/pdf") {
        if (supportsPdf) {
          content.push(part);
        } else {
          const filename = lookupPdfFilename(part.data) ?? "document.pdf";
          content.push({
            type: "text" as const,
            text: extractPdfTextFromBase64ForPrompt(part.data, filename),
          });
        }
        continue;
      }
      if (supportsImages) {
        content.push(part);
      } else {
        omittedImage = true;
      }
    }
    if (omittedImage) {
      content.push({ type: "text" as const, text: OMITTED_IMAGE_TEXT });
    }
    return { ...message, content } as AgentMessage;
  });
  return changed ? projected : (messages as AgentMessage[]);
}

/**
 * The request's inline images across user attachments and tool results,
 * trimmed in batches (`screenshot-trimming.ts`). This projection never edits
 * the journal.
 */
export function trimRequestScreenshots(
  messages: AgentMessage[],
  limits?: ScreenshotTrimLimits,
): AgentMessage[] {
  return trimScreenshots(messages, SCREENSHOT_TOOL_NOTES, limits) as AgentMessage[];
}

function resolveMediaLimits(
  mediaLimits: GenerationContextOptions["mediaLimits"],
): ScreenshotTrimLimits | undefined {
  return typeof mediaLimits === "function" ? mediaLimits() : mediaLimits;
}

function projectRequestMessages(
  messages: readonly AgentMessage[],
  supportsImages: boolean,
  supportsPdf = false,
  mediaLimits?: GenerationContextOptions["mediaLimits"],
): AgentMessage[] {
  return trimRequestScreenshots(
    projectMessagesForModel(messages, supportsImages, supportsPdf),
    resolveMediaLimits(mediaLimits),
  );
}

const TOOL_OUTPUT_RECOVERY_NOTICE =
  "\\[Output truncated: ([0-9]{1,10}) of ([0-9]{1,10}) characters omitted from the middle; read the full text with read_tool_output handle=[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}; offsets are UTF-16 characters\\. Retained [0-9]{1,10} of ([0-9]{1,10}) characters, for up to 7 days subject to storage limits\\.\\]";
const TOOL_OUTPUT_RECOVERY_SUFFIX = new RegExp(`(?:^|\\n)(${TOOL_OUTPUT_RECOVERY_NOTICE})$`, "u");
const TOOL_OUTPUT_RECOVERY_MIDDLE = new RegExp(`\\n(${TOOL_OUTPUT_RECOVERY_NOTICE})\\n`, "gu");

/**
 * Retain only the bounded notice emitted by boundedToolOutput: either in place,
 * where the part's length must match the omission it reports, or as the
 * complete suffix that truncateToolResult moves to the end. The reference
 * remains untrusted tool data: only read_tool_output's chat/scope checks grant
 * access. Do not preserve surrounding output as instructions.
 */
function toolOutputRecoveryMarker(message: ToolResultMessage): string {
  for (let index = message.content.length - 1; index >= 0; index -= 1) {
    const part = message.content[index];
    if (part.type !== "text") continue;
    const suffix = TOOL_OUTPUT_RECOVERY_SUFFIX.exec(part.text.slice(-400));
    if (suffix) return `\n${suffix[1]}`;
    for (const match of part.text.matchAll(TOOL_OUTPUT_RECOVERY_MIDDLE)) {
      const [whole, notice, omitted, total, retainedOf] = match;
      if (total !== retainedOf) continue;
      if (part.text.length === Number(total) - Number(omitted) + whole.length) return `\n${notice}`;
    }
  }
  return "";
}

function compactedToolResult(message: ToolResultMessage): ToolResultMessage {
  const recovery = toolOutputRecoveryMarker(message);
  const outcome = message.isError ? "error payload" : "result payload";
  return {
    ...message,
    content: [
      {
        type: "text",
        text: `[Earlier ${message.toolName} ${outcome} omitted to stay within the model context window. This tool call already completed; do not repeat it solely because its payload was omitted.]${recovery}`,
      },
    ],
  };
}

function contextFallback(messages: AgentMessage[]): UserMessage {
  const timestamp = messages.reduce(
    (latest, message) =>
      "timestamp" in message && Number.isFinite(message.timestamp)
        ? Math.max(latest, message.timestamp)
        : latest,
    0,
  );
  return {
    role: "user",
    content: CONTEXT_FALLBACK_TEXT,
    timestamp: timestamp || Date.now(),
  };
}

function truncateText(text: string, maxChars: number): string {
  if (text.length <= maxChars) return text;
  const omitted = text.length - maxChars;
  const marker = `\n\n[... ${omitted.toLocaleString("en-US")} characters compacted ...]\n\n`;
  const available = Math.max(0, maxChars - marker.length);
  const head = Math.ceil(available / 2);
  const tail = Math.floor(available / 2);
  return `${text.slice(0, head)}${marker}${tail ? text.slice(-tail) : ""}`;
}

function truncateToolResult(message: ToolResultMessage): {
  message: ToolResultMessage;
  truncated: boolean;
} {
  const text = message.content
    .filter((part) => part.type === "text")
    .map((part) => part.text)
    .join("\n\n");
  if (text.length <= TOOL_RESULT_TEXT_LIMIT_CHARS) {
    return { message, truncated: false };
  }
  const images = message.content.filter((part) => part.type === "image");
  const recovery = toolOutputRecoveryMarker(message);
  let truncatedText = truncateText(text, TOOL_RESULT_TEXT_LIMIT_CHARS);
  if (recovery && !text.endsWith(recovery)) {
    // Text-only image projection can append a notice after the preview part.
    // Preserve that notice and move the one bounded recovery suffix to the end,
    // rather than losing it when text parts are joined and later elided.
    const marker = recovery.slice(1);
    const markerIndex = text.lastIndexOf(marker);
    const start = markerIndex > 0 && text[markerIndex - 1] === "\n" ? markerIndex - 1 : markerIndex;
    const withoutMarker = text.slice(0, start) + text.slice(markerIndex + marker.length);
    truncatedText =
      truncateText(withoutMarker, TOOL_RESULT_TEXT_LIMIT_CHARS - recovery.length) + recovery;
  }
  return {
    message: {
      ...message,
      content: [
        {
          type: "text",
          text: truncatedText,
        },
        ...images,
      ],
    },
    truncated: true,
  };
}

function lastUserIndex(messages: AgentMessage[]): number {
  for (let index = messages.length - 1; index >= 0; index -= 1) {
    if (messages[index]?.role === "user") return index;
  }
  return -1;
}

function lastSummaryIndex(messages: AgentMessage[]): number {
  for (let index = messages.length - 1; index >= 0; index -= 1) {
    const role = messages[index]?.role;
    if (role === "compactionSummary" || role === "branchSummary") return index;
  }
  return -1;
}

/**
 * Start boundary for active-turn tool/batch reduction. Anchors on the latest
 * user prompt or summary checkpoint (whichever comes last) so active-turn
 * reduction never splices across a `compactionSummary`, falling back to any
 * leading `system` prefix when neither is present.
 */
function activeTurnBoundaryIndex(messages: AgentMessage[]): number {
  const anchor = Math.max(lastUserIndex(messages), lastSummaryIndex(messages));
  if (anchor >= 0) return anchor;
  let boundary = -1;
  for (let index = 0; index < messages.length; index += 1) {
    if (messages[index]?.role === "system") {
      boundary = index;
      continue;
    }
    break;
  }
  return boundary;
}

/**
 * A retained assistant message from before a compaction checkpoint still holds
 * pre-compaction provider usage, which no longer measures the compacted request.
 */
function hasCompactionAtOrAfterAnchor(
  messages: readonly AgentMessage[],
  anchorIndex: number,
): boolean {
  const anchor = messages[anchorIndex];
  const anchorTimestamp =
    anchor && "timestamp" in anchor && Number.isFinite(anchor.timestamp)
      ? anchor.timestamp
      : undefined;
  for (let index = 0; index < messages.length; index += 1) {
    const message = messages[index];
    if (message?.role !== "compactionSummary") continue;
    if (index > anchorIndex) return true;
    if (index < anchorIndex) {
      const summaryTimestamp =
        "timestamp" in message && Number.isFinite(message.timestamp)
          ? message.timestamp
          : undefined;
      if (
        anchorTimestamp === undefined ||
        summaryTimestamp === undefined ||
        summaryTimestamp >= anchorTimestamp
      ) {
        return true;
      }
    }
  }
  return false;
}

function isSignedThinkingPart(part: AssistantMessage["content"][number]): boolean {
  if (part.type !== "thinking") return false;
  const signature = part.thinkingSignature?.trim();
  return Boolean(signature && !PLAIN_TEXT_THINKING_SIGNATURES.has(signature));
}

function stripThinkingFromAssistant(
  message: AssistantMessage,
  includeSigned: boolean,
  tokenCost: (message: AgentMessage) => number = estimateTokens,
): { message: AssistantMessage; stripped: boolean } {
  let stripped = false;
  let droppedLargeSignature = false;
  const kept = message.content.filter((part) => {
    if (part.type !== "thinking") return true;
    if (!includeSigned && isSignedThinkingPart(part)) return true;
    stripped = true;
    if ((part.thinkingSignature?.length ?? 0) >= LARGE_THINKING_SIGNATURE_CHARS) {
      droppedLargeSignature = true;
    }
    return false;
  });
  if (!stripped) return { message, stripped: false };
  const hasRemainingPart = kept.some(
    (part) =>
      part.type === "toolCall" ||
      part.type === "thinking" ||
      (part.type === "text" && part.text.trim().length > 0),
  );
  const content: AssistantMessage["content"] = hasRemainingPart
    ? kept
    : [{ type: "text", text: OMITTED_THINKING_TEXT }];
  const next: AssistantMessage = { ...message, content };
  if (!droppedLargeSignature && tokenCost(next) >= tokenCost(message)) {
    return { message, stripped: false };
  }
  return {
    message: next,
    stripped: true,
  };
}

function compactContainerMarker(value: object, deep = false): string {
  const serializedChars = safeJsonLength(value);
  const prefix = deep ? "deeply nested " : "";
  const label = Array.isArray(value)
    ? `array of ${value.length.toLocaleString("en-US")} items`
    : `object with ${Object.keys(value).length.toLocaleString("en-US")} keys`;
  return serializedChars > 0
    ? `[... ${prefix}${label} (${serializedChars.toLocaleString("en-US")} chars) compacted ...]`
    : `[... ${prefix}${label} compacted ...]`;
}

function compactLargeToolArgValue(
  value: unknown,
  limitChars: number,
  depth = 0,
  ancestors: WeakSet<object> = new WeakSet(),
  memo: WeakMap<object, { value: unknown; compacted: boolean }> = new WeakMap(),
): { value: unknown; compacted: boolean } {
  if (typeof value === "string") {
    if (depth === 0 || value.length <= limitChars) return { value, compacted: false };
    return { value: truncateText(value, limitChars), compacted: true };
  }
  if (!value || typeof value !== "object") {
    return { value, compacted: false };
  }
  if (depth > MAX_TOOL_ARG_DEPTH) {
    const serializedChars = safeJsonLength(value);
    if (serializedChars > 0 && serializedChars <= 128) {
      return { value, compacted: false };
    }
    return { value: compactContainerMarker(value, true), compacted: true };
  }
  if (ancestors.has(value)) {
    return { value: "[... cyclic argument compacted ...]", compacted: true };
  }
  const cached = memo.get(value);
  if (cached) return cached;

  ancestors.add(value);
  let result: { value: unknown; compacted: boolean };
  try {
    if (Array.isArray(value)) {
      let compacted = false;
      const next = value.map((item) => {
        const reduced = compactLargeToolArgValue(item, limitChars, depth + 1, ancestors, memo);
        if (reduced.compacted) compacted = true;
        return reduced.value;
      });
      result = compacted ? { value: next, compacted: true } : { value, compacted: false };
    } else {
      let compacted = false;
      const entries = Object.entries(value as Record<string, unknown>).map(([key, item]) => {
        const reduced = compactLargeToolArgValue(item, limitChars, depth + 1, ancestors, memo);
        if (reduced.compacted) compacted = true;
        return [key, reduced.value] as const;
      });
      result = compacted
        ? { value: Object.fromEntries(entries), compacted: true }
        : { value, compacted: false };
    }
  } finally {
    ancestors.delete(value);
  }
  memo.set(value, result);
  return result;
}

function isShortScalarArg(value: unknown): boolean {
  return (
    value === null ||
    value === undefined ||
    typeof value === "boolean" ||
    typeof value === "number" ||
    (typeof value === "string" && value.length <= TOOL_CALL_ARG_COMPACT_STRING_CHARS)
  );
}

function compactToolCallArguments(
  args: unknown,
  limitChars = TOOL_CALL_ARG_TEXT_LIMIT_CHARS,
  totalLimitChars = TOOL_CALL_ARG_TOTAL_LIMIT_CHARS,
): { value: unknown; compacted: boolean } {
  const leafReduced = compactLargeToolArgValue(args, limitChars);
  const value = leafReduced.value;
  let compacted = leafReduced.compacted;

  if (!value || typeof value !== "object") {
    return { value, compacted };
  }
  const serializedChars = safeJsonLength(value);
  if (serializedChars <= totalLimitChars) {
    return { value, compacted };
  }

  if (Array.isArray(value)) {
    return {
      value: [compactContainerMarker(value)],
      compacted: true,
    };
  }

  const record = { ...(value as Record<string, unknown>) };
  const keys = Object.keys(record);
  const measured = keys
    .map((key) => ({
      key,
      size: safeJsonLength(record[key]) + key.length + 4,
    }))
    .sort((left, right) => right.size - left.size);

  let remainingChars = serializedChars;
  for (const { key, size } of measured) {
    if (remainingChars <= totalLimitChars) break;
    const item = record[key];
    if (isShortScalarArg(item)) continue;
    let replacement: unknown;
    if (typeof item === "string") {
      if (item.length <= TOOL_CALL_ARG_COMPACT_STRING_CHARS + 64) continue;
      replacement = truncateText(item, TOOL_CALL_ARG_COMPACT_STRING_CHARS);
    } else if (item && typeof item === "object") {
      replacement = compactContainerMarker(item);
    } else {
      continue;
    }
    const replacementSize = safeJsonLength(replacement) + key.length + 4;
    if (replacementSize < size) {
      record[key] = replacement;
      compacted = true;
      remainingChars -= size - replacementSize;
    }
  }

  const afterPhaseOneChars = safeJsonLength(record);
  if (afterPhaseOneChars <= totalLimitChars) {
    return { value: record, compacted };
  }

  const orderedKeys = [
    ...keys.filter((key) => PRIORITY_TOOL_ARG_KEYS.has(key)),
    ...keys.filter((key) => !PRIORITY_TOOL_ARG_KEYS.has(key)),
  ];
  const kept: Record<string, unknown> = {};
  const reserveForSummary = 160;
  let usedChars = 2;
  let omittedKeys = 0;
  for (const key of orderedKeys) {
    const item = record[key];
    const entryChars = safeJsonLength(item) + key.length + 5;
    if (usedChars + entryChars + reserveForSummary <= totalLimitChars) {
      kept[key] = item;
      usedChars += entryChars;
    } else {
      omittedKeys += 1;
    }
  }
  if (omittedKeys > 0) {
    kept._compactedArgs = `[... ${omittedKeys.toLocaleString("en-US")} additional argument keys compacted ...]`;
    return { value: kept, compacted: true };
  }
  return { value: record, compacted };
}

function compactCompletedToolCallsInAssistant(
  message: AssistantMessage,
  completedToolCallIds: ReadonlySet<string>,
  limitChars = TOOL_CALL_ARG_TEXT_LIMIT_CHARS,
): { message: AssistantMessage; compacted: boolean } {
  let compacted = false;
  const content = message.content.map((part) => {
    if (part.type !== "toolCall" || !completedToolCallIds.has(part.id)) return part;
    const reduced = compactToolCallArguments(part.arguments, limitChars);
    if (!reduced.compacted) return part;
    compacted = true;
    return {
      ...part,
      arguments: reduced.value as ToolCall["arguments"],
    };
  });
  return compacted
    ? { message: { ...message, content }, compacted: true }
    : { message, compacted: false };
}

export interface NextContextUsageProjection {
  contextTokens: number;
  messageTokens: number;
  staticTokens: number;
  providerUsageTokens: number;
  addedAfterUsageAnchorTokens: number;
  usageAnchorIndex: number | null;
  compressibleHistoryMessages: number;
  shouldCompact: boolean;
  /** Whether the active projected history includes a compaction summary. */
  compacted: boolean;
}

function extraLastUserTextTokensDelta(
  projected: readonly AgentMessage[],
  extraChars: number,
): number {
  if (!(extraChars > 0) || projected.length === 0) return 0;
  const last = projected[projected.length - 1];
  if (!last || last.role !== "user") return 0;
  let baseTextChars = 0;
  if (typeof last.content === "string") {
    baseTextChars = last.content.length;
  } else {
    for (const part of last.content) {
      if (part.type === "text" && part.text) baseTextChars += part.text.length;
    }
  }
  // Image parts contribute an exact multiple of 4 chars (4,800), so ceil((chars + extra) / 4)
  // delta depends purely on text chars.
  return Math.ceil((baseTextChars + extraChars) / 4) - Math.ceil(baseTextChars / 4);
}

/**
 * Conservatively project the complete next provider request. Unlike Pi's
 * previous-assistant check, this includes the newly appended user/tool tail,
 * static prompt/tool schemas, and model-specific image projection.
 */
export function projectNextContextUsage(
  messages: readonly AgentMessage[],
  options: GenerationContextOptions,
  extraLastUserTextChars = 0,
): NextContextUsageProjection {
  const projected = projectRequestMessages(
    messages,
    options.supportsImages !== false,
    options.supportsPdf === true,
    options.mediaLimits,
  );
  const draftExtraTokens = extraLastUserTextTokensDelta(projected, extraLastUserTextChars);
  const staticTokens = estimateStaticContextTokens(options);
  const estimatedMessages = transcriptMessageTokens(projected, options) + draftExtraTokens;
  const providerEstimate = estimateContextTokens(projected);
  const candidateAnchorIndex = providerEstimate.lastUsageIndex;
  const candidateAnchor =
    candidateAnchorIndex === null ? undefined : projected[candidateAnchorIndex];
  const anchorIndex =
    candidateAnchor?.role === "assistant" &&
    candidateAnchorIndex !== null &&
    !hasCompactionAtOrAfterAnchor(projected, candidateAnchorIndex) &&
    options.providerId !== undefined &&
    options.modelId !== undefined &&
    candidateAnchor.provider === options.providerId &&
    candidateAnchor.model === options.modelId
      ? candidateAnchorIndex
      : null;
  const trailing =
    anchorIndex === null
      ? estimatedMessages
      : staticAnchoredTailTokens(projected, anchorIndex, options) + draftExtraTokens;
  // Pi's anchored estimate (usage plus trailing messages) adds no static
  // prompt, so every retained post-anchor update is priced in full.
  const providerAnchoredTokens =
    anchorIndex === null
      ? 0
      : providerEstimate.tokens +
        draftExtraTokens +
        retainedTailSystemTokens(projected.slice(anchorIndex + 1), options);
  const providerUsageTokens = anchorIndex === null ? 0 : providerEstimate.usageTokens;
  const contextTokens = Math.ceil(
    Math.max(
      staticTokens + estimatedMessages,
      providerAnchoredTokens,
      providerUsageTokens > 0 ? providerUsageTokens + staticTokens + trailing : 0,
    ),
  );
  const currentUser = lastUserIndex(projected);
  const compressibleHistoryMessages = currentUser < 0 ? projected.length : Math.max(0, currentUser);
  const compacted = projected.some((message) => message.role === "compactionSummary");
  const limits = contextLimits(options);
  return {
    contextTokens,
    messageTokens: estimatedMessages,
    staticTokens,
    providerUsageTokens,
    addedAfterUsageAnchorTokens: trailing,
    usageAnchorIndex: anchorIndex,
    compressibleHistoryMessages,
    shouldCompact: shouldCompact(contextTokens, limits.contextWindow, {
      ...DEFAULT_COMPACTION_SETTINGS,
      reserveTokens: limits.reserveTokens,
    }),
    compacted,
  };
}

/**
 * Renderer-safe view of {@link projectNextContextUsage} plus the limits the
 * compaction threshold actually uses. `percentOfUsableInput` is the headline
 * pressure: it is 100 at the exact point `shouldCompact` trips.
 */
export function projectChatContextPressure(
  messages: readonly AgentMessage[],
  options: GenerationContextOptions,
  computedAt = Date.now(),
  extraLastUserTextChars = 0,
): ChatContextPressureV1 {
  return chatContextPressureFromProjection(
    projectNextContextUsage(messages, options, extraLastUserTextChars),
    options,
    computedAt,
  );
}

/** DTO for a projection the caller already computed (e.g. the runtime harness). */
export function chatContextPressureFromProjection(
  projection: NextContextUsageProjection,
  options: GenerationContextOptions,
  computedAt = Date.now(),
): ChatContextPressureV1 {
  const limits = contextLimits(options);
  const anchored = projection.usageAnchorIndex !== null;
  const breakdown = estimateContextBreakdown(options);
  const breakdownTokens = breakdown.categories.reduce((sum, category) => sum + category.tokens, 0);
  return {
    contextTokens: projection.contextTokens,
    contextWindow: limits.contextWindow,
    inputBudgetTokens: limits.inputBudgetTokens,
    reservedTokens: limits.reserveTokens,
    percentOfWindow:
      limits.contextWindow > 0 ? (projection.contextTokens / limits.contextWindow) * 100 : 0,
    percentOfUsableInput:
      limits.inputBudgetTokens > 0
        ? (projection.contextTokens / limits.inputBudgetTokens) * 100
        : projection.contextTokens > 0
          ? 100
          : 0,
    shouldCompact: projection.shouldCompact,
    ...(projection.compacted ? { compacted: true } : {}),
    messageTokens: projection.messageTokens,
    staticTokens: projection.staticTokens,
    compressibleHistoryMessages: projection.compressibleHistoryMessages,
    source: anchored ? "provider-anchored" : "estimated",
    computedAt,
    ...(anchored ? { providerUsageTokens: projection.providerUsageTokens } : {}),
    ...(anchored ? { addedAfterUsageAnchorTokens: projection.addedAfterUsageAnchorTokens } : {}),
    // Options that changed after the projection describe a different request.
    ...(breakdownTokens === projection.staticTokens ? { breakdown } : {}),
  };
}

/** A cache-warming request that read or wrote the cache without a transcript entry. */
export interface PromptCacheRefresh {
  provider: string;
  model: string;
  requestStartedAt: number;
}

/** The retention the chat's latest request from this provider and model asked for. */
export interface PromptCacheRetentionRecord {
  provider: string;
  model: string;
  retention: "short" | "long";
}

/**
 * The cache window left by the latest request from this provider and model
 * that read or wrote the prompt cache. A model switch starts a new cache, so
 * earlier requests from another model never count. A later warming refresh
 * of a cache the transcript already shows extends it.
 */
export function promptCacheWindow(
  model: Parameters<typeof promptCacheTtlMs>[0],
  messages: readonly AgentMessage[],
  refresh?: PromptCacheRefresh,
  retention?: PromptCacheRetentionRecord,
): PromptCacheWindowV1 | undefined {
  // Another model's retention says nothing about this model's cache.
  const kept =
    retention?.provider === model.provider && retention.model === model.id
      ? retention.retention
      : "short";
  const ttlMs = promptCacheTtlMs(model, kept);
  if (ttlMs === 0) return undefined;
  for (let index = messages.length - 1; index >= 0; index--) {
    const message = messages[index];
    if (message.role !== "assistant") continue;
    if (message.provider !== model.provider || message.model !== model.id) return undefined;
    const usage = message.usage;
    if (usage && usage.cacheRead + usage.cacheWrite > 0 && Number.isFinite(message.timestamp)) {
      const refreshed =
        refresh?.provider === model.provider &&
        refresh.model === model.id &&
        refresh.requestStartedAt > message.timestamp;
      return { ttlMs, lastRequestAt: refreshed ? refresh.requestStartedAt : message.timestamp };
    }
  }
  return undefined;
}

function removeOldHistoricalTurns(
  messages: AgentMessage[],
  preserveUserTurns: number,
  usageAnchor: AgentMessage | undefined,
  overBudget: (candidate: AgentMessage[]) => boolean,
): number {
  const userIndexes = messages
    .map((message, index) => (message.role === "user" ? index : -1))
    .filter((index) => index >= 0);
  if (userIndexes.length <= preserveUserTurns) return 0;
  const firstUser = userIndexes[0];
  // System updates have already been consolidated before this stage. Removing
  // complete oldest turns only decreases the unchanged token estimate, even
  // when it drops the usage anchor. Find the same first fitting prefix without
  // rescanning and splicing the whole transcript once per historical turn.
  const prefix = messages.slice(0, firstUser);
  let low = 1;
  let high = userIndexes.length - preserveUserTurns;
  // A repeated object reference can move indexOf(usageAnchor) to a later
  // occurrence when a prefix is removed, making the estimate nonmonotone.
  // Keep the original first-fitting scan for this uncommon in-memory shape.
  if (usageAnchor && messages.indexOf(usageAnchor) !== messages.lastIndexOf(usageAnchor)) {
    while (low < high && overBudget([...prefix, ...messages.slice(userIndexes[low])])) low += 1;
  } else {
    while (low < high) {
      const middle = Math.floor((low + high) / 2);
      const candidate = [...prefix, ...messages.slice(userIndexes[middle])];
      if (overBudget(candidate)) low = middle + 1;
      else high = middle;
    }
  }
  const removed = userIndexes[low] - firstUser;
  messages.splice(firstUser, removed);
  return removed;
}

function replaceToolResult(messages: AgentMessage[], index: number): boolean {
  const message = messages[index];
  if (!message || !isToolResult(message)) return false;
  messages[index] = compactedToolResult(message);
  return true;
}

function currentTurnToolResultIndexes(messages: AgentMessage[]): number[] {
  const start = activeTurnBoundaryIndex(messages) + 1;
  const indexes: number[] = [];
  for (let index = start; index < messages.length; index += 1) {
    if (isToolResult(messages[index])) indexes.push(index);
  }
  return indexes;
}

function protectedRecentToolResults(
  messages: AgentMessage[],
  indexes: number[],
  budgetTokens: number,
  tokenCost: (message: AgentMessage) => number = estimateTokens,
): Set<number> {
  const protectedIndexes = new Set<number>();
  let tokens = 0;
  for (let position = indexes.length - 1; position >= 0; position -= 1) {
    const index = indexes[position];
    if (index === undefined) continue;
    const message = messages[index];
    if (!message || !isToolResult(message)) continue;
    const nextTokens = tokens + tokenCost(message);
    if (protectedIndexes.size < MIN_RECENT_TOOL_RESULTS || nextTokens <= budgetTokens) {
      protectedIndexes.add(index);
      tokens = nextTokens;
      continue;
    }
    break;
  }
  return protectedIndexes;
}

function removeOldestCurrentTurnBatches(
  messages: AgentMessage[],
  usageAnchor: AgentMessage | undefined,
  overBudget: (candidate: AgentMessage[]) => boolean,
): number {
  const boundary = activeTurnBoundaryIndex(messages);
  const assistantIndexes: number[] = [];
  for (let index = boundary + 1; index < messages.length; index += 1) {
    if (messages[index]?.role === "assistant") assistantIndexes.push(index);
  }
  if (assistantIndexes.length <= 1) return 0;
  const start = assistantIndexes[0];
  const prefix = messages.slice(0, start);
  let low = 1;
  let high = assistantIndexes.length - 1;
  if (usageAnchor && messages.indexOf(usageAnchor) !== messages.lastIndexOf(usageAnchor)) {
    while (low < high && overBudget([...prefix, ...messages.slice(assistantIndexes[low])]))
      low += 1;
  } else {
    while (low < high) {
      const middle = Math.floor((low + high) / 2);
      if (overBudget([...prefix, ...messages.slice(assistantIndexes[middle])])) low = middle + 1;
      else high = middle;
    }
  }
  const removed = assistantIndexes[low] - start;
  messages.splice(start, removed);
  return removed;
}

interface ActiveMessageCosts {
  total: number;
  prefix: number;
  anchorIndex: number;
}

/** Only after system consolidation: retained system-update surcharges are zero. */
function activeMessageCosts(
  messages: AgentMessage[],
  anchor: AgentMessage | undefined,
  tokenCost: (message: AgentMessage) => number = estimateTokens,
): ActiveMessageCosts | undefined {
  const anchorIndex = anchor ? messages.indexOf(anchor) : -1;
  let total = 0;
  let prefix = 0;
  for (let index = 0; index < messages.length; index += 1) {
    const message = messages[index];
    if (message.role === "system") {
      if (index !== 0) return undefined;
      continue;
    }
    const tokens = tokenCost(message);
    total += tokens;
    if (index <= anchorIndex) prefix += tokens;
  }
  return { total, prefix, anchorIndex };
}

interface GenerationContextLimits {
  contextWindow: number;
  reserveTokens: number;
  staticTokens: number;
  inputBudgetTokens: number;
}

function contextLimits(options: GenerationContextOptions): GenerationContextLimits {
  const contextWindow =
    Number.isFinite(options.contextWindow) && options.contextWindow > 0
      ? Math.max(1, Math.floor(options.contextWindow))
      : 1;
  const responseReserve = Math.min(
    DEFAULT_COMPACTION_SETTINGS.reserveTokens,
    Math.max(MIN_RESERVE_TOKENS, Math.floor(contextWindow * RESPONSE_RESERVE_RATIO)),
  );
  const safetyReserve = Math.max(
    MIN_RESERVE_TOKENS,
    Math.floor(contextWindow * SAFETY_RESERVE_RATIO),
  );
  const reserveTokens = Math.min(
    contextWindow - 1,
    Math.max(responseReserve + safetyReserve, options.compactionReserveTokens ?? 0),
  );
  return {
    contextWindow,
    reserveTokens,
    staticTokens: estimateStaticContextTokens(options),
    inputBudgetTokens: Math.max(0, contextWindow - reserveTokens),
  };
}

/**
 * A transform can remove messages, but it cannot change Pi's separately-owned
 * system prompt or tool schemas. Fail before provider I/O when even Aiden's
 * bounded recovery notice cannot fit beside that static context.
 */
export function assertGenerationContextCapacity(options: GenerationContextOptions): void {
  if (!Number.isFinite(options.contextWindow) || options.contextWindow <= 0) {
    throw new Error("The selected model does not report a usable context window.");
  }
  const limits = contextLimits(options);
  const fallbackTokens = estimateTokens(contextFallback([]));
  if (limits.staticTokens + fallbackTokens > limits.inputBudgetTokens) {
    throw new Error(
      `The selected model's ${limits.contextWindow.toLocaleString("en-US")}-token context window is too small for Aiden's active system prompt and tools. Choose a larger-context model or disable integrations that add tools.`,
    );
  }
}

/** Revalidate changed instructions/tools against the same captured model budget. */
export function updateGenerationContextOptions(
  options: GenerationContextOptions,
  context: { messages: AgentMessage[]; tools?: readonly AgentTool[] },
): void {
  const next = {
    ...options,
    systemPrompt: getCurrentSystemPrompt(context.messages),
    tools: context.tools ?? [],
  };
  assertGenerationContextCapacity(next);
  options.systemPrompt = next.systemPrompt;
  options.tools = next.tools;
}

export function compactGenerationContext(
  messages: AgentMessage[],
  options: GenerationContextOptions,
): GenerationContextCompaction {
  const retained = projectRequestMessages(
    messages,
    options.supportsImages !== false,
    options.supportsPdf === true,
    options.mediaLimits,
  );
  const tokenCache = new WeakMap<AgentMessage, number>();
  const tokenCost = (message: AgentMessage): number => {
    let cached = tokenCache.get(message);
    if (cached === undefined) {
      cached = estimateTokens(message);
      tokenCache.set(message, cached);
    }
    return cached;
  };
  const { contextWindow, reserveTokens, staticTokens, inputBudgetTokens } = contextLimits(options);
  const estimatedMessageTokensBefore = transcriptMessageTokens(retained, options, tokenCost);
  const providerEstimate = estimateContextTokens(retained);
  const candidateUsageAnchor =
    providerEstimate.lastUsageIndex === null
      ? undefined
      : retained[providerEstimate.lastUsageIndex];
  const usageAnchorIsCurrent =
    candidateUsageAnchor?.role === "assistant" &&
    providerEstimate.lastUsageIndex !== null &&
    !hasCompactionAtOrAfterAnchor(retained, providerEstimate.lastUsageIndex) &&
    options.providerId !== undefined &&
    options.modelId !== undefined &&
    candidateUsageAnchor.provider === options.providerId &&
    candidateUsageAnchor.model === options.modelId;
  const providerAwareTokens =
    usageAnchorIsCurrent && providerEstimate.lastUsageIndex !== null
      ? providerEstimate.tokens +
        retainedTailSystemTokens(retained.slice(providerEstimate.lastUsageIndex + 1), options)
      : 0;
  const estimatedTokensBefore = Math.max(
    providerAwareTokens,
    estimatedMessageTokensBefore + staticTokens,
  );
  let currentUsageAnchor: AgentMessage | undefined = usageAnchorIsCurrent
    ? candidateUsageAnchor
    : undefined;
  const estimatedPrefixTokens =
    !usageAnchorIsCurrent || providerEstimate.lastUsageIndex === null
      ? 0
      : messageTokens(retained.slice(0, providerEstimate.lastUsageIndex + 1), tokenCost);
  // The anchor's usage covered the prompt as it stood then. For a retaining
  // model, content and still-active sections set after the anchor are in the
  // current static prompt but not in that usage, so they are not part of the
  // prefix measurement.
  const anchorStaticTokens =
    options.retainsSystemUpdates && providerEstimate.lastUsageIndex !== null
      ? Math.max(
          0,
          staticTokens -
            Math.ceil(postAnchorPromptChars(retained, providerEstimate.lastUsageIndex) / 4),
        )
      : staticTokens;
  const providerPrefixRatio =
    usageAnchorIsCurrent && providerEstimate.usageTokens > 0 && estimatedPrefixTokens > 0
      ? Math.max(1, (providerEstimate.usageTokens - anchorStaticTokens) / estimatedPrefixTokens)
      : 1;
  const estimatedTotalTokens = (candidate: AgentMessage[]) => {
    const estimatedMessages = transcriptMessageTokens(candidate, options, tokenCost);
    const heuristicTotal = staticTokens + estimatedMessages;
    if (!currentUsageAnchor) return Math.ceil(heuristicTotal);

    const anchorIndex = candidate.indexOf(currentUsageAnchor);
    if (anchorIndex < 0) {
      // Once the complete usage-bearing prefix is gone, Pi's provider
      // measurement no longer describes this outbound request.
      return Math.ceil(heuristicTotal);
    }
    const retainedPrefixTokens = messageTokens(candidate.slice(0, anchorIndex + 1), tokenCost);
    const trailingTokens = staticAnchoredTailTokens(candidate, anchorIndex, options, tokenCost);
    return Math.ceil(
      Math.max(
        heuristicTotal,
        staticTokens + retainedPrefixTokens * providerPrefixRatio + trailingTokens,
      ),
    );
  };
  const messageBudgetTokens = Math.max(
    0,
    Math.floor((inputBudgetTokens - staticTokens) / providerPrefixRatio),
  );
  const settings = {
    ...DEFAULT_COMPACTION_SETTINGS,
    reserveTokens,
  };

  if (!shouldCompact(estimatedTokensBefore, contextWindow, settings)) {
    return {
      messages: retained,
      compacted: false,
      estimatedTokensBefore,
      estimatedTokensAfter: estimatedTokensBefore,
      inputBudgetTokens,
      truncatedToolResults: 0,
      compactedToolResults: 0,
      reducedAssistantPayloads: 0,
      removedHistoryMessages: 0,
      removedCurrentTurnMessages: 0,
      usedContextFallback: false,
      emergencyProjection: { kind: "none" },
    };
  }

  let truncatedToolResults = 0;
  let transformed = retained.map((message) => {
    if (!isToolResult(message)) return message;
    const truncated = truncateToolResult(message);
    if (truncated.truncated) truncatedToolResults += 1;
    return truncated.message;
  });
  let activeCosts: ActiveMessageCosts | undefined;
  const overBudget = () => {
    if (!activeCosts) return estimatedTotalTokens(transformed) > inputBudgetTokens;
    const heuristic = staticTokens + activeCosts.total;
    const tokens =
      activeCosts.anchorIndex < 0
        ? heuristic
        : Math.max(
            heuristic,
            staticTokens +
              activeCosts.prefix * providerPrefixRatio +
              (activeCosts.total - activeCosts.prefix),
          );
    return Math.ceil(tokens) > inputBudgetTokens;
  };
  const replaceResult = (index: number): boolean => {
    const old = transformed[index];
    if (!old || !isToolResult(old)) return false;
    const before = activeCosts ? tokenCost(old) : 0;
    if (!replaceToolResult(transformed, index)) return false;
    if (activeCosts) {
      const delta = tokenCost(transformed[index]) - before;
      activeCosts.total += delta;
      if (index <= activeCosts.anchorIndex) activeCosts.prefix += delta;
    }
    return true;
  };
  // A refreshed AGENTS/browser/MCP section may sit between historical turns.
  // Replay the effective prompt and tool state before any history is removed.
  if (overBudget()) {
    const currentSystem = getCurrentSystemMessage(transformed);
    if (currentSystem) {
      transformed = [currentSystem, ...transformed.filter((message) => message.role !== "system")];
    }
  }
  let removedHistoryMessages = 0;
  let compactedToolResults = 0;
  let reducedAssistantPayloads = 0;
  let removedCurrentTurnMessages = 0;
  let usedContextFallback = false;
  const replaceAssistantPayload = (index: number, next: AssistantMessage): void => {
    const old = transformed[index];
    const anchorReplaced = old === currentUsageAnchor;
    if (anchorReplaced) currentUsageAnchor = next;
    transformed[index] = next;
    reducedAssistantPayloads += 1;
    if (activeCosts) {
      if (anchorReplaced && index !== activeCosts.anchorIndex) {
        activeCosts = activeMessageCosts(transformed, currentUsageAnchor, tokenCost);
      } else {
        const delta = tokenCost(next) - (old ? tokenCost(old) : 0);
        activeCosts.total += delta;
        if (index <= activeCosts.anchorIndex) activeCosts.prefix += delta;
      }
    }
  };
  const stripThinkingPass = (includeSignedInCurrentTurn: boolean) => {
    const boundary = activeTurnBoundaryIndex(transformed);
    for (let index = 0; index < transformed.length; index += 1) {
      if (!overBudget()) break;
      const message = transformed[index];
      if (!message || message.role !== "assistant") continue;
      const isPriorTurn = boundary >= 0 && index < boundary;
      const hasToolCall = message.content.some((part) => part.type === "toolCall");
      const includeSigned = isPriorTurn || (includeSignedInCurrentTurn && !hasToolCall);
      const reduced = stripThinkingFromAssistant(message, includeSigned, tokenCost);
      if (!reduced.stripped) continue;
      replaceAssistantPayload(index, reduced.message);
    }
  };
  const compactCompletedToolCallsPass = () => {
    const completedIds = new Set<string>();
    for (const message of transformed) {
      if (isToolResult(message)) completedIds.add(message.toolCallId);
    }
    if (completedIds.size === 0) return;
    for (let index = 0; index < transformed.length; index += 1) {
      if (!overBudget()) break;
      const message = transformed[index];
      if (!message || message.role !== "assistant") continue;
      const reduced = compactCompletedToolCallsInAssistant(message, completedIds);
      if (!reduced.compacted) continue;
      replaceAssistantPayload(index, reduced.message);
    }
  };

  // Match OpenCode's preference for keeping the two newest user turns.
  if (overBudget()) {
    removedHistoryMessages += removeOldHistoricalTurns(
      transformed,
      2,
      currentUsageAnchor,
      (candidate) => estimatedTotalTokens(candidate) > inputBudgetTokens,
    );
  }

  if (overBudget()) {
    activeCosts = activeMessageCosts(transformed, currentUsageAnchor, tokenCost);
    const toolIndexes = currentTurnToolResultIndexes(transformed);
    const recentBudget = Math.min(
      RECENT_TOOL_OUTPUT_BUDGET_TOKENS,
      Math.max(MIN_RESERVE_TOKENS, Math.floor(messageBudgetTokens * 0.45)),
    );
    const protectedIndexes = protectedRecentToolResults(
      transformed,
      toolIndexes,
      recentBudget,
      tokenCost,
    );

    for (const index of toolIndexes) {
      if (!overBudget()) break;
      if (protectedIndexes.has(index)) continue;
      if (replaceResult(index)) compactedToolResults += 1;
    }

    const newestProtected = [...protectedIndexes].sort((left, right) => left - right);
    let protectedCursor = 0;
    while (overBudget() && newestProtected.length - protectedCursor > MIN_RECENT_TOOL_RESULTS) {
      const index = newestProtected[protectedCursor++];
      if (index !== undefined && replaceResult(index)) {
        compactedToolResults += 1;
      }
    }
  }

  // If one older chat turn still prevents the current work from fitting, prefer
  // the active request and its evidence over rehydrated transcript history.
  if (overBudget()) {
    const currentUser = lastUserIndex(transformed);
    if (currentUser > 0) {
      let checkpointIndex = -1;
      for (let index = currentUser - 1; index >= 0; index -= 1) {
        if (transformed[index]?.role === "compactionSummary") {
          checkpointIndex = index;
          break;
        }
      }
      let systemPrefixEnd = 0;
      while (transformed[systemPrefixEnd]?.role === "system") systemPrefixEnd += 1;
      const start = Math.max(systemPrefixEnd, checkpointIndex >= 0 ? checkpointIndex + 1 : 0);
      const removed = currentUser - start;
      transformed.splice(start, removed);
      if (activeCosts) activeCosts = activeMessageCosts(transformed, currentUsageAnchor, tokenCost);
      removedHistoryMessages += removed;
    }
  }

  // Strip reasoning blocks before dropping active tool-call batches: raw
  // thinking text is redundant once tool calls or answers exist, and can
  // dominate a single turn's budget. Preserve cryptographically signed current-
  // turn thinking blocks on this pass.
  if (overBudget()) {
    stripThinkingPass(false);
  }

  // Compact oversized arguments on already-completed tool calls (such as a
  // large file write payload) before deleting earlier active-turn batches or
  // wiping recent tool results.
  if (overBudget()) {
    compactCompletedToolCallsPass();
  }

  if (overBudget()) {
    removedCurrentTurnMessages += removeOldestCurrentTurnBatches(
      transformed,
      currentUsageAnchor,
      (candidate) => estimatedTotalTokens(candidate) > inputBudgetTokens,
    );
    if (activeCosts) activeCosts = activeMessageCosts(transformed, currentUsageAnchor, tokenCost);
  }

  // This is an extreme fallback for small-context local models: keep the latest
  // tool-call protocol intact, but make even its result re-fetchable.
  if (overBudget()) {
    const toolIndexes = currentTurnToolResultIndexes(transformed);
    for (const index of toolIndexes) {
      if (!overBudget()) break;
      const message = transformed[index];
      if (
        message &&
        isToolResult(message) &&
        message.content[0]?.type === "text" &&
        !message.content[0].text.includes("payload omitted to stay within")
      ) {
        if (replaceResult(index)) compactedToolResults += 1;
      }
    }
  }

  // Before abandoning the active conversation, drop any remaining signed
  // thinking blocks on current-turn assistant messages without tool calls.
  if (overBudget()) {
    stripThinkingPass(true);
  }

  // Never knowingly pass an over-window request to the provider. When the
  // active user message, attachment set, or final tool batch cannot fit without
  // breaking protocol, replace only the outbound context with a bounded notice
  // that cannot continue the tool loop. Persisted Agent/chat state is untouched.
  if (overBudget()) {
    let systemPrefixEnd = 0;
    while (transformed[systemPrefixEnd]?.role === "system") systemPrefixEnd += 1;
    removedCurrentTurnMessages += transformed.length - systemPrefixEnd;
    transformed.splice(systemPrefixEnd, transformed.length, contextFallback(retained));
    usedContextFallback = true;
  }

  const emergencyProjection: GenerationEmergencyProjection = usedContextFallback
    ? {
        kind: "active_payload_replaced",
        category: "active_context_too_large",
        requiresDurableCheckpoint: false,
      }
    : removedHistoryMessages > 0
      ? {
          kind: "history_removed",
          removedHistoryMessages,
          requiresDurableCheckpoint: true,
        }
      : truncatedToolResults > 0 || compactedToolResults > 0 || reducedAssistantPayloads > 0
        ? {
            kind: "active_payload_reduced",
            truncatedToolResults,
            compactedToolResults,
            reducedAssistantPayloads,
            requiresDurableCheckpoint: false,
          }
        : { kind: "none" };
  return {
    messages: transformed,
    compacted: true,
    estimatedTokensBefore,
    estimatedTokensAfter: estimatedTotalTokens(transformed),
    inputBudgetTokens,
    truncatedToolResults,
    compactedToolResults,
    reducedAssistantPayloads,
    removedHistoryMessages,
    removedCurrentTurnMessages,
    usedContextFallback,
    emergencyProjection,
  };
}

export interface GenerationContextTransform {
  (messages: AgentMessage[], signal?: AbortSignal): Promise<AgentMessage[]>;
  takeLastEmergencyProjection(): GenerationEmergencyProjection;
}

export function createGenerationContextTransform(
  options: GenerationContextOptions,
  onCompacted?: CompactionListener,
): GenerationContextTransform {
  let lastEmergencyProjection: GenerationEmergencyProjection = { kind: "none" };
  const transform = async (given: AgentMessage[]) => {
    let messages = given;
    try {
      if (options.prepareMessages) messages = options.prepareMessages(given);
      const result = compactGenerationContext(messages, options);
      lastEmergencyProjection = result.emergencyProjection;
      if (result.compacted && onCompacted) {
        try {
          onCompacted(result);
        } catch {
          // Pi requires context transforms to resolve with a safe value.
        }
      }
      return result.messages;
    } catch {
      // Pi requires context transforms to never reject.
      return messages;
    }
  };
  transform.takeLastEmergencyProjection = () => {
    const result = lastEmergencyProjection;
    lastEmergencyProjection = { kind: "none" };
    return result;
  };
  return transform;
}
