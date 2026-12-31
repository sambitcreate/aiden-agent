// The DESIGN.md watcher (design mode v2 Phase 5b & 6b, S238, S397). While a Styles
// frame is mounted on a shown canvas, main watches the folders that decide which
// DESIGN.md an app root reads (plus best-effort watches on referenced `*.canvas.tsx`
// folders provided via the injected `refTargets` callback backed by `DesignMdReader`),
// and tells every window to read again when one changes. The watcher itself opens
// folders only, never a file, and reads nothing directly: every file read goes
// through DM's pinned reader, so a swapped folder can at worst cause one extra read.
//
// For one (workspace, app root), each with a non-recursive watch filtered by
// file name:
// - the located file's folder, and a linked file's target folder;
// - with no canvas.json override in force, the lookup path from the app root
//   up (at most 8 folders), so a nearer DESIGN.md is seen;
// - with an override whose file or folder is missing, the folder to wait in;
// - `.aiden/` for canvas.json, and the workspace root for `.aiden` itself.
//
// Every folder is built here from the workspace root, the app root and
// locate's answer, passes 4b's `confinedFolder` walk, and is pinned before the
// watch is trusted: Linux watches `/proc/self/fd/N` of a folder held open;
// macOS opens with `O_NOFOLLOW_ANY` and checks the inode before and after the
// watch starts. A failure closes that app root's watch and logs one code,
// never a path. Nothing retries or polls.

import { constants as fsConstants, watch as fsWatch } from "node:fs";
import fs, { type FileHandle } from "node:fs/promises";
import path from "node:path";

import {
  codeOf,
  confinedFolder,
  linuxPinFolder,
  PIN_RACE_CODES,
  type ConfineRefusal,
  type PinnedFolder,
  type Root,
} from "../app-frames/app-save-watch.js";
import { O_NOFOLLOW_ANY, stillAt } from "../app-server/app-page-files.js";
import { CANVAS_CONFIG_PATH, readCanvasConfig } from "../canvas-config.js";
import { DESIGN_MD_NAME, foldersUp, locateDesignMd, type DesignMdSource } from "./locate.js";

/** Main → every window: an app root's DESIGN.md may have changed, or its watch failed (S238). No content. */
export const DESIGN_SYSTEM_CHANGED_CHANNEL = "designCanvas:designSystemChanged";
export type DesignSystemChanged = { workspaceId: string; appRoot: string; watchFailed?: true };

export const DESIGN_MD_WATCH_LIMITS = {
  debounceMs: 150,
  lookupFolders: 8,
  appRootsPerChat: 8,
  folders: 64,
  refFoldersPerRoot: 8,
} as const;

/** A folder's identity: a folder replaced at the same path is another one. */
export type FolderIdentity = { dev: number; ino: number };
/**
 * A held folder; macOS adds the second inode check that runs once the watch
 * has started, and the held folder's identity. Without `id`, it is read
 * through `watchPath` (on Linux, the held folder behind `/proc/self/fd/N`).
 */
export type WatchedFolderPin = PinnedFolder & {
  verifyAfter?(): Promise<boolean>;
  id?: FolderIdentity;
};
/** `refused`: the folder isn't one to watch (a link, gone); `failed`: the pin couldn't run (EMFILE, …). */
export type WatchedFolderPinAnswer = WatchedFolderPin | { refused: string } | { failed: string };

type WatchHandle = {
  close(): void;
  on?(event: "error", fn: (error: NodeJS.ErrnoException) => void): unknown;
};

/**
 * Workspace-relative: `file` is the located path, `targetFile` its link
 * target, `lookup` the folders to watch for DESIGN.md, `override` canvas.json's
 * `designMd`, `overrideWait` the nearest existing folder above an override's
 * missing folder and the next segment's name.
 */
export type DesignMdWatchLocation = {
  file?: string;
  source?: DesignMdSource;
  targetFile?: string;
  lookup: string[];
  override?: string;
  overrideWait?: { folder: string; name: string };
};

