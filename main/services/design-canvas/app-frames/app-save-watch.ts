// Watches each running app's files for saves (design mode v2 Phase 4b, S150,
// S151, S174, S175, S181), so the canvas can say which live frames a save
// updated. One watch per app, open only while that app's phase is `running`:
//
// - macOS and Windows: one recursive `fs.watch` at each root. FSEvents and
//   ReadDirectoryChangesW cost one handle whatever the tree's size.
// - Linux: one non-recursive watch per folder, from a walk that follows no
//   link and skips excluded names, at most 2 000 folders and depth 12. A new
//   folder adds its subtree within the same caps; a gone one gives its slot
//   back. Node's own recursive watch would put inotify watches on every
//   folder, `node_modules` included, before any filter ran.
//
// A root is `realpath`ed and every segment from the workspace to it is
// `lstat`ed: a link anywhere refuses it. A mock app (S109) adds its
// `aiden.mock.json` aliases, read as hostile input (S174). A burst of events
// reports once, 300 ms after its last event or 2 s after its first, and names
// Aiden's own latest write in it (S152, S175). When a root can't be watched
// (the cap, ENOSPC, EMFILE, EPERM) the app's watch closes and logs its code
// once; the canvas then shows no toast for it. Nothing retries until the next
// run, and nothing here polls.

import { constants as fsConstants, watch as fsWatch } from "node:fs";
import fs from "node:fs/promises";
import path from "node:path";

import {
  DESIGN_APP_SAVED_LIMITS,
  type DesignAppSaved,
} from "../../../../renderer/shared/design-canvas/app-saved.js";
import { pageText } from "../../../../renderer/shared/design-canvas/page-text.js";
import type {
  DesignAppsSnapshot,
  DesignBoardSnapshot,
} from "../../../../renderer/shared/design-app.js";
import { aliasPathShapeRefused, aliasTargetRefused } from "../app-server/mock-app-core.js";

export const APP_SAVE_WATCH_LIMITS = {
  quietMs: 300,
  capMs: 2000,
  folders: 2000,
  depth: 12,
  aliases: 20,
  ownWriteMs: 3000,
  mockBytes: 65_536,
} as const;

/** Folder names never watched or reported (S150); `node_modules` is compared lower-cased. */
export const APP_SAVE_EXCLUDED_NAMES: ReadonlySet<string> = new Set([
  "node_modules",
  "dist",
  "build",
  "out",
  "coverage",
  "storybook-static",
]);

/**
 * Whether a workspace-relative path is never a save: a hidden segment, an
 * excluded folder, or an editor's scratch file.
 *
 * 6a (m5, m-D): exempts the confined `.aiden/canvas` prefix (for
 * `.aiden/canvas/setup.*`) while keeping hidden files inside it (such as
 * `.aiden/canvas/.env`) and all other `.aiden/*` paths excluded.
 */
export function appSaveExcluded(relativePath: string): boolean {
  const segments = relativePath
    .split("/")
    .filter((segment) => segment.length > 0 && segment !== ".");
  for (let i = 0; i < segments.length; i += 1) {
    const segment = segments[i]!;
    if (segment === ".aiden" && segments[i + 1] === "canvas") continue;
    if (
      segment.startsWith(".") ||
      segment.toLowerCase() === "node_modules" ||
      APP_SAVE_EXCLUDED_NAMES.has(segment)
    )
      return true;
  }
  const name = segments[segments.length - 1] ?? "";
  return name.endsWith("~") || name.startsWith("#") || name === "4913";
}

type WatchHandle = {
  close(): void;
  on(event: "error", listener: (error: NodeJS.ErrnoException) => void): unknown;
};
export type WatchFn = (
  folder: string,
  options: { recursive: boolean; persistent: false },
  listener: (event: string, filename: string | null) => void,
) => WatchHandle;
type DirectoryEntry = { name: string; isDirectory: boolean; isSymbolicLink: boolean };

