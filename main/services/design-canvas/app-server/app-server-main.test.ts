import assert from "node:assert/strict";
import test from "node:test";
import type {
  DesignAppsSnapshot,
  DesignAppStatus,
} from "../../../../renderer/shared/design-app.js";
import {
  BackgroundJobLimitError,
  type DesignJobView,
  type DesignLogRead,
  type StartDesignJobInput,
} from "../../follow-through/background-jobs.js";
import type { JobSockets } from "../../follow-through/listening-ports.js";
import { WorkspaceMutationGate } from "../../workspace-mutation-gate.js";
import type { CanvasConfig } from "../canvas-config.js";
import type { AttachCheck, DesignAppAttachDeps } from "./app-attach.js";
import { DesignAppConsent, type DesignAppConsentOwner } from "./app-consent.js";
import type { LaunchSurfaceProblem, LaunchSurfaceRead } from "./app-fingerprint.js";
import { missingModuleHint } from "./app-launch-core.js";
import type {
  DesignAppAttachRecord,
  DesignAppConsentRecord,
  DesignAppInstallRecord,
  DesignAppRecords,
} from "./app-records.js";
import type { DetectedApp } from "./app-server-core.js";
import {
  DESIGN_APP_INSTALL_TIMEOUT_MS,
  DESIGN_APP_PRESENCE_GRACE_MS,
  DESIGN_APP_READY_CAP_MS,
  DESIGN_APP_READY_IDLE_MS,
  DesignAppServers,
  type DesignAppServersDeps,
  type DesignWorkspace,
} from "./app-server-main.js";
import type { AppToolchain } from "./app-toolchain.js";
import { routeAppOf } from "./app-routes-core.js";

// ── Fakes ──

async function settle(): Promise<void> {
  for (let index = 0; index < 20; index += 1) await new Promise((resolve) => setImmediate(resolve));
}

class FakeClock {
  now = 1_000;
  private nextId = 1;
  private timers = new Map<number, { at: number; fn: () => void }>();
  set = (fn: () => void, ms: number): number => {
    const id = this.nextId++;
    this.timers.set(id, { at: this.now + Math.max(0, ms), fn });
    return id;
  };
  clear = (id: unknown): void => {
    this.timers.delete(id as number);
  };
  async advance(ms: number): Promise<void> {
    const target = this.now + ms;
    for (;;) {
      const due = [...this.timers.entries()]
        .filter(([, timer]) => timer.at <= target)
        .sort(([, a], [, b]) => a.at - b.at)[0];
      if (!due) break;
      this.timers.delete(due[0]);
      this.now = due[1].at;
      due[1].fn();
      await settle();
    }
    this.now = target;
    await settle();
  }
  pending(): number {
    return this.timers.size;
  }
}

type FakeJob = { input: StartDesignJobInput; view: DesignJobView; tail: string };

class FakeJobs {
  jobs: FakeJob[] = [];
  sockets = new Map<string, JobSockets>();
  socketCalls: string[][] = [];
  stopCalls: string[] = [];
  logReads: Array<{ jobId: string; after: number; maxBytes: number }> = [];
  full = false;
  private listeners = new Set<(view: DesignJobView) => void>();
  constructor(
    private readonly clock: FakeClock,
    private readonly order: string[],
  ) {}
  onChange = (listener: (view: DesignJobView) => void) => {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  };
  private emit(job: FakeJob) {
    for (const listener of this.listeners) listener({ ...job.view });
  }
  startDesign = (input: StartDesignJobInput): DesignJobView => {
    if (this.full) throw new BackgroundJobLimitError("Design mode already runs 8 apps.");
    this.order.push(`spawn:${input.argv.args.join(" ")}`);
    const view: DesignJobView = {
      id: `job_${String(this.jobs.length + 1).padStart(8, "0")}`,
      workspaceId: input.workspaceId,
      command: input.display,
      state: "running",
      startedAt: this.clock.now,
      outputBytes: 0,
      owner: "design",
      appRoot: input.appRoot,
      oldestKeptByte: 0,
    };
    this.jobs.push({ input, view, tail: "" });
    return { ...view };
  };
  stopDesign = async (jobId: string): Promise<DesignJobView> => {
    this.stopCalls.push(jobId);
    const job = this.byId(jobId);
    if (job.view.state === "running") {
      job.view = { ...job.view, state: "stopped", endReason: "person", endedAt: this.clock.now };
      this.emit(job);
    }
    return { ...job.view };
  };
  getDesign = (jobId: string) => {
    const job = this.jobs.find((entry) => entry.view.id === jobId);
    return job ? { ...job.view } : undefined;
  };
  designTail = (jobId: string) => this.jobs.find((entry) => entry.view.id === jobId)?.tail ?? "";
  /** 2c: the person's processes, for attached servers' subtrees. */
  /** `ident`: what `ps` shows as the process's identity; `start-<pid>` unless a test changes it (an exec in place). */
  procs = new Map<
    number,
    { ppid: number; uid: number; ident?: string; sockets: Array<{ address: string; port: number }> }
  >();
  private row = (member: number) => {
    const proc = this.procs.get(member)!;
    return {
      pid: member,
      ppid: proc.ppid,
      pgid: member,
      uid: proc.uid,
      ident: proc.ident ?? `start-${member}`,
    };
  };
  rootCalls: string[][] = [];
  /** Attach roots whose socket read fails; "with-rows" still answers the subtree's rows, as Linux does for an unreadable process (A-m1). */
  rootFails: boolean | "with-rows" = false;
  designSockets = async (jobIds: readonly string[], roots?: ReadonlyMap<string, number>) => {
    this.socketCalls.push([...jobIds]);
    const answers = new Map<string, JobSockets>(
      jobIds.map((id) => [id, this.sockets.get(id) ?? { ok: true as const, sockets: [] }]),
    );
    if (roots) {
      this.rootCalls.push([...roots.keys()]);
      for (const [key, pid] of roots) {
        const tree: number[] = [];
        const queue = this.procs.has(pid) ? [pid] : [];
        while (queue.length) {
          const next = queue.shift()!;
          tree.push(next);
          for (const [child, proc] of this.procs) if (proc.ppid === next) queue.push(child);
        }
        if (this.rootFails) {
          const rows = tree.map(this.row);
          answers.set(key, {
            ok: false,
            reason: "lsof reported a problem",
            ...(this.rootFails === "with-rows" ? { rows } : {}),
          });
          continue;
        }
        answers.set(key, {
          ok: true,
          sockets: tree.flatMap((member) =>
            this.procs.get(member)!.sockets.map((socket) => ({ pid: member, ...socket })),
          ),
          rows: tree.map(this.row),
        });
      }
    }
    return answers;
  };
  readDesignLog = async (
    jobId: string,
    options: { after: number; maxBytes: number },
  ): Promise<DesignLogRead> => {
    this.logReads.push({ jobId, ...options });
    // Like `BackgroundJobs`: a cursor past the end reads nothing from the end.
    const tail = this.designTail(jobId);
    const from = Math.min(Math.max(0, options.after), tail.length);
    const text = tail.slice(from, from + options.maxBytes);
    return { text, from, next: from + text.length, end: tail.length, truncated: false };
  };
  byId(jobId: string): FakeJob {
    const job = this.jobs.find((entry) => entry.view.id === jobId);
    assert.ok(job, jobId);
    return job;
  }
  last(): FakeJob {
    const job = this.jobs[this.jobs.length - 1];
    assert.ok(job, "a job was started");
    return job;
  }
  /** Like `BackgroundJobs`, output is no change event: readers see it in the view and the tail. */
  output(jobId: string, text: string) {
    const job = this.byId(jobId);
    job.tail += text;
    job.view = { ...job.view, outputBytes: job.view.outputBytes + Buffer.byteLength(text) };
  }
  exit(jobId: string, code: number | null, signal?: string) {
    const job = this.byId(jobId);
    job.view = {
      ...job.view,
      state: code === 0 ? "exited" : "failed",
      exitCode: code,
      ...(signal ? { signal } : {}),
      endedAt: this.clock.now,
    };
    this.emit(job);
  }
  /** `stopWorkspace` or quit stopping a job from outside the service. */
  stoppedElsewhere(jobId: string) {
    const job = this.byId(jobId);
    job.view = {
      ...job.view,
      state: "stopped",
      endReason: "access-changed",
      endedAt: this.clock.now,
    };
    this.emit(job);
  }
  running(): FakeJob[] {
    return this.jobs.filter((job) => job.view.state === "running");
  }
}

function fakeOwner(id = 7, kind?: "remote") {
  const sent: Array<{ channel: string; payload: Record<string, unknown> }> = [];
  const owner: DesignAppConsentOwner & { sent: typeof sent } = {
    ...(kind ? { kind } : {}),
    id,
    documentId: `doc-${id}`,
    isDestroyed: () => false,
    send: (channel, payload) => {
      sent.push({ channel, payload: payload as Record<string, unknown> });
    },
    onInvalidated: () => () => undefined,
    sent,
  };
  return owner;
}

class FakeViews {
  private counts = new Map<string, number>();
  private listeners = new Set<(workspaceId: string, count: number) => void>();
  constructor(private readonly initial: number) {}
  visible = (workspaceId: string) => this.counts.get(workspaceId) ?? this.initial;
  onPresence = (listener: (workspaceId: string, count: number) => void) => {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  };
  set(workspaceId: string, count: number) {
    this.counts.set(workspaceId, count);
    for (const listener of this.listeners) listener(workspaceId, count);
  }
}

function webApp(overrides: Partial<DetectedApp> = {}): DetectedApp {
  return {
    root: ".",
    name: "web",
    kind: "web",
    reason: "ok",
    framework: "vite",
    script: "dev",
    scripts: ["build", "dev"],
    usesReact: true,
    packageManager: {
      name: "npm",
      source: "lockfile",
      lockfile: "package-lock.json",
      lockfileLevelsUp: 0,
    },
    installRoot: overrides.root ?? ".",
    installed: true,
    ...overrides,
  };
}

/** `app-records.ts` without the file: the same answers, synchronous underneath, so fake timers settle in a few turns. */
function memoryRecords(): DesignAppRecords {
  const consents = new Map<string, DesignAppConsentRecord>();
  const installs = new Map<string, DesignAppInstallRecord>();
  const ports = new Map<string, number>();
  const attaches = new Map<string, DesignAppAttachRecord>();
  const key = (workspaceId: string, root: string) => `${workspaceId}\0${root}`;
  return {
    consentOf: async (workspaceId, appRoot) => consents.get(key(workspaceId, appRoot)),
    approveShown: async (workspaceId, appRoot, consent, shown, current) => {
      if (shown !== current) return false;
      consents.set(key(workspaceId, appRoot), { fingerprint: shown, ...consent, at: 1 });
      return true;
    },
    installOf: async (workspaceId, installRoot) => installs.get(key(workspaceId, installRoot)),
    markInstall: async (workspaceId, installRoot, record) => {
      installs.set(key(workspaceId, installRoot), { ...record, at: 1 });
    },
    portOf: async (workspaceId, appRoot) => ports.get(key(workspaceId, appRoot)),
    setPort: async (workspaceId, appRoot, port) => {
      ports.set(key(workspaceId, appRoot), port);
    },
    attachOf: async (workspaceId, appRoot) => attaches.get(key(workspaceId, appRoot)),
    approveAttach: async (workspaceId, appRoot, record) => {
      attaches.set(key(workspaceId, appRoot), { ...record, at: 1 });
    },
    boardConsentOf: async () => undefined,
    approveBoardShown: async () => true,
    boardPortOf: async () => undefined,
    setBoardPort: async () => {},
    forgetWorkspace: async (workspaceId) => {
      for (const map of [consents, installs, ports, attaches])
        for (const name of [...map.keys()])
          if (name.startsWith(`${workspaceId}\0`)) map.delete(name);
    },
  };
}

const NODE = "/opt/tools/bin/node";
const MANAGER = "/opt/tools/bin/npm";

interface Options {
  apps?: DetectedApp[];
  config?: CanvasConfig | null;
  visible?: number;
  recovery?: Promise<boolean>;
}

function harness(_t: test.TestContext, options: Options = {}) {
  const clock = new FakeClock();
  const order: string[] = [];
  const jobs = new FakeJobs(clock, order);
  const owner = fakeOwner();
  const views = new FakeViews(options.visible ?? 1);
  const gate = new WorkspaceMutationGate();
  const reports: Array<Record<string, unknown>> = [];
  const statuses: DesignAppsSnapshot[] = [];
  const workspaces = new Map<string, DesignWorkspace>([
    ["ws", { id: "ws", path: "/w/ws", permission: "full" }],
    ["other", { id: "other", path: "/w/other", permission: "full" }],
  ]);
  const state = {
    apps: options.apps ?? [webApp()],
    config: options.config ?? null,
    fingerprints: new Map<string, string>(),
    surfaceProblem: undefined as LaunchSurfaceProblem | undefined,
    /** A launch-surface read that throws, as a folder swapped or deleted mid-read does. */
    surfaceThrows: undefined as Error | undefined,
    toolchain: { ok: true, node: NODE, manager: { name: "npm", path: MANAGER } } as AppToolchain,
    lockHash: "L1",
    calls: { detect: 0, toolchain: 0, fingerprint: 0, config: 0 },
    portCalls: [] as Array<{ sticky?: number; fallback: number }>,
    osPorts: 40_000,
    saved: [] as Array<{ root: string; script: string }>,
    /** The real folder a workspace path resolves to when the surface is read (a link's target). */
    checkouts: new Map<string, string>(),
    /** The real folder a relative app or install root resolved to when the surface was read. */
    realDirs: new Map<string, string>(),
    /** A validated folder was renamed and its name reused between the read and the spawn. */
    dirsSwapped: false,
  };
  const records = memoryRecords();
  const consent = new DesignAppConsent();
  // 2c: the person's server and the scripted attach code.
  const holder = {
    pid: 300,
    ppid: 30,
    ident: "start-300",
    port: 5173,
    origin: "http://127.0.0.1:5173",
    held: ["127.0.0.1"],
    processName: "vite",
    folder: ".",
  };
  jobs.procs.set(30, { ppid: 1, uid: 501, sockets: [] });
  jobs.procs.set(300, { ppid: 30, uid: 501, sockets: [{ address: "127.0.0.1", port: 5173 }] });
  const attachCalls = {
    scans: [] as Array<{ roots: readonly string[]; busyRoots: ReadonlySet<string> }>,
    checks: [] as Array<{ appRoot: string; port: number; pid?: number }>,
    rebinds: 0,
    rebindInputs: [] as Array<Parameters<DesignAppAttachDeps["rebind"]>[0]>,
    rechecks: [] as Array<Parameters<DesignAppAttachDeps["recheck"]>[0]>,
  };
  const attachState = {
    check: undefined as
      | undefined
      | ((input: { appRoot: string; port: number; pid?: number }) => AttachCheck),
    scan: { ok: true, incomplete: false, servers: [] } as Awaited<
      ReturnType<DesignAppAttachDeps["scan"]>
    >,
    rebind: undefined as Awaited<ReturnType<DesignAppAttachDeps["rebind"]>>,
    /** What each tick's re-check of the holder's folder and its subtree's job marks finds. */
    recheck: { ok: true } as Awaited<ReturnType<DesignAppAttachDeps["recheck"]>>,
    real: new Map<string, string>(),
    clears: 0,
  };
  const deps: DesignAppServersDeps = {
    jobs,
    onJobChange: jobs.onChange,
    detect: async () => {
      state.calls.detect += 1;
      return { apps: state.apps.map((app) => ({ ...app })), truncated: false };
    },
    readConfig: async () => {
      state.calls.config += 1;
      return state.config;
    },
    saveConfigApp: async (_root, app) => {
      order.push(`save:${app.root}:${app.script}`);
      state.saved.push(app);
      return "saved";
    },
    toolchain: async () => {
      state.calls.toolchain += 1;
      return state.toolchain;
    },
    fingerprint: async (root, app): Promise<LaunchSurfaceRead | LaunchSurfaceProblem> => {
      state.calls.fingerprint += 1;
      if (state.surfaceProblem) return state.surfaceProblem;
      if (state.surfaceThrows) throw state.surfaceThrows;
      const script = app.script!;
      return {
        fingerprint: state.fingerprints.get(app.root) ?? "F1",
        surface: {
          checkout: state.checkouts.get(root) ?? root,
          appRoot: app.root,
          installRoot: app.installRoot,
          lockfileLevelsUp: app.packageManager.lockfileLevelsUp,
          manager: app.packageManager.name,
          script,
          scripts: { [`app:${script}`]: "vite" },
          packageManager: { app: undefined, install: undefined },
          devEngines: { app: undefined, install: undefined },
          installArgv: ["npm", "ci"],
          runArgv: ["npm", "run", script],
          files: [],
        },
        scripts: [{ name: script, text: "vite" }],
        launchFiles: ["vite.config.ts"],
        packageName: app.name,
        lockHash: state.lockHash,
        dirs: (() => {
          const checkout = state.checkouts.get(root) ?? root;
          const under = (relative: string) =>
            relative === "." ? checkout : `${checkout}/${relative}`;
          return {
            app: state.realDirs.get(app.root) ?? under(app.root),
            install: state.realDirs.get(app.installRoot) ?? under(app.installRoot),
            ids: { app: "1:1", install: "1:2" },
          };
        })(),
      };
    },
    dirsUnchanged: async () => !state.dirsSwapped,
    records,
    choosePort: async (input) => {
      state.portCalls.push(input);
      return input.sticky ?? input.fallback;
    },
    osPort: async () => (state.osPorts += 1),
    consent,
    views,
    workspace: async (id) => {
      const record = workspaces.get(id);
      return record ? { ...record } : undefined;
    },
    gate,
    recoveryReady: options.recovery ?? Promise.resolve(true),
    launchEnv: () => ({
      env: { PATH: "/usr/bin", OPENAI_API_KEY: "sk-secret", NODE_ENV: "production" },
      providerKeys: ["OPENAI_API_KEY"],
    }),
    report: (event) => reports.push({ ...event }),
    now: () => clock.now,
    timers: { set: clock.set, clear: clock.clear },
    platform: "darwin",
    attach: {
      uid: 501,
      scan: async (input) => {
        attachCalls.scans.push(input);
        return attachState.scan;
      },
      check: async (input) => {
        attachCalls.checks.push(input);
        if (attachState.check) return attachState.check(input);
        if (input.pid !== undefined && input.pid !== holder.pid)
          return { ok: false, problem: "attach-not-in-app" };
        if (!jobs.procs.has(holder.pid) || input.port !== holder.port)
          return { ok: false, problem: "attach-unreachable" };
        const { port: _port, ...rest } = holder;
        return { ok: true, ...rest, held: [...rest.held] };
      },
      rebind: async (input) => {
        attachCalls.rebinds += 1;
        attachCalls.rebindInputs.push(input);
        return attachState.rebind;
      },
      recheck: async (input) => {
        attachCalls.rechecks.push({ ...input, subtree: [...input.subtree] });
        return attachState.recheck;
      },
      realpath: async (target) => attachState.real.get(target) ?? target,
    },
    clearToolchainCache: () => {
      attachState.clears += 1;
    },
  };
  const servers = new DesignAppServers(deps);
  servers.onStatus((snapshot) => statuses.push(snapshot));
  const origins = { changes: 0 };
  servers.onOriginsChanged(() => {
    origins.changes += 1;
  });
  const cards = () =>
    owner.sent
      .filter((entry) => entry.channel === "designApp:consent")
      .map((entry) => entry.payload);
  const closedCards = () =>
    owner.sent
      .filter((entry) => entry.channel === "designApp:consentClosed")
      .map((entry) => entry.payload.requestId);
  const openCard = () => cards().find((card) => !closedCards().includes(card.requestId));
  const answer = async (value: "allow" | "decline") => {
    const card = openCard();
    assert.ok(card, "a card is waiting");
    assert.equal(consent.answer(card.requestId, value, owner), true);
    await settle();
  };
  const input = (overrides: Partial<Parameters<DesignAppServers["start"]>[0]> = {}) => ({
    workspaceId: "ws",
    appRoot: ".",
    by: "person" as const,
    chatId: "chat-1",
    owner,
    permission: "full" as const,
    ...overrides,
  });
  const latest = (appRoot = ".", workspaceId = "ws"): DesignAppStatus | undefined => {
    for (let index = statuses.length - 1; index >= 0; index -= 1) {
      const snapshot = statuses[index]!;
      if (snapshot.workspaceId !== workspaceId) continue;
      const found = snapshot.apps.find((app) => app.appRoot === appRoot);
      if (found) return found;
    }
    return undefined;
  };
  const phases = (appRoot = ".") => {
    const seen: string[] = [];
    for (const snapshot of statuses) {
      const app = snapshot.apps.find(
        (entry) => entry.appRoot === appRoot && snapshot.workspaceId === "ws",
      );
      if (app && seen[seen.length - 1] !== app.phase) seen.push(app.phase);
    }
    return seen;
  };
  /** The server job prints its URL and holds the planned port on 127.0.0.1; one poll later it runs. */
  const makeReady = async (job = jobs.last(), port = plannedPort(job)) => {
    jobs.output(job.view.id, `  ➜  Local:   http://127.0.0.1:${port}/\n`);
    jobs.sockets.set(job.view.id, {
      ok: true,
      sockets: [{ pid: 101, address: "127.0.0.1", port }],
    });
    await clock.advance(500);
  };
  /** Start, allow the card if one shows, and become ready. */
  const runApp = async (overrides: Partial<Parameters<DesignAppServers["start"]>[0]> = {}) => {
    const started = servers.start(input(overrides));
    await settle();
    if (openCard()) await answer("allow");
    await makeReady();
    return started;
  };
  const connect = (overrides: Partial<Parameters<DesignAppServers["connect"]>[0]> = {}) =>
    servers.connect({
      workspaceId: "ws",
      chatId: "chat-1",
      by: "person",
      owner,
      permission: "full",
      port: holder.port,
      pid: holder.pid,
      ...overrides,
    });
  return {
    servers,
    deps,
    clock,
    jobs,
    owner,
    views,
    gate,
    reports,
    statuses,
    workspaces,
    state,
    records,
    consent,
    order,
    cards,
    openCard,
    answer,
    input,
    latest,
    phases,
    makeReady,
    runApp,
    holder,
    attachCalls,
    attachState,
    origins,
    connect,
  };
}

