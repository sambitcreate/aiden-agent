// Workspace design canvas documents: `<root>/<workspaceId>.json`, one atomic
// file per workspace, shared by every chat of that workspace. Every read and
// write for a workspace runs on that workspace's promise chain, so a
// compare-and-swap save and an Aiden-side `update` never interleave.
//
// `DesignChatCanvases` is the door most callers use: it takes a chat id,
// finds the chat's workspace, and reports which workspace it used, so the
// broadcast that follows names the same one.
//
// Canvases from before v3 were one file per chat. They are not migrated: the
// first access of a store with no `.layout-v3` marker moves any existing
// entries to a sibling `<root>-v2-backup` folder (never deleting them), then
// writes the marker with a one-time notice flag. Cleanup paths (`updateIfV3`,
// `delete`, `workspaceIds`) do not trigger layout migration when `.layout-v3`
// is absent.

import * as fs from "node:fs/promises";
import path from "node:path";
import {
  deletedClaims,
  mergeSavedChatPages,
  type DeletedPage,
} from "../../../renderer/shared/design-canvas/chat-pages.js";
import {
  emptyDesignCanvas,
  isDesignChatId,
  parseDesignCanvas,
  withRemovedAppRoutes,
  withRemovedComponentCards,
  type DesignCanvas,
} from "../../../renderer/shared/design-canvas/schema.js";
import { isWorkspaceArtifactWorkspaceId } from "../../../renderer/shared/workspace-artifacts.js";
import { writeJsonAtomic } from "../durable-fs.js";
import { isRecord } from "../../shared/guards.js";

export const DESIGN_CANVAS_UPDATED_CHANNEL = "designCanvas:updated";

/**
 * Broadcast on `designCanvas:updated` after a save or an Aiden edit lands on
 * a workspace's canvas; every canvas open on that workspace fetches it again.
 * `chatId` is the chat whose action made the change. `aidenTurn` names the
 * reply whose change it was, so that chat's canvas can undo all of one reply's
 * canvas changes as one step. `step` marks a change the person made through
 * main (a Send to canvas that placed a frame): that chat's canvas makes it an
 * undo step of its own, so Cmd+Z takes it back. Another chat's canvas takes
 * the change in without making it a step.
 */
export type DesignCanvasUpdated = {
  workspaceId: string;
  chatId: string;
  revision: number;
  aidenTurn?: string;
  step?: string;
};

/** Written once the folder holds only v3 workspace canvases. */
export const DESIGN_CANVAS_LAYOUT_MARKER = ".layout-v3";
/** Write-ahead pointer written before moving pre-v3 entries so an interruption never loses the backup notice. */
export const DESIGN_CANVAS_BACKUP_PENDING = ".layout-v3.pending";

/**
 * A save's answer. `moved` means the canvas being saved belongs to a workspace
 * the chat has left: nothing was written, the edits are not to be retried, and
 * `workspaceId` names the workspace the chat is in now. `chatPages` and
 * `namedFor` (page id to chat id) come back only when the store's merge
 * changed what was sent: they are what was stored.
 */
export type DesignCanvasSaveResult =
  | {
      ok: true;
      revision: number;
      chatPages?: Record<string, string>;
      namedFor?: Record<string, string>;
    }
  | { ok: false; reason: "conflict"; doc: DesignCanvas }
  | { ok: false; reason: "moved"; workspaceId: string }
  | { ok: false; reason: "invalid"; issues: string[] };

/** A canvas holds at most 4 000 frames and 2 000 comments; anything past 16 MiB is not ours. */
const MAX_DOCUMENT_BYTES = 16 * 1024 * 1024;

/** Deleted pages with claims or a `namedFor` remembered per workspace; the oldest go first. */
const DELETED_PAGES_LIMIT = 200;

/** The chat is gone, or its workspace has no record: it has no canvas to read or write. */
export class DesignCanvasUnavailableError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "DesignCanvasUnavailableError";
  }
}

/** Same alphabet and bound as the chat store's file names. */
export function assertDesignCanvasChatId(chatId: unknown): asserts chatId is string {
  if (!isDesignChatId(chatId)) throw new Error("Invalid chat id.");
}

/** A workspace id as workspace records and their artifacts use them. */
export function assertDesignCanvasWorkspaceId(workspaceId: unknown): asserts workspaceId is string {
  if (!isWorkspaceArtifactWorkspaceId(workspaceId)) throw new Error("Invalid workspace id.");
}

