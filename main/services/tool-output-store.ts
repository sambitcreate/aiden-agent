import { createHash, randomUUID } from "node:crypto";
import * as fs from "node:fs/promises";
import { basename, dirname, join } from "node:path";
import { createSerialQueue } from "../shared/serial-queue.js";
import { DataStore } from "./data-store.js";
import { writeFileAtomic } from "./durable-fs.js";
import { decodeUtf8, readRegularFile } from "./regular-file-read.js";

export const MAX_STORED_TOOL_OUTPUT_CHARS = 2_000_000;
const MAX_STORED_TOOL_OUTPUT_BYTES = MAX_STORED_TOOL_OUTPUT_CHARS * 4;
const MAX_TOTAL_CHARS = 4_000_000;
const MAX_RECORDS = 64;
const RETENTION_MS = 7 * 24 * 60 * 60 * 1_000;
const HANDLE = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/u;
const HASH = /^[0-9a-f]{64}$/u;

function v2FilenameFor(filename: string): string {
  return filename.endsWith(".json")
    ? `${filename.slice(0, -".json".length)}-v2.json`
    : `${filename}-v2.json`;
}

interface LegacyStoredOutput {
  handle: string;
  chat: string;
  scope: string;
  tool: string;
  text: string;
  createdAt: number;
}

interface V2StoredOutput {
  handle: string;
  chat: string;
  scope: string;
  tool: string;
  /** Character length of the retained text stored in `<stem>-blobs/<handle>.txt`. */
  length: number;
  createdAt: number;
}

export function toolOutputScope(value: unknown): string {
  return createHash("sha256").update(JSON.stringify(value)).digest("hex");
}

/** Ciphertext-only authority evidence; conservatively invalidates on any key/token update. */
export async function toolOutputCredentialFingerprint(root: string): Promise<string[]> {
  return Promise.all(
    ["provider-keys.json", "mcp-oauth.json", "pi-provider-credentials.json"].map(
      async (filename) => {
        try {
          return createHash("sha256")
            .update(await readRegularFile(join(root, filename), 4_000_000))
            .digest("hex");
        } catch (error) {
          if ((error as NodeJS.ErrnoException).code === "ENOENT") return "absent";
          throw new Error("Tool output credential authority is unavailable.");
        }
      },
    ),
  );
}

function normalizeLegacy(value: unknown): LegacyStoredOutput[] {
  if (!Array.isArray(value) || value.length > MAX_RECORDS) return [];
  let total = 0;
  const seen = new Set<string>();
  return value.filter((entry): entry is LegacyStoredOutput => {
    if (
      !entry ||
      typeof entry !== "object" ||
      !HANDLE.test(entry.handle) ||
      !HASH.test(entry.chat) ||
      !HASH.test(entry.scope) ||
      typeof entry.tool !== "string" ||
      entry.tool.length > 160 ||
      typeof entry.text !== "string" ||
      entry.text.length > MAX_STORED_TOOL_OUTPUT_CHARS ||
      !Number.isSafeInteger(entry.createdAt) ||
      entry.createdAt < 0 ||
      seen.has(entry.handle)
    ) {
      return false;
    }
    total += entry.text.length;
    if (total > MAX_TOTAL_CHARS) return false;
    seen.add(entry.handle);
    return true;
  });
}

function normalizeV2(value: unknown): V2StoredOutput[] {
  if (!Array.isArray(value) || value.length > MAX_RECORDS) return [];
  let total = 0;
  const seen = new Set<string>();
  return value.filter((entry): entry is V2StoredOutput => {
    if (
      !entry ||
      typeof entry !== "object" ||
      !HANDLE.test(entry.handle) ||
      !HASH.test(entry.chat) ||
      !HASH.test(entry.scope) ||
      typeof entry.tool !== "string" ||
      entry.tool.length > 160 ||
      entry.text !== undefined ||
      !Number.isSafeInteger(entry.length) ||
      entry.length < 0 ||
      entry.length > MAX_STORED_TOOL_OUTPUT_CHARS ||
      !Number.isSafeInteger(entry.createdAt) ||
      entry.createdAt < 0 ||
      seen.has(entry.handle)
    ) {
      return false;
    }
    total += entry.length;
    if (total > MAX_TOTAL_CHARS) return false;
    seen.add(entry.handle);
    return true;
  });
}

/** Private bounded text snapshots. Handles carry no authority without their host scope. */
export class ToolOutputStore {
  /**
   * Legacy inline-text index kept strictly v1-compatible so older builds still
   * read pre-upgrade spills after a downgrade. New spills write exclusively to
   * the v2 blob-backed sidecar index (`<stem>-v2.json` + `<stem>-blobs/`).
   */
  private readonly legacyData: DataStore<LegacyStoredOutput[]>;
  private readonly data: DataStore<V2StoredOutput[]>;
  private readonly indexQueue = createSerialQueue();
  private readonly stagingHandles = new Set<string>();