export type DesignMdWatcherDeps = {
  platform: NodeJS.Platform;
  watch?: (
    path: string,
    options: { recursive: false; persistent: false },
    listener: (event: string, name: string | null) => void,
  ) => WatchHandle;
  /** Linux: `linuxPin`; macOS: `macPinFolder`; elsewhere none, and every watch fails. */
  pinFolder?: (folder: string) => Promise<WatchedFolderPinAnswer>;
  /** 4b's `confinedFolder`; tests inject its answers. */
  confine?: (workspaceReal: string, relative: string) => Promise<Root | ConfineRefusal>;
  workspaceRoot(workspaceId: string): Promise<string | null>;
  /** Where the app root's DESIGN.md is and what to wait on; `designMdWatchLocation` unless a test passes one. */
  locate?: (workspaceRoot: string, appRoot: string) => Promise<DesignMdWatchLocation>;
  /**
   * 6b (M6, m-r2-2): optional callback backed by pinned `DesignMdReader` returning
   * workspace-relative `{ folder, name }` targets for referenced `*.canvas.tsx` files.
   */
  refTargets?: (
    workspaceReal: string,
    appRoot: string,
    where: DesignMdWatchLocation,
  ) => Promise<Array<{ folder: string; name: string }>>;
  onChanged(event: DesignSystemChanged): void;
  /** One short code, never a path. */
  log(code: string): void;
  /** The live-frames flag. */
  enabled(): boolean;
};

const defaultWatch: NonNullable<DesignMdWatcherDeps["watch"]> = (folder, options, listener) =>
  fsWatch(folder, options, (event, filename) =>
    listener(event, typeof filename === "string" ? filename : null),
  );

/** Linux (S238): 4b's `linuxPinFolder`, whose race codes refuse the folder and whose other throws fail the watch. */
export async function linuxPin(
  folder: string,
  inner: (folder: string) => Promise<PinnedFolder> = linuxPinFolder,
): Promise<WatchedFolderPinAnswer> {
  try {
    return await inner(folder);
  } catch (error) {
    const code = codeOf(error);
    return PIN_RACE_CODES.has(code) ? { refused: code } : { failed: code };
  }
}

/**
 * macOS (S238): `O_NOFOLLOW_ANY` alone, since `O_NOFOLLOW` with it is EINVAL,
 * so no segment of the path may be a link at open time (ELOOP otherwise).
 * FSEvents reports by path, so the watcher checks the inode again once the
 * watch has started (`verifyAfter`).
 */
export async function macPinFolder(
  folder: string,
  open: (target: string, flags: number) => Promise<FileHandle> = (target, flags) =>
    fs.open(target, flags),
): Promise<WatchedFolderPinAnswer> {
  let handle: FileHandle;
  try {
    handle = await open(folder, fsConstants.O_RDONLY | fsConstants.O_DIRECTORY | O_NOFOLLOW_ANY);
  } catch (error) {
    const code = codeOf(error);
    return PIN_RACE_CODES.has(code) ? { refused: code } : { failed: code };
  }
  let id: FolderIdentity;
  try {
    if (!(await stillAt(handle, folder))) {
      await handle.close().catch(() => undefined);
      return { refused: "moved" };
    }
    const held = await handle.stat();
    id = { dev: held.dev, ino: held.ino };
  } catch (error) {
    await handle.close().catch(() => undefined);
    return { failed: codeOf(error) };
  }
  return {
    watchPath: folder,
    real: folder,
    id,
    verifyAfter: () => stillAt(handle, folder),
    close: () => handle.close(),
  };
}

