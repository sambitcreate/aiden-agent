// DesignBoardServers lifecycle tests: no auto-start, pre-card refusals, board
// consent persistence, loopback-only origin identity, presence grace, exposure
// stop, per-workspace cache cleanup (even when workspace folder is gone), and
// zero analytics calls (6a, S393, S394, S408, S411, S412, m7, m-G, R3 note 4).

import assert from "node:assert/strict";
import { existsSync } from "node:fs";
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import type { DesignJobView } from "../../follow-through/background-jobs.js";
import { createDesignAppRecords } from "../app-server/app-records.js";
import type { DetectedApp } from "../app-server/app-server-core.js";
import { createDesignBoardServers, workspaceBoardCacheDir, type DesignBoardServersDeps } from "./board-server-main.js";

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
  let consentAnswer: "allow" | "decline" = "allow";
  let socketReplies: Map<string, { ok: true; sockets: Array<{ address: string; port: number }> }> = new Map();
  let runtimeResult: Awaited<ReturnType<DesignBoardServersDeps["resolveRuntime"]>> = {
    ok: true,
    node: "/usr/local/bin/node",
    nodeVersion: "22.23.4",
    viteEntry: "/ws/node_modules/vite/dist/node/index.js",
    viteMajor: 8,
    reactMajor: 19,
  };
  let fpValue = "fp-1";
  let stoppedJobs: string[] = [];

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
    packageManager: { name: "npm", source: "lockfile", lockfile: "package-lock.json", lockfileLevelsUp: 0 },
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
        jobs.set(id, { view, tail: `AIDEN_BOARD_READY {"origin":"http://127.0.0.1:5174","port":5174}\n` });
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
    detect: async () => ({ apps: [detectedApp], candidates: [detectedApp], rootConfig: null } as never),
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
  const refused = await server.start({ chatId: "c1", workspaceId: "ws-1", appRoot: ".", by: "person", owner: makeFakeOwner() });
  assert.equal(refused.problem?.problem, "node-too-old");
  assert.equal(consentCalls, 0, "no consent card on pre-card refusal");

  // Restore valid runtime -> first start shows consent card, persists record, starts server
  runtimeResult = {
    ok: true,
    node: "/usr/local/bin/node",
    nodeVersion: "22.23.4",
    viteEntry: "/ws/node_modules/vite/dist/node/index.js",
    viteMajor: 8,
    reactMajor: 19,
  };
  const started = await server.start({ chatId: "c1", workspaceId: "ws-1", appRoot: ".", by: "person", owner: makeFakeOwner() });
  assert.equal(consentCalls, 1);
  assert.equal(started.phase, "running");
  assert.equal(started.origin, "http://127.0.0.1:5174");
  assert.deepEqual(server.boardForOrigin("http://127.0.0.1:5174"), { workspaceId: "ws-1", appRoot: ".", server: "board" });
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
  const restarted = await server.start({ chatId: "c1", workspaceId: "ws-1", appRoot: ".", by: "person", owner: makeFakeOwner() });
  assert.equal(consentCalls, 1, "unchanged fingerprint skips consent card");
  assert.equal(restarted.phase, "running");

  // Delete the workspace folder on disk BEFORE forgetWorkspace (R3 note 4!)
  await rm(ws, { recursive: true, force: true });
  await server.forgetWorkspace("ws-1");
  assert.equal(existsSync(wsCacheDir), false, "userData board cache deleted even when workspace folder is already gone");
  assert.equal(await records.boardConsentOf("ws-1", "."), undefined);
  void jobListener;
  assert.ok(stoppedJobs.length >= 2);
});

