import { createHash, randomUUID } from "node:crypto";
import { isDeepStrictEqual } from "node:util";
import { constants as fsConstants } from "node:fs";
import fsPromises, { chmod, lstat, readFile, readdir, rename, unlink } from "node:fs/promises";
import path from "node:path";
import { type AgentMessage } from "@earendil-works/pi-agent-core";
import type { Api, Model } from "@earendil-works/pi-ai";
import { ensureUserDataDir } from "./data-store.js";
import { writeFileAtomic } from "./durable-fs.js";
import { mapWithConcurrency } from "../shared/concurrency.js";
import { isDevelopmentRuntime } from "../runtime-mode-core.js";
import { chatMessageToPiMessage } from "./generation-messages.js";
import { isHookBlockedPrompt, withoutHookBlockedPrompts } from "./hook-blocked-prompt.js";
import type {
  PiPersistentSessionMetadata,
  PiSessionMetadata,
  PiSessionPort,
  PiSessionEntry,
  PiEntryProjector,
} from "./pi-session-port.js";
import {
  createCurrentPiSessionRepository,
  inspectPiSessionFile,
  piSessionFileStamp,
  type PiSessionRepositoryPort,
} from "./pi-session-repository-port.js";
import { migratePiSessionJournal, parsePiSessionMigrationReceipt } from "./pi-session-migration.js";
import { decodeUtf8, readRegularFile } from "./regular-file-read.js";
import { decodeLegacyPiSession } from "./pi-legacy-session.js";
import { convertOldPiV4Journal, parseOldPiV4Header } from "./pi-session-v4-upgrade.js";
import {
  piUpgradeBehaviorEnabledAtStartup,
  piUpgradeJournalCreationEligible,
  piUpgradeLegacyMigrationEligible,
  type PiUpgradeRolloutDocument,
} from "./pi-upgrade-rollout.js";
import { piUpgradeRolloutStore } from "./pi-upgrade-rollout-main.js";
import type { DurablePiRuntimeEffect } from "./pi-runtime-effect-core.js";
import type { ChatMessage } from "./types.js";
import type { ChatForkSummaryV1 } from "../../renderer/shared/chat-copy-contract.js";
import { CANVAS_STATUS_SECTION } from "../../renderer/shared/design-canvas/canvas-summary.js";
import { DESIGN_PAGE_INSPECT_SECTION } from "./design-canvas/inspect-note.js";

// Mirrors `ON_DEMAND_DECLARED_ENTRY` / `onDemandDeclaredOfBranch` in `on-demand-tools.ts`
// without statically pulling `typebox` into the compaction session store chunk.
const ON_DEMAND_DECLARED_ENTRY = "aiden.on-demand-declared.v1";

function onDemandDeclaredOfBranch(
  branch: readonly {
    readonly type: string;
    readonly customType?: string;
    readonly data?: unknown;
  }[],
): string[] {
  for (let index = branch.length - 1; index >= 0; index--) {
    const entry = branch[index]!;
    if (entry.type !== "custom" || entry.customType !== ON_DEMAND_DECLARED_ENTRY) continue;
    const names = (entry.data as { names?: unknown } | undefined)?.names;
    return Array.isArray(names)
      ? names.filter((name): name is string => typeof name === "string").slice(0, 200)
      : [];
  }
  return [];
}

export const AIDEN_CHAT_MESSAGE_MARKER = "aiden.chat-message.v1";
export const AIDEN_PI_TRANSACTION = "aiden.pi-transaction.v1";
export const AIDEN_EFFECT_RECOVERY_MARKER = "aiden.effect-recovery.v1";
const SESSION_METADATA_KIND = "aiden-chat-compaction-v1";
const SAFE_SESSION_ID = /^[a-zA-Z0-9._-]{1,200}$/u;
const JOURNAL_INDEX_FILE = "aiden-journal-index.json";
const JOURNAL_HEADER_SCAN_BYTES = 65_536;
const JOURNAL_SCAN_CONCURRENCY = 12;
/**
 * Bump whenever the meaning of `historyHeaderValid` or the cached owner fields
 * changes. Caches with an older or missing value are discarded and rebuilt.
 */
const DIR_CACHE_VALIDATION_VERSION = 1;

interface CachedJournalFileRecord {
  stamp: string;
  legacyOwnerId?: string;
  currentHeaderOwnerId?: string;
  migrationBackupOwnerId?: string;
  /** Owner ID parsed from a `.migration-v1.json` receipt. */
  receiptOwnerId?: string;
  /**
   * True when the file's header (or migration receipt for `.migration-v1.json`)
   * passed `hasChatHistory`'s strict validation rules under
   * `DIR_CACHE_VALIDATION_VERSION`. Optional for backward compatibility with
   * older `version: 1` caches.
   */
  historyHeaderValid?: boolean;
  session?: PiPersistentSessionMetadata;
}

interface PersistedDirCache {
  signature: string;
  /** Validator rules version for `historyHeaderValid` and cached owners. */
  validationVersion: number;
  files: Record<string, CachedJournalFileRecord>;
}

interface JournalIndex {
  /**
   * 1 = tolerant/additive schema: readers ignore unknown keys, re-inspect
   * records lacking `historyHeaderValid`, and discard a `dirCache` whose
   * `validationVersion` does not match. Bump only for breaking changes.
   */
  version: 1;
  chats: Record<string, string[]>;
  dirCache?: PersistedDirCache;
}

interface ChatMessageMarker {
  chatMessageId: string;
}

interface PiTransactionMarker {
  transactionId: string;
  phase: "begin" | "commit";
}

interface PiEffectRecoveryMarker {
  effectId: string;
}

function effectRecoveryId(data: unknown): string | undefined {
  if (!data || typeof data !== "object") return undefined;
  const id = (data as Partial<PiEffectRecoveryMarker>).effectId;
  return typeof id === "string" && id.length > 0 ? id : undefined;
}

function transactionMarker(data: unknown): PiTransactionMarker | undefined {
  if (!data || typeof data !== "object") return undefined;
  const candidate = data as Partial<PiTransactionMarker>;
  return typeof candidate.transactionId === "string" &&
    candidate.transactionId.length > 0 &&
    (candidate.phase === "begin" || candidate.phase === "commit")
    ? { transactionId: candidate.transactionId, phase: candidate.phase }
    : undefined;
}

function assistantProjection(message: AgentMessage):
  | {
      text: string;
      reasoning: string;
    }
  | undefined {
  if (message.role !== "assistant") return undefined;
  return {
    text: message.content
      .filter((part): part is { type: "text"; text: string } => part.type === "text")
      .map((part) => part.text)
      .join(""),
    reasoning: message.content
      .filter(
        (part): part is { type: "thinking"; thinking: string; redacted?: boolean } =>
          part.type === "thinking" && part.redacted !== true,
      )
      .map((part) => part.thinking)
      .join("\n\n"),
  };
}

function visibleAssistantAlreadyAtTail(
  tail: AgentMessage | undefined,
  visible: ChatMessage,
  desired: AgentMessage,
): boolean {
  if (visible.role !== "assistant" || !tail) return false;
  const actual = assistantProjection(tail);
  const expected = assistantProjection(desired);
  return (
    actual !== undefined &&
    expected !== undefined &&
    actual.text === expected.text &&
    actual.reasoning === expected.reasoning
  );
}

function markerId(data: unknown): string | undefined {
  if (!data || typeof data !== "object") return undefined;
  const id = (data as Partial<ChatMessageMarker>).chatMessageId;
  return typeof id === "string" && id.length > 0 ? id : undefined;
}

async function readJournalPrefix(filePath: string): Promise<string> {
  const handle = await fsPromises.open(filePath, "r");
  try {
    const buffer = Buffer.alloc(JOURNAL_HEADER_SCAN_BYTES);
    const { bytesRead } = await handle.read(buffer, 0, JOURNAL_HEADER_SCAN_BYTES, 0);
    const prefix = buffer.subarray(0, bytesRead).toString("utf8");
    const newline = prefix.indexOf("\n");
    return newline >= 0 ? prefix.slice(0, newline) : prefix;
  } finally {
    await handle.close();
  }
}

/**
 * Lossy, no-follow header read for deletion ownership checks: a legacy v3
 * header can still identify its owner after one invalid UTF-8 byte is replaced.
 */
async function readJournalPrefixLossy(filePath: string): Promise<string | undefined> {
  let handle;
  try {
    handle = await fsPromises.open(
      filePath,
      fsConstants.O_RDONLY | fsConstants.O_NOFOLLOW | fsConstants.O_NONBLOCK,
    );
  } catch {
    return undefined;
  }
  try {
    if (!(await handle.stat()).isFile()) return undefined;
    const buffer = Buffer.alloc(JOURNAL_HEADER_SCAN_BYTES);
    const { bytesRead } = await handle.read(buffer, 0, JOURNAL_HEADER_SCAN_BYTES, 0);
    const prefix = buffer.subarray(0, bytesRead).toString("utf8");
    const newline = prefix.indexOf("\n");
    return newline >= 0 ? prefix.slice(0, newline) : prefix;
  } catch {
    return undefined;
  } finally {
    await handle.close();
  }
}

function journalHeaderOwnsChat(headerLine: string, chatId: string): boolean {
  try {
    const header = JSON.parse(headerLine) as {
      type?: unknown;
      version?: unknown;
      id?: unknown;
      metadata?: { kind?: unknown; chatId?: unknown };
    };
    return (
      header.type === "session" &&
      header.version === 3 &&
      header.id === chatId &&
      header.metadata?.kind === SESSION_METADATA_KIND &&
      header.metadata.chatId === chatId
    );
  } catch {
    return false;
  }
}

function currentJournalHeaderOwnsChat(headerLine: string, chatId: string): boolean {
  try {
    const header = JSON.parse(headerLine) as {
      kind?: unknown;
      version?: unknown;
      v?: unknown;
      storageVersion?: unknown;
      id?: unknown;
      metadata?: { kind?: unknown; chatId?: unknown };
    };
    return (
      header.kind === "header" &&
      (header.version === 4 || (header.v === 4 && header.storageVersion === 1)) &&
      header.id === chatId &&
      (header.v === 4 ||
        (header.metadata?.kind === SESSION_METADATA_KIND && header.metadata.chatId === chatId))
    );
  } catch {
    return false;
  }
}

function lossyJournalHeaderOwnerChatId(headerLine: string): string | undefined {
  try {
    const header = JSON.parse(headerLine) as {
      type?: unknown;
      kind?: unknown;
      version?: unknown;
      v?: unknown;
      storageVersion?: unknown;
      id?: unknown;
      metadata?: { kind?: unknown; chatId?: unknown };
    };
    if (typeof header.id !== "string") return undefined;
    if (
      header.type === "session" &&
      header.version === 3 &&
      header.metadata?.kind === SESSION_METADATA_KIND &&
      header.metadata.chatId === header.id
    ) {
      return header.id;
    }
    if (
      header.kind === "header" &&
      (header.version === 4 || (header.v === 4 && header.storageVersion === 1)) &&
      (header.v === 4 ||
        (header.metadata?.kind === SESSION_METADATA_KIND && header.metadata.chatId === header.id))
    ) {
      return header.id;
    }
    return undefined;
  } catch {
    return undefined;
  }
}

/** Read a stable descriptor without decoding or retaining the private journal body. */
async function inspectJournalHistory(
  filePath: string,
): Promise<{ chatId: string; hasBody: boolean }> {
  const handle = await fsPromises.open(
    filePath,
    fsConstants.O_RDONLY | fsConstants.O_NOFOLLOW | fsConstants.O_NONBLOCK,
  );
  try {
    if (!(await handle.stat()).isFile())
      throw new Error("Pi journal history is not a regular file.");
    const buffer = Buffer.alloc(JOURNAL_HEADER_SCAN_BYTES);
    const { bytesRead } = await handle.read(buffer, 0, buffer.length, 0);
    const bytes = buffer.subarray(0, bytesRead);
    const newline = bytes.indexOf(10);
    const prefix = decodeUtf8(newline >= 0 ? bytes.subarray(0, newline) : bytes);
    const header: unknown = JSON.parse(prefix);
    const id =
      header && typeof header === "object" && !Array.isArray(header)
        ? (header as { id?: unknown }).id
        : undefined;
    if (
      typeof id !== "string" ||
      !(journalHeaderOwnsChat(prefix, id) || currentJournalHeaderOwnsChat(prefix, id))
    ) {
      throw new Error("Pi journal history contains an unreadable session header.");
    }
    const currentHeader = JSON.parse(prefix) as { v?: number; storageVersion?: number };
    if (currentHeader.v === 4 && currentHeader.storageVersion === 1) {
      // New Pi stores an empty session's branch tip and Aiden metadata as
      // values. Scan records on this descriptor so only actual history (or
      // malformed data worth preserving) counts as private chat state.
      let pending = Buffer.alloc(0);
      let position = newline + 1;
      const substantive = (line: Buffer): boolean => {
        if (line.every((byte) => byte === 9 || byte === 10 || byte === 13 || byte === 32))
          return false;
        let record: Record<string, unknown>;
        try {
          record = JSON.parse(decodeUtf8(line)) as Record<string, unknown>;
        } catch {
          return true;
        }
        if (!record || typeof record !== "object" || Array.isArray(record)) return true;
        if (record.kind !== "value" || record.op !== "set") return true;
        if (record.namespace === "pi.branch.tip" && record.key === "main" && record.value === null)
          return false;
        if (record.namespace === "aiden" && record.key === "session-metadata") {
          const value = record.value as { kind?: unknown; chatId?: unknown } | undefined;
          return value?.kind !== SESSION_METADATA_KIND || value.chatId !== id;
        }
        return true;
      };
      while (true) {
        const next = await handle.read(buffer, 0, buffer.length, position);
        if (next.bytesRead === 0)
          return { chatId: id, hasBody: pending.length > 0 && substantive(pending) };
        position += next.bytesRead;
        const chunk = Buffer.concat([pending, buffer.subarray(0, next.bytesRead)]);
        let start = 0;
        for (let index = 0; index < chunk.length; index += 1) {
          if (chunk[index] !== 10) continue;
          if (substantive(chunk.subarray(start, index))) return { chatId: id, hasBody: true };
          start = index + 1;
        }
        pending = chunk.subarray(start);
        if (pending.length > JOURNAL_HEADER_SCAN_BYTES) return { chatId: id, hasBody: true };
      }
    }
    // Even a malformed body is private state worth preserving. Only an exact
    // validated header followed by ASCII JSON whitespace counts as empty.
    const hasContent = (chunk: Buffer) =>
      chunk.some((byte) => byte !== 9 && byte !== 10 && byte !== 13 && byte !== 32);
    if (newline >= 0 && hasContent(bytes.subarray(newline + 1)))
      return { chatId: id, hasBody: true };
    let position = bytesRead;
    while (true) {
      const next = await handle.read(buffer, 0, buffer.length, position);
      if (next.bytesRead === 0) return { chatId: id, hasBody: false };
      if (hasContent(buffer.subarray(0, next.bytesRead))) return { chatId: id, hasBody: true };
      position += next.bytesRead;
    }
  } finally {
    await handle.close();
  }
}

