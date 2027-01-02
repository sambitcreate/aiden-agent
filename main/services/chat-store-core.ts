import { newChatUuid } from "../../renderer/shared/chat-identity.js";
// Chat history persistence: an index.json of metadata + one file per chat.
//
// Concurrency model:
// - Operations on one chat are serialized by a per-chat lock, so background
//   title generation cannot overlap a message write to the same chat, while
//   writes to different chats proceed independently.
// - index.json is guarded by its own lock. Once verified against payloads, the
//   index is kept in memory and patched one entry at a time, so listing and
//   appending never re-read every transcript.
// - Startup cleanup, transaction reconciliation and full index verification
//   run as exclusive maintenance that waits for in-flight operations to drain.

import * as fs from "fs/promises";
import * as path from "path";
import { randomUUID } from "node:crypto";
import { mapWithConcurrency } from "../shared/concurrency.js";
import {
  DEFAULT_CHAT_TITLE,
  isDefaultChatTitle,
  canReplaceGeneratedChatTitle,
  deriveChatTitleSeed,
} from "./chat-title-policy.js";
import {
  chatSurface,
  parseChatOwnerV1,
  type ChatOwnerV1,
} from "../../renderer/shared/chat-visibility.js";
import { isFailedAssistantTurn } from "../../renderer/shared/chat-row-state.js";
import type { Attachment, Chat, ChatMessage, ChatMeta } from "./types.js";
import {
  FORK_SUMMARY_HOLD_MESSAGE,
  forkSummaryHoldsSend,
  nextForkTitle,
  parseChatForkLineageV1,
  type ChatForkLineageV1,
  type ChatForkPosition,
  type ChatForkSummaryV1,
} from "../../renderer/shared/chat-copy-contract.js";
import {
  parseChatStartedByV1,
  type ChatStartedByV1,
} from "../../renderer/shared/chat-started-by.js";
import { migrateLegacyPiProviderId } from "../../renderer/shared/google-provider.js";
import {
  isGenerationThinkingLevel,
  type GenerationThinkingLevel,
} from "../../renderer/shared/generation-thinking.js";
import { parseSkillProvenanceV1 } from "../../renderer/shared/slash-commands.js";
import { parseChatInputSource } from "../../renderer/shared/chat-input-source.js";
import { boundedHookBlockedReason, hookBlockedField } from "./hook-blocked-prompt.js";
import { safeStoredAttachments } from "./attachment-contract.js";
import {
  CHAT_IMAGES_DIRECTORY,
  createChatImageStore,
  rememberImageHash,
  type ChatImageStore,
} from "./chat-image-store.js";
import { imagePixelSize } from "../../renderer/shared/image-dimensions.js";
import { parseChatUiVisualV1 } from "../../renderer/shared/aiden-ui/visual.js";
import { isVisualSnapshotAttachmentId } from "../../renderer/shared/visual-snapshots.js";
import { parseGrabbedElements } from "../../renderer/shared/browser-element-grab.js";
import {
  MAX_ATTACHMENT_INLINE_BYTES,
  MAX_ATTACHMENTS_PER_MESSAGE,
} from "../../renderer/shared/attachment-contract.js";
import { remappedHtmlArtifactMediaId } from "./generative-ui-artifact-store.js";
import { parseStoredAssistantProtocol, parseStoredMessageFields } from "./stored-message-fields.js";
import {
  projectVisibleChatMessage,
  projectVisibleChatMetadata,
} from "./visible-chat-projection.js";
import { MAX_VISIBLE_COPY_MESSAGES } from "../../renderer/shared/chat-copy-contract.js";
import { ChatForkError } from "./chat-fork-error.js";
import { jsonStringBytesBounded } from "./json-representation.js";
import { parseProviderFailureV1 } from "../../renderer/shared/provider-failure.js";
import { providerFailureFromLegacyPiMessage } from "./provider-failure.js";
import {
  chatSummaryRevision,
  isChatSummaryRevision,
  newChatSummaryRevision,
} from "./chat-summary-revision.js";

const INDEX = "index.json";
const DEFAULT_WORKSPACE_ID = "default";
const MAX_VISIBLE_COPY_BYTES = 64 * 1024 * 1024;
const MAX_CHAT_META_PREVIEW_CHARS = 500;
const MAX_CHAT_META_PREVIEW_BYTES = 2_000;
const MAX_SUMMARY_INDEX_BYTES = 16 * 1024 * 1024;
const MAX_SUMMARY_INDEX_ENTRIES = 10_000;
const SAFE_CHAT_ID = /^[A-Za-z0-9._:-]+$/u;

function isSafeChatId(value: unknown): value is string {
  // SAFE_CHAT_ID matches only 7-bit ASCII [A-Za-z0-9._:-], which is already NFKC-invariant.
  return typeof value === "string" && value.length <= 160 && SAFE_CHAT_ID.test(value);
}

function isValidMetaPreview(value: unknown): boolean {
  if (value === undefined) return true;
  if (typeof value !== "string") return false;
  // Every UTF-16 code unit maps to <= 1 code point and <= 3 UTF-8 bytes, so
  // length <= 500 guarantees <= 500 code points and <= 1,500 <= 2,000 UTF-8 bytes.
  if (value.length <= MAX_CHAT_META_PREVIEW_CHARS) return true;
  if (value.length > MAX_CHAT_META_PREVIEW_CHARS * 2) return false;
  let codePoints = 0;
  for (let i = 0; i < value.length; i += 1) {
    const codePoint = value.codePointAt(i)!;
    if (codePoint > 0xffff) i += 1;
    codePoints += 1;
    if (codePoints > MAX_CHAT_META_PREVIEW_CHARS) return false;
  }
  return Buffer.byteLength(value, "utf8") <= MAX_CHAT_META_PREVIEW_BYTES;
}
const CHAT_DELETE_STAGING =
  /^\.index\.json\.[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}\.chat-delete\.tmp$/u;
const INDEX_WRITE_STAGING =
  /^\.index\.json\.[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}\.index-write\.tmp$/u;
const CHAT_WRITE_STAGING =
  /^\.[A-Za-z0-9._:-]+\.json\.[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}\.chat-write\.tmp$/u;
const CHAT_TRANSACTION = /^\.chat-transaction\.([A-Za-z0-9._:-]+)\.pending$/u;

async function syncPath(target: string): Promise<void> {
  const handle = await fs.open(target, "r");
  try {
    await handle.sync();
  } finally {
    await handle.close();
  }
}

export interface ChatStoreDurability {
  readFile?: (target: string) => Promise<string>;
  /** Test seam: stat a chat file during referenced-image scans. */
  lstatChatFile?: (target: string) => Promise<import("node:fs").BigIntStats>;
  syncDirectory?: (target: string) => Promise<void>;
  syncFile?: (target: string) => Promise<void>;
  /** Told once per unreadable payload that was moved aside with its bytes intact. */
  onQuarantine?: () => void;
  /** Told once per image hash whose file is missing or damaged when a chat is read with its bytes. */
  onImageUnavailable?: () => void;
  /** Test seam: the image files store. Defaults to `<chats>/images`. */
  images?: ChatImageStore;
  /**
   * When set, `scheduleImageSweep` (and deleting or clearing a chat) removes
   * unused image files this long after the last request. Unset, image files
   * are only removed by an explicit `sweepUnusedImages`.
   */
  imageSweepDelayMs?: number;
  /** Test seam: how long an unused image file is kept. Defaults to a day. */
  imageSweepGraceMs?: number;
  /** Maximum total estimated bytes retained in `chatCache`. Defaults to 32 MiB. */
  chatReadCacheMaxBytes?: number;
  /**
   * When set (> 0), rapid `appendMessage` writes coalesce global `index.json`
   * rewrites over this window while keeping `.chat-transaction.<id>.pending`
   * markers on disk until the coalesced index write commits.
   */
  indexFlushDelayMs?: number;
  /**
   * When true (default), cold startup verifies each schema-current `index.json`
   * row against its `<id>.json` file's persisted `fileStamp` via concurrent
   * `lstat()` calls, reading and reconciling only rows whose file stamp is
   * missing, older-versioned, or mismatched (including legacy privacy cleanups
   * and provider migrations). Set to `false` to force full eager payload reads
   * on every cold startup.
   */
  deferStartupIndexVerification?: boolean;
}

/** Images read back at once when a chat is returned with its bytes. */
const IMAGE_READ_CONCURRENCY = 4;
/**
 * An image file younger than this, or written into a chat by this process
 * within it, is never swept: the chat naming it may still be on its way to
 * disk.
 */
const IMAGE_SWEEP_GRACE_MS = 24 * 60 * 60 * 1000;
/** Every image hash a chat file names, whatever state the file is in. */
const STORED_IMAGE_HASH = /"sha256"\s*:\s*"([0-9a-f]{64})"/gu;
/** Exact ASCII prefix every `STORED_IMAGE_HASH` match begins with, for fast Buffer pre-checks. */
const STORED_IMAGE_HASH_NEEDLE = Buffer.from('"sha256"');
const EMPTY_IMAGE_HASHES: readonly string[] = [];
/** Maximum file-stamp-keyed referenced hash lists memoized across image sweeps. */
const REFERENCED_IMAGE_HASH_CACHE_LIMIT = 4_096;
const IMAGE_SWEEP_MARKER = ".sweep-needed";
/** The longest wait before retrying a sweep that could not finish. */
const IMAGE_SWEEP_MAX_RETRY_MS = 60 * 60 * 1000;
/** Chats whose image lists the image-link handler keeps at once. */
const STORED_IMAGE_LIST_CACHE = 32;

/** Hidden sibling holding the untouched bytes of a payload that could not be parsed. */
const QUARANTINED_PAYLOAD =
  /^\.([A-Za-z0-9._:-]+)\.json\.[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}\.corrupt$/u;
const CHAT_READ_CACHE_LIMIT = 32;
export const CHAT_READ_CACHE_MAX_BYTES = 32 * 1024 * 1024;
const OVERSIZED_CHAT_CACHE_MULTIPLIER = 4;
const OVERSIZED_CHAT_CACHE_TTL_MS = 30_000;
const INDEX_SCAN_CONCURRENCY = 12;
const INDEX_STAT_CONCURRENCY = 32;
/**
 * Bump when a new startup payload/privacy migration must revisit previously
 * stamped chat transcripts once on launch.
 */
const INDEX_FILE_STAMP_VERSION = 1;
const VALID_INDEX_FILE_STAMP = /^v(\d+):(\d+):(\d+):(-?\d+)$/u;

interface IndexedChatMeta extends ChatMeta {
  /**
   * Internal `index.json`-only file stamp (`v<ver>:<ino>:<size>:<mtimeNs>`)
   * bound to `<id>.json` when this row was written or verified. Stripped from
   * public `ChatMeta` views returned to callers.
   */
  fileStamp?: string;
}

interface PayloadFileStat {
  readonly isRegularFile: boolean;
  readonly cacheStamp: string;
  readonly fileStamp?: string;
}

function isValidIndexFileStamp(value: unknown): value is string {
  return typeof value === "string" && value.length <= 128 && VALID_INDEX_FILE_STAMP.test(value);
}

function isCurrentIndexFileStamp(value: unknown): value is string {
  return isValidIndexFileStamp(value) && value.startsWith(`v${INDEX_FILE_STAMP_VERSION}:`);
}

function publicChatMeta(entry: Readonly<IndexedChatMeta>): ChatMeta {
  if (entry.fileStamp === undefined) return { ...entry };
  const { fileStamp: _fileStamp, ...meta } = entry;
  return meta;
}

function publicChatMetaWithWorkspace(entry: Readonly<IndexedChatMeta>): ChatMeta {
  const meta = publicChatMeta(entry);
  return {
    ...meta,
    workspaceId: meta.workspaceId ?? DEFAULT_WORKSPACE_ID,
  };
}

/** Bounded, allocation-free recursive byte estimator for opaque JSON fields (such as `pi`). */
function estimateUnknownValueBytes(value: unknown, depth = 0, seen?: Set<object>): number {
  if (value === null || value === undefined) return 0;
  const kind = typeof value;
  if (kind === "string") return (value as string).length * 2;
  if (kind === "number" || kind === "boolean" || kind === "bigint") return 8;
  if (kind !== "object") return 0;
  if (depth >= 12) return 256;
  const obj = value as object;
  if (ArrayBuffer.isView(obj)) return obj.byteLength;
  if (obj instanceof ArrayBuffer) return obj.byteLength;
  const visited = seen ?? new Set<object>();
  if (visited.has(obj)) return 0;
  visited.add(obj);
  if (Array.isArray(obj)) {
    let bytes = 32;
    for (let i = 0; i < obj.length; i++) {
      bytes += estimateUnknownValueBytes(obj[i], depth + 1, visited);
    }
    return bytes;
  }
  let bytes = 64;
  for (const [key, entry] of Object.entries(obj as Record<string, unknown>)) {
    bytes += key.length * 2 + estimateUnknownValueBytes(entry, depth + 1, visited);
  }
  return bytes;
}

/** Fast upper-bound byte estimate for a cached Chat in main-process memory. */
export function estimateChatBytes(chat: Chat): number {
  let bytes = 512 + chat.title.length * 2;
  for (let i = 0; i < chat.messages.length; i++) {
    const message = chat.messages[i]!;
    bytes += 256 + message.content.length * 2;
    if (message.reasoning) bytes += message.reasoning.length * 2;
    if (message.attachments) {
      for (let j = 0; j < message.attachments.length; j++) {
        const attachment = message.attachments[j]!;
        bytes += 128 + attachment.name.length * 2;
        if (attachment.text) bytes += attachment.text.length * 2;
        if (attachment.data) bytes += attachment.data.length * 2;
      }
    }
    if (message.timeline) {
      bytes += estimateUnknownValueBytes(message.timeline);
    }
    if (message.pi !== undefined) {
      bytes += estimateUnknownValueBytes(message.pi);
    }
    if (message.uiVisuals) bytes += estimateUnknownValueBytes(message.uiVisuals);
    if (message.htmlArtifacts) bytes += estimateUnknownValueBytes(message.htmlArtifacts);
    if (message.grabbedElements) bytes += estimateUnknownValueBytes(message.grabbedElements);
    if (message.appPanels) bytes += estimateUnknownValueBytes(message.appPanels);
    if (message.notice) bytes += estimateUnknownValueBytes(message.notice);
  }
  return bytes;
}

function sliceCodePoints(value: string, maxCodePoints: number): string {
  if (value.length <= maxCodePoints) return value;
  let count = 0;
  let index = 0;
  while (index < value.length && count < maxCodePoints) {
    const codePoint = value.codePointAt(index)!;
    index += codePoint > 0xffff ? 2 : 1;
    count += 1;
  }
  return index >= value.length ? value : value.slice(0, index);
}

function providerFailuresMatch(raw: unknown, normalized: unknown): boolean {
  if (raw === normalized) return true;
  if (raw === undefined || normalized === undefined) return false;
  return JSON.stringify(raw) === JSON.stringify(normalized);
}

/**
 * How a payload read may react to what it finds.
 * - "owner": the caller holds the chat's lock; migrations may be written back
 *   and corrupt payloads are quarantined and dropped from the index.
 * - "exclusive": maintenance with no other operation in flight; same as owner,
 *   except the caller rebuilds the index itself.
 * - "pure": a read that may race other chats' writers; never writes anything.
 */
type ReadPolicy = "owner" | "exclusive" | "pure";

export class ChatCreateReconciliationRequiredError extends Error {
  readonly chatId: string;

  constructor(chatId: string) {
    super("Chat creation could not be reconciled safely.");
    this.name = "ChatCreateReconciliationRequiredError";
    this.chatId = chatId;
  }
}

export type ChatStoreErrorCode = "design-mode-unavailable";

/** A store refusal whose message is safe to show the person. */
export class ChatStoreError extends Error {
  readonly code: ChatStoreErrorCode;

  constructor(code: ChatStoreErrorCode, message: string) {
    super(message);
    this.name = "ChatStoreError";
    this.code = code;
  }
}

export const DESIGN_MODE_UNAVAILABLE_MESSAGE = "Design mode is available in project chats only.";

export function isChatCreateReconciliationRequiredError(
  error: unknown,
): error is ChatCreateReconciliationRequiredError {
  return error instanceof ChatCreateReconciliationRequiredError;
}