  constructor(
    root?: () => string,
    private readonly now = Date.now,
    filename = "tool-output-spills.json",
  ) {
    this.legacyData = new DataStore(filename, [], root, {
      fileMode: 0o600,
      compact: true,
      maxBytes: 32_000_000,
      normalize: normalizeLegacy,
    });
    this.data = new DataStore(v2FilenameFor(filename), [], root, {
      fileMode: 0o600,
      compact: true,
      maxBytes: 32_000_000,
      normalize: normalizeV2,
    });
  }

  private async blobDir(): Promise<string> {
    const indexPath = await this.legacyData.path();
    const stem = basename(indexPath, ".json");
    const dir = join(dirname(indexPath), `${stem}-blobs`);
    try {
      const meta = await fs.lstat(dir);
      if (meta.isSymbolicLink() || !meta.isDirectory()) {
        throw new Error("Tool output storage directory is invalid.");
      }
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
    }
    return dir;
  }

  private async blobPath(handle: string): Promise<string> {
    if (!HANDLE.test(handle)) throw new Error("Invalid output handle.");
    return join(await this.blobDir(), `${handle}.txt`);
  }

  private async removeBlobs(handles: readonly string[]): Promise<void> {
    if (handles.length === 0) return;
    const dir = await this.blobDir();
    await Promise.all(
      handles.map((handle) =>
        HANDLE.test(handle)
          ? fs.rm(join(dir, `${handle}.txt`), { force: true }).catch(() => undefined)
          : Promise.resolve(),
      ),
    );
  }

  private async sweepOrphanBlobs(): Promise<void> {
    const dir = await this.blobDir();
    let entries: string[];
    try {
      entries = await fs.readdir(dir);
    } catch {
      return;
    }
    // Capture staging handles synchronously BEFORE awaiting data.load() so any
    // concurrent put() that existed in readdir is guaranteed to be in `staged`
    // (still staging) or `live` (already committed before exiting staging).
    const staged = new Set(this.stagingHandles);
    const live = new Set((await this.data.load()).map((row) => row.handle));
    await Promise.all(
      entries.map((name) => {
        if (!name.endsWith(".txt")) return Promise.resolve();
        const handle = name.slice(0, -4);
        if (!HANDLE.test(handle)) return Promise.resolve();
        if (live.has(handle) || staged.has(handle)) return Promise.resolve();
        return fs.rm(join(dir, name), { force: true }).catch(() => undefined);
      }),
    );
  }

  async put(
    chatId: string,
    scope: string,
    tool: string,
    text: string,
    isCurrent: () => boolean,
  ): Promise<string> {
    if (
      !HASH.test(scope) ||
      !tool ||
      tool.length > 160 ||
      text.length > MAX_STORED_TOOL_OUTPUT_CHARS
    ) {
      throw new Error("Tool output cannot be retained.");
    }
    if (!isCurrent()) throw new Error("The renderer document is no longer active.");
    const handle = randomUUID();
    const target = await this.blobPath(handle);
    this.stagingHandles.add(handle);
    let evictedHandles: string[] = [];
    try {
      // Write the payload once to its own immutable private file so later puts
      // only rewrite the small v2 metadata index instead of up to 4M chars.
      await writeFileAtomic(target, text, {
        mode: 0o600,
        mkdirMode: 0o700,
        exclusive: true,
      });
      await this.indexQueue.run(async () => {
        if (!isCurrent()) throw new Error("The renderer document is no longer active.");
        const now = this.now();
        const cutoff = now - RETENTION_MS;
        const legacyRows = await this.legacyData.load();
        const retainedLegacy = legacyRows.filter(
          (row) => row.createdAt > cutoff && row.createdAt <= now,
        );
        let legacyChanged = retainedLegacy.length !== legacyRows.length;

        await this.data.update((rows) => {
          const retainedV2: V2StoredOutput[] = [];
          const removedV2: string[] = [];
          for (const row of rows) {
            if (row.createdAt > cutoff && row.createdAt <= now) retainedV2.push(row);
            else removedV2.push(row.handle);
          }
          let totalChars =
            retainedLegacy.reduce((sum, row) => sum + row.text.length, 0) +
            retainedV2.reduce((sum, row) => sum + row.length, 0);
          while (
            retainedLegacy.length + retainedV2.length >= MAX_RECORDS ||
            totalChars + text.length > MAX_TOTAL_CHARS
          ) {
            const oldestLegacy = retainedLegacy[0];
            const oldestV2 = retainedV2[0];
            if (oldestLegacy && (!oldestV2 || oldestLegacy.createdAt <= oldestV2.createdAt)) {
              retainedLegacy.shift();
              totalChars -= oldestLegacy.text.length;
              legacyChanged = true;
            } else if (oldestV2) {
              retainedV2.shift();
              totalChars -= oldestV2.length;
              removedV2.push(oldestV2.handle);
            } else {
              break;
            }
          }
          retainedV2.push({
            handle,
            chat: toolOutputScope(chatId),
            scope,
            tool,
            length: text.length,
            createdAt: now,
          });
          rows.splice(0, rows.length, ...retainedV2);
          evictedHandles = removedV2;
        }, isCurrent);

        if (legacyChanged) {
          await this.legacyData.update((rows) => {
            const keep = new Set(retainedLegacy.map((row) => row.handle));
            rows.splice(0, rows.length, ...rows.filter((row) => keep.has(row.handle)));
          });
        }
      });
    } catch (error) {
      await fs.rm(target, { force: true }).catch(() => undefined);
      throw error;
    } finally {
      this.stagingHandles.delete(handle);
    }
    await this.removeBlobs(evictedHandles);
    return handle;
  }