export type DesignAppSaveWatcherDeps = {
  platform: NodeJS.Platform;
  watch?: WatchFn;
  listDirectory?(folder: string): Promise<DirectoryEntry[]>;
  /**
   * Linux: opens a folder without following a link and names what it opened.
   * The walk watches and lists through `watchPath`, so a folder swapped for a
   * link after its parent was listed is never what gets watched (PR #1015 review).
   */
  pinFolder?(folder: string): Promise<PinnedFolder>;
  workspaceRoot(workspaceId: string): Promise<string | null>;
  /** Workspace-relative alias folders from a mock app's `aiden.mock.json`, checked as S174 says. */
  readMockAliases(appRootAbsolute: string): Promise<string[]>;
  onSaved(event: DesignAppSaved): void;
  /** S312: the app's watch gave up for this run (a cap, a watch error, a folder it couldn't open); once per run. */
  onStopped?(event: { workspaceId: string; appRoot: string; since: number }): void;
  /** One short code, never a path. */
  log(code: string): void;
  /** The live-frames flag. */
  enabled(): boolean;
  now?: () => number;
};

const defaultWatch: WatchFn = (folder, options, listener) =>
  fsWatch(folder, { recursive: options.recursive, persistent: false }, (event, filename) =>
    listener(event, typeof filename === "string" ? filename : null),
  );

/** S310: a folder pin failing with these lost a race with the folder's own change; it is skipped. */
export const PIN_RACE_CODES: ReadonlySet<string> = new Set(["ENOENT", "ENOTDIR", "ELOOP"]);

/** A folder held open: a path that reaches exactly that folder, and its real path. */
export type PinnedFolder = { watchPath: string; real: string; close(): Promise<void> };

/**
 * Linux: `O_DIRECTORY | O_NOFOLLOW` refuses a link in the last segment, and
 * `/proc/self/fd/N` reaches the folder that was opened, whatever its path
 * becomes. Its link names the real path, so a parent swapped for a link shows too.
 */
export async function linuxPinFolder(folder: string): Promise<PinnedFolder> {
  const handle = await fs.open(
    folder,
    fsConstants.O_RDONLY | fsConstants.O_DIRECTORY | fsConstants.O_NOFOLLOW,
  );
  try {
    const watchPath = `/proc/self/fd/${handle.fd}`;
    return { watchPath, real: await fs.readlink(watchPath), close: () => handle.close() };
  } catch (error) {
    await handle.close().catch(() => undefined);
    throw error;
  }
}

async function defaultListDirectory(folder: string): Promise<DirectoryEntry[]> {
  const entries = await fs.readdir(folder, { withFileTypes: true });
  return entries.map((entry) => ({
    name: entry.name,
    isDirectory: entry.isDirectory(),
    isSymbolicLink: entry.isSymbolicLink(),
  }));
}

/** One watched root: its absolute folder and its workspace-relative path. */
export type Root = { absolute: string; relative: string };
type FolderWatch = { absolute: string; relative: string; depth: number; handle: WatchHandle };
type Burst = {
  first: number;
  paths: string[];
  quiet: ReturnType<typeof setTimeout> | null;
  cap: ReturnType<typeof setTimeout> | null;
};
type AppWatch = {
  workspaceId: string;
  appRoot: string;
  generation: number;
  /** S325: the run's `since` from the status stream, the run identity main and the canvas share. */
  since: number;
  roots: Root[];
  folders: Map<string, FolderWatch>;
  burst: Burst | null;
  closed: boolean;
  logged: boolean;
};

const keyOf = (workspaceId: string, appRoot: string) => `${workspaceId}\u0000${appRoot}`;
const joinRelative = (base: string, rest: string) =>
  base === "." || base === "" ? rest : rest === "" ? base : `${base}/${rest}`;
const isInsideRelative = (parent: string, child: string) =>
  parent === "." || child === parent || child.startsWith(`${parent}/`);

/**
 * Why a folder wasn't confined: `config` when the folder named is itself not
 * one to watch (a bad shape, a link, a file, missing), else the error that
 * stopped the check (EACCES, EMFILE, …). An alias may be the first kind and
 * be skipped; an app root never is (S314).
 */
