import * as fs from "node:fs/promises";
import * as path from "node:path";
import { createHash, randomUUID } from "node:crypto";
import { hasExactKeys, isRecord } from "../shared/guards.js";
import { createSerialQueue } from "../shared/serial-queue.js";
import { DataStore, type DataStorePublicationReceipt } from "./data-store.js";
import { writeFileAtomic } from "./durable-fs.js";
import { decodeUtf8, readRegularFile } from "./regular-file-read.js";
import type { Attachment } from "./types.js";
import {
  MAX_CHAT_ARTIFACT_NAME_CHARS,
  parseChatArtifactV1,
  type ChatImageArtifactV1,
} from "../../renderer/shared/chat-artifacts.js";
import {
  MAX_DISPLAY_IMAGE_BYTES_PER_CHAT,
  MAX_DISPLAY_IMAGE_PIXELS,
  MAX_DISPLAY_IMAGE_PIXELS_PER_CHAT,
  MAX_DISPLAY_IMAGES_PER_CHAT,
  displayedAssistantImageUsage,
  validateDisplayImageDimensions,
} from "./display-image-limits.js";
import {
  isCanonicalRasterImageMimeType,
  MAX_ATTACHMENTS_PER_MESSAGE,
  MAX_INLINE_IMAGE_BYTES,
} from "../../renderer/shared/attachment-contract.js";

const STORE_VERSION = 1 as const;
const STORE_VERSION_V2 = 2 as const;
const STORE_FILE = "display-image-artifacts.json";
const MAX_STORE_BYTES = 48 * 1024 * 1024;
const MAX_STAGED_ARTIFACTS = 100;
const DATA_HASH = /^[a-f0-9]{64}$/u;
const LEGACY_REQUIRED_RECORD_KEYS = new Set([
  "version",
  "chatId",
  "generationId",
  "artifact",
  "pixels",
  "stagedAt",
]);
const V2_REQUIRED_RECORD_KEYS = new Set([
  "version",
  "chatId",
  "generationId",
  "artifact",
  "dataHash",
  "pixels",
  "stagedAt",
]);
const OPTIONAL_RECORD_KEYS = new Set(["model"]);
const EXTERNAL_ARTIFACT_KEYS = new Set(["version", "kind", "attachment"]);
const EXTERNAL_ATTACHMENT_KEYS = new Set(["id", "name", "mimeType", "kind", "size"]);
const DATABASE_KEYS = new Set(["version", "revision", "records"]);

function v2FilenameFor(filename: string): string {
  return filename.endsWith(".json")
    ? `${filename.slice(0, -".json".length)}-v2.json`
    : `${filename}-v2.json`;
}

interface ExternalImageArtifactMetadata {
  version: 1;
  kind: "image";
  attachment: {
    id: string;
    name: string;
    mimeType: string;
    kind: "image";
    size: number;
  };
}

interface LegacyStoredDisplayImageRecord {
  version: typeof STORE_VERSION;
  chatId: string;
  generationId: string;
  model?: string;
  artifact: ChatImageArtifactV1;
  pixels: number;
  stagedAt: number;
}

interface V2StoredDisplayImageRecord {
  version: typeof STORE_VERSION_V2;
  chatId: string;
  generationId: string;
  model?: string;
  artifact: ExternalImageArtifactMetadata;
  /** Content-addressed SHA-256 of raw image bytes stored in `<stem>-blobs/<dataHash>.bin`. */
  dataHash: string;
  pixels: number;
  stagedAt: number;
}

type StoredDisplayImageRecord = LegacyStoredDisplayImageRecord | V2StoredDisplayImageRecord;

interface StagedDisplayImageArtifact {
  version: typeof STORE_VERSION;
  chatId: string;
  generationId: string;
  model?: string;
  artifact: ChatImageArtifactV1;
  pixels: number;
  stagedAt: number;
}

interface LegacyDisplayImageArtifactDatabase {
  version: typeof STORE_VERSION;
  revision: number;
  records: LegacyStoredDisplayImageRecord[];
}

interface V2DisplayImageArtifactDatabase {
  version: typeof STORE_VERSION_V2;
  revision: number;
  records: V2StoredDisplayImageRecord[];
}

export interface DisplayImageArtifactStoreOptions {
  root?: () => string;
  filename?: string;
  now?: () => number;
  dataStore?: DataStore<LegacyDisplayImageArtifactDatabase>;
}