function plannedPort(job: FakeJob): number {
  const args = job.input.argv.args;
  const index = args.indexOf("--port");
  return index >= 0 ? Number(args[index + 1]) : Number(job.input.env.PORT);
}

// ── Starting ──

test("the first start asks, and Allow installs when node_modules is missing, then starts, then runs at http://127.0.0.1:<port>", async (t) => {
  const h = harness(t, { apps: [webApp({ installed: false })] });
  const started = h.servers.start(h.input());
  await settle();
  const card = h.openCard();
  assert.ok(card);
  assert.equal(card.kind, "launch");
  assert.equal(card.reason, "first");
  assert.equal(card.appRoot, ".");
  assert.equal(card.frameworkLabel, "Vite");
  assert.equal(card.packageName, "web");
  assert.equal(card.runCommand, "npm run dev");
  assert.equal(card.installCommand, "npm ci");
  assert.deepEqual(card.scripts, [{ name: "dev", text: "vite" }]);
  assert.deepEqual(card.launchFiles, ["vite.config.ts"]);
  assert.equal(card.savesChoice, false);
  assert.equal(h.jobs.jobs.length, 0, "nothing runs before Allow");

  await h.answer("allow");
  const install = h.jobs.last();
  assert.deepEqual(install.input.argv, { file: MANAGER, args: ["ci"] });
  assert.equal(install.input.cwd, "/w/ws");
  assert.equal((await h.records.installOf("ws", "."))?.state, "started");

  h.state.apps = [webApp({ installed: true })];
  h.jobs.exit(install.view.id, 0);
  await settle();
  assert.equal((await h.records.installOf("ws", "."))?.state, "done");
  const server = h.jobs.last();
  assert.notEqual(server, install);
  assert.deepEqual(server.input.argv, {
    file: MANAGER,
    args: ["run", "dev", "--", "--host", "127.0.0.1", "--port", "5173", "--strictPort"],
  });
  assert.equal(server.input.env.OPENAI_API_KEY, undefined, "provider keys are scrubbed");
  assert.equal(server.input.env.NODE_ENV, undefined);
  assert.equal(server.input.env.BROWSER, "none");
  assert.ok(server.input.env.PATH?.startsWith("/opt/tools/bin"));

  await h.makeReady();
  const status = await started;
  assert.equal(status.phase, "running");
  assert.equal(status.origin, "http://127.0.0.1:5173");
  assert.equal(status.port, 5173);
  assert.equal(status.startedBy, "person");
  assert.equal(status.manager, "npm");
  assert.equal(status.script, "dev");
  assert.deepEqual(h.phases(), ["consent", "installing", "starting", "running"]);
  assert.deepEqual(h.reports, [{ framework: "vite", manager: "npm", outcome: "running" }]);
});

test("a second start with the same fingerprint asks nothing", async (t) => {
  const h = harness(t);
  await h.runApp();
  await h.servers.stop("ws", ".");
  const again = h.servers.start(h.input());
  await settle();
  assert.equal(h.openCard(), undefined);
  await h.makeReady();
  assert.equal((await again).phase, "running");
  assert.equal(h.cards().length, 1);
});

test("a start while running answers running, and a changed script asks again with reason changed; Not now leaves it stopped with consent-declined", async (t) => {
  const h = harness(t);
  await h.runApp();
  assert.equal((await h.servers.start(h.input())).phase, "running");
  assert.equal(h.jobs.jobs.length, 1);
  await h.servers.stop("ws", ".");
  h.state.fingerprints.set(".", "F2");
  const again = h.servers.start(h.input());
  await settle();
  assert.equal(h.openCard()?.reason, "changed");
  await h.answer("decline");
  const status = await again;
  assert.equal(status.phase, "stopped");
  assert.deepEqual(status.problem, { problem: "consent-declined" });
  assert.equal(h.jobs.jobs.length, 1, "no new job");
  assert.equal(h.reports.length, 1, "a decline sends nothing");
});

test("a consent given without the install line asks again with reason install when an install becomes needed", async (t) => {
  const h = harness(t);
  await h.runApp();
  assert.equal((await h.records.consentOf("ws", "."))?.installShown, false);
  await h.servers.stop("ws", ".");
  h.state.apps = [webApp({ installed: false })];
  void h.servers.start(h.input());
  await settle();
  assert.equal(h.openCard()?.reason, "install");
  assert.equal(h.openCard()?.installCommand, "npm ci");
});

test("before each spawn, detection, toolchain and fingerprint run again", async (t) => {
  const h = harness(t, { apps: [webApp({ installed: false })] });
  const started = h.servers.start(h.input());
  await settle();
  await h.answer("allow");
  const install = h.jobs.last();
  const before = { ...h.state.calls };
  h.state.apps = [webApp({ installed: true })];
  h.state.fingerprints.set(".", "F2");
  h.jobs.exit(install.view.id, 0);
  await settle();
  assert.ok(
    h.state.calls.detect > before.detect &&
      h.state.calls.toolchain > before.toolchain &&
      h.state.calls.fingerprint > before.fingerprint,
  );
  assert.equal(h.jobs.jobs.length, 1, "the changed repo is not started");
  assert.equal(h.openCard()?.reason, "changed", "a second card");
  await h.answer("allow");
  await h.makeReady();
  assert.equal((await started).phase, "running");
  assert.equal((await h.records.consentOf("ws", "."))?.fingerprint, "F2");

  // A changed manager path is the environment, not the repo: no card, the new path runs.
  await h.servers.stop("ws", ".");
  h.state.toolchain = {
    ok: true,
    node: "/usr/local/bin/node",
    manager: { name: "npm", path: "/usr/local/bin/npm" },
  };
  const cardsBefore = h.cards().length;
  const again = h.servers.start(h.input());
  await settle();
  assert.equal(h.cards().length, cardsBefore);
  assert.equal(h.jobs.last().input.argv.file, "/usr/local/bin/npm");
  await h.makeReady();
  assert.equal((await again).phase, "running");
});

test("a repo change between the card and Allow asks again with reason changed, and nothing runs until the new card is allowed", async (t) => {
  const h = harness(t);
  const started = h.servers.start(h.input());
  await settle();
  assert.equal(h.openCard()?.reason, "first");
  h.state.fingerprints.set(".", "F2");
  await h.answer("allow");
  assert.equal(h.jobs.jobs.length, 0);
  assert.equal(
    await h.records.consentOf("ws", "."),
    undefined,
    "the shown fingerprint is not stored",
  );
  assert.equal(h.openCard()?.reason, "changed");
  await h.answer("allow");
  await h.makeReady();
  assert.equal((await started).phase, "running");
  assert.equal((await h.records.consentOf("ws", "."))?.fingerprint, "F2");
});

test("with permission none, a read-only caller, or a Remote owner, start, restart and choose are refused with no-access or desktop-only, and nothing is read", async (t) => {
  const h = harness(t);
  await h.runApp();
  await h.servers.stop("ws", ".");
  const calls = { ...h.state.calls };
  const remote = fakeOwner(0, "remote");
  const refusals: Array<[Promise<DesignAppStatus>, string]> = [
    [h.servers.start(h.input({ permission: "none" })), "no-access"],
    [h.servers.start(h.input({ permission: "read-only" })), "no-access"],
    [h.servers.start(h.input({ owner: remote })), "desktop-only"],
    [h.servers.start(h.input({ owner: undefined })), "desktop-only"],
    [h.servers.start(h.input({ owner: fakeOwner(0) })), "desktop-only"],
    [h.servers.restart(h.input({ owner: remote })), "desktop-only"],
    [h.servers.restart(h.input({ permission: "none" })), "no-access"],
    [h.servers.choose({ ...h.input({ owner: remote }), appRoot: "." }), "desktop-only"],
    [h.servers.choose({ ...h.input({ permission: "read-only" }), appRoot: "." }), "no-access"],
  ];
  for (const [result, problem] of refusals) assert.equal((await result).problem?.problem, problem);
  assert.deepEqual(h.state.calls, calls, "no detection, config, toolchain or fingerprint read");
  assert.equal(remote.sent.length, 0);
  assert.equal(h.jobs.jobs.length, 1);
});

test("start waits for recoveryReady, and a failed recovery ends with recovery-failed", async (t) => {
  let finish!: (ready: boolean) => void;
  const h = harness(t, { recovery: new Promise<boolean>((resolve) => (finish = resolve)) });
  const started = h.servers.start(h.input());
  await settle();
  assert.equal(h.state.calls.detect, 0, "nothing is read before recovery");
  finish(false);
  const status = await started;
  assert.deepEqual(status.problem, { problem: "recovery-failed" });
  assert.equal(h.state.calls.detect, 0);
  assert.equal(h.reports.length, 0);
});

test("a toolchain problem ends the attempt with that problem and sends design_app_started failed without manager", async (t) => {
  const h = harness(t);
  h.state.toolchain = { ok: false, problem: "manager-missing", manager: "npm" };
  const status = await h.servers.start(h.input());
  assert.deepEqual(status.problem, { problem: "manager-missing", manager: "npm" });
  assert.equal(status.phase, "stopped");
  assert.equal(h.cards().length, 0, "no card for an app that can't run");
  assert.deepEqual(h.reports, [{ framework: "vite", outcome: "failed" }]);
});

test("a launch file Aiden can't read refuses the start without a card", async (t) => {
  const h = harness(t);
  h.state.surfaceProblem = { problem: "launch-file-unreadable", file: "vite.config.ts" };
  const status = await h.servers.start(h.input());
  assert.deepEqual(status.problem, { problem: "launch-file-unreadable", file: "vite.config.ts" });
  assert.equal(h.cards().length, 0);
  assert.equal(h.reports.length, 0);
});

test("node_modules present and no install record skips the install; a started record reinstalls; restart with install reinstalls", async (t) => {
  const h = harness(t);
  await h.runApp();
  assert.equal(h.jobs.jobs.length, 1, "no install");
  await h.servers.stop("ws", ".");
  await h.records.markInstall("ws", ".", { state: "started", manager: "npm", lockHash: "L1" });
  void h.servers.start(h.input());
  await settle();
  await h.answer("allow"); // the old consent didn't show the install line
  assert.deepEqual(h.jobs.last().input.argv.args, ["ci"]);
  h.jobs.exit(h.jobs.last().view.id, 0);
  await settle();
  await h.makeReady();
  const count = h.jobs.jobs.length;
  const restarted = h.servers.restart({ ...h.input(), install: true });
  await settle();
  assert.deepEqual(h.jobs.jobs[count]!.input.argv.args, ["ci"], "restart with install reinstalls");
  h.jobs.exit(h.jobs.jobs[count]!.view.id, 0);
  await settle();
  await h.makeReady();
  assert.equal((await restarted).phase, "running");
});

test("an enclosing lockfile never installs: with node_modules it starts, restart with install and a start without node_modules end with install-outside-workspace", async (t) => {
  const enclosing = {
    name: "npm" as const,
    source: "enclosing" as const,
    lockfile: "package-lock.json",
    lockfileLevelsUp: 1,
  };
  const h = harness(t, { apps: [webApp({ packageManager: enclosing, installed: true })] });
  await h.runApp();
  assert.equal(h.jobs.jobs.length, 1);
  assert.notDeepEqual(h.jobs.jobs[0]!.input.argv.args, ["ci"]);
  const forced = await h.servers.restart({ ...h.input(), install: true });
  assert.deepEqual(
    forced.problem,
    { problem: "install-outside-workspace" },
    "an asked-for install says it can't run, not a silent start",
  );
  assert.equal(h.jobs.jobs.length, 1, "nothing installs or starts");
  await h.servers.stop("ws", ".");
  h.state.apps = [webApp({ packageManager: enclosing, installed: false })];
  const status = await h.servers.start(h.input());
  assert.deepEqual(status.problem, { problem: "install-outside-workspace" });
  assert.equal(h.jobs.jobs.length, 1);
  assert.deepEqual(h.reports[h.reports.length - 1], {
    framework: "vite",
    manager: "npm",
    outcome: "failed",
  });
});

test("an install exit 1 gives install-failed with the last lines, and the record stays started", async (t) => {
  const h = harness(t, { apps: [webApp({ installed: false })] });
  const started = h.servers.start(h.input());
  await settle();
  await h.answer("allow");
  const install = h.jobs.last();
  h.jobs.output(install.view.id, "npm ERR! code ERESOLVE\nnpm ERR! could not resolve\n");
  h.jobs.exit(install.view.id, 1);
  const status = await started;
  assert.equal(status.problem?.problem, "install-failed");
  assert.equal((status.problem as { exitCode: number }).exitCode, 1);
  assert.match((status.problem as { tail: string }).tail, /could not resolve/u);
  assert.equal((await h.records.installOf("ws", "."))?.state, "started");
  assert.equal(h.jobs.jobs.length, 1);
  assert.deepEqual(h.reports, [{ framework: "vite", manager: "npm", outcome: "failed" }]);
});

test("an install past 15 minutes is stopped with install-timeout", async (t) => {
  const h = harness(t, { apps: [webApp({ installed: false })] });
  const started = h.servers.start(h.input());
  await settle();
  await h.answer("allow");
  await h.clock.advance(DESIGN_APP_INSTALL_TIMEOUT_MS - 1);
  assert.equal(h.jobs.stopCalls.length, 0);
  await h.clock.advance(1);
  const status = await started;
  assert.deepEqual(status.problem, { problem: "install-timeout" });
  assert.deepEqual(h.jobs.stopCalls, [h.jobs.jobs[0]!.view.id]);
});

test("two chats starting the same app share one attempt, one card and one job", async (t) => {
  const h = harness(t);
  const first = h.servers.start(h.input());
  const second = h.servers.start(h.input({ chatId: "chat-2" }));
  await settle();
  assert.equal(h.cards().length, 1);
  await h.answer("allow");
  await h.makeReady();
  const [a, b] = await Promise.all([first, second]);
  assert.equal(a.phase, "running");
  assert.equal(b.phase, "running");
  assert.equal(h.jobs.jobs.length, 1);
});

test("a ninth design server gives job-limit", async (t) => {
  const h = harness(t);
  h.jobs.full = true;
  const started = h.servers.start(h.input());
  await settle();
  await h.answer("allow");
  const status = await started;
  assert.deepEqual(status.problem, { problem: "job-limit" });
  assert.deepEqual(h.reports, [{ framework: "vite", manager: "npm", outcome: "failed" }]);
});

// ── Workspace changes ──

test("a workspace mutation that begins during consent or install aborts the attempt and stops its job", async (t) => {
  const h = harness(t, { apps: [webApp({ installed: false })] });
  const duringConsent = h.servers.start(h.input());
  await settle();
  const end = h.gate.begin("ws");
  assert.deepEqual((await duringConsent).problem, { problem: "interrupted" });
  assert.equal(h.openCard(), undefined, "the card closed");
  end();

  const duringInstall = h.servers.start(h.input());
  await settle();
  await h.answer("allow");
  const install = h.jobs.last();
  const release = h.gate.begin("ws");
  assert.deepEqual((await duringInstall).problem, { problem: "interrupted" });
  assert.deepEqual(h.jobs.stopCalls, [install.view.id]);
  release();
  assert.equal(h.reports.length, 0);
});

test("a rename-only update ends the attempt with interrupted; a permission change to none or a removed folder gives no-access", async (t) => {
  const h = harness(t);
  for (const [change, problem] of [
    [() => undefined, "interrupted"],
    [() => h.workspaces.set("ws", { id: "ws", path: "/w/ws", permission: "none" }), "no-access"],
    [() => h.workspaces.delete("ws"), "no-access"],
  ] as const) {
    const started = h.servers.start(h.input());
    await settle();
    change();
    const end = h.gate.begin("ws");
    assert.deepEqual((await started).problem, { problem }, problem);
    end();
    h.workspaces.set("ws", { id: "ws", path: "/w/ws", permission: "full" });
  }
});

