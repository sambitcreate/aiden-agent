/**
 * Design mode's live apps (plan 2b D2–D17): one dev server per app root of a
 * workspace, started only by the person or `design_app`, after consent, on
 * 127.0.0.1 only, and stopped 60 s after the workspace's last visible canvas
 * goes.
 *
 * Every action on an app key runs through one queue; a start while one is
 * pending joins it, so the person never sees two cards for one app. Each
 * attempt holds one workspace admission until the server runs or the attempt
 * ends, and rebuilds every argv from what is on disk right before each spawn.
 * One shared poller reads every design job's sockets: every 500 ms while any
 * server is starting, every 2 s while they run, never while none does. Every
 * external effect goes through `deps`, so constructing the service, restoring
 * views and presence changes never start, probe or read anything.
 */
import path from "node:path";
import {
  type DesignAppCandidate,
  type DesignAppLogs,
  type DesignAppPhase,
  type DesignAppProblem,
  type DesignAppRunningScan,
  type DesignAppScaffoldResult,
  type DesignAppsSnapshot,
  type DesignAppStatus,
  type DesignMockKind,
  type DesignMockOffer,
  type FrameworkId,
  type PackageManagerName,
  type ToolchainProblem,
} from "../../../../renderer/shared/design-app.js";
import type { WorkspaceGatePermission } from "../../approval-gate/workspace-tool-approval.js";
import {
  BackgroundJobLimitError,
  type DesignJobView,
  type DesignLogRead,
  type StartDesignJobInput,
} from "../../follow-through/background-jobs.js";
import type { JobSockets } from "../../follow-through/listening-ports.js";
import type { WorkspaceMutationGate } from "../../workspace-mutation-gate.js";
import {
  attachRoots,
  configuredRoots,
  type CanvasConfig,
  type CanvasConfigInspection,
} from "../canvas-config.js";
import {
  attachOrigins,
  deepestRoot,
  parseAttachUrl,
  type AttachCheck,
  type AttachRecheck,
  type DesignAppAttachDeps,
} from "./app-attach.js";
import {
  attachConsentKey,
  isDesktopOwner,
  scaffoldConsentKey,
  type AttachConsentCard,
  type DesignAppConsent,
  type DesignAppConsentOwner,
  type LaunchConsentCard,
  type ScaffoldConsentCard,
} from "./app-consent.js";
import type { LaunchSurfaceProblem, LaunchSurfaceRead } from "./app-fingerprint.js";
import {
  exposedSockets,
  installOnlyAddedLockfile,
  isAddressInUse,
  lastLines,
  launchEnvironment,
  launchPlan,
  missingModuleHint,
  needsInstall,
  readyPort,
} from "./app-launch-core.js";
import type { DesignAppRecords } from "./app-records.js";
import {
  designTarget,
  FRAMEWORKS,
  installCommand,
  isSafeScriptName,
  type DetectedApp,
  type WebAppDetection,
} from "./app-server-core.js";
import type { AppToolchain } from "./app-toolchain.js";
import type { AppRouteList } from "../../../../renderer/shared/design-canvas/app-routes.js";
import { mergeRouteList, type RouteApp } from "./app-routes-core.js";
import { mockOffer, type MockConfigFile, type MockFolderState } from "./mock-app-core.js";
import type { MockDesignMd, MockWriteResult } from "./mock-app.js";
import { mockFiles } from "./mock-app.js";
import type { DesignTurnPages } from "../views.js";
import { discoverRoutes } from "./app-routes.js";

export const DESIGN_APP_PRESENCE_GRACE_MS = 60_000;
export const DESIGN_APP_READY_IDLE_MS = 120_000;
export const DESIGN_APP_READY_CAP_MS = 10 * 60_000;
export const DESIGN_APP_INSTALL_TIMEOUT_MS = 15 * 60_000;
export const DESIGN_APP_POLL_STARTING_MS = 500;
export const DESIGN_APP_POLL_RUNNING_MS = 2_000;
/** Failed socket reads in a row that stop a running server. */
export const DESIGN_APP_EXPOSURE_FAILURES = 3;
/** The most log bytes one read returns. */
export const DESIGN_APP_LOG_MAX_BYTES = 64 * 1024;
/** Ticks an attached server's holder may be gone, waiting for a re-bind, before it detaches (D9, A-M5). */
export const DESIGN_APP_REBIND_TICKS = 3;
/** Attach cards one attempt may show before it ends with attach-unreachable (D10, A-M4). */
const ATTACH_CARDS = 2;
const TAIL_LINES = 20;
const TAIL_CHARS = 2_000;

export interface DesignWorkspace {
  id: string;
  /** The workspace folder; absent for a workspace without one. */
  path?: string;
  permission: WorkspaceGatePermission;
}

export interface DesignAppJobs {
  startDesign(input: StartDesignJobInput): DesignJobView;
  stopDesign(jobId: string): Promise<DesignJobView>;
  getDesign(jobId: string): DesignJobView | undefined;
  designTail(jobId: string): string;
  /** 2c: `roots` maps `attach:<key>` to an attached server's holder pid, answered from a separate socket read (D9, B-B3). */
  designSockets(
    jobIds: readonly string[],
    roots?: ReadonlyMap<string, number>,
  ): Promise<Map<string, JobSockets>>;
  readDesignLog(
    jobId: string,
    options: { after: number; maxBytes: number },
  ): Promise<DesignLogRead>;
}

export interface DesignAppServersDeps {
  jobs: DesignAppJobs;
  onJobChange(listener: (view: DesignJobView) => void): () => void;
  detect(workspaceRoot: string): Promise<WebAppDetection>;
  readConfig(workspaceRoot: string): Promise<CanvasConfig | null>;
  saveConfigApp(
    workspaceRoot: string,
    app: { root: string; script: string },
    signal?: AbortSignal,
  ): Promise<"saved" | "unknown-version">;
  toolchain(app: DetectedApp): Promise<AppToolchain>;
  fingerprint(
    workspaceRoot: string,
    app: DetectedApp,
  ): Promise<LaunchSurfaceRead | LaunchSurfaceProblem>;
  /** Whether the folders a surface read validated are still those folders (`launchDirsUnchanged`). */
  dirsUnchanged(dirs: LaunchSurfaceRead["dirs"]): Promise<boolean>;
  records: DesignAppRecords;
  choosePort(input: { sticky?: number; fallback: number }): Promise<number>;
  osPort(): Promise<number>;
  consent: Pick<DesignAppConsent, "request" | "forgetDecline" | "closeAll" | "isDeclined">;
  views: {
    visible(workspaceId: string): number;
    onPresence(listener: (workspaceId: string, visibleCount: number) => void): () => void;
  };
  workspace(workspaceId: string): Promise<DesignWorkspace | undefined>;
  gate: Pick<WorkspaceMutationGate, "admit">;
  /** Settles true once the last session's leftover processes are reaped. */
  recoveryReady: Promise<boolean>;
  /** The base environment and the provider key names to scrub from it (D7). */
  launchEnv(): { env: NodeJS.ProcessEnv; providerKeys: Iterable<string> };
  report(event: {
    framework: FrameworkId;
    manager?: PackageManagerName;
    outcome: "running" | "crashed" | "failed";
  }): void;
  /** False when AIDEN_DESIGN_LIVE=0. */
  enabled?(): boolean;
  platform?: NodeJS.Platform;
  now?(): number;
  timers?: { set(fn: () => void, ms: number): unknown; clear(handle: unknown): void };
  log?(event: string, detail?: Record<string, unknown>): void;
  /** Shorter limits, for tests against real processes. */
  limits?: Partial<DesignAppLimits>;
  /** 2c: finding and checking the person's own servers; without it, nothing attaches. */
  attach?: DesignAppAttachDeps;
  /** 2c: Retry forgets where Node and the package managers were (D5). */
  clearToolchainCache?(): void;
  /** 3b: the route walk (S78), replaceable so tests can count it. */
  discoverRoutes?: typeof discoverRoutes;
  /**
   * 3d (S103, S104): what the design app offer reads from disk — the design-app
   * folders' states, the root's workspace patterns and canvas.json as inspected.
   * Without it, the snapshot has no `mock` field and nothing can scaffold.
   */
  mockInputs?(workspaceRoot: string): Promise<MockOfferInputs>;
  /** 3d (S102, S107, S113): writing a design app after the person's Allow. Without it, `scaffold` is unavailable. */
  scaffold?: DesignAppScaffoldDeps;
}

/** What `scaffold` writes, places and reports through; every disk and canvas effect is here. */
export interface DesignAppScaffoldDeps {
  /** The template from Aiden's bundle, read bounded (S107). */
  template(): Promise<
    { ok: true; files: ReadonlyMap<string, Buffer> } | { ok: false; problem: "template" }
  >;
  /** Main's first aiden.mock.json (S109). */
  config(
    workspaceRoot: string,
    input: {
      kind: DesignMockKind;
      source?: string;
      shell?: "electron" | "tauri";
      reactNative?: boolean;
    },
  ): Promise<MockConfigFile>;
  /** The drafted DESIGN.md pair, in memory (S110). */
  draft(workspaceRoot: string, source: string): Promise<MockDesignMd>;
  write(
    workspaceRoot: string,
    folder: string,
    files: ReadonlyMap<string, Buffer>,
    options: { admission: { signal: AbortSignal } },
  ): Promise<MockWriteResult>;
  /** E2E only, in an unpackaged build: links a prepared node_modules into the new app, so no install reaches the network. */
  afterWrite?(workspaceRoot: string, folder: string): Promise<void>;
  /**
   * The launch fingerprint the folder has when it holds exactly `files`, worked
   * out from those bytes (`writtenMockLaunchFingerprint`); null for files that
   * can't be a design app. The approval needs the disk read to match it (S107).
   */
  launchFingerprint(
    workspaceRoot: string,
    folder: string,
    files: ReadonlyMap<string, Buffer>,
  ): Promise<string | null>;
  /** DESIGN.md's roots forget the workspace's detection, so they see the new app at once (S110). */
  invalidateRoots(workspaceRoot: string): void;
  /** `/` on the canvas (S113, `placeMockHome`). */
  placeHome(input: {
    chatId: string;
    workspaceId: string;
    workspaceRoot: string;
    appRoot: string;
    by: "person" | "aiden";
    page: DesignAppScaffoldPage;
    owner?: DesignAppConsentOwner;
  }): Promise<"placed" | "already" | "refused">;
  /** `design_app_scaffolded` (S115). */
  report(event: { kind: DesignMockKind; outcome: "added" | "declined" | "failed" }): void;
  /** `design_md_drafted {source: "mock"}`: a drafted, not starter, DESIGN.md was written. */
  reportDrafted(): void;
}

/** Where `/` goes: the person's page on screen (checked by the caller), or the turn's pages (S84). */
export type DesignAppScaffoldPage =
  | { pageId: string }
  | { pages: Pick<DesignTurnPages, "resolver" | "show"> };

export type ScaffoldPhase = "card" | "writing" | "app";

type ScaffoldInFlight = {
  work: Promise<DesignAppScaffoldResult>;
  phase?: ScaffoldPhase;
  listeners: Set<(phase: ScaffoldPhase) => void>;
};

export interface DesignAppScaffoldInput {
  workspaceId: string;
  chatId: string;
  by: "person" | "aiden";
  owner?: DesignAppConsentOwner;
  permission: WorkspaceGatePermission;
  page: DesignAppScaffoldPage;
  /** The tool's wait follows these: "card" waits for the card, "writing" and "app" for the start (S102). */
  onPhase?(phase: ScaffoldPhase): void;
  /** Ends only the caller's wait: an answered card's write, install and start go on. */
  signal?: AbortSignal;
}

/** A `/` placement waiting for its app to run: it survives one failed attempt (S113). */
interface PendingHome {
  chatId: string;
  workspaceId: string;
  workspaceRoot: string;
  appRoot: string;
  by: "person" | "aiden";
  page: DesignAppScaffoldPage;
  owner?: DesignAppConsentOwner;
  /** Attempts that may still end without running before it is dropped. */
  attemptsLeft: number;
  /** Set while the scaffold that asked still waits on its own start, so it can answer with the placement. */
  onPlacing?(placing: Promise<"placed" | "already" | "refused">): void;
}

const SHELL_LABELS = { electron: "Electron", tauri: "Tauri" } as const;

/** The disk facts `mockOffer` decides from (3d). */
export interface MockOfferInputs {
  folders: ReadonlyMap<string, MockFolderState>;
  patterns: { include: string[]; exclude: string[] };
  config: CanvasConfigInspection | null;
}

/** 3b (S81): how long one app root's route walk is reused. canvas.json is read fresh on every call. */
export const DESIGN_APP_ROUTES_CACHE_MS = 5_000;

export type DesignAppRoutesResult =
  | AppRouteList
  | { error: "unknown-root" | "choose-root"; roots: string[] }
  | { error: "unavailable" };

export interface DesignAppLimits {
  readyIdleMs: number;
  readyCapMs: number;
  graceMs: number;
  installTimeoutMs: number;
}