export class DesignCanvasStore {
  private readonly root: () => string;
  private readonly writeJson: typeof writeJsonAtomic;
  private readonly writeMarkerJson: typeof writeJsonAtomic;
  private readonly maxDocumentBytes: number;
  private readonly chains = new Map<string, Promise<unknown>>();
  /**
   * Per workspace, the deleted pages that had claims or a `namedFor`, and
   * where each chat on one went, so an undo that brings a page back brings
   * back its claims (`mergeSavedChatPages`). Memory only: main and the
   * renderer's undo history restart together.
   */
  private readonly deletedPages = new Map<string, Map<string, DeletedPage>>();
  /**
   * Per workspace, the chats a page is made for (`namedFor`), as of the last
   * read or write of its canvas, so a title change of any other chat needs
   * no read. Memory only; unknown until the workspace's first read.
   */
  private readonly namedFor = new Map<string, ReadonlySet<string>>();
  /** The one-time backup of pre-v3 files; shared by every workspace's first call. */
  private layout: Promise<void> | null = null;
  /** Serializes one-time consumption of the pre-v3 backup notice across concurrent windows. */
  private noticeChain: Promise<unknown> = Promise.resolve();
  /** Once checked and cleared (or found absent), subsequent calls avoid disk reads. */
  private noticeChecked = false;

  constructor(options: {
    root: () => string;
    writeJson?: typeof writeJsonAtomic;
    writeMarkerJson?: typeof writeJsonAtomic;
    maxDocumentBytes?: number;
  }) {
    this.root = options.root;
    this.writeJson = options.writeJson ?? writeJsonAtomic;
    this.writeMarkerJson = options.writeMarkerJson ?? writeJsonAtomic;
    this.maxDocumentBytes = options.maxDocumentBytes ?? MAX_DOCUMENT_BYTES;
  }

  /** The workspace's canvas, or `emptyDesignCanvas()` when it has none or its file is unreadable. */
  async get(workspaceId: string): Promise<DesignCanvas> {
    assertDesignCanvasWorkspaceId(workspaceId);
    return this.serialize(workspaceId, () => this.read(workspaceId));
  }

  /**
   * Stores `doc` as `baseRevision + 1` only if `baseRevision` is still the
   * stored revision. `undone` names pages the person's undo took off, which
   * are not remembered as removed, so Aiden writing one again shows it again.
   * `beforeWrite` runs on the workspace's chain just before the file is
   * written, as for `update`; throwing there writes nothing.
   *
   * Chats' own pages are main's: the save's `chatPages` and `namedFor` are
   * merged with the stored ones (`mergeSavedChatPages`). A save never adds or
   * moves a claim, except to give back a claim on a page it brings back that
   * this store recorded when the page was deleted, while the chat is still
   * where that delete moved it, and to send a chat whose page the save removes
   * to the page the save names for it when both documents have that page.
   * The record changes only once the write lands.
   */
  async save(
    workspaceId: string,
    doc: DesignCanvas,
    baseRevision: number,
    options: {
      /** 3b (S83): app routes (`appRouteKey`) the person's undo took off, which aren't remembered as removed. */
      undoneRoutes?: readonly string[];
      /** 6a (S410, M7, n-B): component cards (`componentCardKey`) the person's undo took off, which aren't remembered as removed. */
      undoneCards?: readonly string[];
      beforeWrite?: () => Promise<void> | void;
      /**
       * 3c (S97): called on the workspace's chain with the exact document
       * written, only once it is written. A throw is ignored, so it can never
       * fail or delay the save.
       */
      onCommitted?: (doc: DesignCanvas) => void;
      /**
       * Which of these chats are live in this workspace. Asked on the chain,
       * only for the chats a page this save brings back was made for, as the
       * delete record has it; a brought-back page keeps `namedFor` only for a
       * live chat. Left out, every chat counts as live.
       */
      chatsLive?: (chatIds: string[]) => Promise<ReadonlySet<string>>;
    } = {},
  ): Promise<DesignCanvasSaveResult> {
    assertDesignCanvasWorkspaceId(workspaceId);
    if (!Number.isSafeInteger(baseRevision) || baseRevision < 0) {
      throw new Error("Invalid canvas revision.");
    }
    const parsed = parseDesignCanvas(isRecord(doc) ? { ...doc, revision: baseRevision } : doc);
    if (!parsed.ok) return { ok: false, reason: "invalid", issues: parsed.issues };
    const tooLarge = (): DesignCanvasSaveResult => ({
      ok: false,
      reason: "invalid",
      issues: ["The canvas is too large to save."],
    });
    if (this.tooLarge(parsed.doc)) return tooLarge();
    return this.serialize(workspaceId, async () => {
      const current = await this.read(workspaceId);
      if (current.revision !== baseRevision) return { ok: false, reason: "conflict", doc: current };
      const revision = baseRevision + 1;
      const deleted = this.deletedOf(workspaceId);
      const isLive = await this.livenessFor(current, parsed.doc, deleted, options.chatsLive);
      const merged = mergeSavedChatPages(current, parsed.doc, deleted, isLive);
      // A save comes from the person's canvas: an app route or component card they took off is remembered,
      // unless it was their undo that took it off.
      const withRoutes = withRemovedAppRoutes(
        current,
        { ...merged.doc, revision },
        true,
        new Set(options.undoneRoutes ?? []),
      );
      const doc = withRemovedComponentCards(
        current,
        withRoutes,
        true,
        new Set(options.undoneCards ?? []),
      );
      // The routes remembered as taken off count too: what is written must read back.
      if (this.tooLarge(doc)) return tooLarge();
      await options.beforeWrite?.();
      await this.write(workspaceId, doc);
      try {
        options.onCommitted?.(structuredClone(doc));
      } catch {
        // A listener never fails the save.
      }
      this.forgetRestored(workspaceId, merged.restored);
      this.remember(workspaceId, removedPageIds(current, doc), merged.deletedNow);
      if (!merged.changed) return { ok: true, revision };
      const namedFor = Object.fromEntries(
        doc.pages.flatMap((page) =>
          page.namedFor !== undefined ? [[page.id, page.namedFor]] : [],
        ),
      );
      return { ok: true, revision, chatPages: { ...doc.chatPages }, namedFor };
    });
  }