/** The folder's identity at `target` (through a link in its last segment only with `follow`, for Linux's `/proc/self/fd/N`); null when it can't be read or isn't a folder. */
async function identityAt(target: string, follow: boolean): Promise<FolderIdentity | null> {
  try {
    const info = follow ? await fs.stat(target) : await fs.lstat(target);
    return info.isDirectory() ? { dev: info.dev, ino: info.ino } : null;
  } catch {
    return null;
  }
}

const parentOf = (relative: string) =>
  relative.includes("/") ? relative.slice(0, relative.lastIndexOf("/")) : ".";
const nameOf = (relative: string) => relative.slice(relative.lastIndexOf("/") + 1);

/** What to watch for `appRoot`, from canvas.json and DM's locate (S238). */
export async function designMdWatchLocation(
  workspaceRoot: string,
  appRoot: string,
): Promise<DesignMdWatchLocation> {
  const config = await readCanvasConfig(workspaceRoot);
  const override = config?.apps.find((entry) => entry.root === appRoot && entry.designMd)?.designMd;
  const located = await locateDesignMd(workspaceRoot, appRoot, config);
  const cap = (folders: readonly string[]) =>
    folders.slice(0, DESIGN_MD_WATCH_LIMITS.lookupFolders);
  const overridden = override !== undefined ? { override } : {};
  if ("invalid" in located) {
    // Nothing to follow but what could fix it: canvas.json, and the lookup path when it is the one in use.
    if (override !== undefined || located.invalid === "unsafe-path")
      return { lookup: [], ...overridden };
    return { lookup: cap(foldersUp(appRoot)) };
  }
  if ("missing" in located) {
    if (override !== undefined)
      return {
        lookup: [],
        override,
        ...(located.overrideWait ? { overrideWait: located.overrideWait } : {}),
      };
    return { lookup: cap(located.searched) };
  }
  return {
    file: located.path,
    source: located.source,
    ...(located.targetFile !== undefined ? { targetFile: located.targetFile } : {}),
    lookup: located.source === "config" ? [] : cap(located.searched ?? []),
    ...overridden,
  };
}

const MISSING_CODES: ReadonlySet<string> = new Set(["ENOENT", "ENOTDIR"]);
const AIDEN_FOLDER = parentOf(CANVAS_CONFIG_PATH);
const CANVAS_CONFIG_NAME = nameOf(CANVAS_CONFIG_PATH);

/**
 * `id` is the pinned folder's identity, `self` (Linux) the name libuv gives an
 * event about the held folder itself (its removal or rename: the watched
 * path's last segment), and `stale` that one came, so the next re-locate pins
 * the folder again even if a new one took the same inode number.
 */
type FolderWatch = {
  relative: string;
  absolute: string;
  names: ReadonlySet<string>;
  handle: WatchHandle;
  id: FolderIdentity | null;
  self: string | null;
  stale: boolean;
  isRef: boolean;
};
type AppWatch = {
  key: string;
  workspaceId: string;
  appRoot: string;
  chats: Set<string>;
  folders: Map<string, FolderWatch>;
  opening: Promise<string | null>;
  /** The first open finished: a later failure is broadcast, an earlier one is the set's answer. */
  opened: boolean;
  closed: boolean;
  failure: string | null;
  timer: ReturnType<typeof setTimeout> | null;
  running: boolean;
  again: boolean;
};

const keyOf = (workspaceId: string, appRoot: string) => `${workspaceId}\u0000${appRoot}`;

export class DesignMdWatcher {
  private readonly watchFn: NonNullable<DesignMdWatcherDeps["watch"]>;
  private readonly pinFolder: DesignMdWatcherDeps["pinFolder"] | null;
  private readonly confine: NonNullable<DesignMdWatcherDeps["confine"]>;
  private readonly locate: NonNullable<DesignMdWatcherDeps["locate"]>;
  private readonly apps = new Map<string, AppWatch>();
  /** Each chat's app roots, by key. */
  private readonly chats = new Map<string, Set<string>>();
  /** The newest `seq` each chat's list was taken at, kept for the chat's life (through `[]` and clears). */
  private readonly seqs = new Map<string, number>();

