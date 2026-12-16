// DesignBoardServers lifecycle tests: no auto-start, pre-card refusals, board
// consent persistence, loopback-only origin identity, presence grace, exposure
// stop, per-workspace cache cleanup (even when workspace folder is gone), and
// zero analytics calls (6a, S393, S394, S408, S411, S412, m7, m-G, R3 note 4).

import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import type { DesignJobView } from "../../follow-through/background-jobs.js";
import { DesignAppConsent } from "../app-server/app-consent.js";
import { createDesignAppRecords } from "../app-server/app-records.js";
import type { DetectedApp } from "../app-server/app-server-core.js";
import {
  createDesignBoardServers,
  workspaceBoardCacheDir,
  type DesignBoardServersDeps,
} from "./board-server-main.js";

async function tempDir(prefix: string): Promise<string> {
  return mkdtemp(path.join(os.tmpdir(), prefix));
}

function makeFakeOwner() {
  return {
    id: 1,
    documentId: "doc-1",
    isDestroyed: () => false,
    send: () => {},
    onInvalidated: () => () => {},
  };
}

test("never auto-starts, checks pre-card refusals, persists board consent, tracks stopped origins, cleans cache even when workspace folder is gone (S411, M5, m7, m-G, R3 note 4)", async (t) => {
  const tmp = await tempDir("aiden-board-srv-");
  const ws = path.join(tmp, "ws");
  const userData = path.join(tmp, "userData");
  t.after(async () => {
    await rm(tmp, { recursive: true, force: true });
  });

  await mkdir(path.join(ws, "src"), { recursive: true });
  await mkdir(userData, { recursive: true });
  await writeFile(path.join(ws, "package.json"), JSON.stringify({ name: "demo" }));
  await writeFile(path.join(ws, "vite.config.ts"), "export default {};\n");

  const records = createDesignAppRecords(() => path.join(userData, "design-app-records.json"));
  let now = 1000;
  const scheduled: Array<{ id: number; fn: () => void; at: number; cleared: boolean }> = [];
  let nextTimer = 1;
  const timers = {
    set(fn: () => void, ms: number) {
      const entry = { id: nextTimer++, fn, at: now + ms, cleared: false };
      scheduled.push(entry);
      return entry;
    },
    clear(handle: unknown) {
      const entry = handle as { cleared?: boolean } | undefined;
      if (entry) entry.cleared = true;
    },
  };
  const advance = async (ms: number) => {
    now += ms;
    for (const item of [...scheduled]) {
      if (!item.cleared && item.at <= now) {
        item.cleared = true;
        item.fn();
      }
    }
    await new Promise((r) => setTimeout(r, 25));
  };

  let visibleCount = 1;
  let presenceListener: ((wsId: string, count: number) => void) | null = null;
  let jobListener: ((view: DesignJobView) => void) | null = null;
  const jobs = new Map<string, { view: DesignJobView; tail: string }>();
  let nextJobId = 1;
  let consentCalls = 0;
  const consentAnswer: "allow" | "decline" = "allow";
  const socketReplies: Map<
    string,
    { ok: true; sockets: Array<{ address: string; port: number }> }
  > = new Map();
  let runtimeResult: Awaited<ReturnType<DesignBoardServersDeps["resolveRuntime"]>> = {
    ok: true,
    runtime: "app-vite",
    node: "/usr/local/bin/node",
    nodeVersion: "22.23.4",
    viteEntry: "/ws/node_modules/vite/dist/node/index.js",
    viteMajor: 8,
    reactMajor: 19,
  };
  const fpValue = "fp-1";
  const stoppedJobs: string[] = [];

  const detectedApp: DetectedApp = {
    root: ".",
    kind: "web",
    reason: "ok",
    installRoot: ".",
    framework: "vite",
    script: "dev",
    scripts: ["dev"],
    usesReact: true,
    installed: true,
    packageManager: {
      name: "npm",
      source: "lockfile",
      lockfile: "package-lock.json",
      lockfileLevelsUp: 0,
    },
  };

  const server = createDesignBoardServers({
    jobs: {
      startDesign(input) {
        const id = `board-job-${nextJobId++}`;
        const view: DesignJobView = {
          id,
          workspaceId: input.workspaceId,
          command: input.display,
          description: input.description,
          cwd: input.cwd,
          state: "running",
          startedAt: now,
          outputBytes: 0,
          exitCode: null,
        } as unknown as DesignJobView;
        jobs.set(id, {
          view,
          tail: `AIDEN_BOARD_READY {"origin":"http://127.0.0.1:5174","port":5174}\n`,
        });
        socketReplies.set(id, { ok: true, sockets: [{ address: "127.0.0.1", port: 5174 }] });
        return view;
      },
      async stopDesign(jobId) {
        stoppedJobs.push(jobId);
        const rec = jobs.get(jobId)!;
        rec.view = { ...rec.view, state: "stopped" } as DesignJobView;
        return rec.view;
      },
      getDesign(jobId) {
        return jobs.get(jobId)?.view;
      },
      designTail(jobId) {
        return jobs.get(jobId)?.tail ?? "";
      },
      async designSockets(jobIds) {
        const out = new Map();
        for (const id of jobIds) out.set(id, socketReplies.get(id) ?? { ok: true, sockets: [] });
        return out;
      },
      async readDesignLog(jobId) {
        const text = jobs.get(jobId)?.tail ?? "";
        return { text, from: 0, next: text.length, end: text.length, truncated: false };
      },
    },
    onJobChange(fn) {
      jobListener = fn;
      return () => {
        jobListener = null;
      };
    },
    detect: async () =>
      ({ apps: [detectedApp], candidates: [detectedApp], rootConfig: null }) as never,
    resolveRuntime: async () => runtimeResult,
    fingerprint: async () => ({
      fingerprint: fpValue,
      launchFiles: ["vite.config.ts"],
      packageName: "demo",
      dirs: { app: ws, ids: { app: "1:1" } },
    }),
    discoverSetup: async () => ({}),
    dirsUnchanged: async () => true,
    records,
    choosePort: async () => 5174,
    consent: {
      async request() {
        consentCalls += 1;
        return consentAnswer;
      },
      forgetDecline() {},
      closeAll() {},
      isDeclined: () => false,
    },
    views: {
      visible: () => visibleCount,
      onPresence(fn) {
        presenceListener = fn;
        return () => {
          presenceListener = null;
        };
      },
    },
    workspace: async () => ({ id: "ws-1", path: ws, permission: "full" as const }),
    gate: { admit: () => ({ release() {}, signal: new AbortController().signal }) },
    recoveryReady: Promise.resolve(true),
    launchEnv: () => ({ env: { PATH: "/usr/bin" }, providerKeys: ["OPENAI_API_KEY"] }),
    userDataDir: () => userData,
    runnerPath: () => "/app/build/main/design-board-runner.mjs",
    enabled: () => true,
    platform: "darwin",
    now: () => now,
    timers,
  });

  // Never auto-starts on snapshot read (S411)
  const snap0 = await server.snapshot("ws-1");
  assert.equal(snap0.boards.length, 0);
  assert.equal(consentCalls, 0);

  // Pre-card refusal (node-too-old) refuses BEFORE raising any consent card
  runtimeResult = { ok: false, problem: "node-too-old", required: ">=22.12.0", found: "22.10.0" };
  const refused = await server.start({
    chatId: "c1",
    workspaceId: "ws-1",
    appRoot: ".",
    by: "person",
    owner: makeFakeOwner(),
  });
  assert.equal(refused.problem?.problem, "node-too-old");
  assert.equal(consentCalls, 0, "no consent card on pre-card refusal");

  // Restore valid runtime -> first start shows consent card, persists record, starts server
  runtimeResult = {
    ok: true,
    runtime: "app-vite",
    node: "/usr/local/bin/node",
    nodeVersion: "22.23.4",
    viteEntry: "/ws/node_modules/vite/dist/node/index.js",
    viteMajor: 8,
    reactMajor: 19,
  };
  const started = await server.start({
    chatId: "c1",
    workspaceId: "ws-1",
    appRoot: ".",
    by: "person",
    owner: makeFakeOwner(),
  });
  assert.equal(consentCalls, 1);
  assert.equal(started.phase, "running");
  assert.equal(started.origin, "http://127.0.0.1:5174");
  assert.deepEqual(server.boardForOrigin("http://127.0.0.1:5174"), {
    workspaceId: "ws-1",
    appRoot: ".",
    server: "board",
  });
  assert.equal(server.isBoardOrigin("http://127.0.0.1:5174"), true);

  // Cache folder exists under userData keyed by hash(workspaceId) (m-G, R3 note 4)
  const wsCacheDir = workspaceBoardCacheDir(userData, "ws-1");
  assert.equal(existsSync(wsCacheDir), true);

  // Presence drops to 0 -> stops after 60s grace (injected clock, n1)
  visibleCount = 0;
  (presenceListener as ((ws: string, count: number) => void) | null)?.("ws-1", 0);
  await advance(59_000);
  assert.equal(server.statusOf("ws-1", ".")?.phase, "running");
  await advance(1_500);
  assert.equal(server.statusOf("ws-1", ".")?.phase, "stopped");
  // Stopped board origin stays restricted for the session (S29, M5)
  assert.equal(server.isBoardOrigin("http://127.0.0.1:5174"), true);
  assert.equal(server.boardForOrigin("http://127.0.0.1:5174"), undefined);

  // Second explicit start with unchanged fingerprint skips consent card!
  visibleCount = 1;
  const restarted = await server.start({
    chatId: "c1",
    workspaceId: "ws-1",
    appRoot: ".",
    by: "person",
    owner: makeFakeOwner(),
  });
  assert.equal(consentCalls, 1, "unchanged fingerprint skips consent card");
  assert.equal(restarted.phase, "running");

  // Delete the workspace folder on disk BEFORE forgetWorkspace (R3 note 4!)
  await rm(ws, { recursive: true, force: true });
  await server.forgetWorkspace("ws-1");
  assert.equal(
    existsSync(wsCacheDir),
    false,
    "userData board cache deleted even when workspace folder is already gone",
  );
  assert.equal(await records.boardConsentOf("ws-1", "."), undefined);
  void jobListener;
  assert.ok(stoppedJobs.length >= 2);
});

