// The page-file ledger (design mode v2 Phase 3c, S97): what the person's
// Duplicate page as variant wrote and what their Move page file to Trash
// took, so the canvas's own undo and redo can put the file back or take it
// away again. Memory only, per workspace, newest 16 kept; one record per
// file. It acts only on a signal it can read exactly in a committed save
// (a frame gone with its route in that save's `undoneRoutes`, or a frame
// back), only for a save newer than the record's own revision (so a save
// queued from before the action can't undo it), only inside the file's lock,
// and only while `canAct` still holds. Anything else forgets the record and
// leaves the file alone.
//
// 5c (S248, S334, S340) adds Adopt's record, which spans several files: the
// original whose bytes Adopt replaced, and every direction file it trashed.
// Its undo and redo run under every file's lock at once (`lockAll`, sorted),
// check every file before acting, and never delete anything.

import { createHash } from "node:crypto";
import path from "node:path";
import { appRouteKey, type DesignCanvas } from "../../../renderer/shared/design-canvas/schema.js";
import type { ReadResult, RewriteHandle, RewriteRefusal } from "./app-server/app-page-files.js";

/** At most this many records per workspace; the oldest goes first. */
export const PAGE_LEDGER_LIMIT = 16;

/** What a ledger action did, for the chat whose change it followed. Broadcast on `designCanvas:pageFile`. */
export type PageFileOutcome =
  | {
      chatId: string;
      file: string;
      n?: number;
      done: "trash" | "restore" | "adopt-undo" | "adopt-redo";
    }
  | {
      chatId: string;
      file: string;
      n?: number;
      failed: "trash" | "restore" | "adopt-undo" | "adopt-redo";
      reason: "changed" | "exists" | "io";
      /** An undo that stopped part-way: the direction files it had already put back, which stay. */
      left?: string[];
      /** Round 2 (S377): that undo's direction files still in the Trash, the one it stopped at first. */
      inTrash?: string[];
      /** A redo whose rollback couldn't put these back (S340). */
      unrestored?: string[];
    };

type RecordBase = {
  chatId: string;
  workspaceId: string;
  /** The workspace folder's real path when recorded; a later action needs the same. */
  workspaceRoot: string;
  appRoot: string;
  /** The frame's route, as the frame holds it (its query kept). */
  route: string;
  /** Workspace-relative, as `workspaceRelPath` gives it. */
  file: string;
  bytes: Buffer;
  mode: number;
  digest: string;
  /**
   * The canvas revision of the save that made this record's state: the
   * action's own commit, then each undo or redo the ledger followed. Only a
   * later save acts on it, so a save queued from before can't turn it back.
   */
  revision: number;
};

/** Duplicate page as variant's copy. `newFolder` is set when the copy needed its folder made, so a trash may remove it once empty. */
export type PageCopyRecord = RecordBase & {
  kind: "copy";
  frameId: string;
  state: "present" | "trashed";
  newFolder?: true;
};
/** Move page file to Trash's file, and every frame of its route it removed. */
export type PageTrashRecord = RecordBase & {
  kind: "trash";
  frameIds: string[];
  state: "trashed" | "restored";
};
/**
 * Adopt's change (S248): the original's bytes before and after, every
 * direction file it trashed with its bytes, and every app frame it removed.
 * `routeKeys` are the exact `appRouteKey`s of those frames, which a redo's
 * save must name in `redoneRoutes`.
 */
export type PageAdoptRecord = {
  kind: "adopt";
  chatId: string;
  workspaceId: string;
  workspaceRoot: string;
  appRoot: string;
  revision: number;
  n: number;
  state: "adopted" | "undone";
  original: {
    file: string;
    route: string;
    before: Buffer;
    after: Buffer;
    mode: number;
    beforeDigest: string;
    afterDigest: string;
  };
  trashed: { file: string; route: string; bytes: Buffer; mode: number; digest: string }[];
  frameIds: string[];
  routeKeys: string[];
};
export type PageLedgerRecord = PageCopyRecord | PageTrashRecord | PageAdoptRecord;
type SingleFileRecord = PageCopyRecord | PageTrashRecord;

