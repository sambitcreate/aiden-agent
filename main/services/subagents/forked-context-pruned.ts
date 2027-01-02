import { createHash, randomBytes } from "node:crypto";
import { constants as fsConstants } from "node:fs";
import { chmod, lstat, mkdir, open, readdir, realpath, rename, rm, unlink } from "node:fs/promises";
import * as path from "node:path";
import { isSafeSubagentIdentifier } from "../../../renderer/shared/subagent-runs.js";
import { MAX_IMAGE_BYTES, MAX_TEXT_CHARS } from "../attachments.js";
import { isImageSha256 } from "../chat-image-store.js";
import { isHookBlockedPrompt } from "../hook-blocked-prompt.js";
import { addProtectedAgentConfigRoots } from "../protected-agent-config-paths.js";
import { isRecord } from "../../shared/guards.js";
import { redactCredentialTokens } from "../../shared/redaction.js";
import {
  MAX_FORK_CONTEXT_ATTACHMENT_BYTES,
  MAX_FORK_CONTEXT_MESSAGES,
  MAX_FORK_CONTEXT_TEXT_CHARS,
  type ForkContextAttachment,
  type ForkContextMessage,
  type SubagentContextCapture,
} from "./forked-context.js";
import { sanitizeSubagentText } from "../../../renderer/shared/subagent-safe-text.js";

/** Hard UTF-8 byte budget for inline text + tool-activity summaries in `"pruned"` fork mode. */
export const MAX_PRUNED_FORK_BYTES = 65_536;
export const SUBAGENT_FORKS_DIRECTORY = "subagent-forks";
export const SUBAGENT_FORK_OVERFLOW_FILE = "overflow.json";

const MAX_ATTACHMENTS_PER_MESSAGE = 20;
const MAX_ATTACHMENT_ID_CHARS = 256;
const MAX_ATTACHMENT_NAME_CHARS = 512;
const MAX_MIME_TYPE_CHARS = 128;
const MAX_LEGACY_TEXT_CHARS = MAX_TEXT_CHARS + "\n… [truncated]".length;
const MAX_IMAGE_BASE64_CHARS = Math.ceil(MAX_IMAGE_BYTES / 3) * 4;
const MAX_TOOL_SUMMARIES_PER_MESSAGE = 32;
const MAX_TOOL_SUMMARY_ENTRY_CHARS = 320;
const MAX_OVERFLOW_FILE_BYTES = 4 * 1024 * 1024;
const BASE64 = /^(?:[A-Za-z0-9+/]{4})*(?:[A-Za-z0-9+/]{2}==|[A-Za-z0-9+/]{3}=)?$/u;
const SAFE_PRIVATE_ID = /^[A-Za-z0-9._:-]+$/u;
const ALLOWED_TOOL_SUMMARY_STATUSES = new Set(["completed", "failed", "blocked", "cancelled"]);
const FORK_IMAGE_MIME_TYPES = new Set([
  "image/png",
  "image/jpeg",
  "image/gif",
  "image/webp",
  "image/bmp",
  "image/heic",
  "image/heif",
]);

export type PrunedForkOverflowKind =
  | "tool_summary"
  | "assistant_turn"
  | "user_text"
  | "text_attachment";

export interface PrunedForkOverflowEntry {
  readonly kind: PrunedForkOverflowKind;
  readonly messageIndex: number;
  readonly role: "user" | "assistant";
  readonly createdAt: number;
  readonly sha256: string;
  readonly bytes: number;
  readonly content: string;
}

export interface PrunedForkOverflowPayload {
  readonly version: 1;
  readonly chatId: string;
  readonly runId: string;
  readonly createdAt: number;
  readonly totalSpilledBytes: number;
  readonly entries: readonly PrunedForkOverflowEntry[];
}

export interface PrunedSubagentContextCapture extends SubagentContextCapture {
  readonly forkStrategy: "pruned";
  readonly inlineBytes: number;
  readonly spilledEntries: readonly PrunedForkOverflowEntry[];
}

export interface CapturePrunedSubagentContextOptions {
  /** Override byte cap in tests; defaults to `MAX_PRUNED_FORK_BYTES` (64 KiB). */
  readonly maxBytes?: number;
  /** Optional lines (e.g. forgotten memory facts) that must be scrubbed from projected text. */
  readonly excludedLines?: readonly string[];
}

export function subagentForksRootDir(profileRoot: string): string {
  return path.join(profileRoot, SUBAGENT_FORKS_DIRECTORY);
}

/** Register `<profileRoot>/subagent-forks` as a protected agent-config root (additive). */
export function registerProtectedSubagentForksRoot(profileRoot: string): string {
  const root = subagentForksRootDir(profileRoot);
  addProtectedAgentConfigRoots([root]);
  return root;
}

function sha256Hex(text: string): string {
  return createHash("sha256").update(text, "utf8").digest("hex");
}

function utf8Bytes(text: string): number {
  return Buffer.byteLength(text, "utf8");
}