  /**
   * Applies `mutate` to the latest canvas and stores the result at the next
   * revision. `beforeWrite` runs on the workspace's chain just before the file is
   * written, so a check that may change while the update waits (design mode
   * still on, say) is made as late as possible; throwing there writes nothing.
   * `byPerson` (3c, S96) marks the person's own change made through main, so
   * an app route it takes off is remembered as removed, as a save's is.
   */
  async update(
    workspaceId: string,
    mutate: (doc: DesignCanvas) => DesignCanvas,
    options: { beforeWrite?: () => Promise<void> | void; byPerson?: boolean } = {},
  ): Promise<DesignCanvas> {
    assertDesignCanvasWorkspaceId(workspaceId);
    return this.serialize(workspaceId, () => this.runUpdate(workspaceId, mutate, options));
  }

  /**
   * Like `update`, but no-ops cleanly (returning `null` without migrating or
   * touching pre-v3 files) when `.layout-v3` is absent. Used by chat cleanup
   * so deleting or moving a chat never triggers pre-v3 backup migration.
   */
  async updateIfV3(
    workspaceId: string,
    mutate: (doc: DesignCanvas) => DesignCanvas,
    options: { beforeWrite?: () => Promise<void> | void; byPerson?: boolean } = {},
  ): Promise<DesignCanvas | null> {
    assertDesignCanvasWorkspaceId(workspaceId);
    return this.serialize(
      workspaceId,
      async () => {
        if (!(await this.hasV3Layout())) return null;
        return this.runUpdate(workspaceId, mutate, options);
      },
      false,
    );
  }

  private async runUpdate(
    workspaceId: string,
    mutate: (doc: DesignCanvas) => DesignCanvas,
    options: { beforeWrite?: () => Promise<void> | void; byPerson?: boolean } = {},
  ): Promise<DesignCanvas> {
    const current = await this.read(workspaceId);
    const next = mutate(structuredClone(current));
    const revision = current.revision + 1;
    const parsed = parseDesignCanvas(isRecord(next) ? { ...next, revision } : next);
    if (!parsed.ok) throw new Error(`The canvas update is invalid: ${parsed.issues.join(" ")}`);
    // An update comes from Aiden or the app itself: a route or component card shown again is forgotten, but no removal is
    // noted, unless the person made it through main (a Trash of a page file).
    const withRoutes = withRemovedAppRoutes(current, parsed.doc, options.byPerson === true);
    const doc = withRemovedComponentCards(current, withRoutes, options.byPerson === true);
    if (this.tooLarge(doc)) throw new Error("The canvas is too large to save.");
    await options.beforeWrite?.();
    await this.write(workspaceId, doc);
    this.remember(workspaceId, removedPageIds(current, doc), deletedClaims(current, doc));
    return doc;
  }