/** Only the exact scaffolding produced by a completed migration of an empty v3 journal is disposable. */
async function isCompletedEmptyMigration(
  promotedPath: string,
  chatId: string,
  root: string,
): Promise<boolean> {
  const backupPath = `${promotedPath}.v3-backup`;
  const receiptPath = `${promotedPath}.migration-v1.json`;
  if (!path.resolve(promotedPath).startsWith(`${path.resolve(root)}${path.sep}`)) return false;
  try {
    const receipt = parsePiSessionMigrationReceipt(
      JSON.parse(decodeUtf8(await readRegularFile(receiptPath, JOURNAL_HEADER_SCAN_BYTES))),
    );
    if (
      receipt.chatId !== chatId ||
      receipt.validation !== "passed" ||
      path.resolve(receipt.promotedPath) !== path.resolve(promotedPath) ||
      path.resolve(receipt.backupPath) !== path.resolve(backupPath) ||
      Object.values(receipt.counts).some((count) => count !== 0)
    )
      return false;
    const backup = await readRegularFile(backupPath, JOURNAL_HEADER_SCAN_BYTES);
    if (createHash("sha256").update(backup).digest("hex") !== receipt.sourceSha256) return false;
    const backupText = decodeUtf8(backup);
    if (backupText.split("\n").filter((line) => line.trim()).length !== 1) return false;
    const legacy = decodeLegacyPiSession(backupText);
    if (
      legacy.header.id !== chatId ||
      legacy.entries.length !== 0 ||
      legacy.tornFinalLine ||
      !journalHeaderOwnsChat(backupText.split("\n", 1)[0]!, chatId)
    )
      return false;
    const current = decodeUtf8(await readRegularFile(promotedPath, JOURNAL_HEADER_SCAN_BYTES));
    const records: unknown[] = current
      .split("\n")
      .filter((line) => line.trim())
      .map((line) => JSON.parse(line));
    if (records.length !== 5 || !current.endsWith("\n")) return false;
    const [header, metadataValue, lane, startedValue, finishedValue] = records;
    if (
      !startedValue ||
      typeof startedValue !== "object" ||
      !finishedValue ||
      typeof finishedValue !== "object"
    )
      return false;
    const started = (startedValue as Record<string, unknown>).value as
      | Record<string, unknown>
      | undefined;
    const finished = (finishedValue as Record<string, unknown>).value as
      | Record<string, unknown>
      | undefined;
    if (!started || !finished) return false;
    const uuid = "[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}";
    if (
      typeof started.id !== "string" ||
      !new RegExp(`^migration-${uuid}$`, "u").test(started.id) ||
      typeof finished.id !== "string" ||
      !new RegExp(`^migration-finished-${uuid}$`, "u").test(finished.id) ||
      !Number.isSafeInteger(started.timestamp) ||
      Number(started.timestamp) < 0 ||
      !Number.isSafeInteger(finished.timestamp) ||
      Number(finished.timestamp) < Number(started.timestamp)
    )
      return false;
    return (
      isDeepStrictEqual(header, {
        v: 4,
        kind: "header",
        id: chatId,
        storageVersion: 1,
        nextSeq: 5,
        createdAt: Date.parse(legacy.header.timestamp),
        cwd: legacy.header.cwd,
        ...(legacy.header.parentSession === undefined
          ? {}
          : { legacyParentSessionPath: legacy.header.parentSession }),
      }) &&
      isDeepStrictEqual(metadataValue, {
        kind: "value",
        op: "set",
        seq: 1,
        namespace: "aiden",
        key: "session-metadata",
        value: legacy.header.metadata,
      }) &&
      isDeepStrictEqual(lane, {
        kind: "value",
        op: "set",
        seq: 2,
        namespace: "pi.branch.tip",
        key: "main",
        value: null,
      }) &&
      isDeepStrictEqual(startedValue, {
        kind: "value",
        op: "set",
        seq: 3,
        namespace: "aiden.pi-legacy-record",
        key: started.id,
        value: {
          kind: "record",
          seq: 2,
          id: started.id,
          lane: "main",
          type: "operation_started",
          timestamp: started.timestamp,
          sourceLeafId: null,
          intent: { kind: "navigation", targetId: null, summarize: false },
        },
      }) &&
      isDeepStrictEqual(finishedValue, {
        kind: "value",
        op: "set",
        seq: 4,
        namespace: "aiden.pi-legacy-record",
        key: finished.id,
        value: {
          kind: "record",
          seq: 3,
          id: finished.id,
          lane: "main",
          type: "operation_finished",
          timestamp: finished.timestamp,
          runId: started.id,
          outcome: "completed",
        },
      })
    );
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return false;
    throw error;
  }
}

const PI084_BACKUP_SUFFIX = ".jsonl.pi084-backup";

/**
 * A Pi 0.84.4 rollback copy is disposable only when it holds no conversation:
 * an owned header-only journal, or the exact source of a promoted journal that
 * is itself the completed scaffolding of an empty v3 migration. Any other body
 * is private history.
 */
async function isDisposablePi084Backup(
  backupPath: string,
  chatId: string,
  root: string,
): Promise<boolean> {
  const history = await inspectJournalHistory(backupPath);
  if (history.chatId !== chatId) return false;
  let backupText: string;
  try {
    backupText = decodeUtf8(await readRegularFile(backupPath, JOURNAL_HEADER_SCAN_BYTES));
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "EFBIG") return false;
    throw error;
  }
  // inspectJournalHistory also accepts v3 and current headers; this suffix is
  // only ever written for an owned Pi 0.84.4 journal.
  const header = parseOldPiV4Header(backupText.split("\n", 1)[0] ?? "");
  if (
    header?.id !== chatId ||
    header.metadata?.kind !== SESSION_METADATA_KIND ||
    header.metadata.chatId !== chatId
  )
    return false;
  if (!history.hasBody) return true;
  const promotedPath = backupPath.slice(0, -".pi084-backup".length);
  if (!(await isCompletedEmptyMigration(promotedPath, chatId, root))) return false;
  let converted: string;
  try {
    converted = convertOldPiV4Journal(backupText).journal;
  } catch {
    return false;
  }
  return converted === decodeUtf8(await readRegularFile(promotedPath, JOURNAL_HEADER_SCAN_BYTES));
}

type JournalFileKind =
  | "jsonl"
  | "v3-backup"
  | "pi084-backup"
  | "migration-receipt"
  | "corrupt"
  | "other";

function classifyJournalFileName(name: string): JournalFileKind {
  if (name.endsWith(".jsonl")) return "jsonl";
  if (name.endsWith(".jsonl.v3-backup")) return "v3-backup";
  if (name.endsWith(PI084_BACKUP_SUFFIX)) return "pi084-backup";
  if (name.endsWith(".migration-v1.json")) return "migration-receipt";
  if (/\.jsonl\.corrupt-/u.test(name)) return "corrupt";
  return "other";
}

async function inspectMigrationReceiptFile(filePath: string): Promise<{
  stamp: string;
  receiptOwnerId?: string;
  historyHeaderValid: boolean;
}> {
  const handle = await fsPromises.open(
    filePath,
    fsConstants.O_RDONLY | fsConstants.O_NOFOLLOW | fsConstants.O_NONBLOCK,
  );
  let stamp: string;
  let bytes: Buffer;
  let oversized = false;
  try {
    const info = await handle.stat();
    if (!info.isFile()) throw new Error("Pi journal discovery found a non-regular file.");
    stamp = piSessionFileStamp(info);
    if (info.size > JOURNAL_HEADER_SCAN_BYTES) {
      oversized = true;
      bytes = Buffer.alloc(0);
    } else {
      const buffer = Buffer.alloc(JOURNAL_HEADER_SCAN_BYTES + 1);
      const { bytesRead } = await handle.read(buffer, 0, buffer.length, 0);
      if (bytesRead > JOURNAL_HEADER_SCAN_BYTES) {
        oversized = true;
        bytes = Buffer.alloc(0);
      } else {
        bytes = buffer.subarray(0, bytesRead);
      }
    }
  } finally {
    await handle.close();
  }
  if (oversized) {
    return { stamp, historyHeaderValid: false };
  }
  try {
    const receipt = parsePiSessionMigrationReceipt(JSON.parse(decodeUtf8(bytes)));
    return { stamp, receiptOwnerId: receipt.chatId, historyHeaderValid: true };
  } catch {
    return { stamp, historyHeaderValid: false };
  }
}

interface ScannedJournalFile {
  abs: string;
  rel: string;
  name: string;
  depth: number;
  stamp: string;
  kind: JournalFileKind;
}

interface SkippedJournalEntry {
  rel: string;
  reason: string;
}

interface ScannedJournalTree {
  signature: string;
  /** All `.jsonl`-bearing files (primary `.jsonl` and auxiliary files). */
  files: ScannedJournalFile[];
  /** Non-regular, symbolic-link, or unreadable entries skipped by a tolerant scan. */
  skipped: SkippedJournalEntry[];
  auxiliaryPaths: Set<string>;
}

function journalScanErrorReason(error: unknown): string {
  const code = (error as NodeJS.ErrnoException | undefined)?.code;
  return typeof code === "string" ? code : "unreadable";
}

/**
 * Lightweight single-walk directory-tree snapshot for `root`: catches any
 * created, renamed, deleted, or in-place-modified journal/migration/backup
 * file across `root` and its subdirectories without opening `.jsonl` files,
 * fails closed if any symbolic link or non-regular `.jsonl`-bearing file is
 * encountered, and excludes `root`'s own mtime/ctime and
 * `aiden-journal-index.json` staging files so index persistence does not
 * self-invalidate the tree signature.
 *
 * `tolerateInvalidEntries` restores delete/reconcile tolerance: bad entries are
 * skipped and reported in `skipped` instead of failing the whole walk.
 */
async function scanPiJournalTree(
  root: string,
  options: { tolerateInvalidEntries?: boolean } = {},
): Promise<ScannedJournalTree> {
  const tolerant = options.tolerateInvalidEntries === true;
  const parts: string[] = [];
  const files: ScannedJournalFile[] = [];
  const skipped: SkippedJournalEntry[] = [];
  const auxiliaryPaths = new Set<string>();
  const directories: Array<{ abs: string; rel: string; depth: number }> = [
    { abs: root, rel: "", depth: 0 },
  ];
  while (directories.length > 0) {
    const current = directories.pop()!;
    let dirStat;
    try {
      dirStat = await lstat(current.abs);
    } catch (error) {
      if (!tolerant || current.rel === "") throw error;
      const reason = journalScanErrorReason(error);
      skipped.push({ rel: current.rel, reason });
      parts.push(`x:${current.rel}:${reason}`);
      continue;
    }
    if (!dirStat.isDirectory() || dirStat.isSymbolicLink()) {
      if (!tolerant || current.rel === "") {
        throw new Error("Pi journal storage root must be a directory.");
      }
      skipped.push({ rel: current.rel, reason: "non-directory" });
      parts.push(`x:${current.rel}:non-directory`);
      continue;
    }
    let entries;
    try {
      entries = await readdir(current.abs, { withFileTypes: true });
    } catch (error) {
      if (!tolerant || current.rel === "") throw error;
      const reason = journalScanErrorReason(error);
      skipped.push({ rel: current.rel, reason });
      parts.push(`x:${current.rel}:${reason}`);
      continue;
    }
    entries.sort((left, right) => (left.name < right.name ? -1 : left.name > right.name ? 1 : 0));
    const subdirNames: string[] = [];
    const fileEntries: Array<{ abs: string; rel: string; name: string }> = [];
    for (const entry of entries) {
      if (entry.isSymbolicLink()) {
        if (!tolerant) {
          throw new Error("Pi journal storage contains an uninspectable symbolic link.");
        }
        const rel = current.rel ? `${current.rel}/${entry.name}` : entry.name;
        skipped.push({ rel, reason: "symbolic link" });
        parts.push(`x:${rel}:symlink`);
        continue;
      }
      const rel = current.rel ? `${current.rel}/${entry.name}` : entry.name;
      if (entry.isDirectory()) {
        subdirNames.push(entry.name);
        directories.push({
          abs: path.join(current.abs, entry.name),
          rel,
          depth: current.depth + 1,
        });
      } else if (entry.name.includes(".jsonl")) {
        fileEntries.push({ abs: path.join(current.abs, entry.name), rel, name: entry.name });
      }
    }
    if (current.rel === "") {
      parts.push(`d::${dirStat.dev}:${dirStat.ino}:${subdirNames.join(",")}`);
    } else {
      parts.push(
        `d:${current.rel}:${dirStat.dev}:${dirStat.ino}:${dirStat.mtimeMs}:${dirStat.ctimeMs}:${entries.length}`,
      );
    }
    if (fileEntries.length > 0) {
      const fileStats = await Promise.all(
        fileEntries.map(async (item) => {
          try {
            return { stat: await lstat(item.abs) };
          } catch (error) {
            if (!tolerant) throw error;
            return { error };
          }
        }),
      );
      for (let i = 0; i < fileEntries.length; i++) {
        const item = fileEntries[i]!;
        const result = fileStats[i]!;
        if ("error" in result) {
          const reason = journalScanErrorReason(result.error);
          skipped.push({ rel: item.rel, reason });
          parts.push(`x:${item.rel}:${reason}`);
          continue;
        }
        const st = result.stat;
        if (st.isSymbolicLink()) {
          if (!tolerant) {
            throw new Error("Pi journal storage contains an uninspectable symbolic link.");
          }
          skipped.push({ rel: item.rel, reason: "symbolic link" });
          parts.push(`x:${item.rel}:symlink`);
          continue;
        }
        if (!st.isFile()) {
          if (!tolerant) {
            throw new Error("Pi journal discovery found a non-regular file.");
          }
          skipped.push({ rel: item.rel, reason: "non-regular file" });
          parts.push(`x:${item.rel}:non-regular:${st.mode}`);
          continue;
        }
        parts.push(
          `f:${item.rel}:${st.dev}:${st.ino}:${st.mode}:${st.size}:${st.mtimeMs}:${st.ctimeMs}`,
        );
        const kind = classifyJournalFileName(item.name);
        const scanned: ScannedJournalFile = {
          abs: item.abs,
          rel: item.rel,
          name: item.name,
          depth: current.depth,
          stamp: piSessionFileStamp(st),
          kind,
        };
        files.push(scanned);
        if (
          item.name.endsWith(".jsonl.v3-backup") ||
          item.name.endsWith(".jsonl.migration-v1.json")
        ) {
          auxiliaryPaths.add(path.resolve(item.abs));
        }
      }
    }
  }
  return {
    signature: parts.join("\n"),
    files,
    skipped,
    auxiliaryPaths,
  };
}

