// Design mode's component card board servers (design mode v2 Phase 6a, S393,
// S394, S406–S409, S411, S412, m7, m-G, R3 note 4).
//
// One loopback-only Vite dev server per `(workspaceId, appRoot)`, started ONLY
// on explicit user/agent action (never on design-mode entry), gated by its own
// `kind: "board"` consent card persisted in `app-records.ts`, supervised via
// `backgroundJobs.startDesign`, with per-workspace userData cache keyed by
// `sha256(workspaceId)` so `forgetWorkspace` cleans it even if the repo folder
// is already deleted. Never emits `design_app_started` (m7).

import { createHash } from "node:crypto";
import { mkdir, rm, writeFile } from "node:fs/promises";
import path from "node:path";
import {
  type DesignAppLogs,
  type DesignAppPhase,
  type DesignAppProblem,
  type DesignBoardSnapshot,
  type DesignBoardStatus,
  type FrameworkId,
} from "../../../../renderer/shared/design-app.js";
import {
  BackgroundJobLimitError,
  type DesignJobView,
} from "../../follow-through/background-jobs.js";
import type { WorkspaceMutationGate } from "../../workspace-mutation-gate.js";
import {
  boardConsentKey,
  isDesktopOwner,
  type DesignAppConsent,
  type DesignAppConsentOwner,
} from "../app-server/app-consent.js";
import { exposedSockets, lastLines, launchEnvironment } from "../app-server/app-launch-core.js";
import type { DesignAppRecords } from "../app-server/app-records.js";
import { FRAMEWORKS, type DetectedApp, type WebAppDetection } from "../app-server/app-server-core.js";
import {
  DESIGN_APP_EXPOSURE_FAILURES,
  DESIGN_APP_LOG_MAX_BYTES,
  DESIGN_APP_POLL_RUNNING_MS,
  DESIGN_APP_POLL_STARTING_MS,
  DESIGN_APP_PRESENCE_GRACE_MS,
  type DesignAppJobs,
  type DesignWorkspace,
} from "../app-server/app-server-main.js";
import { boardDirsUnchanged, type BoardSurfaceProblem, type BoardSurfaceRead } from "./board-fingerprint.js";
import type { BoardRuntimeResult } from "./board-runtime.js";

const BOARD_READY_TIMEOUT_MS = 60_000;
const BOARD_FALLBACK_PORT = 5174;
const TAIL_LINES = 20;
const TAIL_CHARS = 2_000;

/** Per-workspace userData cache root keyed by `sha256(workspaceId)` so `forgetWorkspace` works even if the folder is gone (m-G, R3 note 4). */
export function workspaceBoardCacheDir(userDataDir: string, workspaceId: string): string {
  const wsHash = createHash("sha256").update(workspaceId).digest("hex").slice(0, 16);
  return path.join(userDataDir, "design-board-cache", wsHash);
}

/** Per-app cache dir inside `workspaceBoardCacheDir`. */
export function appBoardCacheDir(userDataDir: string, workspaceId: string, appRoot: string): string {
  const appHash = createHash("sha256").update(appRoot).digest("hex").slice(0, 16);
  return path.join(workspaceBoardCacheDir(userDataDir, workspaceId), appHash);
}