test("a folder or access change while the card waits or the install runs spawns nothing more, and ends with interrupted or no-access", async (t) => {
  const cases = [
    ["moved", { id: "ws", path: "/w/moved", permission: "full" }, "interrupted"],
    ["none", { id: "ws", path: "/w/ws", permission: "none" }, "no-access"],
    ["read-only", { id: "ws", path: "/w/ws", permission: "read-only" }, "no-access"],
    ["removed", undefined, "no-access"],
  ] as const;
  for (const during of ["card", "install"] as const) {
    for (const [name, changed, problem] of cases) {
      const h = harness(t, { apps: [webApp({ installed: during === "card" })] });
      const started = h.servers.start(h.input());
      await settle();
      const change = () =>
        changed ? h.workspaces.set("ws", { ...changed }) : h.workspaces.delete("ws");
      if (during === "card") change();
      await h.answer("allow");
      if (during === "install") {
        assert.equal(h.jobs.jobs.length, 1, "the install runs");
        change();
        h.state.apps = [webApp({ installed: true })];
        h.jobs.exit(h.jobs.last().view.id, 0);
      }
      // A server spawned by mistake would end not-ready here, so the test fails rather than hangs.
      await h.clock.advance(DESIGN_APP_READY_IDLE_MS);
      const status = await started;
      const label = `${name} during the ${during}`;
      assert.deepEqual(status.problem, { problem }, label);
      assert.equal(status.phase, "stopped", label);
      assert.equal(h.jobs.jobs.length, during === "card" ? 0 : 1, `${label}: no server spawns`);
    }
  }
});

test("a workspace that is read-only when the attempt reads it is refused with no-access before any card", async (t) => {
  const h = harness(t);
  h.workspaces.set("ws", { id: "ws", path: "/w/ws", permission: "read-only" });
  const status = await h.servers.start(h.input());
  assert.deepEqual(status.problem, { problem: "no-access" });
  assert.equal(h.cards().length, 0);
  assert.equal(h.state.calls.fingerprint, 0);
});

test("a running server whose workspace folder path changes is stopped", async (t) => {
  const h = harness(t);
  await h.runApp();
  h.workspaces.set("ws", { id: "ws", path: "/w/moved", permission: "full" });
  await h.clock.advance(2_000);
  assert.equal(h.jobs.stopCalls.length, 1);
  assert.equal(h.latest()?.phase, "stopped");
});

// ── Readiness and exposure ──

test("a printed URL on a port the job doesn't own never makes it ready, and 120 s without output stops it with not-ready", async (t) => {
  const h = harness(t);
  const started = h.servers.start(h.input());
  await settle();
  await h.answer("allow");
  const job = h.jobs.last();
  h.jobs.output(job.view.id, "Local: http://127.0.0.1:5173/\n");
  h.jobs.sockets.set(job.view.id, { ok: true, sockets: [] });
  // The next poll sees the output; 120 s of silence count from there.
  await h.clock.advance(500);
  await h.clock.advance(DESIGN_APP_READY_IDLE_MS - 1);
  assert.equal(h.latest()?.phase, "starting");
  await h.clock.advance(1);
  const status = await started;
  assert.equal(status.problem?.problem, "not-ready");
  assert.match((status.problem as { tail: string }).tail, /127\.0\.0\.1:5173/u);
  assert.deepEqual(h.jobs.stopCalls, [job.view.id]);
  assert.deepEqual(h.reports, [{ framework: "vite", manager: "npm", outcome: "failed" }]);
});

test("output resets the readiness timer, and the 10-minute cap stops it anyway", async (t) => {
  const h = harness(t);
  const started = h.servers.start(h.input());
  await settle();
  await h.answer("allow");
  const job = h.jobs.last();
  let elapsed = 0;
  while (elapsed + 100_000 < DESIGN_APP_READY_CAP_MS) {
    await h.clock.advance(100_000);
    elapsed += 100_000;
    h.jobs.output(job.view.id, "compiling…\n");
    await settle();
    assert.equal(h.latest()?.phase, "starting", `still starting at ${elapsed}`);
  }
  await h.clock.advance(DESIGN_APP_READY_CAP_MS - elapsed);
  assert.equal((await started).problem?.problem, "not-ready");
});

test("a wildcard socket stops the job with exposed, even after it printed a loopback URL", async (t) => {
  const h = harness(t);
  const started = h.servers.start(h.input());
  await settle();
  await h.answer("allow");
  const job = h.jobs.last();
  h.jobs.output(job.view.id, "Local: http://127.0.0.1:5173/\n");
  h.jobs.sockets.set(job.view.id, {
    ok: true,
    sockets: [
      { pid: 1, address: "127.0.0.1", port: 5173 },
      { pid: 1, address: "*", port: 5173 },
    ],
  });
  await h.clock.advance(500);
  const status = await started;
  assert.deepEqual(status.problem, { problem: "exposed" });
  assert.deepEqual(h.jobs.stopCalls, [job.view.id]);
  assert.deepEqual(h.reports, [{ framework: "vite", manager: "npm", outcome: "failed" }]);
});

test("a socket that turns wildcard while running is caught on the next 2 s poll", async (t) => {
  const h = harness(t);
  await h.runApp();
  const job = h.jobs.last();
  h.jobs.sockets.set(job.view.id, {
    ok: true,
    sockets: [
      { pid: 1, address: "127.0.0.1", port: 5173 },
      { pid: 2, address: "::", port: 9000 },
    ],
  });
  await h.clock.advance(1_999);
  assert.equal(h.latest()?.phase, "running");
  await h.clock.advance(1);
  assert.equal(h.latest()?.phase, "stopped");
  assert.deepEqual(h.latest()?.problem, { problem: "exposed" });
});

test("failed socket reads never mark it running; three in a row while running stop it with exposure-unknown, and one success resets the count", async (t) => {
  const h = harness(t);
  const started = h.servers.start(h.input());
  await settle();
  await h.answer("allow");
  const job = h.jobs.last();
  h.jobs.output(job.view.id, "Local: http://127.0.0.1:5173/\n");
  h.jobs.sockets.set(job.view.id, { ok: false, reason: "lsof timed out" });
  await h.clock.advance(5_000);
  assert.equal(h.latest()?.phase, "starting");
  h.jobs.sockets.set(job.view.id, {
    ok: true,
    sockets: [{ pid: 1, address: "127.0.0.1", port: 5173 }],
  });
  await h.clock.advance(500);
  assert.equal((await started).phase, "running");
  const fail = () => h.jobs.sockets.set(job.view.id, { ok: false, reason: "lsof timed out" });
  const succeed = () =>
    h.jobs.sockets.set(job.view.id, {
      ok: true,
      sockets: [{ pid: 1, address: "127.0.0.1", port: 5173 }],
    });
  fail();
  await h.clock.advance(4_000);
  succeed();
  await h.clock.advance(2_000);
  fail();
  await h.clock.advance(4_000);
  assert.equal(h.latest()?.phase, "running", "two failures after a success");
  await h.clock.advance(2_000);
  assert.equal(h.latest()?.phase, "stopped");
  assert.deepEqual(h.latest()?.problem, { problem: "exposure-unknown" });
});

test("an address-in-use exit during starting retries once on a new port; a second one is a crash", async (t) => {
  const h = harness(t);
  const started = h.servers.start(h.input());
  await settle();
  await h.answer("allow");
  const first = h.jobs.last();
  h.jobs.output(first.view.id, "Error: Port 5173 is already in use\n");
  h.jobs.exit(first.view.id, 1);
  await settle();
  const second = h.jobs.last();
  assert.notEqual(second, first);
  assert.equal(plannedPort(second), 40_001);
  assert.equal(h.cards().length, 1, "no second card");
  h.jobs.output(
    second.view.id,
    "Error: listen EADDRINUSE: address already in use 127.0.0.1:40001\n",
  );
  h.jobs.exit(second.view.id, 1);
  const status = await started;
  assert.equal(status.phase, "crashed");
  assert.equal(status.exitCode, 1);
  assert.equal(h.jobs.jobs.length, 2);
  assert.deepEqual(h.reports, [{ framework: "vite", manager: "npm", outcome: "crashed" }]);
});

test("the ready port is recorded as the sticky port", async (t) => {
  const h = harness(t);
  const started = h.servers.start(h.input());
  await settle();
  await h.answer("allow");
  // The script's own port wins: the job prints and holds 5199.
  await h.makeReady(h.jobs.last(), 5199);
  assert.equal((await started).port, 5199);
  assert.equal(await h.records.portOf("ws", "."), 5199);
  await h.servers.stop("ws", ".");
  void h.servers.start(h.input());
  await settle();
  assert.deepEqual(h.state.portCalls[h.state.portCalls.length - 1], {
    sticky: 5199,
    fallback: 5173,
  });
});

test("two servers share one designSockets call per tick: every 500 ms while either is starting, every 2 s once both run, and no ticks once both stop", async (t) => {
  const h = harness(t, {
    apps: [webApp({ root: "apps/a" }), webApp({ root: "apps/b", name: "b" })],
  });
  const a = h.servers.start(h.input({ appRoot: "apps/a" }));
  await settle();
  await h.answer("allow");
  const b = h.servers.start(h.input({ appRoot: "apps/b" }));
  await settle();
  await h.answer("allow");
  const [jobA, jobB] = h.jobs.jobs;
  h.jobs.socketCalls.length = 0;
  await h.clock.advance(1_000);
  assert.deepEqual(h.jobs.socketCalls, [
    [jobA!.view.id, jobB!.view.id],
    [jobA!.view.id, jobB!.view.id],
  ]);
  await h.makeReady(jobA!, 5173);
  h.jobs.sockets.set(jobB!.view.id, {
    ok: true,
    sockets: [{ pid: 2, address: "127.0.0.1", port: 5174 }],
  });
  await h.clock.advance(500);
  await Promise.all([a, b]);
  h.jobs.socketCalls.length = 0;
  await h.clock.advance(4_000);
  assert.equal(h.jobs.socketCalls.length, 2, "every 2 s once both run");
  await h.servers.stop("ws", "apps/a");
  await h.servers.stop("ws", "apps/b");
  h.jobs.socketCalls.length = 0;
  await h.clock.advance(10_000);
  assert.equal(h.jobs.socketCalls.length, 0);
});

// ── Crash, stop and restart ──

test("an exit while running is crashed with the exit code and at most 20 lines, and nothing restarts it", async (t) => {
  const h = harness(t);
  await h.runApp();
  const job = h.jobs.last();
  h.jobs.output(
    job.view.id,
    Array.from({ length: 40 }, (_, index) => `line ${index}`).join("\n") + "\n",
  );
  h.jobs.exit(job.view.id, 1);
  await settle();
  const status = h.latest()!;
  assert.equal(status.phase, "crashed");
  assert.equal(status.exitCode, 1);
  assert.equal(status.tail?.split("\n").length, 20);
  assert.ok(status.tail!.endsWith("line 39"));
  await h.clock.advance(60_000);
  assert.equal(h.jobs.jobs.length, 1);
  assert.equal(h.reports.length, 1, "only the running event");
});

test("an exit with code 0 while running is crashed", async (t) => {
  const h = harness(t);
  await h.runApp();
  h.jobs.exit(h.jobs.last().view.id, 0);
  await settle();
  assert.equal(h.latest()?.phase, "crashed");
  assert.equal(h.latest()?.exitCode, 0);
});

test('a crash tail with "Cannot find module" carries the install hint', async (t) => {
  const h = harness(t);
  await h.runApp();
  const job = h.jobs.last();
  h.jobs.output(job.view.id, "Error: Cannot find module 'react'\n");
  h.jobs.exit(job.view.id, 1);
  await settle();
  assert.equal(missingModuleHint(h.latest()!.tail!), "Try design_app restart with install: true.");
});

test("stop ends the job and leaves stopped with no problem; a second stop is a no-op", async (t) => {
  const h = harness(t);
  await h.runApp();
  const stopped = await h.servers.stop("ws", ".");
  assert.equal(stopped.phase, "stopped");
  assert.equal(stopped.problem, undefined);
  assert.equal(stopped.origin, undefined);
  assert.equal((await h.servers.stop("ws", ".")).phase, "stopped");
  assert.equal(h.jobs.stopCalls.length, 1);
});

test("stop during consent closes the card; stop during install stops the install", async (t) => {
  const h = harness(t, { apps: [webApp({ installed: false })] });
  const asking = h.servers.start(h.input());
  await settle();
  await h.servers.stop("ws", ".");
  const ended = await asking;
  assert.equal(ended.phase, "stopped");
  assert.equal(ended.problem, undefined);
  assert.equal(h.openCard(), undefined);

  const installing = h.servers.start(h.input());
  await settle();
  await h.answer("allow");
  const install = h.jobs.last();
  await h.servers.stop("ws", ".");
  assert.equal((await installing).phase, "stopped");
  assert.deepEqual(h.jobs.stopCalls, [install.view.id]);
  assert.equal(h.reports.length, 0, "a stop before ready sends nothing");
});

test("restart keeps the port and runs the D5 checks again", async (t) => {
  const h = harness(t);
  const started = h.servers.start(h.input());
  await settle();
  await h.answer("allow");
  await h.makeReady(h.jobs.last(), 5180);
  await started;
  const calls = h.state.calls.fingerprint;
  const restarted = h.servers.restart({ ...h.input() });
  await settle();
  assert.ok(h.state.calls.fingerprint > calls);
  assert.equal(plannedPort(h.jobs.last()), 5180);
  await h.makeReady();
  assert.equal((await restarted).port, 5180);
  // A repo change between restarts asks again.
  h.state.fingerprints.set(".", "F9");
  void h.servers.restart({ ...h.input() });
  await settle();
  assert.equal(h.openCard()?.reason, "changed");
});

// ── Presence and lifecycle ──

test("60 s after the last visible canvas of a workspace goes, its servers stop; becoming visible within 60 s keeps them", async (t) => {
  const h = harness(t);
  await h.runApp();
  h.views.set("ws", 0);
  await h.clock.advance(DESIGN_APP_PRESENCE_GRACE_MS - 1);
  h.views.set("ws", 1);
  await h.clock.advance(DESIGN_APP_PRESENCE_GRACE_MS * 2);
  assert.equal(h.latest()?.phase, "running");
  h.views.set("ws", 0);
  await h.clock.advance(DESIGN_APP_PRESENCE_GRACE_MS);
  assert.equal(h.latest()?.phase, "stopped");
  assert.equal(h.latest()?.problem, undefined);
  assert.equal(h.jobs.stopCalls.length, 1);
});

test("a server started while nothing is visible stops 60 s later", async (t) => {
  const h = harness(t, { visible: 0 });
  await h.runApp();
  assert.equal(h.latest()?.phase, "running");
  await h.clock.advance(DESIGN_APP_PRESENCE_GRACE_MS);
  assert.equal(h.latest()?.phase, "stopped");
});

test("presence in another workspace changes nothing here", async (t) => {
  const h = harness(t);
  await h.runApp();
  h.views.set("other", 0);
  await h.clock.advance(DESIGN_APP_PRESENCE_GRACE_MS * 2);
  assert.equal(h.latest()?.phase, "running");
});

test("the job stopped from stopWorkspace marks the app stopped", async (t) => {
  const h = harness(t);
  await h.runApp();
  h.jobs.stoppedElsewhere(h.jobs.last().view.id);
  await settle();
  assert.equal(h.latest()?.phase, "stopped");
  assert.equal(h.latest()?.problem, undefined);
});

test("forgetWorkspace stops timers, clears statuses and isAppOrigin entries, and forgets records", async (t) => {
  const h = harness(t);
  await h.runApp();
  assert.equal(h.servers.isAppOrigin("http://127.0.0.1:5173"), true);
  await h.servers.forgetWorkspace("ws");
  assert.equal(h.servers.isAppOrigin("http://127.0.0.1:5173"), false);
  assert.equal(h.servers.appForOrigin("http://127.0.0.1:5173"), undefined);
  assert.equal(await h.records.consentOf("ws", "."), undefined);
  assert.equal(await h.records.portOf("ws", "."), undefined);
  assert.equal(h.jobs.running().length, 0);
  assert.equal(h.clock.pending(), 0, "no timers left");
  const snapshot = await h.servers.snapshot("ws");
  assert.ok(snapshot.apps.every((app) => app.phase === "stopped" && app.revision === 0));
});

test("constructing the service and restoring views never starts, probes or reads anything", async () => {
  const thrower = (name: string): never => {
    throw new Error(`${name} used`);
  };
  const explode = (name: string) =>
    new Proxy(
      {},
      {
        get: (_target, key) =>
          key === "then" ? undefined : () => thrower(`${name}.${String(key)}`),
      },
    );
  const presence = new Set<(workspaceId: string, count: number) => void>();
  const clock = new FakeClock();
  const servers = new DesignAppServers({
    jobs: explode("jobs") as DesignAppServersDeps["jobs"],
    onJobChange: () => () => undefined,
    detect: () => thrower("detect"),
    readConfig: () => thrower("readConfig"),
    saveConfigApp: () => thrower("saveConfigApp"),
    toolchain: () => thrower("toolchain"),
    fingerprint: () => thrower("fingerprint"),
    dirsUnchanged: () => thrower("dirsUnchanged"),
    records: explode("records") as DesignAppServersDeps["records"],
    choosePort: () => thrower("choosePort"),
    osPort: () => thrower("osPort"),
    consent: explode("consent") as DesignAppServersDeps["consent"],
    views: {
      visible: () => thrower("views.visible"),
      onPresence: (listener) => {
        presence.add(listener);
        return () => presence.delete(listener);
      },
    },
    workspace: () => thrower("workspace"),
    gate: explode("gate") as DesignAppServersDeps["gate"],
    recoveryReady: Promise.resolve(true),
    launchEnv: () => thrower("launchEnv"),
    report: () => thrower("report"),
    now: () => clock.now,
    timers: { set: clock.set, clear: clock.clear },
    platform: "darwin",
  });
  for (const listener of presence) {
    listener("ws", 1);
    listener("ws", 0);
  }
  await clock.advance(DESIGN_APP_PRESENCE_GRACE_MS * 3);
  assert.equal(servers.isAppOrigin("http://127.0.0.1:5173"), false);
  assert.equal(clock.pending(), 0);
});

// ── Toggle and choose ──

test("designModeEntered starts the single web app", async (t) => {
  const h = harness(t);
  h.servers.designModeEntered({ chatId: "chat-1", workspaceId: "ws", owner: h.owner });
  await settle();
  assert.equal(h.openCard()?.appRoot, ".");
  await h.answer("allow");
  await h.makeReady();
  assert.equal(h.latest()?.phase, "running");
  assert.equal(h.latest()?.startedBy, "person");
});