  /**
   * The workspaces that have a canvas file. Only startup recovery asks, for a
   * chat delete whose workspace is no longer known. Returns empty when the
   * store is still on a pre-v3 layout so recovery never triggers migration or
   * mistakes pre-v3 per-chat files for workspaces.
   */
  async workspaceIds(): Promise<string[]> {
    if (this.layout) await this.layout.catch(() => undefined);
    if (!(await this.hasV3Layout())) return [];
    const names = await fs.readdir(this.root()).catch((error: unknown) => {
      if (isMissing(error)) return [] as string[];
      throw error;
    });
    return names
      .filter((name) => name.endsWith(".json"))
      .map((name) => name.slice(0, -".json".length))
      .filter((workspaceId) => isWorkspaceArtifactWorkspaceId(workspaceId))
      .sort();
  }

  /**
   * The chats some page of the workspace's canvas is made for, as of this
   * store's last read or write of it; undefined until the first.
   */
  namedChats(workspaceId: string): ReadonlySet<string> | undefined {
    return this.namedFor.get(workspaceId);
  }

  /**
   * Ensures the v3 layout and returns the sibling backup folder path once when
   * pre-v3 canvas files were moved aside, clearing the pending notice flag so
   * subsequent calls return `null`. If `canDeliver` returns `false`, the notice
   * remains pending on disk for the next valid caller.
   */
  async consumeV2BackupNotice(
    canDeliver?: () => Promise<boolean> | boolean,
  ): Promise<string | null> {
    await this.ensureLayout();
    if (this.noticeChecked) return null;
    const run = this.noticeChain.then(async (): Promise<string | null> => {
      if (this.noticeChecked) return null;
      const marker = path.join(this.root(), DESIGN_CANVAS_LAYOUT_MARKER);
      let raw: string;
      try {
        raw = await fs.readFile(marker, "utf8");
      } catch (error) {
        if (isMissing(error)) return null;
        throw error;
      }
      const trimmed = raw.trim();
      if (!trimmed.startsWith("{")) {
        this.noticeChecked = true;
        return null;
      }
      let parsed: unknown;
      try {
        parsed = JSON.parse(trimmed);
      } catch {
        this.noticeChecked = true;
        return null;
      }
      if (
        !isRecord(parsed) ||
        parsed.noticePending !== true ||
        typeof parsed.backupDir !== "string" ||
        parsed.backupDir.length === 0
      ) {
        this.noticeChecked = true;
        return null;
      }
      if (canDeliver && !(await canDeliver())) return null;
      const backupDir = parsed.backupDir;
      await this.writeMarkerJson(
        marker,
        { backupDir, noticePending: false },
        { mode: 0o600, mkdirMode: 0o700 },
      );
      // Re-check validity after the awaited write: if the caller became invalid while
      // the marker write was in flight, restore `noticePending: true` so the notice is never lost.
      if (canDeliver && !(await canDeliver())) {
        await this.writeMarkerJson(
          marker,
          { backupDir, noticePending: true },
          { mode: 0o600, mkdirMode: 0o700 },
        );
        return null;
      }
      this.noticeChecked = true;
      return backupDir;
    });
    this.noticeChain = run.catch(() => undefined);
    return run;
  }

  /** Removes the workspace's canvas file and any copies set aside as corrupt. Missing (or pre-v3) is fine. */
  async delete(workspaceId: string): Promise<void> {
    assertDesignCanvasWorkspaceId(workspaceId);
    return this.serialize(
      workspaceId,
      async () => {
        if (!(await this.hasV3Layout())) return;
        this.namedFor.delete(workspaceId);
        await fs.rm(this.file(workspaceId), { force: true });
        const prefix = `${workspaceId}.json.corrupt-`;
        const names = await fs.readdir(this.root()).catch((error: unknown) => {
          if (isMissing(error)) return [] as string[];
          throw error;
        });
        for (const name of names) {
          if (name.startsWith(prefix)) await fs.rm(path.join(this.root(), name), { force: true });
        }
        // Only once the files are gone: a delete that fails leaves the canvas, so undo still needs the record.
        this.deletedPages.delete(workspaceId);
      },
      false,
    );
  }