/** Preserve a valid durable prefix when only the final JSONL write was torn. */
async function repairTornFinalLine(filePath: string): Promise<boolean> {
  const contents = await readFile(filePath, "utf8");
  if (!contents || contents.endsWith("\n")) return false;
  const finalNewline = contents.lastIndexOf("\n");
  if (finalNewline < 0) return false;
  const completePrefix = contents.slice(0, finalNewline + 1);
  try {
    for (const line of completePrefix.split("\n")) {
      if (line.trim()) JSON.parse(line);
    }
  } catch {
    return false;
  }
  const handle = await fsPromises.open(filePath, "r+");
  try {
    await handle.truncate(Buffer.byteLength(completePrefix, "utf8"));
    await handle.sync();
  } finally {
    await handle.close();
  }
  return true;
}

/**
 * Append visible messages that are not yet represented in Pi's journal.
 * Custom marker entries are ignored by Session.buildContext(), while making
 * crash recovery and repeated generation setup idempotent.
 */
export async function syncChatMessagesToPiSession(
  session: PiSessionPort,
  messages: readonly ChatMessage[],
  model: Model<Api>,
  _supportsImages: boolean,
  contentOverrides: ReadonlyMap<string, string> = new Map(),
  /** Host messages journaled right after a visible message, in its transaction (hook context, state update). */
  followingMessages: ReadonlyMap<string, readonly AgentMessage[]> = new Map(),
  /**
   * Custom entries journaled right before a visible message, in its
   * transaction (the chat head's state), so a message the branch already
   * holds skips them with it.
   */
  precedingEntries: ReadonlyMap<
    string,
    readonly { customType: string; data: unknown }[]
  > = new Map(),
): Promise<void> {
  const entries = await session.getBranch();
  const synchronized = new Set(
    entries.flatMap((entry) => {
      if (entry.type !== "custom" || entry.customType !== AIDEN_CHAT_MESSAGE_MARKER) {
        return [];
      }
      const id = markerId(entry.data);
      return id ? [id] : [];
    }),
  );

  for (const message of messages) {
    if (synchronized.has(message.id)) continue;
    // A prompt a UserPromptSubmit hook blocked never reaches the model, now or
    // on any later turn, so it is never journaled.
    if (isHookBlockedPrompt(message)) continue;
    const desired = chatMessageToPiMessage(
      message,
      model,
      // Journals are model-neutral. Request-time projection removes images and
      // extracts PDFs to text for models without native support, so a later
      // switch to a vision/PDF-capable model remains faithful.
      true,
      contentOverrides.get(message.id),
      true,
    );
    const context = await session.buildContext();
    const tail = context.messages[context.messages.length - 1];
    await appendPiTransaction(session, async () => {
      for (const entry of precedingEntries.get(message.id) ?? []) {
        await session.appendCustomEntry(entry.customType, entry.data);
      }
      // A process may have died after the Pi assistant was committed and the
      // visible chat was saved, but before its marker transaction. Reconcile
      // that exact terminal projection instead of duplicating the answer.
      if (!visibleAssistantAlreadyAtTail(tail, message, desired)) {
        await session.appendMessage(desired);
      }
      for (const following of followingMessages.get(message.id) ?? []) {
        await session.appendMessage(following);
      }
      await session.appendCustomEntry(AIDEN_CHAT_MESSAGE_MARKER, {
        chatMessageId: message.id,
      } satisfies ChatMessageMarker);
    });
    synchronized.add(message.id);
  }
}

/**
 * Execute from visible history while skills are disabled. Old journal messages
 * may contain expanded skill inputs, tool results, or summaries of those values.
 * They stay durable but must not enter inference, compaction, or history recall.
 * New messages still append to the real journal, including normal tool pairs.
 */
export async function projectVisibleHistoryWithoutSkills<M extends PiSessionMetadata>(
  session: PiSessionPort<M>,
  visibleMessages: readonly ChatMessage[],
  model: Model<Api>,
  forkSummary?: ChatForkSummaryV1,
): Promise<PiSessionPort<M>> {
  const messages = withoutHookBlockedPrompts(visibleMessages);
  const originalEntries = await session.getEntries();
  const originalLeafId = await session.getLeafId();
  const cutoff = originalEntries.reduce((latest, entry) => Math.max(latest, entry.seq), -1);
  const forkSummaryEntry = (marker: PiSessionEntry): PiSessionEntry[] =>
    forkSummary?.state === "ready" &&
    forkSummary.text &&
    marker.id === `visible-skill-free-marker-${forkSummary.afterMessageId}`
      ? [
          {
            type: "message",
            id: `visible-skill-free-${FORK_SUMMARY_ENTRY_PREFIX}${forkSummary.afterMessageId}`,
            parentId: null,
            seq: marker.seq,
            timestamp: marker.timestamp,
            message: {
              role: "branchSummary",
              summary: forkSummaryModelText(forkSummary),
              fromId: null,
              timestamp: marker.timestamp,
            },
          },
        ]
      : [];
  const durableBranch = await session.getBranch();
  const notesAfter = canvasStatusNotesByMessage(durableBranch);
  const visibleMessageIds = new Set(messages.map((message) => message.id));
  const attachedNotes = workspaceAttachedNotesByMessage(durableBranch, visibleMessageIds);
  const visible: PiSessionEntry[] = [
    ...attachedNotes.beforeFirst.map(
      (note): PiSessionEntry => ({
        ...note,
        seq: -messages.length * 2 - 1,
      }),
    ),
  ];
  for (const [index, message] of messages.entries()) {
    const marker: PiSessionEntry = {
      type: "custom",
      id: `visible-skill-free-marker-${message.id}`,
      parentId: null,
      seq: index * 2 + 1 - messages.length * 2,
      timestamp: message.createdAt,
      customType: AIDEN_CHAT_MESSAGE_MARKER,
      data: { chatMessageId: message.id },
    };
    visible.push(
      {
        type: "message",
        id: `visible-skill-free-${message.id}`,
        parentId: null,
        seq: index * 2 - messages.length * 2,
        timestamp: message.createdAt,
        message: chatMessageToPiMessage(message, model, true, undefined, true),
      },
      marker,
      // A fork's ready summary follows its last copied message here too; the
      // durable journal's copy is hidden with the rest of the skill-era entries.
      ...forkSummaryEntry(marker),
      // Design canvas notes earlier turns sent stay where they were, so
      // a turn whose counts are unchanged adds no note and the prefix holds.
      ...(notesAfter.get(message.id) ?? []).map(
        (note): PiSessionEntry => ({
          type: "message",
          id: `visible-skill-free-note-${note.id}`,
          parentId: null,
          seq: marker.seq,
          timestamp: note.timestamp,
          message: note.message,
        }),
      ),
      // Workspace-attached transition notes stay anchored to the turn where
      // the chat moved folders rather than sliding ahead of newer messages.
      ...(attachedNotes.afterMessage.get(message.id) ?? []).map(
        (note): PiSessionEntry => ({
          ...note,
          seq: marker.seq,
        }),
      ),
    );
  }
  // The on-demand tools the last run declared hold only tool names. Carried
  // forward, the next run declares them in the same place, so its cached tool
  // prefix holds; a run that declares a different list journals a new record
  // after the cutoff, which then wins.
  if (
    durableBranch.some(
      (entry) => entry.type === "custom" && entry.customType === ON_DEMAND_DECLARED_ENTRY,
    )
  ) {
    visible.push({
      type: "custom",
      id: "visible-skill-free-on-demand-declared",
      parentId: null,
      seq: -1,
      timestamp: 0,
      customType: ON_DEMAND_DECLARED_ENTRY,
      data: { names: onDemandDeclaredOfBranch(durableBranch) },
    });
  }
  for (const [index, entry] of visible.entries())
    entry.parentId = index === 0 ? null : visible[index - 1]!.id;
  // Compaction fences writes against the real durable leaf. Keep that identity
  // as an inert boundary after the synthetic prefix, without exposing its data.
  if (originalLeafId)
    visible.push({
      type: "custom",
      id: originalLeafId,
      parentId: visible[visible.length - 1]?.id ?? null,
      seq: cutoff,
      timestamp: 0,
      customType: "aiden.skills-hidden-context-boundary.v1",
    });
  const view = (projectors: Readonly<Record<string, PiEntryProjector>> = {}): PiSessionPort<M> => {
    const getBranch = async () => [
      ...structuredClone(visible),
      ...(await session.getBranch()).filter((entry) => entry.seq > cutoff),
    ];
    return {
      appendMessage: (message) => session.appendMessage(message),
      appendCustomEntry: (type, data) => session.appendCustomEntry(type, data),
      appendCompaction: (input) => session.appendCompaction(input),
      appendBranchSummary: () =>
        Promise.reject(new Error("A projected Pi session cannot append a branch summary.")),
      importBranch: () =>
        Promise.reject(new Error("A projected Pi session cannot import a branch.")),
      getBranch,
      // Recall must not bypass the projection by traversing historical branches.
      getEntries: getBranch,
      buildContext: async (given) => {
        const branch = given ?? (await getBranch());
        const lastCompaction = branch.findIndex(
          (entry, index) =>
            entry.type === "compaction" &&
            !branch.slice(index + 1).some((later) => later.type === "compaction"),
        );
        const entries = lastCompaction < 0 ? branch : branch.slice(lastCompaction);
        const messages: AgentMessage[] = [];
        for (const [index, entry] of entries.entries()) {
          if (entry.type === "message") messages.push(entry.message);
          else if (entry.type === "compaction") {
            messages.push({
              role: "compactionSummary",
              summary: entry.summary,
              tokensBefore: entry.tokensBefore,
              timestamp: entry.timestamp,
            });
            messages.push(...entry.retainedTail);
          } else if (entry.type === "custom") {
            messages.push(...(projectors[entry.customType]?.(entry, index, entries) ?? []));
          }
        }
        return { messages, thinkingLevel: "off", model: null, activeToolNames: null };
      },
      getLeafId: () => session.getLeafId(),
      getMetadata: () => session.getMetadata(),
      moveTo: (entryId) => session.moveTo(entryId),
      withEntryProjectors: (additional) => view({ ...projectors, ...additional }),
    };
  };
  return view();
}

/**
 * The design canvas notes on a branch (status notes and the reports on pages
 * Aiden wrote), by the chat message whose marker precedes them. They hold
 * only canvas counts, page findings, DESIGN.md paths and counts, and the
 * one-time design-system or DESIGN.md offer (colours and fonts reduced to a
 * strict shape), never skill data.
 */
function workspaceAttachedNotesByMessage(
  branch: readonly PiSessionEntry[],
  visibleMessageIds: ReadonlySet<string>,
): {
  beforeFirst: Extract<PiSessionEntry, { type: "message" }>[];
  afterMessage: Map<string, Extract<PiSessionEntry, { type: "message" }>[]>;
} {
  const beforeFirst: Extract<PiSessionEntry, { type: "message" }>[] = [];
  const afterMessage = new Map<string, Extract<PiSessionEntry, { type: "message" }>[]>();
  let lastVisibleMessageId: string | undefined;
  for (const entry of branch) {
    if (entry.type === "custom" && entry.customType === AIDEN_CHAT_MESSAGE_MARKER) {
      const id = markerId(entry.data);
      if (id && visibleMessageIds.has(id)) lastVisibleMessageId = id;
      continue;
    }
    if (entry.type !== "custom" || entry.customType !== AIDEN_WORKSPACE_ATTACHED_MARKER) continue;
    const info = parseWorkspaceAttachedBoundaryData(entry.data);
    if (!info) continue;
    const synthetic: Extract<PiSessionEntry, { type: "message" }> = {
      type: "message",
      id: `visible-skill-free-workspace-attached-${entry.id}`,
      parentId: null,
      seq: -1,
      timestamp: entry.timestamp,
      message: workspaceAttachedBoundaryMessage(info, entry.timestamp),
    };
    if (lastVisibleMessageId === undefined) {
      beforeFirst.push(synthetic);
    } else {
      afterMessage.set(lastVisibleMessageId, [
        ...(afterMessage.get(lastVisibleMessageId) ?? []),
        synthetic,
      ]);
    }
  }
  return { beforeFirst, afterMessage };
}

function canvasStatusNotesByMessage(
  branch: readonly PiSessionEntry[],
): Map<string, Extract<PiSessionEntry, { type: "message" }>[]> {
  const notes = new Map<string, Extract<PiSessionEntry, { type: "message" }>[]>();
  let after: string | undefined;
  for (const entry of branch) {
    if (entry.type === "custom" && entry.customType === AIDEN_CHAT_MESSAGE_MARKER)
      after = markerId(entry.data) ?? after;
    if (entry.type !== "message" || after === undefined) continue;
    const sections = (entry.message as { role?: unknown; sections?: Record<string, unknown> })
      .sections;
    if (
      entry.message.role !== "system" ||
      !sections ||
      !(CANVAS_STATUS_SECTION in sections || DESIGN_PAGE_INSPECT_SECTION in sections)
    ) {
      continue;
    }
    notes.set(after, [...(notes.get(after) ?? []), entry]);
  }
  return notes;
}