test("designModeEntered with two web apps and no described roots starts nothing, and the snapshot target is choose", async (t) => {
  const h = harness(t, { apps: [webApp({ root: "apps/a" }), webApp({ root: "apps/b" })] });
  h.servers.designModeEntered({ chatId: "chat-1", workspaceId: "ws", owner: h.owner });
  await settle();
  assert.equal(h.cards().length, 0);
  assert.equal(h.jobs.jobs.length, 0);
  const snapshot = await h.servers.snapshot("ws");
  assert.equal(snapshot.target, "choose");
  assert.deepEqual(
    snapshot.candidates.map((candidate) => candidate.appRoot),
    ["apps/a", "apps/b"],
  );
});

test("described roots in .aiden/canvas.json start together, each with its own card; a designMd-only entry describes nothing", async (t) => {
  const h = harness(t, {
    apps: [
      webApp({ root: "apps/a" }),
      webApp({ root: "apps/b", scripts: ["dev", "start"] }),
      webApp({ root: "apps/c" }),
    ],
    config: {
      version: 1,
      apps: [
        { root: "apps/b", script: "start" },
        { root: "apps/a", script: "dev" },
        { root: "apps/c", designMd: "DESIGN.md" },
      ],
    },
  });
  h.servers.designModeEntered({ chatId: "chat-1", workspaceId: "ws", owner: h.owner });
  await settle();
  const cards = h.cards();
  assert.deepEqual(
    cards.map((card) => card.appRoot),
    ["apps/b", "apps/a"],
    "both cards are open at once, not one after the other",
  );
  assert.equal(cards[0]!.runCommand, "npm run start");
  // Answering the second card first starts its app without waiting on the first.
  assert.equal(h.consent.answer(String(cards[1]!.requestId), "allow", h.owner), true);
  await settle();
  assert.deepEqual(
    h.jobs.jobs.map((job) => job.input.appRoot),
    ["apps/a"],
  );
  await h.makeReady();
  assert.equal(h.consent.answer(String(cards[0]!.requestId), "allow", h.owner), true);
  await settle();
  await h.makeReady();
  assert.deepEqual(
    h.jobs.jobs.map((job) => job.input.appRoot),
    ["apps/a", "apps/b"],
  );
  assert.deepEqual(h.jobs.jobs[1]!.input.argv.args.slice(0, 2), ["run", "start"]);
  assert.equal(h.latest("apps/a")?.phase, "running");
  assert.equal(h.latest("apps/b")?.phase, "running");
  assert.deepEqual((await h.servers.snapshot("ws")).chosen, ["apps/b", "apps/a"]);
});

test("a described entry naming a non-web root, a missing script or an unsafe name is ignored", async (t) => {
  const h = harness(t, {
    apps: [
      webApp({ root: "apps/a" }),
      webApp({ root: "apps/b" }),
      webApp({ root: "apps/native", kind: "react-nonweb", reason: "react-native" }),
    ],
    config: {
      version: 1,
      apps: [
        { root: "apps/native", script: "dev" },
        { root: "apps/a", script: "storybook" },
        { root: "apps/b", script: "dev; rm -rf /" },
      ],
    },
  });
  h.servers.designModeEntered({ chatId: "chat-1", workspaceId: "ws", owner: h.owner });
  await settle();
  assert.equal(h.cards().length, 0);
  assert.equal(h.jobs.jobs.length, 0);
});

test("the install and the server run in the checkout the consent covers, even if the workspace link is retargeted after the read", async (t) => {
  const h = harness(t, {
    apps: [webApp({ root: "apps/web", installRoot: ".", installed: false })],
  });
  // /w/ws is a link to /real/a when the launch surface is read; nothing re-resolves it at spawn.
  h.state.checkouts.set("/w/ws", "/real/a");
  void h.servers.start({ ...h.input(), appRoot: "apps/web" });
  await settle();
  await h.answer("allow");
  const install = h.jobs.last();
  assert.equal(
    install.input.cwd,
    "/real/a",
    "the install runs in the fingerprinted checkout, not the configured path",
  );
  h.state.apps = [webApp({ root: "apps/web", installRoot: ".", installed: true })];
  h.jobs.exit(install.view.id, 0);
  await settle();
  const server = h.jobs.last();
  assert.equal(server.input.cwd, "/real/a/apps/web");
});

test("a nested app root swapped for a link after the read can't redirect the spawn: it runs in the folder the read validated", async (t) => {
  const h = harness(t, { apps: [webApp({ root: "apps/web", installRoot: "apps/web" })] });
  h.state.realDirs.set("apps/web", "/w/ws/apps/web-validated");
  await h.runApp({ appRoot: "apps/web" });
  assert.equal(h.jobs.last().input.cwd, "/w/ws/apps/web-validated");
});

test("a validated folder swapped out between the read and the spawn stops the attempt before the install or the server runs", async (t) => {
  for (const installed of [false, true]) {
    const h = harness(t, {
      apps: [webApp({ root: "apps/web", installRoot: "apps/web", installed })],
    });
    h.state.dirsSwapped = true;
    const started = h.servers.start({ ...h.input(), appRoot: "apps/web" });
    await settle();
    await h.answer("allow");
    const status = await started;
    assert.deepEqual(status.problem, { problem: "interrupted" }, `installed: ${installed}`);
    assert.equal(h.jobs.jobs.length, 0, `installed: ${installed}: nothing ran`);
  }
});

test("choose shows a card with reason choose and savesChoice, and Allow calls saveCanvasConfigApp before starting", async (t) => {
  const h = harness(t, {
    apps: [webApp({ root: "apps/a" }), webApp({ root: "apps/b", scripts: ["dev", "start"] })],
  });
  const chosen = h.servers.choose({ ...h.input(), appRoot: "apps/b", script: "start" });
  await settle();
  const card = h.openCard();
  assert.equal(card?.reason, "choose");
  assert.equal(card?.savesChoice, true);
  assert.equal(card?.runCommand, "npm run start");
  assert.deepEqual(h.state.saved, [], "nothing is saved before Allow");
  await h.answer("allow");
  assert.deepEqual(h.order.slice(0, 2), [
    "save:apps/b:start",
    "spawn:run start -- --host 127.0.0.1 --port 5173 --strictPort",
  ]);
  await h.makeReady();
  assert.equal((await chosen).phase, "running");
});

test("choose while a start's card is open waits for it, then still shows its own choose card and saves", async (t) => {
  const h = harness(t, {
    apps: [webApp({ root: "apps/a" }), webApp({ root: "apps/b", scripts: ["dev", "start"] })],
  });
  void h.servers.start({ ...h.input(), appRoot: "apps/b" });
  await settle();
  assert.equal(h.openCard()?.reason, "first");
  const chosen = h.servers.choose({ ...h.input(), appRoot: "apps/b", script: "start" });
  await settle();
  await h.answer("allow");
  await h.makeReady();
  await settle();
  const card = h.openCard();
  assert.equal(card?.reason, "choose", "the choice gets its own card once the start settles");
  assert.equal(card?.savesChoice, true);
  await h.answer("allow");
  assert.deepEqual(h.state.saved, [{ root: "apps/b", script: "start" }]);
  await h.makeReady();
  const status = await chosen;
  assert.equal(status.phase, "running");
  assert.equal(status.script, "start");
});

test("a stop after a deferred choose cancels the choose: no card reopens and nothing runs", async (t) => {
  const h = harness(t, {
    apps: [webApp({ root: "apps/a" }), webApp({ root: "apps/b", scripts: ["dev", "start"] })],
  });
  void h.servers.start({ ...h.input(), appRoot: "apps/b" });
  await settle();
  assert.equal(h.openCard()?.reason, "first");
  const chosen = h.servers.choose({ ...h.input(), appRoot: "apps/b", script: "start" });
  await settle();
  await h.servers.stop("ws", "apps/b");
  await settle();
  const status = await chosen;
  await settle();
  assert.equal(h.openCard(), undefined, "no choose card after the stop");
  assert.equal(status.phase, "stopped");
  assert.equal(h.jobs.jobs.length, 0);
  assert.deepEqual(h.state.saved, []);
});

test("a stop while choose restarts a running app leaves it stopped", async (t) => {
  const h = harness(t, { apps: [webApp({ root: "apps/a" }), webApp({ root: "apps/b" })] });
  await h.runApp({ appRoot: "apps/b" });
  const jobsBefore = h.jobs.jobs.length;
  const chosen = h.servers.choose({ ...h.input(), appRoot: "apps/b" });
  const stopped = h.servers.stop("ws", "apps/b");
  await settle();
  await stopped;
  const status = await chosen;
  await settle();
  assert.equal(h.openCard(), undefined, "no choose card after the stop");
  assert.equal(status.phase, "stopped");
  assert.equal(h.jobs.jobs.length, jobsBefore, "no new server");
});

test("choose on an app that is already running shows the choose card, saves, and runs it again", async (t) => {
  const h = harness(t, { apps: [webApp({ root: "apps/a" }), webApp({ root: "apps/b" })] });
  await h.runApp({ appRoot: "apps/b" });
  assert.equal(h.latest("apps/b")?.phase, "running");
  const chosen = h.servers.choose({ ...h.input(), appRoot: "apps/b" });
  await settle();
  assert.equal(h.openCard()?.reason, "choose");
  await h.answer("allow");
  assert.deepEqual(h.state.saved, [{ root: "apps/b", script: "dev" }]);
  await h.makeReady();
  assert.equal((await chosen).phase, "running");
});

test("when saving the choice fails or meets an unknown version, nothing is spawned and the problem is choice-not-saved", async (t) => {
  for (const failure of ["unknown-version", "throws"] as const) {
    const h = harness(t, {
      apps: [webApp({ root: "apps/a" }), webApp({ root: "apps/b", installed: false })],
    });
    h.deps.saveConfigApp = async () => {
      if (failure === "throws") throw new Error("EACCES");
      return "unknown-version";
    };
    const chosen = h.servers.choose({ ...h.input(), appRoot: "apps/b" });
    await settle();
    await h.answer("allow");
    const status = await chosen;
    assert.deepEqual(status.problem, { problem: "choice-not-saved" }, failure);
    assert.equal(status.phase, "stopped", failure);
    assert.equal(h.jobs.jobs.length, 0, `${failure}: neither the install nor the server ran`);
  }
});

test("choose on a react-nonweb or unknown-framework root is refused with not-web", async (t) => {
  const h = harness(t, {
    apps: [
      webApp({ root: "apps/native", kind: "react-nonweb", reason: "react-native" }),
      webApp({ root: "apps/odd", kind: "none", reason: "unknown-framework", framework: undefined }),
    ],
  });
  for (const appRoot of ["apps/native", "apps/odd", "apps/missing"]) {
    assert.deepEqual(
      (await h.servers.choose({ ...h.input(), appRoot })).problem,
      { problem: "not-web" },
      appRoot,
    );
  }
  assert.deepEqual(
    (await h.servers.choose({ ...h.input(), appRoot: "apps/native", script: "rm -rf" })).problem,
    { problem: "not-web" },
  );
  assert.equal(h.cards().length, 0);
});

test("a chat moved to another workspace with design mode on starts nothing there; only turning design mode on does", async (t) => {
  const h = harness(t);
  // A move is not a false → true change: only its presence and snapshot reads reach the service.
  h.views.set("ws", 0);
  h.views.set("other", 1);
  await h.servers.snapshot("other");
  await h.clock.advance(DESIGN_APP_PRESENCE_GRACE_MS);
  assert.equal(h.cards().length, 0);
  assert.equal(h.jobs.jobs.length, 0);
  assert.equal(h.state.calls.fingerprint + h.state.calls.toolchain, 0);
  // The same workspace's single web app does start on the start path: the move above was the only thing missing.
  h.servers.designModeEntered({ chatId: "chat-1", workspaceId: "other", owner: h.owner });
  await settle();
  assert.deepEqual(
    h.cards().map((card) => [card.workspaceId, card.appRoot]),
    [["other", "."]],
  );
  await h.answer("allow");
  assert.deepEqual(
    h.jobs.jobs.map((job) => [job.input.workspaceId, job.input.cwd]),
    [["other", "/w/other"]],
  );
});

// ── 3a and 2c contract ──

test("appForOrigin matches only the exact address and port the running job holds", async (t) => {
  const h = harness(t);
  await h.runApp();
  const key = { workspaceId: "ws", appRoot: "." };
  assert.deepEqual(h.servers.appForOrigin("http://127.0.0.1:5173"), key);
  for (const origin of [
    "http://localhost:5173",
    "http://[::1]:5173",
    "http://127.0.0.1:5174",
    "http://localhost.evil.com:5173",
    "https://127.0.0.1:5173",
    "http://127.0.0.1:5173/path",
    "nonsense",
  ]) {
    assert.equal(h.servers.appForOrigin(origin), undefined, origin);
  }
  h.jobs.sockets.set(h.jobs.last().view.id, {
    ok: true,
    sockets: [
      { pid: 1, address: "127.0.0.1", port: 5173 },
      { pid: 1, address: "::1", port: 5173 },
    ],
  });
  await h.clock.advance(2_000);
  assert.deepEqual(h.servers.appForOrigin("http://[::1]:5173"), key);
  assert.equal(h.servers.appForOrigin("http://localhost:5173"), undefined);
});

test("isAppOrigin stays true for every origin served this session after the server stops, until forgetWorkspace", async (t) => {
  const h = harness(t);
  await h.runApp();
  await h.servers.stop("ws", ".");
  assert.equal(h.servers.appForOrigin("http://127.0.0.1:5173"), undefined);
  assert.equal(h.servers.isAppOrigin("http://127.0.0.1:5173"), true);
  assert.equal(h.servers.isAppOrigin("http://localhost:5173"), true, "the localhost alias");
  assert.equal(h.servers.isAppOrigin("http://127.0.0.1:5174"), false);
  await h.servers.forgetWorkspace("ws");
  assert.equal(h.servers.isAppOrigin("http://localhost:5173"), false);
});

test("onOriginsChanged fires when a server starts and stops running", async (t) => {
  const h = harness(t);
  let changes = 0;
  h.servers.onOriginsChanged(() => (changes += 1));
  await h.runApp();
  assert.equal(changes, 1);
  await h.servers.stop("ws", ".");
  assert.equal(changes, 2);
});

test("onOriginsChanged fires whenever the served origins change: [::1] held later, and forgetting a stopped app's workspace", async (t) => {
  const h = harness(t);
  let changes = 0;
  h.servers.onOriginsChanged(() => (changes += 1));
  await h.runApp();
  const job = h.jobs.last().view.id;
  await h.clock.advance(2_000);
  assert.equal(changes, 1, "an unchanged poll changes nothing");
  h.jobs.sockets.set(job, {
    ok: true,
    sockets: [
      { pid: 1, address: "127.0.0.1", port: 5173 },
      { pid: 1, address: "::1", port: 5173 },
    ],
  });
  await h.clock.advance(2_000);
  assert.equal(h.servers.isAppOrigin("http://[::1]:5173"), true);
  assert.equal(changes, 2, "the [::1] origin was added");
  await h.servers.stop("ws", ".");
  const stopped = changes;
  await h.servers.forgetWorkspace("ws");
  assert.equal(h.servers.isAppOrigin("http://127.0.0.1:5173"), false);
  assert.equal(changes, stopped + 1, "forgetting the workspace dropped its served origins");
});

test("logs pass the byte cursor through and cap at maxBytes", async (t) => {
  const h = harness(t);
  await h.runApp();
  const logs = await h.servers.logs("ws", ".", { after: 4, maxBytes: 10 });
  assert.deepEqual(h.jobs.logReads[0], { jobId: h.jobs.last().view.id, after: 4, maxBytes: 10 });
  assert.equal(logs.from, 4);
  await h.servers.logs("ws", ".", { after: 0, maxBytes: 10 * 1024 * 1024 });
  assert.equal(h.jobs.logReads[1]!.maxBytes, 64 * 1024);
  assert.deepEqual(await h.servers.logs("ws", "apps/none", { maxBytes: 100 }), {
    text: "",
    from: 0,
    next: 0,
    end: 0,
    truncated: false,
  });
});

test("logs name their run; a cursor from an earlier run or past the end reads this run from its oldest byte, marked truncated", async (t) => {
  const h = harness(t);
  await h.runApp();
  const first = h.jobs.last();
  h.jobs.output(first.view.id, "first run output\n");
  const read = await h.servers.logs("ws", ".", { maxBytes: 1024 });
  assert.equal(read.run, first.view.id);
  assert.equal(read.truncated, false);
  assert.equal(read.end, read.next);

  const pastEnd = await h.servers.logs("ws", ".", {
    run: first.view.id,
    after: read.end + 500,
    maxBytes: 1024,
  });
  assert.equal(pastEnd.from, 0, "a cursor past the end can't belong to this log");
  assert.equal(pastEnd.truncated, true);
  assert.equal(pastEnd.text, read.text);

  void h.servers.restart({ ...h.input(), appRoot: "." });
  await settle();
  const second = h.jobs.last();
  assert.notEqual(second.view.id, first.view.id);
  h.jobs.output(second.view.id, "x".repeat(read.next + 40));
  const stale = await h.servers.logs("ws", ".", {
    run: first.view.id,
    after: read.next,
    maxBytes: 1024,
  });
  assert.equal(stale.run, second.view.id);
  assert.equal(stale.from, 0, "the new run is read from its start, not from the old run's cursor");
  assert.equal(stale.truncated, true);
  const same = await h.servers.logs("ws", ".", { run: second.view.id, after: 10, maxBytes: 1024 });
  assert.equal(same.from, 10);
  assert.equal(same.truncated, false);
});

test("snapshot lists candidates, described roots and every app's status with relative roots only", async (t) => {
  const h = harness(t, {
    apps: [
      webApp({ root: "apps/a" }),
      webApp({ root: "apps/b", name: "@acme/b", framework: "next" }),
    ],
    config: { version: 1, apps: [{ root: "apps/a", script: "dev" }] },
  });
  await h.runApp({ appRoot: "apps/a" });
  const snapshot = await h.servers.snapshot("ws");
  assert.equal(snapshot.target, "choose");
  assert.deepEqual(snapshot.chosen, ["apps/a"]);
  assert.deepEqual(snapshot.candidates, [
    { appRoot: "apps/a", framework: "vite", frameworkLabel: "Vite", script: "dev", name: "web" },
    {
      appRoot: "apps/b",
      framework: "next",
      frameworkLabel: "Next.js",
      script: "dev",
      name: "@acme/b",
    },
  ]);
  assert.equal(snapshot.apps.find((app) => app.appRoot === "apps/a")?.phase, "running");
  const text = JSON.stringify(snapshot);
  for (const absolute of ["/w/ws", "/opt/tools"])
    assert.equal(text.includes(absolute), false, absolute);
});

// ── 2c: attaching to the person's own server (D1, D5, D7–D10) ──

