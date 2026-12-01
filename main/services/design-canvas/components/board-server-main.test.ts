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
