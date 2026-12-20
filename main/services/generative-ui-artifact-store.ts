import { createHash } from "node:crypto";
import * as fs from "node:fs/promises";
import * as path from "node:path";
import { hasExactKeys, isRecord } from "../shared/guards.js";
import { createSerialQueue } from "../shared/serial-queue.js";
import { DataStore, type DataStorePublicationReceipt } from "./data-store.js";
import { writeFileAtomic } from "./durable-fs.js";
import { decodeUtf8, readRegularFile } from "./regular-file-read.js";
import {
  parseChatHtmlArtifactV1,
  type ChatHtmlArtifactV1,
} from "../../renderer/shared/chat-artifacts.js";
import {
  MAX_HTML_ARTIFACT_BYTES,
  MAX_HTML_ARTIFACT_BYTES_PER_CHAT,
  MAX_HTML_ARTIFACTS_PER_CHAT,
} from "../../renderer/shared/generative-ui.js";
import { displayedAssistantHtmlUsage } from "./generative-ui-usage.js";
import {
  MAX_INLINE_VISUAL_HEIGHT,
  MIN_INLINE_VISUAL_HEIGHT,
} from "../../renderer/shared/generative-ui-bridge.js";

const STORE_VERSION = 1 as const;
const STORE_VERSION_V2 = 2 as const;
const STORE_FILE = "generative-ui-artifacts.json";
/**
 * Each visual's last settled height, in a file of its own: the artifact file
 * refuses unknown keys and fails closed, so a height there would lock an older
 * build out of every visual after a downgrade, and that file can be tens of
 * megabytes to rewrite. Heights are only a hint for the first paint, so this
 * file is read leniently and dropped when unreadable.
 */
const HEIGHTS_FILE = "generative-ui-artifact-heights.json";
const HEIGHTS_VERSION = 1 as const;
const MAX_HEIGHTS_BYTES = 512 * 1024;
/** One visual's height is rewritten at most once in this long. */
const HEIGHT_WRITE_INTERVAL_MS = 5_000;
const MAX_STORE_BYTES = 48 * 1024 * 1024;
const MAX_STORE_RECORDS = 2_000;
const MAX_UNCOMMITTED_ARTIFACTS = 200;
const COPY_GENERATION_PREFIX = "chat-copy:";
const LEGACY_REQUIRED_RECORD_KEYS = new Set([
  "version",
  "chatId",
  "generationId",
  "artifact",
  "html",
  "committed",
  "stagedAt",
]);
const V2_REQUIRED_RECORD_KEYS = new Set([
  "version",
  "chatId",
  "generationId",
  "artifact",
  "htmlHash",
  "committed",
  "stagedAt",
]);
const OPTIONAL_RECORD_KEYS = new Set(["model"]);
const DATABASE_KEYS = new Set(["version", "revision", "records"]);
const HTML_HASH = /^[a-f0-9]{64}$/u;

function v2FilenameFor(filename: string): string {
  return filename.endsWith(".json")
    ? `${filename.slice(0, -".json".length)}-v2.json`
    : `${filename}-v2.json`;
}

interface LegacyStoredHtmlArtifactRecord {
  version: typeof STORE_VERSION;
  chatId: string;
  generationId: string;
  model?: string;
  artifact: ChatHtmlArtifactV1;
  html: string;
  committed: boolean;
  stagedAt: number;
}

interface V2StoredHtmlArtifactRecord {
  version: typeof STORE_VERSION_V2;
  chatId: string;
  generationId: string;
  model?: string;
  artifact: ChatHtmlArtifactV1;
  /** Content-addressed SHA-256 of the HTML body stored in `<stem>-blobs/<htmlHash>.html`. */
  htmlHash: string;
  committed: boolean;
  stagedAt: number;
}

type StoredHtmlArtifactRecord = LegacyStoredHtmlArtifactRecord | V2StoredHtmlArtifactRecord;

interface StagedHtmlArtifact {
  version: typeof STORE_VERSION;
  chatId: string;
  generationId: string;
  model?: string;
  artifact: ChatHtmlArtifactV1;
  html: string;
  committed: boolean;
  stagedAt: number;
}

interface LegacyGenerativeUiArtifactDatabase {
  version: typeof STORE_VERSION;
  revision: number;
  records: LegacyStoredHtmlArtifactRecord[];
}

interface V2GenerativeUiArtifactDatabase {
  version: typeof STORE_VERSION_V2;
  revision: number;
  records: V2StoredHtmlArtifactRecord[];
}

export interface GenerativeUiArtifactStoreOptions {
  root?: () => string;
  filename?: string;
  heightsFilename?: string;
  now?: () => number;
  dataStore?: DataStore<LegacyGenerativeUiArtifactDatabase>;
}

interface StoredArtifactHeight {
  chatId: string;
  mediaId: string;
  height: number;
}

/** Most recently settled last, so the oldest go first at the cap. */
interface GenerativeUiArtifactHeights {
  version: typeof HEIGHTS_VERSION;
  heights: StoredArtifactHeight[];
}

/** A height the chat could have measured: a whole number of pixels within the frame's bounds. */
export function isStoredVisualHeight(value: unknown): value is number {
  return (
    typeof value === "number" &&
    Number.isSafeInteger(value) &&
    value >= MIN_INLINE_VISUAL_HEIGHT &&
    value <= MAX_INLINE_VISUAL_HEIGHT
  );
}

/** Keeps every well-formed entry (the last per visual) and drops the rest; never fails. */
function parseHeights(value: unknown): GenerativeUiArtifactHeights {
  const heights = new Map<string, StoredArtifactHeight>();
  const entries = isRecord(value) && Array.isArray(value.heights) ? value.heights : [];
  for (const entry of entries) {
    if (!isRecord(entry)) continue;
    const { chatId, mediaId, height } = entry;
    if (!boundedIdentity(chatId) || !boundedIdentity(mediaId) || !isStoredVisualHeight(height)) {
      continue;
    }
    const key = `${chatId}\0${mediaId}`;
    heights.delete(key);
    heights.set(key, { chatId, mediaId, height });
  }
  return { version: HEIGHTS_VERSION, heights: [...heights.values()].slice(-MAX_STORE_RECORDS) };
}