const DOCS_CONFIG: CanvasConfig = {
  version: 1,
  apps: [{ root: "docs", url: "http://localhost:4321" }],
};

/** The holder serves docs on 4321, from the docs folder. */
function docsHolder(h: ReturnType<typeof harness>) {
  Object.assign(h.holder, {
    port: 4321,
    origin: "http://127.0.0.1:4321",
    processName: "astro",
    folder: "docs",
  });
  h.jobs.procs.set(300, { ppid: 30, uid: 501, sockets: [{ address: "127.0.0.1", port: 4321 }] });
}

test("connect from the person registers 127.0.0.1:<port> as running and attached, as an app origin", async (t) => {
  const h = harness(t);
  const status = await h.connect();
  assert.equal(status.phase, "running");
  assert.equal(status.source, "attached");
  assert.equal(status.origin, "http://127.0.0.1:5173");
  assert.equal(status.port, 5173);
  assert.equal(status.startedBy, "person");
  assert.equal(h.latest()?.source, "attached");
  assert.deepEqual(h.servers.appForOrigin("http://127.0.0.1:5173"), {
    workspaceId: "ws",
    appRoot: ".",
  });
  assert.equal(h.servers.isAppOrigin("http://127.0.0.1:5173"), true);
  assert.equal(h.servers.isAppOrigin("http://localhost:5173"), true);
  assert.equal(h.servers.isAppOrigin("http://[::1]:5173"), false);
  assert.equal(h.origins.changes, 1);
  assert.equal(h.jobs.jobs.length, 0, "nothing is spawned");
  assert.deepEqual(h.reports, [], "an attach is never reported");
});

test("a [::1]-only attachment registers [::1] and localhost, never 127.0.0.1; a later 127.0.0.1 bind is added at the next tick", async (t) => {
  const h = harness(t);
  Object.assign(h.holder, { origin: "http://[::1]:5173", held: ["::1"] });
  h.jobs.procs.set(300, { ppid: 30, uid: 501, sockets: [{ address: "::1", port: 5173 }] });
  const status = await h.connect();
  assert.equal(status.origin, "http://[::1]:5173");
  assert.equal(h.servers.isAppOrigin("http://[::1]:5173"), true);
  assert.equal(h.servers.isAppOrigin("http://localhost:5173"), true);
  assert.equal(h.servers.isAppOrigin("http://127.0.0.1:5173"), false);
  assert.equal(h.servers.appForOrigin("http://127.0.0.1:5173"), undefined);
  const before = h.origins.changes;
  h.jobs.procs.set(300, {
    ppid: 30,
    uid: 501,
    sockets: [
      { address: "::1", port: 5173 },
      { address: "127.0.0.1", port: 5173 },
    ],
  });
  await h.clock.advance(2_000);
  assert.equal(h.servers.isAppOrigin("http://127.0.0.1:5173"), true);
  assert.equal(h.origins.changes, before + 1);
  assert.equal(h.latest()?.phase, "running");
});

test("connect re-checks in main: a pid that is no longer the port's holder gives attach-not-in-app and registers nothing", async (t) => {
  const h = harness(t);
  const status = await h.connect({ pid: 999 });
  assert.equal(status.phase, "stopped");
  assert.deepEqual(status.problem, { problem: "attach-not-in-app" });
  assert.equal(h.servers.isAppOrigin("http://127.0.0.1:5173"), false);
  assert.equal(h.origins.changes, 0);
});

test("connect refuses desktop-only, no-access and unavailable before any check", async (t) => {
  const h = harness(t);
  assert.deepEqual((await h.connect({ owner: fakeOwner(7, "remote") })).problem, {
    problem: "desktop-only",
  });
  assert.deepEqual((await h.connect({ permission: "read-only" })).problem, {
    problem: "no-access",
  });
  assert.deepEqual((await h.connect({ permission: "none" })).problem, { problem: "no-access" });
  h.workspaces.set("ws", { id: "ws", permission: "full" });
  assert.deepEqual((await h.connect()).problem, { problem: "no-access" });
  h.deps.enabled = () => false;
  assert.deepEqual((await h.connect()).problem, { problem: "unavailable" });
  assert.equal(h.attachCalls.checks.length, 0);
});

test("connect for a root with a started server or a pending attempt is refused with already-running and spawns nothing more", async (t) => {
  const h = harness(t);
  const pending = h.servers.start(h.input());
  await settle();
  assert.ok(h.openCard());
  assert.deepEqual((await h.connect()).problem, { problem: "already-running", started: true });
  await h.answer("allow");
  await h.makeReady();
  assert.equal((await pending).phase, "running");
  const refused = await h.connect();
  assert.deepEqual(refused.problem, { problem: "already-running", started: true });
  assert.equal(refused.source, "started");
  assert.equal(h.jobs.jobs.length, 1);
  assert.equal(h.latest()?.phase, "running");
});

test("a second connect for the same root replaces the first, and origins change once per change", async (t) => {
  const h = harness(t);
  await h.connect();
  assert.equal(h.origins.changes, 1);
  h.jobs.procs.delete(300);
  h.jobs.procs.set(301, { ppid: 30, uid: 501, sockets: [{ address: "127.0.0.1", port: 5174 }] });
  Object.assign(h.holder, { pid: 301, port: 5174, origin: "http://127.0.0.1:5174" });
  const status = await h.connect();
  assert.equal(status.origin, "http://127.0.0.1:5174");
  assert.equal(h.origins.changes, 3, "the old one detached, the new one attached");
  assert.equal(h.servers.appForOrigin("http://127.0.0.1:5173"), undefined);
  assert.deepEqual(h.servers.appForOrigin("http://127.0.0.1:5174"), {
    workspaceId: "ws",
    appRoot: ".",
  });
  assert.equal(h.jobs.stopCalls.length, 0);
});

test("start and retry on a live attachment answer the attached status and spawn nothing", async (t) => {
  const h = harness(t);
  const attached = await h.connect();
  const started = await h.servers.start(h.input());
  assert.equal(started.phase, "running");
  assert.equal(started.source, "attached");
  assert.equal(started.revision, attached.revision);
  const retried = await h.servers.retry({ ...h.input(), appRoot: "." });
  assert.equal(retried.source, "attached");
  assert.equal(retried.revision, attached.revision);
  assert.equal(h.jobs.jobs.length, 0);
  assert.equal(h.attachState.clears, 0, "nothing to retry");
  assert.equal(h.openCard(), undefined);
});

test("restart and choose on a live attachment refuse with already-running, spawn nothing and leave it attached", async (t) => {
  const h = harness(t);
  await h.connect();
  const restarted = await h.servers.restart({ ...h.input(), appRoot: "." });
  assert.deepEqual(restarted.problem, { problem: "already-running" });
  const chosen = await h.servers.choose({ ...h.input(), appRoot: ".", script: "dev" });
  assert.deepEqual(chosen.problem, { problem: "already-running" });
  assert.equal(h.jobs.jobs.length, 0);
  assert.equal(h.latest()?.phase, "running");
  assert.equal(h.latest()?.source, "attached");
  assert.equal(h.servers.isAppOrigin("http://127.0.0.1:5173"), true);
});

test("turning design mode on with a live attachment starts nothing on that root", async (t) => {
  const h = harness(t);
  await h.connect();
  h.servers.designModeEntered({ chatId: "chat-1", workspaceId: "ws", owner: h.owner });
  await settle();
  assert.equal(h.openCard(), undefined);
  assert.equal(h.jobs.jobs.length, 0);
  assert.equal(h.latest()?.source, "attached");
});

test("after Disconnect, start on a Connect-pick root launches as in 2b", async (t) => {
  const h = harness(t);
  await h.connect();
  const stopped = await h.servers.stop("ws", ".");
  assert.equal(stopped.phase, "stopped");
  assert.equal(stopped.problem, undefined);
  const started = await h.runApp();
  const status = await started;
  assert.equal(status.phase, "running");
  assert.equal(status.source, "started");
  assert.equal(h.jobs.jobs.length, 1);
});

test("stop on an attached app detaches: stopped, no problem, origins changed, and no job is stopped", async (t) => {
  const h = harness(t);
  await h.connect();
  const before = h.origins.changes;
  const status = await h.servers.stop("ws", ".");
  assert.equal(status.phase, "stopped");
  assert.equal(status.source, "attached");
  assert.equal(status.problem, undefined);
  assert.equal(h.origins.changes, before + 1);
  assert.equal(h.jobs.stopCalls.length, 0);
  assert.equal(h.servers.appForOrigin("http://127.0.0.1:5173"), undefined);
  assert.equal(
    h.servers.isAppOrigin("http://127.0.0.1:5173"),
    true,
    "an origin once served stays restricted (S29)",
  );
  await h.clock.advance(10_000);
  assert.equal(h.jobs.rootCalls.length, 0, "the poller stopped");
});

test("the poll detaches when the holder stops holding the port, binds a wildcard, or another user's process joins", async (t) => {
  const cases: Array<[string, (h: ReturnType<typeof harness>) => void, string]> = [
    [
      "port gone",
      (h) => h.jobs.procs.set(300, { ppid: 30, uid: 501, sockets: [] }),
      "attach-unreachable",
    ],
    [
      "wildcard",
      (h) =>
        h.jobs.procs.set(301, {
          ppid: 300,
          uid: 501,
          sockets: [{ address: "0.0.0.0", port: 24000 }],
        }),
      "attach-not-loopback",
    ],
    [
      "other user",
      (h) => h.jobs.procs.set(302, { ppid: 300, uid: 0, sockets: [] }),
      "attach-not-loopback",
    ],
  ];
  for (const [label, change, problem] of cases) {
    const h = harness(t);
    await h.connect();
    change(h);
    await h.clock.advance(2_000);
    assert.equal(h.latest()?.phase, "stopped", label);
    assert.deepEqual(h.latest()?.problem, { problem }, label);
    assert.equal(h.jobs.stopCalls.length, 0, label);
  }
});

test("three failed looks of the attached subtree detach it, and a started job in the same ticks counts no failure", async (t) => {
  const h = harness(t, { apps: [webApp({ root: "apps/web" })] });
  const started = h.servers.start(h.input({ appRoot: "apps/web" }));
  await settle();
  await h.answer("allow");
  await h.makeReady();
  assert.equal((await started).phase, "running");
  await h.connect();
  assert.equal(h.latest(".")?.phase, "running");
  h.jobs.rootFails = true;
  await h.clock.advance(6_000);
  assert.deepEqual(h.latest(".")?.problem, { problem: "attach-unreachable" });
  assert.equal(h.latest("apps/web")?.phase, "running");
  h.jobs.sockets.set(h.jobs.last().view.id, { ok: false, reason: "lsof" });
  await h.clock.advance(4_000);
  assert.equal(
    h.latest("apps/web")?.phase,
    "running",
    "the started job's own count starts from zero",
  );
});

test("three failed looks of the started jobs halt them with exposure-unknown and leave the attachment running", async (t) => {
  const h = harness(t, { apps: [webApp({ root: "apps/web" })] });
  const started = h.servers.start(h.input({ appRoot: "apps/web" }));
  await settle();
  await h.answer("allow");
  await h.makeReady();
  await started;
  await h.connect();
  h.jobs.sockets.set(h.jobs.last().view.id, { ok: false, reason: "lsof" });
  await h.clock.advance(6_000);
  assert.deepEqual(h.latest("apps/web")?.problem, { problem: "exposure-unknown" });
  assert.equal(h.latest(".")?.phase, "running");
  assert.equal(h.latest(".")?.problem, undefined);
});

test("one tick makes one designSockets call carrying both the started jobs and the attached roots", async (t) => {
  const h = harness(t, { apps: [webApp({ root: "apps/web" })] });
  const started = h.servers.start(h.input({ appRoot: "apps/web" }));
  await settle();
  await h.answer("allow");
  await h.makeReady();
  await started;
  await h.connect();
  h.jobs.socketCalls.length = 0;
  h.jobs.rootCalls.length = 0;
  await h.clock.advance(2_000);
  assert.deepEqual(h.jobs.socketCalls, [[h.jobs.last().view.id]]);
  assert.deepEqual(h.jobs.rootCalls, [["attach:ws\0."]]);
});

test("a holder that exits and is replaced under the same parent within 6 s re-binds, and the chip doesn't change", async (t) => {
  const h = harness(t);
  await h.connect();
  const revision = h.latest()!.revision;
  h.jobs.procs.delete(300);
  await h.clock.advance(2_000);
  assert.equal(h.latest()?.phase, "running", "waiting for a re-bind");
  h.jobs.procs.set(310, { ppid: 30, uid: 501, sockets: [{ address: "127.0.0.1", port: 5173 }] });
  h.attachState.rebind = { ok: true, pid: 310, ppid: 30, ident: "start-310" };
  await h.clock.advance(2_000);
  assert.equal(h.latest()?.phase, "running");
  assert.equal(h.latest()?.revision, revision);
  h.attachState.rebind = undefined;
  await h.clock.advance(10_000);
  assert.equal(h.latest()?.phase, "running", "it now watches the new holder");
  assert.equal(h.jobs.stopCalls.length, 0);
});

test("a re-bind look names the app root and workspace, and a new holder that fails the folder or job check detaches at once", async (t) => {
  for (const problem of ["attach-not-in-app", "attach-unreachable"] as const) {
    const h = harness(t);
    await h.connect();
    h.jobs.procs.delete(300);
    h.jobs.procs.set(310, { ppid: 30, uid: 501, sockets: [{ address: "127.0.0.1", port: 5173 }] });
    h.attachState.rebind = { ok: false, problem };
    await h.clock.advance(2_000);
    assert.deepEqual(h.attachCalls.rebindInputs[0], {
      ppid: 30,
      port: 5173,
      held: ["127.0.0.1"],
      workspacePath: "/w/ws",
      appRoot: ".",
    });
    assert.equal(h.latest()?.phase, "stopped", problem);
    assert.deepEqual(h.latest()?.problem, { problem }, problem);
    assert.equal(h.servers.appForOrigin("http://127.0.0.1:5173"), undefined);
    assert.equal(h.jobs.stopCalls.length, 0);
  }
});

test("while a holder is gone and no re-bind has been found, its origin maps to no app; a re-bind maps it again", async (t) => {
  const h = harness(t);
  await h.connect();
  h.jobs.procs.delete(300);
  await h.clock.advance(2_000);
  assert.equal(h.latest()?.phase, "running", "waiting for a re-bind");
  assert.equal(
    h.servers.appForOrigin("http://127.0.0.1:5173"),
    undefined,
    "whatever holds the port now isn't the checked server",
  );
  assert.equal(h.servers.isAppOrigin("http://127.0.0.1:5173"), true, "the origin stays restricted");
  h.jobs.procs.set(310, { ppid: 30, uid: 501, sockets: [{ address: "127.0.0.1", port: 5173 }] });
  h.attachState.rebind = { ok: true, pid: 310, ppid: 30, ident: "start-310" };
  await h.clock.advance(2_000);
  assert.deepEqual(h.servers.appForOrigin("http://127.0.0.1:5173"), {
    workspaceId: "ws",
    appRoot: ".",
  });
});

test("a holder whose identity changes under the same pid is lost: only the re-bind look, with its folder and job checks, keeps it", async (t) => {
  // An exec in place, or the pid reused: the pid is still in the table and still holds the port.
  const refused = harness(t);
  await refused.connect();
  refused.jobs.procs.get(300)!.ident = "exec'd";
  refused.attachState.rebind = { ok: false, problem: "attach-not-in-app" };
  await refused.clock.advance(2_000);
  assert.deepEqual(refused.attachCalls.rebindInputs[0], {
    ppid: 30,
    port: 5173,
    held: ["127.0.0.1"],
    workspacePath: "/w/ws",
    appRoot: ".",
  });
  assert.equal(refused.latest()?.phase, "stopped");
  assert.deepEqual(refused.latest()?.problem, { problem: "attach-not-in-app" });
  assert.equal(refused.servers.appForOrigin("http://127.0.0.1:5173"), undefined);
  assert.equal(refused.jobs.stopCalls.length, 0, "nothing is signalled");

  const rebound = harness(t);
  await rebound.connect();
  rebound.jobs.procs.get(300)!.ident = "exec'd";
  rebound.attachState.rebind = { ok: true, pid: 300, ppid: 30, ident: "exec'd" };
  await rebound.clock.advance(2_000);
  assert.equal(rebound.latest()?.phase, "running");
  rebound.attachState.rebind = undefined;
  const looks = rebound.attachCalls.rebinds;
  await rebound.clock.advance(10_000);
  assert.equal(
    rebound.attachCalls.rebinds,
    looks,
    "bound to the new identity, it isn't lost again",
  );
  assert.equal(rebound.latest()?.phase, "running");
  assert.deepEqual(rebound.servers.appForOrigin("http://127.0.0.1:5173"), {
    workspaceId: "ws",
    appRoot: ".",
  });
});

test("every tick re-checks the holder's folder and its whole subtree's job marks, even while its identity is unchanged", async (t) => {
  const h = harness(t);
  await h.connect();
  h.jobs.procs.set(301, { ppid: 300, uid: 501, sockets: [] });
  h.attachCalls.rechecks.length = 0;
  await h.clock.advance(2_000);
  assert.deepEqual(h.attachCalls.rechecks, [
    { holder: 300, subtree: [300, 301], workspacePath: "/w/ws", appRoot: "." },
  ]);
  await h.clock.advance(2_000);
  assert.equal(h.attachCalls.rechecks.length, 2);
  assert.equal(h.latest()?.phase, "running");
});

test("a same-name exec in place that keeps the identity but moves out of the app, or gains a job's marker, detaches on the next tick", async (t) => {
  // The pid, the start time and the command are all unchanged, so the identity can't tell; the re-check can.
  for (const label of [
    "its folder moved outside the app",
    "a job's marker appeared in its subtree",
  ]) {
    const h = harness(t);
    await h.connect();
    h.attachState.recheck = { ok: false, problem: "attach-not-in-app" };
    await h.clock.advance(2_000);
    assert.equal(h.latest()?.phase, "stopped", label);
    assert.deepEqual(h.latest()?.problem, { problem: "attach-not-in-app" }, label);
    assert.equal(h.attachCalls.rebinds, 0, `${label}: the holder isn't lost, so no re-bind look`);
    assert.equal(h.servers.appForOrigin("http://127.0.0.1:5173"), undefined, label);
    assert.equal(h.jobs.stopCalls.length, 0, `${label}: nothing is signalled`);
  }
  const hidden = harness(t);
  await hidden.connect();
  hidden.attachState.recheck = { ok: false, problem: "attach-unreachable" };
  await hidden.clock.advance(2_000);
  assert.deepEqual(
    hidden.latest()?.problem,
    { problem: "attach-unreachable" },
    "an environment that can't be read",
  );
});