async function appendPiTransaction<T>(
  session: PiSessionPort,
  operation: () => Promise<T>,
): Promise<T> {
  const originalLeafId = await session.getLeafId();
  const transactionId = randomUUID();
  try {
    await session.appendCustomEntry(AIDEN_PI_TRANSACTION, {
      transactionId,
      phase: "begin",
    } satisfies PiTransactionMarker);
    const result = await operation();
    await session.appendCustomEntry(AIDEN_PI_TRANSACTION, {
      transactionId,
      phase: "commit",
    } satisfies PiTransactionMarker);
    return result;
  } catch (error) {
    try {
      await session.moveTo(originalLeafId);
    } catch (rollbackError) {
      throw new Error(
        `The Pi journal write failed and its partial branch could not be rolled back: ${error instanceof Error ? error.message : String(error)}; rollback: ${rollbackError instanceof Error ? rollbackError.message : String(rollbackError)}`,
      );
    }
    throw error;
  }
}

/** Hold a generation suffix open until its visible assistant is durable. */
export async function beginPiGenerationTurn(session: PiSessionPort): Promise<string> {
  const transactionId = randomUUID();
  await session.appendCustomEntry(AIDEN_PI_TRANSACTION, {
    transactionId,
    phase: "begin",
  } satisfies PiTransactionMarker);
  return transactionId;
}

export async function commitPiGenerationTurn(
  session: PiSessionPort,
  transactionId: string,
): Promise<void> {
  await session.appendCustomEntry(AIDEN_PI_TRANSACTION, {
    transactionId,
    phase: "commit",
  } satisfies PiTransactionMarker);
}

export interface PiVisibleTurnLease {
  readonly started: boolean;
  commit(
    visibleChatMessageId: string,
    options?: { markerAlreadyPersisted?: boolean },
  ): Promise<void>;
  rollback(): Promise<void>;
}

/**
 * Own the Pi side of Aiden's cross-store visible-turn boundary. ChatStore
 * remains a separate durable system, so callers persist it first and then
 * commit this lease; either failure path can idempotently restore the source
 * leaf without knowing Pi transaction mechanics.
 */
export async function beginPiVisibleTurnLease(
  session: PiSessionPort,
  onBeginError?: (error: unknown) => void,
): Promise<PiVisibleTurnLease> {
  let sourceLeafId: string | null | undefined;
  let transactionId: string | undefined;
  try {
    sourceLeafId = await session.getLeafId();
    transactionId = await beginPiGenerationTurn(session);
  } catch (error) {
    try {
      onBeginError?.(error);
    } catch {
      // Diagnostics cannot alter the lease's fail-closed state.
    }
  }
  let closed = false;
  return {
    started: transactionId !== undefined,
    async commit(
      visibleChatMessageId: string,
      options: { markerAlreadyPersisted?: boolean } = {},
    ): Promise<void> {
      if (closed) throw new Error("The Pi visible-turn lease is closed.");
      if (!transactionId) {
        throw new Error("The Pi visible-turn transaction did not start.");
      }
      if (!options.markerAlreadyPersisted) {
        await appendPiMessages(session, [], visibleChatMessageId);
      }
      await commitPiGenerationTurn(session, transactionId);
      closed = true;
    },
    async rollback(): Promise<void> {
      if (closed) return;
      if (sourceLeafId !== undefined) await session.moveTo(sourceLeafId);
      closed = true;
    },
  };
}

async function recoverUncommittedTransaction(session: PiSessionPort): Promise<void> {
  const branch = await session.getBranch();
  const open = new Map<string, string | null>();
  for (const entry of branch) {
    if (entry.type !== "custom" || entry.customType !== AIDEN_PI_TRANSACTION) continue;
    const marker = transactionMarker(entry.data);
    if (!marker) continue;
    if (marker.phase === "begin") open.set(marker.transactionId, entry.parentId);
    else open.delete(marker.transactionId);
  }
  if (open.size === 0) return;
  // Writes are serialized per Session. The earliest open envelope owns every
  // later suffix record, including any partially appended message batch.
  const earliest = branch.find(
    (entry) =>
      entry.type === "custom" &&
      entry.customType === AIDEN_PI_TRANSACTION &&
      transactionMarker(entry.data)?.phase === "begin" &&
      open.has(transactionMarker(entry.data)?.transactionId ?? ""),
  );
  if (earliest) await session.moveTo(earliest.parentId);
}

export async function appendPiMessages(
  session: PiSessionPort,
  messages: readonly AgentMessage[],
  visibleChatMessageId?: string,
): Promise<void> {
  await appendPiTransaction(session, async () => {
    for (const message of messages) await session.appendMessage(message);
    if (visibleChatMessageId) {
      await session.appendCustomEntry(AIDEN_CHAT_MESSAGE_MARKER, {
        chatMessageId: visibleChatMessageId,
      } satisfies ChatMessageMarker);
    }
  });
}

/**
 * Install a private, idempotent no-repeat boundary for effects whose tool
 * result may have been rolled out of the Pi branch by crash recovery. Exact
 * arguments never enter this message. A later model must inspect state or ask
 * before repeating an operation that may already have happened.
 */
export async function recordPiEffectRecoveryBoundary(
  session: PiSessionPort,
  effects: readonly DurablePiRuntimeEffect[],
  /**
   * What the caller knows those calls already did, given the pending
   * effects (for example the chats a cut-off `child_chats` start made).
   */
  describe?: (pending: readonly DurablePiRuntimeEffect[]) => Promise<string | undefined>,
): Promise<void> {
  if (effects.length === 0) return;
  const entries = await session.getBranch();
  const recorded = new Set(
    entries.flatMap((entry) => {
      if (entry.type !== "custom" || entry.customType !== AIDEN_EFFECT_RECOVERY_MARKER) return [];
      const id = effectRecoveryId(entry.data);
      return id ? [id] : [];
    }),
  );
  const pending = effects.filter((effect) => !recorded.has(effect.effectId));
  if (pending.length === 0) return;
  const toolNames = [...new Set(pending.map(({ toolName }) => toolName))].slice(0, 20);
  const tools = toolNames.length > 0 ? ` Tools involved: ${toolNames.join(", ")}.` : "";
  const known = (await describe?.(pending).catch(() => undefined))?.trim();
  const message: AgentMessage = {
    role: "assistant",
    content: [
      {
        type: "text",
        text:
          "Aiden recovery boundary: one or more prior tool calls may have crossed execution before their results were durably committed." +
          tools +
          " Do not repeat these operations automatically. Inspect the current state or ask the user before retrying." +
          (known ? ` ${known}` : ""),
      },
    ],
    api: "openai-completions",
    provider: "aiden",
    model: "effect-recovery",
    usage: {
      input: 0,
      output: 0,
      cacheRead: 0,
      cacheWrite: 0,
      totalTokens: 0,
      cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, total: 0 },
    },
    stopReason: "stop",
    timestamp: Date.now(),
  };
  await appendPiTransaction(session, async () => {
    await session.appendMessage(message);
    for (const effect of pending) {
      await session.appendCustomEntry(AIDEN_EFFECT_RECOVERY_MARKER, {
        effectId: effect.effectId,
      } satisfies PiEffectRecoveryMarker);
    }
  });
}

const AIDEN_WORKSPACE_ATTACHED_MARKER = "aiden.workspace-attached.v1";

export interface PiWorkspaceAttachedBoundaryInfo {
  targetWorkspaceId: string;
  targetWorkspaceName: string;
  targetFolderPath: string;
  copiedPaths?: readonly string[];
  /**
   * Where the chat ran before: its own temporary private folder (the
   * default, as older journals recorded), another workspace, or the same
   * workspace whose missing folder was replaced by another one.
   */
  from?: "private-folder" | "workspace" | "folder-changed";
  /** The chat moved to a fresh No workspace folder of its own. */
  toPrivateFolder?: boolean;
}

function parseWorkspaceAttachedBoundaryData(data: unknown): PiWorkspaceAttachedBoundaryInfo | null {
  if (!data || typeof data !== "object" || Array.isArray(data)) return null;
  const record = data as Record<string, unknown>;
  if (typeof record.targetWorkspaceId !== "string" || typeof record.targetFolderPath !== "string") {
    return null;
  }
  const targetWorkspaceName =
    typeof record.targetWorkspaceName === "string" && record.targetWorkspaceName.trim()
      ? record.targetWorkspaceName
      : path.basename(record.targetFolderPath) || record.targetWorkspaceId;
  const copiedPaths = Array.isArray(record.copiedPaths)
    ? record.copiedPaths.filter((item): item is string => typeof item === "string").slice(0, 40)
    : [];
  const from =
    record.from === "workspace" || record.from === "folder-changed"
      ? record.from
      : "private-folder";
  return {
    targetWorkspaceId: record.targetWorkspaceId,
    targetWorkspaceName,
    targetFolderPath: record.targetFolderPath,
    copiedPaths,
    from,
    ...(record.toPrivateFolder === true ? { toPrivateFolder: true } : {}),
  };
}

function workspaceBoundaryLead(info: PiWorkspaceAttachedBoundaryInfo): string {
  if (info.from === "folder-changed") {
    return `Aiden workspace boundary: the folder of workspace "${info.targetWorkspaceName}" went missing and the person pointed the workspace at another folder (${info.targetFolderPath}).`;
  }
  if (info.toPrivateFolder) {
    return `Aiden workspace boundary: this conversation was moved out of its workspace into a new, empty private folder of its own (${info.targetFolderPath}).`;
  }
  if (info.from === "workspace") {
    return `Aiden workspace boundary: this conversation was moved from another workspace to workspace "${info.targetWorkspaceName}" (${info.targetFolderPath}).`;
  }
  return `Aiden workspace boundary: this conversation was attached from its temporary private folder to workspace "${info.targetWorkspaceName}" (${info.targetFolderPath}).`;
}

function workspaceAttachedBoundaryMessage(
  info: PiWorkspaceAttachedBoundaryInfo,
  timestamp = Date.now(),
): AgentMessage {
  const copied = (info.copiedPaths ?? []).slice(0, 40);
  const copiedSuffix =
    copied.length > 0 ? ` Copied scratch files now in this workspace: ${copied.join(", ")}.` : "";
  return {
    role: "assistant",
    content: [
      {
        type: "text",
        text:
          workspaceBoundaryLead(info) +
          " Earlier file paths or tool outputs in this history came from the previous folder. Inspect the current workspace before assuming earlier files or commands apply here." +
          copiedSuffix,
      },
    ],
    api: "openai-completions",
    provider: "aiden",
    model: "workspace-attached",
    usage: {
      input: 0,
      output: 0,
      cacheRead: 0,
      cacheWrite: 0,
      totalTokens: 0,
      cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, total: 0 },
    },
    stopReason: "stop",
    timestamp,
  };
}

/**
 * Append a workspace-transition boundary into an existing Pi journal so the
 * model knows earlier paths/tool outputs came from the chat's private scratch
 * folder and later turns now run inside the attached project workspace.
 */
export async function recordPiWorkspaceAttachedBoundary(
  session: PiSessionPort,
  info: PiWorkspaceAttachedBoundaryInfo,
): Promise<void> {
  const copied = (info.copiedPaths ?? []).slice(0, 40);
  const message = workspaceAttachedBoundaryMessage(info);
  await appendPiTransaction(session, async () => {
    await session.appendMessage(message);
    await session.appendCustomEntry(AIDEN_WORKSPACE_ATTACHED_MARKER, {
      targetWorkspaceId: info.targetWorkspaceId,
      targetWorkspaceName: info.targetWorkspaceName,
      targetFolderPath: info.targetFolderPath,
      copiedPaths: copied,
      ...(info.from ? { from: info.from } : {}),
      ...(info.toPrivateFolder ? { toPrivateFolder: true } : {}),
    });
  });
}

const FORK_SUMMARY_ENTRY_PREFIX = "aiden-fork-summary-";

function forkSummaryFileSection(tag: string, paths: readonly string[]): string {
  return paths.length > 0 ? `\n\n<${tag}>\n${paths.join("\n")}\n</${tag}>` : "";
}

/** The text a ready fork summary contributes to the fork's model context. */
export function forkSummaryModelText(summary: Pick<ChatForkSummaryV1, "text" | "files">): string {
  return (
    "This chat was forked from another chat. After the fork point, the original chat continued as summarized here; " +
    "none of it has happened in this chat.\n\n" +
    (summary.text ?? "") +
    forkSummaryFileSection("read-files", summary.files?.read ?? []) +
    forkSummaryFileSection("modified-files", summary.files?.modified ?? [])
  );
}

/**
 * Place a ready fork summary in the journal right after the fork's last
 * copied message, once. Messages through that point are synchronized first,
 * so a journal created lazily still orders the summary before anything newer.
 * Returns false when the summary is not ready or its place has already
 * passed (a later message is synchronized).
 */
export async function ensurePiForkSummary(
  session: PiSessionPort,
  messages: readonly ChatMessage[],
  summary: ChatForkSummaryV1 | undefined,
  model: Model<Api>,
  supportsImages: boolean,
): Promise<boolean> {
  if (summary?.state !== "ready" || !summary.text) return false;
  const id = `${FORK_SUMMARY_ENTRY_PREFIX}${summary.afterMessageId}`;
  const through = messages.findIndex((message) => message.id === summary.afterMessageId);
  if (through < 0) return false;
  const branch = await session.getBranch();
  if (branch.some((entry) => entry.id === id)) return false;
  const later = new Set(messages.slice(through + 1).map((message) => message.id));
  const passed = branch.some((entry) => {
    if (entry.type !== "custom" || entry.customType !== AIDEN_CHAT_MESSAGE_MARKER) return false;
    const marked = markerId(entry.data);
    return marked !== undefined && later.has(marked);
  });
  if (passed) return false;
  await syncChatMessagesToPiSession(session, messages.slice(0, through + 1), model, supportsImages);
  await session.appendBranchSummary({
    id,
    fromId: null,
    summary: forkSummaryModelText(summary),
    details: { readFiles: summary.files?.read ?? [], modifiedFiles: summary.files?.modified ?? [] },
  });
  return true;
}

/** One visible message carried into a fork, paired with the source message it copies. */
export interface PiForkedChatMessage {
  sourceId: string;
  id: string;
}

/**
 * The source branch prefix a fork may reuse: everything through the last
 * copied message's marker, extended to the commit that closes every Aiden
 * transaction open at that point. Returns undefined when that boundary is
 * not provable (no marker, a later message inside the open envelope, or a
 * transaction that never commits), so the caller rebuilds from visible
 * history instead of guessing.
 */
