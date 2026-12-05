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
  type DesignBoardRuntime,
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
import {
  FRAMEWORKS,
  type DetectedApp,
  type WebAppDetection,
} from "../app-server/app-server-core.js";
import {
  DESIGN_APP_EXPOSURE_FAILURES,
  DESIGN_APP_LOG_MAX_BYTES,
  DESIGN_APP_POLL_RUNNING_MS,
  DESIGN_APP_POLL_STARTING_MS,
  DESIGN_APP_PRESENCE_GRACE_MS,
  type DesignAppJobs,
  type DesignWorkspace,
} from "../app-server/app-server-main.js";
import {
  boardDirsUnchanged,
  type BoardSurfaceOptions,
  type BoardSurfaceProblem,
  type BoardSurfaceRead,
} from "./board-fingerprint.js";
import type { BoardRuntimeResult } from "./board-runtime.js";
import {
  BUNDLED_RUNTIME_INSTALL_COMMAND,
  installBundledBoardRuntime,
  isBundledRuntimeReady,
  type BundledRunnerSpec,
  type BundledRuntimeInstallResult,
  type BundledRuntimeReadyResult,
  type InstallBundledBoardRuntimeInput,
} from "./board-runtime-install.js";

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
export function appBoardCacheDir(
  userDataDir: string,
  workspaceId: string,
  appRoot: string,
): string {
  const appHash = createHash("sha256").update(appRoot).digest("hex").slice(0, 16);
  return path.join(workspaceBoardCacheDir(userDataDir, workspaceId), appHash);
}

export interface DesignBoardServersDeps {
  jobs: DesignAppJobs;
  onJobChange(listener: (view: DesignJobView) => void): () => void;
  detect(workspaceRoot: string): Promise<WebAppDetection>;
  resolveRuntime(workspaceRoot: string, app: DetectedApp): Promise<BoardRuntimeResult>;
  fingerprint(
    workspaceRoot: string,
    appRoot: string,
    options?: BoardSurfaceOptions,
  ): Promise<BoardSurfaceRead | BoardSurfaceProblem>;
  discoverSetup(
    workspaceRoot: string,
    appRoot: string,
  ): Promise<{
    setupFile?: string;
    setupError?: "board-setup-duplicate-react";
    entries?: string[];
  }>;
  dirsUnchanged?(dirs: BoardSurfaceRead["dirs"]): Promise<boolean>;
  installBundledRuntime?(
    input: InstallBundledBoardRuntimeInput,
  ): Promise<BundledRuntimeInstallResult>;
  verifyBundledRuntimeReady?(
    runtimeDir: string,
    spec: Pick<BundledRunnerSpec, "lockHash" | "viteVersion" | "pluginReactVersion">,
    options: { isPackaged: boolean },
  ): Promise<BundledRuntimeReadyResult>;
  cancelRuntimeInstalls?(): void;
  isPackaged?: boolean;
  records: DesignAppRecords;
  choosePort(input: { sticky?: number; fallback: number }): Promise<number>;
  consent: Pick<DesignAppConsent, "request" | "forgetDecline" | "closeAll" | "isDeclined">;
  views: {
    visible(workspaceId: string): number;
    onPresence(listener: (workspaceId: string, visibleCount: number) => void): () => void;
  };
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
  logs(
    workspaceId: string,
    appRoot: string,
    options?: { after?: number; maxBytes?: number },
  ): Promise<DesignAppLogs>;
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
  runtime: DesignBoardRuntime;
  runtimeLockHash?: string;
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
  lastJobId?: string;
  configFile?: string;
  exposureFailures: number;
  pendingStart?: Promise<DesignBoardStatus>;
  attemptAbort?: AbortController;
  forgotten?: boolean;
};

const keyOf = (workspaceId: string, appRoot: string) => `${workspaceId}\u0000${appRoot}`;

function boardFrameworkLabel(app: Pick<DetectedApp, "framework" | "mock">): string {
  if (app.mock) return "Design app";
  return FRAMEWORKS.find((spec) => spec.id === app.framework)?.label ?? "Vite";
}