export type ConfineRefusal = { refused: string; config: boolean };
const CONFIG_REFUSAL_CODES: ReadonlySet<string> = new Set(["ENOENT", "ENOTDIR"]);

/**
 * The workspace-relative folder confined under S151: inside the workspace's
 * real path, every segment a real folder and none a link. A refusal otherwise.
 */
export async function confinedFolder(
  workspaceReal: string,
  relative: string,
): Promise<Root | ConfineRefusal> {
  if (relative !== "." && aliasPathShapeRefused(relative))
    return { refused: "shape", config: true };
  const segments = relative === "." ? [] : relative.split("/");
  let current = workspaceReal;
  for (const segment of segments) {
    if (segment === "." || segment === "..") return { refused: "shape", config: true };
    current = path.join(current, segment);
    try {
      const stat = await fs.lstat(current);
      if (stat.isSymbolicLink()) return { refused: "link", config: true };
      if (!stat.isDirectory()) return { refused: "not-folder", config: true };
    } catch (error) {
      const code = codeOf(error);
      return { refused: code, config: CONFIG_REFUSAL_CODES.has(code) };
    }
  }
  try {
    if ((await fs.realpath(current)) !== current) return { refused: "moved", config: true };
  } catch (error) {
    const code = codeOf(error);
    return { refused: code, config: CONFIG_REFUSAL_CODES.has(code) };
  }
  return { absolute: current, relative: relative === "." ? "." : segments.join("/") };
}

const refusal = (value: Root | ConfineRefusal): value is ConfineRefusal => "refused" in value;

/**
 * Opens `aiden.mock.json` in the app's folder as hostile input (S174): no link
 * anywhere on the path on macOS (`O_NOFOLLOW_ANY`), the handle's own real
 * path checked elsewhere, non-blocking (a FIFO can't hold it), a regular file
 * of at most 64 KiB, then JSON. Returns the first 20 aliases that pass the
 * template's shape rule and `aliasTargetRefused`, as workspace-relative
 * folders. Anything wrong gives none.
 */
export async function readMockAliases(appRootAbsolute: string): Promise<string[]> {
  const expected = path.join(appRootAbsolute, "aiden.mock.json");
  const NO_FOLLOW = process.platform === "darwin" ? 0x20000000 : (fsConstants.O_NOFOLLOW ?? 0);
  let handle: fs.FileHandle | null = null;
  try {
    handle = await fs.open(
      expected,
      fsConstants.O_RDONLY | NO_FOLLOW | (fsConstants.O_NONBLOCK ?? 0),
    );
    const stat = await handle.stat();
    if (!stat.isFile() || stat.size > APP_SAVE_WATCH_LIMITS.mockBytes) return [];
    const real = await fs.realpath(
      process.platform === "linux" ? `/proc/self/fd/${handle.fd}` : expected,
    );
    if (real !== expected) return [];
    const buffer = Buffer.alloc(APP_SAVE_WATCH_LIMITS.mockBytes + 1);
    let length = 0;
    while (length < buffer.length) {
      const { bytesRead } = await handle.read(buffer, length, buffer.length - length, length);
      if (bytesRead === 0) break;
      length += bytesRead;
    }
    if (length > APP_SAVE_WATCH_LIMITS.mockBytes) return [];
    const data: unknown = JSON.parse(buffer.subarray(0, length).toString("utf8"));
    if (!data || typeof data !== "object" || Array.isArray(data)) return [];
    const aliases = (data as { aliases?: unknown }).aliases;
    if (!aliases || typeof aliases !== "object" || Array.isArray(aliases)) return [];
    const out: string[] = [];
    for (const value of Object.values(aliases as Record<string, unknown>).slice(
      0,
      APP_SAVE_WATCH_LIMITS.aliases,
    )) {
      if (aliasPathShapeRefused(value) || aliasTargetRefused(value as string)) continue;
      if (!out.includes(value as string)) out.push(value as string);
    }
    return out;
  } catch {
    return [];
  } finally {
    await handle?.close().catch(() => undefined);
  }
}