export interface DesignBoardServersDeps {
  jobs: DesignAppJobs;
  onJobChange(listener: (view: DesignJobView) => void): () => void;
  detect(workspaceRoot: string): Promise<WebAppDetection>;
  resolveRuntime(workspaceRoot: string, app: DetectedApp): Promise<BoardRuntimeResult>;
  fingerprint(workspaceRoot: string, appRoot: string): Promise<BoardSurfaceRead | BoardSurfaceProblem>;
  discoverSetup(workspaceRoot: string, appRoot: string): Promise<{ setupFile?: string; setupError?: "board-setup-duplicate-react"; entries?: string[] }>;
  dirsUnchanged?(dirs: BoardSurfaceRead["dirs"]): Promise<boolean>;
  records: DesignAppRecords;
  choosePort(input: { sticky?: number; fallback: number }): Promise<number>;
  consent: Pick<DesignAppConsent, "request" | "forgetDecline" | "closeAll" | "isDeclined">;
  views: { visible(workspaceId: string): number; onPresence(listener: (workspaceId: string, visibleCount: number) => void): () => void };
  workspace(workspaceId: string): Promise<DesignWorkspace | undefined>;
  gate: Pick<WorkspaceMutationGate, "admit">;
  recoveryReady: Promise<boolean>;
  launchEnv(): { env: NodeJS.ProcessEnv; providerKeys: Iterable<string> };
  userDataDir(): string;
  runnerPath(): string;
  enabled?(): boolean;
  platform?: NodeJS.Platform;
  now?(): number;
  timers?: { set(fn: () => void, ms: number): unknown; clear(handle: unknown): void };
  clearToolchainCache?(): void;
  onStoppedOrigin?(origin: string): void;
}

export interface BoardOriginInfo {
  workspaceId: string;
  appRoot: string;
  server: "board";
}

export interface DesignBoardServers {
  snapshot(workspaceId: string): Promise<DesignBoardSnapshot>;
  statusOf(workspaceId: string, appRoot: string): DesignBoardStatus | undefined;
  start(input: {
    chatId: string;
    workspaceId: string;
    appRoot: string;
    by: "person" | "aiden";
    owner?: DesignAppConsentOwner;
    signal?: AbortSignal;
  }): Promise<DesignBoardStatus>;
  stop(workspaceId: string, appRoot: string): Promise<DesignBoardStatus>;
  restart(input: {
    chatId: string;
    workspaceId: string;
    appRoot: string;
    by: "person" | "aiden";
    owner?: DesignAppConsentOwner;
    signal?: AbortSignal;
  }): Promise<DesignBoardStatus>;
  retry(input: {
    chatId: string;
    workspaceId: string;
    appRoot: string;
    owner?: DesignAppConsentOwner;
    signal?: AbortSignal;
  }): Promise<DesignBoardStatus>;
  logs(workspaceId: string, appRoot: string, options?: { after?: number; maxBytes?: number }): Promise<DesignAppLogs>;
  /** Running board origin lookup (M5, S408). Returns undefined once stopped. */
  boardForOrigin(origin: string): BoardOriginInfo | undefined;
  /** True for any board origin started during this session, even after stopping (S29, M5). */
  isBoardOrigin(origin: string): boolean;
  /** Running board roots for save-watch syncing (m5). */
  runningRoots(workspaceId: string): Array<{ appRoot: string; since: number }>;
  onChange(listener: (snapshot: DesignBoardSnapshot) => void): () => void;
  onStatus(listener: (snapshot: DesignBoardSnapshot) => void): () => void;
  forgetWorkspace(workspaceId: string): Promise<void>;
  stopAll(): Promise<void>;
  dispose(): void;
}

type BoardState = {
  workspaceId: string;
  appRoot: string;
  framework?: FrameworkId;
  frameworkLabel?: string;
  phase: DesignAppPhase;
  since: number;
  origin?: string;
  port?: number;
  startedBy?: "person" | "aiden";
  exitCode?: number | null;
  signal?: string;
  tail?: string;
  problem?: DesignAppProblem;
  revision: number;
  jobId?: string;
  configFile?: string;
  exposureFailures: number;
  pendingStart?: Promise<DesignBoardStatus>;
};

const keyOf = (workspaceId: string, appRoot: string) => `${workspaceId}\u0000${appRoot}`;

function boardFrameworkLabel(app: Pick<DetectedApp, "framework" | "mock">): string {
  if (app.mock) return "Design app";
  return FRAMEWORKS.find((spec) => spec.id === app.framework)?.label ?? "Vite";
}