  /**
   * Liveness for the chats whose page `saved` brings back with the
   * `namedFor` the delete record holds: usually none, so nothing is asked.
   */
  private async livenessFor(
    current: DesignCanvas,
    saved: DesignCanvas,
    deleted: ReadonlyMap<string, DeletedPage>,
    chatsLive: ((chatIds: string[]) => Promise<ReadonlySet<string>>) | undefined,
  ): Promise<((chatId: string) => boolean) | undefined> {
    if (!chatsLive) return undefined;
    const stored = new Set(current.pages.map((page) => page.id));
    const asked = new Set<string>();
    for (const page of saved.pages) {
      if (stored.has(page.id) || page.namedFor === undefined) continue;
      if (deleted.get(page.id)?.namedFor === page.namedFor) asked.add(page.namedFor);
    }
    if (asked.size === 0) return undefined;
    const live = await chatsLive([...asked]);
    return (chatId) => !asked.has(chatId) || live.has(chatId);
  }

  private deletedOf(workspaceId: string): ReadonlyMap<string, DeletedPage> {
    return this.deletedPages.get(workspaceId) ?? new Map();
  }

  /**
   * Records pages a write deleted. Every page it removed forgets what an older
   * delete of that id recorded, even when this delete had nothing to record.
   */
  private remember(
    workspaceId: string,
    removed: readonly string[],
    deleted: ReadonlyMap<string, DeletedPage>,
  ): void {
    let record = this.deletedPages.get(workspaceId);
    if (record) for (const pageId of removed) record.delete(pageId);
    if (deleted.size === 0) {
      if (record?.size === 0) this.deletedPages.delete(workspaceId);
      return;
    }
    if (!record) this.deletedPages.set(workspaceId, (record = new Map()));
    for (const [pageId, entry] of deleted) {
      record.delete(pageId);
      record.set(pageId, entry);
    }
    for (const pageId of record.keys()) {
      if (record.size <= DELETED_PAGES_LIMIT) break;
      record.delete(pageId);
    }
  }

  /** Takes what a save gave back out of the record, so a later undo acts on the newest delete only. */
  private forgetRestored(workspaceId: string, restored: ReadonlyMap<string, DeletedPage>): void {
    const record = this.deletedPages.get(workspaceId);
    if (!record) return;
    for (const [pageId, given] of restored) {
      const entry = record.get(pageId);
      if (!entry) continue;
      for (const chatId of given.claims.keys()) entry.claims.delete(chatId);
      if (given.namedFor !== undefined && entry.namedFor === given.namedFor) delete entry.namedFor;
      if (entry.claims.size === 0 && entry.namedFor === undefined) record.delete(pageId);
    }
    if (record.size === 0) this.deletedPages.delete(workspaceId);
  }

  private file(workspaceId: string): string {
    return path.join(this.root(), `${workspaceId}.json`);
  }

  private async read(workspaceId: string): Promise<DesignCanvas> {
    const doc = await this.readFile(workspaceId);
    this.noteNamed(workspaceId, doc);
    return doc;
  }

  private async readFile(workspaceId: string): Promise<DesignCanvas> {
    let text: string;
    try {
      const file = this.file(workspaceId);
      const stat = await fs.stat(file);
      if (!stat.isFile()) return emptyDesignCanvas();
      if (stat.size > this.maxDocumentBytes) return this.setAside(workspaceId);
      text = await fs.readFile(file, "utf8");
    } catch (error) {
      if (isMissing(error)) return emptyDesignCanvas();
      throw error;
    }
    let value: unknown;
    try {
      value = JSON.parse(text);
    } catch {
      return this.setAside(workspaceId);
    }
    const parsed = parseDesignCanvas(value);
    return parsed.ok ? parsed.doc : this.setAside(workspaceId);
  }

  /**
   * Moves an unreadable canvas to `<workspaceId>.json.corrupt-<ms>` so the next
   * save starts a fresh canvas without destroying what was there. Runs on the
   * workspace's chain, so the file it moves is the one it just read.
   */
  private async setAside(workspaceId: string): Promise<DesignCanvas> {
    const file = this.file(workspaceId);
    await fs.rename(file, `${file}.corrupt-${Date.now()}`).catch((error: unknown) => {
      if (!isMissing(error)) throw error;
    });
    return emptyDesignCanvas();
  }

  /** A document the read cap would turn back into an empty canvas is never written. */
  private tooLarge(doc: DesignCanvas): boolean {
    return Buffer.byteLength(JSON.stringify(doc), "utf8") > this.maxDocumentBytes;
  }

