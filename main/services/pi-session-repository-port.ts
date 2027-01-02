import type {
  JsonlSessionMetadata,
  JsonlSessionRepo,
  JsonValue,
  MemorySessionRepo,
  Session,
} from "./pi-legacy-harness.js";
import fsPromises, { lstat, readdir, unlink } from "node:fs/promises";
import { constants as fsConstants } from "node:fs";
import path from "node:path";
import { isDeepStrictEqual } from "node:util";
import { parseOldPiV4Header, upgradeOldPiV4File } from "./pi-session-v4-upgrade.js";
import { decodeUtf8, readRegularFile } from "./regular-file-read.js";
import { mapWithConcurrency } from "../shared/concurrency.js";
import { isRecord } from "../shared/guards.js";
import type { PiPersistentSessionMetadata, PiSessionPort } from "./pi-session-port.js";

let piLegacyHarnessPromise: Promise<typeof import("./pi-legacy-harness.js")> | null = null;
function loadPiLegacyHarness(): Promise<typeof import("./pi-legacy-harness.js")> {
  piLegacyHarnessPromise ??= import("./pi-legacy-harness.js").catch((error: unknown) => {
    piLegacyHarnessPromise = null;
    throw error;
  });
  return piLegacyHarnessPromise;
}

let piSessionPortPromise: Promise<typeof import("./pi-session-port.js")> | null = null;
function loadPiSessionPort(): Promise<typeof import("./pi-session-port.js")> {
  piSessionPortPromise ??= import("./pi-session-port.js").catch((error: unknown) => {
    piSessionPortPromise = null;
    throw error;
  });
  return piSessionPortPromise;
}

export interface PiSessionRepositoryPort {
  list(): Promise<PiPersistentSessionMetadata[]>;
  open(metadata: PiPersistentSessionMetadata): Promise<PiSessionPort<PiPersistentSessionMetadata>>;
  create(options: {
    id: string;
    cwd: string;
    metadata: Record<string, unknown>;
  }): Promise<PiSessionPort<PiPersistentSessionMetadata>>;
  delete(metadata: PiPersistentSessionMetadata): Promise<void>;
}

const AIDEN_METADATA_NAMESPACE = "aiden";
const AIDEN_METADATA_KEY = "session-metadata";
const AIDEN_SESSION_METADATA_KIND = "aiden-chat-compaction-v1";
const METADATA_SCAN_BYTES = 65_536;
const REPO_LIST_CONCURRENCY = 12;

export interface InspectedPiSessionFile {
  stamp: string;
  modifiedAt: number;
  legacyV3: boolean;
  /** Set when line 1 matches the legacy v3 Aiden-owned session header. */
  legacyOwnerId?: string;
  /** Set when line 1 matches a v4 Aiden-owned (legacy-v4 or storageVersion=1) header. */
  currentHeaderOwnerId?: string;
  /** Owner hint extracted for pending migration tracking (`metadata.chatId ?? id`). */
  migrationBackupOwnerId?: string;
  /**
   * True when line 1 fits within `METADATA_SCAN_BYTES`, decodes as valid UTF-8
   * JSON, and satisfies `hasChatHistory`'s strict header ownership validation.
   */
  historyHeaderValid: boolean;
  session?: PiPersistentSessionMetadata;
}

function isJsonlV4StorageHeader(value: unknown): value is {
  v: 4;
  kind: "header";
  id: string;
  cwd: string;
  storageVersion: number;
  createdAt: number;
  parentSessionId?: string;
  legacyParentSessionPath?: string;
} {
  return (
    isRecord(value) &&
    value.kind === "header" &&
    value.v === 4 &&
    typeof value.id === "string" &&
    typeof value.cwd === "string" &&
    typeof value.storageVersion === "number" &&
    Number.isSafeInteger(value.storageVersion) &&
    value.storageVersion >= 1 &&
    typeof value.createdAt === "number" &&
    Number.isSafeInteger(value.createdAt) &&
    value.createdAt >= 0 &&
    (value.nextSeq === undefined ||
      (typeof value.nextSeq === "number" &&
        Number.isSafeInteger(value.nextSeq) &&
        value.nextSeq >= 1)) &&
    (value.parentSessionId === undefined || typeof value.parentSessionId === "string") &&
    (value.legacyParentSessionPath === undefined ||
      typeof value.legacyParentSessionPath === "string")
  );
}