function createHeightsStore(
  options: GenerativeUiArtifactStoreOptions,
): DataStore<GenerativeUiArtifactHeights> {
  return new DataStore(
    options.heightsFilename ?? HEIGHTS_FILE,
    { version: HEIGHTS_VERSION, heights: [] },
    options.root,
    {
      maxBytes: MAX_HEIGHTS_BYTES,
      fileMode: 0o600,
      compact: true,
      // A hint that is rebuilt as visuals are seen again: no rescue copy or fsync.
      preserveCorruptFile: false,
      fsync: false,
      normalize: parseHeights,
    },
  );
}

export interface GenerativeUiArtifactRecoveryChat {
  id: string;
  messages: readonly {
    role: string;
    htmlArtifacts?: readonly ChatHtmlArtifactV1[];
  }[];
}

export interface RecoveredHtmlMessage {
  chatId: string;
  htmlArtifacts: ChatHtmlArtifactV1[];
  createdAt: number;
  model?: string;
}

function emptyLegacyDatabase(): LegacyGenerativeUiArtifactDatabase {
  return { version: STORE_VERSION, revision: 0, records: [] };
}

function emptyV2Database(): V2GenerativeUiArtifactDatabase {
  return { version: STORE_VERSION_V2, revision: 0, records: [] };
}

function boundedIdentity(value: unknown): value is string {
  if (
    typeof value !== "string" ||
    value.length === 0 ||
    value.length > 256 ||
    value.trim() !== value
  ) {
    return false;
  }
  for (let index = 0; index < value.length; index += 1) {
    const code = value.charCodeAt(index);
    if (code <= 0x1f || code === 0x7f) return false;
  }
  return true;
}

function copyGenerationId(sourceChatId: string): string {
  return `${COPY_GENERATION_PREFIX}${createHash("sha256").update(sourceChatId).digest("hex")}`;
}

function htmlDigest(html: string): string {
  return createHash("sha256").update(html, "utf8").digest("hex");
}

function isLegacyRecord(
  record: StoredHtmlArtifactRecord,
): record is LegacyStoredHtmlArtifactRecord {
  return record.version === STORE_VERSION;
}

function recordHtmlHash(record: StoredHtmlArtifactRecord): string {
  return isLegacyRecord(record) ? htmlDigest(record.html) : record.htmlHash;
}

function parseLegacyRecord(value: unknown): LegacyStoredHtmlArtifactRecord | undefined {
  if (!isRecord(value)) return undefined;
  const record = value;
  if (
    !hasExactKeys(record, LEGACY_REQUIRED_RECORD_KEYS, OPTIONAL_RECORD_KEYS) ||
    record.version !== STORE_VERSION ||
    !boundedIdentity(record.chatId) ||
    !boundedIdentity(record.generationId) ||
    (record.model !== undefined &&
      (typeof record.model !== "string" || record.model.length > 512)) ||
    typeof record.committed !== "boolean" ||
    typeof record.stagedAt !== "number" ||
    !Number.isFinite(record.stagedAt) ||
    record.stagedAt < 0
  ) {
    return undefined;
  }
  const artifact = parseChatHtmlArtifactV1(record.artifact);
  if (!artifact) return undefined;
  if (
    typeof record.html !== "string" ||
    record.html.includes("\0") ||
    Buffer.byteLength(record.html, "utf8") !== artifact.size ||
    Buffer.byteLength(record.html, "utf8") > MAX_HTML_ARTIFACT_BYTES
  ) {
    return undefined;
  }
  return {
    version: STORE_VERSION,
    chatId: record.chatId,
    generationId: record.generationId,
    ...(record.model === undefined ? {} : { model: record.model }),
    artifact,
    html: record.html,
    committed: record.committed,
    stagedAt: record.stagedAt,
  };
}

function parseV2Record(value: unknown): V2StoredHtmlArtifactRecord | undefined {
  return parseBlobBackedRecord(value, STORE_VERSION_V2);
}

function parseIntermediateV1BlobRecord(value: unknown): V2StoredHtmlArtifactRecord | undefined {
  return parseBlobBackedRecord(value, STORE_VERSION);
}

function parseBlobBackedRecord(
  value: unknown,
  expectedVersion: typeof STORE_VERSION | typeof STORE_VERSION_V2,
): V2StoredHtmlArtifactRecord | undefined {
  if (!isRecord(value)) return undefined;
  const record = value;
  if (
    !hasExactKeys(record, V2_REQUIRED_RECORD_KEYS, OPTIONAL_RECORD_KEYS) ||
    record.version !== expectedVersion ||
    !boundedIdentity(record.chatId) ||
    !boundedIdentity(record.generationId) ||
    (record.model !== undefined &&
      (typeof record.model !== "string" || record.model.length > 512)) ||
    typeof record.committed !== "boolean" ||
    typeof record.stagedAt !== "number" ||
    !Number.isFinite(record.stagedAt) ||
    record.stagedAt < 0
  ) {
    return undefined;
  }
  const artifact = parseChatHtmlArtifactV1(record.artifact);
  if (!artifact) return undefined;
  if (
    typeof record.htmlHash !== "string" ||
    !HTML_HASH.test(record.htmlHash) ||
    artifact.size > MAX_HTML_ARTIFACT_BYTES
  ) {
    return undefined;
  }
  return {
    version: STORE_VERSION_V2,
    chatId: record.chatId,
    generationId: record.generationId,
    ...(record.model === undefined ? {} : { model: record.model }),
    artifact,
    htmlHash: record.htmlHash,
    committed: record.committed,
    stagedAt: record.stagedAt,
  };
}