export interface DisplayImageArtifactRecoveryChat {
  id: string;
  messages: readonly { role: string; attachments?: readonly Attachment[] }[];
}

export interface RecoveredDisplayImageMessage {
  chatId: string;
  attachments: Attachment[];
  createdAt: number;
  model?: string;
}

export interface DisplayImageArtifactUsage {
  bytes: number;
  count: number;
  pixels: number;
}

function emptyLegacyDatabase(): LegacyDisplayImageArtifactDatabase {
  return { version: STORE_VERSION, revision: 0, records: [] };
}

function emptyV2Database(): V2DisplayImageArtifactDatabase {
  return { version: STORE_VERSION_V2, revision: 0, records: [] };
}

function bytesDigest(bytes: Uint8Array): string {
  return createHash("sha256").update(bytes).digest("hex");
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

function parseExternalArtifactMetadata(value: unknown): ExternalImageArtifactMetadata | undefined {
  if (!isRecord(value) || !hasExactKeys(value, EXTERNAL_ARTIFACT_KEYS)) return undefined;
  if (value.version !== 1 || value.kind !== "image" || !isRecord(value.attachment)) {
    return undefined;
  }
  const att = value.attachment;
  if (
    !hasExactKeys(att, EXTERNAL_ATTACHMENT_KEYS) ||
    !boundedIdentity(att.id) ||
    typeof att.name !== "string" ||
    att.name.length === 0 ||
    att.name.length > MAX_CHAT_ARTIFACT_NAME_CHARS ||
    typeof att.mimeType !== "string" ||
    !isCanonicalRasterImageMimeType(att.mimeType) ||
    att.kind !== "image" ||
    !Number.isSafeInteger(att.size) ||
    (att.size as number) < 1 ||
    (att.size as number) > MAX_INLINE_IMAGE_BYTES
  ) {
    return undefined;
  }
  return {
    version: 1,
    kind: "image",
    attachment: {
      id: att.id,
      name: att.name,
      mimeType: att.mimeType,
      kind: "image",
      size: att.size as number,
    },
  };
}

function isLegacyRecord(
  record: StoredDisplayImageRecord,
): record is LegacyStoredDisplayImageRecord {
  return record.version === STORE_VERSION;
}

function parseLegacyRecord(value: unknown): LegacyStoredDisplayImageRecord | undefined {
  if (!isRecord(value)) return undefined;
  const record = value;
  if (
    !hasExactKeys(record, LEGACY_REQUIRED_RECORD_KEYS, OPTIONAL_RECORD_KEYS) ||
    record.version !== STORE_VERSION ||
    !boundedIdentity(record.chatId) ||
    !boundedIdentity(record.generationId) ||
    (record.model !== undefined &&
      (typeof record.model !== "string" || record.model.length > 512)) ||
    !Number.isSafeInteger(record.pixels) ||
    (record.pixels as number) < 1 ||
    (record.pixels as number) > MAX_DISPLAY_IMAGE_PIXELS ||
    typeof record.stagedAt !== "number" ||
    !Number.isFinite(record.stagedAt) ||
    record.stagedAt < 0
  ) {
    return undefined;
  }
  const artifact = parseChatArtifactV1(record.artifact);
  if (!artifact || artifact.kind !== "image") return undefined;
  try {
    const dimensions = validateDisplayImageDimensions(
      Buffer.from(artifact.attachment.data, "base64"),
      artifact.attachment.mimeType,
      artifact.attachment.name,
    );
    if (dimensions.width * dimensions.height !== record.pixels) return undefined;
  } catch {
    return undefined;
  }
  return {
    version: STORE_VERSION,
    chatId: record.chatId,
    generationId: record.generationId,
    ...(record.model === undefined ? {} : { model: record.model }),
    artifact,
    pixels: record.pixels as number,
    stagedAt: record.stagedAt,
  };
}

function parseV2Record(value: unknown): V2StoredDisplayImageRecord | undefined {
  return parseBlobBackedDisplayImageRecord(value, STORE_VERSION_V2);
}

function parseIntermediateV1BlobRecord(value: unknown): V2StoredDisplayImageRecord | undefined {
  return parseBlobBackedDisplayImageRecord(value, STORE_VERSION);
}

function parseBlobBackedDisplayImageRecord(
  value: unknown,
  expectedVersion: typeof STORE_VERSION | typeof STORE_VERSION_V2,
): V2StoredDisplayImageRecord | undefined {
  if (!isRecord(value)) return undefined;
  const record = value;
  if (
    !hasExactKeys(record, V2_REQUIRED_RECORD_KEYS, OPTIONAL_RECORD_KEYS) ||
    record.version !== expectedVersion ||
    !boundedIdentity(record.chatId) ||
    !boundedIdentity(record.generationId) ||
    (record.model !== undefined &&
      (typeof record.model !== "string" || record.model.length > 512)) ||
    typeof record.dataHash !== "string" ||
    !DATA_HASH.test(record.dataHash) ||
    !Number.isSafeInteger(record.pixels) ||
    (record.pixels as number) < 1 ||
    (record.pixels as number) > MAX_DISPLAY_IMAGE_PIXELS ||
    typeof record.stagedAt !== "number" ||
    !Number.isFinite(record.stagedAt) ||
    record.stagedAt < 0
  ) {
    return undefined;
  }
  const externalArtifact = parseExternalArtifactMetadata(record.artifact);
  if (!externalArtifact) return undefined;
  return {
    version: STORE_VERSION_V2,
    chatId: record.chatId,
    generationId: record.generationId,
    ...(record.model === undefined ? {} : { model: record.model }),
    artifact: externalArtifact,
    dataHash: record.dataHash,
    pixels: record.pixels as number,
    stagedAt: record.stagedAt,
  };
}

function parseMixedLegacyDisplayImageDatabase(value: unknown):
  | {
      revision: number;
      inlineRecords: LegacyStoredDisplayImageRecord[];
      migratedV2Records: V2StoredDisplayImageRecord[];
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
    database.records.length > MAX_STAGED_ARTIFACTS
  ) {
    return undefined;
  }
  const inlineRecords: LegacyStoredDisplayImageRecord[] = [];
  const migratedV2Records: V2StoredDisplayImageRecord[] = [];
  const ids = new Set<string>();
  let bytes = 0;
  let pixels = 0;
  for (const rawRecord of database.records) {
    const inline = parseLegacyRecord(rawRecord);
    if (inline) {
      if (ids.has(inline.artifact.attachment.id)) return undefined;
      ids.add(inline.artifact.attachment.id);
      bytes += inline.artifact.attachment.size;
      pixels += inline.pixels;
      inlineRecords.push(inline);
      continue;
    }
    const migrated = parseIntermediateV1BlobRecord(rawRecord);
    if (!migrated) return undefined;
    if (ids.has(migrated.artifact.attachment.id)) return undefined;
    ids.add(migrated.artifact.attachment.id);
    bytes += migrated.artifact.attachment.size;
    pixels += migrated.pixels;
    migratedV2Records.push(migrated);
  }
  if (bytes > MAX_DISPLAY_IMAGE_BYTES_PER_CHAT || pixels > MAX_DISPLAY_IMAGE_PIXELS_PER_CHAT) {
    return undefined;
  }
  return {
    revision: database.revision as number,
    inlineRecords,
    migratedV2Records,
  };
}

