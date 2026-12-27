// Generic JSON file store rooted in a caller-chosen directory.
// Machine-local app data belongs in the operating system's user-data directory,
// which is the default root. Stores whose file is the user's to hand-edit pass
// their own root (see aiden-config-dir.ts). Every store keeps a rescue copy of
// an unreadable file before replacing it unless it opts out as a pure cache.

import { constants as fsConstants } from "node:fs";
import * as fs from "fs/promises";
import * as path from "path";
import { createHash, randomUUID } from "node:crypto";
import { decodeUtf8, readRegularFile } from "./regular-file-read.js";
import { syncDirectory } from "./durable-fs.js";
import { createSerialQueue } from "../shared/serial-queue.js";

/** Match the complete destination basename plus the fixed recovery suffix. */
export function isDataStoreRecoveryFile(name: string, destination: string): boolean {
  const prefix = `.${path.basename(destination)}.`;
  return (
    name.startsWith(prefix) &&
    /^(?:absent|[a-f0-9]{64})\.[a-f0-9]{8}-[a-f0-9]{4}-4[a-f0-9]{3}-[89ab][a-f0-9]{3}-[a-f0-9]{12}\.(?:held|previous)$/u.test(
      name.slice(prefix.length),
    )
  );
}

/**
 * Fail-closed check for whether a DataStore file or any of its recovery
 * artifacts exist in `directory`. Returns `false` only on confirmed `ENOENT`
 * for the file and no matching recovery files.
 */
export async function hasPersistedDataStoreFile(
  directory: string,
  destination: string,
): Promise<boolean> {
  try {
    await fs.lstat(path.join(directory, destination));
    return true;
  } catch (error) {
    if ((error as NodeJS.ErrnoException | undefined)?.code !== "ENOENT") return true;
  }
  try {
    const entries = await fs.readdir(directory);
    return entries.some((entry) => isDataStoreRecoveryFile(entry, destination));
  } catch (error) {
    return (error as NodeJS.ErrnoException | undefined)?.code !== "ENOENT";
  }
}

export interface DataStoreOptions<T> {
  /** Validate dedicated storage before reads/writes; failures must never become defaults. */
  beforeAccess?: (ownedPublicationPaths: readonly string[]) => Promise<void>;
  /** Refuse descriptor reads larger than this byte ceiling, including files that grow mid-read. */
  maxBytes?: number;
  /** POSIX mode applied to every atomically staged replacement. */
  fileMode?: number;
  /**
   * Write single-line JSON. Use this for machine-owned journals that are
   * rewritten often; indentation is only for files people read or edit.
   * Loading accepts either form, so files written indented still load.
   */
  compact?: boolean;
  /**
   * Keep an unparseable or unreadable file aside before a write replaces it, so
   * a JSON typo, a torn write, or a permission problem costs a restart rather
   * than the data. On by default; only pure regenerable caches should pass
   * `false`, since for them a rescue copy would only litter.
   */
  preserveCorruptFile?: boolean;
  /**
   * Flush the staged file and parent directory with `fsync`. Defaults to true.
   * Turn it off only for regenerable caches or ephemeral UI state where a
   * stale-but-whole file after power loss is acceptable.
   */
  fsync?: boolean;
  /** Normalize valid JSON whose runtime shape does not match the typed store. */
  normalize?: (value: unknown) => T;
  /** Report whether valid JSON is safe to persist after normalization. */
  isSafe?: (value: unknown) => boolean;
  /**
   * Re-read the backing file at the start of every mutation. Use this for files
   * that people edit outside Aiden so a cached healthy value cannot overwrite a
   * newer hand edit.
   */
  reloadBeforeWrite?: boolean;
  /** Refuse to replace unparseable JSON even when a rescue copy could be made. */
  rejectCorruptWrite?: boolean;
  /** Refuse to replace valid JSON that the tolerant reader could not safely normalize. */
  rejectUnsafeWrite?: boolean;
  /** Maintain a `.last-good` sibling backup and restore from it when the primary file is missing or corrupt. */
  lastGoodBackup?: boolean;
  /** Current schema version; when a newer integer version is found on disk, isolate writes to `.v{N}`. */
  schemaVersion?: number;
  /** Extract an integer schema version from parsed JSON (return null for legacy/unversioned payloads). */
  getSchemaVersion?: (value: unknown) => number | null;
  /** Diagnostic hook invoked when a newer schema version isolates reads/writes to `.v{N}`. */
  onFallbackIsolated?: (info: {
    primaryPath: string;
    isolatedPath: string;
    detectedVersion: number;
    supportedVersion: number;
  }) => void;
  /** Abort a save based on a stale snapshot when the backing file changed. */
  rejectExternalChanges?: boolean;
  /** Test seam for racing a protected publication after the destination is held. */
  beforeProtectedPublish?: () => Promise<void>;
  /** Test seam for replacing the destination immediately before it is held. */
  beforeProtectedHold?: () => Promise<void>;
  /** Test seam for an old descriptor writing after the final held-byte check. */
  afterProtectedPublish?: () => Promise<void>;
  /** Test seam for holding a disk read before it becomes the active snapshot. */
  beforeLoadCommit?: () => Promise<void>;
  /** Test seam for racing an external pathname replacement after reading the elision descriptor. */
  beforeElisionRecheck?: () => Promise<void>;
  /** Test seam replacing the directory fsync that follows every publication. */
  syncDirectory?: (directory: string) => Promise<void>;
  /**
   * Synchronous authority fence immediately before an externally reloaded
   * value replaces the in-memory cache. It is never called for app writes.
   */
  beforeExternalCacheCommit?: (previous: T | null, next: T) => void;
  /** Synchronous authority fence immediately before an app write is published. */
  beforeWritePublish?: (previous: T | null, next: T) => void;
  /** Synchronous authority fence immediately after a successful app publication. */
  afterWritePublish?: (previous: T | null, next: T) => void;
}