/** Every workspace-relative file a record speaks for: one for a copy or a trash, the original and each trashed file for an adopt (S334). */
export function recordFiles(record: PageLedgerRecord): string[] {
  return record.kind === "adopt"
    ? [record.original.file, ...record.trashed.map((entry) => entry.file)]
    : [record.file];
}

export type { ReadResult };
type RewriteResult = ({ ok: true } & RewriteHandle) | RewriteRefusal;
type TargetResult =
  | { ok: true; absolute: string; createdFolder?: string }
  | { ok: false; reason: string };
type WriteResult =
  | { ok: true; absolute: string; createdFolder?: string }
  | { ok: false; reason: "exists" | "outside" | "link" | "io" };

export type PageLedgerDeps = {
  /** The handler's per-file lock, keyed on `path.resolve(workspaceRoot, file)`. */
  lock<T>(absolute: string, task: () => Promise<T>): Promise<T>;
  /** Every file's lock at once, de-duplicated and in sorted order (`lockAllWith(lock, …)`, S334). Never called from inside itself. */
  lockAll<T>(absolutes: string[], task: () => Promise<T>): Promise<T>;
  /** `rewriteConfinedFile` at the page-source cap (S333). */
  rewrite(workspaceRoot: string, file: string): Promise<RewriteResult>;
  /** `checkAbsent` (S342). */
  checkAbsent(workspaceRoot: string, file: string): Promise<"absent" | "exists" | "io">;
  /** `readRegularFileBytes` with `{ singleLink: true }` (S341). */
  readSingle(absolute: string): Promise<ReadResult>;
  /** Whether the chat may still touch files in that workspace folder: design mode, the same real path, a writable permission. */
  canAct(chatId: string, workspaceId: string, workspaceRoot: string): Promise<boolean>;
  /** `confinedTarget`, without creating. */
  target(workspaceRoot: string, file: string): Promise<TargetResult>;
  /** `readRegularFileBytes`. */
  read(absolute: string): Promise<ReadResult>;
  /** Moves a file to the Trash. */
  trash(absolute: string): Promise<void>;
  /** `writeConfinedFile` with `wx`. */
  write(
    workspaceRoot: string,
    file: string,
    bytes: Buffer,
    mode: number,
    create: boolean,
  ): Promise<WriteResult>;
  /** Removes `dir` only when it is empty. */
  removeEmptyFolder(dir: string): Promise<void>;
  notify(outcome: PageFileOutcome): void;
};

export const pageDigest = (bytes: Buffer): string =>
  createHash("sha256").update(bytes).digest("hex");

/**
 * Takes `lock` for every path, nested, over the de-duplicated paths in code
 * unit order (S334): two callers sharing files always take them in the same
 * order, and a path named twice is locked once, because `lock` isn't
 * re-entrant. `task` must never take any of these locks again.
 */
export function lockAllWith<T>(
  lock: <R>(file: string, task: () => Promise<R>) => Promise<R>,
  absolutes: readonly string[],
  task: () => Promise<T>,
): Promise<T> {
  const files = [...new Set(absolutes)].sort();
  const from = (index: number): Promise<T> =>
    index >= files.length ? task() : lock(files[index], () => from(index + 1));
  return from(0);
}

/**
 * How far an Adopt (or a ledger redo) got, for its rollback (S340): whether
 * the original was touched, its bytes before, the digest of what was written,
 * the open handle if it still is, and every direction file already trashed.
 */
export type AdoptProgress = {
  originalFile: string;
  workspaceRoot: string;
  before: Buffer;
  afterDigest: string;
  touched: boolean;
  handle: RewriteHandle | null;
  trashed: { file: string; bytes: Buffer; mode: number }[];
};

/**
 * Puts back what an Adopt changed, while its caller holds every file's lock
 * (S340). It never takes a lock, and never unlinks, renames or removes:
 * - an untouched original needs nothing;
 * - a touched original with its handle still open gets `before` through that
 *   handle, with no digest check (it may be half-written);
 * - a touched original whose handle was closed is opened again, and gets
 *   `before` only while it still holds the written bytes (`afterDigest`), so
 *   an outside edit made meanwhile is left alone;
 * - each trashed file is written back with `wx`, making its last folder again
 *   if it went.
 * Answers the workspace-relative files it couldn't put back. The caller
 * closes `progress.handle`.
 */