/** Slice a string to at most `maxBytes` UTF-8 bytes without splitting a surrogate pair. */
function sliceUtf8Bytes(text: string, maxBytes: number): string {
  if (maxBytes <= 0) return "";
  if (utf8Bytes(text) <= maxBytes) return text;
  let bytes = 0;
  let end = 0;
  for (const ch of text) {
    const chBytes = Buffer.byteLength(ch, "utf8");
    if (bytes + chBytes > maxBytes) break;
    bytes += chBytes;
    end += ch.length;
  }
  return text.slice(0, end);
}

const TRUSTED_REDACTED_OVERFLOW_ENTRIES = new WeakSet<PrunedForkOverflowEntry>();

function buildForbiddenLineSet(excludedLines?: readonly string[]): ReadonlySet<string> | undefined {
  if (!excludedLines || excludedLines.length === 0) return undefined;
  const forbidden = new Set<string>();
  for (const line of excludedLines) {
    const trimmed = line.trim();
    if (trimmed) forbidden.add(trimmed);
  }
  return forbidden.size > 0 ? forbidden : undefined;
}

function redactPrunedForkTextWithSet(value: string, forbiddenLines?: ReadonlySet<string>): string {
  // Strip hidden state/memory envelopes (paired AND unclosed), stray frame tags,
  // and explicitly excluded lines BEFORE path sanitization so closing XML tags
  // (`</state_update>`) are never rewritten into path placeholders before removal.
  let stripped = value.includes("<")
    ? value
        .replace(/<state_update\b[^>]*>[\s\S]*?<\/state_update>/giu, "")
        .replace(/<aiden_memory\b[^>]*>[\s\S]*?<\/aiden_memory>/giu, "")
        .replace(/<(?:state_update|aiden_memory)\b[^\r\n]*/giu, "")
        .replace(/<(\/?(?:state_update|aiden_memory|aiden_subagent_fork_frame)\b)/giu, "&lt;$1")
    : value;
  if (forbiddenLines && forbiddenLines.size > 0) {
    stripped = stripped
      .split(/\r\n|\n/u)
      .filter((line) => !forbiddenLines.has(line.trim()))
      .join("\n");
  }
  const credentialSafe = redactCredentialTokens(
    sanitizeSubagentText(stripped),
    "[credential redacted]",
  );
  return credentialSafe.includes("/")
    ? credentialSafe.replace(
        /\/(?:Users|home)\/[A-Za-z0-9._-]+(?:\/[A-Za-z0-9._@+,:=-]+)+/gu,
        "[private path redacted]",
      )
    : credentialSafe;
}

/**
 * Redact credentials, control characters, private absolute home paths, and
 * hidden state/memory envelopes before any text enters a pruned fork or overflow sidecar.
 */
export function redactPrunedForkText(value: string, excludedLines?: readonly string[]): string {
  return redactPrunedForkTextWithSet(value, buildForbiddenLineSet(excludedLines));
}

function assertPrivateIdentity(value: unknown, field: string): string {
  if (
    typeof value !== "string" ||
    value.length === 0 ||
    value.length > 160 ||
    value.normalize("NFKC") !== value ||
    !SAFE_PRIVATE_ID.test(value)
  ) {
    throw new Error(`Forked subagent context contains an invalid ${field}.`);
  }
  return value;
}

function boundedString(value: unknown, maximum: number, field: string, allowEmpty = false): string {
  if (
    typeof value !== "string" ||
    (!allowEmpty && value.length === 0) ||
    value.length > maximum ||
    value.includes("\0")
  ) {
    throw new Error(`Forked subagent context contains an invalid ${field}.`);
  }
  return value;
}

function isUnreadableStoredImage(value: unknown): boolean {
  return (
    isRecord(value) &&
    value.kind === "image" &&
    value.data === undefined &&
    isImageSha256(value.sha256)
  );
}

function parsePrunedAttachment(
  value: unknown,
  forbiddenLines?: ReadonlySet<string>,
): ForkContextAttachment {
  if (!isRecord(value)) {
    throw new Error("Forked subagent context contains an invalid attachment.");
  }
  const id = boundedString(value.id, MAX_ATTACHMENT_ID_CHARS, "attachment id");
  const name = redactPrunedForkTextWithSet(
    boundedString(value.name, MAX_ATTACHMENT_NAME_CHARS, "attachment name"),
    forbiddenLines,
  );
  const mimeType = boundedString(value.mimeType, MAX_MIME_TYPE_CHARS, "attachment MIME type");
  if (
    !Number.isSafeInteger(value.size) ||
    (value.size as number) < 0 ||
    (value.size as number) > MAX_FORK_CONTEXT_ATTACHMENT_BYTES
  ) {
    throw new Error("Forked subagent context contains an invalid attachment size.");
  }
  const size = value.size as number;
  if (value.kind === "text") {
    if (mimeType !== "text/plain") {
      throw new Error("Forked subagent context contains an unsupported text attachment.");
    }
    const text = redactPrunedForkTextWithSet(
      boundedString(value.text, MAX_LEGACY_TEXT_CHARS, "text attachment", true),
      forbiddenLines,
    );
    return Object.freeze({ id, name, mimeType, kind: "text", size, text });
  }
  if (
    value.kind !== "image" ||
    !FORK_IMAGE_MIME_TYPES.has(mimeType) ||
    typeof value.data !== "string" ||
    value.data.length === 0 ||
    value.data.length > MAX_IMAGE_BASE64_CHARS ||
    !BASE64.test(value.data)
  ) {
    throw new Error("Forked subagent context contains an unsupported attachment.");
  }
  const decodedBytes = Buffer.byteLength(value.data, "base64");
  if (decodedBytes !== size || decodedBytes > MAX_IMAGE_BYTES) {
    throw new Error("Forked subagent context contains an invalid image attachment size.");
  }
  return Object.freeze({ id, name, mimeType, kind: "image", size, data: value.data });
}