test("a re-check that can't read counts toward the three failed looks, and a good look resets them", async (t) => {
  const h = harness(t);
  await h.connect();
  h.attachState.recheck = { ok: false, reason: "lsof: timeout" };
  await h.clock.advance(4_000);
  assert.equal(h.latest()?.phase, "running", "two failed looks");
  h.attachState.recheck = { ok: true };
  await h.clock.advance(2_000);
  h.attachState.recheck = { ok: false, reason: "lsof: timeout" };
  await h.clock.advance(4_000);
  assert.equal(h.latest()?.phase, "running", "the count started again");
  await h.clock.advance(2_000);
  assert.equal(h.latest()?.phase, "stopped");
  assert.deepEqual(h.latest()?.problem, { problem: "attach-unreachable" });
  assert.equal(h.jobs.stopCalls.length, 0);
  // A thrown re-check is a failed look too.
  const thrown = harness(t);
  await thrown.connect();
  thrown.deps.attach!.recheck = async () => {
    throw new Error("boom");
  };
  await thrown.clock.advance(6_000);
  assert.deepEqual(thrown.latest()?.problem, { problem: "attach-unreachable" });
});

test("another user's process in an attached subtree detaches on the first tick even when the read of it failed (Linux)", async (t) => {
  const h = harness(t);
  await h.connect();
  h.jobs.procs.set(302, { ppid: 300, uid: 0, sockets: [] });
  h.jobs.rootFails = "with-rows";
  await h.clock.advance(2_000);
  assert.equal(h.latest()?.phase, "stopped");
  assert.deepEqual(h.latest()?.problem, { problem: "attach-not-loopback" });
});

test("a holder that exits with no re-bind detaches with attach-unreachable after 6 s", async (t) => {
  const h = harness(t);
  await h.connect();
  h.jobs.procs.delete(300);
  await h.clock.advance(4_000);
  assert.equal(h.latest()?.phase, "running");
  await h.clock.advance(2_000);
  assert.equal(h.latest()?.phase, "stopped");
  assert.deepEqual(h.latest()?.problem, { problem: "attach-unreachable" });
  assert.ok(h.attachCalls.rebinds >= 3);
});

test("60 s with no visible canvas detaches attached apps and stops started ones", async (t) => {
  const h = harness(t, { apps: [webApp({ root: "apps/web" })] });
  const started = h.servers.start(h.input({ appRoot: "apps/web" }));
  await settle();
  await h.answer("allow");
  await h.makeReady();
  await started;
  await h.connect();
  h.views.set("ws", 0);
  await h.clock.advance(60_000);
  assert.equal(h.latest(".")?.phase, "stopped");
  assert.equal(h.latest(".")?.problem, undefined);
  assert.equal(h.latest("apps/web")?.phase, "stopped");
  assert.deepEqual(h.jobs.stopCalls, [h.jobs.last().view.id], "only the started job is stopped");
});

test("forgetWorkspace detaches, and a workspace path change detaches with interrupted", async (t) => {
  const forgotten = harness(t);
  await forgotten.connect();
  const before = forgotten.origins.changes;
  await forgotten.servers.forgetWorkspace("ws");
  assert.equal(forgotten.origins.changes, before + 1);
  assert.equal(forgotten.servers.appForOrigin("http://127.0.0.1:5173"), undefined);
  assert.equal(forgotten.jobs.stopCalls.length, 0);
  const moved = harness(t);
  await moved.connect();
  moved.workspaces.set("ws", { id: "ws", path: "/w/moved", permission: "full" });
  await moved.clock.advance(2_000);
  assert.deepEqual(moved.latest()?.problem, { problem: "interrupted" });
  const lost = harness(t);
  await lost.connect();
  lost.workspaces.set("ws", { id: "ws", path: "/w/ws", permission: "read-only" });
  await lost.clock.advance(2_000);
  assert.deepEqual(lost.latest()?.problem, { problem: "no-access" });
});

test("no job path ever touches an attached server: stop, presence, forget, failure, re-bind and replace", async (t) => {
  const h = harness(t);
  await h.connect();
  await h.servers.stop("ws", ".");
  await h.connect();
  h.views.set("ws", 0);
  await h.clock.advance(60_000);
  h.views.set("ws", 1);
  await h.connect();
  h.jobs.rootFails = true;
  await h.clock.advance(6_000);
  h.jobs.rootFails = false;
  await h.connect();
  h.jobs.procs.delete(300);
  h.jobs.procs.set(320, { ppid: 30, uid: 501, sockets: [{ address: "127.0.0.1", port: 5173 }] });
  h.attachState.rebind = { ok: true, pid: 320, ppid: 30, ident: "start-320" };
  await h.clock.advance(2_000);
  Object.assign(h.holder, { pid: 320, ident: "start-320" });
  await h.connect();
  await h.servers.forgetWorkspace("ws");
  assert.deepEqual(h.jobs.stopCalls, []);
  assert.equal(h.jobs.jobs.length, 0);
});

test("a root that ran as a started app and is now attached answers logs with empty text and no run", async (t) => {
  const h = harness(t);
  await h.runApp();
  h.jobs.output(h.jobs.last().view.id, "hello\n");
  await h.servers.stop("ws", ".");
  await h.connect();
  assert.deepEqual(await h.servers.logs("ws", ".", { after: 0, maxBytes: 1024 }), {
    text: "",
    from: 0,
    next: 0,
    end: 0,
    truncated: false,
  });
});

// ── 2c: apps[].url roots ──

test("turning design mode on with a url root shows the attach card; Allow attaches and records it with the workspace realpath", async (t) => {
  const h = harness(t, { config: DOCS_CONFIG });
  docsHolder(h);
  h.attachState.real.set("/w/ws", "/real/ws");
  h.servers.designModeEntered({ chatId: "chat-1", workspaceId: "ws", owner: h.owner });
  await settle();
  const card = h.openCard();
  assert.ok(card);
  assert.deepEqual(
    { ...card, requestId: undefined },
    {
      kind: "attach",
      requestId: undefined,
      chatId: "chat-1",
      workspaceId: "ws",
      appRoot: "docs",
      url: "http://127.0.0.1:4321",
      configUrl: "http://localhost:4321",
      processName: "astro",
      folder: "docs",
    },
  );
  assert.equal(h.latest("docs")?.phase, "consent");
  await h.answer("allow");
  assert.equal(h.latest("docs")?.phase, "running");
  assert.equal(h.latest("docs")?.source, "attached");
  assert.equal(h.latest("docs")?.url, "http://localhost:4321");
  assert.equal(h.latest("docs")?.origin, "http://127.0.0.1:4321");
  const record = await h.records.attachOf("ws", "docs");
  assert.deepEqual(
    { ...record, at: 0 },
    {
      origin: "http://127.0.0.1:4321",
      configUrl: "http://localhost:4321",
      workspaceReal: "/real/ws",
      at: 0,
    },
  );
  assert.equal(h.jobs.jobs.length, 0);
  assert.deepEqual(h.reports, []);
});

test("when the holder, its name or its folder differ after Allow, the card shows again and nothing registers; a second change ends unreachable", async (t) => {
  const h = harness(t, { config: DOCS_CONFIG });
  docsHolder(h);
  const started = h.servers.start(h.input({ appRoot: "docs" }));
  await settle();
  Object.assign(h.holder, { processName: "python3" });
  await h.answer("allow");
  const again = h.openCard();
  assert.ok(again, "the card shows again");
  assert.equal(again.processName, "python3");
  assert.equal(h.servers.isAppOrigin("http://127.0.0.1:4321"), false);
  assert.equal(await h.records.attachOf("ws", "docs"), undefined);
  Object.assign(h.holder, { folder: "docs/site" });
  await h.answer("allow");
  const status = await started;
  assert.deepEqual(status.problem, { problem: "attach-unreachable" });
  assert.equal(h.cards().length, 2, "at most twice in one attempt");
  assert.equal(h.servers.isAppOrigin("http://127.0.0.1:4321"), false);
});

test("the next toggle attaches without a card while the record matches; a changed url, ::1, or another realpath asks again", async (t) => {
  const h = harness(t, { config: DOCS_CONFIG });
  docsHolder(h);
  const first = h.servers.start(h.input({ appRoot: "docs" }));
  await settle();
  await h.answer("allow");
  assert.equal((await first).phase, "running");
  await h.servers.stop("ws", "docs");
  assert.equal((await h.servers.start(h.input({ appRoot: "docs" }))).phase, "running");
  assert.equal(h.cards().length, 1, "no second card");
  const asksAgain = async (change: () => void, label: string) => {
    await h.servers.stop("ws", "docs");
    change();
    const cards = h.cards().length;
    const pending = h.servers.start(h.input({ appRoot: "docs" }));
    await settle();
    assert.equal(h.cards().length, cards + 1, label);
    await h.answer("allow");
    assert.equal((await pending).phase, "running", label);
  };
  await asksAgain(() => {
    h.state.config = { version: 1, apps: [{ root: "docs", url: "http://127.0.0.1:4321" }] };
  }, "a changed config url");
  await asksAgain(() => {
    Object.assign(h.holder, { origin: "http://[::1]:4321", held: ["::1"] });
    h.jobs.procs.set(300, { ppid: 30, uid: 501, sockets: [{ address: "::1", port: 4321 }] });
  }, "::1 instead of 127.0.0.1");
  await asksAgain(
    () => h.attachState.real.set("/w/ws", "/elsewhere/ws"),
    "another workspace realpath",
  );
});

test("Not now ends with consent-declined, and Aiden's start for that root answers declined without a card", async (t) => {
  const h = harness(t, { config: DOCS_CONFIG });
  docsHolder(h);
  const first = h.servers.start(h.input({ appRoot: "docs" }));
  await settle();
  await h.answer("decline");
  assert.deepEqual((await first).problem, { problem: "consent-declined" });
  const aiden = await h.servers.start(h.input({ appRoot: "docs", by: "aiden" }));
  assert.deepEqual(aiden.problem, { problem: "consent-declined" });
  assert.equal(h.cards().length, 1);
});

test("a url root whose server isn't running ends stopped with attach-unreachable and shows no card", async (t) => {
  const h = harness(t, { config: DOCS_CONFIG });
  docsHolder(h);
  h.jobs.procs.delete(300);
  h.servers.designModeEntered({ chatId: "chat-1", workspaceId: "ws", owner: h.owner });
  await settle();
  assert.equal(h.openCard(), undefined);
  assert.equal(h.latest("docs")?.phase, "stopped");
  assert.deepEqual(h.latest("docs")?.problem, { problem: "attach-unreachable" });
});

test("a urlRefused root is listed stopped with attach-url-invalid, nothing is checked, and start answers the same", async (t) => {
  const h = harness(t, { config: { version: 1, apps: [{ root: "docs", urlRefused: true }] } });
  const snapshot = await h.servers.snapshot("ws");
  const docs = snapshot.apps.find((app) => app.appRoot === "docs");
  assert.equal(docs?.phase, "stopped");
  assert.equal(docs?.source, "attached");
  assert.deepEqual(docs?.problem, { problem: "attach-url-invalid" });
  const status = await h.servers.start(h.input({ appRoot: "docs" }));
  assert.deepEqual(status.problem, { problem: "attach-url-invalid" });
  assert.equal(h.attachCalls.checks.length, 0);
  assert.equal(h.attachCalls.scans.length, 0);
});

test("a root with both url and script attaches and never spawns; a urlRefused root with a script never spawns", async (t) => {
  const h = harness(t, {
    apps: [webApp()],
    config: { version: 1, apps: [{ root: ".", script: "dev", url: "http://localhost:5173" }] },
  });
  h.servers.designModeEntered({ chatId: "chat-1", workspaceId: "ws", owner: h.owner });
  await settle();
  assert.equal(h.openCard()?.kind, "attach");
  await h.answer("allow");
  assert.equal(h.latest()?.source, "attached");
  assert.equal(h.jobs.jobs.length, 0);
  const refused = harness(t, {
    apps: [webApp()],
    config: { version: 1, apps: [{ root: ".", script: "dev", urlRefused: true }] },
  });
  refused.servers.designModeEntered({ chatId: "chat-1", workspaceId: "ws", owner: refused.owner });
  await settle();
  assert.deepEqual((await refused.servers.start(refused.input())).problem, {
    problem: "attach-url-invalid",
  });
  assert.equal(refused.openCard(), undefined);
  assert.equal(refused.jobs.jobs.length, 0);
});

test("choose on a url root is refused with not-web, shows no card, saves nothing and spawns nothing", async (t) => {
  const h = harness(t, {
    apps: [webApp()],
    config: { version: 1, apps: [{ root: ".", url: "http://localhost:5173" }] },
  });
  const status = await h.servers.choose({ ...h.input(), appRoot: ".", script: "dev" });
  assert.deepEqual(status.problem, { problem: "not-web" });
  assert.equal(h.cards().length, 0, "no launch card, nor any other");
  assert.deepEqual(h.state.saved, []);
  assert.equal(h.jobs.jobs.length, 0);
});

test("a Stop pressed while connect's check runs wins: nothing attaches", async (t) => {
  for (const before of ["no entry yet", "an earlier attachment"] as const) {
    const h = harness(t);
    if (before === "an earlier attachment") {
      await h.connect();
      await h.servers.stop("ws", ".");
    }
    const changes = h.origins.changes;
    let stopping: Promise<unknown> | undefined;
    h.attachState.check = (input) => {
      stopping ??= h.servers.stop("ws", ".");
      const { port: _port, ...rest } = h.holder;
      return input.port === h.holder.port
        ? { ok: true, ...rest, held: [...rest.held] }
        : { ok: false, problem: "attach-unreachable" };
    };
    const status = await h.connect();
    await stopping;
    assert.notEqual(status.phase, "running", before);
    assert.equal(h.servers.appForOrigin("http://127.0.0.1:5173"), undefined, before);
    assert.equal(h.origins.changes, changes, `${before}: no origin was served`);
  }
});

test("connect refuses a pick whose folder was cut for display, and registers nothing", async (t) => {
  const h = harness(t);
  h.attachState.check = () => ({
    ok: true,
    pid: 300,
    ppid: 30,
    ident: "start-300",
    origin: "http://127.0.0.1:5173",
    held: ["127.0.0.1"],
    processName: "vite",
    folder: `${"a".repeat(199)}…`,
  });
  const status = await h.connect();
  assert.deepEqual(status.problem, { problem: "attach-not-in-app" });
  assert.equal(h.servers.isAppOrigin("http://127.0.0.1:5173"), false);
  assert.equal(h.origins.changes, 0);
});

// ── 2c: Retry (D5) ──

test("retry after install-failed clears the toolchain cache once and restarts with an install", async (t) => {
  const h = harness(t, { apps: [webApp({ installed: false })] });
  const first = h.servers.start(h.input());
  await settle();
  await h.answer("allow");
  h.jobs.exit(h.jobs.last().view.id, 1);
  assert.equal((await first).problem?.problem, "install-failed");
  h.state.apps = [webApp({ installed: true })];
  const retried = h.servers.retry({ ...h.input(), appRoot: "." });
  await settle();
  assert.equal(h.attachState.clears, 1);
  if (h.openCard()) await h.answer("allow");
  assert.deepEqual(
    h.jobs.last().input.argv.args,
    ["ci"],
    "the install runs again although node_modules exists",
  );
  h.jobs.exit(h.jobs.last().view.id, 0);
  await settle();
  await h.makeReady();
  assert.equal((await retried).phase, "running");
});

test("retry after node-missing clears the cache and starts without forcing an install", async (t) => {
  const h = harness(t);
  h.state.toolchain = { ok: false, problem: "node-missing" } as AppToolchain;
  assert.equal((await h.servers.start(h.input())).problem?.problem, "node-missing");
  h.state.toolchain = {
    ok: true,
    node: NODE,
    manager: { name: "npm", path: MANAGER },
  } as AppToolchain;
  const retried = h.servers.retry({ ...h.input(), appRoot: "." });
  await settle();
  assert.equal(h.attachState.clears, 1);
  await h.answer("allow");
  await h.makeReady();
  assert.equal((await retried).phase, "running");
  assert.equal(
    h.order.some((entry) => entry === "spawn:ci"),
    false,
  );
});

test("retry after a crash whose tail shows a missing module reinstalls", async (t) => {
  const h = harness(t);
  await h.runApp();
  const job = h.jobs.last();
  h.jobs.output(job.view.id, "Error: Cannot find module 'react'\n");
  h.jobs.exit(job.view.id, 1);
  await settle();
  assert.equal(h.latest()?.phase, "crashed");
  void h.servers.retry({ ...h.input(), appRoot: "." });
  await settle();
  if (h.openCard()) await h.answer("allow");
  assert.deepEqual(h.jobs.last().input.argv.args, ["ci"]);
});

test("retry after choice-not-saved shows the choose card again with the same script and saves on Allow", async (t) => {
  const h = harness(t, { apps: [webApp({ root: "apps/a" }), webApp({ root: "apps/b" })] });
  const save = h.deps.saveConfigApp;
  h.deps.saveConfigApp = async () => "unknown-version";
  const chosen = h.servers.choose({ ...h.input(), appRoot: "apps/b", script: "build" });
  await settle();
  await h.answer("allow");
  assert.deepEqual((await chosen).problem, { problem: "choice-not-saved" });
  h.deps.saveConfigApp = save;
  const retried = h.servers.retry({ ...h.input(), appRoot: "apps/b" });
  await settle();
  assert.equal(h.openCard()?.reason, "choose");
  assert.deepEqual(h.openCard()?.scripts, [{ name: "build", text: "vite" }]);
  await h.answer("allow");
  assert.deepEqual(h.state.saved, [{ root: "apps/b", script: "build" }]);
  await h.makeReady();
  assert.equal((await retried).phase, "running");
});

test("retry after a choose that ended install-failed replays the choose, script included", async (t) => {
  const h = harness(t, {
    apps: [webApp({ root: "apps/a" }), webApp({ root: "apps/b", installed: false })],
  });
  const chosen = h.servers.choose({ ...h.input(), appRoot: "apps/b", script: "build" });
  await settle();
  await h.answer("allow");
  h.jobs.exit(h.jobs.last().view.id, 1);
  assert.equal((await chosen).problem?.problem, "install-failed");
  void h.servers.retry({ ...h.input(), appRoot: "apps/b" });
  await settle();
  assert.equal(h.openCard()?.reason, "choose");
  await h.answer("allow");
  assert.deepEqual(h.state.saved, [
    { root: "apps/b", script: "build" },
    { root: "apps/b", script: "build" },
  ]);
});

// ── 2c: the scan entry point and what never scans ──