function parseMixedLegacyDatabase(value: unknown):
  | {
      revision: number;
      inlineRecords: LegacyStoredHtmlArtifactRecord[];
      migratedV2Records: V2StoredHtmlArtifactRecord[];
    }
  | undefined {
  if (!isRecord(value)) return undefined;
  const database = value;
  if (
    !hasExactKeys(database, DATABASE_KEYS) ||
    database.version !== STORE_VERSION ||
    !Number.isSafeInteger(database.revision) ||
    (database.revision as number) < 0 ||
    !Array.isArray(database.records) ||
    database.records.length > MAX_STORE_RECORDS
  ) {
    return undefined;
  }
  const inlineRecords: LegacyStoredHtmlArtifactRecord[] = [];
  const migratedV2Records: V2StoredHtmlArtifactRecord[] = [];
  const ids = new Set<string>();
  let bytes = 0;
  for (const rawRecord of database.records) {
    const inline = parseLegacyRecord(rawRecord);
    if (inline) {
      if (ids.has(inline.artifact.mediaId)) return undefined;
      ids.add(inline.artifact.mediaId);
      bytes += inline.artifact.size;
      inlineRecords.push(inline);
      continue;
    }
    const migrated = parseIntermediateV1BlobRecord(rawRecord);
    if (!migrated) return undefined;
    if (ids.has(migrated.artifact.mediaId)) return undefined;
    ids.add(migrated.artifact.mediaId);
    bytes += migrated.artifact.size;
    migratedV2Records.push(migrated);
  }
  if (bytes > MAX_STORE_BYTES) return undefined;
  return {
    revision: database.revision as number,
    inlineRecords,
    migratedV2Records,
  };
}

function parseLegacyDatabase(value: unknown): LegacyGenerativeUiArtifactDatabase | undefined {
  if (!isRecord(value)) return undefined;
  const database = value;
  if (
    !hasExactKeys(database, DATABASE_KEYS) ||
    database.version !== STORE_VERSION ||
    !Number.isSafeInteger(database.revision) ||
    (database.revision as number) < 0 ||
    !Array.isArray(database.records) ||
    database.records.length > MAX_STORE_RECORDS
  ) {
    return undefined;
  }
  const records = database.records.map(parseLegacyRecord);
  if (records.some((record) => !record)) return undefined;
  const parsed = records as LegacyStoredHtmlArtifactRecord[];
  const ids = new Set(parsed.map(({ artifact }) => artifact.mediaId));
  if (ids.size !== parsed.length) return undefined;
  const bytes = parsed.reduce((total, record) => total + record.artifact.size, 0);
  if (bytes > MAX_STORE_BYTES) return undefined;
  return {
    version: STORE_VERSION,
    revision: database.revision as number,
    records: parsed,
  };
}

function parseV2Database(value: unknown): V2GenerativeUiArtifactDatabase | undefined {
  if (!isRecord(value)) return undefined;
  const database = value;
  if (
    !hasExactKeys(database, DATABASE_KEYS) ||
    database.version !== STORE_VERSION_V2 ||
    !Number.isSafeInteger(database.revision) ||
    (database.revision as number) < 0 ||
    !Array.isArray(database.records) ||
    database.records.length > MAX_STORE_RECORDS
  ) {
    return undefined;
  }
  const records = database.records.map(parseV2Record);
  if (records.some((record) => !record)) return undefined;
  const parsed = records as V2StoredHtmlArtifactRecord[];
  const ids = new Set(parsed.map(({ artifact }) => artifact.mediaId));
  if (ids.size !== parsed.length) return undefined;
  const bytes = parsed.reduce((total, record) => total + record.artifact.size, 0);
  if (bytes > MAX_STORE_BYTES) return undefined;
  return {
    version: STORE_VERSION_V2,
    revision: database.revision as number,
    records: parsed,
  };
}

function createLegacyDataStore(
  options: GenerativeUiArtifactStoreOptions,
): DataStore<LegacyGenerativeUiArtifactDatabase> {
  return new DataStore(options.filename ?? STORE_FILE, emptyLegacyDatabase(), options.root, {
    maxBytes: MAX_STORE_BYTES,
    fileMode: 0o600,
    compact: true,
    normalize: (value) => parseLegacyDatabase(value) ?? emptyLegacyDatabase(),
    isSafe: (value) => parseLegacyDatabase(value) !== undefined,
    rejectCorruptWrite: true,
    rejectUnsafeWrite: true,
  });
}

function createV2DataStore(
  options: GenerativeUiArtifactStoreOptions,
): DataStore<V2GenerativeUiArtifactDatabase> {
  return new DataStore(
    v2FilenameFor(options.filename ?? STORE_FILE),
    emptyV2Database(),
    options.root,
    {
      maxBytes: MAX_STORE_BYTES,
      fileMode: 0o600,
      compact: true,
      normalize: (value) => parseV2Database(value) ?? emptyV2Database(),
      isSafe: (value) => parseV2Database(value) !== undefined,
      rejectCorruptWrite: true,
      rejectUnsafeWrite: true,
    },
  );
}

export class GenerativeUiArtifactStore {
  /**
   * Legacy v1 inline-HTML index. Kept strictly in v1 schema (never given
   * `htmlHash` keys) so downgrading to an older build never locks out existing
   * visuals. New visuals are written exclusively to the v2 blob-backed index.
   */
  private legacyData: DataStore<LegacyGenerativeUiArtifactDatabase>;
  private data: DataStore<V2GenerativeUiArtifactDatabase>;
  private readonly heights: DataStore<GenerativeUiArtifactHeights>;
  /** Height writes and chat deletions, one at a time. */
  private heightsLock: Promise<void> = Promise.resolve();
  /** When each visual's height was last written in this run (most recent last). */
  private readonly heightWrittenAt = new Map<string, number>();
  /** Serializes content-addressed blob writes and orphan sweeps so concurrent stage/delete never race. */
  private readonly blobQueue = createSerialQueue();
  /** Hashes whose v2 index rename ended in an uncertain state during this process. */
  private readonly uncertainHashes = new Set<string>();
  private readonly now: () => number;
  private initialized = false;
  private unavailableReason: string | null = null;

  constructor(options: GenerativeUiArtifactStoreOptions = {}) {
    this.legacyData = options.dataStore ?? createLegacyDataStore(options);
    this.data = createV2DataStore(options);
    this.heights = createHeightsStore(options);
    this.now = options.now ?? Date.now;
  }

  /**
   * The visual's last settled height, to open its frame at on reload so the
   * chat does not jump. Undefined when none was kept or the hint is unreadable.
   */
  async heightFor(chatId: string, mediaId: string): Promise<number | undefined> {
    if (!boundedIdentity(chatId) || !boundedIdentity(mediaId)) return undefined;
    try {
      return (await this.heights.load()).heights.find(
        (entry) => entry.chatId === chatId && entry.mediaId === mediaId,
      )?.height;
    } catch {
      return undefined;
    }
  }