export function piJournalForkPrefix(
  branch: readonly PiSessionEntry[],
  copied: readonly PiForkedChatMessage[],
): PiSessionEntry[] | undefined {
  const lastSourceId = copied[copied.length - 1]?.sourceId;
  if (lastSourceId === undefined) return undefined;
  let markerIndex = -1;
  for (let index = branch.length - 1; index >= 0; index -= 1) {
    const entry = branch[index]!;
    if (
      entry.type === "custom" &&
      entry.customType === AIDEN_CHAT_MESSAGE_MARKER &&
      markerId(entry.data) === lastSourceId
    ) {
      markerIndex = index;
      break;
    }
  }
  if (markerIndex < 0) return undefined;
  const transactionAt = (index: number) => {
    const entry = branch[index];
    return entry?.type === "custom" && entry.customType === AIDEN_PI_TRANSACTION
      ? transactionMarker(entry.data)
      : undefined;
  };
  const open = new Set<string>();
  for (let index = 0; index <= markerIndex; index += 1) {
    const marker = transactionAt(index);
    if (marker?.phase === "begin") open.add(marker.transactionId);
    else if (marker) open.delete(marker.transactionId);
  }
  let cutIndex = markerIndex;
  while (open.size > 0) {
    cutIndex += 1;
    // Only commits may separate the marker from its closing boundary.
    const marker = transactionAt(cutIndex);
    if (marker?.phase !== "commit") return undefined;
    open.delete(marker.transactionId);
  }
  return branch.slice(0, cutIndex + 1);
}

export interface PiCompactionSessionStoreOptions {
  root: () => Promise<string>;
  /** Resolve the location without creating it when inspecting cleanup eligibility. */
  readOnlyRoot?: () => Promise<string>;
  rollout?: {
    load(): Promise<PiUpgradeRolloutDocument>;
    development: boolean;
    behaviorEnabled: boolean;
  };
}

/**
 * Outcome of the rollout-aware open probe. Generation callers run the turn
 * journalless when the probe reports a reason instead of a session, while
 * `openChat` keeps its fail-closed throws for background callers.
 */
export type PiOpenChatIfEligibleResult =
  | { session: PiSessionPort<PiPersistentSessionMetadata> }
  | { session: undefined; reason: "v4_creation_rollout" | "legacy_migration_deferred" };

interface IndexedJournalFileEntry {
  rel: string;
  abs: string;
  depth: number;
  kind: JournalFileKind;
  record: CachedJournalFileRecord;
}

interface DirIndexState {
  root: string;
  signature: string;
  filesByRel: Map<string, IndexedJournalFileEntry>;
  sessionsByChatId: Map<string, PiPersistentSessionMetadata[]>;
  /** Primary `.jsonl` legacy v3 paths by owner chatId. */
  legacyPathsByChatId: Map<string, string[]>;
  /** All `.jsonl`-bearing files (including `.v3-backup`, `.corrupt-*`, etc.) whose header is an owned legacy v3 header. */
  allLegacyHeaderPathsByChatId: Map<string, string[]>;
  /** Primary `.jsonl` v4 paths by owner chatId. */
  currentPathsByChatId: Map<string, string[]>;
  /** Auxiliary (non-primary `.jsonl`) entries indexed by owner chatId. */
  auxiliaryEntriesByChatId: Map<string, IndexedJournalFileEntry[]>;
}

function isValidPersistedDirCache(value: unknown): value is PersistedDirCache {
  if (!value || typeof value !== "object" || Array.isArray(value)) return false;
  const candidate = value as Partial<PersistedDirCache>;
  if (typeof candidate.signature !== "string") return false;
  if (candidate.validationVersion !== DIR_CACHE_VALIDATION_VERSION) return false;
  if (!candidate.files || typeof candidate.files !== "object" || Array.isArray(candidate.files)) {
    return false;
  }
  for (const record of Object.values(candidate.files)) {
    if (!record || typeof record !== "object" || Array.isArray(record)) return false;
    const typed = record as Partial<CachedJournalFileRecord>;
    if (typeof typed.stamp !== "string") return false;
    if (typed.historyHeaderValid !== undefined && typeof typed.historyHeaderValid !== "boolean") {
      return false;
    }
    for (const owner of [
      typed.legacyOwnerId,
      typed.currentHeaderOwnerId,
      typed.migrationBackupOwnerId,
      typed.receiptOwnerId,
    ]) {
      if (owner !== undefined && (typeof owner !== "string" || owner.length === 0)) return false;
    }
  }
  return true;
}

function buildDirIndexState(
  root: string,
  signature: string,
  entries: readonly IndexedJournalFileEntry[],
): DirIndexState {
  const filesByRel = new Map<string, IndexedJournalFileEntry>();
  const sessionsByChatId = new Map<string, PiPersistentSessionMetadata[]>();
  const legacyPathsByChatId = new Map<string, string[]>();
  const allLegacyHeaderPathsByChatId = new Map<string, string[]>();
  const currentPathsByChatId = new Map<string, string[]>();
  const auxiliaryEntriesByChatId = new Map<string, IndexedJournalFileEntry[]>();
  for (const entry of entries) {
    filesByRel.set(entry.rel, entry);
    const { record, abs, kind } = entry;
    if (record.legacyOwnerId) {
      const allLegacy = allLegacyHeaderPathsByChatId.get(record.legacyOwnerId) ?? [];
      allLegacy.push(abs);
      allLegacyHeaderPathsByChatId.set(record.legacyOwnerId, allLegacy);
      if (kind === "jsonl") {
        const list = legacyPathsByChatId.get(record.legacyOwnerId) ?? [];
        list.push(abs);
        legacyPathsByChatId.set(record.legacyOwnerId, list);
      }
    }
    if (kind === "jsonl") {
      if (record.currentHeaderOwnerId) {
        const list = currentPathsByChatId.get(record.currentHeaderOwnerId) ?? [];
        list.push(abs);
        currentPathsByChatId.set(record.currentHeaderOwnerId, list);
      }
      if (record.session && record.session.metadata?.kind === SESSION_METADATA_KIND) {
        const list = sessionsByChatId.get(record.session.id) ?? [];
        list.push(record.session);
        sessionsByChatId.set(record.session.id, list);
      }
    } else {
      const owners = new Set<string>();
      if (record.legacyOwnerId) owners.add(record.legacyOwnerId);
      if (record.currentHeaderOwnerId) owners.add(record.currentHeaderOwnerId);
      if (record.receiptOwnerId) owners.add(record.receiptOwnerId);
      for (const owner of owners) {
        const list = auxiliaryEntriesByChatId.get(owner) ?? [];
        list.push(entry);
        auxiliaryEntriesByChatId.set(owner, list);
      }
    }
  }
  for (const list of sessionsByChatId.values()) {
    if (list.length > 1) {
      list.sort((a, b) => b.createdAt - a.createdAt || a.id.localeCompare(b.id));
    }
  }
  return {
    root,
    signature,
    filesByRel,
    sessionsByChatId,
    legacyPathsByChatId,
    allLegacyHeaderPathsByChatId,
    currentPathsByChatId,
    auxiliaryEntriesByChatId,
  };
}

async function patchDirIndexAfterSingleFileCreate(
  root: string,
  previous: DirIndexState,
  afterTree: ScannedJournalTree,
  chatId: string,
  persisted: PiPersistentSessionMetadata,
): Promise<DirIndexState | undefined> {
  const expectedRel = path.relative(root, persisted.path).split(path.sep).join("/");
  const addedFile = afterTree.files.find(
    (file) => file.rel === expectedRel && file.kind === "jsonl",
  );
  if (!addedFile) return undefined;
  const addedUnexpected = afterTree.files.some(
    (file) => file.rel !== expectedRel && !previous.filesByRel.has(file.rel),
  );
  if (addedUnexpected) return undefined;
  let inspected;
  try {
    inspected = await inspectPiSessionFile(addedFile.abs, { includeSession: false });
  } catch {
    return undefined;
  }
  if (
    inspected.stamp !== addedFile.stamp ||
    inspected.historyHeaderValid !== true ||
    inspected.currentHeaderOwnerId !== chatId
  ) {
    return undefined;
  }
  const updatedEntries: IndexedJournalFileEntry[] = [];
  for (const file of afterTree.files) {
    if (file.rel === expectedRel) {
      updatedEntries.push({
        rel: file.rel,
        abs: file.abs,
        depth: file.depth,
        kind: file.kind,
        record: {
          stamp: inspected.stamp,
          historyHeaderValid: inspected.historyHeaderValid,
          ...(inspected.legacyOwnerId ? { legacyOwnerId: inspected.legacyOwnerId } : {}),
          ...(inspected.currentHeaderOwnerId
            ? { currentHeaderOwnerId: inspected.currentHeaderOwnerId }
            : {}),
          ...(inspected.migrationBackupOwnerId
            ? { migrationBackupOwnerId: inspected.migrationBackupOwnerId }
            : {}),
          ...(file.depth === 1 ? { session: persisted } : {}),
        },
      });
    } else {
      const existingEntry = previous.filesByRel.get(file.rel);
      if (existingEntry && existingEntry.record.stamp === file.stamp) {
        updatedEntries.push(existingEntry);
      } else {
        return undefined;
      }
    }
  }
  return buildDirIndexState(root, afterTree.signature, updatedEntries);
}

function patchDirIndexAfterDelete(
  root: string,
  previous: DirIndexState,
  afterTree: ScannedJournalTree,
): DirIndexState | undefined {
  const updatedEntries: IndexedJournalFileEntry[] = [];
  for (const file of afterTree.files) {
    const existingEntry = previous.filesByRel.get(file.rel);
    if (existingEntry && existingEntry.record.stamp === file.stamp) {
      updatedEntries.push(existingEntry);
    } else {
      return undefined;
    }
  }
  return buildDirIndexState(root, afterTree.signature, updatedEntries);
}

function patchDirIndexAfterExistingOpen(
  root: string,
  previous: DirIndexState,
  afterTree: ScannedJournalTree,
  openedPath: string,
): DirIndexState | undefined {
  const openedRel = path.relative(root, openedPath).split(path.sep).join("/");
  const updatedEntries: IndexedJournalFileEntry[] = [];
  for (const file of afterTree.files) {
    const existingEntry = previous.filesByRel.get(file.rel);
    if (!existingEntry) return undefined;
    if (file.rel === openedRel) {
      updatedEntries.push({
        ...existingEntry,
        record: {
          ...existingEntry.record,
          stamp: file.stamp,
        },
      });
    } else if (existingEntry.record.stamp === file.stamp) {
      updatedEntries.push(existingEntry);
    } else {
      return undefined;
    }
  }
  return buildDirIndexState(root, afterTree.signature, updatedEntries);
}

function serializeDirCache(dirIndex: DirIndexState): PersistedDirCache {
  const files: Record<string, CachedJournalFileRecord> = {};
  for (const [rel, entry] of dirIndex.filesByRel) {
    // Quarantines accumulate without bound; keep them out of the whole-file cache payload.
    if (entry.kind === "corrupt") continue;
    files[rel] = entry.record;
  }
  return {
    signature: dirIndex.signature,
    validationVersion: DIR_CACHE_VALIDATION_VERSION,
    files,
  };
}

/** Durable, private Pi JSONL journals keyed one-to-one with Aiden chats. */
export class PiCompactionSessionStore {
  private repositoryPromise?: Promise<{
    repo: PiSessionRepositoryPort;
    root: string;
  }>;
  private readonly sessions = new Map<string, PiSessionPort<PiPersistentSessionMetadata>>();
  private readonly opening = new Map<string, Promise<PiOpenChatIfEligibleResult>>();
  private readonly quarantined = new Map<string, Promise<void>>();
  private indexMutation: Promise<void> = Promise.resolve();
  /** Monotonic counter incremented on every store disk mutation to fence `dirIndex`. */
  private dirMutationVersion = 0;
  /** Directory-signature and per-file-stamp indexed view of `root`. */
  private dirIndex?: DirIndexState;
  /** Last known `chats` map and `dirCache` signature persisted in `aiden-journal-index.json`. */
  private persistedChatsById?: { root: string; chats: Map<string, Set<string>> };
  private persistedDirCacheSignature?: string;

  constructor(private readonly options: PiCompactionSessionStoreOptions) {}

  /**
   * Prevent a chat journal from being reused while a non-abortable storage
   * operation is still settling. The quarantine is removed only after the
   * caller's recovery completes successfully; a failed recovery remains
   * fail-closed until process restart can run normal journal recovery.
   */
  quarantineChatUntilRecovered(chatId: string, recovery: Promise<void>): void {
    if (!SAFE_SESSION_ID.test(chatId)) {
      throw new Error("Invalid chat identity for the Pi compaction journal.");
    }
    const guarded: Promise<void> = recovery.then(() => {
      if (this.quarantined.get(chatId) === guarded) {
        this.quarantined.delete(chatId);
      }
    });
    this.quarantined.set(chatId, guarded);
    void guarded.catch(() => undefined);
  }

  private assertNotQuarantined(chatId: string): void {
    if (this.quarantined.has(chatId)) {
      throw new Error("The Pi journal is waiting for an indeterminate write to recover.");
    }
  }

  private recordPersistedIndexState(root: string, index: JournalIndex): void {
    const chats = new Map<string, Set<string>>();
    for (const [id, paths] of Object.entries(index.chats)) {
      chats.set(id, new Set(paths.map((filePath) => path.resolve(filePath))));
    }
    this.persistedChatsById = { root, chats };
    this.persistedDirCacheSignature = index.dirCache?.signature;
  }

  /**
   * Read the journal index. A missing file is an empty index; unparseable or
   * malformed bytes are copied aside (content-addressed, so repeated reads do
   * not multiply copies) before the next mutation replaces them. Any other
   * read failure is rethrown: treating an unreadable index as empty would let
   * the next mutation silently drop every other chat's journal paths.
   */
  private async readIndex(root: string): Promise<JournalIndex> {
    const target = path.join(root, JOURNAL_INDEX_FILE);
    let bytes: Buffer;
    try {
      bytes = await readFile(target);
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") return { version: 1, chats: {} };
      throw error;
    }
    try {
      const parsed = JSON.parse(bytes.toString("utf8")) as Partial<JournalIndex> | null;
      if (
        parsed?.version === 1 &&
        parsed.chats &&
        typeof parsed.chats === "object" &&
        !Array.isArray(parsed.chats)
      ) {
        return {
          version: 1,
          chats: parsed.chats as Record<string, string[]>,
          ...(isValidPersistedDirCache(parsed.dirCache) ? { dirCache: parsed.dirCache } : {}),
        };
      }
    } catch (error) {
      if (!(error instanceof SyntaxError)) throw error;
    }
    await this.preserveUnreadableIndex(target, bytes);
    return { version: 1, chats: {} };
  }