function recordDataHash(record: StoredDisplayImageRecord): string {
  if (!isLegacyRecord(record)) return record.dataHash;
  return bytesDigest(Buffer.from(record.artifact.attachment.data, "base64"));
}

function artifactMetadataOf(
  artifact: ChatImageArtifactV1 | ExternalImageArtifactMetadata,
): ExternalImageArtifactMetadata {
  return {
    version: 1,
    kind: "image",
    attachment: {
      id: artifact.attachment.id,
      name: artifact.attachment.name,
      mimeType: artifact.attachment.mimeType,
      kind: "image",
      size: artifact.attachment.size,
    },
  };
}

function parseLegacyDatabase(value: unknown): LegacyDisplayImageArtifactDatabase | undefined {
  if (!isRecord(value)) return undefined;
  const database = value;
  if (
    !hasExactKeys(database, DATABASE_KEYS) ||
    database.version !== STORE_VERSION ||
    !Number.isSafeInteger(database.revision) ||
    (database.revision as number) < 0 ||
    !Array.isArray(database.records) ||
    database.records.length > MAX_STAGED_ARTIFACTS
  ) {
    return undefined;
  }
  const records = database.records.map(parseLegacyRecord);
  if (records.some((record) => !record)) return undefined;
  const parsed = records as LegacyStoredDisplayImageRecord[];
  const ids = new Set(parsed.map(({ artifact }) => artifact.attachment.id));
  if (ids.size !== parsed.length) return undefined;
  const bytes = parsed.reduce((total, record) => total + record.artifact.attachment.size, 0);
  const pixels = parsed.reduce((total, record) => total + record.pixels, 0);
  if (bytes > MAX_DISPLAY_IMAGE_BYTES_PER_CHAT || pixels > MAX_DISPLAY_IMAGE_PIXELS_PER_CHAT) {
    return undefined;
  }
  return {
    version: STORE_VERSION,
    revision: database.revision as number,
    records: parsed,
  };
}