export interface DesignAppStartInput {
  workspaceId: string;
  appRoot?: string;
  by: "person" | "aiden";
  chatId: string;
  owner?: DesignAppConsentOwner;
  permission: WorkspaceGatePermission;
  install?: boolean;
  signal?: AbortSignal;
}

export interface DesignAppChooseInput extends Omit<DesignAppStartInput, "appRoot" | "install"> {
  appRoot: string;
  script?: string;
}

interface AttemptInput {
  by: "person" | "aiden";
  chatId: string;
  owner?: DesignAppConsentOwner;
  install?: boolean;
  keepPort?: number;
  choose?: { script?: string };
  signal?: AbortSignal;
}

export interface DesignAppConnectInput {
  workspaceId: string;
  chatId: string;
  by: "person";
  owner?: DesignAppConsentOwner;
  permission: WorkspaceGatePermission;
  port: number;
  pid: number;
}

type StartOutcome =
  | { kind: "ready"; port: number }
  | { kind: "exited"; view: DesignJobView }
  | { kind: "problem"; problem: DesignAppProblem };

interface ServerWatch {
  jobId: string;
  planned: number;
  workspacePath: string;
  running: boolean;
  stopping?: boolean;
  failedReads: number;
  outputBytes: number;
  held: Array<{ address: string; port: number }>;
  idleTimer?: unknown;
  capTimer?: unknown;
  settle?: (outcome: StartOutcome) => void;
}

/**
 * An attached server (D9). It has no job, so no job path (stopDesign, halt's
 * job branch) can ever reach it: Aiden never signals a process it didn't start.
 */
interface AttachWatch {
  pid: number;
  ppid: number;
  /**
   * The holder's identity (`ProcessRow.ident`: start time and command) from
   * the check or re-bind that bound it. A pid alone isn't the process: an
   * `exec` into another program or a reused pid changes this, and the holder
   * is then lost. A same-name `exec` in place keeps it, so it is only the
   * trigger for a re-bind: the folder and job rules are re-checked every tick.
   */
  ident: string;
  port: number;
  origin: string;
  held: string[];
  workspacePath: string;
  failedLooks: number;
  /** Ticks the holder has been gone without a re-bind. */
  lostTicks: number;
  /** The holder is gone and no re-bind was found yet: its origin maps to no app (A-m3). */
  lost: boolean;
}

interface Attempt {
  controller: AbortController;
  promise: Promise<DesignAppStatus>;
  jobId?: string;
}

interface Entry {
  key: string;
  workspaceId: string;
  appRoot: string;
  status: DesignAppStatus;
  meta: Pick<
    DesignAppStatus,
    "framework" | "frameworkLabel" | "manager" | "script" | "startedBy" | "mock"
  >;
  queue: Promise<void>;
  attempt?: Attempt;
  server?: ServerWatch;
  /** 2c: the person's server this root is attached to. Never set together with `server`. */
  attached?: AttachWatch;
  /** Whether the root's latest attempt launched (`started`) or attaches (`attached`). */
  source: DesignAppStatus["source"];
  /** An `apps[].url` root's config url, display text only. */
  url?: string;
  /** A choose attempt that ended with a problem: Retry replays it (D5, B-m2). */
  lastChoose?: { script?: string };
  lastJobId?: string;
  /** The port the server last ran on, kept by restart. */
  port?: number;
  /** Counts explicit stops; a deferred choose made before one is dropped. */
  stops: number;
}

const STOP = "stop";
const GATE = "gate";

class Aborted extends Error {
  constructor() {
    super("The app's start was stopped.");
  }
}

/** How an attempt ended without running. */
class End extends Error {
  constructor(
    readonly problem: DesignAppProblem | undefined,
    readonly outcome?: "crashed" | "failed",
    readonly phase: "stopped" | "crashed" = "stopped",
    readonly extra: Partial<DesignAppStatus> = {},
  ) {
    super(problem?.problem ?? phase);
  }
}

function race<T>(promise: Promise<T>, signal: AbortSignal): Promise<T> {
  if (signal.aborted) return Promise.reject(new Aborted());
  return new Promise<T>((resolve, reject) => {
    const abort = () => reject(new Aborted());
    signal.addEventListener("abort", abort, { once: true });
    promise.then(
      (value) => {
        signal.removeEventListener("abort", abort);
        resolve(value);
      },
      (error: unknown) => {
        signal.removeEventListener("abort", abort);
        reject(error);
      },
    );
  });
}

function frameworkLabel(framework: FrameworkId | undefined): string {
  return FRAMEWORKS.find((spec) => spec.id === framework)?.label ?? "App";
}

/** 3d: a design app reads "Design app" on the chip, the cards and to Aiden; any other app, its framework. */
export const DESIGN_APP_LABEL = "Design app";
function appLabel(app: { framework?: FrameworkId; mock?: true } | undefined): string {
  return app?.mock ? DESIGN_APP_LABEL : frameworkLabel(app?.framework);
}

function defaultPort(framework: FrameworkId | undefined): number {
  return FRAMEWORKS.find((spec) => spec.id === framework)?.defaultPort ?? 5173;
}

function isIpv4Loopback(address: string): boolean {
  const bare = address.startsWith("::ffff:") ? address.slice(7) : address;
  return /^127\.\d{1,3}\.\d{1,3}\.\d{1,3}$/u.test(bare);
}

/** Loopback URL ports the server printed: the job must also hold one for it to count. */
function printedPorts(tail: string): number[] {
  const ports: number[] = [];
  for (const match of tail.matchAll(/https?:\/\/(?:127\.0\.0\.1|localhost|\[::1\]):(\d{2,5})\b/gu))
    ports.push(Number(match[1]));
  return ports.reverse();
}

const keyOf = (workspaceId: string, appRoot: string) => `${workspaceId}\0${appRoot}`;

/** A workspace a dev server may run in: it has a folder, and its access is neither none nor read-only. */
function runnable(
  workspace: DesignWorkspace | undefined,
): workspace is DesignWorkspace & { path: string } {
  return (
    !!workspace?.path && workspace.permission !== "none" && workspace.permission !== "read-only"
  );
}

export class DesignAppServers {
  private readonly entries = new Map<string, Entry>();
  /** Every stop() counts here, by key, even for a root with no entry yet, so connect can tell one landed during its checks. */
  private stopTick = 0;
  private readonly stopTicks = new Map<string, number>();
  private readonly cache = new Map<
    string,
    { detection: WebAppDetection; config: CanvasConfig | null }
  >();
  /** 3b: route walks by `<workspaceId>\0<appRoot>`, with the framework they read and when. */
  private readonly routeWalks = new Map<
    string,
    { at: number; app: RouteApp; walk: Promise<{ patterns: string[]; truncated: boolean } | null> }
  >();
  private readonly served = new Map<string, Set<string>>();
  /** 3d: each workspace's design app offer as last read, and a toolchain problem its last scaffold hit. */
  private readonly mockOffers = new Map<string, DesignMockOffer>();
  private readonly mockProblems = new Map<string, ToolchainProblem>();
  /** 3d: `/` placements waiting for their app to run, by app key. */
  private readonly homes = new Map<string, PendingHome>();
  /** 3d: one scaffold at a time per workspace; a second joins it. */
  /** The scaffold in flight per workspace, its phase so far, and every caller's phase listener. */
  private readonly scaffolds = new Map<string, ScaffoldInFlight>();
  private readonly presenceTimers = new Map<string, unknown>();
  private readonly jobWaiters = new Map<string, (view: DesignJobView) => void>();
  private readonly statusListeners = new Set<(snapshot: DesignAppsSnapshot) => void>();
  private readonly originListeners = new Set<() => void>();
  private pollTimer: unknown;
  private pollDelay = 0;
  private polling = false;
  private readonly now: () => number;
  private readonly limits: DesignAppLimits;
  private readonly timers: {
    set(fn: () => void, ms: number): unknown;
    clear(handle: unknown): void;
  };

  constructor(private readonly deps: DesignAppServersDeps) {
    this.now = deps.now ?? Date.now;
    this.limits = {
      readyIdleMs: DESIGN_APP_READY_IDLE_MS,
      readyCapMs: DESIGN_APP_READY_CAP_MS,
      graceMs: DESIGN_APP_PRESENCE_GRACE_MS,
      installTimeoutMs: DESIGN_APP_INSTALL_TIMEOUT_MS,
      ...deps.limits,
    };
    this.timers = deps.timers ?? {
      set: (fn, ms) => {
        const handle = setTimeout(fn, ms);
        handle.unref?.();
        return handle;
      },
      clear: (handle) => clearTimeout(handle as ReturnType<typeof setTimeout>),
    };
    deps.onJobChange((view) => this.jobChanged(view));
    deps.views.onPresence((workspaceId, count) => this.presence(workspaceId, count));
  }

  // ── Public API ──

  async snapshot(workspaceId: string): Promise<DesignAppsSnapshot> {
    if (this.available()) {
      const workspace = await this.deps.workspace(workspaceId);
      if (workspace?.path && workspace.permission !== "none") {
        const cached = await this.detectFor(workspace.id, workspace.path);
        await this.readMockOffer(workspace as DesignWorkspace & { path: string }, cached.detection);
      } else {
        this.cache.delete(workspaceId);
        this.mockOffers.delete(workspaceId);
      }
    }
    return this.snapshotNow(workspaceId);
  }

  /**
   * 3b (S81, S82): an app root's pages. The walk is cached for 5 s per root;
   * canvas.json is read fresh, so its `routes` and `params` show at once. With
   * no detection cached, detection runs first. One root is the default.
   */
  async routes(workspaceId: string, appRoot?: string): Promise<DesignAppRoutesResult> {
    if (!this.available()) return { error: "unavailable" };
    const workspace = await this.deps.workspace(workspaceId);
    if (!workspace?.path || workspace.permission === "none") return { error: "unavailable" };
    const cached =
      this.cache.get(workspaceId) ?? (await this.detectFor(workspace.id, workspace.path));
    const config = await this.deps.readConfig(workspace.path).catch(() => null);
    const roots = this.knownRoots(cached.detection, config);
    let root = appRoot;
    if (root === undefined) {
      if (roots.length !== 1)
        return roots.length === 0
          ? { error: "unknown-root", roots }
          : { error: "choose-root", roots };
      root = roots[0];
    } else if (!roots.includes(root)) {
      return { error: "unknown-root", roots };
    }
    const found = cached.detection.apps.find((app) => app.root === root && app.kind === "web");
    const framework = found?.framework;
    // 3d (S108): a design app's routes follow TanStack's flat-file rules, so the walk keys on the marker too.
    const routeApp: RouteApp = {
      ...(framework ? { framework } : {}),
      ...(found?.mock ? { mock: true as const } : {}),
    };
    const key = keyOf(workspaceId, root);
    let walk = this.routeWalks.get(key);
    if (
      !walk ||
      walk.app.framework !== routeApp.framework ||
      walk.app.mock !== routeApp.mock ||
      this.now() - walk.at > DESIGN_APP_ROUTES_CACHE_MS
    ) {
      const discover = this.deps.discoverRoutes ?? discoverRoutes;
      const promise = discover(workspace.path, root, routeApp).catch(() => null);
      walk = { at: this.now(), app: routeApp, walk: promise };
      this.routeWalks.set(key, walk);
    }
    const discovered = await walk.walk;
    const entry = config?.apps.find((candidate) => candidate.root === root);
    return mergeRouteList({
      appRoot: root,
      ...(framework ? { framework } : {}),
      discovered,
      ...(entry && (entry.routes || entry.params)
        ? {
            config: {
              ...(entry.routes ? { routes: entry.routes } : {}),
              ...(entry.params ? { params: entry.params } : {}),
            },
          }
        : {}),
    });
  }

  /**
   * 3d (S103): the design app offer for a workspace with no web app; none for
   * one that has a web app (a design app included: it's then the ordinary app).
   */
  /** Reads the offer again; `announce` broadcasts a changed one, so every chip shows what a scaffold just found. */
  private async readMockOffer(
    workspace: DesignWorkspace & { path: string },
    detection: WebAppDetection,
    options: { announce?: boolean } = {},
  ): Promise<DesignMockOffer | undefined> {
    const before = this.mockOffers.get(workspace.id);
    const offer = await this.readMockOfferNow(workspace, detection);
    if (options.announce && JSON.stringify(before) !== JSON.stringify(offer))
      this.emit(workspace.id);
    return offer;
  }

  private async readMockOfferNow(
    workspace: DesignWorkspace & { path: string },
    detection: WebAppDetection,
  ): Promise<DesignMockOffer | undefined> {
    const kind = designTarget(detection).kind;
    if (!this.deps.mockInputs || (kind !== "react-nonweb" && kind !== "none")) {
      this.mockOffers.delete(workspace.id);
      return undefined;
    }
    const inputs = await this.deps.mockInputs(workspace.path).catch(() => undefined);
    if (!inputs) {
      this.mockOffers.delete(workspace.id);
      return undefined;
    }
    const offer = mockOffer(
      detection,
      inputs.config,
      inputs.folders,
      inputs.patterns,
      workspace.permission === "none" || workspace.permission === "read-only"
        ? "read-only"
        : "write",
    );
    this.mockOffers.set(workspace.id, offer);
    return offer;
  }