export class DesignAppSaveWatcher {
  private readonly watchFn: WatchFn;
  private readonly listDirectory: (folder: string) => Promise<DirectoryEntry[]>;
  private readonly pinFolder: ((folder: string) => Promise<PinnedFolder>) | null;
  private readonly now: () => number;
  private readonly apps = new Map<string, AppWatch>();
  /** Each app's last seen app-server phase, for S181's run edges. */
  private readonly phases = new Map<string, string>();
  /** 6a: each app's active running app-server metadata and board-server metadata so either keeps the watch open. */
  private readonly runningApps = new Map<string, { mock: boolean; since: number }>();
  private readonly runningBoards = new Map<string, { since: number }>();
  private readonly generations = new Map<string, number>();
  /** S314: apps whose watch gave up in their current run, until that run ends. */
  private readonly off = new Map<string, { workspaceId: string; appRoot: string; since: number }>();
  private readonly ownWrites: Array<{ workspaceId: string; path: string; at: number }> = [];

  constructor(private readonly deps: DesignAppSaveWatcherDeps) {
    this.watchFn = deps.watch ?? defaultWatch;
    this.listDirectory = deps.listDirectory ?? defaultListDirectory;
    this.pinFolder = deps.pinFolder ?? (deps.platform === "linux" ? linuxPinFolder : null);
    this.now = deps.now ?? Date.now;
  }

  /** Reconciles the open watches for `workspaceId` from both running app servers and running board servers. */
  private async reconcile(workspaceId: string, reopenedKeys: ReadonlySet<string>): Promise<void> {
    if (!this.deps.enabled()) {
      this.forgetWorkspace(workspaceId);
      return;
    }
    const prefix = `${workspaceId}\u0000`;
    const activeKeys = new Set<string>();
    for (const key of this.runningApps.keys()) if (key.startsWith(prefix)) activeKeys.add(key);
    for (const key of this.runningBoards.keys()) if (key.startsWith(prefix)) activeKeys.add(key);

    const opening: Promise<void>[] = [];
    for (const key of activeKeys) {
      const appInfo = this.runningApps.get(key);
      const boardInfo = this.runningBoards.get(key);
      const appRoot = key.slice(prefix.length);
      const mock = appInfo?.mock === true;
      const since = appInfo?.since ?? boardInfo?.since ?? 0;
      const hasOpen = this.apps.has(key);
      if (!hasOpen || reopenedKeys.has(key)) {
        this.close(key);
        opening.push(this.open(workspaceId, appRoot, mock, since, boardInfo !== undefined));
      }
    }
    for (const [key, watch] of [...this.apps]) {
      if (watch.workspaceId === workspaceId && !activeKeys.has(key)) {
        this.close(key);
      }
    }
    await Promise.all(opening);
  }

  /** Feeds an app status snapshot: opens an app's watch when a run starts and closes it when neither app nor board runs (S181's edges). */
  async sync(snapshot: Pick<DesignAppsSnapshot, "workspaceId" | "apps">): Promise<void> {
    const { workspaceId } = snapshot;
    if (!this.deps.enabled()) {
      this.forgetWorkspace(workspaceId);
      return;
    }
    const reopened = new Set<string>();
    const seen = new Set<string>();
    for (const app of snapshot.apps) {
      const key = keyOf(workspaceId, app.appRoot);
      seen.add(key);
      const before = this.phases.get(key);
      this.phases.set(key, app.phase);
      if (app.phase !== "running") {
        this.runningApps.delete(key);
        continue;
      }
      this.runningApps.set(key, { mock: app.mock === true, since: app.since });
      if (before !== "running") reopened.add(key);
    }
    // An app the snapshot no longer lists isn't running.
    for (const key of [...this.phases.keys()]) {
      if (key.startsWith(`${workspaceId}\u0000`) && !seen.has(key)) {
        this.phases.delete(key);
        this.runningApps.delete(key);
      }
    }
    await this.reconcile(workspaceId, reopened);
  }