  constructor(private readonly deps: DesignMdWatcherDeps) {
    this.watchFn = deps.watch ?? defaultWatch;
    this.pinFolder =
      deps.pinFolder ??
      (deps.platform === "linux"
        ? (folder) => linuxPin(folder)
        : deps.platform === "darwin"
          ? (folder) => macPinFolder(folder)
          : null);
    this.confine = deps.confine ?? confinedFolder;
    this.locate = deps.locate ?? designMdWatchLocation;
  }

  /** Replaces one chat's list; a seq that isn't newer is ignored. Answers the app roots that couldn't be watched. */
  async set(
    chatId: string,
    workspaceId: string,
    seq: number,
    appRoots: readonly string[],
  ): Promise<{ failed: string[] }> {
    if (!this.deps.enabled()) {
      this.clearChat(chatId);
      return { failed: [] };
    }
    // The list is taken now, before any await, so a later list always wins.
    const last = this.seqs.get(chatId);
    if (last !== undefined && seq <= last) return { failed: [] };
    this.seqs.set(chatId, seq);
    const unique = [...new Set(appRoots)];
    const kept = unique.slice(0, DESIGN_MD_WATCH_LIMITS.appRootsPerChat);
    const over = unique.slice(DESIGN_MD_WATCH_LIMITS.appRootsPerChat);
    const wanted = new Set(kept.map((appRoot) => keyOf(workspaceId, appRoot)));
    const held = this.chats.get(chatId) ?? new Set<string>();
    for (const key of [...held]) if (!wanted.has(key)) this.release(chatId, key);
    this.chats.set(chatId, held);
    // New app roots open one after another, so the folder cap falls on the same one each time.
    let chain: Promise<unknown> = Promise.resolve();
    const waits: Array<{ appRoot: string; opening: Promise<string | null> }> = [];
    for (const appRoot of kept) {
      const key = keyOf(workspaceId, appRoot);
      let app = this.apps.get(key);
      if (!app) {
        const created: AppWatch = {
          key,
          workspaceId,
          appRoot,
          chats: new Set(),
          folders: new Map(),
          opening: Promise.resolve(null),
          opened: false,
          closed: false,
          failure: null,
          timer: null,
          running: false,
          again: false,
        };
        created.opening = chain.then(() => this.open(created));
        chain = created.opening;
        this.apps.set(key, created);
        app = created;
      }
      app.chats.add(chatId);
      held.add(key);
      waits.push({ appRoot, opening: app.opening });
    }
    const failed: string[] = [];
    for (const { appRoot, opening } of waits) if ((await opening) !== null) failed.push(appRoot);
    return { failed: [...failed, ...over] };
  }

  clearChat(chatId: string): void {
    // The chat's last seq stays: the renderer's never resets (it starts from the clock), so a list sent
    // before the clear and arriving after it is still older, and is ignored.
    const held = this.chats.get(chatId);
    this.chats.delete(chatId);
    if (held) for (const key of held) this.release(chatId, key);
  }

  forgetWorkspace(workspaceId: string): void {
    for (const app of [...this.apps.values()]) if (app.workspaceId === workspaceId) this.drop(app);
  }

  closeAll(): void {
    for (const app of [...this.apps.values()]) this.drop(app);
    this.chats.clear();
    this.seqs.clear();
  }

  private release(chatId: string, key: string): void {
    this.chats.get(chatId)?.delete(key);
    const app = this.apps.get(key);
    if (!app) return;
    app.chats.delete(chatId);
    if (app.chats.size === 0) this.drop(app);
  }

  /** Closes the app root's watch and forgets it for every chat holding it. */
  private drop(app: AppWatch): void {
    this.shut(app);
    if (this.apps.get(app.key) === app) this.apps.delete(app.key);
    for (const chatId of app.chats) this.chats.get(chatId)?.delete(app.key);
  }