export async function rollbackWhileLocked(
  progress: AdoptProgress,
  io: Pick<PageLedgerDeps, "rewrite" | "write">,
): Promise<string[]> {
  const unrestored: string[] = [];
  if (progress.touched) {
    try {
      if (progress.handle) {
        if (!(await progress.handle.write(progress.before)).ok)
          unrestored.push(progress.originalFile);
      } else {
        const fresh = await io.rewrite(progress.workspaceRoot, progress.originalFile);
        if (!fresh.ok) unrestored.push(progress.originalFile);
        else {
          try {
            if (pageDigest(fresh.before) !== progress.afterDigest)
              unrestored.push(progress.originalFile);
            else {
              const written = await fresh.write(progress.before);
              if (!written.ok) {
                // Half-written by this restore: put the bytes it held back through the same handle.
                if (written.touched) await fresh.write(fresh.before).catch(() => undefined);
                unrestored.push(progress.originalFile);
              }
            }
          } finally {
            await fresh.close();
          }
        }
      }
    } catch {
      unrestored.push(progress.originalFile);
    }
  }
  for (const entry of progress.trashed) {
    const written = await io
      .write(progress.workspaceRoot, entry.file, entry.bytes, entry.mode, true)
      .catch((): WriteResult => ({ ok: false, reason: "io" }));
    if (!written.ok) unrestored.push(entry.file);
  }
  return unrestored;
}

type AdoptFailure = {
  file: string;
  reason: "changed" | "exists" | "io";
  left?: string[];
  inTrash?: string[];
  unrestored?: string[];
};

/** A rewrite refusal as an undo or redo check's reason: the file isn't what Adopt left, unless the disk itself failed. */
const rewriteReason = (reason: RewriteRefusal["reason"]): "changed" | "io" =>
  reason === "io" || reason === "unavailable" ? "io" : "changed";

export class PageFileLedger {
  private readonly records = new Map<string, PageLedgerRecord[]>();
  private readonly queues = new Map<string, Promise<void>>();

  constructor(private readonly deps: PageLedgerDeps) {}

  /** Keeps `record`, dropping every older record of the same workspace that shares any of its files (S334). */
  record(record: PageLedgerRecord): void {
    const files = new Set(recordFiles(record));
    const kept = (this.records.get(record.workspaceId) ?? []).filter(
      (entry) => !recordFiles(entry).some((file) => files.has(file)),
    );
    kept.push(record);
    this.records.set(record.workspaceId, kept.slice(-PAGE_LEDGER_LIMIT));
  }

  /** The records kept for a workspace, oldest first (tests and diagnostics). */
  list(workspaceId: string): readonly PageLedgerRecord[] {
    return this.records.get(workspaceId) ?? [];
  }

  /**
   * Reads one committed save of `chatId` against that chat's records, on the
   * workspace's own queue, in the order saves committed. `redoneRoutes` are
   * the app route keys the person's redo took off (S330); only adopt records
   * read them. Never rejects.
   */
  reconcile(
    workspaceId: string,
    chatId: string,
    doc: DesignCanvas,
    undoneRoutes: readonly string[],
    redoneRoutes: readonly string[] = [],
  ): Promise<void> {
    const before = this.queues.get(workspaceId) ?? Promise.resolve();
    const run = before
      .then(() =>
        this.apply(workspaceId, chatId, doc, new Set(undoneRoutes), new Set(redoneRoutes)),
      )
      .catch(() => undefined);
    this.queues.set(workspaceId, run);
    void run.then(() => {
      if (this.queues.get(workspaceId) === run) this.queues.delete(workspaceId);
    });
    return run;
  }

  private drop(record: PageLedgerRecord): void {
    const kept = (this.records.get(record.workspaceId) ?? []).filter((entry) => entry !== record);
    if (kept.length > 0) this.records.set(record.workspaceId, kept);
    else this.records.delete(record.workspaceId);
  }

  private replace(record: PageLedgerRecord, next: PageLedgerRecord): void {
    const list = this.records.get(record.workspaceId);
    if (!list) return;
    const index = list.indexOf(record);
    if (index >= 0) list[index] = next;
  }