test("Main M3, M6, m2, m3, m4, m6: remote owner refused even with stored consent; spoofed ready port ignored; logs survive crash; stop/forget/restart/admission abort races", async (t) => {
  const tmp = await tempDir("aiden-board-r1-");
  const ws = path.join(tmp, "ws");
  const userData = path.join(tmp, "userData");
  t.after(async () => {
    await rm(tmp, { recursive: true, force: true });
  });
  await mkdir(ws, { recursive: true });
  await mkdir(userData, { recursive: true });

  const records = createDesignAppRecords(() => path.join(userData, "design-app-records.json"));
  // Seed a stored board consent record matching fingerprint "fp-1" (M3 test!)
  await records.approveBoardShown("ws-1", ".", { runtime: "app-vite", installShown: false }, "fp-1", "fp-1");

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
    packageManager: { name: "npm", source: "lockfile", lockfile: "package-lock.json", lockfileLevelsUp: 0 },
  };

  let startDesignCalls = 0;
  const stoppedJobs: string[] = [];
  const closedConsentKeys: string[] = [];
  let jobListener: ((view: DesignJobView) => void) | null = null;
  let nextJobId = 1;
  const jobs = new Map<string, { view: DesignJobView; tail: string }>();
  let nextTail = "";
  let admissionController = new AbortController();
  let consentDeferred: { resolve: (ans: "allow" | "decline" | "unanswered" | "unavailable") => void } | null = null;
  let fingerprintValue = "fp-1";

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
        for (const id of jobIds) out.set(id, { ok: true, sockets: [{ address: "127.0.0.1", port: 5174 }] });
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
    detect: async () => ({ apps: [detectedApp], candidates: [detectedApp], rootConfig: null } as never),
    resolveRuntime: async () => ({
      ok: true,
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
    choosePort: async () => 5174,
    consent: {
      request() {
        return new Promise((resolve) => {
          consentDeferred = { resolve };
        });
      },
      forgetDecline() {},
      closeAll(prefix) {
        closedConsentKeys.push(prefix);
        consentDeferred?.resolve("unanswered");
        consentDeferred = null;
      },
      isDeclined: () => false,
    },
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

  // Main M3: remote owner is refused with desktop-only EVEN WHEN stored board consent exists!
  const remoteRes = await server.start({
    chatId: "c1",
    workspaceId: "ws-1",
    appRoot: ".",
    by: "aiden",
    owner: { kind: "remote" } as never,
  });
  assert.equal(remoteRes.problem?.problem, "desktop-only");
  assert.equal(startDesignCalls, 0, "remote owner must never spawn a board");

  // Main m2: spoofed AIDEN_BOARD_READY for wrong port 5173 is ignored until real port 5174 arrives
  nextTail = `AIDEN_BOARD_READY {"origin":"http://127.0.0.1:5173","port":5173}\n`;
  const startP = server.start({ chatId: "c1", workspaceId: "ws-1", appRoot: ".", by: "person", owner: makeFakeOwner() });
  await new Promise((r) => setTimeout(r, 80));
  assert.equal(server.statusOf("ws-1", ".")?.phase, "starting", "spoofed port 5173 must not mark board running");
  // Now emit real port 5174
  jobs.get("job-1")!.tail += `AIDEN_BOARD_READY {"origin":"http://127.0.0.1:5174","port":5174}\n`;
  const running = await startP;
  assert.equal(running.phase, "running");
  assert.equal(running.port, 5174);

  // Main m4 + m3: crash with board-config-load-failed preserves logs on server.logs()
  jobs.get("job-1")!.tail += `SyntaxError: unexpected token\nAIDEN_BOARD_ERROR {"problem":"board-config-load-failed","reason":"bad syntax"}\n`;
  jobs.get("job-1")!.view = { ...jobs.get("job-1")!.view, state: "exited", exitCode: 1 } as unknown as DesignJobView;
  (jobListener as ((view: DesignJobView) => void) | null)?.(jobs.get("job-1")!.view);
  assert.equal(server.statusOf("ws-1", ".")?.phase, "crashed");
  assert.equal(server.statusOf("ws-1", ".")?.problem?.problem, "board-config-load-failed");
  const crashedLogs = await server.logs("ws-1", ".");
  assert.equal(crashedLogs.run, "job-1", "board_logs stays readable after crash");
  assert.match(crashedLogs.text, /SyntaxError/u);

  // Main M6: admission.signal abort during starting stops job cleanly as stopped (not crashed)
  admissionController = new AbortController();
  nextTail = "";
  const abortedStart = server.start({ chatId: "c1", workspaceId: "ws-1", appRoot: ".", by: "person", owner: makeFakeOwner() });
  await new Promise((r) => setTimeout(r, 60));
  assert.equal(server.statusOf("ws-1", ".")?.phase, "starting");
  admissionController.abort();
  const afterAbort = await abortedStart;
  assert.equal(afterAbort.phase, "stopped", "admission.signal abort must leave board stopped, not crashed");
  assert.ok(stoppedJobs.includes("job-2"));

  // Main M6: restart() during starting cancels first job and starts a fresh second job
  admissionController = new AbortController();
  nextTail = "";
  const stuckStart = server.start({ chatId: "c1", workspaceId: "ws-1", appRoot: ".", by: "person", owner: makeFakeOwner() });
  await new Promise((r) => setTimeout(r, 60));
  assert.equal(server.statusOf("ws-1", ".")?.phase, "starting");
  nextTail = `AIDEN_BOARD_READY {"origin":"http://127.0.0.1:5174","port":5174}\n`;
  const restarted = await server.restart({ chatId: "c1", workspaceId: "ws-1", appRoot: ".", by: "person", owner: makeFakeOwner() });
  await stuckStart;
  assert.equal(restarted.phase, "running");
  assert.ok(stoppedJobs.includes("job-3"), "restart during starting stopped stale job");

  // Main m6: stop() during consent closes the consent card
  await server.stop("ws-1", ".");
  fingerprintValue = "fp-changed";
  const consentStart = server.start({ chatId: "c1", workspaceId: "ws-1", appRoot: ".", by: "person", owner: makeFakeOwner() });
  await new Promise((r) => setTimeout(r, 40));
  assert.equal(server.statusOf("ws-1", ".")?.phase, "consent");
  await server.stop("ws-1", ".");
  await consentStart;
  assert.ok(closedConsentKeys.some((k) => k.includes("ws-1")), "stop() during consent closes consent card");
  assert.equal(server.statusOf("ws-1", ".")?.phase, "stopped");

  // Main M6: forgetWorkspace during starting cancels job AND deletes cache dir permanently
  fingerprintValue = "fp-1";
  nextTail = "";
  const forgetStart = server.start({ chatId: "c1", workspaceId: "ws-1", appRoot: ".", by: "person", owner: makeFakeOwner() });
  await new Promise((r) => setTimeout(r, 60));
  assert.equal(server.statusOf("ws-1", ".")?.phase, "starting");
  await server.forgetWorkspace("ws-1");
  await forgetStart;
  assert.equal(existsSync(workspaceBoardCacheDir(userData, "ws-1")), false, "cache dir stays deleted after forgetWorkspace during starting");
  assert.equal(server.statusOf("ws-1", "."), undefined);
});