function parsePrunedAttachments(
  value: unknown,
  forbiddenLines?: ReadonlySet<string>,
): ForkContextAttachment[] | undefined {
  if (value === undefined) return undefined;
  if (!Array.isArray(value) || value.length > MAX_ATTACHMENTS_PER_MESSAGE) {
    throw new Error("Forked subagent context contains invalid message attachments.");
  }
  return value
    .filter((item) => !isUnreadableStoredImage(item))
    .map((item) => parsePrunedAttachment(item, forbiddenLines));
}

function clipSingleLine(value: string, maxChars: number): string {
  const flat = value.replace(/[\r\n]+/gu, " ").trim();
  const chars = Array.from(flat);
  if (chars.length <= maxChars) return flat;
  return `${chars.slice(0, Math.max(0, maxChars - 1)).join("")}…`;
}

/**
 * Positively extract compact, redacted tool-activity summaries from persisted
 * assistant timeline steps. Thinking blocks, approval prompts, raw payloads,
 * subagent metadata, and unknown fields are strictly ignored.
 */
function extractRedactedToolSummaries(
  candidate: Record<string, unknown>,
  forbiddenLines?: ReadonlySet<string>,
): string[] {
  if (candidate.role !== "assistant") return [];
  const timeline = candidate.timeline;
  if (!isRecord(timeline) || !Array.isArray(timeline.steps)) return [];
  const summaries: string[] = [];
  for (const step of timeline.steps) {
    if (summaries.length >= MAX_TOOL_SUMMARIES_PER_MESSAGE) break;
    if (!isRecord(step) || step.kind !== "tool") continue;
    if (typeof step.toolName !== "string" || step.toolName.trim().length === 0) continue;
    if (typeof step.status !== "string" || !ALLOWED_TOOL_SUMMARY_STATUSES.has(step.status)) {
      continue;
    }
    const toolName = clipSingleLine(redactPrunedForkTextWithSet(step.toolName, forbiddenLines), 80);
    if (!toolName) continue;
    const parts: string[] = [`[tool: ${toolName} | ${step.status}]`];
    if (typeof step.target === "string" && step.target.trim().length > 0) {
      parts.push(
        `target=${clipSingleLine(redactPrunedForkTextWithSet(step.target, forbiddenLines), 120)}`,
      );
    }
    if (typeof step.detail === "string" && step.detail.trim().length > 0) {
      parts.push(
        `detail=${clipSingleLine(redactPrunedForkTextWithSet(step.detail, forbiddenLines), 160)}`,
      );
    } else if (
      typeof step.label === "string" &&
      step.label.trim().length > 0 &&
      parts.length === 1
    ) {
      parts.push(clipSingleLine(redactPrunedForkTextWithSet(step.label, forbiddenLines), 120));
    }
    if (
      isRecord(step.lineChanges) &&
      Number.isSafeInteger(step.lineChanges.additions) &&
      (step.lineChanges.additions as number) >= 0 &&
      Number.isSafeInteger(step.lineChanges.deletions) &&
      (step.lineChanges.deletions as number) >= 0
    ) {
      parts.push(`(+${step.lineChanges.additions}/-${step.lineChanges.deletions})`);
    }
    summaries.push(`- ${clipSingleLine(parts.join(" "), MAX_TOOL_SUMMARY_ENTRY_CHARS)}`);
  }
  return summaries;
}

interface MutablePrunedMessage {
  readonly messageIndex: number;
  readonly role: "user" | "assistant";
  readonly createdAt: number;
  prose: string;
  /** True while `prose` is an unmodified return value of `redactPrunedForkTextWithSet`. */
  proseAlreadyRedacted: boolean;
  toolSummaries: string[];
  spilledToolHashes: string[];
  attachments?: ForkContextAttachment[];
  dropped?: boolean;
  cachedBytes: number;
}