  private forgetRouteWalks(workspaceId: string): void {
    for (const key of [...this.routeWalks.keys()])
      if (key.startsWith(`${workspaceId}\0`)) this.routeWalks.delete(key);
  }

  async start(input: DesignAppStartInput): Promise<DesignAppStatus> {
    const refusal = this.refusal(input.workspaceId, input.appRoot ?? ".", input);
    if (refusal) return refusal;
    let appRoot = input.appRoot;
    if (appRoot === undefined) {
      if (!(await this.recovered()))
        return this.statusWith(input.workspaceId, ".", { problem: "recovery-failed" });
      const workspace = await this.deps.workspace(input.workspaceId);
      if (!runnable(workspace))
        return this.statusWith(input.workspaceId, ".", { problem: "no-access" });
      const cached = await this.detectFor(workspace.id, workspace.path);
      appRoot =
        this.toggleRoots(cached.detection, cached.config)[0] ?? attachRoots(cached.config)[0]?.root;
      if (appRoot === undefined)
        return this.statusWith(input.workspaceId, ".", { problem: "not-web" });
    }
    return this.begin(this.ensure(input.workspaceId, appRoot), input);
  }

  async stop(workspaceId: string, appRoot: string): Promise<DesignAppStatus> {
    this.stopTicks.set(keyOf(workspaceId, appRoot), ++this.stopTick);
    const entry = this.entries.get(keyOf(workspaceId, appRoot));
    if (!entry) return this.statusWith(workspaceId, appRoot);
    entry.stops += 1;
    return this.enqueue(entry, async () => {
      await this.halt(entry);
      return { ...entry.status };
    });
  }

  async restart(input: DesignAppStartInput & { appRoot: string }): Promise<DesignAppStatus> {
    const refusal = this.refusal(input.workspaceId, input.appRoot, input);
    if (refusal) return refusal;
    const entry = this.ensure(input.workspaceId, input.appRoot);
    // An attached root never launches (D1): the person stops their own server.
    if (entry.attached) return { ...entry.status, problem: { problem: "already-running" } };
    const keepPort = entry.port;
    await this.stop(input.workspaceId, input.appRoot);
    return this.begin(entry, { ...input, ...(keepPort !== undefined ? { keepPort } : {}) });
  }

  async choose(input: DesignAppChooseInput): Promise<DesignAppStatus> {
    const refusal = this.refusal(input.workspaceId, input.appRoot, input);
    if (refusal) return refusal;
    const entry = this.ensure(input.workspaceId, input.appRoot);
    if (entry.attached) return { ...entry.status, problem: { problem: "already-running" } };
    return this.begin(entry, {
      ...input,
      choose: { ...(input.script !== undefined ? { script: input.script } : {}) },
    });
  }

  /**
   * D5's Retry: the right next step for how the app last ended. Main decides
   * whether to reinstall or which script to run; every 2b rule still applies.
   */
  async retry(input: DesignAppStartInput & { appRoot: string }): Promise<DesignAppStatus> {
    const refusal = this.refusal(input.workspaceId, input.appRoot, input);
    if (refusal) return refusal;
    const entry = this.entries.get(keyOf(input.workspaceId, input.appRoot));
    if (entry?.attached) return { ...entry.status };
    this.deps.clearToolchainCache?.();
    if (!entry) return this.start(input);
    if (entry.lastChoose) {
      const { install: _install, ...rest } = input;
      return this.choose({
        ...rest,
        ...(entry.lastChoose.script !== undefined ? { script: entry.lastChoose.script } : {}),
      });
    }
    const { status } = entry;
    const problem = status.problem?.problem;
    const reinstall =
      problem === "install-failed" ||
      problem === "install-timeout" ||
      (status.phase === "crashed" && missingModuleHint(status.tail ?? "") !== undefined);
    return this.restart({ ...input, ...(reinstall ? { install: true } : {}) });
  }

  /**
   * D6: the person's running servers in this workspace, read only now that
   * the person asked. Busy roots (a started server or a pending attempt) are
   * listed but not connectable.
   */
  async running(input: {
    workspaceId: string;
    owner?: DesignAppConsentOwner;
    permission: WorkspaceGatePermission;
  }): Promise<DesignAppRunningScan> {
    const refused: DesignAppRunningScan = {
      workspaceId: input.workspaceId,
      ok: false,
      incomplete: false,
      servers: [],
    };
    const attach = this.deps.attach;
    if (!attach || this.refusal(input.workspaceId, ".", input)) return refused;
    const workspace = await this.deps.workspace(input.workspaceId);
    if (!runnable(workspace)) return refused;
    const cached = await this.detectFor(workspace.id, workspace.path);
    const busyRoots = new Set(
      [...this.entries.values()]
        .filter(
          (entry) =>
            entry.workspaceId === workspace.id &&
            (entry.attempt !== undefined || entry.server !== undefined),
        )
        .map((entry) => entry.appRoot),
    );
    const scan = await attach.scan({
      workspacePath: workspace.path,
      roots: this.knownRoots(cached.detection, cached.config),
      busyRoots,
    });
    return {
      workspaceId: input.workspaceId,
      ok: scan.ok,
      incomplete: scan.ok ? scan.incomplete : false,
      servers: scan.ok ? scan.servers : [],
    };
  }

  /**
   * D8–D9: attach to the server the person picked in Connect. The pick is the
   * consent (D10), but main checks it again: the pid must still be the port's
   * holder, inside the app root, the person's, and on loopback only.
   */
  async connect(input: DesignAppConnectInput): Promise<DesignAppStatus> {
    const refusal = this.refusal(input.workspaceId, ".", input);
    if (refusal) return refusal;
    const attach = this.deps.attach;
    if (!attach) return this.statusWith(input.workspaceId, ".", { problem: "unavailable" });
    const workspace = await this.deps.workspace(input.workspaceId);
    if (!runnable(workspace))
      return this.statusWith(input.workspaceId, ".", { problem: "no-access" });
    const workspacePath = workspace.path;
    // A stop for the root asked for from here on wins, even one that lands while the checks run.
    const begun = this.stopTick;
    const first = await attach.check({
      workspacePath,
      appRoot: ".",
      port: input.port,
      pid: input.pid,
    });
    if (!first.ok) return this.statusWith(input.workspaceId, ".", { problem: first.problem });
    // A folder shortened for display can't name a root.
    if (first.folder.endsWith("…"))
      return this.statusWith(input.workspaceId, ".", { problem: "attach-not-in-app" });
    const cached = await this.detectFor(workspace.id, workspacePath);
    const appRoot = deepestRoot(this.knownRoots(cached.detection, cached.config), first.folder);
    const found =
      appRoot === "."
        ? first
        : await attach.check({ workspacePath, appRoot, port: input.port, pid: first.pid });
    if (!found.ok) return this.statusWith(input.workspaceId, appRoot, { problem: found.problem });
    const entry = this.ensure(input.workspaceId, appRoot);
    return this.enqueue(entry, async () => {
      if (entry.attempt || entry.server)
        return { ...entry.status, problem: { problem: "already-running", started: true } };
      // A stop asked for while this was checked wins.
      if ((this.stopTicks.get(entry.key) ?? 0) > begun) return { ...entry.status };
      if (entry.attached) this.detach(entry);
      const current = await this.deps.workspace(input.workspaceId);
      if (!runnable(current))
        return this.setPhase(entry, "stopped", { problem: { problem: "no-access" } });
      if (current.path !== workspacePath)
        return this.setPhase(entry, "stopped", { problem: { problem: "interrupted" } });
      entry.url = undefined;
      return this.register(entry, found, workspacePath, "person", cached.detection);
    });
  }

  /**
   * The latest run's output from `after`. A cursor that names another `run`, or
   * points past this run's end, belongs to an earlier run: the read starts at
   * this run's oldest kept byte instead, marked `truncated`.
   */
  /**
   * 3d (S102, S106, S107, S112, S113): a design app for a workspace with no
   * web app. Refusals and a missing toolchain answer before any card; the
   * card's Allow is the only way on to the write, the approval and the
   * install (`npm ci`, the network's only use). The caller's `signal` ends
   * only its own wait: an answered card's write, install and start go on.
   * One scaffold at a time per workspace; a second call joins the first.
   */
  async scaffold(input: DesignAppScaffoldInput): Promise<DesignAppScaffoldResult> {
    if (input.signal?.aborted) return { status: "problem", problem: { problem: "interrupted" } };
    // Who may scaffold, before joining one in flight, as start and connect check first.
    const refused = this.scaffoldRefusal(input);
    if (refused) return { status: "problem", problem: refused };
    let entry = this.scaffolds.get(input.workspaceId);
    if (entry) {
      // A joiner hears the phase the scaffold is at, then every later one.
      if (input.onPhase) {
        entry.listeners.add(input.onPhase);
        if (entry.phase) {
          try {
            input.onPhase(entry.phase);
          } catch {
            // A listener never changes the scaffold.
          }
        }
      }
    } else {
      const created: ScaffoldInFlight = {
        work: Promise.resolve({ status: "problem", problem: { problem: "interrupted" } }),
        listeners: new Set(input.onPhase ? [input.onPhase] : []),
      };
      const onPhase = (phase: ScaffoldPhase) => {
        created.phase = phase;
        for (const listener of created.listeners) {
          try {
            listener(phase);
          } catch {
            // A listener never changes the scaffold.
          }
        }
      };
      created.work = this.runScaffold({ ...input, onPhase }).finally(() =>
        this.scaffolds.delete(input.workspaceId),
      );
      this.scaffolds.set(input.workspaceId, created);
      entry = created;
    }
    const work = entry.work;
    const signal = input.signal;
    if (!signal) return work;
    return new Promise<DesignAppScaffoldResult>((resolve, reject) => {
      const onAbort = () => resolve({ status: "problem", problem: { problem: "interrupted" } });
      signal.addEventListener("abort", onAbort, { once: true });
      work.then(
        (result) => {
          signal.removeEventListener("abort", onAbort);
          resolve(result);
        },
        (error: unknown) => {
          signal.removeEventListener("abort", onAbort);
          reject(error);
        },
      );
    });
  }

  private scaffoldRefusal(input: DesignAppScaffoldInput): DesignAppProblem | null {
    if (!this.available() || !this.deps.scaffold || !this.deps.mockInputs)
      return { problem: "unavailable" };
    if (!isDesktopOwner(input.owner)) return { problem: "desktop-only" };
    if (input.permission === "none" || input.permission === "read-only")
      return { problem: "no-access" };
    return null;
  }

