import { createHash, randomUUID } from "node:crypto";
import * as fs from "node:fs/promises";
import { basename, dirname, join } from "node:path";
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

interface StoredOutput {
  handle: string;
  chat: string;
  scope: string;
  tool: string;
  /** Character length of the retained text (external blob records). */
  length?: number;
  /** Legacy inline text retained for backward-compatible reads of pre-externalized files. */
  text?: string;
  createdAt: number;
}

function rowLength(row: StoredOutput): number {
  return row.text !== undefined ? row.text.length : (row.length ?? 0);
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

function normalize(value: unknown): StoredOutput[] {
  if (!Array.isArray(value) || value.length > MAX_RECORDS) return [];
  let total = 0;
  const seen = new Set<string>();
  return value.filter((entry): entry is StoredOutput => {
    if (
      !entry ||
      typeof entry !== "object" ||
      !HANDLE.test(entry.handle) ||
      !HASH.test(entry.chat) ||
      !HASH.test(entry.scope) ||
      typeof entry.tool !== "string" ||
      entry.tool.length > 160 ||
      !Number.isSafeInteger(entry.createdAt) ||
      entry.createdAt < 0 ||
      seen.has(entry.handle)
    ) {
      return false;
    }
    let chars: number;
    if (typeof entry.text === "string") {
      if (entry.text.length > MAX_STORED_TOOL_OUTPUT_CHARS) return false;
      chars = entry.text.length;
    } else if (
      entry.text === undefined &&
      Number.isSafeInteger(entry.length) &&
      entry.length >= 0 &&
      entry.length <= MAX_STORED_TOOL_OUTPUT_CHARS
    ) {
      chars = entry.length;
    } else {
      return false;
    }
    total += chars;
    if (total > MAX_TOTAL_CHARS) return false;
    seen.add(entry.handle);
    return true;
  });
}

/** Private bounded text snapshots. Handles carry no authority without their host scope. */
export class ToolOutputStore {
  private readonly data: DataStore<StoredOutput[]>;
  private readonly stagingHandles = new Set<string>();

  constructor(
    root?: () => string,
    private readonly now = Date.now,
    filename = "tool-output-spills.json",
  ) {
    this.data = new DataStore(filename, [], root, {
      fileMode: 0o600,
      compact: true,
      maxBytes: 32_000_000,
      normalize,
    });
  }

  private async blobDir(): Promise<string> {
    const indexPath = await this.data.path();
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
      // only rewrite the small metadata index instead of up to 4M chars.
      await writeFileAtomic(target, text, {
        mode: 0o600,
        mkdirMode: 0o700,
        exclusive: true,
      });
      await this.data.update((rows) => {
        const cutoff = this.now() - RETENTION_MS;
        const retained: StoredOutput[] = [];
        const removed: string[] = [];
        for (const row of rows) {
          if (row.createdAt > cutoff && row.createdAt <= this.now()) retained.push(row);
          else removed.push(row.handle);
        }
        let total = retained.reduce((sum, row) => sum + rowLength(row), 0);
        while (retained.length >= MAX_RECORDS || total + text.length > MAX_TOTAL_CHARS) {
          const evicted = retained.shift()!;
          total -= rowLength(evicted);
          removed.push(evicted.handle);
        }
        retained.push({
          handle,
          chat: toolOutputScope(chatId),
          scope,
          tool,
          length: text.length,
          createdAt: this.now(),
        });
        rows.splice(0, rows.length, ...retained);
        evictedHandles = removed;
      }, isCurrent);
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
    const row = (await this.data.load()).find(
      (item) =>
        item.handle === handle &&
        item.chat === toolOutputScope(chatId) &&
        item.scope === scope &&
        tools.has(item.tool) &&
        item.createdAt > this.now() - RETENTION_MS &&
        item.createdAt <= this.now(),
    );
    if (!row) throw new Error("This output is unavailable or its access has changed.");
    let text: string;
    if (row.text !== undefined) {
      text = row.text;
    } else {
      try {
        text = decodeUtf8(
          await readRegularFile(await this.blobPath(handle), MAX_STORED_TOOL_OUTPUT_BYTES),
        );
      } catch {
        throw new Error("This output is unavailable or its access has changed.");
      }
      if (row.length !== undefined && text.length !== row.length) {
        throw new Error("This output is unavailable or its access has changed.");
      }
    }
    if (offset > text.length) throw new Error("Output offset exceeds retained text.");
    const end = Math.min(text.length, offset + length);
    return `Retained output characters ${offset}–${end} of ${text.length}:\n${text.slice(offset, end)}`;
  }

  async deleteByChat(chatId: string): Promise<void> {
    const chat = toolOutputScope(chatId);
    let removed: string[] = [];
    await this.data.update((rows) => {
      const kept: StoredOutput[] = [];
      const dropped: string[] = [];
      for (const row of rows) {
        if (row.chat !== chat && row.createdAt > this.now() - RETENTION_MS) kept.push(row);
        else dropped.push(row.handle);
      }
      rows.splice(0, rows.length, ...kept);
      removed = dropped;
    });
    await this.removeBlobs(removed);
    await this.sweepOrphanBlobs();
  }

  async reconcileChats(validChatIds: ReadonlySet<string>): Promise<void> {
    const valid = new Set([...validChatIds].map((id) => toolOutputScope(id)));
    let removed: string[] = [];
    await this.data.update((rows) => {
      const retained: StoredOutput[] = [];
      const dropped: string[] = [];
      for (const row of rows) {
        if (valid.has(row.chat) && row.createdAt > this.now() - RETENTION_MS) retained.push(row);
        else dropped.push(row.handle);
      }
      rows.splice(0, rows.length, ...retained);
      removed = dropped;
    });
    await this.removeBlobs(removed);
    await this.sweepOrphanBlobs();
  }

  async pruneExpired(): Promise<void> {
    let removed: string[] = [];
    await this.data.update((rows) => {
      const kept: StoredOutput[] = [];
      const dropped: string[] = [];
      for (const row of rows) {
        if (row.createdAt > this.now() - RETENTION_MS && row.createdAt <= this.now())
          kept.push(row);
        else dropped.push(row.handle);
      }
      rows.splice(0, rows.length, ...kept);
      removed = dropped;
    });
    await this.removeBlobs(removed);
    await this.sweepOrphanBlobs();
  }
}

export const toolOutputStore = new ToolOutputStore();