test("running() answers the scan with busy roots marked and incomplete passed through, and refuses like connect", async (t) => {
  const h = harness(t, {
    apps: [webApp({ root: "apps/web" }), webApp({ root: "apps/admin" })],
    config: DOCS_CONFIG,
  });
  const started = h.servers.start(h.input({ appRoot: "apps/web" }));
  await settle();
  h.attachState.scan = {
    ok: true,
    incomplete: true,
    servers: [
      {
        port: 4321,
        pid: 300,
        origin: "http://127.0.0.1:4321",
        appRoot: "docs",
        folder: "docs",
        processName: "astro",
        connectable: true,
      },
    ],
  };
  const scan = await h.servers.running({ workspaceId: "ws", owner: h.owner, permission: "full" });
  assert.deepEqual(scan, {
    workspaceId: "ws",
    ok: true,
    incomplete: true,
    servers: h.attachState.scan.ok ? h.attachState.scan.servers : [],
  });
  const [input] = h.attachCalls.scans;
  assert.deepEqual([...input!.busyRoots], ["apps/web"]);
  assert.deepEqual([...input!.roots].sort(), ["apps/admin", "apps/web", "docs"]);
  for (const refused of [
    { owner: fakeOwner(7, "remote"), permission: "full" as const },
    { owner: h.owner, permission: "read-only" as const },
  ]) {
    assert.deepEqual(await h.servers.running({ workspaceId: "ws", ...refused }), {
      workspaceId: "ws",
      ok: false,
      incomplete: false,
      servers: [],
    });
  }
  assert.equal(h.attachCalls.scans.length, 1);
  await h.answer("decline");
  await started;
});

test("construction, snapshot, presence and the flag off never call an attach dep", async (t) => {
  const h = harness(t, { config: DOCS_CONFIG });
  const boom = () => {
    throw new Error("an attach dep was called");
  };
  h.deps.attach = {
    uid: 501,
    scan: boom,
    check: boom,
    rebind: boom,
    recheck: boom,
    realpath: boom,
  };
  await h.servers.snapshot("ws");
  h.views.set("ws", 0);
  h.views.set("ws", 1);
  await h.clock.advance(120_000);
  h.deps.enabled = () => false;
  assert.deepEqual(
    (
      await h.servers.connect({
        workspaceId: "ws",
        chatId: "chat-1",
        by: "person",
        owner: h.owner,
        permission: "full",
        port: 5173,
        pid: 300,
      })
    ).problem,
    {
      problem: "unavailable",
    },
  );
  assert.equal(
    (await h.servers.running({ workspaceId: "ws", owner: h.owner, permission: "full" })).ok,
    false,
  );
  assert.deepEqual((await h.servers.retry({ ...h.input(), appRoot: "docs" })).problem, {
    problem: "unavailable",
  });
  h.servers.designModeEntered({ chatId: "chat-1", workspaceId: "ws", owner: h.owner });
  await settle();
});

// ── 3b: the app's route list (S81) ──

function countingDiscover(
  h: ReturnType<typeof harness>,
  patterns: string[] = ["/", "/pricing", "/blog/[slug]"],
) {
  const calls: Array<{ workspaceRoot: string; appRoot: string; framework?: string; mock?: true }> =
    [];
  h.deps.discoverRoutes = async (workspaceRoot, appRoot, app) => {
    const { framework, mock } = routeAppOf(app);
    calls.push({
      workspaceRoot,
      appRoot,
      ...(framework ? { framework } : {}),
      ...(mock ? { mock } : {}),
    });
    return { patterns, truncated: false };
  };
  return calls;
}

test("3b: routes() lists a Next app's discovered routes and runs detection once when nothing is cached", async (t) => {
  const h = harness(t, { apps: [webApp({ framework: "next" })] });
  const calls = countingDiscover(h);
  const list = await h.servers.routes("ws");
  assert.equal(h.state.calls.detect, 1);
  assert.deepEqual(calls, [{ workspaceRoot: "/w/ws", appRoot: ".", framework: "next" }]);
  assert.ok(!("error" in list));
  assert.equal(list.source, "discovered");
  assert.equal(list.framework, "next");
  assert.deepEqual(
    list.routes.map((entry) => entry.route),
    ["/", "/pricing", "/blog/[slug]"],
  );
});

test("3b: config routes replace discovery, and a canvas.json edit is seen by the next call while the walk stays cached", async (t) => {
  const h = harness(t, { apps: [webApp({ framework: "next" })] });
  const calls = countingDiscover(h);
  const first = await h.servers.routes("ws", ".");
  assert.ok(!("error" in first) && first.source === "discovered");
  h.state.config = { version: 1, apps: [{ root: ".", routes: ["/", "/checkout"], params: {} }] };
  const second = await h.servers.routes("ws", ".");
  assert.ok(!("error" in second));
  assert.equal(second.source, "config");
  assert.deepEqual(
    second.routes.map((entry) => entry.route),
    ["/", "/checkout"],
  );
  h.state.config = {
    version: 1,
    apps: [{ root: ".", params: { "/blog/[slug]": ["hello-world"] } }],
  };
  const third = await h.servers.routes("ws", ".");
  assert.ok(!("error" in third));
  assert.ok(third.routes.some((entry) => entry.route === "/blog/hello-world"));
  assert.equal(calls.length, 1, "the walk ran once within 5 s");
  await h.clock.advance(5_001);
  await h.servers.routes("ws", ".");
  assert.equal(calls.length, 2, "and again once 5 s passed");
});

test("3b: several roots need a root; an unknown root and permission none are refused", async (t) => {
  const h = harness(t, {
    apps: [
      webApp({ root: "apps/web", framework: "next" }),
      webApp({ root: "apps/site", framework: "astro" }),
    ],
  });
  countingDiscover(h);
  assert.deepEqual(await h.servers.routes("ws"), {
    error: "choose-root",
    roots: ["apps/web", "apps/site"],
  });
  assert.deepEqual(await h.servers.routes("ws", "apps/nope"), {
    error: "unknown-root",
    roots: ["apps/web", "apps/site"],
  });
  const site = await h.servers.routes("ws", "apps/site");
  assert.ok(!("error" in site) && site.framework === "astro" && site.appRoot === "apps/site");
  h.workspaces.set("ws", { id: "ws", path: "/w/ws", permission: "none" });
  assert.deepEqual(await h.servers.routes("ws", "apps/web"), { error: "unavailable" });
});

test("3b: a detection change and forgetWorkspace each clear the walk cache", async (t) => {
  const h = harness(t, { apps: [webApp({ framework: "next" })] });
  const calls = countingDiscover(h);
  await h.servers.routes("ws");
  h.state.apps = [webApp({ framework: "astro" })];
  await h.servers.snapshot("ws");
  await h.servers.routes("ws");
  assert.deepEqual(
    calls.map((call) => call.framework),
    ["next", "astro"],
  );
  await h.servers.forgetWorkspace("ws");
  await h.servers.routes("ws");
  assert.equal(calls.length, 3);
});

test("3d: adding the marker changes the detection shape and re-walks routes", async (t) => {
  const h = harness(t, { apps: [webApp({ root: "design-app", framework: "vite" })] });
  const calls = countingDiscover(h);
  await h.servers.routes("ws");
  await h.servers.routes("ws");
  assert.equal(calls.length, 1, "cached while nothing changed");
  h.state.apps = [webApp({ root: "design-app", framework: "vite", mock: true })];
  await h.servers.snapshot("ws");
  await h.servers.routes("ws");
  assert.deepEqual(calls[calls.length - 1], {
    workspaceRoot: "/w/ws",
    appRoot: "design-app",
    framework: "vite",
    mock: true,
  });
  assert.equal(calls.length, 2, "the marker re-walks within 5 s");
  const snapshot = await h.servers.snapshot("ws");
  assert.equal(snapshot.candidates[0]?.mock, true, "the candidate carries the marker");
  assert.equal(snapshot.apps[0]?.mock, true, "and so does the app's status");
});

test("3b: an attached-only root lists the fallback /", async (t) => {
  const h = harness(t, {
    apps: [],
    config: { version: 1, apps: [{ root: ".", url: "http://localhost:3000" }] },
  });
  const calls: Array<string | undefined> = [];
  h.deps.discoverRoutes = async (_workspaceRoot, _appRoot, app) => {
    calls.push(routeAppOf(app).framework);
    return null;
  };
  const list = await h.servers.routes("ws");
  assert.ok(!("error" in list));
  assert.equal(list.source, "fallback");
  assert.deepEqual(
    list.routes.map((entry) => entry.route),
    ["/"],
  );
  assert.deepEqual(calls, [undefined]);
});

// ── 3d: the design app offer in the snapshot (S103, S112) ──

const ALL_FREE = () =>
  new Map(
    ["design-app", ...Array.from({ length: 8 }, (_, i) => `design-app-${i + 2}`)].map((folder) => [
      folder,
      "missing" as const,
    ]),
  );
const nonWebApp = (overrides: Partial<DetectedApp>): DetectedApp =>
  webApp({
    kind: "react-nonweb",
    reason: "desktop",
    framework: undefined,
    script: undefined,
    ...overrides,
  });

function withMockInputs(
  h: ReturnType<typeof harness>,
  inputs: Partial<{
    folders: Map<string, "missing" | "mock" | "taken">;
    patterns: { include: string[]; exclude: string[] };
  }> = {},
) {
  const reads: string[] = [];
  h.deps.mockInputs = async (workspaceRoot) => {
    reads.push(workspaceRoot);
    return {
      folders: inputs.folders ?? ALL_FREE(),
      patterns: inputs.patterns ?? { include: [], exclude: [] },
      config: null,
    };
  };
  return reads;
}

test("3d: with the flag on, a react-nonweb workspace's snapshot offers react-nonweb mocks", async (t) => {
  const h = harness(t, { apps: [nonWebApp({ desktopShell: "electron" })] });
  const reads = withMockInputs(h);
  const snapshot = await h.servers.snapshot("ws");
  assert.equal(snapshot.target, "react-nonweb");
  assert.deepEqual(snapshot.mock, {
    offer: "react-nonweb",
    folder: "design-app",
    source: ".",
    shell: "electron",
  });
  assert.deepEqual(reads, ["/w/ws"]);
  // A read-only workspace is refused before any card.
  h.workspaces.set("ws", { id: "ws", path: "/w/ws", permission: "read-only" });
  assert.deepEqual((await h.servers.snapshot("ws")).mock, { offer: "refused", why: "read-only" });
});

test("3d: an empty workspace's snapshot offers the starter", async (t) => {
  const h = harness(t, { apps: [] });
  withMockInputs(h);
  const snapshot = await h.servers.snapshot("ws");
  assert.equal(snapshot.target, "none");
  assert.deepEqual(snapshot.mock, { offer: "starter", folder: "design-app" });
});

test("3d: a runner workspace's snapshot refuses with workspace-runner", async (t) => {
  const h = harness(t, {
    apps: [webApp({ kind: "none", reason: "workspace-runner", framework: undefined })],
  });
  withMockInputs(h);
  assert.deepEqual((await h.servers.snapshot("ws")).mock, {
    offer: "refused",
    why: "workspace-runner",
  });
});

test("3d: a workspace with a web app, a design app included, has no mock field", async (t) => {
  const h = harness(t, { apps: [webApp()] });
  const reads = withMockInputs(h);
  assert.equal("mock" in (await h.servers.snapshot("ws")), false);
  h.state.apps = [
    nonWebApp({ desktopShell: "electron" }),
    webApp({ root: "design-app", mock: true }),
  ];
  const snapshot = await h.servers.snapshot("ws");
  assert.equal(
    "mock" in snapshot,
    false,
    "once the design app exists the chip is the ordinary app chip",
  );
  assert.equal(snapshot.target, "single");
  assert.deepEqual(reads, [], "no disk read for the offer while a web app exists");
});

test("3d: with the flag off there is no mock field", async (t) => {
  const h = harness(t, { apps: [] });
  const reads = withMockInputs(h);
  h.deps.enabled = () => false;
  const snapshot = await h.servers.snapshot("ws");
  assert.equal(snapshot.target, "unavailable");
  assert.equal("mock" in snapshot, false);
  assert.deepEqual(reads, []);
});

// ── 3d: scaffolding a design app (S102, S106, S107, S112, S113) ──

const TEMPLATE_PACKAGE = {
  name: "design-app",
  aiden: { designApp: 1 },
  scripts: { dev: "vite" },
  dependencies: { react: "19.2.7", "react-dom": "19.2.7" },
  devDependencies: { vite: "8.3.5" },
};

/** The scaffold's disk and canvas effects, faked: a write makes `design-app` a mock app that detection then finds. */
function withScaffold(
  h: ReturnType<typeof harness>,
  options: {
    write?: "ok" | "verify";
    place?: "placed" | "already" | "refused";
    drafted?: boolean;
    folders?: Map<string, "missing" | "mock" | "taken">;
    patterns?: { include: string[]; exclude: string[] };
  } = {},
) {
  const folders = options.folders ?? ALL_FREE();
  // Read on every look, so a test can change the root's workspaces while the card is open.
  const inputs = {
    patterns: options.patterns ?? { include: [] as string[], exclude: [] as string[] },
  };
  const calls = {
    writes: [] as Array<{ folder: string; files: string[]; mock: unknown }>,
    homes: [] as Array<{ chatId: string; appRoot: string; by: string; page: unknown }>,
    reports: [] as Array<{ kind: string; outcome: string }>,
    drafted: 0,
    invalidated: [] as string[],
    templates: 0,
    afterWrite: [] as string[],
    inputs,
  };
  h.deps.mockInputs = async () => ({
    folders: new Map(folders),
    patterns: inputs.patterns,
    config: null,
  });
  h.deps.scaffold = {
    template: async () => {
      calls.templates += 1;
      return {
        ok: true,
        files: new Map([
          ["package.json", Buffer.from(JSON.stringify(TEMPLATE_PACKAGE))],
          ["vite.config.js", Buffer.from("export default {}\n")],
          ["aiden.mock.json", Buffer.from("{}")],
        ]),
      };
    },
    config: async (_root, input) => ({
      version: 1 as const,
      kind: input.kind,
      source: input.source ?? null,
      aliases: (input.source ? { "@app": "src/renderer" } : {}) as Record<string, string>,
      stubs: (input.shell === "electron" ? { electron: "src/stubs/electron.ts" } : {}) as Record<
        string,
        string
      >,
      globals: [],
    }),
    draft: async () =>
      options.drafted
        ? {
            designMd: "drafted",
            files: { "DESIGN.md": Buffer.from("---\n"), "src/theme.css": Buffer.from(":root{}") },
            styleSources: ["src/index.css"],
          }
        : { designMd: "starter", styleSources: [], reason: "no-tokens" },
    write: async (_root, folder, files) => {
      h.order.push(`write:${folder}`);
      calls.writes.push({
        folder,
        files: [...files.keys()],
        mock: JSON.parse(files.get("aiden.mock.json")!.toString("utf8")),
      });
      if (options.write === "verify")
        return { ok: false, step: "verify", kept: ["vite.config.js"] };
      folders.set(folder, "mock");
      h.state.apps = [
        ...h.state.apps,
        webApp({
          root: folder,
          name: "design-app",
          mock: true,
          installed: false,
          installRoot: folder,
        }),
      ];
      return { ok: true, written: [...files.keys()], canvasConfig: "saved" };
    },
    afterWrite: async (_root, folder) => {
      calls.afterWrite.push(folder);
    },
    // The fake disk read (`fingerprint`) gives F1 unless a test changes it: what the card showed hashes to F1.
    launchFingerprint: async () => "F1",
    invalidateRoots: (root) => calls.invalidated.push(root),
    placeHome: async (input) => {
      calls.homes.push({
        chatId: input.chatId,
        appRoot: input.appRoot,
        by: input.by,
        page: input.page,
      });
      return options.place ?? "placed";
    },
    report: (event) => calls.reports.push({ ...event }),
    reportDrafted: () => {
      calls.drafted += 1;
    },
  };
  return calls;
}

const scaffoldInput = (
  h: ReturnType<typeof harness>,
  overrides: Partial<Parameters<DesignAppServers["scaffold"]>[0]> = {},
) => ({
  workspaceId: "ws",
  chatId: "chat-1",
  by: "person" as const,
  owner: h.owner,
  permission: "full" as const,
  page: { pageId: "page-1" },
  ...overrides,
});

const electronDesk = () => nonWebApp({ desktopShell: "electron", name: "desk" });

/** The install job finishes: node_modules is there now, as detection will see it. */
async function finishInstall(h: ReturnType<typeof harness>) {
  h.state.apps = h.state.apps.map((app) => (app.mock ? { ...app, installed: true } : app));
  h.jobs.exit(h.jobs.last().view.id, 0);
  await settle();
}

test("3d: no install job starts before Allow, and no file is written", async (t) => {
  const h = harness(t, { apps: [electronDesk()] });
  const calls = withScaffold(h);
  const scaffolded = h.servers.scaffold(scaffoldInput(h));
  await settle();
  const card = h.openCard();
  assert.ok(card, "the scaffold card waits");
  assert.equal(card.kind, "scaffold");
  assert.deepEqual(
    {
      folder: card.folder,
      mockKind: card.mockKind,
      shellLabel: card.shellLabel,
      installCommand: card.installCommand,
      runCommand: card.runCommand,
      scripts: card.scripts,
      files: card.files,
    },
    {
      folder: "design-app",
      mockKind: "react-nonweb",
      shellLabel: "Electron",
      installCommand: "npm ci",
      runCommand: "npm run dev",
      scripts: [{ name: "dev", text: "vite" }],
      files: ["aiden.mock.json", "package.json", "vite.config.js"],
    },
  );
  assert.deepEqual(card.packages, [
    { name: "react", version: "19.2.7" },
    { name: "react-dom", version: "19.2.7" },
    { name: "vite", version: "8.3.5" },
  ]);
  assert.deepEqual(h.jobs.jobs, [], "no job before the answer");
  assert.deepEqual(calls.writes, []);
  await h.answer("decline");
  assert.deepEqual(await scaffolded, {
    status: "problem",
    problem: { problem: "consent-declined" },
  });
});

test("3d: Not now writes nothing, starts nothing and sends declined; Aiden's next scaffold gets no card; the person's does", async (t) => {
  const h = harness(t, { apps: [electronDesk()] });
  const calls = withScaffold(h);
  const first = h.servers.scaffold(scaffoldInput(h, { by: "aiden" }));
  await settle();
  await h.answer("decline");
  assert.equal((await first).status, "problem");
  assert.deepEqual(calls.reports, [{ kind: "react-nonweb", outcome: "declined" }]);
  assert.deepEqual([h.jobs.jobs.length, calls.writes.length], [0, 0]);

  assert.deepEqual(await h.servers.scaffold(scaffoldInput(h, { by: "aiden" })), {
    status: "problem",
    problem: { problem: "consent-declined" },
  });
  assert.equal(h.cards().length, 1, "no second card for Aiden");
  assert.equal(calls.reports.length, 1, "an answer without a card sends nothing");

  const person = h.servers.scaffold(scaffoldInput(h));
  await settle();
  assert.equal(h.cards().length, 2, "the person's ask always shows the card");
  await h.answer("decline");
  await person;
});