  /** 6a: feeds a component board status snapshot so an app root is watched while its board server runs too (even if the app server is stopped). */
  async syncBoards(snapshot: Pick<DesignBoardSnapshot, "workspaceId" | "boards">): Promise<void> {
    const { workspaceId } = snapshot;
    if (!this.deps.enabled()) {
      this.forgetWorkspace(workspaceId);
      return;
    }
    const reopened = new Set<string>();
    const seen = new Set<string>();
    for (const board of snapshot.boards) {
      const key = keyOf(workspaceId, board.appRoot);
      seen.add(key);
      const wasRunning = this.runningBoards.has(key);
      if (board.phase !== "running") {
        this.runningBoards.delete(key);
        continue;
      }
      this.runningBoards.set(key, { since: board.since });
      if (!wasRunning) reopened.add(key);
    }
    for (const key of [...this.runningBoards.keys()]) {
      if (key.startsWith(`${workspaceId}\u0000`) && !seen.has(key)) {
        this.runningBoards.delete(key);
      }
    }
    await this.reconcile(workspaceId, reopened);
  }

  noteOwnWrite(workspaceId: string, relativePath: string): void {
    const at = this.now();
    this.pruneOwnWrites(at);
    this.ownWrites.push({ workspaceId, path: relativePath.replace(/\\/gu, "/"), at });
  }

  forgetWorkspace(workspaceId: string): void {
    const prefix = `${workspaceId}\u0000`;
    for (const key of [...this.phases.keys()]) if (key.startsWith(prefix)) this.phases.delete(key);
    for (const key of [...this.runningApps.keys()])
      if (key.startsWith(prefix)) this.runningApps.delete(key);
    for (const key of [...this.runningBoards.keys()])
      if (key.startsWith(prefix)) this.runningBoards.delete(key);
    for (const [key, app] of [...this.apps]) if (app.workspaceId === workspaceId) this.close(key);
    for (let index = this.ownWrites.length - 1; index >= 0; index -= 1)
      if (this.ownWrites[index]!.workspaceId === workspaceId) this.ownWrites.splice(index, 1);
  }

  closeAll(): void {
    this.phases.clear();
    this.runningApps.clear();
    this.runningBoards.clear();
    for (const key of [...this.apps.keys()]) this.close(key);
    this.ownWrites.length = 0;
  }

  private pruneOwnWrites(now: number): void {
    while (
      this.ownWrites.length > 0 &&
      now - this.ownWrites[0]!.at > APP_SAVE_WATCH_LIMITS.ownWriteMs
    )
      this.ownWrites.shift();
  }

  private close(key: string): void {
    // A later open's generation wins, so a slow walk for this one stops.
    this.generations.set(key, (this.generations.get(key) ?? 0) + 1);
    this.off.delete(key);
    const app = this.apps.get(key);
    if (!app) return;
    this.apps.delete(key);
    this.shut(app);
  }

  private shut(app: AppWatch): void {
    app.closed = true;
    for (const folder of app.folders.values()) {
      try {
        folder.handle.close();
      } catch {
        // Already closed.
      }
    }
    app.folders.clear();
    if (app.burst) {
      if (app.burst.quiet) clearTimeout(app.burst.quiet);
      if (app.burst.cap) clearTimeout(app.burst.cap);
      app.burst = null;
    }
  }

  /** Closes the app's whole watch for this run and logs `code` once (S150). */
  private giveUp(app: AppWatch, code: string): void {
    if (!app.logged) {
      app.logged = true;
      this.deps.log(`save-watch-${code}`);
      const key = keyOf(app.workspaceId, app.appRoot);
      // S314: kept for the run, so a canvas that wasn't on screen can ask.
      if (this.apps.get(key) === app)
        this.off.set(key, { workspaceId: app.workspaceId, appRoot: app.appRoot, since: app.since });
      this.deps.onStopped?.({
        workspaceId: app.workspaceId,
        appRoot: app.appRoot,
        since: app.since,
      });
    }
    this.shut(app);
  }

  /** S314/S325: this workspace's running apps whose save watch gave up in their current run, with that run's `since`. */
  stoppedApps(workspaceId: string): Array<{ appRoot: string; since: number }> {
    return [...this.off.values()]
      .filter((entry) => entry.workspaceId === workspaceId)
      .map(({ appRoot, since }) => ({ appRoot, since }));
  }