  private shut(app: AppWatch): void {
    app.closed = true;
    if (app.timer) clearTimeout(app.timer);
    app.timer = null;
    for (const folder of app.folders.values()) closeHandle(folder.handle);
    app.folders.clear();
  }

  /** S238: closes the app root's watch for every chat, logs one code, and says so once it had opened. */
  private fail(app: AppWatch, code: string): void {
    if (app.closed) return;
    app.failure = code;
    this.deps.log(code);
    this.drop(app);
    if (app.opened)
      this.deps.onChanged({
        workspaceId: app.workspaceId,
        appRoot: app.appRoot,
        watchFailed: true,
      });
  }

  private async open(app: AppWatch): Promise<string | null> {
    if (app.closed) return app.failure;
    // One apply per app root at a time: an event on a folder this open already watches waits for it,
    // then re-locates once (a second apply beside it would replace `folders` and leak its handles).
    app.running = true;
    try {
      const code = await this.apply(app);
      if (code !== null) this.fail(app, code);
    } catch (error) {
      this.fail(app, codeOf(error));
    } finally {
      app.running = false;
    }
    app.opened = true;
    if (app.again && !app.closed) {
      app.again = false;
      this.flush(app);
    }
    return app.failure;
  }

  private folderCount(): number {
    let count = 0;
    for (const app of this.apps.values()) count += app.folders.size;
    return count;
  }

  /** m-r2-1: drops one best-effort ref-only folder watch so primary DESIGN.md watches never hit "cap" because of ref watches. */
  private evictOneRefFolder(): boolean {
    for (const app of this.apps.values()) {
      for (const [relative, folder] of app.folders) {
        if (!folder.isRef) continue;
        closeHandle(folder.handle);
        app.folders.delete(relative);
        return true;
      }
    }
    return false;
  }