function renderMessageContent(msg: MutablePrunedMessage): string {
  const sections: string[] = [];
  if (msg.prose.length > 0) sections.push(msg.prose);
  if (msg.toolSummaries.length > 0 || msg.spilledToolHashes.length > 0) {
    const lines = [
      ...msg.toolSummaries,
      ...(msg.spilledToolHashes.length > 0
        ? [
            `- [${msg.spilledToolHashes.length} tool summary(s) spilled to overflow: sha256=${msg.spilledToolHashes[0]!.slice(0, 12)}]`,
          ]
        : []),
    ];
    sections.push(`[Tool activity]\n${lines.join("\n")}`);
  }
  return sections.join("\n\n");
}

function measureMessageBytes(msg: MutablePrunedMessage): number {
  if (msg.dropped) return 0;
  let bytes = utf8Bytes(renderMessageContent(msg));
  for (const attachment of msg.attachments ?? []) {
    if (attachment.kind === "text") {
      bytes += utf8Bytes(attachment.name) + utf8Bytes(attachment.text);
    }
  }
  return bytes;
}

/**
 * Project one persisted chat revision into a bounded (<= 64 KiB UTF-8) redacted
 * fork transcript including compact tool-activity summaries.
 *
 * When projected text exceeds `maxBytes` (default 65,536 bytes), bodies are
 * spilled in deterministic order:
 * 1. Oldest tool-activity summaries
 * 2. Older assistant turns
 * 3. Oldest user text & text attachments last
 *
 * Every spilled body is already credential- & private-path-redacted and bound
 * by its SHA-256 digest.
 */