export function createChatStore(
  resolveChatsDir: () => Promise<string>,
  resolveProviderId: (providerId: string | undefined) => Promise<string | undefined> = async (
    providerId,
  ) => migrateLegacyPiProviderId(providerId),
  durability: ChatStoreDurability = {},
) {
  const indexListeners = new Set<() => void>();
  const titleListeners = new Set<(chatId: string) => void>();
  const chatRemovedListeners = new Set<(chatId: string) => void>();
  /**
   * Tracks chats whose current title was auto-seeded or auto-generated from
   * their first user message so taking that prompt back restores title eligibility.
   */
  const autoTitledFirstMessages = new Map<
    string,
    { messageId: string; title: string; previousTitle: string }
  >();
  const manuallyRenamedChats = new Set<string>();
  const syncDirectory = durability.syncDirectory ?? syncPath;
  const syncFile = durability.syncFile ?? syncPath;
  const readFile = durability.readFile ?? ((target: string) => fs.readFile(target, "utf-8"));
  const lstatChatFile =
    durability.lstatChatFile ?? ((target: string) => fs.lstat(target, { bigint: true }));
  const images =
    durability.images ??
    createChatImageStore(resolveChatsDir, {
      syncDirectory: (target) => syncDirectory(target),
      syncFile: (target) => syncFile(target),
    });
  const imageSweepGraceMs = durability.imageSweepGraceMs ?? IMAGE_SWEEP_GRACE_MS;
  /** When each image hash was last written into a chat by this process. */
  const imageReferencedAt = new Map<string, number>();
  const reportedMissingImages = new Set<string>();
  /** Recently linked chats' image lists, keyed by chat, valid while the chat file is unchanged. */
  const storedImageLists = new Map<
    string,
    { stamp: string; images: Map<string, { mimeType: string; size: number }> }
  >();
  /** File-stamp-keyed referenced image hashes across sweeps, avoiding re-reads of unchanged chats. */
  const referencedImageHashCache = new Map<string, { stamp: string; hashes: readonly string[] }>();
  let imageSweepTimer: ReturnType<typeof setTimeout> | undefined;
  let imageSweepRunning: Promise<unknown> | undefined;
  let imageSweepRetryMs: number | undefined;
  let pendingDirectorySync: string | undefined;

  async function syncDirectoryDurably(directory: string): Promise<void> {
    pendingDirectorySync = directory;
    await syncDirectory(directory);
    pendingDirectorySync = undefined;
  }

  async function retryPendingDirectorySync(): Promise<void> {
    if (!pendingDirectorySync) return;
    await syncDirectory(pendingDirectorySync);
    pendingDirectorySync = undefined;
  }

  // --- Locks -------------------------------------------------------------
  const lockTails = new Map<string, Promise<void>>();
  const INDEX_LOCK = "\u0000index";

  async function acquire(key: string): Promise<() => void> {
    const previous = lockTails.get(key) ?? Promise.resolve();
    let release!: () => void;
    const current = new Promise<void>((resolve) => {
      release = resolve;
    });
    const tail = previous.then(() => current);
    lockTails.set(key, tail);
    await previous;
    return () => {
      release();
      if (lockTails.get(key) === tail) lockTails.delete(key);
    };
  }

  async function withLocks<T>(
    keys: readonly string[],
    operation: () => Promise<T>,
    onAcquired?: () => void,
  ): Promise<T> {
    // A stable acquisition order keeps multi-chat operations deadlock-free.
    const releases: Array<() => void> = [];
    try {
      for (const key of [...new Set(keys)].sort()) releases.push(await acquire(key));
      onAcquired?.();
      return await operation();
    } finally {
      for (const release of releases.reverse()) release();
    }
  }

  function withIndexLock<T>(operation: () => Promise<T>): Promise<T> {
    return withLocks([INDEX_LOCK], operation);
  }

  // --- Verified in-memory index ------------------------------------------
  const deferStartupIndexVerification = durability.deferStartupIndexVerification !== false;
  let memo: IndexedChatMeta[] | null = null;
  let memoStamp: string | null = null;
  let indexPayloadVerified = false;
  let forcePayloadVerification = false;
  let summaryMemo: IndexedChatMeta[] | null = null;
  let summaryMemoById: Map<string, IndexedChatMeta> | null = null;
  let summaryMemoStamp: string | null = null;
  const chatReadCacheMaxBytes = Math.max(
    0,
    durability.chatReadCacheMaxBytes ?? CHAT_READ_CACHE_MAX_BYTES,
  );
  const chatCache = new Map<
    string,
    { stamp: string; chat: Chat; bytes: number; oversized?: boolean }
  >();
  let chatCacheBytes = 0;
  let oversizedCacheTimer: ReturnType<typeof setTimeout> | undefined;
  let oversizedCacheChatId: string | null = null;
  let quarantinedIds: Set<string> | null = null;
  let knownChatsDirStamp: string | null = null;
  const indexFlushDelayMs =
    durability.indexFlushDelayMs !== undefined ? Math.max(0, durability.indexFlushDelayMs) : 0;
  let indexDirty = false;
  let indexFlushTimer: ReturnType<typeof setTimeout> | undefined;
  let inFlightIndexFlush: Promise<void> | null = null;
  const coalescedTxGen = new Map<string, number>();
  const inFlightTxClears = new Map<string, Promise<void>>();

  function invalidateIndexMemo(): void {
    memo = null;
    memoStamp = null;
    indexPayloadVerified = false;
    summaryMemo = null;
    summaryMemoById = null;
    summaryMemoStamp = null;
  }

  async function statStamp(target: string): Promise<string | null> {
    try {
      const stat = await fs.stat(target, { bigint: true });
      return `${stat.dev}:${stat.ino}:${stat.size}:${stat.mtimeNs}:${stat.ctimeNs}`;
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") return null;
      throw error;
    }
  }

  async function statPayloadFile(target: string): Promise<PayloadFileStat | null> {
    try {
      const stat = await fs.lstat(target, { bigint: true });
      const isRegularFile = stat.isFile() && !stat.isSymbolicLink();
      const cacheStamp = `${stat.dev}:${stat.ino}:${stat.size}:${stat.mtimeNs}:${stat.ctimeNs}`;
      return {
        isRegularFile,
        cacheStamp,
        ...(isRegularFile
          ? { fileStamp: `v${INDEX_FILE_STAMP_VERSION}:${stat.ino}:${stat.size}:${stat.mtimeNs}` }
          : {}),
      };
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") return null;
      throw error;
    }
  }

  async function currentIndexStamp(): Promise<string | null> {
    return statStamp(await indexPath());
  }

  async function refreshKnownChatsDirStamp(directory: string): Promise<void> {
    if (quarantinedIds === null) return;
    knownChatsDirStamp = await statStamp(directory).catch(() => null);
  }

  function clearOversizedCacheTimer(): void {
    if (oversizedCacheTimer !== undefined) {
      clearTimeout(oversizedCacheTimer);
      oversizedCacheTimer = undefined;
    }
    oversizedCacheChatId = null;
  }

  function scheduleOversizedCacheEviction(id: string): void {
    clearOversizedCacheTimer();
    oversizedCacheChatId = id;
    oversizedCacheTimer = setTimeout(() => {
      oversizedCacheTimer = undefined;
      if (oversizedCacheChatId === id) {
        oversizedCacheChatId = null;
        deleteChatCache(id);
      }
    }, OVERSIZED_CHAT_CACHE_TTL_MS);
    oversizedCacheTimer.unref?.();
  }

  function deleteChatCache(id: string): void {
    const existing = chatCache.get(id);
    if (!existing) return;
    chatCache.delete(id);
    chatCacheBytes = Math.max(0, chatCacheBytes - existing.bytes);
    if (oversizedCacheChatId === id) clearOversizedCacheTimer();
  }

  function touchChatCache(id: string, stamp: string, chat: Chat): void {
    deleteChatCache(id);
    if (chatReadCacheMaxBytes <= 0) return;
    const bytes = estimateChatBytes(chat);
    const oversizedLimit = chatReadCacheMaxBytes * OVERSIZED_CHAT_CACHE_MULTIPLIER;
    if (bytes > oversizedLimit) return;
    if (bytes > chatReadCacheMaxBytes) {
      // Retain a single hot oversized chat (evicting all other entries) with a
      // short idle TTL so paging/searching it avoids repeated full-file reads.
      clearOversizedCacheTimer();
      chatCache.clear();
      chatCacheBytes = 0;
      chatCache.set(id, { stamp, chat: structuredClone(chat), bytes, oversized: true });
      chatCacheBytes = bytes;
      scheduleOversizedCacheEviction(id);
      return;
    }
    chatCache.set(id, { stamp, chat: structuredClone(chat), bytes });
    chatCacheBytes += bytes;
    while (chatCache.size > CHAT_READ_CACHE_LIMIT || chatCacheBytes > chatReadCacheMaxBytes) {
      const oldestKey = chatCache.keys().next().value;
      if (oldestKey === undefined) break;
      deleteChatCache(oldestKey);
    }
  }

  async function writeExclusiveFileAndSync(target: string, contents: string): Promise<void> {
    const handle = await fs.open(target, "wx", 0o600);
    try {
      await handle.writeFile(contents, "utf-8");
      if (!durability.syncFile) await handle.sync();
    } finally {
      await handle.close();
    }
    if (durability.syncFile) await durability.syncFile(target);
  }

  // --- Shared operations and exclusive maintenance ------------------------
  let initialized = false;
  let reconcileNeeded = false;
  let exclusive = false;
  let activeShared = 0;
  let drainWaiters: Array<() => void> = [];
  let maintenance: Promise<void> | null = null;

  function maintenanceNeeded(needsIndex: boolean): boolean {
    return (
      !initialized ||
      reconcileNeeded ||
      pendingDirectorySync !== undefined ||
      (needsIndex && (memo === null || forcePayloadVerification))
    );
  }

  async function drained(): Promise<void> {
    if (activeShared === 0) return;
    await new Promise<void>((resolve) => drainWaiters.push(resolve));
  }

  async function runMaintenance(needsIndex: boolean): Promise<void> {
    await drained();
    if (indexFlushTimer !== undefined) {
      clearTimeout(indexFlushTimer);
      indexFlushTimer = undefined;
    }
    if (inFlightIndexFlush) {
      await inFlightIndexFlush.catch(() => undefined);
    }
    exclusive = true;
    try {
      await retryPendingDirectorySync();
      let startupScan: ChatsDirectoryScan | undefined;
      if (!initialized) {
        // Only crash leftovers can exist before this process has written, and
        // nothing else is writing now, so no live writer's stage is touched.
        const directory = await resolveChatsDir();
        startupScan = await scanChatsDirectory(directory);
        await removeCrashLeftStages(directory, startupScan);
      }
      if (!initialized || reconcileNeeded || indexDirty || coalescedTxGen.size > 0) {
        indexDirty = false;
        coalescedTxGen.clear();
        await reconcileChatTransactions(startupScan);
      }
      initialized = true;
      reconcileNeeded = false;
      if (needsIndex && (memo === null || forcePayloadVerification)) {
        await readIndex(
          "exclusive",
          startupScan ? { diskPayloadIds: startupScan.diskPayloadIds } : undefined,
        );
      }
    } finally {
      exclusive = false;
    }
  }

  async function enterShared(needsIndex: boolean, maintain = true): Promise<void> {
    let stampChecked = false;
    let maintained = false;
    for (;;) {
      if (maintenance) {
        // Whoever started maintenance reports its failure; others re-evaluate.
        await maintenance.catch(() => undefined);
        continue;
      }
      if (maintain && !maintained && maintenanceNeeded(needsIndex)) {
        const run = runMaintenance(needsIndex);
        const tracked = run.then(
          () => {
            maintenance = null;
          },
          (error: unknown) => {
            maintenance = null;
            throw error;
          },
        );
        maintenance = tracked;
        await tracked;
        maintained = true;
        continue;
      }
      if (maintain && needsIndex && memo !== null && !stampChecked) {
        // Detect an index.json changed behind this process's back.
        stampChecked = true;
        const stamp = await currentIndexStamp().catch(() => "unreadable");
        if (memo !== null && stamp !== memoStamp) {
          if (indexDirty || coalescedTxGen.size > 0) reconcileNeeded = true;
          forcePayloadVerification = true;
          invalidateIndexMemo();
          maintained = false;
        }
        continue;
      }
      activeShared += 1;
      return;
    }
  }

  function leaveShared(): void {
    activeShared -= 1;
    if (activeShared === 0) {
      const waiters = drainWaiters;
      drainWaiters = [];
      for (const wake of waiters) wake();
    }
  }

  // enterShared() awaits file I/O whose completions are not FIFO, so without an
  // admission queue a later call on a chat could take that chat's lock first.
  const admissionTails = new Map<string, Promise<void>>();

  async function shared<T>(
    chatIds: readonly string[],
    needsIndex: boolean,
    operation: () => Promise<T>,
  ): Promise<T> {
    const keys = [...new Set(chatIds)];
    const prior = keys.map((key) => admissionTails.get(key));
    let admit!: () => void;
    const admitted = new Promise<void>((resolve) => {
      admit = resolve;
    });
    for (const key of keys) admissionTails.set(key, admitted);
    const finishAdmission = () => {
      admit();
      for (const key of keys) {
        if (admissionTails.get(key) === admitted) admissionTails.delete(key);
      }
    };
    try {
      await Promise.all(prior);
      await enterShared(needsIndex);
    } catch (error) {
      finishAdmission();
      throw error;
    }
    try {
      return await withLocks(chatIds, operation, finishAdmission);
    } finally {
      finishAdmission();
      leaveShared();
    }
  }

  async function indexPath(): Promise<string> {
    return path.join(await resolveChatsDir(), INDEX);
  }

  async function chatPath(id: string): Promise<string> {
    if (!isSafeChatId(id)) {
      throw new Error("Invalid chat id.");
    }
    return path.join(await resolveChatsDir(), `${id}.json`);
  }

  async function transactionPath(id: string): Promise<string> {
    const payload = await chatPath(id);
    return path.join(path.dirname(payload), `.chat-transaction.${id}.pending`);
  }

  function isValidMeta(value: unknown): value is IndexedChatMeta {
    if (!value || typeof value !== "object" || Array.isArray(value)) return false;
    const meta = value as Record<string, unknown>;
    return (
      isSafeChatId(meta.id) &&
      typeof meta.title === "string" &&
      typeof meta.createdAt === "number" &&
      Number.isFinite(meta.createdAt) &&
      typeof meta.updatedAt === "number" &&
      Number.isFinite(meta.updatedAt) &&
      (meta.workspaceId === undefined || typeof meta.workspaceId === "string") &&
      (meta.botId === undefined || isSafeChatId(meta.botId)) &&
      (meta.owner === undefined ||
        (parseChatOwnerV1(meta.owner) !== undefined && meta.botId === undefined)) &&
      (meta.providerId === undefined || typeof meta.providerId === "string") &&
      (meta.model === undefined || typeof meta.model === "string") &&
      (meta.thinkingLevel === undefined || isGenerationThinkingLevel(meta.thinkingLevel)) &&
      isValidMetaPreview(meta.preview) &&
      (meta.summaryRevision === undefined || isChatSummaryRevision(meta.summaryRevision)) &&
      (meta.fileStamp === undefined || isValidIndexFileStamp(meta.fileStamp)) &&
      (meta.lastAssistantMessageId === undefined ||
        typeof meta.lastAssistantMessageId === "string") &&
      (meta.lastAssistantSequence === undefined ||
        (typeof meta.lastAssistantSequence === "number" &&
          Number.isSafeInteger(meta.lastAssistantSequence) &&
          meta.lastAssistantSequence >= 0)) &&
      (meta.lastAssistantAt === undefined ||
        (typeof meta.lastAssistantAt === "number" &&
          Number.isSafeInteger(meta.lastAssistantAt) &&
          meta.lastAssistantAt >= 0)) &&
      (meta.lastAssistantFailed === undefined || meta.lastAssistantFailed === true) &&
      (meta.forkedFrom === undefined || parseChatForkLineageV1(meta.forkedFrom) !== undefined) &&
      (meta.startedBy === undefined || parseChatStartedByV1(meta.startedBy) !== undefined) &&
      (meta.ephemeral === undefined || meta.ephemeral === true) &&
      (meta.designMode === undefined || meta.designMode === true)
    );
  }

  interface ChatsDirectoryScan {
    readonly foundQuarantined: Set<string>;
    readonly stagingNames: string[];
    readonly transactionIds: string[];
    readonly diskPayloadIds: Set<string>;
  }

  interface PreScannedChatsDirectory {
    readonly diskPayloadIds: ReadonlySet<string>;
    readonly pendingTxIds?: ReadonlySet<string>;
  }

  async function scanChatsDirectory(directory: string): Promise<ChatsDirectoryScan> {
    const foundQuarantined = new Set<string>();
    const stagingNames: string[] = [];
    const transactionIds: string[] = [];
    const diskPayloadIds = new Set<string>();
    for (const entry of await fs.readdir(directory, { withFileTypes: true })) {
      const { name } = entry;
      if (name.startsWith(".")) {
        const quarantinedMatch = QUARANTINED_PAYLOAD.exec(name);
        if (quarantinedMatch) {
          foundQuarantined.add(quarantinedMatch[1]!);
          continue;
        }
        const txMatch = CHAT_TRANSACTION.exec(name);
        if (txMatch && entry.isFile() && !entry.isSymbolicLink()) {
          const id = txMatch[1]!;
          // Re-run the canonical identifier validation before using a directory
          // entry as either a payload or cleanup target.
          await chatPath(id);
          transactionIds.push(id);
          continue;
        }
        if (
          CHAT_DELETE_STAGING.test(name) ||
          INDEX_WRITE_STAGING.test(name) ||
          CHAT_WRITE_STAGING.test(name)
        ) {
          stagingNames.push(name);
        }
        continue;
      }
      if (name !== INDEX && name.endsWith(".json") && entry.isFile() && !entry.isSymbolicLink()) {
        const id = name.slice(0, -".json".length);
        if (isSafeChatId(id)) diskPayloadIds.add(id);
      }
    }
    return { foundQuarantined, stagingNames, transactionIds, diskPayloadIds };
  }

  async function removeCrashLeftStages(
    directory: string,
    scanned?: ChatsDirectoryScan,
  ): Promise<void> {
    const { foundQuarantined, stagingNames } = scanned ?? (await scanChatsDirectory(directory));
    let removed = false;
    for (const name of stagingNames) {
      const candidate = path.join(directory, name);
      let stat: Awaited<ReturnType<typeof fs.lstat>>;
      try {
        stat = await fs.lstat(candidate);
      } catch (error) {
        if ((error as NodeJS.ErrnoException).code === "ENOENT") continue;
        throw error;
      }
      if (!stat.isFile() || stat.isSymbolicLink()) continue;
      await fs.rm(candidate);
      removed = true;
    }
    if (removed) await syncDirectoryDurably(directory);
    quarantinedIds = foundQuarantined;
    await refreshKnownChatsDirStamp(directory);
  }

  async function removeStagedFileDurably(staged: string, directory: string): Promise<void> {
    try {
      await fs.rm(staged);
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") return;
      throw error;
    }
    await syncDirectoryDurably(directory);
    await refreshKnownChatsDirStamp(directory);
  }

  async function writeIndexDurably(
    index: readonly IndexedChatMeta[],
    purpose: "chat-delete" | "index-write",
  ): Promise<void> {
    const target = await indexPath();
    const directory = path.dirname(target);
    const sorted = [...index].sort((a, b) => b.updatedAt - a.updatedAt);
    const staged = path.join(directory, `.${path.basename(target)}.${randomUUID()}.${purpose}.tmp`);
    const wasPayloadVerified = indexPayloadVerified;
    // Whatever happens below, the previous memo no longer describes the file.
    invalidateIndexMemo();
    try {
      await writeExclusiveFileAndSync(staged, JSON.stringify(sorted));
      await fs.rename(staged, target);
      await syncDirectoryDurably(directory);
      await refreshKnownChatsDirStamp(directory);
    } finally {
      await removeStagedFileDurably(staged, directory);
    }
    memo = sorted;
    memoStamp = await currentIndexStamp();
    indexPayloadVerified = wasPayloadVerified;
    for (const listener of [...indexListeners]) {
      try {
        listener();
      } catch {
        // Observers are best-effort signals; the durable write already succeeded.
      }
    }
  }

  /** Best-effort signal that a chat was removed from the store and index. */
  function notifyChatRemoved(chatId: string): void {
    for (const listener of [...chatRemovedListeners]) {
      try {
        listener(chatId);
      } catch {
        // Observers are best-effort signals; the durable delete already succeeded.
      }
    }
  }

  /** Called after a title write resolved, outside the chat lock. */
  function notifyTitleChanged(chatId: string): void {
    for (const listener of [...titleListeners]) {
      try {
        listener(chatId);
      } catch {
        // Observers are best-effort signals; the title is already written.
      }
    }
  }

  /** Runs a title write and tells title listeners when the title it returns differs from `before`'s. */
  async function withTitleNotice<T extends Chat | null>(
    id: string,
    write: (before: { title?: string }) => Promise<T>,
  ): Promise<T> {
    const before: { title?: string } = {};
    const chat = await write(before);
    if (chat && before.title !== undefined && chat.title !== before.title) notifyTitleChanged(id);
    return chat;
  }

  async function writeIndex(index: readonly IndexedChatMeta[]): Promise<void> {
    await writeIndexDurably(index, "index-write");
  }

  async function beginChatTransaction(id: string): Promise<void> {
    const pendingClear = inFlightTxClears.get(id);
    if (pendingClear) await pendingClear.catch(() => undefined);
    const existingGen = coalescedTxGen.get(id);
    if (existingGen !== undefined) {
      // A prior coalesced write in this process already created the durable
      // transaction marker for this chat; bump its generation so an in-flight
      // index flush does not clear it prematurely.
      coalescedTxGen.set(id, existingGen + 1);
      return;
    }
    const target = await transactionPath(id);
    const directory = path.dirname(target);
    let handle: fs.FileHandle;
    try {
      handle = await fs.open(target, "wx", 0o600);
    } catch (error) {
      // The per-chat lock guarantees no live writer owns this marker, so an
      // existing one is an orphan from an earlier failed begin. Reconcile it
      // before the next operation instead of failing this chat until restart.
      if ((error as NodeJS.ErrnoException).code === "EEXIST" && initialized) {
        reconcileNeeded = true;
      }
      throw error;
    }
    try {
      await handle.writeFile("1\n", "utf8");
      await handle.sync();
    } finally {
      await handle.close();
    }
    await syncDirectoryDurably(directory);
    await refreshKnownChatsDirStamp(directory);
  }

  async function clearChatTransaction(id: string): Promise<void> {
    const target = await transactionPath(id);
    try {
      await fs.rm(target);
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") return;
      throw error;
    }
    // Both payload and index renames were already durably fsynced before clearing
    // the transaction marker, so deleting the marker needs no trailing dir fsync.
    await refreshKnownChatsDirStamp(path.dirname(target));
  }

  async function recoverIndex(
    policy: ReadPolicy,
    quarantineExisting: boolean,
    seed: readonly IndexedChatMeta[] = [],
  ): Promise<IndexedChatMeta[]> {
    const target = await indexPath();
    const directory = path.dirname(target);

    const candidateIds: string[] = [];
    const seenIds = new Set<string>();
    for (const meta of seed) {
      if (seenIds.has(meta.id)) continue;
      seenIds.add(meta.id);
      candidateIds.push(meta.id);
    }
    for (const entry of await fs.readdir(directory, { withFileTypes: true })) {
      if (
        !entry.isFile() ||
        entry.isSymbolicLink() ||
        entry.name === INDEX ||
        entry.name.startsWith(".") ||
        !entry.name.endsWith(".json")
      ) {
        continue;
      }
      const id = entry.name.slice(0, -".json".length);
      if (!isSafeChatId(id) || seenIds.has(id)) {
        continue;
      }
      seenIds.add(id);
      candidateIds.push(id);
    }
    const recovered = new Map<string, IndexedChatMeta>();
    const exclusiveMigrationTxIds = policy === "exclusive" ? new Set<string>() : undefined;
    try {
      // A schema-valid index entry is only a recovery-order hint. Reconstruct it
      // from the exact same-ID payload so missing or mismatched seed entries can
      // never survive as metadata ghosts.
      const candidateMetas = await mapWithConcurrency(
        candidateIds,
        INDEX_SCAN_CONCURRENCY,
        async (id) => readChatMetadataOnly(id, policy, exclusiveMigrationTxIds),
      );
      for (const meta of candidateMetas) {
        if (meta && isValidMeta(meta)) recovered.set(meta.id, meta);
      }
      const resolved = await mapWithConcurrency(
        [...recovered.values()],
        INDEX_SCAN_CONCURRENCY,
        async (meta) => {
          const providerId = await resolveProviderId(meta.providerId);
          return providerId === meta.providerId ? meta : { ...meta, providerId };
        },
      );
      if (quarantineExisting) {
        const quarantine = path.join(
          directory,
          `.${path.basename(target)}.${randomUUID()}.corrupt`,
        );
        try {
          await fs.rename(target, quarantine);
          await syncDirectoryDurably(directory);
          await refreshKnownChatsDirStamp(directory);
        } catch (error) {
          if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
        }
      }
      if (
        !quarantineExisting &&
        resolved.length === 0 &&
        (!exclusiveMigrationTxIds || exclusiveMigrationTxIds.size === 0)
      ) {
        // A fresh store: there is nothing to persist until the first chat lands.
        memo = [];
        memoStamp = await currentIndexStamp();
        forcePayloadVerification = false;
        indexPayloadVerified = true;
        return [];
      }
      await writeIndex(resolved);
      if (exclusiveMigrationTxIds) {
        for (const txId of exclusiveMigrationTxIds) {
          await clearChatTransaction(txId);
        }
      }
      forcePayloadVerification = false;
      indexPayloadVerified = true;
      return resolved;
    } catch (error) {
      if (exclusiveMigrationTxIds && exclusiveMigrationTxIds.size > 0) {
        reconcileNeeded = true;
      }
      throw error;
    }
  }

  /**
   * Fast startup path when `deferStartupIndexVerification` is enabled: verify
   * each schema-current `index.json` row against its `<id>.json` file's
   * persisted `fileStamp` via concurrent `lstat()` calls. Any row whose stamp
   * is missing, older-versioned, or mismatched — or that requires legacy/provider
   * migration — falls back to reading and reconciling that chat file only.
   * Returns `null` to fall back to full canonical binding on duplicate IDs.
   */
  async function readIndexWithFileStamps(
    valid: readonly IndexedChatMeta[],
    preScanned: PreScannedChatsDirectory | undefined,
    policy: ReadPolicy,
  ): Promise<IndexedChatMeta[] | null> {
    const seenIds = new Set<string>();
    const distinctProviders = new Set<string | undefined>();
    for (const entry of valid) {
      if (seenIds.has(entry.id)) return null;
      seenIds.add(entry.id);
      distinctProviders.add(entry.providerId);
    }

    const resolvedProviders = new Map<string | undefined, string | undefined>();
    for (const providerId of distinctProviders) {
      resolvedProviders.set(providerId, await resolveProviderId(providerId));
    }

    const pendingTxIds = preScanned?.pendingTxIds;
    const diskPayloadIds = preScanned?.diskPayloadIds;
    const exclusiveMigrationTxIds = policy === "exclusive" ? new Set<string>() : undefined;
    let anyStampTrusted = false;

    try {
      const outcomes = await mapWithConcurrency(
        valid,
        INDEX_STAT_CONCURRENCY,
        async (entry): Promise<{ meta: IndexedChatMeta | null; changed: boolean }> => {
          if (pendingTxIds?.has(entry.id)) {
            // Pending transactions are reconciled immediately afterwards by
            // reconcileChatTransactions(); keep the current row here to avoid
            // reading the pending transcript twice.
            anyStampTrusted = true;
            return { meta: { ...entry }, changed: false };
          }
          const isLegacyRow =
            entry.summaryRevision === undefined || entry.workspaceId === undefined;
          const needsProviderMigration =
            resolvedProviders.get(entry.providerId) !== entry.providerId;
          if (!isLegacyRow && !needsProviderMigration && isCurrentIndexFileStamp(entry.fileStamp)) {
            if (!diskPayloadIds || diskPayloadIds.has(entry.id)) {
              const stat = await statPayloadFile(await chatPath(entry.id));
              if (stat?.isRegularFile && stat.fileStamp === entry.fileStamp) {
                anyStampTrusted = true;
                return { meta: { ...entry }, changed: false };
              }
            }
          }
          // Stamp is missing, older-versioned, or mismatched (or the file is
          // missing/non-regular or needs migration): reconcile this chat file.
          const metadata = await readChatMetadataOnly(entry.id, policy, exclusiveMigrationTxIds);
          if (!metadata || metadata.id !== entry.id || !isValidMeta(metadata)) {
            return { meta: null, changed: true };
          }
          return {
            meta: metadata,
            changed: JSON.stringify(metadata) !== JSON.stringify(entry),
          };
        },
      );

      const resolved: IndexedChatMeta[] = [];
      let changed = false;
      for (const outcome of outcomes) {
        if (outcome.changed) changed = true;
        if (outcome.meta) resolved.push(outcome.meta);
      }

      if (changed || (exclusiveMigrationTxIds && exclusiveMigrationTxIds.size > 0)) {
        await writeIndex(resolved);
        if (exclusiveMigrationTxIds) {
          for (const txId of exclusiveMigrationTxIds) {
            await clearChatTransaction(txId);
          }
        }
      } else {
        memo = resolved.map((entry) => ({ ...entry }));
        memoStamp = await currentIndexStamp();
      }
      forcePayloadVerification = false;
      indexPayloadVerified = !anyStampTrusted;
      return resolved.map((entry) => ({ ...entry }));
    } catch (error) {
      if (exclusiveMigrationTxIds && exclusiveMigrationTxIds.size > 0) {
        reconcileNeeded = true;
      }
      throw error;
    }
  }

  /**
   * Load the index from disk. Uses per-chat `fileStamp` verification unless
   * disabled or forced full canonical payload binding is requested.
   */
  async function readIndex(
    policy: ReadPolicy,
    preScanned?: PreScannedChatsDirectory,
  ): Promise<IndexedChatMeta[]> {
    const target = await indexPath();
    let parsed: unknown;
    try {
      parsed = JSON.parse(await readFile(target)) as unknown;
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") return recoverIndex(policy, false);
      if (error instanceof SyntaxError) return recoverIndex(policy, true);
      throw error;
    }
    if (!Array.isArray(parsed)) return recoverIndex(policy, true);
    const valid = parsed.filter(isValidMeta);
    if (valid.length !== parsed.length) return recoverIndex(policy, true, valid);

    if (deferStartupIndexVerification && !forcePayloadVerification && policy !== "pure") {
      const stamped = await readIndexWithFileStamps(valid, preScanned, policy);
      if (stamped !== null) return stamped;
    }

    const canonical = new Map<string, IndexedChatMeta>();
    const exclusiveMigrationTxIds = policy === "exclusive" ? new Set<string>() : undefined;
    try {
      // Schema validity is not existence or ownership. Bind every entry to its
      // exact same-ID payload and derive all list metadata from that validated
      // payload so a valid-looking stale index cannot expose a ghost title or
      // workspace.
      const metas = await mapWithConcurrency(valid, INDEX_SCAN_CONCURRENCY, async (indexed) => {
        const metadata = await readChatMetadataOnly(indexed.id, policy, exclusiveMigrationTxIds);
        if (!metadata || metadata.id !== indexed.id || !isValidMeta(metadata)) return null;
        return metadata;
      });
      for (const metadata of metas) {
        if (metadata) canonical.set(metadata.id, metadata);
      }
      const resolved = [...canonical.values()];
      if (
        JSON.stringify(resolved) !== JSON.stringify(valid) ||
        (exclusiveMigrationTxIds && exclusiveMigrationTxIds.size > 0)
      ) {
        // Operational payload errors escape before this point. A transient EIO
        // therefore leaves the valid index intact and retryable, without
        // quarantining it as corrupt.
        await writeIndex(resolved);
        if (exclusiveMigrationTxIds) {
          for (const txId of exclusiveMigrationTxIds) {
            await clearChatTransaction(txId);
          }
        }
      } else {
        memo = [...resolved];
        memoStamp = await currentIndexStamp();
      }
      forcePayloadVerification = false;
      indexPayloadVerified = true;
      return resolved.map((meta) => ({ ...meta }));
    } catch (error) {
      if (exclusiveMigrationTxIds && exclusiveMigrationTxIds.size > 0) {
        reconcileNeeded = true;
      }
      throw error;
    }
  }

  /** The verified index. Callers hold the index lock or run exclusively. */
  async function loadIndex(preScanned?: PreScannedChatsDirectory): Promise<IndexedChatMeta[]> {
    if (memo && !forcePayloadVerification) return memo.map((meta) => ({ ...meta }));
    return readIndex(exclusive ? "exclusive" : "pure", preScanned);
  }

  /**
   * Read the metadata projection directly. Unlike readIndex(), this deliberately
   * does not bind rows back to payload files: summary consumers must never turn
   * a list operation into N transcript reads. Normal mutations and the durable
   * transaction journal remain responsible for keeping the index authoritative.
   */
  async function loadSummaryIndexEntries(): Promise<IndexedChatMeta[]> {
    const stamp = !durability.readFile ? await currentIndexStamp() : null;
    if (stamp !== null && summaryMemo !== null && stamp === summaryMemoStamp) {
      return summaryMemo;
    }
    const target = await indexPath();
    let source: string;
    try {
      source = await readFile(target);
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") {
        const directory = path.dirname(target);
        let entries: Array<{
          isFile(): boolean;
          isSymbolicLink(): boolean;
          name: string;
        }>;
        try {
          entries = await fs.readdir(directory, { withFileTypes: true });
        } catch (directoryError) {
          if ((directoryError as NodeJS.ErrnoException).code === "ENOENT") return [];
          throw directoryError;
        }
        const hasUnindexedChatState = entries.some(
          (entry) =>
            entry.isFile() &&
            !entry.isSymbolicLink() &&
            (CHAT_TRANSACTION.test(entry.name) ||
              (entry.name !== INDEX &&
                !entry.name.startsWith(".") &&
                entry.name.endsWith(".json"))),
        );
        if (!hasUnindexedChatState) return [];
        throw new Error("The chat summary index is unavailable.");
      }
      throw error;
    }
    if (Buffer.byteLength(source, "utf8") > MAX_SUMMARY_INDEX_BYTES) {
      throw new Error("The chat summary index is too large.");
    }
    let parsed: unknown;
    try {
      parsed = JSON.parse(source) as unknown;
    } catch {
      throw new Error("The chat summary index is unavailable.");
    }
    if (
      !Array.isArray(parsed) ||
      parsed.length > MAX_SUMMARY_INDEX_ENTRIES ||
      !parsed.every(isValidMeta)
    ) {
      throw new Error("The chat summary index is unavailable.");
    }
    const ids = new Set<string>();
    for (const entry of parsed) {
      if (ids.has(entry.id)) throw new Error("The chat summary index is unavailable.");
      ids.add(entry.id);
    }
    let needsMigration = false;
    const migrated = parsed.map((entry) => {
      const nextWorkspaceId = entry.workspaceId ?? DEFAULT_WORKSPACE_ID;
      const nextSummaryRevision = chatSummaryRevision(entry);
      if (entry.workspaceId !== nextWorkspaceId || entry.summaryRevision !== nextSummaryRevision) {
        needsMigration = true;
        return {
          ...entry,
          workspaceId: nextWorkspaceId,
          summaryRevision: nextSummaryRevision,
        };
      }
      return entry;
    });
    // A bounded, metadata-only legacy migration. It enriches old rows without
    // opening payload files and makes subsequent summary reads constant-work.
    if (needsMigration) {
      await writeIndex(migrated);
      // These rows were not bound to payloads; verify before trusting them.
      invalidateIndexMemo();
    } else if (!durability.readFile && stamp !== null) {
      summaryMemo = migrated;
      summaryMemoById = null;
      summaryMemoStamp = stamp;
    }
    return migrated;
  }

  async function readSummaryIndex(): Promise<ChatMeta[]> {
    return (await loadSummaryIndexEntries()).map((entry) => publicChatMeta(entry));
  }

  async function readSummaryIndexEntry(id: string): Promise<ChatMeta | null> {
    const entries = await loadSummaryIndexEntries();
    if (summaryMemo === entries) {
      summaryMemoById ??= new Map(entries.map((entry) => [entry.id, entry]));
      const entry = summaryMemoById.get(id);
      return entry ? publicChatMeta(entry) : null;
    }
    const entry = entries.find((candidate) => candidate.id === id);
    return entry ? publicChatMeta(entry) : null;
  }

  async function removeFromIndexDurably(id: string): Promise<void> {
    await withIndexLock(async () => {
      const next = (await loadIndex()).filter((entry) => entry.id !== id);
      await writeIndexDurably(next, "chat-delete");
    });
  }

  /**
   * Read and validate the current `index.json` from disk without triggering
   * full recovery or quarantine. Used by lazy single-chat reconciliation when
   * `memoStamp` is stale so unrelated external `index.json` edits are preserved.
   */
  async function readCurrentIndexForMerge(): Promise<IndexedChatMeta[] | null> {
    let parsed: unknown;
    try {
      parsed = JSON.parse(await readFile(await indexPath())) as unknown;
    } catch {
      return null;
    }
    if (!Array.isArray(parsed) || !parsed.every(isValidMeta)) return null;
    return parsed as IndexedChatMeta[];
  }

  async function removeIndexedEntrySafely(id: string): Promise<void> {
    await withIndexLock(async () => {
      if (memo !== null) {
        const diskStamp = await currentIndexStamp().catch(() => "unreadable");
        const indexChangedExternally = diskStamp !== memoStamp;
        let base: IndexedChatMeta[];
        if (indexChangedExternally) {
          if (indexDirty || coalescedTxGen.size > 0) {
            reconcileNeeded = true;
            forcePayloadVerification = true;
            invalidateIndexMemo();
            return;
          }
          const current = await readCurrentIndexForMerge();
          if (!current) {
            forcePayloadVerification = true;
            invalidateIndexMemo();
            return;
          }
          base = current;
        } else {
          base = memo;
        }
        const next = base.filter((entry) => entry.id !== id);
        if (next.length !== base.length) {
          await writeIndex(next);
          if (indexChangedExternally) {
            forcePayloadVerification = true;
            indexPayloadVerified = false;
          }
          notifyChatRemoved(id);
        } else if (indexChangedExternally) {
          forcePayloadVerification = true;
          invalidateIndexMemo();
        }
        return;
      }
      const index = await loadIndex();
      const next = index.filter((entry) => entry.id !== id);
      if (next.length !== index.length) {
        await writeIndex(next);
        notifyChatRemoved(id);
      }
    });
  }

  async function quarantinePayload(id: string, policy: ReadPolicy): Promise<void> {
    deleteChatCache(id);
    const payload = await chatPath(id);
    const directory = path.dirname(payload);
    const quarantine = path.join(directory, `.${path.basename(payload)}.${randomUUID()}.corrupt`);
    try {
      await fs.rename(payload, quarantine);
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") return;
      throw error;
    }
    if (quarantinedIds !== null) quarantinedIds.add(id);
    await syncDirectoryDurably(directory);
    await refreshKnownChatsDirStamp(directory);
    durability.onQuarantine?.();
    if (policy === "owner") {
      await removeIndexedEntrySafely(id);
    }
  }

  async function countQuarantinedPayloads(): Promise<number> {
    try {
      const entries = await fs.readdir(await resolveChatsDir());
      return entries.filter((name) => QUARANTINED_PAYLOAD.test(name)).length;
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") return 0;
      throw error;
    }
  }

  /** Whether an earlier read set aside unreadable bytes for this chat ID. */
  async function hasQuarantinedPayload(id: string): Promise<boolean> {
    await chatPath(id);
    const directory = await resolveChatsDir();
    const dirStamp = await statStamp(directory);
    if (dirStamp === null) {
      quarantinedIds = new Set();
      knownChatsDirStamp = null;
      return false;
    }
    if (quarantinedIds !== null && knownChatsDirStamp === dirStamp) {
      return quarantinedIds.has(id);
    }
    try {
      const entries = await fs.readdir(directory);
      const found = new Set<string>();
      for (const name of entries) {
        const match = QUARANTINED_PAYLOAD.exec(name);
        if (match) found.add(match[1]!);
      }
      quarantinedIds = found;
      knownChatsDirStamp = dirStamp;
      return found.has(id);
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") {
        quarantinedIds = new Set();
        knownChatsDirStamp = null;
        return false;
      }
      throw error;
    }
  }

  async function readValidatedRawChat(id: string, policy: ReadPolicy): Promise<Chat | null> {
    let data: string;
    try {
      data = await readFile(await chatPath(id));
    } catch (error) {
      deleteChatCache(id);
      if ((error as NodeJS.ErrnoException).code === "ENOENT") return null;
      // An unreadable payload means the verified index may be wrong too; the
      // next index read re-verifies against disk and surfaces the failure.
      if (policy === "owner") {
        forcePayloadVerification = true;
        invalidateIndexMemo();
      }
      throw error;
    }
    let parsed: unknown;
    try {
      parsed = JSON.parse(data) as unknown;
    } catch (error) {
      if (!(error instanceof SyntaxError)) throw error;
      // Torn or garbled bytes: move them aside intact rather than leaving a
      // file a later same-ID write could replace.
      if (policy !== "pure") await quarantinePayload(id, policy);
      else deleteChatCache(id);
      return null;
    }
    if (
      parsed !== null &&
      typeof parsed === "object" &&
      !Array.isArray(parsed) &&
      Object.prototype.hasOwnProperty.call(parsed, "forkedFrom")
    ) {
      // Lineage is display-only provenance: a damaged value is dropped rather
      // than hiding the whole transcript.
      const record = parsed as Record<string, unknown>;
      const lineage = parseChatForkLineageV1(record.forkedFrom);
      if (lineage) record.forkedFrom = lineage;
      else delete record.forkedFrom;
    }
    if (
      parsed !== null &&
      typeof parsed === "object" &&
      !Array.isArray(parsed) &&
      Object.prototype.hasOwnProperty.call(parsed, "startedBy")
    ) {
      // Like fork lineage: a damaged "started by" is dropped, never the transcript.
      const record = parsed as Record<string, unknown>;
      const startedBy = parseChatStartedByV1(record.startedBy);
      if (startedBy) record.startedBy = startedBy;
      else delete record.startedBy;
    }
    if (
      parsed !== null &&
      typeof parsed === "object" &&
      !Array.isArray(parsed) &&
      Object.prototype.hasOwnProperty.call(parsed, "ephemeral") &&
      (parsed as Record<string, unknown>).ephemeral !== true
    ) {
      delete (parsed as Record<string, unknown>).ephemeral;
    }
    if (
      parsed !== null &&
      typeof parsed === "object" &&
      !Array.isArray(parsed) &&
      Object.prototype.hasOwnProperty.call(parsed, "designMode") &&
      (parsed as Record<string, unknown>).designMode !== true
    ) {
      // A layout preference only: anything but a literal true reads as off.
      delete (parsed as Record<string, unknown>).designMode;
    }
    if (
      parsed !== null &&
      typeof parsed === "object" &&
      !Array.isArray(parsed) &&
      Object.prototype.hasOwnProperty.call(parsed, "thinkingLevel") &&
      !isGenerationThinkingLevel((parsed as Record<string, unknown>).thinkingLevel)
    ) {
      // An unknown effort falls back to the model's saved level, never the transcript.
      delete (parsed as Record<string, unknown>).thinkingLevel;
    }
    const messages = (parsed as { messages?: unknown } | null)?.messages;
    if (
      policy !== "pure" &&
      (parsed === null ||
        typeof parsed !== "object" ||
        Array.isArray(parsed) ||
        !Array.isArray(messages))
    ) {
      await quarantinePayload(id, policy);
      return null;
    }
    if (
      !isValidMeta(parsed) ||
      parsed.id !== id ||
      !Array.isArray(messages) ||
      !messages.every(
        (message) => message !== null && typeof message === "object" && !Array.isArray(message),
      )
    ) {
      deleteChatCache(id);
      return null;
    }
    return parsed as unknown as Chat;
  }

  async function readChatMetadataOnly(
    id: string,
    policy: ReadPolicy,
    exclusiveMigrationTxIds?: Set<string>,
  ): Promise<IndexedChatMeta | null> {
    const targetPath = await chatPath(id);
    const beforeStat = await statPayloadFile(targetPath);
    if (!durability.readFile) {
      if (beforeStat === null) {
        deleteChatCache(id);
        return null;
      }
      if (beforeStat.isRegularFile) {
        const cached = chatCache.get(id);
        if (cached && cached.stamp === beforeStat.cacheStamp) {
          return indexedMetaOf(cached.chat, beforeStat.fileStamp);
        }
      }
    }
    const chat = await readValidatedRawChat(id, policy);
    if (!chat) return null;
    const providerId = await resolveProviderId(chat.providerId);
    const migratedProvider = providerId !== chat.providerId;
    if (migratedProvider) chat.providerId = providerId;
    let privacyMigrationRequired = false;
    let preview: string | undefined;
    let lastAssistant:
      | Pick<ChatMessage, "id" | "role" | "createdAt" | "providerFailure" | "timeline">
      | undefined;
    let lastAssistantSequence = -1;
    for (let i = chat.messages.length - 1; i >= 0; i--) {
      const message = chat.messages[i]!;
      const assistant = message.role === "assistant";
      if (assistant) {
        const pi =
          message.pi && typeof message.pi === "object" && !Array.isArray(message.pi)
            ? (message.pi as unknown as Record<string, unknown>)
            : undefined;
        if (
          pi &&
          (Object.prototype.hasOwnProperty.call(pi, "diagnostics") ||
            Object.prototype.hasOwnProperty.call(pi, "errorMessage"))
        ) {
          privacyMigrationRequired = true;
        }
        const providerFailure =
          parseProviderFailureV1(message.providerFailure) ??
          providerFailureFromLegacyPiMessage(message.pi);
        if (!providerFailuresMatch(message.providerFailure, providerFailure)) {
          privacyMigrationRequired = true;
        }
        if (privacyMigrationRequired && policy !== "pure") {
          const migrated = await readChat(id, policy, { exclusiveMigrationTxIds });
          if (!migrated) return null;
          const afterStat = await statPayloadFile(targetPath).catch(() => null);
          return indexedMetaOf(migrated, afterStat?.fileStamp);
        }
        if (
          lastAssistant === undefined &&
          Number.isSafeInteger(message.createdAt) &&
          message.createdAt >= 0
        ) {
          const normalized = {
            id: message.id,
            role: message.role,
            content: typeof message.content === "string" ? message.content : "",
            createdAt: message.createdAt,
            ...parseStoredMessageFields(message, { includeFromLeadChat: true }),
            providerFailure,
          } as ChatMessage;
          if (isEligibleLastAssistant(normalized)) {
            lastAssistant = normalized;
            lastAssistantSequence = i;
          }
        }
      }
      if (
        preview === undefined &&
        (message.role === "user" || message.role === "assistant") &&
        typeof message.content === "string" &&
        message.content.trim().length > 0
      ) {
        preview = message.content;
      }
    }
    if (migratedProvider && policy !== "pure") {
      const migrated = await readChat(id, policy, { exclusiveMigrationTxIds });
      if (!migrated) return null;
      const afterStat = await statPayloadFile(targetPath).catch(() => null);
      const nextStamp =
        afterStat?.isRegularFile && afterStat.fileStamp !== beforeStat?.fileStamp
          ? afterStat.fileStamp
          : undefined;
      return indexedMetaOf(migrated, nextStamp);
    }
    const meta = buildChatMeta(chat, preview, lastAssistant, lastAssistantSequence);
    return beforeStat?.fileStamp ? { ...meta, fileStamp: beforeStat.fileStamp } : meta;
  }

  async function reconcileMissingFromUnverifiedIndex(id: string): Promise<void> {
    if (indexPayloadVerified || memo === null || !memo.some((entry) => entry.id === id)) return;
    await removeIndexedEntrySafely(id);
  }

  async function reconcileChatWithUnverifiedIndex(
    chat: Chat,
    fileStamp: string | undefined,
  ): Promise<void> {
    if (indexPayloadVerified || memo === null) return;
    const indexed = memo.find((entry) => entry.id === chat.id);
    if (!indexed) return;
    const expected = indexedMetaOf(chat, fileStamp);
    if (JSON.stringify(indexed) === JSON.stringify(expected)) return;
    await withIndexLock(async () => {
      if (indexPayloadVerified || memo === null) return;
      const diskStamp = await currentIndexStamp().catch(() => "unreadable");
      const indexChangedExternally = diskStamp !== memoStamp;
      let base: IndexedChatMeta[];
      if (indexChangedExternally) {
        if (indexDirty || coalescedTxGen.size > 0) {
          reconcileNeeded = true;
          forcePayloadVerification = true;
          invalidateIndexMemo();
          return;
        }
        const current = await readCurrentIndexForMerge();
        if (!current) {
          forcePayloadVerification = true;
          invalidateIndexMemo();
          return;
        }
        base = current;
      } else {
        base = memo;
      }
      const idx = base.findIndex((entry) => entry.id === chat.id);
      if (idx < 0) {
        if (indexChangedExternally) {
          forcePayloadVerification = true;
          invalidateIndexMemo();
        }
        return;
      }
      if (JSON.stringify(base[idx]) !== JSON.stringify(expected)) {
        const next = base.map((entry, i) => (i === idx ? expected : entry));
        await writeIndex(next);
        if (indexChangedExternally) {
          forcePayloadVerification = true;
          indexPayloadVerified = false;
        }
      } else if (indexChangedExternally) {
        forcePayloadVerification = true;
        invalidateIndexMemo();
      }
    });
  }

  async function readChat(
    id: string,
    policy: ReadPolicy,
    options?: {
      cloneCached?: boolean;
      reconcileUnverifiedIndex?: boolean;
      exclusiveMigrationTxIds?: Set<string>;
      hasExistingTransaction?: boolean;
    },
  ): Promise<Chat | null> {
    const shouldReconcile = policy === "owner" && options?.reconcileUnverifiedIndex === true;
    const targetPath = await chatPath(id);
    const fileStat = await statPayloadFile(targetPath);
    if (!durability.readFile) {
      if (fileStat === null) {
        deleteChatCache(id);
        if (shouldReconcile) await reconcileMissingFromUnverifiedIndex(id);
        return null;
      }
      if (fileStat.isRegularFile) {
        const cached = chatCache.get(id);
        if (cached && cached.stamp === fileStat.cacheStamp) {
          chatCache.delete(id);
          chatCache.set(id, cached);
          if (cached.oversized) scheduleOversizedCacheEviction(id);
          if (shouldReconcile) {
            await reconcileChatWithUnverifiedIndex(cached.chat, fileStat.fileStamp);
          }
          return options?.cloneCached === false ? cached.chat : structuredClone(cached.chat);
        }
      }
    }
    const chat = await readValidatedRawChat(id, policy);
    if (!chat) {
      if (shouldReconcile) await reconcileMissingFromUnverifiedIndex(id);
      return null;
    }
    const providerId = await resolveProviderId(chat.providerId);
    const migratedProvider = providerId !== chat.providerId;
    if (migratedProvider) chat.providerId = providerId;
    let privacyMigrationRequired = false;
    chat.messages = chat.messages.map((message) => {
      const assistant = message.role === "assistant";
      const providerFailure = assistant
        ? (parseProviderFailureV1(message.providerFailure) ??
          providerFailureFromLegacyPiMessage(message.pi))
        : undefined;
      if (assistant) {
        const pi =
          message.pi && typeof message.pi === "object" && !Array.isArray(message.pi)
            ? (message.pi as unknown as Record<string, unknown>)
            : undefined;
        if (
          pi &&
          (Object.prototype.hasOwnProperty.call(pi, "diagnostics") ||
            Object.prototype.hasOwnProperty.call(pi, "errorMessage"))
        ) {
          privacyMigrationRequired = true;
        }
        if (!providerFailuresMatch(message.providerFailure, providerFailure)) {
          privacyMigrationRequired = true;
        }
      }
      return {
        id: message.id,
        role: message.role,
        content: message.content,
        createdAt: message.createdAt,
        model: message.model,
        ...parseStoredMessageFields(message, { includeFromLeadChat: true }),
        ...parseStoredAssistantProtocol(message),
        providerFailure,
        // Only a blocked prompt carries the key, so unmarked messages keep their old shape.
        ...hookBlockedField(message),
      };
    });
    let migratedPersisted = false;
    if (policy !== "pure") {
      if (privacyMigrationRequired) {
        if (policy === "exclusive" && options?.exclusiveMigrationTxIds) {
          chat.summaryRevision = newChatSummaryRevision();
          await beginChatTransaction(chat.id);
          await writeChatPayload(chat);
          options.exclusiveMigrationTxIds.add(chat.id);
        } else if (policy === "exclusive" && options?.hasExistingTransaction) {
          chat.summaryRevision = newChatSummaryRevision();
          await writeChatPayload(chat);
        } else {
          await writeChatAndMeta(chat);
        }
        migratedPersisted = true;
      } else if (migratedProvider) {
        if (policy === "exclusive" && options?.exclusiveMigrationTxIds) {
          migratedPersisted = await (async () => {
            chat.summaryRevision = newChatSummaryRevision();
            await beginChatTransaction(chat.id);
            await writeChatPayload(chat);
            options.exclusiveMigrationTxIds!.add(chat.id);
            return true;
          })().catch(() => {
            reconcileNeeded = true;
            return false;
          });
        } else if (policy === "exclusive" && options?.hasExistingTransaction) {
          migratedPersisted = await (async () => {
            chat.summaryRevision = newChatSummaryRevision();
            await writeChatPayload(chat);
            return true;
          })().catch(() => false);
        } else {
          migratedPersisted = await writeChatAndMeta(chat).then(
            () => true,
            () => false,
          );
        }
      }
    }
    if (shouldReconcile && !migratedPersisted) {
      await reconcileChatWithUnverifiedIndex(chat, fileStat?.fileStamp);
    }
    if (!durability.readFile && !migratedPersisted && fileStat?.isRegularFile) {
      if (policy !== "pure" || (!privacyMigrationRequired && !migratedProvider)) {
        touchChatCache(id, fileStat.cacheStamp, chat);
      }
    }
    return chat;
  }

  /** Read-modify-write one chat's Computer Use access fields under its lock. */
  async function updateComputerUseAccess(id: string, mutate: (chat: Chat) => void): Promise<Chat> {
    return shared([id], true, async () => {
      const chat = await readChat(id, "owner");
      if (!chat) throw new Error(`Chat ${id} not found`);
      const before = [chat.computerUseAllowed, chat.computerUsePendingContinue];
      mutate(chat);
      if (before[0] !== chat.computerUseAllowed || before[1] !== chat.computerUsePendingContinue) {
        await writeChatAndMeta(chat);
      }
      return chat;
    });
  }

  /** Low-level payload writer. Only `writeChatAndMeta` (and exclusive migration) may call it. */
  async function writeChatPayload(
    chat: Chat,
    beforeRename: () => void = () => undefined,
  ): Promise<string | undefined> {
    const target = await chatPath(chat.id);
    const directory = path.dirname(target);
    const staged = path.join(directory, `.${path.basename(target)}.${randomUUID()}.chat-write.tmp`);
    let fileStamp: string | undefined;
    try {
      const stored = await withStoredImages(chat);
      // Compact JSON: indentation roughly doubled base64-heavy payloads.
      // Older indented files still parse.
      await writeExclusiveFileAndSync(staged, JSON.stringify(stored));
      beforeRename();
      deleteChatCache(chat.id);
      await fs.rename(staged, target);
      await syncDirectoryDurably(directory);
      chat.messages = stored.messages;
      const nextStat = await statPayloadFile(target).catch(() => null);
      if (nextStat?.isRegularFile) {
        if (!durability.readFile) {
          touchChatCache(chat.id, nextStat.cacheStamp, chat);
        }
        fileStamp = nextStat.fileStamp;
      }
      await refreshKnownChatsDirStamp(directory);
    } finally {
      await removeStagedFileDurably(staged, directory);
    }
    return fileStamp;
  }

  /**
   * The chat as written to disk and returned from writes: each image's bytes go
   * to the image store (before the chat file that names them) and the chat keeps
   * only `sha256`, `width` and `height`. Caller-owned attachment objects are
   * cloned before reaching here, so their shape is never mutated.
   */
  async function withStoredImages(chat: Chat): Promise<Chat> {
    let messages: ChatMessage[] | null = null;
    for (let messageIndex = 0; messageIndex < chat.messages.length; messageIndex++) {
      const message = chat.messages[messageIndex]!;
      const sourceAttachments = message.attachments;
      if (!sourceAttachments || sourceAttachments.length === 0) {
        if (messages) messages.push(message);
        continue;
      }
      let nextAttachments: Attachment[] | null = null;
      let hasImage = false;
      for (let attachmentIndex = 0; attachmentIndex < sourceAttachments.length; attachmentIndex++) {
        const attachment = sourceAttachments[attachmentIndex]!;
        if (attachment.kind !== "image" && attachment.kind !== "document") {
          if (nextAttachments) nextAttachments.push(attachment);
          continue;
        }
        hasImage = true;
        let reference = attachment;
        let attachmentChanged = false;
        if (attachment.data !== undefined) {
          const sha256 = await images.put(Buffer.from(attachment.data, "base64"));
          rememberImageHash(attachment, sha256);
          const pixels =
            attachment.kind === "image"
              ? imagePixelSize(attachment.mimeType, attachment.data)
              : undefined;
          const { data: _bytes, url: _link, ...rest } = attachment;
          reference = {
            ...rest,
            sha256,
            ...(pixels ? { width: pixels.width, height: pixels.height } : {}),
          };
          attachmentChanged = true;
        } else if ("url" in attachment) {
          const { url: _link, ...rest } = attachment;
          reference = rest;
          attachmentChanged = true;
        }
        if (reference.sha256) imageReferencedAt.set(reference.sha256, Date.now());
        if (attachmentChanged) {
          if (!nextAttachments) {
            nextAttachments = sourceAttachments.slice(0, attachmentIndex);
          }
          nextAttachments.push(reference);
        } else if (nextAttachments) {
          nextAttachments.push(attachment);
        }
      }
      if (hasImage && nextAttachments) {
        if (!messages) {
          messages = chat.messages.slice(0, messageIndex);
        }
        messages.push({ ...message, attachments: nextAttachments });
      } else if (messages) {
        messages.push(message);
      }
    }
    return messages ? { ...chat, messages } : chat;
  }

  /**
   * Fill in the bytes of every stored image, in place, in the exact shape an
   * image had before images became files (`sha256`, `width` and `height` move
   * to a private side table). An image whose file is missing or damaged keeps
   * its reference and no `data`; it is reported once per hash.
   */
  async function withImageData<T extends Chat | null>(chat: T): Promise<T> {
    if (!chat) return chat;
    const pending = chat.messages.flatMap((message) =>
      (message.attachments ?? []).filter(
        (attachment) =>
          (attachment.kind === "image" || attachment.kind === "document") &&
          attachment.data === undefined &&
          attachment.sha256,
      ),
    );
    let next = 0;
    const worker = async () => {
      while (next < pending.length) {
        const attachment = pending[next++]!;
        const sha256 = attachment.sha256!;
        const bytes = await images.read(sha256, attachment.size).catch(() => undefined);
        if (!bytes) {
          if (!reportedMissingImages.has(sha256)) {
            reportedMissingImages.add(sha256);
            durability.onImageUnavailable?.();
          }
          continue;
        }
        attachment.data = bytes.toString("base64");
        delete attachment.sha256;
        delete attachment.width;
        delete attachment.height;
        rememberImageHash(attachment, sha256);
      }
    };
    await Promise.all(
      Array.from({ length: Math.min(IMAGE_READ_CONCURRENCY, pending.length) }, worker),
    );
    return chat;
  }

  /**
   * Every image hash named by any file in the chats folder: chats, their
   * staged writes and quarantined payloads alike, so a chat that cannot be
   * parsed today still keeps its images. Undefined when a file could not be
   * read, which cancels the sweep.
   */
  async function referencedImageHashes(directory: string): Promise<Set<string> | undefined> {
    const entries = (await fs.readdir(directory, { withFileTypes: true })).filter((entry) =>
      entry.isFile(),
    );
    const referenced = new Set<string>();
    const liveFiles = new Set<string>();
    let failed = false;

    await mapWithConcurrency(
      entries,
      INDEX_SCAN_CONCURRENCY,
      async (entry) => {
        const file = path.join(directory, entry.name);
        liveFiles.add(file);
        let stat: import("node:fs").BigIntStats;
        try {
          stat = await lstatChatFile(file);
        } catch (error) {
          if ((error as NodeJS.ErrnoException).code === "ENOENT") {
            referencedImageHashCache.delete(file);
            return;
          }
          referencedImageHashCache.delete(file);
          failed = true;
          return;
        }
        if (!stat.isFile()) {
          referencedImageHashCache.delete(file);
          failed = true;
          return;
        }
        const stamp = `${stat.dev}:${stat.ino}:${stat.mode}:${stat.size}:${stat.mtimeNs}:${stat.ctimeNs}`;
        const cached = referencedImageHashCache.get(file);
        if (cached && cached.stamp === stamp) {
          for (const hash of cached.hashes) referenced.add(hash);
          return;
        }
        let buf: Buffer;
        try {
          buf = await fs.readFile(file);
        } catch (error) {
          referencedImageHashCache.delete(file);
          if ((error as NodeJS.ErrnoException).code === "ENOENT") return;
          failed = true;
          return;
        }
        let hashes: readonly string[] = EMPTY_IMAGE_HASHES;
        if (buf.indexOf(STORED_IMAGE_HASH_NEEDLE) !== -1) {
          const text = buf.toString("utf-8");
          let found: Set<string> | undefined;
          for (const match of text.matchAll(STORED_IMAGE_HASH)) {
            (found ??= new Set()).add(match[1]!);
          }
          if (found) hashes = Array.from(found);
        }
        for (const hash of hashes) referenced.add(hash);
        referencedImageHashCache.delete(file);
        referencedImageHashCache.set(file, { stamp, hashes });
        while (referencedImageHashCache.size > REFERENCED_IMAGE_HASH_CACHE_LIMIT) {
          referencedImageHashCache.delete(referencedImageHashCache.keys().next().value!);
        }
      },
      () => failed,
    );

    if (failed) return undefined;
    for (const file of referencedImageHashCache.keys()) {
      if (path.dirname(file) === directory && !liveFiles.has(file)) {
        referencedImageHashCache.delete(file);
      }
    }
    return referenced;
  }

  /** Present while a deleted or cleared chat may have left unused image files behind. */
  async function sweepMarkerPath(): Promise<string> {
    return path.join(await resolveChatsDir(), CHAT_IMAGES_DIRECTORY, IMAGE_SWEEP_MARKER);
  }

  async function markImageSweepNeeded(): Promise<void> {
    const marker = await sweepMarkerPath();
    try {
      // Unique per write, so a sweep only ever clears the very mark it read.
      await fs.writeFile(marker, `${Date.now()} ${randomUUID()}`, { mode: 0o600 });
    } catch (error) {
      // No images folder means no image files to clean up.
      if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
    }
  }

  async function sweepUnusedImages(
    options: { onlyWhenNeeded?: boolean } = {},
  ): Promise<{ removed: number; nextDueInMs?: number; incomplete?: true }> {
    const directory = await resolveChatsDir();
    const marker = path.join(directory, CHAT_IMAGES_DIRECTORY, IMAGE_SWEEP_MARKER);
    let mark: string | undefined;
    try {
      mark = await fs.readFile(marker, "utf-8");
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
    }
    if (options.onlyWhenNeeded && mark === undefined) return { removed: 0 };
    const startedAt = Date.now();
    const result = await images.sweep(() => referencedImageHashes(directory), {
      graceMs: imageSweepGraceMs,
      isProtected: (sha256) =>
        Date.now() - (imageReferencedAt.get(sha256) ?? -Infinity) < imageSweepGraceMs,
    });
    // A chat file could not be read, so nothing is known to be unused yet.
    if (result.incomplete) {
      return mark === undefined ? { removed: 0 } : { removed: 0, incomplete: true };
    }
    for (const [sha256, at] of imageReferencedAt) {
      if (startedAt - at >= imageSweepGraceMs) imageReferencedAt.delete(sha256);
    }
    // Keep the marker while potentially unused files wait out their grace
    // (including recent or protected images skipped before scanning chats,
    // which clear on the follow-up sweep once they leave grace), or when a
    // delete marked it again during this sweep.
    if (mark !== undefined && result.deferred === 0) {
      const current = await fs.readFile(marker, "utf-8").catch(() => undefined);
      if (current === mark) await fs.rm(marker, { force: true });
    }
    return result.nextDueInMs === undefined
      ? { removed: result.removed }
      : { removed: result.removed, nextDueInMs: result.nextDueInMs };
  }

  /**
   * Sweep unused image files after `imageSweepDelayMs` (restarting the wait on
   * each call), only when a deleted or cleared chat left a marker behind.
   * While unused files wait out their grace, sweep again once the first of
   * them is due.
   */
  function scheduleImageSweep(afterMs?: number): void {
    const delay = durability.imageSweepDelayMs;
    if (delay === undefined) return;
    if (imageSweepTimer) clearTimeout(imageSweepTimer);
    imageSweepTimer = setTimeout(() => {
      imageSweepTimer = undefined;
      if (imageSweepRunning) {
        scheduleImageSweep();
        return;
      }
      imageSweepRunning = sweepUnusedImages({ onlyWhenNeeded: true })
        .catch((): { removed: number; nextDueInMs?: number; incomplete?: true } => ({
          removed: 0,
          incomplete: true,
        }))
        .then((result) => {
          imageSweepRunning = undefined;
          // A sweep that could not finish keeps its marker; try again later,
          // waiting twice as long each time (up to an hour).
          imageSweepRetryMs = result.incomplete
            ? Math.min(
                Math.max(delay, (imageSweepRetryMs ?? delay / 2) * 2),
                IMAGE_SWEEP_MAX_RETRY_MS,
              )
            : undefined;
          const nextDueInMs = imageSweepRetryMs ?? result.nextDueInMs;
          // A later request already restarted the wait; never sweep sooner than the usual delay.
          if (nextDueInMs !== undefined && !imageSweepTimer) {
            scheduleImageSweep(Math.max(delay, nextDueInMs));
          }
          return result;
        });
    }, afterMs ?? delay);
    imageSweepTimer.unref?.();
  }

  async function afterChatImagesDropped(): Promise<void> {
    await markImageSweepNeeded().catch(() => undefined);
    scheduleImageSweep();
  }

  function newId(): string {
    return `${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 8)}`;
  }

  function isEligibleLastAssistant(
    message: Pick<
      ChatMessage,
      | "role"
      | "content"
      | "attachments"
      | "htmlArtifacts"
      | "uiVisuals"
      | "appPanels"
      | "appProposals"
      | "providerFailure"
      | "timeline"
      | "createdAt"
    >,
  ): boolean {
    return (
      message.role === "assistant" &&
      (message.content.trim().length > 0 ||
        (message.attachments?.length ?? 0) > 0 ||
        (message.htmlArtifacts?.length ?? 0) > 0 ||
        (message.uiVisuals?.length ?? 0) > 0 ||
        (message.appPanels?.length ?? 0) > 0 ||
        (message.appProposals?.length ?? 0) > 0 ||
        // A failed turn is news even when it produced nothing visible.
        isFailedAssistantTurn(message)) &&
      Number.isSafeInteger(message.createdAt) &&
      message.createdAt >= 0
    );
  }

  function buildChatMeta(
    chat: Chat,
    preview: string | undefined,
    lastAssistant:
      | Pick<ChatMessage, "id" | "role" | "createdAt" | "providerFailure" | "timeline">
      | undefined,
    lastAssistantSequence: number,
  ): ChatMeta {
    const lastAssistantAt = lastAssistant?.createdAt;
    const boundedPreview =
      preview === undefined ? undefined : sliceCodePoints(preview, MAX_CHAT_META_PREVIEW_CHARS);
    return {
      id: chat.id,
      title: chat.title,
      workspaceId: chat.workspaceId ?? DEFAULT_WORKSPACE_ID,
      ...(chat.botId ? { botId: chat.botId } : {}),
      ...(chat.owner ? { owner: chat.owner } : {}),
      providerId: chat.providerId,
      model: chat.model,
      ...(chat.thinkingLevel ? { thinkingLevel: chat.thinkingLevel } : {}),
      ...(boundedPreview ? { preview: boundedPreview } : {}),
      summaryRevision: chatSummaryRevision(chat),
      ...(lastAssistant !== undefined && lastAssistantAt !== undefined
        ? { lastAssistantAt, lastAssistantSequence, lastAssistantMessageId: lastAssistant.id }
        : {}),
      ...(lastAssistant && isFailedAssistantTurn(lastAssistant)
        ? { lastAssistantFailed: true }
        : {}),
      ...(chat.forkedFrom ? { forkedFrom: indexedForkLineage(chat.forkedFrom) } : {}),
      ...(chat.startedBy ? { startedBy: chat.startedBy } : {}),
      ...(chat.ephemeral === true ? { ephemeral: true as const } : {}),
      ...(chat.designMode === true ? { designMode: true as const } : {}),
      createdAt: chat.createdAt,
      updatedAt: chat.updatedAt,
    };
  }

  function metaOf(chat: Chat): ChatMeta {
    let preview: string | undefined;
    let lastAssistant: ChatMessage | undefined;
    let lastAssistantSequence = -1;
    for (let i = chat.messages.length - 1; i >= 0; i--) {
      const message = chat.messages[i]!;
      if (
        preview === undefined &&
        (message.role === "user" || message.role === "assistant") &&
        message.content.trim().length > 0
      ) {
        preview = message.content;
      }
      if (lastAssistant === undefined && isEligibleLastAssistant(message)) {
        lastAssistant = message;
        lastAssistantSequence = i;
      }
      if (preview !== undefined && lastAssistant !== undefined) break;
    }
    return buildChatMeta(chat, preview, lastAssistant, lastAssistantSequence);
  }

  function indexedMetaOf(chat: Chat, fileStamp?: string): IndexedChatMeta {
    const meta = metaOf(chat);
    return fileStamp ? { ...meta, fileStamp } : meta;
  }

  /** The index keeps a summary's state, not its text; only the transcript needs that. */
  function indexedForkLineage(lineage: ChatForkLineageV1): ChatForkLineageV1 {
    if (!lineage.summary) return lineage;
    const { state, afterMessageId } = lineage.summary;
    return { ...lineage, summary: { state, afterMessageId } };
  }

  /** Patch only this chat's entry; never re-read other transcripts. */
  async function updateMeta(chat: Chat, fileStamp?: string): Promise<void> {
    await withIndexLock(async () => {
      const index = await loadIndex();
      const idx = index.findIndex((entry) => entry.id === chat.id);
      const next = indexedMetaOf(chat, fileStamp);
      if (idx >= 0) index[idx] = next;
      else index.push(next);
      await writeIndex(index);
    });
  }

  function scheduleIndexFlush(): void {
    if (indexFlushTimer !== undefined) return;
    indexFlushTimer = setTimeout(() => {
      indexFlushTimer = undefined;
      void flushCoalescedIndex().catch(() => {
        // Transaction markers remain on disk and reconcileNeeded is set on failure.
      });
    }, indexFlushDelayMs);
    indexFlushTimer.unref?.();
  }

  async function clearTrackedTransaction(id: string): Promise<void> {
    const clearPromise = clearChatTransaction(id).finally(() => {
      if (inFlightTxClears.get(id) === clearPromise) {
        inFlightTxClears.delete(id);
      }
    });
    inFlightTxClears.set(id, clearPromise);
    await clearPromise;
  }

  async function flushCoalescedIndex(): Promise<void> {
    if (indexFlushTimer !== undefined) {
      clearTimeout(indexFlushTimer);
      indexFlushTimer = undefined;
    }
    while (inFlightIndexFlush) {
      await inFlightIndexFlush.catch(() => undefined);
    }
    if (!indexDirty && coalescedTxGen.size === 0) return;
    const run = withIndexLock(async () => {
      if (!indexDirty && coalescedTxGen.size === 0) return;
      const snapshot = [...coalescedTxGen.entries()];
      const index = await loadIndex();
      indexDirty = false;
      try {
        await writeIndex(index);
      } catch (error) {
        indexDirty = true;
        reconcileNeeded = true;
        throw error;
      }
      for (const [id, gen] of snapshot) {
        if (coalescedTxGen.get(id) === gen) {
          coalescedTxGen.delete(id);
          await clearTrackedTransaction(id);
        }
      }
    }).finally(() => {
      if (inFlightIndexFlush === run) inFlightIndexFlush = null;
    });
    inFlightIndexFlush = run;
    await run;
    if (indexDirty) {
      await flushCoalescedIndex();
    }
  }

  /** Patch in-memory index and schedule a coalesced durable write to `index.json`. */
  async function scheduleMetaUpdate(chat: Chat, fileStamp?: string): Promise<void> {
    await withIndexLock(async () => {
      const index = await loadIndex();
      const idx = index.findIndex((entry) => entry.id === chat.id);
      const next = indexedMetaOf(chat, fileStamp);
      if (idx >= 0) index[idx] = next;
      else index.push(next);
      memo = index;
      coalescedTxGen.set(chat.id, (coalescedTxGen.get(chat.id) ?? 0) + 1);
      indexDirty = true;
      scheduleIndexFlush();
    });
  }

  /**
   * The only committed chat payload write path. It rotates `summaryRevision`
   * before serializing so every persisted change to a projected field changes
   * the Remote projection cache key (`chatCacheKey` in aiden-remote-chats.ts),
   * and updates the summary index so payload and metadata carry the same token.
   * Do not add a payload writer that skips either step.
   */
  async function writeChatAndMeta(
    chat: Chat,
    beforeRename: () => void = () => undefined,
    options: { coalesceIndex?: boolean } = {},
  ): Promise<void> {
    chat.summaryRevision = newChatSummaryRevision();
    try {
      await beginChatTransaction(chat.id);
      const fileStamp = await writeChatPayload(chat, beforeRename);
      if (options.coalesceIndex && indexFlushDelayMs > 0) {
        await scheduleMetaUpdate(chat, fileStamp);
      } else {
        await updateMeta(chat, fileStamp);
        coalescedTxGen.delete(chat.id);
        await clearTrackedTransaction(chat.id);
      }
    } catch (error) {
      // A marker may remain; reconcile it before the next operation.
      coalescedTxGen.delete(chat.id);
      reconcileNeeded = true;
      throw error;
    }
  }

  async function reconcileChatTransactions(scanned?: ChatsDirectoryScan): Promise<void> {
    const dirScan = scanned ?? (await scanChatsDirectory(await resolveChatsDir()));
    const { transactionIds, diskPayloadIds } = dirScan;
    if (transactionIds.length === 0) return;

    const index = await loadIndex({
      diskPayloadIds,
      pendingTxIds: new Set(transactionIds),
    });
    let changed = false;
    for (const id of transactionIds) {
      const chat = await readChat(id, "exclusive", { hasExistingTransaction: true });
      const indexPosition = index.findIndex((entry) => entry.id === id);
      if (!chat || chat.id !== id) {
        if (indexPosition >= 0) {
          index.splice(indexPosition, 1);
          changed = true;
        }
        continue;
      }
      const stat = await statPayloadFile(await chatPath(id)).catch(() => null);
      const nextMeta = indexedMetaOf(chat, stat?.fileStamp);
      if (indexPosition < 0 || JSON.stringify(index[indexPosition]) !== JSON.stringify(nextMeta)) {
        if (indexPosition < 0) index.push(nextMeta);
        else index[indexPosition] = nextMeta;
        changed = true;
      }
    }
    if (changed) await writeIndex(index);
    for (const id of transactionIds) await clearChatTransaction(id);
  }

  async function installNewChat(chat: Chat, assertCurrent?: () => void): Promise<Chat> {
    try {
      await writeChatAndMeta(chat, () => assertCurrent?.());
      return chat;
    } catch (createError) {
      let installed: Chat | null;
      try {
        installed = await readChat(chat.id, "owner");
      } catch {
        throw new ChatCreateReconciliationRequiredError(chat.id);
      }
      if (!installed) {
        try {
          await clearChatTransaction(chat.id);
        } catch {
          throw new ChatCreateReconciliationRequiredError(chat.id);
        }
        throw createError;
      }
      try {
        const stat = await statPayloadFile(await chatPath(installed.id)).catch(() => null);
        await updateMeta(installed, stat?.fileStamp);
        await clearChatTransaction(installed.id);
        return installed;
      } catch {
        throw new ChatCreateReconciliationRequiredError(chat.id);
      }
    }
  }

  function updateStoredChat(
    id: string,
    assertCurrent: (chat: Chat) => void | Promise<void>,
    mutate: (chat: Chat) => boolean | void,
  ): Promise<Chat> {
    return shared([id], true, async () => {
      const chat = await readChat(id, "owner");
      if (!chat) throw new Error(`Chat ${id} not found`);
      await assertCurrent(chat);
      if (mutate(chat) === false) return chat;
      chat.updatedAt = Date.now();
      await writeChatAndMeta(chat);
      return chat;
    });
  }

  function replaceChatTitleIf(
    id: string,
    title: string,
    canReplace: (chat: Chat) => boolean,
  ): Promise<Chat | null> {
    return withTitleNotice(id, (before) =>
      shared([id], true, async () => {
        const chat = await readChat(id, "owner");
        if (!chat || !canReplace(chat)) return null;
        const nextTitle = title.trim();
        if (!nextTitle || nextTitle === chat.title) return null;
        before.title = chat.title;
        chat.title = nextTitle;
        chat.updatedAt = Date.now();
        await writeChatAndMeta(chat);
        return chat;
      }),
    );
  }

  return {
    /**
     * Observe committed summary-index writes (save, delete, metadata). Lets the
     * Remote host feed refresh without reading or scanning transcripts.
     */
    onIndexChanged(listener: () => void): () => void {
      indexListeners.add(listener);
      return () => indexListeners.delete(listener);
    },

    /**
     * Observe title changes: told once after `rename`, `replaceTitleIfUnchanged`,
     * `replaceAutoTitle` or a first-message seed in `appendMessage` wrote a new
     * title, outside the chat lock. A listener that throws is ignored.
     */
    onTitleChanged(listener: (chatId: string) => void): () => void {
      titleListeners.add(listener);
      return () => titleListeners.delete(listener);
    },

    /**
     * Observe chat deletions, including desktop, Bot and sweep deletes that
     * never pass through the Remote routes. A listener that throws is ignored.
     */
    onChatRemoved(listener: (chatId: string) => void): () => void {
      chatRemovedListeners.add(listener);
      return () => chatRemovedListeners.delete(listener);
    },

    /** List chats, newest first. Legacy chats without a workspace fall under the default one. */
    async list(workspaceId?: string): Promise<ChatMeta[]> {
      return shared([], true, () =>
        withIndexLock(async () => {
          const index = (await loadIndex()).map((meta) => publicChatMetaWithWorkspace(meta));
          const filtered = workspaceId
            ? index.filter((meta) => meta.workspaceId === workspaceId)
            : index;
          return filtered.sort((a, b) => b.updatedAt - a.updatedAt);
        }),
      );
    },

    /** Chats that may appear in chat listings: ordinary and Assistant chats, never Bot or feature-owned. */
    async listRegular(workspaceId?: string): Promise<ChatMeta[]> {
      return (await this.list(workspaceId)).filter((chat) => {
        const surface = chatSurface(chat);
        return surface === "regular" || surface === "assistant";
      });
    },

    /** Flush any pending coalesced `index.json` rewrite and clear its transaction markers. */
    async flushIndex(): Promise<void> {
      await flushCoalescedIndex();
    },

    /**
     * Run full canonical payload verification, binding every `index.json` row
     * to its `<id>.json` transcript on disk and repairing any drift.
     */
    async verifyIndex(): Promise<ChatMeta[]> {
      forcePayloadVerification = true;
      return shared([], true, () =>
        withIndexLock(async () => {
          const index = (await loadIndex()).map((meta) => publicChatMetaWithWorkspace(meta));
          return index.sort((a, b) => b.updatedAt - a.updatedAt);
        }),
      );
    },

    /** Transcript-free metadata read for bounded Remote summary pages. */
    async listSummaryMetadata(): Promise<ChatMeta[]> {
      if (indexDirty) await flushCoalescedIndex();
      // Deliberately skips transaction reconciliation and payload binding.
      await enterShared(false, false);
      try {
        return await withIndexLock(async () => {
          await retryPendingDirectorySync();
          return readSummaryIndex();
        });
      } finally {
        leaveShared();
      }
    },

    /** Transcript-free single-chat metadata lookup from the summary index. */
    async getSummaryMetadata(id: string): Promise<ChatMeta | null> {
      if (indexDirty) await flushCoalescedIndex();
      // Deliberately skips transaction reconciliation and payload binding.
      await enterShared(false, false);
      try {
        return await withIndexLock(async () => {
          await retryPendingDirectorySync();
          return readSummaryIndexEntry(id);
        });
      } finally {
        leaveShared();
      }
    },

    async listByBot(botId: string): Promise<ChatMeta[]> {
      return (await this.list()).filter((chat) => chat.botId === botId);
    },

    /** Unreadable payloads moved aside (bytes intact) in the chats directory. */
    async quarantinedPayloadCount(): Promise<number> {
      return countQuarantinedPayloads();
    },

    async get(id: string): Promise<Chat | null> {
      return withImageData(
        await shared([id], false, () => readChat(id, "owner", { reconcileUnverifiedIndex: true })),
      );
    },

    /**
     * The chat as stored: images that live in the image store carry their
     * `sha256` and no `data`. For the window and phones, which load image
     * bytes separately.
     */
    async getWithImageReferences(id: string): Promise<Chat | null> {
      return shared([id], false, () => readChat(id, "owner", { reconcileUnverifiedIndex: true }));
    },

    /**
     * Read-only projection over a chat without cloning cached entries.
     * `project` MUST NOT mutate the passed `Chat` or its messages.
     */
    async readWithImageReferencesReadOnly<T>(
      id: string,
      project: (chat: Chat | null) => T,
    ): Promise<T> {
      return shared([id], false, async () => {
        const chat = await readChat(id, "owner", {
          cloneCached: false,
          reconcileUnverifiedIndex: true,
        });
        return project(chat);
      });
    },

    /** Diagnostic cache stats (entry count and estimated retained bytes). */
    getCacheStats(): { entries: number; bytes: number; maxBytes: number } {
      return {
        entries: chatCache.size,
        bytes: chatCacheBytes,
        maxBytes: chatReadCacheMaxBytes,
      };
    },

    /** One chat's index metadata, without reading its transcript. Null when unknown. */
    async getMeta(id: string): Promise<ChatMeta | null> {
      return shared([id], true, () =>
        withIndexLock(async () => {
          const meta = (await loadIndex()).find((entry) => entry.id === id);
          return meta ? publicChatMetaWithWorkspace(meta) : null;
        }),
      );
    },

    /** One stored image's bytes, or undefined when its file is missing or damaged. */
    async readImage(sha256: string, size: number): Promise<Buffer | undefined> {
      return images.read(sha256, size);
    },

    /**
     * Copies of the messages with each stored image's bytes read back, in the
     * shape images had before they became files. The inputs are not changed.
     */
    async messagesWithImageData(messages: readonly ChatMessage[]): Promise<ChatMessage[]> {
      const copies = messages.map((message) =>
        message.attachments
          ? {
              ...message,
              attachments: message.attachments.map((attachment) => ({ ...attachment })),
            }
          : message,
      );
      await withImageData({ messages: copies } as Chat);
      return copies;
    },

    /**
     * The type and size of an image file this chat lists, for serving one
     * image link. Reads the chat without its lock and remembers its image
     * list until the chat file changes, so a transcript full of images costs
     * one parse instead of one per image.
     */
    async findStoredImage(
      chatId: string,
      sha256: string,
    ): Promise<{ mimeType: string; size: number } | undefined> {
      const file = await chatPath(chatId);
      let stamp: string;
      try {
        const stat = await fs.stat(file);
        stamp = `${stat.ino}:${stat.size}:${stat.mtimeMs}`;
      } catch (error) {
        if ((error as NodeJS.ErrnoException).code === "ENOENT") return undefined;
        throw error;
      }
      let entry = storedImageLists.get(chatId);
      if (!entry || entry.stamp !== stamp) {
        const chat = await readChat(chatId, "pure");
        const listed = new Map<string, { mimeType: string; size: number }>();
        for (const message of chat?.messages ?? []) {
          for (const attachment of message.attachments ?? []) {
            if (
              (attachment.kind === "image" || attachment.kind === "document") &&
              attachment.sha256
            ) {
              listed.set(attachment.sha256, {
                mimeType: attachment.mimeType,
                size: attachment.size,
              });
            }
          }
        }
        entry = { stamp, images: listed };
        storedImageLists.delete(chatId);
        storedImageLists.set(chatId, entry);
        while (storedImageLists.size > STORED_IMAGE_LIST_CACHE) {
          storedImageLists.delete(storedImageLists.keys().next().value!);
        }
      }
      return entry.images.get(sha256);
    },

    /**
     * Remove image files that no file in the chats folder names any more.
     * Files stored or reused within a day, or written into a chat by this
     * process within one, are kept.
     */
    sweepUnusedImages,

    scheduleImageSweep: () => scheduleImageSweep(),

    /** Install the first user message and sidebar metadata as one recoverable transaction. */
    async createWithFirstMessage(input: {
      id: string;
      title?: string;
      workspaceId: string;
      ephemeral?: true;
      providerId?: string;
      model?: string;
      /** The chat's own effort, saved only with a model. */
      thinkingLevel?: GenerationThinkingLevel;
      turnId: string;
      fingerprint: string;
      message: Pick<
        ChatMessage,
        "id" | "content" | "attachments" | "grabbedElements" | "skill" | "model" | "inputSource"
      >;
      assertCurrent: () => void;
    }): Promise<Chat> {
      return shared([input.id], true, async () => {
        input.assertCurrent();
        // "pure": a corrupt payload at a colliding draft ID must stay in place
        // so the guard below rejects the collision instead of quarantining it.
        const existing = await readChat(input.id, "pure");
        if (existing) {
          if (
            existing.firstMessageCommit?.turnId !== input.turnId ||
            existing.firstMessageCommit.fingerprint !== input.fingerprint
          ) {
            throw new Error("This draft identifier has already been used for a different message.");
          }
          return existing;
        }
        // readChat returns null for malformed payloads as well as missing
        // files. Never replace an unreadable existing conversation on an ID
        // collision; only a genuinely absent path may receive a new draft.
        try {
          await fs.lstat(await chatPath(input.id));
          throw new Error("This draft identifier belongs to an unreadable existing chat.");
        } catch (error) {
          if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
        }
        // The same holds once a read has quarantined that payload: its bytes
        // still belong to the earlier conversation, not to a new draft.
        if (await hasQuarantinedPayload(input.id)) {
          throw new Error("This draft identifier belongs to an unreadable existing chat.");
        }
        const grabbedElements = parseGrabbedElements(input.message.grabbedElements, "stored");
        if (
          !input.message.content.trim() &&
          !input.message.attachments?.length &&
          !grabbedElements?.length
        ) {
          throw new Error("Add a message or attachment before sending.");
        }
        const now = Date.now();
        const message: ChatMessage = {
          id: input.message.id,
          role: "user",
          content: input.message.content,
          model: input.message.model,
          attachments: safeStoredAttachments(input.message.attachments),
          ...(grabbedElements ? { grabbedElements } : {}),
          skill: parseSkillProvenanceV1(input.message.skill),
          inputSource: parseChatInputSource(input.message.inputSource),
          createdAt: now,
        };
        const explicitTitle = input.title?.trim();
        const chat: Chat = {
          id: input.id,
          workspaceId: input.workspaceId,
          ...(input.ephemeral === true ? { ephemeral: true as const } : {}),
          providerId: await resolveProviderId(input.providerId),
          model: input.model,
          ...(input.model && isGenerationThinkingLevel(input.thinkingLevel)
            ? { thinkingLevel: input.thinkingLevel }
            : {}),
          title: explicitTitle || deriveChatTitleSeed(message),
          createdAt: now,
          updatedAt: now,
          messages: [message],
          firstMessageCommit: { turnId: input.turnId, fingerprint: input.fingerprint },
        };
        const installed = await installNewChat(chat, input.assertCurrent);
        if (!explicitTitle || isDefaultChatTitle(explicitTitle)) {
          autoTitledFirstMessages.set(chat.id, {
            messageId: message.id,
            title: installed.title,
            previousTitle: DEFAULT_CHAT_TITLE,
          });
          manuallyRenamedChats.delete(chat.id);
        } else {
          autoTitledFirstMessages.delete(chat.id);
          manuallyRenamedChats.add(chat.id);
        }
        return installed;
      });
    },

    async create(input: {
      id?: string;
      title?: string;
      workspaceId?: string;
      botId?: string;
      owner?: ChatOwnerV1;
      /** Main-owned: the lead chat when another chat starts this one. */
      startedBy?: ChatStartedByV1;
      ephemeral?: true;
      providerId?: string;
      model?: string;
      assertCurrent?: () => void;
    }): Promise<Chat> {
      const id = input.id ?? newId();
      return shared([id], true, async () => {
        input.assertCurrent?.();
        const owner = input.owner === undefined ? undefined : parseChatOwnerV1(input.owner);
        if (input.owner !== undefined && (owner === undefined || input.botId !== undefined)) {
          throw new Error("Invalid chat owner.");
        }
        const startedBy =
          input.startedBy === undefined ? undefined : parseChatStartedByV1(input.startedBy);
        if (
          input.startedBy !== undefined &&
          (startedBy === undefined || input.botId !== undefined || owner !== undefined)
        ) {
          throw new Error("Invalid chat lineage.");
        }
        const now = Date.now();
        const initialTitle = input.title?.trim() || DEFAULT_CHAT_TITLE;
        const chat: Chat = {
          id,
          title: initialTitle,
          workspaceId: input.workspaceId ?? DEFAULT_WORKSPACE_ID,
          ...(input.botId ? { botId: input.botId } : {}),
          ...(owner ? { owner } : {}),
          ...(startedBy ? { startedBy } : {}),
          ...(input.ephemeral === true ? { ephemeral: true as const } : {}),
          providerId: await resolveProviderId(input.providerId),
          model: input.model,
          createdAt: now,
          updatedAt: now,
          messages: [],
        };
        const installed = await installNewChat(chat, input.assertCurrent);
        if (!isDefaultChatTitle(initialTitle)) {
          manuallyRenamedChats.add(id);
        }
        return installed;
      });
    },

    /** Copy only visible linear history; private runtime fields never enter the new payload. */
    async copyVisibleHistory(input: {
      sourceChatId: string;
      /** Main-owned target identity used by recoverable Bot-copy workflows. */
      targetChatId?: string;
      /** Main-owned destination for copies that move legacy Bot history into its hidden home. */
      targetWorkspaceId?: string;
      expectedWorkspaceId?: string;
      /** Legacy cut used by Bot copies: through a settled assistant reply, without lineage. */
      throughAssistantMessageId?: string;
      /** Fork cut that records `forkedFrom` lineage on the new chat. */
      forkAt?: { messageId: string; position: ChatForkPosition };
      /** Start the fork with a pending summary of the source after the cut. */
      forkSummary?: { instructions?: string };
      assertCurrent?: () => void;
      /** Check the source under the copy lock, for example against a client's revision. */
      assertSource?: (source: Chat) => void;
      /**
       * Prepare dependent durable records before this chat becomes visible.
       * `sourceMessageIds[i]` is the source message copied into `chat.messages[i]`.
       */
      beforeInstall?: (chat: Chat, sourceMessageIds: readonly string[]) => void | Promise<void>;
    }): Promise<Chat> {
      const newChatId = input.targetChatId ?? newChatUuid(randomUUID);
      return shared([input.sourceChatId, newChatId], true, async () => {
        input.assertCurrent?.();
        const source = await readChat(input.sourceChatId, "owner");
        if (!source) throw new ChatForkError("not_found", `Chat ${input.sourceChatId} not found`);
        if (source.owner !== undefined) {
          throw new ChatForkError(
            "ineligible",
            "This chat belongs to another Aiden feature and cannot be copied.",
          );
        }
        input.assertSource?.(source);
        if (
          input.expectedWorkspaceId !== undefined &&
          (source.workspaceId ?? DEFAULT_WORKSPACE_ID) !== input.expectedWorkspaceId
        ) {
          throw new Error("The chat workspace changed before it could be copied.");
        }

        const cut =
          input.forkAt ??
          (input.throughAssistantMessageId !== undefined
            ? { messageId: input.throughAssistantMessageId, position: "after" as const }
            : undefined);
        // Inclusive index of the last copied message.
        let throughIndex = source.messages.length - 1;
        if (cut?.position === "after") {
          throughIndex = source.messages.findIndex(
            (message) => message.id === cut.messageId && message.role === "assistant",
          );
          if (throughIndex < 0) {
            throw new ChatForkError(
              source.messages.some((message) => message.id === cut.messageId)
                ? "ineligible"
                : "message_not_found",
              "Choose a completed assistant turn to fork from.",
            );
          }
        } else if (cut?.position === "before") {
          const userIndex = source.messages.findIndex(
            (message) => message.id === cut.messageId && message.role === "user",
          );
          if (userIndex < 0) {
            throw new ChatForkError(
              source.messages.some((message) => message.id === cut.messageId)
                ? "ineligible"
                : "message_not_found",
              "Choose one of your messages to edit in a fork.",
            );
          }
          throughIndex = userIndex - 1;
        }
        if (cut) {
          let hasVisibleUser = false;
          for (let index = 0; index <= throughIndex; index += 1) {
            if (source.messages[index]?.role === "user") {
              hasVisibleUser = true;
              break;
            }
          }
          if (!hasVisibleUser) {
            throw new ChatForkError(
              "ineligible",
              cut.position === "before"
                ? "Nothing comes before the first message to fork."
                : "The selected turn has no user message to copy.",
            );
          }
        }

        if (input.forkSummary && (!input.forkAt || source.botId)) {
          throw new ChatForkError("ineligible", "Only a fork can carry a summary.");
        }
        if (input.forkSummary && throughIndex >= source.messages.length - 1) {
          throw new ChatForkError("ineligible", "Nothing happened after this point to summarize.");
        }

        const copiedMessages: ChatMessage[] = [];
        const sourceMessageIds: string[] = [];
        let chargedBytes = 0;
        const charge = (value: string | undefined) => {
          if (value === undefined) return;
          const remaining = MAX_VISIBLE_COPY_BYTES - chargedBytes;
          if (value.length > remaining) {
            throw new ChatForkError("too_large", "This chat is too large to copy safely.");
          }
          chargedBytes += jsonStringBytesBounded(value, remaining);
          if (chargedBytes > MAX_VISIBLE_COPY_BYTES) {
            throw new ChatForkError("too_large", "This chat is too large to copy safely.");
          }
        };
        const metadata = projectVisibleChatMetadata(source);
        let title: string;
        if (cut) {
          const destinationWorkspaceId =
            input.targetWorkspaceId ?? metadata.workspaceId ?? DEFAULT_WORKSPACE_ID;
          const siblings = (await withIndexLock(() => loadIndex())).filter(
            (entry) => (entry.workspaceId ?? DEFAULT_WORKSPACE_ID) === destinationWorkspaceId,
          );
          title = nextForkTitle(
            metadata.title,
            siblings.map((entry) => entry.title),
          );
        } else {
          const suffix = " (copy)";
          const maximumBaseLength = Math.max(1, 120 - suffix.length);
          title = `${Array.from(metadata.title.slice(0, maximumBaseLength * 2))
            .slice(0, maximumBaseLength)
            .join("")}${suffix}`;
        }
        chargedBytes += 1_024;
        charge(title);
        charge(input.targetWorkspaceId ?? metadata.workspaceId);
        charge(metadata.providerId);
        charge(metadata.model);
        for (let index = 0; index <= throughIndex; index += 1) {
          const sourceMessage = source.messages[index];
          const message = projectVisibleChatMessage(sourceMessage);
          if (!message) continue;
          if (copiedMessages.length >= MAX_VISIBLE_COPY_MESSAGES) {
            throw new ChatForkError("too_large", "This chat has too many messages to copy safely.");
          }
          chargedBytes += 512;
          const content = [
            message.content,
            ...(message.appPanels ?? []).map((panel) => panel.fallback),
            ...(message.appProposals ?? []).map((proposal) => proposal.fallback),
          ]
            .filter(Boolean)
            .join("\n\n");
          charge(content);
          charge(message.model);
          charge(message.skill?.name);
          for (const attachment of message.attachments ?? []) {
            chargedBytes += 256;
            charge(attachment.id);
            charge(attachment.name);
            charge(attachment.mimeType);
            // A stored image or document is shared by hash, so only its reference is copied.
            charge(
              attachment.kind === "image" || attachment.kind === "document"
                ? (attachment.data ?? attachment.sha256)
                : attachment.text,
            );
          }
          for (const artifact of message.htmlArtifacts ?? []) {
            chargedBytes += 128;
            charge(artifact.title);
            charge(artifact.mediaId);
          }
          for (const visual of message.uiVisuals ?? []) charge(JSON.stringify(visual));
          for (const element of message.grabbedElements ?? []) {
            chargedBytes += 256;
            charge(JSON.stringify(element));
          }
          if (chargedBytes > MAX_VISIBLE_COPY_BYTES) {
            throw new ChatForkError("too_large", "This chat is too large to copy safely.");
          }
          sourceMessageIds.push(message.id);
          copiedMessages.push({
            id: randomUUID(),
            role: message.role,
            content,
            createdAt: message.createdAt,
            model: message.model,
            ...parseStoredMessageFields(message, {
              includeAppPanels: false,
              includeVisualArtifacts: false,
            }),
            htmlArtifacts:
              message.role === "assistant"
                ? (message.htmlArtifacts ?? []).map((artifact) => {
                    const mediaId = remappedHtmlArtifactMediaId(newChatId, artifact.mediaId);
                    return { ...artifact, mediaId };
                  })
                : undefined,
            htmlArtifactPlacements:
              message.role === "assistant" && message.htmlArtifactPlacements?.length
                ? message.htmlArtifactPlacements.map((placement) => ({
                    mediaId: remappedHtmlArtifactMediaId(newChatId, placement.mediaId),
                    toolCallId: placement.toolCallId,
                    ...(placement.layout === "wide" ? { layout: "wide" as const } : {}),
                  }))
                : undefined,
            visualSnapshots:
              message.role === "assistant" && message.visualSnapshots?.length
                ? message.visualSnapshots.map((ref) => ({
                    visualId: (message.htmlArtifacts ?? []).some(
                      (artifact) => artifact.mediaId === ref.visualId,
                    )
                      ? remappedHtmlArtifactMediaId(newChatId, ref.visualId)
                      : ref.visualId,
                    attachmentId: ref.attachmentId,
                  }))
                : undefined,
            ...hookBlockedField(message),
            providerFailure:
              message.role === "assistant"
                ? parseProviderFailureV1(message.providerFailure)
                : undefined,
          });
        }
        const now = Date.now();
        const copied: Chat = {
          id: newChatId,
          title,
          workspaceId: input.targetWorkspaceId ?? metadata.workspaceId ?? DEFAULT_WORKSPACE_ID,
          botId: source.botId,
          providerId: metadata.providerId,
          model: metadata.model,
          ...(input.forkAt && !source.botId
            ? {
                forkedFrom: {
                  chatId: source.id,
                  messageId: input.forkAt.messageId,
                  position: input.forkAt.position,
                  at: now,
                  ...(input.forkSummary
                    ? {
                        summary: {
                          state: "pending" as const,
                          afterMessageId: copiedMessages[copiedMessages.length - 1]!.id,
                          ...(input.forkSummary.instructions
                            ? { instructions: input.forkSummary.instructions }
                            : {}),
                        },
                      }
                    : {}),
                },
              }
            : {}),
          createdAt: now,
          updatedAt: now,
          messages: copiedMessages,
        };
        await input.beforeInstall?.(copied, sourceMessageIds);
        return installNewChat(copied, input.assertCurrent);
      });
    },

    async rename(
      id: string,
      title: string,
      assertCurrent: (chat: Chat) => void | Promise<void> = () => undefined,
    ): Promise<Chat> {
      const updated = await withTitleNotice(id, (before) =>
        updateStoredChat(id, assertCurrent, (chat) => {
          before.title = chat.title;
          chat.title = title.trim() || chat.title;
        }),
      );
      if (title.trim()) {
        autoTitledFirstMessages.delete(id);
        manuallyRenamedChats.add(id);
      }
      return updated;
    },

    /**
     * Move a fork's summary through its lifecycle. `next` sees the current
     * summary and returns the replacement, `undefined` to drop it, or `null`
     * to leave the chat untouched (returned as null). Not a user edit, so
     * `updatedAt` and the sidebar order stay put.
     */
    async updateForkSummary(
      id: string,
      next: (
        summary: ChatForkSummaryV1 | undefined,
        chat: Chat,
      ) => ChatForkSummaryV1 | undefined | null,
    ): Promise<Chat | null> {
      return shared([id], true, async () => {
        const chat = await readChat(id, "owner");
        if (!chat?.forkedFrom) return null;
        const summary = next(chat.forkedFrom.summary, chat);
        if (summary === null) return null;
        const { summary: _previous, ...lineage } = chat.forkedFrom;
        chat.forkedFrom = summary ? { ...lineage, summary } : lineage;
        await writeChatAndMeta(chat);
        return chat;
      });
    },

    /** Apply an asynchronous rename only when no newer rename won the race. */
    async replaceTitleIfUnchanged(
      id: string,
      expectedTitle: string,
      title: string,
    ): Promise<Chat | null> {
      const updated = await replaceChatTitleIf(id, title, (chat) => chat.title === expectedTitle);
      if (updated) {
        autoTitledFirstMessages.delete(id);
        manuallyRenamedChats.add(id);
      }
      return updated;
    },

    /** Move only an untouched new chat so its workspace can be chosen from the composer. */
    async moveEmptyChatToWorkspace(
      id: string,
      workspaceId: string,
      assertCurrent: (chat: Chat) => void | Promise<void> = () => undefined,
    ): Promise<Chat> {
      return updateStoredChat(id, assertCurrent, (chat) => {
        if (chat.messages.length > 0) {
          throw new Error("Only a new chat can change workspaces.");
        }
        chat.workspaceId = workspaceId;
      });
    },

    /** Clear the ephemeral marker so a temporary floating chat becomes a durable chat. */
    async promoteEphemeralChat(
      id: string,
      assertCurrent: (chat: Chat) => void | Promise<void> = () => undefined,
    ): Promise<Chat> {
      return updateStoredChat(id, assertCurrent, (chat) => {
        if (chat.ephemeral !== true) return false;
        delete chat.ephemeral;
      });
    },

    /**
     * Attach a populated or empty No workspace / ephemeral chat in-place to a
     * target project workspace, clearing any ephemeral flag and advancing its
     * summary revision. Callers must enforce workspace/run admission gates first.
     */
    async attachChatToWorkspace(
      id: string,
      workspaceId: string,
      assertCurrent: (chat: Chat) => void | Promise<void> = () => undefined,
    ): Promise<Chat> {
      return updateStoredChat(id, assertCurrent, (chat) => {
        chat.workspaceId = workspaceId;
        delete chat.ephemeral;
      });
    },

    /**
     * Change the durable provider/model authority for an existing Bot chat
     * without rewriting or reordering its conversation history.
     */
    async setBotModelSelection(
      id: string,
      providerId: string,
      model: string,
      assertCurrent: (chat: Chat) => void | Promise<void> = () => undefined,
    ): Promise<Chat> {
      return shared([id], true, async () => {
        const chat = await readChat(id, "owner");
        if (!chat) throw new Error(`Chat ${id} not found`);
        await assertCurrent(chat);
        if (!chat.botId) throw new Error("Only a Bot chat can change its Bot model authority.");
        const resolvedProviderId = await resolveProviderId(providerId);
        if (!resolvedProviderId || !model.trim()) {
          throw new Error("A Bot model selection requires a provider and model.");
        }
        if (chat.providerId === resolvedProviderId && chat.model === model) return chat;
        chat.providerId = resolvedProviderId;
        chat.model = model;
        await writeChatAndMeta(chat);
        return chat;
      });
    },

    /**
     * Change the model an ordinary chat answers with. It is this chat's own
     * choice: other chats and the app's model for new chats stay as they are,
     * and neither the history nor the sidebar order changes.
     *
     * `thinkingLevel` sets the chat's own effort and `null` clears it. Left
     * out, the chat keeps its level only while the model stays the same: a
     * level belongs to its model.
     */
    async setChatModelSelection(
      id: string,
      providerId: string,
      model: string,
      assertCurrent: (chat: Chat) => void | Promise<void> = () => undefined,
      thinkingLevel?: GenerationThinkingLevel | null,
    ): Promise<Chat> {
      return shared([id], true, async () => {
        const chat = await readChat(id, "owner");
        if (!chat) throw new Error(`Chat ${id} not found`);
        await assertCurrent(chat);
        if (chat.botId) {
          throw new Error("A Bot chat's model changes in the Bot's settings.");
        }
        const resolvedProviderId = await resolveProviderId(providerId);
        if (!resolvedProviderId || !model.trim()) {
          throw new Error("A chat model selection requires a provider and model.");
        }
        if (
          thinkingLevel !== undefined &&
          thinkingLevel !== null &&
          !isGenerationThinkingLevel(thinkingLevel)
        ) {
          throw new Error("Invalid thinking level.");
        }
        const sameModel = chat.providerId === resolvedProviderId && chat.model === model;
        const nextLevel =
          thinkingLevel === undefined
            ? sameModel
              ? chat.thinkingLevel
              : undefined
            : (thinkingLevel ?? undefined);
        if (sameModel && chat.thinkingLevel === nextLevel) return chat;
        chat.providerId = resolvedProviderId;
        chat.model = model;
        if (nextLevel) chat.thinkingLevel = nextLevel;
        else delete chat.thinkingLevel;
        await writeChatAndMeta(chat);
        return chat;
      });
    },

    /**
     * Record the level a turn really ran with after main clamped the chat's
     * own level to what its model supports. A compare-and-set: it writes only
     * while the chat still names the turn's provider, model and starting level,
     * so a newer selection always wins. Bot chats never take a level. Returns
     * the chat when it wrote, else null.
     */
    async reconcileChatThinkingLevel(
      id: string,
      expected: { providerId: string; model: string; thinkingLevel: GenerationThinkingLevel },
      resolved: GenerationThinkingLevel,
    ): Promise<Chat | null> {
      return shared([id], true, async () => {
        const chat = await readChat(id, "owner");
        if (
          !chat ||
          chat.botId ||
          chat.providerId !== expected.providerId ||
          chat.model !== expected.model ||
          chat.thinkingLevel !== expected.thinkingLevel ||
          chat.thinkingLevel === resolved
        ) {
          return null;
        }
        chat.thinkingLevel = resolved;
        await writeChatAndMeta(chat);
        return chat;
      });
    },

    /**
     * Turn design mode on or off for one chat. It is a layout preference: the
     * history, the title and the sidebar order stay as they are. Bot, Assistant
     * and feature-owned chats never take it.
     */
    async setDesignMode(
      id: string,
      enabled: boolean,
      assertCurrent: (chat: Chat) => void | Promise<void> = () => undefined,
    ): Promise<Chat> {
      return shared([id], true, async () => {
        const chat = await readChat(id, "owner");
        if (!chat) throw new Error(`Chat ${id} not found`);
        await assertCurrent(chat);
        if (enabled && chatSurface(chat) !== "regular") {
          throw new ChatStoreError("design-mode-unavailable", DESIGN_MODE_UNAVAILABLE_MESSAGE);
        }
        if ((chat.designMode === true) === enabled) return chat;
        if (enabled) chat.designMode = true;
        else delete chat.designMode;
        await writeChatAndMeta(chat);
        return chat;
      });
    },

    /** Persist the user's per-chat Computer Use grant without reordering history. */
    async setComputerUseAllowed(id: string, allowed: boolean): Promise<Chat> {
      return updateComputerUseAccess(id, (chat) => {
        if (allowed) chat.computerUseAllowed = true;
        else delete chat.computerUseAllowed;
      });
    },

    /**
     * Revoke every chat's Computer Use grant. Each chat is a locked
     * read-modify-write that rewrites only chats that held a grant; chats
     * removed while this runs are skipped. Returns how many grants it cleared.
     */
    async clearAllComputerUseAllowed(): Promise<number> {
      let cleared = 0;
      for (const meta of await this.list()) {
        try {
          await updateComputerUseAccess(meta.id, (chat) => {
            if (chat.computerUseAllowed === undefined) return;
            delete chat.computerUseAllowed;
            cleared += 1;
          });
        } catch (error) {
          if (await this.getWithImageReferences(meta.id).catch(() => null)) throw error;
        }
      }
      return cleared;
    },

    /**
     * Mark (or clear) a Computer Use access request that is waiting on macOS
     * setup, so the chat can offer Continue after a restart.
     */
    async setComputerUsePendingContinue(id: string, pending: boolean): Promise<Chat> {
      return updateComputerUseAccess(id, (chat) => {
        if (pending) chat.computerUsePendingContinue = true;
        else delete chat.computerUsePendingContinue;
      });
    },

    /**
     * Mark a user message as blocked by a UserPromptSubmit hook (reason set)
     * or clear that mark (reason undefined). A blocked prompt stays visible but
     * is excluded from every model projection. Returns whether it changed.
     */
    async setPromptHookBlock(
      chatId: string,
      messageId: string,
      reason: string | undefined,
    ): Promise<boolean> {
      return shared([chatId], true, async () => {
        const chat = await readChat(chatId, "owner");
        const message = chat?.messages.find(
          (candidate) => candidate.id === messageId && candidate.role === "user",
        );
        if (!chat || !message) return false;
        if (reason === undefined) {
          if (!message.hookBlocked) return false;
          delete message.hookBlocked;
        } else {
          message.hookBlocked = { reason: boundedHookBlockedReason(reason) };
        }
        await writeChatAndMeta(chat);
        return true;
      });
    },

    /**
     * Attach offscreen snapshots of a message's visuals as reserved image
     * attachments. A newer snapshot of the same visual replaces the older one;
     * snapshots that would exceed the per-message attachment limits are
     * skipped. Returns whether anything was stored.
     */
    async addVisualSnapshots(
      chatId: string,
      messageId: string,
      snapshots: readonly { visualId: string; attachment: Attachment }[],
    ): Promise<boolean> {
      return shared([chatId], true, async () => {
        const chat = await readChat(chatId, "owner");
        const message = chat?.messages.find(
          (candidate) => candidate.id === messageId && candidate.role === "assistant",
        );
        if (!chat || !message) return false;
        const visualIds = new Set([
          ...(message.htmlArtifacts ?? []).map((artifact) => artifact.mediaId),
          ...(message.uiVisuals ?? []).map((visual) => visual.id),
        ]);
        let attachments = [...(message.attachments ?? [])];
        let refs = [...(message.visualSnapshots ?? [])];
        let stored = false;
        let replaced = false;
        for (const snapshot of snapshots) {
          if (
            !visualIds.has(snapshot.visualId) ||
            !isVisualSnapshotAttachmentId(snapshot.attachment.id)
          )
            continue;
          const [attachment] = safeStoredAttachments([snapshot.attachment]) ?? [];
          if (!attachment || attachment.kind !== "image") continue;
          const previous = refs.find((ref) => ref.visualId === snapshot.visualId)?.attachmentId;
          const remaining = attachments.filter(
            (existing) => existing.id !== previous && existing.id !== attachment.id,
          );
          const bytes =
            remaining.reduce((total, existing) => total + existing.size, 0) + attachment.size;
          if (
            remaining.length >= MAX_ATTACHMENTS_PER_MESSAGE ||
            bytes > MAX_ATTACHMENT_INLINE_BYTES
          )
            continue;
          if (previous !== undefined) replaced = true;
          attachments = [...remaining, attachment];
          refs = [
            ...refs.filter((ref) => ref.visualId !== snapshot.visualId),
            { visualId: snapshot.visualId, attachmentId: attachment.id },
          ];
          stored = true;
        }
        if (!stored) return false;
        message.attachments = attachments;
        message.visualSnapshots = refs;
        await writeChatAndMeta(chat);
        if (replaced) await afterChatImagesDropped();
        return true;
      });
    },

    /**
     * Remember a native visual's local state (tabs, filters, sliders) so it
     * survives a reload. Returns false when the visual is not on that
     * assistant message or the state does not validate.
     */
    async updateUiVisualState(
      chatId: string,
      messageId: string,
      visualId: string,
      state: Record<string, unknown>,
    ): Promise<boolean> {
      return shared([chatId], true, async () => {
        const chat = await readChat(chatId, "owner");
        const message = chat?.messages.find(
          (candidate) => candidate.id === messageId && candidate.role === "assistant",
        );
        const current = message?.uiVisuals?.find((visual) => visual.id === visualId);
        if (!chat || !message || !current) return false;
        const next = parseChatUiVisualV1({ ...current, state });
        if (!next) return false;
        message.uiVisuals = message.uiVisuals!.map((visual) =>
          visual.id === visualId ? next : visual,
        );
        await writeChatAndMeta(chat);
        return true;
      });
    },

    /**
     * Empty a chat's transcript in place, keeping its identity, title, owner
     * and model. Returns false when the chat is missing or already empty.
     */
    async clearMessages(
      id: string,
      assertCurrent: (chat: Chat) => void | Promise<void> = () => undefined,
    ): Promise<boolean> {
      return shared([id], true, async () => {
        const chat = await readChat(id, "owner");
        if (!chat) return false;
        await assertCurrent(chat);
        if (chat.messages.length === 0 && chat.forkedFrom === undefined) return false;
        chat.messages = [];
        delete chat.forkedFrom;
        // Mark before the write, so a failure or crash after it still leaves
        // the dropped images to a later sweep, and again after it, since a
        // sweep that overlapped the write may have taken the first mark while
        // the images were still in use.
        await markImageSweepNeeded().catch(() => undefined);
        await writeChatAndMeta(chat);
        await afterChatImagesDropped();
        return true;
      });
    },

    async remove(
      id: string,
      assertCurrent?: (chat: Chat | null) => void | Promise<void>,
    ): Promise<void> {
      return shared([id], true, async () => {
        // Mark before removing, so a failure or crash after the payload is
        // gone (when a retried delete no longer finds the chat) still leaves
        // its images to a later sweep, and again after it, since a sweep that
        // overlapped the delete may have taken the first mark while the chat
        // still named its images.
        await markImageSweepNeeded().catch(() => undefined);
        const chat = await readChat(id, "owner");
        if (assertCurrent) await assertCurrent(chat);
        const payload = await chatPath(id);
        let removedPayload = false;
        try {
          await fs.rm(payload);
          removedPayload = true;
          deleteChatCache(id);
        } catch (error) {
          if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
        }
        if (removedPayload) {
          const directory = path.dirname(payload);
          await syncDirectoryDurably(directory);
          await refreshKnownChatsDirStamp(directory);
        }
        await removeFromIndexDurably(id);
        autoTitledFirstMessages.delete(id);
        manuallyRenamedChats.delete(id);
        if (coalescedTxGen.delete(id)) {
          await clearTrackedTransaction(id);
        }
        notifyChatRemoved(id);
        await afterChatImagesDropped();
      });
    },

    async appendMessage(
      id: string,
      message: Omit<ChatMessage, "id" | "createdAt"> & {
        id?: string;
        createdAt?: number;
      },
      meta?: {
        providerId?: string;
        model?: string;
        autoTitle?: boolean;
        expectedWorkspaceId?: string;
        isCurrent?: () => boolean;
        /** Renderer-authored appends refuse feature-owned (Design Studio) conversations. */
        rejectFeatureOwned?: boolean;
        /**
         * Host-only: a user message a UserPromptSubmit hook refused, saved
         * with its blocked mark in this same write. Never read from the
         * message itself, so a renderer append can't set it.
         */
        hookBlockedReason?: string;
        /**
         * Saves the chat's own thinking level with the model in this same
         * write (a paired phone's Agent Slider stop); `null` clears it. Left
         * out, a level stays only while the model does. Bot chats never take
         * a level.
         */
        thinkingLevel?: GenerationThinkingLevel | null;
      },
    ): Promise<Chat> {
      if (
        meta?.thinkingLevel !== undefined &&
        meta.thinkingLevel !== null &&
        !isGenerationThinkingLevel(meta.thinkingLevel)
      ) {
        throw new Error("Invalid thinking level.");
      }
      return withTitleNotice(id, (before) =>
        shared([id], true, async () => {
          const chat = await readChat(id, "owner");
          if (!chat) throw new Error(`Chat ${id} not found`);
          before.title = chat.title;
          if (meta?.rejectFeatureOwned && chat.owner !== undefined) {
            throw new Error(
              "This conversation belongs to another Aiden feature and cannot be written from chat.",
            );
          }
          if (meta?.isCurrent && !meta.isCurrent()) {
            throw new Error("The renderer document is no longer active.");
          }
          if (
            meta?.expectedWorkspaceId !== undefined &&
            (chat.workspaceId ?? DEFAULT_WORKSPACE_ID) !== meta.expectedWorkspaceId
          ) {
            throw new Error("The chat workspace changed before the message could be saved.");
          }
          if (message.role === "user" && forkSummaryHoldsSend(chat.forkedFrom)) {
            throw new Error(FORK_SUMMARY_HOLD_MESSAGE);
          }
          const full: ChatMessage = {
            id: message.id ?? newId(),
            role: message.role,
            content: message.content,
            model: message.model,
            ...parseStoredAssistantProtocol(message),
            providerFailure:
              message.role === "assistant"
                ? parseProviderFailureV1(message.providerFailure)
                : undefined,
            ...parseStoredMessageFields(message, { includeFromLeadChat: true }),
            createdAt: message.createdAt ?? Date.now(),
            ...(message.role === "user" && meta?.hookBlockedReason !== undefined
              ? { hookBlocked: { reason: boundedHookBlockedReason(meta.hookBlockedReason) } }
              : {}),
          };
          const isFirstUserMessage =
            full.role === "user" && !chat.messages.some((entry) => entry.role === "user");
          chat.messages.push(full);
          chat.updatedAt = Date.now();
          if (
            (meta?.providerId && meta.providerId !== chat.providerId) ||
            (meta?.model && meta.model !== chat.model)
          ) {
            // A chat's own effort belongs to the model it was chosen for.
            delete chat.thinkingLevel;
          }
          if (meta?.providerId) chat.providerId = meta.providerId;
          if (meta?.model) chat.model = meta.model;
          if (meta?.thinkingLevel !== undefined && !chat.botId && chat.providerId && chat.model) {
            if (meta.thinkingLevel) chat.thinkingLevel = meta.thinkingLevel;
            else delete chat.thinkingLevel;
          }
          const previousTitle = chat.title;
          let autoSeededTitle = false;
          if (meta?.autoTitle && isFirstUserMessage && isDefaultChatTitle(chat.title)) {
            chat.title = deriveChatTitleSeed(full);
            autoSeededTitle = true;
          }
          await writeChatAndMeta(
            chat,
            () => {
              if (meta?.isCurrent && !meta.isCurrent()) {
                throw new Error("The renderer document is no longer active.");
              }
            },
            { coalesceIndex: indexFlushDelayMs > 0 },
          );
          if (autoSeededTitle) {
            autoTitledFirstMessages.set(id, {
              messageId: full.id,
              title: chat.title,
              previousTitle,
            });
            manuallyRenamedChats.delete(id);
          }
          return chat;
        }),
      );
    },

    /**
     * Pop the trailing user message when it still matches `messageId` (used to
     * take back an unanswered prompt stopped before any assistant output).
     * Restores the default title when the popped prompt was the first user
     * message that auto-titled the chat.
     */
    async removeTrailingUserMessage(
      id: string,
      messageId: string,
      options?: {
        rejectFeatureOwned?: boolean;
        isCurrent?: () => boolean;
      },
    ): Promise<Chat | null> {
      return withTitleNotice(id, (before) =>
        shared([id], true, async () => {
          const chat = await readChat(id, "owner");
          if (!chat) return null;
          before.title = chat.title;
          if (options?.rejectFeatureOwned && chat.owner !== undefined) {
            throw new Error(
              "This conversation belongs to another Aiden feature and cannot be written from chat.",
            );
          }
          if (options?.isCurrent && !options.isCurrent()) {
            throw new Error("The renderer document is no longer active.");
          }
          const last = chat.messages[chat.messages.length - 1];
          if (!last || last.role !== "user" || last.id !== messageId) {
            return null;
          }
          const wasFirstUserMessage = chat.messages
            .slice(0, -1)
            .every((entry) => entry.role !== "user");
          chat.messages.pop();
          if (wasFirstUserMessage) {
            const tracked = autoTitledFirstMessages.get(id);
            const matchesTracked = tracked?.messageId === last.id && tracked.title === chat.title;
            const matchesSeed =
              !isDefaultChatTitle(chat.title) &&
              chat.title.trim() === deriveChatTitleSeed(last).trim();
            if (matchesTracked || (!manuallyRenamedChats.has(id) && matchesSeed)) {
              chat.title = tracked?.previousTitle ?? DEFAULT_CHAT_TITLE;
            }
            autoTitledFirstMessages.delete(id);
          }
          chat.updatedAt = Date.now();
          await writeChatAndMeta(chat, () => {
            if (options?.isCurrent && !options.isCurrent()) {
              throw new Error("The renderer document is no longer active.");
            }
          });
          return chat;
        }),
      );
    },

    /** Replace only the untouched first-message seed, preserving any manual rename. */
    async replaceAutoTitle(
      id: string,
      expectedSeed: string,
      title: string,
      expectedFirstUserMessageId?: string,
    ): Promise<Chat | null> {
      const updated = await replaceChatTitleIf(
        id,
        title,
        (chat) =>
          canReplaceGeneratedChatTitle(chat.title, expectedSeed) &&
          (expectedFirstUserMessageId === undefined ||
            chat.messages.some(
              (entry) => entry.role === "user" && entry.id === expectedFirstUserMessageId,
            )),
      );
      if (updated) {
        const tracked = autoTitledFirstMessages.get(id);
        const firstUser = updated.messages.find((entry) => entry.role === "user");
        const messageId = expectedFirstUserMessageId ?? tracked?.messageId ?? firstUser?.id;
        if (messageId) {
          autoTitledFirstMessages.set(id, {
            messageId,
            title: updated.title,
            previousTitle: tracked?.previousTitle ?? DEFAULT_CHAT_TITLE,
          });
        }
      }
      return updated;
    },

    /** Record when a turn's Git checkpoint was rolled back in place. */
    async markTurnCheckpointRolledBack(
      id: string,
      turnId: string,
      rolledBackAt: number,
    ): Promise<Chat | null> {
      return shared([id], true, async () => {
        const chat = await readChat(id, "owner");
        if (!chat) return null;
        let matched = false;
        for (const message of chat.messages) {
          if (message.role === "assistant" && message.turnCheckpoint?.turnId === turnId) {
            message.turnCheckpoint = {
              ...message.turnCheckpoint,
              rolledBackAt,
            };
            matched = true;
          }
        }
        if (!matched) return chat;
        chat.updatedAt = Date.now();
        await writeChatAndMeta(chat);
        return chat;
      });
    },
  };
}

export type ChatStore = ReturnType<typeof createChatStore>;