/** Fresh per-update receipt; callers must treat an entered filesystem publication as uncertain on rejection. */
export interface DataStorePublicationReceipt {
  state: "not-published" | "uncertain" | "published";
}

export class DataStoreExternalChangeError extends Error {
  constructor() {
    super("Cannot overwrite a JSON file that changed outside the app.");
    this.name = "DataStoreExternalChangeError";
  }
}

export class DataStoreCorruptWriteError extends Error {
  constructor() {
    super("Cannot overwrite a JSON file that does not parse.");
    this.name = "DataStoreCorruptWriteError";
  }
}

export class DataStoreUnsafeWriteError extends Error {
  constructor() {
    super("Cannot overwrite a JSON file whose schema is not safe for this app version.");
    this.name = "DataStoreUnsafeWriteError";
  }
}

export class DataStore<T> {
  private cache: T | null = null;
  private filePath: string | null = null;
  private loadPromise: Promise<T> | null = null;
  private beforeAccessPromise: Promise<void> | null = null;
  private readonly serialQueue = createSerialQueue();
  /** Predecessor names created by this process remain live until next startup. */
  private readonly liveHeldFiles = new Set<string>();
  /** Only this store’s active atomic publication may temporarily give its inode two names. */
  private readonly ownedPublicationPaths: string[] = [];
  /** Exact bytes observed by the last load; null means the file was absent. */
  private diskSnapshot: Buffer | null | undefined;
  /** True when load() fell back to defaults because the file would not parse. */
  private corrupt = false;
  /** True when valid JSON was normalized for reads but must not be overwritten. */
  private unsafe = false;
  /** True after rename published a durable write whose parent directory fsync failed. */
  private pendingDirectorySync = false;
  /** True when the primary file holds a newer schema version and writes are isolated to `.v{N}`. */
  private fallbackIsolated = false;
  private externalReloadPrevious: T | null | undefined;

  constructor(
    private readonly filename: string,
    private readonly defaultValue: T,
    private readonly rootResolver?: () => string,
    private readonly options: DataStoreOptions<T> = {},
  ) {}

  private async getFilePath(): Promise<string> {
    if (!this.filePath) {
      const root = this.rootResolver
        ? this.rootResolver()
        : (await import("../platform.js")).app.getPath("userData");
      await fs.mkdir(root, { recursive: true });
      this.filePath = path.join(root, this.filename);
    }
    return this.filePath;
  }

  /** Absolute path of the backing file — for error messages and seeded docs. */
  async path(): Promise<string> {
    return this.getFilePath();
  }

  private async runCoalescedBeforeAccess(): Promise<void> {
    const beforeAccess = this.options.beforeAccess;
    if (!beforeAccess) return;
    if (!this.beforeAccessPromise) {
      const pendingRef: { current?: Promise<void> } = {};
      const pending: Promise<void> = (async () => {
        try {
          await beforeAccess(this.ownedPublicationPaths);
        } finally {
          if (this.beforeAccessPromise === pendingRef.current) {
            this.beforeAccessPromise = null;
          }
        }
      })();
      pendingRef.current = pending;
      this.beforeAccessPromise = pending;
    }
    return this.beforeAccessPromise;
  }

  /** Active write target: `.v{N}` when isolated from a future schema version, otherwise the primary path. */
  private activePath(primaryPath: string): string {
    if (this.fallbackIsolated && this.options.schemaVersion !== undefined) {
      return `${primaryPath}.v${this.options.schemaVersion}`;
    }
    return primaryPath;
  }