  private async runScaffold(input: DesignAppScaffoldInput): Promise<DesignAppScaffoldResult> {
    const problem = (value: DesignAppProblem): DesignAppScaffoldResult => ({
      status: "problem",
      problem: value,
    });
    const scaffold = this.deps.scaffold;
    if (!scaffold) return problem({ problem: "unavailable" });
    if (!(await this.recovered())) return problem({ problem: "recovery-failed" });
    const workspace = await this.deps.workspace(input.workspaceId);
    if (!runnable(workspace) || workspace.permission === "read-only")
      return problem({ problem: "no-access" });
    const workspacePath = workspace.path;
    // The person's own ask finds a Node installed since the last look (S112).
    if (input.by === "person") this.deps.clearToolchainCache?.();
    const cached = await this.detectFor(workspace.id, workspacePath);
    const offer = await this.readMockOffer(workspace, cached.detection, { announce: true });
    if (!offer) {
      // A workspace with a web app (a design app included) is that app's.
      const existing = designTarget(cached.detection);
      if (existing.kind === "single" && existing.app.mock)
        return {
          status: "existing",
          root: existing.app.root,
          app: this.statusWith(workspace.id, existing.app.root),
        };
      return problem({ problem: "scaffold-refused", why: "has-web-app" });
    }
    if (offer.offer === "existing")
      return {
        status: "existing",
        root: offer.folder,
        app: this.statusWith(workspace.id, offer.folder),
      };
    if (offer.offer === "refused")
      return problem({
        problem: "scaffold-refused",
        why: offer.why,
        ...(offer.folder ? { folder: offer.folder } : {}),
      });
    const kind: DesignMockKind = offer.offer;
    const folder = offer.folder;

    // Node and npm before any card (S112): the chip shows the problem, with Retry.
    const toolchain = await this.deps.toolchain(mockAppFor(folder));
    if (!toolchain.ok) {
      const { ok: _ok, ...toolchainProblem } = toolchain;
      this.mockProblems.set(workspace.id, toolchainProblem as ToolchainProblem);
      this.emit(workspace.id);
      return problem(toolchainProblem as ToolchainProblem);
    }
    if (this.mockProblems.delete(workspace.id)) this.emit(workspace.id);

    const template = await scaffold.template();
    if (!template.ok) return problem({ problem: "scaffold-failed", step: "template" });
    const card = scaffoldCard(input, workspace.id, offer, template.files);
    if (!card) return problem({ problem: "scaffold-failed", step: "template" });

    const consentKey = scaffoldConsentKey(workspace.id);
    if (input.by === "person") this.deps.consent.forgetDecline(consentKey);
    // Aiden's ask after the person's Not now gets no card, so it reports nothing (S115).
    const cardless = input.by === "aiden" && this.deps.consent.isDeclined(consentKey);
    input.onPhase?.("card");
    // The card's own wait: never the caller's signal (S102).
    const answer = await this.deps.consent.request({
      key: consentKey,
      by: input.by,
      request: card,
      ...(input.owner ? { owner: input.owner } : {}),
    });
    if (answer !== "allow") {
      if (answer === "decline" && !cardless) this.reportScaffold(kind, "declined");
      return problem({
        problem:
          answer === "decline"
            ? "consent-declined"
            : answer === "unanswered"
              ? "consent-unanswered"
              : "consent-unavailable",
      });
    }

    input.onPhase?.("writing");
    const failed = (
      step: "template" | "changed" | "write" | "verify" | "design-md",
    ): DesignAppScaffoldResult => {
      this.reportScaffold(kind, "failed");
      return problem({ problem: "scaffold-failed", step });
    };
    let admission: { signal: AbortSignal; release(): void };
    try {
      admission = this.deps.gate.admit(workspace.id);
    } catch {
      return failed("write");
    }
    let written: Extract<MockWriteResult, { ok: true }>;
    let config: MockConfigFile;
    let designMd: MockDesignMd;
    try {
      // The workspace is still there, with the same folder and write access, after the card's wait.
      const current = await this.deps.workspace(workspace.id);
      if (
        !runnable(current) ||
        current.path !== workspacePath ||
        current.permission === "read-only"
      )
        return failed("write");
      // S103 and S104 again, under the admission (S104 checks twice): the card may have
      // been open for minutes, and the workspace may have changed under it.
      const recheck = await this.detectFor(workspace.id, workspacePath);
      const again = await this.readMockOffer(current, recheck.detection, { announce: true });
      if (!again) {
        this.reportScaffold(kind, "failed");
        return problem({ problem: "scaffold-refused", why: "has-web-app" });
      }
      if (again.offer === "refused") {
        this.reportScaffold(kind, "failed");
        return problem({
          problem: "scaffold-refused",
          why: again.why,
          ...(again.folder ? { folder: again.folder } : {}),
        });
      }
      if (!sameMockOffer(offer, again)) return failed("changed");
      const source = offer.offer === "react-nonweb" ? offer.source : undefined;
      config = await scaffold.config(workspacePath, {
        kind,
        ...(source !== undefined ? { source } : {}),
        ...(offer.offer === "react-nonweb" && offer.shell ? { shell: offer.shell } : {}),
        ...(offer.offer === "react-nonweb" && offer.reactNative ? { reactNative: true } : {}),
      });
      designMd =
        source !== undefined
          ? await scaffold.draft(workspacePath, source)
          : { designMd: "starter", styleSources: [], reason: "no-tokens" };
      if (admission.signal.aborted) return failed("write");
      const files = mockFiles(template.files, config, designMd);
      const result = await scaffold.write(workspacePath, folder, files, { admission });
      if (!result.ok) return failed(result.step);
      written = result;
      await scaffold.afterWrite?.(workspacePath, folder);

      // Approve exactly what the card showed (S107), still under the admission: the
      // folder's launch files, read from disk now, must hash to what the written
      // bytes give. Anything changed or added since, a script, an rc file or a
      // config, approves nothing, and the next start asks with the launch card.
      if (admission.signal.aborted) return failed("verify");
      // A read that throws (the folder deleted, or swapped for a link out of the
      // workspace, mid-read) approves nothing and answers verify, not a rejection.
      const approved = await (async () => {
        const fresh = await this.detectFor(workspace.id, workspacePath);
        const app = this.resolveApp(fresh.detection, fresh.config, folder);
        if (!app || !app.mock) return false;
        const [surface, shown] = await Promise.all([
          this.deps.fingerprint(workspacePath, app),
          scaffold.launchFingerprint(workspacePath, folder, files),
        ]);
        if ("problem" in surface || shown === null) return false;
        return this.deps.records.approveShown(
          workspace.id,
          folder,
          { script: app.script!, installShown: true },
          shown,
          surface.fingerprint,
        );
      })().catch(() => false);
      if (!approved) return failed("verify");
    } finally {
      admission.release();
    }

    this.reportScaffold(kind, "added");
    if (designMd.designMd === "drafted") {
      try {
        scaffold.reportDrafted();
      } catch {
        // Reporting never changes the scaffold.
      }
    }
    scaffold.invalidateRoots(workspacePath);
    this.mockOffers.delete(workspace.id);
    this.deps.log?.("design-app-scaffolded", { kind, canvasConfig: written.canvasConfig });

    input.onPhase?.("app");
    const key = keyOf(workspace.id, folder);
    let placing: Promise<"placed" | "already" | "refused"> | undefined;
    const home: PendingHome = {
      chatId: input.chatId,
      workspaceId: workspace.id,
      workspaceRoot: workspacePath,
      appRoot: folder,
      by: input.by,
      page: input.page,
      ...(input.owner ? { owner: input.owner } : {}),
      attemptsLeft: 2,
      onPlacing: (started) => {
        placing = started;
      },
    };
    this.homes.set(key, home);
    const status = await this.start({
      workspaceId: workspace.id,
      appRoot: folder,
      by: input.by,
      chatId: input.chatId,
      ...(input.owner ? { owner: input.owner } : {}),
      permission: workspace.permission,
    });
    delete home.onPlacing;
    let placed: "placed" | "already" | "pending" | "none" =
      this.homes.get(key) === home ? "pending" : "none";
    if (placing) {
      const outcome = await placing;
      placed = outcome === "refused" ? "none" : outcome;
    }
    return {
      status: "scaffolded",
      root: folder,
      kind,
      app: status,
      placed,
      aliases: { ...config.aliases },
      stubs: { ...config.stubs },
      globals: [...config.globals],
      designMd: designMd.designMd,
      styleSources: [...designMd.styleSources],
    };
  }

  private reportScaffold(kind: DesignMockKind, outcome: "added" | "declined" | "failed"): void {
    try {
      this.deps.scaffold?.report({ kind, outcome });
    } catch {
      // Reporting never changes the scaffold.
    }
  }

  /** A run reached `running`: a pending `/` for it is placed now, once (S113). */
  private placePendingHome(entry: Entry): void {
    const home = this.homes.get(entry.key);
    const scaffold = this.deps.scaffold;
    if (!home || !scaffold) return;
    this.homes.delete(entry.key);
    const { attemptsLeft: _left, onPlacing, ...request } = home;
    const placing = scaffold.placeHome(request).catch((error: unknown) => {
      this.deps.log?.("design-app-home-failed", { error: String(error) });
      return "refused" as const;
    });
    onPlacing?.(placing);
  }

  /** An attempt ended without running: a pending `/` waits for one more (S113). */
  private attemptEnded(entry: Entry, status: DesignAppStatus): void {
    if (status.phase === "running") return;
    const home = this.homes.get(entry.key);
    if (!home) return;
    home.attemptsLeft -= 1;
    if (home.attemptsLeft <= 0) this.homes.delete(entry.key);
  }

  async logs(
    workspaceId: string,
    appRoot: string,
    options: { after?: number; run?: string; maxBytes: number },
  ): Promise<DesignAppLogs> {
    const entry = this.entries.get(keyOf(workspaceId, appRoot));
    // Aiden doesn't own an attached server's output (D9, B-M4).
    const jobId = entry?.attached ? undefined : entry?.lastJobId;
    if (!jobId) return { text: "", from: 0, next: 0, end: 0, truncated: false };
    const maxBytes = Math.max(0, Math.min(DESIGN_APP_LOG_MAX_BYTES, Math.floor(options.maxBytes)));
    const after = options.after ?? 0;
    if (options.run === undefined || options.run === jobId) {
      const read = await this.deps.jobs.readDesignLog(jobId, { after, maxBytes });
      if (after <= read.end) return { run: jobId, ...read };
    }
    return {
      run: jobId,
      ...(await this.deps.jobs.readDesignLog(jobId, { after: 0, maxBytes })),
      truncated: true,
    };
  }

  /** D4: the person turned design mode on; starts the configured roots together, or the single web app. Fire and forget. */
  designModeEntered(input: {
    chatId: string;
    workspaceId: string;
    owner: DesignAppConsentOwner;
  }): void {
    void (async () => {
      if (!this.available() || !isDesktopOwner(input.owner)) return;
      if (!(await this.recovered())) return;
      const workspace = await this.deps.workspace(input.workspaceId);
      if (!runnable(workspace)) return;
      const cached = await this.detectFor(workspace.id, workspace.path);
      // Every configured root starts at once, each with its own card: one waiting card never holds up the others.
      const roots = [
        ...this.toggleRoots(cached.detection, cached.config),
        // D7: url roots attach (never launch); a refused url waits for the person to fix it.
        ...attachRoots(cached.config).flatMap((root) => (root.refused ? [] : [root.root])),
      ];
      await Promise.all(
        roots.map((appRoot) =>
          this.start({
            workspaceId: workspace.id,
            appRoot,
            by: "person",
            chatId: input.chatId,
            owner: input.owner,
            permission: workspace.permission,
          }),
        ),
      );
    })().catch((error: unknown) =>
      this.deps.log?.("design-app-toggle-failed", { error: String(error) }),
    );
  }

  async forgetWorkspace(workspaceId: string): Promise<void> {
    this.clearPresence(workspaceId);
    const entries = [...this.entries.values()].filter((entry) => entry.workspaceId === workspaceId);
    let originsGo = (this.served.get(workspaceId)?.size ?? 0) > 0;
    for (const entry of entries) {
      originsGo ||= entry.server?.running === true || entry.attached !== undefined;
      await this.halt(entry, { quiet: true });
    }
    for (const entry of entries) this.entries.delete(entry.key);
    for (const key of [...this.stopTicks.keys()])
      if (key.startsWith(`${workspaceId}\0`)) this.stopTicks.delete(key);
    this.served.delete(workspaceId);
    this.cache.delete(workspaceId);
    this.forgetRouteWalks(workspaceId);
    this.mockOffers.delete(workspaceId);
    this.mockProblems.delete(workspaceId);
    for (const key of [...this.homes.keys()])
      if (key.startsWith(`${workspaceId}\0`)) this.homes.delete(key);
    this.deps.consent.closeAll(`${workspaceId}\0`);
    await this.deps.records.forgetWorkspace(workspaceId);
    if (originsGo) this.originsChanged();
    this.emit(workspaceId);
  }

  appForOrigin(origin: string): { workspaceId: string; appRoot: string } | undefined {
    const url = this.parseOrigin(origin);
    if (!url || url.protocol !== "http:") return undefined;
    const port = Number(url.port);
    const host = url.hostname;
    if (host !== "127.0.0.1" && host !== "[::1]") return undefined;
    for (const entry of this.entries.values()) {
      const attached = entry.attached;
      if (attached) {
        // While the holder is gone, whatever holds the port isn't the server that was checked (A-m3).
        if (attached.lost || attached.port !== port) continue;
        const exact =
          host === "127.0.0.1"
            ? attached.held.some(
                (address) => address === "127.0.0.1" || address === "::ffff:127.0.0.1",
              )
            : attached.held.includes("::1");
        if (exact) return { workspaceId: entry.workspaceId, appRoot: entry.appRoot };
        continue;
      }
      const watch = entry.server;
      if (!watch?.running || entry.status.port !== port) continue;
      const held = watch.held.some(
        (socket) =>
          socket.port === port &&
          (host === "127.0.0.1"
            ? socket.address === "127.0.0.1" || socket.address === "::ffff:127.0.0.1"
            : socket.address === "::1"),
      );
      if (held) return { workspaceId: entry.workspaceId, appRoot: entry.appRoot };
    }
    return undefined;
  }

  isAppOrigin(origin: string): boolean {
    const url = this.parseOrigin(origin);
    if (!url) return false;
    for (const origins of this.served.values()) if (origins.has(url.origin)) return true;
    return false;
  }

  onOriginsChanged(listener: () => void): () => void {
    this.originListeners.add(listener);
    return () => this.originListeners.delete(listener);
  }

  onStatus(listener: (snapshot: DesignAppsSnapshot) => void): () => void {
    this.statusListeners.add(listener);
    return () => this.statusListeners.delete(listener);
  }

  // ── Starting ──

  private available(): boolean {
    return (this.deps.platform ?? process.platform) !== "win32" && (this.deps.enabled?.() ?? true);
  }

  private recovered(): Promise<boolean> {
    return this.deps.recoveryReady.then(
      (ready) => ready === true,
      () => false,
    );
  }