test("3d: an unanswered card, a Remote owner, a refusal and a toolchain problem start nothing and send nothing", async (t) => {
  const h = harness(t, { apps: [electronDesk()] });
  const calls = withScaffold(h);
  assert.deepEqual(await h.servers.scaffold(scaffoldInput(h, { owner: fakeOwner(9, "remote") })), {
    status: "problem",
    problem: { problem: "desktop-only" },
  });
  assert.deepEqual(await h.servers.scaffold(scaffoldInput(h, { permission: "read-only" })), {
    status: "problem",
    problem: { problem: "no-access" },
  });

  h.state.apps = [
    electronDesk(),
    nonWebApp({ root: "packages/x", kind: "none", reason: "workspace-runner" }),
  ];
  assert.deepEqual(await h.servers.scaffold(scaffoldInput(h)), {
    status: "problem",
    problem: { problem: "scaffold-refused", why: "workspace-runner" },
  });
  h.state.apps = [electronDesk(), webApp({ root: "apps/site" })];
  assert.deepEqual(await h.servers.scaffold(scaffoldInput(h)), {
    status: "problem",
    problem: { problem: "scaffold-refused", why: "has-web-app" },
  });

  h.state.apps = [electronDesk()];
  h.state.toolchain = { ok: false, problem: "node-missing" } as AppToolchain;
  assert.deepEqual(await h.servers.scaffold(scaffoldInput(h)), {
    status: "problem",
    problem: { problem: "node-missing" },
  });
  assert.equal(calls.templates, 0, "node-missing answers before the template is even read");
  assert.deepEqual(
    (await h.servers.snapshot("ws")).mock?.problem,
    { problem: "node-missing" },
    "the chip shows it",
  );

  h.state.toolchain = {
    ok: true,
    node: NODE,
    manager: { name: "npm", path: MANAGER },
  } as AppToolchain;
  const unanswered = h.servers.scaffold(scaffoldInput(h));
  await settle();
  assert.ok(h.openCard());
  // An unanswered card closes after 2 minutes (the consent's own timer, real time): close it as the timer would.
  h.consent.closeAll("ws\0");
  assert.deepEqual(await unanswered, {
    status: "problem",
    problem: { problem: "consent-unavailable" },
  });
  assert.deepEqual([h.jobs.jobs.length, calls.writes.length, calls.reports.length], [0, 0, 0]);
  assert.equal(
    (await h.servers.snapshot("ws")).mock?.problem,
    undefined,
    "a found toolchain clears the chip's problem",
  );
});

test("3d: Allow writes, approves the written fingerprint, installs with npm ci and starts without a second card", async (t) => {
  const h = harness(t, { apps: [electronDesk()] });
  const calls = withScaffold(h);
  const phases: string[] = [];
  const scaffolded = h.servers.scaffold(
    scaffoldInput(h, { onPhase: (phase) => phases.push(phase) }),
  );
  await settle();
  await h.answer("allow");
  assert.deepEqual(
    calls.writes.map((write) => write.folder),
    ["design-app"],
  );
  assert.deepEqual(calls.writes[0]!.mock, {
    version: 1,
    kind: "react-nonweb",
    source: ".",
    aliases: { "@app": "src/renderer" },
    stubs: { electron: "src/stubs/electron.ts" },
    globals: [],
  });
  assert.equal(
    (await h.records.consentOf("ws", "design-app"))?.installShown,
    true,
    "the written fingerprint is approved, install included",
  );
  const install = h.jobs.last();
  assert.deepEqual([install.input.appRoot, install.input.argv.args], ["design-app", ["ci"]]);
  await finishInstall(h);
  assert.deepEqual(h.jobs.last().input.argv.args.slice(0, 2), ["run", "dev"]);
  await h.makeReady();
  const result = await scaffolded;
  assert.equal(h.cards().length, 1, "one card for the whole scaffold");
  assert.equal(result.status, "scaffolded");
  assert.ok(result.status === "scaffolded");
  assert.deepEqual(
    {
      root: result.root,
      kind: result.kind,
      phase: result.app.phase,
      mock: result.app.mock,
      label: result.app.frameworkLabel,
      placed: result.placed,
      designMd: result.designMd,
      aliases: result.aliases,
    },
    {
      root: "design-app",
      kind: "react-nonweb",
      phase: "running",
      mock: true,
      label: "Design app",
      placed: "placed",
      designMd: "starter",
      aliases: { "@app": "src/renderer" },
    },
  );
  assert.deepEqual(phases, ["card", "writing", "app"]);
  assert.deepEqual(
    h.order
      .filter((step) => step.startsWith("write:") || step.startsWith("spawn:"))
      .map((step) => step.split(" ")[0]),
    ["write:design-app", "spawn:ci", "spawn:run"],
  );
  assert.deepEqual(calls.reports, [{ kind: "react-nonweb", outcome: "added" }]);
  assert.deepEqual(calls.invalidated, ["/w/ws"], "DESIGN.md's roots see the new app");
  assert.deepEqual(
    calls.homes,
    [{ chatId: "chat-1", appRoot: "design-app", by: "person", page: { pageId: "page-1" } }],
    "/ is placed once, on the page asked from",
  );
  assert.deepEqual(h.reports, [{ framework: "vite", manager: "npm", outcome: "running" }]);
  assert.equal(calls.drafted, 0, "a starter DESIGN.md isn't a draft");
});

test("3d: a file Aiden changes after the scaffold asks again on the next start", async (t) => {
  const h = harness(t, { apps: [electronDesk()] });
  withScaffold(h);
  const scaffolded = h.servers.scaffold(scaffoldInput(h));
  await settle();
  await h.answer("allow");
  await finishInstall(h);
  await h.makeReady();
  await scaffolded;
  await h.servers.stop("ws", "design-app");
  h.state.fingerprints.set("design-app", "F2");
  const restarted = h.servers.start(h.input({ appRoot: "design-app" }));
  await settle();
  const card = h.openCard();
  assert.ok(card, "the edited vite.config.js asks again");
  assert.deepEqual([card.kind, card.reason], ["launch", "changed"]);
  await h.answer("decline");
  await restarted;
});

test("3d: an existing design app isn't scaffolded again", async (t) => {
  const h = harness(t, {
    apps: [electronDesk(), webApp({ root: "design-app", mock: true, installRoot: "design-app" })],
  });
  const calls = withScaffold(h, { folders: new Map([...ALL_FREE(), ["design-app", "mock"]]) });
  const result = await h.servers.scaffold(scaffoldInput(h));
  assert.equal(result.status, "existing");
  assert.equal(result.status === "existing" && result.root, "design-app");
  assert.deepEqual(
    [h.cards().length, calls.writes.length, calls.reports.length, calls.homes.length],
    [0, 0, 0, 0],
  );
});

test("3d: the person's scaffold clears the toolchain cache, so a Node installed since is found", async (t) => {
  const h = harness(t, { apps: [electronDesk()] });
  withScaffold(h);
  assert.deepEqual(await h.servers.scaffold(scaffoldInput(h, { signal: AbortSignal.abort() })), {
    status: "problem",
    problem: { problem: "interrupted" },
  });
  assert.deepEqual([h.attachState.clears, h.cards().length], [0, 0], "an aborted ask does nothing");
  const aiden = h.servers.scaffold(scaffoldInput(h, { by: "aiden" }));
  await settle();
  assert.equal(h.attachState.clears, 0, "Aiden's ask keeps the cache");
  await h.answer("decline");
  await aiden;
  const person = h.servers.scaffold(scaffoldInput(h));
  await settle();
  assert.equal(h.attachState.clears, 1);
  await h.answer("decline");
  await person;
});

test("3d: a failed install keeps the files and the pending /, and the Retry that reaches running places it", async (t) => {
  const h = harness(t, { apps: [electronDesk()] });
  const calls = withScaffold(h);
  const scaffolded = h.servers.scaffold(scaffoldInput(h, { by: "aiden" }));
  await settle();
  await h.answer("allow");
  h.jobs.output(h.jobs.last().view.id, "npm ERR! code ENOTFOUND\n");
  h.jobs.exit(h.jobs.last().view.id, 1);
  const result = await scaffolded;
  assert.ok(result.status === "scaffolded");
  assert.deepEqual([result.app.problem?.problem, result.placed], ["install-failed", "pending"]);
  assert.deepEqual(
    calls.reports,
    [{ kind: "react-nonweb", outcome: "added" }],
    "the files were added; the install's failure is the app's",
  );
  assert.equal(calls.homes.length, 0);

  const retried = h.servers.retry({ ...h.input({ appRoot: "design-app" }) });
  await settle();
  assert.equal(h.openCard(), undefined, "Retry reinstalls under the same consent");
  assert.deepEqual(h.jobs.last().input.argv.args, ["ci"]);
  await finishInstall(h);
  await h.makeReady();
  assert.equal((await retried).phase, "running");
  assert.deepEqual(
    calls.homes.map((home) => home.appRoot),
    ["design-app"],
    "placed on the run that reached running",
  );

  // Running again places nothing more.
  await h.servers.stop("ws", "design-app");
  await h.runApp({ appRoot: "design-app" });
  assert.equal(calls.homes.length, 1);
});

test("3d: a pending / is dropped after one more failed attempt", async (t) => {
  const h = harness(t, { apps: [electronDesk()] });
  const calls = withScaffold(h);
  const scaffolded = h.servers.scaffold(scaffoldInput(h));
  await settle();
  await h.answer("allow");
  h.jobs.exit(h.jobs.last().view.id, 1);
  await scaffolded;
  const again = h.servers.retry({ ...h.input({ appRoot: "design-app" }) });
  await settle();
  h.jobs.exit(h.jobs.last().view.id, 1);
  await again;
  const third = h.servers.retry({ ...h.input({ appRoot: "design-app" }) });
  await settle();
  await finishInstall(h);
  await h.makeReady();
  assert.equal((await third).phase, "running");
  assert.deepEqual(calls.homes, [], "a pending / survives one retry, not two");
});

test("3d: a failed verification reports failed and starts nothing", async (t) => {
  const h = harness(t, { apps: [electronDesk()] });
  const calls = withScaffold(h, { write: "verify" });
  const scaffolded = h.servers.scaffold(scaffoldInput(h));
  await settle();
  await h.answer("allow");
  assert.deepEqual(await scaffolded, {
    status: "problem",
    problem: { problem: "scaffold-failed", step: "verify" },
  });
  assert.deepEqual(calls.reports, [{ kind: "react-nonweb", outcome: "failed" }]);
  assert.deepEqual(h.jobs.jobs, []);
  assert.equal(await h.records.consentOf("ws", "design-app"), undefined, "nothing approved");
});

test("3d: a launch file that changes between the write and the approval approves nothing and starts nothing", async (t) => {
  const h = harness(t, { apps: [electronDesk()] });
  const calls = withScaffold(h);
  const scaffolded = h.servers.scaffold(scaffoldInput(h));
  await settle();
  // On disk, the design app's launch files no longer hash to what the card showed.
  h.state.fingerprints.set("design-app", "F2");
  await h.answer("allow");
  assert.deepEqual(await scaffolded, {
    status: "problem",
    problem: { problem: "scaffold-failed", step: "verify" },
  });
  assert.deepEqual(calls.reports, [{ kind: "react-nonweb", outcome: "failed" }]);
  assert.deepEqual(h.jobs.jobs, [], "no npm ci, no dev server");
  assert.equal(await h.records.consentOf("ws", "design-app"), undefined, "nothing approved");
});

test("3d: a launch-surface read that throws after the write answers verify and reports the failure, approving and starting nothing", async (t) => {
  const h = harness(t, { apps: [electronDesk()] });
  const calls = withScaffold(h);
  const scaffolded = h.servers.scaffold(scaffoldInput(h));
  await settle();
  // The folder is deleted or swapped for a link out of the workspace as main reads it back.
  h.state.surfaceThrows = new Error("The app is outside the workspace.");
  await h.answer("allow");
  assert.deepEqual(await scaffolded, {
    status: "problem",
    problem: { problem: "scaffold-failed", step: "verify" },
  });
  assert.deepEqual(calls.reports, [{ kind: "react-nonweb", outcome: "failed" }]);
  assert.deepEqual(h.jobs.jobs, []);
  assert.equal(await h.records.consentOf("ws", "design-app"), undefined, "nothing approved");
});

test("3d: a call that may not scaffold is refused even while another scaffold is in flight, and never joins it", async (t) => {
  const h = harness(t, { apps: [electronDesk()] });
  withScaffold(h);
  const person = h.servers.scaffold(scaffoldInput(h));
  await settle();
  const phases: string[] = [];
  assert.deepEqual(
    await h.servers.scaffold(
      scaffoldInput(h, { by: "aiden", owner: undefined, onPhase: (phase) => phases.push(phase) }),
    ),
    { status: "problem", problem: { problem: "desktop-only" } },
  );
  assert.deepEqual(
    await h.servers.scaffold(scaffoldInput(h, { by: "aiden", permission: "read-only" })),
    { status: "problem", problem: { problem: "no-access" } },
  );
  assert.deepEqual(phases, [], "a refused caller hears nothing of the other scaffold");
  // A joiner whose phase listener throws still gets the one scaffold's result.
  const joiner = h.servers.scaffold(
    scaffoldInput(h, {
      by: "aiden",
      onPhase: () => {
        throw new Error("listener");
      },
    }),
  );
  await h.answer("allow");
  await finishInstall(h);
  await h.makeReady();
  const [first, second] = await Promise.all([person, joiner]);
  assert.equal(first.status, "scaffolded");
  assert.deepEqual(second, first);
});

test("3d: the offer is checked again after the card: a web app or a workspaces entry that appeared while it was open writes nothing", async (t) => {
  const h = harness(t, { apps: [electronDesk()] });
  const calls = withScaffold(h);
  const appeared = h.servers.scaffold(scaffoldInput(h));
  await settle();
  h.state.apps = [...h.state.apps, webApp({ installed: true })];
  await h.answer("allow");
  assert.deepEqual(await appeared, {
    status: "problem",
    problem: { problem: "scaffold-refused", why: "has-web-app" },
  });
  assert.deepEqual(calls.writes, []);

  h.state.apps = [electronDesk()];
  const covered = h.servers.scaffold(scaffoldInput(h));
  await settle();
  calls.inputs.patterns = { include: ["*"], exclude: [] };
  await h.answer("allow");
  assert.deepEqual(await covered, {
    status: "problem",
    problem: { problem: "scaffold-refused", why: "in-workspaces", folder: "design-app" },
  });
  assert.deepEqual(calls.writes, []);
  assert.deepEqual(h.jobs.jobs, []);
  assert.deepEqual(calls.reports, [
    { kind: "react-nonweb", outcome: "failed" },
    { kind: "react-nonweb", outcome: "failed" },
  ]);
});

test("3d: an in-workspaces refusal names the folder it would have used, and the chip's snapshot hears it", async (t) => {
  const h = harness(t, { apps: [electronDesk()] });
  withScaffold(h, {
    folders: new Map<string, "missing" | "mock" | "taken">([
      ...ALL_FREE(),
      ["design-app", "taken"],
    ]),
    patterns: { include: ["*", "!design-app"], exclude: [] },
  });
  assert.deepEqual(await h.servers.scaffold(scaffoldInput(h)), {
    status: "problem",
    problem: { problem: "scaffold-refused", why: "in-workspaces", folder: "design-app-2" },
  });
  assert.deepEqual(
    h.statuses[h.statuses.length - 1]?.mock,
    { offer: "refused", why: "in-workspaces", folder: "design-app-2" },
    "a changed offer is broadcast, so every chip shows it",
  );
});

test("3d: a scaffold that joins one in flight hears the phase it's at, then every later one", async (t) => {
  const h = harness(t, { apps: [electronDesk()] });
  withScaffold(h);
  // The person's Add design app… opens the card, with no phase listener.
  const person = h.servers.scaffold(scaffoldInput(h));
  await settle();
  const phases: string[] = [];
  const aiden = h.servers.scaffold(
    scaffoldInput(h, { by: "aiden", onPhase: (phase) => phases.push(phase) }),
  );
  await settle();
  assert.deepEqual(phases, ["card"], "the joiner learns the card is open");
  await h.answer("allow");
  await finishInstall(h);
  await h.makeReady();
  const [first, second] = await Promise.all([person, aiden]);
  assert.equal(first.status, "scaffolded");
  assert.deepEqual(second, first, "both get the one scaffold's result");
  assert.deepEqual(phases, ["card", "writing", "app"]);
  assert.equal(h.cards().length, 1);
});

test("3d: a drafted DESIGN.md is reported once as design_md_drafted", async (t) => {
  const h = harness(t, { apps: [electronDesk()] });
  const calls = withScaffold(h, { drafted: true });
  const scaffolded = h.servers.scaffold(scaffoldInput(h));
  await settle();
  await h.answer("allow");
  await finishInstall(h);
  await h.makeReady();
  const result = await scaffolded;
  assert.ok(result.status === "scaffolded");
  assert.deepEqual(
    [result.designMd, result.styleSources, calls.drafted],
    ["drafted", ["src/index.css"], 1],
  );
});

test("3d: an abort during the card ends the wait, and an Allow after it still writes and installs", async (t) => {
  const h = harness(t, { apps: [electronDesk()] });
  const calls = withScaffold(h);
  const controller = new AbortController();
  const waiting = h.servers.scaffold(scaffoldInput(h, { by: "aiden", signal: controller.signal }));
  await settle();
  controller.abort();
  assert.deepEqual(await waiting, { status: "problem", problem: { problem: "interrupted" } });
  assert.ok(h.openCard(), "the card stays for the person");
  await h.answer("allow");
  assert.deepEqual(
    calls.writes.map((write) => write.folder),
    ["design-app"],
  );
  assert.deepEqual(h.jobs.last().input.argv.args, ["ci"]);
  // A second ask while the first is still going joins it: no second card.
  const joined = h.servers.scaffold(scaffoldInput(h));
  await settle();
  assert.equal(h.cards().length, 1);
  await finishInstall(h);
  await h.makeReady();
  assert.equal((await joined).status, "scaffolded");
});

test("3d: the scaffold card closes on forgetWorkspace", async (t) => {
  const h = harness(t, { apps: [electronDesk()] });
  const calls = withScaffold(h);
  const waiting = h.servers.scaffold(scaffoldInput(h));
  await settle();
  assert.ok(h.openCard());
  await h.servers.forgetWorkspace("ws");
  assert.deepEqual(await waiting, {
    status: "problem",
    problem: { problem: "consent-unavailable" },
  });
  assert.deepEqual([calls.writes.length, h.jobs.jobs.length], [0, 0]);
});

test("3d: flag off, scaffold is unavailable", async (t) => {
  const h = harness(t, { apps: [electronDesk()] });
  const calls = withScaffold(h);
  h.deps.enabled = () => false;
  assert.deepEqual(await h.servers.scaffold(scaffoldInput(h)), {
    status: "problem",
    problem: { problem: "unavailable" },
  });
  delete h.deps.scaffold;
  h.deps.enabled = () => true;
  assert.deepEqual(
    await h.servers.scaffold(scaffoldInput(h)),
    { status: "problem", problem: { problem: "unavailable" } },
    "no scaffold deps, no scaffold",
  );
  assert.deepEqual([h.cards().length, calls.templates], [0, 0]);
});