export function capturePrunedSubagentContext(
  value: unknown,
  options: CapturePrunedSubagentContextOptions = {},
): PrunedSubagentContextCapture {
  const maxBytes = options.maxBytes ?? MAX_PRUNED_FORK_BYTES;
  if (!Number.isSafeInteger(maxBytes) || maxBytes < 256 || maxBytes > MAX_PRUNED_FORK_BYTES) {
    throw new Error("Invalid pruned fork byte budget.");
  }
  if (!isRecord(value) || !Array.isArray(value.messages)) {
    throw new Error("Forked subagent context could not read the persisted chat revision.");
  }
  const chatId = assertPrivateIdentity(value.id, "chat id");
  if (
    typeof value.updatedAt !== "number" ||
    !Number.isFinite(value.updatedAt) ||
    value.updatedAt < 0
  ) {
    throw new Error("Forked subagent context contains an invalid chat revision.");
  }
  if (value.messages.length > MAX_FORK_CONTEXT_MESSAGES) {
    throw new Error("Forked subagent context exceeds the persisted message limit.");
  }

  const forbiddenLines = buildForbiddenLineSet(options.excludedLines);
  const working: MutablePrunedMessage[] = [];
  let totalBytes = 0;
  let textChars = 0;
  let attachmentBytes = 0;

  for (let index = 0; index < value.messages.length; index += 1) {
    const candidate = value.messages[index];
    if (!isRecord(candidate)) {
      throw new Error("Forked subagent context contains an invalid persisted message.");
    }
    if (candidate.role !== "user" && candidate.role !== "assistant") continue;
    if (isHookBlockedPrompt(candidate)) continue;
    const prose = redactPrunedForkTextWithSet(
      boundedString(candidate.content, MAX_FORK_CONTEXT_TEXT_CHARS, "message content", true),
      forbiddenLines,
    );
    if (
      typeof candidate.createdAt !== "number" ||
      !Number.isFinite(candidate.createdAt) ||
      candidate.createdAt < 0
    ) {
      throw new Error("Forked subagent context contains an invalid message timestamp.");
    }
    const attachments =
      candidate.role === "user"
        ? parsePrunedAttachments(candidate.attachments, forbiddenLines)
        : undefined;
    const toolSummaries = extractRedactedToolSummaries(candidate, forbiddenLines);
    if (
      prose.length === 0 &&
      toolSummaries.length === 0 &&
      (attachments === undefined || attachments.length === 0)
    ) {
      continue;
    }
    textChars += prose.length + toolSummaries.reduce((sum, item) => sum + item.length, 0);
    for (const attachment of attachments ?? []) {
      textChars += attachment.kind === "text" ? attachment.text.length : 0;
      attachmentBytes += attachment.size;
    }
    if (textChars > MAX_FORK_CONTEXT_TEXT_CHARS) {
      throw new Error("Forked subagent context exceeds the text limit.");
    }
    if (attachmentBytes > MAX_FORK_CONTEXT_ATTACHMENT_BYTES) {
      throw new Error("Forked subagent context exceeds the attachment limit.");
    }
    const entry: MutablePrunedMessage = {
      messageIndex: index,
      role: candidate.role,
      createdAt: candidate.createdAt,
      prose,
      proseAlreadyRedacted: true,
      toolSummaries,
      spilledToolHashes: [],
      ...(attachments === undefined ? {} : { attachments }),
      cachedBytes: 0,
    };
    entry.cachedBytes = measureMessageBytes(entry);
    totalBytes += entry.cachedBytes;
    working.push(entry);
  }

  const refreshMessageBytes = (msg: MutablePrunedMessage): void => {
    const nextBytes = measureMessageBytes(msg);
    totalBytes += nextBytes - msg.cachedBytes;
    msg.cachedBytes = nextBytes;
  };

  const spilledEntries: PrunedForkOverflowEntry[] = [];
  const spill = (
    kind: PrunedForkOverflowKind,
    msg: MutablePrunedMessage,
    content: string,
    alreadyRedacted: boolean,
  ): string => {
    // Only skip defensive re-redaction when `content` is an unmodified return
    // value of `redactPrunedForkTextWithSet` with no newly joined boundaries.
    const safeContent = alreadyRedacted
      ? content
      : redactPrunedForkTextWithSet(content, forbiddenLines);
    const digest = sha256Hex(safeContent);
    const entry = Object.freeze({
      kind,
      messageIndex: msg.messageIndex,
      role: msg.role,
      createdAt: msg.createdAt,
      sha256: digest,
      bytes: utf8Bytes(safeContent),
      content: safeContent,
    });
    TRUSTED_REDACTED_OVERFLOW_ENTRIES.add(entry);
    spilledEntries.push(entry);
    return digest;
  };

  // Pass 1: Spill oldest tool-activity summaries first.
  if (totalBytes > maxBytes) {
    for (const msg of working) {
      while (msg.toolSummaries.length > 0 && totalBytes > maxBytes) {
        const oldestTool = msg.toolSummaries.shift()!;
        const digest = spill("tool_summary", msg, oldestTool, false);
        msg.spilledToolHashes.push(digest);
        refreshMessageBytes(msg);
      }
      if (totalBytes <= maxBytes) break;
    }
  }

  const canSkipRenderedBodyRedaction = (msg: MutablePrunedMessage): boolean =>
    msg.proseAlreadyRedacted &&
    msg.toolSummaries.length === 0 &&
    (msg.spilledToolHashes.length === 0 || forbiddenLines === undefined);

  // Pass 2: Spill older assistant turns next (oldest to newest).
  if (totalBytes > maxBytes) {
    for (const msg of working) {
      if (msg.role !== "assistant" || msg.dropped) continue;
      if (totalBytes <= maxBytes) break;
      const body = renderMessageContent(msg);
      if (body.length > 0) {
        const digest = spill("assistant_turn", msg, body, canSkipRenderedBodyRedaction(msg));
        msg.toolSummaries = [];
        msg.spilledToolHashes = [];
        msg.prose = `[assistant turn spilled to overflow: sha256=${digest.slice(0, 12)}]`;
        msg.proseAlreadyRedacted = false;
        refreshMessageBytes(msg);
      }
    }
  }

  // Pass 3: Spill older user text attachments and user prose last (oldest first).
  if (totalBytes > maxBytes) {
    for (let i = 0; i < working.length; i += 1) {
      const msg = working[i]!;
      if (msg.dropped || msg.role !== "user") continue;
      if (totalBytes <= maxBytes) break;
      if (msg.attachments && msg.attachments.length > 0) {
        const remaining = msg.attachments;
        const kept: ForkContextAttachment[] = [];
        for (let a = 0; a < remaining.length; a += 1) {
          const attachment = remaining[a]!;
          if (attachment.kind === "text" && totalBytes > maxBytes) {
            const digest = spill(
              "text_attachment",
              msg,
              `${attachment.name}\n${attachment.text}`,
              false,
            );
            const note = `[attachment ${attachment.name} spilled to overflow: sha256=${digest.slice(0, 12)}]`;
            msg.prose = msg.prose ? `${msg.prose}\n${note}` : note;
            msg.proseAlreadyRedacted = false;
            msg.attachments = [...kept, ...remaining.slice(a + 1)];
            refreshMessageBytes(msg);
          } else {
            kept.push(attachment);
          }
        }
        msg.attachments = kept;
        refreshMessageBytes(msg);
      }
      const isLastMessage = i === working.length - 1;
      if (!isLastMessage && msg.prose.length > 0 && totalBytes > maxBytes) {
        const digest = spill("user_text", msg, msg.prose, msg.proseAlreadyRedacted);
        msg.prose = `[user turn spilled to overflow: sha256=${digest.slice(0, 12)}]`;
        msg.proseAlreadyRedacted = false;
        refreshMessageBytes(msg);
      }
    }
  }

  // Pass 4: If placeholder markers alone still exceed budget (e.g., hundreds of turns),
  // drop oldest already-spilled placeholder turns while keeping the newest turns.
  if (totalBytes > maxBytes) {
    for (let i = 0; i < working.length - 1; i += 1) {
      if (totalBytes <= maxBytes) break;
      const msg = working[i]!;
      if (msg.dropped) continue;
      if (msg.role === "assistant" && msg.prose.startsWith("[assistant turn spilled")) {
        msg.dropped = true;
        refreshMessageBytes(msg);
      } else if (msg.role === "user" && msg.prose.startsWith("[user turn spilled")) {
        msg.dropped = true;
        refreshMessageBytes(msg);
      } else {
        const body = renderMessageContent(msg);
        if (body.length > 0) {
          spill(
            msg.role === "assistant" ? "assistant_turn" : "user_text",
            msg,
            body,
            canSkipRenderedBodyRedaction(msg),
          );
        }
        msg.dropped = true;
        refreshMessageBytes(msg);
      }
    }
  }

  // Pass 5: If the single remaining newest message still exceeds maxBytes,
  // spill its full redacted body and truncate inline strictly under maxBytes.
  if (totalBytes > maxBytes) {
    let newest: MutablePrunedMessage | undefined;
    for (let i = working.length - 1; i >= 0; i -= 1) {
      if (!working[i]!.dropped) {
        newest = working[i]!;
        break;
      }
    }
    if (newest) {
      if (newest.attachments) {
        const kept: ForkContextAttachment[] = [];
        for (const attachment of newest.attachments) {
          if (attachment.kind === "text") {
            spill("text_attachment", newest, `${attachment.name}\n${attachment.text}`, false);
          } else {
            kept.push(attachment);
          }
        }
        newest.attachments = kept;
        refreshMessageBytes(newest);
      }
      const fullBody = renderMessageContent(newest);
      if (utf8Bytes(fullBody) > maxBytes) {
        const digest = spill(
          newest.role === "assistant" ? "assistant_turn" : "user_text",
          newest,
          fullBody,
          canSkipRenderedBodyRedaction(newest),
        );
        newest.toolSummaries = [];
        newest.spilledToolHashes = [];
        const suffix = `\n… [truncated; full redacted content spilled to overflow: sha256=${digest.slice(0, 12)}]`;
        const allowedPrefixBytes = Math.max(0, maxBytes - utf8Bytes(suffix));
        newest.prose = `${sliceUtf8Bytes(fullBody, allowedPrefixBytes)}${suffix}`;
        newest.proseAlreadyRedacted = false;
        refreshMessageBytes(newest);
      }
    }
  }

  const finalMessages: ForkContextMessage[] = [];
  for (const msg of working) {
    if (msg.dropped) continue;
    const content = renderMessageContent(msg);
    const hasAttachments = msg.attachments !== undefined && msg.attachments.length > 0;
    if (content.length === 0 && !hasAttachments) continue;
    finalMessages.push(
      Object.freeze({
        role: msg.role,
        content,
        createdAt: msg.createdAt,
        ...(msg.attachments === undefined ? {} : { attachments: Object.freeze(msg.attachments) }),
      }),
    );
  }

  const inlineBytes = finalMessages.reduce((sum, message) => {
    let bytes = utf8Bytes(message.content);
    for (const attachment of message.attachments ?? []) {
      if (attachment.kind === "text") {
        bytes += utf8Bytes(attachment.name) + utf8Bytes(attachment.text);
      }
    }
    return sum + bytes;
  }, 0);

  if (inlineBytes > maxBytes) {
    throw new Error("Pruned fork context exceeded its byte budget.");
  }

  const frozenMessages = Object.freeze(finalMessages);
  const frozenSpilled = Object.freeze(spilledEntries);
  const hash = createHash("sha256")
    .update(
      JSON.stringify({
        mode: "fork",
        forkStrategy: "pruned",
        chatId,
        updatedAt: value.updatedAt,
        messages: frozenMessages,
        overflowDigests: frozenSpilled.map((entry) => entry.sha256),
      }),
    )
    .digest("hex");

  return Object.freeze({
    mode: "fork" as const,
    forkStrategy: "pruned" as const,
    revisionHash: hash,
    chatId,
    messages: frozenMessages,
    inlineBytes,
    spilledEntries: frozenSpilled,
  });
}