  /** D5's refusals, before anything is read. */
  private refusal(
    workspaceId: string,
    appRoot: string,
    input: { owner?: DesignAppConsentOwner; permission: WorkspaceGatePermission },
  ): DesignAppStatus | undefined {
    if (!this.available()) return this.statusWith(workspaceId, appRoot, { problem: "unavailable" });
    if (!isDesktopOwner(input.owner))
      return this.statusWith(workspaceId, appRoot, { problem: "desktop-only" });
    if (input.permission === "none" || input.permission === "read-only")
      return this.statusWith(workspaceId, appRoot, { problem: "no-access" });
    return undefined;
  }

  private ensure(workspaceId: string, appRoot: string): Entry {
    const key = keyOf(workspaceId, appRoot);
    let entry = this.entries.get(key);
    if (!entry) {
      entry = {
        key,
        workspaceId,
        appRoot,
        meta: { frameworkLabel: "App" },
        status: this.blankStatus(workspaceId, appRoot),
        queue: Promise.resolve(),
        stops: 0,
        source: "started",
      };
      this.entries.set(key, entry);
    }
    return entry;
  }

  private blankStatus(
    workspaceId: string,
    appRoot: string,
    app?: DetectedApp,
    source: DesignAppStatus["source"] = "started",
  ): DesignAppStatus {
    return {
      workspaceId,
      appRoot,
      source,
      ...(app?.framework ? { framework: app.framework } : {}),
      frameworkLabel: appLabel(app),
      ...(app?.packageManager.name ? { manager: app.packageManager.name } : {}),
      ...(app?.script ? { script: app.script } : {}),
      ...(app?.mock ? { mock: true as const } : {}),
      phase: "stopped",
      since: 0,
      revision: 0,
    };
  }

  /** The current status with a problem, for an answer that changes nothing. */
  private statusWith(
    workspaceId: string,
    appRoot: string,
    problem?: DesignAppProblem,
  ): DesignAppStatus {
    const current =
      this.entries.get(keyOf(workspaceId, appRoot))?.status ??
      this.blankStatus(workspaceId, appRoot);
    return { ...current, ...(problem ? { problem } : {}) };
  }

  private enqueue<T>(entry: Entry, run: () => Promise<T>): Promise<T> {
    const result = entry.queue.then(run, run);
    entry.queue = result.then(
      () => undefined,
      () => undefined,
    );
    return result;
  }

  /**
   * A new attempt, or the pending one (D2): one card and one job per key. A
   * choose is never folded into other work: it waits for a pending attempt,
   * and on a running app it stops it and starts again through its own
   * choose card, which is what saves the choice.
   */
  private begin(entry: Entry, input: AttemptInput): Promise<DesignAppStatus> {
    // A stop asked for after this call wins over a choose: the choose is dropped, never run after it.
    const stops = entry.stops;
    const created = entry.queue.then(() => {
      if (input.choose && entry.stops !== stops) return { promise: this.afterQueued(entry) };
      // An attached root never launches (D1): a start answers the attachment, a choose is refused.
      if (entry.attached) {
        return {
          promise: Promise.resolve<DesignAppStatus>(
            input.choose
              ? { ...entry.status, problem: { problem: "already-running" } }
              : { ...entry.status },
          ),
        };
      }
      if (entry.attempt) {
        const pending = entry.attempt.promise;
        if (!input.choose) return { promise: pending };
        const resume = () =>
          entry.stops === stops ? this.begin(entry, input) : this.afterQueued(entry);
        return { promise: pending.then(resume, resume) };
      }
      if (entry.server?.running) {
        return {
          promise: input.choose
            ? this.chooseOverRunning(entry, input)
            : Promise.resolve({ ...entry.status }),
        };
      }
      const attempt: Attempt = {
        controller: new AbortController(),
        promise: Promise.resolve(entry.status),
      };
      entry.attempt = attempt;
      attempt.promise = this.runAttempt(entry, input, attempt)
        .then((status) => {
          // D5: Retry replays a choose that ended with a problem; anything else ending clears it.
          entry.lastChoose =
            input.choose && status.phase !== "running" && status.problem ? input.choose : undefined;
          this.attemptEnded(entry, status);
          return status;
        })
        .finally(() => {
          if (entry.attempt === attempt) entry.attempt = undefined;
        });
      return { promise: attempt.promise };
    });
    entry.queue = created.then(
      () => undefined,
      () => undefined,
    );
    return created.then(({ promise }) => promise);
  }

  /** The status once everything queued so far (such as a stop) has run. */
  private afterQueued(entry: Entry): Promise<DesignAppStatus> {
    return this.enqueue(entry, async () => ({ ...entry.status }));
  }

  private async chooseOverRunning(entry: Entry, input: AttemptInput): Promise<DesignAppStatus> {
    const keepPort = entry.port;
    const stopping = this.stop(entry.workspaceId, entry.appRoot);
    const stops = entry.stops;
    await stopping;
    // A stop asked for meanwhile wins: the app stays stopped.
    if (entry.stops !== stops) return this.afterQueued(entry);
    return this.begin(entry, {
      ...input,
      ...(keepPort !== undefined && input.keepPort === undefined ? { keepPort } : {}),
    });
  }

  private async runAttempt(
    entry: Entry,
    input: AttemptInput,
    attempt: Attempt,
  ): Promise<DesignAppStatus> {
    const { controller } = attempt;
    const signal = controller.signal;
    const callerAbort = () => controller.abort(STOP);
    input.signal?.addEventListener("abort", callerAbort, { once: true });
    let admission: { signal: AbortSignal; release(): void } | undefined;
    let framework: FrameworkId | undefined;
    let manager: PackageManagerName | undefined;
    entry.meta = { ...entry.meta, startedBy: input.by };
    const report = (outcome: "running" | "crashed" | "failed") => {
      if (framework) this.deps.report({ framework, ...(manager ? { manager } : {}), outcome });
    };
    try {
      if (!(await race(this.recovered(), signal))) throw new End({ problem: "recovery-failed" });
      const workspace = await race(this.deps.workspace(entry.workspaceId), signal);
      if (!runnable(workspace)) throw new End({ problem: "no-access" });
      const workspacePath = workspace.path;
      try {
        admission = this.deps.gate.admit(entry.workspaceId);
      } catch {
        throw new End({ problem: "interrupted" });
      }
      const onGate = () => controller.abort(GATE);
      admission.signal.addEventListener("abort", onGate, { once: true });
      if (admission.signal.aborted) onGate();

      let installDone = false;
      let port = input.keepPort;
      let portChosen = false;
      let retried = false;
      let chooseAsked = false;
      /** A card was allowed in this attempt, so a missing record means the repo changed since. */
      let allowed = false;
      let shown: { fingerprint: string; installShown: boolean; script: string } | undefined;
      let saved = false;
      for (;;) {
        // Read everything again: what runs is what is on disk now (D5).
        const cached = await race(this.detectFor(entry.workspaceId, workspacePath), signal);
        // D7: a url root attaches to the person's server and never launches, even with a script.
        const urlRoot = attachRoots(cached.config).find((root) => root.root === entry.appRoot);
        entry.source = urlRoot ? "attached" : "started";
        if (urlRoot) {
          // Design mode never runs a url root, so it has no script to choose and no launch card (A-m5).
          if (input.choose) throw new End({ problem: "not-web" });
          return await this.runAttach(
            entry,
            input,
            urlRoot,
            workspacePath,
            cached.detection,
            signal,
          );
        }
        const app = this.resolveApp(
          cached.detection,
          cached.config,
          entry.appRoot,
          input.choose?.script,
        );
        if (!app) throw new End({ problem: "not-web" });
        framework = app.framework;
        entry.meta = {
          ...entry.meta,
          ...(app.framework ? { framework: app.framework } : {}),
          frameworkLabel: appLabel(app),
          script: app.script!,
          ...(app.packageManager.name ? { manager: app.packageManager.name } : {}),
          ...(app.mock ? { mock: true as const } : {}),
        };
        const toolchain = await race(this.deps.toolchain(app), signal);
        if (!toolchain.ok) {
          const { ok: _ok, ...problem } = toolchain;
          throw new End(problem, "failed");
        }
        manager = toolchain.manager.name;
        const surface = await race(this.deps.fingerprint(workspacePath, app), signal);
        if ("problem" in surface) throw new End(surface);
        const installRecord = await race(
          this.deps.records.installOf(entry.workspaceId, app.installRoot),
          signal,
        );
        const install = needsInstall({
          installed: app.installed,
          lockfileLevelsUp: app.packageManager.lockfileLevelsUp,
          record: installRecord,
          lockHash: surface.lockHash,
          manager: toolchain.manager.name,
          forced: input.install === true && !installDone,
        });
        if (install === "outside-workspace")
          throw new End({ problem: "install-outside-workspace" }, "failed");
        const willInstall = install === "install";

        // Allow approves only what the card showed, and only while it is still what's on disk.
        if (shown) {
          const stored = await race(
            this.deps.records.approveShown(
              entry.workspaceId,
              entry.appRoot,
              { script: shown.script, installShown: shown.installShown },
              shown.fingerprint,
              surface.fingerprint,
            ),
            signal,
          );
          shown = undefined;
          if (stored && input.choose) chooseAsked = true;
        }
        const consent = await race(
          this.deps.records.consentOf(entry.workspaceId, entry.appRoot),
          signal,
        );
        const reason: LaunchConsentCard["reason"] | undefined =
          input.choose && !chooseAsked
            ? "choose"
            : !consent
              ? allowed
                ? "changed"
                : "first"
              : consent.fingerprint !== surface.fingerprint
                ? "changed"
                : willInstall && !consent.installShown
                  ? "install"
                  : undefined;
        if (reason) {
          const card: LaunchConsentCard = {
            kind: "launch",
            chatId: input.chatId,
            workspaceId: entry.workspaceId,
            appRoot: entry.appRoot,
            ...(surface.packageName ? { packageName: surface.packageName } : {}),
            frameworkLabel: appLabel(app),
            reason,
            runCommand: surface.surface.runArgv.join(" "),
            ...(willInstall
              ? {
                  installCommand: (() => {
                    const command = installCommand(app.packageManager);
                    return [command.command, ...command.args].join(" ");
                  })(),
                }
              : {}),
            scripts: surface.scripts,
            launchFiles: surface.launchFiles,
            savesChoice: input.choose !== undefined,
          };
          if (input.by === "person") this.deps.consent.forgetDecline(entry.key);
          this.setPhase(entry, "consent");
          const answer = await this.deps.consent.request({
            key: entry.key,
            by: input.by,
            request: card,
            ...(input.owner ? { owner: input.owner } : {}),
            signal,
          });
          if (signal.aborted) throw new Aborted();
          if (answer !== "allow") {
            throw new End({
              problem:
                answer === "decline"
                  ? "consent-declined"
                  : answer === "unanswered"
                    ? "consent-unanswered"
                    : "consent-unavailable",
            });
          }
          shown = {
            fingerprint: surface.fingerprint,
            installShown: willInstall,
            script: app.script!,
          };
          allowed = true;
          continue;
        }

        // Right before a spawn: the workspace is still there, with the same folder.
        const current = await race(this.deps.workspace(entry.workspaceId), signal);
        if (!runnable(current)) throw new End({ problem: "no-access" });
        if (current.path !== workspacePath) throw new End({ problem: "interrupted" });
        if (input.choose && !saved) {
          // The card said Allow saves the choice: without the save, nothing runs.
          let outcome: "saved" | "unknown-version" | "failed";
          try {
            outcome = await race(
              this.deps.saveConfigApp(
                workspacePath,
                { root: entry.appRoot, script: app.script! },
                signal,
              ),
              signal,
            );
          } catch (error) {
            if (error instanceof Aborted) throw error;
            outcome = "failed";
          }
          if (outcome !== "saved") {
            this.deps.log?.("design-app-choice-not-saved", { outcome });
            throw new End({ problem: "choice-not-saved" });
          }
          saved = true;
        }
        const { env, providerKeys } = this.deps.launchEnv();
        const binDirs = [path.dirname(toolchain.node), path.dirname(toolchain.manager.path)];
        const keys = [...providerKeys];
        const platform = this.deps.platform ?? process.platform;

        if (willInstall) {
          await race(
            this.deps.records.markInstall(entry.workspaceId, app.installRoot, {
              state: "started",
              manager: toolchain.manager.name,
              lockHash: surface.lockHash,
            }),
            signal,
          );
          // Last thing before the spawn: the folder is still the one this pass's read validated.
          if (!(await race(this.deps.dirsUnchanged(surface.dirs), signal)))
            throw new End({ problem: "interrupted" });
          this.setPhase(entry, "installing");
          const command = installCommand(app.packageManager);
          const job = this.spawn(entry, attempt, {
            workspaceId: entry.workspaceId,
            appRoot: entry.appRoot,
            // The real folder this pass's surface read validated, never a path rebuilt from the configured
            // workspace path or relative roots, which a retargeted or swapped-in link could point elsewhere.
            cwd: surface.dirs.install,
            argv: { file: toolchain.manager.path, args: command.args },
            display: [command.command, ...command.args].join(" "),
            description: "Install the app's dependencies",
            env: launchEnvironment(env, { binDirs, providerKeys: keys, platform }),
          });
          const ended = await this.waitInstall(job.id, signal);
          if (ended.state !== "exited" || ended.exitCode !== 0) {
            throw new End(
              {
                problem: "install-failed",
                exitCode: ended.exitCode ?? null,
                tail: lastLines(this.deps.jobs.designTail(job.id), TAIL_LINES, TAIL_CHARS),
              },
              "failed",
            );
          }
          // An install with no lockfile writes one (A-M1): read the surface again, and when that is all
          // that changed, the consent moves to it and the stamp takes the new lockfile's hash.
          let lockHash = surface.lockHash;
          const after = await race(
            this.readSurface(entry, workspacePath, input.choose?.script),
            signal,
          );
          if (after) {
            lockHash = after.lockHash;
            if (
              consent &&
              consent.fingerprint === surface.fingerprint &&
              installOnlyAddedLockfile(surface.surface, after.surface)
            ) {
              await race(
                this.deps.records.approveShown(
                  entry.workspaceId,
                  entry.appRoot,
                  { script: consent.script, installShown: consent.installShown },
                  after.fingerprint,
                  after.fingerprint,
                ),
                signal,
              );
            }
          }
          await race(
            this.deps.records.markInstall(entry.workspaceId, app.installRoot, {
              state: "done",
              manager: toolchain.manager.name,
              lockHash,
            }),
            signal,
          );
          installDone = true;
          continue;
        }

        if (port === undefined || !portChosen) {
          const sticky =
            port ??
            (await race(this.deps.records.portOf(entry.workspaceId, entry.appRoot), signal));
          port = await race(
            this.deps.choosePort({
              ...(sticky !== undefined ? { sticky } : {}),
              fallback: defaultPort(app.framework),
            }),
            signal,
          );
          portChosen = true;
        }
        const script = app.script!;
        const plan = launchPlan(
          app,
          { [script]: surface.surface.scripts[`app:${script}`] ?? undefined },
          port,
          env,
          { binDirs, providerKeys: keys, platform },
        );
        // Last thing before the spawn: the folder is still the one this pass's read validated.
        if (!(await race(this.deps.dirsUnchanged(surface.dirs), signal)))
          throw new End({ problem: "interrupted" });
        this.setPhase(entry, "starting");
        const job = this.spawn(entry, attempt, {
          workspaceId: entry.workspaceId,
          appRoot: entry.appRoot,
          cwd: surface.dirs.app,
          argv: { file: toolchain.manager.path, args: plan.run.args },
          display: surface.surface.runArgv.join(" "),
          description: "Run the app's dev server",
          env: plan.env,
        });
        const outcome = await this.watchStart(entry, job.id, port, workspacePath, signal);
        if (outcome.kind === "ready") {
          entry.port = outcome.port;
          admission.release();
          await this.deps.records
            .setPort(entry.workspaceId, entry.appRoot, outcome.port)
            .catch(() => undefined);
          const watch = entry.server;
          if (!watch || watch.jobId !== job.id || !watch.running) {
            // It stopped or crashed while the port was recorded.
            return { ...entry.status };
          }
          this.serve(entry, outcome.port, watch.held);
          const status = this.setPhase(entry, "running", {
            origin: `http://127.0.0.1:${outcome.port}`,
            port: outcome.port,
          });
          this.originsChanged();
          report("running");
          return status;
        }
        if (outcome.kind === "problem") {
          await this.deps.jobs.stopDesign(job.id).catch(() => undefined);
          this.clearWatch(entry);
          throw new End(outcome.problem, "failed");
        }
        this.clearWatch(entry);
        const tail = lastLines(this.deps.jobs.designTail(job.id), TAIL_LINES, TAIL_CHARS);
        if (!retried && outcome.view.state !== "stopped" && isAddressInUse(tail)) {
          retried = true;
          port = await race(this.deps.osPort(), signal);
          continue;
        }
        if (outcome.view.state === "stopped") throw new End(undefined);
        throw new End(undefined, "crashed", "crashed", {
          exitCode: outcome.view.exitCode ?? null,
          ...(outcome.view.signal ? { signal: outcome.view.signal } : {}),
          tail,
        });
      }
    } catch (error) {
      if (entry.server && !entry.server.running) this.clearWatch(entry);
      const jobId = attempt.jobId;
      this.jobWaiters.delete(jobId ?? "");
      if (jobId && this.deps.jobs.getDesign(jobId)?.state === "running")
        await this.deps.jobs.stopDesign(jobId).catch(() => undefined);
      if (error instanceof Aborted || signal.aborted) {
        let problem: DesignAppProblem | undefined;
        if (signal.reason === GATE) {
          const workspace = await this.deps.workspace(entry.workspaceId).catch(() => undefined);
          problem = !runnable(workspace) ? { problem: "no-access" } : { problem: "interrupted" };
        }
        return this.setPhase(entry, "stopped", problem ? { problem } : {});
      }
      if (error instanceof End) {
        if (error.outcome) report(error.outcome);
        return this.setPhase(entry, error.phase, {
          ...error.extra,
          ...(error.problem ? { problem: error.problem } : {}),
        });
      }
      this.deps.log?.("design-app-start-failed", {
        error: error instanceof Error ? error.name : "unknown",
      });
      return this.setPhase(entry, "stopped", { problem: { problem: "unavailable" } });
    } finally {
      input.signal?.removeEventListener("abort", callerAbort);
      admission?.release();
    }
  }