  private async preserveUnreadableIndex(target: string, bytes: Buffer): Promise<void> {
    const digest = createHash("sha256").update(bytes).digest("hex").slice(0, 16);
    const preserved = path.join(
      path.dirname(target),
      `.${path.basename(target)}.${digest}.corrupt`,
    );
    try {
      await writeFileAtomic(preserved, bytes, { mode: 0o600, exclusive: true });
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== "EEXIST") throw error;
    }
  }

  private async mutateIndex(root: string, mutation: (index: JournalIndex) => void): Promise<void> {
    const operation = this.indexMutation.then(async () => {
      const index = await this.readIndex(root);
      delete index.dirCache;
      mutation(index);
      await writeFileAtomic(path.join(root, JOURNAL_INDEX_FILE), `${JSON.stringify(index)}\n`, {
        mode: 0o600,
      });
      this.recordPersistedIndexState(root, index);
    });
    this.indexMutation = operation.catch(() => undefined);
    return operation;
  }

  private async persistDirCacheIfCurrent(
    root: string,
    expectedVersion: number,
    dirIndex: DirIndexState,
  ): Promise<void> {
    const operation = this.indexMutation.then(async () => {
      if (this.opening.size !== 0 || this.dirMutationVersion !== expectedVersion) return;
      const index = await this.readIndex(root);
      if (index.dirCache?.signature === dirIndex.signature) {
        this.recordPersistedIndexState(root, index);
        return;
      }
      index.dirCache = serializeDirCache(dirIndex);
      await writeFileAtomic(path.join(root, JOURNAL_INDEX_FILE), `${JSON.stringify(index)}\n`, {
        mode: 0o600,
      });
      this.recordPersistedIndexState(root, index);
    });
    this.indexMutation = operation.catch(() => undefined);
    return operation;
  }

  private async rememberPath(
    root: string,
    chatId: string,
    filePath: string,
    dirCache?: PersistedDirCache,
  ): Promise<void> {
    const resolvedRoot = `${path.resolve(root)}${path.sep}`;
    const resolvedPath = path.resolve(filePath);
    if (!resolvedPath.startsWith(resolvedRoot)) {
      throw new Error("Pi journal metadata escaped its private storage root.");
    }
    await this.mutateIndex(root, (index) => {
      const paths = new Set(index.chats[chatId] ?? []);
      paths.add(resolvedPath);
      index.chats[chatId] = [...paths];
      if (dirCache) index.dirCache = dirCache;
      else delete index.dirCache;
    });
  }

  private async quarantine(root: string, chatId: string, filePath: string): Promise<void> {
    this.dirMutationVersion += 1;
    this.dirIndex = undefined;
    this.persistedDirCacheSignature = undefined;
    const quarantined = `${filePath}.corrupt-${Date.now()}-${randomUUID()}`;
    await rename(filePath, quarantined);
    await this.rememberPath(root, chatId, quarantined);
  }

  private async resolveDirIndex(
    root: string,
    tree: ScannedJournalTree,
    scanStartVersion: number,
    options: { tolerateInvalidEntries?: boolean; preloadedIndex?: JournalIndex } = {},
  ): Promise<DirIndexState> {
    if (
      this.dirIndex &&
      this.dirIndex.root === root &&
      this.dirIndex.signature === tree.signature
    ) {
      return this.dirIndex;
    }

    let previousByRel: Map<string, CachedJournalFileRecord> | undefined;
    if (this.dirIndex && this.dirIndex.root === root) {
      previousByRel = new Map();
      for (const [rel, entry] of this.dirIndex.filesByRel) {
        previousByRel.set(rel, entry.record);
      }
    } else {
      let persistedIndex: JournalIndex;
      if (options.preloadedIndex) {
        persistedIndex = options.preloadedIndex;
      } else {
        await this.indexMutation;
        persistedIndex = await this.readIndex(root);
      }
      this.recordPersistedIndexState(root, persistedIndex);
      if (persistedIndex.dirCache) {
        previousByRel = new Map(Object.entries(persistedIndex.dirCache.files));
      }
    }

    const entries: IndexedJournalFileEntry[] = [];
    const dirtyFiles: ScannedJournalFile[] = [];
    for (const file of tree.files) {
      const prev = previousByRel?.get(file.rel);
      if (
        prev &&
        prev.stamp === file.stamp &&
        prev.historyHeaderValid !== undefined &&
        (file.kind !== "jsonl" || file.depth === 1 || prev.session === undefined)
      ) {
        entries.push({
          rel: file.rel,
          abs: file.abs,
          depth: file.depth,
          kind: file.kind,
          record: prev,
        });
      } else {
        dirtyFiles.push(file);
      }
    }

    if (dirtyFiles.length > 0) {
      const inspectedEntries = await mapWithConcurrency(
        dirtyFiles,
        JOURNAL_SCAN_CONCURRENCY,
        async (file): Promise<IndexedJournalFileEntry | undefined> => {
          if (file.kind === "migration-receipt") {
            let receiptInfo;
            try {
              receiptInfo = await inspectMigrationReceiptFile(file.abs);
            } catch (error) {
              if ((error as NodeJS.ErrnoException).code === "ENOENT") return undefined;
              if (options.tolerateInvalidEntries) return undefined;
              throw error;
            }
            const record: CachedJournalFileRecord = {
              stamp: receiptInfo.stamp,
              historyHeaderValid: receiptInfo.historyHeaderValid,
              ...(receiptInfo.receiptOwnerId ? { receiptOwnerId: receiptInfo.receiptOwnerId } : {}),
            };
            return {
              rel: file.rel,
              abs: file.abs,
              depth: file.depth,
              kind: file.kind,
              record,
            };
          }
          let inspected;
          try {
            inspected = await inspectPiSessionFile(file.abs, {
              includeSession: file.kind === "jsonl" && file.depth === 1,
            });
          } catch (error) {
            if ((error as NodeJS.ErrnoException).code === "ENOENT") return undefined;
            if (options.tolerateInvalidEntries) return undefined;
            throw error;
          }
          const record: CachedJournalFileRecord = {
            stamp: inspected.stamp,
            historyHeaderValid: inspected.historyHeaderValid,
            ...(inspected.legacyOwnerId ? { legacyOwnerId: inspected.legacyOwnerId } : {}),
            ...(inspected.currentHeaderOwnerId
              ? { currentHeaderOwnerId: inspected.currentHeaderOwnerId }
              : {}),
            ...(inspected.migrationBackupOwnerId
              ? { migrationBackupOwnerId: inspected.migrationBackupOwnerId }
              : {}),
            ...(file.kind === "jsonl" && file.depth === 1 && inspected.session
              ? { session: inspected.session }
              : {}),
          };
          return {
            rel: file.rel,
            abs: file.abs,
            depth: file.depth,
            kind: file.kind,
            record,
          };
        },
      );
      for (const entry of inspectedEntries) {
        if (entry) entries.push(entry);
      }
    }

    const state = buildDirIndexState(root, tree.signature, entries);
    if (this.dirMutationVersion === scanStartVersion) {
      this.dirIndex = state;
    }
    return state;
  }

  private async repository(): Promise<{
    repo: PiSessionRepositoryPort;
    root: string;
  }> {
    this.repositoryPromise ??= (async () => {
      const root = await this.options.root();
      await chmod(root, 0o700);
      return {
        root,
        repo: createCurrentPiSessionRepository(root),
      };
    })();
    return this.repositoryPromise;
  }

  async openChat(
    chatId: string,
    chat?: { createdAt: number },
  ): Promise<PiSessionPort<PiPersistentSessionMetadata>> {
    if (!SAFE_SESSION_ID.test(chatId)) {
      throw new Error("Invalid chat identity for the Pi compaction journal.");
    }
    this.assertNotQuarantined(chatId);
    const existing = this.sessions.get(chatId);
    if (existing) return existing;
    const inFlight = this.opening.get(chatId);
    if (inFlight) return this.sessionFromOpenChatOutcome(await inFlight);

    const opening = this.openChatInner(chatId, chat);
    this.opening.set(chatId, opening);
    try {
      return this.sessionFromOpenChatOutcome(await opening);
    } finally {
      this.opening.delete(chatId);
    }
  }

  /**
   * Rollout-aware open probe for the generation path. Mirrors {@link openChat}
   * exactly: invalid identities, quarantined chats, and migration corruption
   * still throw the same errors. The two rollout gates are reported as a
   * structured reason instead of throwing, and a journal is only ever created
   * through the shared open continuation (`openChatInner`).
   */
  async openChatIfEligible(
    chatId: string,
    chat?: { createdAt: number },
  ): Promise<PiOpenChatIfEligibleResult> {
    if (!SAFE_SESSION_ID.test(chatId)) {
      throw new Error("Invalid chat identity for the Pi compaction journal.");
    }
    this.assertNotQuarantined(chatId);
    const existing = this.sessions.get(chatId);
    if (existing) return { session: existing };
    const inFlight = this.opening.get(chatId);
    if (inFlight) return inFlight;

    const opening = this.openChatInner(chatId, chat);
    this.opening.set(chatId, opening);
    try {
      return await opening;
    } finally {
      this.opening.delete(chatId);
    }
  }

  private sessionFromOpenChatOutcome(
    outcome: PiOpenChatIfEligibleResult,
  ): PiSessionPort<PiPersistentSessionMetadata> {
    if (outcome.session) return outcome.session;
    if (outcome.reason === "legacy_migration_deferred") {
      throw new Error(
        "This legacy Pi journal is outside the active device rollout stage; its v3 bytes remain unchanged.",
      );
    }
    throw new Error("Pi v4 journal creation is outside the active device rollout stage.");
  }

  private async openChatInner(
    chatId: string,
    chat: { createdAt: number } | undefined,
  ): Promise<PiOpenChatIfEligibleResult> {
    const { repo, root } = await this.repository();
    const rollout = await this.options.rollout?.load();
    const rolloutOptions = this.options.rollout && {
      development: this.options.rollout.development,
      behaviorEnabled: this.options.rollout.behaviorEnabled,
    };
    const migrationFailures: Array<{ path: string; error: unknown }> = [];
    const deferredMigrations: string[] = [];
    const scanStartVersion = this.dirMutationVersion;
    const beforeTree = await scanPiJournalTree(root);
    let dirIndex = await this.resolveDirIndex(root, beforeTree, scanStartVersion);

    const migrationCandidateSet = new Set<string>(dirIndex.legacyPathsByChatId.get(chatId) ?? []);
    for (const candidate of dirIndex.currentPathsByChatId.get(chatId) ?? []) {
      const resolvedCandidate = path.resolve(candidate);
      if (
        beforeTree.auxiliaryPaths.has(`${resolvedCandidate}.v3-backup`) ||
        beforeTree.auxiliaryPaths.has(`${resolvedCandidate}.migration-v1.json`)
      ) {
        migrationCandidateSet.add(candidate);
      }
    }
    const migrationPaths = [...migrationCandidateSet];

    let migratedAny = false;
    for (const migrationPath of migrationPaths) {
      try {
        if (rollout && rolloutOptions) {
          const header = await readJournalPrefix(migrationPath);
          const legacySource = journalHeaderOwnsChat(header, chatId)
            ? migrationPath
            : `${migrationPath}.v3-backup`;
          const legacy = decodeLegacyPiSession(await readFile(legacySource, "utf8"));
          if (!piUpgradeLegacyMigrationEligible(rollout, legacy.entries.length, rolloutOptions)) {
            deferredMigrations.push(migrationPath);
            continue;
          }
        }
        this.dirMutationVersion += 1;
        this.dirIndex = undefined;
        this.persistedDirCacheSignature = undefined;
        const migration = await migratePiSessionJournal(migrationPath, chatId);
        await this.rememberPath(root, chatId, migration.receipt.backupPath);
        await this.rememberPath(root, chatId, migration.receiptPath);
        migratedAny = true;
      } catch (error) {
        migrationFailures.push({ path: migrationPath, error });
      }
    }

    const failedPaths = new Set(migrationFailures.map((failure) => path.resolve(failure.path)));
    if (migratedAny) {
      const refreshVersion = this.dirMutationVersion;
      const postMigrationTree = await scanPiJournalTree(root);
      dirIndex = await this.resolveDirIndex(root, postMigrationTree, refreshVersion);
    }

    const matches = (dirIndex.sessionsByChatId.get(chatId) ?? []).filter(
      (metadata) =>
        metadata.metadata?.kind === SESSION_METADATA_KIND &&
        !failedPaths.has(path.resolve(metadata.path)),
    );
    // Pi lists newest sessions first. Validate the whole body and quarantine
    // a malformed duplicate before falling back to the next valid journal.
    let session: PiSessionPort<PiPersistentSessionMetadata> | undefined;
    let repairedOrQuarantined = false;
    for (const metadata of matches) {
      try {
        const candidate = await repo.open(metadata);
        await candidate.getBranch();
        if (metadata.storageVersion === 0) repairedOrQuarantined = true;
        session = candidate;
        break;
      } catch {
        if (await repairTornFinalLine(metadata.path).catch(() => false)) {
          repairedOrQuarantined = true;
          try {
            const repaired = await repo.open(metadata);
            await repaired.getBranch();
            session = repaired;
            break;
          } catch {
            // A complete-but-invalid prefix is not safe to guess at.
          }
        }
        repairedOrQuarantined = true;
        await this.quarantine(root, chatId, metadata.path);
      }
    }
    if (session) {
      for (const failure of migrationFailures) {
        repairedOrQuarantined = true;
        await this.quarantine(root, chatId, failure.path);
      }
    } else if (migrationFailures[0]) {
      throw migrationFailures[0].error;
    }
    if (!session && deferredMigrations.length > 0) {
      return { session: undefined, reason: "legacy_migration_deferred" };
    }
    if (
      !session &&
      rollout &&
      rolloutOptions &&
      !piUpgradeJournalCreationEligible(rollout, chat?.createdAt, rolloutOptions)
    ) {
      return { session: undefined, reason: "v4_creation_rollout" };
    }
    const createdNewSession = !session;
    const createVersion = createdNewSession ? ++this.dirMutationVersion : this.dirMutationVersion;
    session ??= await repo.create({
      id: chatId,
      cwd: root,
      metadata: { kind: SESSION_METADATA_KIND, chatId },
    });
    await recoverUncommittedTransaction(session);
    const persisted = await session.getMetadata();
    await chmod(path.dirname(persisted.path), 0o700);
    await chmod(persisted.path, 0o600);

    if (createdNewSession) {
      let nextDirCache: PersistedDirCache | undefined;
      if (
        !migratedAny &&
        !repairedOrQuarantined &&
        this.opening.size <= 1 &&
        this.dirMutationVersion === createVersion
      ) {
        const afterCreateTree = await scanPiJournalTree(root).catch(() => undefined);
        if (
          afterCreateTree &&
          this.opening.size <= 1 &&
          this.dirMutationVersion === createVersion
        ) {
          const updatedState = await patchDirIndexAfterSingleFileCreate(
            root,
            dirIndex,
            afterCreateTree,
            chatId,
            persisted,
          );
          if (updatedState) {
            this.dirIndex = updatedState;
            nextDirCache = serializeDirCache(updatedState);
          }
        }
      }
      if (!nextDirCache) this.dirIndex = undefined;
      await this.rememberPath(root, chatId, persisted.path, nextDirCache);
    } else {
      let persistDirCache: PersistedDirCache | undefined;
      if (migratedAny || repairedOrQuarantined) {
        this.dirIndex = undefined;
        const postOpenVersion = this.dirMutationVersion;
        const postOpenTree = await scanPiJournalTree(root);
        const refreshed = await this.resolveDirIndex(root, postOpenTree, postOpenVersion);
        if (this.opening.size <= 1 && this.dirMutationVersion === postOpenVersion) {
          persistDirCache = serializeDirCache(refreshed);
        }
      } else if (this.opening.size <= 1 && this.dirMutationVersion === scanStartVersion) {
        // chmod() above updates ctime on persisted.path and its parent dir;
        // refresh the opened file's stamp in dirIndex without re-opening files.
        const postOpenTree = await scanPiJournalTree(root).catch(() => undefined);
        const patched =
          postOpenTree && this.opening.size <= 1 && this.dirMutationVersion === scanStartVersion
            ? patchDirIndexAfterExistingOpen(root, dirIndex, postOpenTree, persisted.path)
            : undefined;
        const activeState = patched ?? dirIndex;
        if (patched) this.dirIndex = patched;
        if (this.persistedDirCacheSignature !== activeState.signature) {
          persistDirCache = serializeDirCache(activeState);
        }
      }

      const resolvedPersistedPath = path.resolve(persisted.path);
      const alreadyIndexed =
        this.persistedChatsById?.root === root &&
        (this.persistedChatsById.chats.get(chatId)?.has(resolvedPersistedPath) ?? false);
      if (
        !alreadyIndexed ||
        persistDirCache !== undefined ||
        repairedOrQuarantined ||
        migratedAny
      ) {
        if (
          !persistDirCache &&
          !migratedAny &&
          !repairedOrQuarantined &&
          this.dirIndex?.root === root
        ) {
          persistDirCache = serializeDirCache(this.dirIndex);
        }
        await this.rememberPath(root, chatId, persisted.path, persistDirCache);
      }
    }
    this.sessions.set(chatId, session);
    return { session };
  }

  /** Conservatively inspect private history without creating, repairing, or migrating a session. */
  async hasChatHistory(chatId: string): Promise<boolean> {
    if (!SAFE_SESSION_ID.test(chatId)) {
      throw new Error("Invalid chat identity for the Pi compaction journal.");
    }
    if (this.sessions.has(chatId) || this.opening.has(chatId) || this.quarantined.has(chatId))
      return true;
    await this.indexMutation;
    const root = await (this.options.readOnlyRoot ?? this.options.root)();
    try {
      if (!(await lstat(root)).isDirectory())
        throw new Error("Pi journal history root is not a directory.");
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") return false;
      throw error;
    }
    let indexBytes: Buffer | undefined;
    try {
      indexBytes = await readRegularFile(path.join(root, JOURNAL_INDEX_FILE), 16 * 1024 * 1024);
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
    }
    let persistedDirCache: PersistedDirCache | undefined;
    const checkedIndexedPaths = new Set<string>();
    if (indexBytes) {
      const index: unknown = JSON.parse(decodeUtf8(indexBytes));
      if (
        !index ||
        typeof index !== "object" ||
        Array.isArray(index) ||
        (index as Partial<JournalIndex>).version !== 1
      ) {
        throw new Error("Pi journal history index could not be read safely.");
      }
      const chats = (index as Partial<JournalIndex>).chats;
      if (
        !chats ||
        typeof chats !== "object" ||
        Array.isArray(chats) ||
        Object.values(chats).some(
          (paths) =>
            !Array.isArray(paths) || paths.some((file) => typeof file !== "string" || !file),
        )
      ) {
        throw new Error("Pi journal history index could not be read safely.");
      }
      const rawDirCache = (index as Partial<JournalIndex>).dirCache;
      if (isValidPersistedDirCache(rawDirCache)) {
        persistedDirCache = rawDirCache;
      }
      if (Object.prototype.hasOwnProperty.call(chats, chatId)) {
        for (const indexedPath of chats[chatId]!) {
          const candidate = path.resolve(indexedPath);
          if (!candidate.startsWith(`${path.resolve(root)}${path.sep}`)) {
            throw new Error("Pi journal history index escaped its private storage root.");
          }
          if (
            candidate.endsWith(".jsonl.v3-backup") ||
            candidate.endsWith(".jsonl.migration-v1.json")
          ) {
            const promoted = candidate.replace(/\.(?:v3-backup|migration-v1\.json)$/u, "");
            if (!(await isCompletedEmptyMigration(promoted, chatId, root))) return true;
            checkedIndexedPaths.add(candidate);
            continue;
          }
          if (candidate.endsWith(PI084_BACKUP_SUFFIX)) {
            try {
              if (!(await isDisposablePi084Backup(candidate, chatId, root))) return true;
            } catch (error) {
              if ((error as NodeJS.ErrnoException).code === "ENOENT") continue;
              throw error;
            }
            checkedIndexedPaths.add(candidate);
            continue;
          }
          if (!candidate.endsWith(".jsonl")) return true;
          try {
            const history = await inspectJournalHistory(candidate);
            if (
              history.chatId !== chatId ||
              (history.hasBody && !(await isCompletedEmptyMigration(candidate, chatId, root)))
            )
              return true;
          } catch (error) {
            if ((error as NodeJS.ErrnoException).code === "ENOENT") return true;
            throw error;
          }
          checkedIndexedPaths.add(candidate);
        }
      }
    }
    const tree = await scanPiJournalTree(root);
    let cachedByRel: ReadonlyMap<string, CachedJournalFileRecord> | undefined;
    if (this.dirIndex && this.dirIndex.root === root) {
      const map = new Map<string, CachedJournalFileRecord>();
      for (const [rel, entry] of this.dirIndex.filesByRel) {
        map.set(rel, entry.record);
      }
      cachedByRel = map;
    } else if (persistedDirCache) {
      cachedByRel = new Map(Object.entries(persistedDirCache.files));
    }

    const candidates: Array<{ candidate: string; name: string }> = [];
    for (const file of tree.files) {
      if (checkedIndexedPaths.has(path.resolve(file.abs))) continue;
      const cached = cachedByRel?.get(file.rel);
      if (
        cached &&
        cached.stamp === file.stamp &&
        cached.historyHeaderValid === true &&
        (file.kind === "migration-receipt"
          ? typeof cached.receiptOwnerId === "string" && cached.receiptOwnerId !== chatId
          : Boolean(cached.legacyOwnerId || cached.currentHeaderOwnerId) &&
            cached.legacyOwnerId !== chatId &&
            cached.currentHeaderOwnerId !== chatId &&
            cached.migrationBackupOwnerId !== chatId)
      ) {
        continue;
      }
      candidates.push({ candidate: file.abs, name: file.name });
    }
    const foundFlags = await mapWithConcurrency(
      candidates,
      JOURNAL_SCAN_CONCURRENCY,
      async ({ candidate, name }) => {
        if (name.endsWith(".migration-v1.json")) {
          const receipt = parsePiSessionMigrationReceipt(
            JSON.parse(decodeUtf8(await readRegularFile(candidate, 65_536))),
          );
          if (
            receipt.chatId === chatId &&
            !(await isCompletedEmptyMigration(
              candidate.slice(0, -".migration-v1.json".length),
              chatId,
              root,
            ))
          )
            return true;
          return false;
        }
        const history = await inspectJournalHistory(candidate);
        if (history.chatId === chatId) {
          if (name.endsWith(".jsonl.v3-backup")) {
            if (
              !(await isCompletedEmptyMigration(
                candidate.slice(0, -".v3-backup".length),
                chatId,
                root,
              ))
            )
              return true;
          } else if (name.endsWith(PI084_BACKUP_SUFFIX)) {
            if (!(await isDisposablePi084Backup(candidate, chatId, root))) return true;
          } else if (
            !name.endsWith(".jsonl") ||
            (history.hasBody && !(await isCompletedEmptyMigration(candidate, chatId, root)))
          )
            return true;
        }
        return false;
      },
    );
    return foundFlags.some(Boolean);
  }

  /**
   * Give a forked chat its own journal holding the source's model context
   * (tool results, compaction checkpoints) up to the cut, never anything
   * after it. Each copied message's marker is renamed in place to its new
   * id, so later synchronization does not replay it. Returns false, creating
   * nothing, when the source has no reusable journal boundary; the fork then
   * rebuilds its context from visible history on first use.
   */
  async forkChat(input: {
    sourceChatId: string;
    targetChatId: string;
    targetCreatedAt: number;
    messages: readonly PiForkedChatMessage[];
  }): Promise<boolean> {
    const { sourceChatId, targetChatId } = input;
    if (!SAFE_SESSION_ID.test(sourceChatId) || !SAFE_SESSION_ID.test(targetChatId)) {
      throw new Error("Invalid chat identity for the Pi compaction journal.");
    }
    this.assertNotQuarantined(sourceChatId);
    this.assertNotQuarantined(targetChatId);
    if (this.sessions.has(targetChatId) || this.opening.has(targetChatId)) {
      throw new Error("The fork already has a Pi journal.");
    }
    if (!(await this.hasChatHistory(sourceChatId))) return false;
    const rollout = await this.options.rollout?.load();
    if (
      rollout &&
      this.options.rollout &&
      !piUpgradeJournalCreationEligible(rollout, input.targetCreatedAt, {
        development: this.options.rollout.development,
        behaviorEnabled: this.options.rollout.behaviorEnabled,
      })
    ) {
      return false;
    }
    const opened = await this.openChatIfEligible(sourceChatId);
    if (!opened.session) return false;
    const sourcePrefix = piJournalForkPrefix(await opened.session.getBranch(), input.messages);
    if (!sourcePrefix) return false;
    // Rename each copied marker where it stands, so every inherited reply
    // keeps the transaction boundary a later fork of the fork cuts at.
    const copiedIds = new Map(input.messages.map((message) => [message.sourceId, message.id]));
    const prefix = sourcePrefix.map((entry) => {
      if (entry.type !== "custom" || entry.customType !== AIDEN_CHAT_MESSAGE_MARKER) return entry;
      const id = copiedIds.get(markerId(entry.data) ?? "");
      return id ? { ...entry, data: { chatMessageId: id } satisfies ChatMessageMarker } : entry;
    });

    const { repo, root } = await this.repository();
    const beforeForkVersion = this.dirMutationVersion;
    const beforeForkTree = await scanPiJournalTree(root);
    const beforeDirIndex = await this.resolveDirIndex(root, beforeForkTree, beforeForkVersion);
    const forkVersion = ++this.dirMutationVersion;
    this.dirIndex = undefined;
    this.persistedDirCacheSignature = undefined;
    const session = await repo.create({
      id: targetChatId,
      cwd: root,
      metadata: { kind: SESSION_METADATA_KIND, chatId: targetChatId },
    });
    try {
      const persisted = await session.getMetadata();
      await chmod(path.dirname(persisted.path), 0o700);
      await chmod(persisted.path, 0o600);
      await this.rememberPath(root, targetChatId, persisted.path);
      await session.importBranch(prefix);
      const finalPersisted = await session.getMetadata();
      let nextDirCache: PersistedDirCache | undefined;
      if (this.opening.size === 0 && this.dirMutationVersion === forkVersion) {
        const afterForkTree = await scanPiJournalTree(root).catch(() => undefined);
        if (afterForkTree && this.opening.size === 0 && this.dirMutationVersion === forkVersion) {
          const updatedState = await patchDirIndexAfterSingleFileCreate(
            root,
            beforeDirIndex,
            afterForkTree,
            targetChatId,
            finalPersisted,
          );
          if (updatedState) {
            this.dirIndex = updatedState;
            nextDirCache = serializeDirCache(updatedState);
          }
        }
      }
      if (nextDirCache) {
        await this.rememberPath(root, targetChatId, finalPersisted.path, nextDirCache);
      } else {
        this.dirIndex = undefined;
        this.persistedDirCacheSignature = undefined;
      }
    } catch (error) {
      await this.deleteChat(targetChatId).catch(() => undefined);
      throw error;
    }
    this.sessions.set(targetChatId, session);
    return true;
  }

  /**
   * The source journal entries after a copied message's settled boundary, for
   * a fork summary. Undefined when the chat has no journal or the boundary is
   * not provable; nothing is created or migrated for a chat without history.
   */
  async journalEntriesAfter(
    chatId: string,
    messageId: string,
  ): Promise<PiSessionEntry[] | undefined> {
    if (!(await this.hasChatHistory(chatId))) return undefined;
    const opened = await this.openChatIfEligible(chatId);
    if (!opened.session) return undefined;
    const branch = await opened.session.getBranch();
    const prefix = piJournalForkPrefix(branch, [{ sourceId: messageId, id: messageId }]);
    return prefix ? branch.slice(prefix.length) : undefined;
  }

  /**
   * Record a workspace-transition boundary only when the chat already has a
   * Pi journal. Never creates a journal for a chat without history.
   */
  async recordWorkspaceAttached(
    chatId: string,
    info: PiWorkspaceAttachedBoundaryInfo,
  ): Promise<boolean> {
    if (!SAFE_SESSION_ID.test(chatId)) return false;
    if (!(await this.hasChatHistory(chatId))) return false;
    const opened = await this.openChatIfEligible(chatId);
    if (!opened.session) return false;
    await recordPiWorkspaceAttachedBoundary(opened.session, info);
    return true;
  }

  async deleteChat(chatId: string): Promise<void> {
    if (!SAFE_SESSION_ID.test(chatId)) {
      throw new Error("Invalid chat identity for the Pi compaction journal.");
    }
    // Deletion does not need a consistent journal. Wait for an in-flight
    // recovery to settle either way instead of refusing, so a chat removed
    // right after a Stop-interrupted write is not undeletable until restart.
    // The quarantine itself is released only after the deletion below
    // succeeds; a failed deletion leaves the indeterminate journal fail-closed.
    const quarantine = this.quarantined.get(chatId);
    if (quarantine) await quarantine.catch(() => undefined);
    await this.opening.get(chatId);
    const { repo, root } = await this.repository();
    const scanStartVersion = this.dirMutationVersion;
    const beforeTree = await scanPiJournalTree(root, { tolerateInvalidEntries: true });
    const dirIndex = await this.resolveDirIndex(root, beforeTree, scanStartVersion, {
      tolerateInvalidEntries: true,
    });
    const deleteVersion = ++this.dirMutationVersion;
    this.dirIndex = undefined;
    this.persistedDirCacheSignature = undefined;
    const removedPaths = new Set<string>();
    const resolvedRootPrefix = `${path.resolve(root)}${path.sep}`;
    const unlinkIfPresent = async (candidate: string, resolved: string): Promise<void> => {
      if (removedPaths.has(resolved)) return;
      await unlink(candidate).catch((error: NodeJS.ErrnoException) => {
        if (error.code !== "ENOENT") throw error;
      });
      removedPaths.add(resolved);
    };
    const matches = (dirIndex.sessionsByChatId.get(chatId) ?? []).filter(
      (metadata) => metadata.id === chatId && metadata.metadata?.kind === SESSION_METADATA_KIND,
    );
    for (const metadata of matches) {
      await repo.delete(metadata);
      removedPaths.add(path.resolve(metadata.path));
      removedPaths.add(path.resolve(`${metadata.path}.pi084-backup`));
    }
    const index = await this.readIndex(root);
    for (const indexedPath of index.chats[chatId] ?? []) {
      const resolved = path.resolve(indexedPath);
      if (!resolved.startsWith(resolvedRootPrefix)) continue;
      await unlinkIfPresent(resolved, resolved);
    }
    // Owned auxiliary files (backups, receipts, quarantines) stay private to
    // the chat even when the index lost its `chats[chatId]` entry.
    for (const entry of dirIndex.auxiliaryEntriesByChatId.get(chatId) ?? []) {
      const resolved = path.resolve(entry.abs);
      if (!resolved.startsWith(resolvedRootPrefix)) continue;
      await unlinkIfPresent(entry.abs, resolved);
    }
    // Legacy journals are deleted only when their first JSONL header line has
    // an exact identity. Body text may mention a different chat in tool args.
    for (const legacyPath of dirIndex.allLegacyHeaderPathsByChatId.get(chatId) ?? []) {
      const resolved = path.resolve(legacyPath);
      if (!resolved.startsWith(resolvedRootPrefix)) continue;
      await unlinkIfPresent(legacyPath, resolved);
    }
    // A header with an invalid UTF-8 byte fails strict parsing above, so fall
    // back to the tolerant lossy prefix read used before dirIndex existed.
    for (const file of beforeTree.files) {
      if (file.kind === "migration-receipt") continue;
      const resolved = path.resolve(file.abs);
      if (!resolved.startsWith(resolvedRootPrefix) || removedPaths.has(resolved)) continue;
      const record = dirIndex.filesByRel.get(file.rel)?.record;
      if (record?.historyHeaderValid === true) continue;
      const header = await readJournalPrefixLossy(file.abs);
      if (!header) continue;
      if (!journalHeaderOwnsChat(header, chatId) && !currentJournalHeaderOwnsChat(header, chatId)) {
        continue;
      }
      await unlinkIfPresent(file.abs, resolved);
    }
    // Persist the chat removal before the optional post-delete tree scan to
    // narrow the crash window. A crash between the unlinks above and this
    // write can still leave the deleted chat referenced by the index.
    await this.mutateIndex(root, (next) => {
      delete next.chats[chatId];
      delete next.dirCache;
    });
    let nextDirCache: PersistedDirCache | undefined;
    if (this.opening.size === 0 && this.dirMutationVersion === deleteVersion) {
      const afterDeleteTree = await scanPiJournalTree(root, {
        tolerateInvalidEntries: true,
      }).catch(() => undefined);
      if (afterDeleteTree && this.opening.size === 0 && this.dirMutationVersion === deleteVersion) {
        const updatedState = patchDirIndexAfterDelete(root, dirIndex, afterDeleteTree);
        if (updatedState) {
          this.dirIndex = updatedState;
          nextDirCache = serializeDirCache(updatedState);
        }
      }
    }
    if (nextDirCache) {
      await this.mutateIndex(root, (next) => {
        delete next.chats[chatId];
        next.dirCache = nextDirCache;
      });
    } else {
      this.dirIndex = undefined;
      this.persistedDirCacheSignature = undefined;
    }
    const { cleanupSessionResources } = await import("@earendil-works/pi-ai");
    cleanupSessionResources(chatId);
    this.sessions.delete(chatId);
    if (quarantine && this.quarantined.get(chatId) === quarantine) this.quarantined.delete(chatId);
  }

  private async deleteChatsBatch(
    root: string,
    repo: PiSessionRepositoryPort,
    indexed: JournalIndex,
    beforeTree: ScannedJournalTree,
    initialDirIndex: DirIndexState,
    scanStartVersion: number,
    orphanChatIds: readonly string[],
  ): Promise<void> {
    const quarantines = new Map<string, Promise<void>>();
    const inFlightWaits: Promise<unknown>[] = [];
    for (const chatId of orphanChatIds) {
      if (!SAFE_SESSION_ID.test(chatId)) {
        throw new Error("Invalid chat identity for the Pi compaction journal.");
      }
      const quarantine = this.quarantined.get(chatId);
      if (quarantine) {
        quarantines.set(chatId, quarantine);
        inFlightWaits.push(quarantine.catch(() => undefined));
      }
      const opening = this.opening.get(chatId);
      if (opening) {
        inFlightWaits.push(opening);
      }
    }
    if (inFlightWaits.length > 0) {
      await Promise.all(inFlightWaits);
    }

    let activeIndexed = indexed;
    let activeTree = beforeTree;
    let activeDirIndex = initialDirIndex;
    if (this.dirMutationVersion !== scanStartVersion) {
      await this.indexMutation;
      activeIndexed = await this.readIndex(root);
      const rescanVersion = this.dirMutationVersion;
      activeTree = await scanPiJournalTree(root, { tolerateInvalidEntries: true });
      activeDirIndex = await this.resolveDirIndex(root, activeTree, rescanVersion, {
        tolerateInvalidEntries: true,
        preloadedIndex: activeIndexed,
      });
    }

    const deleteVersion = ++this.dirMutationVersion;
    this.dirIndex = undefined;
    this.persistedDirCacheSignature = undefined;

    const removedPaths = new Set<string>();
    const resolvedRootPrefix = `${path.resolve(root)}${path.sep}`;
    const unlinkIfPresent = async (candidate: string, resolved: string): Promise<void> => {
      if (removedPaths.has(resolved)) return;
      await unlink(candidate).catch((error: NodeJS.ErrnoException) => {
        if (error.code !== "ENOENT") throw error;
      });
      removedPaths.add(resolved);
    };

    const failedChats = new Map<string, unknown>();
    await mapWithConcurrency(orphanChatIds, JOURNAL_SCAN_CONCURRENCY, async (chatId) => {
      try {
        const matches = (activeDirIndex.sessionsByChatId.get(chatId) ?? []).filter(
          (metadata) => metadata.id === chatId && metadata.metadata?.kind === SESSION_METADATA_KIND,
        );
        for (const metadata of matches) {
          await repo.delete(metadata);
          removedPaths.add(path.resolve(metadata.path));
          removedPaths.add(path.resolve(`${metadata.path}.pi084-backup`));
        }
        for (const indexedPath of activeIndexed.chats[chatId] ?? []) {
          const resolved = path.resolve(indexedPath);
          if (!resolved.startsWith(resolvedRootPrefix)) continue;
          await unlinkIfPresent(resolved, resolved);
        }
        for (const entry of activeDirIndex.auxiliaryEntriesByChatId.get(chatId) ?? []) {
          const resolved = path.resolve(entry.abs);
          if (!resolved.startsWith(resolvedRootPrefix)) continue;
          await unlinkIfPresent(entry.abs, resolved);
        }
        for (const legacyPath of activeDirIndex.allLegacyHeaderPathsByChatId.get(chatId) ?? []) {
          const resolved = path.resolve(legacyPath);
          if (!resolved.startsWith(resolvedRootPrefix)) continue;
          await unlinkIfPresent(legacyPath, resolved);
        }
      } catch (error) {
        failedChats.set(chatId, error);
      }
    });

    // Single pass for any surviving files whose strict header validation failed
    // (for example legacy v3 headers containing an invalid UTF-8 byte).
    const orphanChatIdSet = new Set(orphanChatIds);
    const lossyCandidates: Array<{ abs: string; resolved: string }> = [];
    for (const file of activeTree.files) {
      if (file.kind === "migration-receipt") continue;
      const resolved = path.resolve(file.abs);
      if (!resolved.startsWith(resolvedRootPrefix) || removedPaths.has(resolved)) continue;
      const record = activeDirIndex.filesByRel.get(file.rel)?.record;
      if (record?.historyHeaderValid === true) continue;
      lossyCandidates.push({ abs: file.abs, resolved });
    }
    if (lossyCandidates.length > 0) {
      await mapWithConcurrency(lossyCandidates, JOURNAL_SCAN_CONCURRENCY, async (candidate) => {
        const header = await readJournalPrefixLossy(candidate.abs);
        if (!header) return;
        const ownerId = lossyJournalHeaderOwnerChatId(header);
        if (!ownerId || !orphanChatIdSet.has(ownerId) || failedChats.has(ownerId)) return;
        try {
          await unlinkIfPresent(candidate.abs, candidate.resolved);
        } catch (error) {
          if (!failedChats.has(ownerId)) failedChats.set(ownerId, error);
        }
      });
    }

    const succeededChatIds = orphanChatIds.filter((chatId) => !failedChats.has(chatId));
    let firstError: unknown;
    let hasError = false;
    for (const chatId of orphanChatIds) {
      if (failedChats.has(chatId)) {
        firstError = failedChats.get(chatId);
        hasError = true;
        break;
      }
    }

    if (succeededChatIds.length > 0) {
      // Persist the chat removals before the optional post-delete tree scan to
      // narrow the crash window (preserving single-chat deleteChat ordering).
      await this.mutateIndex(root, (next) => {
        for (const chatId of succeededChatIds) {
          delete next.chats[chatId];
        }
        delete next.dirCache;
      });
    }

    let nextDirCache: PersistedDirCache | undefined;
    if (
      succeededChatIds.length > 0 &&
      this.opening.size === 0 &&
      this.dirMutationVersion === deleteVersion
    ) {
      const afterDeleteTree = await scanPiJournalTree(root, {
        tolerateInvalidEntries: true,
      }).catch(() => undefined);
      if (afterDeleteTree && this.opening.size === 0 && this.dirMutationVersion === deleteVersion) {
        const updatedState = patchDirIndexAfterDelete(root, activeDirIndex, afterDeleteTree);
        if (updatedState) {
          this.dirIndex = updatedState;
          nextDirCache = serializeDirCache(updatedState);
        }
      }
    }
    if (nextDirCache) {
      await this.mutateIndex(root, (next) => {
        for (const chatId of succeededChatIds) {
          delete next.chats[chatId];
        }
        next.dirCache = nextDirCache;
      });
    } else if (this.dirMutationVersion === deleteVersion) {
      this.dirIndex = undefined;
      this.persistedDirCacheSignature = undefined;
    }

    if (succeededChatIds.length > 0) {
      const { cleanupSessionResources } = await import("@earendil-works/pi-ai");
      for (const chatId of succeededChatIds) {
        cleanupSessionResources(chatId);
        this.sessions.delete(chatId);
        const quarantine = quarantines.get(chatId);
        if (quarantine && this.quarantined.get(chatId) === quarantine) {
          this.quarantined.delete(chatId);
        }
      }
    }

    if (hasError) {
      throw firstError;
    }
  }

  /** Remove indexed journals whose visible chat no longer exists. */
  async reconcileChats(validChatIds: ReadonlySet<string>): Promise<void> {
    const { repo, root } = await this.repository();
    await this.indexMutation;
    const indexed = await this.readIndex(root);
    const scanStartVersion = this.dirMutationVersion;
    const tree = await scanPiJournalTree(root, { tolerateInvalidEntries: true });
    const dirIndex = await this.resolveDirIndex(root, tree, scanStartVersion, {
      tolerateInvalidEntries: true,
      preloadedIndex: indexed,
    });
    const candidates = new Set([
      ...Object.keys(indexed.chats),
      ...dirIndex.sessionsByChatId.keys(),
      ...dirIndex.allLegacyHeaderPathsByChatId.keys(),
      ...dirIndex.auxiliaryEntriesByChatId.keys(),
    ]);
    const orphanChatIds: string[] = [];
    for (const chatId of candidates) {
      if (SAFE_SESSION_ID.test(chatId) && !validChatIds.has(chatId)) {
        orphanChatIds.push(chatId);
      }
    }
    if (orphanChatIds.length === 0) {
      if (
        tree.files.length > 0 &&
        this.opening.size === 0 &&
        this.dirMutationVersion === scanStartVersion &&
        this.persistedDirCacheSignature !== dirIndex.signature
      ) {
        await this.persistDirCacheIfCurrent(root, scanStartVersion, dirIndex).catch(
          () => undefined,
        );
      }
      return;
    }
    await this.deleteChatsBatch(
      root,
      repo,
      indexed,
      tree,
      dirIndex,
      scanStartVersion,
      orphanChatIds,
    );
  }
}

export const piCompactionSessionStore = new PiCompactionSessionStore({
  root: () => ensureUserDataDir("pi-compaction-sessions"),
  readOnlyRoot: async () =>
    path.join((await import("../platform.js")).app.getPath("userData"), "pi-compaction-sessions"),
  rollout: {
    load: () => piUpgradeRolloutStore.load(),
    development: isDevelopmentRuntime(process.env, Boolean(process.versions.electron)),
    behaviorEnabled: piUpgradeBehaviorEnabledAtStartup,
  },
});