function parseReadyOrigin(
  tail: string,
  expectedPort: number,
): { origin: string; port: number } | null {
  const lines = tail.split(/\r?\n/u);
  for (let i = lines.length - 1; i >= 0; i -= 1) {
    const line = lines[i] ?? "";
    const marker = "AIDEN_BOARD_READY ";
    const at = line.indexOf(marker);
    if (at >= 0) {
      try {
        const parsed = JSON.parse(line.slice(at + marker.length)) as {
          origin?: unknown;
          port?: unknown;
        };
        if (
          typeof parsed.origin === "string" &&
          typeof parsed.port === "number" &&
          Number.isInteger(parsed.port) &&
          parsed.port > 0 &&
          parsed.port <= 65_535 &&
          (expectedPort <= 0 || parsed.port === expectedPort) &&
          parsed.origin === `http://127.0.0.1:${parsed.port}`
        ) {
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
        const parsed = JSON.parse(line.slice(at + marker.length)) as {
          problem?: unknown;
          reason?: unknown;
        };
        if (
          parsed.problem === "board-config-refused" ||
          parsed.problem === "board-config-load-failed"
        ) {
          return {
            problem: parsed.problem,
            ...(typeof parsed.reason === "string" ? { reason: parsed.reason } : {}),
          };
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
    set: (fn, ms) => setTimeout(fn, ms),
    clear: (handle) => clearTimeout(handle as ReturnType<typeof setTimeout>),
  };
  const unrefIfHandle = (handle: unknown) => {
    (handle as { unref?: () => void } | null | undefined)?.unref?.();
    return handle;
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
    runtime: s.runtime,
    revision: s.revision,
  });

  const inUseRuntimeHashes = (): ReadonlySet<string> => {
    const hashes = new Set<string>();
    for (const s of boards.values()) {
      if (
        s.runtime === "bundled-vite" &&
        s.runtimeLockHash &&
        (s.phase === "running" || s.phase === "starting" || s.phase === "installing")
      ) {
        hashes.add(s.runtimeLockHash);
      }
    }
    return hashes;
  };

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
      state = {
        workspaceId,
        appRoot,
        runtime: "app-vite",
        phase: "stopped",
        since: now(),
        revision: 0,
        exposureFailures: 0,
      };
      boards.set(key, state);
    }
    return state;
  };

  const setState = (state: BoardState, patch: Partial<BoardState>): DesignBoardStatus => {
    Object.assign(state, patch);
    state.revision += 1;
    if (patch.phase !== undefined) state.since = now();
    if (state.origin) sessionOrigins.add(state.origin);
    if (!state.forgotten) emit(state.workspaceId);
    schedulePoll();
    return toPublic(state);
  };

  const cleanupConfigFile = async (state: BoardState) => {
    if (!state.configFile) return;
    const file = state.configFile;
    state.configFile = undefined;
    await rm(file, { force: true }).catch(() => undefined);
  };

  const stopOne = async (
    state: BoardState,
    reason?: DesignAppProblem,
  ): Promise<DesignBoardStatus> => {
    // M6 + m1-R2: aborting `attemptAbort` cancels any in-flight start or consent card
    // via its AbortSignal without wiping remembered "Not now" declines (`closeAll` stays in `forgetWorkspace`).
    state.attemptAbort?.abort();
    const jobId = state.jobId;
    if (jobId) state.lastJobId = jobId;
    state.jobId = undefined;
    await cleanupConfigFile(state);
    if (jobId) {
      await deps.jobs.stopDesign(jobId).catch(() => undefined);
    }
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
    const active = [...boards.values()].filter(
      (b) => (b.phase === "starting" || b.phase === "running") && b.jobId,
    );
    if (active.length === 0) {
      if (pollTimer !== null) {
        timers.clear(pollTimer);
        pollTimer = null;
      }
      return;
    }
    if (pollTimer !== null) return;
    const interval = active.some((b) => b.phase === "starting")
      ? DESIGN_APP_POLL_STARTING_MS
      : DESIGN_APP_POLL_RUNNING_MS;
    pollTimer = unrefIfHandle(
      timers.set(() => {
        pollTimer = null;
        void runPoll();
      }, interval),
    );
  };

  const runPoll = async () => {
    if (disposed || polling) return;
    polling = true;
    try {
      const active = [...boards.values()].filter(
        (b) => (b.phase === "starting" || b.phase === "running") && b.jobId,
      );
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
      state.lastJobId = state.jobId;
      state.jobId = undefined;
      void cleanupConfigFile(state);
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
    const handle = unrefIfHandle(
      timers.set(() => {
        presenceTimers.delete(workspaceId);
        if (deps.views.visible(workspaceId) > 0) return;
        for (const state of [...boards.values()]) {
          if (
            state.workspaceId === workspaceId &&
            (state.phase === "running" || state.phase === "starting")
          ) {
            void stopOne(state);
          }
        }
      }, DESIGN_APP_PRESENCE_GRACE_MS),
    );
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
    const attempt = new AbortController();
    state.attemptAbort = attempt;

    const onExternalAbort = () => attempt.abort();
    if (input.signal?.aborted) attempt.abort();
    else input.signal?.addEventListener("abort", onExternalAbort, { once: true });

    const aborted = () => attempt.signal.aborted || state.forgotten === true || disposed;
    const refuse = (problem: DesignAppProblem): DesignBoardStatus =>
      aborted()
        ? toPublic(state)
        : setState(state, { phase: "stopped", origin: undefined, port: undefined, problem });

    try {
      if (!enabled() || (platform !== "darwin" && platform !== "linux"))
        return refuse({ problem: "unavailable" });
      // Main M3 (D5): desktop-only check MUST run BEFORE stored board consent so a remote/missing owner can never start a board.
      const isRemoteOwner = input.owner?.kind === "remote";
      if (!isDesktopOwner(input.owner)) {
        return refuse({ problem: isRemoteOwner ? "desktop-only" : "consent-unavailable" });
      }
      if (!(await deps.recoveryReady)) return refuse({ problem: "recovery-failed" });
      if (aborted()) return toPublic(state);

      const ws = await deps.workspace(input.workspaceId);
      if (aborted()) return toPublic(state);
      if (!ws?.path || ws.permission === "none" || ws.permission === "read-only")
        return refuse({ problem: "no-access" });

      const detection = await deps.detect(ws.path);
      if (aborted()) return toPublic(state);
      const app = detection.apps.find((entry) => entry.root === input.appRoot);
      if (!app) return refuse({ problem: "not-web" });
      const fwLabel = boardFrameworkLabel(app);
      state.framework = app.framework;
      state.frameworkLabel = fwLabel;

      // Pre-card runtime + Node + setup checks (S407, S409, S412, S422–S424)
      const runtime = await deps.resolveRuntime(ws.path, app);
      if (aborted()) return toPublic(state);
      if (!runtime.ok) {
        const { ok: _ok, ...problem } = runtime;
        return refuse(problem);
      }

      state.runtime = runtime.runtime;
      state.runtimeLockHash =
        runtime.runtime === "bundled-vite" ? runtime.spec.lockHash : undefined;

      const setupInfo = await deps.discoverSetup(ws.path, input.appRoot);
      if (aborted()) return toPublic(state);
      if (setupInfo.setupError) return refuse({ problem: setupInfo.setupError });

      const surfaceOptions: BoardSurfaceOptions = {
        runtime: runtime.runtime,
        ...(runtime.runtime === "bundled-vite" ? { bundledLockHash: runtime.spec.lockHash } : {}),
      };
      const surface = await deps.fingerprint(ws.path, input.appRoot, surfaceOptions);
      if (aborted()) return toPublic(state);
      if ("problem" in surface) return refuse(surface);

      const consentKey = boardConsentKey(input.workspaceId, input.appRoot);
      if (input.by === "person") deps.consent.forgetDecline(consentKey);

      const existingConsent = await deps.records.boardConsentOf(input.workspaceId, input.appRoot);
      if (aborted()) return toPublic(state);

      // M1: whenever a bundled runtime install is needed, ALWAYS prompt with installCommand + packages.
      const showInstall = runtime.runtime === "bundled-vite" && runtime.needsInstall;
      const needsConsent =
        showInstall ||
        !existingConsent ||
        existingConsent.fingerprint !== surface.fingerprint ||
        existingConsent.runtime !== runtime.runtime;

      const runCommandDisplay =
        runtime.runtime === "bundled-vite"
          ? `node design-board-runner.mjs (bundled Vite ${runtime.viteMajor})`
          : `node design-board-runner.mjs (Vite ${runtime.viteMajor})`;

      if (needsConsent) {
        const reason: "first" | "changed" | "install" = !existingConsent
          ? "first"
          : showInstall &&
              existingConsent.fingerprint === surface.fingerprint &&
              existingConsent.runtime === runtime.runtime
            ? "install"
            : "changed";
        setState(state, { phase: "consent", problem: undefined });
        const answer = await deps.consent.request({
          key: consentKey,
          by: input.by,
          owner: input.owner,
          signal: attempt.signal,
          request: {
            kind: "board",
            chatId: input.chatId,
            workspaceId: input.workspaceId,
            appRoot: input.appRoot,
            ...(surface.packageName ? { packageName: surface.packageName } : {}),
            frameworkLabel: fwLabel,
            reason,
            runtime: runtime.runtime,
            runCommand: runCommandDisplay,
            ...(showInstall
              ? {
                  installCommand: BUNDLED_RUNTIME_INSTALL_COMMAND,
                  packages: runtime.spec.packages,
                }
              : {}),
            launchFiles: surface.launchFiles,
          },
        });
        if (aborted()) return toPublic(state);
        if (answer === "decline") return refuse({ problem: "consent-declined" });
        if (answer === "unanswered") return refuse({ problem: "consent-unanswered" });
        if (answer === "unavailable") return refuse({ problem: "consent-unavailable" });

        // Re-hash before persisting approval (S26 / TOCTOU)
        const currentSurface = await deps.fingerprint(ws.path, input.appRoot, surfaceOptions);
        if (aborted()) return toPublic(state);
        if ("problem" in currentSurface) return refuse(currentSurface);
        const saved = await deps.records.approveBoardShown(
          input.workspaceId,
          input.appRoot,
          {
            runtime: runtime.runtime,
            installShown: showInstall || existingConsent?.installShown === true,
          },
          surface.fingerprint,
          currentSurface.fingerprint,
        );
        if (aborted()) return toPublic(state);
        if (!saved) return refuse({ problem: "interrupted" });
      }

      if (!(await dirsUnchanged(surface.dirs))) return refuse({ problem: "interrupted" });
      if (aborted()) return toPublic(state);

      let admission: { signal: AbortSignal; release(): void };
      try {
        admission = deps.gate.admit(input.workspaceId);
      } catch {
        return refuse({ problem: "no-access" });
      }

      const onAdmissionAbort = () => attempt.abort();
      if (admission.signal.aborted) attempt.abort();
      else admission.signal.addEventListener("abort", onAdmissionAbort, { once: true });

      try {
        if (aborted()) return toPublic(state);

        // M4: install bundled runtime AFTER consent & dirsUnchanged, INSIDE gate.admit, BEFORE choosePort.
        let viteEntry: string;
        let reactPluginEntry: string | undefined;
        let runtimeNodeModulesDir: string | undefined;
        let shimsDir: string | undefined;
        if (runtime.runtime === "bundled-vite") {
          shimsDir = runtime.spec.shimsDir;
          const isPackaged = deps.isPackaged ?? false;
          const verifyReady = deps.verifyBundledRuntimeReady ?? isBundledRuntimeReady;
          if (runtime.readyRuntime) {
            const stillReady = await verifyReady(runtime.runtimeDir, runtime.spec, { isPackaged });
            if (aborted()) return toPublic(state);
            if (!stillReady.ready) {
              // M1: readiness flipped after consent was skipped or shown without installCommand -> never install unprompted.
              return refuse({ problem: "interrupted" });
            }
            viteEntry = stillReady.viteEntry;
            reactPluginEntry = stillReady.reactPluginEntry;
            runtimeNodeModulesDir = stillReady.nodeModulesDir;
          } else {
            const installer = deps.installBundledRuntime ?? installBundledBoardRuntime;
            setState(state, {
              phase: "installing",
              startedBy: input.by,
              problem: undefined,
              tail: undefined,
              exitCode: undefined,
            });
            const { env: baseEnv, providerKeys } = deps.launchEnv();
            const installBinDirs = [
              path.dirname(runtime.node),
              ...(runtime.npm ? [path.dirname(runtime.npm)] : []),
            ];
            const installEnv = launchEnvironment(baseEnv, {
              binDirs: installBinDirs,
              providerKeys,
              platform,
            });
            const installed = await installer({
              userDataDir: deps.userDataDir(),
              spec: runtime.spec,
              isPackaged,
              ...(runtime.npm ? { npm: runtime.npm } : {}),
              env: installEnv,
              ...(runtime.e2eNodeModules ? { e2eNodeModules: runtime.e2eNodeModules } : {}),
              signal: attempt.signal,
              getInUseHashes: inUseRuntimeHashes,
            });
            if (aborted()) return toPublic(state);
            if (!installed.ok) {
              const { ok: _ok, ...problem } = installed;
              return refuse(problem);
            }
            viteEntry = installed.viteEntry;
            reactPluginEntry = installed.reactPluginEntry;
            runtimeNodeModulesDir = installed.nodeModulesDir;
          }
        } else {
          viteEntry = runtime.viteEntry;
        }

        const sticky = await deps.records.boardPortOf(input.workspaceId, input.appRoot);
        if (aborted()) return toPublic(state);
        const port = await deps.choosePort({ sticky, fallback: BOARD_FALLBACK_PORT });
        if (aborted()) return toPublic(state);

        const cacheDir = appBoardCacheDir(deps.userDataDir(), input.workspaceId, input.appRoot);
        await mkdir(cacheDir, { recursive: true, mode: 0o700 });
        if (aborted()) return toPublic(state);

        const configFile = path.join(cacheDir, `board-config-${now()}.json`);
        await writeFile(
          configFile,
          JSON.stringify({
            mode: runtime.runtime,
            workspaceRoot: ws.path,
            appRoot: surface.dirs.app,
            cacheDir,
            viteEntry,
            viteMajor: runtime.viteMajor,
            port,
            ...(shimsDir ? { shimsDir } : {}),
            ...(reactPluginEntry ? { reactPluginEntry } : {}),
            ...(runtimeNodeModulesDir ? { runtimeNodeModulesDir } : {}),
            ...(setupInfo.setupFile ? { setupFile: setupInfo.setupFile } : {}),
            ...(setupInfo.entries ? { entries: setupInfo.entries } : {}),
          }),
          { mode: 0o600 },
        );
        state.configFile = configFile;
        if (aborted()) {
          await cleanupConfigFile(state);
          return toPublic(state);
        }

        const { env: baseEnv, providerKeys } = deps.launchEnv();
        const env = launchEnvironment(baseEnv, {
          binDirs: [path.dirname(runtime.node)],
          providerKeys,
          platform,
        });
        setState(state, {
          phase: "starting",
          startedBy: input.by,
          problem: undefined,
          tail: undefined,
          exitCode: undefined,
        });

        let job: DesignJobView;
        try {
          job = deps.jobs.startDesign({
            workspaceId: input.workspaceId,
            appRoot: input.appRoot,
            cwd: surface.dirs.app,
            argv: { file: runtime.node, args: [deps.runnerPath(), "--config", configFile] },
            display: runCommandDisplay,
            description: `Component board (${input.appRoot})`,
            env,
          });
        } catch (error) {
          await cleanupConfigFile(state);
          if (error instanceof BackgroundJobLimitError) return refuse({ problem: "job-limit" });
          throw error;
        }
        state.jobId = job.id;
        state.lastJobId = job.id;

        if (aborted()) {
          await stopOne(state);
          return toPublic(state);
        }

        // Poll tail & sockets until ready, crashed, aborted, or timeout
        const deadline = now() + BOARD_READY_TIMEOUT_MS;
        while (now() <= deadline) {
          if (aborted() || state.jobId !== job.id) {
            if (state.jobId === job.id) await stopOne(state);
            return toPublic(state);
          }
          const currentJob = deps.jobs.getDesign(job.id);
          const rawTail = deps.jobs.designTail(job.id);
          if (!currentJob || currentJob.state !== "running") {
            if (aborted() || state.jobId !== job.id) return toPublic(state);
            const errProb = parseBoardError(rawTail);
            state.lastJobId = job.id;
            state.jobId = undefined;
            await cleanupConfigFile(state);
            return setState(state, {
              phase: "crashed",
              exitCode: currentJob?.exitCode ?? null,
              tail: lastLines(rawTail, TAIL_LINES, TAIL_CHARS),
              problem: errProb ?? undefined,
            });
          }
          // Main m2: verify AIDEN_BOARD_READY names the exact port & 127.0.0.1 origin we requested
          const ready = parseReadyOrigin(rawTail, port);
          if (ready) {
            const sockMap = await deps.jobs.designSockets([job.id]);
            if (aborted() || state.jobId !== job.id) {
              if (state.jobId === job.id) await stopOne(state);
              return toPublic(state);
            }
            const sock = sockMap.get(job.id);
            if (sock?.ok && exposedSockets(sock.sockets).length > 0) {
              return await stopOne(state, { problem: "exposed" });
            }
            await deps.records.setBoardPort(input.workspaceId, input.appRoot, ready.port);
            if (aborted() || state.jobId !== job.id) {
              if (state.jobId === job.id) await stopOne(state);
              return toPublic(state);
            }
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
            const onAbortWake = () => {
              timers.clear(handle);
              resolve();
            };
            const handle = timers.set(() => {
              attempt.signal.removeEventListener("abort", onAbortWake);
              resolve();
            }, 50);
            attempt.signal.addEventListener("abort", onAbortWake, { once: true });
          });
        }

        if (aborted() || state.jobId !== job.id) {
          if (state.jobId === job.id) await stopOne(state);
          return toPublic(state);
        }
        const tail = lastLines(deps.jobs.designTail(job.id), TAIL_LINES, TAIL_CHARS);
        await stopOne(state, { problem: "not-ready", tail });
        return toPublic(state);
      } finally {
        admission.signal.removeEventListener("abort", onAdmissionAbort);
        admission.release();
      }
    } finally {
      input.signal?.removeEventListener("abort", onExternalAbort);
      if (state.attemptAbort === attempt) state.attemptAbort = undefined;
    }
  };

  const startBoard = async (input: {
    chatId: string;
    workspaceId: string;
    appRoot: string;
    by: "person" | "aiden";
    owner?: DesignAppConsentOwner;
    signal?: AbortSignal;
  }): Promise<DesignBoardStatus> => {
    const state = getOrCreate(input.workspaceId, input.appRoot);
    if (state.phase === "running" && state.origin) return toPublic(state);
    if (state.pendingStart) return state.pendingStart;
    const run = doStart(input).finally(() => {
      if (state.pendingStart === run) state.pendingStart = undefined;
    });
    state.pendingStart = run;
    return run;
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
    start: startBoard,
    async stop(workspaceId, appRoot) {
      const state = getOrCreate(workspaceId, appRoot);
      const pending = state.pendingStart;
      const stopped = await stopOne(state);
      if (pending) await pending.catch(() => undefined);
      return toPublic(state) ?? stopped;
    },
    async restart(input) {
      const state = getOrCreate(input.workspaceId, input.appRoot);
      const pending = state.pendingStart;
      await stopOne(state);
      if (pending) await pending.catch(() => undefined);
      return startBoard(input);
    },
    async retry(input) {
      deps.clearToolchainCache?.();
      return startBoard({ ...input, by: "person" });
    },
    async logs(workspaceId, appRoot, options = {}) {
      const state = boards.get(keyOf(workspaceId, appRoot));
      const jobId = state?.jobId ?? state?.lastJobId;
      if (!jobId) return { text: "", from: 0, next: 0, end: 0, truncated: false };
      const maxBytes = Math.min(
        DESIGN_APP_LOG_MAX_BYTES,
        Math.max(1, options.maxBytes ?? DESIGN_APP_LOG_MAX_BYTES),
      );
      const read = await deps.jobs.readDesignLog(jobId, {
        after: Math.max(0, options.after ?? 0),
        maxBytes,
      });
      return { run: jobId, ...read };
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
      const matching = [...boards.entries()].filter(
        ([, state]) => state.workspaceId === workspaceId,
      );
      const pendingRuns: Array<Promise<DesignBoardStatus>> = [];
      for (const [, state] of matching) {
        state.forgotten = true;
        if (state.pendingStart) pendingRuns.push(state.pendingStart);
        await stopOne(state);
      }
      if (pendingRuns.length > 0) {
        await Promise.allSettled(pendingRuns);
      }
      for (const [key, state] of matching) {
        if (state.jobId) await stopOne(state);
        boards.delete(key);
      }
      await deps.records.forgetWorkspace(workspaceId);
      // m-G, R3 note 4: keyed by hash(workspaceId), so cleanup works even if workspace folder is gone.
      await rm(workspaceBoardCacheDir(deps.userDataDir(), workspaceId), {
        recursive: true,
        force: true,
      }).catch(() => undefined);
    },
    async stopAll() {
      deps.cancelRuntimeInstalls?.();
      for (const timer of presenceTimers.values()) timers.clear(timer);
      presenceTimers.clear();
      for (const state of [...boards.values()]) {
        if (
          state.phase === "running" ||
          state.phase === "starting" ||
          state.phase === "installing" ||
          state.phase === "consent"
        ) {
          const pending = state.pendingStart;
          await stopOne(state);
          if (pending) await pending.catch(() => undefined);
        }
      }
    },
    dispose() {
      disposed = true;
      deps.cancelRuntimeInstalls?.();
      unsubJobs();
      unsubPresence();
      for (const state of boards.values()) state.attemptAbort?.abort();
      if (pollTimer !== null) {
        timers.clear(pollTimer);
        pollTimer = null;
      }
      for (const timer of presenceTimers.values()) timers.clear(timer);
      presenceTimers.clear();
    },
  };
}