  // ── Attaching (D7–D10) ──

  /**
   * A url root's attempt: check the server the config names, then attach
   * without a card while the record matches, else after the attach card. After
   * Allow, the same holder, name and folder the card showed must still be
   * there (A-M4), or the card shows again, at most twice.
   */
  private async runAttach(
    entry: Entry,
    input: AttemptInput,
    urlRoot: { url?: string; refused: boolean },
    workspacePath: string,
    detection: WebAppDetection,
    signal: AbortSignal,
  ): Promise<DesignAppStatus> {
    entry.url = urlRoot.url;
    const parsed = urlRoot.url === undefined ? undefined : parseAttachUrl(urlRoot.url);
    if (!parsed?.ok) throw new End({ problem: "attach-url-invalid" });
    const configUrl = urlRoot.url!;
    const attach = this.deps.attach;
    if (!attach) throw new End({ problem: "unavailable" });
    let shown: Extract<AttachCheck, { ok: true }> | undefined;
    let cards = 0;
    for (;;) {
      const found = await race(
        attach.check({ workspacePath, appRoot: entry.appRoot, port: parsed.port }),
        signal,
      );
      if (!found.ok) throw new End({ problem: found.problem });
      const workspaceReal = await race(attach.realpath(workspacePath), signal);
      if (shown) {
        const same =
          found.pid === shown.pid &&
          found.processName === shown.processName &&
          found.folder === shown.folder &&
          found.origin === shown.origin;
        shown = undefined;
        if (same) {
          await race(
            this.deps.records.approveAttach(entry.workspaceId, entry.appRoot, {
              origin: found.origin,
              configUrl,
              workspaceReal,
            }),
            signal,
          );
          return this.registerChecked(entry, found, workspacePath, input.by, detection);
        }
        if (cards >= ATTACH_CARDS) throw new End({ problem: "attach-unreachable" });
      } else {
        const record = await race(
          this.deps.records.attachOf(entry.workspaceId, entry.appRoot),
          signal,
        );
        if (
          record &&
          record.origin === found.origin &&
          record.configUrl === configUrl &&
          record.workspaceReal === workspaceReal
        ) {
          return this.registerChecked(entry, found, workspacePath, input.by, detection);
        }
      }
      const card: AttachConsentCard = {
        kind: "attach",
        chatId: input.chatId,
        workspaceId: entry.workspaceId,
        appRoot: entry.appRoot,
        url: found.origin,
        configUrl,
        processName: found.processName,
        folder: found.folder,
      };
      const key = attachConsentKey(entry.workspaceId, entry.appRoot);
      if (input.by === "person") this.deps.consent.forgetDecline(key);
      this.setPhase(entry, "consent");
      const answer = await this.deps.consent.request({
        key,
        by: input.by,
        request: card,
        ...(input.owner ? { owner: input.owner } : {}),
        signal,
      });
      if (signal.aborted) throw new Aborted();
      if (answer !== "allow") {
        throw new End({
          problem:
            answer === "decline"
              ? "consent-declined"
              : answer === "unanswered"
                ? "consent-unanswered"
                : "consent-unavailable",
        });
      }
      shown = found;
      cards += 1;
    }
  }

  /** Registers a url root's attachment once the workspace is still the one checked. */
  private async registerChecked(
    entry: Entry,
    found: Extract<AttachCheck, { ok: true }>,
    workspacePath: string,
    by: "person" | "aiden",
    detection: WebAppDetection,
  ): Promise<DesignAppStatus> {
    const current = await this.deps.workspace(entry.workspaceId);
    if (!runnable(current)) throw new End({ problem: "no-access" });
    if (current.path !== workspacePath) throw new End({ problem: "interrupted" });
    return this.register(entry, found, workspacePath, by, detection);
  }

  /** D9: the attachment is live. Its origins are exactly the loopback addresses it holds, plus the localhost alias. */
  private register(
    entry: Entry,
    found: Extract<AttachCheck, { ok: true }>,
    workspacePath: string,
    by: "person" | "aiden",
    detection: WebAppDetection,
  ): DesignAppStatus {
    const port = Number(new URL(found.origin).port);
    const app = detection.apps.find(
      (candidate) => candidate.root === entry.appRoot && candidate.kind === "web",
    );
    entry.meta = {
      ...(app?.framework ? { framework: app.framework } : {}),
      frameworkLabel: appLabel(app),
      startedBy: by,
    };
    entry.source = "attached";
    entry.attached = {
      pid: found.pid,
      ppid: found.ppid,
      ident: found.ident,
      port,
      origin: found.origin,
      held: [...found.held],
      workspacePath,
      failedLooks: 0,
      lostTicks: 0,
      lost: false,
    };
    this.serveAttached(entry, entry.attached);
    const status = this.setPhase(entry, "running", { origin: found.origin, port });
    this.originsChanged();
    this.ensurePoller();
    return status;
  }

  /** Ends an attachment. It never signals anything: the person's server keeps running (D9, A-m4). */
  private detach(
    entry: Entry,
    options: { problem?: DesignAppProblem; quiet?: boolean } = {},
  ): void {
    if (!entry.attached) return;
    entry.attached = undefined;
    this.stopPollerIfIdle();
    if (options.quiet) return;
    this.setPhase(entry, "stopped", options.problem ? { problem: options.problem } : {});
    this.originsChanged();
  }

  private spawn(entry: Entry, attempt: Attempt, input: StartDesignJobInput): DesignJobView {
    let job: DesignJobView;
    try {
      job = this.deps.jobs.startDesign(input);
    } catch (error) {
      if (error instanceof BackgroundJobLimitError)
        throw new End({ problem: "job-limit" }, "failed");
      throw error;
    }
    attempt.jobId = job.id;
    entry.lastJobId = job.id;
    return job;
  }

  private waitInstall(jobId: string, signal: AbortSignal): Promise<DesignJobView> {
    return new Promise<DesignJobView>((resolve, reject) => {
      const cleanup = () => {
        this.jobWaiters.delete(jobId);
        this.timers.clear(timer);
        signal.removeEventListener("abort", abort);
      };
      const abort = () => {
        cleanup();
        reject(new Aborted());
      };
      const timer = this.timers.set(() => {
        cleanup();
        void this.deps.jobs
          .stopDesign(jobId)
          .catch(() => undefined)
          .then(() => reject(new End({ problem: "install-timeout" }, "failed")));
      }, this.limits.installTimeoutMs);
      this.jobWaiters.set(jobId, (view) => {
        cleanup();
        resolve(view);
      });
      signal.addEventListener("abort", abort, { once: true });
      const view = this.deps.jobs.getDesign(jobId);
      if (view && view.state !== "running") this.jobWaiters.get(jobId)?.(view);
    });
  }