  private async write(workspaceId: string, doc: DesignCanvas): Promise<void> {
    await this.writeJson(this.file(workspaceId), doc, { mode: 0o600, mkdirMode: 0o700 });
    this.noteNamed(workspaceId, doc);
  }

  private noteNamed(workspaceId: string, doc: DesignCanvas): void {
    this.namedFor.set(
      workspaceId,
      new Set(doc.pages.flatMap((page) => (page.namedFor !== undefined ? [page.namedFor] : []))),
    );
  }

  private async hasV3Layout(): Promise<boolean> {
    const marker = path.join(this.root(), DESIGN_CANVAS_LAYOUT_MARKER);
    try {
      await fs.stat(marker);
      return true;
    } catch (error) {
      if (isMissing(error)) return false;
      throw error;
    }
  }

  /**
   * Moves anything written before v3 (per-chat canvases and their corrupt
   * copies) to a sibling `<root>-v2-backup` folder the first time this store
   * is used, unless the marker says it already holds only v3 canvases. One
   * promise for the store, so first calls on different workspaces share one
   * migration; a failed move is tried again by the next call.
   */
  private ensureLayout(): Promise<void> {
    this.layout ??= this.backupOldLayout().catch((error: unknown) => {
      this.layout = null;
      throw error;
    });
    return this.layout;
  }

  private async backupOldLayout(): Promise<void> {
    const root = this.root();
    const marker = path.join(root, DESIGN_CANVAS_LAYOUT_MARKER);
    const pending = path.join(root, DESIGN_CANVAS_BACKUP_PENDING);
    try {
      await fs.stat(marker);
      await fs.rm(pending, { force: true }).catch(() => undefined);
      return;
    } catch (error) {
      if (!isMissing(error)) throw error;
    }
    const resumedBackupDir = await readPendingBackupDir(pending);
    const names = await fs.readdir(root).catch((error: unknown) => {
      if (isMissing(error)) return [] as string[];
      throw error;
    });
    const legacy = names.filter(
      (name) => name !== DESIGN_CANVAS_LAYOUT_MARKER && name !== DESIGN_CANVAS_BACKUP_PENDING,
    );
    if (resumedBackupDir !== null || legacy.length > 0) {
      let backupDir = resumedBackupDir;
      const allocatedNow = backupDir === null;
      if (backupDir === null) {
        const parent = path.dirname(root);
        const base = `${path.basename(root)}-v2-backup`;
        await fs.mkdir(parent, { recursive: true, mode: 0o700 });
        for (let attempt = 0; attempt < 20; attempt += 1) {
          const suffix =
            attempt === 0 ? "" : attempt === 1 ? `-${Date.now()}` : `-${Date.now()}-${attempt}`;
          const candidate = path.join(parent, `${base}${suffix}`);
          try {
            await fs.mkdir(candidate, { mode: 0o700 });
            backupDir = candidate;
            break;
          } catch (error) {
            if ((error as NodeJS.ErrnoException | undefined)?.code !== "EEXIST") throw error;
          }
        }
        if (!backupDir)
          throw new Error("Could not allocate a backup folder for pre-v3 design canvases.");
        // Write the pending pointer BEFORE moving any entry so an interruption at any point
        // (including after the final move) resumes into the same backupDir and preserves the notice.
        await writeJsonAtomic(pending, { backupDir }, { mode: 0o600, mkdirMode: 0o700 });
      } else {
        await fs.mkdir(backupDir, { recursive: true, mode: 0o700 });
      }
      let moved = 0;
      try {
        for (const name of legacy) {
          await moveEntry(path.join(root, name), path.join(backupDir, name));
          moved += 1;
        }
      } catch (error) {
        if (allocatedNow && moved === 0) {
          await fs.rm(pending, { force: true }).catch(() => undefined);
          await fs.rmdir(backupDir).catch(() => undefined);
        }
        throw error;
      }
      await fs.mkdir(root, { recursive: true, mode: 0o700 });
      await writeJsonAtomic(
        marker,
        { backupDir, noticePending: true },
        { mode: 0o600, mkdirMode: 0o700 },
      );
      await fs.rm(pending, { force: true }).catch(() => undefined);
      this.noticeChecked = false;
      return;
    }
    await fs.mkdir(root, { recursive: true, mode: 0o700 });
    await fs.writeFile(marker, "", { mode: 0o600 });
  }