  /** Locates, confines and pins the app root's folders, closing what it no longer needs; a failure's code, else null. */
  private async apply(app: AppWatch): Promise<string | null> {
    const root = await this.deps.workspaceRoot(app.workspaceId);
    if (app.closed) return null;
    if (!root) return "workspace";
    const workspaceReal = await fs.realpath(root);
    // Lookup and confinement both start from this one canonical root, so a link retargeted meanwhile
    // can't have canvas.json and DESIGN.md read in one tree while the watched folders are pinned in another.
    const where = await this.locate(workspaceReal, app.appRoot);
    if (app.closed) return null;

    const wanted = new Map<string, Set<string>>();
    const want = (folder: string, name: string) => {
      const names = wanted.get(folder) ?? new Set<string>();
      names.add(name);
      wanted.set(folder, names);
    };
    if (where.file !== undefined) want(parentOf(where.file), nameOf(where.file));
    if (where.targetFile !== undefined) want(parentOf(where.targetFile), nameOf(where.targetFile));
    for (const folder of where.lookup.slice(0, DESIGN_MD_WATCH_LIMITS.lookupFolders))
      want(folder, DESIGN_MD_NAME);
    if (where.override !== undefined && where.file === undefined) {
      if (where.overrideWait) want(where.overrideWait.folder, where.overrideWait.name);
      else want(parentOf(where.override), nameOf(where.override));
    }
    // The root for `.aiden` itself, so its coming and going re-locates.
    want(".", AIDEN_FOLDER);
    want(AIDEN_FOLDER, CANVAS_CONFIG_NAME);

    const confined = new Map<string, { absolute: string; names: Set<string> }>();
    for (const [relative, names] of wanted) {
      const answer = await this.confine(workspaceReal, relative);
      if (app.closed) return null;
      if ("refused" in answer) {
        // A folder that isn't there yet is the normal missing state; a link, a file or an error is not.
        if (answer.config && MISSING_CODES.has(answer.refused)) continue;
        return answer.refused;
      }
      confined.set(relative, { absolute: answer.absolute, names });
    }

    // Reconcile primary DESIGN.md folders (leaving existing ref-only folders for the best-effort pass below).
    for (const [relative, folder] of [...app.folders]) {
      if (folder.isRef && !confined.has(relative)) continue;
      const next = confined.get(relative);
      const same =
        next !== undefined &&
        next.absolute === folder.absolute &&
        !folder.stale &&
        (await this.stillPinned(folder));
      if (app.closed) return null;
      if (app.folders.get(relative) !== folder) continue;
      if (same) {
        folder.names = next.names;
        folder.isRef = false;
        continue;
      }
      closeHandle(folder.handle);
      app.folders.delete(relative);
    }
    for (const [relative, next] of confined) {
      if (app.folders.has(relative)) continue;
      while (this.folderCount() >= DESIGN_MD_WATCH_LIMITS.folders && this.evictOneRefFolder()) {
        // Reclaim ref-only watch slots before failing a primary DESIGN.md watch (m-r2-1).
      }
      if (this.folderCount() >= DESIGN_MD_WATCH_LIMITS.folders) return "cap";
      const code = await this.watchFolder(app, relative, next.absolute, next.names, false);
      if (code !== null || app.closed) return code;
    }

    // Best-effort component-ref folder watches (M6, m-r2-1, m-r2-2): never fail the root watch.
    const refWanted = new Map<string, Set<string>>();
    if (this.deps.refTargets && where.file !== undefined) {
      const targets = await this.deps.refTargets(workspaceReal, app.appRoot, where).catch(() => []);
      if (app.closed) return null;
      for (const target of targets) {
        const primary = confined.get(target.folder);
        if (primary) {
          primary.names.add(target.name);
          const watchedPrimary = app.folders.get(target.folder);
          if (watchedPrimary && !watchedPrimary.isRef) {
            watchedPrimary.names = primary.names;
          }
          continue;
        }
        if (
          !refWanted.has(target.folder) &&
          refWanted.size >= DESIGN_MD_WATCH_LIMITS.refFoldersPerRoot
        ) {
          continue;
        }
        const names = refWanted.get(target.folder) ?? new Set<string>();
        names.add(target.name);
        refWanted.set(target.folder, names);
      }
    }

    const refConfined = new Map<string, { absolute: string; names: Set<string> }>();
    for (const [relative, names] of refWanted) {
      const answer = await this.confine(workspaceReal, relative);
      if (app.closed) return null;
      if ("refused" in answer) continue;
      refConfined.set(relative, { absolute: answer.absolute, names });
    }

    for (const [relative, folder] of [...app.folders]) {
      if (!folder.isRef) continue;
      const next = refConfined.get(relative);
      const same =
        next !== undefined &&
        next.absolute === folder.absolute &&
        !folder.stale &&
        (await this.stillPinned(folder));
      if (app.closed) return null;
      if (app.folders.get(relative) !== folder) continue;
      if (same) {
        folder.names = next.names;
        continue;
      }
      closeHandle(folder.handle);
      app.folders.delete(relative);
    }

    for (const [relative, next] of refConfined) {
      if (app.folders.has(relative)) continue;
      if (this.folderCount() >= DESIGN_MD_WATCH_LIMITS.folders) break;
      const code = await this.watchFolder(app, relative, next.absolute, next.names, true);
      if (app.closed) return null;
      if (code !== null && code !== "cap") {
        this.deps.log(code);
      }
    }

    return null;
  }

  private async stillPinned(folder: FolderWatch): Promise<boolean> {
    if (folder.id === null) return false;
    const now = await identityAt(folder.absolute, false);
    return now !== null && now.dev === folder.id.dev && now.ino === folder.id.ino;
  }