  /** Waits until the server is ready on a port it holds, exits, or fails its readiness or exposure check (D8, D9). */
  private watchStart(
    entry: Entry,
    jobId: string,
    planned: number,
    workspacePath: string,
    signal: AbortSignal,
  ): Promise<StartOutcome> {
    return new Promise<StartOutcome>((resolve, reject) => {
      const watch: ServerWatch = {
        jobId,
        planned,
        workspacePath,
        running: false,
        failedReads: 0,
        outputBytes: 0,
        held: [],
      };
      entry.server = watch;
      const notReady = () =>
        watch.settle?.({
          kind: "problem",
          problem: {
            problem: "not-ready",
            tail: lastLines(this.deps.jobs.designTail(jobId), TAIL_LINES, TAIL_CHARS),
          },
        });
      const stopTimers = () => {
        this.timers.clear(watch.idleTimer);
        this.timers.clear(watch.capTimer);
        watch.idleTimer = undefined;
        watch.capTimer = undefined;
        signal.removeEventListener("abort", abort);
        watch.settle = undefined;
      };
      const abort = () => {
        stopTimers();
        reject(new Aborted());
      };
      watch.settle = (outcome) => {
        stopTimers();
        resolve(outcome);
      };
      watch.capTimer = this.timers.set(notReady, this.limits.readyCapMs);
      this.armIdle(watch, notReady);
      signal.addEventListener("abort", abort, { once: true });
      this.ensurePoller();
      const view = this.deps.jobs.getDesign(jobId);
      if (view && view.state !== "running") watch.settle({ kind: "exited", view });
    });
  }

  private armIdle(watch: ServerWatch, fire?: () => void): void {
    const notReady =
      fire ??
      (() =>
        watch.settle?.({
          kind: "problem",
          problem: {
            problem: "not-ready",
            tail: lastLines(this.deps.jobs.designTail(watch.jobId), TAIL_LINES, TAIL_CHARS),
          },
        }));
    this.timers.clear(watch.idleTimer);
    watch.idleTimer = this.timers.set(notReady, this.limits.readyIdleMs);
  }

  // ── Running ──

  private jobChanged(view: DesignJobView): void {
    if (view.state !== "running") this.jobWaiters.get(view.id)?.(view);
    const entry = [...this.entries.values()].find(
      (candidate) => candidate.server?.jobId === view.id,
    );
    const watch = entry?.server;
    if (!entry || !watch) return;
    if (view.state === "running") {
      this.noteOutput(watch, view.outputBytes);
      return;
    }
    if (!watch.running) {
      watch.settle?.({ kind: "exited", view });
      return;
    }
    if (watch.stopping) return;
    const tail = lastLines(this.deps.jobs.designTail(view.id), TAIL_LINES, TAIL_CHARS);
    this.clearWatch(entry);
    if (view.state === "stopped") this.setPhase(entry, "stopped");
    else
      this.setPhase(entry, "crashed", {
        exitCode: view.exitCode ?? null,
        ...(view.signal ? { signal: view.signal } : {}),
        tail,
      });
    this.originsChanged();
  }

  /** Stops a pending attempt, then the running server. A stop someone asked for leaves no problem. */
  private async halt(
    entry: Entry,
    options: { problem?: DesignAppProblem; quiet?: boolean } = {},
  ): Promise<void> {
    const attempt = entry.attempt;
    if (attempt) {
      attempt.controller.abort(STOP);
      await attempt.promise.catch(() => undefined);
    }
    if (entry.attached) {
      this.detach(entry, options);
      return;
    }
    const watch = entry.server;
    if (!watch) return;
    watch.stopping = true;
    await this.deps.jobs.stopDesign(watch.jobId).catch(() => undefined);
    if (entry.server !== watch) return;
    const wasRunning = watch.running;
    this.clearWatch(entry);
    if (!options.quiet)
      this.setPhase(entry, "stopped", options.problem ? { problem: options.problem } : {});
    if (wasRunning && !options.quiet) this.originsChanged();
  }

  private clearWatch(entry: Entry): void {
    const watch = entry.server;
    if (!watch) return;
    this.timers.clear(watch.idleTimer);
    this.timers.clear(watch.capTimer);
    entry.server = undefined;
    this.stopPollerIfIdle();
  }

  private stopPollerIfIdle(): void {
    if (!this.watches().length && !this.attachedEntries().length && this.pollTimer !== undefined) {
      this.timers.clear(this.pollTimer);
      this.pollTimer = undefined;
    }
  }

  private watches(): ServerWatch[] {
    return [...this.entries.values()].flatMap((entry) => (entry.server ? [entry.server] : []));
  }

  private attachedEntries(): Entry[] {
    return [...this.entries.values()].filter((entry) => entry.attached);
  }

  private ensurePoller(): void {
    if (this.polling) return;
    const delay = this.watches().some((watch) => !watch.running)
      ? DESIGN_APP_POLL_STARTING_MS
      : DESIGN_APP_POLL_RUNNING_MS;
    if (this.pollTimer !== undefined && this.pollDelay <= delay) return;
    if (this.pollTimer !== undefined) this.timers.clear(this.pollTimer);
    this.schedulePoll();
  }

  private schedulePoll(): void {
    this.pollTimer = undefined;
    const watches = this.watches();
    if (!watches.length && !this.attachedEntries().length) return;
    this.pollDelay = watches.some((watch) => !watch.running)
      ? DESIGN_APP_POLL_STARTING_MS
      : DESIGN_APP_POLL_RUNNING_MS;
    this.pollTimer = this.timers.set(() => {
      this.pollTimer = undefined;
      void this.tick();
    }, this.pollDelay);
  }

  /**
   * One `designSockets` call for every design job and every attached root;
   * never overlapping (D9). The attached roots are a separate socket read, so
   * one side's failed look never counts against the other (B-B3).
   */
  private async tick(): Promise<void> {
    this.polling = true;
    try {
      const entries = [...this.entries.values()].filter((entry) => entry.server);
      const attached = this.attachedEntries().map((entry) => ({
        entry,
        watch: entry.attached!,
        key: `attach:${entry.key}`,
      }));
      if (!entries.length && !attached.length) return;
      const ids = entries.map((entry) => entry.server!.jobId);
      const roots = new Map(attached.map(({ watch, key }) => [key, watch.pid]));
      let results: Map<string, JobSockets>;
      try {
        results = await (roots.size
          ? this.deps.jobs.designSockets(ids, roots)
          : this.deps.jobs.designSockets(ids));
      } catch {
        results = new Map();
      }
      for (const entry of entries) {
        const watch = entry.server;
        if (!watch || !ids.includes(watch.jobId)) continue;
        await this.checkSockets(
          entry,
          watch,
          results.get(watch.jobId) ?? { ok: false, reason: "not read" },
        );
      }
      for (const { entry, watch, key } of attached) {
        if (entry.attached !== watch) continue;
        await this.checkAttached(
          entry,
          watch,
          results.get(key) ?? { ok: false, reason: "not read" },
        );
      }
    } catch (error) {
      this.deps.log?.("design-app-poll-failed", { error: String(error) });
    } finally {
      this.polling = false;
      if (this.pollTimer === undefined) this.schedulePoll();
    }
  }

  /** New output while starting restarts the inactivity timer (D8): a slow compile that keeps logging isn't stopped. */
  private noteOutput(watch: ServerWatch, outputBytes: number | undefined): void {
    if (watch.running || outputBytes === undefined || outputBytes === watch.outputBytes) return;
    watch.outputBytes = outputBytes;
    if (watch.settle) this.armIdle(watch);
  }

  private async checkSockets(entry: Entry, watch: ServerWatch, result: JobSockets): Promise<void> {
    // Output is no job change event, so each tick reads how much there is.
    this.noteOutput(watch, this.deps.jobs.getDesign(watch.jobId)?.outputBytes);
    if (!result.ok) {
      // A failed read never marks a server ready; three in a row stop a running one.
      if (watch.running && ++watch.failedReads >= DESIGN_APP_EXPOSURE_FAILURES)
        await this.halt(entry, { problem: { problem: "exposure-unknown" } });
      return;
    }
    watch.failedReads = 0;
    if (exposedSockets(result.sockets).length > 0) {
      if (watch.running) await this.halt(entry, { problem: { problem: "exposed" } });
      else watch.settle?.({ kind: "problem", problem: { problem: "exposed" } });
      return;
    }
    watch.held = result.sockets.map((socket) => ({ address: socket.address, port: socket.port }));
    if (!watch.running) {
      const owned = result.sockets
        .filter((socket) => isIpv4Loopback(socket.address))
        .map((socket) => socket.port);
      const port = readyPort({
        owned,
        printed: printedPorts(this.deps.jobs.designTail(watch.jobId)),
        planned: watch.planned,
      });
      if (port !== undefined && watch.settle) {
        watch.running = true;
        watch.settle({ kind: "ready", port });
      }
      return;
    }
    if (entry.status.port !== undefined && this.serve(entry, entry.status.port, watch.held))
      this.originsChanged();
    const workspace = await this.deps.workspace(entry.workspaceId).catch(() => undefined);
    if (entry.server !== watch) return;
    if (!runnable(workspace)) await this.halt(entry, { problem: { problem: "no-access" } });
    else if (workspace.path !== watch.workspacePath)
      await this.halt(entry, { problem: { problem: "interrupted" } });
  }

  /** D9's rules for an attached server, each tick. Every way out detaches; nothing is ever signalled. */
  private async checkAttached(entry: Entry, watch: AttachWatch, result: JobSockets): Promise<void> {
    const uid = this.deps.attach?.uid;
    // Another user's process in the subtree detaches at once, even when the read of it failed (A-m1).
    if (uid === undefined || (result.rows ?? []).some((row) => row.uid !== uid)) {
      this.detach(entry, { problem: { problem: "attach-not-loopback" } });
      return;
    }
    if (!result.ok) {
      this.failedAttachLook(entry, watch);
      return;
    }
    const rows = result.rows ?? [];
    const holder = rows.find((row) => row.pid === watch.pid);
    if (!holder || holder.ident === undefined || holder.ident !== watch.ident) {
      watch.failedLooks = 0;
      // The holder is gone (A-M5), or its pid now names another process (an exec in place, or the pid reused), or
      // that can't be told: a watch-mode restart under the same parent re-binds, through every one of the re-bind's
      // checks (the same pid included); otherwise it detaches after three ticks.
      watch.lost = true;
      const next = await this.deps.attach
        ?.rebind({
          ppid: watch.ppid,
          port: watch.port,
          held: watch.held,
          workspacePath: watch.workspacePath,
          appRoot: entry.appRoot,
        })
        .catch(() => undefined);
      if (entry.attached !== watch) return;
      if (next?.ok) {
        watch.pid = next.pid;
        watch.ppid = next.ppid;
        watch.ident = next.ident;
        watch.lostTicks = 0;
        watch.lost = false;
      } else if (next) {
        // The new holder is outside the app, a job's, or unreadable (A-M1, A-M2).
        this.detach(entry, { problem: { problem: next.problem } });
      } else if (++watch.lostTicks >= DESIGN_APP_REBIND_TICKS) {
        this.detach(entry, { problem: { problem: "attach-unreachable" } });
      }
      return;
    }
    watch.lostTicks = 0;
    watch.lost = false;
    if (exposedSockets(result.sockets).length > 0) {
      this.detach(entry, { problem: { problem: "attach-not-loopback" } });
      return;
    }
    const held = [
      ...new Set(
        result.sockets
          .filter((socket) => socket.port === watch.port)
          .map((socket) => socket.address),
      ),
    ];
    const ipv4 = watch.origin.startsWith("http://127.0.0.1:");
    if (
      !held.some((address) =>
        ipv4 ? address === "127.0.0.1" || address === "::ffff:127.0.0.1" : address === "::1",
      )
    ) {
      this.detach(entry, { problem: { problem: "attach-unreachable" } });
      return;
    }
    // The identity can't show a same-name exec in place (it keeps the pid, start time and command), so the attach
    // check's folder and job rules run again on every tick, over this tick's subtree. Nothing is signalled.
    const recheck = await this.deps
      .attach!.recheck({
        holder: watch.pid,
        subtree: rows.map((row) => row.pid),
        workspacePath: watch.workspacePath,
        appRoot: entry.appRoot,
      })
      .catch((error: unknown): AttachRecheck => ({ ok: false, reason: String(error) }));
    if (entry.attached !== watch) return;
    if (!recheck.ok) {
      if ("problem" in recheck) this.detach(entry, { problem: { problem: recheck.problem } });
      else this.failedAttachLook(entry, watch);
      return;
    }
    watch.failedLooks = 0;
    watch.held = held;
    if (this.serveAttached(entry, watch)) this.originsChanged();
    const workspace = await this.deps.workspace(entry.workspaceId).catch(() => undefined);
    if (entry.attached !== watch) return;
    if (!runnable(workspace)) this.detach(entry, { problem: { problem: "no-access" } });
    else if (workspace.path !== watch.workspacePath)
      this.detach(entry, { problem: { problem: "interrupted" } });
  }

  /** A failed look of an attached server: its socket read or its re-check. Three in a row detach it (D9, B-B3). */
  private failedAttachLook(entry: Entry, watch: AttachWatch): void {
    if (++watch.failedLooks >= DESIGN_APP_EXPOSURE_FAILURES)
      this.detach(entry, { problem: { problem: "attach-unreachable" } });
  }

  /** D9, B-m6: exactly the loopback origins an attached server holds, plus the localhost alias. True when one was added. */
  private serveAttached(entry: Entry, watch: AttachWatch): boolean {
    const origins = this.served.get(entry.workspaceId) ?? new Set<string>();
    const before = origins.size;
    for (const origin of attachOrigins(
      watch.held.map((address) => ({ address, port: watch.port })),
      watch.port,
    ))
      origins.add(origin);
    origins.add(`http://localhost:${watch.port}`);
    this.served.set(entry.workspaceId, origins);
    return origins.size > before;
  }