async function assertNoSymlinkPath(targetPath: string): Promise<void> {
  try {
    const stat = await lstat(targetPath);
    if (stat.isSymbolicLink()) {
      throw new Error(`Refusing symlink in subagent fork storage: ${path.basename(targetPath)}`);
    }
  } catch (error) {
    if ((error as NodeJS.ErrnoException)?.code === "ENOENT") return;
    throw error;
  }
}

function assertContainedPath(rootReal: string, candidateReal: string): void {
  const relative = path.relative(rootReal, candidateReal);
  if (relative.startsWith("..") || path.isAbsolute(relative)) {
    throw new Error("Subagent fork overflow path escaped protected root.");
  }
}

async function readBoundedFileNoFollow(filePath: string, maxBytes: number): Promise<string> {
  const handle = await open(filePath, fsConstants.O_RDONLY | (fsConstants.O_NOFOLLOW ?? 0));
  try {
    const chunks: Buffer[] = [];
    let total = 0;
    const chunkSize = Math.min(64 * 1024, maxBytes + 1);
    const buffer = Buffer.alloc(chunkSize);
    while (true) {
      const { bytesRead } = await handle.read(buffer, 0, buffer.length, null);
      if (bytesRead === 0) break;
      total += bytesRead;
      if (total > maxBytes) {
        throw new Error("Subagent fork overflow file exceeded maximum allowed size.");
      }
      chunks.push(Buffer.from(buffer.subarray(0, bytesRead)));
    }
    return Buffer.concat(chunks, total).toString("utf8");
  } finally {
    await handle.close();
  }
}