  private async open(
    workspaceId: string,
    appRoot: string,
    mock: boolean,
    since: number,
    includeCanvasSetup = false,
  ): Promise<void> {
    const key = keyOf(workspaceId, appRoot);
    const generation = this.generations.get(key) ?? 0;
    const current = () => !app.closed && this.generations.get(key) === generation;
    const app: AppWatch = {
      workspaceId,
      appRoot,
      generation,
      since,
      roots: [],
      folders: new Map(),
      burst: null,
      closed: false,
      logged: false,
    };
    this.apps.set(key, app);
    try {
      // S314: a running app whose folder can't be resolved or held gives up out loud, like a cap.
      const workspace = await this.deps.workspaceRoot(workspaceId);
      if (!current()) return;
      if (!workspace) {
        this.giveUp(app, "workspace");
        return;
      }
      const workspaceReal = await fs.realpath(workspace);
      const root = await confinedFolder(workspaceReal, appRoot);
      if (!current()) return;
      if (refusal(root)) {
        this.giveUp(app, root.refused);
        return;
      }
      const candidates: Root[] = [root];
      const explicitSetupRoots: Root[] = [];
      if (includeCanvasSetup) {
        // 6a (m5, m-D): watch confined `.aiden/canvas` in the app root (and workspace root for nested apps)
        // when present so edits to `.aiden/canvas/setup.*` fire DesignAppSaved on both macOS and Linux.
        const setupRelatives =
          appRoot === "."
            ? [".aiden/canvas"]
            : [joinRelative(appRoot, ".aiden/canvas"), ".aiden/canvas"];
        for (const setupRel of setupRelatives) {
          const confined = await confinedFolder(workspaceReal, setupRel);
          if (!current()) return;
          if (!refusal(confined)) {
            explicitSetupRoots.push(confined);
          }
        }
      }
      if (mock) {
        const aliases = (await this.deps.readMockAliases(root.absolute)).slice(
          0,
          APP_SAVE_WATCH_LIMITS.aliases,
        );
        for (const alias of aliases) {
          if (!current()) return;
          if (aliasPathShapeRefused(alias) || aliasTargetRefused(alias)) continue;
          const confined = await confinedFolder(workspaceReal, alias);
          if (!current()) return;
          // An alias that names no folder to watch is skipped as S174 says; one that couldn't be checked ends the watch.
          if (refusal(confined)) {
            if (confined.config) continue;
            this.giveUp(app, confined.refused);
            return;
          }
          // The workspace root itself is never an alias.
          if (confined.relative !== ".") candidates.push(confined);
        }
      }
      if (!current()) return;
      // Watch each folder once: a root inside another root is left out, the
      // app's own folder too when an alias holds it. Shallowest first; on a tie the app's folder leads.
      const depth = (root: Root) => (root.relative === "." ? 0 : root.relative.split("/").length);
      const ordered = candidates
        .map((root, index) => ({ root, index }))
        .sort((a, b) => depth(a.root) - depth(b.root) || a.index - b.index)
        .map(({ root }) => root);
      for (const candidate of ordered) {
        if (app.roots.some((kept) => isInsideRelative(kept.relative, candidate.relative))) continue;
        app.roots.push(candidate);
      }
      // On Linux non-recursive walks skip `.aiden`, so explicit `.aiden/canvas` roots must be kept even when inside an ancestor root.
      // On macOS/Windows recursive watches cover `.aiden/canvas` inside an already-watched root, so only add those outside existing roots.
      for (const setupRoot of explicitSetupRoots) {
        if (this.deps.platform === "linux") {
          if (!app.roots.some((kept) => kept.relative === setupRoot.relative))
            app.roots.push(setupRoot);
        } else if (!app.roots.some((kept) => isInsideRelative(kept.relative, setupRoot.relative))) {
          app.roots.push(setupRoot);
        }
      }
      if (this.deps.platform === "linux") {
        for (const kept of app.roots) {
          if (!(await this.walk(app, current, kept.absolute, kept.relative, 0))) return;
        }
      } else {
        for (const kept of app.roots)
          if (!this.watchFolder(app, kept.absolute, kept.relative, 0, true)) return;
      }
    } catch (error) {
      if (current()) this.giveUp(app, codeOf(error));
    } finally {
      // Closed meanwhile: nothing it opened stays open.
      if (!current()) this.shut(app);
    }
  }