  /** Every origin this session served stays an app origin until the workspace is forgotten (3a). True when one was added. */
  private serve(
    entry: Entry,
    port: number,
    held: ReadonlyArray<{ address: string; port: number }>,
  ): boolean {
    const origins = this.served.get(entry.workspaceId) ?? new Set<string>();
    const before = origins.size;
    origins.add(`http://127.0.0.1:${port}`);
    origins.add(`http://localhost:${port}`);
    if (held.some((socket) => socket.port === port && socket.address === "::1"))
      origins.add(`http://[::1]:${port}`);
    this.served.set(entry.workspaceId, origins);
    return origins.size > before;
  }

  // ── Presence (D12) ──

  private presence(workspaceId: string, count: number): void {
    if (count > 0) {
      this.clearPresence(workspaceId);
      return;
    }
    if (this.activeIn(workspaceId)) this.armPresence(workspaceId);
  }

  private activeIn(workspaceId: string): boolean {
    return [...this.entries.values()].some(
      (entry) =>
        entry.workspaceId === workspaceId &&
        (entry.attempt !== undefined || entry.server !== undefined || entry.attached !== undefined),
    );
  }

  private armPresence(workspaceId: string): void {
    if (this.presenceTimers.has(workspaceId)) return;
    this.presenceTimers.set(
      workspaceId,
      this.timers.set(() => {
        this.presenceTimers.delete(workspaceId);
        if (this.deps.views.visible(workspaceId) > 0) return;
        for (const entry of [...this.entries.values()]) {
          if (
            entry.workspaceId === workspaceId &&
            (entry.attempt || entry.server || entry.attached)
          )
            void this.stop(workspaceId, entry.appRoot);
        }
      }, this.limits.graceMs),
    );
  }

  private clearPresence(workspaceId: string): void {
    const timer = this.presenceTimers.get(workspaceId);
    if (timer === undefined) return;
    this.timers.clear(timer);
    this.presenceTimers.delete(workspaceId);
  }

  // ── Detection and status ──

  /** The launch surface read again, for an app that still resolves; undefined otherwise. */
  private async readSurface(
    entry: Entry,
    workspacePath: string,
    chosen: string | undefined,
  ): Promise<LaunchSurfaceRead | undefined> {
    const cached = await this.detectFor(entry.workspaceId, workspacePath);
    const app = this.resolveApp(cached.detection, cached.config, entry.appRoot, chosen);
    if (!app) return undefined;
    const surface = await this.deps.fingerprint(workspacePath, app);
    return "problem" in surface ? undefined : surface;
  }

  private async detectFor(workspaceId: string, workspacePath: string) {
    const [detection, config] = await Promise.all([
      this.deps.detect(workspacePath),
      this.deps.readConfig(workspacePath).catch(() => null),
    ]);
    const cached = { detection, config };
    const before = this.cache.get(workspaceId);
    if (before && detectionShape(before.detection) !== detectionShape(detection))
      this.forgetRouteWalks(workspaceId);
    this.cache.set(workspaceId, cached);
    return cached;
  }

  /** A web candidate at `appRoot` with a script it may run: the choice's, else a configured one, else 2a's pick. */
  private resolveApp(
    detection: WebAppDetection,
    config: CanvasConfig | null,
    appRoot: string,
    chosen?: string,
  ): DetectedApp | undefined {
    const app = detection.apps.find(
      (candidate) => candidate.root === appRoot && candidate.kind === "web",
    );
    if (!app) return undefined;
    const runnable = (script: string | undefined): script is string =>
      !!script && isSafeScriptName(script) && app.scripts.includes(script);
    if (chosen !== undefined) return runnable(chosen) ? { ...app, script: chosen } : undefined;
    const configured = config?.apps.find(
      (entry) => entry.root === appRoot && runnable(entry.script),
    )?.script;
    const script = configured ?? app.script;
    return runnable(script) ? { ...app, script } : undefined;
  }

  /**
   * D4: the configured roots with a script they may run, else the single web
   * app, else nothing. Url roots never launch (D7), and a config that lists
   * url roots describes the workspace's apps, so it never falls back.
   */
  private toggleRoots(detection: WebAppDetection, config: CanvasConfig | null): string[] {
    const urls = new Set(attachRoots(config).map((root) => root.root));
    const configured = configuredRoots(config, detection).filter((root) => !urls.has(root));
    if (configured.length > 0 || urls.size > 0) {
      return configured.filter((root) => {
        const entry = config?.apps.find((candidate) => candidate.root === root && candidate.script);
        return (
          entry?.script !== undefined &&
          this.resolveApp(detection, null, root, entry.script) !== undefined
        );
      });
    }
    const target = designTarget(detection);
    return target.kind === "single" && this.resolveApp(detection, config, target.app.root)
      ? [target.app.root]
      : [];
  }

  /** The roots a running server's folder can belong to (D6): the candidates, the chosen roots and the url roots. */
  private knownRoots(detection: WebAppDetection, config: CanvasConfig | null): string[] {
    const roots = new Set<string>();
    for (const app of detection.apps) if (app.kind === "web") roots.add(app.root);
    for (const root of configuredRoots(config, detection)) roots.add(root);
    for (const root of attachRoots(config)) roots.add(root.root);
    return [...roots];
  }

  private setPhase(
    entry: Entry,
    phase: DesignAppPhase,
    extra: Partial<DesignAppStatus> = {},
  ): DesignAppStatus {
    entry.status = {
      workspaceId: entry.workspaceId,
      appRoot: entry.appRoot,
      source: entry.source,
      ...(entry.source === "attached" && entry.url !== undefined ? { url: entry.url } : {}),
      ...(entry.meta.framework ? { framework: entry.meta.framework } : {}),
      frameworkLabel: entry.meta.frameworkLabel,
      ...(entry.meta.manager ? { manager: entry.meta.manager } : {}),
      ...(entry.meta.script ? { script: entry.meta.script } : {}),
      ...(entry.meta.startedBy ? { startedBy: entry.meta.startedBy } : {}),
      ...(entry.meta.mock ? { mock: true as const } : {}),
      phase,
      since: this.now(),
      revision: entry.status.revision + 1,
      ...extra,
    };
    if (phase === "starting" && this.deps.views.visible(entry.workspaceId) === 0)
      this.armPresence(entry.workspaceId);
    if (phase === "running") this.placePendingHome(entry);
    this.emit(entry.workspaceId);
    return { ...entry.status };
  }

  private snapshotNow(workspaceId: string): DesignAppsSnapshot {
    const cached = this.cache.get(workspaceId);
    const known = [...this.entries.values()].filter((entry) => entry.workspaceId === workspaceId);
    const apps = known.map((entry) => ({ ...entry.status }));
    const target: DesignAppsSnapshot["target"] = !this.available()
      ? "unavailable"
      : cached
        ? designTarget(cached.detection).kind
        : "none";
    const candidates: DesignAppCandidate[] = [];
    let chosen: string[] = [];
    if (cached) {
      for (const app of cached.detection.apps) {
        if (app.kind !== "web") continue;
        candidates.push({
          appRoot: app.root,
          ...(app.framework ? { framework: app.framework } : {}),
          frameworkLabel: appLabel(app),
          ...(app.script ? { script: app.script } : {}),
          ...(app.name ? { name: app.name } : {}),
          ...(app.mock ? { mock: true as const } : {}),
        });
      }
      chosen = configuredRoots(cached.config, cached.detection);
      for (const root of this.toggleRoots(cached.detection, cached.config)) {
        if (known.some((entry) => entry.appRoot === root)) continue;
        apps.push(
          this.blankStatus(
            workspaceId,
            root,
            this.resolveApp(cached.detection, cached.config, root),
          ),
        );
      }
      // D7: url roots are listed as attached apps; a refused url says why (B-m4).
      for (const root of attachRoots(cached.config)) {
        if (known.some((entry) => entry.appRoot === root.root)) continue;
        const app = cached.detection.apps.find(
          (candidate) => candidate.root === root.root && candidate.kind === "web",
        );
        const blank = this.blankStatus(
          workspaceId,
          root.root,
          app ? { ...app, script: undefined } : undefined,
          "attached",
        );
        apps.push({
          ...blank,
          ...(root.url !== undefined ? { url: root.url } : {}),
          ...(root.refused ? { problem: { problem: "attach-url-invalid" } } : {}),
        });
      }
    }
    const offer =
      this.available() && cached && (target === "react-nonweb" || target === "none")
        ? this.mockOffers.get(workspaceId)
        : undefined;
    const problem = this.mockProblems.get(workspaceId);
    return {
      workspaceId,
      target,
      apps,
      candidates,
      chosen,
      ...(offer ? { mock: { ...offer, ...(problem ? { problem } : {}) } } : {}),
    };
  }

  private emit(workspaceId: string): void {
    if (!this.statusListeners.size) return;
    const snapshot = this.snapshotNow(workspaceId);
    for (const listener of this.statusListeners) {
      try {
        listener(snapshot);
      } catch (error) {
        this.deps.log?.("design-app-status-listener-failed", { error: String(error) });
      }
    }
  }

  private originsChanged(): void {
    for (const listener of this.originListeners) {
      try {
        listener();
      } catch (error) {
        this.deps.log?.("design-app-origins-listener-failed", { error: String(error) });
      }
    }
  }

  private parseOrigin(origin: string): URL | undefined {
    if (typeof origin !== "string" || origin.length > 256) return undefined;
    try {
      const url = new URL(origin);
      return url.origin === origin ? url : undefined;
    } catch {
      return undefined;
    }
  }
}

/** 3b: what a route walk depends on in a detection — each web root, its framework and (3d) the design app marker. */
function detectionShape(detection: WebAppDetection): string {
  return JSON.stringify(
    detection.apps
      .filter((app) => app.kind === "web")
      .map((app) => [app.root, app.framework ?? null, app.mock === true]),
  );
}

/** The design app as detection will see it once written: Vite on npm, in its own install root (S108). */
function mockAppFor(folder: string): DetectedApp {
  return {
    root: folder,
    name: "design-app",
    kind: "web",
    reason: "ok",
    framework: "vite",
    script: "dev",
    scripts: ["dev"],
    usesReact: true,
    packageManager: {
      name: "npm",
      source: "lockfile",
      lockfile: "package-lock.json",
      lockfileLevelsUp: 0,
    },
    installRoot: folder,
    installed: false,
    mock: true,
  };
}

const MAX_CARD_PACKAGES = 20;

/** The scaffold card (S102): the folder, the files, the install and run commands, and the template's own packages. */
/** Whether the offer read after the card is the one the card asked about: the same kind, folder and source. */
function sameMockOffer(
  shown: Extract<DesignMockOffer, { offer: "react-nonweb" | "starter" }>,
  now: Exclude<DesignMockOffer, { offer: "refused" }>,
): boolean {
  if (now.offer !== shown.offer || now.folder !== shown.folder) return false;
  if (shown.offer === "react-nonweb" && now.offer === "react-nonweb")
    return (
      now.source === shown.source &&
      now.shell === shown.shell &&
      now.reactNative === shown.reactNative
    );
  return true;
}

function scaffoldCard(
  input: Pick<DesignAppScaffoldInput, "chatId">,
  workspaceId: string,
  offer: Extract<DesignMockOffer, { offer: "react-nonweb" | "starter" }>,
  files: ReadonlyMap<string, Buffer>,
): ScaffoldConsentCard | undefined {
  const pkgBytes = files.get("package.json");
  if (!pkgBytes) return undefined;
  let pkg: {
    scripts?: Record<string, unknown>;
    dependencies?: Record<string, unknown>;
    devDependencies?: Record<string, unknown>;
  };
  try {
    pkg = JSON.parse(pkgBytes.toString("utf8"));
  } catch {
    return undefined;
  }
  const dev = pkg.scripts?.dev;
  if (typeof dev !== "string") return undefined;
  const packages = [
    ...Object.entries(pkg.dependencies ?? {}),
    ...Object.entries(pkg.devDependencies ?? {}),
  ]
    .filter((entry): entry is [string, string] => typeof entry[1] === "string")
    .slice(0, MAX_CARD_PACKAGES)
    .map(([name, version]) => ({ name, version }));
  const shellLabel =
    offer.offer === "react-nonweb"
      ? offer.reactNative
        ? "React Native"
        : offer.shell
          ? SHELL_LABELS[offer.shell]
          : undefined
      : undefined;
  return {
    kind: "scaffold",
    chatId: input.chatId,
    workspaceId,
    folder: offer.folder,
    mockKind: offer.offer,
    ...(shellLabel ? { shellLabel } : {}),
    installCommand: "npm ci",
    runCommand: "npm run dev",
    scripts: [{ name: "dev", text: dev }],
    packages,
    files: [...files.keys()].sort(),
  };
}