  private lastGoodPath(targetPath: string): string {
    return `${targetPath}.last-good`;
  }

  private detectFutureVersion(parsed: unknown): number | null {
    if (this.options.schemaVersion === undefined || !this.options.getSchemaVersion) return null;
    const detected = this.options.getSchemaVersion(parsed);
    if (
      typeof detected === "number" &&
      Number.isSafeInteger(detected) &&
      detected > this.options.schemaVersion
    ) {
      return detected;
    }
    return null;
  }

  private isFutureVersion(parsed: unknown): boolean {
    return this.detectFutureVersion(parsed) !== null;
  }

  private async tryReadLastGood(
    targetPath: string,
  ): Promise<{ bytes: Buffer; parsed: unknown } | null> {
    if (!this.options.lastGoodBackup) return null;
    try {
      const bytes = await readRegularFile(this.lastGoodPath(targetPath), this.options.maxBytes);
      const parsed = JSON.parse(decodeUtf8(bytes)) as unknown;
      if (this.isFutureVersion(parsed)) return null;
      if (this.options.isSafe && !this.options.isSafe(parsed)) return null;
      return { bytes, parsed };
    } catch {
      return null;
    }
  }

  private async writeLastGoodBackup(targetPath: string, serialized: string): Promise<void> {
    if (!this.options.lastGoodBackup) return;
    const backup = this.lastGoodPath(targetPath);
    const staged = path.join(path.dirname(backup), `.${path.basename(backup)}.${randomUUID()}.tmp`);
    try {
      const handle = await fs.open(
        staged,
        "wx",
        this.options.fileMode === undefined ? 0o666 : this.options.fileMode,
      );
      try {
        await handle.writeFile(serialized, "utf-8");
        if (this.options.fileMode !== undefined) {
          await handle.chmod(this.options.fileMode);
        }
        await handle.sync();
      } finally {
        await handle.close();
      }
      await fs.rename(staged, backup);
      await this.syncDirectory(path.dirname(backup)).catch(() => undefined);
    } finally {
      await fs.rm(staged, { force: true }).catch(() => undefined);
    }
  }

  /**
   * Re-check the primary file for a newer schema version even when `this.cache`
   * is warm, so a warm older-version process never overwrites a primary file
   * upgraded by a newer process in the meantime.
   */
  private async checkPrimaryFutureSchema(primaryPath: string): Promise<void> {
    if (this.options.schemaVersion === undefined || this.fallbackIsolated) return;
    try {
      const bytes = await readRegularFile(primaryPath, this.options.maxBytes);
      const parsed = JSON.parse(decodeUtf8(bytes)) as unknown;
      const futureVersion = this.detectFutureVersion(parsed);
      if (futureVersion !== null) {
        this.fallbackIsolated = true;
        this.diskSnapshot = undefined;
        this.options.onFallbackIsolated?.({
          primaryPath,
          isolatedPath: this.activePath(primaryPath),
          detectedVersion: futureVersion,
          supportedVersion: this.options.schemaVersion,
        });
      }
    } catch {
      // Missing or unreadable primary is handled by normal load/write guards.
    }
  }

  /** Whether writes are currently routed to a `.v{N}` fallback file because a newer version exists on disk. */
  async isFallbackIsolated(): Promise<boolean> {
    await this.load();
    return this.fallbackIsolated;
  }