  /**
   * Keeps a visual's settled height. Only a visual this chat still holds may
   * have one, and an unchanged height writes nothing. Returns whether it was
   * stored (or already was).
   */
  async rememberHeight(chatId: string, mediaId: string, height: number): Promise<boolean> {
    this.requireAvailable();
    if (!boundedIdentity(chatId) || !boundedIdentity(mediaId) || !isStoredVisualHeight(height)) {
      return false;
    }
    // Serialized with deleteChat, so a late write never outlives its chat.
    return this.withHeightsLock(async () => {
      if (!(await this.artifactFor(chatId, mediaId))) return false;
      if ((await this.heightFor(chatId, mediaId)) === height) return true;
      const key = `${chatId}\0${mediaId}`;
      const now = this.now();
      const last = this.heightWrittenAt.get(key);
      // A visual whose height keeps changing rewrites the file at most this often.
      if (last !== undefined && now - last < HEIGHT_WRITE_INTERVAL_MS) return false;
      try {
        await this.heights.update((database) => {
          database.heights = database.heights.filter(
            (entry) => entry.chatId !== chatId || entry.mediaId !== mediaId,
          );
          database.heights.push({ chatId, mediaId, height });
          if (database.heights.length > MAX_STORE_RECORDS) {
            database.heights.splice(0, database.heights.length - MAX_STORE_RECORDS);
          }
        });
      } catch {
        // Only a first-paint hint is lost.
        return false;
      }
      this.heightWrittenAt.delete(key);
      this.heightWrittenAt.set(key, now);
      if (this.heightWrittenAt.size > MAX_STORE_RECORDS) {
        this.heightWrittenAt.delete(this.heightWrittenAt.keys().next().value!);
      }
      return true;
    });
  }

  private withHeightsLock<T>(run: () => Promise<T>): Promise<T> {
    const result = this.heightsLock.then(run);
    this.heightsLock = result.then(
      () => undefined,
      () => undefined,
    );
    return result;
  }

  /** Heights follow their visuals; a failure here never fails the delete or copy it follows. */
  private async updateHeights(
    change: (heights: StoredArtifactHeight[]) => StoredArtifactHeight[],
  ): Promise<void> {
    try {
      const current = (await this.heights.load()).heights;
      const next = change(current);
      if (next === current) return;
      await this.heights.update((database) => {
        database.heights = change(database.heights).slice(-MAX_STORE_RECORDS);
      });
    } catch {
      // Only a first-paint hint is lost.
    }
  }

  /**
   * Idempotently migrate intermediate mixed v1 HTML indexes (`version: 1` rows
   * with `htmlHash` and no inline `html`) into the v2 sidecar before enforcing
   * the strict inline-only v1 schema on `generative-ui-artifacts.json`.
   */
  private async migrateMixedLegacyIndexIfNeeded(): Promise<void> {
    const legacyPath = await this.legacyData.path();
    let parsedRaw: unknown;
    try {
      parsedRaw = JSON.parse(decodeUtf8(await readRegularFile(legacyPath, MAX_STORE_BYTES)));
    } catch {
      return;
    }
    const mixed = parseMixedLegacyDatabase(parsedRaw);
    if (!mixed || mixed.migratedV2Records.length === 0) return;

    await this.data.load();
    if ((await this.data.loadedFromCorruptFile()) || (await this.data.loadedFromUnsafeFile())) {
      return;
    }

    const canRewriteLegacy = await this.data.update((database) => {
      const byId = new Map(database.records.map((record) => [record.artifact.mediaId, record]));
      const nextRecords = [...database.records];
      let changed = false;
      for (const candidate of mixed.migratedV2Records) {
        const existing = byId.get(candidate.artifact.mediaId);
        if (existing) {
          if (
            existing.chatId !== candidate.chatId ||
            existing.htmlHash !== candidate.htmlHash ||
            existing.artifact.size !== candidate.artifact.size
          ) {
            return false;
          }
          if (candidate.committed && !existing.committed) {
            const idx = nextRecords.findIndex(
              (record) => record.artifact.mediaId === existing.artifact.mediaId,
            );
            if (idx >= 0) {
              nextRecords[idx] = { ...existing, committed: true };
              changed = true;
            }
          }
          continue;
        }
        nextRecords.push(candidate);
        byId.set(candidate.artifact.mediaId, candidate);
        changed = true;
      }
      if (nextRecords.length > MAX_STORE_RECORDS) return false;
      const v2Bytes = nextRecords.reduce((total, record) => total + record.artifact.size, 0);
      if (v2Bytes > MAX_STORE_BYTES) return false;
      if (changed) {
        database.records = nextRecords;
        database.revision += 1;
      }
      return true;
    });

    if (!canRewriteLegacy) return;

    const cleanedLegacy: LegacyGenerativeUiArtifactDatabase = {
      version: STORE_VERSION,
      revision: mixed.revision + 1,
      records: mixed.inlineRecords,
    };
    await writeFileAtomic(legacyPath, `${JSON.stringify(cleanedLegacy)}\n`, {
      mode: 0o600,
      mkdirMode: 0o700,
    });
  }

  async initialize(): Promise<void> {
    if (this.initialized) return;
    await this.migrateMixedLegacyIndexIfNeeded().catch(() => undefined);
    await Promise.all([this.legacyData.load(), this.data.load()]);
    let unavailableReason: string | null = null;
    if (
      (await this.legacyData.loadedFromCorruptFile()) ||
      (await this.data.loadedFromCorruptFile())
    ) {
      unavailableReason = "Generative UI artifact staging is unreadable.";
    } else if (
      (await this.legacyData.loadedFromUnsafeFile()) ||
      (await this.data.loadedFromUnsafeFile())
    ) {
      unavailableReason = "Generative UI artifact staging has an unsupported shape.";
    }
    // This store owns the only durable bytes for committed HTML artifacts.
    // Unlike the image staging store, replacing an unreadable database with an
    // empty one would silently strand every mediaId already persisted in chat.
    // Keep the original file in place and fail closed until it can be repaired.
    this.unavailableReason = unavailableReason;
    this.initialized = true;
  }

  private async allRecords(): Promise<StoredHtmlArtifactRecord[]> {
    const [legacy, v2] = await Promise.all([this.legacyData.load(), this.data.load()]);
    return [...legacy.records, ...v2.records];
  }

  private requireInitialized(): void {
    if (!this.initialized) throw new Error("Generative UI artifact staging is not initialized.");
  }

