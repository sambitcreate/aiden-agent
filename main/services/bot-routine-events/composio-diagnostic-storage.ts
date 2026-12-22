import * as fs from "node:fs/promises";
import path from "node:path";
import { isPlainObject } from "../../shared/guards.js";
import { writeFileAtomic } from "../durable-fs.js";

const MAX_RECORD_BYTES = 32 * 1024;
const ALLOWED_KEYS = new Set(["version", "checkedAt", "status", "code", "privateProof"]);

export interface ComposioDiagnosticStorageErrors {
  unavailableDirectory: string;
  tooLarge: string;
  directoryChanged: string;
  unsafeTarget: string;
  invalidExisting: string;
}

export interface SaveComposioDiagnosticFileOptions {
  resolveDirectory(): Promise<string>;
  serialize?: (key: string, action: () => Promise<void>) => Promise<void>;
  fileName: string;
  current(): Promise<void>;
  normalizePayload(): { checkedAt: number; payload: Record<string, unknown> };
  isValidExisting(record: Record<string, unknown>): boolean;
  errors: ComposioDiagnosticStorageErrors;
}

/** Shared guarded atomic JSON persistence for private Composio diagnostic files. */
export async function saveComposioDiagnosticFile(
  options: SaveComposioDiagnosticFileOptions,
): Promise<void> {
  const persist = async (
    directory: string,
    normalized: { checkedAt: number; payload: Record<string, unknown> },
  ) => {
    const original = await fs.lstat(directory);
    if (
      !original.isDirectory() ||
      original.isSymbolicLink() ||
      (await fs.realpath(directory)) !== directory
    )
      throw new Error(options.errors.unavailableDirectory);
    const file = path.join(directory, options.fileName);
    const data = `${JSON.stringify(normalized.payload)}\n`;
    if (Buffer.byteLength(data) > MAX_RECORD_BYTES) throw new Error(options.errors.tooLarge);
    const check = async () => {
      await options.current();
      const info = await fs.lstat(directory);
      if (
        !info.isDirectory() ||
        info.isSymbolicLink() ||
        info.dev !== original.dev ||
        info.ino !== original.ino ||
        (await fs.realpath(directory)) !== directory
      )
        throw new Error(options.errors.directoryChanged);
      try {
        const target = await fs.lstat(file);
        if (
          !target.isFile() ||
          target.isSymbolicLink() ||
          target.nlink !== 1 ||
          target.size > MAX_RECORD_BYTES
        )
          throw new Error(options.errors.unsafeTarget);
      } catch (error) {
        if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
      }
      await options.current();
    };
    await check();
    try {
      const existing = JSON.parse(await fs.readFile(file, "utf8")) as unknown;
      if (
        !isPlainObject(existing) ||
        existing.version !== 1 ||
        Object.keys(existing).some((key) => !ALLOWED_KEYS.has(key)) ||
        (existing.privateProof !== undefined && !isPlainObject(existing.privateProof)) ||
        !options.isValidExisting(existing)
      )
        throw new Error(options.errors.invalidExisting);
      if ((existing.checkedAt as number) >= normalized.checkedAt) {
        await check();
        return;
      }
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
    }
    await writeFileAtomic(file, data, { mode: 0o600, beforePublish: check });
  };

  if (options.serialize) {
    const directory = await options.resolveDirectory();
    await options.serialize(directory, async () => {
      await options.current();
      await persist(directory, options.normalizePayload());
    });
    return;
  }

  await options.current();
  const normalized = options.normalizePayload();
  const directory = await options.resolveDirectory();
  await persist(directory, normalized);
}