  async load(): Promise<T> {
    await this.runCoalescedBeforeAccess();
    if (this.cache !== null) return this.cache;
    if (!this.loadPromise) {
      this.loadPromise = (async () => {
        let corrupt = false;
        let data: string | undefined;
        let bytes: Buffer | undefined;
        let filePath: string | undefined;
        this.fallbackIsolated = false;
        const commitLoaded = (next: T): T => {
          if (this.externalReloadPrevious !== undefined) {
            this.options.beforeExternalCacheCommit?.(this.externalReloadPrevious, next);
          }
          this.cache = next;
          return next;
        };
        const loadFromTarget = async (targetPath: string): Promise<T> => {
          try {
            await this.recoverHeldFiles(targetPath);
            bytes = await readRegularFile(targetPath, this.options.maxBytes);
            data = decodeUtf8(bytes);
            this.diskSnapshot = Buffer.from(bytes);
            const parsed = JSON.parse(data) as unknown;
            await this.options.beforeLoadCommit?.();
            const futureVersion = !this.fallbackIsolated ? this.detectFutureVersion(parsed) : null;
            if (futureVersion !== null) {
              this.fallbackIsolated = true;
              const isolatedPath = this.activePath(targetPath);
              this.options.onFallbackIsolated?.({
                primaryPath: targetPath,
                isolatedPath,
                detectedVersion: futureVersion,
                supportedVersion: this.options.schemaVersion!,
              });
              bytes = undefined;
              data = undefined;
              return loadFromTarget(isolatedPath);
            }
            this.unsafe = this.options.isSafe ? !this.options.isSafe(parsed) : false;
            const next = this.options.normalize ? this.options.normalize(parsed) : (parsed as T);
            return commitLoaded(next);
          } catch (error) {
            // A missing file is the ordinary first-run path. A file that exists
            // but will not parse is the user's data, and a later write must not
            // be allowed to quietly destroy it.
            const code = (error as NodeJS.ErrnoException).code;
            let fileExists = true;
            let canRecoverFromLastGood = false;
            if (code === "ENOENT") {
              // readFile also reports ENOENT for a dangling symlink. That is an
              // existing user-owned filesystem object, not the ordinary
              // first-run "missing file" state, and must stay write-protected.
              try {
                await fs.lstat(targetPath);
                corrupt = true;
              } catch (lstatError) {
                fileExists = (lstatError as NodeJS.ErrnoException).code !== "ENOENT";
                corrupt = fileExists;
                canRecoverFromLastGood = !fileExists;
              }
            } else {
              corrupt = true;
              // Only parse/UTF-8 corruption may recover from `.last-good`.
              // Size-limit (`EFBIG`), permission, and non-regular-file errors must
              // never roll back to a stale backup or park the primary file aside.
              canRecoverFromLastGood =
                code !== "EFBIG" && (error instanceof SyntaxError || error instanceof TypeError);
            }
            const restored = canRecoverFromLastGood ? await this.tryReadLastGood(targetPath) : null;
            if (restored !== null) {
              if (corrupt && this.options.preserveCorruptFile !== false) {
                await this.preserveCorrupt(targetPath).catch(() => undefined);
              }
              corrupt = false;
              this.diskSnapshot = Buffer.from(restored.bytes);
              this.unsafe = false;
              const next = this.options.normalize
                ? this.options.normalize(restored.parsed)
                : (restored.parsed as T);
              return commitLoaded(next);
            }
            this.diskSnapshot = corrupt ? bytes : null;
            this.unsafe = false;
            return commitLoaded(structuredClone(this.defaultValue));
          }
        };
        try {
          filePath = await this.getFilePath();
          await loadFromTarget(filePath);
        } catch {
          corrupt = true;
          this.diskSnapshot = null;
          this.unsafe = false;
          commitLoaded(structuredClone(this.defaultValue));
        }
        this.corrupt = corrupt;
        return this.cache!;
      })();
    }
    return this.loadPromise;
  }

  /** Whether the current cached value came from an unparseable on-disk file. */
  async loadedFromCorruptFile(): Promise<boolean> {
    await this.load();
    return this.corrupt;
  }

  /** Whether valid on-disk JSON was unsafe and only normalized for in-memory reads. */
  async loadedFromUnsafeFile(): Promise<boolean> {
    await this.load();
    return this.unsafe;
  }

  /** Exact bytes observed by the successful cached load, or null when absent. */
  async loadedDiskContents(): Promise<Buffer | null> {
    await this.load();
    return this.diskSnapshot ? Buffer.from(this.diskSnapshot) : null;
  }

  /**
   * Park an unparseable or unreadable file beside itself so replacing it is
   * never destructive. A hard link keeps the exact bytes without needing read
   * permission on the file; a copy covers filesystems without hard links; a
   * rename aside is the last resort. When the destination still exists and
   * none of those worked, the write fails closed instead of replacing it.
   */
  private async preserveCorrupt(destination: string): Promise<void> {
    const stamp = new Date().toISOString().replace(/[:.]/g, "-");
    // The random suffix makes the name ours alone, so cleaning up a failed
    // attempt can never remove an earlier rescue copy.
    const rescue = `${destination}.invalid-${stamp}-${randomUUID().slice(0, 8)}`;
    let info: Awaited<ReturnType<typeof fs.lstat>>;
    try {
      info = await fs.lstat(destination);
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") return;
      throw error;
    }
    // Publishing over a directory fails on its own and replaces nothing.
    if (info.isDirectory()) return;
    const attempts: Array<() => Promise<void>> = [];
    // link() may follow a symlink on some platforms; keep the link itself.
    if (!info.isSymbolicLink()) attempts.push(() => fs.link(destination, rescue));
    if (info.isFile()) {
      attempts.push(() => fs.copyFile(destination, rescue, fs.constants.COPYFILE_EXCL));
    }
    attempts.push(() => fs.rename(destination, rescue));
    for (const attempt of attempts) {
      try {
        await attempt();
        await this.syncDirectory(path.dirname(destination)).catch(() => undefined);
        return;
      } catch {
        await fs.rm(rescue, { force: true }).catch(() => undefined);
      }
    }
    throw new DataStoreCorruptWriteError();
  }