function parseV2Database(value: unknown): V2DisplayImageArtifactDatabase | undefined {
  if (!isRecord(value)) return undefined;
  const database = value;
  if (
    !hasExactKeys(database, DATABASE_KEYS) ||
    database.version !== STORE_VERSION_V2 ||
    !Number.isSafeInteger(database.revision) ||
    (database.revision as number) < 0 ||
    !Array.isArray(database.records) ||
    database.records.length > MAX_STAGED_ARTIFACTS
  ) {
    return undefined;
  }
  const records = database.records.map(parseV2Record);
  if (records.some((record) => !record)) return undefined;
  const parsed = records as V2StoredDisplayImageRecord[];
  const ids = new Set(parsed.map(({ artifact }) => artifact.attachment.id));
  if (ids.size !== parsed.length) return undefined;
  const bytes = parsed.reduce((total, record) => total + record.artifact.attachment.size, 0);
  const pixels = parsed.reduce((total, record) => total + record.pixels, 0);
  if (bytes > MAX_DISPLAY_IMAGE_BYTES_PER_CHAT || pixels > MAX_DISPLAY_IMAGE_PIXELS_PER_CHAT) {
    return undefined;
  }
  return {
    version: STORE_VERSION_V2,
    revision: database.revision as number,
    records: parsed,
  };
}