function parseReadyOrigin(tail: string): { origin: string; port: number } | null {
  const lines = tail.split(/\r?\n/u);
  for (let i = lines.length - 1; i >= 0; i -= 1) {
    const line = lines[i] ?? "";
    const marker = "AIDEN_BOARD_READY ";
    const at = line.indexOf(marker);
    if (at >= 0) {
      try {
        const parsed = JSON.parse(line.slice(at + marker.length)) as { origin?: unknown; port?: unknown };
        if (typeof parsed.origin === "string" && typeof parsed.port === "number" && parsed.origin.startsWith("http://127.0.0.1:")) {
          return { origin: parsed.origin, port: parsed.port };
        }
      } catch {
        // ignore malformed line
      }
    }
  }
  return null;
}

function parseBoardError(tail: string): DesignAppProblem | null {
  const lines = tail.split(/\r?\n/u);
  for (let i = lines.length - 1; i >= 0; i -= 1) {
    const line = lines[i] ?? "";
    const marker = "AIDEN_BOARD_ERROR ";
    const at = line.indexOf(marker);
    if (at >= 0) {
      try {
        const parsed = JSON.parse(line.slice(at + marker.length)) as { problem?: unknown; reason?: unknown };
        if (parsed.problem === "board-config-refused") {
          return { problem: "board-config-refused", ...(typeof parsed.reason === "string" ? { reason: parsed.reason } : {}) };
        }
      } catch {
        // ignore
      }
    }
  }
  return null;
}