/**
 * Atomically persist credential-redacted pruned-fork overflow bodies and SHA-256
 * digests to `<profileRoot>/subagent-forks/<runId>/overflow.json` with `0o700`
 * directories, `0o600` file permissions, and `O_NOFOLLOW` symlink rejection.
 */
export async function writePrunedForkOverflowSidecar(input: {
  readonly profileRoot: string;
  readonly chatId: string;
  readonly runId: string;
  readonly entries: readonly PrunedForkOverflowEntry[];
  readonly now?: () => number;
}): Promise<string> {
  if (!path.isAbsolute(input.profileRoot)) {
    throw new Error("Subagent fork overflow storage requires an absolute profile root.");
  }
  if (!isSafeSubagentIdentifier(input.runId)) {
    throw new Error("Invalid subagent runId for fork overflow storage.");
  }
  assertPrivateIdentity(input.chatId, "chat id");
  if (input.entries.length === 0) {
    throw new Error("Cannot write an empty subagent fork overflow sidecar.");
  }

  const forksRoot = registerProtectedSubagentForksRoot(input.profileRoot);
  await assertNoSymlinkPath(forksRoot);
  await mkdir(forksRoot, { recursive: true, mode: 0o700 });
  await chmod(forksRoot, 0o700);
  const forksRootReal = await realpath(forksRoot);

  const runDir = path.join(forksRootReal, input.runId);
  await assertNoSymlinkPath(runDir);
  await mkdir(runDir, { recursive: true, mode: 0o700 });
  await chmod(runDir, 0o700);
  const runDirReal = await realpath(runDir);
  assertContainedPath(forksRootReal, runDirReal);

  // Defensively ensure every stored entry is redacted and digest-verified.
  const sanitizedEntries: PrunedForkOverflowEntry[] = input.entries.map((entry) => {
    if (TRUSTED_REDACTED_OVERFLOW_ENTRIES.has(entry)) {
      const runtimeSafe = redactCredentialTokens(entry.content, "[credential redacted]");
      if (runtimeSafe === entry.content) {
        return {
          kind: entry.kind,
          messageIndex: entry.messageIndex,
          role: entry.role,
          createdAt: entry.createdAt,
          sha256: entry.sha256,
          bytes: entry.bytes,
          content: entry.content,
        };
      }
      return {
        kind: entry.kind,
        messageIndex: entry.messageIndex,
        role: entry.role,
        createdAt: entry.createdAt,
        sha256: sha256Hex(runtimeSafe),
        bytes: utf8Bytes(runtimeSafe),
        content: runtimeSafe,
      };
    }
    const safeContent = redactPrunedForkText(entry.content);
    const digest = sha256Hex(safeContent);
    return {
      kind: entry.kind,
      messageIndex: entry.messageIndex,
      role: entry.role,
      createdAt: entry.createdAt,
      sha256: digest,
      bytes: utf8Bytes(safeContent),
      content: safeContent,
    };
  });

  const payload: PrunedForkOverflowPayload = {
    version: 1,
    chatId: input.chatId,
    runId: input.runId,
    createdAt: (input.now ?? Date.now)(),
    totalSpilledBytes: sanitizedEntries.reduce((sum, item) => sum + item.bytes, 0),
    entries: sanitizedEntries,
  };
  const serialized = JSON.stringify(payload, null, 2);
  if (utf8Bytes(serialized) > MAX_OVERFLOW_FILE_BYTES) {
    throw new Error("Subagent fork overflow payload exceeded maximum allowed size.");
  }

  const finalPath = path.join(runDirReal, SUBAGENT_FORK_OVERFLOW_FILE);
  await assertNoSymlinkPath(finalPath);
  const tmpPath = path.join(
    runDirReal,
    `.${SUBAGENT_FORK_OVERFLOW_FILE}.${randomBytes(8).toString("hex")}.tmp`,
  );
  const handle = await open(
    tmpPath,
    fsConstants.O_WRONLY | fsConstants.O_CREAT | fsConstants.O_EXCL | (fsConstants.O_NOFOLLOW ?? 0),
    0o600,
  );
  try {
    await handle.writeFile(serialized, "utf8");
    await handle.sync();
  } catch (error) {
    await handle.close().catch(() => undefined);
    await unlink(tmpPath).catch(() => undefined);
    throw error;
  }
  await handle.close();
  try {
    await chmod(tmpPath, 0o600);
    await rename(tmpPath, finalPath);
    await chmod(finalPath, 0o600);
  } catch (error) {
    await unlink(tmpPath).catch(() => undefined);
    throw error;
  }
  return finalPath;
}