  /** S238's five steps: pin, check its real path, watch, verify after, close the pin. */
  private async watchFolder(
    app: AppWatch,
    relative: string,
    absolute: string,
    names: Set<string>,
    isRef: boolean,
  ): Promise<string | null> {
    if (!this.pinFolder) return "platform";
    let pin: WatchedFolderPinAnswer;
    try {
      pin = await this.pinFolder(absolute);
    } catch (error) {
      return codeOf(error);
    }
    if ("refused" in pin) return pin.refused;
    if ("failed" in pin) return pin.failed;
    try {
      if (app.closed) return null;
      if (pin.real !== absolute) return "moved";
      const id = pin.id ?? (await identityAt(pin.watchPath, true));
      if (app.closed) return null;
      // Checked again after the pin's awaits, with none before the folder is counted, so app roots
      // opening at once can't pass the cap together (S238).
      if (!isRef) {
        while (this.folderCount() >= DESIGN_MD_WATCH_LIMITS.folders && this.evictOneRefFolder()) {
          // Reclaim ref-only watch slots before failing a primary DESIGN.md watch (m-r2-1).
        }
      }
      if (this.folderCount() >= DESIGN_MD_WATCH_LIMITS.folders) return "cap";
      const entry: FolderWatch = {
        relative,
        absolute,
        names,
        handle: { close: () => undefined },
        id,
        self: this.deps.platform === "linux" ? path.basename(pin.watchPath) : null,
        stale: false,
        isRef,
      };
      try {
        entry.handle = this.watchFn(
          pin.watchPath,
          { recursive: false, persistent: false },
          (_event, name) => this.event(app, entry, name),
        );
      } catch (error) {
        return codeOf(error);
      }
      entry.handle.on?.("error", (error) => {
        if (entry.isRef) {
          closeHandle(entry.handle);
          if (app.folders.get(relative) === entry) app.folders.delete(relative);
          this.deps.log(codeOf(error));
          return;
        }
        this.fail(app, codeOf(error));
      });
      // Counted while it is checked, so the folder cap holds across app roots opening at once.
      app.folders.set(relative, entry);
      if (pin.verifyAfter && !(await pin.verifyAfter())) {
        closeHandle(entry.handle);
        if (app.folders.get(relative) === entry) app.folders.delete(relative);
        return app.closed ? null : "moved";
      }
      if (app.closed) closeHandle(entry.handle);
      return null;
    } finally {
      await pin.close().catch(() => undefined);
    }
  }

  private event(app: AppWatch, entry: FolderWatch, name: string | null): void {
    if (app.closed || app.folders.get(entry.relative) !== entry) return;
    // The held folder itself went or moved: re-locate, and pin it again.
    if (name !== null && name === entry.self) entry.stale = true;
    // Probe 1 saw no null names; one counts as a match, since it could be the file.
    else if (name !== null && !entry.names.has(name)) return;
    if (app.timer) clearTimeout(app.timer);
    app.timer = setTimeout(() => this.flush(app), DESIGN_MD_WATCH_LIMITS.debounceMs);
  }

  /** After a burst: re-locate (a created or removed file or folder may move the watch), then tell the windows. */
  private flush(app: AppWatch): void {
    // A flush run straight after the open or a re-locate covers any burst still waiting on its timer.
    if (app.timer) clearTimeout(app.timer);
    app.timer = null;
    if (app.closed) return;
    if (app.running) {
      app.again = true;
      return;
    }
    app.running = true;
    void (async () => {
      try {
        const code = await this.apply(app);
        if (app.closed) return;
        if (code !== null) {
          this.fail(app, code);
          return;
        }
        this.deps.onChanged({ workspaceId: app.workspaceId, appRoot: app.appRoot });
      } catch (error) {
        this.fail(app, codeOf(error));
      } finally {
        app.running = false;
        if (app.again && !app.closed) {
          app.again = false;
          this.flush(app);
        }
      }
    })();
  }
}

function closeHandle(handle: WatchHandle): void {
  try {
    handle.close();
  } catch {
    // Already closed.
  }
}