export function createDesignBoardServers(deps: DesignBoardServersDeps): DesignBoardServers {
  const now = deps.now ?? Date.now;
  const timers = deps.timers ?? {
    set: (fn, ms) => {
      const handle = setTimeout(fn, ms);
      (handle as { unref?: () => void }).unref?.();
      return handle;
    },
    clear: (handle) => clearTimeout(handle as ReturnType<typeof setTimeout>),
  };
  const platform = deps.platform ?? process.platform;
  const enabled = deps.enabled ?? (() => true);
  const dirsUnchanged = deps.dirsUnchanged ?? boardDirsUnchanged;

  const boards = new Map<string, BoardState>();
  const sessionOrigins = new Set<string>();
  const listeners = new Set<(snapshot: DesignBoardSnapshot) => void>();
  const presenceTimers = new Map<string, unknown>();
  let pollTimer: unknown = null;
  let polling = false;
  let disposed = false;

  const toPublic = (s: BoardState): DesignBoardStatus => ({
    workspaceId: s.workspaceId,
    appRoot: s.appRoot,
    ...(s.framework ? { framework: s.framework } : {}),
    ...(s.frameworkLabel ? { frameworkLabel: s.frameworkLabel } : {}),
    phase: s.phase,
    since: s.since,
    ...(s.origin ? { origin: s.origin } : {}),
    ...(s.port !== undefined ? { port: s.port } : {}),
    ...(s.startedBy ? { startedBy: s.startedBy } : {}),
    ...(s.exitCode !== undefined ? { exitCode: s.exitCode } : {}),
    ...(s.signal ? { signal: s.signal } : {}),
    ...(s.tail ? { tail: s.tail } : {}),
    ...(s.problem ? { problem: s.problem } : {}),
    runtime: "app-vite",
    revision: s.revision,
  });

  const snapshotOf = (workspaceId: string): DesignBoardSnapshot => ({
    workspaceId,
    boards: [...boards.values()].filter((b) => b.workspaceId === workspaceId).map(toPublic),
  });

  const emit = (workspaceId: string) => {
    const snap = snapshotOf(workspaceId);
    for (const listener of listeners) listener(snap);
  };

  const getOrCreate = (workspaceId: string, appRoot: string): BoardState => {
    const key = keyOf(workspaceId, appRoot);
    let state = boards.get(key);
    if (!state) {
      state = { workspaceId, appRoot, phase: "stopped", since: now(), revision: 0, exposureFailures: 0 };
      boards.set(key, state);
    }
    return state;
  };

  const setState = (state: BoardState, patch: Partial<BoardState>): DesignBoardStatus => {
    Object.assign(state, patch);
    state.revision += 1;
    if (patch.phase !== undefined) state.since = now();
    if (state.origin) sessionOrigins.add(state.origin);
    emit(state.workspaceId);
    schedulePoll();
    return toPublic(state);
  };

  const cleanupConfigFile = async (state: BoardState) => {
    if (!state.configFile) return;
    const file = state.configFile;
    state.configFile = undefined;
    await rm(file, { force: true }).catch(() => undefined);
  };

  const stopOne = async (state: BoardState, reason?: DesignAppProblem): Promise<DesignBoardStatus> => {
    const jobId = state.jobId;
    const prevOrigin = state.origin;
    state.jobId = undefined;
    await cleanupConfigFile(state);
    if (jobId) {
      await deps.jobs.stopDesign(jobId).catch(() => undefined);
    }
    if (prevOrigin) deps.onStoppedOrigin?.(prevOrigin);
    return setState(state, {
      phase: reason ? "crashed" : "stopped",
      origin: undefined,
      port: undefined,
      problem: reason,
      exposureFailures: 0,
    });
  };

  const schedulePoll = () => {
    if (disposed) return;
    const active = [...boards.values()].filter((b) => (b.phase === "starting" || b.phase === "running") && b.jobId);
    if (active.length === 0) {
      if (pollTimer !== null) {
        timers.clear(pollTimer);
        pollTimer = null;
      }
      return;
    }
    if (pollTimer !== null) return;
    const interval = active.some((b) => b.phase === "starting") ? DESIGN_APP_POLL_STARTING_MS : DESIGN_APP_POLL_RUNNING_MS;
    pollTimer = timers.set(() => {
      pollTimer = null;
      void runPoll();
    }, interval);
  };

  const runPoll = async () => {
    if (disposed || polling) return;
    polling = true;
    try {
      const active = [...boards.values()].filter((b) => (b.phase === "starting" || b.phase === "running") && b.jobId);
      if (active.length === 0) return;
      const jobIds = active.map((b) => b.jobId!);
      const socketsMap = await deps.jobs.designSockets(jobIds);
      for (const state of active) {
        if (!state.jobId) continue;
        const sock = socketsMap.get(state.jobId);
        if (!sock || !sock.ok) {
          state.exposureFailures += 1;
          if (state.exposureFailures >= DESIGN_APP_EXPOSURE_FAILURES) {
            await stopOne(state, { problem: "exposure-unknown" });
          }
          continue;
        }
        state.exposureFailures = 0;
        const exposed = exposedSockets(sock.sockets);
        if (exposed.length > 0) {
          await stopOne(state, { problem: "exposed" });
        }
      }
    } finally {
      polling = false;
      schedulePoll();
    }
  };

  const unsubJobs = deps.onJobChange((view) => {
    const state = [...boards.values()].find((b) => b.jobId === view.id);
    if (!state) return;
    if (view.state !== "running") {
      const rawTail = deps.jobs.designTail(view.id);
      const tail = lastLines(rawTail, TAIL_LINES, TAIL_CHARS);
      const parsedProblem = parseBoardError(rawTail);
      const prevOrigin = state.origin;
      state.jobId = undefined;
      void cleanupConfigFile(state);
      if (prevOrigin) deps.onStoppedOrigin?.(prevOrigin);
      setState(state, {
        phase: "crashed",
        origin: undefined,
        port: undefined,
        exitCode: view.exitCode ?? null,
        tail,
        problem: parsedProblem ?? state.problem,
      });
    }
  });

  const unsubPresence = deps.views.onPresence((workspaceId, visibleCount) => {
    const existing = presenceTimers.get(workspaceId);
    if (existing !== undefined) {
      timers.clear(existing);
      presenceTimers.delete(workspaceId);
    }
    if (visibleCount > 0) return;
    const hasRunning = [...boards.values()].some(
      (b) => b.workspaceId === workspaceId && (b.phase === "running" || b.phase === "starting"),
    );
    if (!hasRunning) return;
    const handle = timers.set(() => {
      presenceTimers.delete(workspaceId);
      if (deps.views.visible(workspaceId) > 0) return;
      for (const state of [...boards.values()]) {
        if (state.workspaceId === workspaceId && (state.phase === "running" || state.phase === "starting")) {
          void stopOne(state);
        }
      }
    }, DESIGN_APP_PRESENCE_GRACE_MS);
    presenceTimers.set(workspaceId, handle);
  });

  const doStart = async (input: {
    chatId: string;
    workspaceId: string;
    appRoot: string;
    by: "person" | "aiden";
    owner?: DesignAppConsentOwner;
    signal?: AbortSignal;
  }): Promise<DesignBoardStatus> => {
    const state = getOrCreate(input.workspaceId, input.appRoot);

    const refuse = (problem: DesignAppProblem): DesignBoardStatus =>
      setState(state, { phase: "stopped", origin: undefined, port: undefined, problem });

    if (!enabled() || (platform !== "darwin" && platform !== "linux")) return refuse({ problem: "unavailable" });
    if (!(await deps.recoveryReady)) return refuse({ problem: "recovery-failed" });

    const ws = await deps.workspace(input.workspaceId);
    if (!ws?.path || ws.permission === "none" || ws.permission === "read-only") return refuse({ problem: "no-access" });

    const detection = await deps.detect(ws.path);
    const app = detection.apps.find((entry) => entry.root === input.appRoot);
    if (!app) return refuse({ problem: "not-web" });
    const fwLabel = boardFrameworkLabel(app);
    state.framework = app.framework;
    state.frameworkLabel = fwLabel;

    // Pre-card runtime + Node + setup checks (S407, S409, S412)
    const runtime = await deps.resolveRuntime(ws.path, app);
    if (!runtime.ok) {
      const { ok: _ok, ...problem } = runtime;
      return refuse(problem);
    }

    const setupInfo = await deps.discoverSetup(ws.path, input.appRoot);
    if (setupInfo.setupError) return refuse({ problem: setupInfo.setupError });

    const surface = await deps.fingerprint(ws.path, input.appRoot);
    if ("problem" in surface) return refuse(surface);

    const consentKey = boardConsentKey(input.workspaceId, input.appRoot);
    if (input.by === "person") deps.consent.forgetDecline(consentKey);

    const existingConsent = await deps.records.boardConsentOf(input.workspaceId, input.appRoot);
    const needsConsent = !existingConsent || existingConsent.fingerprint !== surface.fingerprint;
    if (needsConsent) {
      const isRemoteOwner = input.owner?.kind === "remote";
      if (!isDesktopOwner(input.owner)) {
        return refuse({ problem: isRemoteOwner ? "desktop-only" : "consent-unavailable" });
      }
      setState(state, { phase: "consent", problem: undefined });
      const answer = await deps.consent.request({
        key: consentKey,
        by: input.by,
        owner: input.owner,
        signal: input.signal,
        request: {
          kind: "board",
          chatId: input.chatId,
          workspaceId: input.workspaceId,
          appRoot: input.appRoot,
          ...(surface.packageName ? { packageName: surface.packageName } : {}),
          frameworkLabel: fwLabel,
          reason: existingConsent ? "changed" : "first",
          runtime: "app-vite",
          runCommand: `node design-board-runner.mjs (Vite ${runtime.viteMajor})`,
          launchFiles: surface.launchFiles,
        },
      });
      if (answer === "decline") return refuse({ problem: "consent-declined" });
      if (answer === "unanswered") return refuse({ problem: "consent-unanswered" });
      if (answer === "unavailable") return refuse({ problem: "consent-unavailable" });

      // Re-hash before persisting approval (S26 / TOCTOU)
      const currentSurface = await deps.fingerprint(ws.path, input.appRoot);
      if ("problem" in currentSurface) return refuse(currentSurface);
      const saved = await deps.records.approveBoardShown(
        input.workspaceId,
        input.appRoot,
        { runtime: "app-vite", installShown: false },
        surface.fingerprint,
        currentSurface.fingerprint,
      );
      if (!saved) return refuse({ problem: "interrupted" });
    }

    if (!(await dirsUnchanged(surface.dirs))) return refuse({ problem: "interrupted" });

    let admission: { signal: AbortSignal; release(): void };
    try {
      admission = deps.gate.admit(input.workspaceId);
    } catch {
      return refuse({ problem: "no-access" });
    }

    try {
      const sticky = await deps.records.boardPortOf(input.workspaceId, input.appRoot);
      const port = await deps.choosePort({ sticky, fallback: BOARD_FALLBACK_PORT });

      const cacheDir = appBoardCacheDir(deps.userDataDir(), input.workspaceId, input.appRoot);
      await mkdir(cacheDir, { recursive: true, mode: 0o700 });
      const configFile = path.join(cacheDir, `board-config-${now()}.json`);
      await writeFile(
        configFile,
        JSON.stringify({
          workspaceRoot: ws.path,
          appRoot: surface.dirs.app,
          cacheDir,
          viteEntry: runtime.viteEntry,
          viteMajor: runtime.viteMajor,
          port,
          ...(setupInfo.setupFile ? { setupFile: setupInfo.setupFile } : {}),
          ...(setupInfo.entries ? { entries: setupInfo.entries } : {}),
        }),
        { mode: 0o600 },
      );
      state.configFile = configFile;

      const { env: baseEnv, providerKeys } = deps.launchEnv();
      const env = launchEnvironment(baseEnv, { binDirs: [path.dirname(runtime.node)], providerKeys, platform });
      setState(state, { phase: "starting", startedBy: input.by, problem: undefined, tail: undefined, exitCode: undefined });

      let job: DesignJobView;
      try {
        job = deps.jobs.startDesign({
          workspaceId: input.workspaceId,
          appRoot: input.appRoot,
          cwd: surface.dirs.app,
          argv: { file: runtime.node, args: [deps.runnerPath(), "--config", configFile] },
          display: `node design-board-runner.mjs (Vite ${runtime.viteMajor})`,
          description: `Component board (${input.appRoot})`,
          env,
        });
      } catch (error) {
        await cleanupConfigFile(state);
        if (error instanceof BackgroundJobLimitError) return refuse({ problem: "job-limit" });
        throw error;
      }
      state.jobId = job.id;

      // Poll tail & sockets until ready, crashed, or timeout
      const deadline = now() + BOARD_READY_TIMEOUT_MS;
      while (now() <= deadline) {
        if (input.signal?.aborted) {
          await stopOne(state);
          return toPublic(state);
        }
        const currentJob = deps.jobs.getDesign(job.id);
        const rawTail = deps.jobs.designTail(job.id);
        if (!currentJob || currentJob.state !== "running") {
          const errProb = parseBoardError(rawTail);
          return setState(state, {
            phase: "crashed",
            exitCode: currentJob?.exitCode ?? null,
            tail: lastLines(rawTail, TAIL_LINES, TAIL_CHARS),
            problem: errProb ?? undefined,
          });
        }
        const ready = parseReadyOrigin(rawTail);
        if (ready) {
          const sockMap = await deps.jobs.designSockets([job.id]);
          const sock = sockMap.get(job.id);
          if (sock?.ok && exposedSockets(sock.sockets).length > 0) {
            return await stopOne(state, { problem: "exposed" });
          }
          await deps.records.setBoardPort(input.workspaceId, input.appRoot, ready.port);
          // m7: deliberately NEVER emits `design_app_started`.
          return setState(state, {
            phase: "running",
            origin: ready.origin,
            port: ready.port,
            problem: undefined,
            exposureFailures: 0,
          });
        }
        await new Promise<void>((resolve) => {
          timers.set(resolve, 50);
        });
      }

      const tail = lastLines(deps.jobs.designTail(job.id), TAIL_LINES, TAIL_CHARS);
      await stopOne(state, { problem: "not-ready", tail });
      return toPublic(state);
    } finally {
      admission.release();
    }
  };

  return {
    async snapshot(workspaceId) {
      // Never auto-starts on snapshot read (S411).
      return snapshotOf(workspaceId);
    },
    statusOf(workspaceId, appRoot) {
      const s = boards.get(keyOf(workspaceId, appRoot));
      return s ? toPublic(s) : undefined;
    },
    async start(input) {
      const state = getOrCreate(input.workspaceId, input.appRoot);
      if (state.phase === "running" && state.origin) return toPublic(state);
      if (state.pendingStart) return state.pendingStart;
      const run = doStart(input).finally(() => {
        state.pendingStart = undefined;
      });
      state.pendingStart = run;
      return run;
    },
    async stop(workspaceId, appRoot) {
      const state = getOrCreate(workspaceId, appRoot);
      return stopOne(state);
    },
    async restart(input) {
      const state = getOrCreate(input.workspaceId, input.appRoot);
      await stopOne(state);
      return this.start(input);
    },
    async retry(input) {
      deps.clearToolchainCache?.();
      return this.start({ ...input, by: "person" });
    },
    async logs(workspaceId, appRoot, options = {}) {
      const state = boards.get(keyOf(workspaceId, appRoot));
      if (!state?.jobId) return { text: "", from: 0, next: 0, end: 0, truncated: false };
      const maxBytes = Math.min(DESIGN_APP_LOG_MAX_BYTES, Math.max(1, options.maxBytes ?? DESIGN_APP_LOG_MAX_BYTES));
      const read = await deps.jobs.readDesignLog(state.jobId, { after: Math.max(0, options.after ?? 0), maxBytes });
      return { run: state.jobId, ...read };
    },
    boardForOrigin(origin) {
      for (const state of boards.values()) {
        if (state.phase === "running" && state.origin === origin) {
          return { workspaceId: state.workspaceId, appRoot: state.appRoot, server: "board" };
        }
      }
      return undefined;
    },
    isBoardOrigin(origin) {
      return sessionOrigins.has(origin);
    },
    runningRoots(workspaceId) {
      return [...boards.values()]
        .filter((b) => b.workspaceId === workspaceId && b.phase === "running")
        .map((b) => ({ appRoot: b.appRoot, since: b.since }));
    },
    onChange(listener) {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    onStatus(listener) {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    async forgetWorkspace(workspaceId) {
      const timer = presenceTimers.get(workspaceId);
      if (timer !== undefined) {
        timers.clear(timer);
        presenceTimers.delete(workspaceId);
      }
      deps.consent.closeAll(`${workspaceId}\0`);
      for (const [key, state] of [...boards.entries()]) {
        if (state.workspaceId !== workspaceId) continue;
        await stopOne(state);
        boards.delete(key);
      }
      await deps.records.forgetWorkspace(workspaceId);
      // m-G, R3 note 4: keyed by hash(workspaceId), so cleanup works even if workspace folder is gone.
      await rm(workspaceBoardCacheDir(deps.userDataDir(), workspaceId), { recursive: true, force: true }).catch(() => undefined);
    },
    async stopAll() {
      for (const timer of presenceTimers.values()) timers.clear(timer);
      presenceTimers.clear();
      for (const state of [...boards.values()]) {
        if (state.phase === "running" || state.phase === "starting") await stopOne(state);
      }
    },
    dispose() {
      disposed = true;
      unsubJobs();
      unsubPresence();
      if (pollTimer !== null) {
        timers.clear(pollTimer);
        pollTimer = null;
      }
      for (const timer of presenceTimers.values()) timers.clear(timer);
      presenceTimers.clear();
    },
  };
}