  availability(): { available: true } | { available: false; reason: string } {
    this.requireInitialized();
    return this.unavailableReason
      ? { available: false, reason: this.unavailableReason }
      : { available: true };
  }

  private requireAvailable(): void {
    this.requireInitialized();
    if (this.unavailableReason) throw new Error(this.unavailableReason);
  }

  private async blobDir(): Promise<string> {
    const indexPath = await this.legacyData.path();
    const stem = path.basename(indexPath, ".json");
    const dir = path.join(path.dirname(indexPath), `${stem}-blobs`);
    try {
      const meta = await fs.lstat(dir);
      if (meta.isSymbolicLink() || !meta.isDirectory()) {
        throw new Error("Generative UI artifact blob directory is invalid.");
      }
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
    }
    return dir;
  }

  private async blobPath(hash: string): Promise<string> {
    if (!HTML_HASH.test(hash)) throw new Error("Invalid generative-ui artifact hash.");
    return path.join(await this.blobDir(), `${hash}.html`);
  }

  private async writeHtmlBlob(hash: string, html: string): Promise<void> {
    const target = await this.blobPath(hash);
    try {
      await writeFileAtomic(target, html, {
        mode: 0o600,
        mkdirMode: 0o700,
        exclusive: true,
      });
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== "EEXIST") throw error;
      const existing = decodeUtf8(await readRegularFile(target, MAX_HTML_ARTIFACT_BYTES));
      if (htmlDigest(existing) !== hash) {
        throw new Error("Generative UI artifact blob integrity check failed.");
      }
    }
  }

  private async readHtmlRecord(record: StoredHtmlArtifactRecord): Promise<string | undefined> {
    if (isLegacyRecord(record)) return record.html;
    try {
      const html = decodeUtf8(
        await readRegularFile(await this.blobPath(record.htmlHash), MAX_HTML_ARTIFACT_BYTES),
      );
      if (
        html.includes("\0") ||
        Buffer.byteLength(html, "utf8") !== record.artifact.size ||
        htmlDigest(html) !== record.htmlHash
      ) {
        return undefined;
      }
      return html;
    } catch {
      return undefined;
    }
  }

  /** Must be called inside `blobQueue` so no concurrent stage() can reuse an unlinking hash. */
  private async sweepOrphanBlobsLocked(): Promise<void> {
    const dir = await this.blobDir();
    let entries: string[];
    try {
      entries = await fs.readdir(dir);
    } catch {
      return;
    }
    const live = new Set((await this.data.load()).records.map((record) => record.htmlHash));
    await Promise.all(
      entries.map((name) => {
        if (!name.endsWith(".html")) return Promise.resolve();
        const hash = name.slice(0, -5);
        if (!HTML_HASH.test(hash)) return Promise.resolve();
        if (live.has(hash) || this.uncertainHashes.has(hash)) return Promise.resolve();
        return fs.rm(path.join(dir, name), { force: true }).catch(() => undefined);
      }),
    );
  }

  async stage(input: {
    chatId: string;
    generationId: string;
    model?: string;
    artifact: ChatHtmlArtifactV1;
    html: string;
  }): Promise<"inserted" | "replaced" | "existing"> {
    this.requireAvailable();
    if (
      typeof input.html !== "string" ||
      input.html.includes("\0") ||
      Buffer.byteLength(input.html, "utf8") !== input.artifact?.size ||
      Buffer.byteLength(input.html, "utf8") > MAX_HTML_ARTIFACT_BYTES
    ) {
      throw new Error("Invalid generative-ui artifact staging payload.");
    }
    const htmlHash = htmlDigest(input.html);
    const stagedAt = this.now();
    const parsed = parseV2Record({
      version: STORE_VERSION_V2,
      chatId: input.chatId,
      generationId: input.generationId,
      ...(input.model === undefined ? {} : { model: input.model }),
      artifact: input.artifact,
      htmlHash,
      committed: false,
      stagedAt,
    });
    if (!parsed) throw new Error("Invalid generative-ui artifact staging payload.");
    const { validateGenerativeUiHtml } = await import("./generative-ui-html.js");
    validateGenerativeUiHtml(input.html);
    return this.blobQueue.run(async () => {
      let needsSweep = false;
      let outcome: "inserted" | "replaced" | "existing";
      const receipt: DataStorePublicationReceipt = { state: "not-published" };
      try {
        await this.writeHtmlBlob(htmlHash, input.html);
        const legacyRecords = (await this.legacyData.load()).records;
        const legacyExisting = legacyRecords.find(
          (record) => record.artifact.mediaId === parsed.artifact.mediaId,
        );
        if (legacyExisting) {
          if (
            legacyExisting.chatId === parsed.chatId &&
            legacyExisting.generationId === parsed.generationId &&
            legacyExisting.artifact.title === parsed.artifact.title &&
            !legacyExisting.committed
          ) {
            const parsedLegacy = parseLegacyRecord({
              version: STORE_VERSION,
              chatId: parsed.chatId,
              generationId: parsed.generationId,
              ...(parsed.model === undefined ? {} : { model: parsed.model }),
              artifact: parsed.artifact,
              html: input.html,
              committed: false,
              stagedAt,
            });
            if (!parsedLegacy) throw new Error("Invalid generative-ui artifact staging payload.");
            await this.legacyData.update((legacyDb) => {
              const idx = legacyDb.records.findIndex(
                (record) => record.artifact.mediaId === parsed.artifact.mediaId,
              );
              if (idx >= 0) {
                legacyDb.records[idx] = parsedLegacy;
                legacyDb.revision += 1;
              }
            });
            needsSweep = true;
            outcome = "replaced";
          } else if (
            legacyExisting.chatId === parsed.chatId &&
            legacyExisting.generationId === parsed.generationId &&
            recordHtmlHash(legacyExisting) === htmlHash &&
            JSON.stringify(legacyExisting.artifact) === JSON.stringify(parsed.artifact)
          ) {
            needsSweep = true;
            outcome = "existing";
          } else {
            throw new Error("Generative UI artifact identity was reused.");
          }
        } else {
          outcome = await this.data.update(
            (database) => {
              const id = parsed.artifact.mediaId;
              const existingIndex = database.records.findIndex(
                (record) => record.artifact.mediaId === id,
              );
              if (existingIndex >= 0) {
                const existing = database.records[existingIndex]!;
                if (
                  existing.chatId === parsed.chatId &&
                  existing.generationId === parsed.generationId &&
                  existing.artifact.title === parsed.artifact.title &&
                  !existing.committed
                ) {
                  if (existing.htmlHash !== htmlHash) needsSweep = true;
                  database.records[existingIndex] = parsed;
                  database.revision += 1;
                  return "replaced" as const;
                }
                if (
                  existing.chatId === parsed.chatId &&
                  existing.generationId === parsed.generationId &&
                  existing.htmlHash === htmlHash &&
                  JSON.stringify(existing.artifact) === JSON.stringify(parsed.artifact)
                ) {
                  return "existing" as const;
                }
                throw new Error("Generative UI artifact identity was reused.");
              }
              const combined: StoredHtmlArtifactRecord[] = [...legacyRecords, ...database.records];
              const uncommitted = combined.filter((record) => !record.committed);
              if (uncommitted.length >= MAX_UNCOMMITTED_ARTIFACTS) {
                throw new Error("Generative UI artifact staging is at capacity.");
              }
              if (combined.length >= MAX_STORE_RECORDS) {
                throw new Error("Generative UI artifact storage is at capacity.");
              }
              const totalBytes = combined.reduce(
                (total, record) => total + record.artifact.size,
                parsed.artifact.size,
              );
              if (totalBytes > MAX_STORE_BYTES) {
                throw new Error("Generative UI artifact storage is at capacity.");
              }
              const chatRecords = combined.filter((record) => record.chatId === parsed.chatId);
              if (chatRecords.length >= MAX_HTML_ARTIFACTS_PER_CHAT) {
                throw new Error("This chat has reached its HTML artifact limit.");
              }
              const chatBytes = chatRecords.reduce(
                (total, record) => total + record.artifact.size,
                parsed.artifact.size,
              );
              if (chatBytes > MAX_HTML_ARTIFACT_BYTES_PER_CHAT) {
                throw new Error(
                  "Generative UI artifact staging reached this chat's storage limit.",
                );
              }
              database.records.push(parsed);
              database.revision += 1;
              return "inserted" as const;
            },
            undefined,
            receipt,
          );
        }
      } catch (error) {
        if (receipt.state === "uncertain") {
          this.uncertainHashes.add(htmlHash);
        } else if (receipt.state === "not-published") {
          await this.sweepOrphanBlobsLocked().catch(() => undefined);
        }
        throw error;
      }
      if (needsSweep) await this.sweepOrphanBlobsLocked().catch(() => undefined);
      return outcome;
    });
  }

  async commit(chatId: string, mediaIds: readonly string[]): Promise<void> {
    this.requireAvailable();
    if (!boundedIdentity(chatId) || mediaIds.some((id) => !boundedIdentity(id))) {
      throw new Error("Invalid generative-ui artifact commit identity.");
    }
    const ids = new Set(mediaIds);
    if (ids.size === 0) return;
    const [legacy, v2] = await Promise.all([this.legacyData.load(), this.data.load()]);
    const hasV2 = v2.records.some(
      (record) => record.chatId === chatId && ids.has(record.artifact.mediaId) && !record.committed,
    );
    const hasLegacy = legacy.records.some(
      (record) => record.chatId === chatId && ids.has(record.artifact.mediaId) && !record.committed,
    );
    if (hasV2) {
      await this.data.update((database) => {
        let changed = false;
        database.records = database.records.map((record) => {
          if (record.chatId !== chatId || !ids.has(record.artifact.mediaId) || record.committed) {
            return record;
          }
          changed = true;
          return { ...record, committed: true };
        });
        if (changed) database.revision += 1;
      });
    }
    if (hasLegacy) {
      await this.legacyData.update((database) => {
        let changed = false;
        database.records = database.records.map((record) => {
          if (record.chatId !== chatId || !ids.has(record.artifact.mediaId) || record.committed) {
            return record;
          }
          changed = true;
          return { ...record, committed: true };
        });
        if (changed) database.revision += 1;
      });
    }
  }

  async htmlFor(chatId: string, mediaId: string): Promise<string | undefined> {
    this.requireAvailable();
    if (!boundedIdentity(chatId) || !boundedIdentity(mediaId)) return undefined;
    const record = (await this.allRecords()).find(
      (item) => item.chatId === chatId && item.artifact.mediaId === mediaId,
    );
    if (!record) return undefined;
    return this.readHtmlRecord(record);
  }

  async artifactFor(chatId: string, mediaId: string): Promise<ChatHtmlArtifactV1 | undefined> {
    this.requireAvailable();
    if (!boundedIdentity(chatId) || !boundedIdentity(mediaId)) return undefined;
    return (await this.allRecords()).find(
      (item) => item.chatId === chatId && item.artifact.mediaId === mediaId,
    )?.artifact;
  }

  async pending(): Promise<readonly StagedHtmlArtifact[]> {
    this.requireAvailable();
    const uncommitted = (await this.allRecords()).filter((record) => !record.committed);
    const hydrated: StagedHtmlArtifact[] = [];
    for (const record of uncommitted) {
      const html = await this.readHtmlRecord(record);
      if (html === undefined) continue;
      hydrated.push({
        version: STORE_VERSION,
        chatId: record.chatId,
        generationId: record.generationId,
        ...(record.model === undefined ? {} : { model: record.model }),
        artifact: structuredClone(record.artifact),
        html,
        committed: record.committed,
        stagedAt: record.stagedAt,
      });
    }
    return hydrated;
  }

  async pendingChatIds(): Promise<string[]> {
    this.requireAvailable();
    return [
      ...new Set(
        (await this.allRecords())
          .filter((record) => !record.committed)
          .map((record) => record.chatId),
      ),
    ];
  }

  async usageByChat(chatId: string): Promise<{ bytes: number; count: number }> {
    this.requireAvailable();
    if (!boundedIdentity(chatId)) throw new Error("Invalid generative-ui artifact chat identity.");
    const pending = (await this.allRecords()).filter(
      (record) => record.chatId === chatId && !record.committed,
    );
    return pending.reduce(
      (usage, record) => ({
        bytes: usage.bytes + record.artifact.size,
        count: usage.count + 1,
      }),
      { bytes: 0, count: 0 },
    );
  }

  async hasPending(chatId: string): Promise<boolean> {
    this.requireInitialized();
    if (!boundedIdentity(chatId)) throw new Error("Invalid generative-ui artifact chat identity.");
    if (this.unavailableReason) return true;
    const usage = await this.usageByChat(chatId);
    return usage.count > 0;
  }

  async deleteChat(chatId: string): Promise<void> {
    this.requireAvailable();
    if (!boundedIdentity(chatId)) return;
    await this.withHeightsLock(async () => {
      await this.blobQueue.run(async () => {
        const [legacy, v2] = await Promise.all([this.legacyData.load(), this.data.load()]);
        if (v2.records.some((record) => record.chatId === chatId)) {
          await this.data.update((database) => {
            const before = database.records.length;
            database.records = database.records.filter((record) => record.chatId !== chatId);
            if (database.records.length !== before) database.revision += 1;
          });
          await this.sweepOrphanBlobsLocked().catch(() => undefined);
        }
        if (legacy.records.some((record) => record.chatId === chatId)) {
          await this.legacyData.update((database) => {
            const before = database.records.length;
            database.records = database.records.filter((record) => record.chatId !== chatId);
            if (database.records.length !== before) database.revision += 1;
          });
        }
      });
      await this.updateHeights((heights) =>
        heights.some((entry) => entry.chatId === chatId)
          ? heights.filter((entry) => entry.chatId !== chatId)
          : heights,
      );
    });
  }

  async duplicateSelected(
    sourceChatId: string,
    targetChatId: string,
    mediaIds: readonly string[],
  ): Promise<ChatHtmlArtifactV1[]> {
    return this.copySelected(sourceChatId, targetChatId, mediaIds, true);
  }

  /**
   * Durably stage copy bytes before the copied chat is published. Startup
   * recovery commits these rows if the chat exists and discards them if the
   * chat installation never happened.
   */
  async prepareSelectedCopy(
    sourceChatId: string,
    targetChatId: string,
    mediaIds: readonly string[],
  ): Promise<ChatHtmlArtifactV1[]> {
    return this.copySelected(sourceChatId, targetChatId, mediaIds, false);
  }

  private async copySelected(
    sourceChatId: string,
    targetChatId: string,
    mediaIds: readonly string[],
    committed: boolean,
  ): Promise<ChatHtmlArtifactV1[]> {
    this.requireAvailable();
    if (!boundedIdentity(sourceChatId) || !boundedIdentity(targetChatId)) {
      throw new Error("Invalid generative-ui artifact copy identity.");
    }
    const wanted = new Set(mediaIds.filter((id) => boundedIdentity(id)));
    if (wanted.size === 0) return [];
    const copies = await this.blobQueue.run(async () => {
      const legacyRecords = (await this.legacyData.load()).records;
      const v2Records = (await this.data.load()).records;
      const allSource: StoredHtmlArtifactRecord[] = [...legacyRecords, ...v2Records];
      const source = allSource.filter(
        (record) =>
          record.chatId === sourceChatId && record.committed && wanted.has(record.artifact.mediaId),
      );
      if (source.length !== wanted.size) {
        throw new Error("Some HTML artifacts could not be copied.");
      }
      // Validate every v2 source blob before writing any blobs or publishing copy metadata.
      for (const record of source) {
        if (!isLegacyRecord(record)) {
          const html = await this.readHtmlRecord(record);
          if (html === undefined) {
            throw new Error("Some HTML artifacts could not be copied.");
          }
        }
      }
      const hashedSources: Array<{ record: StoredHtmlArtifactRecord; htmlHash: string }> = [];
      let wroteBlobs = false;
      const receipt: DataStorePublicationReceipt = { state: "not-published" };
      try {
        for (const record of source) {
          if (isLegacyRecord(record)) {
            const htmlHash = htmlDigest(record.html);
            await this.writeHtmlBlob(htmlHash, record.html);
            wroteBlobs = true;
            hashedSources.push({ record, htmlHash });
          } else {
            hashedSources.push({ record, htmlHash: record.htmlHash });
          }
        }
        return await this.data.update(
          (database) => {
            const copies: ChatHtmlArtifactV1[] = [];
            const combined: StoredHtmlArtifactRecord[] = [...legacyRecords, ...database.records];
            if (
              !committed &&
              combined.filter((record) => !record.committed).length + hashedSources.length >
                MAX_UNCOMMITTED_ARTIFACTS
            ) {
              throw new Error("Too many HTML artifacts are awaiting recovery.");
            }
            if (combined.length + hashedSources.length > MAX_STORE_RECORDS) {
              throw new Error("Generative UI artifact storage is at capacity.");
            }
            const targetRecords = combined.filter((record) => record.chatId === targetChatId);
            if (targetRecords.length + hashedSources.length > MAX_HTML_ARTIFACTS_PER_CHAT) {
              throw new Error("This chat has reached its HTML artifact limit.");
            }
            const targetBytes = targetRecords.reduce(
              (total, record) => total + record.artifact.size,
              0,
            );
            const copyBytes = hashedSources.reduce(
              (total, { record }) => total + record.artifact.size,
              0,
            );
            if (targetBytes + copyBytes > MAX_HTML_ARTIFACT_BYTES_PER_CHAT) {
              throw new Error("Generative UI artifact staging reached this chat's storage limit.");
            }
            const totalBytes = combined.reduce((total, record) => total + record.artifact.size, 0);
            if (totalBytes + copyBytes > MAX_STORE_BYTES) {
              throw new Error("Generative UI artifact storage is at capacity.");
            }
            for (const { record, htmlHash } of hashedSources) {
              const mediaId = remappedHtmlArtifactMediaId(targetChatId, record.artifact.mediaId);
              const artifact: ChatHtmlArtifactV1 = { ...record.artifact, mediaId };
              database.records.push({
                version: STORE_VERSION_V2,
                chatId: targetChatId,
                generationId: committed ? record.generationId : copyGenerationId(sourceChatId),
                ...(record.model === undefined ? {} : { model: record.model }),
                artifact,
                htmlHash,
                committed,
                stagedAt: this.now(),
              });
              copies.push(artifact);
            }
            if (copies.length > 0) database.revision += 1;
            return copies;
          },
          undefined,
          receipt,
        );
      } catch (error) {
        if (receipt.state === "uncertain") {
          for (const { htmlHash } of hashedSources) this.uncertainHashes.add(htmlHash);
        } else if (wroteBlobs && receipt.state === "not-published") {
          await this.sweepOrphanBlobsLocked().catch(() => undefined);
        }
        throw error;
      }
    });
    // A copied visual opens at its source's height too; serialized with deleteChat
    // so a concurrent delete of the target never leaves orphaned height entries.
    const targetIds = new Map(
      [...wanted].map((id) => [id, remappedHtmlArtifactMediaId(targetChatId, id)]),
    );
    await this.withHeightsLock(async () => {
      const liveTargetIds = new Set(
        (await this.allRecords())
          .filter((record) => record.chatId === targetChatId)
          .map((record) => record.artifact.mediaId),
      );
      if (liveTargetIds.size === 0) return;
      await this.updateHeights((heights) => {
        const added = heights
          .filter((entry) => {
            if (entry.chatId !== sourceChatId) return false;
            const mapped = targetIds.get(entry.mediaId);
            return mapped !== undefined && liveTargetIds.has(mapped);
          })
          .map((entry) => ({
            chatId: targetChatId,
            mediaId: targetIds.get(entry.mediaId)!,
            height: entry.height,
          }));
        if (added.length === 0) return heights;
        const replaced = new Set(added.map((entry) => entry.mediaId));
        return [
          ...heights.filter(
            (entry) => entry.chatId !== targetChatId || !replaced.has(entry.mediaId),
          ),
          ...added,
        ];
      });
    });
    return copies;
  }

  async duplicateChat(sourceChatId: string, targetChatId: string): Promise<ChatHtmlArtifactV1[]> {
    this.requireAvailable();
    const sourceIds = (await this.allRecords())
      .filter((record) => record.chatId === sourceChatId && record.committed)
      .map((record) => record.artifact.mediaId);
    return this.duplicateSelected(sourceChatId, targetChatId, sourceIds);
  }

  async reconcilePersisted(chat: GenerativeUiArtifactRecoveryChat): Promise<void> {
    this.requireAvailable();
    if (!boundedIdentity(chat.id)) return;
    const persistedIds = new Set(
      chat.messages.flatMap((message) =>
        (message.htmlArtifacts ?? []).map((artifact) => artifact.mediaId),
      ),
    );
    if (persistedIds.size === 0) return;
    const pending = (await this.allRecords()).filter(
      (record) =>
        record.chatId === chat.id && !record.committed && persistedIds.has(record.artifact.mediaId),
    );
    if (pending.length === 0) return;
    // Validate every matching staged blob before committing it so recovery
    // never silently commits a row whose external HTML payload is missing or
    // fails integrity checks.
    for (const record of pending) {
      const html = await this.readHtmlRecord(record);
      if (html === undefined) {
        throw new Error(
          `Recovered HTML artifact ${record.artifact.mediaId} for chat ${chat.id} is missing or unreadable.`,
        );
      }
    }
    await this.commit(
      chat.id,
      pending.map((record) => record.artifact.mediaId),
    );
  }

  async recover(
    chats: readonly GenerativeUiArtifactRecoveryChat[],
    append: (message: RecoveredHtmlMessage) => Promise<void>,
  ): Promise<void> {
    this.requireAvailable();
    const chatById = new Map(chats.map((chat) => [chat.id, chat]));
    const rawPending = (await this.allRecords()).filter((record) => !record.committed);
    const recordsByChat = new Map<string, StoredHtmlArtifactRecord[]>();
    for (const record of rawPending) {
      const group = recordsByChat.get(record.chatId) ?? [];
      group.push(record);
      recordsByChat.set(record.chatId, group);
    }
    let firstError: Error | undefined;
    for (const [chatId, rawGroup] of recordsByChat) {
      try {
        const chat = chatById.get(chatId);
        if (!chat) {
          if (rawGroup.every((record) => record.generationId.startsWith(COPY_GENERATION_PREFIX))) {
            await this.deleteChat(chatId);
          }
          continue;
        }
        await this.reconcilePersisted(chat);
        const remainingRaw = (await this.allRecords()).filter(
          (record) => record.chatId === chatId && !record.committed,
        );
        if (remainingRaw.length === 0) continue;
        // Validate every remaining staged blob before appending to chat history.
        for (const record of remainingRaw) {
          const html = await this.readHtmlRecord(record);
          if (html === undefined) {
            throw new Error(
              `Recovered HTML artifact ${record.artifact.mediaId} for chat ${chatId} is missing or unreadable.`,
            );
          }
        }
        const persistedUsage = displayedAssistantHtmlUsage(chat.messages);
        const recoveryBytes = remainingRaw.reduce(
          (total, record) => total + record.artifact.size,
          0,
        );
        if (
          persistedUsage.bytes + recoveryBytes > MAX_HTML_ARTIFACT_BYTES_PER_CHAT ||
          persistedUsage.count + remainingRaw.length > MAX_HTML_ARTIFACTS_PER_CHAT
        ) {
          throw new Error(`Recovered HTML artifacts would exceed chat ${chatId}'s limits.`);
        }
        const byGeneration = new Map<string, StoredHtmlArtifactRecord[]>();
        for (const record of remainingRaw) {
          const generation = byGeneration.get(record.generationId) ?? [];
          generation.push(record);
          byGeneration.set(record.generationId, generation);
        }
        const generations = [...byGeneration.values()].sort(
          (left, right) =>
            Math.min(...left.map((record) => record.stagedAt)) -
            Math.min(...right.map((record) => record.stagedAt)),
        );
        for (const generation of generations) {
          await append({
            chatId,
            htmlArtifacts: generation.map((record) => structuredClone(record.artifact)),
            createdAt: Math.min(...generation.map((record) => record.stagedAt)),
            ...(generation[0]?.model ? { model: generation[0].model } : {}),
          });
          await this.commit(
            chatId,
            generation.map((record) => record.artifact.mediaId),
          );
        }
      } catch (error) {
        firstError ??= error instanceof Error ? error : new Error(String(error));
      }
    }
    if (firstError) throw firstError;
  }
}

export function remappedHtmlArtifactMediaId(targetChatId: string, sourceMediaId: string): string {
  return createHash("sha256").update(targetChatId).update("\0").update(sourceMediaId).digest("hex");
}

export const generativeUiArtifactStore = new GenerativeUiArtifactStore();