  async read(
    chatId: string,
    scope: string,
    tools: ReadonlySet<string>,
    handle: string,
    offset: number,
    length: number,
  ): Promise<string> {
    if (
      !HANDLE.test(handle) ||
      !Number.isSafeInteger(offset) ||
      offset < 0 ||
      !Number.isSafeInteger(length) ||
      length < 1 ||
      length > 8_000
    )
      throw new Error("Invalid output window.");
    const hashedChat = toolOutputScope(chatId);
    const now = this.now();
    const matches = (item: {
      handle: string;
      chat: string;
      scope: string;
      tool: string;
      createdAt: number;
    }) =>
      item.handle === handle &&
      item.chat === hashedChat &&
      item.scope === scope &&
      tools.has(item.tool) &&
      item.createdAt > now - RETENTION_MS &&
      item.createdAt <= now;

    const v2Row = (await this.data.load()).find(matches);
    let text: string;
    if (v2Row) {
      try {
        text = decodeUtf8(
          await readRegularFile(await this.blobPath(handle), MAX_STORED_TOOL_OUTPUT_BYTES),
        );
      } catch {
        throw new Error("This output is unavailable or its access has changed.");
      }
      if (text.length !== v2Row.length) {
        throw new Error("This output is unavailable or its access has changed.");
      }
    } else {
      const legacyRow = (await this.legacyData.load()).find(matches);
      if (!legacyRow) throw new Error("This output is unavailable or its access has changed.");
      text = legacyRow.text;
    }
    if (offset > text.length) throw new Error("Output offset exceeds retained text.");
    const end = Math.min(text.length, offset + length);
    return `Retained output characters ${offset}–${end} of ${text.length}:\n${text.slice(offset, end)}`;
  }

  private async filterRows(
    keepRow: (row: { chat: string; createdAt: number }, cutoff: number, now: number) => boolean,
  ): Promise<void> {
    let removed: string[] = [];
    await this.indexQueue.run(async () => {
      const now = this.now();
      const cutoff = now - RETENTION_MS;
      await this.data.update((rows) => {
        const kept: V2StoredOutput[] = [];
        const dropped: string[] = [];
        for (const row of rows) {
          if (keepRow(row, cutoff, now)) kept.push(row);
          else dropped.push(row.handle);
        }
        rows.splice(0, rows.length, ...kept);
        removed = dropped;
      });
      const legacyRows = await this.legacyData.load();
      if (legacyRows.some((row) => !keepRow(row, cutoff, now))) {
        await this.legacyData.update((rows) => {
          const kept = rows.filter((row) => keepRow(row, cutoff, now));
          rows.splice(0, rows.length, ...kept);
        });
      }
    });
    await this.removeBlobs(removed);
    await this.sweepOrphanBlobs();
  }

  async deleteByChat(chatId: string): Promise<void> {
    const chat = toolOutputScope(chatId);
    await this.filterRows((row, cutoff) => row.chat !== chat && row.createdAt > cutoff);
  }

  async reconcileChats(validChatIds: ReadonlySet<string>): Promise<void> {
    const valid = new Set([...validChatIds].map((id) => toolOutputScope(id)));
    await this.filterRows((row, cutoff) => valid.has(row.chat) && row.createdAt > cutoff);
  }

  async pruneExpired(): Promise<void> {
    await this.filterRows((row, cutoff, now) => row.createdAt > cutoff && row.createdAt <= now);
  }
}

export const toolOutputStore = new ToolOutputStore();