  /** Whether `record` is still the one kept for its file (not replaced, dropped or pushed out). */
  private live(record: PageLedgerRecord): boolean {
    return (this.records.get(record.workspaceId) ?? []).includes(record);
  }

  private async apply(
    workspaceId: string,
    chatId: string,
    doc: DesignCanvas,
    undone: ReadonlySet<string>,
    redone: ReadonlySet<string>,
  ): Promise<void> {
    const ids = new Set(doc.frames.map((frame) => frame.id));
    const seen = new Set<PageLedgerRecord>();
    // Re-read the list after every action: a record kept meanwhile (a newer action on the same file) is read too, and one replaced is not.
    for (;;) {
      const record = (this.records.get(workspaceId) ?? []).find(
        (entry) => entry.chatId === chatId && !seen.has(entry),
      );
      if (!record) return;
      seen.add(record);
      // A save committed no later than the record's own state can't speak for it.
      if (doc.revision <= record.revision) continue;
      if (record.kind === "adopt") {
        const shown = record.frameIds.some((id) => ids.has(id));
        if (record.state === "adopted" && shown) await this.undoAdopt(record, doc.revision);
        else if (record.state === "undone" && record.frameIds.every((id) => !ids.has(id))) {
          // Only the person's redo of Adopt adopts again; frames removed any other way leave the files (S248).
          if (record.routeKeys.every((key) => redone.has(key)))
            await this.redoAdopt(record, doc.revision);
          else this.drop(record);
        }
        continue;
      }
      if (record.kind === "copy") {
        const present = ids.has(record.frameId);
        if (record.state === "present" && !present) {
          // Only the person's undo of the placement takes the copy away; their own removal keeps it.
          if (undone.has(appRouteKey(record.appRoot, record.route)))
            await this.trashCopy(record, doc.revision);
          else this.drop(record);
        } else if (record.state === "trashed" && present) {
          await this.writeBack(record, doc.revision);
        }
      } else {
        const back = record.frameIds.some((id) => ids.has(id));
        if (record.state === "trashed" && back) await this.writeBack(record, doc.revision);
        // A redo of the Trash removes the frames again but never trashes the file again (S96).
        else if (record.state === "restored" && !back) this.drop(record);
      }
    }
  }

  private absolute(record: SingleFileRecord): string {
    return path.resolve(record.workspaceRoot, record.file);
  }

  /**
   * Inside the file's lock: the gate, then (for a file that should be there)
   * the confined target, then `act`. A refused gate or target forgets the
   * record. A write confines itself, since its folder may need making again.
   * A record replaced while it waited for the lock is left to its replacement.
   */
  private async locked(
    record: SingleFileRecord,
    existing: boolean,
    act: (absolute: string) => Promise<void>,
  ): Promise<void> {
    await this.deps.lock(this.absolute(record), async () => {
      if (!this.live(record)) return;
      if (
        !(await this.deps
          .canAct(record.chatId, record.workspaceId, record.workspaceRoot)
          .catch(() => false))
      ) {
        this.drop(record);
        return;
      }
      if (!existing) {
        await act(this.absolute(record));
        return;
      }
      const target = await this.deps
        .target(record.workspaceRoot, record.file)
        .catch(() => ({ ok: false as const, reason: "io" }));
      if (!target.ok || target.absolute !== this.absolute(record)) {
        this.drop(record);
        return;
      }
      await act(target.absolute);
    });
  }

  private fail(
    record: SingleFileRecord,
    failed: "trash" | "restore",
    reason: "changed" | "exists" | "io",
  ): void {
    this.drop(record);
    this.deps.notify({ chatId: record.chatId, file: record.file, failed, reason });
  }

  private trashCopy(record: PageCopyRecord, revision: number): Promise<void> {
    return this.locked(record, true, async (absolute) => {
      const read = await this.deps
        .read(absolute)
        .catch((): ReadResult => ({ ok: false, reason: "io" }));
      if (!read.ok) {
        // Already gone: nothing to take away. Anything else unreadable is a change.
        if (read.reason === "missing") this.drop(record);
        else this.fail(record, "trash", read.reason === "io" ? "io" : "changed");
        return;
      }
      if (pageDigest(read.bytes) !== record.digest) {
        this.fail(record, "trash", "changed");
        return;
      }
      try {
        await this.deps.trash(absolute);
      } catch {
        this.fail(record, "trash", "io");
        return;
      }
      if (record.newFolder)
        await this.deps.removeEmptyFolder(path.dirname(absolute)).catch(() => undefined);
      this.replace(record, { ...record, state: "trashed", revision });
      this.deps.notify({ chatId: record.chatId, file: record.file, done: "trash" });
    });
  }