  private async syncDirectory(directory: string): Promise<void> {
    if (this.options.syncDirectory) return this.options.syncDirectory(directory);
    return syncDirectory(directory);
  }

  private async restoreHeldFile(
    held: string,
    destination: string,
    preserveConflict: boolean,
  ): Promise<void> {
    const addedOwned: string[] = [];
    try {
      const info = await fs.lstat(held);
      if (info.isSymbolicLink()) {
        await fs.symlink(await fs.readlink(held), destination);
      } else if (info.isDirectory()) {
        await fs.cp(held, destination, {
          recursive: true,
          force: false,
          errorOnExist: true,
          dereference: false,
          preserveTimestamps: true,
        });
      } else {
        for (const candidate of [destination, held]) {
          if (!this.ownedPublicationPaths.includes(candidate)) {
            this.ownedPublicationPaths.push(candidate);
            addedOwned.push(candidate);
          }
        }
        await fs.link(held, destination);
      }
      await fs.rm(held, { recursive: info.isDirectory(), force: true });
    } catch (error) {
      try {
        await fs.lstat(destination);
      } catch {
        throw error;
      }
      if (preserveConflict) {
        await fs.rename(held, `${destination}.conflict-${randomUUID()}`);
      } else {
        await fs.rm(held, { recursive: true, force: true });
      }
    } finally {
      for (const candidate of addedOwned) {
        const index = this.ownedPublicationPaths.indexOf(candidate);
        if (index !== -1) this.ownedPublicationPaths.splice(index, 1);
      }
    }
  }

  private contentHash(contents: string | Uint8Array): string {
    return createHash("sha256").update(contents).digest("hex");
  }

  private async recoverHeldFiles(destination: string): Promise<void> {
    const directory = path.dirname(destination);
    const prefix = `.${path.basename(destination)}.`;
    let names: string[];
    try {
      names = (await fs.readdir(directory)).filter((name) =>
        isDataStoreRecoveryFile(name, destination),
      );
    } catch {
      return;
    }
    for (const name of names.sort()) {
      const held = path.join(directory, name);
      if (this.liveHeldFiles.has(held)) continue;
      const predecessor = name.endsWith(".previous");
      let info;
      try {
        info = await fs.lstat(held);
      } catch {
        continue;
      }
      if (!predecessor) {
        let destinationExists = true;
        try {
          await fs.lstat(destination);
        } catch (error) {
          if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
          destinationExists = false;
        }
        if (!destinationExists) {
          // Any failure propagates into load(), keeping protected stores
          // read-only instead of seeding defaults over the parked source.
          await this.restoreHeldFile(held, destination, true);
          await this.syncDirectory(directory);
          continue;
        }
        if (!info.isFile() || info.isSymbolicLink()) {
          await this.restoreHeldFile(held, destination, true);
          await this.syncDirectory(directory);
          continue;
        }
      }
      if (!info.isFile() || info.isSymbolicLink()) continue;
      const suffix = predecessor ? ".previous" : ".held";
      const encodedHash = name.slice(prefix.length, -suffix.length).split(".", 1)[0];
      try {
        const contents = await readRegularFile(held, this.options.maxBytes);
        if (/^[a-f0-9]{64}$/u.test(encodedHash) && this.contentHash(contents) === encodedHash) {
          await fs.rm(held, { force: true });
        } else {
          await fs.rename(held, `${destination}.conflict-${randomUUID()}`);
        }
        await this.syncDirectory(directory);
      } catch {
        // Leave an unreadable recovery candidate untouched for manual review.
      }
    }
  }