  /** Watches `absolute` and every folder below it on Linux; false when the app's watch closed. */
  private async walk(
    app: AppWatch,
    current: () => boolean,
    absolute: string,
    relative: string,
    depth: number,
  ): Promise<boolean> {
    const queue: Array<{ absolute: string; relative: string; depth: number }> = [
      { absolute, relative, depth },
    ];
    while (queue.length > 0) {
      // A failed listing skips its folder, so check here too: a closed app opens nothing.
      if (!current()) return false;
      const next = queue.shift()!;
      if (app.folders.has(next.absolute)) continue;
      if (app.folders.size >= APP_SAVE_WATCH_LIMITS.folders) {
        this.giveUp(app, "cap");
        return false;
      }
      // Hold the folder itself, not its path: what is watched and listed is the folder
      // whose real path is the one expected, never a link swapped in since its parent was listed.
      // S310/S311: a folder that went away or became a link since it was listed is skipped;
      // anything else (EMFILE, ENFILE, EACCES, …), or a root that can't be held, ends the app's watch like a cap.
      let pinned: PinnedFolder | null = null;
      if (this.pinFolder) {
        const root = next.depth === 0;
        try {
          pinned = await this.pinFolder(next.absolute);
        } catch (error) {
          if (!current()) return false;
          const code = codeOf(error);
          if (root || !PIN_RACE_CODES.has(code)) {
            this.giveUp(app, code);
            return false;
          }
          continue;
        }
        if (!current() || pinned.real !== next.absolute) {
          await pinned.close().catch(() => undefined);
          if (!current()) return false;
          if (root) {
            this.giveUp(app, "moved");
            return false;
          }
          continue;
        }
      }
      const reach = pinned?.watchPath ?? next.absolute;
      let entries: DirectoryEntry[] | null = null;
      try {
        if (!this.watchFolder(app, next.absolute, next.relative, next.depth, false, reach))
          return false;
        if (next.depth >= APP_SAVE_WATCH_LIMITS.depth) continue;
        entries = await this.listDirectory(reach).catch(() => null);
      } finally {
        await pinned?.close().catch(() => undefined);
      }
      if (!current()) return false;
      if (entries === null) continue;
      for (const entry of entries) {
        if (!entry.isDirectory || entry.isSymbolicLink) continue;
        const childRelative = joinRelative(next.relative, entry.name);
        if (appSaveExcluded(childRelative)) continue;
        queue.push({
          absolute: path.join(next.absolute, entry.name),
          relative: childRelative,
          depth: next.depth + 1,
        });
      }
    }
    return true;
  }

  private watchFolder(
    app: AppWatch,
    absolute: string,
    relative: string,
    depth: number,
    recursive: boolean,
    reach = absolute,
  ): boolean {
    if (app.closed) return false;
    let handle: WatchHandle;
    try {
      handle = this.watchFn(reach, { recursive, persistent: false }, (event, filename) =>
        this.event(app, absolute, relative, depth, event, filename),
      );
    } catch (error) {
      this.giveUp(app, codeOf(error));
      return false;
    }
    handle.on("error", (error) => void this.watchError(app, absolute, error));
    app.folders.set(absolute, { absolute, relative, depth, handle });
    return true;
  }

  private async watchError(app: AppWatch, absolute: string, error: unknown): Promise<void> {
    if (app.closed) return;
    if (this.deps.platform !== "linux") {
      this.giveUp(app, codeOf(error));
      return;
    }
    // A folder that is gone gives its slot back (S175); anything else ends the app's watch.
    const gone = await fs.lstat(absolute).then(
      (stat) => !stat.isDirectory() || stat.isSymbolicLink(),
      () => true,
    );
    if (app.closed) return;
    if (gone) {
      this.release(app, absolute);
      return;
    }
    this.giveUp(app, codeOf(error));
  }