  private serialize<T>(workspaceId: string, task: () => Promise<T>, ensure = true): Promise<T> {
    const work = async () => {
      if (ensure) await this.ensureLayout();
      else if (this.layout) await this.layout.catch(() => undefined);
      return task();
    };
    const previous = this.chains.get(workspaceId) ?? Promise.resolve();
    const run = previous.then(work, work);
    const tail = run.catch(() => undefined);
    this.chains.set(workspaceId, tail);
    void tail.then(() => {
      if (this.chains.get(workspaceId) === tail) this.chains.delete(workspaceId);
    });
    return run;
  }
}

/** Reads an interrupted migration's write-ahead backup pointer, or null when absent/unusable. */
async function readPendingBackupDir(pendingPath: string): Promise<string | null> {
  try {
    const raw = await fs.readFile(pendingPath, "utf8");
    const parsed: unknown = JSON.parse(raw);
    if (isRecord(parsed) && typeof parsed.backupDir === "string" && parsed.backupDir.length > 0) {
      return parsed.backupDir;
    }
  } catch {
    // Missing or malformed pending pointer falls back to scanning root.
  }
  return null;
}

/** Moves a file or directory across paths, falling back to recursive copy + remove on cross-device links. */
async function moveEntry(from: string, to: string): Promise<void> {
  try {
    await fs.rename(from, to);
  } catch (error) {
    const code = (error as NodeJS.ErrnoException | undefined)?.code;
    if (code === "ENOENT") return;
    if (code !== "EXDEV") throw error;
    await fs.cp(from, to, { recursive: true });
    await fs.rm(from, { recursive: true, force: true });
  }
}

/** The ids of the pages `before` has and `after` does not. */
function removedPageIds(before: DesignCanvas, after: DesignCanvas): string[] {
  const kept = new Set(after.pages.map((page) => page.id));
  return before.pages.filter((page) => !kept.has(page.id)).map((page) => page.id);
}
function isMissing(error: unknown): boolean {
  const code = (error as NodeJS.ErrnoException | undefined)?.code;
  return code === "ENOENT" || code === "ENOTDIR";
}

/** A store call through a chat: the result, and the workspace whose canvas it used. */
export type DesignChatCanvasRead = { doc: DesignCanvas; workspaceId: string };
export type DesignChatCanvasSave = { result: DesignCanvasSaveResult; workspaceId: string };

/**
 * The workspace canvas store seen through chats. Each call finds the chat's
 * workspace once (or takes the one the caller already resolved from the chat
 * it checked) and returns it, so whatever the caller does next (broadcast,
 * focus) names the same workspace even if the chat moves meanwhile.
 */
type ChatCanvasesStore = Pick<DesignCanvasStore, "get" | "save" | "update"> &
  Partial<Pick<DesignCanvasStore, "namedChats" | "consumeV2BackupNotice" | "updateIfV3">>;

export class DesignChatCanvases {
  private readonly store: ChatCanvasesStore;
  private readonly resolveWorkspace: (chatId: string) => Promise<string | null>;
  private readonly workspaceExists: ((workspaceId: string) => Promise<boolean>) | undefined;
  private readonly chatIsLive:
    | ((chatId: string, workspaceId: string) => Promise<boolean>)
    | undefined;

  constructor(options: {
    store: ChatCanvasesStore;
    workspaceIdOf(chatId: string): Promise<string | null>;
    /**
     * Whether the workspace still has its record. A removed workspace's canvas
     * is refused. Writes ask on the workspace's chain, just before the file is
     * written: removal deletes the record before it queues the file's delete
     * on that chain, so a write queued before the delete is deleted with it,
     * and one queued after finds the record gone and writes nothing.
     */
    workspaceExists?(workspaceId: string): Promise<boolean>;
    /**
     * Whether the chat still exists and is in that workspace. A save asks it,
     * on the workspace's chain, only for the chats a page it brings back was
     * made for, so that page follows only a live chat. Left out, every chat
     * counts as live.
     */
    chatIsLive?(chatId: string, workspaceId: string): Promise<boolean>;
  }) {
    this.store = options.store;
    this.resolveWorkspace = options.workspaceIdOf;
    this.workspaceExists = options.workspaceExists;
    this.chatIsLive = options.chatIsLive;
  }

  /** The chat's workspace id, or null when the chat is gone. */
  async workspaceIdOf(chatId: string): Promise<string | null> {
    assertDesignCanvasChatId(chatId);
    return this.resolveWorkspace(chatId);
  }

  /** The chats a page of the workspace's canvas is made for, when the store knows (`DesignCanvasStore.namedChats`). */
  namedChats(workspaceId: string): ReadonlySet<string> | undefined {
    return this.store.namedChats?.(workspaceId);
  }