  private async publishProtected(
    staged: string,
    destination: string,
    isCurrent: () => boolean,
    onPublished: () => void,
    receipt?: DataStorePublicationReceipt,
  ): Promise<void> {
    if (this.diskSnapshot === undefined) {
      throw new Error("Cannot overwrite a JSON file before loading its current contents.");
    }
    const hadPrevious = this.diskSnapshot !== null;
    const expectedHash =
      this.diskSnapshot === null ? "absent" : this.contentHash(this.diskSnapshot);
    const held = path.join(
      path.dirname(destination),
      `.${path.basename(destination)}.${expectedHash}.${randomUUID()}.held`,
    );
    this.liveHeldFiles.add(held);
    let heldMatches = false;
    let destinationPublished = false;
    let destinationHeld = false;
    if (this.diskSnapshot !== null) {
      try {
        await this.options.beforeProtectedHold?.();
        await fs.rename(destination, held);
        destinationHeld = true;
      } catch (error) {
        this.liveHeldFiles.delete(held);
        if ((error as NodeJS.ErrnoException).code === "ENOENT") {
          throw new DataStoreExternalChangeError();
        }
        throw error;
      }
    }

    try {
      if (this.diskSnapshot !== null) {
        try {
          heldMatches = (await readRegularFile(held, this.options.maxBytes)).equals(
            this.diskSnapshot,
          );
        } catch {
          throw new DataStoreExternalChangeError();
        }
        if (!heldMatches) throw new DataStoreExternalChangeError();
      }
      await this.options.beforeProtectedPublish?.();
      if (!isCurrent()) throw new Error("The renderer document is no longer active.");
      if (
        this.options.beforeProtectedPublish !== undefined &&
        this.diskSnapshot !== null &&
        !(await readRegularFile(held, this.options.maxBytes)).equals(this.diskSnapshot)
      ) {
        heldMatches = false;
        await this.restoreHeldFile(held, destination, true);
        throw new DataStoreExternalChangeError();
      }
      // The destination is absent only inside this protected publication. A
      // concurrent editor that creates it wins: hard-link publication is the
      // no-overwrite primitive that rename lacks.
      if (!isCurrent()) throw new Error("The renderer document is no longer active.");
      if (receipt) receipt.state = "uncertain";
      await fs.link(staged, destination);
      if (receipt) receipt.state = "published";
      destinationPublished = true;
      onPublished();
      await this.syncDirectory(path.dirname(destination));
      // A writer that already held the old inode can still modify it after the
      // pre-publication comparison. Publication is already committed at this
      // point, so preserve that late edit as a conflict instead of reporting a
      // rejected save while leaving the app's new document canonical.
      await this.options.afterProtectedPublish?.();
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "EEXIST") {
        throw new DataStoreExternalChangeError();
      }
      throw error;
    } finally {
      if (hadPrevious) {
        if (destinationHeld && !destinationPublished) {
          try {
            this.liveHeldFiles.delete(held);
            await this.restoreHeldFile(held, destination, true);
            await this.syncDirectory(path.dirname(destination));
          } catch {
            // Keep an unreadable held file for startup recovery rather than
            // risking deletion of the only copy of a late external edit.
          }
        } else if (heldMatches && destinationPublished) {
          const previous = `${held.slice(0, -".held".length)}.previous`;
          try {
            await fs.rename(held, previous);
            this.liveHeldFiles.delete(held);
            this.liveHeldFiles.add(previous);
            await this.syncDirectory(path.dirname(destination));
          } catch {
            // A still-named held file is also safe; next startup reconciles it.
          }
        }
        // Once publication is visible, retain every old inode under a
        // predecessor for this process lifetime. An editor may write through
        // any descriptor it opened before any later app publication; next
        // startup compares all predecessor bytes with their encoded hashes and
        // removes unchanged files or preserves edited ones as conflicts.
      }
    }
  }

  private async diskFileMatchesForElision(
    destination: string,
    expectedBytes: Buffer,
  ): Promise<boolean> {
    let handle: fs.FileHandle | undefined;
    try {
      handle = await fs.open(
        destination,
        fsConstants.O_RDONLY | fsConstants.O_NOFOLLOW | (fsConstants.O_NONBLOCK ?? 0),
      );
      const info = await handle.stat();
      if (!info.isFile()) return false;
      if (process.platform !== "win32") {
        if (info.nlink !== 1) return false;
        if (
          this.options.fileMode !== undefined &&
          (info.mode & 0o7777) !== (this.options.fileMode & 0o7777)
        ) {
          return false;
        }
      }
      if (info.size !== expectedBytes.length) return false;
      const chunks: Buffer[] = [];
      let total = 0;
      const limit = expectedBytes.length;
      while (total <= limit) {
        const chunk = Buffer.allocUnsafe(Math.min(64 * 1024, limit + 1 - total));
        const { bytesRead } = await handle.read(chunk, 0, chunk.byteLength, total);
        if (bytesRead === 0) break;
        chunks.push(chunk.subarray(0, bytesRead));
        total += bytesRead;
      }
      if (total !== limit) return false;
      if (!Buffer.concat(chunks, total).equals(expectedBytes)) return false;
      await this.options.beforeElisionRecheck?.();
      const post = await fs.lstat(destination);
      if (post.isSymbolicLink() || !post.isFile()) return false;
      if (post.dev !== info.dev || post.ino !== info.ino) return false;
      return true;
    } catch {
      return false;
    } finally {
      await handle?.close().catch(() => undefined);
    }
  }

  /**
   * Replace the file atomically: stage a sibling temp file, then rename over the
   * destination. An in-place write can leave the file truncated if the process
   * dies or the disk fills mid-write, which would destroy a config the user
   * maintains by hand rather than merely losing a regenerable cache.
   */
  private async writeNow(
    data: T,
    isCurrent: () => boolean,
    receipt?: DataStorePublicationReceipt,
  ): Promise<void> {
    if (!isCurrent()) throw new Error("The renderer document is no longer active.");
    if (this.options.isSafe && !this.options.isSafe(data)) {
      throw new DataStoreUnsafeWriteError();
    }
    const serialized = `${this.options.compact ? JSON.stringify(data) : JSON.stringify(data, null, 2)}\n`;
    const serializedBytes = Buffer.from(serialized, "utf-8");
    if (this.options.maxBytes !== undefined && serializedBytes.length > this.options.maxBytes) {
      throw new DataStoreUnsafeWriteError();
    }
    const hasPublishHooks =
      this.options.beforeWritePublish !== undefined || this.options.afterWritePublish !== undefined;
    await this.options.beforeAccess?.(this.ownedPublicationPaths);
    if (
      this.cache === null &&
      (this.options.preserveCorruptFile !== false || this.options.schemaVersion !== undefined)
    ) {
      // Assess corruptness and future-version isolation before replacing an unread file.
      await this.load();
    }
    if (this.options.rejectCorruptWrite && this.corrupt) {
      throw new DataStoreCorruptWriteError();
    }
    if (this.options.rejectUnsafeWrite && this.unsafe) {
      throw new DataStoreUnsafeWriteError();
    }
    const primaryDestination = await this.getFilePath();
    await this.checkPrimaryFutureSchema(primaryDestination);
    const destination = this.activePath(primaryDestination);
    // Skip staging, fsync, and rename when the on-disk file is already an
    // unshared regular file with the required mode and identical bytes, and no
    // external-change check, publish hook, pending directory sync, or missing
    // `.last-good` backup remains.
    if (
      !this.corrupt &&
      !this.unsafe &&
      !this.options.rejectExternalChanges &&
      !hasPublishHooks &&
      !this.pendingDirectorySync &&
      this.diskSnapshot !== null &&
      this.diskSnapshot !== undefined &&
      serializedBytes.equals(this.diskSnapshot) &&
      (await this.diskFileMatchesForElision(destination, serializedBytes)) &&
      (!this.options.lastGoodBackup ||
        (await this.diskFileMatchesForElision(this.lastGoodPath(destination), serializedBytes)))
    ) {
      if (!isCurrent()) throw new Error("The renderer document is no longer active.");
      this.cache = data;
      if (receipt) receipt.state = "published";
      return;
    }
    if (this.options.preserveCorruptFile !== false && this.corrupt) {
      await this.preserveCorrupt(destination);
    }
    const durable = this.options.fsync !== false || this.options.rejectExternalChanges === true;
    const staged = path.join(
      path.dirname(destination),
      `.${path.basename(destination)}.${randomUUID()}.tmp`,
    );
    this.ownedPublicationPaths.splice(0, this.ownedPublicationPaths.length, destination, staged);
    try {
      const stagedHandle = await fs.open(
        staged,
        "wx",
        this.options.fileMode === undefined ? 0o666 : this.options.fileMode,
      );
      try {
        await stagedHandle.writeFile(serializedBytes);
        if (this.options.fileMode !== undefined) {
          await stagedHandle.chmod(this.options.fileMode);
        }
        if (durable) await stagedHandle.sync();
      } finally {
        await stagedHandle.close();
      }
      if (!isCurrent()) throw new Error("The renderer document is no longer active.");
      // Only the publish hooks read the predecessor, so stores without hooks
      // skip a deep clone of the whole document on every write.
      const previous = !hasPublishHooks || this.cache === null ? null : structuredClone(this.cache);
      this.options.beforeWritePublish?.(previous, data);
      // Publish the in-memory view in the same synchronous turn as the durable
      // replacement, before the post-publication authority fence. Work admitted
      // immediately after that fence must never acquire a current lease while
      // still observing the predecessor from a warm cache. It runs before the
      // directory fsync: a failing fsync does not undo the rename, so a cache
      // left on the predecessor would let the next read-modify-write silently
      // revert the published file (or fail every later protected write).
      const commitPublished = () => {
        this.cache = data;
        this.diskSnapshot = serializedBytes;
        this.corrupt = false;
        this.unsafe = false;
      };
      if (this.options.rejectExternalChanges) {
        await this.publishProtected(staged, destination, isCurrent, commitPublished, receipt);
      } else {
        if (!isCurrent()) throw new Error("The renderer document is no longer active.");
        if (receipt) receipt.state = "uncertain";
        await fs.rename(staged, destination);
        if (receipt) receipt.state = "published";
        commitPublished();
        if (durable) {
          this.pendingDirectorySync = true;
          await this.syncDirectory(path.dirname(destination));
          this.pendingDirectorySync = false;
        }
      }
      if (this.options.lastGoodBackup) {
        try {
          await this.writeLastGoodBackup(destination, serialized);
        } catch (backupError) {
          // Never leave a stale `.last-good` snapshot behind after publishing a
          // newer primary; remove it so recovery cannot silently roll back.
          try {
            await fs.rm(this.lastGoodPath(destination), { force: true });
          } catch {
            throw backupError;
          }
        }
      }
      this.options.afterWritePublish?.(previous, data);
    } finally {
      await fs.rm(staged, { force: true }).catch(() => undefined);
      this.ownedPublicationPaths.length = 0;
    }
  }

  async save(data: T, isCurrent: () => boolean = () => true): Promise<void> {
    const snapshot = structuredClone(data);
    return this.serialQueue.run(async () => {
      const hadCache = this.cache !== null;
      const changed = this.options.reloadBeforeWrite ? await this.reloadNow() : false;
      if (this.options.rejectCorruptWrite && this.corrupt) {
        throw new DataStoreCorruptWriteError();
      }
      if (this.options.rejectUnsafeWrite && this.unsafe) {
        throw new DataStoreUnsafeWriteError();
      }
      if (
        this.options.rejectExternalChanges &&
        ((hadCache && changed) || (!hadCache && this.diskSnapshot !== null))
      ) {
        throw new DataStoreExternalChangeError();
      }
      await this.writeNow(snapshot, isCurrent);
    });
  }

  /** Serialize a fresh read-modify-write transaction with every other writer. */
  async update<R>(
    mutation: (draft: T) => R | Promise<R>,
    isCurrent: () => boolean = () => true,
    receipt?: DataStorePublicationReceipt,
  ): Promise<R> {
    if (receipt) receipt.state = "not-published";
    return this.serialQueue.run(async () => {
      if (!isCurrent()) throw new Error("The renderer document is no longer active.");
      if (this.options.reloadBeforeWrite) await this.reloadNow();
      if (this.options.rejectCorruptWrite && this.corrupt) {
        throw new DataStoreCorruptWriteError();
      }
      if (this.options.rejectUnsafeWrite && this.unsafe) {
        throw new DataStoreUnsafeWriteError();
      }
      const draft = structuredClone(await this.load());
      const result = await mutation(draft);
      await this.writeNow(draft, isCurrent, receipt);
      return result;
    });
  }

  /**
   * Re-read the file from disk, picking up edits made outside the app. Resolves
   * true when the parsed contents actually changed.
   *
   * `load()` deliberately never re-reads, so this is the only way a hand-edit
   * becomes visible. It runs inside the mutation queue: an unqueued reload can
   * land between the `load()` and the `writeNow()` of an in-flight `update()`,
   * and that write would then silently clobber the very edit the reload just
   * observed.
   *
   * The change signal is a content comparison rather than an mtime/size stat.
   * Two different hand-edits can share a size, and coarse mtime resolution on
   * network and older filesystems can put both inside one tick — a stat gate
   * would silently drop the second edit, which is precisely the case this
   * method exists to catch. Re-reading a small config file is not worth that.
   */
  async reload(): Promise<boolean> {
    return this.serialQueue.run(() => this.reloadNow());
  }

  private async reloadNow(): Promise<boolean> {
    // Reads do not join the mutation queue. Let an initial in-flight load finish
    // before invalidating its promise so it cannot commit stale state after this
    // reload has read newer bytes.
    if (this.loadPromise) await this.loadPromise;
    const previous = this.cache === null ? null : structuredClone(this.cache);
    const before = previous === null ? undefined : JSON.stringify(previous);
    this.cache = null;
    this.loadPromise = null;
    this.externalReloadPrevious = previous;
    try {
      const next = await this.load();
      return before !== JSON.stringify(next);
    } finally {
      this.externalReloadPrevious = undefined;
    }
  }
}

/** Returns the userData subdirectory (created if missing) — used by the chat store. */
export async function ensureUserDataDir(...segments: string[]): Promise<string> {
  const dir = path.join((await import("../platform.js")).app.getPath("userData"), ...segments);
  await fs.mkdir(dir, { recursive: true });
  return dir;
}