function metadataFromLines(lines: readonly string[]): {
  legacyV3: boolean;
  custom?: Record<string, JsonValue>;
} {
  let header: { type?: string; version?: number } = {};
  try {
    header = JSON.parse(lines[0] ?? "{}") as typeof header;
  } catch {
    /* ignored */
  }
  if (header.type === "session" && header.version === 3) return { legacyV3: true };
  let custom: Record<string, JsonValue> | undefined;
  for (let i = 1; i < lines.length; i++) {
    const line = lines[i];
    if (!line) continue;
    let write: unknown;
    try {
      write = JSON.parse(line);
    } catch {
      continue;
    }
    const writes = Array.isArray(write) ? write : [write];
    for (const candidate of writes) {
      if (
        candidate &&
        typeof candidate === "object" &&
        candidate.kind === "value" &&
        candidate.op === "set" &&
        candidate.namespace === AIDEN_METADATA_NAMESPACE &&
        candidate.key === AIDEN_METADATA_KEY &&
        candidate.value &&
        typeof candidate.value === "object" &&
        !Array.isArray(candidate.value)
      ) {
        custom = candidate.value as Record<string, JsonValue>;
      }
    }
  }
  return { legacyV3: false, ...(custom === undefined ? {} : { custom }) };
}

export function piSessionFileStamp(info: {
  dev: number | bigint;
  ino: number | bigint;
  mode: number | bigint;
  size: number | bigint;
  mtimeMs: number;
  ctimeMs: number;
}): string {
  return `${info.dev}:${info.ino}:${info.mode}:${info.size}:${info.mtimeMs}:${info.ctimeMs}`;
}