  private release(app: AppWatch, absolute: string): void {
    for (const [folder, entry] of [...app.folders]) {
      if (folder === absolute || folder.startsWith(`${absolute}${path.sep}`)) {
        try {
          entry.handle.close();
        } catch {
          // Already closed.
        }
        app.folders.delete(folder);
      }
    }
  }

  private event(
    app: AppWatch,
    absolute: string,
    relative: string,
    depth: number,
    event: string,
    filename: string | null,
  ): void {
    if (app.closed) return;
    const name = filename === null ? null : filename.replace(/\\/gu, "/");
    const changed = name === null ? relative : joinRelative(relative, name);
    if (name !== null && appSaveExcluded(changed)) return;
    if (this.deps.platform === "linux" && name !== null && event === "rename")
      void this.followRename(app, absolute, name, changed, depth);
    this.note(app, name === null ? null : changed);
  }

  /** Linux: a new folder adds its subtree; a gone one releases its watches (S175). */
  private async followRename(
    app: AppWatch,
    parent: string,
    name: string,
    relative: string,
    depth: number,
  ): Promise<void> {
    if (name.includes("/")) return;
    const absolute = path.join(parent, name);
    let stat;
    try {
      stat = await fs.lstat(absolute);
    } catch {
      this.release(app, absolute);
      return;
    }
    if (app.closed || stat.isSymbolicLink() || !stat.isDirectory() || app.folders.has(absolute))
      return;
    if (depth + 1 > APP_SAVE_WATCH_LIMITS.depth) return;
    const key = keyOf(app.workspaceId, app.appRoot);
    const current = () => !app.closed && this.generations.get(key) === app.generation;
    try {
      await this.walk(app, current, absolute, relative, depth + 1);
    } finally {
      // Closed meanwhile: nothing this walk opened stays open.
      if (!current()) this.shut(app);
    }
  }

  private note(app: AppWatch, changed: string | null): void {
    const now = this.now();
    if (!app.burst) {
      app.burst = { first: now, paths: [], quiet: null, cap: null };
      app.burst.cap = setTimeout(() => this.flush(app), APP_SAVE_WATCH_LIMITS.capMs);
    }
    const burst = app.burst;
    if (changed !== null && !burst.paths.includes(changed) && burst.paths.length < 1000)
      burst.paths.push(changed);
    if (burst.quiet) clearTimeout(burst.quiet);
    burst.quiet = setTimeout(() => this.flush(app), APP_SAVE_WATCH_LIMITS.quietMs);
  }

  private flush(app: AppWatch): void {
    const burst = app.burst;
    if (!burst || app.closed) return;
    if (burst.quiet) clearTimeout(burst.quiet);
    if (burst.cap) clearTimeout(burst.cap);
    app.burst = null;
    const now = this.now();
    this.pruneOwnWrites(now);
    // Matched at the flush, so a write whose event came first still counts (S175).
    const own = this.ownWrites.filter(
      (write) => write.workspaceId === app.workspaceId && burst.paths.includes(write.path),
    );
    const saved: DesignAppSaved = {
      workspaceId: app.workspaceId,
      appRoot: app.appRoot,
      elapsedMs: Math.min(2300, Math.max(0, Math.round(now - burst.first))),
    };
    if (own.length > 0) {
      const latest = own.reduce((a, b) => (b.at >= a.at ? b : a));
      // One clean line within the contract's cap: a long or odd name never drops the save (S152).
      const name = pageText(latest.path.split("/").pop() ?? "", DESIGN_APP_SAVED_LIMITS.name) ?? "";
      if (name) saved.own = { name, count: new Set(own.map((write) => write.path)).size };
    }
    this.deps.onSaved(saved);
  }
}

export function codeOf(error: unknown): string {
  const code = error && typeof error === "object" ? (error as { code?: unknown }).code : undefined;
  return typeof code === "string" && /^[A-Z0-9_]{1,24}$/u.test(code) ? code : "error";
}