/** Read and validate a persisted overflow sidecar (`O_NOFOLLOW`, bounded read). */
export async function readPrunedForkOverflowSidecar(
  profileRoot: string,
  runId: string,
): Promise<PrunedForkOverflowPayload | null> {
  if (!path.isAbsolute(profileRoot) || !isSafeSubagentIdentifier(runId)) return null;
  const forksRoot = subagentForksRootDir(profileRoot);
  let forksRootReal: string;
  try {
    await assertNoSymlinkPath(forksRoot);
    forksRootReal = await realpath(forksRoot);
  } catch (error) {
    if ((error as NodeJS.ErrnoException)?.code === "ENOENT") return null;
    throw error;
  }
  const runDir = path.join(forksRootReal, runId);
  let runDirReal: string;
  try {
    await assertNoSymlinkPath(runDir);
    runDirReal = await realpath(runDir);
  } catch (error) {
    if ((error as NodeJS.ErrnoException)?.code === "ENOENT") return null;
    throw error;
  }
  assertContainedPath(forksRootReal, runDirReal);
  const filePath = path.join(runDirReal, SUBAGENT_FORK_OVERFLOW_FILE);
  let raw: string;
  try {
    raw = await readBoundedFileNoFollow(filePath, MAX_OVERFLOW_FILE_BYTES);
  } catch (error) {
    if ((error as NodeJS.ErrnoException)?.code === "ENOENT") return null;
    throw error;
  }
  const parsed: unknown = JSON.parse(raw);
  if (
    !isRecord(parsed) ||
    parsed.version !== 1 ||
    typeof parsed.chatId !== "string" ||
    typeof parsed.runId !== "string" ||
    parsed.runId !== runId ||
    !Array.isArray(parsed.entries)
  ) {
    return null;
  }
  return parsed as unknown as PrunedForkOverflowPayload;
}

/**
 * Remove a single `<profileRoot>/subagent-forks/<runId>/` directory during
 * pre-launch rollback so partial batch failures leave zero orphaned sidecars.
 */
export async function deleteForkOverflowRun(profileRoot: string, runId: string): Promise<void> {
  if (!path.isAbsolute(profileRoot) || !isSafeSubagentIdentifier(runId)) return;
  const forksRoot = subagentForksRootDir(profileRoot);
  let forksRootReal: string;
  try {
    const rootStat = await lstat(forksRoot);
    if (rootStat.isSymbolicLink() || !rootStat.isDirectory()) return;
    forksRootReal = await realpath(forksRoot);
  } catch (error) {
    if ((error as NodeJS.ErrnoException)?.code === "ENOENT") return;
    throw error;
  }
  const runDir = path.join(forksRootReal, runId);
  try {
    const stat = await lstat(runDir);
    if (stat.isSymbolicLink()) return;
    const runDirReal = await realpath(runDir);
    assertContainedPath(forksRootReal, runDirReal);
    await rm(runDirReal, { recursive: true, force: true });
  } catch (error) {
    if ((error as NodeJS.ErrnoException)?.code === "ENOENT") return;
    throw error;
  }
}

/**
 * Remove every `<profileRoot>/subagent-forks/<runId>/` directory belonging to
 * `chatId`. Called inside `subagentRunStore.deleteChat` and `completeChatDeletion`
 * tombstone cleanup so deleted chats leave zero orphaned overflow files.
 */
export async function deleteChatForkOverflows(profileRoot: string, chatId: string): Promise<void> {
  if (!path.isAbsolute(profileRoot)) return;
  assertPrivateIdentity(chatId, "chat id");
  const forksRoot = subagentForksRootDir(profileRoot);
  let forksRootReal: string;
  try {
    const rootStat = await lstat(forksRoot);
    if (rootStat.isSymbolicLink() || !rootStat.isDirectory()) return;
    forksRootReal = await realpath(forksRoot);
  } catch (error) {
    if ((error as NodeJS.ErrnoException)?.code === "ENOENT") return;
    throw error;
  }

  const entries = await readdir(forksRootReal, { withFileTypes: true });
  for (const dirent of entries) {
    if (dirent.isSymbolicLink() || !dirent.isDirectory()) continue;
    if (!isSafeSubagentIdentifier(dirent.name)) continue;
    const runDir = path.join(forksRootReal, dirent.name);
    const overflowPath = path.join(runDir, SUBAGENT_FORK_OVERFLOW_FILE);
    let raw: string;
    try {
      raw = await readBoundedFileNoFollow(overflowPath, MAX_OVERFLOW_FILE_BYTES);
    } catch (error) {
      const code = (error as NodeJS.ErrnoException)?.code;
      if (code === "ENOENT" || code === "ELOOP") continue;
      continue;
    }
    let parsed: unknown;
    try {
      parsed = JSON.parse(raw);
    } catch {
      continue;
    }
    if (isRecord(parsed) && parsed.chatId === chatId) {
      await rm(runDir, { recursive: true, force: true });
    }
  }
}