  private writeBack(record: SingleFileRecord, revision: number): Promise<void> {
    return this.locked(record, false, async () => {
      const create = record.kind === "copy" && record.newFolder === true;
      const written = await this.deps
        .write(record.workspaceRoot, record.file, record.bytes, record.mode, create)
        .catch((): WriteResult => ({ ok: false, reason: "io" }));
      if (!written.ok) {
        this.fail(record, "restore", written.reason === "exists" ? "exists" : "io");
        return;
      }
      this.replace(
        record,
        record.kind === "copy"
          ? { ...record, state: "present", revision }
          : { ...record, state: "restored", revision },
      );
      this.deps.notify({ chatId: record.chatId, file: record.file, done: "restore" });
    });
  }

  // ── Adopt (S248) ──

  /**
   * Inside every file's lock: the record still kept, then the gate, then
   * `act`, whose failure (or a throw) drops the record and is broadcast. A
   * refused gate is broadcast too, because the canvas already shows the step
   * the files didn't follow.
   */
  private async lockedAdopt(
    record: PageAdoptRecord,
    failed: "adopt-undo" | "adopt-redo",
    act: () => Promise<AdoptFailure | null>,
  ): Promise<void> {
    const absolutes = recordFiles(record).map((file) => path.resolve(record.workspaceRoot, file));
    let failure: AdoptFailure | null = null;
    try {
      await this.deps.lockAll(absolutes, async () => {
        if (!this.live(record)) return;
        if (
          !(await this.deps
            .canAct(record.chatId, record.workspaceId, record.workspaceRoot)
            .catch(() => false))
        ) {
          failure = { file: record.original.file, reason: "io" };
          return;
        }
        failure = await act();
      });
    } catch {
      failure = { file: record.original.file, reason: "io" };
    }
    if (!failure) return;
    const { file, reason, left, inTrash, unrestored } = failure as AdoptFailure;
    this.drop(record);
    this.deps.notify({
      chatId: record.chatId,
      file,
      n: record.n,
      failed,
      reason,
      ...(left && left.length > 0 ? { left } : {}),
      ...(inTrash && inTrash.length > 0 ? { inTrash } : {}),
      ...(unrestored && unrestored.length > 0 ? { unrestored } : {}),
    });
  }

  /**
   * The person's undo of Adopt: every check first (the original still holds
   * Adopt's bytes, and nothing is at any trashed path), then each trashed file
   * written back with `wx`, then the original's old bytes through the handle
   * the check read. A failure part-way stops; nothing already put back is
   * removed.
   */
  private undoAdopt(record: PageAdoptRecord, revision: number): Promise<void> {
    return this.lockedAdopt(record, "adopt-undo", async () => {
      const opened = await this.deps
        .rewrite(record.workspaceRoot, record.original.file)
        .catch((): RewriteRefusal => ({ ok: false, reason: "io" }));
      if (!opened.ok) return { file: record.original.file, reason: rewriteReason(opened.reason) };
      try {
        if (pageDigest(opened.before) !== record.original.afterDigest)
          return { file: record.original.file, reason: "changed" };
        for (const entry of record.trashed) {
          const absent = await this.deps
            .checkAbsent(record.workspaceRoot, entry.file)
            .catch(() => "io" as const);
          if (absent !== "absent") return { file: entry.file, reason: absent };
        }
        const left: string[] = [];
        for (const [index, entry] of record.trashed.entries()) {
          const written = await this.deps
            .write(record.workspaceRoot, entry.file, entry.bytes, entry.mode, true)
            .catch((): WriteResult => ({ ok: false, reason: "io" }));
          if (!written.ok) {
            const inTrash = record.trashed.slice(index).map((rest) => rest.file);
            return {
              file: entry.file,
              reason: written.reason === "exists" ? "exists" : "io",
              left,
              inTrash,
            };
          }
          left.push(entry.file);
        }
        const restored = await opened
          .write(record.original.before)
          .catch((): { ok: false; touched: boolean } => ({ ok: false, touched: true }));
        if (!restored.ok) {
          // Half-written: give it Adopt's bytes again through the same handle, so it is at least what it was.
          const back = restored.touched
            ? await opened.write(record.original.after).catch(() => ({ ok: false as const }))
            : { ok: true as const };
          return {
            file: record.original.file,
            reason: "io",
            left,
            ...(back.ok ? {} : { unrestored: [record.original.file] }),
          };
        }
      } finally {
        await opened.close();
      }
      this.replace(record, { ...record, state: "undone", revision });
      this.deps.notify({
        chatId: record.chatId,
        file: record.original.file,
        n: record.n,
        done: "adopt-undo",
      });
      return null;
    });
  }