export async function inspectPiSessionFile(
  filePath: string,
  options: {
    activeMetadata?: PiPersistentSessionMetadata;
    includeSession?: boolean;
  } = {},
): Promise<InspectedPiSessionFile> {
  const handle = await fsPromises.open(
    filePath,
    fsConstants.O_RDONLY | fsConstants.O_NOFOLLOW | fsConstants.O_NONBLOCK,
  );
  let size: number;
  let mtimeMs: number;
  let stamp: string;
  let prefix: Buffer;
  try {
    const info = await handle.stat();
    if (!info.isFile()) throw new Error("Pi journal discovery found a non-regular file.");
    size = info.size;
    mtimeMs = info.mtimeMs;
    stamp = piSessionFileStamp(info);
    if (size === 0) {
      prefix = Buffer.alloc(0);
    } else {
      const buffer = Buffer.alloc(Math.min(size, METADATA_SCAN_BYTES));
      const { bytesRead } = await handle.read(buffer, 0, buffer.length, 0);
      prefix = buffer.subarray(0, bytesRead);
    }
  } finally {
    await handle.close();
  }

  let firstNewline = prefix.indexOf(10);
  const headerWithinScanLimit = firstNewline >= 0 || size <= prefix.length;
  let firstLine = "";
  let fullText: string | undefined;
  let utf8HeaderValid = true;
  if (firstNewline >= 0) {
    try {
      firstLine = decodeUtf8(prefix.subarray(0, firstNewline));
    } catch (error) {
      if (!(error instanceof TypeError)) throw error;
      utf8HeaderValid = false;
    }
  } else if (size <= prefix.length) {
    try {
      firstLine = decodeUtf8(prefix);
    } catch (error) {
      if (!(error instanceof TypeError)) throw error;
      utf8HeaderValid = false;
    }
  } else {
    const raw = await readRegularFile(filePath);
    try {
      fullText = decodeUtf8(raw);
      firstNewline = fullText.indexOf("\n");
      firstLine = firstNewline >= 0 ? fullText.slice(0, firstNewline) : fullText;
    } catch (error) {
      if (!(error instanceof TypeError)) throw error;
      utf8HeaderValid = false;
    }
  }

  let parsedHeader: unknown;
  try {
    parsedHeader = utf8HeaderValid && firstLine ? JSON.parse(firstLine) : undefined;
  } catch {
    parsedHeader = undefined;
  }

  let legacyOwnerId: string | undefined;
  let currentHeaderOwnerId: string | undefined;
  let migrationBackupOwnerId: string | undefined;

  if (isRecord(parsedHeader)) {
    const metaRecord = isRecord(parsedHeader.metadata) ? parsedHeader.metadata : undefined;
    if (
      parsedHeader.type === "session" &&
      parsedHeader.version === 3 &&
      typeof parsedHeader.id === "string" &&
      metaRecord?.kind === AIDEN_SESSION_METADATA_KIND &&
      metaRecord.chatId === parsedHeader.id
    ) {
      legacyOwnerId = parsedHeader.id;
    }
    if (
      parsedHeader.kind === "header" &&
      (parsedHeader.version === 4 || (parsedHeader.v === 4 && parsedHeader.storageVersion === 1)) &&
      typeof parsedHeader.id === "string" &&
      (parsedHeader.v === 4 ||
        (metaRecord?.kind === AIDEN_SESSION_METADATA_KIND && metaRecord.chatId === parsedHeader.id))
    ) {
      currentHeaderOwnerId = parsedHeader.id;
    }
    const hint =
      typeof metaRecord?.chatId === "string"
        ? metaRecord.chatId
        : typeof parsedHeader.id === "string"
          ? parsedHeader.id
          : undefined;
    if (hint) migrationBackupOwnerId = hint;
  }

  const historyHeaderValid =
    utf8HeaderValid && headerWithinScanLimit && Boolean(legacyOwnerId || currentHeaderOwnerId);

  if (isRecord(parsedHeader) && parsedHeader.type === "session" && parsedHeader.version === 3) {
    return {
      stamp,
      modifiedAt: mtimeMs,
      legacyV3: true,
      historyHeaderValid,
      ...(legacyOwnerId ? { legacyOwnerId } : {}),
      ...(migrationBackupOwnerId ? { migrationBackupOwnerId } : {}),
    };
  }

  const includeSession = options.includeSession !== false;
  if (isJsonlV4StorageHeader(parsedHeader)) {
    let session: PiPersistentSessionMetadata | undefined;
    if (includeSession) {
      let custom = options.activeMetadata?.metadata;
      if (!options.activeMetadata) {
        if (fullText !== undefined) {
          custom = metadataFromLines(fullText.split("\n")).custom;
        } else {
          const lastNewline = prefix.lastIndexOf(10);
          const complete = lastNewline < 0 ? Buffer.alloc(0) : prefix.subarray(0, lastNewline + 1);
          const scanned = metadataFromLines(decodeUtf8(complete).split("\n"));
          custom = scanned.custom;
          if (!scanned.legacyV3 && custom === undefined && size > prefix.length) {
            custom = metadataFromLines(
              decodeUtf8(await readRegularFile(filePath)).split("\n"),
            ).custom;
          }
        }
      }
      session = {
        id: parsedHeader.id,
        createdAt: parsedHeader.createdAt,
        cwd: parsedHeader.cwd,
        path: filePath,
        modifiedAt: mtimeMs,
        sourceFormat: 4,
        storageVersion: parsedHeader.storageVersion,
        ...(parsedHeader.parentSessionId === undefined
          ? {}
          : { parentSessionId: parsedHeader.parentSessionId }),
        ...(parsedHeader.legacyParentSessionPath === undefined
          ? {}
          : { legacyParentSessionPath: parsedHeader.legacyParentSessionPath }),
        ...(custom === undefined ? {} : { metadata: custom }),
      };
    }
    return {
      stamp,
      modifiedAt: mtimeMs,
      legacyV3: false,
      historyHeaderValid,
      ...(currentHeaderOwnerId ? { currentHeaderOwnerId } : {}),
      ...(migrationBackupOwnerId ? { migrationBackupOwnerId } : {}),
      ...(session ? { session } : {}),
    };
  }

  const old = includeSession ? parseOldPiV4Header(firstLine) : undefined;
  return {
    stamp,
    modifiedAt: mtimeMs,
    legacyV3: false,
    historyHeaderValid,
    ...(currentHeaderOwnerId ? { currentHeaderOwnerId } : {}),
    ...(migrationBackupOwnerId ? { migrationBackupOwnerId } : {}),
    ...(old
      ? {
          session: {
            id: old.id,
            createdAt: old.createdAt,
            cwd: old.cwd,
            path: filePath,
            modifiedAt: mtimeMs,
            sourceFormat: 4,
            storageVersion: 0,
            ...(old.parentSessionId === undefined ? {} : { parentSessionId: old.parentSessionId }),
            ...(old.legacyParentSessionPath === undefined
              ? {}
              : { legacyParentSessionPath: old.legacyParentSessionPath }),
            ...(old.metadata === undefined ? {} : { metadata: old.metadata }),
          },
        }
      : {}),
  };
}