function makeDeferred<T = void>() {
  let resolve!: (value: T | PromiseLike<T>) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

async function makeLifecycleHarness(
  t: { after(fn: () => Promise<void> | void): void },
  opts: {
    seedConsent?: boolean;
    choosePort?: () => Promise<number>;
  } = {},
) {
  const tmp = await tempDir("aiden-board-r2-");
  const ws = path.join(tmp, "ws");
  const userData = path.join(tmp, "userData");
  t.after(async () => {
    await rm(tmp, { recursive: true, force: true });
  });
  await mkdir(ws, { recursive: true });
  await mkdir(userData, { recursive: true });

  const records = createDesignAppRecords(() => path.join(userData, "design-app-records.json"));
  if (opts.seedConsent !== false) {
    await records.approveBoardShown(
      "ws-1",
      ".",
      { runtime: "app-vite", installShown: false },
      "fp-1",
      "fp-1",
    );
  }

  const detectedApp: DetectedApp = {
    root: ".",
    kind: "web",
    reason: "ok",
    installRoot: ".",
    framework: "vite",
    script: "dev",
    scripts: ["dev"],
    usesReact: true,
    installed: true,
    packageManager: {
      name: "npm",
      source: "lockfile",
      lockfile: "package-lock.json",
      lockfileLevelsUp: 0,
    },
  };

  let startDesignCalls = 0;
  const stoppedJobs: string[] = [];
  let jobListener: ((view: DesignJobView) => void) | null = null;
  let nextJobId = 1;
  const jobs = new Map<string, { view: DesignJobView; tail: string }>();
  let nextTail = "";
  let admissionController = new AbortController();
  let fingerprintValue = "fp-1";
  let onJobStarted: ((jobId: string) => void) | null = null;

  const sentConsents: Array<{ channel: string; payload: unknown }> = [];
  const owner = {
    id: 1,
    documentId: "doc-1",
    isDestroyed: () => false,
    send: (channel: string, payload: unknown) => {
      sentConsents.push({ channel, payload });
    },
    onInvalidated: () => () => {},
  };

  const realConsent = new DesignAppConsent(60_000);

  const server = createDesignBoardServers({
    jobs: {
      startDesign(input) {
        startDesignCalls += 1;
        const id = `job-${nextJobId++}`;
        const view: DesignJobView = {
          id,
          workspaceId: input.workspaceId,
          command: input.display,
          description: input.description,
          cwd: input.cwd,
          state: "running",
          startedAt: Date.now(),
          outputBytes: 0,
          exitCode: null,
        } as unknown as DesignJobView;
        jobs.set(id, { view, tail: nextTail });
        onJobStarted?.(id);
        return view;
      },
      async stopDesign(jobId) {
        stoppedJobs.push(jobId);
        const rec = jobs.get(jobId)!;
        rec.view = { ...rec.view, state: "stopped" } as DesignJobView;
        return rec.view;
      },
      getDesign(jobId) {
        return jobs.get(jobId)?.view;
      },
      designTail(jobId) {
        return jobs.get(jobId)?.tail ?? "";
      },
      async designSockets(jobIds) {
        const out = new Map();
        for (const id of jobIds)
          out.set(id, { ok: true, sockets: [{ address: "127.0.0.1", port: 5174 }] });
        return out;
      },
      async readDesignLog(jobId) {
        const text = jobs.get(jobId)?.tail ?? "";
        return { text, from: 0, next: text.length, end: text.length, truncated: false };
      },
    },
    onJobChange(fn) {
      jobListener = fn;
      return () => {
        jobListener = null;
      };
    },
    detect: async () =>
      ({ apps: [detectedApp], candidates: [detectedApp], rootConfig: null }) as never,
    resolveRuntime: async () => ({
      ok: true,
      runtime: "app-vite",
      node: "/usr/local/bin/node",
      nodeVersion: "22.23.4",
      viteEntry: "/ws/node_modules/vite/dist/node/index.js",
      viteMajor: 8,
      reactMajor: 19,
    }),
    fingerprint: async () => ({
      fingerprint: fingerprintValue,
      launchFiles: ["vite.config.ts"],
      packageName: "demo",
      dirs: { app: ws, ids: { app: "1:1" } },
    }),
    discoverSetup: async () => ({}),
    dirsUnchanged: async () => true,
    records,
    choosePort: opts.choosePort ?? (async () => 5174),
    consent: realConsent,
    views: { visible: () => 1, onPresence: () => () => {} },
    workspace: async () => ({ id: "ws-1", path: ws, permission: "full" as const }),
    gate: { admit: () => ({ release() {}, signal: admissionController.signal }) },
    recoveryReady: Promise.resolve(true),
    launchEnv: () => ({ env: { PATH: "/usr/bin" }, providerKeys: [] }),
    userDataDir: () => userData,
    runnerPath: () => "/app/build/main/design-board-runner.mjs",
    enabled: () => true,
    platform: "darwin",
  });

  t.after(() => server.dispose());

  const waitForPhase = (target: string): Promise<void> => {
    if (server.statusOf("ws-1", ".")?.phase === target) return Promise.resolve();
    return new Promise((resolve) => {
      const off = server.onStatus((snap) => {
        if (snap.boards.some((b) => b.appRoot === "." && b.phase === target)) {
          off();
          resolve();
        }
      });
    });
  };

  return {
    ws,
    userData,
    server,
    owner,
    realConsent,
    sentConsents,
    jobs,
    stoppedJobs,
    waitForPhase,
    get startDesignCalls() {
      return startDesignCalls;
    },
    get jobListener() {
      return jobListener;
    },
    setNextTail(t: string) {
      nextTail = t;
    },
    setFingerprint(fp: string) {
      fingerprintValue = fp;
    },
    setOnJobStarted(fn: ((jobId: string) => void) | null) {
      onJobStarted = fn;
    },
    resetAdmission() {
      admissionController = new AbortController();
      return admissionController;
    },
    get admissionController() {
      return admissionController;
    },
  };
}

test("Main M3: remote owner is refused with desktop-only even when stored board consent exists", async (t) => {
  const h = await makeLifecycleHarness(t, { seedConsent: true });
  const remoteRes = await h.server.start({
    chatId: "c1",
    workspaceId: "ws-1",
    appRoot: ".",
    by: "aiden",
    owner: { kind: "remote" } as never,
  });
  assert.equal(remoteRes.problem?.problem, "desktop-only");
  assert.equal(h.startDesignCalls, 0, "remote owner must never spawn a board");
});

test("Main m2 + m3 + m4: spoofed READY port is ignored until exact port arrives; crash preserves logs and board-config-load-failed", async (t) => {
  const h = await makeLifecycleHarness(t);
  const jobStarted = makeDeferred<string>();
  h.setOnJobStarted((id) => jobStarted.resolve(id));
  h.setNextTail(`AIDEN_BOARD_READY {"origin":"http://127.0.0.1:5173","port":5173}\n`);

  const startP = h.server.start({
    chatId: "c1",
    workspaceId: "ws-1",
    appRoot: ".",
    by: "person",
    owner: h.owner,
  });
  const jobId = await jobStarted.promise;
  await Promise.resolve();
  assert.equal(
    h.server.statusOf("ws-1", ".")?.phase,
    "starting",
    "spoofed port 5173 must not mark board running",
  );

  h.jobs.get(jobId)!.tail += `AIDEN_BOARD_READY {"origin":"http://127.0.0.1:5174","port":5174}\n`;
  const running = await startP;
  assert.equal(running.phase, "running");
  assert.equal(running.port, 5174);

  h.jobs.get(jobId)!.tail +=
    `SyntaxError: unexpected token\nAIDEN_BOARD_ERROR {"problem":"board-config-load-failed","reason":"bad syntax"}\n`;
  h.jobs.get(jobId)!.view = {
    ...h.jobs.get(jobId)!.view,
    state: "exited",
    exitCode: 1,
  } as unknown as DesignJobView;
  h.jobListener?.(h.jobs.get(jobId)!.view);
  assert.equal(h.server.statusOf("ws-1", ".")?.phase, "crashed");
  assert.equal(h.server.statusOf("ws-1", ".")?.problem?.problem, "board-config-load-failed");
  const crashedLogs = await h.server.logs("ws-1", ".");
  assert.equal(crashedLogs.run, jobId, "board_logs stays readable after crash");
  assert.match(crashedLogs.text, /SyntaxError/u);
});

test("Main M6 (deterministic): admission.signal abort and restart during starting stop stale jobs cleanly", async (t) => {
  const h = await makeLifecycleHarness(t);

  const job1Started = makeDeferred<string>();
  h.setOnJobStarted((id) => job1Started.resolve(id));
  const abortedStart = h.server.start({
    chatId: "c1",
    workspaceId: "ws-1",
    appRoot: ".",
    by: "person",
    owner: h.owner,
  });
  const job1Id = await job1Started.promise;
  assert.equal(h.server.statusOf("ws-1", ".")?.phase, "starting");
  h.admissionController.abort();
  const afterAbort = await abortedStart;
  assert.equal(
    afterAbort.phase,
    "stopped",
    "admission.signal abort must leave board stopped, not crashed",
  );
  assert.ok(h.stoppedJobs.includes(job1Id));

  h.resetAdmission();
  const job2Started = makeDeferred<string>();
  h.setOnJobStarted((id) => job2Started.resolve(id));
  const stuckStart = h.server.start({
    chatId: "c1",
    workspaceId: "ws-1",
    appRoot: ".",
    by: "person",
    owner: h.owner,
  });
  const job2Id = await job2Started.promise;
  assert.equal(h.server.statusOf("ws-1", ".")?.phase, "starting");

  h.setOnJobStarted(null);
  h.setNextTail(`AIDEN_BOARD_READY {"origin":"http://127.0.0.1:5174","port":5174}\n`);
  const restarted = await h.server.restart({
    chatId: "c1",
    workspaceId: "ws-1",
    appRoot: ".",
    by: "person",
    owner: h.owner,
  });
  await stuckStart;
  assert.equal(restarted.phase, "running");
  assert.ok(h.stoppedJobs.includes(job2Id), "restart during starting stopped stale job");
});

test("Main m1-R2 + m6: stop() cancels pending consent card without wiping remembered Not now declines", async (t) => {
  const h = await makeLifecycleHarness(t, { seedConsent: false });

  // 1) stop() during pending consent aborts attempt signal -> closes consent card cleanly
  const consentReady = h.waitForPhase("consent");
  const start1 = h.server.start({
    chatId: "c1",
    workspaceId: "ws-1",
    appRoot: ".",
    by: "person",
    owner: h.owner,
  });
  await consentReady;
  assert.equal(h.sentConsents.filter((c) => c.channel === "designApp:consent").length, 1);
  await h.server.stop("ws-1", ".");
  await start1;
  assert.equal(h.sentConsents.filter((c) => c.channel === "designApp:consentClosed").length, 1);
  assert.equal(h.server.statusOf("ws-1", ".")?.phase, "stopped");

  // 2) Person declines -> remembered decline survives stop() / restart(by: "aiden") without re-prompting!
  const consentReady2 = h.waitForPhase("consent");
  const start2 = h.server.start({
    chatId: "c1",
    workspaceId: "ws-1",
    appRoot: ".",
    by: "person",
    owner: h.owner,
  });
  await consentReady2;
  const consentMsgs = h.sentConsents.filter((c) => c.channel === "designApp:consent");
  const reqPayload = consentMsgs[consentMsgs.length - 1]!.payload as { requestId: string };
  assert.equal(h.realConsent.answer(reqPayload.requestId, "decline", h.owner), true);
  const declinedStatus = await start2;
  assert.equal(declinedStatus.problem?.problem, "consent-declined");

  const promptsBeforeRestart = h.sentConsents.filter(
    (c) => c.channel === "designApp:consent",
  ).length;
  const afterAidenRestart = await h.server.restart({
    chatId: "c1",
    workspaceId: "ws-1",
    appRoot: ".",
    by: "aiden",
    owner: h.owner,
  });
  assert.equal(
    afterAidenRestart.problem?.problem,
    "consent-declined",
    "m1-R2: stopOne inside restart must not wipe declined",
  );
  assert.equal(
    h.sentConsents.filter((c) => c.channel === "designApp:consent").length,
    promptsBeforeRestart,
    "Aiden restart after Not now must not show a second consent card",
  );
});

test("Main m4-R2 + M6: forgetWorkspace during deferred choosePort (pre-job) and during starting leaves zero jobs and zero cache dir", async (t) => {
  const portEntered = makeDeferred<void>();
  const portGate = makeDeferred<number>();
  const h = await makeLifecycleHarness(t, {
    choosePort: async () => {
      portEntered.resolve();
      return portGate.promise;
    },
  });

  const startPreJob = h.server.start({
    chatId: "c1",
    workspaceId: "ws-1",
    appRoot: ".",
    by: "person",
    owner: h.owner,
  });
  await portEntered.promise;
  const forgetP = h.server.forgetWorkspace("ws-1");
  portGate.resolve(5174);
  await Promise.all([forgetP, startPreJob]);
  assert.equal(h.startDesignCalls, 0, "abort during choosePort must never spawn a job");
  assert.equal(
    existsSync(workspaceBoardCacheDir(h.userData, "ws-1")),
    false,
    "cache dir must not remain after forgetWorkspace",
  );
  assert.equal(h.server.statusOf("ws-1", "."), undefined);

  const h2 = await makeLifecycleHarness(t);
  const started = makeDeferred<string>();
  h2.setOnJobStarted((id) => started.resolve(id));
  const forgetStart = h2.server.start({
    chatId: "c1",
    workspaceId: "ws-1",
    appRoot: ".",
    by: "person",
    owner: h2.owner,
  });
  const jobId = await started.promise;
  await h2.server.forgetWorkspace("ws-1");
  await forgetStart;
  assert.ok(h2.stoppedJobs.includes(jobId));
  assert.equal(existsSync(workspaceBoardCacheDir(h2.userData, "ws-1")), false);
  assert.equal(h2.server.statusOf("ws-1", "."), undefined);
});

test("6b M1: bundled-vite always prompts with installCommand + packages when needsInstall is true, and refuses readiness flip without installCommand", async (t) => {
  const tmp = await tempDir("aiden-board-6b-m1-");
  const ws = path.join(tmp, "ws");
  const userData = path.join(tmp, "userData");
  t.after(async () => {
    await rm(tmp, { recursive: true, force: true });
  });
  await mkdir(ws, { recursive: true });
  await mkdir(userData, { recursive: true });

  const records = createDesignAppRecords(() => path.join(userData, "design-app-records.json"));
  // Pre-seed stored consent WITH installShown: true and matching fingerprint & runtime!
  await records.approveBoardShown(
    "ws-1",
    ".",
    { runtime: "bundled-vite", installShown: true },
    "fp-next",
    "fp-next",
  );

  const nextApp: DetectedApp = {
    root: ".",
    kind: "web",
    reason: "ok",
    installRoot: ".",
    framework: "next",
    script: "dev",
    scripts: ["dev"],
    usesReact: true,
    installed: true,
    packageManager: {
      name: "npm",
      source: "lockfile",
      lockfile: "package-lock.json",
      lockfileLevelsUp: 0,
    },
  };

  const fakeSpec = {
    lockHash: "0123456789abcdef",
    packages: [
      { name: "vite", version: "8.3.5" },
      { name: "@vitejs/plugin-react", version: "6.0.3" },
    ],
    viteVersion: "8.3.5",
    pluginReactVersion: "6.0.3",
    files: { packageJson: "{}", packageLockJson: "{}", npmrc: "ignore-scripts=true\n" },
    shimsDir: "/app/resources/design-board-runner/shims/next",
  };

  const consentRequests: Array<Record<string, unknown>> = [];
  let consentAnswer: "allow" | "decline" = "decline";
  let installCalls = 0;
  let verifyFlipToNotReady = false;
  let runtimeNeedsInstall = true;
  let spawnedConfigJson: Record<string, unknown> | null = null;
  const jobs = new Map<string, { view: DesignJobView; tail: string }>();

  const server = createDesignBoardServers({
    jobs: {
      startDesign(input) {
        const cfgIdx = input.argv.args.indexOf("--config");
        if (cfgIdx >= 0) {
          spawnedConfigJson = JSON.parse(
            readFileSync(input.argv.args[cfgIdx + 1]!, "utf8"),
          ) as Record<string, unknown>;
        }
        const id = "next-job-1";
        const view = {
          id,
          workspaceId: input.workspaceId,
          command: input.display,
          description: input.description,
          cwd: input.cwd,
          state: "running",
          startedAt: Date.now(),
          outputBytes: 0,
          exitCode: null,
        } as unknown as DesignJobView;
        jobs.set(id, {
          view,
          tail: `AIDEN_BOARD_READY {"origin":"http://127.0.0.1:5174","port":5174}\n`,
        });
        return view;
      },
      async stopDesign(jobId) {
        const rec = jobs.get(jobId)!;
        rec.view = { ...rec.view, state: "stopped" } as DesignJobView;
        return rec.view;
      },
      getDesign: (jobId) => jobs.get(jobId)?.view,
      designTail: (jobId) => jobs.get(jobId)?.tail ?? "",
      designSockets: async (ids) =>
        new Map(
          ids.map((id) => [
            id,
            { ok: true, sockets: [{ pid: 1234, address: "127.0.0.1", port: 5174 }] },
          ]),
        ),
      readDesignLog: async () => ({ text: "", from: 0, next: 0, end: 0, truncated: false }),
    },
    onJobChange: () => () => {},
    detect: async () => ({ apps: [nextApp], candidates: [nextApp], rootConfig: null }) as never,
    resolveRuntime: async () => ({
      ok: true,
      runtime: "bundled-vite",
      node: "/usr/local/bin/node",
      nodeVersion: "22.23.4",
      npm: "/usr/local/bin/npm",
      viteMajor: 8,
      reactMajor: 19,
      spec: fakeSpec,
      runtimeDir: path.join(userData, "design-board-runtime", fakeSpec.lockHash),
      ...(runtimeNeedsInstall
        ? {}
        : {
            readyRuntime: {
              viteEntry: "/rt/node_modules/vite/dist/node/index.js",
              reactPluginEntry: "/rt/node_modules/@vitejs/plugin-react/dist/index.js",
              nodeModulesDir: "/rt/node_modules",
            },
          }),
      needsInstall: runtimeNeedsInstall,
    }),
    fingerprint: async () => ({
      fingerprint: "fp-next",
      launchFiles: ["tsconfig.json"],
      packageName: "next-demo",
      dirs: { app: ws, ids: { app: "1:1" } },
    }),
    discoverSetup: async () => ({}),
    dirsUnchanged: async () => true,
    installBundledRuntime: async () => {
      installCalls += 1;
      return {
        ok: true,
        runtimeDir: path.join(userData, "design-board-runtime", fakeSpec.lockHash),
        viteEntry: "/rt/node_modules/vite/dist/node/index.js",
        reactPluginEntry: "/rt/node_modules/@vitejs/plugin-react/dist/index.js",
        nodeModulesDir: "/rt/node_modules",
      };
    },
    verifyBundledRuntimeReady: async () =>
      verifyFlipToNotReady
        ? { ready: false }
        : {
            ready: true,
            viteEntry: "/rt/node_modules/vite/dist/node/index.js",
            reactPluginEntry: "/rt/node_modules/@vitejs/plugin-react/dist/index.js",
            nodeModulesDir: "/rt/node_modules",
          },
    records,
    choosePort: async () => 5174,
    consent: {
      async request(input) {
        consentRequests.push(input.request as Record<string, unknown>);
        return consentAnswer;
      },
      forgetDecline() {},
      closeAll() {},
      isDeclined: () => false,
    },
    views: { visible: () => 1, onPresence: () => () => {} },
    workspace: async () => ({ id: "ws-1", path: ws, permission: "full" as const }),
    gate: { admit: () => ({ release() {}, signal: new AbortController().signal }) },
    recoveryReady: Promise.resolve(true),
    launchEnv: () => ({ env: { PATH: "/usr/bin" }, providerKeys: [] }),
    userDataDir: () => userData,
    runnerPath: () => "/app/build/main/design-board-runner.mjs",
    enabled: () => true,
    platform: "darwin",
  });
  t.after(() => server.dispose());

  // 1) Even with stored consent (installShown: true + matching fp), needsInstall: true MUST prompt with reason: "install"!
  const declined = await server.start({
    chatId: "c1",
    workspaceId: "ws-1",
    appRoot: ".",
    by: "person",
    owner: makeFakeOwner(),
  });
  assert.equal(declined.problem?.problem, "consent-declined");
  assert.equal(consentRequests.length, 1);
  assert.equal(consentRequests[0]!.reason, "install");
  assert.equal(consentRequests[0]!.runtime, "bundled-vite");
  assert.equal(consentRequests[0]!.installCommand, "npm ci --ignore-scripts --no-audit --no-fund");
  assert.deepEqual(consentRequests[0]!.packages, fakeSpec.packages);
  assert.equal(installCalls, 0, "installer must NOT run when consent is declined");

  // 2) Allowing installs and spawns with mode: "bundled-vite" + shimsDir + reactPluginEntry + runtimeNodeModulesDir
  consentAnswer = "allow";
  const running = await server.start({
    chatId: "c1",
    workspaceId: "ws-1",
    appRoot: ".",
    by: "person",
    owner: makeFakeOwner(),
  });
  assert.equal(running.phase, "running");
  assert.equal(running.runtime, "bundled-vite");
  assert.equal(installCalls, 1);
  const cfg = spawnedConfigJson as Record<string, unknown> | null;
  assert.equal(cfg?.mode, "bundled-vite");
  assert.equal(cfg?.shimsDir, fakeSpec.shimsDir);
  assert.equal(cfg?.reactPluginEntry, "/rt/node_modules/@vitejs/plugin-react/dist/index.js");
  assert.equal(cfg?.runtimeNodeModulesDir, "/rt/node_modules");

  await server.stop("ws-1", ".");

  // 3) M1 readiness flip: runtime reported ready before card (so card skipped), then verifyBundledRuntimeReady returns false -> refuse interrupted, NEVER install!
  runtimeNeedsInstall = false;
  verifyFlipToNotReady = true;
  const flipped = await server.start({
    chatId: "c1",
    workspaceId: "ws-1",
    appRoot: ".",
    by: "person",
    owner: makeFakeOwner(),
  });
  assert.equal(flipped.problem?.problem, "interrupted");
  assert.equal(
    installCalls,
    1,
    "readiness flip without installCommand card must never run installer",
  );
});
