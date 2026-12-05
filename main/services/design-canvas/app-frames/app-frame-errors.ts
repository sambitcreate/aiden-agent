// Live app frames' errors for canvas_read (design mode v2 Phase 4b, S162,
// S181), in main and in memory only. Each mounted frame reports its page or
// load error through `designCanvas:appFrameError`; the handler resolves the
// page's `at` itself and stores only the resolved source.
//
// - At most 200 entries per workspace, oldest first out.
// - A run is the span an app stays `running` (S181). Its start and end, seen
//   in `designAppServers.onStatus`, drop that app root's entries; a report
//   while the app isn't running is dropped.
// - A read whose frame changed route drops the entry, as does `retain` for
//   frames no longer on the canvas, and a reported `null`.

import type {
  DesignAppsSnapshot,
  DesignBoardSnapshot,
} from "../../../../renderer/shared/design-app.js";
import { APP_FRAME_ERROR_LIMITS } from "../../../../renderer/shared/design-canvas/app-frame-errors.js";

export type StoredFrameError = {
  origin: "page" | "load";
  message: string;
  /** Main's resolution of the page's `at`: `path` or `path:line`, as in chips. */
  source?: string;
  more?: number;
  /** Store-only: the app root whose runs clear it. */
  appRoot: string;
};

type Entry = { route: string; server: "app" | "board"; error: StoredFrameError };

export class DesignAppFrameErrors {
  private readonly entries = new Map<string, Map<string, Entry>>();
  /** The current run of each running app, by `workspaceId\nappRoot`. */
  private readonly runs = new Map<string, number>();
  /** 6a: the current run of each running component board, by `workspaceId\nappRoot`. */
  private readonly boardRuns = new Map<string, number>();
  private runCount = 0;

  report(
    workspaceId: string,
    frameId: string,
    entry: { route: string; error: StoredFrameError | null; server: "app" | "board" },
  ): void {
    const frames = this.entries.get(workspaceId);
    if (entry.error === null) {
      frames?.delete(frameId);
      return;
    }
    const { server } = entry;
    const run =
      server === "board"
        ? this.boardRunOf(workspaceId, entry.error.appRoot)
        : this.runOf(workspaceId, entry.error.appRoot);
    if (run === null) return;
    const kept = frames ?? new Map<string, Entry>();
    kept.delete(frameId);
    kept.set(frameId, { route: entry.route, server, error: entry.error });
    while (kept.size > APP_FRAME_ERROR_LIMITS.perWorkspace) kept.delete(kept.keys().next().value!);
    this.entries.set(workspaceId, kept);
  }

  errorFor(
    workspaceId: string,
    frame: { id: string; route?: string },
  ): StoredFrameError | undefined {
    const frames = this.entries.get(workspaceId);
    const entry = frames?.get(frame.id);
    if (!entry) return undefined;
    if (entry.route !== (frame.route ?? "/")) {
      frames!.delete(frame.id);
      return undefined;
    }
    return entry.error;
  }

  /** Drops the entries of frames no longer on the workspace's canvas. */
  retain(workspaceId: string, frameIds: ReadonlySet<string>): void {
    const frames = this.entries.get(workspaceId);
    if (!frames) return;
    for (const id of [...frames.keys()]) if (!frameIds.has(id)) frames.delete(id);
  }

  syncStatus(snapshot: Pick<DesignAppsSnapshot, "workspaceId" | "apps">): void {
    const { workspaceId } = snapshot;
    const runningNow = new Set(
      snapshot.apps.filter((app) => app.phase === "running").map((app) => app.appRoot),
    );
    for (const key of [...this.runs.keys()]) {
      const [owner, appRoot] = key.split("\n") as [string, string];
      if (owner !== workspaceId || runningNow.has(appRoot)) continue;
      this.runs.delete(key);
      this.dropRoot(workspaceId, appRoot, "app");
    }
    for (const appRoot of runningNow) {
      const key = `${workspaceId}\n${appRoot}`;
      if (this.runs.has(key)) continue;
      this.runs.set(key, (this.runCount += 1));
      this.dropRoot(workspaceId, appRoot, "app");
    }
  }

  /** 6a: tracks component board runs so component card errors clear when a board stops or restarts. */
  syncBoardStatus(snapshot: Pick<DesignBoardSnapshot, "workspaceId" | "boards">): void {
    const { workspaceId } = snapshot;
    const runningNow = new Set(
      snapshot.boards.filter((board) => board.phase === "running").map((board) => board.appRoot),
    );
    for (const key of [...this.boardRuns.keys()]) {
      const [owner, appRoot] = key.split("\n") as [string, string];
      if (owner !== workspaceId || runningNow.has(appRoot)) continue;
      this.boardRuns.delete(key);
      this.dropRoot(workspaceId, appRoot, "board");
    }
    for (const appRoot of runningNow) {
      const key = `${workspaceId}\n${appRoot}`;
      if (this.boardRuns.has(key)) continue;
      this.boardRuns.set(key, (this.runCount += 1));
      this.dropRoot(workspaceId, appRoot, "board");
    }
  }

  /** The app root's current run, or null while it isn't running (S181's stale-resolve check). */
  runOf(workspaceId: string, appRoot: string): number | null {
    return this.runs.get(`${workspaceId}\n${appRoot}`) ?? null;
  }

  /** 6a: the component board's current run, or null while it isn't running. */
  boardRunOf(workspaceId: string, appRoot: string): number | null {
    return this.boardRuns.get(`${workspaceId}\n${appRoot}`) ?? null;
  }

  forgetWorkspace(workspaceId: string): void {
    this.entries.delete(workspaceId);
    for (const key of [...this.runs.keys()])
      if (key.startsWith(`${workspaceId}\n`)) this.runs.delete(key);
    for (const key of [...this.boardRuns.keys()])
      if (key.startsWith(`${workspaceId}\n`)) this.boardRuns.delete(key);
  }

  private dropRoot(workspaceId: string, appRoot: string, server?: "app" | "board"): void {
    const frames = this.entries.get(workspaceId);
    if (!frames) return;
    for (const [id, entry] of [...frames]) {
      if (entry.error.appRoot !== appRoot) continue;
      if (server !== undefined && entry.server !== server) continue;
      frames.delete(id);
    }
  }
}