class CurrentPiSessionRepositoryPort implements PiSessionRepositoryPort {
  #repositoryPromise: Promise<{
    repository: JsonlSessionRepo;
    harness: typeof import("./pi-legacy-harness.js");
    aidenMetadata: ReturnType<
      typeof import("./pi-legacy-harness.js").value<Record<string, JsonValue>>
    >;
  }> | null = null;
  readonly #activeMetadata = new Map<string, PiPersistentSessionMetadata>();
  readonly #activeSessions = new Map<string, Session<JsonlSessionMetadata>>();
  readonly #listCache = new Map<
    string,
    { stamp: string; session: PiPersistentSessionMetadata | undefined }
  >();
  readonly #root: string;
  readonly #pendingCreates = new Set<string>();

  constructor(root: string) {
    this.#root = root;
  }

  #ensureRepository() {
    this.#repositoryPromise ??= loadPiLegacyHarness()
      .then((harness) => ({
        repository: new harness.JsonlSessionRepo({
          fileSystem: new harness.NodeExecutionEnv({ cwd: this.#root }),
          sessionsRoot: this.#root,
        }),
        harness,
        aidenMetadata: harness.value<Record<string, JsonValue>>(
          AIDEN_METADATA_NAMESPACE,
          AIDEN_METADATA_KEY,
        ),
      }))
      .catch((error: unknown) => {
        this.#repositoryPromise = null;
        throw error;
      });
    return this.#repositoryPromise;
  }

  async list(): Promise<PiPersistentSessionMetadata[]> {
    const filePaths: string[] = [];
    for (const directory of await readdir(this.#root, { withFileTypes: true })) {
      if (!directory.isDirectory()) continue;
      const directoryPath = path.join(this.#root, directory.name);
      for (const file of await readdir(directoryPath, { withFileTypes: true })) {
        if (!file.isFile() || !file.name.endsWith(".jsonl")) continue;
        filePaths.push(path.join(directoryPath, file.name));
      }
    }
    const seen = new Set(filePaths);
    for (const cachedPath of this.#listCache.keys()) {
      if (!seen.has(cachedPath)) this.#listCache.delete(cachedPath);
    }

    const entries = await mapWithConcurrency(filePaths, REPO_LIST_CONCURRENCY, async (filePath) => {
      const active = this.#activeMetadata.get(filePath);
      const cached = this.#listCache.get(filePath);
      if (cached) {
        let info: Awaited<ReturnType<typeof lstat>> | undefined;
        try {
          info = await lstat(filePath);
        } catch (error) {
          if ((error as NodeJS.ErrnoException).code === "ENOENT") {
            this.#listCache.delete(filePath);
            return undefined;
          }
          throw error;
        }
        if (info.isSymbolicLink() || !info.isFile()) {
          throw new Error("Pi journal discovery found a non-regular file.");
        }
        const stamp = piSessionFileStamp(info);
        if (cached.stamp === stamp) {
          if (active && cached.session) {
            return { ...cached.session, modifiedAt: info.mtimeMs };
          }
          return cached.session;
        }
      }

      const inspected = await inspectPiSessionFile(filePath, {
        activeMetadata: active,
        includeSession: true,
      });
      this.#listCache.set(filePath, { stamp: inspected.stamp, session: inspected.session });
      return inspected.session;
    });

    return entries
      .filter((entry): entry is PiPersistentSessionMetadata => entry !== undefined)
      .sort((a, b) => b.createdAt - a.createdAt || a.id.localeCompare(b.id));
  }

  async open(
    metadata: PiPersistentSessionMetadata,
  ): Promise<PiSessionPort<PiPersistentSessionMetadata>> {
    this.#listCache.delete(metadata.path);
    if (metadata.storageVersion === 0) await upgradeOldPiV4File(metadata.path);
    const [{ repository, harness, aidenMetadata }, { createPiSessionPort }] = await Promise.all([
      this.#ensureRepository(),
      loadPiSessionPort(),
    ]);
    const nativeMetadata = { ...metadata, storageVersion: 1 } as JsonlSessionMetadata;
    const session = await repository.open(nativeMetadata, harness.TODO_CONTEXT);
    const storedMetadata = (await session.getValue(aidenMetadata, harness.TODO_CONTEXT))?.value;
    if (!isDeepStrictEqual(storedMetadata, metadata.metadata)) {
      await session.close(harness.TODO_CONTEXT);
      throw new Error("The Pi journal changed immutable session metadata.");
    }
    const promotedMetadata = { ...metadata, storageVersion: 1 };
    this.#activeMetadata.set(metadata.path, promotedMetadata);
    this.#activeSessions.set(metadata.path, session);
    return createPiSessionPort(session, promotedMetadata);
  }

  async create(options: {
    id: string;
    cwd: string;
    metadata: Record<string, unknown>;
  }): Promise<PiSessionPort<PiPersistentSessionMetadata>> {
    const custom = JSON.parse(JSON.stringify(options.metadata)) as Record<string, JsonValue>;
    if (this.#pendingCreates.has(options.id))
      throw new Error(`Session already exists: ${options.id}`);
    this.#pendingCreates.add(options.id);
    let session: Session<JsonlSessionMetadata>;
    let createPiSessionPort: typeof import("./pi-session-port.js").createPiSessionPort;
    try {
      const [{ repository, harness, aidenMetadata }, sessionPortModule] = await Promise.all([
        this.#ensureRepository(),
        loadPiSessionPort(),
      ]);
      createPiSessionPort = sessionPortModule.createPiSessionPort;
      try {
        session = await repository.create({ ...options }, harness.TODO_CONTEXT);
      } catch (error) {
        // An earlier create may have stopped after Pi claimed the id but
        // before Aiden recorded ownership (a crash, or a failed rollback
        // delete). Reclaim only that exact empty, unowned file, then retry.
        if (!(await this.#reclaimUnownedCreate(options.id, options.cwd))) throw error;
        session = await repository.create({ ...options }, harness.TODO_CONTEXT);
      }
      try {
        await session.setValue(aidenMetadata, custom, harness.TODO_CONTEXT);
      } catch (error) {
        // create() has already published the file and claimed the session id.
        // Release both before the caller retries this chat. If the delete
        // itself fails, the next create() reclaims the orphan above.
        await session.close(harness.TODO_CONTEXT).catch(() => undefined);
        await repository.delete(session.metadata, harness.TODO_CONTEXT).catch(() => undefined);
        throw error;
      }
    } finally {
      this.#pendingCreates.delete(options.id);
    }
    const metadata: PiPersistentSessionMetadata = {
      ...session.metadata,
      cwd: session.metadata.cwd,
      path: session.metadata.path,
      modifiedAt: session.metadata.modifiedAt,
      sourceFormat: 4,
      metadata: custom,
    };
    this.#activeMetadata.set(metadata.path, metadata);
    this.#activeSessions.set(metadata.path, session);
    this.#listCache.delete(metadata.path);
    return createPiSessionPort(session, metadata);
  }

  /** Remove a header-only journal Pi created for this id that Aiden never owned. */
  async #reclaimUnownedCreate(id: string, cwd: string): Promise<boolean> {
    if ([...this.#activeSessions.values()].some((session) => session.metadata.id === id))
      return false;
    const { repository, harness } = await this.#ensureRepository();
    let reclaimed = false;
    for (const candidate of await repository.list({ cwd }, harness.TODO_CONTEXT)) {
      if (candidate.id !== id || candidate.storageVersion !== 1) continue;
      let bytes: Buffer;
      try {
        bytes = await readRegularFile(candidate.path, METADATA_SCAN_BYTES);
      } catch (error) {
        // Larger than a bare header: never an abandoned create.
        if ((error as NodeJS.ErrnoException).code === "EFBIG") continue;
        throw error;
      }
      const lines = decodeUtf8(bytes).split("\n");
      let header: Record<string, unknown> | undefined;
      try {
        header = JSON.parse(lines[0] ?? "") as Record<string, unknown>;
      } catch {
        continue;
      }
      if (
        !isDeepStrictEqual(header, {
          v: 4,
          kind: "header",
          id,
          storageVersion: 1,
          createdAt: candidate.createdAt,
          cwd: candidate.cwd,
        }) ||
        lines.slice(1).some((line) => line.trim())
      )
        continue;
      await repository.delete(candidate, harness.TODO_CONTEXT);
      reclaimed = true;
    }
    return reclaimed;
  }

  async delete(metadata: PiPersistentSessionMetadata): Promise<void> {
    const backupPath = `${metadata.path}.pi084-backup`;
    let hasOwnedBackup = false;
    try {
      const backup = decodeUtf8(await readRegularFile(backupPath));
      const header = parseOldPiV4Header(backup.split("\n", 1)[0] ?? "");
      if (header?.id !== metadata.id || !isDeepStrictEqual(header.metadata, metadata.metadata)) {
        throw new Error("The Pi 0.84.4 backup does not belong to this session.");
      }
      hasOwnedBackup = true;
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
    }
    const activeSession = this.#activeSessions.get(metadata.path);
    if (activeSession || metadata.storageVersion !== 0) {
      const { repository, harness } = await this.#ensureRepository();
      await activeSession?.close(harness.TODO_CONTEXT);
      await repository.delete(
        { ...metadata, storageVersion: 1 } as JsonlSessionMetadata,
        harness.TODO_CONTEXT,
      );
    } else {
      await unlink(metadata.path);
    }
    if (hasOwnedBackup) await unlink(backupPath);
    this.#activeMetadata.delete(metadata.path);
    this.#activeSessions.delete(metadata.path);
    this.#listCache.delete(metadata.path);
  }
}

export function createCurrentPiSessionRepository(root: string): PiSessionRepositoryPort {
  return new CurrentPiSessionRepositoryPort(root);
}

/** Isolated child-session factory; Pi repository churn stops at this module. */
export async function createInMemoryPiSession(id: string): Promise<PiSessionPort> {
  const [harness, { createPiSessionPort }] = await Promise.all([
    loadPiLegacyHarness(),
    loadPiSessionPort(),
  ]);
  return createPiSessionPort(
    await new harness.MemorySessionRepo().create({ id }, harness.TODO_CONTEXT),
  );
}

/** Narrow compatibility fixture for callers that need to wrap a native Pi session. */
export class InMemorySessionRepo {
  #repo: MemorySessionRepo | null = null;
  async create(options: { id: string }) {
    const harness = await loadPiLegacyHarness();
    this.#repo ??= new harness.MemorySessionRepo();
    return this.#repo.create(options, harness.TODO_CONTEXT);
  }
}