  /**
   * The person's redo of Adopt: every direction file confined to the path the
   * record names, every check first (the original holds its old bytes again,
   * each direction file its recorded bytes, with one link), then the
   * original's new bytes, the handle closed, then each direction file to the
   * Trash. A failure part-way rolls back under the same locks (S340).
   */
  private redoAdopt(record: PageAdoptRecord, revision: number): Promise<void> {
    return this.lockedAdopt(record, "adopt-redo", async () => {
      const targets: string[] = [];
      for (const entry of record.trashed) {
        const expected = path.resolve(record.workspaceRoot, entry.file);
        const target = await this.deps
          .target(record.workspaceRoot, entry.file)
          .catch((): TargetResult => ({ ok: false, reason: "io" }));
        if (!target.ok)
          return { file: entry.file, reason: target.reason === "io" ? "io" : "changed" };
        if (target.absolute !== expected) return { file: entry.file, reason: "changed" };
        targets.push(target.absolute);
      }
      const opened = await this.deps
        .rewrite(record.workspaceRoot, record.original.file)
        .catch((): RewriteRefusal => ({ ok: false, reason: "io" }));
      if (!opened.ok) return { file: record.original.file, reason: rewriteReason(opened.reason) };
      const progress: AdoptProgress = {
        originalFile: record.original.file,
        workspaceRoot: record.workspaceRoot,
        before: record.original.before,
        afterDigest: record.original.afterDigest,
        touched: false,
        handle: opened,
        trashed: [],
      };
      try {
        if (pageDigest(opened.before) !== record.original.beforeDigest)
          return { file: record.original.file, reason: "changed" };
        for (const [index, entry] of record.trashed.entries()) {
          const read = await this.deps
            .readSingle(targets[index])
            .catch((): ReadResult => ({ ok: false, reason: "io" }));
          if (!read.ok)
            return { file: entry.file, reason: read.reason === "io" ? "io" : "changed" };
          if (pageDigest(read.bytes) !== entry.digest)
            return { file: entry.file, reason: "changed" };
        }
        const written = await opened
          .write(record.original.after)
          .catch((): { ok: false; reason: "io"; touched: boolean } => ({
            ok: false,
            reason: "io",
            touched: true,
          }));
        if (!written.ok) {
          if (!written.touched)
            return {
              file: record.original.file,
              reason: written.reason === "io" ? "io" : "changed",
            };
          progress.touched = true;
          const unrestored = await rollbackWhileLocked(progress, this.deps);
          return { file: record.original.file, reason: "io", unrestored };
        }
        progress.touched = true;
        // Closed before any Trash move: a failed move restores through a fresh handle that checks the bytes (S248).
        progress.handle = null;
        await opened.close();
        for (const [index, entry] of record.trashed.entries()) {
          try {
            await this.deps.trash(targets[index]);
          } catch {
            const unrestored = await rollbackWhileLocked(progress, this.deps);
            return { file: entry.file, reason: "io", unrestored };
          }
          progress.trashed.push({ file: entry.file, bytes: entry.bytes, mode: entry.mode });
        }
      } finally {
        await opened.close();
      }
      this.replace(record, { ...record, state: "adopted", revision });
      this.deps.notify({
        chatId: record.chatId,
        file: record.original.file,
        n: record.n,
        done: "adopt-redo",
      });
      return null;
    });
  }
}