function createLegacyDataStore(
  options: DisplayImageArtifactStoreOptions,
): DataStore<LegacyDisplayImageArtifactDatabase> {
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
  options: DisplayImageArtifactStoreOptions,
): DataStore<V2DisplayImageArtifactDatabase> {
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

function stagedUsage(
  records: readonly Pick<StoredDisplayImageRecord, "artifact" | "pixels">[],
): DisplayImageArtifactUsage {
  return records.reduce<DisplayImageArtifactUsage>(
    (usage, record) => ({
      bytes: usage.bytes + record.artifact.attachment.size,
      count: usage.count + 1,
      pixels: usage.pixels + record.pixels,
    }),
    { bytes: 0, count: 0, pixels: 0 },
  );
}

/** Durable payload staging for non-replayable display effects. */
export class DisplayImageArtifactStore {
  /**
   * Legacy v1 inline base64 index, kept strictly v1-compatible so older builds
   * never quarantine it after a downgrade. New stages write only to the v2
   * blob-backed sidecar index.
   */
  private legacyData: DataStore<LegacyDisplayImageArtifactDatabase>;
  private data: DataStore<V2DisplayImageArtifactDatabase>;
  private readonly options: DisplayImageArtifactStoreOptions;
  private readonly ownsLegacyDataStore: boolean;
  private readonly now: () => number;
  /** Serializes content-addressed blob writes and orphan sweeps so concurrent stage/remove/delete never race. */
  private readonly blobQueue = createSerialQueue();
  /** Hashes whose v2 index rename ended in an uncertain state during this process. */
  private readonly uncertainHashes = new Set<string>();
  private initialized = false;
  private unavailableReason: string | null = null;
  private quarantinedStorePath: string | null = null;

  constructor(options: DisplayImageArtifactStoreOptions = {}) {
    this.options = options;
    this.ownsLegacyDataStore = options.dataStore === undefined;
    this.legacyData = options.dataStore ?? createLegacyDataStore(options);
    this.data = createV2DataStore(options);
    this.now = options.now ?? Date.now;
  }

  private async allRecords(): Promise<StoredDisplayImageRecord[]> {
    const [legacy, v2] = await Promise.all([this.legacyData.load(), this.data.load()]);
    return [...legacy.records, ...v2.records];
  }

  private async blobDir(): Promise<string> {
    const indexPath = await this.legacyData.path();
    const stem = path.basename(indexPath, ".json");
    const dir = path.join(path.dirname(indexPath), `${stem}-blobs`);
    try {
      const meta = await fs.lstat(dir);
      if (meta.isSymbolicLink() || !meta.isDirectory()) {
        throw new Error("Display-image artifact blob directory is invalid.");
      }
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
    }
    return dir;
  }

  private async blobPath(hash: string): Promise<string> {
    if (!DATA_HASH.test(hash)) throw new Error("Invalid display-image artifact hash.");
    return path.join(await this.blobDir(), `${hash}.bin`);
  }

  private async writeImageBlob(hash: string, bytes: Buffer): Promise<void> {
    const target = await this.blobPath(hash);
    try {
      await writeFileAtomic(target, bytes, {
        mode: 0o600,
        mkdirMode: 0o700,
        exclusive: true,
      });
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== "EEXIST") throw error;
      const existing = await readRegularFile(target, MAX_INLINE_IMAGE_BYTES);
      if (bytesDigest(existing) !== hash) {
        throw new Error("Display-image artifact blob integrity check failed.");
      }
    }
  }

  private async hydrateRecord(
    record: StoredDisplayImageRecord,
  ): Promise<StagedDisplayImageArtifact | undefined> {
    if (isLegacyRecord(record)) {
      return {
        version: STORE_VERSION,
        chatId: record.chatId,
        generationId: record.generationId,
        ...(record.model === undefined ? {} : { model: record.model }),
        artifact: structuredClone(record.artifact),
        pixels: record.pixels,
        stagedAt: record.stagedAt,
      };
    }
    try {
      const bytes = await readRegularFile(
        await this.blobPath(record.dataHash),
        MAX_INLINE_IMAGE_BYTES,
      );
      if (
        bytes.length !== record.artifact.attachment.size ||
        bytesDigest(bytes) !== record.dataHash
      ) {
        return undefined;
      }
      const dimensions = validateDisplayImageDimensions(
        bytes,
        record.artifact.attachment.mimeType,
        record.artifact.attachment.name,
      );
      if (dimensions.width * dimensions.height !== record.pixels) return undefined;
      return {
        version: STORE_VERSION,
        chatId: record.chatId,
        generationId: record.generationId,
        ...(record.model === undefined ? {} : { model: record.model }),
        artifact: {
          version: 1,
          kind: "image",
          attachment: {
            ...record.artifact.attachment,
            data: bytes.toString("base64"),
          },
        },
        pixels: record.pixels,
        stagedAt: record.stagedAt,
      };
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
    const live = new Set((await this.data.load()).records.map((record) => record.dataHash));
    await Promise.all(
      entries.map((name) => {
        if (!name.endsWith(".bin")) return Promise.resolve();
        const hash = name.slice(0, -4);
        if (!DATA_HASH.test(hash)) return Promise.resolve();
        if (live.has(hash) || this.uncertainHashes.has(hash)) return Promise.resolve();
        return fs.rm(path.join(dir, name), { force: true }).catch(() => undefined);
      }),
    );
  }

  private async quarantineInvalidFile<T>(
    store: DataStore<T>,
    createReplacement: () => DataStore<T>,
    assign: (replacement: DataStore<T>) => void,
    reason: string,
  ): Promise<boolean> {
    const source = await store.path();
    const stamp = new Date(this.now()).toISOString().replace(/[:.]/gu, "-");
    const preserved = `${source}.invalid-${stamp}-${randomUUID()}`;
    try {
      // Blobs directory stays shared with the fresh replacement store; staged
      // images are transient, so any orphaned blobs from the corrupt index are
      // reclaimed on the next remove/deleteChat sweep.
      await fs.rename(source, preserved);
      const replacement = createReplacement();
      await replacement.load();
      if (
        (await replacement.loadedFromCorruptFile()) ||
        (await replacement.loadedFromUnsafeFile())
      ) {
        throw new Error("The replacement display-image artifact store is unavailable.");
      }
      assign(replacement);
      this.quarantinedStorePath ??= preserved;
      return true;
    } catch (error) {
      this.unavailableReason = `${reason} Aiden could not move ${source} to ${preserved}: ${error instanceof Error ? error.message : String(error)}`;
      return false;
    }
  }

  private async migrateMixedLegacyIndexIfNeeded(): Promise<void> {
    const legacyPath = await this.legacyData.path();
    let parsedRaw: unknown;
    try {
      parsedRaw = JSON.parse(decodeUtf8(await readRegularFile(legacyPath, MAX_STORE_BYTES)));
    } catch {
      return;
    }
    const mixed = parseMixedLegacyDisplayImageDatabase(parsedRaw);
    if (!mixed || mixed.migratedV2Records.length === 0) return;

    await this.data.load();
    if ((await this.data.loadedFromCorruptFile()) || (await this.data.loadedFromUnsafeFile())) {
      return;
    }

    const canRewriteLegacy = await this.data.update((database) => {
      const byId = new Map(
        database.records.map((record) => [record.artifact.attachment.id, record]),
      );
      const nextRecords = [...database.records];
      let changed = false;
      for (const candidate of mixed.migratedV2Records) {
        const existing = byId.get(candidate.artifact.attachment.id);
        if (existing) {
          if (
            existing.chatId !== candidate.chatId ||
            existing.dataHash !== candidate.dataHash ||
            existing.artifact.attachment.size !== candidate.artifact.attachment.size
          ) {
            return false;
          }
          continue;
        }
        nextRecords.push(candidate);
        byId.set(candidate.artifact.attachment.id, candidate);
        changed = true;
      }
      if (nextRecords.length > MAX_STAGED_ARTIFACTS) return false;
      const usage = stagedUsage(nextRecords);
      if (
        usage.bytes > MAX_DISPLAY_IMAGE_BYTES_PER_CHAT ||
        usage.pixels > MAX_DISPLAY_IMAGE_PIXELS_PER_CHAT
      ) {
        return false;
      }
      if (changed) {
        database.records = nextRecords;
        database.revision += 1;
      }
      return true;
    });

    if (!canRewriteLegacy) return;

    const cleanedLegacy: LegacyDisplayImageArtifactDatabase = {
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
    let legacyReason: string | null = null;
    if (await this.legacyData.loadedFromCorruptFile()) {
      legacyReason = "Display-image artifact staging is unreadable.";
    } else if (await this.legacyData.loadedFromUnsafeFile()) {
      legacyReason = "Display-image artifact staging has an unsupported shape.";
    }
    if (legacyReason) {
      if (
        !this.ownsLegacyDataStore ||
        !(await this.quarantineInvalidFile(
          this.legacyData,
          () => createLegacyDataStore(this.options),
          (replacement) => {
            this.legacyData = replacement;
          },
          legacyReason,
        ))
      ) {
        this.unavailableReason ??= legacyReason;
      }
    }
    let v2Reason: string | null = null;
    if (await this.data.loadedFromCorruptFile()) {
      v2Reason = "Display-image artifact staging is unreadable.";
    } else if (await this.data.loadedFromUnsafeFile()) {
      v2Reason = "Display-image artifact staging has an unsupported shape.";
    }
    if (
      v2Reason &&
      !(await this.quarantineInvalidFile(
        this.data,
        () => createV2DataStore(this.options),
        (replacement) => {
          this.data = replacement;
        },
        v2Reason,
      ))
    ) {
      this.unavailableReason ??= v2Reason;
    }
    this.initialized = true;
  }

  private requireInitialized(): void {
    if (!this.initialized) throw new Error("Display-image artifact staging is not initialized.");
  }

  availability(): { available: true } | { available: false; reason: string } {
    this.requireInitialized();
    return this.unavailableReason
      ? { available: false, reason: this.unavailableReason }
      : { available: true };
  }

  quarantinedPath(): string | null {
    this.requireInitialized();
    return this.quarantinedStorePath;
  }

  private requireAvailable(): void {
    this.requireInitialized();
    if (this.unavailableReason) throw new Error(this.unavailableReason);
  }

  async stage(input: {
    chatId: string;
    generationId: string;
    model?: string;
    artifact: ChatImageArtifactV1;
    pixels: number;
  }): Promise<"inserted" | "existing"> {
    this.requireAvailable();
    const validatedArtifact = parseChatArtifactV1(input.artifact);
    if (!validatedArtifact || validatedArtifact.kind !== "image") {
      throw new Error("Invalid display-image artifact staging payload.");
    }
    const rawBytes = Buffer.from(validatedArtifact.attachment.data, "base64");
    try {
      const dimensions = validateDisplayImageDimensions(
        rawBytes,
        validatedArtifact.attachment.mimeType,
        validatedArtifact.attachment.name,
      );
      if (dimensions.width * dimensions.height !== input.pixels) {
        throw new Error("Invalid display-image artifact staging payload.");
      }
    } catch {
      throw new Error("Invalid display-image artifact staging payload.");
    }
    const dataHash = bytesDigest(rawBytes);
    const parsed = parseV2Record({
      version: STORE_VERSION_V2,
      chatId: input.chatId,
      generationId: input.generationId,
      ...(input.model === undefined ? {} : { model: input.model }),
      artifact: artifactMetadataOf(validatedArtifact),
      dataHash,
      pixels: input.pixels,
      stagedAt: this.now(),
    });
    if (!parsed) throw new Error("Invalid display-image artifact staging payload.");
    return this.blobQueue.run(async () => {
      let needsSweep = false;
      let outcome: "inserted" | "existing";
      const receipt: DataStorePublicationReceipt = { state: "not-published" };
      try {
        await this.writeImageBlob(dataHash, rawBytes);
        const legacyRecords = (await this.legacyData.load()).records;
        const legacyExisting = legacyRecords.find(
          (record) => record.artifact.attachment.id === parsed.artifact.attachment.id,
        );
        if (legacyExisting) {
          if (
            legacyExisting.chatId === parsed.chatId &&
            legacyExisting.generationId === parsed.generationId &&
            legacyExisting.model === parsed.model &&
            legacyExisting.pixels === parsed.pixels &&
            recordDataHash(legacyExisting) === dataHash &&
            JSON.stringify(artifactMetadataOf(legacyExisting.artifact)) ===
              JSON.stringify(artifactMetadataOf(parsed.artifact))
          ) {
            needsSweep = true;
            outcome = "existing";
          } else {
            throw new Error("Display-image artifact identity was reused.");
          }
        } else {
          outcome = await this.data.update(
            (database) => {
              const id = parsed.artifact.attachment.id;
              const existing = database.records.find(
                (record) => record.artifact.attachment.id === id,
              );
              if (existing) {
                if (
                  existing.chatId === parsed.chatId &&
                  existing.generationId === parsed.generationId &&
                  existing.model === parsed.model &&
                  existing.pixels === parsed.pixels &&
                  existing.dataHash === dataHash &&
                  JSON.stringify(artifactMetadataOf(existing.artifact)) ===
                    JSON.stringify(artifactMetadataOf(parsed.artifact))
                ) {
                  return "existing" as const;
                }
                throw new Error("Display-image artifact identity was reused.");
              }
              const combined: StoredDisplayImageRecord[] = [...legacyRecords, ...database.records];
              if (combined.length >= MAX_STAGED_ARTIFACTS) {
                throw new Error("Display-image artifact staging is at capacity.");
              }
              const bytes = combined.reduce(
                (total, record) => total + record.artifact.attachment.size,
                parsed.artifact.attachment.size,
              );
              const pixels = combined.reduce(
                (total, record) => total + record.pixels,
                parsed.pixels,
              );
              if (
                bytes > MAX_DISPLAY_IMAGE_BYTES_PER_CHAT ||
                pixels > MAX_DISPLAY_IMAGE_PIXELS_PER_CHAT
              ) {
                throw new Error("Display-image artifact staging reached its process-wide limit.");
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
          this.uncertainHashes.add(dataHash);
        } else if (receipt.state === "not-published") {
          await this.sweepOrphanBlobsLocked().catch(() => undefined);
        }
        throw error;
      }
      if (needsSweep) await this.sweepOrphanBlobsLocked().catch(() => undefined);
      return outcome;
    });
  }

  async remove(chatId: string, artifactIds: readonly string[]): Promise<void> {
    this.requireAvailable();
    if (!boundedIdentity(chatId) || artifactIds.some((id) => !boundedIdentity(id))) {
      throw new Error("Invalid display-image artifact cleanup identity.");
    }
    const ids = new Set(artifactIds);
    if (ids.size === 0) return;
    await this.blobQueue.run(async () => {
      const [legacy, v2] = await Promise.all([this.legacyData.load(), this.data.load()]);
      if (
        v2.records.some(
          (record) => record.chatId === chatId && ids.has(record.artifact.attachment.id),
        )
      ) {
        await this.data.update((database) => {
          const before = database.records.length;
          database.records = database.records.filter(
            (record) => record.chatId !== chatId || !ids.has(record.artifact.attachment.id),
          );
          if (database.records.length !== before) database.revision += 1;
        });
        await this.sweepOrphanBlobsLocked().catch(() => undefined);
      }
      if (
        legacy.records.some(
          (record) => record.chatId === chatId && ids.has(record.artifact.attachment.id),
        )
      ) {
        await this.legacyData.update((database) => {
          const before = database.records.length;
          database.records = database.records.filter(
            (record) => record.chatId !== chatId || !ids.has(record.artifact.attachment.id),
          );
          if (database.records.length !== before) database.revision += 1;
        });
      }
    });
  }

  async deleteChat(chatId: string): Promise<void> {
    this.requireAvailable();
    if (!boundedIdentity(chatId)) return;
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
  }

  async pending(): Promise<readonly StagedDisplayImageArtifact[]> {
    this.requireAvailable();
    const records = await this.allRecords();
    const hydrated: StagedDisplayImageArtifact[] = [];
    for (const record of records) {
      const resolved = await this.hydrateRecord(record);
      if (resolved) hydrated.push(resolved);
    }
    return hydrated;
  }

  async pendingChatIds(): Promise<string[]> {
    this.requireAvailable();
    return [...new Set((await this.allRecords()).map((record) => record.chatId))];
  }

  async usageByChat(chatId: string): Promise<DisplayImageArtifactUsage> {
    this.requireAvailable();
    if (!boundedIdentity(chatId)) throw new Error("Invalid display-image artifact chat identity.");
    return stagedUsage((await this.allRecords()).filter((record) => record.chatId === chatId));
  }

  async hasPending(chatId: string): Promise<boolean> {
    this.requireInitialized();
    if (!boundedIdentity(chatId)) throw new Error("Invalid display-image artifact chat identity.");
    if (this.unavailableReason) return true;
    const usage = await this.usageByChat(chatId);
    return usage.count > 0;
  }

  /** Recover crash-left payloads into ChatStore before any renderer can read chats. */
  async recover(
    chats: readonly DisplayImageArtifactRecoveryChat[],
    append: (message: RecoveredDisplayImageMessage) => Promise<void>,
  ): Promise<void> {
    this.requireAvailable();
    const chatById = new Map(chats.map((chat) => [chat.id, chat]));
    const rawRecords = await this.allRecords();
    const recordsByChat = new Map<string, StoredDisplayImageRecord[]>();
    for (const record of rawRecords) {
      const group = recordsByChat.get(record.chatId) ?? [];
      group.push(record);
      recordsByChat.set(record.chatId, group);
    }
    let firstError: Error | undefined;
    for (const [chatId, rawGroup] of recordsByChat) {
      try {
        const chat = chatById.get(chatId);
        // A missing/corrupt payload is unresolved, not proof that the user
        // deleted it. Retain the only durable artifact copy for a later repair.
        if (!chat) continue;
        const persistedIds = new Set(
          chat.messages.flatMap((message) =>
            (message.attachments ?? []).map((attachment) => attachment.id),
          ),
        );
        const unpersistedRaw = rawGroup.filter(
          (record) => !persistedIds.has(record.artifact.attachment.id),
        );
        const persistedUsage = displayedAssistantImageUsage(chat.messages);
        const recoveryUsage = stagedUsage(unpersistedRaw);
        if (
          persistedUsage.bytes + recoveryUsage.bytes > MAX_DISPLAY_IMAGE_BYTES_PER_CHAT ||
          persistedUsage.count + recoveryUsage.count > MAX_DISPLAY_IMAGES_PER_CHAT ||
          persistedUsage.pixels + recoveryUsage.pixels > MAX_DISPLAY_IMAGE_PIXELS_PER_CHAT
        ) {
          throw new Error(`Recovered image artifacts would exceed chat ${chatId}'s limits.`);
        }
        const pending: StagedDisplayImageArtifact[] = [];
        for (const record of unpersistedRaw) {
          const hydrated = await this.hydrateRecord(record);
          if (!hydrated) {
            throw new Error(
              `Recovered image artifact ${record.artifact.attachment.id} for chat ${chatId} is missing or unreadable.`,
            );
          }
          pending.push(hydrated);
        }
        const byGeneration = new Map<string, StagedDisplayImageArtifact[]>();
        for (const record of pending) {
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
          for (let offset = 0; offset < generation.length; offset += MAX_ATTACHMENTS_PER_MESSAGE) {
            const chunk = generation.slice(offset, offset + MAX_ATTACHMENTS_PER_MESSAGE);
            if (chunk.length === 0) continue;
            await append({
              chatId,
              attachments: chunk.map((record) => record.artifact.attachment),
              createdAt: Math.min(...generation.map((record) => record.stagedAt)),
              ...(chunk[0]?.model ? { model: chunk[0].model } : {}),
            });
          }
        }
        await this.remove(
          chatId,
          rawGroup.map((record) => record.artifact.attachment.id),
        );
      } catch (error) {
        firstError ??= error instanceof Error ? error : new Error(String(error));
      }
    }
    if (firstError) throw firstError;
  }
}

export const displayImageArtifactStore = new DisplayImageArtifactStore();