  /** Consumes the one-time pre-v3 backup notice when legacy canvas files were moved aside. */
  async consumeV2BackupNotice(
    canDeliver?: () => Promise<boolean> | boolean,
  ): Promise<string | null> {
    return (await this.store.consumeV2BackupNotice?.(canDeliver)) ?? null;
  }

  async get(chatId: string, options: { workspaceId?: string } = {}): Promise<DesignChatCanvasRead> {
    const workspaceId = await this.workspaceFor(chatId, options.workspaceId);
    return { doc: await this.store.get(workspaceId), workspaceId };
  }

  async save(
    chatId: string,
    doc: DesignCanvas,
    baseRevision: number,
    options: {
      undoneRoutes?: readonly string[];
      undoneCards?: readonly string[];
      workspaceId?: string;
      /** `DesignCanvasStore.save`'s `onCommitted`. */
      onCommitted?: (doc: DesignCanvas) => void;
    } = {},
  ): Promise<DesignChatCanvasSave> {
    const workspaceId = await this.workspaceFor(chatId, options.workspaceId);
    const ask = this.chatIsLive;
    const result = await this.store.save(workspaceId, doc, baseRevision, {
      ...(options.undoneRoutes ? { undoneRoutes: options.undoneRoutes } : {}),
      ...(options.undoneCards ? { undoneCards: options.undoneCards } : {}),
      ...(options.onCommitted ? { onCommitted: options.onCommitted } : {}),
      beforeWrite: () => this.assertWorkspaceExists(workspaceId),
      ...(ask
        ? {
            chatsLive: async (chatIds: string[]) => {
              const live = await Promise.all(chatIds.map((id) => ask(id, workspaceId)));
              return new Set(chatIds.filter((_, index) => live[index]));
            },
          }
        : {}),
    });
    return { result, workspaceId };
  }

  async update(
    chatId: string,
    mutate: (doc: DesignCanvas) => DesignCanvas,
    options: {
      beforeWrite?: () => Promise<void> | void;
      workspaceId?: string;
      byPerson?: boolean;
    } = {},
  ): Promise<DesignChatCanvasRead> {
    const workspaceId = await this.workspaceFor(chatId, options.workspaceId);
    const beforeWrite = options.beforeWrite;
    const doc = await this.store.update(workspaceId, mutate, {
      ...(options.byPerson ? { byPerson: true } : {}),
      beforeWrite: async () => {
        await this.assertWorkspaceExists(workspaceId);
        await beforeWrite?.();
      },
    });
    return { doc, workspaceId };
  }

  /** Like `update`, but returns `null` without migrating pre-v3 files when `.layout-v3` is absent. */
  async updateIfV3(
    chatId: string,
    mutate: (doc: DesignCanvas) => DesignCanvas,
    options: {
      beforeWrite?: () => Promise<void> | void;
      workspaceId?: string;
      byPerson?: boolean;
    } = {},
  ): Promise<DesignChatCanvasRead | null> {
    const workspaceId = await this.workspaceFor(chatId, options.workspaceId);
    const beforeWrite = options.beforeWrite;
    const runOptions = {
      ...(options.byPerson ? { byPerson: true } : {}),
      beforeWrite: async () => {
        await this.assertWorkspaceExists(workspaceId);
        await beforeWrite?.();
      },
    };
    const doc = this.store.updateIfV3
      ? await this.store.updateIfV3(workspaceId, mutate, runOptions)
      : await this.store.update(workspaceId, mutate, runOptions);
    return doc ? { doc, workspaceId } : null;
  }

  private async workspaceFor(chatId: string, given: string | undefined): Promise<string> {
    assertDesignCanvasChatId(chatId);
    let workspaceId: string;
    if (given !== undefined) {
      assertDesignCanvasWorkspaceId(given);
      workspaceId = given;
    } else {
      const resolved = await this.resolveWorkspace(chatId);
      if (resolved === null)
        throw new DesignCanvasUnavailableError("This chat is no longer available.");
      workspaceId = resolved;
    }
    // Asked again on the chain before a write; this early answer only spares the wait.
    await this.assertWorkspaceExists(workspaceId);
    return workspaceId;
  }

  private async assertWorkspaceExists(workspaceId: string): Promise<void> {
    if (this.workspaceExists && !(await this.workspaceExists(workspaceId))) {
      throw new DesignCanvasUnavailableError("This workspace is no longer available.");
    }
  }
}
